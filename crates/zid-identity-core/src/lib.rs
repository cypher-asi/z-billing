//! # zid-identity-core
//!
//! Identity Core subsystem for cryptographic identity management.
//!
//! This is the foundational subsystem responsible for:
//! - Identity creation and lifecycle management
//! - Machine Key registry and enrollment
//! - Neural Key ceremonies (recovery, rotation)
//! - Namespace management
//! - Profiles (name, bio, status, avatar)

#![warn(clippy::all)]

pub mod errors;
pub mod managed_keys;
pub mod profile;
mod service;
pub mod traits;
pub mod types;

pub use errors::{IdentityCoreError, Result};
pub use managed_keys::{ManagedIdentityKey, ManagedKeyring};
pub use profile::{
    AvatarImage, AvatarRef, FieldUpdate, ImageType, Profile, ProfileError, ProfileUpdate,
};
pub use service::{
    CreateManagedIdentityRequest, CreateManagedIdentityResponse, IdentityCoreService,
    ManagedKeyMigrationReport, TierStatusResponse, UpgradeIdentityRequest, UpgradeIdentityResponse,
    NAMESPACE_INVITE_TTL_SECS, REAUTH_MAX_AGE_SECS,
};
pub use traits::{
    CreateManagedIdentityParams, CreateManagedIdentityResult, EventPublisher, IdentityCore,
};
pub use types::*;
