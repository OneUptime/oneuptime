//! The locks kept per record (src/record_locks.rs): kept while somebody holds or waits for
//! them, and let go after, so they do not pile up for as long as a server runs (#13875).

use crate::common::TestResult;
use ou_domain_incidents::record_locks::RecordLocks;
use std::time::Duration;
use tokio::time::timeout;

/// Long enough for a wait that is let through to end.
const LET_THROUGH: Duration = Duration::from_secs(5);
/// Long enough to tell that a wait is held up.
const HELD_UP: Duration = Duration::from_millis(20);

#[tokio::test]
async fn a_lock_is_kept_while_held_or_waited_for_and_let_go_after() -> TestResult {
    let locks: RecordLocks<String> = RecordLocks::new();
    assert!(locks.is_empty());
    assert_eq!(format!("{locks:?}"), "RecordLocks { keys: 0 }");

    let first = timeout(LET_THROUGH, locks.lock("a".to_string())).await?;
    assert_eq!(format!("{first:?}"), "RecordLockGuard { is_held: true }");
    assert_eq!(locks.len(), 1);

    let second = locks.lock("a".to_string());
    tokio::pin!(second);
    assert!(timeout(HELD_UP, &mut second).await.is_err());
    // The holder lets go; the lock is kept for the one waiting.
    drop(first);
    assert_eq!(locks.len(), 1);
    let second = timeout(LET_THROUGH, &mut second).await?;
    assert_eq!(locks.len(), 1);
    drop(second);
    assert!(locks.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_wait_given_up_on_lets_go_of_its_key() -> TestResult {
    let locks: RecordLocks<String> = RecordLocks::new();
    let held = timeout(LET_THROUGH, locks.lock("a".to_string())).await?;
    assert!(timeout(HELD_UP, locks.lock("a".to_string())).await.is_err());
    assert_eq!(locks.len(), 1);
    drop(held);
    assert!(locks.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_key_is_held_while_somebody_holds_or_waits_for_its_lock() -> TestResult {
    let locks: RecordLocks<String> = RecordLocks::default();
    let (a, b) = ("a".to_string(), "b".to_string());
    assert!(!locks.is_held(&a));
    let first = timeout(LET_THROUGH, locks.lock(a.clone())).await?;
    let other = timeout(LET_THROUGH, locks.lock(b.clone())).await?;
    assert_eq!(format!("{locks:?}"), "RecordLocks { keys: 2 }");
    assert!(locks.is_held(&a) && locks.is_held(&b));
    drop(other);
    assert!(!locks.is_held(&b));

    let second = locks.lock(a.clone());
    tokio::pin!(second);
    assert!(timeout(HELD_UP, &mut second).await.is_err());
    drop(first);
    // Waited for: held still.
    assert!(locks.is_held(&a));
    drop(timeout(LET_THROUGH, &mut second).await?);
    assert!(!locks.is_held(&a));
    Ok(())
}
