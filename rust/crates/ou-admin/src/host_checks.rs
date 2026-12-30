//! What only the server and the cluster see, reported by a scheduled doctor (#14998, the Node
//! release's `HostChecks`, #12820): the check `host-checks`.
//!
//! OneUptime Health checks OneUptime from inside. What only the machine it runs on or the
//! cluster can see - a container that keeps restarting, the server's disk, a pod in
//! CrashLoopBackOff, a migrate Job that failed - the doctors see: `npm run doctor -- --report`
//! on a schedule on Docker Compose (the source `host`), and the Helm chart's doctor CronJob
//! (`diagnose.sh --scheduled`, the source `cluster`). Each posts its run's report to
//! `POST /api/admin/health/host-checks`, which keeps the last of each source in
//! `GlobalConfig.hostChecks`. OneUptime Health reads them here and says:
//!
//! - each kind of finding of the last report, the doctor's own words and fix, under "Seen from
//!   the host" or "Seen from the cluster": the findings of one id are one finding, whichever
//!   containers or pods they are about, at the worst level of them;
//! - each check the doctor could not make (#22232): what was not checked and why, and how to
//!   let it run, in the doctor's own words, on the card's line of its report;
//! - when no report came for twice the schedule, that the reports stopped, worth a look - and
//!   what the last one found, worth a look at most;
//! - nothing a week after the last report came, or a day after one run by hand.
//!
//! A kind the server says itself (one of the catalogue's ids, or a step of the setup checklist)
//! is said once, by the server.

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::health_catalogue::{catalogue, finding, HealthFinding, HealthPlural};
use crate::status_health::InstallationHealthLevel;
use ou_config::setup::InstallKind;

/// The check (`InstallationHealthCheck.HostChecks`).
pub const HOST_CHECKS_CHECK: &str = "host-checks";
/// A kind of the host's last report, said with `-<the doctor's id>` after it.
pub const HOST_CHECK: &str = "host-check";
/// A kind of the cluster's last report, said with `-<the doctor's id>` after it.
pub const CLUSTER_CHECK: &str = "cluster-check";
/// The host's reports stopped.
pub const HOST_CHECKS_OVERDUE: &str = "host-checks-overdue";
/// The cluster's reports stopped.
pub const CLUSTER_CHECKS_OVERDUE: &str = "cluster-checks-overdue";

/// How often a doctor may run, in minutes (`HOST_CHECKS_EVERY_MINUTES`).
const EVERY_MINUTES: [i64; 5] = [5, 10, 15, 30, 60];
/// Reports stopped once none came for this many times the schedule
/// (`HOST_CHECKS_OVERDUE_AFTER_SCHEDULES`).
const OVERDUE_AFTER_SCHEDULES: i64 = 2;
/// A scheduled report is forgotten this long after it came (`HOST_CHECKS_FORGET_AFTER_MS`).
const FORGET_AFTER: Duration = Duration::days(7);
/// A report run by hand is listed this long (`HOST_CHECKS_BY_HAND_SHOWN_FOR_MS`).
const BY_HAND_SHOWN_FOR: Duration = Duration::hours(24);
/// The most findings, and checks that could not run, kept of a report.
const FINDINGS_LIMIT: usize = 50;
const SKIPPED_LIMIT: usize = 20;
/// The longest text kept of what a finding found, of why a check could not run, and of the fix
/// of either (`HOST_CHECK_TEXT_LIMIT`).
const TEXT_LIMIT: usize = 1000;
const COMPONENT_LIMIT: usize = 200;
/// The longest the sentences of one kind are said in (`SENTENCES_LIMIT`).
const SENTENCES_LIMIT: usize = 1800;
/// The sentences of one kind said in its words; the rest are counted (`SENTENCES_SAID`).
const SENTENCES_SAID: usize = 3;
/// The longest doctor's id read (`HOST_CHECK_ID_LIMIT`).
const ID_LIMIT: usize = 80;

/// Whose view a report is (`HostChecksSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostChecksSource {
    /// `npm run doctor -- --report`, on the Docker Compose server.
    Host,
    /// The Helm chart's doctor CronJob, `diagnose.sh --scheduled`, in the cluster.
    Cluster,
}

impl HostChecksSource {
    /// The host's first.
    const ALL: [Self; 2] = [Self::Host, Self::Cluster];

    /// As `GlobalConfig.hostChecks` and the answer name it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Cluster => "cluster",
        }
    }

    /// Its findings' ids begin so (`HOST_CHECK_FINDING_PREFIX`).
    const fn finding_prefix(self) -> &'static str {
        match self {
            Self::Host => HOST_CHECK,
            Self::Cluster => CLUSTER_CHECK,
        }
    }

    /// That its reports stopped (`HOST_CHECKS_OVERDUE_FINDING_ID`).
    const fn overdue_id(self) -> &'static str {
        match self {
            Self::Host => HOST_CHECKS_OVERDUE,
            Self::Cluster => CLUSTER_CHECKS_OVERDUE,
        }
    }
}

/// How much a doctor's finding asks (`HostCheckLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostCheckLevel {
    Fix,
    Warn,
}

/// A finding of a report: the doctor's own, never its details (`HostCheckFinding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCheckFinding {
    /// The doctor's id: `container-restarting`, `pod-not-ready`.
    pub id: String,
    pub level: HostCheckLevel,
    /// What it is about, when findings of one id can be about more than one thing.
    pub component: Option<String>,
    /// What was found, in one English sentence.
    pub title: String,
    /// The fix, in English, when the doctor gave one.
    pub fix: Option<String>,
}

/// A check of the doctor's that could not run (`HostCheckSkipped`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCheckSkipped {
    pub id: String,
    pub component: Option<String>,
    /// What was not checked and why, in one English sentence; none of a report that names the
    /// check alone.
    pub title: Option<String>,
    /// How to let it run, in English, when the doctor said it.
    pub fix: Option<String>,
}

impl HostCheckSkipped {
    /// Its name: what it is about, or its id.
    fn name(&self) -> &str {
        self.component.as_deref().unwrap_or(&self.id)
    }
}

/// The last report of a source, as the server keeps it (`HostChecksReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostChecksReport {
    pub source: HostChecksSource,
    /// When the server took it: what the last report and reports stopping count from.
    pub received_at: DateTime<Utc>,
    /// When the doctor began its run, by its own clock.
    pub checked_at: DateTime<Utc>,
    /// How often the doctor runs; none for a report run by hand.
    pub every_minutes: Option<i64>,
    pub findings: Vec<HostCheckFinding>,
    pub skipped: Vec<HostCheckSkipped>,
}

/// A report OneUptime Health says now, and whether its reports stopped (`HostChecksFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostChecksFact {
    pub report: HostChecksReport,
    pub is_overdue: bool,
}

/// A text as kept (`readText`): one line, no control character, at most `limit` characters;
/// none when empty.
fn read_text(value: Option<&Value>, limit: usize) -> Option<String> {
    let text: String = value?
        .as_str()?
        .chars()
        .map(|c| if c < ' ' || c == '\u{7f}' { ' ' } else { c })
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then(|| text.chars().take(limit).collect())
}

/// A time as kept (`readTime`).
fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value?.as_str()?)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// A doctor's id (`readId`): kebab-case, and short enough to be read whole in a browser.
fn read_id(value: Option<&Value>) -> Option<String> {
    let id = value?.as_str()?;
    let is_kebab = !id.is_empty()
        && id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        });
    (id.len() <= ID_LIMIT && is_kebab).then(|| id.to_string())
}

/// How often a check runs, when it is a schedule a doctor may have (`readEveryMinutes`).
fn read_every_minutes(value: Option<&Value>) -> Option<i64> {
    // A number, as JavaScript reads one: 15 and 15.0 are one schedule.
    let minutes = value?.as_f64()?;
    EVERY_MINUTES
        .into_iter()
        .find(|every| (*every as f64 - minutes).abs() < f64::EPSILON)
}

/// A list read strictly (`readList`): the entries that read, at most `limit` of them.
fn read_list<T>(value: Option<&Value>, read: impl Fn(&Value) -> Option<T>, limit: usize) -> Vec<T> {
    value
        .and_then(Value::as_array)
        .map(|entries| entries.iter().filter_map(read).take(limit).collect())
        .unwrap_or_default()
}

/// A finding, read strictly (`readFinding`): one to fix or worth a look, with its id and what
/// it found.
fn read_finding(value: &Value) -> Option<HostCheckFinding> {
    let entry = value.as_object()?;
    let level = match entry.get("level")?.as_str()? {
        "fix" => HostCheckLevel::Fix,
        "warn" => HostCheckLevel::Warn,
        _ => return None,
    };
    Some(HostCheckFinding {
        id: read_id(entry.get("id"))?,
        level,
        component: read_text(entry.get("component"), COMPONENT_LIMIT),
        title: read_text(entry.get("title"), TEXT_LIMIT)?,
        fix: read_text(entry.get("fix"), TEXT_LIMIT),
    })
}

/// A check that could not run, read strictly (`readSkipped`).
fn read_skipped(value: &Value) -> Option<HostCheckSkipped> {
    let entry = value.as_object()?;
    Some(HostCheckSkipped {
        id: read_id(entry.get("id"))?,
        component: read_text(entry.get("component"), COMPONENT_LIMIT),
        title: read_text(entry.get("title"), TEXT_LIMIT),
        fix: read_text(entry.get("fix"), TEXT_LIMIT),
    })
}

/// A kept report, read strictly (`readReport`): anything else is none.
fn read_report(value: &Value) -> Option<HostChecksReport> {
    let entry = value.as_object()?;
    let source = match entry.get("source")?.as_str()? {
        "host" => HostChecksSource::Host,
        "cluster" => HostChecksSource::Cluster,
        _ => return None,
    };
    Some(HostChecksReport {
        source,
        received_at: read_time(entry.get("receivedAt"))?,
        checked_at: read_time(entry.get("checkedAt"))?,
        every_minutes: read_every_minutes(entry.get("everyMinutes")),
        findings: read_list(entry.get("findings"), read_finding, FINDINGS_LIMIT),
        skipped: read_list(entry.get("skipped"), read_skipped, SKIPPED_LIMIT),
    })
}

/// What `GlobalConfig.hostChecks` holds, read strictly (`readState`): each source's report, the
/// host's first, or none.
pub fn read_state(value: Option<&Value>) -> Vec<HostChecksReport> {
    let Some(state) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    HostChecksSource::ALL
        .into_iter()
        .filter_map(|source| {
            state
                .get(source.name())
                .and_then(read_report)
                .filter(|report| report.source == source)
        })
        .collect()
}

/// The reports the doctors posted, as `POST /api/admin/health/host-checks` keeps them
/// (`HostChecksStore.readState`).
pub async fn read_host_checks(pool: &PgPool) -> Result<Vec<HostChecksReport>, String> {
    let kept: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "hostChecks" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
    )
    .fetch_optional(pool)
    .await
    .map_err(|err| err.to_string())?;
    Ok(read_state(kept.flatten().as_ref()))
}

/// The reports OneUptime Health says at `now` (`getFacts`), the host's first: each with whether
/// its reports stopped - none came for twice its schedule - and none a week after it came, or
/// a day after one run by hand. A report taken later than now, by a clock that moved back, is
/// as if just in.
pub fn host_checks_facts(reports: &[HostChecksReport], now: DateTime<Utc>) -> Vec<HostChecksFact> {
    reports
        .iter()
        .filter_map(|report| {
            let age = (now - report.received_at).max(Duration::zero());
            match report.every_minutes {
                None => (age <= BY_HAND_SHOWN_FOR).then(|| HostChecksFact {
                    report: report.clone(),
                    is_overdue: false,
                }),
                Some(_) if age > FORGET_AFTER => None,
                Some(every) => Some(HostChecksFact {
                    report: report.clone(),
                    is_overdue: age > Duration::minutes(OVERDUE_AFTER_SCHEDULES * every),
                }),
            }
        })
        .collect()
}

/// How a sentence ends (`SENTENCE_END`).
fn as_sentence(text: &str) -> String {
    if text.ends_with(['.', '!', '?', ':']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}

/// What a kind's findings say, in one text (`sentencesOf`): each one's sentence - after what it
/// is about, when the sentence does not name it - the first few, and how many more.
pub fn sentences_of(findings: &[&HostCheckFinding]) -> String {
    let mut sentences: Vec<String> = Vec::new();
    for found in findings {
        let sentence = as_sentence(&match &found.component {
            Some(component) if !found.title.contains(component.as_str()) => {
                format!("{component}: {}", found.title)
            }
            _ => found.title.clone(),
        });
        if !sentences.contains(&sentence) {
            sentences.push(sentence);
        }
    }
    let said = sentences
        .iter()
        .take(SENTENCES_SAID)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let text = match sentences.len().saturating_sub(SENTENCES_SAID) {
        0 => said,
        more => format!("{said} And {more} more."),
    };
    if text.chars().count() > SENTENCES_LIMIT {
        let cut: String = text.chars().take(SENTENCES_LIMIT - 3).collect();
        format!("{cut}...")
    } else {
        text
    }
}

/// How often a check runs, in the words of a count (`getEvery`): 15 minutes, or 1 hour.
fn every(every_minutes: i64) -> HealthPlural {
    let catalogue = catalogue();
    let minutes = u64::try_from(every_minutes).unwrap_or(0);
    if minutes % 60 == 0 {
        catalogue.plural("hostChecksEveryHour", minutes / 60)
    } else {
        catalogue.plural("hostChecksEveryMinute", minutes)
    }
}

/// Whether a doctor's finding is one the server says itself: one of the catalogue's ids, or a
/// step of the setup checklist (`isServerFinding`).
fn is_server_finding(id: &str) -> bool {
    catalogue().finding(id).is_some() || id.starts_with("setup-")
}

/// What OneUptime Health lists of the reports (`hostCheckFindings`, `getFindings`): a finding of
/// each kind of each report - every finding of that id - at the worst level of them, with the
/// fix of the worst, in the doctor's own words. While the reports stopped, that they did, and
/// each kind worth a look at most. A kind the server says itself is left out.
pub fn host_check_findings(
    facts: &[HostChecksFact],
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let mut findings = Vec::new();
    for fact in facts {
        let report = &fact.report;
        let source = report.source;
        if let (true, Some(every_minutes)) = (fact.is_overdue, report.every_minutes) {
            findings.push(
                finding(
                    source.overdue_id(),
                    InstallationHealthLevel::Warn,
                    install_kind,
                )
                .plural("every", every(every_minutes))
                .time("time", report.received_at)
                .build(),
            );
        }
        // Each kind once, in the order the report first names it.
        let mut kinds: Vec<(&str, Vec<&HostCheckFinding>)> = Vec::new();
        for found in report
            .findings
            .iter()
            .filter(|found| !is_server_finding(&found.id))
        {
            match kinds.iter_mut().find(|(id, _)| *id == found.id) {
                Some((_, of_kind)) => of_kind.push(found),
                None => kinds.push((found.id.as_str(), vec![found])),
            }
        }
        for (id, of_kind) in kinds {
            let worst_first: Vec<&HostCheckFinding> = of_kind
                .iter()
                .filter(|found| found.level == HostCheckLevel::Fix)
                .chain(
                    of_kind
                        .iter()
                        .filter(|found| found.level != HostCheckLevel::Fix),
                )
                .copied()
                .collect();
            let Some(worst) = worst_first.first() else {
                continue;
            };
            let level = if !fact.is_overdue && worst.level == HostCheckLevel::Fix {
                InstallationHealthLevel::Fix
            } else {
                InstallationHealthLevel::Warn
            };
            let mut said = finding(source.finding_prefix(), level, install_kind)
                .value("findings", sentences_of(&worst_first));
            if let Some(fix) = &worst.fix {
                said = said.fix(fix);
            }
            let mut said = said.build();
            said.id = format!("{}-{id}", source.finding_prefix());
            findings.push(said);
        }
    }
    findings
}

/// The card's line of each report OneUptime Health says (`getLines`): the answer's `hostChecks`.
///
/// `skippedChecks` are the checks the doctor could not make, each with what the report says of
/// it. `skipped` names them alone: what a page of a release before 19.1 reads, so one still open
/// after the upgrade never says that nothing is to look at.
pub fn host_checks_lines(facts: &[HostChecksFact]) -> Value {
    Value::Array(
        facts
            .iter()
            .map(|fact| {
                let report = &fact.report;
                json!({
                    "source": report.source.name(),
                    "receivedAt": report.received_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    "everyMinutes": report.every_minutes,
                    "isOverdue": fact.is_overdue,
                    "skipped": report
                        .skipped
                        .iter()
                        .map(HostCheckSkipped::name)
                        .collect::<Vec<_>>(),
                    "skippedChecks": report
                        .skipped
                        .iter()
                        .map(|check| {
                            json!({
                                "name": check.name(),
                                "title": check.title.as_deref().map(as_sentence),
                                "fix": check.fix,
                            })
                        })
                        .collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

/// Whether a finding of OneUptime Health is a kind the scheduled doctor reported
/// (`isReportedCheckId`): the doctors that ask the server how it is check the host and the
/// cluster themselves, so their answer leaves these out (`withoutReportedChecks`).
pub fn is_reported_check_id(id: &str) -> bool {
    HostChecksSource::ALL.into_iter().any(|source| {
        id.strip_prefix(source.finding_prefix())
            .is_some_and(|rest| rest.starts_with('-'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, hour, minute, 0)
            .single()
            .unwrap_or_default()
    }

    fn report(source: &str, received_at: DateTime<Utc>, every: Value, findings: Value) -> Value {
        json!({
            "source": source,
            "receivedAt": received_at.to_rfc3339(),
            "checkedAt": (received_at - Duration::seconds(20)).to_rfc3339(),
            "everyMinutes": every,
            "findings": findings,
            "skipped": [
                { "id": "disk-space", "component": null, "title": "df could not run", "fix": "Install df." },
                { "id": "certificate", "component": "oneuptime.example.com", "title": "No HOST to ask.", "fix": null },
                { "id": "Not An Id", "title": "Left out." },
            ],
        })
    }

    #[test]
    fn a_kept_report_is_read_strictly() {
        let state = json!({
            "host": report("host", at(11, 50), json!(15), json!([
                { "id": "container-restarting", "level": "fix", "component": "app", "title": "Restarted 4 times\nin an hour", "fix": "Read its logs." },
                { "id": "container-restarting", "level": "info", "title": "Not kept: info." },
                { "id": "Bad Id", "level": "fix", "title": "Not kept: its id." },
                { "id": "disk-low", "level": "warn", "title": "   " },
            ])),
            // A report kept under the other source's name is none.
            "cluster": report("host", at(11, 50), json!(15), json!([])),
            "npm-run-doctor": report("host", at(11, 50), json!(15), json!([])),
        });
        let reports = read_state(Some(&state));
        assert_eq!(reports.len(), 1);
        let host = &reports[0];
        assert_eq!(host.source, HostChecksSource::Host);
        assert_eq!(host.every_minutes, Some(15));
        assert_eq!(
            host.findings,
            [HostCheckFinding {
                id: "container-restarting".to_string(),
                level: HostCheckLevel::Fix,
                component: Some("app".to_string()),
                title: "Restarted 4 times in an hour".to_string(),
                fix: Some("Read its logs.".to_string()),
            }]
        );
        assert_eq!(
            host.skipped,
            [
                HostCheckSkipped {
                    id: "disk-space".to_string(),
                    component: None,
                    title: Some("df could not run".to_string()),
                    fix: Some("Install df.".to_string()),
                },
                HostCheckSkipped {
                    id: "certificate".to_string(),
                    component: Some("oneuptime.example.com".to_string()),
                    title: Some("No HOST to ask.".to_string()),
                    fix: None,
                },
            ]
        );
        // A schedule no doctor may have is none: a report run by hand.
        let odd = json!({ "host": report("host", at(11, 50), json!(7), json!([])) });
        assert_eq!(read_state(Some(&odd))[0].every_minutes, None);
        assert!(read_state(Some(&json!("not an object"))).is_empty());
        assert!(read_state(None).is_empty());
    }

    #[test]
    fn reports_stop_after_twice_their_schedule_and_are_forgotten_after_a_week() {
        let state = json!({
            "host": report("host", at(11, 0), json!(15), json!([])),
            "cluster": report("cluster", at(11, 50), json!(30), json!([])),
        });
        let reports = read_state(Some(&state));
        let facts = host_checks_facts(&reports, at(12, 0));
        assert_eq!(
            facts
                .iter()
                .map(|fact| (fact.report.source, fact.is_overdue))
                .collect::<Vec<_>>(),
            [
                (HostChecksSource::Host, true),
                (HostChecksSource::Cluster, false)
            ]
        );
        // Exactly twice the schedule is not yet stopped.
        let facts = host_checks_facts(&reports, at(11, 30));
        assert!(!facts[0].is_overdue);
        // A week on, a scheduled report is gone; one run by hand a day on.
        assert!(host_checks_facts(&reports, at(11, 0) + Duration::days(8))
            .iter()
            .all(|fact| fact.report.source != HostChecksSource::Host));
        let by_hand = read_state(Some(&json!({
            "host": report("host", at(11, 0), Value::Null, json!([])),
        })));
        assert_eq!(
            host_checks_facts(&by_hand, at(11, 0) + Duration::hours(23)).len(),
            1
        );
        assert!(host_checks_facts(&by_hand, at(11, 0) + Duration::hours(25)).is_empty());
        assert!(!host_checks_facts(&by_hand, at(11, 0) + Duration::hours(23))[0].is_overdue);
        // A report taken later than now, by a clock that moved back, is as if just in.
        assert!(!host_checks_facts(&reports, at(10, 0))[0].is_overdue);
    }

    #[test]
    fn each_kind_is_one_finding_at_its_worst_in_the_doctors_words() {
        let state = json!({
            "host": report("host", at(11, 50), json!(15), json!([
                { "id": "container-restarting", "level": "warn", "component": "worker", "title": "worker restarted twice" },
                { "id": "container-restarting", "level": "fix", "component": "app", "title": "Restarted 4 times in an hour", "fix": "Read the app's logs." },
                { "id": "container-restarting", "level": "warn", "component": "probe", "title": "Restarted once" },
                { "id": "container-restarting", "level": "warn", "component": "ingress", "title": "Restarted once" },
                // The server says this one itself.
                { "id": "postgres", "level": "fix", "title": "PostgreSQL is down" },
                { "id": "setup-email", "level": "fix", "title": "No email server" },
                { "id": "disk-low", "level": "warn", "title": "The disk is 91% full" },
            ])),
        });
        let facts = host_checks_facts(&read_state(Some(&state)), at(12, 0));
        let found = host_check_findings(&facts, InstallKind::DockerCompose);
        assert_eq!(
            found
                .iter()
                .map(|found| (found.id.as_str(), found.level))
                .collect::<Vec<_>>(),
            [
                (
                    "host-check-container-restarting",
                    InstallationHealthLevel::Fix
                ),
                ("host-check-disk-low", InstallationHealthLevel::Warn),
            ]
        );
        assert_eq!(found[0].title, "Seen from the host");
        assert_eq!(
            found[0].sentence,
            "On the server, npm run doctor found: app: Restarted 4 times in an hour. worker restarted twice. probe: Restarted once. And 1 more."
        );
        assert_eq!(
            found[0].fix_sentence.as_deref(),
            Some("Read the app's logs.")
        );
        // No fix of its own: the catalogue's.
        assert_eq!(
            found[1].fix_sentence.as_deref(),
            Some("Run npm run doctor on the server: it says what to do about each finding.")
        );
        assert!(is_reported_check_id(&found[0].id));
        assert!(!is_reported_check_id(HOST_CHECKS_OVERDUE));
    }

    #[test]
    fn reports_that_stopped_are_said_and_what_they_found_is_worth_a_look_at_most() {
        let state = json!({
            "cluster": report("cluster", at(9, 0), json!(60), json!([
                { "id": "pod-crash-looping", "level": "fix", "component": "oneuptime-app-0", "title": "CrashLoopBackOff" },
            ])),
        });
        let facts = host_checks_facts(&read_state(Some(&state)), at(12, 0));
        let found = host_check_findings(&facts, InstallKind::Kubernetes);
        assert_eq!(
            found
                .iter()
                .map(|found| (found.id.as_str(), found.level))
                .collect::<Vec<_>>(),
            [
                (CLUSTER_CHECKS_OVERDUE, InstallationHealthLevel::Warn),
                (
                    "cluster-check-pod-crash-looping",
                    InstallationHealthLevel::Warn
                ),
            ]
        );
        assert_eq!(
            found[0].sentence,
            "The Helm chart's doctor CronJob runs every 1 hour, but has not reported since 2026-12-17 09:00 UTC, so what only the cluster sees is not checked: OneUptime's pods, its Jobs and its volumes."
        );
        assert_eq!(
            found[1].sentence,
            "In the cluster, diagnose.sh found: oneuptime-app-0: CrashLoopBackOff."
        );
        assert_eq!(
            host_checks_lines(&facts),
            json!([{
                "source": "cluster",
                "receivedAt": "2026-12-17T09:00:00.000Z",
                "everyMinutes": 60,
                "isOverdue": true,
                "skipped": ["disk-space", "oneuptime.example.com"],
                "skippedChecks": [
                    { "name": "disk-space", "title": "df could not run.", "fix": "Install df." },
                    { "name": "oneuptime.example.com", "title": "No HOST to ask.", "fix": null },
                ],
            }])
        );
    }

    /// #22232: the page says what was not checked and why, and how to let it run. A report that
    /// gives less - one kept before the upgrade, without the fix, or one of a doctor that names
    /// the check alone - is said as far as it goes, and never left out: the check did not run.
    #[test]
    fn a_check_the_doctor_left_out_is_said_as_far_as_its_report_goes() {
        let refused = "Kubernetes does not let the doctor list events in namespace oneuptime, so these were not checked: the namespace's recent warning events";
        let state = json!({
            "cluster": {
                "source": "cluster",
                "receivedAt": at(11, 50).to_rfc3339(),
                "checkedAt": at(11, 50).to_rfc3339(),
                "everyMinutes": 15,
                "findings": [],
                "skipped": [
                    { "id": "access-events-refused", "component": "access", "title": refused, "fix": "Run helm upgrade:\nit puts its Role back." },
                    { "id": "volumes-unchecked", "component": "storage", "title": "Could not list the PersistentVolumeClaims (timed out)." },
                    { "id": "images-unchecked", "component": "images", "title": "  ", "fix": "" },
                    { "id": "autoscaling-unchecked" },
                    { "component": "no id", "title": "Not kept: which check it was is not said." },
                    { "id": "too-long", "title": "x".repeat(TEXT_LIMIT + 1), "fix": "y".repeat(TEXT_LIMIT + 1) },
                ],
            },
        });
        let lines = host_checks_lines(&host_checks_facts(&read_state(Some(&state)), at(12, 0)));
        assert_eq!(
            lines[0]["skippedChecks"].as_array().map(|checks| &checks[..4]),
            Some(
                [
                    json!({ "name": "access", "title": format!("{refused}."), "fix": "Run helm upgrade: it puts its Role back." }),
                    json!({ "name": "storage", "title": "Could not list the PersistentVolumeClaims (timed out).", "fix": null }),
                    json!({ "name": "images", "title": null, "fix": null }),
                    json!({ "name": "autoscaling-unchecked", "title": null, "fix": null }),
                ]
                .as_slice()
            )
        );
        // No text is longer than what is kept of one, but for the end a sentence gets.
        assert_eq!(
            lines[0]["skippedChecks"][4],
            json!({
                "name": "too-long",
                "title": format!("{}.", "x".repeat(TEXT_LIMIT)),
                "fix": "y".repeat(TEXT_LIMIT),
            })
        );
        // What a page of a release before 19.1 reads: every one of them, by name.
        assert_eq!(
            lines[0]["skipped"],
            json!([
                "access",
                "storage",
                "images",
                "autoscaling-unchecked",
                "too-long"
            ])
        );
    }

    /// At most so many are kept of a report, whatever it holds.
    #[test]
    fn a_report_keeps_so_many_checks_left_out_and_no_more() {
        let mut held = report("host", at(11, 50), json!(15), json!([]));
        held["skipped"] = (0..SKIPPED_LIMIT + 5)
            .map(|index| json!({ "id": format!("check-{index}"), "title": "Not run." }))
            .collect();
        let reports = read_state(Some(&json!({ "host": held })));
        assert_eq!(reports[0].skipped.len(), SKIPPED_LIMIT);
        assert_eq!(reports[0].skipped[SKIPPED_LIMIT - 1].id, "check-19");
    }

    #[test]
    fn many_sentences_are_cut_to_what_a_browser_reads() {
        let long = HostCheckFinding {
            id: "x".to_string(),
            level: HostCheckLevel::Warn,
            component: None,
            title: "y".repeat(1000),
            fix: None,
        };
        let other = HostCheckFinding {
            title: "z".repeat(1000),
            ..long.clone()
        };
        let text = sentences_of(&[&long, &other]);
        assert_eq!(text.chars().count(), SENTENCES_LIMIT);
        assert!(text.ends_with("..."));
        // A sentence that names what it is about is said as it is, and once.
        let named = HostCheckFinding {
            component: Some("app".to_string()),
            title: "The app restarted!".to_string(),
            ..long
        };
        assert_eq!(sentences_of(&[&named, &named]), "The app restarted!");
    }
}
