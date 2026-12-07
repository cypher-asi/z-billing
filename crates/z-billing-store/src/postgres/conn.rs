//! PostgreSQL operations on a caller-owned connection. Use a transaction to
//! keep row locks across calls or to roll back a group of writes on error.

use sqlx::PgConnection;
use z_billing_core::{Account, AccountPatch, CreditTransaction, UsageEvent, UserId};

use super::{database_error, AccountRow};
use crate::{Result, StoreError};

/// Read an account without taking an update lock.
///
/// # Errors
/// Returns a database error if the query fails.
pub async fn get_account(conn: &mut PgConnection, user_id: &UserId) -> Result<Option<Account>> {
    read_account(conn, user_id, "SELECT * FROM accounts WHERE user_id = $1").await
}

/// Read an account and lock its row until the caller's transaction ends.
///
/// # Errors
/// Returns a database error if the locking read fails.
pub async fn lock_account(conn: &mut PgConnection, user_id: &UserId) -> Result<Option<Account>> {
    read_account(
        conn,
        user_id,
        "SELECT * FROM accounts WHERE user_id = $1 FOR UPDATE",
    )
    .await
}

async fn read_account(
    conn: &mut PgConnection,
    user_id: &UserId,
    query: &str,
) -> Result<Option<Account>> {
    Ok(sqlx::query_as::<_, AccountRow>(query)
        .bind(user_id.as_uuid())
        .fetch_optional(conn)
        .await
        .map_err(database_error)?
        .map(AccountRow::into_account))
}

/// Find the Stripe customer's account, optionally locking it for edits.
///
/// # Errors
/// Returns a database error if the lookup fails.
pub async fn find_account_by_stripe_customer(
    conn: &mut PgConnection,
    customer_id: &str,
    for_update: bool,
) -> Result<Option<Account>> {
    let query = if for_update {
        "SELECT * FROM accounts WHERE stripe_customer_id = $1 FOR UPDATE"
    } else {
        "SELECT * FROM accounts WHERE stripe_customer_id = $1"
    };
    Ok(sqlx::query_as::<_, AccountRow>(query)
        .bind(customer_id)
        .fetch_optional(conn)
        .await
        .map_err(database_error)?
        .map(AccountRow::into_account))
}

/// Insert the account if no account exists for its user. An existing row is
/// left exactly as it is, so this can never overwrite a balance.
///
/// Returns true only if this call inserted the row.
///
/// # Errors
/// Returns a database error if the insert fails.
pub async fn create_account(conn: &mut PgConnection, account: &Account) -> Result<bool> {
    let result = sqlx::query(
        r"INSERT INTO accounts (user_id, balance_cents, lifetime_purchased_cents,
            lifetime_granted_cents, lifetime_used_cents, subscription, auto_refill,
            lago_customer_id, stripe_customer_id, is_zero_pro, referred_by,
            signup_grant_at, last_daily_grant_at, last_monthly_grant_at, created_at, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
        ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(account.user_id.as_uuid())
    .bind(account.balance_cents)
    .bind(account.lifetime_purchased_cents)
    .bind(account.lifetime_granted_cents)
    .bind(account.lifetime_used_cents)
    .bind(serde_json::to_value(&account.subscription).unwrap_or_default())
    .bind(serde_json::to_value(&account.auto_refill).unwrap_or_default())
    .bind(&account.lago_customer_id)
    .bind(&account.stripe_customer_id)
    .bind(account.is_zero_pro)
    .bind(&account.referred_by)
    .bind(account.signup_grant_at)
    .bind(account.last_daily_grant_at)
    .bind(account.last_monthly_grant_at)
    .bind(account.created_at)
    .bind(account.updated_at)
    .execute(conn)
    .await
    .map_err(database_error)?;
    Ok(result.rows_affected() == 1)
}

/// Set only the fields named in `patch`, plus `updated_at`, and return the
/// account as stored afterwards.
///
/// The balance and lifetime totals are never written here, so a patch built
/// from a stale read cannot undo a concurrent grant or usage charge.
///
/// # Errors
/// Returns `NotFound` for an absent account or a database error if the update fails.
pub async fn update_account(
    conn: &mut PgConnection,
    user_id: &UserId,
    patch: &AccountPatch,
) -> Result<Account> {
    sqlx::query_as::<_, AccountRow>(
        r"UPDATE accounts SET
            subscription = CASE WHEN $2 THEN $3 ELSE subscription END,
            auto_refill = CASE WHEN $4 THEN $5 ELSE auto_refill END,
            lago_customer_id = COALESCE($6, lago_customer_id),
            stripe_customer_id = COALESCE($7, stripe_customer_id),
            is_zero_pro = COALESCE($8, is_zero_pro),
            referred_by = CASE WHEN $9 THEN $10 ELSE referred_by END,
            signup_grant_at = COALESCE($11, signup_grant_at),
            last_daily_grant_at = COALESCE($12, last_daily_grant_at),
            last_monthly_grant_at = COALESCE($13, last_monthly_grant_at),
            updated_at = NOW()
        WHERE user_id = $1
        RETURNING *",
    )
    .bind(user_id.as_uuid())
    .bind(patch.subscription.is_some())
    .bind(json_field(patch.subscription.as_ref())?)
    .bind(patch.auto_refill.is_some())
    .bind(json_field(patch.auto_refill.as_ref())?)
    .bind(&patch.lago_customer_id)
    .bind(&patch.stripe_customer_id)
    .bind(patch.is_zero_pro)
    .bind(patch.referred_by.is_some())
    .bind(patch.referred_by.clone().flatten())
    .bind(patch.signup_grant_at)
    .bind(patch.last_daily_grant_at)
    .bind(patch.last_monthly_grant_at)
    .fetch_optional(conn)
    .await
    .map_err(database_error)?
    .map(AccountRow::into_account)
    .ok_or_else(|| StoreError::NotFound {
        entity: "account",
        id: user_id.to_string(),
    })
}

/// JSON for a patched JSONB column, stored the way account inserts store it
/// (`None` becomes JSON `null`). Returns `None` when the patch leaves it alone.
fn json_field<T: serde::Serialize>(value: Option<&Option<T>>) -> Result<Option<serde_json::Value>> {
    value
        .map(|value| {
            serde_json::to_value(value)
                .map_err(|error| StoreError::Serialization(error.to_string()))
        })
        .transpose()
}

/// Credit the specified account and record the supplied ledger entry with its new balance.
/// Pass a transaction connection to make the two writes atomic.
///
/// # Errors
/// Returns `NotFound` for an absent account or a database error if either write fails.
pub async fn add_credits(
    conn: &mut PgConnection,
    user_id: &UserId,
    amount_cents: i64,
    transaction: &CreditTransaction,
) -> Result<i64> {
    let balance = sqlx::query_scalar::<_, i64>(
        "UPDATE accounts SET balance_cents = balance_cents + $2,
            lifetime_purchased_cents = lifetime_purchased_cents + $2, updated_at = NOW()
         WHERE user_id = $1 RETURNING balance_cents",
    )
    .bind(user_id.as_uuid())
    .bind(amount_cents)
    .fetch_optional(&mut *conn)
    .await
    .map_err(database_error)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "account",
        id: user_id.to_string(),
    })?;
    insert_transaction(conn, transaction, balance).await?;
    Ok(balance)
}

/// Charge a usage event: lock the account, check the balance, deduct the cost,
/// and record the ledger entry and the event. Pass a transaction connection to
/// make the writes atomic and to keep the row lock until commit.
///
/// # Errors
/// - `DuplicateEvent` if the event was already processed.
/// - `NotFound` if the account doesn't exist.
/// - `InsufficientCredits` if the balance is below the cost.
/// - A database error if any statement fails.
pub async fn process_usage(
    conn: &mut PgConnection,
    event: &UsageEvent,
    transaction: &CreditTransaction,
) -> Result<i64> {
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM usage_events WHERE event_id = $1)",
    )
    .bind(&event.event_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(database_error)?;
    if exists {
        return Err(StoreError::DuplicateEvent {
            event_id: event.event_id.clone(),
        });
    }

    let balance = sqlx::query_scalar::<_, i64>(
        "SELECT balance_cents FROM accounts WHERE user_id = $1 FOR UPDATE",
    )
    .bind(event.user_id.as_uuid())
    .fetch_optional(&mut *conn)
    .await
    .map_err(database_error)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "account",
        id: event.user_id.to_string(),
    })?;
    if balance < event.cost_cents {
        return Err(StoreError::InsufficientCredits {
            balance,
            required: event.cost_cents,
        });
    }

    let new_balance = sqlx::query_scalar::<_, i64>(
        "UPDATE accounts SET balance_cents = balance_cents - $2,
            lifetime_used_cents = lifetime_used_cents + $2, updated_at = NOW()
         WHERE user_id = $1 RETURNING balance_cents",
    )
    .bind(event.user_id.as_uuid())
    .bind(event.cost_cents)
    .fetch_one(&mut *conn)
    .await
    .map_err(database_error)?;
    insert_transaction(conn, transaction, new_balance).await?;

    sqlx::query(
        "INSERT INTO usage_events (event_id, user_id, agent_id, source, metric,
            quantity, cost_cents, event_timestamp, metadata)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&event.event_id)
    .bind(event.user_id.as_uuid())
    .bind(event.agent_id.map(|a| *a.as_uuid()))
    .bind(serde_json::to_value(&event.source).unwrap_or_default())
    .bind(serde_json::to_value(&event.metric).unwrap_or_default())
    .bind(event.quantity)
    .bind(event.cost_cents)
    .bind(event.timestamp)
    .bind(&event.metadata)
    .execute(conn)
    .await
    .map_err(database_error)?;
    Ok(new_balance)
}

pub(super) async fn insert_transaction(
    conn: &mut PgConnection,
    transaction: &CreditTransaction,
    balance: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO credit_transactions (id, user_id, amount_cents, transaction_type,
            balance_after_cents, description, metadata, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(transaction.id.to_string())
    .bind(transaction.user_id.as_uuid())
    .bind(transaction.amount_cents)
    .bind(
        serde_json::to_string(&transaction.transaction_type)
            .unwrap_or_default()
            .trim_matches('"'),
    )
    .bind(balance)
    .bind(&transaction.description)
    .bind(&transaction.metadata)
    .bind(transaction.created_at)
    .execute(conn)
    .await
    .map_err(database_error)?;
    Ok(())
}

/// Sum monthly allowance entries at or after `since`.
///
/// # Errors
/// Returns a database error if the aggregate query fails.
pub async fn sum_monthly_allowance_since(
    conn: &mut PgConnection,
    user_id: &UserId,
    since: chrono::DateTime<chrono::Utc>,
) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount_cents), 0)::BIGINT FROM credit_transactions
        WHERE user_id = $1 AND transaction_type = 'monthly_allowance' AND created_at >= $2",
    )
    .bind(user_id.as_uuid())
    .bind(since)
    .fetch_one(conn)
    .await
    .map_err(database_error)
}

/// Check whether the user's ledger contains a referral bonus.
///
/// # Errors
/// Returns a database error if the lookup fails.
pub async fn has_referral_bonus(conn: &mut PgConnection, user_id: &UserId) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM credit_transactions
        WHERE user_id = $1 AND transaction_type = 'referral_bonus')",
    )
    .bind(user_id.as_uuid())
    .fetch_one(conn)
    .await
    .map_err(database_error)
}

/// Return true only if this call inserted the webhook's event ID.
///
/// # Errors
/// Returns a database error if the insert fails.
pub async fn claim_webhook_event(
    conn: &mut PgConnection,
    event_id: &str,
    source: &str,
) -> Result<bool> {
    let result = sqlx::query(
        "INSERT INTO processed_webhooks (event_id, source) VALUES ($1, $2)
        ON CONFLICT (event_id) DO NOTHING",
    )
    .bind(event_id)
    .bind(source)
    .execute(conn)
    .await
    .map_err(database_error)?;
    Ok(result.rows_affected() == 1)
}
