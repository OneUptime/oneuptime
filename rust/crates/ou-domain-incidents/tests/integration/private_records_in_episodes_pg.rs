//! An episode that a grouping rule opens gathers all that the rule matches: a private alert or
//! incident among them does not make it private, and it says of that one only that it is private
//! (#18517). Whoever is paged about it opens it, whether they own anything or not.

use crate::on_call_world::{
    member, policies_json, Kind, OnCallWorld, Severity, TestResult, BOB, PROJECT,
};
use crate::raised_episodes_pg::{episode_of, run_jobs};
use ou_db_pg::metadata::find_table;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What a rule groups into episodes.
pub(crate) const GROUPED: [Kind; 2] = [Kind::Incident, Kind::Alert];

/// The title and the description of every private record here.
const PRIVATE: (&str, &str) = ("The laptop of a director", "Taken in Berlin");
/// Those of every other.
const OPEN: (&str, &str) = ("Disk full", "Full of logs");

/// What the rules here write for an episode, `{{record}}` for "incident" or "alert".
const TEMPLATES: [Option<&str>; 2] = [
    Some("{{monitorName}}: {{recordTitle}} ({{recordCount}})"),
    Some("{{recordDescription}}"),
];

/// What comes to a rule, and the title and the description its episode has then.
struct Case {
    has_templates: bool,
    has_monitor: bool,
    /// The records, by whether each is private: as many as the rule waits for.
    private: &'static [bool],
    title: &'static str,
    description: Option<&'static str>,
}

/// `{record}` is "incident" or "alert".
const CASES: [Case; 5] = [
    Case {
        has_templates: true,
        has_monitor: true,
        private: &[true],
        title: "Checkout API: Private {record} (1)",
        description: Some("Private {record}"),
    },
    Case {
        has_templates: false,
        has_monitor: true,
        private: &[true],
        title: "Checkout API",
        description: None,
    },
    Case {
        has_templates: false,
        has_monitor: false,
        private: &[true],
        title: "All together",
        description: None,
    },
    // The episode is named after the first that waited.
    Case {
        has_templates: true,
        has_monitor: true,
        private: &[false, true, false],
        title: "Checkout API: Disk full (3)",
        description: Some("Full of logs"),
    },
    Case {
        has_templates: true,
        has_monitor: true,
        private: &[true, false, false],
        title: "Checkout API: Private {record} (3)",
        description: Some("Private {record}"),
    },
];

/// A rule that puts everything into one episode once `count` are there, and pages `policies`. Its
/// `templates` for a title and a description have `{{record...}}` for `{{incident...}}` or
/// `{{alert...}}`.
pub(crate) async fn grouping_rule(
    w: &OnCallWorld,
    kind: Kind,
    templates: [Option<&str>; 2],
    count: usize,
    policies: &[Uuid],
) -> TestResult<Uuid> {
    let mut rule = json!({
        "projectId": PROJECT,
        "name": "All together",
        "priority": 1,
        "isEnabled": true,
        "onCallDutyPolicies": policies_json(policies),
    });
    if kind == Kind::Incident {
        rule["showEpisodeOnStatusPage"] = json!(true);
    }
    for (column, template) in ["episodeTitleTemplate", "episodeDescriptionTemplate"]
        .into_iter()
        .zip(templates)
    {
        if let Some(template) = template {
            let of_kind = template.replace("{{record", &format!("{{{{{}", kind.slug()));
            rule[column] = json!(of_kind);
        }
    }
    let table = kind.table();
    if count > 1 {
        rule[format!("enableMinimum{table}Count")] = json!(true);
        rule[format!("minimum{table}Count")] = json!(count);
    }
    w.create_row(&format!("{table}GroupingRule"), rule).await
}

async fn open(
    w: &OnCallWorld,
    kind: Kind,
    is_private: bool,
    monitor: Option<Uuid>,
) -> TestResult<Uuid> {
    let (title, description) = if is_private { PRIVATE } else { OPEN };
    let mut record = json!({
        "projectId": PROJECT,
        "title": title,
        "description": description,
        "isPrivate": is_private,
        kind.severity_column(): kind.severity(Severity::Low),
    });
    if let Some(monitor) = monitor {
        if kind.is_of_alerts() {
            record["monitorId"] = json!(monitor);
        } else {
            record["monitors"] = json!([{ "_id": monitor }]);
        }
    }
    w.create_row(kind.table(), record).await
}

/// The title and the description of the record, as Bob reads it, a member of the project who owns
/// nothing: none when it is not his to open.
async fn opened_by_bob(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<Option<(String, Option<String>)>> {
    let select = ["title", "description"].map(|column| (column.to_string(), json!(true)));
    let found = w
        .service
        .find_by(
            find_table(kind.table()).ok_or("no such table")?,
            Map::from_iter([("_id".to_string(), json!(record))]),
            Some(&Map::from_iter(select)),
            None,
            0,
            1,
            &member(BOB, &["ProjectMember"]),
            false,
        )
        .await?;
    let text = |column: &str| {
        let row = found.rows.first()?;
        row.get(column).and_then(Value::as_str).map(str::to_string)
    };
    Ok(text("title").map(|title| (title, text("description"))))
}

/// All that is written of the episode: its row, its templates among it, and its feed.
async fn written_of(w: &OnCallWorld, episodes: Kind, episode: Uuid) -> TestResult<Vec<String>> {
    let table = episodes.table();
    let (_, episode_column, _) = episodes.state_timeline();
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT to_jsonb(episode)::text FROM "{table}" episode WHERE episode."_id" = $1
           UNION ALL
           SELECT to_jsonb(entry)::text FROM "{table}Feed" entry
           WHERE entry."{episode_column}" = $1"#
    )))
    .bind(episode)
    .fetch_all(&w.pool)
    .await?)
}

/// Whether the episode is private, and whether a status page may show it.
async fn who_may_see(w: &OnCallWorld, episodes: Kind, episode: Uuid) -> TestResult<(bool, bool)> {
    let shown = if episodes.is_of_alerts() {
        "FALSE"
    } else {
        r#""isVisibleOnStatusPage""#
    };
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "isPrivate", {shown} FROM "{}" WHERE "_id" = $1"#,
        episodes.table()
    )))
    .bind(episode)
    .fetch_one(&w.pool)
    .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_is_paged_about_the_episode_of_a_private_record_opens_it_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[BOB], 30)]).await?;
    let monitor = w.monitor().await?;
    for kind in GROUPED {
        let episodes = kind.episode();
        for case in CASES {
            let said = format!("{kind:?}: {}", case.title);
            let of_kind = |text: &str| text.replace("{record}", kind.slug());
            let count = case.private.len();
            let templates = if case.has_templates {
                TEMPLATES
            } else {
                [None, None]
            };
            let rule = grouping_rule(&w, kind, templates, count, &[policy]).await?;
            let monitor = case.has_monitor.then_some(monitor);
            let mut records = Vec::new();
            for is_private in case.private {
                records.push((*is_private, open(&w, kind, *is_private, monitor).await?));
            }
            let (_, last) = *records.last().ok_or("no record")?;
            let episode = episode_of(&w, kind, last).await?;

            // Bob is paged about it, and it is his to open. The private record is not.
            let paged = w.wait_for_people(episodes, episode, 1).await?;
            assert_eq!(paged, ["Bob"], "{said}");
            let texts = (of_kind(case.title), case.description.map(of_kind));
            assert_eq!(
                opened_by_bob(&w, episodes, episode).await?,
                Some(texts),
                "{said}"
            );
            for (is_private, record) in &records {
                let opened = opened_by_bob(&w, kind, *record).await?;
                assert_eq!(opened.is_none(), *is_private, "{said}");
            }
            let is_shown = kind == Kind::Incident;
            assert_eq!(
                who_may_see(&w, episodes, episode).await?,
                (false, is_shown),
                "{said}"
            );

            // One more joins: the title follows their number, and still says nothing of it.
            if case.has_templates {
                let joined = open(&w, kind, false, monitor).await?;
                assert_eq!(episode_of(&w, kind, joined).await?, episode, "{said}");
                let title =
                    of_kind(case.title).replace(&format!("({count})"), &format!("({})", count + 1));
                let (opened, _) = opened_by_bob(&w, episodes, episode)
                    .await?
                    .ok_or("Bob may not open it")?;
                assert_eq!(opened, title, "{said}");
            }
            run_jobs(&w).await?;
            let mut read = written_of(&w, episodes, episode).await?;
            let letters = w.mail.read_by("bob");
            assert!(
                letters
                    .iter()
                    .any(|letter| letter.contains(&of_kind(">Private {record}</a>"))),
                "{said}: {letters:?}"
            );
            read.extend(letters);
            for text in read {
                assert!(
                    !text.contains(PRIVATE.0) && !text.contains(PRIVATE.1),
                    "{said}: {text}"
                );
            }
            w.mail.empty();
            w.delete(&format!("{}GroupingRule", kind.table()), rule)
                .await?;
        }
    }
    Ok(())
}

/// A privacy rule of the project makes the episode private, as it does any other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_privacy_rule_makes_the_episode_of_a_private_record_private_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[BOB], 30)]).await?;
    for kind in GROUPED {
        let episodes = kind.episode();
        let every = json!({ "projectId": PROJECT, "name": "Ours alone", "isEnabled": true });
        w.create_row(&format!("{}PrivacyRule", episodes.table()), every)
            .await?;
        grouping_rule(&w, kind, TEMPLATES, 1, &[policy]).await?;
        let record = open(&w, kind, true, None).await?;
        let episode = episode_of(&w, kind, record).await?;
        // It is on no status page, whatever the grouping rule says.
        let seen = who_may_see(&w, episodes, episode).await?;
        assert_eq!(seen, (true, false), "{kind:?}");
        assert_eq!(
            opened_by_bob(&w, episodes, episode).await?,
            None,
            "{kind:?}"
        );
    }
    Ok(())
}
