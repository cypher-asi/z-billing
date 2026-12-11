//! In-memory storage implementation.
//!
//! `MemoryStore` keeps every record in process memory behind one mutex, so
//! each operation, including the compound ones, is atomic and isolated. It
//! follows the [`Store`] contract (same errors, lifetime-total bookkeeping and
//! newest-first transaction order as `PgStore`) and exists so the service's
//! HTTP tests run without a `PostgreSQL` server. Nothing is persisted.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard};

use z_billing_core::{
    Account, AccountPatch, CreditTransaction, TransactionId, TransactionType, UsageEvent, UserId,
};

use crate::error::{Result, StoreError};
use crate::Store;

mod catalog;

type IdBytes = [u8; 16];

/// Everything the store holds. Guarded as a whole by `MemoryStore::state`.
#[derive(Default)]
struct State {
    accounts: HashMap<UserId, Account>,
    transactions: HashMap<IdBytes, CreditTransaction>,
    /// `(user_id, transaction_id)` pairs. Transaction ids are ULIDs, so
    /// iterating one user's range in reverse yields newest first.
    transactions_by_user: BTreeSet<(IdBytes, IdBytes)>,
    usage_events: HashMap<String, UsageEvent>,
    /// Webhook event id to the source that delivered it.
    webhook_events: HashMap<String, String>,
    /// Settled Stripe checkout session ids, global across users.
    checkout_claims: HashMap<String, TransactionId>,
    /// The billing catalog, seeded like the migration.
    catalog: catalog::CatalogState,
}

impl State {
    fn account(&self, user_id: &UserId) -> Result<Account> {
        self.accounts.get(user_id).cloned().ok_or_else(|| StoreError::NotFound {
            entity: "Account",
            id: user_id.to_string(),
        })
    }

    fn put_transaction(&mut self, tx: &CreditTransaction) {
        let id = tx.id.to_bytes();
        self.transactions.insert(id, tx.clone());
        self.transactions_by_user.insert((*tx.user_id.as_bytes(), id));
    }

    /// Store the account and its ledger entry together.
    fn commit(&mut self, account: Account, tx: &CreditTransaction) {
        self.put_transaction(tx);
        self.accounts.insert(account.user_id, account);
    }

    /// The user's transactions, newest first.
    fn user_transactions<'a>(
        &'a self,
        user_id: &UserId,
    ) -> impl Iterator<Item = &'a CreditTransaction> + 'a {
        let user = *user_id.as_bytes();
        self.transactions_by_user
            .range((user, [0; 16])..=(user, [0xFF; 16]))
            .rev()
            .filter_map(|(_, id)| self.transactions.get(id))
    }
}

/// In-memory implementation of [`Store`], for tests and local development.
#[derive(Default)]
pub struct MemoryStore {
    state: Mutex<State>,
}

impl MemoryStore {
    /// Create an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| StoreError::Database("memory store lock poisoned".into()))
    }

    fn checked_credit(current: i64, amount: i64) -> Result<i64> {
        current
            .checked_add(amount)
            .ok_or_else(|| StoreError::Database("credit total overflow".into()))
    }
}

impl Store for MemoryStore {
    fn catalog(&self) -> Option<&dyn crate::Catalog> {
        Some(self)
    }

    fn create_account(&self, account: &Account) -> Result<bool> {
        let mut state = self.lock()?;
        if state.accounts.contains_key(&account.user_id) {
            return Ok(false);
        }
        state.accounts.insert(account.user_id, account.clone());
        Ok(true)
    }

    fn update_account(&self, user_id: &UserId, patch: &AccountPatch) -> Result<Account> {
        let mut state = self.lock()?;
        let mut account = state.account(user_id)?;
        patch.apply(&mut account, chrono::Utc::now());
        state.accounts.insert(*user_id, account.clone());
        Ok(account)
    }

    fn get_account(&self, user_id: &UserId) -> Result<Option<Account>> {
        Ok(self.lock()?.accounts.get(user_id).cloned())
    }

    fn find_account_by_stripe_customer(&self, customer_id: &str) -> Result<Option<Account>> {
        Ok(self
            .lock()?
            .accounts
            .values()
            .find(|account| account.stripe_customer_id.as_deref() == Some(customer_id))
            .cloned())
    }

    fn delete_account(&self, user_id: &UserId) -> Result<()> {
        self.lock()?
            .accounts
            .remove(user_id)
            .map(|_| ())
            .ok_or_else(|| StoreError::NotFound {
                entity: "Account",
                id: user_id.to_string(),
            })
    }

    #[allow(deprecated)] // Implementing deprecated trait method
    fn update_balance(&self, user_id: &UserId, delta_cents: i64) -> Result<i64> {
        let mut state = self.lock()?;
        let mut account = state.account(user_id)?;
        account.balance_cents = Self::checked_credit(account.balance_cents, delta_cents)?;
        account.updated_at = chrono::Utc::now();
        if delta_cents < 0 {
            account.lifetime_used_cents = account
                .lifetime_used_cents
                .checked_sub(delta_cents)
                .ok_or_else(|| StoreError::Database("usage total overflow".into()))?;
        }
        let balance = account.balance_cents;
        state.accounts.insert(*user_id, account);
        Ok(balance)
    }

    fn put_transaction(&self, transaction: &CreditTransaction) -> Result<()> {
        self.lock()?.put_transaction(transaction);
        Ok(())
    }

    fn get_transaction(&self, transaction_id: &TransactionId) -> Result<Option<CreditTransaction>> {
        Ok(self.lock()?.transactions.get(&transaction_id.to_bytes()).cloned())
    }

    fn list_transactions_by_user(
        &self,
        user_id: &UserId,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<CreditTransaction>> {
        let state = self.lock()?;
        Ok(state
            .user_transactions(user_id)
            .skip(offset)
            .take(limit)
            .cloned()
            .collect())
    }

    fn sum_monthly_allowance_since(
        &self,
        user_id: &UserId,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<i64> {
        let state = self.lock()?;
        Ok(state
            .user_transactions(user_id)
            .take_while(|tx| tx.created_at >= since)
            .filter(|tx| tx.transaction_type == TransactionType::MonthlyAllowance)
            .map(|tx| tx.amount_cents)
            .sum())
    }

    fn has_referral_bonus(&self, user_id: &UserId) -> Result<bool> {
        Ok(self
            .lock()?
            .user_transactions(user_id)
            .any(|tx| tx.transaction_type == TransactionType::ReferralBonus))
    }

    fn has_usage_event(&self, event_id: &str) -> Result<bool> {
        Ok(self.lock()?.usage_events.contains_key(event_id))
    }

    fn put_usage_event(&self, event: &UsageEvent) -> Result<()> {
        self.lock()?.usage_events.insert(event.event_id.clone(), event.clone());
        Ok(())
    }

    fn get_usage_event(&self, event_id: &str) -> Result<Option<UsageEvent>> {
        Ok(self.lock()?.usage_events.get(event_id).cloned())
    }

    fn has_webhook_event(&self, event_id: &str) -> Result<bool> {
        Ok(self.lock()?.webhook_events.contains_key(event_id))
    }

    fn record_webhook_event(&self, event_id: &str, source: &str) -> Result<()> {
        self.lock()?.webhook_events.insert(event_id.to_owned(), source.to_owned());
        Ok(())
    }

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
        let mut state = self.lock()?;
        if state.checkout_claims.contains_key(session_id) {
            return Ok(None);
        }
        let mut account = state.account(user_id)?;
        account.balance_cents = Self::checked_credit(account.balance_cents, amount_cents)?;
        account.lifetime_purchased_cents =
            Self::checked_credit(account.lifetime_purchased_cents, amount_cents)?;
        account.updated_at = chrono::Utc::now();
        let tx =
            CreditTransaction::purchase(*user_id, amount_cents, account.balance_cents, description);
        state.checkout_claims.insert(session_id.to_owned(), tx.id);
        state.commit(account, &tx);
        Ok(Some(tx))
    }

    fn process_usage(&self, event: &UsageEvent, transaction: &CreditTransaction) -> Result<i64> {
        let mut state = self.lock()?;
        if state.usage_events.contains_key(&event.event_id) {
            return Err(StoreError::DuplicateEvent { event_id: event.event_id.clone() });
        }
        let mut account = state.account(&event.user_id)?;
        if account.balance_cents < event.cost_cents {
            return Err(StoreError::InsufficientCredits {
                balance: account.balance_cents,
                required: event.cost_cents,
            });
        }
        account.balance_cents = account
            .balance_cents
            .checked_sub(event.cost_cents)
            .ok_or_else(|| StoreError::Database("credit balance overflow".into()))?;
        account.lifetime_used_cents =
            Self::checked_credit(account.lifetime_used_cents, event.cost_cents)?;
        account.updated_at = chrono::Utc::now();

        let mut tx = transaction.clone();
        tx.balance_after_cents = account.balance_cents;
        let balance = account.balance_cents;
        state.commit(account, &tx);
        state.usage_events.insert(event.event_id.clone(), event.clone());
        Ok(balance)
    }

    fn add_credits(
        &self,
        user_id: &UserId,
        amount_cents: i64,
        transaction: &CreditTransaction,
    ) -> Result<i64> {
        let mut state = self.lock()?;
        let mut account = state.account(user_id)?;
        account.balance_cents = Self::checked_credit(account.balance_cents, amount_cents)?;
        account.updated_at = chrono::Utc::now();
        match transaction.transaction_type {
            TransactionType::Purchase | TransactionType::AutoRefill => {
                account.lifetime_purchased_cents =
                    Self::checked_credit(account.lifetime_purchased_cents, amount_cents)?;
            }
            TransactionType::SubscriptionGrant | TransactionType::Bonus => {
                account.lifetime_granted_cents =
                    Self::checked_credit(account.lifetime_granted_cents, amount_cents)?;
            }
            _ => {}
        }

        let mut tx = transaction.clone();
        tx.balance_after_cents = account.balance_cents;
        let balance = account.balance_cents;
        state.commit(account, &tx);
        Ok(balance)
    }
}

#[cfg(test)]
mod tests;
