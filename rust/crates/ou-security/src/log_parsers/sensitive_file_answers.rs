//! What a site answered requests for a sensitive file, decided before the events are stored
//! (`SensitiveFileAnswers.ts`, #10912).
//!
//! A 2xx for a file that holds secrets is the file itself only if the site does not answer
//! every path with its own page: when two such requests got the same size of answer, that size
//! is the site's own page; when the site answers unknown paths with a 404, a size it has not
//! sent before is the file. A request still undecided is dropped, not stored. What a scan
//! learnt of each site is kept between scans (`SensitiveFileMemory`), as Node keeps it.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use super::js::js_trim;
use super::log_line::SECURITY_LOG_RESOURCE_ID_ATTRIBUTE;
use super::request_outcome::{read_status_code, SecurityEventRequestOutcome};
use super::sensitive_file_probe::{
    read_body_size, read_request_path_segments, SensitiveFileAnswer,
};
use super::web_attack::{
    outcome_for_sensitive_file, request_attributes, severity_for_sensitive_file, WebAttackKind,
    SENSITIVE_FILE_SERVED_LABEL, WEB_ATTACK_KIND_ATTRIBUTE, WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE,
};
use crate::normalized_event::NormalizedEvent;

const NOT_FOUND_STATUSES: [i32; 2] = [404, 410];

fn attribute_text(event: &NormalizedEvent, key: &str) -> String {
    match event.attributes.get(key) {
        Some(Value::String(text)) => js_trim(text).to_owned(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

fn answer_of(event: &NormalizedEvent) -> Option<SensitiveFileAnswer> {
    if attribute_text(event, WEB_ATTACK_KIND_ATTRIBUTE) != WebAttackKind::SensitiveFile.as_str() {
        return None;
    }

    SensitiveFileAnswer::parse(&attribute_text(event, WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE))
}

fn host_of(url: &str) -> String {
    let Some(scheme) = url.find("://").filter(|scheme| *scheme <= 10) else {
        return String::new();
    };
    let rest = &url[scheme + 3..];
    let end = ['/', '?', '#']
        .iter()
        .filter_map(|stop| rest.find(*stop))
        .min()
        .unwrap_or(rest.len());

    rest[..end].to_lowercase()
}

fn url_of(event: &NormalizedEvent) -> String {
    let url = attribute_text(event, request_attributes::URL);

    if url.is_empty() {
        event.target_resource.clone()
    } else {
        url
    }
}

/// `getSensitiveFileSiteKey`: the site a request was for - its log's record and the URL's host.
pub fn get_sensitive_file_site_key(event: &NormalizedEvent) -> String {
    format!(
        "{}|{}",
        attribute_text(event, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE),
        host_of(&url_of(event))
    )
}

/// `getSensitiveFileRequestPath`: the request's path, as it is compared.
pub fn get_sensitive_file_request_path(event: &NormalizedEvent) -> String {
    format!("/{}", read_request_path_segments(&url_of(event)).join("/"))
}

fn size_of(event: &NormalizedEvent) -> Option<f64> {
    let text = attribute_text(event, request_attributes::RESPONSE_BODY_SIZE);

    if text.is_empty() {
        None
    } else {
        read_body_size(&text)
    }
}

fn is_not_found(event: &NormalizedEvent) -> bool {
    NOT_FOUND_STATUSES.contains(&read_status_code(&attribute_text(
        event,
        request_attributes::STATUS_CODE,
    )))
}

fn size_key(size: f64) -> u64 {
    size as u64
}

#[derive(Default)]
struct SiteAnswers {
    paths_by_size: BTreeMap<u64, BTreeSet<String>>,
    refuses_unknown_paths: bool,
}

fn read_site_answers(events: &[NormalizedEvent]) -> BTreeMap<String, SiteAnswers> {
    let mut sites: BTreeMap<String, SiteAnswers> = BTreeMap::new();

    for event in events {
        let Some(answer) = answer_of(event) else {
            continue;
        };
        let site = sites.entry(get_sensitive_file_site_key(event)).or_default();

        if answer == SensitiveFileAnswer::Refused {
            if is_not_found(event) {
                site.refuses_unknown_paths = true;
            }

            continue;
        }

        if answer != SensitiveFileAnswer::Unconfirmed && answer != SensitiveFileAnswer::OwnPage {
            continue;
        }

        let Some(size) = size_of(event).filter(|size| *size > 0.0) else {
            continue;
        };

        site.paths_by_size
            .entry(size_key(size))
            .or_default()
            .insert(get_sensitive_file_request_path(event));
    }

    sites
}

/// How long a site's answers are remembered.
pub const SENSITIVE_FILE_MEMORY_IN_HOURS: i64 = 24;
const MEMORY_IN_MS: i64 = SENSITIVE_FILE_MEMORY_IN_HOURS * 60 * 60 * 1000;
/// How often a fact remembered again is worth writing.
pub const SENSITIVE_FILE_MEMORY_REFRESH_IN_MINUTES: i64 = 60;
const REFRESH_IN_MS: i64 = SENSITIVE_FILE_MEMORY_REFRESH_IN_MINUTES * 60 * 1000;
/// The most sites remembered.
pub const MAX_REMEMBERED_SITES: usize = 100;
/// The most own-page sizes remembered per site.
pub const MAX_REMEMBERED_OWN_PAGE_SIZES: usize = 4;
/// The most undecided answers remembered per site.
pub const MAX_REMEMBERED_UNDECIDED_ANSWERS: usize = 6;
/// The most served files remembered per site.
pub const MAX_REMEMBERED_SERVED_FILES: usize = 3;
/// The longest site key remembered.
pub const MAX_REMEMBERED_SITE_KEY_LENGTH: usize = 300;
/// The longest path remembered.
pub const MAX_REMEMBERED_PATH_LENGTH: usize = 200;
/// The most bytes the memory takes when written.
pub const MAX_SENSITIVE_FILE_MEMORY_BYTES: usize = 32 * 1024;
/// The memory's version.
pub const SENSITIVE_FILE_MEMORY_VERSION: i64 = 1;

/// What a scan remembers of one site (`SensitiveFileSiteMemory`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SensitiveFileSiteMemory {
    /// When it last answered an unknown path with a 404.
    pub not_found_at: Option<i64>,
    /// The sizes of its own page, and when each was last seen.
    pub own_page_sizes: BTreeMap<u64, i64>,
    /// Undecided answers by size, by path.
    pub undecided: BTreeMap<u64, BTreeMap<String, i64>>,
    /// Files it served by size, by path.
    pub served: BTreeMap<u64, BTreeMap<String, i64>>,
    /// When it was last seen.
    pub seen_at: i64,
}

/// What a scan remembers of the sites it read (`SensitiveFileMemory`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SensitiveFileMemory {
    /// Each site, by its key.
    pub sites: BTreeMap<String, SensitiveFileSiteMemory>,
    /// Now, in milliseconds.
    pub now: i64,
    /// Whether a fact worth writing was learnt.
    pub is_changed: bool,
}

/// `createSensitiveFileMemory`.
pub fn create_sensitive_file_memory(now_ms: i64) -> SensitiveFileMemory {
    SensitiveFileMemory {
        now: now_ms,
        ..SensitiveFileMemory::default()
    }
}

fn is_fresh(at: i64, now: i64) -> bool {
    at >= now - MEMORY_IN_MS
}

fn read_time(value: Option<&Value>, now: i64) -> Option<i64> {
    let value = value?.as_f64()?;

    if !value.is_finite() || value <= 0.0 {
        return None;
    }

    let at = (value.trunc() as i64).min(now);

    is_fresh(at, now).then_some(at)
}

fn read_remembered_size(value: Option<&Value>) -> Option<u64> {
    let value = value?.as_f64()?;

    (value.fract() == 0.0 && value > 0.0 && value <= 9_007_199_254_740_991.0)
        .then_some(value as u64)
}

fn read_remembered_path(value: Option<&Value>) -> Option<String> {
    let path = value?.as_str()?;

    (path.starts_with('/') && super::js::js_len(path) <= MAX_REMEMBERED_PATH_LENGTH)
        .then(|| path.to_owned())
}

fn read_entries(value: Option<&Value>) -> Vec<&Map<String, Value>> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn read_path_entries(value: Option<&Value>, now: i64) -> BTreeMap<u64, BTreeMap<String, i64>> {
    let mut by_size: BTreeMap<u64, BTreeMap<String, i64>> = BTreeMap::new();

    for entry in read_entries(value) {
        let (Some(size), Some(path), Some(at)) = (
            read_remembered_size(entry.get("size")),
            read_remembered_path(entry.get("path")),
            read_time(entry.get("at"), now),
        ) else {
            continue;
        };
        let paths = by_size.entry(size).or_default();
        let kept = paths.get(&path).copied().unwrap_or(0).max(at);
        paths.insert(path, kept);
    }

    by_size
}

fn latest_of(site: &SensitiveFileSiteMemory) -> i64 {
    let mut latest = site.not_found_at.unwrap_or(0);

    for at in site.own_page_sizes.values() {
        latest = latest.max(*at);
    }

    for by_size in [&site.undecided, &site.served] {
        for paths in by_size.values() {
            for at in paths.values() {
                latest = latest.max(*at);
            }
        }
    }

    latest
}

fn has_facts(site: &SensitiveFileSiteMemory) -> bool {
    site.not_found_at.is_some()
        || !site.own_page_sizes.is_empty()
        || !site.undecided.is_empty()
        || !site.served.is_empty()
}

fn read_site_memory(value: &Value, now: i64) -> Option<SensitiveFileSiteMemory> {
    let body = value.as_object()?;
    let mut site = SensitiveFileSiteMemory {
        not_found_at: read_time(body.get("notFoundAt"), now),
        ..SensitiveFileSiteMemory::default()
    };

    for entry in read_entries(body.get("ownPage")) {
        if let (Some(size), Some(at)) = (
            read_remembered_size(entry.get("size")),
            read_time(entry.get("at"), now),
        ) {
            let kept = site.own_page_sizes.get(&size).copied().unwrap_or(0).max(at);
            site.own_page_sizes.insert(size, kept);
        }
    }

    site.undecided = read_path_entries(body.get("undecided"), now);
    site.served = read_path_entries(body.get("served"), now);
    site.seen_at = read_time(body.get("seenAt"), now).unwrap_or_else(|| latest_of(&site));

    has_facts(&site).then_some(site)
}

fn is_remembered_site_key(key: &str) -> bool {
    super::js::js_len(key) <= MAX_REMEMBERED_SITE_KEY_LENGTH
        && key.find('|').is_some_and(|at| at > 0)
}

/// `readSensitiveFileMemory`: the memory as a scan's result kept it.
pub fn read_sensitive_file_memory(value: Option<&Value>, now_ms: i64) -> SensitiveFileMemory {
    let mut memory = create_sensitive_file_memory(now_ms);
    let Some(body) = value.and_then(Value::as_object) else {
        return memory;
    };

    if body.get("version").and_then(Value::as_f64) != Some(SENSITIVE_FILE_MEMORY_VERSION as f64) {
        return memory;
    }

    let Some(sites) = body.get("sites").and_then(Value::as_object) else {
        return memory;
    };

    for (key, site_value) in sites {
        if !is_remembered_site_key(key) {
            continue;
        }

        if let Some(site) = read_site_memory(site_value, memory.now) {
            memory.sites.insert(key.clone(), site);
        }
    }

    memory
}

fn write_path_entries(
    by_size: &BTreeMap<u64, BTreeMap<String, i64>>,
    now: i64,
    limit: usize,
) -> Vec<Value> {
    let mut entries: Vec<(u64, &String, i64)> = Vec::new();

    for (size, paths) in by_size {
        for (path, at) in paths {
            if is_fresh(*at, now) {
                entries.push((*size, path, *at));
            }
        }
    }

    entries.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)).then(a.1.cmp(b.1)));

    entries
        .into_iter()
        .take(limit)
        .map(|(size, path, at)| json!({ "size": size, "path": path, "at": at }))
        .collect()
}

fn write_site_memory(site: &SensitiveFileSiteMemory, now: i64) -> Option<Map<String, Value>> {
    let mut body = Map::new();

    if let Some(not_found_at) = site.not_found_at.filter(|at| is_fresh(*at, now)) {
        body.insert("notFoundAt".to_owned(), json!(not_found_at));
    }

    let mut own: Vec<(u64, i64)> = site
        .own_page_sizes
        .iter()
        .filter(|(_, at)| is_fresh(**at, now))
        .map(|(size, at)| (*size, *at))
        .collect();
    own.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let own_page: Vec<Value> = own
        .into_iter()
        .take(MAX_REMEMBERED_OWN_PAGE_SIZES)
        .map(|(size, at)| json!({ "size": size, "at": at }))
        .collect();
    let undecided = write_path_entries(&site.undecided, now, MAX_REMEMBERED_UNDECIDED_ANSWERS);
    let served = write_path_entries(&site.served, now, MAX_REMEMBERED_SERVED_FILES);

    if !own_page.is_empty() {
        body.insert("ownPage".to_owned(), Value::Array(own_page));
    }

    if !undecided.is_empty() {
        body.insert("undecided".to_owned(), Value::Array(undecided));
    }

    if !served.is_empty() {
        body.insert("served".to_owned(), Value::Array(served));
    }

    if body.is_empty() {
        return None;
    }

    body.insert("seenAt".to_owned(), json!(site.seen_at));

    Some(body)
}

/// `writeSensitiveFileMemory`: the memory as a scan's result keeps it, most recent sites first,
/// within `MAX_SENSITIVE_FILE_MEMORY_BYTES`.
pub fn write_sensitive_file_memory(memory: &SensitiveFileMemory) -> Value {
    let mut kept: Vec<(&String, &SensitiveFileSiteMemory)> = memory
        .sites
        .iter()
        .filter(|(key, _)| is_remembered_site_key(key))
        .collect();
    kept.sort_by(|a, b| b.1.seen_at.cmp(&a.1.seen_at).then(a.0.cmp(b.0)));

    let mut sites = Map::new();
    let mut bytes = json!({ "version": SENSITIVE_FILE_MEMORY_VERSION, "sites": {} })
        .to_string()
        .len();
    let mut count = 0;

    for (key, site) in kept {
        if count >= MAX_REMEMBERED_SITES {
            break;
        }

        let Some(body) = write_site_memory(site, memory.now) else {
            continue;
        };
        let site_bytes = format!(
            "{}:{}",
            Value::String(key.clone()),
            Value::Object(body.clone())
        )
        .len()
            + usize::from(count > 0);

        if bytes + site_bytes > MAX_SENSITIVE_FILE_MEMORY_BYTES {
            break;
        }

        sites.insert(key.clone(), Value::Object(body));
        bytes += site_bytes;
        count += 1;
    }

    json!({ "version": SENSITIVE_FILE_MEMORY_VERSION, "sites": sites })
}

/// `mergeSensitiveFileMemory`: what another scan learnt, into this memory.
pub fn merge_sensitive_file_memory(into: &mut SensitiveFileMemory, from: &SensitiveFileMemory) {
    for (key, site) in &from.sites {
        let Some(into_site) = into.sites.get_mut(key) else {
            into.sites.insert(key.clone(), site.clone());
            continue;
        };

        if let Some(at) = site.not_found_at {
            if into_site.not_found_at.is_none_or(|existing| at > existing) {
                into_site.not_found_at = Some(at);
            }
        }

        for (size, at) in &site.own_page_sizes {
            let kept = into_site
                .own_page_sizes
                .get(size)
                .copied()
                .unwrap_or(0)
                .max(*at);
            into_site.own_page_sizes.insert(*size, kept);
        }

        for (into_paths, from_paths) in [
            (&mut into_site.undecided, &site.undecided),
            (&mut into_site.served, &site.served),
        ] {
            for (size, paths) in from_paths {
                let entry = into_paths.entry(*size).or_default();

                for (path, at) in paths {
                    let kept = entry.get(path).copied().unwrap_or(0).max(*at);
                    entry.insert(path.clone(), kept);
                }
            }
        }

        into_site.seen_at = into_site.seen_at.max(site.seen_at);
    }
}

/// `isSensitiveFileMemoryNeeded`: whether any event is still undecided.
pub fn is_sensitive_file_memory_needed(events: &[NormalizedEvent]) -> bool {
    events
        .iter()
        .any(|event| answer_of(event) == Some(SensitiveFileAnswer::Unconfirmed))
}

fn time_of(event: &NormalizedEvent, now: i64) -> i64 {
    event.time.timestamp_millis().min(now)
}

fn move_on(previous: Option<i64>, at: i64) -> bool {
    previous.is_none_or(|previous| at - previous >= REFRESH_IN_MS)
}

fn remember_path(
    by_size: &mut BTreeMap<u64, BTreeMap<String, i64>>,
    size: u64,
    path: &str,
    at: i64,
) -> bool {
    let paths = by_size.entry(size).or_default();
    let previous = paths.get(path).copied();

    if previous.is_some_and(|previous| previous >= at) {
        return false;
    }

    paths.insert(path.to_owned(), at);

    move_on(previous, at)
}

fn remember_own_page_size(site: &mut SensitiveFileSiteMemory, size: u64, at: i64) -> bool {
    let previous = site.own_page_sizes.get(&size).copied();

    if previous.is_some_and(|previous| previous >= at) {
        return false;
    }

    site.own_page_sizes.insert(size, at);

    move_on(previous, at)
}

enum RememberedFact {
    NotFound,
    OwnPage(u64),
    Served(u64, String),
    Undecided(u64, String),
}

fn read_fact(event: &NormalizedEvent, answer: SensitiveFileAnswer) -> Option<RememberedFact> {
    if answer == SensitiveFileAnswer::Refused {
        return is_not_found(event).then_some(RememberedFact::NotFound);
    }

    let size = size_of(event).filter(|size| *size > 0.0)?;

    if answer == SensitiveFileAnswer::Empty {
        return None;
    }

    if answer == SensitiveFileAnswer::OwnPage {
        return Some(RememberedFact::OwnPage(size_key(size)));
    }

    let path = get_sensitive_file_request_path(event);

    if super::js::js_len(&path) > MAX_REMEMBERED_PATH_LENGTH {
        return None;
    }

    Some(if answer == SensitiveFileAnswer::File {
        RememberedFact::Served(size_key(size), path)
    } else {
        RememberedFact::Undecided(size_key(size), path)
    })
}

fn remember_fact(site: &mut SensitiveFileSiteMemory, fact: RememberedFact, at: i64) -> bool {
    match fact {
        RememberedFact::NotFound => {
            let previous = site.not_found_at;

            if previous.is_some_and(|previous| previous >= at) {
                return false;
            }

            site.not_found_at = Some(at);

            move_on(previous, at)
        }
        RememberedFact::OwnPage(size) => remember_own_page_size(site, size, at),
        RememberedFact::Served(size, path) => remember_path(&mut site.served, size, &path, at),
        RememberedFact::Undecided(size, path) => {
            let is_new = remember_path(&mut site.undecided, size, &path, at);

            if site.undecided.get(&size).map_or(0, BTreeMap::len) >= 2 {
                return remember_own_page_size(site, size, at) || is_new;
            }

            is_new
        }
    }
}

fn remember_sensitive_file_answers(memory: &mut SensitiveFileMemory, events: &[NormalizedEvent]) {
    for event in events {
        let Some(answer) = answer_of(event) else {
            continue;
        };
        let key = get_sensitive_file_site_key(event);

        if !is_remembered_site_key(&key) {
            continue;
        }

        let at = time_of(event, memory.now);

        if !is_fresh(at, memory.now) {
            continue;
        }

        let Some(fact) = read_fact(event, answer) else {
            continue;
        };
        let site = memory
            .sites
            .entry(key)
            .or_insert_with(|| SensitiveFileSiteMemory {
                seen_at: at,
                ..SensitiveFileSiteMemory::default()
            });
        site.seen_at = site.seen_at.max(at);

        if remember_fact(site, fact, at) {
            memory.is_changed = true;
        }
    }
}

struct RememberedAnswers {
    not_found: bool,
    own_page_sizes: BTreeSet<u64>,
    undecided_paths_by_size: BTreeMap<u64, BTreeSet<String>>,
    served_paths_by_size: BTreeMap<u64, BTreeSet<String>>,
}

fn fresh_paths(
    by_size: &BTreeMap<u64, BTreeMap<String, i64>>,
    now: i64,
) -> BTreeMap<u64, BTreeSet<String>> {
    let mut fresh: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();

    for (size, paths) in by_size {
        for (path, at) in paths {
            if is_fresh(*at, now) {
                fresh.entry(*size).or_default().insert(path.clone());
            }
        }
    }

    fresh
}

fn read_remembered(memory: Option<&SensitiveFileMemory>, key: &str) -> Option<RememberedAnswers> {
    let memory = memory?;
    let site = memory.sites.get(key)?;

    if !is_remembered_site_key(key) {
        return None;
    }

    Some(RememberedAnswers {
        not_found: site.not_found_at.is_some_and(|at| is_fresh(at, memory.now)),
        own_page_sizes: site
            .own_page_sizes
            .iter()
            .filter(|(_, at)| is_fresh(**at, memory.now))
            .map(|(size, _)| *size)
            .collect(),
        undecided_paths_by_size: fresh_paths(&site.undecided, memory.now),
        served_paths_by_size: fresh_paths(&site.served, memory.now),
    })
}

fn own_page_sizes_of(
    site: Option<&SiteAnswers>,
    remembered: Option<&RememberedAnswers>,
) -> BTreeSet<u64> {
    let mut sizes: BTreeSet<u64> = remembered
        .map(|r| r.own_page_sizes.clone())
        .unwrap_or_default();
    let mut paths_by_size: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();

    for source in [
        site.map(|s| &s.paths_by_size),
        remembered.map(|r| &r.undecided_paths_by_size),
    ]
    .into_iter()
    .flatten()
    {
        for (size, paths) in source {
            paths_by_size
                .entry(*size)
                .or_default()
                .extend(paths.iter().cloned());
        }
    }

    for (size, paths) in paths_by_size {
        if paths.len() >= 2 {
            sizes.insert(size);
        }
    }

    sizes
}

fn decide_unconfirmed(
    event: &NormalizedEvent,
    site: Option<&SiteAnswers>,
    remembered: Option<&RememberedAnswers>,
) -> SensitiveFileAnswer {
    let Some(size) = size_of(event).filter(|size| *size > 0.0) else {
        return SensitiveFileAnswer::Unconfirmed;
    };

    if site.is_none() && remembered.is_none() {
        return SensitiveFileAnswer::Unconfirmed;
    }

    let own_page_sizes = own_page_sizes_of(site, remembered);
    let size = size_key(size);

    if own_page_sizes.contains(&size) {
        return SensitiveFileAnswer::OwnPage;
    }

    let refuses_unknown_paths =
        site.is_some_and(|s| s.refuses_unknown_paths) || remembered.is_some_and(|r| r.not_found);

    if !refuses_unknown_paths || !own_page_sizes.is_empty() {
        return SensitiveFileAnswer::Unconfirmed;
    }

    let path = get_sensitive_file_request_path(event);

    if remembered
        .and_then(|r| r.served_paths_by_size.get(&size))
        .is_some_and(|served| served.iter().any(|served| *served != path))
    {
        return SensitiveFileAnswer::Unconfirmed;
    }

    SensitiveFileAnswer::File
}

fn say_answer(event: &mut NormalizedEvent, answer: SensitiveFileAnswer) {
    event.attributes.insert(
        WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE.to_owned(),
        Value::String(answer.as_str().to_owned()),
    );

    let severity = severity_for_sensitive_file(answer);
    event.severity_name = severity.as_str().to_owned();
    event.severity_id = severity.id();

    if answer == SensitiveFileAnswer::File {
        let probe_label = WebAttackKind::SensitiveFile.label();

        if let Some(rest) = event.message.strip_prefix(probe_label) {
            event.message = format!("{SENSITIVE_FILE_SERVED_LABEL}{rest}");
        }
    }
}

fn say_outcome(event: &mut NormalizedEvent, answer: SensitiveFileAnswer) {
    let current = event
        .request_outcome
        .as_deref()
        .and_then(SecurityEventRequestOutcome::parse);

    if matches!(
        current,
        Some(SecurityEventRequestOutcome::Errored)
            | Some(SecurityEventRequestOutcome::ReachedDatabase)
    ) {
        return;
    }

    if let Some(outcome) = outcome_for_sensitive_file(answer, current) {
        event.request_outcome = Some(outcome.as_str().to_owned());
    }
}

/// `keepSensitiveFileOutcomes`: a request answered with the site's own page or nothing was
/// turned away, whatever its trace says - after the trace's own outcome is read.
pub fn keep_sensitive_file_outcomes(events: &mut [NormalizedEvent]) {
    for event in events.iter_mut() {
        if let Some(answer) = answer_of(event) {
            say_outcome(event, answer);
        }
    }
}

/// `judgeSensitiveFileAnswers`: each undecided answer decided by what the same scan - and
/// `memory`, what earlier scans - learnt of its site; one still undecided is left out. With a
/// memory, what this scan learnt is remembered.
pub fn judge_sensitive_file_answers(
    mut events: Vec<NormalizedEvent>,
    memory: Option<&mut SensitiveFileMemory>,
) -> Vec<NormalizedEvent> {
    if !events.iter().any(|event| answer_of(event).is_some()) {
        return events;
    }

    let sites = read_site_answers(&events);
    let mut keep: Vec<bool> = Vec::with_capacity(events.len());

    for event in events.iter_mut() {
        let mut answer = answer_of(event);

        if answer == Some(SensitiveFileAnswer::Unconfirmed) {
            let key = get_sensitive_file_site_key(event);
            let remembered = read_remembered(memory.as_deref(), &key);
            let decided = decide_unconfirmed(event, sites.get(&key), remembered.as_ref());

            if decided == SensitiveFileAnswer::Unconfirmed {
                keep.push(false);
                continue;
            }

            say_answer(event, decided);
            answer = Some(decided);
        }

        if let Some(answer) = answer {
            say_outcome(event, answer);
        }

        keep.push(true);
    }

    if let Some(memory) = memory {
        remember_sensitive_file_answers(memory, &events);
    }

    events
        .into_iter()
        .zip(keep)
        .filter_map(|(event, keep)| keep.then_some(event))
        .collect()
}
