use super::*;
use zid_storage::EncryptedStorage;

const CLIENT: &str = "203.0.113.7";
const EMAIL: LoginKey<'static> = LoginSubject::Email("a@example.com").from_client(CLIENT);

fn config() -> LoginLimitConfig {
    LoginLimitConfig::default()
}

#[test]
fn backoff_doubles_after_the_free_attempts_up_to_the_cap() {
    let backoff = config().per_email;
    let locks: Vec<u64> = (1..=12).map(|n| backoff.lock_secs(n)).collect();
    assert_eq!(locks, [0, 0, 0, 0, 30, 60, 120, 240, 480, 900, 900, 900]);
    assert_eq!(backoff.lock_secs(u32::MAX), 900);
}

#[test]
fn account_lock_never_exceeds_email_lock_for_the_same_count() {
    let config = config();
    for attempts in 0..100 {
        assert!(
            config.per_account.lock_secs(attempts) <= config.per_email.lock_secs(attempts),
            "attempt {attempts}"
        );
    }
}

#[tokio::test]
async fn locks_after_the_free_attempts_and_counts_nothing_while_locked() {
    let storage = EncryptedStorage::open_test().unwrap();
    let config = config();
    let limiter = LoginLimiter::new(&storage, &config);
    for _ in 0..5 {
        assert_eq!(
            limiter.admit(EMAIL, 1_000).await.unwrap(),
            Admission::Allowed
        );
    }
    let locked = limiter.admit(EMAIL, 1_010).await.unwrap();
    assert_eq!(
        locked,
        Admission::Locked {
            retry_after_secs: 20
        }
    );
    let state = limiter.attempts(EMAIL).await.unwrap().unwrap();
    assert_eq!(state.attempts, 5);
    assert_eq!(state.locked_until, 1_030);
}

#[tokio::test]
async fn each_attempt_after_a_lock_doubles_the_next_lock() {
    let storage = EncryptedStorage::open_test().unwrap();
    let config = config();
    let limiter = LoginLimiter::new(&storage, &config);
    let mut now = 1_000;
    for _ in 0..5 {
        limiter.admit(EMAIL, now).await.unwrap();
    }
    for expected_lock in [60, 120, 240] {
        now = limiter.attempts(EMAIL).await.unwrap().unwrap().locked_until;
        assert_eq!(limiter.admit(EMAIL, now).await.unwrap(), Admission::Allowed);
        let locked = limiter.admit(EMAIL, now).await.unwrap();
        assert_eq!(
            locked,
            Admission::Locked {
                retry_after_secs: expected_lock
            }
        );
    }
}

#[tokio::test]
async fn clear_and_idle_time_start_over() {
    let storage = EncryptedStorage::open_test().unwrap();
    let config = config();
    let limiter = LoginLimiter::new(&storage, &config);
    for _ in 0..5 {
        limiter.admit(EMAIL, 1_000).await.unwrap();
    }
    limiter.clear(EMAIL).await.unwrap();
    assert_eq!(
        limiter.admit(EMAIL, 1_001).await.unwrap(),
        Admission::Allowed
    );
    assert_eq!(limiter.attempts(EMAIL).await.unwrap().unwrap().attempts, 1);

    let after_idle = 1_001 + config.idle_reset_secs;
    limiter.admit(EMAIL, after_idle).await.unwrap();
    assert_eq!(limiter.attempts(EMAIL).await.unwrap().unwrap().attempts, 1);
}

#[tokio::test]
async fn subjects_are_counted_apart() {
    let storage = EncryptedStorage::open_test().unwrap();
    let config = config();
    let limiter = LoginLimiter::new(&storage, &config);
    let account = LoginSubject::Account(Uuid::new_v4()).from_client(CLIENT);
    for _ in 0..5 {
        limiter.admit(EMAIL, 1_000).await.unwrap();
    }
    assert_eq!(
        limiter.admit(account, 1_000).await.unwrap(),
        Admission::Allowed
    );
    let other = LoginSubject::NoAccount("a@example.com").from_client(CLIENT);
    assert_eq!(
        limiter.admit(other, 1_000).await.unwrap(),
        Admission::Allowed
    );
}

#[tokio::test]
async fn cleanup_removes_only_idle_rows() {
    let storage = EncryptedStorage::open_test().unwrap();
    let config = config();
    let limiter = LoginLimiter::new(&storage, &config);
    limiter.admit(EMAIL, 1_000).await.unwrap();
    let recent = LoginSubject::Email("b@example.com").from_client(CLIENT);
    limiter.admit(recent, 50_000).await.unwrap();
    let now = 1_000 + config.idle_reset_secs;
    assert_eq!(limiter.remove_idle(now).await.unwrap(), 1);
    assert!(limiter.attempts(EMAIL).await.unwrap().is_none());
    assert!(limiter.attempts(recent).await.unwrap().is_some());
}

#[tokio::test]
async fn a_locked_subject_stays_open_from_other_client_buckets() {
    let storage = EncryptedStorage::open_test().unwrap();
    let config = config();
    let limiter = LoginLimiter::new(&storage, &config);
    let account = LoginSubject::Account(Uuid::new_v4());
    let stranger = account.from_client("198.51.100.1");
    for _ in 0..config.per_account.free_attempts {
        limiter.admit(stranger, 1_000).await.unwrap();
    }
    assert!(matches!(
        limiter.admit(stranger, 1_001).await.unwrap(),
        Admission::Locked { .. }
    ));
    let owner = account.from_client(CLIENT);
    assert_eq!(
        limiter.admit(owner, 1_001).await.unwrap(),
        Admission::Allowed
    );
    limiter.clear(owner).await.unwrap();
    assert!(limiter.attempts(stranger).await.unwrap().is_some());
}
