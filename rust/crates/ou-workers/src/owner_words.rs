//! What the owner notifications say, in Node's words: the SMS and the call each owner gets, the
//! push, and the feed item that says whom a notification reached (Node's
//! `buildNotificationSms`, `PushNotificationUtil`, `OwnerNotificationFeedText`).
//!
//! Owner notifications go to a project's own team, so they are English (`rust/locales/README.md`).

use std::collections::BTreeMap;

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::member_name;
use serde_json::{Map, Value};

/// The email var that carries a push's data (`PushNotificationMessage.data`) to
/// [`crate::user_notifications`], which sends it with the push.
pub const PUSH_DATA_VAR: &str = "pushData";

/// The email var that carries a browser push notification's replacement tag
/// (`PushNotificationMessage.tag`): a browser puts it in the place of the last one with the same
/// tag. A tag that does not end with an id is given the record that the notice is about, or the
/// page it opens, when it is sent; a notice of several records, or of one that neither its data
/// nor its page names, ends its tag with the right id itself.
pub const PUSH_TAG_VAR: &str = "pushTag";

/// The email var that carries a browser push notification's icon URL
/// (`PushNotificationMessage.icon`).
pub const PUSH_ICON_VAR: &str = "pushIcon";

/// The email var that carries a browser push notification's badge URL
/// (`PushNotificationMessage.badge`).
pub const PUSH_BADGE_VAR: &str = "pushBadge";

/// The email var that carries whether a browser push notification stays on screen until dismissed
/// (`PushNotificationMessage.requireInteraction`).
pub const PUSH_REQUIRE_INTERACTION_VAR: &str = "pushRequireInteraction";

/// `getOwnerAddedPushTag(noun)` (`ResourceOwnersAdded.ts`): `"kubernetes-cluster-owner-added"`.
pub fn owner_added_push_tag(noun: &str) -> String {
    let mut words = String::with_capacity(noun.len());
    let mut in_sep = true;
    for ch in noun.to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            words.push(ch);
            in_sep = false;
        } else if !in_sep {
            words.push('-');
            in_sep = true;
        }
    }
    let trimmed = words.trim_matches('-');
    format!("{trimmed}-owner-added")
}

/// What a person with neither a name nor an address is called in a feed item
/// (`OwnerNotificationFeedText.personName`).
pub const UNKNOWN_USER: &str = "Unknown user";

/// `buildNotificationSms(sentence)`: "OneUptime: {sentence} Reply STOP...", with how to turn
/// the texts off.
pub fn sms(sentence: &str) -> String {
    ou_notifications::telephony_config::build_notification_sms(sentence)
}

/// The call an owner gets: Node's framing around `sentence`, with how to turn the calls off.
pub fn call(sentence: &str) -> String {
    format!(
        "This is a message from OneUptime. {sentence} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
    )
}

/// A record as the notifications name it: "{number} ({title})", or its title alone when it
/// has no number.
pub fn identifier(number_label: &str, title: &str) -> String {
    if number_label.is_empty() {
        title.to_string()
    } else {
        format!("{number_label} ({title})")
    }
}

/// `UppercaseFirst`: a word with its first letter made upper case.
pub fn uppercase_first(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The records an owner feed item is about (`OwnerNotificationRecordNoun`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordNoun {
    /// "incident".
    Incident,
    /// "alert".
    Alert,
    /// "incident episode".
    IncidentEpisode,
    /// "alert episode".
    AlertEpisode,
    /// "maintenance event".
    MaintenanceEvent,
}

impl RecordNoun {
    /// The noun, as the feed says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
            Self::IncidentEpisode => "incident episode",
            Self::AlertEpisode => "alert episode",
            Self::MaintenanceEvent => "maintenance event",
        }
    }
}

/// `OwnerNotificationFeedText.created`: "Owners were notified that this incident was created."
pub fn feed_created(noun: RecordNoun, is_project_owners: bool) -> String {
    let sentence = FeedMarkdown::builder()
        .lit("were notified that this ")
        .text(noun.as_str())
        .lit(" was created")
        .build();
    told(&sentence, is_project_owners, None)
}

/// `OwnerNotificationFeedText.stateChanged`: "Owners were notified that this alert is now
/// **Acknowledged**."
pub fn feed_state_changed(
    noun: RecordNoun,
    state_name: Option<&str>,
    is_project_owners: bool,
) -> String {
    let state_name = state_name.map(str::trim).unwrap_or_default();
    let sentence = if state_name.is_empty() {
        FeedMarkdown::builder()
            .lit("were notified that this ")
            .text(noun.as_str())
            .lit(" changed state")
            .build()
    } else {
        FeedMarkdown::builder()
            .lit("were notified that this ")
            .text(noun.as_str())
            .lit(" is now **")
            .text(state_name)
            .lit("**")
            .build()
    };
    told(&sentence, is_project_owners, None)
}

/// `OwnerNotificationFeedText.notePosted`: "Owners were notified of the new private note."
pub fn feed_note_posted(
    is_private_note: bool,
    noun: Option<RecordNoun>,
    is_project_owners: bool,
) -> String {
    let sentence = FeedMarkdown::builder()
        .lit("were notified of the new ")
        .text(if is_private_note { "private" } else { "public" })
        .lit(" note")
        .build();
    told(&sentence, is_project_owners, noun)
}

/// `OwnerNotificationFeedText.reminder`: "Owners were reminded that this incident is still
/// **Acknowledged**, open for **2 hours**."
pub fn feed_reminder(
    noun: RecordNoun,
    state_name: Option<&str>,
    open_duration: Option<&str>,
    is_project_owners: bool,
) -> String {
    let state_name = state_name.map(str::trim).unwrap_or_default();
    let open_duration = open_duration.map(str::trim).unwrap_or_default();
    let state = if state_name.is_empty() {
        FeedMarkdown::builder().lit(" still open").build()
    } else {
        FeedMarkdown::builder()
            .lit(" still **")
            .text(state_name)
            .lit("**")
            .build()
    };
    let duration = if open_duration.is_empty() {
        MarkdownText::default()
    } else {
        FeedMarkdown::builder()
            .lit(", open for **")
            .text(open_duration)
            .lit("**")
            .build()
    };
    let sentence = FeedMarkdown::builder()
        .lit("were reminded that this ")
        .text(noun.as_str())
        .lit(" is")
        .markdown(&state)
        .markdown(&duration)
        .build();
    told(&sentence, is_project_owners, None)
}

/// `OwnerNotificationFeedText.membersAdded`: "Owners were notified that 2 incidents were added
/// to this episode."
pub fn feed_members_added(member_noun: &str, count: u64, is_project_owners: bool) -> String {
    let members = if count == 1 {
        format!("1 {member_noun} was")
    } else {
        format!("{count} {member_noun}s were")
    };
    let sentence = FeedMarkdown::builder()
        .lit("were notified that ")
        .text(&members)
        .lit(" added to this episode")
        .build();
    told(&sentence, is_project_owners, None)
}

/// `told`: "Owners {sentence}.", or for the project's owners, told in place of a record with
/// none, "The Project Owners {sentence}, as it has no owners yet.".
fn told(sentence: &MarkdownText, is_project_owners: bool, noun: Option<RecordNoun>) -> String {
    if !is_project_owners {
        return FeedMarkdown::builder()
            .lit("Owners ")
            .markdown(sentence)
            .lit(".")
            .build()
            .into_string();
    }
    let reason = match noun {
        Some(noun) => FeedMarkdown::builder()
            .lit(", as this ")
            .text(noun.as_str())
            .lit(" has no owners yet")
            .build(),
        None => FeedMarkdown::builder()
            .lit(", as it has no owners yet")
            .build(),
    };
    FeedMarkdown::builder()
        .lit("The Project Owners ")
        .markdown(sentence)
        .markdown(&reason)
        .lit(".")
        .build()
        .into_string()
}

/// `OwnerNotificationFeedText.notifiedLineMarkdown`: "- {person}\n".
pub fn feed_notified_line(person: &MarkdownText) -> String {
    FeedMarkdown::template(&["- ", "\n"], &[MarkdownArg::Markdown(person)]).into_string()
}

/// `OwnerNotificationFeedText.reachedByPageMarkdown`: the owners left out because the record's
/// on-call page reached them, named apart; nothing when there are none.
pub fn feed_reached_by_page(people: &[MarkdownText]) -> String {
    if people.is_empty() {
        return String::new();
    }
    let args: Vec<MarkdownArg<'_>> = people.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&args, ", ");
    FeedMarkdown::template(
        &[
            "\nNot notified again, as the on-call page reached them: ",
            ".\n",
        ],
        &[MarkdownArg::Markdown(&joined)],
    )
    .into_string()
}

/// `OwnerNotificationFeedText.personName`: a member's name, else the part of their address
/// before the "@", else "Unknown user".
pub fn feed_person_name(name: Option<&str>, email: Option<&str>) -> MarkdownText {
    let named = member_name(name, email);
    let named = if named.is_empty() {
        UNKNOWN_USER.to_string()
    } else {
        named
    };
    FeedMarkdown::builder().text(&named).build()
}

/// A push, as Node's `PushNotificationUtil` makes it: its title, body, the page a tap opens,
/// its browser replacement tag and `requireInteraction`, and the data the apps read to open the
/// record.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnerPush {
    /// The title.
    pub title: String,
    /// The body.
    pub body: String,
    /// The page a tap opens (`clickAction`); none for a push that opens none.
    pub url: Option<String>,
    /// Browser notification replacement tag ([`PUSH_TAG_VAR`]).
    pub tag: Option<String>,
    /// Whether the browser keeps the notification on screen until dismissed.
    pub require_interaction: bool,
    /// The push's data (`PushNotificationMessage.data`).
    pub data: BTreeMap<String, String>,
}

impl OwnerPush {
    /// `createGenericNotification`: data `{type: "generic", url}`, no tag of its own,
    /// `requireInteraction: false`.
    pub fn generic(title: impl Into<String>, body: impl Into<String>, url: Option<&str>) -> Self {
        let url = url.filter(|url| !url.is_empty()).map(str::to_string);
        let mut data = BTreeMap::from([("type".to_string(), "generic".to_string())]);
        if let Some(url) = &url {
            data.insert("url".to_string(), url.clone());
        }
        Self {
            title: title.into(),
            body: body.into(),
            url,
            tag: None,
            require_interaction: false,
            data,
        }
    }

    /// Sets the browser notification replacement tag ([`PUSH_TAG_VAR`]).
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        let tag = tag.into();
        if !tag.is_empty() {
            self.tag = Some(tag);
        }
        self
    }

    /// Sets whether the browser keeps the notification visible until dismissed.
    pub const fn with_require_interaction(mut self, require_interaction: bool) -> Self {
        self.require_interaction = require_interaction;
        self
    }

    /// Writes the push's data, tag, and `requireInteraction` into the email vars, for the push
    /// sender to carry them ([`PUSH_DATA_VAR`], [`PUSH_TAG_VAR`], [`PUSH_REQUIRE_INTERACTION_VAR`]).
    pub fn carry_data_in(&self, vars: &mut Map<String, Value>) {
        let data: Map<String, Value> = self
            .data
            .iter()
            .map(|(key, value)| (key.clone(), Value::String(value.clone())))
            .collect();
        vars.insert(PUSH_DATA_VAR.to_string(), Value::Object(data));
        if let Some(tag) = self.tag.as_deref().filter(|tag| !tag.is_empty()) {
            vars.insert(PUSH_TAG_VAR.to_string(), Value::String(tag.to_string()));
        }
        vars.insert(
            PUSH_REQUIRE_INTERACTION_VAR.to_string(),
            Value::Bool(self.require_interaction),
        );
    }
}

/// The data of a push about one record (`entityType`, `entityId`, `projectId`, ...), the
/// values given that are not empty.
fn record_data(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

/// The record a page or an owner notification is about (`OnCallPageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushRecordKind {
    /// An incident.
    Incident,
    /// An alert.
    Alert,
}

/// `createIncidentCreatedNotification` / `createAlertCreatedNotification` (English
/// `getOnCallPagePushWords`): "New Incident #12: {title}" / "A new incident has been created:
/// #12 ({title}) in {project}. Click to view details."
pub fn push_record_created(
    kind: PushRecordKind,
    number_label: &str,
    title: &str,
    project_name: &str,
    view_link: &str,
    record_id: &str,
    project_id: &str,
) -> OwnerPush {
    let (label, noun, kind_name) = match kind {
        PushRecordKind::Incident => ("Incident", "incident", "incident"),
        PushRecordKind::Alert => ("Alert", "alert", "alert"),
    };
    let push_title = if number_label.is_empty() {
        format!("New {label}: {title}")
    } else {
        format!("New {label} {number_label}: {title}")
    };
    let body = format!(
        "A new {noun} has been created: {} in {project_name}. Click to view details.",
        identifier(number_label, title)
    );
    let title_key = format!("{kind_name}Title");
    let push_type = format!("{kind_name}-created");
    OwnerPush {
        title: push_title,
        body,
        url: Some(view_link.to_string()).filter(|url| !url.is_empty()),
        tag: Some(push_type.clone()),
        require_interaction: true,
        data: record_data(&[
            ("type", &push_type),
            ("entityType", kind_name),
            ("entityId", record_id),
            ("projectId", project_id),
            (&title_key, title),
            ("projectName", project_name),
            ("url", view_link),
        ]),
    }
}

/// Inputs for [`push_incident_state_changed`].
#[derive(Debug, Clone, Copy)]
pub struct IncidentStateChangedPushInput<'a> {
    /// Formatted incident number label (e.g. `"#7"`).
    pub number_label: &'a str,
    /// Incident title.
    pub title: &'a str,
    /// Project name.
    pub project_name: &'a str,
    /// New incident state name.
    pub new_state: &'a str,
    /// Previous state name, when known.
    pub previous_state: Option<&'a str>,
    /// Dashboard link to view the incident.
    pub view_link: &'a str,
    /// Incident ID.
    pub incident_id: &'a str,
    /// Owning project ID.
    pub project_id: &'a str,
}

/// `createIncidentStateChangedNotification`: "Incident #12 Updated: {title}" / "Incident #12
/// ({title}) state changed from A to B in {project}. Click to view details."
pub fn push_incident_state_changed(input: &IncidentStateChangedPushInput<'_>) -> OwnerPush {
    let IncidentStateChangedPushInput {
        number_label,
        title,
        project_name,
        new_state,
        previous_state,
        view_link,
        incident_id,
        project_id,
    } = *input;
    let incident = identifier(number_label, title);
    let change = match previous_state.filter(|state| !state.is_empty()) {
        Some(previous) => {
            format!("Incident {incident} state changed from {previous} to {new_state}")
        }
        None => format!("Incident {incident} state changed to {new_state}"),
    };
    let number = if number_label.is_empty() {
        String::new()
    } else {
        format!(" {number_label}")
    };
    OwnerPush {
        title: format!("Incident{number} Updated: {title}"),
        body: format!("{change} in {project_name}. Click to view details."),
        url: Some(view_link.to_string()).filter(|url| !url.is_empty()),
        tag: Some("incident-state-changed".to_string()),
        require_interaction: true,
        data: record_data(&[
            ("type", "incident-state-changed"),
            ("entityType", "incident"),
            ("entityId", incident_id),
            ("projectId", project_id),
            ("incidentTitle", title),
            ("projectName", project_name),
            ("newState", new_state),
            ("previousState", previous_state.unwrap_or_default()),
            ("url", view_link),
        ]),
    }
}

/// `createIncidentNotePostedNotification`: "Private Note Added: Incident #12 - {title}".
pub fn push_incident_note_posted(
    number_label: &str,
    title: &str,
    project_name: &str,
    is_private_note: bool,
    view_link: &str,
    incident_id: &str,
    project_id: &str,
) -> OwnerPush {
    let note = if is_private_note { "Private" } else { "Public" };
    let number = if number_label.is_empty() {
        String::new()
    } else {
        format!(" {number_label}")
    };
    OwnerPush {
        title: format!("{note} Note Added: Incident{number} - {title}"),
        body: format!(
            "A {} note has been posted on incident {} in {project_name}. Click to view details.",
            note.to_lowercase(),
            identifier(number_label, title)
        ),
        url: Some(view_link.to_string()).filter(|url| !url.is_empty()),
        tag: Some("incident-note-posted".to_string()),
        require_interaction: true,
        data: record_data(&[
            ("type", "incident-note-posted"),
            ("entityType", "incident"),
            ("entityId", incident_id),
            ("projectId", project_id),
            ("incidentTitle", title),
            ("projectName", project_name),
            (
                "isPrivateNote",
                if is_private_note { "true" } else { "false" },
            ),
            ("url", view_link),
        ]),
    }
}

/// `createMonitorStatusChangedNotification`: "Monitor Offline: {name}".
pub fn push_monitor_status_changed(
    monitor_name: &str,
    project_name: &str,
    new_status: &str,
    previous_status: Option<&str>,
    view_link: &str,
    monitor_id: &str,
    project_id: &str,
) -> OwnerPush {
    let change = match previous_status.filter(|status| !status.is_empty()) {
        Some(previous) => format!("Monitor status changed from {previous} to {new_status}"),
        None => format!("Monitor status changed to {new_status}"),
    };
    OwnerPush {
        title: format!("Monitor {new_status}: {monitor_name}"),
        body: format!("{change} in {project_name}. Click to view details."),
        url: Some(view_link.to_string()).filter(|url| !url.is_empty()),
        tag: Some("monitor-status-changed".to_string()),
        require_interaction: true,
        data: record_data(&[
            ("type", "monitor-status-changed"),
            ("entityType", "monitor"),
            ("entityId", monitor_id),
            ("projectId", project_id),
            ("monitorName", monitor_name),
            ("projectName", project_name),
            ("newStatus", new_status),
            ("previousStatus", previous_status.unwrap_or_default()),
            ("url", view_link),
        ]),
    }
}

/// `createMonitorCreatedNotification`: "OneUptime: New Monitor Created".
pub fn push_monitor_created(monitor_name: &str, view_link: &str, monitor_id: &str) -> OwnerPush {
    OwnerPush {
        title: "OneUptime: New Monitor Created".to_string(),
        body: format!("New monitor was created: {monitor_name}"),
        url: Some(view_link.to_string()).filter(|url| !url.is_empty()),
        tag: Some("monitor-created".to_string()),
        require_interaction: false,
        data: record_data(&[
            ("type", "monitor-created"),
            ("monitorId", monitor_id),
            ("monitorName", monitor_name),
            ("url", view_link),
        ]),
    }
}

/// `createScheduledMaintenanceNotification`: "Scheduled Maintenance #3 Ongoing: {title}".
pub fn push_scheduled_maintenance(
    number_label: &str,
    title: &str,
    project_name: &str,
    state: &str,
    view_link: &str,
    scheduled_maintenance_id: &str,
    project_id: &str,
) -> OwnerPush {
    let number = if number_label.is_empty() {
        String::new()
    } else {
        format!(" {number_label}")
    };
    OwnerPush {
        title: format!("Scheduled Maintenance{number} {state}: {title}"),
        body: format!(
            "Scheduled maintenance {} {} in {project_name}. Click to view details.",
            identifier(number_label, title),
            state.to_lowercase()
        ),
        url: Some(view_link.to_string()).filter(|url| !url.is_empty()),
        tag: Some("scheduled-maintenance".to_string()),
        require_interaction: false,
        data: record_data(&[
            ("type", "scheduled-maintenance"),
            ("entityType", "scheduled-maintenance"),
            ("entityId", scheduled_maintenance_id),
            ("projectId", project_id),
            ("title", title),
            ("projectName", project_name),
            ("state", state),
            ("url", view_link),
        ]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sms_and_call_say_how_to_turn_them_off() {
        assert_eq!(
            sms("New incident created: #7 (DB down)."),
            ou_notifications::telephony_config::build_notification_sms(
                "New incident created: #7 (DB down)."
            )
        );
        assert!(sms("x").starts_with("OneUptime: x "));
        assert_eq!(
            call("New incident created: #7 (DB down)."),
            "This is a message from OneUptime. New incident created: #7 (DB down). To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        );
        assert_eq!(identifier("#7", "DB down"), "#7 (DB down)");
        assert_eq!(identifier("", "DB down"), "DB down");
        assert_eq!(uppercase_first("acknowledged"), "Acknowledged");
    }

    #[test]
    fn the_feed_says_who_was_told_as_node_did() {
        assert_eq!(
            feed_created(RecordNoun::Incident, false),
            "Owners were notified that this incident was created."
        );
        assert_eq!(
            feed_created(RecordNoun::MaintenanceEvent, true),
            "The Project Owners were notified that this maintenance event was created, as it has no owners yet."
        );
        assert_eq!(
            feed_state_changed(RecordNoun::Alert, Some(" Acknowledged "), false),
            "Owners were notified that this alert is now **Acknowledged**."
        );
        assert_eq!(
            feed_state_changed(RecordNoun::Alert, None, false),
            "Owners were notified that this alert changed state."
        );
        assert_eq!(
            feed_note_posted(true, Some(RecordNoun::Incident), true),
            "The Project Owners were notified of the new private note, as this incident has no owners yet."
        );
        assert_eq!(
            feed_note_posted(false, None, false),
            "Owners were notified of the new public note."
        );
        assert_eq!(
            feed_members_added("incident", 1, false),
            "Owners were notified that 1 incident was added to this episode."
        );
        assert_eq!(
            feed_members_added("alert", 3, true),
            "The Project Owners were notified that 3 alerts were added to this episode, as it has no owners yet."
        );
        assert_eq!(
            feed_reminder(RecordNoun::Incident, Some("Acknowledged"), Some("2 hours"), false),
            "Owners were reminded that this incident is still **Acknowledged**, open for **2 hours**."
        );
        assert_eq!(
            feed_reminder(RecordNoun::Alert, None, None, false),
            "Owners were reminded that this alert is still open."
        );
    }

    #[test]
    fn people_are_named_and_their_names_escaped() {
        let ana = feed_person_name(Some("Ana Lee"), Some("ana@acme.com"));
        assert_eq!(feed_notified_line(&ana), "- Ana Lee\n");
        let by_address = feed_person_name(None, Some("bo@acme.com"));
        assert_eq!(by_address.as_str(), "bo");
        assert_eq!(feed_person_name(None, None).as_str(), UNKNOWN_USER);
        let starred = feed_person_name(Some("*Eve*"), None);
        assert_ne!(starred.as_str(), "*Eve*");
        assert_eq!(feed_reached_by_page(&[]), "");
        assert_eq!(
            feed_reached_by_page(&[ana, by_address]),
            "\nNot notified again, as the on-call page reached them: Ana Lee, bo.\n"
        );
    }

    #[test]
    fn pushes_carry_what_the_apps_open_the_record_by() {
        let push = push_record_created(
            PushRecordKind::Incident,
            "#7",
            "DB down",
            "Acme",
            "https://x/dashboard/p/incidents/i",
            "i",
            "p",
        );
        assert_eq!(push.title, "New Incident #7: DB down");
        assert_eq!(
            push.body,
            "A new incident has been created: #7 (DB down) in Acme. Click to view details."
        );
        assert_eq!(
            push.data.get("entityType").map(String::as_str),
            Some("incident")
        );
        assert_eq!(
            push.data.get("type").map(String::as_str),
            Some("incident-created")
        );
        assert_eq!(
            push.data.get("incidentTitle").map(String::as_str),
            Some("DB down")
        );
        let alert = push_record_created(PushRecordKind::Alert, "", "CPU", "Acme", "", "a", "p");
        assert_eq!(alert.title, "New Alert: CPU");
        assert_eq!(alert.url, None);
        let generic = OwnerPush::generic("T", "B", Some("https://x"));
        assert_eq!(
            generic.data.get("type").map(String::as_str),
            Some("generic")
        );
        assert_eq!(
            generic.data.get("url").map(String::as_str),
            Some("https://x")
        );
        let mut vars = Map::new();
        generic.carry_data_in(&mut vars);
        assert_eq!(vars[PUSH_DATA_VAR]["type"], "generic");
        assert!(!vars.contains_key(PUSH_TAG_VAR));
        assert_eq!(vars[PUSH_REQUIRE_INTERACTION_VAR], false);
        assert_eq!(push.tag.as_deref(), Some("incident-created"));
        assert!(push.require_interaction);
        assert_eq!(alert.tag.as_deref(), Some("alert-created"));
        assert!(alert.require_interaction);
        assert_eq!(
            owner_added_push_tag("Kubernetes cluster"),
            "kubernetes-cluster-owner-added"
        );
        assert_eq!(
            owner_added_push_tag("XCP-ng pool"),
            "xcp-ng-pool-owner-added"
        );
        assert_eq!(
            owner_added_push_tag("on-call policy"),
            "on-call-policy-owner-added"
        );
        let state = push_incident_state_changed(&IncidentStateChangedPushInput {
            number_label: "#7",
            title: "DB down",
            project_name: "Acme",
            new_state: "Resolved",
            previous_state: Some("Acknowledged"),
            view_link: "",
            incident_id: "i",
            project_id: "p",
        });
        assert_eq!(state.title, "Incident #7 Updated: DB down");
        assert_eq!(state.tag.as_deref(), Some("incident-state-changed"));
        assert!(state.require_interaction);
        assert_eq!(
            state.body,
            "Incident #7 (DB down) state changed from Acknowledged to Resolved in Acme. Click to view details."
        );
        let maintenance =
            push_scheduled_maintenance("#3", "Upgrade", "Acme", "Ongoing", "", "s", "p");
        assert_eq!(
            maintenance.title,
            "Scheduled Maintenance #3 Ongoing: Upgrade"
        );
        assert_eq!(maintenance.tag.as_deref(), Some("scheduled-maintenance"));
        assert!(!maintenance.require_interaction);
        assert_eq!(
            maintenance.body,
            "Scheduled maintenance #3 (Upgrade) ongoing in Acme. Click to view details."
        );
        let monitor = push_monitor_status_changed("API", "Acme", "Offline", None, "", "m", "p");
        assert_eq!(monitor.title, "Monitor Offline: API");
        assert_eq!(monitor.tag.as_deref(), Some("monitor-status-changed"));
        assert!(monitor.require_interaction);
        assert_eq!(
            monitor.body,
            "Monitor status changed to Offline in Acme. Click to view details."
        );
        let note = push_incident_note_posted("#7", "DB down", "Acme", true, "", "i", "p");
        assert_eq!(note.title, "Private Note Added: Incident #7 - DB down");
        assert_eq!(note.tag.as_deref(), Some("incident-note-posted"));
        assert!(note.require_interaction);
        let created = push_monitor_created("API", "https://x/m", "m");
        assert_eq!(created.body, "New monitor was created: API");
        assert_eq!(created.url.as_deref(), Some("https://x/m"));
        assert_eq!(created.tag.as_deref(), Some("monitor-created"));
        assert!(!created.require_interaction);
    }
}
