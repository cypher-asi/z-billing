use super::*;
use z_billing_core::{UsageMetric, UsageSource};

fn usage_event(user_id: UserId, event_id: &str, cost_cents: i64) -> UsageEvent {
    UsageEvent {
        event_id: event_id.to_string(),
        user_id,
        agent_id: None,
        source: UsageSource::AuraRuntime,
        metric: UsageMetric::ApiCalls { endpoint: "test".to_string() },
        quantity: 1.0,
        cost_cents,
        timestamp: chrono::Utc::now(),
        metadata: serde_json::Value::Null,
    }
}

fn store_with_account(balance_cents: i64) -> (MemoryStore, UserId) {
    let store = MemoryStore::new();
    let user = UserId::generate();
    let mut account = Account::new(user);
    account.balance_cents = balance_cents;
    assert!(store.create_account(&account).unwrap());
    (store, user)
}

#[test]
fn create_account_never_overwrites_existing_account() {
    let (store, user) = store_with_account(0);
    let tx = CreditTransaction::purchase(user, 40, 40, "purchase".into());
    store.add_credits(&user, 40, &tx).unwrap();

    let mut stale = Account::new(user);
    stale.stripe_customer_id = Some("cus_stale".into());
    assert!(!store.create_account(&stale).unwrap());

    let account = store.get_account(&user).unwrap().unwrap();
    assert_eq!((account.balance_cents, account.stripe_customer_id), (40, None));
}

#[test]
fn account_crud_and_deprecated_balance_update() {
    let (store, user) = store_with_account(5000);
    #[allow(deprecated)]
    let balance = store.update_balance(&user, -100).unwrap();
    assert_eq!(balance, 4900);
    assert_eq!(store.get_account(&user).unwrap().unwrap().lifetime_used_cents, 100);

    store.delete_account(&user).unwrap();
    assert!(store.get_account(&user).unwrap().is_none());
    assert!(matches!(store.delete_account(&user), Err(StoreError::NotFound { .. })));
}

#[test]
fn update_account_keeps_balance_and_requires_account() {
    let (store, user) = store_with_account(0);
    let patch = AccountPatch {
        auto_refill: Some(Some(z_billing_core::AutoRefill::default())),
        ..AccountPatch::default()
    };
    let tx = CreditTransaction::purchase(user, 25, 25, "purchase".into());
    store.add_credits(&user, 25, &tx).unwrap();

    let updated = store.update_account(&user, &patch).unwrap();
    assert_eq!((updated.balance_cents, updated.lifetime_purchased_cents), (25, 25));
    assert!(updated.auto_refill.is_some());
    assert!(matches!(
        store.update_account(&UserId::generate(), &patch),
        Err(StoreError::NotFound { .. })
    ));
}

#[test]
fn transactions_list_newest_first_with_pagination() {
    let (store, user) = store_with_account(0);
    let tx1 = CreditTransaction::purchase(user, 5000, 5000, "Purchase 1".into());
    store.put_transaction(&tx1).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2)); // distinct ULID timestamps
    let tx2 = CreditTransaction::purchase(user, 2500, 7500, "Purchase 2".into());
    store.put_transaction(&tx2).unwrap();
    store
        .put_transaction(&CreditTransaction::purchase(UserId::generate(), 1, 1, "other".into()))
        .unwrap();

    assert_eq!(store.get_transaction(&tx1.id).unwrap().unwrap().amount_cents, 5000);
    let all: Vec<_> = store
        .list_transactions_by_user(&user, 10, 0)
        .unwrap()
        .into_iter()
        .map(|tx| tx.description)
        .collect();
    assert_eq!(all, ["Purchase 2", "Purchase 1"]);
    assert_eq!(store.list_transactions_by_user(&user, 1, 1).unwrap()[0].description, "Purchase 1");
}

#[test]
fn process_usage_deducts_once_and_rejects_overdraft() {
    let (store, user) = store_with_account(1000);
    let event = usage_event(user, "evt_123", 10);
    let tx = CreditTransaction::usage(user, 10, 0, "API call".into(), serde_json::json!({}));

    assert_eq!(store.process_usage(&event, &tx).unwrap(), 990);
    assert!(store.has_usage_event("evt_123").unwrap());
    assert!(matches!(store.process_usage(&event, &tx), Err(StoreError::DuplicateEvent { .. })));

    let ledger = store.list_transactions_by_user(&user, 10, 0).unwrap();
    assert_eq!((ledger.len(), ledger[0].balance_after_cents), (1, 990));
    let account = store.get_account(&user).unwrap().unwrap();
    assert_eq!((account.balance_cents, account.lifetime_used_cents), (990, 10));

    let big = usage_event(user, "evt_456", 5000);
    assert!(matches!(
        store.process_usage(&big, &tx),
        Err(StoreError::InsufficientCredits { balance: 990, required: 5000 })
    ));
    assert!(!store.has_usage_event("evt_456").unwrap());
}

#[test]
fn add_credits_tracks_lifetime_totals() {
    let (store, user) = store_with_account(0);
    let purchase = CreditTransaction::purchase(user, 5000, 0, "Purchase $50".into());
    assert_eq!(store.add_credits(&user, 5000, &purchase).unwrap(), 5000);
    let account = store.get_account(&user).unwrap().unwrap();
    assert_eq!((account.lifetime_purchased_cents, account.lifetime_granted_cents), (5000, 0));
    assert_eq!(store.list_transactions_by_user(&user, 10, 0).unwrap()[0].balance_after_cents, 5000);
    assert!(matches!(
        store.add_credits(&UserId::generate(), 1, &purchase),
        Err(StoreError::NotFound { .. })
    ));
}

#[test]
fn native_checkout_is_claimed_once_globally() {
    let (store, user) = store_with_account(0);
    let other = UserId::generate();
    store.create_account(&Account::new(other)).unwrap();
    assert!(matches!(
        store.settle_native_checkout("cs_x", &UserId::generate(), 1, "missing".into()),
        Err(StoreError::NotFound { .. })
    ));
    assert!(store.settle_native_checkout("", &user, 1, "empty".into()).is_err());

    let tx = store.settle_native_checkout("cs_paid", &user, 25, "checkout".into()).unwrap().unwrap();
    assert_eq!(tx.balance_after_cents, 25);
    for id in [user, other] {
        assert!(store.settle_native_checkout("cs_paid", &id, 50, "replay".into()).unwrap().is_none());
    }
    let account = store.get_account(&user).unwrap().unwrap();
    assert_eq!((account.balance_cents, account.lifetime_purchased_cents), (25, 25));
    assert_eq!(store.get_account(&other).unwrap().unwrap().balance_cents, 0);
}

#[test]
fn referral_bonus_and_monthly_allowance_queries() {
    let (store, user) = store_with_account(0);
    let since = chrono::Utc::now() - chrono::Duration::seconds(1);
    store.put_transaction(&CreditTransaction::purchase(user, 5000, 5000, "Purchase".into())).unwrap();
    assert!(!store.has_referral_bonus(&user).unwrap());
    assert_eq!(store.sum_monthly_allowance_since(&user, since).unwrap(), 0);

    store.put_transaction(&CreditTransaction::monthly_allowance(user, 300, 5300)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
    store.put_transaction(&CreditTransaction::monthly_allowance(user, 200, 5500)).unwrap();
    assert_eq!(store.sum_monthly_allowance_since(&user, since).unwrap(), 500);
    let later = chrono::Utc::now() + chrono::Duration::seconds(1);
    assert_eq!(store.sum_monthly_allowance_since(&user, later).unwrap(), 0);

    store
        .put_transaction(&CreditTransaction::referral_bonus(user, 500, 500, "Referral".into()))
        .unwrap();
    assert!(store.has_referral_bonus(&user).unwrap());
    assert!(!store.has_referral_bonus(&UserId::generate()).unwrap());
}

#[test]
fn webhooks_and_stripe_customer_lookup() {
    let (store, user) = store_with_account(0);
    assert!(!store.has_webhook_event("evt_wh").unwrap());
    store.record_webhook_event("evt_wh", "stripe").unwrap();
    assert!(store.has_webhook_event("evt_wh").unwrap());

    assert!(store.find_account_by_stripe_customer("cus_1").unwrap().is_none());
    let patch = AccountPatch {
        stripe_customer_id: Some("cus_1".into()),
        ..AccountPatch::default()
    };
    store.update_account(&user, &patch).unwrap();
    assert_eq!(store.find_account_by_stripe_customer("cus_1").unwrap().unwrap().user_id, user);
}
