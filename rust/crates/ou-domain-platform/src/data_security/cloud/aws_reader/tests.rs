use super::stores::*;
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Barrier;

#[test]
fn parses_tls_security_policy_versions() {
    assert_eq!(tls_of_policy("Policy-Min-TLS-1-2-2019-07"), "1.2");
    assert_eq!(tls_of_policy("Policy-Min-TLS-1-0-2019-07"), "1.0");
    assert_eq!(tls_of_policy("no-version"), "");
}

#[test]
fn analyzes_s3_policy_for_public_external_and_tls() {
    let policy = r#"{
        "Version": "2012-10-17",
        "Statement": [
            {
                "Effect": "Allow",
                "Principal": "*",
                "Action": "s3:GetObject",
                "Resource": "arn:aws:s3:::demo/*"
            },
            {
                "Effect": "Allow",
                "Principal": { "AWS": "arn:aws:iam::999988887777:root" },
                "Action": ["s3:PutObject"],
                "Resource": "arn:aws:s3:::demo/*"
            },
            {
                "Effect": "Deny",
                "Principal": "*",
                "Action": "s3:*",
                "Resource": "arn:aws:s3:::demo/*",
                "Condition": { "Bool": { "aws:SecureTransport": "false" } }
            }
        ]
    }"#;
    let parsed = analyze_policy(
        policy,
        &S3_POLICY_ACTIONS,
        "The bucket policy",
        |acc| acc != "111122223333",
        None,
    );
    let parsed = parsed.unwrap_or_default();
    assert!(parsed.public_read);
    assert!(!parsed.public_write);
    assert!(parsed.secure_transport_denied);
    assert_eq!(external_principals(&parsed.grants), vec!["999988887777"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn account_notes_ask_has_no_lost_wakeup_across_1000_concurrent_rounds() {
    for round in 0..1000usize {
        let notes = Arc::new(AccountNotes::new("The AWS role"));
        let barrier = Arc::new(Barrier::new(16));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(16);

        for task_id in 0..16usize {
            let notes = Arc::clone(&notes);
            let barrier = Arc::clone(&barrier);
            let calls = Arc::clone(&calls);
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                if task_id % 3 == 0 {
                    tokio::task::yield_now().await;
                }
                notes
                    .ask("s3:GetBucketEncryption", || {
                        let calls = Arc::clone(&calls);
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            if round % 2 == 0 {
                                Ok(round)
                            } else {
                                Err(CallErr::Cloud(CloudError {
                                    kind: FailureKind::Permission,
                                    status: Some(403),
                                    message: "Access denied".to_string(),
                                    body: "<Error><Message>User is not authorized because no identity-based policy allows the s3:GetBucketEncryption action</Message></Error>".to_string(),
                                }))
                            }
                        }
                    })
                    .await
            }));
        }

        let joined = tokio::time::timeout(Duration::from_secs(5), async {
            let mut ok_count = 0usize;
            let mut err_count = 0usize;
            for handle in handles {
                match handle.await {
                    Ok(Ok(_)) => ok_count += 1,
                    Ok(Err(_)) => err_count += 1,
                    Err(join_err) => return Err(format!("task failed: {join_err}")),
                }
            }
            Ok((ok_count, err_count))
        })
        .await;

        assert!(
            joined.is_ok(),
            "AccountNotes::ask deadlocked on concurrent round {round}"
        );
        if let Ok(Ok((ok_count, err_count))) = joined {
            if round % 2 == 0 {
                assert_eq!(ok_count, 16);
                assert_eq!(err_count, 0);
            } else {
                assert_eq!(ok_count, 0);
                assert_eq!(err_count, 16);
                assert_eq!(
                    calls.load(Ordering::SeqCst),
                    1,
                    "NoIdentityPolicyAllows refusal should short-circuit all 15 waiting callers"
                );
            }
        }
    }
}

#[tokio::test]
async fn account_notes_ask_cleans_up_inflight_slot_when_leader_is_cancelled() {
    let notes = Arc::new(AccountNotes::new("The AWS role"));
    let leader_entered = Arc::new(tokio::sync::Notify::new());
    let leader_entered_rx = Arc::clone(&leader_entered);

    let notes_leader = Arc::clone(&notes);
    let leader = tokio::spawn(async move {
        let _ = notes_leader
            .ask("rds:DescribeDBInstances", || async move {
                leader_entered.notify_one();
                std::future::pending::<Result<u32, CallErr>>().await
            })
            .await;
    });

    leader_entered_rx.notified().await;

    let notes_waiter = Arc::clone(&notes);
    let waiter = tokio::spawn(async move {
        notes_waiter
            .ask("rds:DescribeDBInstances", || async { Ok(42u32) })
            .await
    });

    // Give the waiter a chance to subscribe to the leader's watch channel.
    tokio::task::yield_now().await;
    leader.abort();
    let _ = leader.await;

    let waiter_result = tokio::time::timeout(Duration::from_secs(2), waiter).await;
    assert!(
        waiter_result.is_ok(),
        "waiter must unblock when the leader future is cancelled"
    );
    if let Ok(Ok(res)) = waiter_result {
        assert_eq!(res.ok(), Some(42));
    }
    assert!(notes.state.lock().first_asks.is_empty());
}
