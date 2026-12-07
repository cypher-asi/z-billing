//! `RocksDB` storage layer for zpay.
//!
//! This crate provides persistent storage for accounts, transactions, and usage events
//! using `RocksDB` with column families for efficient indexing.
//!
//! # Architecture
//!
//! The storage uses the following column families:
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

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![warn(clippy::all)]
#![warn(clippy::pedantic)]

pub mod error;
pub mod postgres;

#[cfg(feature = "rocksdb-backend")]
pub mod keys;
#[cfg(feature = "rocksdb-backend")]
pub mod rocks;
#[cfg(feature = "rocksdb-backend")]
pub mod schema;

pub use error::{Result, StoreError};
pub use postgres::PgStore;

#[cfg(feature = "rocksdb-backend")]
pub use rocks::RocksStore;

use z_billing_core::{Account, AccountPatch, CreditTransaction, TransactionId, UsageEvent, UserId};

/// The storage trait defining all database operations.
///
/// This trait abstracts the storage layer, allowing for different implementations
/// (e.g., `RocksDB`, in-memory for testing).
pub trait Store: Send + Sync {
    /// PostgreSQL connection for transactional payments compatibility operations.
    fn payments_pool(&self) -> Option<&sqlx::PgPool> {
        None
    }

    // =========================================================================
    // Account Operations
    // =========================================================================

    /// Insert the account if none exists for its user; never touch an existing one.
    ///
    /// Returns true only if this call inserted the account. Because an existing
    /// row is left alone, this cannot overwrite a balance or lifetime total.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn create_account(&self, account: &Account) -> Result<bool>;

    /// Set only the fields named in `patch` (and `updated_at`) on an existing
    /// account, returning the account as stored afterwards.
    ///
    /// Balance and lifetime totals are never written by this call; they change
    /// only through [`Self::add_credits`] and [`Self::process_usage`].
    ///
    /// # Errors
    ///
    /// Returns `StoreError::NotFound` if the account doesn't exist.
    fn update_account(&self, user_id: &UserId, patch: &AccountPatch) -> Result<Account>;

    /// Get the account, creating it with a zero balance if it doesn't exist.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn get_or_create_account(&self, user_id: &UserId) -> Result<Account> {
        self.create_account(&Account::new(*user_id))?;
        self.get_account(user_id)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "account",
                id: user_id.to_string(),
            })
    }

    /// Get an account by user ID.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn get_account(&self, user_id: &UserId) -> Result<Option<Account>>;

    /// Find an account by its Stripe customer ID.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn find_account_by_stripe_customer(&self, customer_id: &str) -> Result<Option<Account>>;

    /// Delete an account by user ID.
    ///
    /// # Errors
    ///
    /// Returns `StoreError::NotFound` if the account doesn't exist.
    fn delete_account(&self, user_id: &UserId) -> Result<()>;

    /// Update account balance by delta.
    ///
    /// Returns the new balance after the update.
    ///
    /// # Warning
    ///
    /// This operation is NOT atomic under concurrent access and bypasses the
    /// transaction audit trail. For production use, prefer [`Self::add_credits`]
    /// or [`Self::process_usage`] which provide atomic operations with proper
    /// transaction recording.
    ///
    /// # Errors
    ///
    /// Returns `StoreError::NotFound` if the account doesn't exist.
    ///
    /// # Deprecation
    ///
    /// This method is deprecated and may be removed in a future version.
    /// Use `add_credits` or `process_usage` instead.
    #[deprecated(
        since = "0.2.0",
        note = "Use `add_credits` or `process_usage` for atomic operations with transaction recording"
    )]
    fn update_balance(&self, user_id: &UserId, delta_cents: i64) -> Result<i64>;

    // =========================================================================
    // Transaction Operations
    // =========================================================================

    /// Insert a credit transaction.
    ///
    /// This also maintains the user index.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn put_transaction(&self, transaction: &CreditTransaction) -> Result<()>;

    /// Get a transaction by ID.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn get_transaction(&self, transaction_id: &TransactionId) -> Result<Option<CreditTransaction>>;

    /// List transactions for a user, ordered by time (newest first).
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn list_transactions_by_user(
        &self,
        user_id: &UserId,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<CreditTransaction>>;

    /// Sum the `amount_cents` of `monthly_allowance` transactions for a user
    /// at or after the given timestamp.
    ///
    /// Used by the mid-cycle proration math to determine how much of the
    /// monthly credit allowance has already been granted in the current
    /// billing period.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn sum_monthly_allowance_since(
        &self,
        user_id: &UserId,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<i64>;

    /// Whether the user has ever received a `referral_bonus` transaction.
    ///
    /// Used to dedupe referral grants — a referred user should receive their
    /// referral bonus at most once. Returns true on the first match.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn has_referral_bonus(&self, user_id: &UserId) -> Result<bool>;

    // =========================================================================
    // Usage Event Operations (for idempotency)
    // =========================================================================

    /// Check if a usage event has already been processed.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn has_usage_event(&self, event_id: &str) -> Result<bool>;

    /// Record a usage event for idempotency.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn put_usage_event(&self, event: &UsageEvent) -> Result<()>;

    /// Get a usage event by ID.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn get_usage_event(&self, event_id: &str) -> Result<Option<UsageEvent>>;

    // =========================================================================
    // Webhook Idempotency
    // =========================================================================

    /// Check if a webhook event has already been processed.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn has_webhook_event(&self, event_id: &str) -> Result<bool>;

    /// Record a webhook event as processed for replay protection.
    ///
    /// # Errors
    ///
    /// Returns an error if the database operation fails.
    fn record_webhook_event(&self, event_id: &str, source: &str) -> Result<()>;

    // =========================================================================
    // Compound Operations
    // =========================================================================

    /// Claim a Stripe checkout session and commit its purchase in one operation.
    /// Returns the committed ledger entry, or `None` if the session was already settled.
    ///
    /// # Errors
    ///
    /// Fails without crediting if atomic settlement is unsupported or cannot complete.
    fn settle_native_checkout(
        &self,
        _session_id: &str,
        _user_id: &UserId,
        _amount_cents: i64,
        _description: String,
    ) -> Result<Option<CreditTransaction>> {
        Err(StoreError::Database(
            "atomic native checkout settlement unsupported".into(),
        ))
    }

    /// Process a usage event: deduct credits and record transaction atomically.
    ///
    /// Returns the new balance after deduction.
    ///
    /// # Errors
    ///
    /// - `StoreError::NotFound` if the account doesn't exist.
    /// - `StoreError::InsufficientCredits` if balance is too low.
    /// - `StoreError::DuplicateEvent` if the event was already processed.
    fn process_usage(&self, event: &UsageEvent, transaction: &CreditTransaction) -> Result<i64>;

    /// Add credits to an account and record transaction atomically.
    ///
    /// Returns the new balance after addition.
    ///
    /// # Errors
    ///
    /// - `StoreError::NotFound` if the account doesn't exist.
    fn add_credits(
        &self,
        user_id: &UserId,
        amount_cents: i64,
        transaction: &CreditTransaction,
    ) -> Result<i64>;
}
