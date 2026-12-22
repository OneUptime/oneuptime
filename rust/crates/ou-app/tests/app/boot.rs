//! The boot: its steps run in order, each tried again until it succeeds, and
//! the routes behind it answer 503 until they all have.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::routing::get as route_get;
use axum::Router;
use ou_app::boot::{start, BootPolicy, BootStep};
use tokio::sync::Notify;

use crate::support::{get, TestResult, LIMIT};

#[test]
fn a_failed_step_is_tried_again_soon_then_less_often() {
    let policy = BootPolicy::default();
    assert_eq!(policy.first_retry, Duration::from_secs(2));
    assert_eq!(policy.longest_retry, Duration::from_secs(30));
    let step = BootStep::new("the migrations", || async { Ok("done".to_string()) });
    assert_eq!(step.name(), "the migrations");
    assert!(format!("{step:?}").contains("the migrations"));
}

#[tokio::test]
async fn a_boot_without_steps_is_open_at_once() -> TestResult {
    let boot = start(Vec::new(), BootPolicy::default(), "OneUptime".into());
    assert_eq!(boot.waiting_for(), None);
    let router = boot.guard(Router::new().route("/x", route_get(|| async { "x" })));
    assert_eq!(get(&router, "/x", &[]).await?.body, "x");
    Ok(())
}

#[tokio::test]
async fn the_steps_run_in_order_until_each_succeeds() -> TestResult {
    crate::support::logged();
    let tries = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let counted = Arc::clone(&tries);
    let flaky = BootStep::new("a flaky step", move || {
        let tries = Arc::clone(&counted);
        async move {
            if tries.fetch_add(1, Ordering::SeqCst) < 2 {
                Err("not yet".to_string())
            } else {
                Ok("done".to_string())
            }
        }
    });
    let waited = Arc::clone(&release);
    let held = BootStep::new("a held step", move || {
        let release = Arc::clone(&waited);
        async move {
            release.notified().await;
            Ok("released".to_string())
        }
    });
    let boot = start(
        vec![flaky, held],
        BootPolicy {
            first_retry: Duration::from_millis(5),
            longest_retry: Duration::from_millis(8),
        },
        "OneUptime".into(),
    );
    let router = boot.guard(Router::new().route("/x", route_get(|| async { "x" })));
    let starting = get(&router, "/x", &[]).await?;
    assert_eq!(starting.status, 503);
    tokio::time::timeout(LIMIT, async {
        while boot.waiting_for().as_deref() != Some("a held step") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_eq!(tries.load(Ordering::SeqCst), 3);
    release.notify_one();
    tokio::time::timeout(LIMIT, async {
        while boot.waiting_for().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_eq!(get(&router, "/x", &[]).await?.body, "x");
    Ok(())
}
