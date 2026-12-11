//! Profile over HTTP on Postgres: reading and editing the text fields,
//! uploading, replacing and removing the avatar, the public avatar link,
//! and the validation errors.

#[path = "../common/email_api.rs"]
mod email_api;

use email_api::*;
use reqwest::{header, Method, StatusCode};
use serde_json::{json, Value};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
const GIF: &[u8] =
    b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024;

/// Send `method` to `path` with an optional JSON or raw body.
async fn send(
    api: &Api,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Body>,
) -> (StatusCode, Value) {
    let mut request = api.http.request(method, format!("{}{path}", api.base));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    request = match body {
        Some(Body::Json(value)) => request.json(&value),
        Some(Body::Raw(bytes, content_type)) => request
            .header(header::CONTENT_TYPE, content_type)
            .body(bytes),
        None => request,
    };
    let response = request.send().await.expect("request");
    let status = response.status();
    (status, response.json().await.unwrap_or(Value::Null))
}

enum Body {
    Json(Value),
    Raw(Vec<u8>, &'static str),
}

async fn patch(api: &Api, token: &str, body: Value) -> (StatusCode, Value) {
    let body = Some(Body::Json(body));
    send(api, Method::PATCH, "/v1/profile", Some(token), body).await
}

async fn upload(
    api: &Api,
    token: &str,
    bytes: &[u8],
    declared: &'static str,
) -> (StatusCode, Value) {
    let body = Some(Body::Raw(bytes.to_vec(), declared));
    send(api, Method::PUT, "/v1/profile/avatar", Some(token), body).await
}

/// The path of an `avatar_url` (absolute, on the server's `APP_BASE_URL`),
/// to fetch it from the test server.
fn avatar_path(profile: &Value) -> TestResult<String> {
    let url = field(profile, "avatar_url")?;
    let base = zid_server::email::EmailConfig::log().app_base_url;
    let path = url
        .strip_prefix(base.as_str())
        .ok_or("avatar_url not on APP_BASE_URL")?;
    assert!(path.starts_with("/v1/avatars/"), "{url}");
    Ok(path.to_string())
}

/// Status, content type, cache policy and bytes of an avatar link, fetched
/// without a token as an `<img>` would.
async fn fetch_avatar(api: &Api, path: &str) -> (StatusCode, String, String, Vec<u8>) {
    let response = api
        .http
        .get(format!("{}{path}", api.base))
        .send()
        .await
        .expect("request");
    let header = |name| {
        let value = response.headers().get(name);
        value
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    let (content_type, cache) = (header(header::CONTENT_TYPE), header(header::CACHE_CONTROL));
    let status = response.status();
    let bytes = response.bytes().await.expect("body").to_vec();
    (status, content_type, cache, bytes)
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn profile_fields_are_read_and_updated() -> TestResult {
    let api = Api::start().await?;
    let (identity_id, token) = create_self_custody_identity(&api).await?;
    let (status, empty) = api.get("/v1/profile", Some(&token)).await;
    assert_eq!(status, StatusCode::OK);
    let expected = json!({ "identity_id": identity_id, "name": null, "bio": null,
        "status": null, "avatar_url": null, "updated_at": null });
    assert_eq!(empty, expected);

    let body = json!({ "name": "  Ada  ", "bio": "Line one\nLine two", "status": "Busy" });
    let (status, updated) = patch(&api, &token, body).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(field(&updated, "name")?, "Ada");
    assert_eq!(field(&updated, "bio")?, "Line one\nLine two");
    assert_eq!(field(&updated, "status")?, "Busy");
    assert!(updated["updated_at"].is_string());
    assert_eq!(api.get("/v1/profile", Some(&token)).await.1, updated);

    let (status, cleared) = patch(&api, &token, json!({ "bio": null, "status": " " })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(field(&cleared, "name")?, "Ada", "absent fields are kept");
    assert!(cleared["bio"].is_null() && cleared["status"].is_null());
    let (status, same) = patch(&api, &token, json!({})).await;
    assert_eq!((status, &same), (StatusCode::OK, &cleared));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn profile_updates_are_validated() -> TestResult {
    let api = Api::start().await?;
    let (_, token) = create_self_custody_identity(&api).await?;
    patch(&api, &token, json!({ "name": "Ada" })).await;
    let cases = [
        (
            json!({ "name": "a".repeat(65) }),
            "name is too long (max 64 characters)",
        ),
        (
            json!({ "status": "s".repeat(101) }),
            "status is too long (max 100 characters)",
        ),
        (
            json!({ "bio": "b".repeat(501) }),
            "bio is too long (max 500 characters)",
        ),
        (
            json!({ "name": "Ada\nLovelace" }),
            "name must not contain control characters",
        ),
        (
            json!({ "avatar_url": "https://example.com/a.png" }),
            "Invalid JSON",
        ),
        (json!({ "name": 42 }), "Invalid JSON"),
    ];
    for (body, message) in cases {
        let (status, answer) = patch(&api, &token, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(error_code(&answer), "INVALID_REQUEST");
        let got = answer["error"]["message"].as_str().unwrap_or_default();
        assert!(got.starts_with(message), "{got}");
    }
    let (_, profile) = api.get("/v1/profile", Some(&token)).await;
    assert_eq!(
        field(&profile, "name")?,
        "Ada",
        "refused updates change nothing"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn profile_needs_a_session_and_is_per_identity() -> TestResult {
    let api = Api::start().await?;
    let (alice_id, alice) = create_self_custody_identity(&api).await?;
    let (bob_id, bob) = create_self_custody_identity(&api).await?;
    let png = Some(Body::Raw(PNG.to_vec(), "image/png"));
    let name = Some(Body::Json(json!({ "name": "x" })));
    let calls = [
        (Method::GET, "/v1/profile", None),
        (Method::PATCH, "/v1/profile", name),
        (Method::PUT, "/v1/profile/avatar", png),
        (Method::DELETE, "/v1/profile/avatar", None),
    ];
    for (method, path, body) in calls {
        let (status, _) = send(&api, method.clone(), path, None, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }

    patch(&api, &alice, json!({ "name": "Alice" })).await;
    let (_, bobs) = api.get("/v1/profile", Some(&bob)).await;
    assert_eq!(field(&bobs, "identity_id")?, bob_id);
    assert!(
        bobs["name"].is_null(),
        "an edit only changes the editor's profile"
    );
    let (_, alices) = api.get("/v1/profile", Some(&alice)).await;
    assert_eq!(field(&alices, "identity_id")?, alice_id);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn avatar_is_uploaded_served_replaced_and_removed() -> TestResult {
    let api = Api::start().await?;
    let (_, token) = create_self_custody_identity(&api).await?;
    patch(&api, &token, json!({ "name": "Ada" })).await;

    // The declared type is ignored: the bytes say PNG.
    let (status, first) = upload(&api, &token, PNG, "image/jpeg").await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(field(&first, "name")?, "Ada");
    let first_path = avatar_path(&first)?;
    let (status, content_type, cache, bytes) = fetch_avatar(&api, &first_path).await;
    assert_eq!(
        (status, content_type.as_str()),
        (StatusCode::OK, "image/png")
    );
    assert_eq!(cache, "public, max-age=31536000, immutable");
    assert_eq!(bytes, PNG);

    let (status, second) = upload(&api, &token, GIF, "application/octet-stream").await;
    assert_eq!(status, StatusCode::OK);
    let second_path = avatar_path(&second)?;
    assert_ne!(second_path, first_path, "a new upload gets a new link");
    let (status, content_type, _, bytes) = fetch_avatar(&api, &second_path).await;
    assert_eq!(
        (status, content_type.as_str(), bytes.as_slice()),
        (StatusCode::OK, "image/gif", GIF)
    );
    assert_eq!(
        fetch_avatar(&api, &first_path).await.0,
        StatusCode::NOT_FOUND
    );

    assert_avatar_removed(&api, &token, &second_path).await
}

/// DELETE the avatar: the profile drops it, keeps the rest, and the link
/// at `path` stops working.
async fn assert_avatar_removed(api: &Api, token: &str, path: &str) -> TestResult {
    let delete = Method::DELETE;
    let (status, removed) = send(api, delete, "/v1/profile/avatar", Some(token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(removed["avatar_url"].is_null());
    assert_eq!(field(&removed, "name")?, "Ada");
    assert_eq!(fetch_avatar(api, path).await.0, StatusCode::NOT_FOUND);
    let not_a_uuid = fetch_avatar(api, "/v1/avatars/not-a-uuid").await.0;
    assert_eq!(not_a_uuid, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_avatar_uploads_are_refused() -> TestResult {
    let api = Api::start().await?;
    let (_, token) = create_self_custody_identity(&api).await?;
    let (_, kept) = upload(&api, &token, PNG, "image/png").await;

    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
    let mut too_large = PNG.to_vec();
    too_large.resize(MAX_AVATAR_BYTES + 1, 0);
    let mut largest = PNG.to_vec();
    largest.resize(MAX_AVATAR_BYTES, 0);
    let cases: [(&[u8], StatusCode, &str); 4] = [
        (
            svg,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "UNSUPPORTED_MEDIA_TYPE",
        ),
        (
            b"not an image",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "UNSUPPORTED_MEDIA_TYPE",
        ),
        (b"", StatusCode::BAD_REQUEST, "INVALID_REQUEST"),
        (
            &too_large,
            StatusCode::PAYLOAD_TOO_LARGE,
            "PAYLOAD_TOO_LARGE",
        ),
    ];
    for (bytes, expected, code) in cases {
        let (status, answer) = upload(&api, &token, bytes, "image/png").await;
        assert_eq!((status, error_code(&answer)), (expected, code), "{answer}");
    }
    let (_, profile) = api.get("/v1/profile", Some(&token)).await;
    assert_eq!(
        profile["avatar_url"], kept["avatar_url"],
        "refused uploads change nothing"
    );

    let (status, answer) = upload(&api, &token, &largest, "image/png").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the limit itself is accepted: {answer}"
    );
    Ok(())
}
