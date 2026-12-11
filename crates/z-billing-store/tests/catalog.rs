//! The billing catalog contract, kept by both stores: `MemoryStore` always,
//! `PgStore` against a disposable PostgreSQL server (`DATABASE_URL`) with
//! every migration applied, which also checks the migration's seeds.
use chrono::Utc;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use z_billing_core::{Account, CreditTransaction, Plan, Subscription, SubscriptionStatus, UserId};
use z_billing_store::catalog::{
    Catalog, CatalogStatus, LinkKey, LinkSource, LinkedRecordCount, Name, NewProduct,
    NewProductLink, NewProductType, NewProject, ProductPatch, ProductTypeKey, ProjectPatch, Slug,
};
use z_billing_store::{MemoryStore, PgStore, Store, StoreError};

fn slug(raw: &str) -> Slug {
    Slug::parse(raw).unwrap()
}

fn name(raw: &str) -> Name {
    Name::parse(raw).unwrap()
}

fn type_key(raw: &str) -> ProductTypeKey {
    ProductTypeKey::parse(raw).unwrap()
}

fn link_key(raw: &str) -> LinkKey {
    LinkKey::parse(raw).unwrap()
}

fn catalog(store: &dyn Store) -> &dyn Catalog {
    store.catalog().expect("store keeps a catalog")
}

fn resolved(catalog: &dyn Catalog, source: LinkSource, key: &str) -> Option<String> {
    catalog
        .product_for_record(source, key)
        .unwrap()
        .map(|product| product.slug.to_string())
}

fn is_conflict<T: std::fmt::Debug>(result: &z_billing_store::Result<T>) -> bool {
    matches!(result, Err(StoreError::Conflict { .. }))
}

/// The entity a `NotFound` names.
fn not_found<T: std::fmt::Debug>(result: z_billing_store::Result<T>) -> &'static str {
    match result {
        Err(StoreError::NotFound { entity, .. }) => entity,
        other => panic!("expected NotFound, got {other:?}"),
    }
}

/// The seed rows of migration 0018.
fn has_the_seeds(catalog: &dyn Catalog) {
    let types: Vec<_> = catalog
        .list_product_types()
        .unwrap()
        .into_iter()
        .map(|t| (t.key.to_string(), t.name.to_string()))
        .collect();
    assert_eq!(
        types,
        [
            ("auto_buy".into(), "Auto-buy".into()),
            ("one_time".into(), "One-time purchase".into()),
            ("subscription".into(), "Subscription".into()),
        ]
    );
    let projects: Vec<_> = catalog
        .list_projects()
        .unwrap()
        .into_iter()
        .map(|p| (p.slug.to_string(), p.name.to_string(), p.status))
        .collect();
    assert_eq!(
        projects,
        [
            (
                "wilder-world".into(),
                "Wilder World".into(),
                CatalogStatus::Active
            ),
            ("zero".into(), "ZERO".into(), CatalogStatus::Active),
        ]
    );
    let products: Vec<_> = catalog
        .list_products(None)
        .unwrap()
        .into_iter()
        .map(|p| format!("{}/{} {} ({})", p.project, p.slug, p.name, p.product_type))
        .collect();
    assert_eq!(
        products,
        [
            "wilder-world/wilder-packs Wilder Packs (one_time)",
            "wilder-world/wilder-packs-autobuy Wilder Packs Auto-buy (auto_buy)",
            "zero/zero-credits ZERO Credits (one_time)",
            "zero/zero-pro ZERO Pro (subscription)",
        ]
    );
    let links: Vec<_> = catalog
        .list_product_links(None)
        .unwrap()
        .into_iter()
        .map(|l| format!("{} {} -> {}", l.source.as_str(), l.key, l.product))
        .collect();
    assert_eq!(
        links,
        [
            "compat_credit_checkout all -> zero-credits",
            "compat_order_product pack -> wilder-packs",
            "compat_subscription_type ZERO -> zero-pro",
            "native_credit_transaction auto_refill -> zero-credits",
            "native_credit_transaction purchase -> zero-credits",
            "native_subscription_plan pro -> zero-pro",
            "native_subscription_plan standard -> zero-pro",
            "stripe_price_env STRIPE_PRICE_PRO -> zero-pro",
            "wilder_autobuy all -> wilder-packs-autobuy",
        ]
    );
    // Today's ZERO Pro subscription, in every form it is stored, is ZERO Pro.
    for (source, key) in [
        (LinkSource::StripePriceEnv, "STRIPE_PRICE_PRO"),
        (LinkSource::NativeSubscriptionPlan, "pro"),
        (LinkSource::CompatSubscriptionType, "ZERO"),
    ] {
        assert_eq!(resolved(catalog, source, key).as_deref(), Some("zero-pro"));
    }
    assert_eq!(
        resolved(catalog, LinkSource::CompatOrderProduct, "vehicle"),
        None
    );
    assert_eq!(
        resolved(catalog, LinkSource::NativeCreditTransaction, "usage"),
        None
    );
}

/// Writes after the seeds: extend types, add a project and product and edit
/// them, with the errors each step promises.
fn writes_keep_the_contract(catalog: &dyn Catalog) {
    let bundle = NewProductType {
        key: type_key("bundle"),
        name: name("Bundle"),
    };
    assert_eq!(
        catalog.create_product_type(&bundle).unwrap().key,
        bundle.key
    );
    assert!(is_conflict(&catalog.create_product_type(&bundle)));

    let aura = NewProject {
        slug: slug("aura"),
        name: name("AURA"),
    };
    let project = catalog.create_project(&aura).unwrap();
    assert_eq!(
        (project.slug.as_str(), project.status),
        ("aura", CatalogStatus::Active)
    );
    assert!(is_conflict(&catalog.create_project(&aura)));
    assert_eq!(catalog.get_project(&slug("aura")).unwrap(), Some(project));
    assert_eq!(catalog.get_project(&slug("nope")).unwrap(), None);

    let mut new = NewProduct {
        project: slug("nope"),
        slug: slug("aura-pro"),
        name: name("AURA Pro"),
        product_type: type_key("subscription"),
    };
    assert_eq!(not_found(catalog.create_product(&new)), "project");
    new.project = slug("aura");
    new.product_type = type_key("lifetime");
    assert_eq!(not_found(catalog.create_product(&new)), "product type");
    new.product_type = type_key("subscription");
    let product = catalog.create_product(&new).unwrap();
    assert_eq!(
        (
            product.project.as_str(),
            product.slug.as_str(),
            product.status
        ),
        ("aura", "aura-pro", CatalogStatus::Active)
    );
    // Product slugs are unique across projects.
    new.slug = slug("zero-pro");
    assert!(is_conflict(&catalog.create_product(&new)));
    let aura_products: Vec<_> = catalog
        .list_products(Some(&slug("aura")))
        .unwrap()
        .into_iter()
        .map(|p| p.slug.to_string())
        .collect();
    assert_eq!(aura_products, ["aura-pro"]);
    assert_eq!(
        catalog.list_products(Some(&slug("nope"))).unwrap(),
        Vec::new()
    );
}

/// Edits to the project and product made by `writes_keep_the_contract`.
fn edits_keep_the_contract(catalog: &dyn Catalog) {
    let archive = ProjectPatch {
        name: Some(name("AURA (old)")),
        status: Some(CatalogStatus::Archived),
    };
    let archived = catalog.update_project(&slug("aura"), &archive).unwrap();
    assert_eq!(
        (archived.name.as_str(), archived.status),
        ("AURA (old)", CatalogStatus::Archived)
    );
    assert_eq!(
        not_found(catalog.update_project(&slug("nope"), &archive)),
        "project"
    );

    let patch = ProductPatch {
        product_type: Some(type_key("bundle")),
        ..ProductPatch::default()
    };
    let changed = catalog.update_product(&slug("aura-pro"), &patch).unwrap();
    assert_eq!(
        (changed.name.as_str(), changed.product_type.as_str()),
        ("AURA Pro", "bundle")
    );
    let moved = ProductPatch {
        project: Some(slug("zero")),
        status: Some(CatalogStatus::Archived),
        ..ProductPatch::default()
    };
    let changed = catalog.update_product(&slug("aura-pro"), &moved).unwrap();
    assert_eq!(
        (changed.project.as_str(), changed.status),
        ("zero", CatalogStatus::Archived)
    );
    assert_eq!(
        not_found(catalog.update_product(&slug("nope"), &patch)),
        "product"
    );
    let bad_project = ProductPatch {
        project: Some(slug("nope")),
        ..ProductPatch::default()
    };
    assert_eq!(
        not_found(catalog.update_product(&slug("aura-pro"), &bad_project)),
        "project"
    );
    let bad_type = ProductPatch {
        product_type: Some(type_key("lifetime")),
        ..ProductPatch::default()
    };
    assert_eq!(
        not_found(catalog.update_product(&slug("aura-pro"), &bad_type)),
        "product type"
    );
}

/// Links: set, re-point, resolve and remove.
fn links_keep_the_contract(catalog: &dyn Catalog) {
    let mut link = NewProductLink {
        source: LinkSource::StripePrice,
        key: link_key("price_aura_pro"),
        product: slug("aura-pro"),
    };
    let first = catalog.put_product_link(&link).unwrap();
    assert_eq!(
        resolved(catalog, LinkSource::StripePrice, "price_aura_pro").as_deref(),
        Some("aura-pro")
    );
    link.product = slug("zero-pro");
    let moved = catalog.put_product_link(&link).unwrap();
    assert_eq!(
        (moved.product.as_str(), moved.created_at),
        ("zero-pro", first.created_at)
    );
    assert_eq!(
        resolved(catalog, LinkSource::StripePrice, "price_aura_pro").as_deref(),
        Some("zero-pro")
    );
    link.product = slug("nope");
    assert_eq!(not_found(catalog.put_product_link(&link)), "product");
    let zero_pro_links = catalog.list_product_links(Some(&slug("zero-pro"))).unwrap();
    assert_eq!(zero_pro_links.len(), 5);
    assert_eq!(
        catalog.list_product_links(Some(&slug("aura-pro"))).unwrap(),
        Vec::new()
    );

    catalog
        .delete_product_link(LinkSource::StripePrice, &link_key("price_aura_pro"))
        .unwrap();
    assert_eq!(
        resolved(catalog, LinkSource::StripePrice, "price_aura_pro"),
        None
    );
    assert_eq!(
        not_found(
            catalog.delete_product_link(LinkSource::StripePrice, &link_key("price_aura_pro"))
        ),
        "product link"
    );
}

fn subscribed(plan: Plan) -> Account {
    let mut account = Account::new(UserId::generate());
    let now = Utc::now();
    account.subscription = Some(Subscription {
        plan,
        status: SubscriptionStatus::Active,
        current_period_start: now,
        current_period_end: now,
        lago_subscription_id: String::new(),
        stripe_subscription_id: None,
        created_at: now,
    });
    account
}

/// Native accounts and ledger entries, made through the `Store` API.
fn add_native_records(store: &dyn Store) {
    let pro = subscribed(Plan::Pro);
    for account in [
        &pro,
        &subscribed(Plan::Crusader),
        &Account::new(UserId::generate()),
    ] {
        assert!(store.create_account(account).unwrap());
    }
    let user = pro.user_id;
    store
        .add_credits(
            &user,
            500,
            &CreditTransaction::purchase(user, 500, 500, "credits".into()),
        )
        .unwrap();
    store
        .add_credits(&user, 500, &CreditTransaction::auto_refill(user, 500, 1000))
        .unwrap();
    store
        .put_transaction(&CreditTransaction::usage(
            user,
            -10,
            990,
            "usage".into(),
            serde_json::Value::Null,
        ))
        .unwrap();
}

fn count(product: &str, source: LinkSource, records: i64) -> LinkedRecordCount {
    LinkedRecordCount {
        product: slug(product),
        source,
        records,
    }
}

#[test]
fn memory_store_keeps_the_catalog_contract() {
    let store = MemoryStore::new();
    has_the_seeds(catalog(&store));
    writes_keep_the_contract(catalog(&store));
    edits_keep_the_contract(catalog(&store));
    links_keep_the_contract(catalog(&store));
}

#[test]
fn memory_store_counts_its_linked_native_records() {
    let store = MemoryStore::new();
    assert_eq!(catalog(&store).linked_record_counts().unwrap(), Vec::new());
    add_native_records(&store);
    assert_eq!(
        catalog(&store).linked_record_counts().unwrap(),
        [
            count("zero-credits", LinkSource::NativeCreditTransaction, 2),
            count("zero-pro", LinkSource::NativeSubscriptionPlan, 1),
        ]
    );
}

/// A fresh database on the disposable server, with every migration applied.
struct TestDb {
    admin: PgPool,
    name: String,
    pool: PgPool,
}

/// The migration that adds the catalog.
const CATALOG_MIGRATION: i64 = 18;

impl TestDb {
    async fn new() -> Self {
        let db = Self::before_catalog().await;
        db.migrate().await;
        db
    }

    /// A database migrated up to, not including, the catalog migration.
    async fn before_catalog() -> Self {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL names a disposable server");
        let admin = PgPool::connect(&url).await.unwrap();
        let name = format!("zpay_catalog_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        let options: PgConnectOptions = url.parse().unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.database(&name))
            .await
            .unwrap();
        let mut earlier = sqlx::migrate!("./migrations");
        earlier.migrations = earlier
            .migrations
            .iter()
            .filter(|migration| migration.version < CATALOG_MIGRATION)
            .cloned()
            .collect::<Vec<_>>()
            .into();
        earlier.run(&pool).await.unwrap();
        Self { admin, name, pool }
    }

    /// Apply every remaining migration.
    async fn migrate(&self) {
        sqlx::migrate!("./migrations")
            .run(&self.pool)
            .await
            .unwrap();
    }

    /// A digest of every row of the billing tables that existed before the catalog.
    async fn existing_rows(&self) -> String {
        let tables = [
            "accounts",
            "credit_transactions",
            "compat_customers",
            "compat_subscriptions",
            "compat_credit_checkouts",
            "compat_orders",
            "wilder_packs_autobuys",
        ];
        let mut digest = Vec::new();
        for table in tables {
            let rows: String = sqlx::query_scalar(&format!(
                "SELECT coalesce(string_agg(t::text, '|' ORDER BY t::text), '') FROM {table} t"
            ))
            .fetch_one(&self.pool)
            .await
            .unwrap();
            digest.push(format!("{table}: {rows}"));
        }
        digest.join("\n")
    }

    async fn finish(self) {
        self.pool.close().await;
        sqlx::query(&format!("DROP DATABASE {} WITH (FORCE)", self.name))
            .execute(&self.admin)
            .await
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn postgres_store_keeps_the_catalog_contract() {
    let db = TestDb::new().await;
    let store = PgStore::new(db.pool.clone());
    has_the_seeds(catalog(&store));
    writes_keep_the_contract(catalog(&store));
    edits_keep_the_contract(catalog(&store));
    links_keep_the_contract(catalog(&store));
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn postgres_store_ties_existing_billing_records_to_products() {
    // The records exist before the catalog migration runs, as in production.
    let db = TestDb::before_catalog().await;
    let store = PgStore::new(db.pool.clone());
    add_native_records(&store);
    // zOS-compatible records, written the way the compat routes write them.
    for statement in [
        "INSERT INTO compat_customers (zero_user_id, stripe_customer_id) VALUES ('u1', 'cus_1'), ('u2', NULL)",
        "INSERT INTO compat_subscriptions (zero_user_id, type) VALUES ('u1', 'ZERO'), ('u2', 'ZERO'), ('u1', 'WILDER')",
        "INSERT INTO compat_credit_checkouts (session_id, owner_id, credit_units, amount_minor, currency) VALUES ('cs_1', 'u1', 500, 500, 'usd')",
        "INSERT INTO compat_orders (user_id, product, stripe_payment_intent_id, amount_cents, wallet_address, status) \
         SELECT billing_id, v.product, v.pi, 100, '0xabc', 'paid' FROM compat_customers, \
         (VALUES ('pack', 'pi_1'), ('pack', 'pi_2'), ('vehicle', 'pi_3')) AS v (product, pi) WHERE zero_user_id = 'u1'",
        "INSERT INTO wilder_packs_autobuys (zero_user_id, wallet_address, payment_type, packs_per_period, frequency, next_run_at) \
         VALUES ('u1', '0xabc', 'wild', 1, 'daily', now())",
    ] {
        sqlx::query(statement).execute(&db.pool).await.unwrap();
    }
    let before = db.existing_rows().await;
    db.migrate().await;
    assert_eq!(
        db.existing_rows().await,
        before,
        "0018 leaves existing rows alone"
    );
    // Unlinked records (Crusader, usage, WILDER, vehicle) are left out.
    assert_eq!(
        catalog(&store).linked_record_counts().unwrap(),
        [
            count("wilder-packs", LinkSource::CompatOrderProduct, 2),
            count("wilder-packs-autobuy", LinkSource::WilderAutobuy, 1),
            count("zero-credits", LinkSource::CompatCreditCheckout, 1),
            count("zero-credits", LinkSource::NativeCreditTransaction, 2),
            count("zero-pro", LinkSource::CompatSubscriptionType, 2),
            count("zero-pro", LinkSource::NativeSubscriptionPlan, 1),
        ]
    );
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn postgres_constraints_match_the_value_rules() {
    let db = TestDb::new().await;
    for statement in [
        "INSERT INTO billing_projects (slug, name) VALUES ('Bad Slug', 'x')",
        "INSERT INTO billing_projects (slug, name) VALUES ('ok', '')",
        "INSERT INTO billing_product_types (key, name) VALUES ('Auto-Buy', 'x')",
        "INSERT INTO billing_product_links (source, key, product_id) \
         SELECT 'invoice', 'x', id FROM billing_products LIMIT 1",
        "INSERT INTO billing_products (project_id, slug, name, product_type) \
         SELECT id, 'x', 'x', 'lifetime' FROM billing_projects LIMIT 1",
    ] {
        assert!(
            sqlx::query(statement).execute(&db.pool).await.is_err(),
            "{statement}"
        );
    }
    db.finish().await;
}
