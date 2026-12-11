use super::*;

const AUTHORIZE: &str = "https://zauth.zero.tech/oauth/authorize";
const REDIRECT: &str = "https://zpay.zero.tech/operator/api/sign-in/callback";
const BASE: &str = "https://zid.zero.tech/";

fn full<'a>() -> RawRedirectSignIn<'a> {
    RawRedirectSignIn {
        authorize_url: Some(AUTHORIZE),
        client_id: Some("zpay-operator"),
        redirect_uri: Some(REDIRECT),
        token_url: None,
    }
}

fn parse(raw: &RawRedirectSignIn<'_>) -> Result<Option<RedirectSignInConfig>, SignInConfigError> {
    RedirectSignInConfig::from_values(raw, BASE)
}

#[test]
fn nothing_set_is_disabled_without_an_error() {
    assert_eq!(parse(&RawRedirectSignIn::default()), Ok(None));
    let blank = RawRedirectSignIn {
        authorize_url: Some("  "),
        client_id: Some(""),
        ..RawRedirectSignIn::default()
    };
    assert_eq!(parse(&blank), Ok(None));
}

#[test]
fn all_three_required_settings_enable_the_flow_with_the_default_token_url() {
    let config = parse(&full()).unwrap().unwrap();
    assert_eq!(config.client_id(), "zpay-operator");
    assert_eq!(config.redirect_uri(), REDIRECT);
    assert_eq!(
        config.token_url().as_str(),
        "https://zid.zero.tech/v1/oauth/token"
    );
}

#[test]
fn an_explicit_token_url_overrides_the_default() {
    let raw = RawRedirectSignIn {
        token_url: Some("https://token.zero.tech/oauth/token"),
        ..full()
    };
    let config = parse(&raw).unwrap().unwrap();
    assert_eq!(
        config.token_url().as_str(),
        "https://token.zero.tech/oauth/token"
    );
}

#[test]
fn each_missing_required_setting_disables_the_flow_and_is_named() {
    let cases = [
        (
            RawRedirectSignIn {
                authorize_url: None,
                ..full()
            },
            AUTHORIZE_URL_VAR,
        ),
        (
            RawRedirectSignIn {
                client_id: None,
                ..full()
            },
            CLIENT_ID_VAR,
        ),
        (
            RawRedirectSignIn {
                redirect_uri: None,
                ..full()
            },
            REDIRECT_URI_VAR,
        ),
    ];
    for (raw, name) in cases {
        assert_eq!(
            parse(&raw),
            Err(SignInConfigError::Incomplete {
                missing: vec![name]
            })
        );
    }
    let only_token = RawRedirectSignIn {
        token_url: Some("https://t.zero.tech/token"),
        ..RawRedirectSignIn::default()
    };
    assert_eq!(
        parse(&only_token),
        Err(SignInConfigError::Incomplete {
            missing: vec![AUTHORIZE_URL_VAR, CLIENT_ID_VAR, REDIRECT_URI_VAR]
        })
    );
}

#[test]
fn http_is_allowed_only_for_localhost_and_127_0_0_1() {
    for url in ["http://localhost:3000/cb", "http://127.0.0.1:8080/cb"] {
        let raw = RawRedirectSignIn {
            redirect_uri: Some(url),
            ..full()
        };
        assert!(parse(&raw).unwrap().is_some(), "{url}");
    }
    for url in [
        "http://zpay.zero.tech/cb",
        "http://localhost.evil.test/cb",
        "http://[::1]:8080/cb",
        "http://10.0.0.1/cb",
    ] {
        let raw = RawRedirectSignIn {
            redirect_uri: Some(url),
            ..full()
        };
        assert!(parse(&raw).is_err(), "{url}");
    }
}

#[test]
fn urls_must_be_absolute_without_user_info_query_or_fragment() {
    let bad = [
        "zauth.zero.tech/authorize",
        "/authorize",
        "ftp://zauth.zero.tech/a",
        "javascript:alert(1)",
        "https://user:pw@zauth.zero.tech/a",
        "https://user@zauth.zero.tech/a",
        "https://zauth.zero.tech/a?x=1",
        "https://zauth.zero.tech/a?",
        "https://zauth.zero.tech/a#f",
    ];
    for url in bad {
        let cases = [
            (
                RawRedirectSignIn {
                    authorize_url: Some(url),
                    ..full()
                },
                AUTHORIZE_URL_VAR,
            ),
            (
                RawRedirectSignIn {
                    redirect_uri: Some(url),
                    ..full()
                },
                REDIRECT_URI_VAR,
            ),
            (
                RawRedirectSignIn {
                    token_url: Some(url),
                    ..full()
                },
                TOKEN_URL_VAR,
            ),
        ];
        for (raw, name) in cases {
            assert!(
                matches!(parse(&raw), Err(SignInConfigError::Invalid { variable, .. }) if variable == name),
                "{name} {url}"
            );
        }
    }
}

#[test]
fn client_id_is_short_and_url_safe() {
    let long = "a".repeat(129);
    for id in ["has space", "semi;colon", "slash/x", "ünï", long.as_str()] {
        let raw = RawRedirectSignIn {
            client_id: Some(id),
            ..full()
        };
        assert!(
            matches!(
                parse(&raw),
                Err(SignInConfigError::Invalid {
                    variable: CLIENT_ID_VAR,
                    ..
                })
            ),
            "{id}"
        );
    }
    let longest = "a".repeat(128);
    for id in ["abc.DEF_0-9", longest.as_str()] {
        let raw = RawRedirectSignIn {
            client_id: Some(id),
            ..full()
        };
        assert!(parse(&raw).unwrap().is_some(), "{id}");
    }
}

#[test]
fn a_default_token_url_from_an_unusable_auth_base_url_is_refused() {
    let result = RedirectSignInConfig::from_values(&full(), "http://zid.example.test");
    assert!(matches!(
        result,
        Err(SignInConfigError::Invalid {
            variable: "AUTH_BASE_URL",
            ..
        })
    ));
    let explicit = RawRedirectSignIn {
        token_url: Some("https://token.zero.tech/t"),
        ..full()
    };
    assert!(RedirectSignInConfig::from_values(&explicit, "http://zid.example.test").is_ok());
}

#[test]
fn the_authorize_location_carries_six_form_encoded_parameters_in_order() {
    let raw = RawRedirectSignIn {
        client_id: Some("a.b_c-d"),
        ..full()
    };
    let config = parse(&raw).unwrap().unwrap();
    assert_eq!(
        config.authorize_location("st_ate", "chal-lenge"),
        format!(
            "{AUTHORIZE}?response_type=code&client_id=a.b_c-d\
             &redirect_uri=https%3A%2F%2Fzpay.zero.tech%2Foperator%2Fapi%2Fsign-in%2Fcallback\
             &code_challenge=chal-lenge&code_challenge_method=S256&state=st_ate"
        )
    );
}
