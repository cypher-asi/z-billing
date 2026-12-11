//! Settings of the zero sign in redirect flow, read once at startup.
//!
//! The flow is enabled only when `ZERO_SIGN_IN_AUTHORIZE_URL`,
//! `ZERO_SIGN_IN_CLIENT_ID` and `ZERO_SIGN_IN_REDIRECT_URI` are all set and
//! valid. Anything else (nothing set, only some set, any invalid) leaves it
//! disabled; the operator console then falls back to its token sign in.
//! Errors and logs name variables only, never their values.

use reqwest::Url;

/// Authorization endpoint of zauth (where the browser is sent).
pub const AUTHORIZE_URL_VAR: &str = "ZERO_SIGN_IN_AUTHORIZE_URL";
/// The client id zauth knows zpay's operator console by.
pub const CLIENT_ID_VAR: &str = "ZERO_SIGN_IN_CLIENT_ID";
/// Where zauth sends the browser back to.
pub const REDIRECT_URI_VAR: &str = "ZERO_SIGN_IN_REDIRECT_URI";
/// Token endpoint of zauth (optional).
pub const TOKEN_URL_VAR: &str = "ZERO_SIGN_IN_TOKEN_URL";

/// Path appended to `AUTH_BASE_URL` when no token URL is configured.
const DEFAULT_TOKEN_PATH: &str = "/v1/oauth/token";
const MAX_CLIENT_ID_LEN: usize = 128;

/// The four raw settings, as read from the environment. Blank counts as unset.
#[derive(Debug, Clone, Copy, Default)]
pub struct RawRedirectSignIn<'a> {
    /// `ZERO_SIGN_IN_AUTHORIZE_URL`.
    pub authorize_url: Option<&'a str>,
    /// `ZERO_SIGN_IN_CLIENT_ID`.
    pub client_id: Option<&'a str>,
    /// `ZERO_SIGN_IN_REDIRECT_URI`.
    pub redirect_uri: Option<&'a str>,
    /// `ZERO_SIGN_IN_TOKEN_URL`.
    pub token_url: Option<&'a str>,
}

/// Why the redirect flow settings did not produce a configuration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignInConfigError {
    /// A variable is set but unusable.
    #[error("{variable} is invalid: {reason}")]
    Invalid {
        /// The variable at fault.
        variable: &'static str,
        /// What is wrong with it, without quoting the value.
        reason: &'static str,
    },
    /// Some settings are present, but required ones are missing.
    #[error("the redirect sign in needs {}", .missing.join(", "))]
    Incomplete {
        /// The required variables that are unset.
        missing: Vec<&'static str>,
    },
}

/// A validated redirect sign in configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectSignInConfig {
    authorize_url: Url,
    client_id: String,
    redirect_uri: String,
    token_url: Url,
}

impl RedirectSignInConfig {
    /// Read the settings from the environment. `None` (with a log naming the
    /// variables at fault) when the flow is not, or not validly, configured.
    #[must_use]
    pub fn from_env(auth_base_url: &str) -> Option<Self> {
        let get = |name: &str| std::env::var(name).ok();
        let (authorize_url, client_id) = (get(AUTHORIZE_URL_VAR), get(CLIENT_ID_VAR));
        let (redirect_uri, token_url) = (get(REDIRECT_URI_VAR), get(TOKEN_URL_VAR));
        let raw = RawRedirectSignIn {
            authorize_url: authorize_url.as_deref(),
            client_id: client_id.as_deref(),
            redirect_uri: redirect_uri.as_deref(),
            token_url: token_url.as_deref(),
        };
        match Self::from_values(&raw, auth_base_url) {
            Ok(Some(config)) => {
                tracing::info!("zero sign in redirect is enabled for the operator console");
                Some(config)
            }
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "zero sign in redirect is disabled");
                None
            }
        }
    }

    /// Validate raw settings. `Ok(None)` when none is set. `auth_base_url`
    /// supplies the default token URL.
    pub fn from_values(
        raw: &RawRedirectSignIn<'_>,
        auth_base_url: &str,
    ) -> Result<Option<Self>, SignInConfigError> {
        let authorize = present(raw.authorize_url);
        let client_id = present(raw.client_id);
        let redirect = present(raw.redirect_uri);
        let token = present(raw.token_url);
        if [authorize, client_id, redirect, token]
            .iter()
            .all(Option::is_none)
        {
            return Ok(None);
        }
        let authorize_url = authorize
            .map(|value| parse_url(AUTHORIZE_URL_VAR, value))
            .transpose()?;
        let client_id = client_id.map(parse_client_id).transpose()?;
        let redirect_uri = redirect
            .map(|value| parse_url(REDIRECT_URI_VAR, value).map(|_| value.to_owned()))
            .transpose()?;
        let token_url = token
            .map(|value| parse_url(TOKEN_URL_VAR, value))
            .transpose()?;
        let (Some(authorize_url), Some(client_id), Some(redirect_uri)) =
            (authorize_url, client_id, redirect_uri)
        else {
            return Err(SignInConfigError::Incomplete {
                missing: missing_required(authorize, raw.client_id, raw.redirect_uri),
            });
        };
        let token_url = match token_url {
            Some(url) => url,
            None => default_token_url(auth_base_url)?,
        };
        Ok(Some(Self {
            authorize_url,
            client_id,
            redirect_uri,
            token_url,
        }))
    }

    /// The zauth authorization URL to send the browser to for one attempt.
    /// Parameters are form-urlencoded, in the order the contract lists them.
    #[must_use]
    pub fn authorize_location(&self, state: &str, code_challenge: &str) -> String {
        let mut url = self.authorize_url.clone();
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", &self.redirect_uri)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", state);
        url.into()
    }

    pub(crate) fn client_id(&self) -> &str {
        &self.client_id
    }

    pub(crate) fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub(crate) fn token_url(&self) -> &Url {
        &self.token_url
    }
}

fn present(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Names of the required variables that are unset or blank.
fn missing_required(
    authorize: Option<&str>,
    client_id: Option<&str>,
    redirect: Option<&str>,
) -> Vec<&'static str> {
    [
        (AUTHORIZE_URL_VAR, authorize),
        (CLIENT_ID_VAR, present(client_id)),
        (REDIRECT_URI_VAR, present(redirect)),
    ]
    .into_iter()
    .filter(|(_, value)| value.is_none())
    .map(|(name, _)| name)
    .collect()
}

fn default_token_url(auth_base_url: &str) -> Result<Url, SignInConfigError> {
    let base = auth_base_url.trim_end_matches('/');
    parse_url("AUTH_BASE_URL", &format!("{base}{DEFAULT_TOKEN_PATH}"))
}

/// An absolute `https` URL (plain `http` only for `localhost` and
/// `127.0.0.1`) without user info, query or fragment.
fn parse_url(variable: &'static str, raw: &str) -> Result<Url, SignInConfigError> {
    let invalid = |reason| SignInConfigError::Invalid { variable, reason };
    let url = Url::parse(raw).map_err(|_| invalid("not an absolute URL"))?;
    let host = url.host_str().ok_or_else(|| invalid("no host"))?;
    let loopback = matches!(host, "localhost" | "127.0.0.1");
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err(invalid("must be https")),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("must not contain user info"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("must not contain a query or fragment"));
    }
    Ok(url)
}

fn parse_client_id(raw: &str) -> Result<String, SignInConfigError> {
    let valid = raw.len() <= MAX_CLIENT_ID_LEN
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid {
        Ok(raw.to_owned())
    } else {
        Err(SignInConfigError::Invalid {
            variable: CLIENT_ID_VAR,
            reason: "must be at most 128 characters of A-Z a-z 0-9 . _ -",
        })
    }
}

#[cfg(test)]
mod tests;
