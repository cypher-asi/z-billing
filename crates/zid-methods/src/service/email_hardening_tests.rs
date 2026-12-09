//! Email login, reset and token issuing under strangers and races
//! (security review low findings 2 to 4).

use std::sync::Arc;
use uuid::Uuid;

use super::email_account_tests::end_cooldown;
use super::email_test_support::*;
use crate::email_token::*;
use crate::errors::AuthMethodsError;

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "owner password 1";
const STRANGER_IP: &str = "198.51.100.1";

/// Reset the password of `EMAIL` to `password` through the emailed token.
async fn reset_to(service: &Service, password: &str) -> crate::Result<Uuid> {
    let token = service.request_password_reset(EMAIL).await?.unwrap();
    let start = start_registration(password);
    let request = start.message.serialize().to_vec();
    let response = service.password_reset_init(&token.token, &request).await?;
    let upload = finish_registration(start, password, &response);
    finish_reset(service, &token.token, &upload).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_strangers_guesses_do_not_lock_the_owner_out() {
    let (service, _) = memory_service();
    let id = verified_sign_up(&service, EMAIL, PASSWORD).await;
    let mut refused = 0;
    for _ in 0..20 {
        let started = start_login(&service, EMAIL, "a wrong guess", STRANGER_IP).await;
        if matches!(started, Err(AuthMethodsError::TooManyLoginAttempts { .. })) {
            refused += 1;
        }
    }
    assert!(refused > 0, "the stranger's bucket locks");
    assert_eq!(login(&service, EMAIL, PASSWORD).await, Some(id));
}

#[tokio::test(flavor = "multi_thread")]
async fn racing_finishes_of_one_login_have_one_winner() {
    let (service, _) = memory_service();
    let id = verified_sign_up(&service, EMAIL, PASSWORD).await;
    let (login_state_id, finalization) = start_login(&service, EMAIL, PASSWORD, TEST_CLIENT_IP)
        .await
        .unwrap();
    let finalization = finalization.unwrap();
    let service = Arc::new(service);
    let finishes: Vec<_> = (0..8)
        .map(|_| {
            let (service, finalization) = (Arc::clone(&service), finalization.clone());
            tokio::spawn(async move {
                service
                    .finish_opaque_login(login_state_id, &finalization)
                    .await
            })
        })
        .collect();
    let mut winners = Vec::new();
    for finish in finishes {
        if let Ok(credential) = finish.await.unwrap() {
            winners.push(credential.identity_id);
        }
    }
    assert_eq!(winners, vec![id]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_started_before_a_reset_cannot_finish_after_it() {
    let (service, _) = memory_service();
    let id = verified_sign_up(&service, EMAIL, PASSWORD).await;
    let (login_state_id, finalization) = start_login(&service, EMAIL, PASSWORD, TEST_CLIENT_IP)
        .await
        .unwrap();
    assert_eq!(reset_to(&service, "new password 2").await.unwrap(), id);

    let late = service
        .finish_opaque_login(login_state_id, &finalization.unwrap())
        .await;
    assert!(matches!(late, Err(AuthMethodsError::InvalidCredentials)));
    assert_eq!(login(&service, EMAIL, "new password 2").await, Some(id));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prepared_reset_writes_nothing_until_applied() {
    let (service, _) = memory_service();
    let id = verified_sign_up(&service, EMAIL, PASSWORD).await;
    let token = service
        .request_password_reset(EMAIL)
        .await
        .unwrap()
        .unwrap();
    let start = start_registration("new password 2");
    let request = start.message.serialize().to_vec();
    let response = service
        .password_reset_init(&token.token, &request)
        .await
        .unwrap();
    let upload = finish_registration(start, "new password 2", &response);

    let abandoned = service
        .password_reset_prepare(&token.token, &upload)
        .await
        .unwrap();
    assert_eq!(abandoned.identity_id(), id);
    drop(abandoned);
    assert_eq!(login(&service, EMAIL, PASSWORD).await, Some(id));

    // The token was not used up, so the reset can be retried.
    assert_eq!(
        finish_reset(&service, &token.token, &upload).await.unwrap(),
        id
    );
    assert_eq!(login(&service, EMAIL, PASSWORD).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn racing_reset_requests_send_one_email() {
    let (service, _) = memory_service();
    verified_sign_up(&service, EMAIL, PASSWORD).await;
    let service = Arc::new(service);
    let requests: Vec<_> = (0..8)
        .map(|_| {
            let service = Arc::clone(&service);
            tokio::spawn(async move { service.request_password_reset(EMAIL).await })
        })
        .collect();
    let mut sent = 0;
    for request in requests {
        sent += usize::from(request.await.unwrap().unwrap().is_some());
    }
    assert_eq!(sent, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_gets_at_most_the_daily_cap_of_reset_emails() {
    let (service, storage) = memory_service();
    let id = verified_sign_up(&service, EMAIL, PASSWORD).await;
    let mut sent = 0;
    for _ in 0..EMAIL_TOKEN_DAILY_CAP + 3 {
        if service
            .request_password_reset(EMAIL)
            .await
            .unwrap()
            .is_some()
        {
            sent += 1;
            end_cooldown(&storage, EmailTokenPurpose::ResetPassword, id, EMAIL).await;
        }
    }
    assert_eq!(sent, EMAIL_TOKEN_DAILY_CAP);
}
