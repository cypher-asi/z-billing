# zid API v1 Reference

Complete endpoint reference for the zid REST API.

## Table of Contents

- [Health](#health)
- [Identity Management](#identity-management)
- [Machine Keys](#machine-keys)
- [Namespaces](#namespaces)
- [Authentication](#authentication)
- [OAuth](#oauth)
- [Sessions](#sessions)
- [Credentials](#credentials)
- [Profile](#profile)
- [Post-Quantum Cryptography](#post-quantum-cryptography)
- [Integrations](#integrations)

---

## Health

Health check endpoints for monitoring and orchestration.

### GET /health

Liveness probe. Returns 200 if the server process is running.

**Authentication:** None

**Response:**

```json
{
  "status": "ok",
  "version": "0.1.1",
  "timestamp": 1705838400,
  "commit": "0123456789abcdef0123456789abcdef01234567",
  "commit_short": "0123456"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `status` | string | Always `"ok"` if responding |
| `version` | string | Server version from Cargo.toml |
| `timestamp` | integer | Current Unix timestamp (seconds) |
| `commit` | string | Full git commit sha the server was built from, or `"unknown"` |
| `commit_short` | string | First 7 characters of `commit`, or `"unknown"` |

---

### GET /health/ready

Readiness probe. Returns 200 if the server is ready to accept traffic, including database connectivity.

**Authentication:** None

**Response (200 OK):**

```json
{
  "status": "ready",
  "database": "connected",
  "timestamp": 1705838400
}
```

**Response (503 Service Unavailable):**

```json
{
  "status": "not_ready",
  "database": "disconnected",
  "timestamp": 1705838400
}
```

| Field | Type | Description |
|-------|------|-------------|
| `status` | string | `"ready"` or `"not_ready"` |
| `database` | string | `"connected"` or `"disconnected"` |
| `timestamp` | integer | Current Unix timestamp (seconds) |

---

## Identity Management

Endpoints for creating and managing cryptographic identities.

### Identity Tiers

zid supports two identity tiers:

| Tier | ISK Source | Shamir Backup | Creation Method |
|------|-----------|---------------|-----------------|
| **Managed** | Server (from service master key) | No | Email, OAuth, or Wallet login |
| **Self-Sovereign** | Client (from Neural Key) | Yes (3-of-5) | `POST /v1/identity` with client-generated keys |

Managed identities are automatically created when users sign up via email/password, OAuth, or wallet authentication. Self-sovereign identities require client-side Neural Key generation and provide full ceremony support.

Managed identities can be upgraded to self-sovereign through an upgrade ceremony.

---

### POST /v1/identity

Create a new self-sovereign identity with an initial machine key.

**Authentication:** None (public endpoint)

**Request Body:**

```json
{
  "identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "identity_signing_public_key": "a1b2c3d4...",
  "authorization_signature": "e5f6g7h8...",
  "machine_key": {
    "machine_id": "660e8400-e29b-41d4-a716-446655440001",
    "signing_public_key": "i9j0k1l2...",
    "encryption_public_key": "m3n4o5p6...",
    "pq_signing_public_key": "q7r8s9t0...(3904 hex chars)...",
    "pq_encryption_public_key": "u1v2w3x4...(2368 hex chars)...",
    "capabilities": ["AUTHENTICATE", "SIGN", "ENCRYPT"],
    "device_name": "My Laptop",
    "device_platform": "macos"
  },
  "namespace_name": "Personal",
  "created_at": 1705838400
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `identity_id` | UUID | Yes | Client-generated identity ID |
| `identity_signing_public_key` | string | Yes | Ed25519 public key (hex, 64 chars) |
| `authorization_signature` | string | Yes | Signature proving key ownership (hex, 128 chars) |
| `machine_key` | object | Yes | Initial machine key for this identity |
| `machine_key.machine_id` | UUID | Yes | Client-generated machine ID |
| `machine_key.signing_public_key` | string | Yes | Ed25519 public key (hex, 64 chars) |
| `machine_key.encryption_public_key` | string | Yes | X25519 public key (hex, 64 chars) |
| `machine_key.pq_signing_public_key` | string | Yes | ML-DSA-65 public key (hex, 3904 chars) |
| `machine_key.pq_encryption_public_key` | string | Yes | ML-KEM-768 public key (hex, 2368 chars) |
| `machine_key.capabilities` | array | Yes | Capability strings (see below) |
| `machine_key.device_name` | string | Yes | Human-readable device name |
| `machine_key.device_platform` | string | Yes | Platform identifier (e.g., "macos", "windows", "linux", "ios", "android") |
| `namespace_name` | string | Yes | Name for the personal namespace |
| `created_at` | integer | Yes | Unix timestamp (must match signature) |

**Machine Key Capabilities:**

| Capability | Description |
|------------|-------------|
| `FULL_DEVICE` | All capabilities (convenience alias) |
| `AUTHENTICATE` | Can authenticate to zid |
| `SIGN` | Can sign challenges and messages |
| `ENCRYPT` | Can encrypt/decrypt data |
| `SVK_UNWRAP` | Can unwrap vault keys (zero-vault integration) |
| `MLS_MESSAGING` | Can participate in MLS messaging groups |
| `VAULT_OPERATIONS` | Can access vault operations |
| `SERVICE_MACHINE` | Service-level machine (automated systems) |

**PQ-Hybrid Keys:**

All machine keys use PQ-Hybrid cryptography, combining classical keys (Ed25519 + X25519) with post-quantum keys (ML-DSA-65 + ML-KEM-768) for defense against both classical and quantum computing threats.

| Field | Size | Description |
|-------|------|-------------|
| `signing_public_key` | 64 hex chars (32 bytes) | Ed25519 public key (RFC 8032) |
| `encryption_public_key` | 64 hex chars (32 bytes) | X25519 public key (RFC 7748) |
| `pq_signing_public_key` | 3,904 hex chars (1,952 bytes) | ML-DSA-65 public key (FIPS 204) |
| `pq_encryption_public_key` | 2,368 hex chars (1,184 bytes) | ML-KEM-768 public key (FIPS 203) |

**Response (200 OK):**

```json
{
  "identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "machine_id": "660e8400-e29b-41d4-a716-446655440001",
  "namespace_id": "550e8400-e29b-41d4-a716-446655440000",
  "created_at": "2025-01-21T12:00:00Z"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `identity_id` | UUID | Created identity ID |
| `machine_id` | UUID | Enrolled machine ID |
| `namespace_id` | UUID | Personal namespace ID (same as identity_id) |
| `created_at` | string | RFC 3339 timestamp |

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Invalid hex encoding, missing fields, invalid capabilities, or PQ key size mismatch |
| `INVALID_SIGNATURE` | Authorization signature verification failed |
| `CONFLICT` | Identity or machine ID already exists |

---

### GET /v1/identity/:identity_id

Get identity details.

**Authentication:** Bearer token required

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `identity_id` | UUID | Identity to retrieve |

**Response (200 OK):**

```json
{
  "identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "identity_signing_public_key": "a1b2c3d4...",
  "status": "active",
  "created_at": "2025-01-21T12:00:00Z"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `identity_id` | UUID | Identity ID |
| `identity_signing_public_key` | string | Current public key (hex, 64 chars) |
| `status` | string | One of: `active`, `frozen`, `disabled`, `deleted` |
| `created_at` | string | RFC 3339 timestamp |

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `NOT_FOUND` | Identity does not exist |

---

### POST /v1/identity/freeze

Freeze an identity. Frozen identities cannot authenticate until unfrozen.

**Authentication:** Bearer token required

**Request Body:**

```json
{
  "approver_machine_ids": [
    "660e8400-e29b-41d4-a716-446655440001",
    "770e8400-e29b-41d4-a716-446655440002"
  ],
  "approval_signatures": [
    "a1b2c3d4...",
    "e5f6g7h8..."
  ],
  "reason": "security_incident"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `approver_machine_ids` | array | Conditional | Machine IDs providing approval (required for security-related freezes) |
| `approval_signatures` | array | Conditional | Signatures from approvers (hex, 128 chars each) |
| `reason` | string | Yes | Freeze reason |

**Freeze Reasons:**

| Reason | Multi-party Required | Description |
|--------|---------------------|-------------|
| `security_incident` | Yes | Suspected security breach |
| `suspicious_activity` | Yes | Unusual account activity detected |
| `user_requested` | No | User-initiated freeze |
| `administrative` | No | Administrative action |

**Response (200 OK):**

```json
{
  "success": true,
  "message": "Identity frozen successfully"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | Multi-party approval required but not provided |
| `INVALID_SIGNATURE` | Approval signature verification failed |

---

### POST /v1/identity/unfreeze

Unfreeze a previously frozen identity. Requires multi-party approval.

**Authentication:** Bearer token required

**Request Body:**

```json
{
  "approver_machine_ids": [
    "660e8400-e29b-41d4-a716-446655440001",
    "770e8400-e29b-41d4-a716-446655440002"
  ],
  "approval_signatures": [
    "a1b2c3d4...",
    "e5f6g7h8..."
  ]
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `approver_machine_ids` | array | Yes | Machine IDs providing approval (minimum 2) |
| `approval_signatures` | array | Yes | Signatures from approvers (hex, 128 chars each) |

**Response (200 OK):**

```json
{
  "success": true,
  "message": "Identity unfrozen successfully"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | Insufficient approvals |
| `INVALID_SIGNATURE` | Approval signature verification failed |

---

### POST /v1/identity/recovery

Recover a self-sovereign identity onto a new machine, e.g. after losing every device. The identity keeps its ID; the new machine is enrolled and every other machine of the identity is revoked.

**Authentication:** None. The request is authorized by the identity key: the client rebuilds it from 3 Neural Shards and signs the canonical recovery message (`version || identity_id || machine_id || len || machine_public_key || capabilities || timestamp || nonce`) under the signing purpose `zauth-identity-recovery`.

**Request Body:**

```json
{
  "identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "machine_key": {
    "machine_id": "660e8400-e29b-41d4-a716-446655440001",
    "public_key": "02...",
    "capabilities": ["AUTHENTICATE", "SIGN", "ENCRYPT"],
    "device_name": "Replacement Laptop",
    "device_platform": "linux"
  },
  "timestamp": 1733700000,
  "nonce": "9f86d081...",
  "signature": "..."
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `identity_id` | UUID | Yes | Identity to recover (kept unchanged) |
| `machine_key` | object | Yes | New machine; its key comes from a fresh device root on that machine |
| `timestamp` | integer | Yes | Unix seconds; accepted within 300 s of server time |
| `nonce` | string | Yes | 32 random bytes (hex); each nonce is accepted once |
| `signature` | string | Yes | Identity signature over the recovery message (hex) |

**Response (200 OK):**

```json
{
  "identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "machine_id": "660e8400-e29b-41d4-a716-446655440001"
}
```

**Errors:**

| Status | Code | Description |
|--------|------|-------------|
| 400 | `INVALID_SIGNATURE` | Signature does not verify for this identity, machine key, timestamp and nonce |
| 400 | `INVALID_REQUEST` | Timestamp outside the window, malformed fields, or managed identity |
| 403 | `IDENTITY_FROZEN` | Frozen identities cannot be recovered |
| 403 | `FORBIDDEN` | Disabled or deleted identity |
| 404 | `NOT_FOUND` | Unknown identity |
| 409 | `CONFLICT` | Nonce already used (replay) or machine ID already exists |

---

### POST /v1/identity/rotation

Rotate the identity signing key. This is a high-risk operation requiring multi-party approval.

**Authentication:** Bearer token required

**Request Body:**

```json
{
  "new_identity_signing_public_key": "a1b2c3d4...",
  "rotation_signature": "e5f6g7h8...",
  "approver_machine_ids": [
    "660e8400-e29b-41d4-a716-446655440001",
    "770e8400-e29b-41d4-a716-446655440002"
  ],
  "approval_signatures": [
    "i9j0k1l2...",
    "m3n4o5p6..."
  ]
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `new_identity_signing_public_key` | string | Yes | New Ed25519 public key (hex, 64 chars) |
| `rotation_signature` | string | Yes | Signature from current identity key proving authorization (hex, 128 chars) |
| `approver_machine_ids` | array | Yes | Machine IDs providing approval (minimum 2) |
| `approval_signatures` | array | Yes | Signatures from approvers (hex, 128 chars each) |

**Rotation Signature Format:**

The `rotation_signature` must sign the message: `"rotate" || identity_id || new_identity_signing_public_key`

**Response (200 OK):**

```json
{
  "success": true,
  "message": "Identity signing key rotated successfully"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | Missing required fields or insufficient approvals |
| `INVALID_SIGNATURE` | Rotation or approval signature verification failed |

---

## Machine Keys

Endpoints for managing enrolled devices.

### POST /v1/machines/enroll

Enroll a new machine key for an existing identity.

**Authentication:** Bearer token required

**Request Body:**

```json
{
  "machine_id": "770e8400-e29b-41d4-a716-446655440002",
  "namespace_id": "550e8400-e29b-41d4-a716-446655440000",
  "signing_public_key": "a1b2c3d4...",
  "encryption_public_key": "e5f6g7h8...",
  "pq_signing_public_key": "q7r8s9t0...(3904 hex chars)...",
  "pq_encryption_public_key": "u1v2w3x4...(2368 hex chars)...",
  "capabilities": ["AUTHENTICATE", "SIGN"],
  "device_name": "My Phone",
  "device_platform": "ios",
  "authorization_signature": "i9j0k1l2..."
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `machine_id` | UUID | Yes | Client-generated machine ID |
| `namespace_id` | UUID | No | Target namespace (defaults to personal namespace) |
| `signing_public_key` | string | Yes | Ed25519 public key (hex, 64 chars) |
| `encryption_public_key` | string | Yes | X25519 public key (hex, 64 chars) |
| `pq_signing_public_key` | string | Yes | ML-DSA-65 public key (hex, 3904 chars) |
| `pq_encryption_public_key` | string | Yes | ML-KEM-768 public key (hex, 2368 chars) |
| `capabilities` | array | Yes | Capability strings |
| `device_name` | string | Yes | Human-readable device name |
| `device_platform` | string | Yes | Platform identifier |
| `authorization_signature` | string | Yes | Signature from identity key (hex, 128 chars) |

**Response (200 OK):**

```json
{
  "machine_id": "770e8400-e29b-41d4-a716-446655440002",
  "namespace_id": "550e8400-e29b-41d4-a716-446655440000",
  "enrolled_at": "2025-01-21T12:00:00Z"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `machine_id` | UUID | Enrolled machine ID |
| `namespace_id` | UUID | Namespace the machine is enrolled in |
| `enrolled_at` | string | RFC 3339 timestamp |

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | Invalid hex encoding, capabilities, or PQ key size mismatch |
| `INVALID_SIGNATURE` | Authorization signature verification failed |
| `CONFLICT` | Machine ID already exists |

---

### GET /v1/machines

List enrolled machines for the authenticated identity.

**Authentication:** Bearer token required

**Query Parameters:**

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `namespace_id` | UUID | No | Filter by namespace (defaults to personal namespace) |

**Response (200 OK):**

```json
{
  "machines": [
    {
      "machine_id": "660e8400-e29b-41d4-a716-446655440001",
      "device_name": "My Laptop",
      "device_platform": "macos",
      "created_at": "2025-01-21T12:00:00Z",
      "last_used_at": "2025-01-21T14:30:00Z",
      "revoked": false
    },
    {
      "machine_id": "770e8400-e29b-41d4-a716-446655440002",
      "device_name": "My Phone",
      "device_platform": "ios",
      "created_at": "2025-01-22T10:00:00Z",
      "last_used_at": null,
      "revoked": false
    }
  ]
}
```

| Field | Type | Description |
|-------|------|-------------|
| `machines` | array | Active machines only; a revoked machine is not listed |
| `machines[].machine_id` | UUID | Machine ID |
| `machines[].device_name` | string | Human-readable name |
| `machines[].device_platform` | string | Platform identifier |
| `machines[].created_at` | string | RFC 3339 timestamp |
| `machines[].last_used_at` | string | RFC 3339 timestamp or `null` |
| `machines[].revoked` | boolean | Whether the machine is revoked; always `false`, since revoked machines are left out |

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |

---

### DELETE /v1/machines/:machine_id

Revoke a machine key.

**Authentication:** Bearer token required

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `machine_id` | UUID | Machine to revoke |

**Request Body:**

```json
{
  "reason": "Device lost"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `reason` | string | Yes | Reason for revocation |

**Response:** `204 No Content`

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `NOT_FOUND` | Machine does not exist |
| `FORBIDDEN` | Cannot revoke machine belonging to another identity |

---

## Namespaces

Endpoints for namespace management and membership.

### POST /v1/namespaces

Create a new namespace.

**Authentication:** Bearer token required

**Request Body:**

```json
{
  "namespace_id": "880e8400-e29b-41d4-a716-446655440003",
  "name": "My Organization"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `namespace_id` | UUID | No | Client-generated ID (auto-generated if omitted) |
| `name` | string | Yes | Namespace name |

**Response (201 Created):**

```json
{
  "namespace_id": "880e8400-e29b-41d4-a716-446655440003",
  "name": "My Organization",
  "owner_identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "active": true,
  "created_at": "2025-01-21T12:00:00Z"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `namespace_id` | UUID | Created namespace ID |
| `name` | string | Namespace name |
| `owner_identity_id` | UUID | Identity that owns this namespace |
| `active` | boolean | Whether the namespace is active |
| `created_at` | string | RFC 3339 timestamp |

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `CONFLICT` | Namespace ID already exists |

---

### GET /v1/namespaces

List namespaces the authenticated identity belongs to.

**Authentication:** Bearer token required

**Response (200 OK):**

```json
{
  "namespaces": [
    {
      "namespace_id": "550e8400-e29b-41d4-a716-446655440000",
      "name": "Personal",
      "owner_identity_id": "550e8400-e29b-41d4-a716-446655440000",
      "active": true,
      "created_at": "2025-01-21T12:00:00Z"
    },
    {
      "namespace_id": "880e8400-e29b-41d4-a716-446655440003",
      "name": "My Organization",
      "owner_identity_id": "550e8400-e29b-41d4-a716-446655440000",
      "active": true,
      "created_at": "2025-01-22T10:00:00Z"
    }
  ]
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |

---

### GET /v1/namespaces/:namespace_id

Get namespace details.

**Authentication:** Bearer token required (must be a member)

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `namespace_id` | UUID | Namespace to retrieve |

**Response (200 OK):**

```json
{
  "namespace_id": "880e8400-e29b-41d4-a716-446655440003",
  "name": "My Organization",
  "owner_identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "active": true,
  "created_at": "2025-01-21T12:00:00Z"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `FORBIDDEN` | Not a member of this namespace |
| `NOT_FOUND` | Namespace does not exist |

---

### PATCH /v1/namespaces/:namespace_id

Update namespace details.

**Authentication:** Bearer token required (owner or admin)

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `namespace_id` | UUID | Namespace to update |

**Request Body:**

```json
{
  "name": "Updated Name"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `name` | string | Yes | New namespace name |

**Response (200 OK):**

```json
{
  "namespace_id": "880e8400-e29b-41d4-a716-446655440003",
  "name": "Updated Name",
  "owner_identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "active": true,
  "created_at": "2025-01-21T12:00:00Z"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `FORBIDDEN` | Insufficient permissions |
| `NOT_FOUND` | Namespace does not exist |

---

### DELETE /v1/namespaces/:namespace_id

Delete a namespace. The namespace must be empty (no members except owner).

**Authentication:** Bearer token required (owner only)

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `namespace_id` | UUID | Namespace to delete |

**Response:** `204 No Content`

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `FORBIDDEN` | Not the namespace owner |
| `NOT_FOUND` | Namespace does not exist |
| `CONFLICT` | Namespace has other members |

---

### GET /v1/namespaces/:namespace_id/members

List members of a namespace.

**Authentication:** Bearer token required (must be a member)

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `namespace_id` | UUID | Namespace to list members for |

**Response (200 OK):**

```json
{
  "members": [
    {
      "identity_id": "550e8400-e29b-41d4-a716-446655440000",
      "namespace_id": "880e8400-e29b-41d4-a716-446655440003",
      "role": "owner",
      "joined_at": "2025-01-21T12:00:00Z"
    },
    {
      "identity_id": "990e8400-e29b-41d4-a716-446655440004",
      "namespace_id": "880e8400-e29b-41d4-a716-446655440003",
      "role": "member",
      "joined_at": "2025-01-22T15:00:00Z"
    }
  ]
}
```

| Field | Type | Description |
|-------|------|-------------|
| `members` | array | List of membership records |
| `members[].identity_id` | UUID | Member's identity ID |
| `members[].namespace_id` | UUID | Namespace ID |
| `members[].role` | string | One of: `owner`, `admin`, `member` |
| `members[].joined_at` | string | RFC 3339 timestamp |

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `FORBIDDEN` | Not a member of this namespace |
| `NOT_FOUND` | Namespace does not exist |

---

### POST /v1/namespaces/:namespace_id/members

Add a member to a namespace.

**Authentication:** Bearer token required (owner or admin)

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `namespace_id` | UUID | Target namespace |

**Request Body:**

```json
{
  "identity_id": "990e8400-e29b-41d4-a716-446655440004",
  "role": "member"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `identity_id` | UUID | Yes | Identity to add |
| `role` | string | Yes | Role to assign: `owner`, `admin`, or `member` |

**Response (201 Created):**

```json
{
  "identity_id": "990e8400-e29b-41d4-a716-446655440004",
  "namespace_id": "880e8400-e29b-41d4-a716-446655440003",
  "role": "member",
  "joined_at": "2025-01-22T15:00:00Z"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `FORBIDDEN` | Insufficient permissions |
| `INVALID_REQUEST` | Invalid role |
| `NOT_FOUND` | Namespace or identity does not exist |
| `CONFLICT` | Identity is already a member |

---

### PATCH /v1/namespaces/:namespace_id/members/:identity_id

Update a member's role.

**Authentication:** Bearer token required (owner or admin)

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `namespace_id` | UUID | Target namespace |
| `identity_id` | UUID | Member to update |

**Request Body:**

```json
{
  "role": "admin"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `role` | string | Yes | New role: `owner`, `admin`, or `member` |

**Response (200 OK):**

```json
{
  "identity_id": "990e8400-e29b-41d4-a716-446655440004",
  "namespace_id": "880e8400-e29b-41d4-a716-446655440003",
  "role": "admin",
  "joined_at": "2025-01-22T15:00:00Z"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `FORBIDDEN` | Insufficient permissions |
| `INVALID_REQUEST` | Invalid role |
| `NOT_FOUND` | Membership does not exist |

---

### DELETE /v1/namespaces/:namespace_id/members/:identity_id

Remove a member from a namespace.

**Authentication:** Bearer token required (owner or admin)

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `namespace_id` | UUID | Target namespace |
| `identity_id` | UUID | Member to remove |

**Response:** `204 No Content`

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `FORBIDDEN` | Insufficient permissions or trying to remove owner |
| `NOT_FOUND` | Membership does not exist |

---

## Authentication

Endpoints for authenticating and obtaining tokens.

### GET /v1/auth/challenge

Get an authentication challenge for machine key authentication.

**Authentication:** None

**Query Parameters:**

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `machine_id` | UUID | Yes | Machine requesting authentication |

**Response (200 OK):**

```json
{
  "challenge_id": "aa0e8400-e29b-41d4-a716-446655440005",
  "challenge": "eyJjaGFsbGVuZ2VfaWQiOi...",
  "expires_at": "2025-01-21T12:01:00Z"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `challenge_id` | UUID | Challenge identifier |
| `challenge` | string | Base64-encoded challenge data to sign |
| `expires_at` | string | RFC 3339 expiration (60 seconds from creation) |

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Missing machine_id parameter |
| `NOT_FOUND` | Machine not found |

---

### POST /v1/auth/login/machine

Authenticate using a machine key by responding to a challenge.

**Authentication:** None

**Request Body:**

```json
{
  "challenge_id": "aa0e8400-e29b-41d4-a716-446655440005",
  "machine_id": "660e8400-e29b-41d4-a716-446655440001",
  "signature": "a1b2c3d4..."
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `challenge_id` | UUID | Yes | Challenge ID from `/v1/auth/challenge` |
| `machine_id` | UUID | Yes | Machine performing authentication |
| `signature` | string | Yes | Hybrid signature of challenge (Ed25519 + ML-DSA-65, hex-encoded) |
| `audience` | string | No | Only for a registered service client (`SERVICE_CLIENTS`): its audience, e.g. `z-billing`. The tokens of the session (and of its refreshes) then carry that audience alone, no capabilities, and live at most 900 s. 403 `FORBIDDEN` if the identity is not registered for it, and for a registered service that omits it. See [service-clients.md](../integration/service-clients.md) |

**Response (200 OK):**

```json
{
  "access_token": "eyJhbGciOiJFZERTQSIs...",
  "refresh_token": "rt_a1b2c3d4e5f6...",
  "session_id": "bb0e8400-e29b-41d4-a716-446655440006",
  "machine_id": "660e8400-e29b-41d4-a716-446655440001",
  "expires_at": "2025-01-21T12:15:00Z"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `access_token` | string | JWT access token (15 min expiry) |
| `refresh_token` | string | Opaque refresh token (30 day expiry) |
| `session_id` | UUID | Session identifier |
| `machine_id` | UUID | Authenticated machine ID |
| `expires_at` | string | Access token expiration (RFC 3339) |
| `warning` | string | Optional warning message |

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Invalid hex encoding |
| `INVALID_SIGNATURE` | Signature verification failed |
| `CHALLENGE_EXPIRED` | Challenge has expired |
| `MACHINE_REVOKED` | Machine key has been revoked |
| `IDENTITY_FROZEN` | Identity is frozen |
| `RATE_LIMITED` | Too many failed attempts |

---

### POST /v1/auth/login/email

Authenticate using email and password.

**Authentication:** None

**Request Body:**

```json
{
  "email": "user@example.com",
  "password": "secure_password",
  "machine_id": "660e8400-e29b-41d4-a716-446655440001"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `email` | string | Yes | Email address |
| `password` | string | Yes | Password |
| `machine_id` | UUID | No | Specific machine to use (required if identity has multiple machines) |

**Response (200 OK):**

Same as [POST /v1/auth/login/machine](#post-v1authloginmachine).

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Invalid email format, machine_id required but not provided |
| `UNAUTHORIZED` | Invalid email or password |
| `IDENTITY_FROZEN` | Identity is frozen |
| `RATE_LIMITED` | Too many failed attempts |

---

### POST /v1/auth/wallet/nonce

Issue a single-use nonce and the Sign-In with Ethereum (EIP-4361) message to sign for wallet sign-in. The same body and response are used by `POST /v1/identity/wallet/challenge` (sign-up) and `POST /v1/credentials/wallet/nonce` (linking, bearer token required). A nonce only works for the endpoint family that issued it, for the address it was issued for, and (for linking) for the identity that requested it.

**Authentication:** None

**Request Body:**

```json
{
  "address": "0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed",
  "wallet_type": "ethereum",
  "chain_id": 1
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `address` | string | Yes | Address that will sign (EVM: 0x + 40 hex, any case; Solana: base58) |
| `wallet_type` | string | No | `ethereum` (default), `polygon`, `arbitrum`, `base` or `solana` |
| `chain_id` | number or string | No | Chain ID; must be one the server allows (`WALLET_AUTH_CHAIN_IDS`, default `1`). Solana: `mainnet` |

**Response (200 OK):**

```json
{
  "nonce": "9f2c4e1a7b3d5f6081a2b3c4d5e6f708",
  "message": "zauth.zero.tech wants you to sign in with your Ethereum account:\n0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed\n\nSign in to zauth with this wallet.\n\nURI: https://zauth.zero.tech\nVersion: 1\nChain ID: 1\nNonce: 9f2c4e1a7b3d5f6081a2b3c4d5e6f708\nIssued At: 2025-06-15T12:00:00Z\nExpiration Time: 2025-06-15T12:05:00Z",
  "domain": "zauth.zero.tech",
  "uri": "https://zauth.zero.tech",
  "address": "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
  "chain_id": "1",
  "issued_at": "2025-06-15T12:00:00Z",
  "expiration_time": "2025-06-15T12:05:00Z"
}
```

Pass `message` unchanged to the wallet (`personal_sign` for EVM, `signMessage` for Solana). A client may build its own EIP-4361 message instead, but every field is checked: domain (`WALLET_AUTH_DOMAIN`, default `zauth.zero.tech`), URI host, version `1`, address, chain ID, nonce, statement (fixed per purpose, see the message above; sign-up: `Create a zauth account with this wallet.`, link: `Link this wallet to your zauth account.`), `Issued At`/`Not Before` not in the future and `Expiration Time` not passed. The nonce expires after `WALLET_AUTH_NONCE_TTL_SECS` (default 300) and is consumed by the first successful verification.

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Invalid address, wallet type or chain ID |
| `CONFLICT` | Sign-up or link only: wallet already linked to an identity |

---

### POST /v1/auth/login/wallet

Sign in with a wallet by sending the message from [POST /v1/auth/wallet/nonce](#post-v1authwalletnonce) and the wallet's signature over it. Supports EVM (SECP256k1, EIP-191) and Solana (Ed25519) wallets. Smart-contract wallets (EIP-1271) are not supported.

**Authentication:** None

**Request Body:**

```json
{
  "message": "zauth.zero.tech wants you to sign in with your Ethereum account:\n...",
  "signature": "0x8b1c...1b"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `message` | string | Yes | The exact EIP-4361 message that was signed |
| `signature` | string | Yes | Hex signature, `0x` optional (EVM: 65 bytes r,s,v; Solana: 64 bytes) |

**Response (200 OK):**

Same as [POST /v1/auth/login/machine](#post-v1authloginmachine).

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Malformed message, wrong domain/URI/chain/address/statement, or nonce unknown or already used |
| `CHALLENGE_EXPIRED` | Nonce or message expired |
| `INVALID_SIGNATURE` | Signature is not from the address |
| `NOT_FOUND` | Wallet is not linked to an identity |
| `IDENTITY_FROZEN` | Identity is frozen |

---

## OAuth

OAuth endpoints for authentication and credential linking.

### GET /v1/oauth/:provider/login

Initiate an OAuth login flow. Creates a managed identity if the OAuth account is not yet registered.

**Authentication:** None

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `provider` | string | OAuth provider: `google`, `x` (or `twitter`), `epic` |

**Response (200 OK):**

```json
{
  "authorization_url": "https://accounts.google.com/o/oauth2/v2/auth?...",
  "state": "random_state_string"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `authorization_url` | string | URL to redirect user to for OAuth consent |
| `state` | string | State parameter for CSRF protection |

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Unknown OAuth provider |

---

### GET /v1/oauth/:provider/initiate

Initiate an OAuth link flow to add OAuth credentials to an existing identity.

**Authentication:** Bearer token required

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `provider` | string | OAuth provider: `google`, `x`, `epic` |

**Response (200 OK):**

```json
{
  "authorization_url": "https://accounts.google.com/o/oauth2/v2/auth?...",
  "state": "random_state_string"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | Unknown OAuth provider |

---

### POST /v1/oauth/callback

Complete an OAuth authentication or link flow.

**Authentication:** None (state parameter identifies the flow)

**Request Body:**

```json
{
  "code": "oauth_authorization_code",
  "state": "random_state_string"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `code` | string | Yes | Authorization code from OAuth provider |
| `state` | string | Yes | State parameter (must match initiation) |

**Response (200 OK):**

For login flows, returns the same response as [POST /v1/auth/login/machine](#post-v1authloginmachine).

For link flows:

```json
{
  "message": "OAuth credential linked successfully"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Invalid state or code |
| `UNAUTHORIZED` | OAuth account not linked to any identity (for login flows) |
| `CONFLICT` | OAuth account already linked to another identity (for link flows) |

---

### DELETE /v1/oauth/:provider

Revoke an OAuth credential from the authenticated identity.

**Authentication:** Bearer token required

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `provider` | string | OAuth provider: `google`, `x`, `epic` |

**Response:** `204 No Content`

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `NOT_FOUND` | OAuth credential not found |
| `FORBIDDEN` | Cannot remove last credential |

---

## Sessions

Endpoints for session management and token operations.

### POST /v1/auth/refresh

Refresh an access token using a refresh token.

**Authentication:** None (uses refresh token)

**Request Body:**

```json
{
  "refresh_token": "rt_a1b2c3d4e5f6...",
  "session_id": "bb0e8400-e29b-41d4-a716-446655440006",
  "machine_id": "660e8400-e29b-41d4-a716-446655440001"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `refresh_token` | string | Yes | Current refresh token |
| `session_id` | UUID | Yes | Session ID |
| `machine_id` | UUID | Yes | Machine ID |

**Response (200 OK):**

```json
{
  "access_token": "eyJhbGciOiJFZERTQSIs...",
  "refresh_token": "rt_g7h8i9j0k1l2...",
  "expires_at": "2025-01-21T12:30:00Z"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `access_token` | string | New JWT access token |
| `refresh_token` | string | New refresh token (old one is invalidated) |
| `expires_at` | string | Access token expiration (RFC 3339) |

On a service client's session (signed in with `audience`), the new access token carries that audience again; if the service is no longer registered, or is disabled, the answer is 403 `FORBIDDEN`.

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Invalid or expired refresh token |
| `FORBIDDEN` | Refresh token reuse detected (all tokens revoked) |

---

### GET /v1/sessions

List all sessions for the authenticated identity.

**Authentication:** Bearer token required

**Response (200 OK):**

```json
{
  "sessions": [
    {
      "session_id": "bb0e8400-e29b-41d4-a716-446655440006",
      "machine_id": "660e8400-e29b-41d4-a716-446655440001",
      "namespace_id": "550e8400-e29b-41d4-a716-446655440000",
      "created_at": "2025-01-21T12:00:00Z",
      "last_used_at": "2025-01-21T14:30:00Z",
      "expires_at": "2025-02-20T12:00:00Z",
      "current": true
    }
  ]
}
```

| Field | Type | Description |
|-------|------|-------------|
| `sessions` | array | List of session objects |
| `sessions[].session_id` | UUID | Session identifier |
| `sessions[].machine_id` | UUID | Machine used for this session |
| `sessions[].namespace_id` | UUID | Namespace context |
| `sessions[].created_at` | string | RFC 3339 timestamp |
| `sessions[].last_used_at` | string | RFC 3339 timestamp |
| `sessions[].expires_at` | string | RFC 3339 timestamp |
| `sessions[].current` | boolean | Whether this is the current session |

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |

---

### DELETE /v1/sessions/:session_id

Revoke a specific session.

**Authentication:** Bearer token required

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `session_id` | UUID | Session to revoke |

**Response:** `204 No Content`

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `FORBIDDEN` | Session belongs to a different identity |
| `NOT_FOUND` | Session does not exist |

---

### DELETE /v1/sessions

Revoke all sessions for the authenticated identity.

**Authentication:** Bearer token required

**Response:** `204 No Content`

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |

---

### POST /v1/auth/introspect

Introspect a token to validate it and retrieve claims.

**Authentication:** Bearer token required

**Request Body:**

```json
{
  "token": "eyJhbGciOiJFZERTQSIs...",
  "operation_type": "vault:read"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `token` | string | Yes | Token to introspect |
| `operation_type` | string | No | Operation for capability check |

**Operation Types for Capability Checks:**

| Operation | Required Capability |
|-----------|---------------------|
| `vault:read` | `VAULT_OPERATIONS` |
| `vault:write` | `VAULT_OPERATIONS` |
| `sign` | `SIGN` |
| `encrypt` | `ENCRYPT` |
| `svk_unwrap` | `SVK_UNWRAP` |
| `mls_messaging` | `MLS_MESSAGING` |

**Response (200 OK) - Active Token:**

```json
{
  "active": true,
  "identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "machine_id": "660e8400-e29b-41d4-a716-446655440001",
  "namespace_id": "550e8400-e29b-41d4-a716-446655440000",
  "capabilities": ["AUTHENTICATE", "SIGN", "ENCRYPT"],
  "scope": ["default"],
  "revocation_epoch": 0,
  "exp": 1705839300
}
```

**Response (200 OK) - Inactive Token:**

```json
{
  "active": false,
  "identity_id": null,
  "machine_id": null,
  "namespace_id": null,
  "capabilities": null,
  "scope": null,
  "revocation_epoch": null,
  "exp": null
}
```

| Field | Type | Description |
|-------|------|-------------|
| `active` | boolean | Whether the token is valid |
| `identity_id` | UUID | Identity ID (null if inactive) |
| `machine_id` | UUID | Machine ID (null if inactive) |
| `namespace_id` | UUID | Namespace ID (null if inactive) |
| `capabilities` | array | Machine capabilities (null if inactive) |
| `scope` | array | Authorized scopes (null if inactive) |
| `revocation_epoch` | integer | Current revocation epoch (null if inactive) |
| `exp` | integer | Expiration timestamp (null if inactive) |

**Note:** If `operation_type` is provided and the token lacks the required capability, `active` will be `false` even if the token is otherwise valid.

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid bearer token |
| `FORBIDDEN` | Token belongs to a different identity |

---

### GET /.well-known/jwks.json

Get the JSON Web Key Set for JWT verification.

**Authentication:** None

**Response (200 OK):**

```json
{
  "keys": [
    {
      "kty": "OKP",
      "kid": "key-id-1",
      "alg": "EdDSA",
      "use": "sig",
      "crv": "Ed25519",
      "x": "base64url_encoded_public_key"
    }
  ]
}
```

| Field | Type | Description |
|-------|------|-------------|
| `keys` | array | Array of JWK keys |
| `keys[].kty` | string | Key type (always `"OKP"` for Ed25519) |
| `keys[].kid` | string | Key ID (use to match JWT `kid` header) |
| `keys[].alg` | string | Algorithm (always `"EdDSA"`) |
| `keys[].use` | string | Key usage (always `"sig"`) |
| `keys[].crv` | string | Curve (always `"Ed25519"`) |
| `keys[].x` | string | Base64url-encoded public key |

---

## Credentials

Endpoints for managing authentication credentials (email, wallet, OAuth links).

### GET /v1/credentials

List every sign-in method (email, OAuth, wallet) of the authenticated identity, oldest first.

**Authentication:** Bearer token required

**Response (200 OK):**

```json
{
  "credentials": [
    {
      "method_type": "email",
      "method_id": "user@example.com",
      "primary": true,
      "verified": true,
      "verified_at": "2025-01-21T12:00:00Z",
      "verification_method": "email_link",
      "verification_provider": null,
      "created_at": "2025-01-21T12:00:00Z",
      "last_used_at": null
    },
    {
      "method_type": "wallet",
      "method_id": "0x1234567890abcdef1234567890abcdef12345678",
      "primary": false,
      "verified": true,
      "verified_at": null,
      "verification_method": "wallet_signature",
      "verification_provider": null,
      "created_at": "2025-01-22T10:00:00Z",
      "last_used_at": "2025-01-24T09:00:00Z"
    },
    {
      "method_type": "oauth",
      "method_id": "google",
      "primary": false,
      "verified": true,
      "verified_at": "2025-01-23T08:00:00Z",
      "verification_method": "oauth",
      "verification_provider": "google",
      "created_at": "2025-01-23T08:00:00Z",
      "last_used_at": "2025-01-23T08:00:00Z"
    }
  ]
}
```

| Field | Type | Description |
|-------|------|-------------|
| `credentials` | array | Sign-in methods, oldest first |
| `credentials[].method_type` | string | `email`, `oauth` or `wallet` |
| `credentials[].method_id` | string | Email address, wallet address, or OAuth provider (`google`, `x`, `epic`); `DELETE /v1/credentials/:method_type/:method_id` and the primary route take it back as is |
| `credentials[].primary` | boolean | Whether this is the identity's primary method |
| `credentials[].verified` | boolean | Whether ownership is proven. An email is verified once its emailed link is opened; OAuth accounts and wallets are proven when linked |
| `credentials[].verified_at` | string \| null | RFC 3339 time ownership was proven. `null` when unverified, or when the method was verified before verification times were recorded (the time is unknown) |
| `credentials[].verification_method` | string \| null | How ownership was proven: `email_link` (emailed link opened, or password reset completed), `wallet_signature` (wallet signed a server nonce) or `oauth` (provider callback). `null` only when unverified; set for methods verified before times were recorded too |
| `credentials[].verification_provider` | string \| null | Provider that vouched for the account (`google`, `x`, `epic`) when `verification_method` is `oauth`, else `null` |
| `credentials[].created_at` | string | RFC 3339 time the method was added |
| `credentials[].last_used_at` | string \| null | RFC 3339 time of the last sign-in with it, when recorded (OAuth and wallet) |

All fields are always present. Removing a method forgets its verification; linking it again records a new `verified_at`.

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |

---

### POST /v1/credentials/email

Add an email/password credential to an existing identity.

**Authentication:** Bearer token required

**Request Body:**

```json
{
  "email": "user@example.com",
  "password": "secure_password"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `email` | string | Yes | Email address |
| `password` | string | Yes | Password (minimum requirements apply) |

**Response (200 OK):**

```json
{
  "message": "Email credential 'user@example.com' added successfully"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | Invalid email format or weak password |
| `CONFLICT` | Email already registered |

---

### POST /v1/credentials/wallet/nonce

Issue a nonce and message for linking a wallet to the signed-in identity. Same body and response as [POST /v1/auth/wallet/nonce](#post-v1authwalletnonce); the nonce is bound to the caller's identity.

**Authentication:** Bearer token required

---

### POST /v1/credentials/wallet

Link a wallet to the signed-in identity. The wallet proves ownership by signing the message from [POST /v1/credentials/wallet/nonce](#post-v1credentialswalletnonce).

**Authentication:** Bearer token required

**Request Body:**

```json
{
  "message": "zauth.zero.tech wants you to sign in with your Ethereum account:\n...",
  "signature": "0x8b1c...1b"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `message` | string | Yes | The exact EIP-4361 message that was signed |
| `signature` | string | Yes | Hex signature, `0x` optional |

**Response (200 OK):**

```json
{
  "message": "Wallet credential '0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed' added successfully"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | Malformed or mismatching message, nonce of another identity or purpose, nonce unknown or already used |
| `CHALLENGE_EXPIRED` | Nonce or message expired |
| `INVALID_SIGNATURE` | Signature is not from the address |
| `CONFLICT` | Wallet already linked |

---

### DELETE /v1/credentials/wallet/:address

Remove a wallet credential from the identity.

**Authentication:** Bearer token required

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `address` | string | Wallet address to remove |

**Response:** `204 No Content`

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `NOT_FOUND` | Wallet not found |
| `FORBIDDEN` | Cannot remove last credential |

---

### POST /v1/credentials/oauth/:provider

Initiate linking an OAuth account to the authenticated identity.

**Authentication:** Bearer token required

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `provider` | string | OAuth provider: `google`, `x`, `epic` |

**Response (200 OK):**

```json
{
  "authorization_url": "https://accounts.google.com/o/oauth2/v2/auth?...",
  "state": "random_state_string"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | Unknown OAuth provider |

---

### POST /v1/credentials/oauth/:provider/callback

Complete linking an OAuth account.

**Authentication:** Bearer token required

**Path Parameters:**

| Parameter | Type | Description |
|-----------|------|-------------|
| `provider` | string | OAuth provider: `google`, `x`, `epic` |

**Request Body:**

```json
{
  "code": "oauth_authorization_code",
  "state": "random_state_string"
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `code` | string | Yes | Authorization code from OAuth provider |
| `state` | string | Yes | State parameter (must match initiation) |

**Response (200 OK):**

```json
{
  "message": "OAuth credential linked successfully"
}
```

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | Invalid state or code |
| `CONFLICT` | OAuth account already linked to another identity |

---

## Profile

Every identity has a profile: a display name, a bio, a status line and an avatar image. Only the owner reads it through `/v1/profile` and only the owner edits it. The avatar image itself is public through its link (see `GET /v1/avatars/:avatar_id`), so it works in an `<img>` without a token.

Avatar images are stored in zauth's own encrypted storage (Postgres on the hosted deployment) and served by zauth, not by an external object store; see `crates/zid-identity-core/src/service/profile.rs`.

### Profile object

Every profile endpoint answers with this object (200 OK). All fields are always present.

```json
{
  "identity_id": "550e8400-e29b-41d4-a716-446655440000",
  "name": "Ada Lovelace",
  "bio": "Mathematician.\nFirst programmer.",
  "status": "Writing notes on the Analytical Engine",
  "avatar_url": "https://zauth.zero.tech/v1/avatars/9b2f6c1e-3f0a-4d8e-9a57-0c1d2e3f4a5b",
  "updated_at": "2025-01-21T12:00:00+00:00"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `identity_id` | string | The caller's identity |
| `name` | string \| null | Display name, at most 64 characters, one line |
| `bio` | string \| null | Short free text, at most 500 characters; newlines and tabs allowed |
| `status` | string \| null | Custom status line (not online presence), at most 100 characters, one line |
| `avatar_url` | string \| null | Absolute link to the avatar image, on the server's public origin (`APP_BASE_URL`). A new upload gets a new link; the old link then answers 404 |
| `updated_at` | string \| null | RFC 3339 time of the last change; `null` if the profile was never edited |

Limits count characters, not bytes.

---

### GET /v1/profile

The caller's profile. A profile never edited has every field `null` except `identity_id`.

**Authentication:** Bearer token required

**Response (200 OK):** [Profile object](#profile-object)

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |

---

### PATCH /v1/profile

Change the text fields of the caller's profile.

**Authentication:** Bearer token required

**Request Body:**

```json
{
  "name": "Ada Lovelace",
  "bio": null
}
```

| Field | Type | Description |
|-------|------|-------------|
| `name` | string \| null | Optional |
| `bio` | string \| null | Optional |
| `status` | string \| null | Optional |

Per field: absent keeps the value, `null` clears it, a string sets it. Strings are trimmed; a string that is empty after trimming clears the field. Bio line endings are stored as `\n`. Any other field (for example `avatar_url`) is refused. `{}` changes nothing.

**Response (200 OK):** the updated [Profile object](#profile-object)

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | A field is too long (`"name is too long (max 64 characters)"`), contains control characters (`"status must not contain control characters"`; newlines and tabs are only allowed in `bio`), is not a string or null, or is unknown (`"Invalid JSON at line 1, column N"`) |
| `FORBIDDEN` | The identity is disabled |
| `IDENTITY_FROZEN` | The identity is frozen |
| `CONFLICT` | The profile kept changing during the update; try again |

---

### PUT /v1/profile/avatar

Upload the caller's avatar, replacing (and deleting) any previous one.

**Authentication:** Bearer token required

**Request Body:** the image file itself, not JSON or multipart, at most 2 MiB (2,097,152 bytes). PNG, JPEG, WebP and GIF are accepted. The `Content-Type` header is not trusted: the type is read from the file's bytes, and the image is served with that type. SVG is not accepted.

```js
await fetch("/v1/profile/avatar", {
  method: "PUT",
  headers: { Authorization: `Bearer ${token}` },
  body: file, // a File or Blob from <input type="file">
});
```

**Response (200 OK):** the updated [Profile object](#profile-object), with the new `avatar_url`

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `INVALID_REQUEST` | The body is empty |
| `PAYLOAD_TOO_LARGE` (413) | The image is over 2 MiB |
| `UNSUPPORTED_MEDIA_TYPE` (415) | The bytes are not a PNG, JPEG, WebP or GIF image |
| `FORBIDDEN` | The identity is disabled |
| `IDENTITY_FROZEN` | The identity is frozen |
| `CONFLICT` | The profile kept changing during the update; try again |

---

### DELETE /v1/profile/avatar

Remove the caller's avatar and delete its image; its link then answers 404. Without an avatar, nothing changes.

**Authentication:** Bearer token required

**Response (200 OK):** the updated [Profile object](#profile-object), with `avatar_url: null`

**Errors:**

| Code | Description |
|------|-------------|
| `UNAUTHORIZED` | Missing or invalid token |
| `FORBIDDEN` | The identity is disabled |
| `IDENTITY_FROZEN` | The identity is frozen |

---

### GET /v1/avatars/:avatar_id

The avatar image behind an `avatar_url`. Public: no token, so it works in an `<img>` on any origin. The id is random and new per upload, so a link cannot be guessed, its image never changes, and it stops working when the avatar is replaced or removed.

**Authentication:** None

**Response (200 OK):** the image bytes, with headers:

| Header | Value |
|--------|-------|
| `Content-Type` | `image/png`, `image/jpeg`, `image/webp` or `image/gif`, from the bytes |
| `Cache-Control` | `public, max-age=31536000, immutable` |
| `Cross-Origin-Resource-Policy` | `cross-origin` |
| `X-Content-Type-Options` | `nosniff` |

**Errors:**

| Code | Description |
|------|-------------|
| `NOT_FOUND` | No image under this id (replaced, removed, never existed, or not a UUID) |

---

## Post-Quantum Cryptography

All machine keys in zid use **PQ-Hybrid cryptography**, combining classical algorithms (Ed25519 + X25519) with post-quantum algorithms (ML-DSA-65 + ML-KEM-768). This provides defense-in-depth: security is maintained if either the classical or post-quantum algorithm remains secure.

### Overview

Every machine key contains both classical and post-quantum key material:

| Component | Classical | Post-Quantum |
|-----------|-----------|-------------|
| Signing | Ed25519 (RFC 8032) | ML-DSA-65 (FIPS 204) |
| Encryption | X25519 (RFC 7748) | ML-KEM-768 (FIPS 203) |

Classical keys remain present for backward compatibility with protocols like OpenMLS.

### Key Sizes

| Key Type | Algorithm | Hex Size | Byte Size | Standard |
|----------|-----------|----------|-----------|----------|
| Signing (classical) | Ed25519 | 64 chars | 32 bytes | RFC 8032 |
| Encryption (classical) | X25519 | 64 chars | 32 bytes | RFC 7748 |
| PQ Signing | ML-DSA-65 | 3,904 chars | 1,952 bytes | FIPS 204 |
| PQ Encryption | ML-KEM-768 | 2,368 chars | 1,184 bytes | FIPS 203 |

### Signature Sizes

| Algorithm | Hex Size | Byte Size |
|-----------|----------|-----------|
| Ed25519 | 128 chars | 64 bytes |
| ML-DSA-65 | 6,618 chars | 3,309 bytes |

### Client-Side Key Derivation

Use `zid-crypto` to derive machine keys:

```rust
use zero_id_crypto::{
    derive_machine_keypair, MachineKeyCapabilities,
};

let keypair = derive_machine_keypair(
    &neural_key,
    &identity_id,
    &machine_id,
    epoch,
    MachineKeyCapabilities::FULL_DEVICE,
)?;

// Classical keys
let signing_pk = keypair.signing_public_key();       // 32 bytes (Ed25519)
let encryption_pk = keypair.encryption_public_key(); // 32 bytes (X25519)

// Post-quantum keys
let pq_sign_pk = keypair.pq_signing_public_key();       // 1,952 bytes (ML-DSA-65)
let pq_kem_pk = keypair.pq_encryption_public_key();     // 1,184 bytes (ML-KEM-768)
```

### Security Considerations

- **NIST Level 3**: ML-DSA-65 and ML-KEM-768 provide 128-bit post-quantum security
- **Hybrid security**: If either classical or PQ algorithm is secure, the system remains secure
- **Storage impact**: PQ keys are significantly larger (~60x for signatures, ~37x for encryption keys)
- **Bandwidth**: Consider the increased payload size for mobile or constrained clients

For detailed migration strategy and threat analysis, see [Quantum Considerations](../encryption/quantum.md).

---

## Integrations

Endpoints for external service integration.

### POST /v1/integrations/register

Register an external service for receiving revocation events.

**Authentication:** mTLS required (client certificate)

**Request Body:**

```json
{
  "service_name": "My Application",
  "scopes": [
    "events:machine_revoked",
    "events:session_revoked",
    "events:identity_frozen"
  ],
  "namespace_filters": [
    "880e8400-e29b-41d4-a716-446655440003"
  ],
  "webhook_url": "https://example.com/webhook",
  "webhook_secret": "a1b2c3d4e5f6..."
}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `service_name` | string | Yes | Human-readable service name |
| `scopes` | array | Yes | Event scopes to subscribe to |
| `namespace_filters` | array | Yes | Namespaces to receive events for |
| `webhook_url` | string | No | HTTPS URL for webhook delivery |
| `webhook_secret` | string | No | 32-byte secret for webhook signatures (hex, 64 chars) |

**Available Scopes:**

| Scope | Description |
|-------|-------------|
| `events:machine_revoked` | Machine key revocation events |
| `events:session_revoked` | Session revocation events |
| `events:identity_frozen` | Identity freeze events |

**Response (200 OK):**

```json
{
  "service_id": "cc0e8400-e29b-41d4-a716-446655440007",
  "registered_at": "2025-01-21T12:00:00Z"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `service_id` | UUID | Registered service ID |
| `registered_at` | string | RFC 3339 timestamp |

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Missing mTLS certificate, invalid scopes, or invalid webhook secret |

---

### GET /v1/events/stream

Subscribe to real-time revocation events via Server-Sent Events (SSE).

**Authentication:** mTLS required (client certificate must match registered service)

**Query Parameters:**

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `service_id` | UUID | Yes | Registered service ID |
| `last_sequence` | integer | No | Resume from sequence number (for reconnection) |

**Response:** `text/event-stream`

**Event Format:**

```
id: 12345
event: machine_revoked
data: {"event_type":"machine_revoked","machine_id":"...","identity_id":"...","timestamp":1705838400,"sequence":12345}

id: 12346
event: session_revoked
data: {"event_type":"session_revoked","session_id":"...","identity_id":"...","timestamp":1705838401,"sequence":12346}
```

**Event Types:**

| Event | Fields |
|-------|--------|
| `machine_revoked` | `event_type`, `machine_id`, `identity_id`, `namespace_id`, `timestamp`, `sequence` |
| `session_revoked` | `event_type`, `session_id`, `identity_id`, `namespace_id`, `timestamp`, `sequence` |
| `identity_frozen` | `event_type`, `identity_id`, `namespace_id`, `reason`, `timestamp`, `sequence` |

**Errors:**

| Code | Description |
|------|-------------|
| `INVALID_REQUEST` | Missing mTLS certificate |
| `UNAUTHORIZED` | Service not registered or certificate mismatch |
