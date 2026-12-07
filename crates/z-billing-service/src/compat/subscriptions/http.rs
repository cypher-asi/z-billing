//! Dispatch only the two confirmed mutations. Existing native accounts without a
//! compatibility customer keep the parent service's subscription handlers.
use super::{cancel, customers, invalid, subscribe, Cancel, CompatError};
use crate::{auth::AuthUser, compat::auth::User, handlers::subscriptions as native, AppState};
use axum::{
    body::Bytes,
    extract::{FromRequestParts, State},
    http::{request::Parts, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use std::sync::Arc;

enum Owner {
    Compat(User),
    Native(AuthUser),
}

#[async_trait::async_trait]
impl FromRequestParts<Arc<AppState>> for Owner {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Response> {
        let user = User::from_request_parts(parts, state).await;
        if let Ok(User(id)) = &user {
            if id.parse::<z_billing_core::UserId>().is_err()
                || (state.store.payments_pool().is_some()
                    && customers::lookup(state, id)
                        .await
                        .map_err(IntoResponse::into_response)?
                        .is_some())
            {
                return Ok(Self::Compat(User(id.clone())));
            }
        }
        if let Ok(native) = AuthUser::from_request_parts(parts, state).await {
            if state
                .store
                .get_account(&native.user_id)
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?
                .is_some()
            {
                return Ok(Self::Native(native));
            }
        }
        user.map(Self::Compat).map_err(IntoResponse::into_response)
    }
}

async fn zero_pro(
    State(state): State<Arc<AppState>>,
    owner: Owner,
    body: Result<Json<native::ZosSubscribeRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return invalid().into_response();
    };
    match owner {
        Owner::Compat(User(user)) => subscribe(&state, &user, &body).await.into_response(),
        Owner::Native(auth) => native::subscribe_zero_pro(State(state), auth, Json(body))
            .await
            .into_response(),
    }
}

async fn cancel_subscription(
    State(state): State<Arc<AppState>>,
    owner: Owner,
    body: Bytes,
) -> Response {
    let request = match parse_cancel(&body) {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    match owner {
        Owner::Compat(User(user)) => cancel(&state, &user, &request).await.into_response(),
        Owner::Native(auth) if request.kind() == "ZERO" => {
            native::cancel_zero_pro(State(state), auth)
                .await
                .into_response()
        }
        Owner::Native(_) => Json(serde_json::json!({"cancelled":true})).into_response(),
    }
}

fn parse_cancel(body: &[u8]) -> Result<Cancel, CompatError> {
    if body.is_empty() {
        return Ok(Cancel::default());
    }
    serde_json::from_slice::<Option<Cancel>>(body)
        .map(Option::unwrap_or_default)
        .map_err(|_| invalid())
}

/// Native accounts only have a ZERO subscription. Never answer a WILDER
/// request with native ZERO data, even when both products use the same login.
async fn status(
    State(state): State<Arc<AppState>>,
    owner: Owner,
    query: Result<axum::extract::Query<Cancel>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(axum::extract::Query(query)) = query else {
        return invalid().into_response();
    };
    let none = Json(serde_json::json!({"subscription": null}));
    match owner {
        Owner::Native(auth) if query.kind() == "ZERO" => {
            native::status_zero_pro(State(state), auth)
                .await
                .into_response()
        }
        Owner::Native(_) => none.into_response(),
        Owner::Compat(User(id)) => compat_status(&state, &id, query.kind())
            .await
            .into_response(),
    }
}

async fn compat_status(
    state: &AppState,
    user: &str,
    kind: &str,
) -> Result<Json<serde_json::Value>, CompatError> {
    // Explicit projection: no processor operation keys or internal flags in responses.
    let subscription: Option<serde_json::Value> = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
            'id', s.id, 'userId', c.billing_id, 'type', s.type,
            'stripeSubscriptionId', s.stripe_subscription_id, 'status', s.status,
            'latestPaymentIntentId', s.latest_payment_intent_id,
            'currentPeriodEnd', to_char(s.current_period_end AT TIME ZONE 'UTC', $3),
            'firstSubscribedAt', to_char(s.first_subscribed_at AT TIME ZONE 'UTC', $3),
            'subscribedAt', to_char(s.subscribed_at AT TIME ZONE 'UTC', $3),
            'cancelledAt', to_char(s.cancelled_at AT TIME ZONE 'UTC', $3),
            'createdAt', to_char(s.created_at AT TIME ZONE 'UTC', $3),
            'updatedAt', to_char(s.updated_at AT TIME ZONE 'UTC', $3))
        FROM compat_subscriptions s JOIN compat_customers c USING (zero_user_id)
        WHERE s.zero_user_id=$1 AND s.type=$2
          AND (s.stripe_subscription_id IS NOT NULL OR s.status IS NOT NULL)"#,
    )
    .bind(user)
    .bind(kind)
    .bind(r#"YYYY-MM-DD"T"HH24:MI:SS.MS"Z""#)
    .fetch_optional(super::pool(state)?)
    .await?;
    Ok(Json(serde_json::json!({"subscription": subscription})))
}

pub(crate) fn mutations() -> axum::Router<Arc<AppState>> {
    use axum::routing::post;
    axum::Router::new()
        .route("/status", axum::routing::get(status))
        .route("/zero-pro", post(zero_pro))
        .route("/cancel", post(cancel_subscription))
}
