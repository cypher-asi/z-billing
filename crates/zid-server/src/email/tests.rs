use super::resend::ResendSender;
use super::*;
use axum::{extract::State, http::HeaderMap, http::StatusCode, routing::get, routing::post};
use axum::{Json, Router};
use zid_methods::EmailTokenPurpose;

fn message() -> EmailMessage {
    EmailMessage {
        to: "user@example.com".into(),
        subject: "Subject".into(),
        text: "Body".into(),
        html: "<p>Body</p>".into(),
    }
}

/// Authorization header, User-Agent header and body of each request.
type Seen = Arc<Mutex<Vec<(Option<String>, Option<String>, serde_json::Value)>>>;

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// Local stand-in for the Resend API answering with `status`; returns its
/// base URL.
async fn mock_resend(status: StatusCode) -> (String, Seen) {
    let seen: Seen = Arc::default();
    let handler = move |State(seen): State<Seen>,
                        headers: HeaderMap,
                        Json(body): Json<serde_json::Value>| async move {
        let auth = header(&headers, "authorization");
        let agent = header(&headers, "user-agent");
        // Like Resend's validation errors, the answer quotes the recipient.
        let message = format!("Invalid `to` field: {}", body["to"][0]);
        seen.lock().unwrap().push((auth, agent, body));
        (
            status,
            Json(
                serde_json::json!({"id": "email-1", "name": "validation_error", "message": message}),
            ),
        )
    };
    let domains = |headers: HeaderMap| async move {
        if header(&headers, "authorization").as_deref() == Some("Bearer re_send_only") {
            let error = serde_json::json!({"name": "restricted_api_key", "message": "restricted"});
            return (StatusCode::UNAUTHORIZED, Json(error));
        }
        let list = serde_json::json!({"object": "list", "data": [
            {"id": "d1", "name": "zero.tech", "status": "verified"},
            {"id": "d2", "name": "other.test", "status": "pending"},
        ]});
        (StatusCode::OK, Json(list))
    };
    let app = Router::new()
        .route("/emails", post(handler))
        .route("/domains", get(domains))
        .with_state(Arc::clone(&seen));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, seen)
}

#[tokio::test]
async fn resend_posts_the_message_with_the_api_key() {
    let (url, seen) = mock_resend(StatusCode::OK).await;
    let sender = ResendSender::with_api_base("re_key".into(), "zID <a@zero.tech>".into(), url);
    sender.send(&message()).await.unwrap();
    let seen = seen.lock().unwrap();
    let (auth, agent, body) = &seen[0];
    assert_eq!(auth.as_deref(), Some("Bearer re_key"));
    // Resend's edge refuses requests without a User-Agent (403, 1010).
    assert_eq!(agent.as_deref(), Some(super::resend::USER_AGENT));
    assert!(super::resend::USER_AGENT.starts_with("zid-server/"));
    assert_eq!(body["from"], "zID <a@zero.tech>");
    assert_eq!(body["to"], serde_json::json!(["user@example.com"]));
    assert_eq!(body["subject"], "Subject");
    assert_eq!(body["text"], "Body");
}

#[tokio::test]
async fn resend_rejection_is_an_error_with_status() {
    let (url, _) = mock_resend(StatusCode::UNPROCESSABLE_ENTITY).await;
    let sender = ResendSender::with_api_base("k".into(), "f@x.com".into(), url);
    let err = sender.send(&message()).await.unwrap_err();
    assert!(
        matches!(&err, EmailError::Rejected { status: 422, cause, .. } if cause == "validation_error"),
        "{err}"
    );
    let logged = err.to_string();
    assert!(!logged.contains("user@example.com"), "{logged}");
    assert!(logged.contains("[recipient]"), "{logged}");
}

#[tokio::test]
async fn unreachable_provider_is_a_transport_error() {
    let sender =
        ResendSender::with_api_base("k".into(), "f@x.com".into(), "http://127.0.0.1:9".into());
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

#[test]
fn sign_up_link_finishes_on_the_verify_page() {
    let link = templates::compose(
        &issued(EmailTokenPurpose::CompleteSignUp),
        "https://app.test",
    );
    assert_eq!(link.to, "user@example.com");
    assert!(link
        .text
        .contains("https://app.test/verify-email?token=ab12"));
    assert!(link.text.contains("24 hours"));
}

#[test]
fn account_exists_notice_points_to_sign_in_and_carries_no_token() {
    let notice = templates::compose(
        &issued(EmailTokenPurpose::AccountExists),
        "https://app.test",
    );
    assert_eq!(notice.to, "user@example.com");
    assert_eq!(notice.subject, "You already have a zID account");
    for body in [&notice.text, &notice.html] {
        assert!(body.contains("https://app.test/signin"));
        assert!(body.contains("https://app.test/forgot-password"));
        assert!(!body.contains("ab12"));
    }
}

#[tokio::test]
async fn mailer_has_delivered_when_send_token_returns() {
    let captured = CapturedEmails::default();
    let config = EmailConfig::with_provider(EmailProvider::Capture(captured.clone()));
    let mailer = Mailer::from_config(&config);
    assert_eq!(mailer.status(), "capture");
    mailer
        .send_token(issued(EmailTokenPurpose::AttachEmail))
        .await;
    // No waiting: the send finished inside the call, before any response.
    let sent = captured.all();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].text.contains("/verify-email?token=ab12"));
}

/// Sender that never answers, like a provider that hangs.
struct HangingSender;

#[async_trait]
impl EmailSender for HangingSender {
    async fn send(&self, _message: &EmailMessage) -> Result<(), EmailError> {
        std::future::pending().await
    }
}

fn mailer_with(sender: Arc<dyn EmailSender>, min_reply: Duration) -> Mailer {
    Mailer {
        sender,
        app_base_url: "https://app.test".into(),
        from_domain: "zero.tech".into(),
        provider_name: "test",
        status: status::DeliveryStatus::default(),
        send_timeout: EMAIL_SEND_TIMEOUT,
        min_reply,
    }
}

#[tokio::test(start_paused = true)]
async fn a_hanging_provider_is_cut_off_at_the_send_timeout() {
    let mailer = mailer_with(Arc::new(HangingSender), ENUMERATION_SAFE_MIN_REPLY);
    let started = Instant::now();
    let err = mailer.deliver(&message()).await.unwrap_err();
    assert!(
        matches!(err, EmailError::Timeout(t) if t == EMAIL_SEND_TIMEOUT),
        "{err}"
    );
    assert_eq!(started.elapsed(), EMAIL_SEND_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn enumeration_safe_replies_take_the_same_time_with_or_without_an_email() {
    let captured = CapturedEmails::default();
    let floor = ENUMERATION_SAFE_MIN_REPLY;
    let mailer = mailer_with(Arc::new(captured.clone()), floor);
    let cases = [
        None,
        Some(issued(EmailTokenPurpose::ResetPassword)),
        Some(issued(EmailTokenPurpose::VerifySignUp)),
    ];
    for token in cases {
        let started = Instant::now();
        mailer.send_enumeration_safe(started, token).await;
        assert_eq!(started.elapsed(), floor);
    }
    assert_eq!(captured.all().len(), 2);

    let hanging = mailer_with(Arc::new(HangingSender), floor);
    let started = Instant::now();
    let token = Some(issued(EmailTokenPurpose::ResetPassword));
    hanging.send_enumeration_safe(started, token).await;
    assert_eq!(started.elapsed(), floor, "a slow provider does not show");
}

#[test]
fn recipient_domain_hides_the_mailbox() {
    let cases = [
        ("user@example.com", "example.com"),
        ("a@b@c.org", "c.org"),
        ("no-at-sign", "unknown"),
    ];
    for (address, domain) in cases {
        assert_eq!(recipient_domain(address), domain, "{address}");
    }
}

#[test]
fn error_bodies_are_cut_on_a_character_boundary() {
    let cases = [("abc", 5, "abc"), ("abcdef", 3, "abc"), ("aé", 2, "a")];
    for (text, max, expected) in cases {
        let mut text = text.to_string();
        super::resend::truncate_at_char_boundary(&mut text, max);
        assert_eq!(text, expected);
    }
}

#[tokio::test]
async fn resend_reports_the_from_domain_status_in_the_account() {
    let (url, _) = mock_resend(StatusCode::OK).await;
    let cases = [
        ("re_full", "zID <no-reply@zero.tech>", "verified"),
        ("re_full", "no-reply@Other.Test", "pending"),
        (
            "re_full",
            "zID <no-reply@zauth.zero.tech>",
            "not_in_account",
        ),
        (
            "re_send_only",
            "zID <no-reply@zero.tech>",
            "restricted_api_key",
        ),
    ];
    for (key, from, expected) in cases {
        let sender = ResendSender::with_api_base(key.into(), from.into(), url.clone());
        let status = sender.sender_domain_status().await;
        assert_eq!(status.as_deref(), Some(expected), "{from}");
    }
    let unreachable =
        ResendSender::with_api_base("k".into(), "f@x.com".into(), "http://127.0.0.1:9".into());
    let status = unreachable.sender_domain_status().await;
    assert_eq!(status.as_deref(), Some("check_failed"));
}

#[tokio::test]
async fn diagnostics_report_the_last_send_without_the_recipient() {
    let (url, _) = mock_resend(StatusCode::FORBIDDEN).await;
    let sender = ResendSender::with_api_base("re_full".into(), "zID <n@zero.tech>".into(), url);
    let mailer = mailer_with(Arc::new(sender), Duration::ZERO);
    let before = mailer.diagnostics().await;
    assert_eq!(before.from_domain, "zero.tech");
    assert_eq!(before.from_domain_status.as_deref(), Some("verified"));
    assert_eq!(before.last_send, None);

    mailer
        .send_token(issued(EmailTokenPurpose::ResetPassword))
        .await;
    let last = mailer.diagnostics().await.last_send.unwrap();
    assert_eq!(last.outcome, "rejected");
    assert_eq!(last.status, Some(403));
    assert_eq!(last.cause.as_deref(), Some("validation_error"));
    let json = serde_json::to_string(&mailer.diagnostics().await).unwrap();
    assert!(!json.contains("user@example.com"), "{json}");
    assert!(!json.contains("re_full"), "{json}");
}

#[tokio::test]
async fn last_send_is_shared_through_the_store() {
    let cipher = zid_storage::StorageCipher::from_master_key(&[7; 32]).unwrap();
    let store = Arc::new(zid_storage::EncryptedStorage::in_memory(cipher));
    let captured = CapturedEmails::default();
    let config = EmailConfig::with_provider(EmailProvider::Capture(captured));
    let writer = Mailer::from_config(&config).with_status_store(Arc::clone(&store));
    let reader = Mailer::from_config(&config).with_status_store(store);
    writer
        .send_token(issued(EmailTokenPurpose::VerifySignUp))
        .await;
    let seen = reader.diagnostics().await;
    assert_eq!(seen.last_send.map(|s| s.outcome).as_deref(), Some("sent"));
    assert_eq!(seen.from_domain_status, None, "capture cannot tell");
    assert_eq!(seen.from_domain, "zero.tech", "default sender");
}
