//! Checkout fulfillment shared by the credit API and the signed webhook.

use axum::http::StatusCode;
use serde_json::Value;
use sqlx::PgPool;

use super::{pool, CompatError};
use crate::state::AppState;

#[derive(sqlx::FromRow)]
struct Quote {
    owner_id: String,
    credit_units: i64,
    amount_minor: i64,
    currency: String,
}

/// Record the quote from the server-side catalog, before returning the checkout URL.
/// No quantity, owner, or price is taken from client input at fulfillment time.
pub(crate) async fn record_checkout(
    db: &PgPool,
    session_id: &str,
    owner: &str,
    credit_units: i64,
    amount_minor: i64,
    currency: &str,
) -> Result<(), CompatError> {
    sqlx::query("INSERT INTO compat_credit_checkouts (session_id, owner_id, credit_units, amount_minor, currency) VALUES ($1,$2,$3,$4,$5)")
        .bind(session_id).bind(owner).bind(credit_units).bind(amount_minor).bind(currency)
        .execute(db).await?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fulfillment {
    Credited,
    AlreadyCredited,
}

fn hidden_checkout() -> CompatError {
    CompatError::new(StatusCode::NOT_FOUND, "NOT_FOUND", "Checkout not found")
}

fn invalid_receipt() -> CompatError {
    CompatError::new(
        StatusCode::CONFLICT,
        "INVALID_CHECKOUT",
        "Payment does not match the credit checkout",
    )
}

impl Quote {
    fn verify<'a>(&self, session: &'a Value, caller: Option<&str>) -> Result<&'a str, CompatError> {
        if caller.is_some_and(|id| id != self.owner_id) {
            return Err(hidden_checkout());
        }
        if session["object"] != "checkout.session"
            || session["mode"] != "payment"
            || session["status"] != "complete"
            || session["payment_status"] != "paid"
            || session["currency"].as_str() != Some(self.currency.as_str())
            || session["amount_total"].as_i64() != Some(self.amount_minor)
            || session["client_reference_id"].as_str() != Some(self.owner_id.as_str())
        {
            return Err(invalid_receipt());
        }
        session["payment_intent"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid_receipt)
    }
}

/// `session` must be the object from a signature-verified Stripe event or a
/// server-side Stripe retrieval, **never** a client-submitted receipt. Pass the
/// authenticated owner on user requests and `None` only for trusted webhooks.
pub(crate) async fn complete_checkout(
    state: &AppState,
    session: &Value,
    caller: Option<&str>,
) -> Result<Fulfillment, CompatError> {
    fulfill(pool(state)?, session, caller).await
}

async fn fulfill(
    db: &PgPool,
    session: &Value,
    caller: Option<&str>,
) -> Result<Fulfillment, CompatError> {
    let id = session["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid_receipt)?;
    let mut tx = db.begin().await?;
    let quote: Quote = sqlx::query_as("SELECT owner_id, credit_units, amount_minor, currency FROM compat_credit_checkouts WHERE session_id=$1")
        .bind(id).fetch_optional(&mut *tx).await?.ok_or_else(hidden_checkout)?;
    let payment = quote.verify(session, caller)?;

    // Both session AND payment intent are unique. A retry is only successful
    // if it describes the exact same settlement; reusing either ID is not.
    let inserted = sqlx::query("INSERT INTO compat_credit_ledger (session_id, payment_intent, owner_id, credit_units) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
        .bind(id).bind(payment).bind(&quote.owner_id).bind(quote.credit_units)
        .execute(&mut *tx).await?.rows_affected();
    let outcome = if inserted == 1 {
        Fulfillment::Credited
    } else {
        let same: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM compat_credit_ledger WHERE session_id=$1 AND payment_intent=$2)")
            .bind(id).bind(payment).fetch_one(&mut *tx).await?;
        if !same {
            return Err(invalid_receipt());
        }
        Fulfillment::AlreadyCredited
    };
    tx.commit().await?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn receipt() -> Value {
        json!({"object":"checkout.session", "id":"cs_one", "mode":"payment", "status":"complete", "payment_status":"paid", "amount_total":500, "currency":"usd", "payment_intent":"pi_one", "client_reference_id":"alice"})
    }

    #[test]
    fn verifies_payment_and_owner_even_for_replays() {
        let quote = Quote {
            owner_id: "alice".into(),
            credit_units: 8,
            amount_minor: 500,
            currency: "usd".into(),
        };
        let paid = receipt();
        assert_eq!(quote.verify(&paid, Some("alice")).ok(), Some("pi_one"));
        assert!(quote.verify(&paid, Some("bob")).is_err());
        for (key, wrong) in [
            ("object", json!("event")),
            ("mode", json!("subscription")),
            ("status", json!("open")),
            ("payment_status", json!("unpaid")),
            ("currency", json!("eur")),
            ("amount_total", json!(499)),
            ("amount_total", json!("500")),
            ("client_reference_id", json!("bob")),
            ("payment_intent", json!(null)),
        ] {
            let mut bad = paid.clone();
            bad[key] = wrong;
            assert!(
                quote.verify(&bad, None).is_err(),
                "accepted mismatched {key}"
            );
        }
    }

    // Run explicitly with an isolated local Postgres DATABASE_URL. No Stripe
    // credentials, requests or external payment infrastructure are involved.
    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires local PostgreSQL"]
    async fn concurrent_replay_and_cross_checkout_reuse(db: PgPool) {
        for id in ["cs_one", "cs_two"] {
            assert!(record_checkout(&db, id, "alice", 8, 500, "usd")
                .await
                .is_ok());
        }
        let paid = receipt();
        assert!(fulfill(&db, &paid, Some("bob")).await.is_err());
        let (a, b) = tokio::join!(
            fulfill(&db, &paid, Some("alice")),
            fulfill(&db, &paid, None)
        );
        assert!(matches!(
            (a, b),
            (Ok(Fulfillment::AlreadyCredited), Ok(Fulfillment::Credited))
                | (Ok(Fulfillment::Credited), Ok(Fulfillment::AlreadyCredited))
        ));
        let mut other = paid.clone();
        other["id"] = json!("cs_two");
        assert!(fulfill(&db, &other, None).await.is_err());
        let mut other = paid;
        other["payment_intent"] = json!("pi_two");
        assert!(fulfill(&db, &other, None).await.is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT SUM(credit_units)::bigint FROM compat_credit_ledger"
            )
            .fetch_one(&db)
            .await
            .unwrap(),
            8
        );
        assert!(
            sqlx::query("UPDATE compat_credit_ledger SET credit_units = 99")
                .execute(&db)
                .await
                .is_err()
        );
        assert!(sqlx::query("DELETE FROM compat_credit_ledger")
            .execute(&db)
            .await
            .is_err());
    }
}
