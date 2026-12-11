//! Server half of the zero sign in redirect flow (authorization code + PKCE
//! S256) for the operator console.
//!
//! - [`config`]: the `ZERO_SIGN_IN_*` settings.
//! - `pkce`: per-attempt state and verifier, and the S256 challenge.
//! - `cookie`: the short-lived `__Host-zpay-sign-in` cookie tying a callback
//!   to the browser that started it.
//! - `exchange`: the back-channel code-for-token request to zauth.
//!
//! The access token that comes back is never trusted as is: the callback
//! handler runs it through [`crate::zero_sign_in::ZeroSignIn::verify`] and the
//! operator grant before storing it as the console cookie.

pub(crate) mod config;
pub(crate) mod cookie;
pub(crate) mod exchange;
pub(crate) mod pkce;

pub use config::{RawRedirectSignIn, RedirectSignInConfig, SignInConfigError};
pub(crate) use exchange::RedirectSignIn;
