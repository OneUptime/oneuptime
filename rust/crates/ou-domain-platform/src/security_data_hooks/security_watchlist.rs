//! `SecurityWatchlist` model hooks (`SecurityWatchlistService.ts`): a project's watchlists, each
//! checked as the form checks it (`getSecurityWatchlistProblem`), its name unique in the project
//! whatever the case, at most [`SECURITY_WATCHLISTS_PER_PROJECT_MAX`] of them.
//!
//! Rules, Security Events monitors and hunts read a list by its name, so a list one of them reads
//! keeps it: it is neither renamed nor deleted while one names it, and the refusal says which
//! (`SecurityWatchlists.findReaders`). What a list holds and where its values come from are
//! chosen when it is created; a list that follows a feed may follow another feed, and a list read
//! from an address may be read from another, on another schedule - read again within a minute.

use super::common::{date_text, id_of, now, select, table, text_of};
use crate::security_hunts::search::get_watchlist_names;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_security::log_parsers::js::js_trim;
use ou_security::sigma::watchlists::{is_watchlist_name, name_key, yaml_references};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use url::Url;
use uuid::Uuid;

/// The most watchlists one project keeps.
pub const SECURITY_WATCHLISTS_PER_PROJECT_MAX: u32 = 200;
/// The longest name (`SECURITY_WATCHLIST_NAME_MAX_LENGTH`).
const NAME_MAX_LENGTH: usize = 50;
/// The longest description (`SECURITY_WATCHLIST_DESCRIPTION_MAX_LENGTH`).
const DESCRIPTION_MAX_LENGTH: usize = 500;
/// The longest address a list is read from (`SECURITY_WATCHLIST_IMPORT_URL_MAX_LENGTH`).
const IMPORT_URL_MAX_LENGTH: usize = 500;
/// The most rows one read takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// Values the team adds by hand or imports (`SecurityWatchlistSource.Values`).
const SOURCE_VALUES: &str = "Values";
/// A threat intel feed's active indicators of the list's kind.
const SOURCE_FEED: &str = "Threat Intel Feed";
/// A file at an https address, read again on a schedule.
const SOURCE_URL: &str = "URL";
/// Where a list's values come from (`SECURITY_WATCHLIST_SOURCES`).
const SOURCES: [&str; 3] = [SOURCE_VALUES, SOURCE_FEED, SOURCE_URL];
/// How often a list read from an address reads it (`SECURITY_WATCHLIST_IMPORT_SCHEDULES`).
const SCHEDULES: [&str; 3] = ["Every Hour", "Every 6 Hours", "Every Day"];
/// What a new list read from an address does unless it says otherwise.
const DEFAULT_SCHEDULE: &str = "Every Hour";
/// What a list can hold (`SECURITY_WATCHLIST_ENTITY_TYPES`).
pub(super) const ENTITY_TYPES: [&str; 8] = [
    "User",
    "Host",
    "IP Address",
    "File Hash",
    "Domain",
    "URL",
    "Process",
    "Other",
];
/// The kinds a list can take from a threat intel feed (`SECURITY_WATCHLIST_FEED_ENTITY_TYPES`).
const FEED_ENTITY_TYPES: [&str; 4] = ["IP Address", "File Hash", "Domain", "URL"];
/// The monitors that read lists (`MonitorType.SecurityEvents`).
const SECURITY_EVENTS_MONITOR: &str = "Security Events";
/// A list's feed, under its id column and its relation.
const FEED_KEYS: [&str; 2] = ["threatIntelFeedId", "threatIntelFeed"];

/// The words of the rules the form and the API share (`SECURITY_WATCHLIST_MESSAGES`).
pub mod messages {
    /// A list with no name.
    pub const ENTER_NAME: &str = "Enter a name, such as vip_users.";
    /// A name too long.
    pub const NAME_TOO_LONG: &str = "A name is at most 50 characters.";
    /// A name of other characters.
    pub const NAME_CHARACTERS: &str =
        "Use letters, digits and underscores, starting with a letter, such as vip_users.";
    /// A list of no kind of the form's.
    pub const CHOOSE_ENTITY_TYPE: &str = "Choose what the watchlist holds.";
    /// A description too long.
    pub const DESCRIPTION_TOO_LONG: &str = "A description is at most 500 characters.";
    /// A list whose values come from nowhere the form offers.
    pub const CHOOSE_SOURCE: &str = "Choose where the values come from.";
    /// A list of a kind no feed carries, following a feed.
    pub const FEED_KINDS: &str = "A threat intel feed carries IP addresses, file hashes, domains and URLs. Keep a list of anything else by hand.";
    /// A list following no feed.
    pub const CHOOSE_FEED: &str = "Choose the threat intel feed to follow.";
    /// A list read from no address.
    pub const ENTER_URL: &str = "Enter the https address of the file to read.";
    /// An address that is not one.
    pub const URL_NOT_AN_ADDRESS: &str = "Enter a whole address, with https and the host name.";
    /// An address that is not https.
    pub const URL_NOT_HTTPS: &str = "The address starts with https.";
    /// An address holding a user name or password.
    pub const URL_HAS_CREDENTIALS: &str = "The address holds no user name or password: everyone who can read the list can read its address.";
    /// An address too long.
    pub const URL_TOO_LONG: &str = "An address is at most 500 characters.";
    /// A schedule of none of the three.
    pub const CHOOSE_SCHEDULE: &str = "Choose how often the file is read.";
    /// A project with all the lists it may keep.
    pub const TOO_MANY: &str =
        "A project keeps at most 200 watchlists. Delete the ones no rule reads any more.";
    /// An address or schedule written to a list not read from one.
    pub const READS_NO_URL: &str = "Only a watchlist read from an address reads one. To read a list from an address, create a watchlist that does.";
    /// A feed written to a list read from an address.
    pub const URL_FOLLOWS_NO_FEED: &str = "This watchlist is read from an address, so it follows no feed. To follow a feed, create a watchlist that does.";
    /// A feed written to a list kept by hand.
    pub const VALUES_FOLLOW_NO_FEED: &str = "This watchlist keeps its own values, so it follows no feed. To follow a feed, create a watchlist that does.";
    /// One update giving several lists one name.
    pub const RENAME_ONE_AT_A_TIME: &str =
        "Two watchlists cannot have the same name. Rename one at a time.";
}

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// JavaScript's `!value`: absent, `null`, `false`, `0` or empty text.
fn is_falsy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_none_or(|n| n == 0.0 || n.is_nan()),
        Some(_) => false,
    }
}

/// A length as JavaScript counts it.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `normalizeSecurityWatchlistName`: a name as stored, trimmed; anything but text is no name.
fn normalize_name(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|name| js_trim(name).to_string())
        .unwrap_or_default()
}

/// `getSecurityWatchlistNameKey`: what two spellings of one name share.
fn key_of(value: Option<&Value>) -> String {
    normalize_name(value).to_lowercase()
}

/// `getSecurityWatchlistNameProblem`.
fn name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some(messages::ENTER_NAME);
    }
    if js_length(name) > NAME_MAX_LENGTH {
        return Some(messages::NAME_TOO_LONG);
    }
    let mut chars = name.chars();
    let is_name = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    (!is_name).then_some(messages::NAME_CHARACTERS)
}

/// `normalizeSecurityWatchlistImportUrl`: an address as stored, trimmed.
pub(crate) fn normalize_import_url(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|url| js_trim(url).to_string())
        .unwrap_or_default()
}

/// `getSecurityWatchlistImportUrlProblem`: a whole https address with no user name or password,
/// at most 500 characters. Whether OneUptime may reach it is said when it is read.
pub(crate) fn import_url_problem(url: &str) -> Option<&'static str> {
    if url.is_empty() {
        return Some(messages::ENTER_URL);
    }
    if js_length(url) > IMPORT_URL_MAX_LENGTH {
        return Some(messages::URL_TOO_LONG);
    }
    let Ok(parsed) = Url::parse(url) else {
        return Some(messages::URL_NOT_AN_ADDRESS);
    };
    if parsed.scheme() != "https" {
        return Some(messages::URL_NOT_HTTPS);
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Some(messages::URL_NOT_AN_ADDRESS);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Some(messages::URL_HAS_CREDENTIALS);
    }
    None
}

/// `isSecurityWatchlistImportSchedule`.
fn is_schedule(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|schedule| SCHEDULES.contains(&schedule))
}

/// A list as the shared rules check it (`SecurityWatchlistShape`).
struct Shape<'a> {
    name: &'a str,
    entity_type: Option<&'a Value>,
    description: Option<&'a Value>,
    source: &'a Value,
    feed_id: Option<&'a str>,
    import_url: Option<&'a Value>,
    import_schedule: Option<&'a Value>,
}

/// `getSecurityWatchlistProblem`: the first problem of a list, in the form's words.
fn problem_of(list: &Shape<'_>) -> Option<&'static str> {
    if let Some(problem) = name_problem(list.name) {
        return Some(problem);
    }
    let entity_type = list
        .entity_type
        .and_then(Value::as_str)
        .filter(|kind| ENTITY_TYPES.contains(kind));
    if entity_type.is_none() {
        return Some(messages::CHOOSE_ENTITY_TYPE);
    }
    if list
        .description
        .and_then(Value::as_str)
        .is_some_and(|description| js_length(js_trim(description)) > DESCRIPTION_MAX_LENGTH)
    {
        return Some(messages::DESCRIPTION_TOO_LONG);
    }
    let Some(source) = list
        .source
        .as_str()
        .filter(|source| SOURCES.contains(source))
    else {
        return Some(messages::CHOOSE_SOURCE);
    };
    if source == SOURCE_FEED {
        if entity_type.is_some_and(|kind| !FEED_ENTITY_TYPES.contains(&kind)) {
            return Some(messages::FEED_KINDS);
        }
        if list.feed_id.is_none_or(str::is_empty) {
            return Some(messages::CHOOSE_FEED);
        }
    }
    if source == SOURCE_URL {
        if let Some(problem) = import_url_problem(&normalize_import_url(list.import_url)) {
            return Some(problem);
        }
        if !is_falsy(list.import_schedule) && !is_schedule(list.import_schedule) {
            return Some(messages::CHOOSE_SCHEDULE);
        }
    }
    None
}

/// `getWrittenThreatIntelFeedId`: the feed a write names, under its id column or the relation a
/// form's dropdown sends; `None` when it names none, `Some(None)` when it clears it.
fn written_feed_id(data: &PgRow) -> Option<Option<String>> {
    let value = data
        .get("threatIntelFeedId")
        .or_else(|| data.get("threatIntelFeed"))?;
    Some(relation_id::read(value))
}

/// What reads a list by its name (`WatchlistReaderKind`), as a refusal calls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReaderKind {
    Rule,
    Monitor,
    Hunt,
}

impl ReaderKind {
    fn word(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Monitor => "monitor",
            Self::Hunt => "hunt",
        }
    }
}

/// A rule, monitor or hunt that reads a list by its name (`WatchlistReader`).
#[derive(Debug, Clone)]
struct Reader {
    kind: ReaderKind,
    name: String,
}

/// `describeWatchlistReaders`: each reader by name and what it is, the first three, then how
/// many more.
fn describe_readers(readers: &[Reader]) -> String {
    let names: Vec<String> = readers
        .iter()
        .map(|reader| {
            let kind = reader.kind.word();
            if reader.name.is_empty() {
                format!("a {kind} with no name ({kind})")
            } else {
                format!("{} ({kind})", reader.name)
            }
        })
        .collect();
    if names.len() <= 3 {
        return names.join(", ");
    }
    format!("{} and {} more", names[..3].join(", "), names.len() - 3)
}

/// `unwrap` of `MonitorStepsReferenceExtractor`: an object, or the object its `value` holds.
fn unwrap_object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    let object = value?.as_object()?;
    match object.get("value") {
        Some(Value::Object(inner)) => Some(inner),
        _ => Some(object),
    }
}

/// `MonitorStepsReferenceExtractor.extractWatchlistNames`: the lists a Security Events
/// monitor's steps filter on, each once, as first written.
pub(crate) fn monitor_watchlist_names(monitor_steps: Option<&Value>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let Some(root) = unwrap_object(monitor_steps) else {
        return names;
    };
    let steps = root
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for step in steps {
        let Some(monitor) = unwrap_object(Some(step))
            .and_then(|step| unwrap_object(step.get("securityEventsMonitor")))
        else {
            continue;
        };
        let filters = monitor
            .get("watchlistFilters")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for filter in filters.iter().filter_map(Value::as_object) {
            let name = normalize_name(filter.get("watchlist"));
            let key = name.to_lowercase();
            if !is_watchlist_name(&name) || name.is_empty() || seen.contains(&key) {
                continue;
            }
            seen.push(key);
            names.push(name);
        }
    }
    names
}

/// The project's rows of `table_name`, read as OneUptime, oldest first.
async fn project_rows(
    ctx: &HookContext<'_>,
    table_name: &str,
    mut query: Map<String, Value>,
    project_id: &str,
    columns: &[&str],
) -> Result<Vec<PgRow>, DbError> {
    query.insert("projectId".to_string(), json!(project_id));
    let by_id = Map::from_iter([("_id".to_string(), json!("ASC"))]);
    Ok(ctx
        .service
        .find_by(
            table(table_name)?,
            query,
            Some(&select(columns)),
            Some(&by_id),
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows)
}

/// `SecurityWatchlists.findReaders`: what reads each of the project's lists by name, by the key
/// of the name - its detection rules, its Security Events monitors and its hunts, each kind in
/// the order it was made.
async fn find_readers(
    ctx: &HookContext<'_>,
    project_id: &str,
) -> Result<BTreeMap<String, Vec<Reader>>, DbError> {
    let mut readers: BTreeMap<String, Vec<Reader>> = BTreeMap::new();
    let mut add = |list: &str, kind: ReaderKind, row: &PgRow| {
        readers.entry(name_key(list)).or_default().push(Reader {
            kind,
            name: text_of(row, "name").unwrap_or_default().to_string(),
        });
    };
    let rules = project_rows(
        ctx,
        "DetectionRule",
        Map::new(),
        project_id,
        &["_id", "name", "sigmaRuleYaml"],
    )
    .await?;
    for rule in &rules {
        for (key, _) in yaml_references(text_of(rule, "sigmaRuleYaml").unwrap_or_default()) {
            add(&key, ReaderKind::Rule, rule);
        }
    }
    let monitors = project_rows(
        ctx,
        "Monitor",
        Map::from_iter([("monitorType".to_string(), json!(SECURITY_EVENTS_MONITOR))]),
        project_id,
        &["_id", "name", "monitorSteps"],
    )
    .await?;
    for monitor in &monitors {
        for list in monitor_watchlist_names(monitor.get("monitorSteps")) {
            add(&list, ReaderKind::Monitor, monitor);
        }
    }
    let hunts = project_rows(
        ctx,
        "SecurityHunt",
        Map::new(),
        project_id,
        &["_id", "name", "searchQuery"],
    )
    .await?;
    for hunt in &hunts {
        for list in get_watchlist_names(text_of(hunt, "searchQuery")) {
            add(&list, ReaderKind::Hunt, hunt);
        }
    }
    Ok(readers)
}

/// What a create carries to the moment it is permitted: that the list is read from its address
/// within a minute.
struct ReadsAgain;

/// Where an update carries the same to the moment it is permitted: only this hook writes it,
/// never the request.
const READS_AGAIN_KEY: &str = "__ou_security_watchlist_reads_again";

/// Model hooks for `SecurityWatchlist` (`SecurityWatchlistService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SecurityWatchlistHooks;

impl SecurityWatchlistHooks {
    /// `assertFeedFollowable`: the feed a list follows is there (the project's reference check
    /// holds it to the project).
    async fn assert_feed_followable(ctx: &HookContext<'_>, feed_id: &str) -> Result<(), DbError> {
        let feed = match Uuid::parse_str(js_trim(feed_id)) {
            Ok(id) => {
                ctx.service
                    .find_one_by_id(
                        table("ThreatIntelFeed")?,
                        id,
                        Some(&select(&["_id"])),
                        &InteractionProps::root(),
                    )
                    .await?
            }
            Err(_) => None,
        };
        feed.map(|_| ())
            .ok_or_else(|| bad_data(messages::CHOOSE_FEED))
    }

    /// `assertProjectHasRoom`.
    async fn assert_project_has_room(
        ctx: &HookContext<'_>,
        project_id: &str,
    ) -> Result<(), DbError> {
        let counted = ctx
            .service
            .count_by(
                ctx.table,
                Map::from_iter([("projectId".to_string(), json!(project_id))]),
                None,
                &InteractionProps::root(),
                false,
            )
            .await?;
        if counted.count >= u64::from(SECURITY_WATCHLISTS_PER_PROJECT_MAX) {
            return Err(bad_data(messages::TOO_MANY));
        }
        Ok(())
    }

    /// `checkWrittenImport`: only a list read from an address reads one, and it always has a
    /// whole https address and a schedule it can keep. Whether the update reads the list again.
    async fn check_written_import(
        ctx: &HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<bool, DbError> {
        let writes_url = update_by.data.contains_key("importUrl");
        let writes_schedule = update_by.data.contains_key("importSchedule");
        if !writes_url && !writes_schedule {
            return Ok(false);
        }
        if writes_url {
            let url = normalize_import_url(update_by.data.get("importUrl"));
            if let Some(problem) = import_url_problem(&url) {
                return Err(bad_data(problem));
            }
            update_by
                .data
                .insert("importUrl".to_string(), Value::String(url));
        }
        if writes_schedule && !is_schedule(update_by.data.get("importSchedule")) {
            return Err(bad_data(messages::CHOOSE_SCHEDULE));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select(&["_id", "source"]))
            .await?;
        if rows
            .iter()
            .any(|row| text_of(row, "source") != Some(SOURCE_URL))
        {
            return Err(bad_data(messages::READS_NO_URL));
        }
        Ok(true)
    }
}

#[async_trait]
impl ModelHooks for SecurityWatchlistHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let name = normalize_name(data.get("name"));
        data.insert("name".to_string(), Value::String(name.clone()));
        if let Some(Value::String(description)) = data.get("description") {
            let description = js_trim(description).to_string();
            data.insert("description".to_string(), Value::String(description));
        }
        let feed_id = written_feed_id(data);
        let source = if is_falsy(data.get("source")) {
            json!(SOURCE_VALUES)
        } else {
            data.get("source").cloned().unwrap_or(Value::Null)
        };
        // A list read from an address reads it every hour unless it says otherwise; any other
        // list reads no address, whatever the write named.
        let reads_url = source.as_str() == Some(SOURCE_URL);
        if reads_url {
            let url = normalize_import_url(data.get("importUrl"));
            data.insert("importUrl".to_string(), Value::String(url));
            if is_falsy(data.get("importSchedule")) {
                data.insert("importSchedule".to_string(), json!(DEFAULT_SCHEDULE));
            }
        } else {
            data.remove("importUrl");
            data.remove("importSchedule");
        }
        let problem = problem_of(&Shape {
            name: &name,
            entity_type: data.get("entityType"),
            description: data.get("description"),
            source: &source,
            feed_id: feed_id.as_ref().and_then(Option::as_deref),
            import_url: data.get("importUrl"),
            import_schedule: data.get("importSchedule"),
        });
        if let Some(problem) = problem {
            return Err(bad_data(problem));
        }
        match feed_id.flatten().filter(|id| !id.is_empty()) {
            Some(feed_id) if source.as_str() == Some(SOURCE_FEED) => {
                Self::assert_feed_followable(&ctx, &feed_id).await?;
                // The feed by its id column, however the write named it.
                relation_id::stamp(&mut create_by.data, &FEED_KEYS, Some(feed_id.as_str()));
            }
            Some(_) => {
                // A list kept by hand follows no feed: whatever the write named is not kept.
                for key in FEED_KEYS {
                    create_by.data.remove(key);
                }
            }
            None => {}
        }
        if let Some(project_id) =
            id_of(&create_by.data, "projectId").or_else(|| create_by.props.normalized_tenant_id())
        {
            Self::assert_project_has_room(&ctx, &project_id).await?;
        }
        Ok(if reads_url {
            OnCreate::with_carry_forward(create_by, CarryForward::new(ReadsAgain))
        } else {
            OnCreate::new(create_by)
        })
    }

    /// A new list read from an address is read within a minute of its create.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if on_create.carry_forward.take::<ReadsAgain>().is_some() {
            on_create
                .create_by
                .data
                .insert("nextImportAt".to_string(), json!(date_text(now())));
        }
        Ok(())
    }

    /// An update is checked as the list it leaves behind: what it holds and where its values
    /// come from are the create's.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        update_by.misc_data_props.remove(READS_AGAIN_KEY);
        if update_by.data.contains_key("name") {
            let name = normalize_name(update_by.data.get("name"));
            if let Some(problem) = name_problem(&name) {
                return Err(bad_data(problem));
            }
            update_by
                .data
                .insert("name".to_string(), Value::String(name));
        }
        if let Some(Value::String(description)) = update_by.data.get("description") {
            let description = js_trim(description).to_string();
            update_by
                .data
                .insert("description".to_string(), Value::String(description));
        }
        if Self::check_written_import(&ctx, &mut update_by).await? {
            update_by
                .misc_data_props
                .insert(READS_AGAIN_KEY.to_string(), Value::Bool(true));
        }
        let Some(feed_id) = written_feed_id(&update_by.data) else {
            return Ok(OnUpdate::new(update_by));
        };
        let feed_id = feed_id.filter(|id| !id.is_empty());
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "source"]),
            )
            .await?;
        for row in &rows {
            let source = text_of(row, "source");
            if source != Some(SOURCE_FEED) {
                // A list kept by hand, or read from an address, follows no feed.
                if feed_id.is_some() {
                    return Err(bad_data(if source == Some(SOURCE_URL) {
                        messages::URL_FOLLOWS_NO_FEED
                    } else {
                        messages::VALUES_FOLLOW_NO_FEED
                    }));
                }
                continue;
            }
            if feed_id.is_none() {
                return Err(bad_data(messages::CHOOSE_FEED));
            }
        }
        if let Some(feed_id) = &feed_id {
            Self::assert_feed_followable(&ctx, feed_id).await?;
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A new name, once the caller may make the update: unique in the project whatever the
    /// case, and only for a list nothing reads by its old name.
    async fn on_before_update_unique_check(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if !update_by.data.contains_key("name") {
            return Ok(());
        }
        let new_name = normalize_name(update_by.data.get("name"));
        let new_key = new_name.to_lowercase();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                update_by,
                &select(&["_id", "projectId", "name"]),
            )
            .await?;
        // A name written again, perhaps in another case, is no rename.
        let renamed: Vec<&PgRow> = rows
            .iter()
            .filter(|row| key_of(row.get("name")) != new_key)
            .collect();
        let row = match renamed.as_slice() {
            [] => return Ok(()),
            [row] => *row,
            _ => return Err(bad_data(messages::RENAME_ONE_AT_A_TIME)),
        };
        let Some(project_id) = id_of(row, "projectId") else {
            return Ok(());
        };
        let lists = ctx
            .service
            .find_by(
                ctx.table,
                Map::from_iter([("projectId".to_string(), json!(project_id))]),
                Some(&select(&["_id", "name"])),
                None,
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let row_id = id_of(row, "_id").unwrap_or_default();
        if let Some(clash) = lists.rows.iter().find(|list| {
            key_of(list.get("name")) == new_key
                && !id_of(list, "_id").is_some_and(|id| id.eq_ignore_ascii_case(&row_id))
        }) {
            // The watchlist that has the name, where the caller may read it
            // (`NameTakenBy.getHolder`).
            let holder = id_of(clash, "_id");
            let taken_by = ctx
                .service
                .taken_by(ctx.table, holder.as_deref(), false, &update_by.props)
                .await;
            return Err(DbError::NameTaken {
                message: format!("This project already has a watchlist named {new_name}."),
                key_columns: vec!["name".to_string()],
                constraint: None,
                taken_by: Some(Box::new(taken_by)),
            });
        }
        let readers = find_readers(&ctx, &project_id).await?;
        if let Some(readers) = readers
            .get(&key_of(row.get("name")))
            .filter(|readers| !readers.is_empty())
        {
            return Err(bad_data(format!(
                "This watchlist is read by its name in: {}. Change the name there first, then rename the list.",
                describe_readers(readers)
            )));
        }
        Ok(())
    }

    /// A new address or schedule is read within a minute of the update.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.misc_data_props.remove(READS_AGAIN_KEY) == Some(Value::Bool(true)) {
            update_by
                .data
                .insert("nextImportAt".to_string(), json!(date_text(now())));
        }
        Ok(())
    }

    /// A list nothing reads any more: deleting one a rule, a monitor or a hunt names would stop
    /// it, so the refusal says which still read it.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "projectId", "name"]),
            )
            .await?;
        let mut by_project: BTreeMap<String, BTreeMap<String, Vec<Reader>>> = BTreeMap::new();
        for row in &rows {
            let Some(project_id) = id_of(row, "projectId") else {
                continue;
            };
            if !by_project.contains_key(&project_id) {
                let readers = find_readers(&ctx, &project_id).await?;
                by_project.insert(project_id.clone(), readers);
            }
            let readers = by_project
                .get(&project_id)
                .and_then(|readers| readers.get(&key_of(row.get("name"))))
                .filter(|readers| !readers.is_empty());
            if let Some(readers) = readers {
                let name = text_of(row, "name")
                    .filter(|name| !name.is_empty())
                    .unwrap_or("This watchlist");
                return Err(bad_data(format!(
                    "{name} is still read by its name in: {}. Take it out of them first, then delete the list.",
                    describe_readers(readers)
                )));
            }
        }
        Ok(OnDelete::new(delete_by))
    }

    /// A rename onto another list's name is refused above, in its own words.
    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        vec!["name"]
    }
}
