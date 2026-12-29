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

/// Why a notification did not reach an owner, as a feed says it. Never what a provider answered:
/// that can hold their address or their phone number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotReached {
    /// They have every channel of it off.
    TurnedOff,
    /// They have a channel of it on, and nothing set up on any that is.
    NothingSetUp,
    /// Every attempt to reach them failed, and none is left.
    Failed,
    /// Every attempt so far failed, and a later run tries again.
    TriedAgain,
    /// Whether it reached them is not known: a provider has not answered, or OneUptime stopped
    /// while it told them.
    NotKnown,
}

impl NotReached {
    /// In the order a feed item names them.
    const ALL: [Self; 5] = [
        Self::TurnedOff,
        Self::NothingSetUp,
        Self::Failed,
        Self::TriedAgain,
        Self::NotKnown,
    ];

    /// Why, when it is certain that it did not.
    const fn reason(self) -> Option<&'static str> {
        match self {
            Self::TurnedOff => Some("as this notification is off in their settings"),
            Self::NothingSetUp => Some("as no channel they turned on for it is set up"),
            Self::Failed => Some("as every attempt to reach them failed"),
            Self::TriedAgain | Self::NotKnown => None,
        }
    }

    /// What a feed item's details say of those it is true of, before their names.
    fn opening(self) -> String {
        match (self, self.reason()) {
            (_, Some(reason)) => format!("Not notified, {reason}"),
            (Self::TriedAgain, None) => "Not notified yet, and OneUptime tries again".to_string(),
            (_, None) => "It is not known whether this reached them".to_string(),
        }
    }
}

/// Whom a notification reached, as its feed item opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reached {
    /// Owners, whom its details name.
    Owners,
    /// None of them, with why when it is the same for each.
    Nobody(Option<NotReached>),
}

impl Reached {
    /// Nobody, when `reasons` are each owner's.
    pub fn nobody(reasons: impl IntoIterator<Item = NotReached>) -> Self {
        let mut reasons = reasons.into_iter();
        let first = reasons.next();
        Self::Nobody(first.filter(|first| reasons.all(|why| why == *first)))
    }
}

/// `OwnerNotificationFeedText.created`: "Owners were notified that this incident was created."
pub fn feed_created(noun: RecordNoun, is_project_owners: bool, reached: Reached) -> String {
    let sentence = FeedMarkdown::builder()
        .lit("were notified that this ")
        .text(noun.as_str())
        .lit(" was created")
        .build();
    told(&sentence, is_project_owners, None, reached)
}

/// `OwnerNotificationFeedText.stateChanged`: "Owners were notified that this alert is now
/// **Acknowledged**."
pub fn feed_state_changed(
    noun: RecordNoun,
    state_name: Option<&str>,
    is_project_owners: bool,
    reached: Reached,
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
    told(&sentence, is_project_owners, None, reached)
}

/// `OwnerNotificationFeedText.notePosted`: "Owners were notified of the new private note."
pub fn feed_note_posted(
    is_private_note: bool,
    noun: Option<RecordNoun>,
    is_project_owners: bool,
    reached: Reached,
) -> String {
    let sentence = FeedMarkdown::builder()
        .lit("were notified of the new ")
        .text(if is_private_note { "private" } else { "public" })
        .lit(" note")
        .build();
    told(&sentence, is_project_owners, noun, reached)
}

/// `OwnerNotificationFeedText.membersAdded`: "Owners were notified that 2 incidents were added
/// to this episode."
pub fn feed_members_added(
    member_noun: &str,
    count: u64,
    is_project_owners: bool,
    reached: Reached,
) -> String {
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
    told(&sentence, is_project_owners, None, reached)
}

/// Whom a reminder reached: "No owners were reminded of this incident, as this notification is
/// off in their settings."
pub fn feed_reminded(noun: RecordNoun, is_project_owners: bool, reached: Reached) -> String {
    let sentence = FeedMarkdown::builder()
        .lit("were reminded of this ")
        .text(noun.as_str())
        .build();
    told(&sentence, is_project_owners, None, reached)
}

/// `told`: "Owners {sentence}.", or for the project's owners, told in place of a record with
/// none, "The Project Owners {sentence}, as it has no owners yet.". When it reached nobody, "No
/// owners {sentence}, {why}.", or "None of the Project Owners {sentence}, {why}. It has no
/// owners yet.".
fn told(
    sentence: &MarkdownText,
    is_project_owners: bool,
    noun: Option<RecordNoun>,
    reached: Reached,
) -> String {
    let (who, why) = match (reached, is_project_owners) {
        (Reached::Owners, false) => ("Owners ", None),
        (Reached::Owners, true) => ("The Project Owners ", None),
        (Reached::Nobody(why), false) => ("No owners ", why),
        (Reached::Nobody(why), true) => ("None of the Project Owners ", why),
    };
    let mut said = FeedMarkdown::builder().lit(who).markdown(sentence);
    if let Some(reason) = why.and_then(NotReached::reason) {
        said = said.lit(", ").lit(reason);
    }
    if is_project_owners {
        said = match (reached, noun) {
            (Reached::Owners, Some(noun)) => said.lit(", as this ").text(noun.as_str()),
            (Reached::Owners, None) => said.lit(", as it"),
            (Reached::Nobody(_), Some(noun)) => said.lit(". This ").text(noun.as_str()),
            (Reached::Nobody(_), None) => said.lit(". It"),
        }
        .lit(" has no owners yet");
    }
    said.lit(".").build().into_string()
}

/// The details of a notification's feed item (`OwnerNotificationFeedText.notifiedLineMarkdown`,
/// `reachedByPageMarkdown`): a line for each owner it reached, as `named`, then those left out
/// because the record's on-call page reached them, and those it did not reach, named together by
/// why. Empty when there is nobody to name.
pub fn feed_whom_it_reached(
    named: &[MarkdownText],
    by_page: Vec<MarkdownText>,
    not_reached: &[(NotReached, MarkdownText)],
) -> String {
    let mut paragraphs = Vec::new();
    if !named.is_empty() {
        let line = |person| FeedMarkdown::template(&["- ", "\n"], &[MarkdownArg::Markdown(person)]);
        let lines = named.iter().map(|person| line(person).into_string());
        paragraphs.push(lines.collect::<String>());
    }
    let by_page = (
        "Not notified again, as the on-call page reached them".to_string(),
        by_page,
    );
    let by_reason = NotReached::ALL.map(|reason| {
        let theirs = not_reached.iter().filter(|(why, _)| *why == reason);
        let people = theirs.map(|(_, person)| person.clone()).collect();
        (reason.opening(), people)
    });
    for (opening, mut people) in std::iter::once(by_page).chain(by_reason) {
        if people.is_empty() {
            continue;
        }
        people.sort_by_cached_key(|person: &MarkdownText| person.as_str().to_lowercase());
        let people: Vec<MarkdownArg<'_>> = people.iter().map(MarkdownArg::Markdown).collect();
        let people = FeedMarkdown::join(&people, ", ");
        let line = FeedMarkdown::builder().lit(&opening).lit(": ");
        let line = line.markdown(&people).lit(".\n").build();
        paragraphs.push(line.into_string());
    }
    paragraphs.join("\n")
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
        let owners = Reached::Owners;
        assert_eq!(
            feed_created(RecordNoun::Incident, false, owners),
            "Owners were notified that this incident was created."
        );
        assert_eq!(
            feed_created(RecordNoun::MaintenanceEvent, true, owners),
            "The Project Owners were notified that this maintenance event was created, as it has no owners yet."
        );
        assert_eq!(
            feed_state_changed(RecordNoun::Alert, Some(" Acknowledged "), false, owners),
            "Owners were notified that this alert is now **Acknowledged**."
        );
        assert_eq!(
            feed_state_changed(RecordNoun::Alert, None, false, owners),
            "Owners were notified that this alert changed state."
        );
        assert_eq!(
            feed_note_posted(true, Some(RecordNoun::Incident), true, owners),
            "The Project Owners were notified of the new private note, as this incident has no owners yet."
        );
        assert_eq!(
            feed_note_posted(false, None, false, owners),
            "Owners were notified of the new public note."
        );
        assert_eq!(
            feed_members_added("incident", 1, false, owners),
            "Owners were notified that 1 incident was added to this episode."
        );
        assert_eq!(
            feed_members_added("alert", 3, true, owners),
            "The Project Owners were notified that 3 alerts were added to this episode, as it has no owners yet."
        );
    }

    #[test]
    fn the_feed_says_that_nobody_was_told_and_why() {
        let off = Reached::Nobody(Some(NotReached::TurnedOff));
        assert_eq!(
            feed_created(RecordNoun::Incident, false, off),
            "No owners were notified that this incident was created, as this notification is off in their settings."
        );
        assert_eq!(
            feed_state_changed(
                RecordNoun::Alert,
                Some("Resolved"),
                false,
                Reached::Nobody(Some(NotReached::NothingSetUp))
            ),
            "No owners were notified that this alert is now **Resolved**, as no channel they turned on for it is set up."
        );
        assert_eq!(
            feed_members_added(
                "alert",
                2,
                true,
                Reached::Nobody(Some(NotReached::Failed))
            ),
            "None of the Project Owners were notified that 2 alerts were added to this episode, as every attempt to reach them failed. It has no owners yet."
        );
        // Each for a reason of their own, which the details say.
        assert_eq!(
            feed_note_posted(
                true,
                Some(RecordNoun::Incident),
                true,
                Reached::Nobody(None)
            ),
            "None of the Project Owners were notified of the new private note. This incident has no owners yet."
        );
        assert_eq!(
            feed_reminded(RecordNoun::MaintenanceEvent, false, off),
            "No owners were reminded of this maintenance event, as this notification is off in their settings."
        );
        assert_eq!(
            feed_reminded(RecordNoun::Alert, true, Reached::Nobody(None)),
            "None of the Project Owners were reminded of this alert. It has no owners yet."
        );
    }

    #[test]
    fn why_nobody_was_told_is_said_once_when_it_is_the_same_for_all() {
        use NotReached::{Failed, TurnedOff};
        assert_eq!(Reached::nobody([]), Reached::Nobody(None));
        assert_eq!(Reached::nobody([Failed]), Reached::Nobody(Some(Failed)));
        assert_eq!(
            Reached::nobody([TurnedOff, TurnedOff]),
            Reached::Nobody(Some(TurnedOff))
        );
        assert_eq!(
            Reached::nobody([TurnedOff, TurnedOff, Failed]),
            Reached::Nobody(None)
        );
    }

    #[test]
    fn the_details_name_everyone_and_say_why_somebody_was_not_told() {
        use NotReached::{Failed, NotKnown, NothingSetUp, TriedAgain, TurnedOff};
        let named = |name: &str| feed_person_name(Some(name), None);
        let everyone = feed_whom_it_reached(
            &[named("Bo Chen"), named("Ana Lee")],
            vec![named("Cy Diaz")],
            &[
                (NotKnown, named("Ida Ray")),
                (TurnedOff, named("eli ross")),
                (Failed, named("Gus Oye")),
                (TurnedOff, named("Dee Park")),
                (TriedAgain, named("Hal Kim")),
                (NothingSetUp, named("Fay Lin")),
            ],
        );
        assert_eq!(
            everyone,
            "- Bo Chen\n- Ana Lee\n\n\
             Not notified again, as the on-call page reached them: Cy Diaz.\n\n\
             Not notified, as this notification is off in their settings: Dee Park, eli ross.\n\n\
             Not notified, as no channel they turned on for it is set up: Fay Lin.\n\n\
             Not notified, as every attempt to reach them failed: Gus Oye.\n\n\
             Not notified yet, and OneUptime tries again: Hal Kim.\n\n\
             It is not known whether this reached them: Ida Ray.\n"
        );
        assert_eq!(feed_whom_it_reached(&[], vec![], &[]), "");
        // With nobody told, they open with the first reason.
        let bo = feed_person_name(None, Some("bo@acme.com"));
        assert_eq!(
            feed_whom_it_reached(&[], vec![], &[(Failed, bo)]),
            "Not notified, as every attempt to reach them failed: bo.\n"
        );
    }

    #[test]
    fn people_are_named_and_their_names_escaped() {
        let ana = feed_person_name(Some("Ana Lee"), Some("ana@acme.com"));
        assert_eq!(ana.as_str(), "Ana Lee");
        let by_address = feed_person_name(None, Some("bo@acme.com"));
        assert_eq!(by_address.as_str(), "bo");
        assert_eq!(feed_person_name(None, None).as_str(), UNKNOWN_USER);
        let starred = feed_person_name(Some("*Eve*"), None);
        assert_ne!(starred.as_str(), "*Eve*");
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
