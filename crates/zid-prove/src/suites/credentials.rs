//! Checks on `/v1/credentials` shared by the sign-up suites: a new identity
//! lists the method it signed up with, and cannot remove it.

use anyhow::{bail, Result};
use serde_json::json;

use crate::api::short;
use crate::ctx::{Ctx, Session};

/// `GET /v1/credentials` lists exactly `method_type`/`method_id`, primary.
pub async fn lists_only(
    ctx: &Ctx,
    session: &Session,
    method_type: &str,
    method_id: &str,
) -> Result<String> {
    let reply = ctx
        .api
        .get("/v1/credentials", session.token())
        .await?
        .expect(200)?;
    let listed = reply["credentials"].as_array().cloned().unwrap_or_default();
    let [only] = listed.as_slice() else {
        bail!("expected one credential: {}", short(&reply));
    };
    let id = only["method_id"].as_str().unwrap_or_default();
    if only["method_type"] != method_type
        || !id.eq_ignore_ascii_case(method_id)
        || only["primary"] != true
    {
        bail!("unexpected credential: {}", short(&reply));
    }
    Ok(format!("{method_type} {id} (primary)"))
}

/// Deleting the identity's only method answers 409 and keeps it.
pub async fn last_method_kept(
    ctx: &Ctx,
    session: &Session,
    method_type: &str,
    method_id: &str,
) -> Result<String> {
    let path = format!("/v1/credentials/{method_type}/{method_id}");
    let refused = ctx
        .api
        .delete(&path, session.token(), &json!({}))
        .await?
        .expect_error(409)?;
    lists_only(ctx, session, method_type, method_id).await?;
    Ok(refused)
}
