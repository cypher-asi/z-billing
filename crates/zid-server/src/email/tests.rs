use super::resend::ResendSender;
use super::*;
use axum::{extract::State, http::HeaderMap, http::StatusCode, routing::post, Json, Router};
use zid_methods::EmailTokenPurpose;

fn message() -> EmailMessage {
    EmailMessage {
        to: "user@example.com".into(),
        subject: "Subject".into(),
        text: "Body".into(),
        html: "<p>Body</p>".into(),
    }
}

type Seen = Arc<Mutex<Vec<(Option<String>, serde_json::Value)>>>;

/// Local stand-in for the Resend API answering with `status`.
async fn mock_resend(status: StatusCode) -> (String, Seen) {
    let seen: Seen = Arc::default();
    let handler = move |State(seen): State<Seen>, headers: HeaderMap, Json(body)| async move {
        let auth = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        seen.lock().unwrap().push((auth, body));
        (
            status,
            Json(serde_json::json!({"id": "email-1", "message": "nope"})),
        )
    };
    let app = Router::new()
        .route("/emails", post(handler))
        .with_state(Arc::clone(&seen));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/emails", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, seen)
}

#[tokio::test]
async fn resend_posts_the_message_with_the_api_key() {
    let (url, seen) = mock_resend(StatusCode::OK).await;
    let sender = ResendSender::with_endpoint("re_key".into(), "zID <a@zero.tech>".into(), url);
    sender.send(&message()).await.unwrap();
    let seen = seen.lock().unwrap();
    let (auth, body) = &seen[0];
    assert_eq!(auth.as_deref(), Some("Bearer re_key"));
    assert_eq!(body["from"], "zID <a@zero.tech>");
    assert_eq!(body["to"], serde_json::json!(["user@example.com"]));
    assert_eq!(body["subject"], "Subject");
    assert_eq!(body["text"], "Body");
}

#[tokio::test]
async fn resend_rejection_is_an_error_with_status() {
    let (url, _) = mock_resend(StatusCode::UNPROCESSABLE_ENTITY).await;
    let sender = ResendSender::with_endpoint("k".into(), "f@x.com".into(), url);
    let err = sender.send(&message()).await.unwrap_err();
    assert!(
        matches!(err, EmailError::Rejected { status: 422, .. }),
        "{err}"
    );
}

#[tokio::test]
async fn unreachable_provider_is_a_transport_error() {
    let sender =
        ResendSender::with_endpoint("k".into(), "f@x.com".into(), "http://127.0.0.1:9/".into());
    let err = sender.send(&message()).await.unwrap_err();
    assert!(matches!(err, EmailError::Transport(_)), "{err}");
}

#[tokio::test]
async fn unconfigured_sender_refuses() {
    let err = UnconfiguredSender.send(&message()).await.unwrap_err();
    assert!(matches!(err, EmailError::NotConfigured));
    assert!(err.to_string().contains(RESEND_API_KEY_ENV));
}

#[test]
fn config_from_env_variables() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        }
    };
    type Case = (
        &'static [(&'static str, &'static str)],
        bool,
        Option<&'static str>,
    );
    let cases: &[Case] = &[
        (&[], false, Some("not_configured")),
        (&[(RESEND_API_KEY_ENV, " ")], false, Some("not_configured")),
        (&[(RESEND_API_KEY_ENV, "re_1")], false, Some("resend")),
        (
            &[(EMAIL_PROVIDER_ENV, "Resend"), (RESEND_API_KEY_ENV, "re_1")],
            false,
            Some("resend"),
        ),
        (&[(EMAIL_PROVIDER_ENV, "log")], true, Some("log")),
        (&[(EMAIL_PROVIDER_ENV, "log")], false, None),
        (&[(EMAIL_PROVIDER_ENV, "smtp")], true, None),
    ];
    for (pairs, allow_log, expected) in cases {
        let result = EmailConfig::from_lookup(env(pairs), *allow_log);
        let got = result.as_ref().ok().map(|c| c.provider.status_name());
        assert_eq!(got, *expected, "{pairs:?}");
    }
    let config = EmailConfig::from_lookup(
        env(&[
            (EMAIL_FROM_ENV, "Team <t@zero.tech>"),
            (APP_BASE_URL_ENV, "http://localhost:3000"),
            (RESEND_API_KEY_ENV, "re_secret"),
        ]),
        false,
    )
    .unwrap();
    assert_eq!(config.from, "Team <t@zero.tech>");
    assert_eq!(config.app_base_url, "http://localhost:3000");
    assert!(!format!("{config:?}").contains("re_secret"));
}

fn issued(purpose: EmailTokenPurpose) -> IssuedEmailToken {
    IssuedEmailToken {
        purpose,
        email: "user@example.com".into(),
        token: "ab12".into(),
        expires_at: 0,
    }
}

#[test]
fn emails_link_to_the_app_pages() {
    let verify = templates::compose(&issued(EmailTokenPurpose::VerifySignUp), "https://app.test");
    assert_eq!(verify.to, "user@example.com");
    assert!(verify
        .text
        .contains("https://app.test/verify-email?token=ab12"));
    assert!(verify
        .html
        .contains("https://app.test/verify-email?token=ab12"));
    let reset = templates::compose(
        &issued(EmailTokenPurpose::ResetPassword),
        "https://app.test",
    );
    assert!(reset
        .text
        .contains("https://app.test/reset-password?token=ab12"));
    assert!(reset.text.contains("30 minutes"));
}

#[tokio::test]
async fn mailer_delivers_in_the_background() {
    let captured = CapturedEmails::default();
    let config = EmailConfig::with_provider(EmailProvider::Capture(captured.clone()));
    let mailer = Mailer::from_config(&config);
    assert_eq!(mailer.status(), "capture");
    mailer.send_token(issued(EmailTokenPurpose::AttachEmail));
    let found = captured
        .wait_for("user@example.com", 1, Duration::from_secs(5))
        .await;
    assert_eq!(found.len(), 1);
    assert!(found[0].text.contains("/verify-email?token=ab12"));
}
