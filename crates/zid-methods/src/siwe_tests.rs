use super::*;

/// A message as the `siwe` JavaScript library renders it.
const LIBRARY_MESSAGE: &str = "example.com wants you to sign in with your Ethereum account:
0xAd472fbB6781BbBDfC4Efea378ed428083541748

Sign in to use the app.

URI: https://example.com
Version: 1
Chain ID: 1
Nonce: 12341234
Issued At: 2022-03-17T12:45:13.610Z
Expiration Time: 2023-03-17T12:45:13.610Z
Request ID: some_id
Resources:
- https://example.com/my-web2-claim.json
- ipfs://bafybeiemxf5abjwjbikoz4mc3a3dla6ual3jsgpdr4cjr3oz3evfyavhwq/";

fn sample() -> SiweMessage {
    SiweMessage {
        domain: "zauth.zero.tech".to_string(),
        account: SiweAccount::Ethereum,
        address: "0xAd472fbB6781BbBDfC4Efea378ed428083541748".to_string(),
        statement: Some("Sign in to zauth.".to_string()),
        uri: "https://zauth.zero.tech".to_string(),
        version: "1".to_string(),
        chain_id: "1".to_string(),
        nonce: "a1b2c3d4e5f6a7b8".to_string(),
        issued_at: parse_time("2025-01-01T00:00:00Z").unwrap(),
        expiration_time: Some(parse_time("2025-01-01T00:05:00Z").unwrap()),
        not_before: None,
        request_id: None,
        resources: Vec::new(),
    }
}

#[test]
fn parses_library_message() {
    let message = SiweMessage::parse(LIBRARY_MESSAGE).unwrap();
    assert_eq!(message.domain, "example.com");
    assert_eq!(message.account, SiweAccount::Ethereum);
    assert_eq!(
        message.address,
        "0xAd472fbB6781BbBDfC4Efea378ed428083541748"
    );
    assert_eq!(
        message.statement.as_deref(),
        Some("Sign in to use the app.")
    );
    assert_eq!(message.uri, "https://example.com");
    assert_eq!(message.chain_id, "1");
    assert_eq!(message.nonce, "12341234");
    assert_eq!(message.request_id.as_deref(), Some("some_id"));
    assert_eq!(message.resources.len(), 2);
    assert!(message.expiration_time.is_some());
    assert!(message.not_before.is_none());
}

#[test]
fn rendered_message_parses_back() {
    let mut message = sample();
    message.resources = vec!["https://zauth.zero.tech/terms".to_string()];
    message.request_id = Some("req-1".to_string());
    message.not_before = Some(message.issued_at);
    let text = message.to_message_string();
    assert_eq!(SiweMessage::parse(&text).unwrap(), message);
}

#[test]
fn renders_exact_eip4361_layout() {
    let expected = "zauth.zero.tech wants you to sign in with your Ethereum account:
0xAd472fbB6781BbBDfC4Efea378ed428083541748

Sign in to zauth.

URI: https://zauth.zero.tech
Version: 1
Chain ID: 1
Nonce: a1b2c3d4e5f6a7b8
Issued At: 2025-01-01T00:00:00Z
Expiration Time: 2025-01-01T00:05:00Z";
    assert_eq!(sample().to_message_string(), expected);
}

#[test]
fn message_without_statement_round_trips() {
    let mut message = sample();
    message.statement = None;
    let text = message.to_message_string();
    assert!(text.contains("1748\n\n\nURI: "));
    assert_eq!(SiweMessage::parse(&text).unwrap(), message);
}

#[test]
fn solana_header_is_recognised() {
    let mut message = sample();
    message.account = SiweAccount::Solana;
    message.chain_id = "mainnet".to_string();
    let text = message.to_message_string();
    assert!(text.contains("with your Solana account:"));
    assert_eq!(
        SiweMessage::parse(&text).unwrap().account,
        SiweAccount::Solana
    );
}

#[test]
fn rejects_malformed_messages() {
    let good = sample().to_message_string();
    let cases = [
        (
            "legacy format",
            "Sign in to zid\nTimestamp: 1\nWallet: 0xabc".to_string(),
        ),
        ("crlf", good.replace('\n', "\r\n")),
        (
            "missing nonce",
            good.replace("Nonce: a1b2c3d4e5f6a7b8\n", ""),
        ),
        ("short nonce", good.replace("a1b2c3d4e5f6a7b8", "abc")),
        (
            "non-alphanumeric nonce",
            good.replace("a1b2c3d4e5f6a7b8", "a1b2-c3d4-e5f6"),
        ),
        (
            "bad timestamp",
            good.replace("2025-01-01T00:00:00Z", "yesterday"),
        ),
        (
            "fields out of order",
            good.replace("Version: 1\nChain ID: 1", "Chain ID: 1\nVersion: 1"),
        ),
        ("trailing line", format!("{good}\nextra")),
        ("trailing newline", format!("{good}\n")),
        (
            "unknown account",
            good.replace("Ethereum account", "Bitcoin account"),
        ),
        (
            "empty domain",
            good.replace("zauth.zero.tech wants", " wants"),
        ),
        (
            "truncated",
            good.lines().take(3).collect::<Vec<_>>().join("\n"),
        ),
    ];
    for (name, text) in cases {
        assert!(
            matches!(
                SiweMessage::parse(&text),
                Err(AuthMethodsError::WalletMessageInvalid(_))
            ),
            "{name} should be rejected"
        );
    }
}
