//! Atlassian Statuspage (`AtlassianStatuspageAdapter`): reads every page the
//! key sees, each page's components and component groups, and its confirmed
//! email subscribers.
//!
//! The key is an API key from Statuspage (your avatar > API info > Create
//! key; only an account owner can make one, and an import never writes to
//! Statuspage), read through Statuspage's REST API v1, documented at
//! <https://developer.statuspage.io/>:
//!
//! - `GET /v1/pages`: every page the key can see;
//! - `GET /v1/pages/{id}/components?page=&per_page=`: a page's components;
//! - `GET /v1/pages/{id}/component-groups?page=&per_page=`: its component
//!   groups;
//! - `GET /v1/pages/{id}/subscribers?type=email&state=active&page=&limit=`:
//!   its confirmed email subscribers;
//! - `GET /v1/pages/{id}/subscribers/count`: how many subscribe another way.
//!
//! Auth is `Authorization: OAuth <key>` against `api.statuspage.io`. Each
//! key may make one request a second, so reads are paced at that. Components
//! and groups are paged by `page` and `per_page` (at most 100), subscribers
//! by `page` and `limit` (at most 100); a short page is the last (see
//! `read_paged` for how the page number is counted). A page can have more
//! subscribers than one read collects: the ones earlier imports brought over
//! are read past without being counted, so each import reads the next ones.
//!
//! How Statuspage's ideas map:
//!
//! - A page is a status page, with its name, its description and whether
//!   only some people may see it. Its own domain and its branding are named
//!   in the preview, to set up in OneUptime.
//! - A component is something a person sets the status of by hand: a manual
//!   monitor in OneUptime, which the page shows. Component groups are the
//!   page's groups.
//! - Email subscribers come over (with the person's word that they may move
//!   them), following the same components. Subscribers by text message,
//!   webhook, Slack or Teams are counted and named, not moved.
//! - Incidents and scheduled maintenances stay in Statuspage: an incident in
//!   OneUptime is a live record that pages people and feeds reports, and is
//!   not made for the past.

use crate::tool_import::http::{HttpError, ReadError, ToolImportHttpClient};
use crate::tool_import::schedule_rules::iso;
use crate::tool_import::support::{
    as_array, as_number, as_string, cap_records, clean_description, clean_email, clean_name,
    could_not_read, create_client, either, encode_component, field, is_list_not_available,
    to_fatal_read_error, ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedMonitor, ImportedStatusPage, ImportedStatusPageGroup,
    ImportedStatusPageResource, ImportedStatusPageSubscriber, NoteCode, NoteValue, ToolImportNote,
    ToolImportOtherList as List, ToolImportResourceKind as Kind, ToolImportSnapshot,
    ToolImportSource, TOOL_IMPORT_MAX_RECORDS_PER_KIND,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashSet;

const PAGE_SIZE: usize = 100;
const TOOL_NAME: &str = "Atlassian Statuspage";
const KEY_ADVICE: &str = "Check that you copied the whole key, and that it is an API key from your avatar > API info in Statuspage. Only an account owner can create one.";

/// What a page's subscriber count names besides email.
const OTHER_SUBSCRIBER_TYPES: [&str; 5] =
    ["sms", "webhook", "slack", "teams", "integration_partner"];

/// `MonitorType.Manual`: a monitor whose status a person sets.
const MANUAL_MONITOR_TYPE: &str = "Manual";

/// What one Statuspage page reads as (`StatuspagePageRead`).
#[derive(Debug, Clone, PartialEq)]
pub struct StatuspagePageRead {
    /// The page, as a status page.
    pub status_page: ImportedStatusPage,
    /// The components it shows, as manual monitors.
    pub components: Vec<ImportedMonitor>,
    /// Its confirmed email subscribers.
    pub subscribers: Vec<ImportedStatusPageSubscriber>,
    /// The page had more components than one read collects.
    pub has_more_components: bool,
    /// The page had more subscribers than one read collects.
    pub has_more_subscribers: bool,
}

/// The records of one list, and whether it had more than one read collects.
#[derive(Debug, Default)]
struct PagedRead {
    records: Vec<Value>,
    has_more: bool,
}

/// Reads the Statuspage organization the key sees, passing over the
/// subscribers earlier imports brought over (`context.importedSubscriberIds`).
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    read_passing_over(
        settings,
        context,
        context.imported_subscriber_ids.as_deref(),
    )
    .await
}

/// Reads the Statuspage organization the key sees, reading past the
/// subscribers whose ids are in `imported_subscriber_ids`.
///
/// Those are the subscribers earlier imports brought over that the project
/// still has (Node's `context.importedSubscriberIds`): they are neither
/// collected nor counted towards the read's limit, so each import reads the
/// next ones.
pub async fn read_passing_over(
    settings: &ReadSettings,
    context: &ReadContext,
    imported_subscriber_ids: Option<&HashSet<String>>,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot =
        ToolImportSnapshot::empty(ToolImportSource::AtlassianStatuspage, String::new());
    let result: Result<(), ReadError> = async {
        context.reading(Kind::StatusPage).await;
        let body = client.get_json("/v1/pages", &[]).await?;
        let pages: Vec<Value> = cap_records(
            Kind::StatusPage,
            as_array(&body).to_vec(),
            &mut snapshot.notes,
            false,
        )
        .into_iter()
        .filter(|page| !as_string(field(page, "id")).is_empty())
        .collect();
        if pages.is_empty() {
            return Err(ReadError::Read(format!(
                "The API key can see no Statuspage page. {KEY_ADVICE}"
            )));
        }

        // Each page's components (manual monitors) and its subscribers.
        context.reading(Kind::Monitor).await;
        let mut reads: Vec<StatuspagePageRead> = Vec::new();
        for page in &pages {
            reads.push(
                read_page(
                    &mut client,
                    page,
                    &mut snapshot.notes,
                    imported_subscriber_ids,
                )
                .await?,
            );
        }
        snapshot.account_name = match pages.as_slice() {
            [only] => Some(as_string(field(only, "name"))).filter(|name| !name.is_empty()),
            _ => None,
        };
        let has_more_components = reads.iter().any(|read| read.has_more_components);
        let has_more_subscribers = reads.iter().any(|read| read.has_more_subscribers);
        let mut monitors: Vec<ImportedMonitor> = Vec::new();
        let mut subscribers: Vec<ImportedStatusPageSubscriber> = Vec::new();
        for read in reads {
            monitors.extend(read.components);
            subscribers.extend(read.subscribers);
            snapshot.status_pages.push(read.status_page);
        }
        snapshot.monitors = cap_records(
            Kind::Monitor,
            monitors,
            &mut snapshot.notes,
            has_more_components,
        );
        snapshot.status_page_subscribers = cap_records(
            Kind::StatusPageSubscriber,
            subscribers,
            &mut snapshot.notes,
            has_more_subscribers,
        );
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, TOOL_NAME, KEY_ADVICE))?;
    snapshot.read_at =
        iso(DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now));
    Ok(snapshot)
}

/// `readPage`: one page's components, its groups and its email subscribers (a
/// `CouldNotRead` note each, said once for the whole read, when the key may
/// not read them) and how many follow it another way.
async fn read_page(
    client: &mut ToolImportHttpClient,
    page: &Value,
    notes: &mut Vec<ToolImportNote>,
    imported_subscriber_ids: Option<&HashSet<String>>,
) -> Result<StatuspagePageRead, ReadError> {
    let base = format!(
        "/v1/pages/{}",
        encode_component(&as_string(field(page, "id")))
    );
    let components =
        read_paged(client, &format!("{base}/components"), "per_page", &[], None).await?;
    let groups = optional_paged(
        read_paged(
            client,
            &format!("{base}/component-groups"),
            "per_page",
            &[],
            None,
        )
        .await,
    )?;
    if groups.is_none() {
        add_note_once(notes, could_not_read(List::ComponentGroup.as_str()));
    }
    let groups = groups.unwrap_or_default();
    let subscribers = optional_paged(
        read_paged(
            client,
            &format!("{base}/subscribers"),
            "limit",
            &[
                ("type", "email".to_string()),
                ("state", "active".to_string()),
            ],
            // Already in OneUptime: read past, so this read collects the next ones.
            imported_subscriber_ids,
        )
        .await,
    )?;
    let subscribers_readable = subscribers.is_some();
    if !subscribers_readable {
        add_note_once(notes, could_not_read(Kind::StatusPageSubscriber.as_str()));
    }
    // How many follow it another way, asked only when its subscribers could be read.
    let counts = if subscribers_readable {
        optional_record(
            client
                .get_json(&format!("{base}/subscribers/count"), &[])
                .await,
        )?
    } else {
        Value::Null
    };
    let other_subscriber_count = OTHER_SUBSCRIBER_TYPES.iter().fold(0.0, |total, kind| {
        total + as_number(field(&counts, kind)).unwrap_or(0.0)
    });
    let subscribers = subscribers.unwrap_or_default();
    Ok(StatuspagePageRead {
        has_more_components: components.has_more,
        has_more_subscribers: subscribers.has_more,
        ..to_page(
            page,
            &components.records,
            &groups.records,
            &subscribers.records,
            other_subscriber_count,
        )
    })
}

/// `readPaged`: every record of a list Statuspage pages, by id.
///
/// Its documentation calls the page number an offset without saying whether
/// it counts from 0 or 1, so the first page is asked for with no number at
/// all (which Statuspage answers with the first page) and the next ones as
/// page 1, 2 and on; a record is kept once, and a page that only repeats
/// records already read - page 1 of a list that counts from 1 - is passed
/// over once. A page shorter than the size is the last. At most
/// `TOOL_IMPORT_MAX_RECORDS_PER_KIND` records; `has_more` says when there
/// were more. Records whose ids are in `pass_over` are read past: neither
/// kept nor counted towards that limit. A page of them is still new to the
/// read, so it is not taken for one that repeats.
async fn read_paged(
    client: &mut ToolImportHttpClient,
    path: &str,
    size_param: &'static str,
    query: &[(&'static str, String)],
    pass_over: Option<&HashSet<String>>,
) -> Result<PagedRead, ReadError> {
    let mut records: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut repeats: usize = 0;
    let mut page: usize = 0;
    loop {
        let mut page_query: Vec<(&'static str, String)> = query.to_vec();
        if page > 0 {
            page_query.push(("page", page.to_string()));
        }
        page_query.push((size_param, PAGE_SIZE.to_string()));
        let body = client.get_json(path, &page_query).await?;
        let answer = as_array(&body);
        let mut fresh: usize = 0;
        for record in answer {
            let id = as_string(field(record, "id"));
            if id.is_empty() || seen.contains(&id) {
                continue;
            }
            fresh += 1;
            if !pass_over.is_some_and(|ids| ids.contains(&id)) {
                records.push(record.clone());
            }
            seen.insert(id);
        }
        if answer.len() < PAGE_SIZE {
            return Ok(PagedRead {
                records,
                has_more: false,
            });
        }
        if records.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            records.truncate(TOOL_IMPORT_MAX_RECORDS_PER_KIND);
            return Ok(PagedRead {
                records,
                has_more: true,
            });
        }
        if fresh == 0 {
            repeats += 1;
            if repeats > 1 {
                return Ok(PagedRead {
                    records,
                    has_more: false,
                });
            }
        }
        page += 1;
    }
}

/// `readOptional`: a list the key may not read (402, 403, 404) is none.
fn optional_paged(read: Result<PagedRead, ReadError>) -> Result<Option<PagedRead>, ReadError> {
    match read {
        Ok(paged) => Ok(Some(paged)),
        Err(error) if is_list_not_available(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// `readOptionalRecord`: a record the key may not read (402, 403, 404) is an
/// empty one.
fn optional_record(read: Result<Value, HttpError>) -> Result<Value, ReadError> {
    match read {
        Ok(body) => Ok(body),
        Err(error) => {
            let error = ReadError::Http(error);
            if is_list_not_available(&error) {
                Ok(Value::Null)
            } else {
                Err(error)
            }
        }
    }
}

/// `toPage`: what one Statuspage page becomes, from the page and its lists.
///
/// The page is a status page with its groups, in their order, and the
/// components it shows, in theirs; each component is a manual monitor;
/// each subscriber with an address and an id follows the page, or the
/// components they chose. `other_subscriber_count` - those who follow by
/// text message, webhook, Slack or Teams - is said in a note.
pub fn to_page(
    page: &Value,
    components: &[Value],
    groups: &[Value],
    subscribers: &[Value],
    other_subscriber_count: f64,
) -> StatuspagePageRead {
    let page_id = as_string(field(page, "id"));
    let name = clean_name(field(page, "name"), &format!("Status page {page_id}"));
    let mut notes: Vec<ToolImportNote> = Vec::new();

    let mut ordered_groups: Vec<&Value> = groups.iter().collect();
    ordered_groups.sort_by(|a, b| by_position(a, b));
    let groups: Vec<ImportedStatusPageGroup> = ordered_groups
        .into_iter()
        .map(|group| ImportedStatusPageGroup {
            key: as_string(field(group, "id")),
            name: clean_name(field(group, "name"), "Components"),
            description: clean_description(field(group, "description")),
        })
        .filter(|group| !group.key.is_empty())
        .collect();
    let group_keys: HashSet<String> = groups.iter().map(|group| group.key.clone()).collect();

    // A group is listed among the components too: only the others are shown.
    let mut shown: Vec<&Value> = components
        .iter()
        .filter(|component| {
            let id = as_string(field(component, "id"));
            !id.is_empty()
                && !matches!(field(component, "group"), Value::Bool(true))
                && !group_keys.contains(&id)
        })
        .collect();
    shown.sort_by(|a, b| by_position(a, b));

    let mut monitors: Vec<ImportedMonitor> = Vec::new();
    let mut resources: Vec<ImportedStatusPageResource> = Vec::new();
    for component in shown {
        let component_id = as_string(field(component, "id"));
        let component_name = clean_name(
            field(component, "name"),
            &format!("Component {component_id}"),
        );
        let description = clean_description(field(component, "description"));
        let status = as_string(field(component, "status")).to_lowercase();
        let mut monitor_notes: Vec<ToolImportNote> = Vec::new();
        if !status.is_empty() && status != "operational" {
            monitor_notes.push(note(NoteCode::MonitorStatusNotCopied));
        }
        monitors.push(ImportedMonitor {
            source_id: component_id.clone(),
            name: component_name.clone(),
            description: description.clone(),
            source_type: "component".to_string(),
            monitor_type: Some(MANUAL_MONITOR_TYPE.to_string()),
            is_paused: false,
            notes: monitor_notes,
            ..ImportedMonitor::default()
        });
        let group_id = as_string(field(component, "group_id"));
        let showcase = !matches!(field(component, "showcase"), Value::Bool(false));
        resources.push(ImportedStatusPageResource {
            key: component_id.clone(),
            monitor_source_id: component_id,
            group_key: group_keys.contains(&group_id).then_some(group_id),
            display_name: component_name,
            display_description: description,
            show_uptime_percent: showcase,
            show_status_history_chart: showcase,
        });
    }

    let is_private = matches!(
        field(page, "viewers_must_be_team_members"),
        Value::Bool(true)
    ) || !as_string(field(page, "ip_restrictions")).is_empty();
    if is_private {
        notes.push(note(NoteCode::StatusPagePrivate));
    }
    let domain = as_string(field(page, "domain"));
    if !domain.is_empty() {
        notes.push(note_with(
            NoteCode::StatusPageCustomDomain,
            [("domain", NoteValue::from(domain))],
        ));
    }
    if has_image(field(page, "favicon_logo"))
        || has_image(field(page, "transactional_logo"))
        || has_image(field(page, "hero_cover"))
    {
        notes.push(note(NoteCode::StatusPageBrandingLeftOut));
    }
    if other_subscriber_count > 0.0 {
        notes.push(note_with(
            NoteCode::SubscribersLeftOut,
            [("count", NoteValue::from(other_subscriber_count))],
        ));
    }

    let mut imported_subscribers: Vec<ImportedStatusPageSubscriber> = Vec::new();
    for raw in subscribers {
        let source_id = as_string(field(raw, "id"));
        let Some(email) = clean_email(field(raw, "email")) else {
            continue;
        };
        if source_id.is_empty() {
            continue;
        }
        imported_subscribers.push(ImportedStatusPageSubscriber {
            source_id,
            email,
            status_page_source_id: page_id.clone(),
            resource_keys: read_component_ids(field(raw, "components")),
            skip_reason: None,
            notes: Vec::new(),
        });
    }

    let allows_choosing = imported_subscribers
        .iter()
        .any(|subscriber| !subscriber.resource_keys.is_empty());
    let page_description = either(field(page, "page_description"), field(page, "headline"));
    let status_page = ImportedStatusPage {
        source_id: page_id,
        name: name.clone(),
        description: None,
        page_title: Some(name),
        page_description: clean_description(page_description),
        is_public: !is_private,
        history_days: None,
        allows_email_subscribers: Some(
            !matches!(field(page, "allow_email_subscribers"), Value::Bool(false))
                && !matches!(field(page, "allow_page_subscribers"), Value::Bool(false)),
        ),
        allows_subscribers_to_choose_resources: Some(allows_choosing),
        is_hidden_from_search_engines: Some(matches!(
            field(page, "hidden_from_search"),
            Value::Bool(true)
        )),
        groups,
        resources,
        notes,
    };
    StatuspagePageRead {
        status_page,
        components: monitors,
        subscribers: imported_subscribers,
        has_more_components: false,
        has_more_subscribers: false,
    }
}

/// `byPosition`: by the position Statuspage gives, none counting as 0.
fn by_position(a: &Value, b: &Value) -> Ordering {
    let position = |value: &Value| as_number(field(value, "position")).unwrap_or(0.0);
    position(a)
        .partial_cmp(&position(b))
        .unwrap_or(Ordering::Equal)
}

/// `addNoteOnce`: a note about the read as a whole is said once, however
/// many pages it is true of.
fn add_note_once(notes: &mut Vec<ToolImportNote>, said: ToolImportNote) {
    if !notes.contains(&said) {
        notes.push(said);
    }
}

/// `readComponentIds`: a subscriber's components, as ids. Statuspage lists
/// them as ids, and an object with an id is read the same.
fn read_component_ids(value: &Value) -> Vec<String> {
    as_array(value)
        .iter()
        .map(|component| {
            let id = as_string(component);
            if id.is_empty() {
                as_string(field(component, "id"))
            } else {
                id
            }
        })
        .filter(|id| !id.is_empty())
        .collect()
}

/// `hasImage`: Statuspage writes a page image as an object with a url, or a
/// url, or null.
fn has_image(value: &Value) -> bool {
    !as_string(value).is_empty() || !as_string(field(value, "url")).is_empty()
}

#[cfg(test)]
mod tests {
    //! The adapter against a fixture organization in REST API v1's
    //! documented shapes (Node's `AtlassianStatuspageAdapter.test.ts`):
    //! pages become status pages, components manual monitors the pages show,
    //! component groups the pages' groups, confirmed email subscribers
    //! subscribers - and the read itself: only `api.statuspage.io`, the key as
    //! an OAuth header, one request a second, pages counted from 0 or from 1
    //! read the same, and subscribers an earlier import brought over read
    //! past, so each import reads the next ones.

    use super::*;
    use crate::tool_import::adapters::atlassian_statuspage_fixtures::{
        statuspage_api, statuspage_error, statuspage_paged, statuspage_pages,
        statuspage_subscribers, API_ID, DATABASE_ID, EMAIL_ID, INTERNAL_PAGE_ID, PUBLIC_PAGE_ID,
        STATUSPAGE_KEY, WEBSITE_GROUP_ID, WEB_APP_ID,
    };
    use crate::tool_import::adapters::fixture_api::{
        answer_with, context, json, json_status, response, FixtureApi,
    };
    use crate::tool_import::catalog::{ToolImportCredentials, ATLASSIAN_STATUSPAGE_HOST};
    use serde_json::json as value;
    use std::sync::Arc;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// 2026-10-08T12:00:00Z.
    const NOW_MS: i64 = 1_791_460_800_000;

    /// The most subscribers one read collects.
    const LIMIT: usize = TOOL_IMPORT_MAX_RECORDS_PER_KIND;

    fn subscribers_path() -> String {
        format!("/v1/pages/{PUBLIC_PAGE_ID}/subscribers")
    }

    fn settings() -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::AtlassianStatuspage,
            credentials: ToolImportCredentials {
                api_key: STATUSPAGE_KEY.to_string(),
                ..ToolImportCredentials::default()
            },
            region: String::new(),
        }
    }

    fn failed(error: ReadError) -> Box<dyn std::error::Error> {
        error.message().to_string().into()
    }

    /// Reads `api` as Node's tests do, reading past the subscribers `imported` names.
    async fn read_from(
        api: &Arc<FixtureApi>,
        imported: Option<&HashSet<String>>,
    ) -> TestResult<ToolImportSnapshot> {
        let (context, _) = context(api, NOW_MS);
        read_passing_over(&settings(), &context, imported)
            .await
            .map_err(failed)
    }

    /// Why the read of `api` stops.
    async fn failure_of(api: &Arc<FixtureApi>) -> TestResult<ReadError> {
        let (context, _) = context(api, NOW_MS);
        match read(&settings(), &context).await {
            Ok(_) => Err("the read should have stopped".into()),
            Err(error) => Ok(error),
        }
    }

    fn page_of<'a>(
        snapshot: &'a ToolImportSnapshot,
        id: &str,
    ) -> TestResult<&'a ImportedStatusPage> {
        snapshot
            .status_pages
            .iter()
            .find(|page| page.source_id == id)
            .ok_or_else(|| format!("no page {id}").into())
    }

    fn ids_of(snapshot: &ToolImportSnapshot) -> Vec<String> {
        snapshot
            .status_page_subscribers
            .iter()
            .map(|subscriber| subscriber.source_id.clone())
            .collect()
    }

    fn subscriber_ids(from: usize, count: usize) -> Vec<String> {
        statuspage_subscribers(count, from)
            .iter()
            .map(|subscriber| as_string(field(subscriber, "id")))
            .collect()
    }

    /// `count` email subscribers numbered from `from`, as a list's answer.
    fn subscribers_answer(count: usize, from: usize) -> Value {
        Value::Array(statuspage_subscribers(count, from))
    }

    fn read_limit_reached() -> ToolImportNote {
        note_with(
            NoteCode::ReadLimitReached,
            [
                ("kind", NoteValue::from(Kind::StatusPageSubscriber.as_str())),
                ("limit", NoteValue::from(LIMIT)),
            ],
        )
    }

    fn manual(
        source_id: &str,
        name: &str,
        description: Option<&str>,
        notes: Vec<ToolImportNote>,
    ) -> ImportedMonitor {
        ImportedMonitor {
            source_id: source_id.to_string(),
            name: name.to_string(),
            description: description.map(ToString::to_string),
            source_type: "component".to_string(),
            monitor_type: Some("Manual".to_string()),
            is_paused: false,
            notes,
            ..ImportedMonitor::default()
        }
    }

    fn resource(
        key: &str,
        group_key: Option<&str>,
        display_name: &str,
        display_description: Option<&str>,
        showcase: bool,
    ) -> ImportedStatusPageResource {
        ImportedStatusPageResource {
            key: key.to_string(),
            monitor_source_id: key.to_string(),
            group_key: group_key.map(ToString::to_string),
            display_name: display_name.to_string(),
            display_description: display_description.map(ToString::to_string),
            show_uptime_percent: showcase,
            show_status_history_chart: showcase,
        }
    }

    fn subscriber(
        source_id: &str,
        email: &str,
        resource_keys: &[&str],
    ) -> ImportedStatusPageSubscriber {
        ImportedStatusPageSubscriber {
            source_id: source_id.to_string(),
            email: email.to_string(),
            status_page_source_id: PUBLIC_PAGE_ID.to_string(),
            resource_keys: resource_keys.iter().map(ToString::to_string).collect(),
            skip_reason: None,
            notes: Vec::new(),
        }
    }

    // ---- What a Statuspage organization becomes.

    #[tokio::test]
    async fn every_page_the_key_sees_is_a_status_page_and_each_component_a_manual_monitor_in_the_pages_order(
    ) -> TestResult {
        let snapshot = read_from(&statuspage_api(), None).await?;
        assert_eq!(snapshot.source, ToolImportSource::AtlassianStatuspage);
        // Two pages: no one name for the account.
        assert_eq!(snapshot.account_name, None);
        let pages: Vec<&str> = snapshot
            .status_pages
            .iter()
            .map(|page| page.source_id.as_str())
            .collect();
        assert_eq!(pages, vec![PUBLIC_PAGE_ID, INTERNAL_PAGE_ID]);
        assert_eq!(
            snapshot.monitors,
            vec![
                manual(EMAIL_ID, "Email delivery", None, Vec::new()),
                manual(WEB_APP_ID, "Web app", Some("The app"), Vec::new()),
                // Its status today is not copied: it starts operational.
                manual(
                    API_ID,
                    "API",
                    None,
                    vec![note(NoteCode::MonitorStatusNotCopied)]
                ),
                manual(
                    DATABASE_ID,
                    "Database",
                    None,
                    vec![note(NoteCode::MonitorStatusNotCopied)]
                ),
            ]
        );
        assert!(snapshot.notes.is_empty(), "{:?}", snapshot.notes);
        Ok(())
    }

    #[tokio::test]
    async fn a_public_page_keeps_its_groups_parts_and_description_and_says_its_domain_logo_and_other_subscribers(
    ) -> TestResult {
        let snapshot = read_from(&statuspage_api(), None).await?;
        let expected = ImportedStatusPage {
            source_id: PUBLIC_PAGE_ID.to_string(),
            name: "Acme".to_string(),
            description: None,
            page_title: Some("Acme".to_string()),
            page_description: Some("Live status of Acme".to_string()),
            is_public: true,
            history_days: None,
            allows_email_subscribers: Some(true),
            allows_subscribers_to_choose_resources: Some(true),
            is_hidden_from_search_engines: Some(false),
            groups: vec![ImportedStatusPageGroup {
                key: WEBSITE_GROUP_ID.to_string(),
                name: "Website".to_string(),
                description: Some("Public website".to_string()),
            }],
            resources: vec![
                resource(EMAIL_ID, None, "Email delivery", None, true),
                resource(
                    WEB_APP_ID,
                    Some(WEBSITE_GROUP_ID),
                    "Web app",
                    Some("The app"),
                    true,
                ),
                // Not showcased: no uptime bars.
                resource(API_ID, Some(WEBSITE_GROUP_ID), "API", None, false),
            ],
            notes: vec![
                note_with(
                    NoteCode::StatusPageCustomDomain,
                    [("domain", NoteValue::from("status.acme.com"))],
                ),
                note(NoteCode::StatusPageBrandingLeftOut),
                // Two by text message and one by webhook.
                note_with(
                    NoteCode::SubscribersLeftOut,
                    [("count", NoteValue::from(3_i64))],
                ),
            ],
        };
        assert_eq!(page_of(&snapshot, PUBLIC_PAGE_ID)?, &expected);
        Ok(())
    }

    #[tokio::test]
    async fn a_page_only_team_members_may_see_comes_over_private_with_its_own_subscription_and_search_settings(
    ) -> TestResult {
        let snapshot = read_from(&statuspage_api(), None).await?;
        let expected = ImportedStatusPage {
            source_id: INTERNAL_PAGE_ID.to_string(),
            name: "Internal".to_string(),
            description: None,
            page_title: Some("Internal".to_string()),
            page_description: None,
            is_public: false,
            history_days: None,
            allows_email_subscribers: Some(false),
            allows_subscribers_to_choose_resources: Some(false),
            is_hidden_from_search_engines: Some(true),
            groups: Vec::new(),
            resources: vec![resource(DATABASE_ID, None, "Database", None, true)],
            notes: vec![note(NoteCode::StatusPagePrivate)],
        };
        assert_eq!(page_of(&snapshot, INTERNAL_PAGE_ID)?, &expected);
        Ok(())
    }

    #[tokio::test]
    async fn confirmed_email_subscribers_come_with_the_components_they_follow() -> TestResult {
        let snapshot = read_from(&statuspage_api(), None).await?;
        assert_eq!(
            snapshot.status_page_subscribers,
            vec![
                subscriber("sub1", "ann@example.com", &[]),
                subscriber("sub2", "bob@example.com", &[WEB_APP_ID]),
                subscriber("sub3", "carol@example.com", &[API_ID]),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_organization_with_one_page_is_named_after_it() -> TestResult {
        let api = statuspage_api();
        let public = statuspage_pages()
            .into_iter()
            .next()
            .ok_or("the public page")?;
        api.route("/v1/pages", vec![json(value!([public]))]);
        assert_eq!(
            read_from(&api, None).await?.account_name.as_deref(),
            Some("Acme")
        );
        Ok(())
    }

    #[test]
    fn a_page_is_read_as_javascript_reads_what_it_is_given() {
        let read = to_page(
            &value!({
                "id": "pg",
                "name": " ",
                // Empty: the headline describes the page.
                "page_description": "",
                "headline": "Our systems",
                // Seen from some addresses only: private.
                "ip_restrictions": "192.0.2.0/24",
                // An image written as its url.
                "hero_cover": "https://cdn.example.com/hero.png",
                "allow_page_subscribers": false
            }),
            &[
                value!({ "id": "c2", "position": "2" }),
                value!({
                    "id": "c1", "name": "\t", "status": "OPERATIONAL",
                    "group_id": "gone", "showcase": null
                }),
                // Only `true` makes a group.
                value!({ "id": "c3", "position": 1, "group": "true", "status": "under_maintenance" }),
            ],
            &[
                value!({ "id": "g1", "name": "\n" }),
                value!({ "name": "No id" }),
            ],
            &[value!({
                "id": "s1",
                "email": "Dan@Example.com",
                "components": ["c1", { "id": "g1" }, 7, {}]
            })],
            0.0,
        );
        let page = &read.status_page;
        assert_eq!(page.name, "Status page pg");
        assert_eq!(page.page_title.as_deref(), Some("Status page pg"));
        assert_eq!(page.page_description.as_deref(), Some("Our systems"));
        assert!(!page.is_public);
        assert_eq!(page.allows_email_subscribers, Some(false));
        assert_eq!(page.allows_subscribers_to_choose_resources, Some(true));
        assert_eq!(page.is_hidden_from_search_engines, Some(false));
        // No other subscriber: nothing said of them.
        assert_eq!(
            page.notes,
            vec![
                note(NoteCode::StatusPagePrivate),
                note(NoteCode::StatusPageBrandingLeftOut)
            ]
        );
        assert_eq!(
            page.groups,
            vec![ImportedStatusPageGroup {
                key: "g1".to_string(),
                name: "Components".to_string(),
                description: None,
            }]
        );
        // In their positions, none counting as 0; a group the page does not
        // have is none, and a part is showcased unless it says not.
        assert_eq!(
            read.components,
            vec![
                manual("c1", "Component c1", None, Vec::new()),
                manual(
                    "c3",
                    "Component c3",
                    None,
                    vec![note(NoteCode::MonitorStatusNotCopied)]
                ),
                manual("c2", "Component c2", None, Vec::new()),
            ]
        );
        assert_eq!(
            page.resources,
            vec![
                resource("c1", None, "Component c1", None, true),
                resource("c3", None, "Component c3", None, true),
                resource("c2", None, "Component c2", None, true),
            ]
        );
        assert_eq!(
            read.subscribers,
            vec![ImportedStatusPageSubscriber {
                source_id: "s1".to_string(),
                email: "dan@example.com".to_string(),
                status_page_source_id: "pg".to_string(),
                resource_keys: vec!["c1".to_string(), "g1".to_string(), "7".to_string()],
                skip_reason: None,
                notes: Vec::new(),
            }]
        );
        assert!(!read.has_more_components);
        assert!(!read.has_more_subscribers);
    }

    // ---- How it reads.

    #[tokio::test]
    async fn only_api_statuspage_io_the_key_as_an_oauth_header_one_request_a_second_and_only_active_email_subscribers_asked_for(
    ) -> TestResult {
        let api = statuspage_api();
        let (context, pacer) = context(&api, NOW_MS);
        read(&settings(), &context).await.map_err(failed)?;
        let hosts: HashSet<String> = api
            .urls()
            .iter()
            .filter_map(|url| url.host_str().map(ToString::to_string))
            .collect();
        assert_eq!(
            hosts,
            HashSet::from([ATLASSIAN_STATUSPAGE_HOST.to_string()])
        );
        let authorization = format!("OAuth {STATUSPAGE_KEY}");
        let requests = api.requests();
        assert!(requests.iter().all(|request| request
            .headers
            .iter()
            .any(|(name, given)| name.eq_ignore_ascii_case("authorization")
                && *given == authorization)));
        assert_eq!(
            pacer.waits(),
            vec![1000_u64; requests.len().saturating_sub(1)]
        );
        let asked = api
            .calls_to(&subscribers_path())
            .into_iter()
            .next()
            .ok_or("the subscribers were asked for")?;
        assert_eq!(
            FixtureApi::query_of(&asked, "type").as_deref(),
            Some("email")
        );
        assert_eq!(
            FixtureApi::query_of(&asked, "state").as_deref(),
            Some("active")
        );
        assert_eq!(
            FixtureApi::query_of(&asked, "limit").as_deref(),
            Some("100")
        );
        // The first page is asked for without a number.
        assert_eq!(FixtureApi::query_of(&asked, "page"), None);
        Ok(())
    }

    #[tokio::test]
    async fn a_list_counted_from_0_is_read_page_after_page() -> TestResult {
        let path = subscribers_path();
        let api = statuspage_api();
        api.route(&path, vec![json(subscribers_answer(100, 0))])
            .route_with_query(
                &path,
                &[("page", "1")],
                vec![json(subscribers_answer(100, 100))],
            )
            .route_with_query(
                &path,
                &[("page", "2")],
                vec![json(subscribers_answer(20, 200))],
            );
        let snapshot = read_from(&api, None).await?;
        assert_eq!(api.calls_to(&path).len(), 3);
        assert_eq!(snapshot.status_page_subscribers.len(), 220);
        Ok(())
    }

    #[tokio::test]
    async fn a_list_counted_from_1_answers_page_1_as_the_first_page_again_read_once_and_the_rest_still_come(
    ) -> TestResult {
        let path = subscribers_path();
        let api = statuspage_api();
        api.route(&path, vec![json(subscribers_answer(100, 0))])
            .route_with_query(
                &path,
                &[("page", "1")],
                vec![json(subscribers_answer(100, 0))],
            )
            .route_with_query(
                &path,
                &[("page", "2")],
                vec![json(subscribers_answer(100, 100))],
            )
            .route_with_query(
                &path,
                &[("page", "3")],
                vec![json(subscribers_answer(20, 200))],
            );
        let subscribers = read_from(&api, None).await?.status_page_subscribers;
        assert_eq!(subscribers.len(), 220);
        let unique: HashSet<&str> = subscribers
            .iter()
            .map(|subscriber| subscriber.source_id.as_str())
            .collect();
        assert_eq!(unique.len(), 220);
        Ok(())
    }

    #[tokio::test]
    async fn a_list_that_ignores_the_page_number_is_read_once_not_forever() -> TestResult {
        let path = subscribers_path();
        let api = statuspage_api();
        api.route(&path, vec![json(subscribers_answer(100, 0))]);
        let snapshot = read_from(&api, None).await?;
        assert_eq!(api.calls_to(&path).len(), 3);
        assert_eq!(snapshot.status_page_subscribers.len(), 100);
        Ok(())
    }

    #[tokio::test]
    async fn a_page_with_more_subscribers_than_one_read_collects_stops_at_the_limit_and_says_so(
    ) -> TestResult {
        let api = statuspage_api();
        api.route(
            &subscribers_path(),
            vec![answer_with(|_, url| {
                let page: usize = FixtureApi::query_of(url, "page")
                    .and_then(|page| page.parse().ok())
                    .unwrap_or(0);
                response(subscribers_answer(100, page * 100), 200)
            })],
        );
        let snapshot = read_from(&api, None).await?;
        assert_eq!(snapshot.status_page_subscribers.len(), LIMIT);
        assert_eq!(snapshot.notes, vec![read_limit_reached()]);
        Ok(())
    }

    #[tokio::test]
    async fn subscribers_the_key_may_not_read_are_said_once_and_their_count_is_not_asked_for(
    ) -> TestResult {
        let internal_path = format!("/v1/pages/{INTERNAL_PAGE_ID}/subscribers");
        let api = statuspage_api();
        api.route(
            &subscribers_path(),
            vec![json_status(statuspage_error("Forbidden"), 403)],
        )
        .route(
            &internal_path,
            vec![json_status(statuspage_error("Forbidden"), 403)],
        );
        let snapshot = read_from(&api, None).await?;
        assert!(snapshot.status_page_subscribers.is_empty());
        assert_eq!(snapshot.status_pages.len(), 2);
        assert_eq!(
            snapshot.notes,
            vec![note_with(
                NoteCode::CouldNotRead,
                [("kind", NoteValue::from(Kind::StatusPageSubscriber.as_str()))],
            )]
        );
        assert!(api
            .calls_to(&format!("{}/count", subscribers_path()))
            .is_empty());
        assert!(api.calls_to(&format!("{internal_path}/count")).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn component_groups_the_key_may_not_read_are_said_once_and_the_components_still_come(
    ) -> TestResult {
        let api = statuspage_api();
        for (page_id, status) in [(PUBLIC_PAGE_ID, 403), (INTERNAL_PAGE_ID, 404)] {
            api.route(
                &format!("/v1/pages/{page_id}/component-groups"),
                vec![json_status(statuspage_error("Forbidden"), status)],
            );
        }
        let snapshot = read_from(&api, None).await?;
        let note = could_not_read(List::ComponentGroup.as_str());
        assert_eq!(snapshot.notes, vec![note]);
        let page = page_of(&snapshot, PUBLIC_PAGE_ID)?;
        assert!(page.groups.is_empty());
        assert!(!page.resources.is_empty());
        assert!(page
            .resources
            .iter()
            .all(|resource| resource.group_key.is_none()));
        Ok(())
    }

    #[tokio::test]
    async fn a_key_that_sees_no_page_stops_the_read_with_what_to_check() -> TestResult {
        let api = statuspage_api();
        api.route("/v1/pages", vec![json(value!([]))]);
        let failure = failure_of(&api).await?;
        assert!(matches!(failure, ReadError::Read(_)), "{failure:?}");
        assert_eq!(
            failure.message(),
            "The API key can see no Statuspage page. Check that you copied the whole key, and that it is an API key from your avatar > API info in Statuspage. Only an account owner can create one."
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_key_stops_the_read_with_what_to_check() -> TestResult {
        let api = statuspage_api();
        api.route(
            "/v1/pages",
            vec![json_status(statuspage_error("Unauthorized"), 401)],
        );
        let failure = failure_of(&api).await?;
        assert!(matches!(failure, ReadError::Read(_)), "{failure:?}");
        assert!(
            failure
                .message()
                .starts_with("Atlassian Statuspage did not accept the API key. "),
            "{}",
            failure.message()
        );
        assert!(!failure.message().contains(STATUSPAGE_KEY));
        Ok(())
    }

    // ---- Subscribers an earlier import brought over.

    /// The public page with `total` email subscribers, sub-0 on.
    fn page_with_subscribers(total: usize) -> Arc<FixtureApi> {
        let api = statuspage_api();
        api.route(
            &subscribers_path(),
            vec![statuspage_paged(statuspage_subscribers(total, 0))],
        );
        api
    }

    #[tokio::test]
    async fn are_read_past_without_being_counted_so_each_read_collects_the_next_ones_until_none_are_left(
    ) -> TestResult {
        let total = 2 * LIMIT + 2000;

        let first = read_from(&page_with_subscribers(total), None).await?;
        assert_eq!(ids_of(&first), subscriber_ids(0, LIMIT));
        assert_eq!(first.notes, vec![read_limit_reached()]);

        // The first ones came over: the next read collects the ones after them.
        let imported: HashSet<String> = ids_of(&first).into_iter().collect();
        let second = read_from(&page_with_subscribers(total), Some(&imported)).await?;
        assert_eq!(ids_of(&second), subscriber_ids(LIMIT, LIMIT));
        assert_eq!(second.notes, vec![read_limit_reached()]);

        // And the one after that, the rest - reading every page to get there.
        let api = page_with_subscribers(total);
        let imported: HashSet<String> = ids_of(&first).into_iter().chain(ids_of(&second)).collect();
        let third = read_from(&api, Some(&imported)).await?;
        assert_eq!(ids_of(&third), subscriber_ids(2 * LIMIT, 2000));
        assert!(third.notes.is_empty(), "{:?}", third.notes);
        assert_eq!(api.calls_to(&subscribers_path()).len(), total / 100 + 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_page_of_them_is_not_taken_for_a_page_that_repeats_and_page_1_of_a_list_counted_from_1_still_is(
    ) -> TestResult {
        let path = subscribers_path();
        let api = statuspage_api();
        api.route(&path, vec![json(subscribers_answer(100, 0))])
            .route_with_query(
                &path,
                &[("page", "1")],
                vec![json(subscribers_answer(100, 0))],
            )
            .route_with_query(
                &path,
                &[("page", "2")],
                vec![json(subscribers_answer(100, 100))],
            )
            .route_with_query(
                &path,
                &[("page", "3")],
                vec![json(subscribers_answer(20, 200))],
            );
        // Every subscriber of the first page came over before.
        let imported: HashSet<String> = subscriber_ids(0, 100).into_iter().collect();
        let snapshot = read_from(&api, Some(&imported)).await?;
        assert_eq!(ids_of(&snapshot), subscriber_ids(100, 120));
        assert_eq!(api.calls_to(&path).len(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn only_subscribers_are_read_past_and_every_component_and_group_is_read_however_many_pages_they_take(
    ) -> TestResult {
        let components: Vec<Value> = (0..250)
            .map(|index| {
                value!({
                    "id": format!("cmp-{index}"),
                    "name": format!("Component {index}"),
                    "status": "operational",
                    "position": index,
                    "group_id": format!("grp-{}", index % 120),
                    "showcase": true,
                    "group": false
                })
            })
            .collect();
        let groups: Vec<Value> = (0..120)
            .map(|index| {
                value!({ "id": format!("grp-{index}"), "name": format!("Group {index}"), "position": index })
            })
            .collect();
        let api = statuspage_api();
        api.route(
            &format!("/v1/pages/{PUBLIC_PAGE_ID}/components"),
            vec![statuspage_paged(components)],
        )
        .route(
            &format!("/v1/pages/{PUBLIC_PAGE_ID}/component-groups"),
            vec![statuspage_paged(groups)],
        );

        // Even ids of components and groups given as brought over are read.
        let imported: HashSet<String> = ["sub1", "sub3", "cmp-0", "cmp-249", "grp-0"]
            .into_iter()
            .map(String::from)
            .collect();
        let snapshot = read_from(&api, Some(&imported)).await?;
        let page = page_of(&snapshot, PUBLIC_PAGE_ID)?;
        assert_eq!(page.resources.len(), 250);
        assert_eq!(page.groups.len(), 120);
        assert!(page
            .resources
            .iter()
            .all(|resource| resource.group_key.is_some()));
        // The public page's 250 and the internal page's one.
        assert_eq!(snapshot.monitors.len(), 251);
        assert_eq!(ids_of(&snapshot), vec!["sub2".to_string()]);
        assert!(snapshot.notes.is_empty(), "{:?}", snapshot.notes);
        Ok(())
    }
}
