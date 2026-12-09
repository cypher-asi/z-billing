//! Event bridges: revocations from identity-core and sessions become
//! integration events.
//!
//! Only zid-server knows all three event types, so the conversion lives here
//! and the crate dependency graph stays as it is. Each bridge publishes
//! through `IntegrationsService::publish_event`, which stores the event (the
//! polling feed) and queues webhooks in the outbox.
//!
//! Decision D2 of the one-service plan: the event is published after the
//! state change, in the same request. A publish failure is logged with the
//! identity, event type and namespace and is not returned: the revocation
//! itself has already taken effect.

use async_trait::async_trait;
use std::sync::Arc;
use uuid::Uuid;
use zid_integrations::{EventType, Integrations, IntegrationsService, RevocationEvent};
use zid_storage::{AnyStorage, Storage, CF_SESSIONS};

/// Publish `event`, logging (not returning) a failure.
async fn publish(integrations: &IntegrationsService<AnyStorage>, event: RevocationEvent) {
    let (identity_id, namespace_id, event_type) =
        (event.identity_id, event.namespace_id, event.event_type);
    if let Err(error) = integrations.publish_event(event).await {
        tracing::error!(
            %identity_id,
            %namespace_id,
            event_type = event_type.event_name(),
            %error,
            "Publishing a revocation event failed; the revocation itself stands"
        );
    }
}

/// identity-core events (machine revoked, identity frozen or disabled).
pub struct IdentityEventBridge {
    integrations: Arc<IntegrationsService<AnyStorage>>,
}

impl IdentityEventBridge {
    pub fn new(integrations: Arc<IntegrationsService<AnyStorage>>) -> Self {
        Self { integrations }
    }
}

fn identity_event_type(event_type: zid_identity_core::EventType) -> EventType {
    use zid_identity_core::EventType as Core;
    match event_type {
        Core::MachineRevoked => EventType::MachineRevoked,
        Core::SessionRevoked => EventType::SessionRevoked,
        Core::IdentityFrozen => EventType::IdentityFrozen,
        Core::IdentityDisabled => EventType::IdentityDisabled,
    }
}

#[async_trait]
impl zid_identity_core::EventPublisher for IdentityEventBridge {
    async fn publish(
        &self,
        event: zid_identity_core::RevocationEvent,
    ) -> zid_identity_core::Result<()> {
        let converted = RevocationEvent {
            event_id: event.event_id,
            event_type: identity_event_type(event.event_type),
            namespace_id: event.namespace_id,
            identity_id: event.identity_id,
            machine_id: event.machine_id,
            session_id: event.session_id,
            sequence: 0,
            timestamp: event.timestamp,
            reason: event.reason,
        };
        publish(&self.integrations, converted).await;
        Ok(())
    }
}

/// Session events (a session, every session or a token family revoked).
///
/// Session events carry no namespace: it is read from the stored session,
/// falling back to the identity's personal namespace (same id as the
/// identity) when there is no session.
pub struct SessionEventBridge {
    integrations: Arc<IntegrationsService<AnyStorage>>,
    storage: Arc<AnyStorage>,
}

impl SessionEventBridge {
    pub fn new(
        integrations: Arc<IntegrationsService<AnyStorage>>,
        storage: Arc<AnyStorage>,
    ) -> Self {
        Self {
            integrations,
            storage,
        }
    }

    async fn namespace_of(&self, event: &zid_sessions::RevocationEvent) -> Uuid {
        let Some(session_id) = event.session_id else {
            return event.identity_id;
        };
        let session: Option<zid_sessions::Session> = self
            .storage
            .get(CF_SESSIONS, session_id.as_bytes())
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%session_id, %error, "Session lookup for an event failed");
                None
            });
        session.map_or(event.identity_id, |session| session.namespace_id)
    }
}

fn session_event_type(event_type: zid_sessions::RevocationEventType) -> EventType {
    use zid_sessions::RevocationEventType as Session;
    match event_type {
        Session::MachineRevoked => EventType::MachineRevoked,
        Session::IdentityFrozen => EventType::IdentityFrozen,
        Session::SessionRevoked | Session::AllSessionsRevoked | Session::TokenFamilyRevoked => {
            EventType::SessionRevoked
        }
    }
}

#[async_trait]
impl zid_sessions::EventPublisher for SessionEventBridge {
    async fn publish_revocation_event(
        &self,
        event: zid_sessions::RevocationEvent,
    ) -> zid_sessions::Result<()> {
        let converted = RevocationEvent {
            event_id: Uuid::nil(),
            event_type: session_event_type(event.event_type),
            namespace_id: self.namespace_of(&event).await,
            identity_id: event.identity_id,
            machine_id: event.machine_id,
            session_id: event.session_id,
            sequence: 0,
            timestamp: event.timestamp,
            reason: event.reason.unwrap_or_default(),
        };
        publish(&self.integrations, converted).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_session_revocation_maps_to_an_integration_event() {
        use zid_sessions::RevocationEventType as Session;
        let cases = [
            (Session::SessionRevoked, EventType::SessionRevoked),
            (Session::AllSessionsRevoked, EventType::SessionRevoked),
            (Session::TokenFamilyRevoked, EventType::SessionRevoked),
            (Session::MachineRevoked, EventType::MachineRevoked),
            (Session::IdentityFrozen, EventType::IdentityFrozen),
        ];
        for (session, expected) in cases {
            assert_eq!(session_event_type(session), expected);
        }
        assert_eq!(
            identity_event_type(zid_identity_core::EventType::IdentityDisabled),
            EventType::IdentityDisabled
        );
    }
}
