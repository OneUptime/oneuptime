//! A step of a new record that fails while its server goes on (#17699), over a real PostgreSQL: a
//! table the step reads or writes cannot be read for a moment. A few seconds later the record's
//! follow-up job does what was left: the project then holds what it holds after a create whose
//! steps were all done, and the same job run once more adds nothing.

use super::cut_creates_pg::{
    assert_none, differences, service_telling, Acme, Create, Server, Trouble,
};
use super::quiet_alerts_pg::{on_a_deep_stack, worker_with, TestResult};
use ou_db_pg::metadata::find_table;
use ou_db_pg::RecordingWorkflowEmitter;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::policy_runs::run_starter::RunStarterRelay;
use ou_model_hooks::network_device_owners::DEVICE_WITH_OWNERS_UNREAD;
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, PgQueueBackend, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use std::sync::Arc;

/// Every kind of record that a privacy rule may keep from the project.
const WITH_PRIVACY_RULES: [Create; 4] = [
    Create::IncidentByAPerson,
    Create::AlertByAMonitor,
    Create::IncidentEpisode,
    Create::AlertEpisode,
];

/// A worker of the failing server, whose jobs post in the same channels.
async fn failing_worker(server: &Server) -> TestResult<WorkerRuntime> {
    let queue = Arc::new(PgQueueBackend::new(server.pool.clone()));
    let channels = Arc::clone(&server.channels);
    let (pool, service) = (&server.failing_pool, &server.failing);
    let run_starter = RunStarterRelay::default();
    worker_with(pool, service, queue, run_starter, |deps| {
        deps.with_workspace_messaging(channels)
    })
    .await
}

/// Has `worker` run every follow-up job that waits, once: whether each came to a good end.
async fn run_once(server: &Server, worker: &WorkerRuntime) -> TestResult<Vec<bool>> {
    on_their_way::finish().await;
    sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "status" = 'queued'"#)
        .execute(&server.pool)
        .await?;
    let mut ran = Vec::new();
    while let Some(outcome) = worker
        .process_next_job(QueueName::RecordCreatedFollowUp)
        .await
        .map_err(|error| error.to_string())?
    {
        match outcome {
            JobProcessOutcome::OneOff { succeeded, .. } => ran.push(succeeded),
            other => return Err(format!("{other:?}").into()),
        }
    }
    Ok(ran)
}

/// Creates the record on the failing server, for which the tables hidden from it fail.
async fn create_failing(server: &Server, acme: &Acme, create: Create) -> TestResult {
    let table = find_table(create.table()).ok_or("no table")?;
    server
        .failing
        .create_with(table, create.in_project(acme))
        .await?;
    Ok(())
}

/// The on-call policies that were started for the record.
async fn policies_started(server: &Server, acme: &Acme, create: Create) -> TestResult<Vec<String>> {
    let table = create.table();
    let sql = format!(
        r#"SELECT policy."name" FROM "OnCallDutyPolicyExecutionLog" run
           JOIN "OnCallDutyPolicy" policy ON policy."_id" = run."onCallDutyPolicyId"
           JOIN "{table}" record ON record."_id" = run."triggeredBy{table}Id"
           WHERE record."projectId" = $1 AND record."title" = 'Checkout is slow' ORDER BY 1"#
    );
    Ok(sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(acme.project)
        .fetch_all(&server.pool)
        .await?)
}

/// The kinds of the records that channels were told of since the last look, in the order of their
/// names.
fn announced(server: &Server) -> Vec<String> {
    let mut kinds: Vec<String> = server
        .channels
        .take()
        .iter()
        .filter(|message| message.announces_record)
        .map(|message| format!("{:?}", message.record.event_type))
        .collect();
    kinds.sort();
    kinds
}

#[test]
fn a_step_that_failed_for_an_incident_of_a_person_is_done_a_moment_later() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = [
            "IncidentStateTimeline",
            "IncidentAlert",
            "AlertOwnerUser",
            "AlertStateTimeline",
            "IncidentOwnerTeam",
            "IncidentLabelRule",
            "IncidentOwnerRule",
            "MonitorStatusTimeline",
            "IncidentSlaRule",
            "IncidentSla",
            "IncidentReminderRule",
            "IncidentOnCallRule",
            "OnCallDutyPolicyExecutionLog",
            "IncidentGroupingRule",
            "IncidentEpisode",
            "IncidentEpisodeLabelRule",
            "RunbookRule",
            "AIRun",
            "AutoRemediationDecision",
        ];
        let create = Create::IncidentByAPerson;
        let wrong = server.with(Trouble::Failure, create, false, &steps).await?;
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn a_step_that_failed_for_an_incident_of_a_monitor_is_done_a_moment_later() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = ["IncidentMember", "IncidentOwnerTeam"];
        let create = Create::IncidentByAMonitor;
        let wrong = server.with(Trouble::Failure, create, false, &steps).await?;
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn a_step_that_failed_for_an_alert_is_done_a_moment_later() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = [
            "AlertStateTimeline",
            "DataAlert",
            "AlertOwnerTeam",
            "AlertReminderRule",
            "AlertGroupingRule",
            "AlertEpisode",
            "AlertEpisodeLabelRule",
            "AlertOnCallRule",
            "OnCallDutyPolicyExecutionLog",
            "AlertIncidentRule",
            "IncidentOwnerRule",
            "RunbookRule",
            "AIRun",
            "AutoRemediationDecision",
        ];
        let create = Create::AlertByAMonitor;
        let mut wrong = server.with(Trouble::Failure, create, false, &steps).await?;
        // An incident declared from it meanwhile has these from its own rules.
        let steps = ["AlertLabelRule", "AlertOwnerRule"];
        let create = Create::AlertWithoutIncident;
        wrong.extend(server.with(Trouble::Failure, create, false, &steps).await?);
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn a_step_that_failed_for_an_incident_episode_is_done_a_moment_later() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = [
            "IncidentEpisodeStateTimeline",
            "IncidentEpisodeOwnerTeam",
            "IncidentEpisodeLabelRule",
            "IncidentEpisodeOwnerRule",
            "IncidentEpisodeOnCallRule",
            "OnCallDutyPolicyExecutionLog",
        ];
        let create = Create::IncidentEpisode;
        let wrong = server.with(Trouble::Failure, create, false, &steps).await?;
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn a_step_that_failed_for_an_alert_episode_is_done_a_moment_later() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = [
            "AlertEpisodeStateTimeline",
            "AlertEpisodeOwnerTeam",
            "AlertEpisodeLabelRule",
            "AlertEpisodeOwnerRule",
            "AlertEpisodeOnCallRule",
            "OnCallDutyPolicyExecutionLog",
        ];
        let create = Create::AlertEpisode;
        let wrong = server.with(Trouble::Failure, create, false, &steps).await?;
        assert_none(&wrong);
        Ok(())
    })
}

#[test]
fn a_step_that_failed_for_a_maintenance_event_is_done_a_moment_later() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let steps = [
            "ScheduledMaintenanceStateTimeline",
            "ScheduledMaintenanceOwnerTeam",
            "ScheduledMaintenanceLabelRule",
            "ScheduledMaintenanceOwnerRule",
            "ScheduledMaintenanceReminderRule",
        ];
        let create = Create::MaintenanceEvent;
        let wrong = server.with(Trouble::Failure, create, false, &steps).await?;
        assert_none(&wrong);
        Ok(())
    })
}

/// While people cannot be written as owners, teams are: the entry of the rule that names both says
/// which it added, and the next one whom it added once it could.
#[test]
fn the_entries_of_an_owner_rule_say_whom_it_added_each_time() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        for create in [
            Create::IncidentByAPerson,
            Create::IncidentByAMonitor,
            Create::AlertWithoutIncident,
            Create::IncidentEpisode,
            Create::AlertEpisode,
            Create::MaintenanceEvent,
        ] {
            let table = create.table();
            let expected = server.after_a_whole(create, false).await?;
            let acme = create.project(&server.pool, false).await?;
            let people = format!("{table}OwnerUser");
            server.hide(&people).await?;
            create_failing(&server, &acme, create).await?;
            server.show(&people).await?;
            let jobs = server.waiting_jobs().await?;
            for when in ["once", "twice"] {
                server.follow_up().await?;
                let differences = differences(&expected, &server.contents(&acme).await?);
                let mut entries: Vec<(bool, bool, bool)> = differences
                    .lines()
                    .map(|line| {
                        (
                            line.starts_with(&format!("  missing: {table}Feed ")),
                            line.contains("- 👤 Omar"),
                            line.contains("- 👥 Platform"),
                        )
                    })
                    .collect();
                entries.sort_unstable();
                assert_eq!(
                    entries,
                    [
                        (false, false, true),
                        (false, true, false),
                        (true, true, true)
                    ],
                    "{create:?}, followed up {when}:\n{differences}"
                );
                server.queue_again(&jobs).await?;
            }
            server.follow_up().await?;
        }
        Ok(())
    })
}

/// The owners of the network device a monitor watches own the incident it opens. The monitor could
/// not read them: the create does, or else the incident's job.
#[test]
fn the_owners_of_a_device_own_its_incident_once_they_can_be_read() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let table = find_table("Incident").ok_or("no table")?;
        for is_read in [true, false] {
            let mut acme = Acme::seed(&server.pool, false).await?;
            let switch = json!({ "hostname": "switch.example.com" });
            let switch = acme
                .add(&server.pool, "NetworkDevice", "Core switch", switch)
                .await?;
            let ines = acme.id_of("Ines");
            let owner = json!({ "networkDeviceId": switch, "userId": ines });
            acme.add(
                &server.pool,
                "NetworkDeviceOwnerUser",
                "Ines's switch",
                owner,
            )
            .await?;
            let mut create_by = Create::IncidentByAMonitor.in_project(&acme);
            let misc = &mut create_by.misc_data_props;
            misc.insert(DEVICE_WITH_OWNERS_UNREAD.to_string(), json!(switch));
            let hidden = "NetworkDeviceOwnerUser";
            if is_read {
                server.service.create_with(table, create_by).await?;
            } else {
                server.hide(hidden).await?;
                server.failing.create_with(table, create_by).await?;
                server.show(hidden).await?;
            }
            let owners = || {
                sqlx::query_scalar::<_, i64>(
                    r#"SELECT COUNT(*) FROM "IncidentOwnerUser" owner
                       JOIN "Incident" incident ON incident."_id" = owner."incidentId"
                       WHERE incident."projectId" = $1 AND incident."title" = 'Checkout is slow'
                           AND owner."userId" = $2"#,
                )
                .bind(acme.project)
                .bind(ines)
                .fetch_one(&server.pool)
            };
            assert_eq!(owners().await?, i64::from(is_read));
            server.follow_up().await?;
            assert_eq!(owners().await?, 1, "read at once: {is_read}");
        }
        Ok(())
    })
}

/// A line of a project where another record names one that was private when it was created, or the
/// first line of its state timeline says that no subscriber hears of it, as it would of one that
/// was not.
fn as_of_an_open_one(line: &str) -> String {
    let named = [
        (" (private incident)", ": Checkout is slow"),
        (" (private episode)", ": Checkout is slow"),
        (
            "a private incident was declared",
            "Incident #1 was declared",
        ),
    ]
    .iter()
    .fold(line.to_string(), |line, (private, open)| {
        line.replace(private, open)
    });
    if !line.starts_with("IncidentStateTimeline ") {
        return named;
    }
    named
        .replace(
            r#""shouldStatusPageSubscribersBeNotified":false"#,
            r#""shouldStatusPageSubscribersBeNotified":true"#,
        )
        .replace(
            "Notifications skipped as subscribers are not to be notified for this incident state change.",
            "Notification already sent when the incident was created. So, incident state change notification is skipped.",
        )
}

/// Until its project's privacy rules are read, a record is private and no channel hears of it; its
/// people are paged all the same. Then it is what the rules make of it, as if they had been read
/// at once.
#[test]
fn a_record_is_private_until_its_projects_privacy_rules_are_read() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let failing = failing_worker(&server).await?;
        let mut wrong = Vec::new();
        for create in WITH_PRIVACY_RULES {
            for has_rule in [true, false] {
                let table = create.table();
                announced(&server);
                let expected = server.after_a_whole(create, has_rule).await?;
                let told = announced(&server);

                let acme = Acme::seed(&server.pool, has_rule).await?;
                let rules = format!("{table}PrivacyRule");
                server.hide(&rules).await?;
                create_failing(&server, &acme, create).await?;
                for when in ["created", "its job ran"] {
                    let what = format!("{create:?}, {when}");
                    assert!(server.is_private(&acme, table).await?, "{what}");
                    assert_eq!(
                        policies_started(&server, &acme, create).await?,
                        ["Record policy", "Rule policy"],
                        "{what}"
                    );
                    assert_eq!(run_once(&server, &failing).await?, [false], "{what}");
                    assert_eq!(announced(&server), Vec::<String>::new(), "{what}");
                }
                server.show(&rules).await?;

                let jobs = server.waiting_jobs().await?;
                server.follow_up().await?;
                assert_eq!(server.is_private(&acme, table).await?, has_rule);
                assert_eq!(announced(&server), told, "{create:?}, {has_rule}");
                for when in ["once", "twice"] {
                    let got = server.contents(&acme).await?;
                    // The feed of one that no rule makes private says why it was.
                    let opened = |line: &&String| {
                        !has_rule
                            && line.starts_with(&format!("{table}Feed "))
                            && line.contains("**No longer private:**")
                    };
                    assert_eq!(got.iter().filter(opened).count(), usize::from(!has_rule));
                    let got = got.iter().filter(|line| !opened(line));
                    let got: Vec<String> = if has_rule {
                        got.cloned().collect()
                    } else {
                        got.map(|line| as_of_an_open_one(line)).collect()
                    };
                    let differences = differences(&expected, &got);
                    if !differences.is_empty() {
                        wrong.push(format!(
                            "{create:?}, with a rule: {has_rule}, read {when}:\n{differences}"
                        ));
                    }
                    server.queue_again(&jobs).await?;
                    server.follow_up().await?;
                }
                announced(&server);
            }
        }
        assert_none(&wrong);
        Ok(())
    })
}

/// The workflows that wait for a new record start for no private one. They are told of it again once
/// the privacy rules are read, as the rules leave it.
#[test]
fn the_workflows_of_a_new_record_are_told_what_its_privacy_rules_make_of_it() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let workflows = Arc::new(RecordingWorkflowEmitter::default());
        let service = service_telling(&server.pool, Some(workflows.clone()))?;
        let failing = service_telling(&server.failing_pool, Some(workflows.clone()))?;
        let queue = Arc::new(PgQueueBackend::new(server.pool.clone()));
        let channels = Arc::clone(&server.channels);
        let run_starter = RunStarterRelay::default();
        let worker = worker_with(&server.pool, &service, queue, run_starter, |deps| {
            deps.with_workspace_messaging(channels)
        })
        .await?;
        for create in WITH_PRIVACY_RULES {
            for has_rule in [true, false] {
                let table = create.table();
                let acme = Acme::seed(&server.pool, has_rule).await?;
                let project = acme.project.to_string();
                let were_private = || -> Vec<Option<bool>> {
                    (workflows.events().iter())
                        .filter(|event| event.tenant_id.as_ref() == Some(&project))
                        .filter(|event| event.table_name == table && event.trigger == "on-create")
                        .map(|event| event.data.get("isPrivate").and_then(Value::as_bool))
                        .collect()
                };
                let rules = format!("{table}PrivacyRule");
                server.hide(&rules).await?;
                let descriptor = find_table(table).ok_or("no table")?;
                failing
                    .create_with(descriptor, create.in_project(&acme))
                    .await?;
                server.show(&rules).await?;
                assert_eq!(were_private(), [Some(true)], "{create:?}, {has_rule}");
                let ran = run_once(&server, &worker).await?;
                assert!(ran.iter().all(|succeeded| *succeeded), "{create:?}");
                let told = [Some(true), Some(has_rule)];
                assert_eq!(were_private(), told, "{create:?}, {has_rule}");
            }
        }
        Ok(())
    })
}

/// When the rules cannot be read the last time either, the record stays private and its feed says
/// why; nothing else is kept from it any longer.
#[test]
fn a_record_whose_privacy_rules_are_never_read_stays_private_and_says_why() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let failing = failing_worker(&server).await?;
        for create in WITH_PRIVACY_RULES {
            let table = create.table();
            let acme = Acme::seed(&server.pool, false).await?;
            let rules = format!("{table}PrivacyRule");
            server.hide(&rules).await?;
            create_failing(&server, &acme, create).await?;
            for _ in 0..4 {
                assert_eq!(run_once(&server, &failing).await?, [false], "{create:?}");
                assert_eq!(announced(&server), Vec::<String>::new(), "{create:?}");
            }
            let ran = run_once(&server, &failing).await?;
            assert!(
                ran.iter().all(|succeeded| *succeeded),
                "{create:?}: {ran:?}"
            );
            server.show(&rules).await?;

            assert!(server.is_private(&acme, table).await?, "{create:?}");
            let kind = table.to_string();
            let told = announced(&server);
            assert_eq!(
                told.iter().filter(|told| **told == kind).count(),
                1,
                "{told:?}"
            );
            let contents = server.contents(&acme).await?;
            let says_why = |line: &&String| {
                line.starts_with(&format!("{table}Feed "))
                    && line.contains("**Private:** OneUptime could not read")
            };
            assert_eq!(contents.iter().filter(says_why).count(), 1, "{create:?}");
            // Whoever makes it public later does not show it on a status page with that.
            let private = |line: &&String| {
                line.starts_with(&format!("{table} ")) && line.contains(r#""isPrivate":true"#)
            };
            let private: Vec<&String> = contents.iter().filter(private).collect();
            assert_eq!(private.len(), 1, "{create:?}");
            let is_shown = private[0].contains(r#""isVisibleOnStatusPage":true"#);
            assert!(!is_shown, "{create:?}");
            assert_eq!(server.waiting_jobs().await?.len(), 0, "{create:?}");
            // What its episode is told of later is not left for the next record's runs.
            run_once(&server, &failing).await?;
        }
        Ok(())
    })
}

/// A step that fails every time keeps none of the others from being done: the record has its
/// labels, its people are paged and its channels hear of it, once and at once.
#[test]
fn a_step_that_fails_every_time_keeps_no_other_from_being_done() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(server) = Server::start().await? else {
            return Ok(());
        };
        let failing = failing_worker(&server).await?;
        let mut wrong = Vec::new();
        for create in [
            Create::IncidentByAPerson,
            Create::AlertWithoutIncident,
            Create::IncidentEpisode,
            Create::AlertEpisode,
            Create::MaintenanceEvent,
        ] {
            let table = create.table();
            announced(&server);
            let expected = server.after_a_whole(create, false).await?;
            let told = announced(&server);
            let acme = create.project(&server.pool, false).await?;
            let rules = format!("{table}OwnerRule");
            server.hide(&rules).await?;
            create_failing(&server, &acme, create).await?;
            run_once(&server, &failing).await?;
            assert_eq!(announced(&server), told, "{create:?}");
            for _ in 0..4 {
                run_once(&server, &failing).await?;
            }
            server.show(&rules).await?;
            assert_eq!(announced(&server), Vec::<String>::new(), "{create:?}");
            assert_eq!(server.waiting_jobs().await?.len(), 0, "{create:?}");
            // Whom the rule adds is all that is missing.
            let differences = differences(&expected, &server.contents(&acme).await?);
            let of_the_rule = [
                format!("  missing: {table}OwnerUser "),
                format!("  missing: {table}OwnerTeam "),
                format!("  missing: {table}Feed "),
            ];
            let others: Vec<&str> = differences
                .lines()
                .filter(|line| !of_the_rule.iter().any(|start| line.starts_with(start)))
                .collect();
            if differences.is_empty() || !others.is_empty() {
                wrong.push(format!("{create:?}:\n{differences}"));
            }
        }
        assert_none(&wrong);
        Ok(())
    })
}
