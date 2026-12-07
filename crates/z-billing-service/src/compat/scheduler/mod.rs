//! Explicit internal execution; never started as a side effect of serving user routes.
use chrono::{DateTime, Utc};
use uuid::Uuid;
mod provider;
mod store;

#[derive(Debug, sqlx::FromRow)]
struct Job {
    id: Uuid,
    zero_user_id: String,
    wallet_address: String,
    frequency: String,
    payment_type: String,
    stripe_customer_id: Option<String>,
    payment_method_id: Option<String>,
    email: Option<String>,
    packs_per_period: Option<i32>,
    budget_usd_cents: Option<i64>,
    next_run_at: DateTime<Utc>,
    idempotency_key: String,
}

#[derive(Debug, Default)]
struct Outcome {
    status: &'static str,
    hard_failure: bool,
    packs_requested: Option<i32>,
    packs_purchased: Option<i32>,
    amount_charged_cents: Option<i64>,
    stripe_payment_intent_id: Option<String>,
    blockchain_tx_hash: Option<String>,
    wild_price_usd: Option<String>,
    wild_spent: Option<String>,
    error_code: Option<String>,
    error_message: Option<String>,
}

use super::{auth::Internal, pool, CompatError};
use crate::AppState;
use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
use futures::{stream, StreamExt};
use serde::Serialize;
use std::sync::Arc;

#[derive(Default, Serialize)]
struct Summary {
    processed: usize,
    succeeded: usize,
    failed: usize,
    skipped: bool,
}

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/internal/wilder-packs/run-scheduler", post(run))
}

static RUN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn run(
    _: Internal,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Summary>, CompatError> {
    // Never start paid work by merely booting the HTTP service. Operators must
    // explicitly enable this route as well as provide the internal credential.
    if std::env::var("WILDER_PACKS_SCHEDULER_ENABLED").as_deref() != Ok("true") {
        return Err(CompatError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "SCHEDULER_DISABLED",
            "Wilder scheduler is disabled",
        ));
    }
    let Ok(guard) = RUN_LOCK.try_lock() else {
        return Ok(Json(Summary {
            skipped: true,
            ..Default::default()
        }));
    };
    // Once an authenticated run is accepted, client disconnects/timeouts must
    // not interrupt settlement while an external payment is in progress.
    tokio::spawn(async move {
        let _guard = guard;
        let provider = provider::Provider::configured(&state)?;
        let db = pool(&state)?;
        let jobs = store::claim(db, Utc::now()).await?;
        let provider = &provider;
        let summary = process_jobs(jobs, |job| async move {
            let outcome = provider.execute(&job).await;
            store::finish(db, &job, &outcome).await
        })
        .await;
        Ok(Json(summary))
    })
    .await
    .map_err(|_| {
        CompatError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "SCHEDULER_INTERRUPTED",
            "Scheduler run interrupted; reconcile unfinished claims",
        )
    })?
}

/// The reference counts a recorded failure/skip as a completed worker. Only
/// worker errors contribute to `failed`; `succeeded` does not mean delivered.
async fn process_jobs<T, F, Fut, E>(jobs: Vec<T>, work: F) -> Summary
where
    F: FnMut(T) -> Fut,
    Fut: std::future::Future<Output = Result<(), E>>,
{
    let processed = jobs.len();
    let failed = stream::iter(jobs)
        .map(work)
        .buffer_unordered(5)
        .filter(|result| futures::future::ready(result.is_err()))
        .count()
        .await;
    Summary {
        processed,
        succeeded: processed - failed,
        failed,
        skipped: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn dispatch_bounds_parallelism_and_counts_worker_errors() {
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let summary = process_jobs((0..17).collect(), |i| {
            let (active, peak) = (&active, &peak);
            async move {
                let n = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(n, Ordering::SeqCst);
                tokio::task::yield_now().await;
                active.fetch_sub(1, Ordering::SeqCst);
                if i % 7 == 0 {
                    Err(())
                } else {
                    Ok(())
                }
            }
        })
        .await;
        assert_eq!(peak.load(Ordering::SeqCst), 5);
        assert_eq!(
            (
                summary.processed,
                summary.succeeded,
                summary.failed,
                summary.skipped
            ),
            (17, 14, 3, false)
        );
    }
}
