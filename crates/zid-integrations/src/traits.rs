//! Trait definitions for integrations subsystem.

use crate::types::*;
use crate::Result;
use uuid::Uuid;

/// Integrations & Events subsystem trait
pub trait Integrations: Send + Sync {
    /// Register new integration service
    ///
    /// # Arguments
    /// * `request` - Service registration request
    ///
    /// # Returns
    /// * Service ID
    ///
    /// The service authenticates with API keys issued by
    /// `IntegrationsService::issue_api_key`.
    ///
    /// # Errors
    /// * `InvalidNamespaceFilter` - Invalid namespace filter
    fn register_service(
        &self,
        request: RegisterServiceRequest,
    ) -> impl std::future::Future<Output = Result<Uuid>> + Send;

    /// Revoke integration service
    ///
    /// # Arguments
    /// * `service_id` - Service ID to revoke
    ///
    /// # Errors
    /// * `UnknownService` - Service not found
    fn revoke_service(
        &self,
        service_id: Uuid,
    ) -> impl std::future::Future<Output = Result<()>> + Send;

    /// Publish revocation event
    ///
    /// # Arguments
    /// * `event` - Revocation event to publish
    ///
    /// # Errors
    /// * `SequenceGenerationFailed` - Failed to generate sequence number
    fn publish_event(
        &self,
        event: RevocationEvent,
    ) -> impl std::future::Future<Output = Result<()>> + Send;

    /// Update webhook configuration
    ///
    /// # Arguments
    /// * `service_id` - Service ID
    /// * `webhook_config` - New webhook configuration
    ///
    /// # Errors
    /// * `UnknownService` - Service not found
    /// * `InvalidWebhookUrl` - Invalid webhook URL
    fn update_webhook_config(
        &self,
        service_id: Uuid,
        webhook_config: Option<WebhookConfig>,
    ) -> impl std::future::Future<Output = Result<()>> + Send;

    /// Get integration service by ID
    ///
    /// # Arguments
    /// * `service_id` - Service ID
    ///
    /// # Errors
    /// * `UnknownService` - Service not found
    fn get_service(
        &self,
        service_id: Uuid,
    ) -> impl std::future::Future<Output = Result<IntegrationService>> + Send;
}
