//! What an import reads, plans, selects and reports, as Node's
//! `Types/ToolImport/*` write it: the JSON shapes the Dashboard reads
//! (`ToolImportPlan`, `ToolImportReport`, `ToolImportRunView`) and the
//! snapshot a run keeps between its read and its import.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};

// ---------------------------------------------------------------------------
// Sources, kinds and statuses.
// ---------------------------------------------------------------------------

/// The tools an import reads (`ToolImportSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ToolImportSource {
    /// Opsgenie.
    OpsGenie,
    /// incident.io.
    IncidentIo,
    /// PagerDuty.
    PagerDuty,
    /// Splunk On-Call (VictorOps).
    SplunkOnCall,
    /// Grafana OnCall.
    GrafanaOnCall,
    /// UptimeRobot.
    UptimeRobot,
    /// Pingdom.
    Pingdom,
    /// Better Stack.
    BetterStack,
    /// StatusCake.
    StatusCake,
    /// Uptime Kuma (a file).
    UptimeKuma,
    /// Atlassian Statuspage.
    AtlassianStatuspage,
}

impl ToolImportSource {
    /// Every source, in the order the Dashboard lists them (`AllToolImportSources`).
    pub const ALL: [ToolImportSource; 11] = [
        Self::OpsGenie,
        Self::PagerDuty,
        Self::IncidentIo,
        Self::SplunkOnCall,
        Self::GrafanaOnCall,
        Self::UptimeRobot,
        Self::AtlassianStatuspage,
        Self::BetterStack,
        Self::Pingdom,
        Self::StatusCake,
        Self::UptimeKuma,
    ];

    /// The value stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpsGenie => "OpsGenie",
            Self::IncidentIo => "IncidentIo",
            Self::PagerDuty => "PagerDuty",
            Self::SplunkOnCall => "SplunkOnCall",
            Self::GrafanaOnCall => "GrafanaOnCall",
            Self::UptimeRobot => "UptimeRobot",
            Self::Pingdom => "Pingdom",
            Self::BetterStack => "BetterStack",
            Self::StatusCake => "StatusCake",
            Self::UptimeKuma => "UptimeKuma",
            Self::AtlassianStatuspage => "AtlassianStatuspage",
        }
    }

    /// `isToolImportSource`: exactly one of the stored values.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|source| source.as_str() == value)
    }
}

/// What an import brings over (`ToolImportResourceKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ToolImportResourceKind {
    /// Someone in the tool: invited to, or matched in, the project.
    Person,
    /// A team.
    Team,
    /// A service.
    Service,
    /// An incident severity.
    IncidentSeverity,
    /// An incident state.
    IncidentState,
    /// An incident role.
    IncidentRole,
    /// An incident custom field.
    IncidentCustomField,
    /// An on-call schedule.
    OnCallSchedule,
    /// An on-call (escalation) policy.
    OnCallPolicy,
    /// A monitor.
    Monitor,
    /// A status page.
    StatusPage,
    /// Someone who gets a status page's updates by email.
    StatusPageSubscriber,
}

/// A list of a tool that no kind stands for (`ToolImportOtherList`): a `CouldNotRead` note names it
/// when the key may not read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolImportOtherList {
    /// The certificates StatusCake checks.
    SslCheck,
    /// The heartbeats StatusCake waits for.
    HeartbeatCheck,
    /// The maintenance windows of StatusCake.
    MaintenanceWindow,
    /// The groups of a Statuspage page.
    ComponentGroup,
}

impl ToolImportOtherList {
    /// The value stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SslCheck => "SslCheck",
            Self::HeartbeatCheck => "HeartbeatCheck",
            Self::MaintenanceWindow => "MaintenanceWindow",
            Self::ComponentGroup => "ComponentGroup",
        }
    }
}

impl ToolImportResourceKind {
    /// The order an import creates them in (`ToolImportResourceKindOrder`).
    pub const ORDER: [ToolImportResourceKind; 12] = [
        Self::Person,
        Self::Team,
        Self::Service,
        Self::IncidentSeverity,
        Self::IncidentState,
        Self::IncidentRole,
        Self::IncidentCustomField,
        Self::OnCallSchedule,
        Self::OnCallPolicy,
        Self::Monitor,
        Self::StatusPage,
        Self::StatusPageSubscriber,
    ];

    /// The value stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "Person",
            Self::Team => "Team",
            Self::Service => "Service",
            Self::IncidentSeverity => "IncidentSeverity",
            Self::IncidentState => "IncidentState",
            Self::IncidentRole => "IncidentRole",
            Self::IncidentCustomField => "IncidentCustomField",
            Self::OnCallSchedule => "OnCallSchedule",
            Self::OnCallPolicy => "OnCallPolicy",
            Self::Monitor => "Monitor",
            Self::StatusPage => "StatusPage",
            Self::StatusPageSubscriber => "StatusPageSubscriber",
        }
    }

    /// `isToolImportResourceKind`.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ORDER.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The most items of the kind one import creates (`TOOL_IMPORT_MAX_ITEMS_PER_KIND`).
    pub fn max_items(self) -> usize {
        match self {
            Self::Person => 500,
            Self::Team => 200,
            Self::Service => 500,
            Self::IncidentSeverity | Self::IncidentState | Self::IncidentRole => 25,
            Self::IncidentCustomField => 100,
            Self::OnCallSchedule | Self::OnCallPolicy => 200,
            Self::Monitor => 1000,
            Self::StatusPage => 50,
            Self::StatusPageSubscriber => 5000,
        }
    }

    /// Whether the kind counts towards `TOOL_IMPORT_MAX_ITEMS`
    /// (`TOOL_IMPORT_KINDS_OUTSIDE_TOTAL` holds subscribers).
    pub fn counts_towards_total(self) -> bool {
        self != Self::StatusPageSubscriber
    }
}

/// `getToolImportItemKey`.
pub fn item_key(kind: ToolImportResourceKind, source_id: &str) -> String {
    format!("{}:{source_id}", kind.as_str())
}

/// A run's status (`ToolImportRunStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolImportRunStatus {
    /// The tool is being read, on a worker.
    Reading,
    /// What was read waits for the person to choose.
    ReadyToReview,
    /// What they chose is being created, on a worker.
    Importing,
    /// Done.
    Completed,
    /// It stopped, and says why.
    Failed,
    /// Discarded, or stopped by the person.
    Cancelled,
    /// A preview left for more than a day.
    Expired,
}

impl ToolImportRunStatus {
    /// The value stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reading => "Reading",
            Self::ReadyToReview => "ReadyToReview",
            Self::Importing => "Importing",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Expired => "Expired",
        }
    }

    /// `isToolImportRunStatus`.
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Reading,
            Self::ReadyToReview,
            Self::Importing,
            Self::Completed,
            Self::Failed,
            Self::Cancelled,
            Self::Expired,
        ]
        .into_iter()
        .find(|status| status.as_str() == value)
    }

    /// `ActiveToolImportRunStatuses`: a worker has it.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Reading | Self::Importing)
    }
}

// ---------------------------------------------------------------------------
// Limits (`ToolImportLimits`).
// ---------------------------------------------------------------------------

/// The most items one import creates, people to policies (subscribers apart).
pub const TOOL_IMPORT_MAX_ITEMS: usize = 2000;
/// The most layers one schedule is given.
pub const TOOL_IMPORT_MAX_LAYERS_PER_SCHEDULE: usize = 20;
/// The most levels one policy is given.
pub const TOOL_IMPORT_MAX_LEVELS_PER_POLICY: usize = 25;
/// The most options of a custom field.
pub const TOOL_IMPORT_MAX_CUSTOM_FIELD_OPTIONS: usize = 200;
/// The most requests one read sends.
pub const TOOL_IMPORT_MAX_REQUESTS: u32 = 2000;
/// The most records of one kind one read keeps.
pub const TOOL_IMPORT_MAX_RECORDS_PER_KIND: usize = 5000;
/// How long one read may take.
pub const TOOL_IMPORT_READ_TIMEOUT_MS: i64 = 15 * 60 * 1000;
/// How long one request may take.
pub const TOOL_IMPORT_REQUEST_TIMEOUT_MS: u64 = 30 * 1000;
/// The largest answer read.
pub const TOOL_IMPORT_MAX_RESPONSE_BYTES: usize = 20 * 1024 * 1024;
/// How long a preview waits for the person.
pub const TOOL_IMPORT_REVIEW_EXPIRES_AFTER_MS: i64 = 24 * 60 * 60 * 1000;
/// The longest name kept.
pub const TOOL_IMPORT_MAX_NAME_LENGTH: usize = 100;
/// The longest description kept.
pub const TOOL_IMPORT_MAX_DESCRIPTION_LENGTH: usize = 500;
/// The longest API key accepted.
pub const TOOL_IMPORT_MAX_API_KEY_LENGTH: usize = 512;
/// The largest file read.
pub const TOOL_IMPORT_MAX_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
/// The longest file name kept.
pub const TOOL_IMPORT_MAX_FILE_NAME_LENGTH: usize = 200;

// ---------------------------------------------------------------------------
// Notes (`ToolImportNote`).
// ---------------------------------------------------------------------------

macro_rules! note_codes {
    ($($code:ident),* $(,)?) => {
        /// What a note says, as a code the Dashboard words (`ToolImportNoteCode`).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[allow(missing_docs)]
        pub enum NoteCode {
            $($code,)*
        }

        impl NoteCode {
            /// The code as stored and sent.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$code => stringify!($code),)*
                }
            }

            /// `isToolImportNoteCode`.
            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    $(stringify!($code) => Some(Self::$code),)*
                    _ => None,
                }
            }
        }
    };
}

note_codes!(
    PersonNoEmail,
    PersonDeactivated,
    PersonNotInvited,
    NoPermission,
    NeedsPlan,
    OverLimit,
    NothingToPage,
    PolicyTemplated,
    StateNotNeeded,
    RoleReporter,
    CustomFieldFromCatalog,
    CustomFieldTypeNotSupported,
    NotSelected,
    StoppedPartWay,
    PersonAlreadyMember,
    NameExists,
    TeamNameExists,
    AlreadyImported,
    UnfinishedStays,
    StateMatchedToCreated,
    StateMatchedToResolved,
    RoleMatchedToPrimary,
    ImportedBeforeDeletedSince,
    UnfinishedIsCompleted,
    TurnedOffInSource,
    NotOnAnything,
    ScheduleSplit,
    TimezoneUnknown,
    RotationEnded,
    RotationEnds,
    RotationNotStarted,
    RotationGaps,
    RotationNonPersonTurns,
    RotationUnevenShifts,
    RotationScheduledChange,
    RotationLayers,
    RotationNobody,
    RotationOneOff,
    RotationApproximated,
    RotationTimezoneConverted,
    ScheduleFromCalendarLink,
    PolicyFirstStepWaits,
    PolicyWaitsForClose,
    PolicyNextOnCall,
    PolicyOneRotation,
    PolicyTeamAdmins,
    PolicyBranch,
    PolicyChannelStep,
    PolicyHandsOver,
    PolicyRoundRobin,
    PolicyLevelRepeats,
    PolicyWorkingHours,
    PolicyRepeatsFromLater,
    PolicyFreePlanOneLevel,
    PolicyLevelLeftOut,
    PolicyUnknownTarget,
    PolicyWebhookStep,
    PolicyRunsAnotherPolicy,
    PolicyResolvesAlert,
    PolicyEmailAddress,
    PolicyUserGroup,
    PolicyDeclaresIncident,
    PolicyConditionalStep,
    PolicyScheduleNotRead,
    PersonLeftOut,
    TeamLeftOut,
    ScheduleLeftOut,
    ScheduleUnfinished,
    CustomFieldOptionsTrimmed,
    PartNotAdded,
    NameNumbered,
    CouldNotRead,
    ReadIncomplete,
    ReadLimitReached,
    ShiftBasedSchedulesNotRead,
    MonitorTypeNotSupported,
    MonitorAddressUnreadable,
    MonitorUpsideDown,
    MonitorNeedsPaymentMethod,
    MonitorPlanLimit,
    MonitorLimitReached,
    StatusPagePlanLimit,
    SubscriberPlanLimit,
    SubscriberNotConfirmed,
    SubscriberPageLeftOut,
    SubscriberNotConsented,
    MonitorAlreadyChecked,
    SubscriberAlreadySubscribed,
    MonitorIntervalChanged,
    MonitorTimeoutShortened,
    MonitorHeaderLeftOut,
    MonitorSignInLeftOut,
    MonitorBodyLeftOut,
    MonitorPaused,
    MonitorNewHeartbeatAddress,
    MonitorKeywordCaseSensitive,
    MonitorChecksPortOnly,
    MonitorAssertionsLeftOut,
    MonitorDnsAnswersLeftOut,
    MonitorStatusNotCopied,
    StatusPagePrivate,
    StatusPageCustomDomain,
    StatusPageBrandingLeftOut,
    StatusPageResourceNotSupported,
    StatusPageMonitorLeftOut,
    StatusPagePartAdded,
    StatusPagePartByHand,
    StatusPageSubscriberChoiceNeedsPlan,
    StatusPageGroupsNeedPlan,
    StatusPageGroupsNotAllowed,
    SubscribersLeftOut,
    SubscriberFollowsWholePage,
    MaintenanceWindowsNotRead,
    MonitorsFromMetricsFile,
);

/// A note: a code and the values the Dashboard words it with (`ToolImportNote`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolImportNote {
    /// What it says.
    pub code: NoteCode,
    /// The values in it (text or numbers), when there are any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Map<String, Value>>,
}

/// `makeToolImportNote` without values.
pub fn note(code: NoteCode) -> ToolImportNote {
    ToolImportNote { code, values: None }
}

/// A value a note carries: text or a number.
#[derive(Debug)]
pub enum NoteValue {
    /// Text.
    Text(String),
    /// A number.
    Number(Value),
}

impl From<&str> for NoteValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<String> for NoteValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&String> for NoteValue {
    fn from(value: &String) -> Self {
        Self::Text(value.clone())
    }
}

impl From<usize> for NoteValue {
    fn from(value: usize) -> Self {
        Self::Number(Value::from(value))
    }
}

impl From<i64> for NoteValue {
    fn from(value: i64) -> Self {
        Self::Number(Value::from(value))
    }
}

impl From<u32> for NoteValue {
    fn from(value: u32) -> Self {
        Self::Number(Value::from(value))
    }
}

impl From<f64> for NoteValue {
    fn from(value: f64) -> Self {
        Self::Number(number_value(value))
    }
}

/// A number as JSON writes it: whole numbers without a fraction, as JavaScript does.
pub fn number_value(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 {
        #[allow(clippy::cast_possible_truncation)]
        let whole = value as i64;
        Value::from(whole)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// `makeToolImportNote` with values (none kept when the list is empty).
pub fn note_with<const N: usize>(code: NoteCode, values: [(&str, NoteValue); N]) -> ToolImportNote {
    let mut map = Map::new();
    for (key, value) in values {
        let value = match value {
            NoteValue::Text(text) => Value::String(text),
            NoteValue::Number(number) => number,
        };
        map.insert(key.to_string(), value);
    }
    ToolImportNote {
        code,
        values: if map.is_empty() { None } else { Some(map) },
    }
}

/// `readToolImportNotes`: the notes of a stored list, leaving out what is not one.
pub fn read_notes(value: Option<&Value>) -> Vec<ToolImportNote> {
    let Some(Value::Array(entries)) = value else {
        return Vec::new();
    };
    entries.iter().filter_map(read_note).collect()
}

fn read_note(entry: &Value) -> Option<ToolImportNote> {
    let object = entry.as_object()?;
    let code = NoteCode::parse(object.get("code")?.as_str()?)?;
    let mut values = Map::new();
    if let Some(Value::Object(raw)) = object.get("values") {
        for (key, item) in raw {
            if item.is_string() || item.is_number() {
                values.insert(key.clone(), item.clone());
            }
        }
    }
    Some(ToolImportNote {
        code,
        values: if values.is_empty() {
            None
        } else {
            Some(values)
        },
    })
}

// ---------------------------------------------------------------------------
// The snapshot (`ToolImportSnapshot`).
// ---------------------------------------------------------------------------

/// Someone in the tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedPerson {
    /// The tool's id.
    pub source_id: String,
    /// Their name.
    pub name: String,
    /// Their email, lowercased, when the tool gives one.
    pub email: Option<String>,
    /// False when the tool says they are deactivated.
    pub is_active: bool,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// A team.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedTeam {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its members, as the tool's ids of people.
    #[serde(default)]
    pub member_source_ids: Vec<String>,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// A day and a time in it, as a weekly window says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedWeeklyWindow {
    /// The day it starts ("Monday").
    pub start_day: String,
    /// "HH:mm".
    pub start_time: String,
    /// The day it ends.
    pub end_day: String,
    /// "HH:mm" ("24:00" for midnight at the end).
    pub end_time: String,
}

/// When a rotation is on call (`ImportedRestriction`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ImportedRestriction {
    /// The same hours every day.
    Daily {
        /// "HH:mm".
        #[serde(rename = "startTime")]
        start_time: String,
        /// "HH:mm".
        #[serde(rename = "endTime")]
        end_time: String,
    },
    /// Windows in the week.
    Weekly {
        /// The windows.
        windows: Vec<ImportedWeeklyWindow>,
    },
}

/// A rotation: who takes turns, how long a turn is, and when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedRotation {
    /// Its key, unique in its schedule.
    pub key: String,
    /// Its name.
    pub name: String,
    /// When turns start (ISO).
    pub starts_at: String,
    /// When the first turn hands over (ISO), where that is not one whole turn
    /// after it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_hand_off_at: Option<String>,
    /// The length of a turn: "Hour", "Day", "Week", "Month".
    pub interval_type: String,
    /// How many of those a turn lasts.
    pub interval_count: i64,
    /// When it is on call, when not always.
    pub restriction: Option<ImportedRestriction>,
    /// Who takes turns, in order.
    #[serde(default)]
    pub participant_source_ids: Vec<String>,
    /// Higher first: which rotation wins when they overlap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precedence: Option<f64>,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// An on-call schedule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSchedule {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its timezone, as the tool names it.
    pub timezone: String,
    /// False when the tool turned it off.
    pub is_enabled: bool,
    /// The teams that own it.
    #[serde(default)]
    pub owner_team_source_ids: Vec<String>,
    /// Its rotations.
    #[serde(default)]
    pub rotations: Vec<ImportedRotation>,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// A level of a policy: whom it pages, and after how long.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedPolicyLevel {
    /// Minutes before the next level.
    pub escalate_after_minutes: f64,
    /// People it pages.
    #[serde(default)]
    pub person_source_ids: Vec<String>,
    /// Teams it pages.
    #[serde(default)]
    pub team_source_ids: Vec<String>,
    /// Schedules it pages.
    #[serde(default)]
    pub schedule_source_ids: Vec<String>,
    /// Of a schedule it pages only some rotations of, by the schedule's id:
    /// the keys of those rotations.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rotation_keys_by_schedule: BTreeMap<String, Vec<String>>,
}

/// An escalation policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedPolicy {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The teams that own it.
    #[serde(default)]
    pub owner_team_source_ids: Vec<String>,
    /// Its levels, in order.
    #[serde(default)]
    pub levels: Vec<ImportedPolicyLevel>,
    /// How many times it repeats when nobody acknowledges.
    #[serde(default)]
    pub repeat_times: i64,
    /// True when the tool's API cannot say whom it pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_unreadable: Option<bool>,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// A service.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedService {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The teams that own it.
    #[serde(default)]
    pub owner_team_source_ids: Vec<String>,
    /// False when the tool turned it off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_enabled: Option<bool>,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// An incident severity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedIncidentSeverity {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// From 1, the most severe first.
    pub order: i64,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// What an incident state of the tool is to OneUptime (`ImportedIncidentStateKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportedIncidentStateKind {
    /// Where an incident starts.
    Created,
    /// One of the states while it is worked on.
    InProgress,
    /// Where it ends.
    Resolved,
    /// One OneUptime does not need.
    NotNeeded,
}

/// An incident state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedIncidentState {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What it is to OneUptime.
    pub kind: ImportedIncidentStateKind,
    /// The tool's own word for its category.
    pub source_category: String,
    /// Its place in the tool's list.
    pub order: i64,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// What an incident role of the tool is to OneUptime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportedIncidentRoleKind {
    /// The incident's lead.
    Lead,
    /// Who reported it.
    Reporter,
    /// Any other.
    Custom,
}

/// An incident role.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedIncidentRole {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What it is to OneUptime.
    pub kind: ImportedIncidentRoleKind,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// An incident custom field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedIncidentCustomField {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its OneUptime type, when it has one ("Text", "Dropdown", ...).
    pub field_type: Option<String>,
    /// Its options, for a dropdown.
    #[serde(default)]
    pub options: Vec<String>,
    /// True when its values come from the tool's catalog.
    #[serde(default)]
    pub is_from_catalog: bool,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// Status codes from `from` to `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedStatusCodeRange {
    /// The first.
    pub from: i64,
    /// The last.
    pub to: i64,
}

/// A keyword a page must, or must not, contain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedKeyword {
    /// The keyword.
    pub value: String,
    /// True when it must be there.
    pub is_present: bool,
    /// True when its case counts.
    pub is_case_sensitive: bool,
}

/// A monitor (`ImportedMonitor`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ImportedMonitor {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The tool's word for its type.
    pub source_type: String,
    /// The OneUptime monitor type it becomes, or none.
    pub monitor_type: Option<String>,
    /// What it checks: a URL, a host, a name to look up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    /// The port, for a Port monitor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<i64>,
    /// The request's method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_method: Option<String>,
    /// The request's headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_headers: Option<BTreeMap<String, String>>,
    /// The request's body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body: Option<String>,
    /// "json" or "text".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body_format: Option<String>,
    /// Whether it follows redirects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_redirects: Option<bool>,
    /// The request's timeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<f64>,
    /// How often it is checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<f64>,
    /// The status codes that mean up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_status_codes: Option<Vec<ImportedStatusCodeRange>>,
    /// A keyword the page must, or must not, contain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyword: Option<ImportedKeyword>,
    /// Days before a certificate's expiry it warns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate_expiry_warning_days: Option<f64>,
    /// How long a heartbeat may stay silent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_timeout_seconds: Option<f64>,
    /// The DNS record type looked up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_record_type: Option<String>,
    /// The DNS server asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_server: Option<String>,
    /// True when it is paused in the tool.
    pub is_paused: bool,
    /// Why it cannot come over, when it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<ToolImportNote>,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// A group of a status page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedStatusPageGroup {
    /// Its key in the page.
    pub key: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// What a status page shows: a monitor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedStatusPageResource {
    /// Its key in the page.
    pub key: String,
    /// The monitor's id in the tool.
    pub monitor_source_id: String,
    /// The group it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_key: Option<String>,
    /// The name it shows.
    pub display_name: String,
    /// The description it shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_description: Option<String>,
    /// Whether it shows its uptime.
    pub show_uptime_percent: bool,
    /// Whether it shows its history.
    pub show_status_history_chart: bool,
}

/// A status page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedStatusPage {
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_title: Option<String>,
    /// Its page description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_description: Option<String>,
    /// Whether anyone may see it.
    pub is_public: bool,
    /// Days of history it shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_days: Option<f64>,
    /// Whether visitors subscribe by email.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allows_email_subscribers: Option<bool>,
    /// Whether visitors choose what they follow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allows_subscribers_to_choose_resources: Option<bool>,
    /// Whether search engines are kept out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_hidden_from_search_engines: Option<bool>,
    /// Its groups, in order.
    #[serde(default)]
    pub groups: Vec<ImportedStatusPageGroup>,
    /// What it shows, in order.
    #[serde(default)]
    pub resources: Vec<ImportedStatusPageResource>,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// Someone who gets a status page's updates by email.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedStatusPageSubscriber {
    /// The tool's id.
    pub source_id: String,
    /// Their email.
    pub email: String,
    /// The page they follow.
    pub status_page_source_id: String,
    /// The parts of it they follow; none: all of it.
    #[serde(default)]
    pub resource_keys: Vec<String>,
    /// Why they cannot come over, when they cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<ToolImportNote>,
    /// What the read noted.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

/// Everything a read found (`ToolImportSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImportSnapshot {
    /// The tool.
    pub source: ToolImportSource,
    /// When it was read (ISO).
    pub read_at: String,
    /// The account's name in the tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    /// People.
    #[serde(default)]
    pub people: Vec<ImportedPerson>,
    /// Teams.
    #[serde(default)]
    pub teams: Vec<ImportedTeam>,
    /// Schedules.
    #[serde(default)]
    pub schedules: Vec<ImportedSchedule>,
    /// Policies.
    #[serde(default)]
    pub policies: Vec<ImportedPolicy>,
    /// Services.
    #[serde(default)]
    pub services: Vec<ImportedService>,
    /// Incident severities.
    #[serde(default)]
    pub incident_severities: Vec<ImportedIncidentSeverity>,
    /// Incident states.
    #[serde(default)]
    pub incident_states: Vec<ImportedIncidentState>,
    /// Incident roles.
    #[serde(default)]
    pub incident_roles: Vec<ImportedIncidentRole>,
    /// Incident custom fields.
    #[serde(default)]
    pub incident_custom_fields: Vec<ImportedIncidentCustomField>,
    /// Monitors.
    #[serde(default)]
    pub monitors: Vec<ImportedMonitor>,
    /// Status pages.
    #[serde(default)]
    pub status_pages: Vec<ImportedStatusPage>,
    /// Status page subscribers.
    #[serde(default)]
    pub status_page_subscribers: Vec<ImportedStatusPageSubscriber>,
    /// What the read noted about the whole.
    #[serde(default)]
    pub notes: Vec<ToolImportNote>,
}

impl ToolImportSnapshot {
    /// `getEmptyToolImportSnapshot`.
    pub fn empty(source: ToolImportSource, read_at: String) -> Self {
        Self {
            source,
            read_at,
            account_name: None,
            people: Vec::new(),
            teams: Vec::new(),
            schedules: Vec::new(),
            policies: Vec::new(),
            services: Vec::new(),
            incident_severities: Vec::new(),
            incident_states: Vec::new(),
            incident_roles: Vec::new(),
            incident_custom_fields: Vec::new(),
            monitors: Vec::new(),
            status_pages: Vec::new(),
            status_page_subscribers: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// `ToolImportRunExecutor.readSnapshot`: a stored snapshot, when it is one.
    pub fn read(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        if !object.get("people").is_some_and(Value::is_array)
            || !object.get("schedules").is_some_and(Value::is_array)
        {
            return None;
        }
        serde_json::from_value(value.clone()).ok()
    }
}

// ---------------------------------------------------------------------------
// The plan (`ToolImportPlan`).
// ---------------------------------------------------------------------------

/// What happens to an item (`ToolImportAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolImportAction {
    /// Made in OneUptime.
    Create,
    /// Invited to the project.
    Invite,
    /// The project has it already.
    Match,
    /// An earlier import brought it over.
    AlreadyImported,
    /// Not brought over.
    Skip,
}

/// What the preview shows of an item (`ToolImportItemSummary`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImportItemSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub member_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub schedule_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub layer_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub level_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub repeat_times: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub field_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub option_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub monitor_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub destination: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub interval_seconds: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub resource_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub group_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(missing_docs)]
    pub status_page_name: Option<String>,
}

/// One item of the plan (`ToolImportPlanItem`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImportPlanItem {
    /// `Kind:sourceId`.
    pub key: String,
    /// Its kind.
    pub kind: ToolImportResourceKind,
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// What happens to it.
    pub action: ToolImportAction,
    /// Why, for a match or a skip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ToolImportNote>,
    /// What else the preview says of it.
    pub notes: Vec<ToolImportNote>,
    /// The record it is, when it is one already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_record_id: Option<String>,
    /// The other records it became (a schedule split in several).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_record_ids: Option<Vec<String>>,
    /// Whether the person may tick it.
    pub is_selectable: bool,
    /// Whether it starts ticked.
    pub is_selected_by_default: bool,
    /// What the preview shows of it.
    pub summary: ToolImportItemSummary,
    /// The keys of the items it names.
    pub references: Vec<String>,
}

/// A team people may be invited to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImportInviteTeam {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// When it was made (ISO), to tell two of one name apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// The preview (`ToolImportPlan`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImportPlan {
    /// The tool.
    pub source: ToolImportSource,
    /// The account's name in the tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    /// When it was read.
    pub read_at: String,
    /// Every item.
    pub items: Vec<ToolImportPlanItem>,
    /// The teams people may be invited to.
    pub invite_teams: Vec<ToolImportInviteTeam>,
    /// The team picked to start with.
    pub default_invite_team_id: Option<String>,
    /// What the preview says of the whole.
    pub notes: Vec<ToolImportNote>,
}

/// What the person chose (`ToolImportSelection`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImportSelection {
    /// The keys ticked.
    pub selected_keys: Vec<String>,
    /// The team new people are invited to.
    pub invite_team_id: Option<String>,
    /// Their word that they may move the subscribers they ticked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribers_consent: Option<bool>,
}

/// The most keys one selection names.
pub const MAX_TOOL_IMPORT_SELECTED_KEYS: usize = 10_000;
const MAX_KEY_LENGTH: usize = 600;

/// `isToolImportSubscriberKey`.
pub fn is_subscriber_key(key: &str) -> bool {
    key.starts_with("StatusPageSubscriber:")
}

/// `readToolImportSelection`: the selection a start sends, or why not.
pub fn read_selection(value: &Value) -> Result<ToolImportSelection, String> {
    let Some(body) = value.as_object() else {
        return Err("Choose what to bring over.".to_string());
    };
    let Some(raw_keys) = body.get("selectedKeys").and_then(Value::as_array) else {
        return Err("Choose what to bring over.".to_string());
    };
    if raw_keys.len() > MAX_TOOL_IMPORT_SELECTED_KEYS {
        return Err("Too many items were chosen.".to_string());
    }
    let not_ours = || "An item that was chosen is not one of the import's.".to_string();
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for raw in raw_keys {
        let Some(key) = raw.as_str() else {
            return Err(not_ours());
        };
        if key.encode_utf16().count() > MAX_KEY_LENGTH {
            return Err(not_ours());
        }
        let kind = key.split(':').next().unwrap_or_default();
        if ToolImportResourceKind::parse(kind).is_none() || key.len() <= kind.len() + 1 {
            return Err(not_ours());
        }
        if seen.insert(key.to_string()) {
            keys.push(key.to_string());
        }
    }
    let invite_team_id = match body.get("inviteTeamId") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::String(text)) if uuid::Uuid::parse_str(text).is_ok() && text.len() == 36 => {
            Some(text.clone())
        }
        Some(_) => return Err("Choose a team to invite people to.".to_string()),
    };
    Ok(ToolImportSelection {
        selected_keys: keys,
        invite_team_id,
        subscribers_consent: (body.get("subscribersConsent") == Some(&Value::Bool(true)))
            .then_some(true),
    })
}

/// `assertToolImportSubscribersConsent`.
pub fn assert_subscribers_consent(selection: &ToolImportSelection) -> Result<(), String> {
    if selection.subscribers_consent != Some(true)
        && selection
            .selected_keys
            .iter()
            .any(|key| is_subscriber_key(key))
    {
        return Err(
            "Confirm that you may move the subscribers you ticked, or untick them.".to_string(),
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The report (`ToolImportReport`).
// ---------------------------------------------------------------------------

/// What became of an item (`ToolImportOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolImportOutcome {
    /// Made.
    Created,
    /// Invited.
    Invited,
    /// Matched to what the project has.
    Matched,
    /// Brought over before.
    AlreadyImported,
    /// Left out.
    Skipped,
    /// OneUptime refused it, or it failed.
    Failed,
}

impl ToolImportOutcome {
    /// Every outcome, as `getEmptyToolImportOutcomeCounts` lists them.
    pub const ALL: [ToolImportOutcome; 6] = [
        Self::Created,
        Self::Invited,
        Self::Matched,
        Self::AlreadyImported,
        Self::Skipped,
        Self::Failed,
    ];

    /// The value stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "Created",
            Self::Invited => "Invited",
            Self::Matched => "Matched",
            Self::AlreadyImported => "AlreadyImported",
            Self::Skipped => "Skipped",
            Self::Failed => "Failed",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|outcome| outcome.as_str() == value)
    }
}

/// One item of the report (`ToolImportReportItem`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImportReportItem {
    /// `Kind:sourceId`.
    pub key: String,
    /// Its kind.
    pub kind: ToolImportResourceKind,
    /// The tool's id.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// What became of it.
    pub outcome: ToolImportOutcome,
    /// The records it is.
    pub record_ids: Vec<String>,
    /// Why, for a skip or a match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ToolImportNote>,
    /// What else the report says of it.
    pub notes: Vec<ToolImportNote>,
    /// OneUptime's words for a failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The report (`ToolImportReport`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolImportReport {
    /// Every item.
    pub items: Vec<ToolImportReportItem>,
}

/// `readToolImportReport`: the items of a stored report, leaving out what is not one.
pub fn read_report(value: &Value) -> ToolImportReport {
    let Some(Value::Array(raw_items)) = value.as_object().and_then(|object| object.get("items"))
    else {
        return ToolImportReport::default();
    };
    let mut items = Vec::new();
    for raw in raw_items {
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let (Some(key), Some(kind), Some(source_id), Some(name), Some(outcome)) = (
            entry.get("key").and_then(Value::as_str),
            entry
                .get("kind")
                .and_then(Value::as_str)
                .and_then(ToolImportResourceKind::parse),
            entry.get("sourceId").and_then(Value::as_str),
            entry.get("name").and_then(Value::as_str),
            entry
                .get("outcome")
                .and_then(Value::as_str)
                .and_then(ToolImportOutcome::parse),
        ) else {
            continue;
        };
        let reason = entry
            .get("reason")
            .filter(|reason| !reason.is_null())
            .and_then(read_note);
        let record_ids = entry
            .get("recordIds")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .filter(|id| id.len() == 36 && uuid::Uuid::parse_str(id).is_ok())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        items.push(ToolImportReportItem {
            key: key.to_string(),
            kind,
            source_id: source_id.to_string(),
            name: name.to_string(),
            outcome,
            record_ids,
            reason,
            notes: read_notes(entry.get("notes")),
            error: entry
                .get("error")
                .and_then(Value::as_str)
                .filter(|error| !error.is_empty())
                .map(ToString::to_string),
        });
    }
    ToolImportReport { items }
}

/// `countToolImportOutcomes`: every outcome, with how many items had it.
pub fn count_outcomes(report: &ToolImportReport) -> Map<String, Value> {
    let mut counts = Map::new();
    for outcome in ToolImportOutcome::ALL {
        let count = report
            .items
            .iter()
            .filter(|item| item.outcome == outcome)
            .count();
        counts.insert(outcome.as_str().to_string(), Value::from(count));
    }
    counts
}

/// How far a run is (`ToolImportProgress`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolImportProgress {
    /// Items done.
    pub done: u64,
    /// Items to do.
    pub total: u64,
    /// The kind being read or made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolImportResourceKind>,
}

impl ToolImportProgress {
    /// `readProgress`: a stored progress, when it is one.
    pub fn read(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let done = finite_number(object.get("done")?)?;
        let total = finite_number(object.get("total")?)?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(Self {
            done: done.max(0.0) as u64,
            total: total.max(0.0) as u64,
            kind: object
                .get("kind")
                .and_then(Value::as_str)
                .and_then(ToolImportResourceKind::parse),
        })
    }
}

fn finite_number(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Null => 0.0,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    impl ToolImportNote {
        /// A value of the note, as text (`String(refusal.values?.[key] || "")`).
        fn value_text(&self, key: &str) -> String {
            match self.values.as_ref().and_then(|values| values.get(key)) {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Number(number)) => number.to_string(),
                _ => String::new(),
            }
        }
    }

    #[test]
    fn a_selection_is_read_as_node_reads_it() {
        let selection = read_selection(&json!({
            "selectedKeys": ["Person:1", "Person:1", "Team:a"],
            "inviteTeamId": "",
            "subscribersConsent": true,
        }))
        .unwrap_or_else(|_| ToolImportSelection {
            selected_keys: Vec::new(),
            invite_team_id: Some("x".into()),
            subscribers_consent: None,
        });
        assert_eq!(selection.selected_keys, vec!["Person:1", "Team:a"]);
        assert_eq!(selection.invite_team_id, None);
        assert_eq!(selection.subscribers_consent, Some(true));

        assert_eq!(
            read_selection(&json!({"selectedKeys": ["Nope:1"]}))
                .err()
                .as_deref(),
            Some("An item that was chosen is not one of the import's.")
        );
        assert_eq!(
            read_selection(&json!({"selectedKeys": ["Team:"]}))
                .err()
                .as_deref(),
            Some("An item that was chosen is not one of the import's.")
        );
        assert_eq!(
            read_selection(&json!({"selectedKeys": [], "inviteTeamId": "x"}))
                .err()
                .as_deref(),
            Some("Choose a team to invite people to.")
        );
        assert_eq!(
            read_selection(&json!([])).err().as_deref(),
            Some("Choose what to bring over.")
        );
    }

    #[test]
    fn consent_is_asked_for_ticked_subscribers() {
        let selection = ToolImportSelection {
            selected_keys: vec!["StatusPageSubscriber:1".into()],
            invite_team_id: None,
            subscribers_consent: None,
        };
        assert!(assert_subscribers_consent(&selection).is_err());
    }

    #[test]
    fn counts_name_every_outcome() {
        let report = read_report(&json!({"items": [
            {"key": "Team:1", "kind": "Team", "sourceId": "1", "name": "A", "outcome": "Created", "recordIds": [], "notes": []},
            {"key": "Team:2", "kind": "Team", "sourceId": "2", "name": "B", "outcome": "Bogus", "recordIds": [], "notes": []},
        ]}));
        assert_eq!(report.items.len(), 1);
        let counts = count_outcomes(&report);
        assert_eq!(counts.len(), 6);
        assert_eq!(counts["Created"], json!(1));
        assert_eq!(counts["Failed"], json!(0));
    }

    #[test]
    fn notes_serialize_as_node_writes_them() {
        let plain = serde_json::to_value(note(NoteCode::NotSelected)).unwrap_or_default();
        assert_eq!(plain, json!({"code": "NotSelected"}));
        let with = serde_json::to_value(note_with(
            NoteCode::OverLimit,
            [("limit", NoteValue::from(200_usize))],
        ))
        .unwrap_or_default();
        assert_eq!(with, json!({"code": "OverLimit", "values": {"limit": 200}}));
    }

    #[test]
    fn sources_kinds_statuses_notes_and_progress_round_trip() {
        for source in ToolImportSource::ALL {
            assert_eq!(ToolImportSource::parse(source.as_str()), Some(source));
        }
        assert_eq!(ToolImportSource::parse("UnknownTool"), None);

        for kind in [
            ToolImportResourceKind::Person,
            ToolImportResourceKind::Team,
            ToolImportResourceKind::Service,
            ToolImportResourceKind::IncidentSeverity,
            ToolImportResourceKind::IncidentState,
            ToolImportResourceKind::IncidentRole,
            ToolImportResourceKind::IncidentCustomField,
            ToolImportResourceKind::OnCallSchedule,
            ToolImportResourceKind::OnCallPolicy,
            ToolImportResourceKind::Monitor,
            ToolImportResourceKind::StatusPage,
            ToolImportResourceKind::StatusPageSubscriber,
        ] {
            assert_eq!(ToolImportResourceKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(ToolImportResourceKind::parse("NotAKind"), None);

        for status in [
            ToolImportRunStatus::Reading,
            ToolImportRunStatus::ReadyToReview,
            ToolImportRunStatus::Importing,
            ToolImportRunStatus::Completed,
            ToolImportRunStatus::Failed,
            ToolImportRunStatus::Cancelled,
            ToolImportRunStatus::Expired,
        ] {
            assert_eq!(ToolImportRunStatus::parse(status.as_str()), Some(status));
            assert_eq!(
                status.is_active(),
                matches!(
                    status,
                    ToolImportRunStatus::Reading | ToolImportRunStatus::Importing
                )
            );
        }
        assert_eq!(ToolImportRunStatus::parse("Bogus"), None);

        let n = note_with(
            NoteCode::OverLimit,
            [
                ("limit", NoteValue::from(50_usize)),
                ("name", NoteValue::from("Alpha")),
            ],
        );
        assert_eq!(n.value_text("limit"), "50");
        assert_eq!(n.value_text("name"), "Alpha");
        assert_eq!(n.value_text("missing"), "");

        let parsed_notes = read_notes(Some(&json!([
            { "code": "OverLimit", "values": { "limit": 10, "msg": "hi", "nested": { "skip": true } } },
            { "code": "NotARealCode" },
            "not-an-object",
            { "code": "NotSelected" }
        ])));
        assert_eq!(parsed_notes.len(), 2);
        assert_eq!(parsed_notes[0].value_text("limit"), "10");
        assert_eq!(parsed_notes[0].value_text("msg"), "hi");
        assert_eq!(parsed_notes[0].value_text("nested"), "");
        assert!(read_notes(None).is_empty());
        assert!(read_notes(Some(&json!("bad"))).is_empty());

        // ToolImportProgress::read handles numbers, strings, bools, nulls, and rejects bad inputs.
        let p1 = ToolImportProgress::read(&json!({ "done": 3, "total": 10, "kind": "Team" }));
        assert_eq!(
            p1,
            Some(ToolImportProgress {
                done: 3,
                total: 10,
                kind: Some(ToolImportResourceKind::Team),
            })
        );
        let p2 = ToolImportProgress::read(&json!({ "done": "4.5", "total": true, "kind": "Nope" }));
        assert_eq!(
            p2,
            Some(ToolImportProgress {
                done: 4,
                total: 1,
                kind: None,
            })
        );
        let p3 = ToolImportProgress::read(&json!({ "done": null, "total": -5 }));
        assert_eq!(
            p3,
            Some(ToolImportProgress {
                done: 0,
                total: 0,
                kind: None,
            })
        );
        assert_eq!(
            ToolImportProgress::read(&json!({ "done": "nan", "total": 1 })),
            None
        );
        assert_eq!(
            ToolImportProgress::read(&json!({ "done": [], "total": 1 })),
            None
        );
        assert_eq!(ToolImportProgress::read(&json!("not-object")), None);
    }
}
