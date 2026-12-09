use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::infra::http_client::HttpClient;
use crate::state::CredentialViewModel;

#[derive(Deserialize, Debug)]
pub struct CredentialRecord {
    pub method_type: String,
    pub method_id: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub verified: bool,
}

#[derive(Deserialize, Debug)]
struct CredentialListResponse {
    pub credentials: Vec<CredentialRecord>,
}

#[derive(Serialize)]
struct LinkEmailBody {
    email: String,
    password: String,
}

pub async fn link_email(
    client: &HttpClient,
    email: &str,
    password: &str,
) -> Result<CredentialViewModel, AppError> {
    let body = LinkEmailBody {
        email: email.to_string(),
        password: password.to_string(),
    };
    let _: serde_json::Value = client.post("/v1/credentials/email", &body).await?;
    Ok(CredentialViewModel {
        method_type: "email".into(),
        method_id: email.to_string(),
        primary: false,
        verified: false,
    })
}

/// Ask the server for the EIP-4361 message the wallet must sign to be linked.
pub async fn wallet_link_message(
    client: &HttpClient,
    wallet_address: &str,
) -> Result<String, AppError> {
    #[derive(Deserialize)]
    struct Resp {
        message: String,
    }
    let body = serde_json::json!({ "address": wallet_address });
    let resp: Resp = client.post("/v1/credentials/wallet/nonce", &body).await?;
    Ok(resp.message)
}

/// Link a wallet with its signature over the message from
/// [`wallet_link_message`].
pub async fn link_wallet(
    client: &HttpClient,
    wallet_address: &str,
    message: &str,
    signature: &str,
) -> Result<CredentialViewModel, AppError> {
    let body = serde_json::json!({
        "message": message,
        "signature": signature.trim(),
    });
    let _: serde_json::Value = client.post("/v1/credentials/wallet", &body).await?;
    Ok(CredentialViewModel {
        method_type: "wallet".into(),
        method_id: wallet_address.to_lowercase(),
        primary: false,
        verified: true,
    })
}

pub async fn initiate_oauth(client: &HttpClient, provider: &str) -> Result<String, AppError> {
    #[derive(Deserialize)]
    struct Resp {
        authorization_url: String,
    }
    let resp: Resp = client
        .post(
            &format!("/v1/credentials/oauth/{provider}"),
            &serde_json::json!({}),
        )
        .await?;
    Ok(resp.authorization_url)
}

pub async fn list(client: &HttpClient) -> Result<Vec<CredentialViewModel>, AppError> {
    let resp: CredentialListResponse = client.get("/v1/credentials").await?;
    Ok(resp
        .credentials
        .into_iter()
        .map(record_to_view_model)
        .collect())
}

pub async fn revoke(
    client: &HttpClient,
    method_type: &str,
    method_id: &str,
) -> Result<(), AppError> {
    client
        .delete_no_body(&format!("/v1/credentials/{method_type}/{method_id}"))
        .await
}

pub async fn set_primary(
    client: &HttpClient,
    method_type: &str,
    method_id: &str,
) -> Result<(), AppError> {
    let _: serde_json::Value = client
        .put(
            &format!("/v1/credentials/{method_type}/{method_id}/primary"),
            &serde_json::json!({}),
        )
        .await?;
    Ok(())
}

fn record_to_view_model(r: CredentialRecord) -> CredentialViewModel {
    CredentialViewModel {
        method_type: r.method_type,
        method_id: r.method_id,
        primary: r.primary,
        verified: r.verified,
    }
}
