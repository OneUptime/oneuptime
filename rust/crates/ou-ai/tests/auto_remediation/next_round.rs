//! The round after a fix that did not help goes on from the one before it: it is told what became
//! of each change and of its undo, what that round found, and the riskier fix it left out because
//! a safe one ran, which it can propose now.

use serde_json::json;

use crate::rounds::{On, Site, EXECUTE, PROPOSE};
use crate::support::TestResult;

const WRITTEN: &str =
    "**Summary** — The api runs out of memory.\n\n**Recommendations** — Raise its memory limit.";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_round_proposes_the_riskier_fix_that_the_first_one_left_out() -> TestResult {
    let on_the_cluster = (
        "kubectl scale deployment/api --replicas=4 -n shop",
        "kubectl scale deployment/api --replicas=2 -n shop",
        "cluster \"prod\"",
        "cluster",
        "ran and succeeded\n  Rollback of this attempt: completed — every executed command with a rollback was undone.\n",
    );
    // The undo there fails.
    let on_the_host = (
        "docker restart api-gateway",
        "docker start api-gateway",
        "Docker host \"web\"",
        "Docker host",
        "ran and FAILED (simulated command failure)\n  Rollback of this attempt: did NOT fully complete — at least one rollback failed or was left for a human.\n  WARNING: this attempt's changes may STILL BE APPLIED on the Docker host — confirm the live state with run_infrastructure_command before acting.\n",
    );
    for (on, (safe, undo, place, noun, undone), failing) in [
        (On::Cluster, on_the_cluster, None),
        (On::DockerHost, on_the_host, Some("docker start")),
    ] {
        let site = ou_testkit::or_skip!(Site::where_fails(on, "Automatic", failing).await?);
        let riskier = on.changes().1;
        let first = site.round_for_the_incident().await?;
        let calls = [
            (EXECUTE, riskier, None),
            (EXECUTE, safe, Some(undo)),
            (EXECUTE, riskier, None),
        ];
        let model = site.work_through(first, &calls, WRITTEN).await?;
        // The model is told what becomes of each change as it stands then.
        let answers = model.tool_answers();
        for (answer, expected) in answers.iter().zip([
            "It is recorded for a human: if you run no other change in this round, OneUptime AI proposes it",
            "so nobody is asked to approve the ones that were recorded for a human before it",
            "so nobody is asked to approve this one: do not write that it waits for approval. It stays in the round's text, where the next round reads it",
        ]) {
            assert!(answer.contains(expected), "{on:?}: {answer}");
        }
        assert_eq!(answers.len(), 3, "{on:?}: {answers:?}");

        // So is whoever reads the round: the safe change ran, and the riskier one waits for nobody.
        let fix = site.world.fix(first).await?;
        assert_eq!(fix["status"], json!("AutoExecuted"), "{on:?}: {fix}");
        let made = fix["commandPlan"]["commands"].as_array();
        let made = made.ok_or("the changes the round made")?;
        assert_eq!(made.len(), 1, "{on:?}: {made:?}");
        assert_eq!(made[0]["command"], json!(safe));
        let text = fix["rationaleMarkdown"].as_str().unwrap_or_default();
        let kept_back = format!("OneUptime AI did not run this change. It ran another one in this round, so nobody is asked to approve this one:\n- `{riskier}`: it is a riskier change, and {place} runs only safe changes on its own");
        assert!(text.contains(&kept_back), "{on:?}: {text}");
        let what_follows =
            "If the service does not recover, the next round reads this and can propose it.";
        assert!(
            text.contains(&format!("{what_follows}\n\n{WRITTEN}")),
            "{on:?}: {text}"
        );
        assert!(!text.contains("for approval"), "{on:?}: {text}");
        let said = site.last_said("ran a fix on").await?;
        assert!(said.contains(" 1 more change needs a person, and nobody is asked to approve it: the Remediation card says why."), "{on:?}: {said}");

        let second = site.round_after_the_first_failed().await?;
        let calls = [(PROPOSE, riskier, None)];
        let model = site.work_through(second, &calls, WRITTEN).await?;
        let (instructions, question) = model.first_prompt();
        let told = format!("{instructions}\n{question}");
        for expected in [
            format!("# Previous remediation attempts on this {noun} for this signal\n<untrusted_context source=\"previous_attempts\">\n- Attempt (AutoExecuted; verification: Failed — "),
            format!("\n  - {safe} → Succeeded\n    - rollback {undo} → {undone}  Its analysis and recommendations:\n"),
            format!("- `{riskier}`: it is a riskier change, and {place} runs only safe changes on its own"),
            format!("\n\n{WRITTEN}\n</untrusted_context>\n"),
            "A riskier fix that an earlier attempt left to a human is not such a plan: it never ran.".to_string(),
        ] {
            assert!(told.contains(&expected), "{on:?}: {expected}\n---\n{told}");
        }
        let proposed = site.world.fix(second).await?;
        assert_eq!(proposed["status"], json!("Suggested"), "{on:?}: {proposed}");
        assert_eq!(
            proposed["commandPlan"]["commands"][0]["command"],
            json!(riskier)
        );
        let ran = site.agent.ran_scripts();
        assert!(
            !ran.iter().any(|script| script == riskier),
            "{on:?}: {ran:?}"
        );
    }
    Ok(())
}
