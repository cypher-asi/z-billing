//! Parsing and checking an authorize request (RFC 6749 4.1.1, 4.1.2.1;
//! RFC 7636 4.3).
//!
//! Errors come in two kinds. A missing or unknown `client_id`, or a
//! `redirect_uri` that is not exactly registered for it, is *fatal*: the
//! user is told and never redirected anywhere. Any other problem is
//! *redirectable*: it may be reported to the client's own exact redirect
//! URI as `error`, `error_description` and `state`.

use std::collections::HashMap;

use serde::Deserialize;
use zid_sessions::is_valid_code_challenge;

use crate::oauth_clients::{OAuthClient, OAuthClients};

/// Longest `state` echoed back; longer ones are refused.
const MAX_STATE_LEN: usize = 512;

/// The parameters of an authorize request, from the query or a JSON body.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizeParams {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub state: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
}

impl AuthorizeParams {
    /// The authorize parameters of a parsed query; others are ignored.
    pub fn from_map(mut map: HashMap<String, String>) -> Self {
        let mut take = |name: &str| map.remove(name);
        Self {
            response_type: take("response_type"),
            client_id: take("client_id"),
            redirect_uri: take("redirect_uri"),
            state: take("state"),
            code_challenge: take("code_challenge"),
            code_challenge_method: take("code_challenge_method"),
        }
    }
}

/// A urlencoded query or form as a map; a repeated name is refused
/// (RFC 6749 3.1, 3.2).
pub(super) fn parse_params(raw: &str) -> Result<HashMap<String, String>, &'static str> {
    let mut map = HashMap::new();
    for (name, value) in form_urlencoded::parse(raw.as_bytes()) {
        if map.insert(name.into_owned(), value.into_owned()).is_some() {
            return Err("a parameter is repeated");
        }
    }
    Ok(map)
}

/// A problem that must not be redirected: its description.
pub(super) struct Fatal(pub &'static str);

/// A problem that may be reported to the client.
pub(super) struct Problem {
    pub error: &'static str,
    pub description: &'static str,
}

/// A registered client and one of its exact redirect URIs.
pub(super) struct RegisteredRedirect<'a> {
    pub client: &'a OAuthClient,
    pub redirect_uri: String,
    state: Option<String>,
}

impl RegisteredRedirect<'_> {
    /// The redirect URI reporting `error` (with `state`).
    pub fn error_url(&self, error: &str, description: &str) -> String {
        self.with_query(&[("error", error), ("error_description", description)])
    }

    /// The redirect URI carrying `code` (with `state`).
    pub fn code_url(&self, code: &str) -> String {
        self.with_query(&[("code", code)])
    }

    fn with_query(&self, pairs: &[(&str, &str)]) -> String {
        let mut query = form_urlencoded::Serializer::new(String::new());
        for (name, value) in pairs {
            query.append_pair(name, value);
        }
        if let Some(state) = &self.state {
            query.append_pair("state", state);
        }
        let separator = if self.redirect_uri.contains('?') {
            '&'
        } else {
            '?'
        };
        format!("{}{separator}{}", self.redirect_uri, query.finish())
    }
}

/// A request that may be approved.
pub(super) struct Valid<'a> {
    pub client: RegisteredRedirect<'a>,
    pub code_challenge: String,
}

/// The outcome of [`check_authorize`].
pub(super) enum Checked<'a> {
    Fatal(Fatal),
    Redirectable(RegisteredRedirect<'a>, Problem),
    Valid(Valid<'a>),
}

/// Check `params` against the registry.
pub(super) fn check_authorize<'a>(
    clients: &'a OAuthClients,
    params: &AuthorizeParams,
) -> Checked<'a> {
    let Some(client) = params.client_id.as_deref().and_then(|id| clients.get(id)) else {
        return Checked::Fatal(Fatal("client_id is missing or not registered"));
    };
    let Some(redirect_uri) = params
        .redirect_uri
        .as_deref()
        .filter(|uri| client.allows_redirect_uri(uri))
    else {
        return Checked::Fatal(Fatal(
            "redirect_uri is missing or not registered for this client",
        ));
    };
    let state = params
        .state
        .clone()
        .filter(|state| !state.is_empty() && state.len() <= MAX_STATE_LEN);
    let target = RegisteredRedirect {
        client,
        redirect_uri: redirect_uri.to_string(),
        state: state.clone(),
    };
    let problem = |error, description| Problem { error, description };
    let found = match params.response_type.as_deref() {
        None | Some("") => Err(problem("invalid_request", "response_type is required")),
        Some("code") => Ok(()),
        Some(_) => Err(problem(
            "unsupported_response_type",
            "only response_type=code is supported",
        )),
    }
    .and_then(|()| match state {
        Some(_) => Ok(()),
        None => Err(problem(
            "invalid_request",
            "state is required (at most 512 characters)",
        )),
    })
    .and_then(|()| match params.code_challenge_method.as_deref() {
        Some("S256") => Ok(()),
        _ => Err(problem(
            "invalid_request",
            "code_challenge_method must be S256",
        )),
    })
    .and_then(|()| match params.code_challenge.as_deref() {
        Some(challenge) if is_valid_code_challenge(challenge) => Ok(challenge.to_string()),
        _ => Err(problem(
            "invalid_request",
            "code_challenge must be an S256 challenge",
        )),
    });
    match found {
        Ok(code_challenge) => Checked::Valid(Valid {
            client: target,
            code_challenge,
        }),
        Err(problem) => Checked::Redirectable(target, problem),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REDIRECT: &str = "https://zpay.zero.tech/operator/api/sign-in/callback";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    fn valid() -> AuthorizeParams {
        AuthorizeParams {
            response_type: Some("code".into()),
            client_id: Some("zpay-operator".into()),
            redirect_uri: Some(REDIRECT.into()),
            state: Some("st/a te&x".into()),
            code_challenge: Some(CHALLENGE.into()),
            code_challenge_method: Some("S256".into()),
        }
    }

    /// A change to a valid request and the error it must produce.
    type Change = (fn(&mut AuthorizeParams), &'static str);

    fn outcome(params: &AuthorizeParams) -> Result<String, (Option<String>, &'static str)> {
        let clients = OAuthClients::zero_tech_defaults();
        match check_authorize(&clients, params) {
            Checked::Fatal(Fatal(description)) => Err((None, description)),
            Checked::Redirectable(target, problem) => Err((
                Some(target.error_url(problem.error, problem.description)),
                problem.error,
            )),
            Checked::Valid(valid) => Ok(valid.client.code_url("the-code")),
        }
    }

    #[test]
    fn a_valid_request_gets_the_exact_uri_with_code_and_state() {
        let url = outcome(&valid()).unwrap();
        assert_eq!(url, format!("{REDIRECT}?code=the-code&state=st%2Fa+te%26x"));
    }

    #[test]
    fn unknown_clients_and_inexact_uris_are_never_redirected() {
        let mut cases = Vec::new();
        for client_id in [None, Some("unknown"), Some("ZPAY-OPERATOR")] {
            let mut p = valid();
            p.client_id = client_id.map(Into::into);
            cases.push(p);
        }
        for uri in [
            None,
            Some("https://zpay.zero.tech/operator"),
            Some("https://zpay.zero.tech/operator/api/sign-in/callback/"),
            Some("https://evil.com/"),
        ] {
            let mut p = valid();
            p.redirect_uri = uri.map(Into::into);
            cases.push(p);
        }
        for params in cases {
            let (url, _) = outcome(&params).unwrap_err();
            assert!(url.is_none(), "{params:?}");
        }
    }

    #[test]
    fn other_problems_go_back_to_the_client_with_state() {
        let changes: [Change; 6] = [
            (
                |p| p.response_type = Some("token".into()),
                "unsupported_response_type",
            ),
            (|p| p.response_type = None, "invalid_request"),
            (
                |p| p.code_challenge_method = Some("plain".into()),
                "invalid_request",
            ),
            (|p| p.code_challenge_method = None, "invalid_request"),
            (
                |p| p.code_challenge = Some("short".into()),
                "invalid_request",
            ),
            (|p| p.code_challenge = None, "invalid_request"),
        ];
        for (change, error) in changes {
            let mut params = valid();
            change(&mut params);
            let (url, got) = outcome(&params).unwrap_err();
            assert_eq!(got, error);
            let url = url.expect("redirectable");
            assert!(
                url.starts_with(&format!("{REDIRECT}?error={error}&")),
                "{url}"
            );
            assert!(url.ends_with("&state=st%2Fa+te%26x"), "{url}");
        }
    }

    #[test]
    fn a_missing_or_huge_state_is_refused_without_echo() {
        for state in [
            None,
            Some(String::new()),
            Some("s".repeat(MAX_STATE_LEN + 1)),
        ] {
            let mut params = valid();
            params.state = state;
            let (url, error) = outcome(&params).unwrap_err();
            assert_eq!(error, "invalid_request");
            assert!(!url.unwrap().contains("state="));
        }
    }

    #[test]
    fn repeated_parameters_are_refused() {
        assert!(parse_params("a=1&b=2").is_ok());
        assert!(parse_params("a=1&a=1").is_err());
        assert!(parse_params("redirect_uri=x&redirect_uri=y").is_err());
        let map = parse_params("client_id=zpay-operator&utm=x").unwrap();
        let params = AuthorizeParams::from_map(map);
        assert_eq!(params.client_id.as_deref(), Some("zpay-operator"));
    }
}
