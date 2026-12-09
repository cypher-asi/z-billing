//! Integrations service implementation.

mod api_keys;
mod events;
mod retention;
mod webhooks;

pub use api_keys::{API_KEY_PREFIX, MAX_KEY_GRACE_SECS};
pub use events::MAX_EVENTS_PAGE;
pub use retention::IntegrationsCleanupStats;
pub use webhooks::{validate_webhook_url, DrainReport};

use crate::traits::Integrations;
use crate::types::*;
use crate::{Error, Result};
use std::sync::Arc;
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_storage::{column_families::*, Storage};

/// Integrations service implementation.
///
/// Stateless apart from storage: event sequences, the event feed and the
/// webhook outbox all live in storage, so every server instance sees the
/// same events in the same order (see `docs/architecture/one-service-plan.md`).
pub struct IntegrationsService<S: Storage> {
    pub(crate) storage: Arc<S>,
    /// Accept `http://` webhook URLs on loopback hosts (local proofs only).
    pub(crate) allow_http_loopback_webhooks: bool,
}

impl<S: Storage + 'static> IntegrationsService<S> {
    /// Create new integrations service
    pub fn new(storage: Arc<S>) -> Self {
        Self {
            storage,
            allow_http_loopback_webhooks: false,
        }
    }

    /// Allow `http://localhost`-style webhook URLs (a local test sink); every
    /// other webhook must use HTTPS.
    pub fn with_http_loopback_webhooks(mut self, allow: bool) -> Self {
        self.allow_http_loopback_webhooks = allow;
        self
    }

    /// Every registered service, revoked ones included.
    pub(crate) async fn list_all_services(&self) -> Result<Vec<IntegrationService>> {
        let rows: Vec<(Vec<u8>, IntegrationService)> =
            self.storage.scan_all(CF_INTEGRATION_SERVICES).await?;
        Ok(rows.into_iter().map(|(_, service)| service).collect())
    }

    /// Check if event has been processed by service (deduplication)
    pub async fn is_event_processed(&self, service_id: Uuid, event_id: Uuid) -> Result<bool> {
        let key = (service_id.as_bytes(), event_id.as_bytes());
        let key_bytes: Vec<u8> = key.0.iter().chain(key.1.iter()).copied().collect();

        let result: Option<u64> = self.storage.get(CF_PROCESSED_EVENT_IDS, &key_bytes).await?;

        Ok(result.is_some())
    }

    /// Mark event as processed (deduplication)
    pub async fn mark_event_processed(&self, service_id: Uuid, event_id: Uuid) -> Result<()> {
        let key = (service_id.as_bytes(), event_id.as_bytes());
        let key_bytes: Vec<u8> = key.0.iter().chain(key.1.iter()).copied().collect();
        let value = current_timestamp();

        // Store with 1-hour TTL (would need Storage trait support for TTL)
        self.storage
            .put(CF_PROCESSED_EVENT_IDS, &key_bytes, &value)
            .await?;

        Ok(())
    }

    /// List all services (for admin operations)
    ///
    /// Note: This requires Storage trait support for prefix scanning
    pub async fn list_services(&self) -> Result<Vec<IntegrationService>> {
        // Note: This is a placeholder implementation
        // In production, would implement scan_prefix on Storage trait
        self.list_all_services().await
    }
}

impl<S: Storage + 'static> Integrations for IntegrationsService<S> {
    async fn register_service(&self, request: RegisterServiceRequest) -> Result<Uuid> {
        // Validate request
        if request.service_name.len() > 128 {
            return Err(Error::ServiceNameTooLong);
        }

        if request.namespace_filter.len() > 100 {
            return Err(Error::TooManyNamespaces);
        }

        // Validate webhook URL if provided
        if let Some(webhook_config) = &request.webhook_config {
            validate_webhook_url(&webhook_config.url, self.allow_http_loopback_webhooks)?;
        }

        // Create service
        let service_id = Uuid::new_v4();
        let service = IntegrationService {
            service_id,
            service_name: request.service_name,
            client_cert_fingerprint: [0; 32],
            namespace_filter: request.namespace_filter,
            scopes: request.scopes,
            webhook_config: request.webhook_config,
            created_at: current_timestamp(),
            last_used_at: None,
            revoked: false,
            revoked_at: None,
        };

        // Store service
        self.storage
            .put(CF_INTEGRATION_SERVICES, &service_id.as_bytes(), &service)
            .await?;

        Ok(service_id)
    }

    async fn revoke_service(&self, service_id: Uuid) -> Result<()> {
        // Get service
        let mut service: IntegrationService = self
            .storage
            .get(CF_INTEGRATION_SERVICES, &service_id.as_bytes())
            .await?
            .ok_or(Error::UnknownService)?;

        // Mark as revoked
        service.revoked = true;
        service.revoked_at = Some(current_timestamp());

        // Update service
        self.storage
            .put(CF_INTEGRATION_SERVICES, &service_id.as_bytes(), &service)
            .await?;

        Ok(())
    }

    async fn publish_event(&self, mut event: RevocationEvent) -> Result<()> {
        if event.event_id.is_nil() {
            event.event_id = Uuid::new_v4();
        }
        if event.timestamp == 0 {
            event.timestamp = current_timestamp();
        }
        event.sequence = self.next_sequence(event.namespace_id).await?;
        self.storage
            .put(
                CF_REVOCATION_EVENTS,
                &events::event_key(event.namespace_id, event.sequence),
                &event,
            )
            .await?;
        // Delivery happens only from the outbox drain (cron), never here.
        self.enqueue_webhooks(&event).await
    }

    async fn update_webhook_config(
        &self,
        service_id: Uuid,
        webhook_config: Option<WebhookConfig>,
    ) -> Result<()> {
        // Get service
        let mut service: IntegrationService = self
            .storage
            .get(CF_INTEGRATION_SERVICES, &service_id.as_bytes())
            .await?
            .ok_or(Error::UnknownService)?;

        // Validate webhook URL if provided
        if let Some(config) = &webhook_config {
            validate_webhook_url(&config.url, self.allow_http_loopback_webhooks)?;
        }

        // Update webhook config
        service.webhook_config = webhook_config;

        // Store service
        self.storage
            .put(CF_INTEGRATION_SERVICES, &service_id.as_bytes(), &service)
            .await?;

        Ok(())
    }

    async fn get_service(&self, service_id: Uuid) -> Result<IntegrationService> {
        self.storage
            .get(CF_INTEGRATION_SERVICES, &service_id.as_bytes())
            .await?
            .ok_or(Error::UnknownService)
    }
}

/// Check if event should be delivered to service (namespace filtering)
pub fn should_deliver_event(service: &IntegrationService, event: &RevocationEvent) -> bool {
    // Empty namespace_filter = all namespaces
    if service.namespace_filter.is_empty() {
        return true;
    }

    // Check if event's namespace is in filter
    service.namespace_filter.contains(&event.namespace_id)
}

/// Check if service has scope for event type
pub fn has_event_scope(service: &IntegrationService, event_type: EventType) -> bool {
    match event_type {
        EventType::MachineRevoked => service.scopes.contains(&Scope::EventsMachineRevoked),
        EventType::SessionRevoked => service.scopes.contains(&Scope::EventsSessionRevoked),
        EventType::IdentityFrozen | EventType::IdentityDisabled => {
            service.scopes.contains(&Scope::EventsIdentityFrozen)
        }
    }
}

#[cfg(test)]
mod tests;
