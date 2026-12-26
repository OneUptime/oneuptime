//! What the executor refuses by its own settings, and what it does with an answer that is too
//! long to read (Node's `OpenStackExecutor.test.ts`, "refused before anything is sent").

use super::super::fake_cloud::{answer, guarded, settings, FakeCloud, NOVA_ROOT};
use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REBOOT: &str = "openstack server reboot --soft 11111111-1111-4111-8111-111111111111";
const WRITE: [(&str, &str); 2] = [
    (
        "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
        "write-id",
    ),
    (
        "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
        "write-secret",
    ),
];

#[test]
fn what_the_agents_own_settings_refuse_is_refused_before_it_runs() -> TestResult {
    let refusal = |env: &EnvSource, command: &str| -> Result<Option<String>, String> {
        Ok(prepare_refusal(env, &guarded(command, 30_000)?))
    };
    let list = "openstack server list";
    assert_eq!(refusal(&settings(&[]), list)?, None);
    assert_eq!(refusal(&settings(&WRITE), REBOOT)?, None);
    assert_eq!(
        refusal(
            &settings(&[]),
            "openstack dry-run server reboot --soft 11111111-1111-4111-8111-111111111111"
        )?,
        None
    );

    let no_file = EnvSource::from_pairs([("OS_CLIENT_CONFIG_FILE", "/nonexistent/clouds.yaml")]);
    let elsewhere = settings(&[("OPENSTACK_AUTH_URL", "ftp://cloud.example")]);
    let prefix = refusal_prefix(Some(AiResourceType::OpenStackCloud));
    for (env, command, expected) in [
        (
            &no_file,
            list,
            "The agent cannot read /nonexistent/clouds.yaml (ENOENT).",
        ),
        (
            &elsewhere,
            list,
            "The Keystone address the agent was given is not a plain http or https URL.",
        ),
        (
            &settings(&[]),
            REBOOT,
            "A change uses a credential of its own, and this agent has none. Set ONEUPTIME",
        ),
    ] {
        let refused = refusal(env, command)?.unwrap_or_default();
        assert!(
            refused.starts_with(&format!("{prefix}: {expected}")),
            "{refused}"
        );
    }
    Ok(())
}

/// The tier says who had to approve a command, so it runs as nothing else.
#[test]
fn a_command_runs_only_as_what_it_was_approved_as() -> TestResult {
    for (command, tier, method) in [
        (
            "openstack server list",
            ResourceCommandTier::SafeWrite,
            "GET",
        ),
        (REBOOT, ResourceCommandTier::Read, "POST"),
    ] {
        let mut guarded = guarded(command, 30_000)?;
        guarded.tier = tier;
        let refused = prepare_refusal(&settings(&WRITE), &guarded).unwrap_or_default();
        let expected = format!(
            "as {} and as a {method}, which never go together",
            tier.as_str()
        );
        assert!(refused.contains(&expected), "{refused}");
    }
    Ok(())
}

/// Nothing is sent for a command that is refused.
#[tokio::test]
async fn a_refused_command_sends_nothing() -> TestResult {
    let cloud = FakeCloud::new(|_| None);
    let result = cloud.run(&settings(&[]), REBOOT).await?;
    assert_eq!((result.exit_code, result.stderr.as_str()), (-1, ""));
    assert_eq!(cloud.requests().len(), 0);
    Ok(())
}

/// An answer that was read in part is no answer: its rows would be told as all there are.
#[tokio::test]
async fn an_answer_longer_than_the_agent_reads_is_an_error() -> TestResult {
    let cloud = FakeCloud::new(|request| {
        let (takes, mut reply) = answer(200, "{\"servers\":[{\"id\":\"1\"");
        if let Ok(answer) = &mut reply {
            answer.truncated = true;
        }
        let is_list = request.path.contains("/servers/detail");
        is_list.then_some((takes, reply))
    });
    let result = cloud.run(&settings(&[]), "openstack server list").await?;
    let expected =
        "Nova's answer is longer than the 8 MiB the agent reads. Ask for less, e.g. with --limit.";
    assert_eq!((result.success, result.exit_code), (false, 1));
    assert_eq!(
        (result.stdout.as_str(), result.stderr.as_str()),
        ("", expected)
    );
    assert_eq!(result.error, Some(format!("Exit code 1: {expected}")));
    // The list was asked for once.
    assert_eq!((cloud.calls().len(), NOVA_ROOT), (1, "/compute/"));
    Ok(())
}
