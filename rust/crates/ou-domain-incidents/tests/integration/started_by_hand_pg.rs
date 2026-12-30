//! On-call policies that somebody starts for a record that is there already: the record's Execute
//! On-Call Policy, or the API.

use crate::on_call_world::{
    api_key, member, signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT,
};

/// Whoever starts a policy for a resolved record is told that nothing was started, and nothing
/// was: the record has no run and no entry in its feed of it (#17071). For an acknowledged record
/// the policy starts, and pages.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_starts_for_an_acknowledged_record_and_for_no_resolved_one() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let bob = signed_in(BOB);
    for (kind, noun) in [
        (Kind::Incident, "incident"),
        (Kind::Alert, "alert"),
        (Kind::IncidentEpisode, "incident episode"),
        (Kind::AlertEpisode, "alert episode"),
    ] {
        let record = w.open(kind, Severity::Low, &[]).await?;
        w.move_to(kind, record, State::Acknowledged, &bob).await?;
        w.start_policy(kind, record, policy, &bob).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);

        w.move_to(kind, record, State::Resolved, &bob).await?;
        w.settle().await;
        let before = (w.runs(kind, record).await?, w.feed(kind, record).await?);
        let refused = w.start_policy(kind, record, policy, &bob).await;
        assert_eq!(
            refused.map_err(|err| err.to_string()),
            Err(format!(
                "This {noun} is resolved, so no on-call policy was started."
            ))
        );
        // Whoever may not start policies is told that, and not where the record stands.
        let refused = w
            .start_policy(kind, record, policy, &member(CAT, &["Viewer"]))
            .await;
        let refused = refused.map_err(|err| err.to_string());
        assert!(
            refused
                .as_ref()
                .is_err_and(|why| why.contains("permission") && !why.contains("resolved")),
            "{refused:?}"
        );
        w.settle().await;
        assert_eq!(
            (w.runs(kind, record).await?, w.feed(kind, record).await?),
            before
        );

        // An API key's starts, as in Node, and is over at once: it pages nobody.
        w.start_policy(kind, record, policy, &api_key()).await?;
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{kind:?}");
        let statuses: Vec<String> = w
            .runs(kind, record)
            .await?
            .into_iter()
            .map(|run| run.status)
            .collect();
        assert_eq!(statuses, ["Execution Completed"; 2], "{kind:?}");
    }
    Ok(())
}
