//! In-process console workflows over the real router with an in-memory store.
//! Keys are held in this file only; nothing leaves the process.
#![cfg(feature = "test-auth")]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use axum_test::TestServer;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use z_billing_core::{Account, AccountPatch, CreditTransaction, TransactionId, UsageEvent, UserId};
use z_billing_service::service_access::{ServiceCaller, ServiceCallers};
use z_billing_service::{create_router, AppState, ServiceConfig};
use z_billing_store::{Result, Store, StoreError};

#[path = "support/zauth.rs"]
mod zauth;

const ACCOUNT: &str = "00000000-0000-4000-8000-0000000000c1";
const ADMIN_KEY: &str = "console-workflow-admin-key";

#[derive(Default)]
struct Ledger {
    accounts: HashMap<UserId, Account>,
    transactions: Vec<CreditTransaction>,
    usage_events: HashSet<String>,
}

#[derive(Default)]
struct MemoryStore(Mutex<Ledger>);

macro_rules! unexpected {
    ($($name:ident($($arg:ty),*) -> $ret:ty;)*) => { $(
        fn $name(&self, $(_: $arg),*) -> Result<$ret> {
            panic!("unexpected store operation: {}", stringify!($name))
        }
    )* };
}

impl Store for MemoryStore {
    fn create_account(&self, account: &Account) -> Result<bool> {
        let mut ledger = self.0.lock().unwrap();
        if ledger.accounts.contains_key(&account.user_id) {
            return Ok(false);
        }
        ledger.accounts.insert(account.user_id, account.clone());
        Ok(true)
    }

    fn get_account(&self, id: &UserId) -> Result<Option<Account>> {
        Ok(self.0.lock().unwrap().accounts.get(id).cloned())
    }

    fn list_transactions_by_user(&self, id: &UserId, limit: usize, offset: usize) -> Result<Vec<CreditTransaction>> {
        let ledger = self.0.lock().unwrap();
        Ok(ledger
            .transactions
            .iter()
            .rev()
            .filter(|tx| tx.user_id == *id)
            .skip(offset)
            .take(limit)
            .cloned()
            .collect())
    }

    fn has_usage_event(&self, event_id: &str) -> Result<bool> {
        Ok(self.0.lock().unwrap().usage_events.contains(event_id))
    }

    fn process_usage(&self, event: &UsageEvent, tx: &CreditTransaction) -> Result<i64> {
        let mut ledger = self.0.lock().unwrap();
        if ledger.usage_events.contains(&event.event_id) {
            return Err(StoreError::DuplicateEvent { event_id: event.event_id.clone() });
        }
        let account = ledger.accounts.get_mut(&event.user_id).ok_or_else(|| StoreError::NotFound {
            entity: "account",
            id: event.user_id.to_string(),
        })?;
        if account.balance_cents < event.cost_cents {
            return Err(StoreError::InsufficientCredits {
                balance: account.balance_cents,
                required: event.cost_cents,
            });
        }
        account.balance_cents -= event.cost_cents;
        let balance = account.balance_cents;
        ledger.usage_events.insert(event.event_id.clone());
        ledger.transactions.push(tx.clone());
        Ok(balance)
    }

    fn add_credits(&self, id: &UserId, amount: i64, tx: &CreditTransaction) -> Result<i64> {
        let mut ledger = self.0.lock().unwrap();
        let account = ledger.accounts.get_mut(id).ok_or_else(|| StoreError::NotFound {
            entity: "account",
            id: id.to_string(),
        })?;
        account.balance_cents += amount;
        let balance = account.balance_cents;
        ledger.transactions.push(tx.clone());
        Ok(balance)
    }

    unexpected! {
        update_account(&UserId, &AccountPatch) -> Account;
        find_account_by_stripe_customer(&str) -> Option<Account>;
        delete_account(&UserId) -> ();
        update_balance(&UserId, i64) -> i64;
        put_transaction(&CreditTransaction) -> ();
        get_transaction(&TransactionId) -> Option<CreditTransaction>;
        sum_monthly_allowance_since(&UserId, DateTime<Utc>) -> i64;
        has_referral_bonus(&UserId) -> bool;
        put_usage_event(&UsageEvent) -> ();
        get_usage_event(&str) -> Option<UsageEvent>;
        has_webhook_event(&str) -> bool;
        record_webhook_event(&str, &str) -> ();
    }
}

/// The router, with aura-gateway's token from the stand-in `zauth` let in
/// to the service endpoints.
fn server(store: Arc<MemoryStore>, zauth: &wiremock::MockServer) -> TestServer {
    let config = ServiceConfig {
        admin_api_key: Some(ADMIN_KEY.into()),
        auth_base_url: zauth.uri(),
        service_callers: ServiceCallers::parse(&[ServiceCaller {
            name: "aura-gateway",
            identity_id: Some(zauth::GATEWAY),
        }])
        .unwrap(),
        ..Default::default()
    };
    TestServer::new(create_router(AppState::new(store, config))).unwrap()
}

fn ledger(store: &MemoryStore) -> (i64, Vec<i64>) {
    let ledger = store.0.lock().unwrap();
    let id: UserId = ACCOUNT.parse().unwrap();
    let balance = ledger.accounts.get(&id).map_or(0, |a| a.balance_cents);
    (balance, ledger.transactions.iter().map(|tx| tx.amount_cents).collect())
}

fn usage(event_id: &str) -> Value {
    json!({
        "event_id": event_id,
        "user_id": ACCOUNT,
        "metric": { "type": "api_calls", "endpoint": "console", "count": 3000 }
    })
}

#[tokio::test]
async fn native_grant_quote_debit_replay_workflow() {
    let store = Arc::new(MemoryStore::default());
    let zauth = zauth::zauth().await;
    let app = server(Arc::clone(&store), &zauth);
    let gateway = format!("Bearer {}", zauth::token(&zauth.uri(), zauth::GATEWAY));
    let bearer = format!("Bearer test-token:{ACCOUNT}");

    let me = app.get("/v1/accounts/me").add_header("authorization", bearer.clone()).await;
    me.assert_status_ok();
    let me: Value = me.json();
    assert_eq!(me["user_id"], ACCOUNT);
    assert_eq!(me["balance_cents"], 0);
    assert_eq!(ledger(&store), (0, vec![]));

    let grant = |key: &'static str, amount: i64| {
        app.post("/v1/credits/add")
            .add_header("x-admin-key", key)
            .json(&json!({ "user_id": ACCOUNT, "amount_cents": amount, "reason": "console workflow" }))
    };

    // Unauthorized and zero-value grants leave the ledger unchanged.
    app.post("/v1/credits/add")
        .json(&json!({ "user_id": ACCOUNT, "amount_cents": 100, "reason": "no key" }))
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    grant("wrong-admin-key", 100).await.assert_status(StatusCode::UNAUTHORIZED);
    grant(ADMIN_KEY, 0).await.assert_status(StatusCode::BAD_REQUEST);
    assert_eq!(ledger(&store), (0, vec![]));

    let granted = grant(ADMIN_KEY, 100).await;
    granted.assert_status_ok();
    assert_eq!(granted.json::<Value>()["balance_cents"], 100);

    let service = |path: &str, body: Value| {
        app.post(path)
            .add_header("authorization", gateway.clone())
            .json(&body)
    };

    let quote = service("/v1/usage/quote", json!({ "metric": usage("unused")["metric"] })).await;
    quote.assert_status_ok();
    assert_eq!(quote.json::<Value>()["cost_cents"], 3);
    assert_eq!(ledger(&store), (100, vec![100]), "quote must not touch the ledger");

    let debit = service("/v1/usage", usage("console-workflow-1")).await;
    debit.assert_status_ok();
    let debit: Value = debit.json();
    assert_eq!(debit["cost_cents"], 3);
    assert_eq!(debit["balance_cents"], 97);

    service("/v1/usage", usage("console-workflow-1"))
        .await
        .assert_status(StatusCode::CONFLICT);

    // Unauthorized usage and grants after the fact change nothing either.
    app.post("/v1/usage")
        .add_header("x-api-key", "any-shared-secret")
        .json(&usage("console-workflow-2"))
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    grant("wrong-admin-key", 100).await.assert_status(StatusCode::UNAUTHORIZED);
    grant(ADMIN_KEY, 0).await.assert_status(StatusCode::BAD_REQUEST);

    let me: Value = app.get("/v1/accounts/me").add_header("authorization", bearer).await.json();
    assert_eq!(me["balance_cents"], 97);
    assert_eq!(ledger(&store), (97, vec![100, -3]));
}
