//! Caller-owned transactions commit or roll back receipts and grants together.
use z_billing_core::{Account, CreditTransaction, UserId};
use z_billing_store::postgres::conn;
#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn receipts_and_grants_share_transaction(db: sqlx::PgPool) {
    let id = UserId::generate();
    let mut connection = db.acquire().await.unwrap();
    conn::create_account(&mut connection, &Account::new(id))
        .await
        .unwrap();
    for commit in [false, true] {
        let mut tx = db.begin().await.unwrap();
        assert!(conn::claim_webhook_event(&mut tx, "evt", "stripe")
            .await
            .unwrap());
        assert_eq!(
            conn::add_credits(
                &mut tx,
                &id,
                200,
                &CreditTransaction::monthly_allowance(id, 200, 200)
            )
            .await
            .unwrap(),
            200
        );
        if commit {
            tx.commit().await.unwrap();
        } else {
            tx.rollback().await.unwrap();
            assert_eq!(
                conn::get_account(&mut connection, &id)
                    .await
                    .unwrap()
                    .unwrap()
                    .balance_cents,
                0
            );
        }
    }
    assert!(!conn::claim_webhook_event(&mut connection, "evt", "stripe")
        .await
        .unwrap());
}
