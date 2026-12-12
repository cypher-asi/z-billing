# Z-Billing v0.1.0 - Authentication

This document specifies the authentication mechanisms for z-billing.

## Overview

Z-Billing supports two authentication methods:

| Method            | Use Case                           | Header                  |
|-------------------|------------------------------------|-------------------------|
| **ZID JWT**       | End-user requests (frontend apps)  | `Authorization: Bearer <jwt>` |
| **zauth service token** | Service-to-service (aura-gateway) | `Authorization: Bearer <zauth token>` |

## ZERO-ID (ZID) JWT Authentication

The user-facing flow is **zero sign in** through [zauth](https://github.com/cypher-asi/zauth), which wraps [zid](https://github.com/cypher-asi/zid). The token flow below does not require a separate zid login. A verified identity does not establish operator permission. For live operator billing, the zauth integration and the authoritative server-side permission check are still unconfirmed; see the [release hold](../../operator-billing-check.md#release-decision-do-not-mount-the-live-routes).

### Flow

```
┌─────────────────────────────────────────────────────────────────────────────┐
│                      End-User Authentication Flow                           │
└─────────────────────────────────────────────────────────────────────────────┘

  ┌──────────┐       ┌──────────┐       ┌──────────┐       ┌──────────────┐
  │  Client  │       │   ZID    │       │ z-billing│       │  PostgreSQL  │
  │  (App)   │       │          │       │          │       │              │
  └────┬─────┘       └────┬─────┘       └────┬─────┘       └──────┬───────┘
       │                  │                  │                    │
       │ 1. zero sign in  │                  │                    │
       │─────────────────▶│                  │                    │
       │                  │                  │                    │
       │ 2. JWT Token     │                  │                    │
       │◀─────────────────│                  │                    │
       │                  │                  │                    │
       │ 3. API Request + Bearer Token       │                    │
       │────────────────────────────────────▶│                    │
       │                  │                  │                    │
       │                  │ 4. Validate JWT  │                    │
       │                  │◀─────────────────│                    │
       │                  │   (JWKS fetch)   │                    │
       │                  │─────────────────▶│                    │
       │                  │                  │                    │
       │                  │                  │ 5. Process request │
       │                  │                  │───────────────────▶│
       │                  │                  │                    │
       │ 6. Response      │                  │◀───────────────────│
       │◀────────────────────────────────────│                    │
       │                  │                  │                    │
```

### JWT Structure

```json
{
  "sub": "550e8400-e29b-41d4-a716-446655440000",
  "aud": "z-billing",
  "iss": "https://zid.zero.tech",
  "exp": 1735689600,
  "iat": 1735603200
}
```

| Claim | Description                          | Validation                    |
|-------|--------------------------------------|-------------------------------|
| `sub` | Subject (User ID as UUID)            | Parsed as `UserId`            |
| `aud` | Audience                             | Must be `"z-billing"`         |
| `iss` | Issuer                               | Must be `"https://zid.zero.tech"` |
| `exp` | Expiration time (Unix timestamp)     | Must be in the future         |
| `iat` | Issued at time (Unix timestamp)      | Must be in the past           |

### Configuration

| Environment Variable | Default                    | Description                |
|----------------------|----------------------------|----------------------------|
| `AUTH_BASE_URL`      | `https://zid.zero.tech`    | ZID JWKS endpoint base URL |
| `AUTH_AUDIENCE`      | `z-billing`                | Expected JWT audience      |

### AuthUser Extractor

The `AuthUser` extractor validates JWT tokens and provides user context:

```rust
pub struct AuthUser {
    /// The user ID (from JWT sub claim).
    pub user_id: UserId,
    /// The raw subject claim from the JWT.
    pub subject: String,
}
```

### Usage in Handlers

```rust
pub async fn get_account(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,  // Automatically validated
) -> Result<Json<AccountResponse>, ApiError> {
    let account = state.store
        .get_account(&auth.user_id)?
        .ok_or(ApiError::NotFound)?;
    // ...
}
```

### Test Token Format

For development/testing, a simplified token format is supported:

```
Authorization: Bearer test-token:<user-uuid>
```

Example:
```
Authorization: Bearer test-token:550e8400-e29b-41d4-a716-446655440000
```

## Service Authentication (zauth service token)

There is no shared service secret: the `X-API-Key` header and the
`ZPAY_API_KEY` / `SERVICE_API_KEY` settings were removed and grant nothing.
A service calls zpay with a zauth access token for the `z-billing` audience,
issued to its own zauth identity. The full contract, including what zauth
still has to add, is in
[configuration.md](../../configuration.md#aura-gateway-calling-zpay).

### Flow

```
  ┌──────────────┐        ┌──────────────┐        ┌──────────────┐
  │ aura-gateway │        │    zauth     │        │  z-billing   │
  └──────┬───────┘        └──────┬───────┘        └──────┬───────┘
         │ 1. sign in with its   │                       │
         │    own key            │                       │
         │──────────────────────▶│                       │
         │ 2. access token       │                       │
         │    (aud z-billing)    │                       │
         │◀──────────────────────│                       │
         │ 3. POST /v1/usage                             │
         │    Authorization: Bearer <token>              │
         │──────────────────────────────────────────────▶│
         │                       │ 4. JWKS + introspection│
         │                       │◀──────────────────────│
         │                       │  5. sub is an allowed │
         │                       │     service caller?   │
         │ 6. Response                                   │
         │◀──────────────────────────────────────────────│
```

### Checks

The token is verified like an operator console token (EdDSA via zauth's
JWKS, issuer, audience `z-billing`, at most 900 seconds, introspection).
Its `sub` must then be listed in the `service_callers` setting
(`AURA_GATEWAY` in `crates/z-billing-service/src/settings.rs`). No token or
an invalid one answers 401, a valid token from another identity 403, and an
unreachable zauth 503.

### ServiceAuth Extractor

```rust
pub struct ServiceAuth {
    /// The service's name from the settings (never from a request header).
    pub service_name: String,
    /// The service's zauth identity.
    pub identity_id: Uuid,
}
```

### Usage in Handlers

```rust
pub async fn report_usage(
    State(state): State<Arc<AppState>>,
    auth: ServiceAuth,  // Verifies the zauth token and the service caller
    Json(body): Json<UsageRequest>,
) -> Result<Json<UsageResponse>, ApiError> {
    tracing::info!(service = %auth.service_name, "Processing usage");
    // ...
}
```

## Route Protection Matrix

| Route                      | Auth Required      | Method |
|----------------------------|--------------------|--------|
| `GET /health`              | None               | -      |
| `POST /v1/accounts`        | ZID JWT            | User   |
| `GET /v1/accounts/me`      | ZID JWT            | User   |
| `DELETE /v1/accounts/me`   | ZID JWT            | User   |
| `GET /v1/credits/balance`  | ZID JWT            | User   |
| `GET /v1/credits/transactions` | ZID JWT        | User   |
| `POST /v1/credits/purchase` | ZID JWT           | User   |
| `POST /v1/credits/auto-refill` | ZID JWT        | User   |
| `POST /v1/credits/add`     | `X-Admin-Key`      | Admin  |
| `GET /v1/payments`         | ZID JWT            | User   |
| `POST /v1/usage`           | zauth service token | Service|
| `POST /v1/usage/batch`     | zauth service token | Service|
| `POST /v1/usage/check`     | zauth service token | Service|
| `POST /v1/usage/quote`     | zauth service token | Service|
| `POST /v1/credits/*-grant` | zauth service token | Service|
| `POST /webhooks/stripe`    | Stripe Signature   | Webhook|
| `POST /webhooks/lago`      | Lago Signature     | Webhook|

## Error Responses

### Unauthorized (401)

Missing or invalid credentials:

```json
{
  "error": {
    "code": "unauthorized",
    "message": "unauthorized"
  }
}
```

### Forbidden (403)

Valid credentials but insufficient permissions:

```json
{
  "error": {
    "code": "forbidden",
    "message": "forbidden"
  }
}
```

## Security Considerations

### JWT Validation

1. **Signature verification**: JWT signed by ZID using RS256
2. **Expiration check**: Token must not be expired
3. **Audience validation**: Must match expected audience
4. **Issuer validation**: Must match expected issuer

### API Key Security

1. **Secure storage**: Key stored as environment variable
2. **Transport security**: HTTPS required in production
3. **Key rotation**: Support for key rotation without downtime
4. **Logging**: Key never logged, only service name

### Webhook Signature Verification

1. **Stripe**: `stripe-signature` header validated against webhook secret
2. **Lago**: `x-lago-signature` header validated (implementation pending)

## JWT Claims Structure

```rust
pub struct JwtClaims {
    /// Subject (user ID).
    pub sub: String,
    /// Audience.
    pub aud: String,
    /// Issuer.
    pub iss: String,
    /// Expiration time (Unix timestamp).
    pub exp: i64,
    /// Issued at (Unix timestamp).
    pub iat: i64,
}
```

## Future Enhancements

- **JWKS caching**: Cache ZID public keys with TTL
- **Scope-based authorization**: Fine-grained permissions in JWT
- **Service-specific keys**: Different API keys per service
- **Key management**: Integration with secrets manager
