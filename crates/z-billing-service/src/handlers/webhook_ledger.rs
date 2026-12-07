//! Native Stripe receipts and mutations share a PostgreSQL transaction. Dropping
//! the ledger rolls back both. The optional local Store backend retains its
//! existing non-transactional event receipts and session-level settlement.
//!
//! Lazy grants (signup, daily and the monthly allowance backstop) use the same
//! ledger without an event claim, so their check and grant run under the same
//! account row lock that webhooks take.
//!
//! Account writes here never carry a balance: they patch named fields, and
//! credits move only through `add_credits`' atomic increment.
use crate::{error::ApiError, AppState};
use sqlx::{Postgres, Transaction};
use z_billing_core::{Account, AccountPatch, CreditTransaction, UserId};
use z_billing_store::{postgres::conn, Store};

pub(super) enum Ledger<'s> {
    Postgres(Transaction<'static, Postgres>),
    /// The local store and, for webhooks, the event ID recorded on commit.
    Local(&'s dyn Store, Option<&'s str>),
}
fn db_error(error: sqlx::Error) -> ApiError {
    ApiError::Internal(format!("Native webhook transaction: {error}"))
}
impl<'s> Ledger<'s> {
    pub async fn begin(store: &'s dyn Store, id: &'s str) -> Result<Option<Self>, ApiError> {
        if let Some(pool) = store.payments_pool() {
            let mut tx = pool.begin().await.map_err(db_error)?;
            if !conn::claim_webhook_event(&mut tx, id, "stripe").await? {
                return Ok(None);
            }
            Ok(Some(Self::Postgres(tx)))
        } else if store.has_webhook_event(id)? {
            Ok(None)
        } else {
            Ok(Some(Self::Local(store, Some(id))))
        }
    }
    /// Open a ledger for a grant that is not tied to a webhook event.
    pub async fn begin_unclaimed(store: &'s dyn Store) -> Result<Self, ApiError> {
        match store.payments_pool() {
            Some(pool) => Ok(Self::Postgres(pool.begin().await.map_err(db_error)?)),
            None => Ok(Self::Local(store, None)),
        }
    }
    pub async fn commit(self) -> Result<(), ApiError> {
        match self {
            Self::Postgres(tx) => tx.commit().await.map_err(db_error)?,
            Self::Local(store, Some(id)) => store.record_webhook_event(id, "stripe")?,
            Self::Local(_, None) => {}
        }
        Ok(())
    }
    pub async fn get_account(&mut self, id: &UserId) -> z_billing_store::Result<Option<Account>> {
        match self {
            Self::Postgres(tx) => conn::lock_account(tx, id).await,
            Self::Local(store, _) => store.get_account(id),
        }
    }
    /// Read the account, creating it with a zero balance if absent. On
    /// PostgreSQL the row stays locked until the ledger commits.
    pub async fn get_or_create_account(&mut self, id: &UserId) -> z_billing_store::Result<Account> {
        match self {
            Self::Postgres(tx) => {
                conn::create_account(tx, &Account::new(*id)).await?;
                conn::lock_account(tx, id).await?.ok_or_else(|| {
                    z_billing_store::StoreError::NotFound {
                        entity: "account",
                        id: id.to_string(),
                    }
                })
            }
            Self::Local(store, _) => store.get_or_create_account(id),
        }
    }
    /// Set only the patched fields; balance and lifetime totals are untouched.
    pub async fn update_account(
        &mut self,
        id: &UserId,
        patch: &AccountPatch,
    ) -> z_billing_store::Result<Account> {
        match self {
            Self::Postgres(tx) => conn::update_account(tx, id, patch).await,
            Self::Local(store, _) => store.update_account(id, patch),
        }
    }
    pub async fn find_account_by_stripe_customer(
        &mut self,
        id: &str,
    ) -> z_billing_store::Result<Option<Account>> {
        match self {
            Self::Postgres(tx) => conn::find_account_by_stripe_customer(tx, id, true).await,
            Self::Local(store, _) => store.find_account_by_stripe_customer(id),
        }
    }
    pub async fn has_referral_bonus(&mut self, id: &UserId) -> z_billing_store::Result<bool> {
        match self {
            Self::Postgres(tx) => conn::has_referral_bonus(tx, id).await,
            Self::Local(store, _) => store.has_referral_bonus(id),
        }
    }
    pub async fn add_credits(
        &mut self,
        id: &UserId,
        amount: i64,
        record: &CreditTransaction,
    ) -> z_billing_store::Result<i64> {
        match self {
            Self::Postgres(tx) => conn::add_credits(tx, id, amount, record).await,
            Self::Local(store, _) => store.add_credits(id, amount, record),
        }
    }
    pub async fn sum_monthly_allowance_since(
        &mut self,
        id: &UserId,
        since: chrono::DateTime<chrono::Utc>,
    ) -> z_billing_store::Result<i64> {
        match self {
            Self::Postgres(tx) => conn::sum_monthly_allowance_since(tx, id, since).await,
            Self::Local(store, _) => store.sum_monthly_allowance_since(id, since),
        }
    }
    pub async fn settle_checkout(
        &mut self,
        session: &str,
        mut record: CreditTransaction,
    ) -> z_billing_store::Result<Option<CreditTransaction>> {
        match self {
            Self::Postgres(tx) => {
                if !conn::claim_webhook_event(
                    tx,
                    &format!("native:stripe:checkout:{session}"),
                    "stripe",
                )
                .await?
                {
                    return Ok(None);
                }
                record.balance_after_cents =
                    conn::add_credits(tx, &record.user_id, record.amount_cents, &record).await?;
                Ok(Some(record))
            }
            Self::Local(store, _) => store.settle_native_checkout(
                session,
                &record.user_id,
                record.amount_cents,
                record.description,
            ),
        }
    }
}
/// Best-effort notifications are only published once the durable effects commit.
pub(super) enum Notice {
    Balance(String),
    Track(&'static str, String, serde_json::Value),
    Pro(UserId, bool),
}
impl Notice {
    pub fn publish(self, state: &AppState) {
        match self {
            Self::Balance(message) => {
                let _ = state.balance_tx.send(message);
            }
            Self::Track(event, user, properties) => crate::mixpanel::track(
                state.config.mixpanel_token.as_deref(),
                event,
                &user,
                properties,
            ),
            Self::Pro(user, pro) => super::webhooks::sync_pro_status_to_zos(state, &user, pro),
        }
    }
}
