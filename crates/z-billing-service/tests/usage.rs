//! Usage reporting integration tests.

mod common;

use common::TestHarness;
use serde_json::json;
use z_billing_core::{LlmProvider, Plan, Subscription, SubscriptionStatus, UsageMetric};
use z_billing_store::Store;

// ============================================================================
// Helper to create a funded account
// ============================================================================

async fn create_funded_account(harness: &TestHarness, balance_cents: i64) {
    // Create account
    harness
        .server
        .post("/v1/accounts")
        .add_header("authorization", harness.user_auth_header())
        .json(&json!({}))
        .await
        .assert_status_ok();

    // Add credits (requires admin auth)
    if balance_cents > 0 {
        harness
            .server
            .post("/v1/credits/add")
            .add_header("x-admin-key", harness.admin_key_header())
            .json(&json!({
                "user_id": harness.test_user_id.to_string(),
                "amount_cents": balance_cents,
                "reason": "Test funding"
            }))
            .await
            .assert_status_ok();
    }
}

fn set_plan(harness: &TestHarness, plan: Plan) {
    let mut account = harness
        .store
        .get_account(&harness.test_user_id)
        .expect("Failed to load account")
        .expect("Account should exist");
    let now = chrono::Utc::now();
    account.subscription = Some(Subscription {
        plan,
        status: SubscriptionStatus::Active,
        current_period_start: now,
        current_period_end: now + chrono::Duration::days(30),
        lago_subscription_id: "test-subscription".to_string(),
        stripe_subscription_id: None,
        created_at: now,
    });
    let patch = z_billing_core::AccountPatch {
        subscription: Some(account.subscription),
        ..Default::default()
    };
    harness
        .store
        .update_account(&account.user_id, &patch)
        .expect("Failed to update account plan");
}

// ============================================================================
// Report Usage
// ============================================================================

#[tokio::test]
async fn report_llm_usage_success() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": "evt_test_001",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "llm_tokens",
                "provider": "anthropic",
                "model": "claude-3-5-sonnet",
                "input_tokens": 1000,
                "output_tokens": 500
            }
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["success"], true);
    assert!(body["cost_cents"].as_i64().unwrap() > 0);
    assert!(body["balance_cents"].as_i64().unwrap() < 10000);
}

#[tokio::test]
async fn report_llm_usage_applies_standard_markup_for_zero_pro_entitlement() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": "evt_test_pro_markup",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "llm_tokens",
                "provider": "anthropic",
                "model": "claude-sonnet-4-6",
                "input_tokens": 10000,
                "output_tokens": 5000
            },
            "zero_pro_user": true
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["cost_cents"], 12);
    assert_eq!(body["balance_cents"], 9988);
}

#[tokio::test]
async fn report_llm_usage_keeps_twenty_percent_markup_without_zero_pro_entitlement() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;
    set_plan(&harness, Plan::Pro);

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": "evt_test_standard_markup",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "llm_tokens",
                "provider": "anthropic",
                "model": "claude-sonnet-4-6",
                "input_tokens": 10000,
                "output_tokens": 5000
            }
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["cost_cents"], 12);
    assert_eq!(body["balance_cents"], 9988);
}

#[tokio::test]
async fn report_llm_usage_reads_zero_pro_from_metadata_alias() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;
    set_plan(&harness, Plan::Standard);

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": "evt_test_zero_pro_metadata",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "llm_tokens",
                "provider": "anthropic",
                "model": "claude-sonnet-4-6",
                "input_tokens": 10000,
                "output_tokens": 5000
            },
            "metadata": {
                "is_zero_pro": true
            }
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["cost_cents"], 12);
    assert_eq!(body["balance_cents"], 9988);
}

#[tokio::test]
async fn report_xai_llm_usage_uses_grok_rates_and_provider() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-router")
        .json(&json!({
            "event_id": "evt_test_xai_grok",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "llm_tokens",
                "provider": "xai",
                "model": "aura-grok-4-3",
                "input_tokens": 1_000_000,
                "output_tokens": 500_000
            }
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    // Long-context input and output each cost 250 cents, before the 20% markup.
    assert_eq!(body["cost_cents"], 600);
    assert_eq!(body["balance_cents"], 9400);

    let event = harness
        .store
        .get_usage_event("evt_test_xai_grok")
        .expect("load usage event")
        .expect("usage event recorded");
    match event.metric {
        UsageMetric::LlmTokens {
            provider, model, ..
        } => {
            assert_eq!(provider, LlmProvider::Xai);
            assert_eq!(model, "aura-grok-4-3");
        }
        other => panic!("expected LLM usage metric, got {other:?}"),
    }
}

#[tokio::test]
async fn report_moonshot_llm_usage_uses_kimi_k3_rates_and_provider() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-router")
        .json(&json!({
            "event_id": "evt_test_moonshot_kimi_k3",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "llm_tokens",
                "provider": "moonshot",
                "model": "aura-kimi-k3",
                "input_tokens": 1_000_000,
                "output_tokens": 500_000
            }
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    // Base K3 cost is 1,050 cents; the standard 20% LLM markup yields 1,260.
    assert_eq!(body["cost_cents"], 1260);
    assert_eq!(body["balance_cents"], 8740);

    let event = harness
        .store
        .get_usage_event("evt_test_moonshot_kimi_k3")
        .expect("load usage event")
        .expect("usage event recorded");
    match event.metric {
        UsageMetric::LlmTokens {
            provider, model, ..
        } => {
            assert_eq!(provider, LlmProvider::Moonshot);
            assert_eq!(model, "aura-kimi-k3");
        }
        other => panic!("expected LLM usage metric, got {other:?}"),
    }
}

#[tokio::test]
async fn report_compute_usage_success() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": "evt_test_002",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "compute",
                "cpu_hours": 1.5,
                "memory_gb_hours": 3.0
            }
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["success"], true);
}

#[tokio::test]
async fn report_api_calls_usage_success() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": "evt_test_003",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "api_calls",
                "endpoint": "/v1/chat",
                "count": 5000
            }
        }))
        .await;

    response.assert_status_ok();
}

#[tokio::test]
async fn report_usage_without_api_key_fails() {
    let harness = TestHarness::new();

    let response = harness
        .server
        .post("/v1/usage")
        .json(&json!({
            "event_id": "evt_test_004",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "compute",
                "cpu_hours": 1.0,
                "memory_gb_hours": 2.0
            }
        }))
        .await;

    response.assert_status_unauthorized();
}

#[tokio::test]
async fn report_usage_insufficient_credits_fails() {
    let harness = TestHarness::new();
    // Create account with zero balance
    create_funded_account(&harness, 0).await;

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": "evt_test_005",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "llm_tokens",
                "provider": "anthropic",
                "model": "claude-3-5-sonnet",
                "input_tokens": 10000,
                "output_tokens": 5000
            }
        }))
        .await;

    // Should fail with payment required or similar
    assert!(response.status_code().is_client_error());
    let body: serde_json::Value = response.json();
    assert!(body["error"]["code"]
        .as_str()
        .unwrap()
        .contains("insufficient"));
}

#[tokio::test]
async fn report_usage_duplicate_event_fails() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;

    let event_id = "evt_duplicate_test";

    // First event should succeed
    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": event_id,
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "compute",
                "cpu_hours": 1.0,
                "memory_gb_hours": 2.0
            }
        }))
        .await;
    response.assert_status_ok();

    // Duplicate event should fail
    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": event_id,
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "compute",
                "cpu_hours": 1.0,
                "memory_gb_hours": 2.0
            }
        }))
        .await;

    assert!(response.status_code().is_client_error());
    let body: serde_json::Value = response.json();
    assert!(body["error"]["code"]
        .as_str()
        .unwrap()
        .contains("duplicate"));
}

#[tokio::test]
async fn report_usage_nonexistent_account_creates_account_then_fails_for_insufficient_credits() {
    let harness = TestHarness::new();
    // Don't create an account

    let response = harness
        .server
        .post("/v1/usage")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "event_id": "evt_test_nonexistent",
            "user_id": harness.test_user_id.to_string(),
            "metric": {
                "type": "compute",
                "cpu_hours": 1.0,
                "memory_gb_hours": 2.0
            }
        }))
        .await;

    assert_eq!(response.status_code(), 402);
    let body: serde_json::Value = response.json();
    assert!(body["error"]["code"]
        .as_str()
        .unwrap()
        .contains("insufficient"));
}

// ============================================================================
// Batch Usage
// ============================================================================

#[tokio::test]
async fn report_usage_batch_success() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 50000).await;

    let response = harness
        .server
        .post("/v1/usage/batch")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "events": [
                {
                    "event_id": "evt_batch_001",
                    "user_id": harness.test_user_id.to_string(),
                    "metric": {
                        "type": "compute",
                        "cpu_hours": 1.0,
                        "memory_gb_hours": 2.0
                    }
                },
                {
                    "event_id": "evt_batch_002",
                    "user_id": harness.test_user_id.to_string(),
                    "metric": {
                        "type": "compute",
                        "cpu_hours": 0.5,
                        "memory_gb_hours": 1.0
                    }
                }
            ]
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["processed"], 2);
    assert_eq!(body["failed"], 0);
}

// ============================================================================
// Check Balance
// ============================================================================

#[tokio::test]
async fn check_balance_sufficient() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 10000).await;

    let response = harness
        .server
        .post("/v1/usage/check")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "user_id": harness.test_user_id.to_string(),
            "required_cents": 1000
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["sufficient"], true);
    assert_eq!(body["balance_cents"], 10000);
}

#[tokio::test]
async fn check_balance_insufficient() {
    let harness = TestHarness::new();
    create_funded_account(&harness, 500).await;

    let response = harness
        .server
        .post("/v1/usage/check")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-runtime")
        .json(&json!({
            "user_id": harness.test_user_id.to_string(),
            "required_cents": 1000
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["sufficient"], false);
    assert_eq!(body["balance_cents"], 500);
}

#[tokio::test]
async fn quote_usage_calculates_llm_cost_without_account_mutation() {
    let harness = TestHarness::new();

    let response = harness
        .server
        .post("/v1/usage/quote")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-os-server")
        .json(&json!({
            "metric": {
                "type": "llm_tokens",
                "provider": "openai",
                "model": "aura-gpt-5-4",
                "input_tokens": 1_000_000,
                "output_tokens": 1_000_000
            }
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    // Long-context GPT-5.4: (500 input + 2,250 output) cents plus 20%.
    assert_eq!(body["cost_cents"], 3_300);
    assert_eq!(body["currency"], "USD_CENTS");
    assert!(harness
        .store
        .get_account(&harness.test_user_id)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn quote_usage_calculates_cheaper_xai_grok_build_cost() {
    let harness = TestHarness::new();

    let response = harness
        .server
        .post("/v1/usage/quote")
        .add_header("x-api-key", &harness.service_api_key)
        .add_header("x-service-name", "aura-router")
        .json(&json!({
            "metric": {
                "type": "llm_tokens",
                "provider": "xai",
                "model": "aura-grok-build-0-1",
                "input_tokens": 1_000_000,
                "output_tokens": 500_000
            }
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    // Long-context Grok Build: (200 input + 200 output) cents plus 20%.
    assert_eq!(body["cost_cents"], 480);
    assert_eq!(body["currency"], "USD_CENTS");
    assert!(harness
        .store
        .get_account(&harness.test_user_id)
        .unwrap()
        .is_none());
}
