//! # zid-policy
//!
//! Policy Engine for authorization, rate limiting, and approval requirements.

#![warn(clippy::all)]

pub mod engine;
pub mod errors;
pub mod evaluator;
pub mod ip_limits;
pub mod login_limits;
pub mod rate_limit;
mod stored_counter;
pub mod types;

pub use engine::{PolicyEngine, PolicyEngineImpl};
pub use errors::{PolicyError, Result};
pub use evaluator::{PolicyEvaluator, IDENTITY_FROZEN_REASON, MACHINE_REVOKED_REASON};
pub use ip_limits::{IpAdmission, IpLimit, IpLimiter, IpWindow};
pub use login_limits::{
    Admission, Backoff, LoginAttempts, LoginLimitConfig, LoginLimiter, LoginSubject,
};
pub use rate_limit::{AsyncRateLimiter, LimitState, PersistentRateLimiter, RateLimiter};
pub use types::*;
