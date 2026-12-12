//! zpay HTTP API Service.
//!
//! This crate provides the HTTP API for the zpay service, including:
//!
//! - Account management
//! - Credit balance and transactions
//! - Usage event ingestion
//! - Stripe/Lago webhooks
//!
//! # Authentication
//!
//! The service supports two authentication methods:
//!
//! 1. **ZID JWT tokens** - For end-user requests (dashboard, etc.)
//! 2. **zauth service tokens** - For service-to-service requests from an
//!    allowed service caller ([`service_access`]); there is no shared secret

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![warn(clippy::all)]
#![warn(clippy::pedantic)]
// Allow some pedantic lints that are noisy for Axum handler functions
#![allow(clippy::missing_errors_doc)] // Axum handlers all return Result
#![allow(clippy::unused_async)] // Webhook handlers need async for consistency

pub mod anthropic_cost;
pub mod auth;
mod compat;
pub mod config;
#[cfg(test)]
mod console_identity;
pub mod crypto;
pub mod error;
pub mod handlers;
mod introspection_cache;
pub mod lago;
pub mod mixpanel;
pub mod operator_access;
pub mod routes;
pub mod service_access;
pub mod settings;
pub mod state;
pub mod sign_in_redirect;
pub mod stripe;
pub mod zero_sign_in;

pub use config::ServiceConfig;
pub use error::ApiError;
pub use lago::{CustomerInput, EventInput, LagoClient, SubscriptionInput};
pub use routes::create_router;
pub use state::AppState;
pub use stripe::{StripeClient, StripeError};
