//! `getTopOgCandidates` from `src/controllers/subscription-data.ts:155-183`.
//! The migration adapter must supply a trusted SELECT over subscriptions with their
//! resolved user (the reference inner-joins users.id = userSubscriptions.userId).

use axum::Json;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer, Serialize};

use super::CompatError;

#[derive(Deserialize)]
pub(crate) struct ReportQuery {
    #[serde(default = "default_limit", deserialize_with = "report_limit")]
    limit: u16,
}

const fn default_limit() -> u16 {
    1000
}

fn report_limit<'de, D: Deserializer<'de>>(input: D) -> Result<u16, D::Error> {
    let n = u16::deserialize(input)?;
    if (1..=5000).contains(&n) {
        Ok(n)
    } else {
        Err(serde::de::Error::custom("limit must be between 1 and 5000"))
    }
}

#[derive(Serialize)]
pub(crate) struct Report {
    candidates: Vec<Candidate>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    zero_user_id: String,
    first_subscribed_at: String,
}

/// The projection's five columns, in order, must be TEXT (ZERO user ID, type,
/// status), TIMESTAMPTZ (period end, first subscribed). Never pass request SQL.
fn report_sql(projection: &'static str) -> String {
    format!("WITH subscriptions(zero_user_id, kind, status, current_period_end, first_subscribed_at) AS ({projection})
        SELECT zero_user_id, first_subscribed_at FROM subscriptions
        WHERE kind = 'ZERO' AND first_subscribed_at IS NOT NULL
          AND (status = 'active' OR (status IN ('cancelled', 'canceled')
               AND current_period_end IS NOT NULL AND current_period_end > $1))
        ORDER BY first_subscribed_at ASC LIMIT $2")
}

/// Mount this GET handler once 0007's subscription-to-user projection is known.
/// The SQL is supplied by the adapter, never by the caller of the HTTP endpoint.
pub(crate) fn get_report(
    projection: &'static str,
) -> axum::routing::MethodRouter<std::sync::Arc<crate::AppState>> {
    use axum::extract::{Query, State};
    axum::routing::get(
        move |_: super::auth::Internal,
              State(state): State<std::sync::Arc<crate::AppState>>,
              Query(query): Query<ReportQuery>| async move {
            report(super::pool(&state)?, projection, query, Utc::now()).await
        },
    )
}

async fn report(
    db: &sqlx::PgPool,
    projection: &'static str,
    query: ReportQuery,
    now: DateTime<Utc>,
) -> Result<Json<Report>, CompatError> {
    let rows = sqlx::query_as::<_, (String, DateTime<Utc>)>(&report_sql(projection))
        .bind(now)
        .bind(i64::from(query.limit))
        .fetch_all(db)
        .await?;
    Ok(Json(Report {
        candidates: rows
            .into_iter()
            .map(|(zero_user_id, timestamp)| Candidate {
                zero_user_id,
                // Provisional JS Date JSON representation; the internal route adapter
                // (including any epoch conversion) isn't in the reference snapshot.
                first_subscribed_at: timestamp.to_rfc3339_opts(SecondsFormat::Millis, true),
            })
            .collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, http::Uri};
    use serde_json::json;

    #[test]
    fn validates_http_query() {
        let parse = |q: &str| Query::<ReportQuery>::try_from_uri(&q.parse::<Uri>().unwrap());
        assert_eq!(parse("/").unwrap().limit, 1000);
        for n in [1, 5000] {
            assert_eq!(parse(&format!("/?limit={n}")).unwrap().limit, n);
        }
        for invalid in ["0", "5001", "-1", "x", "1.5", ""] {
            assert!(parse(&format!("/?limit={invalid}")).is_err());
        }
    }

    #[sqlx::test(migrations = false)]
    #[ignore = "requires disposable PostgreSQL"]
    async fn filters_before_sort_and_limit(db: sqlx::PgPool) {
        // Fixture is already inner-joined: do not infer the physical schema of 0007.
        const ROWS: &str = "VALUES
            ('same','ZERO','active',NULL::timestamptz, '2020-03-01T00:00:00Z'::timestamptz),
            ('same','ZERO','cancelled','2021-01-02T00:00:00Z','2020-02-01T00:00:00Z'),
            ('early','ZERO','canceled','2021-01-02T00:00:00Z','2020-01-01T00:00:00Z'),
            ('no start','ZERO','active',NULL,NULL),
            ('other','OTHER','active',NULL,'2019-01-01T00:00:00Z'),
            ('late','ZERO','past_due','2021-01-02T00:00:00Z','2019-01-01T00:00:00Z'),
            ('no end','ZERO','canceled',NULL,'2019-01-01T00:00:00Z'),
            ('expired','ZERO','cancelled','2020-12-31T00:00:00Z','2019-01-01T00:00:00Z'),
            ('at boundary','ZERO','canceled','2021-01-01T00:00:00Z','2019-01-01T00:00:00Z')";
        let now = "2021-01-01T00:00:00Z".parse().unwrap();
        let expected = [
            json!({"zeroUserId":"early","firstSubscribedAt":"2020-01-01T00:00:00.000Z"}),
            json!({"zeroUserId":"same","firstSubscribedAt":"2020-02-01T00:00:00.000Z"}),
            json!({"zeroUserId":"same","firstSubscribedAt":"2020-03-01T00:00:00.000Z"}),
        ];
        for limit in [2, 1000] {
            let Json(page) = report(&db, ROWS, ReportQuery { limit }, now).await.unwrap();
            let rows = &expected[..expected.len().min(usize::from(limit))];
            assert_eq!(
                serde_json::to_value(page).unwrap(),
                json!({"candidates": rows})
            );
        }
    }
}
