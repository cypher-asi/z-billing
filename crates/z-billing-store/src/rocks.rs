//! `RocksDB` storage implementation (feature `rocksdb-backend`).
//!
//! This module provides the `RocksStore` implementation of the `Store` trait.
//! It uses these column families:
//!
//! - `accounts`: Primary account records, keyed by `user_id`
//! - `transactions`: Credit transactions, keyed by `transaction_id` (ULID)
//! - `transactions_by_user`: Index for listing transactions by user
//! - `usage_events`: Usage events for idempotency checking, keyed by `event_id`
//!
//! # Example
//!
//! ```no_run
//! use z_billing_store::{RocksStore, Store};
//! use z_billing_core::{UserId, Account};
//!
//! let store = RocksStore::open("/tmp/z-billing-db").unwrap();
//!
//! // Create an account
//! let user_id = UserId::generate();
//! let account = Account::new(user_id);
//! store.create_account(&account).unwrap();
//!
//! // Get balance
//! let retrieved = store.get_account(&user_id).unwrap();
//! ```

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use rocksdb::{
    BoundColumnFamily, ColumnFamilyDescriptor, DBWithThreadMode, IteratorMode, MultiThreaded,
    Options, WriteBatch,
};

use z_billing_core::{Account, AccountPatch, CreditTransaction, TransactionId, UsageEvent, UserId};

use crate::error::{Result, StoreError};
use crate::keys;
use crate::schema::{all_column_families, cf};
use crate::Store;

/// RocksDB-backed storage implementation.
pub struct RocksStore {
    db: Arc<DBWithThreadMode<MultiThreaded>>,
    // WriteBatch is atomic, but does not isolate the reads preceding it.
    balance_writes: Mutex<()>,
}

impl RocksStore {
    /// Open or create a `RocksDB` database at the given path.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be opened or created.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let mut opts = Options::default();
        opts.create_if_missing(true);
        opts.create_missing_column_families(true);

        let cf_descriptors: Vec<_> = all_column_families()
            .into_iter()
            .map(|name| ColumnFamilyDescriptor::new(name, Options::default()))
            .collect();

        let db = DBWithThreadMode::open_cf_descriptors(&opts, path, cf_descriptors)
            .map_err(|e| StoreError::Database(e.to_string()))?;

        Ok(Self { db: Arc::new(db), balance_writes: Mutex::new(()) })
    }

    fn lock_balance(&self) -> Result<MutexGuard<'_, ()>> {
        self.balance_writes.lock().map_err(|_| StoreError::Database("balance write lock poisoned".into()))
    }

    fn checked_credit(current: i64, amount: i64) -> Result<i64> {
        current.checked_add(amount).ok_or_else(|| StoreError::Database("credit total overflow".into()))
    }

    fn stage_account_transaction(&self, batch: &mut WriteBatch, account: &Account, tx: &CreditTransaction) -> Result<()> {
        batch.put_cf(&self.cf(cf::ACCOUNTS)?, keys::account_key(&account.user_id), Self::serialize(account)?);
        batch.put_cf(&self.cf(cf::TRANSACTIONS)?, keys::transaction_key(&tx.id), Self::serialize(tx)?);
        batch.put_cf(&self.cf(cf::TRANSACTIONS_BY_USER)?, keys::user_transaction_key(&account.user_id, &tx.id), []);
        Ok(())
    }

    /// Get a column family handle.
    fn cf(&self, name: &str) -> Result<Arc<BoundColumnFamily<'_>>> {
        self.db
            .cf_handle(name)
            .ok_or_else(|| StoreError::Database(format!("column family not found: {name}")))
    }

    /// Serialize a value using CBOR.
    fn serialize<T: serde::Serialize>(value: &T) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        ciborium::into_writer(value, &mut buf)
            .map_err(|e| StoreError::Serialization(e.to_string()))?;
        Ok(buf)
    }

    /// Deserialize a value from CBOR.
    fn deserialize<T: serde::de::DeserializeOwned>(data: &[u8]) -> Result<T> {
        ciborium::from_reader(data).map_err(|e| StoreError::Serialization(e.to_string()))
    }
}

impl Store for RocksStore {
    // =========================================================================
    // Account Operations
    // =========================================================================

    fn create_account(&self, account: &Account) -> Result<bool> {
        let _guard = self.lock_balance()?;
        if self.get_account(&account.user_id)?.is_some() {
            return Ok(false);
        }
        let cf = self.cf(cf::ACCOUNTS)?;
        let key = keys::account_key(&account.user_id);
        let value = Self::serialize(account)?;

        self.db
            .put_cf(&cf, key, value)
            .map_err(|e| StoreError::Database(e.to_string()))?;

        Ok(true)
    }

    // The balance lock serializes this read-modify-write with every balance
    // change, so the stored balance it rewrites is always the current one.
    fn update_account(&self, user_id: &UserId, patch: &AccountPatch) -> Result<Account> {
        let _guard = self.lock_balance()?;
        let mut account = self
            .get_account(user_id)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "account",
                id: user_id.to_string(),
            })?;
        patch.apply(&mut account, chrono::Utc::now());
        self.db
            .put_cf(
                &self.cf(cf::ACCOUNTS)?,
                keys::account_key(user_id),
                Self::serialize(&account)?,
            )
            .map_err(|e| StoreError::Database(e.to_string()))?;
        Ok(account)
    }

    fn get_account(&self, user_id: &UserId) -> Result<Option<Account>> {
        let cf = self.cf(cf::ACCOUNTS)?;
        let key = keys::account_key(user_id);

        self.db
            .get_cf(&cf, key)
            .map_err(|e| StoreError::Database(e.to_string()))?
            .map(|data| Self::deserialize(&data))
            .transpose()
    }

    fn find_account_by_stripe_customer(&self, _customer_id: &str) -> Result<Option<Account>> {
        // RocksDB backend does not index by stripe_customer_id.
        // This is only used as a webhook fallback and production uses PgStore.
        Ok(None)
    }

    fn delete_account(&self, user_id: &UserId) -> Result<()> {
        let _guard = self.lock_balance()?;
        let cf = self.cf(cf::ACCOUNTS)?;
        let key = keys::account_key(user_id);

        // Check if account exists
        if self.get_account(user_id)?.is_none() {
            return Err(StoreError::NotFound {
                entity: "Account",
                id: user_id.to_string(),
            });
        }

        self.db
            .delete_cf(&cf, key)
            .map_err(|e| StoreError::Database(e.to_string()))?;

        Ok(())
    }

    /// Update the balance without a ledger entry (deprecated).
    #[allow(deprecated)] // Implementing deprecated trait method
    fn update_balance(&self, user_id: &UserId, delta_cents: i64) -> Result<i64> {
        let _guard = self.lock_balance()?;
        let cf = self.cf(cf::ACCOUNTS)?;
        let key = keys::account_key(user_id);

        // Get current account
        let mut account = self.get_account(user_id)?.ok_or(StoreError::NotFound {
            entity: "Account",
            id: user_id.to_string(),
        })?;

        // Update balance
        account.balance_cents = Self::checked_credit(account.balance_cents, delta_cents)?;
        account.updated_at = chrono::Utc::now();

        if delta_cents < 0 {
            account.lifetime_used_cents = account.lifetime_used_cents.checked_sub(delta_cents)
                .ok_or_else(|| StoreError::Database("usage total overflow".into()))?;
        }

        let value = Self::serialize(&account)?;
        self.db
            .put_cf(&cf, key, value)
            .map_err(|e| StoreError::Database(e.to_string()))?;

        Ok(account.balance_cents)
    }

    // =========================================================================
    // Transaction Operations
    // =========================================================================

    fn put_transaction(&self, transaction: &CreditTransaction) -> Result<()> {
        let cf_tx = self.cf(cf::TRANSACTIONS)?;
        let cf_by_user = self.cf(cf::TRANSACTIONS_BY_USER)?;

        let tx_key = keys::transaction_key(&transaction.id);
        let user_tx_key = keys::user_transaction_key(&transaction.user_id, &transaction.id);
        let value = Self::serialize(transaction)?;

        let mut batch = WriteBatch::default();
        batch.put_cf(&cf_tx, &tx_key, &value);
        batch.put_cf(&cf_by_user, &user_tx_key, []); // Index entry (empty value)

        self.db
            .write(batch)
            .map_err(|e| StoreError::Database(e.to_string()))?;

        Ok(())
    }

    fn get_transaction(&self, transaction_id: &TransactionId) -> Result<Option<CreditTransaction>> {
        let cf = self.cf(cf::TRANSACTIONS)?;
        let key = keys::transaction_key(transaction_id);

        self.db
            .get_cf(&cf, key)
            .map_err(|e| StoreError::Database(e.to_string()))?
            .map(|data| Self::deserialize(&data))
            .transpose()
    }

    fn list_transactions_by_user(
        &self,
        user_id: &UserId,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<CreditTransaction>> {
        let cf_by_user = self.cf(cf::TRANSACTIONS_BY_USER)?;
        let prefix = keys::user_transactions_prefix(user_id);

        let mut transactions = Vec::new();
        let mut skipped = 0;

        // Create an upper bound key by appending 0xFF bytes to the prefix
        // This ensures we start just past the last possible transaction for this user
        let mut upper_bound = prefix.clone();
        upper_bound.extend([0xFF; 16]); // Max ULID bytes

        // Iterate in reverse order (newest first) starting from the upper bound
        let iter = self.db.iterator_cf(
            &cf_by_user,
            IteratorMode::From(&upper_bound, rocksdb::Direction::Reverse),
        );

        // Iterate directly in reverse - no need to collect and reverse
        for item in iter {
            let (key, _) = item.map_err(|e| StoreError::Database(e.to_string()))?;

            // Stop if we've moved past this user's keys
            if !key.starts_with(&prefix) {
                break;
            }

            // Handle pagination offset
            if skipped < offset {
                skipped += 1;
                continue;
            }

            // Stop once we have enough
            if transactions.len() >= limit {
                break;
            }

            let tx_id = keys::extract_transaction_id_from_user_key(&key)?;
            if let Some(tx) = self.get_transaction(&tx_id)? {
                transactions.push(tx);
            }
        }

        Ok(transactions)
    }

    fn sum_monthly_allowance_since(
        &self,
        user_id: &UserId,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<i64> {
        let cf_by_user = self.cf(cf::TRANSACTIONS_BY_USER)?;
        let prefix = keys::user_transactions_prefix(user_id);

        let mut upper_bound = prefix.clone();
        upper_bound.extend([0xFF; 16]);

        let iter = self.db.iterator_cf(
            &cf_by_user,
            IteratorMode::From(&upper_bound, rocksdb::Direction::Reverse),
        );

        let mut total: i64 = 0;
        for item in iter {
            let (key, _) = item.map_err(|e| StoreError::Database(e.to_string()))?;
            if !key.starts_with(&prefix) {
                break;
            }

            let tx_id = keys::extract_transaction_id_from_user_key(&key)?;
            if let Some(tx) = self.get_transaction(&tx_id)? {
                if tx.created_at < since {
                    break;
                }
                if tx.transaction_type == z_billing_core::TransactionType::MonthlyAllowance {
                    total += tx.amount_cents;
                }
            }
        }

        Ok(total)
    }

    fn has_referral_bonus(&self, user_id: &UserId) -> Result<bool> {
        let cf_by_user = self.cf(cf::TRANSACTIONS_BY_USER)?;
        let prefix = keys::user_transactions_prefix(user_id);

        let mut upper_bound = prefix.clone();
        upper_bound.extend([0xFF; 16]);

        let iter = self.db.iterator_cf(
            &cf_by_user,
            IteratorMode::From(&upper_bound, rocksdb::Direction::Reverse),
        );

        for item in iter {
            let (key, _) = item.map_err(|e| StoreError::Database(e.to_string()))?;
            if !key.starts_with(&prefix) {
                break;
            }

            let tx_id = keys::extract_transaction_id_from_user_key(&key)?;
            if let Some(tx) = self.get_transaction(&tx_id)? {
                if tx.transaction_type == z_billing_core::TransactionType::ReferralBonus {
                    return Ok(true);
                }
            }
        }

        Ok(false)
    }

    // =========================================================================
    // Usage Event Operations
    // =========================================================================

    fn has_usage_event(&self, event_id: &str) -> Result<bool> {
        let cf = self.cf(cf::USAGE_EVENTS)?;
        let key = keys::usage_event_key(event_id);

        let exists = self
            .db
            .get_cf(&cf, key)
            .map_err(|e| StoreError::Database(e.to_string()))?
            .is_some();

        Ok(exists)
    }

    fn put_usage_event(&self, event: &UsageEvent) -> Result<()> {
        let cf = self.cf(cf::USAGE_EVENTS)?;
        let key = keys::usage_event_key(&event.event_id);
        let value = Self::serialize(event)?;

        self.db
            .put_cf(&cf, key, value)
            .map_err(|e| StoreError::Database(e.to_string()))?;

        Ok(())
    }

    fn get_usage_event(&self, event_id: &str) -> Result<Option<UsageEvent>> {
        let cf = self.cf(cf::USAGE_EVENTS)?;
        let key = keys::usage_event_key(event_id);

        self.db
            .get_cf(&cf, key)
            .map_err(|e| StoreError::Database(e.to_string()))?
            .map(|data| Self::deserialize(&data))
            .transpose()
    }

    // =========================================================================
    // Webhook Idempotency
    // =========================================================================

    fn has_webhook_event(&self, event_id: &str) -> Result<bool> {
        let key = format!("webhook:{event_id}");
        self.has_usage_event(&key)
    }

    fn record_webhook_event(&self, event_id: &str, source: &str) -> Result<()> {
        let key = format!("webhook:{event_id}");
        let cf = self.cf(cf::USAGE_EVENTS)?;
        let value = serde_json::json!({
            "source": source,
            "recorded_at": chrono::Utc::now().to_rfc3339()
        });
        self.db
            .put_cf(&cf, key.as_bytes(), value.to_string().as_bytes())
            .map_err(|e| StoreError::Database(e.to_string()))
    }

    // =========================================================================
    // Compound Operations
    // =========================================================================

    fn settle_native_checkout(
        &self,
        session_id: &str,
        user_id: &UserId,
        amount_cents: i64,
        description: String,
    ) -> Result<Option<CreditTransaction>> {
        if session_id.is_empty() || amount_cents <= 0 {
            return Err(StoreError::Database("invalid checkout session or credit amount".into()));
        }
        let _guard = self.lock_balance()?;
        // Use the default column family, separate from usage and webhook event IDs.
        let claim = format!("native:stripe:checkout:{session_id}");
        if self.db.get(claim.as_bytes()).map_err(|e| StoreError::Database(e.to_string()))?.is_some() {
            return Ok(None);
        }
        let mut account = self.get_account(user_id)?.ok_or_else(|| StoreError::NotFound {
            entity: "Account",
            id: user_id.to_string(),
        })?;
        account.balance_cents = Self::checked_credit(account.balance_cents, amount_cents)?;
        account.lifetime_purchased_cents = Self::checked_credit(account.lifetime_purchased_cents, amount_cents)?;
        account.updated_at = chrono::Utc::now();
        let tx = CreditTransaction::purchase(*user_id, amount_cents, account.balance_cents, description);
        let mut batch = WriteBatch::default();
        batch.put(claim.as_bytes(), keys::transaction_key(&tx.id));
        self.stage_account_transaction(&mut batch, &account, &tx)?;
        self.db.write(batch).map_err(|e| StoreError::Database(e.to_string()))?;
        Ok(Some(tx))
    }

    fn process_usage(&self, event: &UsageEvent, transaction: &CreditTransaction) -> Result<i64> {
        let _guard = self.lock_balance()?;
        // Check for duplicate event
        if self.has_usage_event(&event.event_id)? {
            return Err(StoreError::DuplicateEvent {
                event_id: event.event_id.clone(),
            });
        }

        // Get current account
        let mut account = self
            .get_account(&event.user_id)?
            .ok_or(StoreError::NotFound {
                entity: "Account",
                id: event.user_id.to_string(),
            })?;

        // Check sufficient balance
        if account.balance_cents < event.cost_cents {
            return Err(StoreError::InsufficientCredits {
                balance: account.balance_cents,
                required: event.cost_cents,
            });
        }

        account.balance_cents = account.balance_cents.checked_sub(event.cost_cents)
            .ok_or_else(|| StoreError::Database("credit balance overflow".into()))?;
        account.lifetime_used_cents = Self::checked_credit(account.lifetime_used_cents, event.cost_cents)?;
        account.updated_at = chrono::Utc::now();

        let mut tx = transaction.clone();
        tx.balance_after_cents = account.balance_cents;
        let mut batch = WriteBatch::default();
        self.stage_account_transaction(&mut batch, &account, &tx)?;
        batch.put_cf(&self.cf(cf::USAGE_EVENTS)?, keys::usage_event_key(&event.event_id), Self::serialize(event)?);

        self.db
            .write(batch)
            .map_err(|e| StoreError::Database(e.to_string()))?;

        Ok(account.balance_cents)
    }

    fn add_credits(
        &self,
        user_id: &UserId,
        amount_cents: i64,
        transaction: &CreditTransaction,
    ) -> Result<i64> {
        let _guard = self.lock_balance()?;
        let mut account = self.get_account(user_id)?.ok_or(StoreError::NotFound {
            entity: "Account",
            id: user_id.to_string(),
        })?;

        account.balance_cents = Self::checked_credit(account.balance_cents, amount_cents)?;
        account.updated_at = chrono::Utc::now();

        // Track lifetime stats based on transaction type
        match transaction.transaction_type {
            z_billing_core::TransactionType::Purchase
            | z_billing_core::TransactionType::AutoRefill => {
                account.lifetime_purchased_cents = Self::checked_credit(account.lifetime_purchased_cents, amount_cents)?;
            }
            z_billing_core::TransactionType::SubscriptionGrant
            | z_billing_core::TransactionType::Bonus => {
                account.lifetime_granted_cents = Self::checked_credit(account.lifetime_granted_cents, amount_cents)?;
            }
            _ => {}
        }

        let mut tx = transaction.clone();
        tx.balance_after_cents = account.balance_cents;
        let mut batch = WriteBatch::default();
        self.stage_account_transaction(&mut batch, &account, &tx)?;

        self.db
            .write(batch)
            .map_err(|e| StoreError::Database(e.to_string()))?;

        Ok(account.balance_cents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use z_billing_core::{CreditTransaction, UsageEvent, UsageMetric, UsageSource};

    fn create_test_store() -> (RocksStore, TempDir) {
        let dir = TempDir::new().unwrap();
        let store = RocksStore::open(dir.path()).unwrap();
        (store, dir)
    }

    #[test]
    fn racing_checkout_sessions_and_credits() {
        let (store, _dir) = create_test_store();
        let user = UserId::generate();
        store.create_account(&Account::new(user)).unwrap();
        let start = std::sync::Barrier::new(12);
        std::thread::scope(|scope| {
            for i in 0..12 {
                let (store, start) = (&store, &start);
                scope.spawn(move || {
                    start.wait();
                    if i < 8 {
                        // Two deliveries for each of four distinct sessions.
                        store.settle_native_checkout(&format!("cs_{}", i % 4), &user, 1, "checkout".into()).unwrap();
                    } else {
                        let tx = CreditTransaction::purchase(user, 1, 0, "other purchase".into());
                        store.add_credits(&user, 1, &tx).unwrap();
                    }
                });
            }
        });
        let account = store.get_account(&user).unwrap().unwrap();
        assert_eq!((account.balance_cents, account.lifetime_purchased_cents), (8, 8));
        let mut balances: Vec<_> = store.list_transactions_by_user(&user, 16, 0).unwrap().into_iter().map(|tx| tx.balance_after_cents).collect();
        balances.sort_unstable();
        assert_eq!(balances, (1..=8).collect::<Vec<_>>());
    }

    #[test]
    fn checkout_claim_survives_reopen_and_is_global() {
        let (store, dir) = create_test_store();
        let user = UserId::generate();
        let other = UserId::generate();
        for id in [user, other] {
            store.create_account(&Account::new(id)).unwrap();
        }
        let tx = store.settle_native_checkout("cs_paid", &user, 25, "checkout".into()).unwrap().unwrap();
        drop(store);
        let store = RocksStore::open(dir.path()).unwrap();
        for id in [user, other] {
            assert!(store.settle_native_checkout("cs_paid", &id, 50, "replay".into()).unwrap().is_none());
        }
        assert_eq!(store.get_account(&user).unwrap().unwrap().balance_cents, 25);
        assert_eq!(store.get_account(&other).unwrap().unwrap().balance_cents, 0);
        let ledger = store.list_transactions_by_user(&user, 10, 0).unwrap();
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0].id, tx.id);
        assert!(store.list_transactions_by_user(&other, 10, 0).unwrap().is_empty());
    }

    #[test]
    fn failed_checkout_leaves_session_available() {
        let (store, _dir) = create_test_store();
        let user = UserId::generate();
        let settle = || store.settle_native_checkout("cs_retry", &user, 1, "retry".into());
        assert!(matches!(settle(), Err(StoreError::NotFound { .. })));
        for (balance, purchased) in [(i64::MAX, 0), (0, i64::MAX)] {
            let mut account = Account::new(user);
            account.balance_cents = balance;
            account.lifetime_purchased_cents = purchased;
            let _ = store.delete_account(&user);
            assert!(store.create_account(&account).unwrap());
            assert!(settle().is_err());
            let account = store.get_account(&user).unwrap().unwrap();
            assert_eq!((account.balance_cents, account.lifetime_purchased_cents), (balance, purchased));
            assert!(store.list_transactions_by_user(&user, 10, 0).unwrap().is_empty());
        }
        store.delete_account(&user).unwrap();
        store.create_account(&Account::new(user)).unwrap();
        assert_eq!(settle().unwrap().unwrap().balance_after_cents, 1);
    }

    #[test]
    fn create_account_never_overwrites_existing_account() {
        let (store, _dir) = create_test_store();
        let user = UserId::generate();
        assert!(store.create_account(&Account::new(user)).unwrap());
        let tx = CreditTransaction::purchase(user, 40, 40, "purchase".into());
        store.add_credits(&user, 40, &tx).unwrap();

        let mut stale = Account::new(user);
        stale.stripe_customer_id = Some("cus_stale".into());
        assert!(!store.create_account(&stale).unwrap());

        let account = store.get_account(&user).unwrap().unwrap();
        assert_eq!(
            (account.balance_cents, account.stripe_customer_id),
            (40, None)
        );
    }

    #[test]
    fn update_account_keeps_balance_from_concurrent_credits() {
        let (store, _dir) = create_test_store();
        let user = UserId::generate();
        store.create_account(&Account::new(user)).unwrap();
        // The patch is built before the credit lands, like a handler that read early.
        let patch = AccountPatch {
            auto_refill: Some(Some(z_billing_core::AutoRefill::default())),
            ..AccountPatch::default()
        };
        let tx = CreditTransaction::purchase(user, 25, 25, "purchase".into());
        store.add_credits(&user, 25, &tx).unwrap();

        let updated = store.update_account(&user, &patch).unwrap();

        assert_eq!(
            (updated.balance_cents, updated.lifetime_purchased_cents),
            (25, 25)
        );
        assert!(updated.auto_refill.is_some());
        assert!(matches!(
            store.update_account(&UserId::generate(), &patch),
            Err(StoreError::NotFound { .. })
        ));
    }

    #[test]
    fn account_crud() {
        let (store, _dir) = create_test_store();
        let user_id = UserId::generate();
        let mut account = Account::new(user_id);
        account.balance_cents = 5000;

        // Create
        store.create_account(&account).unwrap();

        // Read
        let retrieved = store.get_account(&user_id).unwrap().unwrap();
        assert_eq!(retrieved.balance_cents, 5000);

        // Update balance
        let new_balance = store.update_balance(&user_id, -100).unwrap();
        assert_eq!(new_balance, 4900);

        let updated = store.get_account(&user_id).unwrap().unwrap();
        assert_eq!(updated.balance_cents, 4900);
        assert_eq!(updated.lifetime_used_cents, 100);

        // Delete
        store.delete_account(&user_id).unwrap();
        assert!(store.get_account(&user_id).unwrap().is_none());
    }

    #[test]
    fn transaction_operations() {
        let (store, _dir) = create_test_store();
        let user_id = UserId::generate();

        // Create account first
        let account = Account::new(user_id);
        store.create_account(&account).unwrap();

        // Create and store transactions with a delay to ensure different ULID timestamps
        // (ULIDs are generated at creation time, not storage time)
        let tx1 = CreditTransaction::purchase(user_id, 5000, 5000, "Purchase 1".into());
        store.put_transaction(&tx1).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(2)); // Ensure different ULIDs

        let tx2 = CreditTransaction::purchase(user_id, 2500, 7500, "Purchase 2".into());
        store.put_transaction(&tx2).unwrap();

        // Get single transaction
        let retrieved = store.get_transaction(&tx1.id).unwrap().unwrap();
        assert_eq!(retrieved.amount_cents, 5000);

        // List transactions (newest first)
        let transactions = store.list_transactions_by_user(&user_id, 10, 0).unwrap();
        assert_eq!(transactions.len(), 2);
        assert_eq!(transactions[0].description, "Purchase 2"); // Newest first
        assert_eq!(transactions[1].description, "Purchase 1");

        // Pagination
        let page1 = store.list_transactions_by_user(&user_id, 1, 0).unwrap();
        let page2 = store.list_transactions_by_user(&user_id, 1, 1).unwrap();
        assert_eq!(page1.len(), 1);
        assert_eq!(page2.len(), 1);
        assert_eq!(page1[0].description, "Purchase 2");
        assert_eq!(page2[0].description, "Purchase 1");
    }

    #[test]
    fn usage_event_idempotency() {
        let (store, _dir) = create_test_store();
        let user_id = UserId::generate();

        // Create account with balance
        let mut account = Account::new(user_id);
        account.balance_cents = 1000;
        store.create_account(&account).unwrap();

        let event = UsageEvent {
            event_id: "evt_123".to_string(),
            user_id,
            agent_id: None,
            source: UsageSource::AuraRuntime,
            metric: UsageMetric::ApiCalls {
                endpoint: "test".to_string(),
            },
            quantity: 1.0,
            cost_cents: 10,
            timestamp: chrono::Utc::now(),
            metadata: serde_json::Value::Null,
        };

        let tx =
            CreditTransaction::usage(user_id, 10, 990, "API call".into(), serde_json::json!({}));

        // First call should succeed
        let balance = store.process_usage(&event, &tx).unwrap();
        assert_eq!(balance, 990);

        // Second call should fail with duplicate error
        let result = store.process_usage(&event, &tx);
        assert!(matches!(result, Err(StoreError::DuplicateEvent { .. })));
    }

    #[test]
    fn insufficient_credits() {
        let (store, _dir) = create_test_store();
        let user_id = UserId::generate();

        // Create account with low balance
        let mut account = Account::new(user_id);
        account.balance_cents = 5;
        store.create_account(&account).unwrap();

        let event = UsageEvent {
            event_id: "evt_456".to_string(),
            user_id,
            agent_id: None,
            source: UsageSource::AuraRuntime,
            metric: UsageMetric::ApiCalls {
                endpoint: "test".to_string(),
            },
            quantity: 1.0,
            cost_cents: 100, // More than balance
            timestamp: chrono::Utc::now(),
            metadata: serde_json::Value::Null,
        };

        let tx =
            CreditTransaction::usage(user_id, 100, 0, "API call".into(), serde_json::json!({}));

        let result = store.process_usage(&event, &tx);
        assert!(matches!(
            result,
            Err(StoreError::InsufficientCredits {
                balance: 5,
                required: 100
            })
        ));
    }

    #[test]
    fn add_credits_with_transaction() {
        let (store, _dir) = create_test_store();
        let user_id = UserId::generate();

        // Create account
        let account = Account::new(user_id);
        store.create_account(&account).unwrap();

        // Add credits
        let tx = CreditTransaction::purchase(user_id, 5000, 5000, "Purchase $50".into());
        let balance = store.add_credits(&user_id, 5000, &tx).unwrap();
        assert_eq!(balance, 5000);

        // Verify account updated
        let account = store.get_account(&user_id).unwrap().unwrap();
        assert_eq!(account.balance_cents, 5000);
        assert_eq!(account.lifetime_purchased_cents, 5000);

        // Verify transaction recorded
        let transactions = store.list_transactions_by_user(&user_id, 10, 0).unwrap();
        assert_eq!(transactions.len(), 1);
    }

    #[test]
    fn has_referral_bonus_returns_false_when_none_exists() {
        let (store, _dir) = create_test_store();
        let user_id = UserId::generate();
        store.create_account(&Account::new(user_id)).unwrap();

        // Other transaction types should not count.
        let tx = CreditTransaction::purchase(user_id, 5000, 5000, "Purchase".into());
        store.put_transaction(&tx).unwrap();

        assert!(!store.has_referral_bonus(&user_id).unwrap());
    }

    #[test]
    fn has_referral_bonus_returns_true_when_one_exists() {
        let (store, _dir) = create_test_store();
        let user_id = UserId::generate();
        store.create_account(&Account::new(user_id)).unwrap();

        let tx = CreditTransaction::referral_bonus(
            user_id,
            500,
            500,
            "Referral bonus — invited by abc".into(),
        );
        store.put_transaction(&tx).unwrap();

        assert!(store.has_referral_bonus(&user_id).unwrap());
    }

    #[test]
    fn has_referral_bonus_scoped_per_user() {
        let (store, _dir) = create_test_store();
        let user_with = UserId::generate();
        let user_without = UserId::generate();
        store.create_account(&Account::new(user_with)).unwrap();
        store.create_account(&Account::new(user_without)).unwrap();

        let tx = CreditTransaction::referral_bonus(
            user_with,
            500,
            500,
            "Referral bonus".into(),
        );
        store.put_transaction(&tx).unwrap();

        assert!(store.has_referral_bonus(&user_with).unwrap());
        assert!(!store.has_referral_bonus(&user_without).unwrap());
    }
}
