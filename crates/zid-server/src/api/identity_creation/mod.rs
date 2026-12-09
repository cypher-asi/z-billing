//! Identity creation API endpoints for managed identities.
//!
//! Email identity creation uses the OPAQUE protocol (2 round-trips):
//!   init → blinded registration request → response
//!   finish → registration upload → identity created + auto-login
//!
//! Wallet sign-up signs an EIP-4361 message over a server nonce.

mod handlers;
pub(crate) mod helpers;
mod types;
mod upgrade;

pub use handlers::{
    complete_oauth_identity, complete_wallet_identity, create_email_identity_finish,
    create_email_identity_init, initiate_oauth_identity, initiate_wallet_identity,
};
pub use upgrade::{get_tier_status, upgrade_identity};
