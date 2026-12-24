//! What the server says of itself, said as the doctor says it
//! (ServerFindings.js, UncheckedChecks.js), with the Docker Compose words.

use serde_json::Value;

use super::finding::{Finding, Level, Skipped};
use crate::console::listed;
use crate::http::Asked;
use crate::{CONFIG_FILE, GUIDES_ORIGIN};

/// The guide to running only some products.
pub const PRODUCTS_GUIDE: &str =
    "https://oneuptime.com/docs/installation/docker-compose#run-only-what-you-need";
/// Where the Admin Dashboard sets the products.
pub const PRODUCTS_ADMIN_PATH: &str = "/admin/settings/products";
const PRODUCTS_NAMED: usize = 6;
const UNCHECKED_FINDING_PREFIX: &str = "unchecked-";
const ANSWER_SECONDS: u64 = 10;

/// ServerFindings.js's `answerOf`: an answer, or why there was none, in words.
pub fn answer_of(asked: Option<&Asked>) -> String {
    match asked {
        None => "no answer".to_string(),
        Some(Ok(answer)) => format!("HTTP {}", answer.status),
        Some(Err(code)) => match code.as_str() {
            "ECONNREFUSED" => "connection refused".to_string(),
            "ENOTFOUND" | "EAI_AGAIN" => "the name does not resolve".to_string(),
            "ETIMEDOUT" => "no answer in time".to_string(),
            "ECONNRESET" => "the connection was closed".to_string(),
            "EHOSTUNREACH" => "the host cannot be reached".to_string(),
            other => other.to_string(),
        },
    }
}

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn array_of<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn answered_path_of(value: Option<&str>) -> Option<String> {
    let text = value.unwrap_or_default().trim();
    text.starts_with('/').then(|| text.to_string())
}

fn server_link_of(entry: &Value, public_url: Option<&str>) -> Option<String> {
    if let Some(admin) = answered_path_of(text_of(entry, "adminPath")) {
        return Some(format!("{}{admin}", public_url.unwrap_or_default()));
    }
    answered_path_of(text_of(entry, "guidePath")).map(|guide| format!("{GUIDES_ORIGIN}{guide}"))
}

/// ServerFindings.js's `serverFixOf`.
pub fn server_fix_of(entry: &Value, public_url: Option<&str>) -> Option<String> {
    let place = server_link_of(entry, public_url);
    let sentence = text_of(entry, "fixSentence").filter(|text| !text.is_empty());
    match (
        text_of(entry, "id")
            .unwrap_or_default()
            .starts_with("setup-"),
        place,
        sentence,
    ) {
        (true, Some(place), _) => {
            Some(if answered_path_of(text_of(entry, "adminPath")).is_some() {
                format!("Set it up at {place}")
            } else {
                format!("See {place}")
            })
        }
        (_, Some(place), Some(sentence)) => Some(format!("{sentence} {place}")),
        (_, place, sentence) => sentence.map(str::to_string).or(place),
    }
}

/// ServerFindings.js's `serverGuideOf`.
pub fn server_guide_of(entry: &Value, fix: Option<&str>) -> Option<String> {
    let guide = answered_path_of(text_of(entry, "guidePath"))
        .map(|path| format!("{GUIDES_ORIGIN}{path}"))?;
    (!fix.unwrap_or_default().contains(&guide)).then_some(guide)
}

struct Unchecked {
    check: String,
    title: String,
    sentence: String,
}

/// UncheckedChecks.js's `uncheckedChecksOf`: the server's checks that could
/// not run, but those it said as findings.
fn unchecked_of(answer: &Value) -> Vec<Unchecked> {
    let finding_ids: Vec<&str> = array_of(answer, "findings")
        .iter()
        .filter_map(|entry| text_of(entry, "id"))
        .collect();
    array_of(answer, "unchecked")
        .iter()
        .filter_map(|entry| {
            let sentence = text_of(entry, "sentence").filter(|text| !text.is_empty())?;
            let check = text_of(entry, "check").unwrap_or_default().to_string();
            if finding_ids.contains(&format!("{UNCHECKED_FINDING_PREFIX}{check}").as_str()) {
                return None;
            }
            let title = text_of(entry, "title")
                .filter(|text| !text.is_empty())
                .map_or_else(|| check.clone(), str::to_string);
            Some(Unchecked {
                check,
                title,
                sentence: sentence.to_string(),
            })
        })
        .collect()
}

/// UncheckedChecks.js's `uncheckedChecksOf`: `(check, title, sentence)` for
/// every server check that could not run and was not already emitted as a finding.
pub fn unchecked_checks_of(answer: &Value) -> Vec<(String, String, String)> {
    unchecked_of(answer)
        .into_iter()
        .map(|entry| (entry.check, entry.title, entry.sentence))
        .collect()
}

/// UncheckedChecks.js's `uncheckedNotesOf`: `(joined_titles, sentence)` grouped by reason.
pub fn unchecked_groups_of(answer: &Value) -> Vec<(String, String)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for entry in unchecked_of(answer) {
        match groups
            .iter_mut()
            .find(|(sentence, _)| *sentence == entry.sentence)
        {
            Some((_, titles)) => titles.push(entry.title),
            None => groups.push((entry.sentence, vec![entry.title])),
        }
    }
    groups
        .into_iter()
        .map(|(sentence, titles)| (titles.join(", "), sentence))
        .collect()
}

/// The checks the report lists as skipped.
pub fn skipped_of(answer: Option<&Value>) -> Vec<Skipped> {
    answer
        .map(unchecked_of)
        .unwrap_or_default()
        .into_iter()
        .map(|entry| Skipped {
            id: super::finding::report_id_of(&entry.check),
            source: "server",
            component: Some(entry.title).filter(|title| !title.is_empty()),
            title: entry.sentence,
            fix: None,
        })
        .collect()
}

fn unchecked_notes_of(answer: &Value) -> Vec<Finding> {
    let checked = array_of(answer, "checked").len();
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for entry in unchecked_of(answer) {
        match groups
            .iter_mut()
            .find(|(sentence, _)| *sentence == entry.sentence)
        {
            Some((_, titles)) => titles.push(entry.title),
            None => groups.push((entry.sentence, vec![entry.title])),
        }
    }
    groups
        .into_iter()
        .map(|(sentence, titles)| {
            let mut note = Finding::note(
                "server-checks-not-run",
                format!("{}: {sentence}", titles.join(", ")),
            );
            note.unchecked_count = titles.len();
            note.server_checked_count = checked;
            note
        })
        .collect()
}

/// The doctor's own words for the target it runs on (`ServerFindings.js`:
/// `composeWordsOf`, `quickstartWordsOf`, and `kubernetesWordsOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerWords {
    /// How long the server had to answer before timing out, in seconds.
    pub answer_seconds: u64,
    /// Fix when OneUptime did not answer at all.
    pub not_answering_fix: String,
    /// Fix when OneUptime answered 404 (too old).
    pub too_old_fix: String,
    /// Message when OneUptime refused the cluster key (400 / 401).
    pub key_refused: String,
    /// Fix when OneUptime refused the cluster key (400 / 401).
    pub key_refused_fix: String,
    /// Message when `ONEUPTIME_SECRET` is empty or still a shipped placeholder.
    pub key_placeholder: String,
    /// Fix when `ONEUPTIME_SECRET` is empty or still a shipped placeholder.
    pub key_placeholder_fix: String,
    /// Fix when the key read from `ONEUPTIME_SECRET_FILE` was refused.
    pub key_file_refused_fix: String,
    /// Fix when `ONEUPTIME_SECRET_FILE` is unreadable or holds a placeholder.
    pub key_file_fix: String,
    /// Fix when OneUptime's answer was unreadable.
    pub unreadable_fix: String,
    /// Fix appended to `UNCHECKED` lines on Kubernetes.
    pub unchecked_fix: String,
    /// Phrase naming what sets `SERVER_PRODUCTS`.
    pub products_set_by: String,
    /// Subject phrase for unknown product names.
    pub products_unknown: String,
    /// Fix for unknown product names.
    pub products_unknown_fix: String,
    /// Tail of the note when telemetry ingestion is unneeded.
    pub ingestion_unneeded_fix: String,
}

impl ServerWords {
    /// `ServerFindings.js`'s `composeWordsOf`: `npm run doctor` and `config.env`.
    pub fn compose(key_file: &str) -> Self {
        let words_key_file = key_file.trim();
        let restart_app = "restart the app, which reads the file only as it starts: sh Scripts/Install/WithConfig.sh docker compose restart app";
        let (key_refused, key_refused_fix) = if words_key_file.is_empty() {
            (
                format!("OneUptime did not accept ONEUPTIME_SECRET from {CONFIG_FILE}, so it runs with another one and the doctor cannot ask it how it is."),
                format!("Run npm start, so OneUptime runs with the settings in {CONFIG_FILE}."),
            )
        } else {
            (
                format!("OneUptime did not accept ONEUPTIME_SECRET from {CONFIG_FILE}, so the doctor cannot ask it how it is: OneUptime reads its key from {words_key_file}, the file ONEUPTIME_SECRET_FILE in {CONFIG_FILE} names, which holds another."),
                format!("Set ONEUPTIME_SECRET in {CONFIG_FILE} to the key in that file, as npm run doctor and the ingress present it. Then run npm start, and {restart_app}."),
            )
        };
        Self {
            answer_seconds: ANSWER_SECONDS,
            not_answering_fix: "Read the app's log with npm run logs -- app, then run npm run doctor again.".to_string(),
            too_old_fix: "Update OneUptime with npm run update, then run npm run doctor again.".to_string(),
            key_refused,
            key_refused_fix,
            key_placeholder: "OneUptime runs with an ONEUPTIME_SECRET that is empty or still a value OneUptime ships, which it refuses from every caller, so the doctor cannot ask it how it is.".to_string(),
            key_placeholder_fix: format!("Set ONEUPTIME_SECRET in {CONFIG_FILE} to a long random value (openssl rand -hex 32) and run npm start."),
            key_file_refused_fix: format!("Run npm start, and {restart_app}."),
            key_file_fix: format!("Put a long random value in that file (openssl rand -hex 32), readable by the user OneUptime runs as, then {restart_app}."),
            unreadable_fix: "Read the app's log with npm run logs -- app.".to_string(),
            unchecked_fix: String::new(),
            products_set_by: format!("set by SERVER_PRODUCTS in {CONFIG_FILE}"),
            products_unknown: format!("SERVER_PRODUCTS in {CONFIG_FILE}"),
            products_unknown_fix: format!("Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run npm start. See {PRODUCTS_GUIDE}"),
            ingestion_unneeded_fix: format!("set DISABLE_TELEMETRY_INGESTION=true in {CONFIG_FILE}, then run npm start."),
        }
    }

    /// `ServerFindings.js`'s `quickstartWordsOf`: `compose.quickstart.yml` and `.env`.
    pub fn quickstart() -> Self {
        const COMPOSE: &str = "docker compose -f compose.quickstart.yml";
        const DOCTOR: &str = "docker compose -f compose.quickstart.yml run --rm doctor";
        const APP_LOG: &str = "docker compose -f compose.quickstart.yml logs app --tail=200";
        const WITH_THE_KEY: &str =
            "docker compose -f compose.quickstart.yml up -d --force-recreate app ingress";
        Self {
            answer_seconds: 20,
            not_answering_fix: format!("Read the app's log: {APP_LOG}, then run {DOCTOR} again."),
            too_old_fix: format!("Back up, then update: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run {COMPOSE} pull and {COMPOSE} up -d."),
            key_refused: "OneUptime did not accept the cluster key in the server-secrets volume, so it runs with another one and the doctor cannot ask it how it is.".to_string(),
            key_refused_fix: format!("Run {WITH_THE_KEY}, so OneUptime runs with the key in the volume, or with ONEUPTIME_SECRET from .env."),
            key_placeholder: "OneUptime runs with an ONEUPTIME_SECRET that is empty or still a value OneUptime ships, which it refuses from every caller, so the doctor cannot ask it how it is.".to_string(),
            key_placeholder_fix: format!("Set ONEUPTIME_SECRET in .env to a long random value (openssl rand -hex 32) and run {WITH_THE_KEY}, so OneUptime runs with it."),
            key_file_refused_fix: format!("Run {WITH_THE_KEY}, so OneUptime reads the file again."),
            key_file_fix: format!("Put a long random value in that file (openssl rand -hex 32), readable by the user OneUptime runs as, then run {WITH_THE_KEY}."),
            unreadable_fix: format!("Read the app's log: {APP_LOG}"),
            unchecked_fix: String::new(),
            products_set_by: "set by SERVER_PRODUCTS in .env".to_string(),
            products_unknown: "SERVER_PRODUCTS in .env".to_string(),
            products_unknown_fix: format!("Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run {COMPOSE} up -d. See {PRODUCTS_GUIDE}"),
            ingestion_unneeded_fix: format!("set DISABLE_TELEMETRY_INGESTION=true in .env, then run {COMPOSE} up -d."),
        }
    }

    /// `ServerFindings.js`'s `kubernetesWordsOf`: `diagnose.sh` and `oneuptime doctor --kubernetes`.
    pub fn kubernetes(namespace: &str, release: &str, kubectl: &str, doctor: &str) -> Self {
        let ns = if namespace.is_empty() {
            "oneuptime"
        } else {
            namespace
        };
        let rel = if release.is_empty() {
            "oneuptime"
        } else {
            release
        };
        let kc = if kubectl.is_empty() {
            "kubectl"
        } else {
            kubectl
        };
        let doc = if doctor.is_empty() {
            "oneuptime doctor --kubernetes"
        } else {
            doctor
        };
        let app_log = format!("{kc} -n {ns} logs deploy/{rel}-app --tail=200");
        Self {
            answer_seconds: 20,
            not_answering_fix: format!("Read the app pod's log: {app_log}. Then run {doc} again."),
            too_old_fix: format!("Upgrade OneUptime to the latest chart with helm upgrade, then run {doc} again."),
            key_refused: "OneUptime did not accept the ONEUPTIME_SECRET its own app pod runs with, so the doctor cannot ask it how it is: its pods run with different keys.".to_string(),
            key_refused_fix: format!("Restart the app so every pod runs with the same key: {kc} -n {ns} rollout restart deploy/{rel}-app. Then run {doc} again."),
            key_placeholder: "Could not ask OneUptime how it is: oneuptimeSecret (ONEUPTIME_SECRET in the app pod) is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller.".to_string(),
            key_placeholder_fix: format!("Set oneuptimeSecret in your Helm values to a long random value, such as the output of openssl rand -hex 32, or put one in the Secret that externalSecrets.oneuptimeSecret names. Then run helm upgrade, and {doc} again."),
            key_file_refused_fix: format!("Restart OneUptime's pods, so that each reads the file again: {kc} -n {ns} rollout restart deployment. Then run {doc} again."),
            key_file_fix: format!("Put a long random value, such as the output of openssl rand -hex 32, in the secret store that file comes from, and make it readable by the user OneUptime runs as. Then restart OneUptime's pods, which read the file only as they start: {kc} -n {ns} rollout restart deployment."),
            unreadable_fix: format!("Read the app pod's log: {app_log}."),
            unchecked_fix: format!("See Admin > OneUptime Health, and read the app pod's log: {app_log}"),
            products_set_by: "set by products.onThisServer in your Helm values (SERVER_PRODUCTS)".to_string(),
            products_unknown: "SERVER_PRODUCTS (products.onThisServer in your Helm values)".to_string(),
            products_unknown_fix: format!("Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run helm upgrade. See {PRODUCTS_GUIDE}"),
            ingestion_unneeded_fix: "set telemetry.disableIngestion: true in your Helm values, then run helm upgrade.".to_string(),
        }
    }
}

/// ServerFindings.js's `serverFindings`, with the Docker Compose words.
/// `key_file` is ONEUPTIME_SECRET_FILE in config.env.
pub fn server_findings(
    asked: Option<&Asked>,
    public_url: Option<&str>,
    key_file: &str,
) -> Vec<Finding> {
    server_findings_with_words(asked, public_url, &ServerWords::compose(key_file))
}

/// ServerFindings.js's `serverFindings`, with the caller's target words.
pub fn server_findings_with_words(
    asked: Option<&Asked>,
    public_url: Option<&str>,
    words: &ServerWords,
) -> Vec<Finding> {
    let answer = match asked {
        Some(Ok(answer)) => answer,
        _ => {
            let message = if matches!(asked, Some(Err(code)) if code == "ETIMEDOUT") {
                format!("OneUptime did not answer its own health check within {} seconds, so the doctor could not tell how its databases, migrations, queues and setup are. A datastore may be hanging.", words.answer_seconds)
            } else {
                format!("OneUptime did not answer its own health check ({}), so the doctor could not tell how its databases, migrations, queues and setup are.", answer_of(asked))
            };
            return vec![Finding::fix(
                "server-not-answering",
                message,
                words.not_answering_fix.clone(),
            )];
        }
    };
    let json = answer.json.as_ref();
    if answer.status == 404 {
        return vec![Finding::warn(
            "server-too-old",
            "This version of OneUptime cannot tell the doctor how its databases, migrations, queues and setup are.",
            words.too_old_fix.clone(),
        )];
    }
    if answer.status == 400 || answer.status == 401 {
        return vec![Finding::warn(
            "server-key-refused",
            words.key_refused.clone(),
            words.key_refused_fix.clone(),
        )];
    }
    let Some(json) = json.filter(|_| answer.status == 200) else {
        return vec![Finding::warn(
            "server-answer-unreadable",
            format!(
                "OneUptime could not say how its databases, migrations, queues and setup are ({}).",
                answer_of(asked)
            ),
            words.unreadable_fix.clone(),
        )];
    };
    answered_findings(json, public_url)
}

/// What JavaScript takes for true.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A value as a template literal shows it.
fn display_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn answered_findings(answer: &Value, public_url: Option<&str>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut notes = Vec::new();
    for entry in array_of(answer, "findings") {
        let sentence = text_of(entry, "sentence").filter(|text| !text.is_empty());
        let level = match text_of(entry, "level") {
            Some("fix") => Level::Fix,
            Some("warn") => Level::Warn,
            Some("info") => Level::Note,
            _ => continue,
        };
        let Some(sentence) = sentence else { continue };
        let fix = (level != Level::Note)
            .then(|| server_fix_of(entry, public_url))
            .flatten();
        let guide = server_guide_of(entry, fix.as_deref());
        let title = text_of(entry, "title").filter(|text| !text.is_empty());
        let mut made = Finding::new(
            text_of(entry, "id").unwrap_or_default(),
            level,
            format!(
                "{}{sentence}",
                title.map(|title| format!("{title}: ")).unwrap_or_default()
            ),
            fix,
        );
        made.component = title.map(str::to_string);
        made.details = array_of(entry, "details")
            .iter()
            .filter_map(Value::as_str)
            .filter(|line| !line.trim().is_empty())
            .map(|line| format!("- {}", line.trim()))
            .collect();
        made.from_server = true;
        made.sentence = Some(sentence.to_string());
        made.guide = guide;
        if level == Level::Note {
            notes.push(made);
        } else {
            findings.push(made);
        }
    }
    findings.extend(unchecked_notes_of(answer));
    if findings.is_empty() {
        let queues_checked = array_of(answer, "checked")
            .iter()
            .any(|check| check.as_str() == Some("queue-workers"));
        let runs_without_valkey = answer.pointer("/valkey/configured") == Some(&Value::Bool(false));
        let datastores = if runs_without_valkey {
            "PostgreSQL and ClickHouse"
        } else {
            "PostgreSQL, ClickHouse and Valkey"
        };
        let queues = if queues_checked {
            ", the queues are moving"
        } else {
            ""
        };
        findings.push(Finding::ok(
            "server-healthy",
            format!(
                "{datastores} answer, migrations are complete{queues} and the server is set up."
            ),
        ));
        if !queues_checked {
            findings.push(Finding::note("queue-workers-unchecked", "Whether a server takes jobs from the background queues could not be read: Valkey may not list its connections (CLIENT LIST), or OneUptime is older than this check."));
        }
    }
    let version = answer.get("version");
    let current = version
        .and_then(|version| text_of(version, "current"))
        .filter(|text| !text.is_empty());
    let update = version
        .and_then(|version| version.get("isUpdateAvailable"))
        .is_some_and(is_truthy);
    if let Some(current) = current.filter(|_| !update) {
        let latest = version
            .and_then(|version| version.get("latest"))
            .is_some_and(is_truthy);
        findings.push(Finding::ok(
            "version-current",
            if latest {
                format!("OneUptime {current}, the latest release.")
            } else {
                format!("OneUptime {current}.")
            },
        ));
    }
    findings.extend(notes);
    findings
}

fn product_list(products: &[Value]) -> String {
    let titles: Vec<String> = products
        .iter()
        .map(|entry| {
            text_of(entry, "title")
                .filter(|text| !text.is_empty())
                .or_else(|| text_of(entry, "product"))
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    if titles.len() > PRODUCTS_NAMED {
        format!(
            "{} and {} more",
            titles[..PRODUCTS_NAMED].join(", "),
            titles.len() - PRODUCTS_NAMED
        )
    } else {
        listed(&titles)
    }
}

/// ServerFindings.js's `productsFindings`, with the Docker Compose words.
pub fn products_findings(products: Option<&Value>, public_url: Option<&str>) -> Vec<Finding> {
    products_findings_with_words(products, public_url, &ServerWords::compose(""))
}

/// ServerFindings.js's `productsFindings`, with the caller's target words.
pub fn products_findings_with_words(
    products: Option<&Value>,
    public_url: Option<&str>,
    words: &ServerWords,
) -> Vec<Finding> {
    let Some(products) = products.filter(|value| value.is_object()) else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    let switched_off = array_of(products, "switchedOff");
    let off_by_ingestion = array_of(products, "offByIngestion");
    let unknown: Vec<&str> = array_of(products, "unknownNames")
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| !name.is_empty())
        .collect();
    let is_saved = text_of(products, "source") == Some("saved");
    if switched_off.is_empty() {
        findings.push(Finding::ok(
            "products-all-on",
            "Products: every product is switched on.",
        ));
    } else {
        let count = format!(
            "{} of {} on",
            products
                .get("onCount")
                .map(display_of)
                .unwrap_or_else(|| "undefined".to_string()),
            products
                .get("switchableCount")
                .map(display_of)
                .unwrap_or_else(|| "undefined".to_string())
        );
        let place = if is_saved {
            format!(
                "set in the Admin Dashboard{}",
                public_url
                    .map(|url| format!(" at {url}{PRODUCTS_ADMIN_PATH}"))
                    .unwrap_or_default()
            )
        } else {
            words.products_set_by.clone()
        };
        let preset = text_of(products, "presetTitle").filter(|text| !text.is_empty());
        findings.push(Finding::note(
            "products-switched-off",
            match preset {
                Some(preset) => format!("Products: {preset} ({count}), {place}."),
                None => format!(
                    "Products: {count}, {place}. Switched off: {}.",
                    product_list(switched_off)
                ),
            },
        ));
    }
    if !is_saved && !unknown.is_empty() {
        findings.push(Finding::warn(
            "products-unknown-names",
            format!(
                "{} names what OneUptime does not know, so it left {} out: {}.",
                words.products_unknown,
                if unknown.len() == 1 { "it" } else { "them" },
                unknown.join(", ")
            ),
            words.products_unknown_fix.clone(),
        ));
    }
    if products
        .get("isTelemetryIngestionStopped")
        .is_some_and(is_truthy)
        && !off_by_ingestion.is_empty()
    {
        findings.push(Finding::note(
            "telemetry-ingestion-stopped",
            format!(
                "Telemetry ingestion is stopped (DISABLE_TELEMETRY_INGESTION=true), so {} {} off for every project.",
                product_list(off_by_ingestion),
                if off_by_ingestion.len() == 1 { "is" } else { "are" }
            ),
        ));
    }
    if products
        .get("shouldSuggestStoppingIngestion")
        .is_some_and(is_truthy)
    {
        findings.push(Finding::note(
            "telemetry-ingestion-unneeded",
            format!(
                "Every telemetry product is switched off, but telemetry ingestion still runs. You can also stop it to save memory: {}",
                words.ingestion_unneeded_fix
            ),
        ));
    }
    findings
}

/// ChangedDefaults.js's `withoutFindingsSaid`: the server's findings that a
/// finding here says in their place, left out.
pub fn without_findings_said(asked: Option<Asked>, findings: &[Finding]) -> Option<Asked> {
    let said: Vec<&str> = findings
        .iter()
        .flat_map(|entry| entry.covers.iter().map(String::as_str))
        .collect();
    let Some(Ok(mut answer)) = asked else {
        return asked;
    };
    if let Some(list) = answer
        .json
        .as_mut()
        .and_then(|json| json.get_mut("findings"))
        .and_then(Value::as_array_mut)
    {
        list.retain(|entry| !text_of(entry, "id").is_some_and(|id| said.contains(&id)));
    }
    Some(Ok(answer))
}
