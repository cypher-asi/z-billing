use super::{Job, Outcome};
use crate::compat::{
    autobuy_clock::{first_run, Frequency},
    CompatError,
};
use axum::http::StatusCode;
use chrono::{DateTime, NaiveTime, Utc};
use sqlx::PgPool;
use std::time::Duration;

fn setting(name: &str, max: u32, fallback: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v <= max)
        .unwrap_or(fallback)
}

pub(super) async fn claim(db: &PgPool, now: DateTime<Utc>) -> Result<Vec<Job>, CompatError> {
    let reset_hour = setting("WILDER_PACKS_DAILY_RESET_HOUR_UTC", 23, 0);
    let delay = setting("WILDER_PACKS_AUTOBUY_DELAY_MINUTES", 59, 1);
    let next = |frequency| {
        first_run(
            now,
            NaiveTime::from_hms_opt(reset_hour, 0, 0).unwrap(),
            Duration::from_secs(u64::from(delay) * 60),
            frequency,
        )
        .ok_or_else(|| {
            CompatError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "SCHEDULE_OVERFLOW",
                "Invalid schedule time",
            )
        })
    };
    let mut tx = db.begin().await?;
    // Take the oldest eligible batch first (no starvation); shuffle only those 50.
    let jobs = sqlx::query_as::<_, Job>(r#"
            WITH due AS (
                SELECT a.id FROM wilder_packs_autobuys a
                WHERE a.status = 'active' AND a.next_run_at <= $1
                  AND NOT EXISTS (SELECT FROM wilder_autobuy_scheduler_claims c
                      WHERE c.autobuy_id = a.id AND c.completed_at IS NULL)
                ORDER BY a.next_run_at, a.id LIMIT 50 FOR UPDATE OF a SKIP LOCKED
            ), advanced AS (
                UPDATE wilder_packs_autobuys a SET next_run_at = CASE a.frequency
                    WHEN 'daily' THEN $2::timestamptz WHEN 'weekly' THEN $3::timestamptz
                    WHEN 'monthly' THEN $4::timestamptz END, updated_at = now()
                FROM due WHERE a.id = due.id RETURNING a.*
            ), claimed AS (
                INSERT INTO wilder_autobuy_scheduler_claims (autobuy_id, advanced_run_at, idempotency_key)
                SELECT id, next_run_at, encode(sha256(convert_to('autobuy-' || id::text || '-' ||
                    to_char(next_run_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'UTF8')), 'hex')
                FROM advanced RETURNING autobuy_id, idempotency_key
            ) SELECT a.*, c.idempotency_key FROM advanced a JOIN claimed c ON c.autobuy_id = a.id
              ORDER BY random()
        "#).bind(now).bind(next(Frequency::Daily)?).bind(next(Frequency::Weekly)?)
            .bind(next(Frequency::Monthly)?).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(jobs)
}

/// Only definitive outcomes can release the fence. Unknown results and any
/// transaction error leave the original claim in place for reconciliation.
pub(super) async fn finish(db: &PgPool, job: &Job, outcome: &Outcome) -> Result<(), CompatError> {
    let success = match (outcome.status, outcome.hard_failure) {
        ("success", false) => true,
        ("skipped", false) | ("failed", true) => false,
        _ => {
            return Err(CompatError::new(
                StatusCode::CONFLICT,
                "RECONCILIATION_REQUIRED",
                "No definitive scheduler outcome",
            ))
        }
    };
    let mut tx = db.begin().await?;
    // Record even ambiguous provider evidence (especially a payment intent ID),
    // but never let a resume or process restart release its fence.
    let ambiguous = outcome.error_code.as_deref() == Some("RECONCILIATION_REQUIRED");
    let completed = sqlx::query("UPDATE wilder_autobuy_scheduler_claims SET completed_at=CASE WHEN $4 THEN NULL ELSE now() END
            WHERE autobuy_id=$1 AND idempotency_key=$2 AND advanced_run_at=$3 AND completed_at IS NULL")
            .bind(job.id).bind(&job.idempotency_key).bind(job.next_run_at).bind(ambiguous).execute(&mut *tx).await?;
    if completed.rows_affected() != 1 {
        return Err(CompatError::new(
            StatusCode::CONFLICT,
            "CLAIM_NOT_OPEN",
            "No matching open claim",
        ));
    }
    // A stable history ID also guards duplicate finish calls for ambiguous
    // claims, whose completed_at intentionally stays NULL.
    sqlx::query(
        "INSERT INTO wilder_packs_autobuy_runs
            (autobuy_id,status,wild_price_usd,packs_requested,packs_purchased,amount_charged_cents,
             stripe_payment_intent_id,blockchain_tx_hash,error_code,error_message,id,wild_spent)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,left($11,32)::uuid,$12::text::numeric)",
    )
    .bind(job.id)
    .bind(outcome.status)
    .bind(&outcome.wild_price_usd)
    .bind(outcome.packs_requested)
    .bind(outcome.packs_purchased)
    .bind(outcome.amount_charged_cents)
    .bind(&outcome.stripe_payment_intent_id)
    .bind(&outcome.blockchain_tx_hash)
    .bind(&outcome.error_code)
    .bind(&outcome.error_message)
    .bind(&job.idempotency_key)
    .bind(&outcome.wild_spent)
    .execute(&mut *tx)
    .await?;
    // Increment from the locked current row, not the snapshot at claim time.
    // Owner cancellation/pause and subsequent schedule edits must survive.
    sqlx::query("UPDATE wilder_packs_autobuys SET last_run_at=now(), updated_at=now(),
            total_packs_purchased=total_packs_purchased+$2, total_usd_spent_cents=total_usd_spent_cents+$3,
            consecutive_failures=CASE WHEN $4 THEN consecutive_failures+1 WHEN $5 THEN 0 ELSE consecutive_failures END,
            retry_count=CASE WHEN $5 THEN 0 ELSE retry_count END,
            status=CASE WHEN $4 AND status='active' THEN 'failed' ELSE status END,
            paused_at=CASE WHEN $4 AND status='active' THEN now() ELSE paused_at END
            WHERE id=$1")
            .bind(job.id).bind(if success { i64::from(outcome.packs_purchased.unwrap_or(0)) } else { 0 })
            .bind(if success { outcome.amount_charged_cents.unwrap_or(0) } else { 0 })
            .bind(outcome.hard_failure).bind(success).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{claim, finish, Outcome};
    use chrono::{DateTime, Days, SecondsFormat, Utc};
    use sha2::{Digest, Sha256};
    use sqlx::PgPool;
    use uuid::Uuid;

    fn now() -> DateTime<Utc> {
        "2028-07-14T23:59:59Z".parse().unwrap()
    }

    async fn seed(db: &PgPool, count: i32) {
        sqlx::query(
            "INSERT INTO wilder_packs_autobuys
            (zero_user_id,wallet_address,frequency,payment_type,packs_per_period,next_run_at)
            SELECT i::text,'wallet','daily','wild',2,'2000-01-01Z' FROM generate_series(1,$1) i",
        )
        .bind(count)
        .execute(db)
        .await
        .unwrap();
    }

    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn claim_race_locked_row_and_restart(db: PgPool) {
        seed(&db, 90).await;
        let mut tx = db.begin().await.unwrap();
        let locked: Uuid =
            sqlx::query_scalar("SELECT id FROM wilder_packs_autobuys LIMIT 1 FOR UPDATE")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let (a, b) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(claim(&db, now()), claim(&db, now()))
        })
        .await
        .unwrap();
        let (a, b) = (a.unwrap(), b.unwrap());
        assert!(a.len() <= 50 && b.len() <= 50);
        assert_eq!(a.len() + b.len(), 89);
        let mut seen = std::collections::HashSet::new();
        for job in a.into_iter().chain(b) {
            assert!(seen.insert(job.id) && job.id != locked);
            assert_eq!(
                job.next_run_at.date_naive(),
                now().date_naive().succ_opt().unwrap()
            );
            let iso = job.next_run_at.to_rfc3339_opts(SecondsFormat::Millis, true);
            assert_eq!(
                job.idempotency_key,
                hex::encode(Sha256::digest(format!("autobuy-{}-{iso}", job.id)))
            );
        }
        tx.rollback().await.unwrap();
        let restarted = PgPool::connect_with((*db.connect_options()).clone())
            .await
            .unwrap();
        let later = now() + Days::new(20);
        let jobs = claim(&restarted, later).await.unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, locked);
        assert!(claim(&restarted, later + Days::new(20))
            .await
            .unwrap()
            .is_empty());
        restarted.close().await;
    }

    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn finish_race_and_state_transitions(db: PgPool) {
        seed(&db, 5).await;
        let jobs = claim(&db, now()).await.unwrap();
        let success = Outcome {
            status: "success",
            packs_purchased: Some(2),
            amount_charged_cents: Some(123),
            ..Default::default()
        };
        let (a, b) = tokio::join!(
            finish(&db, &jobs[0], &success),
            finish(&db, &jobs[0], &success)
        );
        assert_ne!(a.is_ok(), b.is_ok());
        let skip = Outcome {
            status: "skipped",
            ..Default::default()
        };
        finish(&db, &jobs[1], &skip).await.unwrap();
        let failure = Outcome {
            status: "failed",
            hard_failure: true,
            ..Default::default()
        };
        finish(&db, &jobs[2], &failure).await.unwrap();
        let (cancel,result) = tokio::join!(sqlx::query("UPDATE wilder_packs_autobuys SET status='cancelled',cancelled_at=now() WHERE id=$1").bind(jobs[3].id).execute(&db),finish(&db,&jobs[3],&failure));
        cancel.unwrap();
        result.unwrap();
        let uncertain = Outcome {
            error_code: Some("RECONCILIATION_REQUIRED".into()),
            ..failure
        };
        finish(&db, &jobs[4], &uncertain).await.unwrap();
        assert!(finish(&db, &jobs[4], &uncertain).await.is_err());
        for (i, expected) in [
            (0, ("active", 2, 123, 0)),
            (1, ("active", 0, 0, 0)),
            (2, ("failed", 0, 0, 1)),
            (3, ("cancelled", 0, 0, 1)),
            (4, ("failed", 0, 0, 1)),
        ] {
            let row: (String,i64,i64,i32) = sqlx::query_as("SELECT status,total_packs_purchased,total_usd_spent_cents,consecutive_failures FROM wilder_packs_autobuys WHERE id=$1")
                .bind(jobs[i].id).fetch_one(&db).await.unwrap();
            assert_eq!((row.0.as_str(), row.1, row.2, row.3), expected);
        }
        let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM wilder_packs_autobuy_runs")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(runs, 5);
        sqlx::query("UPDATE wilder_packs_autobuys SET status='active' WHERE id=$1")
            .bind(jobs[4].id)
            .execute(&db)
            .await
            .unwrap();
        let next = claim(&db, now() + Days::new(5)).await.unwrap();
        assert_eq!(next.len(), 2);
        assert!(next
            .iter()
            .all(|j| j.id == jobs[0].id || j.id == jobs[1].id));
    }
}
