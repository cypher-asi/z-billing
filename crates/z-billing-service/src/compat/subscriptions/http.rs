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

pub(crate) fn mutations() -> axum::Router<Arc<AppState>> {
    use axum::routing::post;
    axum::Router::new()
        .route("/zero-pro", post(zero_pro))
        .route("/cancel", post(cancel_subscription))
}
