use super::*;

const ADDRESS: &str = "0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed";
const NOW: u64 = 1_750_000_000;

/// Change to an issued message that must make it fail the checks.
type Mutation = fn(&mut SiweMessage);

fn record(purpose: WalletNoncePurpose) -> WalletNonceRecord {
    WalletNonceRecord {
        purpose,
        wallet_type: WalletType::Ethereum,
        address: ADDRESS.to_string(),
        chain_id: "1".to_string(),
        identity_id: None,
        issued_at: NOW,
        expires_at: NOW + DEFAULT_WALLET_NONCE_TTL_SECS,
    }
}

fn sign_in() -> ExpectedProof {
    ExpectedProof {
        purpose: WalletNoncePurpose::SignIn,
        identity_id: None,
    }
}

fn issued(record: &WalletNonceRecord) -> SiweMessage {
    issue_message(&WalletAuthConfig::default(), record, "n0nce0123456789").unwrap()
}

fn check(message: &SiweMessage, record: &WalletNonceRecord, now: u64) -> Result<()> {
    check_message(
        &WalletAuthConfig::default(),
        &sign_in(),
        record,
        message,
        now,
    )
}

#[test]
fn eip55_matches_reference_vectors() {
    for expected in [
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
        "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359",
        "0xdbF03B407c01E7cD3CBea99509d93f8DDDC8C6FB",
        "0xD1220A0cf47c7B9Be7A2E6BA89F429762e7b9aDb",
    ] {
        assert_eq!(eip55_checksum(&expected.to_lowercase()), expected);
    }
}

#[test]
fn issued_message_passes_checks() {
    let record = record(WalletNoncePurpose::SignIn);
    let message = issued(&record);
    assert_eq!(message.domain, "zauth.zero.tech");
    assert_eq!(
        message.address,
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"
    );
    assert_eq!(message.chain_id, "1");
    check(&message, &record, NOW + 10).unwrap();
}

#[test]
fn mismatching_fields_are_rejected() {
    let record = record(WalletNoncePurpose::SignIn);
    let base = issued(&record);
    let cases: Vec<(&str, Mutation)> = vec![
        ("domain", |m| m.domain = "zauth.zero.tech.evil.com".into()),
        ("uri", |m| m.uri = "https://evil.example/login".into()),
        ("uri scheme", |m| m.uri = "ftp://zauth.zero.tech".into()),
        ("version", |m| m.version = "2".into()),
        ("chain", |m| m.chain_id = "137".into()),
        ("address", |m| {
            m.address = "0x0000000000000000000000000000000000000001".into()
        }),
        ("account", |m| m.account = SiweAccount::Solana),
        ("statement", |m| m.statement = Some("Hello".into())),
        ("issued in future", |m| {
            m.issued_at += chrono::Duration::hours(1)
        }),
        ("not before", |m| {
            m.not_before = Some(m.issued_at + chrono::Duration::hours(1))
        }),
    ];
    for (name, mutate) in cases {
        let mut message = base.clone();
        mutate(&mut message);
        assert!(
            matches!(
                check(&message, &record, NOW + 10),
                Err(AuthMethodsError::WalletMessageInvalid(_))
            ),
            "{name} should be rejected"
        );
    }
}

#[test]
fn address_case_does_not_matter() {
    let record = record(WalletNoncePurpose::SignIn);
    let mut message = issued(&record);
    message.address = ADDRESS.to_uppercase().replace("0X", "0x");
    check(&message, &record, NOW).unwrap();
}

#[test]
fn expired_nonce_or_message_is_rejected() {
    let record = record(WalletNoncePurpose::SignIn);
    let message = issued(&record);
    let after_nonce = record.expires_at + 1;
    assert!(matches!(
        check(&message, &record, after_nonce),
        Err(AuthMethodsError::WalletNonceExpired)
    ));

    let mut short = message.clone();
    short.expiration_time = Some(short.issued_at + chrono::Duration::seconds(30));
    assert!(matches!(
        check(&short, &record, NOW + 31),
        Err(AuthMethodsError::WalletNonceExpired)
    ));
}

#[test]
fn nonce_is_bound_to_purpose_and_identity() {
    let link = WalletNonceRecord {
        identity_id: Some(Uuid::new_v4()),
        ..record(WalletNoncePurpose::Link)
    };
    let message = issued(&link);
    let config = WalletAuthConfig::default();
    let as_sign_in = check_message(&config, &sign_in(), &link, &message, NOW);
    assert!(matches!(
        as_sign_in,
        Err(AuthMethodsError::WalletMessageInvalid(_))
    ));
    let other_identity = ExpectedProof {
        purpose: WalletNoncePurpose::Link,
        identity_id: Some(Uuid::new_v4()),
    };
    let result = check_message(&config, &other_identity, &link, &message, NOW);
    assert!(matches!(
        result,
        Err(AuthMethodsError::WalletMessageInvalid(_))
    ));
    let owner = ExpectedProof {
        purpose: WalletNoncePurpose::Link,
        identity_id: link.identity_id,
    };
    check_message(&config, &owner, &link, &message, NOW).unwrap();
}

#[test]
fn chain_ids_follow_configuration() {
    let config = WalletAuthConfig {
        evm_chain_ids: vec![8453, 1],
        ..WalletAuthConfig::default()
    };
    let default = resolve_chain_id(&config, WalletType::Ethereum, None).unwrap();
    assert_eq!(default, "8453");
    assert_eq!(
        resolve_chain_id(&config, WalletType::Base, Some("1")).unwrap(),
        "1"
    );
    assert!(resolve_chain_id(&config, WalletType::Ethereum, Some("137")).is_err());
    assert!(resolve_chain_id(&config, WalletType::Ethereum, Some("one")).is_err());
    let solana = resolve_chain_id(&config, WalletType::Solana, None).unwrap();
    assert_eq!(solana, SOLANA_MAINNET_CHAIN_ID);
    assert!(resolve_chain_id(&config, WalletType::Solana, Some("devnet")).is_err());
}

#[test]
fn local_domain_with_port_is_supported() {
    let config = WalletAuthConfig {
        domain: "localhost:3000".to_string(),
        uri: "http://localhost:3000".to_string(),
        ..WalletAuthConfig::default()
    };
    let record = record(WalletNoncePurpose::SignIn);
    let message = issue_message(&config, &record, "n0nce0123456789").unwrap();
    check_message(&config, &sign_in(), &record, &message, NOW).unwrap();
}

#[test]
fn config_validation_requires_uri_on_domain() {
    WalletAuthConfig::default().validate().unwrap();
    let off_domain = WalletAuthConfig {
        uri: "https://zauth.zero.tech.evil.com".to_string(),
        ..WalletAuthConfig::default()
    };
    assert!(off_domain.validate().is_err());
    let no_chains = WalletAuthConfig {
        evm_chain_ids: Vec::new(),
        ..WalletAuthConfig::default()
    };
    assert!(no_chains.validate().is_err());
}
