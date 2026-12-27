//! OneUptime Health's catalogue, as the Admin Dashboard reads it (#14399).
//!
//! The Admin Dashboard keeps a finding of OneUptime Health only with its
//! `title` and `words`, and translates both by the English text they are
//! (`InstallationHealthUtil.parseAnswer`): a finding worded any other way is
//! shown untranslated, or left out. So this server words each finding, each
//! check that could not run and each fix it runs from the catalogue's own
//! words - `health_catalogue.json`, written from
//! `Common/Types/InstallationHealth` and held to it by
//! `Common/Tests/Types/InstallationHealth/RustHealthCatalogue.test.ts` - and
//! fills them as `InstallationHealthUtil.finding` does: `sentence` and
//! `fixSentence` in English for a terminal (`npm run doctor`), `values`,
//! `plurals` and `times` for the page to fill them in its reader's language.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;
use ou_log_redaction::scrub_secrets_from_message;
use serde::{Deserialize, Serialize, Serializer};

use crate::instance_capacity::QueueJobsRunBy;
use crate::status_health::InstallationHealthLevel;

const CATALOGUE_JSON: &str = include_str!("health_catalogue.json");

/// A finding's words in the catalogue (`INSTALLATION_HEALTH_WORDS`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogueEntry {
    /// What it is about, as the page heads it.
    pub title: String,
    /// What is wrong, with `{{placeholders}}`.
    pub words: String,
    /// What to do, on any install.
    pub fix: String,
    /// What to do, in the words of one install kind.
    #[serde(default)]
    pub fix_on: BTreeMap<String, String>,
    /// Where the guide is.
    pub guide: String,
    /// Where the guide is, for one install kind.
    #[serde(default)]
    pub guide_on: BTreeMap<String, String>,
}

/// A check, by its id and its title (`INSTALLATION_HEALTH_CHECK_TITLES`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct CatalogueCheck {
    /// Its `InstallationHealthCheck`.
    pub check: String,
    /// Its title.
    pub title: String,
}

/// A count's words: one, and more than one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct PluralWords {
    /// For one: `"{{count}} scheduled job"`.
    pub one: String,
    /// For any other count: `"{{count}} scheduled jobs"`.
    pub other: String,
}

/// A fix's button and what it asks first (`INSTALLATION_HEALTH_ACTION_WORDS`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ActionWords {
    /// The button.
    pub label: String,
    /// What it asks before it runs.
    pub confirm: String,
}

/// What gives the background jobs more room, and the names that go in its
/// slots (`QueueJobsSetting`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct QueueJobsSetting {
    /// The sentence.
    pub template: String,
    /// The settings it names, by slot.
    pub slots: BTreeMap<String, String>,
}

/// The limits OneUptime Health judges by.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogueLimits {
    /// More jobs than this waiting in a queue is a backlog (`QUEUE_BACKLOG_LIMIT`).
    pub queue_backlog: u64,
    /// Less free room than this on a ClickHouse disk is worth a look.
    pub clickhouse_disk_warn_free_percent: f64,
    /// Less free room than this on a ClickHouse disk is something to fix.
    pub clickhouse_disk_fix_free_percent: f64,
    /// Failures in the last 15 minutes that make a queue failing.
    pub queue_job_failures_failing_count: u64,
    /// How far back "the last 15 minutes" reaches, in milliseconds.
    pub queue_job_failures_recent_ms: u64,
    /// A stopped global probe no monitor uses is left behind after this long.
    pub global_probe_left_behind_after_ms: u64,
    /// HOST's failed orders in a row that make its renewal failing
    /// (`TLS_CERT_REPEATED_FAILURE_FIX_COUNT`).
    pub tls_cert_repeated_failure_fix_count: u64,
    /// How much of an order's reason a TLS finding shows (`TLS_REASON_LENGTH`).
    pub tls_reason_length: usize,
    /// How long before the certificate people get at HOST expires OneUptime
    /// Health says so (`SERVED_CERTIFICATE_WARNING_DAYS`).
    pub served_certificate_warning_days: i64,
    /// From how many months before its end of life a datastore's version is
    /// worth moving off (`END_OF_LIFE_WARNING_MONTHS`).
    pub end_of_life_warning_months: u32,
}

/// When one version of a datastore stops getting fixes (`DatastoreEndOfLife`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct DatastoreEndOfLife {
    /// The version, as it compares: `"15"`.
    pub version: String,
    /// The day its project stops fixing it, as an ISO date: `"2027-11-11"`.
    pub date: String,
}

/// The versions of one datastore OneUptime runs on (`DatastoreSupport`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatastoreSupport {
    /// `PostgreSQL`, `ClickHouse` or `Valkey`.
    pub datastore: String,
    /// How many of a version's numbers compare: 1 for `"15"`, 2 for `"26.7"`.
    pub precision: usize,
    /// The oldest version OneUptime runs on.
    pub minimum: String,
    /// The newest version OneUptime is tested on.
    pub newest_tested: String,
    /// What a new install runs, and what to move to.
    pub recommended: String,
    /// When each version stops getting fixes, where its project says.
    pub end_of_life: Vec<DatastoreEndOfLife>,
}

/// What OneUptime Health says of the certificate people get at HOST, for
/// one state of it (`INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ServedCertificateWords {
    /// How much it asks.
    pub level: InstallationHealthLevel,
    /// What people get, with `{{placeholders}}`.
    pub words: String,
    /// What to do.
    pub fix: String,
}

/// The same, where the ingress serves your own certificate for HOST
/// (`INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS`): its words where they
/// differ, and its fix, in the words of an install kind where it has them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServedOwnCertificateWords {
    /// What people get, where it is not said as of any certificate.
    #[serde(default)]
    pub words: Option<String>,
    /// What to do.
    pub fix: String,
    /// What to do, in the words of one install kind.
    #[serde(default)]
    pub fix_on: BTreeMap<String, String>,
}

impl ServedOwnCertificateWords {
    /// Its fix in the words of `install_kind` (`getInstallKindWords`).
    pub fn fix_of(&self, install_kind: InstallKind) -> String {
        own_words(&self.fix_on, install_kind).unwrap_or_else(|| self.fix.clone())
    }
}

/// The whole catalogue.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalogue {
    /// Every finding's words, by its `InstallationHealthFindingId`.
    pub findings: BTreeMap<String, CatalogueEntry>,
    /// Every check, in the catalogue's order.
    pub checks: Vec<CatalogueCheck>,
    /// Why a check could not run, by `InstallationHealthUncheckedReason`.
    pub unchecked_words: BTreeMap<String, String>,
    /// What to do about a check that could not run.
    pub unchecked_fix: BTreeMap<String, String>,
    /// What to do about a ClickHouse disk short of room, by install kind
    /// (`INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX`).
    pub clickhouse_disk_fix: BTreeMap<String, String>,
    /// What a fix that ran says, by its name.
    pub action_done_words: BTreeMap<String, String>,
    /// Each fix's button, by its kind.
    pub action_words: BTreeMap<String, ActionWords>,
    /// What Instance Logs says of a fix that ran.
    pub action_audit_words: BTreeMap<String, String>,
    /// The pages of OneUptime Health a finding links to.
    pub admin_paths: BTreeMap<String, String>,
    /// The page a check that could not run links to, by check, where one has it
    /// (`INSTALLATION_HEALTH_CHECK_ADMIN_PATHS`).
    pub check_admin_paths: BTreeMap<String, String>,
    /// The guides a finding links to.
    pub guides: BTreeMap<String, String>,
    /// The words a finding chooses between, by `"<group>.<case>"`.
    pub words: BTreeMap<String, String>,
    /// Sentences of their own.
    pub sentences: BTreeMap<String, String>,
    /// HOST's TLS fix by what its last order failed on, by
    /// `CertificateOrderFailureCause` (`INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE`).
    pub tls_fix_by_cause: BTreeMap<String, String>,
    /// What the certificate people get at HOST is said as, by its
    /// `ServedCertificateState`; a valid one has none.
    pub served_certificate: BTreeMap<String, ServedCertificateWords>,
    /// The same where it is your own certificate, by its state.
    pub served_own_certificate: BTreeMap<String, ServedOwnCertificateWords>,
    /// Fixes each install has its own words for, by what they fix: `both`, on
    /// any install, and each install kind's own (`getInstallKindWords`).
    pub install_words: BTreeMap<String, BTreeMap<String, String>>,
    /// What gives the background jobs more room, by install kind and by who
    /// runs them (`QUEUE_JOBS_SETTINGS`).
    pub queue_jobs_settings: BTreeMap<String, BTreeMap<String, QueueJobsSetting>>,
    /// Counts' words.
    pub plurals: BTreeMap<String, PluralWords>,
    /// The presets' titles (`PRESET_TITLES`).
    pub preset_titles: BTreeMap<String, String>,
    /// The datastore versions OneUptime runs on (`SUPPORTED_DATASTORE_VERSIONS`).
    pub datastore_versions: Vec<DatastoreSupport>,
    /// OneUptime's ClickHouse tables by what they hold: `LogItemV3` is `Log`
    /// (`getClickhouseTableTitle`).
    #[serde(default)]
    pub clickhouse_table_titles: BTreeMap<String, String>,
    /// The limits.
    pub limits: CatalogueLimits,
}

impl Catalogue {
    /// The words of finding `id`, or of the finding it is one of
    /// (`global-probe-disconnected-<probe>`), as `getCatalogueId` reads it.
    pub fn finding(&self, id: &str) -> Option<&CatalogueEntry> {
        self.findings.get(catalogue_id(self, id)?)
    }

    /// A check's title, or its id when the catalogue has none.
    pub fn check_title<'a>(&'a self, check: &'a str) -> &'a str {
        self.checks
            .iter()
            .find(|entry| entry.check == check)
            .map_or(check, |entry| entry.title.as_str())
    }

    /// One of the word maps' entries, or nothing.
    fn text<'a>(map: &'a BTreeMap<String, String>, key: &str) -> &'a str {
        map.get(key).map_or("", String::as_str)
    }

    /// Words a finding chooses between: `"noQueueWorkers.paging"`.
    pub fn word(&self, key: &str) -> &str {
        Self::text(&self.words, key)
    }

    /// A sentence of its own: `"selfHeartbeatRefused"`.
    pub fn sentence(&self, key: &str) -> &str {
        Self::text(&self.sentences, key)
    }

    /// A page of OneUptime Health: `"clickhouse"`.
    pub fn admin_path(&self, key: &str) -> &str {
        Self::text(&self.admin_paths, key)
    }

    /// A guide: `"queueWorkers"`.
    pub fn guide(&self, key: &str) -> &str {
        Self::text(&self.guides, key)
    }

    /// What a fix that ran says: `"pruningOn"`.
    pub fn action_done(&self, key: &str) -> &str {
        Self::text(&self.action_done_words, key)
    }

    /// What Instance Logs says of a fix that ran: `"pruningOn"`.
    pub fn action_audit(&self, key: &str) -> &str {
        Self::text(&self.action_audit_words, key)
    }

    /// Why a check could not run: `"failed"`.
    pub fn unchecked_words_of(&self, reason: &str) -> &str {
        Self::text(&self.unchecked_words, reason)
    }

    /// A count's words: `"scheduledJobs"`.
    pub fn plural(&self, key: &str, count: u64) -> HealthPlural {
        self.counted(key, PluralCount::whole(count))
    }

    /// A count to a tenth, with its words: `"postgresDeadRows"`,
    /// `"5.2 million dead rows"`.
    pub fn plural_to_a_tenth(&self, key: &str, count: f64) -> HealthPlural {
        self.counted(key, PluralCount::to_a_tenth(count))
    }

    fn counted(&self, key: &str, count: PluralCount) -> HealthPlural {
        let words = self.plurals.get(key).cloned().unwrap_or_default();
        HealthPlural {
            count,
            one: words.one,
            other: words.other,
        }
    }

    /// The fix `key` in the words of `install_kind` (`"postgresDiskExternal"`),
    /// or the ones any install reads (`getInstallKindWords`).
    pub fn install_words(&self, key: &str, install_kind: InstallKind) -> String {
        self.install_words
            .get(key)
            .map_or_else(String::new, |by_kind| {
                own_words(by_kind, install_kind)
                    .or_else(|| by_kind.get("both").cloned())
                    .unwrap_or_default()
            })
    }

    /// What gives the background jobs that `run_by` runs more room, where an
    /// `install_kind` has a setting for it (`getQueueJobsSetting`).
    pub fn queue_jobs_setting(
        &self,
        install_kind: InstallKind,
        run_by: QueueJobsRunBy,
    ) -> Option<&QueueJobsSetting> {
        self.queue_jobs_settings
            .get(install_kind_name(install_kind))?
            .get(run_by.as_str())
    }

    /// A preset's title (`PRESET_TITLES`).
    pub fn preset_title(&self, preset: &str) -> Option<&str> {
        self.preset_titles.get(preset).map(String::as_str)
    }

    /// The fix of finding `id` in the words of `install_kind`
    /// (`InstallationHealthUtil.getFix`).
    pub fn fix_of(&self, id: &str, install_kind: InstallKind) -> String {
        self.finding(id).map_or_else(String::new, |entry| {
            own_words(&entry.fix_on, install_kind).unwrap_or_else(|| entry.fix.clone())
        })
    }

    /// What to do about a ClickHouse disk short of room on `install_kind`
    /// (`InstallationHealthUtil.clickhouseDiskFix`): the catalogue's fix when
    /// the install kind is not known.
    pub fn clickhouse_disk_fix_of(&self, install_kind: InstallKind) -> String {
        own_words(&self.clickhouse_disk_fix, install_kind)
            .unwrap_or_else(|| self.fix_of("clickhouse-disk", InstallKind::Unknown))
    }

    /// The guide of finding `id` for `install_kind` (`InstallationHealthUtil.getGuide`).
    pub fn guide_of(&self, id: &str, install_kind: InstallKind) -> Option<String> {
        self.finding(id).map(|entry| {
            own_words(&entry.guide_on, install_kind).unwrap_or_else(|| entry.guide.clone())
        })
    }
}

/// The catalogue this server was built with.
pub fn catalogue() -> &'static Catalogue {
    static CATALOGUE: OnceLock<Catalogue> = OnceLock::new();
    CATALOGUE.get_or_init(|| {
        serde_json::from_str(CATALOGUE_JSON).unwrap_or_else(|err| {
            tracing::error!(error = %err, "OneUptime Health's catalogue did not read: its findings are said without their words.");
            Catalogue::default()
        })
    })
}

/// How an install kind is named in `fixOn` and `guideOn` (`ServerInstallKind`).
pub fn install_kind_name(install_kind: InstallKind) -> &'static str {
    match install_kind {
        InstallKind::Kubernetes => "kubernetes",
        InstallKind::DockerCompose => "docker-compose",
        InstallKind::DockerComposeQuickstart => "docker-compose-quickstart",
        InstallKind::Unknown => "unknown",
    }
}

/// An install's own words, unless the install is unknown (`getInstallKindWords`).
fn own_words(by_kind: &BTreeMap<String, String>, install_kind: InstallKind) -> Option<String> {
    if install_kind == InstallKind::Unknown {
        return None;
    }
    by_kind
        .get(install_kind_name(install_kind))
        .filter(|words| !words.is_empty())
        .cloned()
}

/// The kind of finding a key is (`getInstallationHealthFindingKind`): the
/// longest finding id it is, or starts with followed by `-` -
/// `"global-probe-disconnected-<probe>"` is a `"global-probe-disconnected"`.
/// A key that starts with none, a step of the server setup checklist
/// (`"setup-email"`), is a kind of its own.
pub fn finding_kind(key: &str) -> String {
    catalogue_id(catalogue(), key).map_or_else(|| key.to_string(), str::to_string)
}

/// The finding id a key is, or is one of: the longest id it equals or starts
/// with followed by `-` (`InstallationHealthUtil.getCatalogueId`).
fn catalogue_id<'a>(catalogue: &'a Catalogue, key: &str) -> Option<&'a str> {
    catalogue
        .findings
        .keys()
        .filter(|id| {
            key == id.as_str()
                || key
                    .strip_prefix(id.as_str())
                    .is_some_and(|rest| rest.starts_with('-'))
        })
        .max_by_key(|id| id.len())
        .map(String::as_str)
}

/// Fills `{{key}}` placeholders from `values`, leaving one with no value as
/// it is (`fillTemplate`, for values that are plain text).
pub fn fill_template(template: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let key = after[..end].trim();
        let is_key = !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
        match values.get(key).filter(|_| is_key) {
            Some(value) => out.push_str(value),
            None => out.push_str(&rest[start..start + 2 + end + 2]),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// A date as a terminal and a browser alike read it: `"2026-11-12 14:05 UTC"`
/// (`InstallationHealthUtil.formatTime`).
pub fn format_time(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// Bytes as `"512 MB"` or `"9.5 GB"` (`InstallationHealthUtil.formatBytes`).
pub fn format_bytes(bytes: u64) -> String {
    const GIGABYTE: f64 = 1000.0 * 1000.0 * 1000.0;
    let bytes = bytes as f64;
    if bytes < GIGABYTE {
        return format!("{}\u{A0}MB", (bytes / (1000.0 * 1000.0)).round());
    }
    let gigabytes = bytes / GIGABYTE;
    let shown = if gigabytes >= 10.0 {
        gigabytes.round()
    } else {
        (gigabytes * 10.0).round() / 10.0
    };
    format!("{shown}\u{A0}GB")
}

/// How many, as the page reads it: a whole number, or one to a tenth
/// (`123.4`, of "123.4 million transaction IDs").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PluralCount {
    tenths: u64,
}

impl PluralCount {
    /// A whole number of them.
    pub fn whole(count: u64) -> Self {
        Self {
            tenths: count.saturating_mul(10),
        }
    }

    /// A number of them to a tenth; none for less than none.
    pub fn to_a_tenth(count: f64) -> Self {
        Self {
            tenths: (count * 10.0).round().max(0.0) as u64,
        }
    }
}

impl fmt::Display for PluralCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.tenths % 10 {
            0 => write!(f, "{}", self.tenths / 10),
            tenth => write!(f, "{}.{tenth}", self.tenths / 10),
        }
    }
}

impl Serialize for PluralCount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.tenths.is_multiple_of(10) {
            serializer.serialize_u64(self.tenths / 10)
        } else {
            serializer.serialize_f64(self.tenths as f64 / 10.0)
        }
    }
}

/// A count in a finding's words (`InstallationHealthPlural`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct HealthPlural {
    /// How many.
    pub count: PluralCount,
    /// The words for one.
    pub one: String,
    /// The words for any other count.
    pub other: String,
}

impl HealthPlural {
    /// The count's English words: `"11 hours"`, `"1 probe"` (`englishPlural`).
    pub fn english(&self) -> String {
        let words = if self.count == PluralCount::whole(1) {
            &self.one
        } else {
            &self.other
        };
        words.replace("{{count}}", &self.count.to_string())
    }
}

/// A length of time as a finding says it: whole seconds under a minute, then
/// whole minutes, hours or, from two days, days (`ClockSkewUtil.getAmount`).
pub fn length_of_time(seconds: f64) -> HealthPlural {
    let seconds = if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    };
    let catalogue = catalogue();
    if seconds < 59.5 {
        return catalogue.plural("seconds", (seconds.round() as u64).max(1));
    }
    let minutes = (seconds / 60.0).floor() as u64;
    if minutes < 60 {
        catalogue.plural("minutes", minutes.max(1))
    } else if minutes < 2 * 24 * 60 {
        catalogue.plural("hours", minutes / 60)
    } else {
        catalogue.plural("days", minutes / (24 * 60))
    }
}

/// A fix the page offers under a finding (`InstallationHealthAction`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HealthAction {
    /// Its `InstallationHealthActionKind`.
    pub kind: String,
    /// The button.
    pub label: String,
    /// What it asks first.
    pub confirm: String,
    /// What it acts on, as the request names it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
}

impl HealthAction {
    /// The fix `kind`, acting on `values` (`getInstallationHealthAction`).
    pub fn new(kind: &str, values: BTreeMap<String, String>) -> Self {
        let words = catalogue()
            .action_words
            .get(kind)
            .cloned()
            .unwrap_or_default();
        Self {
            kind: kind.to_string(),
            label: words.label,
            confirm: words.confirm,
            values,
        }
    }
}

/// A finding of OneUptime Health, as the page and the doctors read it
/// (`InstallationHealthFinding`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthFinding {
    /// Its `InstallationHealthFindingId`, or one of them and what it is about.
    pub id: String,
    /// How much it asks.
    pub level: InstallationHealthLevel,
    /// English, and the key the page translates it by.
    pub title: String,
    /// What is wrong and why, with `{{placeholders}}`.
    pub words: String,
    /// What to do, with `{{placeholders}}`.
    pub fix: Option<String>,
    /// The placeholders' values; counts and times in English too.
    pub values: BTreeMap<String, String>,
    /// Counts, for the page to word in its reader's language.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plurals: Option<BTreeMap<String, HealthPlural>>,
    /// Times, for the page to write in its reader's zone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<BTreeMap<String, String>>,
    /// Lines that say more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Vec<String>>,
    /// The page of OneUptime Health it is on.
    pub admin_path: Option<String>,
    /// The guide that says more.
    pub guide_path: Option<String>,
    /// Links to pages of OneUptime Health beside its own, such as each
    /// setting's row in Settings > Configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<HealthLink>>,
    /// The fix the page offers under it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<HealthAction>,
    /// `words`, filled in English.
    pub sentence: String,
    /// `fix`, filled in English.
    pub fix_sentence: Option<String>,
}

/// A link a finding names (`InstallationHealthLink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthLink {
    /// What it says: a setting's name.
    pub text: String,
    /// The page of the Admin Dashboard it opens.
    pub admin_path: String,
}

/// A finding being worded: [`finding`], then what it names, then [`FindingBuilder::build`].
#[derive(Debug, Clone)]
pub struct FindingBuilder {
    id: String,
    level: InstallationHealthLevel,
    title: String,
    words: String,
    fix: Option<String>,
    values: BTreeMap<String, String>,
    plurals: BTreeMap<String, HealthPlural>,
    times: BTreeMap<String, DateTime<Utc>>,
    details: Vec<String>,
    admin_path: Option<String>,
    guide_path: Option<Option<String>>,
    links: Vec<HealthLink>,
    action: Option<HealthAction>,
    install_kind: InstallKind,
}

/// A finding of the catalogue: its title, words, fix and guide (in
/// `install_kind`'s words, when it has its own), until told otherwise
/// (`InstallationHealthUtil.ofCatalogue`).
pub fn finding(
    id: &str,
    level: InstallationHealthLevel,
    install_kind: InstallKind,
) -> FindingBuilder {
    let catalogue = catalogue();
    let entry = catalogue.finding(id).cloned().unwrap_or_default();
    let fix = catalogue.fix_of(id, install_kind);
    FindingBuilder {
        id: id.to_string(),
        level,
        title: entry.title,
        words: entry.words,
        fix: (!fix.is_empty()).then_some(fix),
        values: BTreeMap::new(),
        plurals: BTreeMap::new(),
        times: BTreeMap::new(),
        details: Vec::new(),
        admin_path: None,
        guide_path: None,
        links: Vec::new(),
        action: None,
        install_kind,
    }
}

impl FindingBuilder {
    /// A title of its own, in place of the catalogue's.
    pub fn title(mut self, title: &str) -> Self {
        self.title = title.to_string();
        self
    }

    /// Links to pages beside its own.
    pub fn links(mut self, links: Vec<HealthLink>) -> Self {
        self.links = links;
        self
    }

    /// Words of its own, in place of the catalogue's.
    pub fn words(mut self, words: &str) -> Self {
        self.words = words.to_string();
        self
    }

    /// A fix of its own, in place of the catalogue's.
    pub fn fix(mut self, fix: &str) -> Self {
        self.fix = (!fix.is_empty()).then(|| fix.to_string());
        self
    }

    /// A placeholder's value.
    pub fn value(mut self, key: &str, value: impl Into<String>) -> Self {
        self.values.insert(key.to_string(), value.into());
        self
    }

    /// A placeholder that is a count.
    pub fn plural(mut self, key: &str, plural: HealthPlural) -> Self {
        self.plurals.insert(key.to_string(), plural);
        self
    }

    /// A placeholder that is a time.
    pub fn time(mut self, key: &str, time: DateTime<Utc>) -> Self {
        self.times.insert(key.to_string(), time);
        self
    }

    /// A line that says more.
    pub fn detail(mut self, line: impl Into<String>) -> Self {
        self.details.push(line.into());
        self
    }

    /// The page of OneUptime Health it is on.
    pub fn admin_path(mut self, path: &str) -> Self {
        self.admin_path = (!path.is_empty()).then(|| path.to_string());
        self
    }

    /// A guide of its own, in place of the catalogue's.
    pub fn guide_path(mut self, path: &str) -> Self {
        self.guide_path = Some((!path.is_empty()).then(|| path.to_string()));
        self
    }

    /// The fix the page offers under it.
    pub fn action(mut self, action: HealthAction) -> Self {
        self.action = Some(action);
        self
    }

    /// The finding (`InstallationHealthUtil.finding`).
    pub fn build(self) -> HealthFinding {
        let mut values = self.values;
        for (key, plural) in &self.plurals {
            values.insert(key.clone(), plural.english());
        }
        for (key, time) in &self.times {
            values.insert(key.clone(), format_time(*time));
        }
        let guide_path = match self.guide_path {
            Some(own) => own,
            None => catalogue().guide_of(&self.id, self.install_kind),
        };
        let sentence = fill_template(&self.words, &values);
        let fix_sentence = self.fix.as_deref().map(|fix| fill_template(fix, &values));
        HealthFinding {
            id: self.id,
            level: self.level,
            title: self.title,
            words: self.words,
            fix: self.fix,
            values,
            plurals: (!self.plurals.is_empty()).then_some(self.plurals),
            times: (!self.times.is_empty()).then(|| {
                self.times
                    .into_iter()
                    .map(|(key, time)| {
                        (
                            key,
                            time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                        )
                    })
                    .collect()
            }),
            details: (!self.details.is_empty()).then_some(self.details),
            admin_path: self.admin_path,
            guide_path,
            links: (!self.links.is_empty()).then_some(self.links),
            action: self.action,
            sentence,
            fix_sentence,
        }
    }
}

/// Why a check did not run (`InstallationHealthUncheckedReason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UncheckedReason {
    /// Its read failed: why. A finding says so too ([`unchecked_finding`]).
    Failed(String),
    /// It was not made, as this release does not make it, or this server has
    /// nothing for it to read: why. The page lists it; no finding asks for anything.
    NotMade(String),
    /// The datastore it reads does not answer: that datastore's check, whose
    /// own finding says so.
    DatastoreDown(&'static str),
    /// Some ClickHouse replicas did not answer it: which, by host, or how many of how many.
    ReplicasUnanswered(Vec<String>),
    /// Its read did not answer within its deadline, of so many seconds.
    TimedOut(u64),
}

/// What this release says of a check it does not make.
pub const NOT_MADE_BY_THIS_RELEASE: &str = "this OneUptime release does not make this check yet";

/// A check that could not run, as the page and the doctors read it
/// (`InstallationHealthUnchecked`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthUnchecked {
    /// Its `InstallationHealthCheck`.
    pub check: String,
    /// Its title.
    pub title: String,
    /// Why it did not run, with `{{placeholders}}`.
    pub words: String,
    /// The placeholders' values; counts in English too.
    pub values: BTreeMap<String, String>,
    /// Counts, for the page to word in its reader's language.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plurals: Option<BTreeMap<String, HealthPlural>>,
    /// `words`, filled in English.
    pub sentence: String,
}

/// The check `check`, which did not run for `reason` (`InstallationHealthUtil.uncheckedOf`).
pub fn unchecked(check: &str, reason: &UncheckedReason) -> HealthUnchecked {
    let catalogue = catalogue();
    let mut values = BTreeMap::new();
    let mut plurals = BTreeMap::new();
    let words = match reason {
        UncheckedReason::Failed(error) | UncheckedReason::NotMade(error) => {
            let scrubbed = scrub_secrets_from_message(error);
            let error = if scrubbed.trim().is_empty() {
                "no reason was given".to_string()
            } else {
                scrubbed.trim().to_string()
            };
            values.insert("error".to_string(), error);
            catalogue.unchecked_words_of("failed")
        }
        UncheckedReason::DatastoreDown(datastore) => {
            values.insert(
                "datastore".to_string(),
                catalogue.check_title(datastore).to_string(),
            );
            catalogue.unchecked_words_of("datastore-down")
        }
        UncheckedReason::ReplicasUnanswered(replicas) => {
            values.insert("replicas".to_string(), replicas.join(", "));
            catalogue.unchecked_words_of("replicas-unanswered")
        }
        UncheckedReason::TimedOut(seconds) => {
            let seconds = catalogue.plural("seconds", *seconds);
            values.insert("seconds".to_string(), seconds.english());
            plurals.insert("seconds".to_string(), seconds);
            catalogue.unchecked_words_of("timed-out")
        }
    };
    HealthUnchecked {
        check: check.to_string(),
        title: catalogue.check_title(check).to_string(),
        words: words.to_string(),
        sentence: fill_template(words, &values),
        values,
        plurals: (!plurals.is_empty()).then_some(plurals),
    }
}

/// What a check that could not run says as a finding, worth a look, so the
/// gap shows wherever findings do (`InstallationHealthUtil.uncheckedFindings`):
/// one whose own read failed or ran out of time, or that some ClickHouse replicas
/// did not answer. One a datastore that does not answer left out has none - that
/// datastore's finding says so, and fixing it is the fix - nor has one this
/// release does not make.
pub fn unchecked_finding(check: &str, reason: &UncheckedReason) -> Option<HealthFinding> {
    let fix = match reason {
        UncheckedReason::Failed(_) => "failed",
        UncheckedReason::ReplicasUnanswered(_) => "replicasUnanswered",
        UncheckedReason::TimedOut(_) => "timedOut",
        UncheckedReason::NotMade(_) | UncheckedReason::DatastoreDown(_) => return None,
    };
    let catalogue = catalogue();
    let said = unchecked(check, reason);
    let mut built = finding(
        &format!("{UNCHECKED_PREFIX}{check}"),
        InstallationHealthLevel::Warn,
        InstallKind::Unknown,
    )
    .title(&said.title)
    .words(&said.words)
    .fix(Catalogue::text(&catalogue.unchecked_fix, fix))
    .admin_path(Catalogue::text(&catalogue.check_admin_paths, check));
    for (key, value) in said.values {
        built = built.value(&key, value);
    }
    for (key, plural) in said.plurals.unwrap_or_default() {
        built = built.plural(&key, plural);
    }
    Some(built.build())
}

/// Writes to the log why a check could not run, where its finding sends an administrator to for
/// the reason: the guide of OneUptime Health has them search for "AdminHealth". What has no
/// finding ([`unchecked_finding`]) has no line.
pub(crate) fn log_unchecked(check: &str, reason: &UncheckedReason) {
    match reason {
        UncheckedReason::Failed(_)
        | UncheckedReason::ReplicasUnanswered(_)
        | UncheckedReason::TimedOut(_) => {
            let said = unchecked(check, reason);
            tracing::warn!("AdminHealth: {}. {}", said.title, said.sentence);
        }
        UncheckedReason::NotMade(_) | UncheckedReason::DatastoreDown(_) => {}
    }
}

/// How the finding of a check that could not run is named: this, then the check.
pub const UNCHECKED_PREFIX: &str = "unchecked-";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn why_a_check_could_not_run_is_in_the_log() {
        let log = ou_testkit::CapturedLog::default();
        let listening = log.listen();
        let failed = UncheckedReason::Failed("connection reset by peer".to_string());
        log_unchecked("postgres", &failed);
        log_unchecked("clickhouse", &UncheckedReason::TimedOut(5));
        let away = vec!["clickhouse-1".to_string(), "clickhouse-2".to_string()];
        log_unchecked(
            "clickhouse-disk",
            &UncheckedReason::ReplicasUnanswered(away),
        );
        // Neither has a finding: nothing is asked of anybody.
        let not_made = UncheckedReason::NotMade(NOT_MADE_BY_THIS_RELEASE.to_string());
        log_unchecked("valkey", &not_made);
        log_unchecked("valkey", &UncheckedReason::DatastoreDown("Valkey"));
        drop(listening);
        assert_eq!(
            log.lines(),
            [
                "WARN AdminHealth: PostgreSQL. Could not be checked: connection reset by peer",
                "WARN AdminHealth: ClickHouse. Could not be checked: no answer within 5 seconds.",
                "WARN AdminHealth: ClickHouse disk. Could not be checked on clickhouse-1, clickhouse-2, which did not answer.",
            ]
        );
    }

    #[test]
    fn the_catalogue_reads_whole() {
        let catalogue = catalogue();
        assert!(catalogue.findings.len() > 100);
        assert!(catalogue.checks.len() > 30);
        assert!(catalogue.limits.queue_backlog > 0);
        for id in [
            "postgres",
            "clickhouse",
            "valkey",
            "clickhouse-disk",
            "queue-backlog",
            "background-jobs-failing",
            "no-queue-workers",
            "scheduled-jobs-overdue",
            "migrations-pending",
            "database-newer-than-app",
            "global-probe-disconnected",
            "self-heartbeat-not-taken",
        ] {
            let entry = catalogue.finding(id);
            assert!(
                entry.is_some_and(|entry| !entry.title.is_empty() && !entry.words.is_empty()),
                "{id}"
            );
        }
        for key in [
            "noQueueWorkers.paging",
            "noQueueWorkers.notifications",
            "noQueueWorkers.other",
            "backgroundJobsFailing.one",
            "backgroundJobsFailing.several",
            "globalProbeDisconnected.unchecked",
            "globalProbeDisconnected.fewer",
            "globalProbeDisconnected.unused",
            "instanceHealthLogWho.masterAdmin",
            "instanceHealthLogWho.aMasterAdmin",
        ] {
            assert!(!catalogue.word(key).is_empty(), "{key}");
        }
        for key in [
            "selfHeartbeatRefused",
            "databaseMigratedBy",
            "unusedGlobalProbeFix",
        ] {
            assert!(!catalogue.sentence(key).is_empty(), "{key}");
        }
        for key in [
            "scheduledJobs",
            "queueJobFailures",
            "migrations",
            "monitorsCheckedByNoOtherProbe",
            "monitorsCheckedFromFewerProbes",
        ] {
            assert!(!catalogue.plural(key, 2).english().is_empty(), "{key}");
        }
        for key in [
            "postgres",
            "redis",
            "clickhouse",
            "queues",
            "migrations",
            "probes",
            "globalProbes",
            "capacity",
        ] {
            assert!(catalogue.admin_path(key).starts_with("/admin/"), "{key}");
        }
        for key in [
            "queueWorkers",
            "backgroundJobsFailing",
            "runMigrationsAgain",
            "upgrading",
            "selfHeartbeat",
            "selfHeartbeatOnKubernetes",
            "probeBehind",
        ] {
            assert!(catalogue.guide(key).starts_with("/docs/"), "{key}");
        }
        for key in [
            "pruningOn",
            "mutationKilled",
            "mutationNotFailing",
            "processEnded",
            "processNotBlocking",
        ] {
            assert!(!catalogue.action_done(key).is_empty(), "{key}");
        }
        for key in ["pruningOn", "mutationKilled", "processEnded"] {
            assert!(!catalogue.action_audit(key).is_empty(), "{key}");
        }
        for kind in [
            "enable-clickhouse-pruning",
            "retry-failed-jobs",
            "kill-clickhouse-mutation",
            "terminate-postgres-backend",
        ] {
            assert!(
                !HealthAction::new(kind, BTreeMap::new()).label.is_empty(),
                "{kind}"
            );
        }
        assert_eq!(catalogue.preset_title("everything"), Some("Everything"));
    }

    #[test]
    fn a_key_is_of_the_longest_finding_id_it_starts_with() {
        assert_eq!(finding_kind("valkey"), "valkey");
        assert_eq!(
            finding_kind("global-probe-disconnected-0b1c"),
            "global-probe-disconnected"
        );
        // Longest first: a `valkey-memory-queue` is a `valkey-memory`, not a `valkey`.
        assert!(catalogue().findings.contains_key("valkey-memory"));
        assert_eq!(finding_kind("valkey-memory-queue"), "valkey-memory");
        // A prefix that is no id followed by `-` is not its kind.
        assert_eq!(finding_kind("valkeyish"), "valkeyish");
        // A step of the server setup checklist is a kind of its own.
        assert_eq!(finding_kind("setup-email"), "setup-email");
    }

    #[test]
    fn a_template_is_filled_as_fill_template_fills_it() {
        let values = BTreeMap::from([
            ("queue".to_string(), "Worker".to_string()),
            ("count".to_string(), "12".to_string()),
        ]);
        assert_eq!(
            fill_template(
                "{{count}} jobs are waiting in the {{ queue }} queue.",
                &values
            ),
            "12 jobs are waiting in the Worker queue."
        );
        assert_eq!(
            fill_template("{{missing}} stays, {{ queue }} goes.", &values),
            "{{missing}} stays, Worker goes."
        );
        assert_eq!(
            fill_template("an open {{ brace", &values),
            "an open {{ brace"
        );
        assert_eq!(fill_template("{{not a key}}", &values), "{{not a key}}");
    }

    #[test]
    fn counts_times_and_bytes_read_as_node_writes_them() {
        let catalogue = catalogue();
        assert_eq!(
            catalogue.plural("scheduledJobs", 1).english(),
            "1 scheduled job"
        );
        assert_eq!(
            catalogue.plural("scheduledJobs", 12).english(),
            "12 scheduled jobs"
        );
        let time = DateTime::parse_from_rfc3339("2026-11-12T14:05:59Z")
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or_default();
        assert_eq!(format_time(time), "2026-11-12 14:05 UTC");
        assert_eq!(format_bytes(512_000_000), "512\u{A0}MB");
        assert_eq!(format_bytes(9_540_000_000), "9.5\u{A0}GB");
        assert_eq!(format_bytes(12_400_000_000), "12\u{A0}GB");
    }

    #[test]
    fn a_finding_is_worded_and_filled_from_the_catalogue() {
        let overdue = finding(
            "scheduled-jobs-overdue",
            InstallationHealthLevel::Warn,
            InstallKind::Unknown,
        )
        .value("queue", "Worker")
        .plural("jobs", catalogue().plural("scheduledJobs", 3))
        .admin_path(catalogue().admin_path("queues"))
        .guide_path(catalogue().guide("queueWorkers"))
        .build();
        assert_eq!(overdue.title, "Scheduled jobs");
        assert_eq!(
            overdue.sentence,
            "The Worker queue has 3 scheduled jobs due more than five minutes ago, so no server is taking its jobs."
        );
        assert_eq!(
            overdue.values.get("jobs").map(String::as_str),
            Some("3 scheduled jobs")
        );
        assert!(overdue
            .plurals
            .is_some_and(|plurals| plurals.contains_key("jobs")));
        assert_eq!(overdue.admin_path.as_deref(), Some("/admin/health/queues"));
        assert!(overdue.fix_sentence.is_some());

        // One of many: `global-probe-disconnected-<probe>` reads the catalogue's guide.
        let probe = finding(
            "global-probe-disconnected-abc",
            InstallationHealthLevel::Warn,
            InstallKind::Unknown,
        )
        .build();
        assert_eq!(probe.title, "Global probes");
        assert!(probe.guide_path.is_some());
    }

    #[test]
    fn an_install_reads_its_own_fix() {
        let catalogue = catalogue();
        let (id, entry) = catalogue
            .findings
            .iter()
            .find(|(_, entry)| entry.fix_on.contains_key("docker-compose-quickstart"))
            .map(|(id, entry)| (id.clone(), entry.clone()))
            .unwrap_or_default();
        assert!(!id.is_empty());
        assert_eq!(
            catalogue.fix_of(&id, InstallKind::DockerComposeQuickstart),
            entry
                .fix_on
                .get("docker-compose-quickstart")
                .cloned()
                .unwrap_or_default()
        );
        assert_eq!(catalogue.fix_of(&id, InstallKind::Unknown), entry.fix);
    }

    #[test]
    fn a_check_that_did_not_run_says_why() {
        let not_made = unchecked(
            "tls-certificates",
            &UncheckedReason::NotMade(NOT_MADE_BY_THIS_RELEASE.to_string()),
        );
        assert_eq!(not_made.words, "Could not be checked: {{error}}");
        assert_eq!(
            not_made.sentence,
            "Could not be checked: this OneUptime release does not make this check yet"
        );
        assert!(!not_made.title.is_empty());
        let down = unchecked("migrations", &UncheckedReason::DatastoreDown("postgres"));
        assert_eq!(
            down.sentence,
            "Could not be checked, as PostgreSQL does not answer."
        );

        let failed = unchecked(
            "postgres-health",
            &UncheckedReason::Failed(
                "connect failed to postgres://admin:top-secret-pw@db.internal:5432/oneuptime"
                    .to_string(),
            ),
        );
        assert!(
            !failed.sentence.contains("top-secret-pw"),
            "credential leaked in unchecked sentence: {}",
            failed.sentence
        );
        assert!(
            !failed
                .values
                .get("error")
                .is_some_and(|error| error.contains("top-secret-pw")),
            "credential leaked in unchecked values: {:?}",
            failed.values
        );

        let finding = unchecked_finding(
            "postgres-health",
            &UncheckedReason::Failed(
                "request failed: Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.secret.sig".to_string(),
            ),
        );
        assert!(finding.is_some_and(|finding| {
            !finding.sentence.contains("eyJhbGciOiJIUzI1NiJ9.secret.sig")
                && !finding
                    .values
                    .get("error")
                    .is_some_and(|error| error.contains("eyJhbGciOiJIUzI1NiJ9.secret.sig"))
        }));
    }
}
