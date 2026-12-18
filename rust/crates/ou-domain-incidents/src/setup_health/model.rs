//! What Setup Health finds in a project's facts, and how it says it
//! (`Common/Types/SetupHealth/SetupHealth.ts`, #6812): the checks, their words, their fix
//! links, the order findings are shown in, findings merged by key, dismissals, counts, what a
//! caller may read of them, and which concern a record's page.
//!
//! Pure: [`super::facts`] reads the facts, [`get_setup_health_findings`] works the findings out
//! of them.
//!
//! The checks of what a monitor's incidents and alerts would page are worked out of their
//! chains (`WhoIsToldService.resolveProject`, [`crate::who_is_told`]): each chain's breaks, and
//! the owners their Created email never reaches - as each reader's cards tell them
//! ([`facts_for_reader`]).

use crate::who_is_told::model::{
    breaks_for_reader, capitalize_first, has_hidden_event, Break, BreakChannel, BreakKind, Channel,
    Channels, Event as WhoIsToldEvent, OwnerAddedBy, OwnerNotReached, OwnerProblem, PersonProblem,
    RecordKind as WhoIsToldRecordKind, ServerChannel as WhoIsToldServerChannel, WhoIsToldResult,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::ser::{SerializeMap, Serializer};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::HashSet;

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            /// Every value, in the order Node's enum declares them.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The value as Node's enum writes it.
            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }

            /// The value Node's enum writes as `text`.
            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some($name::$variant),)+
                    _ => None,
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }
    };
}

string_enum! {
    /// How bad a finding is (`SetupHealthLevel`).
    Level {
        /// Something would stop a page from arriving.
        PagesWillNotArrive => "pages_will_not_arrive",
        /// Worth fixing.
        WorthFixing => "worth_fixing",
        /// A suggestion.
        Suggestion => "suggestion",
    }
}

string_enum! {
    /// What Setup Health checks (`SetupHealthCheck`).
    Check {
        /// A monitor tells nobody when it goes down.
        MonitorTellsNobody => "monitor_tells_nobody",
        /// Nobody is paged when a monitor goes down.
        MonitorPagesNobody => "monitor_pages_nobody",
        /// A monitor's alerts page nobody: only incidents have rules.
        MonitorAlertsPageNobody => "monitor_alerts_page_nobody",
        /// A policy has no escalation rules.
        PolicyHasNoEscalationRules => "policy_has_no_escalation_rules",
        /// A policy reaches nobody right now.
        PolicyReachesNobody => "policy_reaches_nobody",
        /// A later level of a policy reaches nobody right now.
        PolicyLaterLevelReachesNobody => "policy_later_level_reaches_nobody",
        /// A policy repeats 0 times.
        PolicyBrokenRepeatLoop => "policy_broken_repeat_loop",
        /// A responder can't be paged.
        ResponderCannotBePaged => "responder_cannot_be_paged",
        /// A channel is off in the project.
        ChannelOff => "channel_off",
        /// No balance for SMS and calls.
        NoBalance => "no_balance",
        /// The server can't send something yet.
        ServerCannotSend => "server_cannot_send",
        /// A project's own Twilio config fails.
        ProjectTwilioConfigFailing => "project_twilio_config_failing",
        /// A project's own mail server fails.
        ProjectSmtpConfigFailing => "project_smtp_config_failing",
        /// An owner no Created email reaches.
        OwnerNotEmailed => "owner_not_emailed",
        /// A responder has no verified phone method.
        ResponderHasNoPhone => "responder_has_no_phone",
        /// A policy nothing runs.
        PolicyNotRun => "policy_not_run",
        /// A schedule with nobody on call.
        ScheduleHasNobodyOnCall => "schedule_has_nobody_on_call",
        /// A low balance.
        LowBalance => "low_balance",
        /// A monitor no probe checks.
        MonitorNotChecked => "monitor_not_checked",
        /// A monitor turned off for long.
        MonitorOffForLong => "monitor_off_for_long",
        /// A status page shows no monitor.
        StatusPageShowsNoMonitor => "status_page_shows_no_monitor",
        /// A status page domain is not verified.
        StatusPageDomainNotVerified => "status_page_domain_not_verified",
        /// A status page domain's certificate failed.
        StatusPageDomainCertificateFailed => "status_page_domain_certificate_failed",
        /// A status page domain's certificate is ending.
        StatusPageDomainCertificateEnding => "status_page_domain_certificate_ending",
        /// A dashboard domain is not verified.
        DashboardDomainNotVerified => "dashboard_domain_not_verified",
        /// A dashboard domain's certificate failed.
        DashboardDomainCertificateFailed => "dashboard_domain_certificate_failed",
        /// A form domain is not verified.
        FormDomainNotVerified => "form_domain_not_verified",
        /// A form domain's certificate failed.
        FormDomainCertificateFailed => "form_domain_certificate_failed",
        /// One owner only.
        OneOwner => "one_owner",
        /// A workspace no rule posts to.
        WorkspaceNotUsed => "workspace_not_used",
        /// A workspace refuses posts.
        WorkspaceConnectionBroken => "workspace_connection_broken",
        /// A rule's channel refuses posts.
        WorkspaceRuleChannelBroken => "workspace_rule_channel_broken",
        /// Telemetry no monitor watches.
        TelemetryNotWatched => "telemetry_not_watched",
        /// An ingestion key never used.
        IngestionKeyNeverUsed => "ingestion_key_never_used",
        /// A probe is disconnected.
        ProbeDisconnected => "probe_disconnected",
        /// A probe is outdated.
        ProbeOutdated => "probe_outdated",
        /// A runner is disconnected.
        RunnerDisconnected => "runner_disconnected",
        /// A runner is outdated.
        RunnerOutdated => "runner_outdated",
        /// A host is disconnected.
        HostDisconnected => "host_disconnected",
        /// A cluster is disconnected.
        KubernetesClusterDisconnected => "kubernetes_cluster_disconnected",
        /// A Docker host is disconnected.
        DockerHostDisconnected => "docker_host_disconnected",
        /// A cloud connection failed.
        CloudConnectionFailed => "cloud_connection_failed",
        /// A security connection failed.
        SecurityEventConnectionFailed => "security_event_connection_failed",
        /// A data connection failed.
        DataConnectionFailed => "data_connection_failed",
        /// An agent is outdated.
        AgentOutdated => "agent_outdated",
        /// A host no monitor watches.
        HostNotWatched => "host_not_watched",
        /// A cluster no monitor watches.
        KubernetesClusterNotWatched => "kubernetes_cluster_not_watched",
        /// A Docker host no monitor watches.
        DockerHostNotWatched => "docker_host_not_watched",
    }
}

/// The order checks are shown in within a level (`SETUP_HEALTH_CHECK_ORDER`).
pub const CHECK_ORDER: &[Check] = &[
    Check::StatusPageDomainCertificateEnding,
    Check::ServerCannotSend,
    Check::ProjectTwilioConfigFailing,
    Check::ProjectSmtpConfigFailing,
    Check::WorkspaceConnectionBroken,
    Check::WorkspaceRuleChannelBroken,
    Check::NoBalance,
    Check::ChannelOff,
    Check::MonitorAlertsPageNobody,
    Check::PolicyHasNoEscalationRules,
    Check::PolicyReachesNobody,
    Check::PolicyLaterLevelReachesNobody,
    Check::PolicyBrokenRepeatLoop,
    Check::ResponderCannotBePaged,
    Check::ResponderHasNoPhone,
    Check::MonitorPagesNobody,
    Check::MonitorTellsNobody,
    Check::OwnerNotEmailed,
    Check::PolicyNotRun,
    Check::ScheduleHasNobodyOnCall,
    Check::LowBalance,
    Check::MonitorNotChecked,
    Check::ProbeDisconnected,
    Check::RunnerDisconnected,
    Check::HostDisconnected,
    Check::KubernetesClusterDisconnected,
    Check::DockerHostDisconnected,
    Check::CloudConnectionFailed,
    Check::SecurityEventConnectionFailed,
    Check::DataConnectionFailed,
    Check::StatusPageShowsNoMonitor,
    Check::StatusPageDomainNotVerified,
    Check::StatusPageDomainCertificateFailed,
    Check::DashboardDomainNotVerified,
    Check::DashboardDomainCertificateFailed,
    Check::FormDomainNotVerified,
    Check::FormDomainCertificateFailed,
    Check::MonitorOffForLong,
    Check::ProbeOutdated,
    Check::RunnerOutdated,
    Check::AgentOutdated,
    Check::HostNotWatched,
    Check::KubernetesClusterNotWatched,
    Check::DockerHostNotWatched,
    Check::TelemetryNotWatched,
    Check::IngestionKeyNeverUsed,
    Check::WorkspaceNotUsed,
    Check::OneOwner,
];

string_enum! {
    /// What a finding is about (`SetupHealthRecordKind`).
    RecordKind {
        /// A monitor.
        Monitor => "Monitor",
        /// An on-call policy.
        OnCallDutyPolicy => "OnCallDutyPolicy",
        /// An on-call schedule.
        OnCallDutyPolicySchedule => "OnCallDutyPolicySchedule",
        /// A person.
        User => "User",
        /// A status page.
        StatusPage => "StatusPage",
        /// A status page's custom domain.
        StatusPageDomain => "StatusPageDomain",
        /// A dashboard.
        Dashboard => "Dashboard",
        /// A dashboard's custom domain.
        DashboardDomain => "DashboardDomain",
        /// A form.
        Form => "Form",
        /// A form's custom domain.
        FormDomain => "FormDomain",
        /// An ingestion key.
        TelemetryIngestionKey => "TelemetryIngestionKey",
        /// The project.
        Project => "Project",
        /// A project's own Twilio config.
        ProjectCallSMSConfig => "ProjectCallSMSConfig",
        /// A project's own mail server.
        ProjectSmtpConfig => "ProjectSmtpConfig",
        /// A chat workspace connection.
        WorkspaceProjectAuthToken => "WorkspaceProjectAuthToken",
        /// A workspace notification rule.
        WorkspaceNotificationRule => "WorkspaceNotificationRule",
        /// A team.
        Team => "Team",
        /// An incident owner rule.
        IncidentOwnerRule => "IncidentOwnerRule",
        /// An alert owner rule.
        AlertOwnerRule => "AlertOwnerRule",
        /// A custom probe.
        Probe => "Probe",
        /// A runner.
        Runner => "Runner",
        /// A host.
        Host => "Host",
        /// A Kubernetes cluster.
        KubernetesCluster => "KubernetesCluster",
        /// A Docker host.
        DockerHost => "DockerHost",
        /// A cloud connection.
        CloudConnection => "CloudConnection",
        /// A security event connection.
        SecurityEventConnection => "SecurityEventConnection",
        /// A data connection.
        DataBiConnection => "DataBiConnection",
    }
}

/// The record kinds whose page shows its own findings (`SETUP_HEALTH_RECORD_KINDS_WITH_A_PAGE`).
pub const RECORD_KINDS_WITH_A_PAGE: &[RecordKind] = &[
    RecordKind::Monitor,
    RecordKind::OnCallDutyPolicy,
    RecordKind::OnCallDutyPolicySchedule,
    RecordKind::StatusPage,
    RecordKind::TelemetryIngestionKey,
];

string_enum! {
    /// Where a finding's fix is (`SetupHealthFix`): the Dashboard links each.
    Fix {
        /// A monitor's criteria.
        MonitorCriteria => "MonitorCriteria",
        /// A monitor's probes.
        MonitorProbes => "MonitorProbes",
        /// A monitor's overview.
        MonitorOverview => "MonitorOverview",
        /// Create a monitor.
        CreateMonitor => "CreateMonitor",
        /// Incident on-call rules.
        IncidentOnCallRules => "IncidentOnCallRules",
        /// Alert on-call rules.
        AlertOnCallRules => "AlertOnCallRules",
        /// The on-call guided setup.
        OnCallGuidedSetup => "OnCallGuidedSetup",
        /// An on-call policy.
        OnCallPolicy => "OnCallPolicy",
        /// An on-call schedule.
        OnCallSchedule => "OnCallSchedule",
        /// On-call readiness.
        OnCallReadiness => "OnCallReadiness",
        /// The project's notification settings.
        ProjectNotificationSettings => "ProjectNotificationSettings",
        /// The project's Twilio configs.
        ProjectTwilioConfigs => "ProjectTwilioConfigs",
        /// The project's mail servers.
        ProjectSmtpConfigs => "ProjectSmtpConfigs",
        /// The project's billing.
        ProjectBilling => "ProjectBilling",
        /// The server's settings.
        ServerSettings => "ServerSettings",
        /// A status page's resources.
        StatusPageResources => "StatusPageResources",
        /// A status page's domains.
        StatusPageDomains => "StatusPageDomains",
        /// A dashboard's domains.
        DashboardDomains => "DashboardDomains",
        /// A form's domains.
        FormDomains => "FormDomains",
        /// The project's owners.
        ProjectOwners => "ProjectOwners",
        /// Workspace notification rules.
        WorkspaceNotificationRules => "WorkspaceNotificationRules",
        /// A workspace connection.
        WorkspaceConnection => "WorkspaceConnection",
        /// The project's workspace notification rules.
        ProjectWorkspaceNotificationRules => "ProjectWorkspaceNotificationRules",
        /// An ingestion key.
        TelemetryIngestionKey => "TelemetryIngestionKey",
        /// A team's members.
        TeamMembers => "TeamMembers",
        /// A network device's owners.
        NetworkDeviceOwners => "NetworkDeviceOwners",
        /// Incident owner rules.
        IncidentOwnerRules => "IncidentOwnerRules",
        /// Alert owner rules.
        AlertOwnerRules => "AlertOwnerRules",
        /// A probe's overview.
        ProbeOverview => "ProbeOverview",
        /// A runner's overview.
        RunnerOverview => "RunnerOverview",
        /// A host's overview.
        HostOverview => "HostOverview",
        /// A cluster's overview.
        KubernetesClusterOverview => "KubernetesClusterOverview",
        /// A Docker host's overview.
        DockerHostOverview => "DockerHostOverview",
        /// Cloud connect.
        CloudConnect => "CloudConnect",
        /// Security event connections.
        SecurityEventConnections => "SecurityEventConnections",
        /// Data connections.
        DataBiConnections => "DataBiConnections",
        /// The fleet.
        Fleet => "Fleet",
        /// A host's recommendations.
        HostRecommendations => "HostRecommendations",
        /// A cluster's recommendations.
        KubernetesClusterRecommendations => "KubernetesClusterRecommendations",
        /// A Docker host's recommendations.
        DockerHostRecommendations => "DockerHostRecommendations",
    }
}

string_enum! {
    /// Why a responder can't be paged (`SetupHealthResponderReason`).
    ResponderReason {
        /// No longer a member.
        NotAMember => "not_a_member",
        /// Has not accepted the invitation.
        InvitationNotAccepted => "invitation_not_accepted",
        /// No verified method.
        NoVerifiedMethod => "no_verified_method",
        /// Their last pages were not delivered.
        PagesNotDelivered => "pages_not_delivered",
        /// No rule and no fallback.
        NoRuleNoFallback => "no_rule_no_fallback",
        /// Opted out.
        OptedOut => "opted_out",
    }
}

string_enum! {
    /// Why a schedule has nobody on call (`SetupHealthScheduleReason`).
    ScheduleReason {
        /// No rotations.
        NoRotations => "no_rotations",
        /// Nobody in the rotations.
        NobodyInRotations => "nobody_in_rotations",
        /// Nobody right now.
        NobodyNow => "nobody_now",
        /// A gap ahead.
        GapAhead => "gap_ahead",
    }
}

string_enum! {
    /// Why no probe checks a monitor (`SetupHealthMonitorReason`).
    MonitorReason {
        /// No probe is turned on for it.
        NoProbe => "no_probe",
        /// Every probe it uses is disconnected.
        ProbesDisconnected => "probes_disconnected",
    }
}

string_enum! {
    /// Why a domain's certificate does not serve it (`SetupHealthCertificateReason`).
    CertificateReason {
        /// The free certificate couldn't be issued.
        NotIssued => "not_issued",
        /// The free certificate expired.
        Expired => "expired",
        /// The uploaded certificate expires soon.
        UploadedExpiring => "uploaded_expiring",
        /// The uploaded certificate expired.
        UploadedExpired => "uploaded_expired",
    }
}

string_enum! {
    /// Why a domain's free certificate is ending (`SetupHealthCertificateEndingReason`).
    CertificateEndingReason {
        /// Renewal has failed for over a day.
        RenewalFailing => "renewal_failing",
        /// The CNAME record no longer points here.
        CnameRemoved => "cname_removed",
    }
}

string_enum! {
    /// Which of a project's Twilio sends fail (`ProjectTwilioFailing`).
    TwilioFailing {
        /// SMS and calls.
        SmsAndCalls => "sms_and_calls",
        /// SMS.
        Sms => "sms",
        /// Calls.
        Calls => "calls",
    }
}

string_enum! {
    /// What a server can't send yet (`WhoIsToldServerChannel`).
    ServerChannel {
        /// Email.
        Email => "email",
        /// SMS.
        Sms => "sms",
        /// Phone calls.
        Call => "call",
    }
}

string_enum! {
    /// What names an owner no Created email reaches, and why (`SetupHealthOwnerSubject`).
    OwnerSubject {
        /// A team of the project with nobody in it who is a member.
        TeamHasNobody => "team_has_nobody",
        /// Somebody a criteria names who is not a member.
        CriteriaNotInProject => "criteria_not_in_project",
        /// A team of another project a criteria names.
        CriteriaTeamOfAnotherProject => "criteria_team_of_another_project",
        /// An owner of the network device who is not a member.
        NetworkDeviceNotInProject => "network_device_not_in_project",
        /// A team of another project that owns the network device.
        NetworkDeviceTeamOfAnotherProject => "network_device_team_of_another_project",
        /// Somebody an owner rule adds who is not a member.
        OwnerRuleNotInProject => "owner_rule_not_in_project",
        /// A team of another project an owner rule adds.
        OwnerRuleTeamOfAnotherProject => "owner_rule_team_of_another_project",
    }
}

string_enum! {
    /// Which records an incident or an alert has the on-call rules of (`SetupHealthEventKind`).
    EventKind {
        /// Incidents.
        Incident => "incident",
        /// Alerts.
        Alert => "alert",
    }
}

// ============================================================================
// Words (`SETUP_HEALTH_WORDS`)
// ============================================================================

/// `monitorTellsNobody`.
pub const WORDS_MONITOR_TELLS_NOBODY: &str = "{{monitor}} tells nobody when it goes down: none of its criteria changes its status or opens an incident or an alert.";
/// `monitorPagesNobody.incident`.
pub const WORDS_MONITOR_PAGES_NOBODY_INCIDENT: &str =
    "Nobody is paged when {{monitor}} goes down: no on-call rule matches its incidents.";
/// `monitorPagesNobody.alert`.
pub const WORDS_MONITOR_PAGES_NOBODY_ALERT: &str =
    "Nobody is paged when {{monitor}} goes down: no on-call rule matches its alerts.";
/// `monitorAlertsPageNobody`.
pub const WORDS_MONITOR_ALERTS_PAGE_NOBODY: &str =
    "Nobody is paged for the alerts of {{monitor}}: only incidents have on-call rules.";
/// `policyHasNoEscalationRules`.
pub const WORDS_POLICY_HAS_NO_ESCALATION_RULES: &str =
    "On-call policy {{policy}} has no escalation rules, so it pages nobody.";
/// `policyReachesNobody`.
pub const WORDS_POLICY_REACHES_NOBODY: &str = "On-call policy {{policy}} reaches nobody right now: nobody is on call in its first escalation rule.";
/// `policyLaterLevelReachesNobody`.
pub const WORDS_POLICY_LATER_LEVEL_REACHES_NOBODY: &str = "On-call policy {{policy}} reaches nobody right now in escalation level {{level}}: nobody is on call there.";
/// `policyBrokenRepeatLoop`.
pub const WORDS_POLICY_BROKEN_REPEAT_LOOP: &str =
    "On-call policy {{policy}} has repeat turned on with 0 repeats, so it stops after one pass.";
/// `responderHasNoPhone`.
pub const WORDS_RESPONDER_HAS_NO_PHONE: &str = "{{name}} is on call but has no verified phone method, which this project asks everyone on call to have.";
/// `channelOff`.
pub const WORDS_CHANNEL_OFF: &str =
    "{{channel}} is off in this project, so pages that use it are not sent.";
/// `noBalance`.
pub const WORDS_NO_BALANCE: &str =
    "This project has no balance left for SMS and calls, so they are not sent.";
/// `projectSmtpConfigFailing`.
pub const WORDS_PROJECT_SMTP_CONFIG_FAILING: &str = "Email through SMTP config {{config}} has failed since {{time}}, so the status page emails sent through it don't arrive.";
/// `policyNotRun`.
pub const WORDS_POLICY_NOT_RUN: &str =
    "On-call policy {{policy}} pages nobody: no on-call rule and no monitor runs it.";
/// `lowBalance`.
pub const WORDS_LOW_BALANCE: &str = "This project's balance for SMS and calls is low ({{balance}}) and auto-recharge is off, so they stop when it runs out.";
/// `monitorOffForLong`.
pub const WORDS_MONITOR_OFF_FOR_LONG: &str =
    "{{monitor}} has been turned off for more than 30 days.";
/// `statusPageShowsNoMonitor`.
pub const WORDS_STATUS_PAGE_SHOWS_NO_MONITOR: &str =
    "Status page {{statusPage}} shows no monitors yet.";
/// `statusPageDomainNotVerified`.
pub const WORDS_STATUS_PAGE_DOMAIN_NOT_VERIFIED: &str =
    "{{domain}} doesn't open status page {{statusPage}} yet: its CNAME record isn't verified.";
/// `dashboardDomainNotVerified`.
pub const WORDS_DASHBOARD_DOMAIN_NOT_VERIFIED: &str =
    "{{domain}} doesn't open dashboard {{dashboard}} yet: its CNAME record isn't verified.";
/// `formDomainNotVerified`.
pub const WORDS_FORM_DOMAIN_NOT_VERIFIED: &str =
    "{{domain}} doesn't open form {{form}} yet: its CNAME record isn't verified.";
/// `oneOwner`.
pub const WORDS_ONE_OWNER: &str = "This project has only one owner. Make a second person an owner, so somebody can always manage it.";
/// `workspaceNotUsed`.
pub const WORDS_WORKSPACE_NOT_USED: &str =
    "{{workspace}} is connected, but no notification rule posts to it.";
/// `workspaceConnectionBroken`.
pub const WORDS_WORKSPACE_CONNECTION_BROKEN: &str = "{{workspace}} has refused OneUptime's posts since {{time}}, so the messages your notification rules post there don't arrive.";
/// `workspaceRuleChannelBroken`.
pub const WORDS_WORKSPACE_RULE_CHANNEL_BROKEN: &str = "Notification rule {{rule}} hasn't been able to post to a {{workspace}} channel since {{time}}, so its messages don't arrive there.";
/// `telemetryNotWatched`.
pub const WORDS_TELEMETRY_NOT_WATCHED: &str =
    "Telemetry arrives in this project, but no monitor alerts on it.";
/// `ingestionKeyNeverUsed`.
pub const WORDS_INGESTION_KEY_NEVER_USED: &str =
    "No data has arrived with ingestion key {{key}} since it was created.";
/// `probeDisconnected`.
pub const WORDS_PROBE_DISCONNECTED: &str = "Custom probe {{probe}} is disconnected.";
/// `probeOutdated`.
pub const WORDS_PROBE_OUTDATED: &str =
    "Custom probe {{probe}} runs version {{current}}, behind {{latest}}.";
/// `runnerDisconnected`.
pub const WORDS_RUNNER_DISCONNECTED: &str = "Runner {{runner}} is disconnected.";
/// `runnerOutdated`.
pub const WORDS_RUNNER_OUTDATED: &str =
    "Runner {{runner}} runs version {{current}}, behind {{latest}}.";
/// `hostDisconnected`.
pub const WORDS_HOST_DISCONNECTED: &str = "Host {{host}} stopped reporting to OneUptime.";
/// `kubernetesClusterDisconnected`.
pub const WORDS_KUBERNETES_CLUSTER_DISCONNECTED: &str =
    "Kubernetes cluster {{cluster}} stopped reporting to OneUptime.";
/// `dockerHostDisconnected`.
pub const WORDS_DOCKER_HOST_DISCONNECTED: &str =
    "Docker host {{host}} stopped reporting to OneUptime.";
/// `cloudConnectionFailed`.
pub const WORDS_CLOUD_CONNECTION_FAILED: &str =
    "Cloud connection {{connection}} failed its last sync.";
/// `securityEventConnectionFailed`.
pub const WORDS_SECURITY_EVENT_CONNECTION_FAILED: &str =
    "Security connection {{connection}} failed its last sync.";
/// `dataConnectionFailed`.
pub const WORDS_DATA_CONNECTION_FAILED: &str =
    "Data connection {{connection}} failed its last sync.";
/// `agentOutdated`.
pub const WORDS_AGENT_OUTDATED: &str =
    "Agent on {{resource}} runs version {{current}}, behind {{latest}}.";
/// `hostNotWatched`.
pub const WORDS_HOST_NOT_WATCHED: &str =
    "Host {{host}} reports to OneUptime, but no monitor alerts on it.";
/// `kubernetesClusterNotWatched`.
pub const WORDS_KUBERNETES_CLUSTER_NOT_WATCHED: &str =
    "Kubernetes cluster {{cluster}} reports to OneUptime, but no monitor alerts on it.";
/// `dockerHostNotWatched`.
pub const WORDS_DOCKER_HOST_NOT_WATCHED: &str =
    "Docker host {{host}} reports to OneUptime, but no monitor alerts on it.";

/// `responderCannotBePaged[reason]`.
pub fn words_responder_cannot_be_paged(reason: ResponderReason) -> &'static str {
    match reason {
        ResponderReason::NotAMember => {
            "{{name}} is no longer a member of this project, but an on-call policy still pages them."
        }
        ResponderReason::InvitationNotAccepted => {
            "{{name}} hasn't accepted the invitation to this project, so pages don't reach them."
        }
        ResponderReason::NoVerifiedMethod => {
            "{{name}} has no verified notification method, so pages don't reach them."
        }
        ResponderReason::PagesNotDelivered => {
            "The last pages sent to {{name}} were not delivered, so pages don't reach them."
        }
        ResponderReason::NoRuleNoFallback => {
            "{{name}} has no on-call rule for some pages an on-call policy sends them, and this project doesn't fall back to verified methods."
        }
        ResponderReason::OptedOut => {
            "{{name}} opted out of some pages an on-call policy sends them."
        }
    }
}

/// `ownerNotEmailed[subject]`.
pub fn words_owner_not_emailed(subject: OwnerSubject) -> &'static str {
    match subject {
        OwnerSubject::TeamHasNobody => "Team {{team}} has nobody in it who is a member of this project, so nobody is emailed through it.",
        OwnerSubject::CriteriaNotInProject => "Someone named as an owner in the criteria of {{monitor}} isn't a member of this project, so isn't emailed.",
        OwnerSubject::CriteriaTeamOfAnotherProject => "A team of another project is named as an owner in the criteria of {{monitor}}, so nobody is emailed through it.",
        OwnerSubject::NetworkDeviceNotInProject => "An owner of the network device {{monitor}} watches isn't a member of this project, so isn't emailed.",
        OwnerSubject::NetworkDeviceTeamOfAnotherProject => "A team of another project owns the network device {{monitor}} watches, so nobody is emailed through it.",
        OwnerSubject::OwnerRuleNotInProject => "Owner rule {{rule}} adds someone who isn't a member of this project as an owner, so they aren't emailed.",
        OwnerSubject::OwnerRuleTeamOfAnotherProject => "Owner rule {{rule}} adds a team of another project as an owner, so nobody is emailed through it.",
    }
}

/// `serverCannotSend[channel]`.
pub fn words_server_cannot_send(channel: ServerChannel) -> &'static str {
    match channel {
        ServerChannel::Email => "This server can't send email yet, so nobody is emailed.",
        ServerChannel::Sms => "This server can't send SMS yet, so SMS pages are not sent.",
        ServerChannel::Call => {
            "This server can't make phone calls yet, so call pages are not sent."
        }
    }
}

/// `projectTwilioConfigFailing[failing]`.
pub fn words_project_twilio_config_failing(failing: TwilioFailing) -> &'static str {
    match failing {
        TwilioFailing::SmsAndCalls => {
            "SMS and calls through Twilio config {{config}} have failed since {{time}}, so the pages sent through it don't arrive."
        }
        TwilioFailing::Sms => {
            "SMS through Twilio config {{config}} have failed since {{time}}, so the SMS pages sent through it don't arrive."
        }
        TwilioFailing::Calls => {
            "Calls through Twilio config {{config}} have failed since {{time}}, so the call pages made through it don't arrive."
        }
    }
}

/// `scheduleHasNobodyOnCall[reason]`.
pub fn words_schedule_has_nobody_on_call(reason: ScheduleReason) -> &'static str {
    match reason {
        ScheduleReason::NoRotations => {
            "On-call schedule {{schedule}} has no rotations, so nobody is ever on call in it."
        }
        ScheduleReason::NobodyInRotations => {
            "Nobody is in the rotations of on-call schedule {{schedule}}, so nobody is ever on call in it."
        }
        ScheduleReason::NobodyNow => {
            "Nobody is on call in on-call schedule {{schedule}} right now."
        }
        ScheduleReason::GapAhead => {
            "Nobody will be on call in on-call schedule {{schedule}} from {{time}}."
        }
    }
}

/// `monitorNotChecked[reason]`.
pub fn words_monitor_not_checked(reason: MonitorReason) -> &'static str {
    match reason {
        MonitorReason::NoProbe => "{{monitor}} is never checked: no probe is turned on for it.",
        MonitorReason::ProbesDisconnected => {
            "{{monitor}} is not checked right now: every probe it uses is disconnected."
        }
    }
}

/// `statusPageDomainCertificateEnding[reason]`.
pub fn words_status_page_domain_certificate_ending(
    reason: CertificateEndingReason,
) -> &'static str {
    match reason {
        CertificateEndingReason::RenewalFailing => {
            "The SSL certificate of {{domain}} has failed to renew for more than a day: {{reason}} Status page {{statusPage}} stops opening over HTTPS on it on {{time}}."
        }
        CertificateEndingReason::CnameRemoved => {
            "{{domain}} no longer points to OneUptime, so its SSL certificate can't be renewed. Point its CNAME record back to OneUptime before {{time}}, when status page {{statusPage}} stops opening over HTTPS on it."
        }
    }
}

/// `statusPageDomainCertificateFailed`, `dashboardDomainCertificateFailed` and
/// `formDomainCertificateFailed` of `reason`.
pub fn words_domain_certificate_failed(
    parent: DomainParent,
    reason: CertificateReason,
) -> &'static str {
    match (parent, reason) {
        (DomainParent::StatusPage, CertificateReason::NotIssued) => {
            "{{domain}} doesn't open status page {{statusPage}} over HTTPS yet: its free SSL certificate couldn't be issued."
        }
        (DomainParent::StatusPage, CertificateReason::Expired) => {
            "{{domain}} doesn't open status page {{statusPage}} over HTTPS: its SSL certificate expired and couldn't be renewed."
        }
        (DomainParent::StatusPage, CertificateReason::UploadedExpiring) => {
            "The SSL certificate uploaded for {{domain}} expires on {{time}}. Upload a renewed certificate before then, or status page {{statusPage}} stops opening over HTTPS on it."
        }
        (DomainParent::StatusPage, CertificateReason::UploadedExpired) => {
            "{{domain}} doesn't open status page {{statusPage}} over HTTPS: the SSL certificate uploaded for it expired on {{time}}. Upload a renewed certificate."
        }
        (DomainParent::Dashboard, CertificateReason::NotIssued) => {
            "{{domain}} doesn't open dashboard {{dashboard}} over HTTPS yet: its free SSL certificate couldn't be issued."
        }
        (DomainParent::Dashboard, CertificateReason::Expired) => {
            "{{domain}} doesn't open dashboard {{dashboard}} over HTTPS: its SSL certificate expired and couldn't be renewed."
        }
        (DomainParent::Dashboard, CertificateReason::UploadedExpiring) => {
            "The SSL certificate uploaded for {{domain}} expires on {{time}}. Upload a renewed certificate before then, or dashboard {{dashboard}} stops opening over HTTPS on it."
        }
        (DomainParent::Dashboard, CertificateReason::UploadedExpired) => {
            "{{domain}} doesn't open dashboard {{dashboard}} over HTTPS: the SSL certificate uploaded for it expired on {{time}}. Upload a renewed certificate."
        }
        (DomainParent::Form, CertificateReason::NotIssued) => {
            "{{domain}} doesn't open form {{form}} over HTTPS yet: its free SSL certificate couldn't be issued."
        }
        (DomainParent::Form, CertificateReason::Expired) => {
            "{{domain}} doesn't open form {{form}} over HTTPS: its SSL certificate expired and couldn't be renewed."
        }
        (DomainParent::Form, CertificateReason::UploadedExpiring) => {
            "The SSL certificate uploaded for {{domain}} expires on {{time}}. Upload a renewed certificate before then, or form {{form}} stops opening over HTTPS on it."
        }
        (DomainParent::Form, CertificateReason::UploadedExpired) => {
            "{{domain}} doesn't open form {{form}} over HTTPS: the SSL certificate uploaded for it expired on {{time}}. Upload a renewed certificate."
        }
    }
}

// ============================================================================
// Constants
// ============================================================================

/// How long a custom domain may go unverified before it is a finding (`DOMAIN_VERIFICATION_GRACE_IN_MS`).
pub const DOMAIN_VERIFICATION_GRACE_IN_MS: i64 = 60 * 60 * 1000;
/// How long a monitor may stay turned off before it is a finding (`MONITOR_OFF_FOR_LONG_IN_DAYS`).
pub const MONITOR_OFF_FOR_LONG_IN_DAYS: i64 = 30;
/// How long a new ingestion key may go unused (`INGESTION_KEY_UNUSED_AFTER_IN_DAYS`).
pub const INGESTION_KEY_UNUSED_AFTER_IN_DAYS: i64 = 7;
/// Since when every use of an ingestion key is recorded (`INGESTION_KEY_USE_RECORDED_SINCE`).
pub const INGESTION_KEY_USE_RECORDED_SINCE: &str = "2026-11-16T00:00:00.000Z";
/// Since when a use over HTTP is recorded (`INGESTION_KEY_HTTP_USE_RECORDED_SINCE`).
pub const INGESTION_KEY_HTTP_USE_RECORDED_SINCE: &str = "2026-09-04T00:00:00.000Z";
/// How far ahead a schedule's gaps are looked for (`SCHEDULE_GAP_LOOKAHEAD_IN_DAYS`).
pub const SCHEDULE_GAP_LOOKAHEAD_IN_DAYS: i64 = 7;
/// How long a project's findings are kept (`SETUP_HEALTH_CACHE_TTL_IN_MS`).
pub const SETUP_HEALTH_CACHE_TTL_IN_MS: i64 = 60 * 1000;
/// The version the fleet's agents report before a release names them (`ONEUPTIME_FLEET_PLACEHOLDER_VERSIONS`).
pub const ONEUPTIME_FLEET_PLACEHOLDER_VERSIONS: &[&str] = &["1.0.0"];
/// The OpenTelemetry Collector release the host installers pin (`HOST_COLLECTOR_PINNED_VERSION`).
pub const HOST_COLLECTOR_PINNED_VERSION: &str = "0.166.0";
/// Days before an uploaded certificate expires that it is said to (`UPLOADED_CERTIFICATE_WARNING_DAYS`).
pub const UPLOADED_CERTIFICATE_WARNING_DAYS: i64 = 30;
/// Days before an uploaded certificate expires that it is said again (`UPLOADED_CERTIFICATE_LAST_WARNING_DAYS`).
pub const UPLOADED_CERTIFICATE_LAST_WARNING_DAYS: i64 = 7;

const DAY_IN_MS: i64 = 24 * 60 * 60 * 1000;

// ============================================================================
// Findings
// ============================================================================

/// What a finding is about, or a record it concerns (`SetupHealthRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Record {
    /// Its kind.
    pub kind: RecordKind,
    /// Its id.
    pub id: String,
    /// Its name, as the server read it.
    pub name: String,
}

impl Record {
    /// A record of `kind`.
    pub fn new(kind: RecordKind, id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.into(),
            name: name.into(),
        }
    }
}

/// A finding's `{{placeholder}}` values, in the order Node's object holds them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Values(pub Vec<(&'static str, String)>);

impl Values {
    /// No values.
    pub fn none() -> Self {
        Self(Vec::new())
    }

    /// One value.
    pub fn one(key: &'static str, value: impl Into<String>) -> Self {
        Self(vec![(key, value.into())])
    }

    /// `self` with `key` set to `value`.
    pub fn with(mut self, key: &'static str, value: impl Into<String>) -> Self {
        let value = value.into();
        match self.0.iter_mut().find(|(known, _)| *known == key) {
            Some(entry) => entry.1 = value,
            None => self.0.push((key, value)),
        }
        self
    }

    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, value)| value.as_str())
    }
}

impl Serialize for Values {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

/// One thing that would stop people from being told, or is worth fixing (`SetupHealthFinding`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    /// What makes it itself: `check|subject|kind|id`.
    pub key: String,
    /// What was checked.
    pub check: Check,
    /// How bad it is.
    pub level: Level,
    /// What of the record it is about, when a record has more than one.
    pub subject: String,
    /// Why, when a check has more than one reason.
    pub reason: String,
    /// What it is about.
    pub record: Record,
    /// What it concerns besides.
    pub related: Vec<Record>,
    /// Where it is fixed.
    pub fix: Fix,
    /// The record the fix opens, when not the project.
    pub fix_record_id: String,
    /// Its English template.
    pub words: &'static str,
    /// The template's values.
    pub values: Values,
    /// The template filled with the values.
    pub sentence: String,
    /// When what it says starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<String>,
    /// The balance it is about, in cents.
    #[serde(rename = "balanceInUSDCents", skip_serializing_if = "Option::is_none")]
    pub balance_in_usd_cents: Option<i64>,
    /// What the provider said, for those who may read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

/// What a finding is made of (`makeSetupHealthFinding`'s data).
#[derive(Debug, Clone)]
pub struct NewFinding {
    /// Its check.
    pub check: Check,
    /// Its level.
    pub level: Level,
    /// Its record.
    pub record: Record,
    /// Its fix.
    pub fix: Fix,
    /// Its words.
    pub words: &'static str,
    /// Its values.
    pub values: Values,
    /// Its subject.
    pub subject: String,
    /// Its reason.
    pub reason: String,
    /// What it concerns besides.
    pub related: Vec<Record>,
    /// The record the fix opens.
    pub fix_record_id: String,
    /// When what it says starts.
    pub starts_at: Option<String>,
    /// The balance it is about.
    pub balance_in_usd_cents: Option<i64>,
    /// What the provider said.
    pub details: Option<String>,
}

impl NewFinding {
    /// A finding of `check` about `record`, with nothing optional set.
    pub fn new(
        check: Check,
        level: Level,
        record: Record,
        fix: Fix,
        words: &'static str,
        values: Values,
    ) -> Self {
        Self {
            check,
            level,
            record,
            fix,
            words,
            values,
            subject: String::new(),
            reason: String::new(),
            related: Vec::new(),
            fix_record_id: String::new(),
            starts_at: None,
            balance_in_usd_cents: None,
            details: None,
        }
    }

    /// With `subject`.
    pub fn subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = subject.into();
        self
    }

    /// With `reason`.
    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = reason.into();
        self
    }

    /// With `related`.
    pub fn related(mut self, related: Vec<Record>) -> Self {
        self.related = related;
        self
    }

    /// With the fix opening `id`.
    pub fn fix_record(mut self, id: impl Into<String>) -> Self {
        self.fix_record_id = id.into();
        self
    }

    /// Starting at `at`, when there is one.
    pub fn starts_at(mut self, at: Option<String>) -> Self {
        self.starts_at = at.filter(|at| !at.is_empty());
        self
    }

    /// With the provider's words, when there are any.
    pub fn details(mut self, details: Option<String>) -> Self {
        self.details = details.filter(|details| !details.is_empty());
        self
    }

    /// The finding, with its key and its sentence (`makeSetupHealthFinding`).
    pub fn build(self) -> Finding {
        let sentence = fill_template(self.words, &self.values);
        Finding {
            key: finding_key(self.check, &self.subject, &self.record),
            check: self.check,
            level: self.level,
            subject: self.subject,
            reason: self.reason,
            record: self.record,
            related: self.related,
            fix: self.fix,
            fix_record_id: self.fix_record_id,
            words: self.words,
            values: self.values,
            sentence,
            starts_at: self.starts_at,
            balance_in_usd_cents: self.balance_in_usd_cents,
            details: self.details,
        }
    }
}

/// What makes a finding itself: its check, its subject and its record (`getSetupHealthFindingKey`).
pub fn finding_key(check: Check, subject: &str, record: &Record) -> String {
    format!(
        "{}|{}|{}|{}",
        check.as_str(),
        subject,
        record.kind.as_str(),
        record.id
    )
}

/// `template` with each `{{ key }}` whose key `values` holds written as its value, every
/// other left as it is (`fillTemplate`, for the plain text values Setup Health passes).
pub fn fill_template(template: &str, values: &Values) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let (before, from) = rest.split_at(start);
        out.push_str(before);
        let inner = &from[2..];
        let key_start = inner.len() - inner.trim_start().len();
        let after_space = &inner[key_start..];
        let key_len = after_space
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
            .unwrap_or(after_space.len());
        let (key, tail) = after_space.split_at(key_len);
        let closing = tail.trim_start();
        match (key.is_empty(), closing.strip_prefix("}}"), values.get(key)) {
            (false, Some(after), Some(value)) => {
                out.push_str(value);
                rest = after;
            }
            _ => {
                // The pattern did not match here: it is tried again one character on.
                out.push('{');
                rest = &from[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A moment as JavaScript's `toISOString` writes it.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// An ISO moment as a JavaScript `Date` reads it, or `None` when it is no moment.
pub fn parse_moment(value: &str) -> Option<DateTime<Utc>> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|naive| naive.and_utc())
        })
}

/// "2026-11-14 03:00 UTC", as Installation health writes a time for English readers
/// (`formatEnglishTime`); the text itself when it is no moment.
pub fn format_english_time(value: &str) -> String {
    match parse_moment(value) {
        Some(at) => at.format("%Y-%m-%d %H:%M UTC").to_string(),
        None => value.to_string(),
    }
}

/// "$4.20", for English readers (`formatEnglishUsd`).
pub fn format_english_usd(cents: i64) -> String {
    let cents = cents.max(0);
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// `a.localeCompare(b)` as near as the order matters here: punctuation and spaces before
/// digits before letters, case aside; where that ties, a lower case letter before an upper
/// case one; then the code points.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    fn primary(c: char) -> (u8, String) {
        if c.is_alphabetic() {
            (2, c.to_lowercase().collect())
        } else if c.is_numeric() {
            (1, c.to_string())
        } else {
            (0, c.to_string())
        }
    }
    let case = |text: &str| text.chars().map(char::is_uppercase).collect::<Vec<_>>();
    a.chars()
        .map(primary)
        .cmp(b.chars().map(primary))
        .then_with(|| case(a).cmp(&case(b)))
        .then_with(|| a.cmp(b))
}

// ============================================================================
// Facts (`SetupHealthFacts`)
// ============================================================================

/// An on-call policy, by name (`facts.policies`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// A responder, as Readiness answers them (`SetupHealthResponderFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponderFact {
    /// Their id.
    pub user_id: String,
    /// Their name, or email.
    pub name: String,
    /// Whether nothing reaches them.
    pub is_not_reachable: bool,
    /// Why.
    pub reason: ResponderReason,
    /// Whether they lack the verified phone method the project asks for.
    pub is_missing_phone_method: bool,
}

/// A schedule a policy pages (`SetupHealthScheduleFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Why nobody is on call in it, if so.
    pub reason: Option<ScheduleReason>,
    /// When its first gap starts, for a gap ahead.
    pub gap_starts_at: Option<String>,
}

/// OneUptime Cloud: the project's balance for SMS and calls (`SetupHealthBalanceFact`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BalanceFact {
    /// The balance, in cents.
    pub balance_in_usd_cents: i64,
    /// Whether auto-recharge is on.
    pub is_auto_recharge_on: bool,
    /// Below this the balance is low.
    pub low_balance_in_usd_cents: i64,
}

/// A project's own Twilio config or mail server that fails (`SetupHealthProjectSenderFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSenderFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// `ProjectCallSMSConfig` or `ProjectSmtpConfig`.
    pub kind: RecordKind,
    /// Which of a Twilio config's sends fail.
    pub failing: String,
    /// Since when, as an ISO moment.
    pub failing_since: String,
    /// What it last said.
    pub last_failure: Option<String>,
    /// Twilio's error code.
    pub error_code: Option<String>,
}

/// A record a monitor watches through a collector (`SetupHealthMonitorWatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorWatch {
    /// `Host`, `KubernetesCluster` or `DockerHost`.
    pub kind: RecordKind,
    /// The record's id the step names, if any.
    pub resource_id: String,
    /// The identifier the step names, if any.
    pub identifier: String,
}

/// A monitor (`SetupHealthMonitorFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Whether probes check it.
    pub is_checked_by_probes: bool,
    /// Whether it is turned off.
    pub is_turned_off: bool,
    /// When it last changed.
    pub updated_at: Option<DateTime<Utc>>,
    /// Whether no probe is turned on for it.
    pub has_no_probe_on: bool,
    /// Whether every probe it uses is disconnected.
    pub are_all_probes_disconnected: bool,
    /// Whether it watches telemetry.
    pub is_telemetry_monitor: bool,
    /// The collectors' records it watches.
    pub watches: Vec<MonitorWatch>,
}

/// A status page (`SetupHealthStatusPageFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// How many monitors and groups it shows.
    pub resource_count: usize,
}

/// What a custom domain opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DomainParent {
    /// A status page.
    StatusPage,
    /// A dashboard.
    Dashboard,
    /// A form.
    Form,
}

impl DomainParent {
    fn domain_kind(self) -> RecordKind {
        match self {
            Self::StatusPage => RecordKind::StatusPageDomain,
            Self::Dashboard => RecordKind::DashboardDomain,
            Self::Form => RecordKind::FormDomain,
        }
    }

    fn parent_kind(self) -> RecordKind {
        match self {
            Self::StatusPage => RecordKind::StatusPage,
            Self::Dashboard => RecordKind::Dashboard,
            Self::Form => RecordKind::Form,
        }
    }

    fn fix(self) -> Fix {
        match self {
            Self::StatusPage => Fix::StatusPageDomains,
            Self::Dashboard => Fix::DashboardDomains,
            Self::Form => Fix::FormDomains,
        }
    }

    fn value_key(self) -> &'static str {
        match self {
            Self::StatusPage => "statusPage",
            Self::Dashboard => "dashboard",
            Self::Form => "form",
        }
    }

    fn not_verified(self) -> (Check, &'static str) {
        match self {
            Self::StatusPage => (
                Check::StatusPageDomainNotVerified,
                WORDS_STATUS_PAGE_DOMAIN_NOT_VERIFIED,
            ),
            Self::Dashboard => (
                Check::DashboardDomainNotVerified,
                WORDS_DASHBOARD_DOMAIN_NOT_VERIFIED,
            ),
            Self::Form => (Check::FormDomainNotVerified, WORDS_FORM_DOMAIN_NOT_VERIFIED),
        }
    }

    fn certificate_failed(self) -> Check {
        match self {
            Self::StatusPage => Check::StatusPageDomainCertificateFailed,
            Self::Dashboard => Check::DashboardDomainCertificateFailed,
            Self::Form => Check::FormDomainCertificateFailed,
        }
    }
}

/// A free certificate's state (`SetupHealthDomainCertificateFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainCertificateFact {
    /// When it expires.
    pub expires_at: Option<DateTime<Utc>>,
    /// Whether its last order failed.
    pub has_order_failed: bool,
}

/// A notice that a status page domain's free certificate is ending
/// (`SetupHealthDomainCertificateNoticeFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainCertificateNoticeFact {
    /// Why.
    pub reason: CertificateEndingReason,
    /// What renewing last said.
    pub why: String,
    /// When it stops working, as an ISO moment.
    pub stops_working_at: String,
}

/// A custom domain of a status page, a dashboard or a form (`SetupHealthDomainFact`,
/// `SetupHealthDashboardDomainFact`, `SetupHealthFormDomainFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainFact {
    /// What it opens.
    pub parent: DomainParent,
    /// Its id.
    pub id: String,
    /// The domain.
    pub full_domain: String,
    /// What it opens' id.
    pub parent_id: String,
    /// What it opens' name.
    pub parent_name: String,
    /// Whether its CNAME record is verified.
    pub is_cname_verified: bool,
    /// When it was added.
    pub created_at: Option<DateTime<Utc>>,
    /// Whether its owner uploaded its certificate.
    pub is_custom_certificate: bool,
    /// When the uploaded certificate expires.
    pub uploaded_certificate_expires_at: Option<DateTime<Utc>>,
    /// Its free certificate, when read.
    pub certificate: Option<DomainCertificateFact>,
    /// A status page domain's notice that its certificate is ending.
    pub certificate_notice: Option<DomainCertificateNoticeFact>,
}

/// An ingestion key (`SetupHealthIngestionKeyFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestionKeyFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// When it was created.
    pub created_at: Option<DateTime<Utc>>,
    /// When it was last used.
    pub last_used_at: Option<DateTime<Utc>>,
    /// Whether it is turned off.
    pub is_disabled: bool,
    /// When it expires.
    pub expires_at: Option<DateTime<Utc>>,
}

/// The project's owners and members (`SetupHealthOwnersFact`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnersFact {
    /// How many owners.
    pub owner_count: usize,
    /// How many people.
    pub member_count: usize,
}

/// A connected chat workspace (`SetupHealthWorkspaceFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFact {
    /// Its type.
    pub workspace_type: String,
    /// Its name.
    pub workspace_name: String,
    /// How many enabled rules post to it.
    pub rule_count: usize,
    /// The connection's id.
    pub connection_id: Option<String>,
    /// Since when it refuses posts, as an ISO moment.
    pub broken_since: Option<String>,
    /// What it said.
    pub broken_reason: Option<String>,
}

/// A notification rule whose channel refuses its posts (`SetupHealthWorkspaceRuleFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRuleFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its workspace's type.
    pub workspace_type: String,
    /// Since when, as an ISO moment.
    pub broken_since: String,
    /// What it said.
    pub broken_reason: Option<String>,
}

/// A custom probe (`SetupHealthProbeFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Whether it is disconnected.
    pub is_disconnected: bool,
    /// The version it reports.
    pub reported_version: Option<String>,
    /// When it was last alive.
    pub last_alive: Option<DateTime<Utc>>,
}

/// A runner (`SetupHealthRunnerFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Whether it is disconnected.
    pub is_disconnected: bool,
    /// The version it runs.
    pub agent_version: Option<String>,
}

/// A host, cluster or Docker host a collector reports (`SetupHealthCollectorResourceFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectorResourceFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// `Host`, `KubernetesCluster` or `DockerHost`.
    pub kind: RecordKind,
    /// Whether its collector stopped reporting.
    pub is_disconnected: bool,
    /// Its collector's version.
    pub agent_version: Option<String>,
    /// What its collector calls it.
    pub identifier: Option<String>,
}

/// A cloud, security or data connection (`SetupHealthConnectionFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionFact {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// `CloudConnection`, `SecurityEventConnection` or `DataBiConnection`.
    pub kind: RecordKind,
    /// Whether it is turned on.
    pub is_enabled: bool,
    /// What its last sync said.
    pub last_error: Option<String>,
}

/// What reports into the project (`SetupHealthFleetFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FleetFacts {
    /// The server's release.
    pub server_version: Option<String>,
    /// The collector release the host installers pin.
    pub host_collector_latest_version: Option<String>,
    /// Custom probes.
    pub probes: Vec<ProbeFact>,
    /// Runners.
    pub runners: Vec<RunnerFact>,
    /// Hosts, clusters and Docker hosts.
    pub resources: Vec<CollectorResourceFact>,
    /// Connections.
    pub connections: Vec<ConnectionFact>,
}

/// Everything the checks read of a project, read once (`SetupHealthFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// The project's id.
    pub project_id: String,
    /// When they were read.
    pub now: DateTime<Utc>,
    /// The project's policies that are not archived, by name.
    pub policies: Vec<PolicyFact>,
    /// The policies an enabled rule runs.
    pub policy_ids_run_by_rules: HashSet<String>,
    /// The chains of every monitor that checks something and is on.
    pub chains: Vec<WhoIsToldResult>,
    /// The project's channels (the same for every chain), when read.
    pub channels: Option<Channels>,
    /// The people the project's on-call policies page, as Readiness answers for them.
    pub responders: Vec<ResponderFact>,
    /// The schedules a policy pages.
    pub schedules: Vec<ScheduleFact>,
    /// OneUptime Cloud: the balance.
    pub balance: Option<BalanceFact>,
    /// Self-hosted: whether the server can send email, when known.
    pub server_can_send_email: Option<bool>,
    /// The project's own Twilio configs and mail servers that fail.
    pub project_senders: Vec<ProjectSenderFact>,
    /// Every monitor that is not archived.
    pub monitors: Vec<MonitorFact>,
    /// Status pages that are not archived.
    pub status_pages: Vec<StatusPageFact>,
    /// Status page domains.
    pub status_page_domains: Vec<DomainFact>,
    /// Dashboard domains, when Dashboards is used.
    pub dashboard_domains: Vec<DomainFact>,
    /// Form domains, when Forms is used.
    pub form_domains: Vec<DomainFact>,
    /// The owners.
    pub owners: Option<OwnersFact>,
    /// Connected chat workspaces.
    pub workspaces: Vec<WorkspaceFact>,
    /// Rules whose channel refuses their posts.
    pub broken_workspace_rules: Vec<WorkspaceRuleFact>,
    /// Whether telemetry arrives, when known.
    pub receives_telemetry: Option<bool>,
    /// Ingestion keys.
    pub ingestion_keys: Vec<IngestionKeyFact>,
    /// What reports into the project.
    pub fleet: Option<FleetFacts>,
}

// ============================================================================
// Rules (`SETUP_HEALTH_RULES`)
// ============================================================================

fn project_record(facts: &Facts) -> Record {
    Record::new(RecordKind::Project, facts.project_id.clone(), "")
}

fn ms_since(now: DateTime<Utc>, at: DateTime<Utc>) -> i64 {
    (now - at).num_milliseconds()
}

/// A responder who can't be paged, for one reason.
fn responder_finding(user_id: &str, name: &str, reason: ResponderReason) -> Finding {
    NewFinding::new(
        Check::ResponderCannotBePaged,
        Level::PagesWillNotArrive,
        Record::new(RecordKind::User, user_id, name),
        Fix::OnCallReadiness,
        words_responder_cannot_be_paged(reason),
        Values::one("name", if name.is_empty() { "Someone" } else { name }),
    )
    .reason(reason.as_str())
    .build()
}

/// The people Readiness says nothing reaches (`getResponderFindings`).
pub fn responder_findings(facts: &Facts) -> Vec<Finding> {
    facts
        .responders
        .iter()
        .filter(|responder| responder.is_not_reachable)
        .map(|responder| responder_finding(&responder.user_id, &responder.name, responder.reason))
        .collect()
}

/// The people with no verified phone method the project asks for (`getResponderPhoneFindings`).
pub fn responder_phone_findings(facts: &Facts) -> Vec<Finding> {
    facts
        .responders
        .iter()
        .filter(|responder| responder.is_missing_phone_method && !responder.is_not_reachable)
        .map(|responder| {
            let name = if responder.name.is_empty() {
                "Someone"
            } else {
                responder.name.as_str()
            };
            NewFinding::new(
                Check::ResponderHasNoPhone,
                Level::WorthFixing,
                Record::new(
                    RecordKind::User,
                    responder.user_id.clone(),
                    responder.name.clone(),
                ),
                Fix::OnCallReadiness,
                WORDS_RESPONDER_HAS_NO_PHONE,
                Values::one("name", name),
            )
            .build()
        })
        .collect()
}

fn server_finding(facts: &Facts, channel: ServerChannel, related: Vec<Record>) -> Finding {
    NewFinding::new(
        Check::ServerCannotSend,
        Level::PagesWillNotArrive,
        project_record(facts),
        Fix::ServerSettings,
        words_server_cannot_send(channel),
        Values::none(),
    )
    .subject(channel.as_str())
    .related(related)
    .build()
}

/// Self-hosted: a server that can't send email (`getServerFindings`).
pub fn server_findings(facts: &Facts) -> Vec<Finding> {
    if facts.server_can_send_email != Some(false) {
        return Vec::new();
    }
    vec![server_finding(facts, ServerChannel::Email, Vec::new())]
}

/// A Twilio failure as the finding's details say it (`ProjectSendingHealthUtil.getTwilioWords`).
pub fn twilio_words(last_failure: Option<&str>, error_code: Option<&str>) -> String {
    let words = last_failure.unwrap_or_default().trim();
    let Some(code) = error_code.filter(|code| !code.is_empty()) else {
        return words.to_string();
    };
    let kept = words.trim_end_matches(['.', ' ']);
    if kept.is_empty() {
        format!("Twilio error {code}")
    } else {
        format!("{kept} (Twilio error {code})")
    }
}

/// A project's own Twilio config or mail server whose sends fail (`getProjectSenderFindings`).
pub fn project_sender_findings(facts: &Facts) -> Vec<Finding> {
    let mut findings = Vec::new();
    for sender in &facts.project_senders {
        if sender.id.is_empty() || sender.failing_since.is_empty() {
            continue;
        }
        let record = Record::new(sender.kind, sender.id.clone(), sender.name.clone());
        let values = Values::one("config", sender.name.clone())
            .with("time", format_english_time(&sender.failing_since));
        if sender.kind == RecordKind::ProjectSmtpConfig {
            findings.push(
                NewFinding::new(
                    Check::ProjectSmtpConfigFailing,
                    Level::PagesWillNotArrive,
                    record,
                    Fix::ProjectSmtpConfigs,
                    WORDS_PROJECT_SMTP_CONFIG_FAILING,
                    values,
                )
                .starts_at(Some(sender.failing_since.clone()))
                .details(sender.last_failure.clone())
                .build(),
            );
            continue;
        }
        let failing = TwilioFailing::parse(&sender.failing).unwrap_or(TwilioFailing::SmsAndCalls);
        findings.push(
            NewFinding::new(
                Check::ProjectTwilioConfigFailing,
                Level::PagesWillNotArrive,
                record,
                Fix::ProjectTwilioConfigs,
                words_project_twilio_config_failing(failing),
                values,
            )
            .reason(failing.as_str())
            .starts_at(Some(sender.failing_since.clone()))
            .details(Some(twilio_words(
                sender.last_failure.as_deref(),
                sender.error_code.as_deref(),
            )))
            .build(),
        );
    }
    findings
}

/// A policy nothing runs: no enabled rule names it and no monitor's criteria does
/// (`getPolicyNotRunFindings`).
pub fn policy_not_run_findings(facts: &Facts) -> Vec<Finding> {
    let named = policy_ids_named_by_criteria(&facts.chains);
    facts
        .policies
        .iter()
        .filter(|policy| {
            !facts.policy_ids_run_by_rules.contains(&policy.id) && !named.contains(&policy.id)
        })
        .map(|policy| {
            NewFinding::new(
                Check::PolicyNotRun,
                Level::WorthFixing,
                Record::new(
                    RecordKind::OnCallDutyPolicy,
                    policy.id.clone(),
                    policy.name.clone(),
                ),
                Fix::IncidentOnCallRules,
                WORDS_POLICY_NOT_RUN,
                Values::one("policy", policy.name.clone()),
            )
            .build()
        })
        .collect()
}

/// A schedule a policy pages with nobody on call in it, now or soon (`getScheduleFindings`).
pub fn schedule_findings(facts: &Facts) -> Vec<Finding> {
    let mut findings = Vec::new();
    for schedule in &facts.schedules {
        let Some(reason) = schedule.reason else {
            continue;
        };
        if reason == ScheduleReason::GapAhead && schedule.gap_starts_at.is_none() {
            continue;
        }
        let mut values = Values::one("schedule", schedule.name.clone());
        if let Some(gap) = &schedule.gap_starts_at {
            values = values.with("time", format_english_time(gap));
        }
        findings.push(
            NewFinding::new(
                Check::ScheduleHasNobodyOnCall,
                Level::WorthFixing,
                Record::new(
                    RecordKind::OnCallDutyPolicySchedule,
                    schedule.id.clone(),
                    schedule.name.clone(),
                ),
                Fix::OnCallSchedule,
                words_schedule_has_nobody_on_call(reason),
                values,
            )
            .reason(reason.as_str())
            .fix_record(schedule.id.clone())
            .starts_at(schedule.gap_starts_at.clone())
            .build(),
        );
    }
    findings
}

/// OneUptime Cloud: a low balance while auto-recharge is off, when pages use it
/// (`getLowBalanceFindings`).
pub fn low_balance_findings(facts: &Facts) -> Vec<Finding> {
    let Some(balance) = facts.balance else {
        return Vec::new();
    };
    if balance.is_auto_recharge_on
        || balance.balance_in_usd_cents <= 0
        || balance.balance_in_usd_cents >= balance.low_balance_in_usd_cents
        || !uses_paid_messages(facts)
    {
        return Vec::new();
    }
    let mut finding = NewFinding::new(
        Check::LowBalance,
        Level::WorthFixing,
        project_record(facts),
        Fix::ProjectBilling,
        WORDS_LOW_BALANCE,
        Values::one("balance", format_english_usd(balance.balance_in_usd_cents)),
    );
    finding.balance_in_usd_cents = Some(balance.balance_in_usd_cents);
    vec![finding.build()]
}

fn monitor_record(monitor: &MonitorFact) -> Record {
    Record::new(
        RecordKind::Monitor,
        monitor.id.clone(),
        monitor.name.clone(),
    )
}

/// A monitor checked by probes that no probe checks (`getMonitorNotCheckedFindings`).
pub fn monitor_not_checked_findings(facts: &Facts) -> Vec<Finding> {
    let mut findings = Vec::new();
    for monitor in &facts.monitors {
        if monitor.is_turned_off || !monitor.is_checked_by_probes {
            continue;
        }
        let reason = if monitor.has_no_probe_on {
            MonitorReason::NoProbe
        } else if monitor.are_all_probes_disconnected {
            MonitorReason::ProbesDisconnected
        } else {
            continue;
        };
        findings.push(
            NewFinding::new(
                Check::MonitorNotChecked,
                Level::WorthFixing,
                monitor_record(monitor),
                Fix::MonitorProbes,
                words_monitor_not_checked(reason),
                Values::one("monitor", monitor.name.clone()),
            )
            .reason(reason.as_str())
            .fix_record(monitor.id.clone())
            .build(),
        );
    }
    findings
}

/// A monitor turned off, and unchanged since, for more than 30 days
/// (`getMonitorOffForLongFindings`).
pub fn monitor_off_for_long_findings(facts: &Facts) -> Vec<Finding> {
    let limit = MONITOR_OFF_FOR_LONG_IN_DAYS * DAY_IN_MS;
    facts
        .monitors
        .iter()
        .filter(|monitor| {
            monitor.is_turned_off
                && monitor
                    .updated_at
                    .is_some_and(|at| ms_since(facts.now, at) > limit)
        })
        .map(|monitor| {
            NewFinding::new(
                Check::MonitorOffForLong,
                Level::Suggestion,
                monitor_record(monitor),
                Fix::MonitorOverview,
                WORDS_MONITOR_OFF_FOR_LONG,
                Values::one("monitor", monitor.name.clone()),
            )
            .fix_record(monitor.id.clone())
            .build()
        })
        .collect()
}

/// A status page that shows no monitor and no group (`getStatusPageFindings`).
pub fn status_page_findings(facts: &Facts) -> Vec<Finding> {
    facts
        .status_pages
        .iter()
        .filter(|page| page.resource_count == 0)
        .map(|page| {
            NewFinding::new(
                Check::StatusPageShowsNoMonitor,
                Level::WorthFixing,
                Record::new(RecordKind::StatusPage, page.id.clone(), page.name.clone()),
                Fix::StatusPageResources,
                WORDS_STATUS_PAGE_SHOWS_NO_MONITOR,
                Values::one("statusPage", page.name.clone()),
            )
            .fix_record(page.id.clone())
            .build()
        })
        .collect()
}

fn domain_record(domain: &DomainFact) -> Record {
    Record::new(
        domain.parent.domain_kind(),
        domain.id.clone(),
        domain.full_domain.clone(),
    )
}

fn domain_parent_record(domain: &DomainFact) -> Record {
    Record::new(
        domain.parent.parent_kind(),
        domain.parent_id.clone(),
        domain.parent_name.clone(),
    )
}

/// A custom domain whose CNAME record is not verified an hour after it was added
/// (`getStatusPageDomainFindings`, `getDashboardDomainFindings`, `getFormDomainFindings`).
pub fn domain_not_verified_findings(facts: &Facts, domains: &[DomainFact]) -> Vec<Finding> {
    domains
        .iter()
        .filter(|domain| {
            !domain.is_cname_verified
                && domain
                    .created_at
                    .is_none_or(|at| ms_since(facts.now, at) > DOMAIN_VERIFICATION_GRACE_IN_MS)
        })
        .map(|domain| {
            let (check, words) = domain.parent.not_verified();
            NewFinding::new(
                check,
                Level::WorthFixing,
                domain_record(domain),
                domain.parent.fix(),
                words,
                Values::one("domain", domain.full_domain.clone())
                    .with(domain.parent.value_key(), domain.parent_name.clone()),
            )
            .related(vec![domain_parent_record(domain)])
            .fix_record(domain.parent_id.clone())
            .build()
        })
        .collect()
}

/// Where an uploaded certificate that expires at `expires_at` stands at `now`
/// (`UploadedCertificateStageUtil.stageOf`): expired, this week, soon, or not yet.
fn uploaded_certificate_reason(
    expires_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<CertificateReason> {
    let left = ms_since(expires_at?, now);
    if left <= 0 {
        return Some(CertificateReason::UploadedExpired);
    }
    (left <= UPLOADED_CERTIFICATE_WARNING_DAYS * DAY_IN_MS)
        .then_some(CertificateReason::UploadedExpiring)
}

/// Why a verified domain's certificate does not serve it, or `None` when it does or may yet
/// (`getDomainCertificateReason`).
pub fn domain_certificate_reason(
    domain: &DomainFact,
    now: DateTime<Utc>,
) -> Option<CertificateReason> {
    if domain.is_cname_verified && domain.is_custom_certificate {
        return uploaded_certificate_reason(domain.uploaded_certificate_expires_at, now);
    }
    if !domain.is_cname_verified || domain.is_custom_certificate {
        return None;
    }
    let certificate = domain.certificate.as_ref()?;
    if let Some(expires_at) = certificate.expires_at {
        return (expires_at <= now).then_some(CertificateReason::Expired);
    }
    if !certificate.has_order_failed {
        return None;
    }
    domain
        .created_at
        .is_none_or(|at| ms_since(now, at) > DOMAIN_VERIFICATION_GRACE_IN_MS)
        .then_some(CertificateReason::NotIssued)
}

/// A verified domain whose certificate does not serve it (`getStatusPageDomainCertificateFindings`,
/// `getDashboardDomainCertificateFindings`, `getFormDomainCertificateFindings`).
pub fn domain_certificate_findings(facts: &Facts, domains: &[DomainFact]) -> Vec<Finding> {
    let mut findings = Vec::new();
    for domain in domains {
        let Some(reason) = domain_certificate_reason(domain, facts.now) else {
            continue;
        };
        let uploaded_expires_at = matches!(
            reason,
            CertificateReason::UploadedExpiring | CertificateReason::UploadedExpired
        )
        .then_some(domain.uploaded_certificate_expires_at)
        .flatten()
        .map(iso);
        let mut values = Values::one("domain", domain.full_domain.clone())
            .with(domain.parent.value_key(), domain.parent_name.clone());
        if let Some(at) = &uploaded_expires_at {
            values = values.with("time", format_english_time(at));
        }
        findings.push(
            NewFinding::new(
                domain.parent.certificate_failed(),
                Level::WorthFixing,
                domain_record(domain),
                domain.parent.fix(),
                words_domain_certificate_failed(domain.parent, reason),
                values,
            )
            .reason(reason.as_str())
            .related(vec![domain_parent_record(domain)])
            .fix_record(domain.parent_id.clone())
            .starts_at(uploaded_expires_at)
            .build(),
        );
    }
    findings
}

/// A status page domain whose free certificate stops serving it soon, as its notice says
/// (`getStatusPageDomainCertificateEndingFindings`).
pub fn status_page_domain_certificate_ending_findings(facts: &Facts) -> Vec<Finding> {
    let mut findings = Vec::new();
    for domain in &facts.status_page_domains {
        let Some(notice) = &domain.certificate_notice else {
            continue;
        };
        if domain.is_custom_certificate {
            continue;
        }
        let Some(stops_working_at) = parse_moment(&notice.stops_working_at) else {
            continue;
        };
        let served_until = domain.certificate.as_ref().and_then(|cert| cert.expires_at);
        if stops_working_at <= facts.now
            || served_until.is_some_and(|until| {
                until.timestamp_millis() != stops_working_at.timestamp_millis()
            })
        {
            continue;
        }
        findings.push(
            NewFinding::new(
                Check::StatusPageDomainCertificateEnding,
                Level::WorthFixing,
                domain_record(domain),
                Fix::StatusPageDomains,
                words_status_page_domain_certificate_ending(notice.reason),
                Values::one("domain", domain.full_domain.clone())
                    .with("statusPage", domain.parent_name.clone())
                    .with("reason", notice.why.clone())
                    .with("time", format_english_time(&notice.stops_working_at)),
            )
            .reason(notice.reason.as_str())
            .related(vec![domain_parent_record(domain)])
            .fix_record(domain.parent_id.clone())
            .starts_at(Some(notice.stops_working_at.clone()))
            .build(),
        );
    }
    findings
}

/// A project with one owner and other people (`getOwnerFindings`).
pub fn owner_findings(facts: &Facts) -> Vec<Finding> {
    match facts.owners {
        Some(owners) if owners.owner_count == 1 && owners.member_count >= 2 => {
            vec![NewFinding::new(
                Check::OneOwner,
                Level::Suggestion,
                project_record(facts),
                Fix::ProjectOwners,
                WORDS_ONE_OWNER,
                Values::none(),
            )
            .build()]
        }
        _ => Vec::new(),
    }
}

/// A connected workspace no notification rule posts to (`getWorkspaceFindings`).
pub fn workspace_findings(facts: &Facts) -> Vec<Finding> {
    facts
        .workspaces
        .iter()
        .filter(|workspace| {
            workspace.rule_count == 0
                && workspace.broken_since.as_ref().is_none_or(String::is_empty)
        })
        .map(|workspace| {
            NewFinding::new(
                Check::WorkspaceNotUsed,
                Level::Suggestion,
                project_record(facts),
                Fix::WorkspaceNotificationRules,
                WORDS_WORKSPACE_NOT_USED,
                Values::one("workspace", workspace.workspace_name.clone()),
            )
            .subject(workspace.workspace_type.clone())
            .build()
        })
        .collect()
}

/// A workspace that refuses OneUptime's posts, and a rule whose channel does
/// (`getWorkspaceBrokenFindings`).
pub fn workspace_broken_findings(facts: &Facts) -> Vec<Finding> {
    let mut findings = Vec::new();
    for workspace in &facts.workspaces {
        let (Some(broken_since), Some(connection_id)) = (
            workspace.broken_since.as_ref().filter(|at| !at.is_empty()),
            workspace.connection_id.as_ref().filter(|id| !id.is_empty()),
        ) else {
            continue;
        };
        findings.push(
            NewFinding::new(
                Check::WorkspaceConnectionBroken,
                Level::PagesWillNotArrive,
                Record::new(
                    RecordKind::WorkspaceProjectAuthToken,
                    connection_id.clone(),
                    workspace.workspace_name.clone(),
                ),
                Fix::WorkspaceConnection,
                WORDS_WORKSPACE_CONNECTION_BROKEN,
                Values::one("workspace", workspace.workspace_name.clone())
                    .with("time", format_english_time(broken_since)),
            )
            .subject(workspace.workspace_type.clone())
            .starts_at(Some(broken_since.clone()))
            .details(workspace.broken_reason.clone())
            .build(),
        );
    }
    for rule in &facts.broken_workspace_rules {
        if rule.id.is_empty() || rule.broken_since.is_empty() {
            continue;
        }
        let Some(workspace) = facts
            .workspaces
            .iter()
            .find(|item| item.workspace_type == rule.workspace_type)
        else {
            continue;
        };
        if workspace
            .broken_since
            .as_ref()
            .is_some_and(|at| !at.is_empty())
        {
            continue;
        }
        findings.push(
            NewFinding::new(
                Check::WorkspaceRuleChannelBroken,
                Level::WorthFixing,
                Record::new(
                    RecordKind::WorkspaceNotificationRule,
                    rule.id.clone(),
                    rule.name.clone(),
                ),
                Fix::ProjectWorkspaceNotificationRules,
                WORDS_WORKSPACE_RULE_CHANNEL_BROKEN,
                Values::one("rule", rule.name.clone())
                    .with("workspace", workspace.workspace_name.clone())
                    .with("time", format_english_time(&rule.broken_since)),
            )
            .subject(rule.workspace_type.clone())
            .starts_at(Some(rule.broken_since.clone()))
            .details(rule.broken_reason.clone())
            .build(),
        );
    }
    findings
}

/// Telemetry arrives but no monitor watches telemetry (`getTelemetryFindings`).
pub fn telemetry_findings(facts: &Facts) -> Vec<Finding> {
    if facts.receives_telemetry != Some(true)
        || facts
            .monitors
            .iter()
            .any(|monitor| monitor.is_telemetry_monitor)
    {
        return Vec::new();
    }
    vec![NewFinding::new(
        Check::TelemetryNotWatched,
        Level::Suggestion,
        project_record(facts),
        Fix::CreateMonitor,
        WORDS_TELEMETRY_NOT_WATCHED,
        Values::none(),
    )
    .build()]
}

fn moment_of(text: &str) -> Option<DateTime<Utc>> {
    parse_moment(text)
}

/// Whether a key nothing has arrived with is a finding (`isIngestionKeyNeverUsed`).
pub fn is_ingestion_key_never_used(
    key: &IngestionKeyFact,
    now: DateTime<Utc>,
    receives_no_telemetry: bool,
) -> bool {
    if key.is_disabled || key.last_used_at.is_some() {
        return false;
    }
    if key.expires_at.is_some_and(|at| at <= now) {
        return false;
    }
    let Some(created_at) = key.created_at else {
        return false;
    };
    if ms_since(now, created_at) <= INGESTION_KEY_UNUSED_AFTER_IN_DAYS * DAY_IN_MS {
        return false;
    }
    if moment_of(INGESTION_KEY_USE_RECORDED_SINCE).is_some_and(|since| created_at >= since) {
        return true;
    }
    receives_no_telemetry
        && moment_of(INGESTION_KEY_HTTP_USE_RECORDED_SINCE).is_some_and(|since| created_at >= since)
}

/// An ingestion key nothing has arrived with since it was created (`getIngestionKeyFindings`).
pub fn ingestion_key_findings(facts: &Facts) -> Vec<Finding> {
    let receives_no_telemetry = facts.receives_telemetry == Some(false);
    facts
        .ingestion_keys
        .iter()
        .filter(|key| is_ingestion_key_never_used(key, facts.now, receives_no_telemetry))
        .map(|key| {
            NewFinding::new(
                Check::IngestionKeyNeverUsed,
                Level::Suggestion,
                Record::new(
                    RecordKind::TelemetryIngestionKey,
                    key.id.clone(),
                    key.name.clone(),
                ),
                Fix::TelemetryIngestionKey,
                WORDS_INGESTION_KEY_NEVER_USED,
                Values::one("key", key.name.clone()),
            )
            .fix_record(key.id.clone())
            .build()
        })
        .collect()
}

/// `VersionUtil.canonicalize` of an optional value.
fn canonical_version(value: Option<&str>) -> Option<String> {
    value.and_then(ou_workers::update_check::version::canonicalize)
}

/// `VersionUtil.compareReleases`: the two versions' releases compared, ignoring pre-releases.
fn compare_releases(a: &str, b: &str) -> Option<Ordering> {
    let a = ou_workers::update_check::version::parse(a)?;
    let b = ou_workers::update_check::version::parse(b)?;
    Some((a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch)))
}

/// What the agent's version says against the latest (`AgentVersionUtil.getStatus`): whether
/// it is outdated.
pub fn is_agent_outdated(agent_version: &str, latest_version: &str, placeholders: &[&str]) -> bool {
    use ou_workers::update_check::version::{canonicalize, compare, parse};
    if parse(agent_version).is_none() {
        return false;
    }
    if let Some(canonical) = canonicalize(agent_version) {
        if placeholders
            .iter()
            .any(|placeholder| canonicalize(placeholder).as_deref() == Some(canonical.as_str()))
        {
            return false;
        }
    }
    match parse(latest_version) {
        Some(latest) if latest.prerelease.is_none() => {}
        _ => return false,
    }
    compare(agent_version, latest_version) == Some(Ordering::Less)
}

/// The first release whose probes say their release (`FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE`,
/// which is `FIRST_PROBE_VERSION_WITH_TOTP_CODES`).
pub const FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE: &str = "17.1.0";

/// The release the server says it runs, when a probe of it may be compared with it:
/// `ProbeReportedVersionUtil.getReleaseStatus`'s server release for a custom probe that reports
/// `reported_version`, when that probe is outdated.
pub fn outdated_probe_server_release(
    reported_version: &str,
    last_alive: Option<DateTime<Utc>>,
    server_version: &str,
) -> Option<String> {
    let server = ou_workers::update_check::version::parse(server_version)?;
    if server.prerelease.is_some() {
        return None;
    }
    let server_release = format!("{}.{}.{}", server.major, server.minor, server.patch);
    // ProbeImage.isRelease: the development version is no release.
    if server_release == "1.0.0" {
        return None;
    }
    let reported = reported_version.trim();
    let comparison = if !reported.is_empty() {
        compare_releases(reported, &server_release)?
    } else if last_alive.is_some()
        && compare_releases(FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE, &server_release)
            .is_some_and(|order| order != Ordering::Greater)
    {
        Ordering::Less
    } else {
        return None;
    };
    (comparison == Ordering::Less).then_some(server_release)
}

/// What reports into the project that is disconnected, outdated or failing
/// (`getFleetFindings`).
pub fn fleet_findings(facts: &Facts) -> Vec<Finding> {
    let Some(fleet) = &facts.fleet else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    let server_version = canonical_version(fleet.server_version.as_deref());
    let host_collector_latest = canonical_version(Some(
        fleet
            .host_collector_latest_version
            .as_deref()
            .unwrap_or(HOST_COLLECTOR_PINNED_VERSION),
    ));

    for probe in &fleet.probes {
        if probe.id.is_empty() {
            continue;
        }
        let record = Record::new(RecordKind::Probe, probe.id.clone(), probe.name.clone());
        if probe.is_disconnected {
            findings.push(
                NewFinding::new(
                    Check::ProbeDisconnected,
                    Level::WorthFixing,
                    record.clone(),
                    Fix::ProbeOverview,
                    WORDS_PROBE_DISCONNECTED,
                    Values::one("probe", probe.name.clone()),
                )
                .fix_record(probe.id.clone())
                .build(),
            );
        }
        let (Some(server), Some(reported)) = (
            server_version.as_deref(),
            probe.reported_version.as_deref().filter(|v| !v.is_empty()),
        ) else {
            continue;
        };
        let probe_release = canonical_version(Some(reported));
        if let (Some(latest), Some(current)) = (
            outdated_probe_server_release(reported, probe.last_alive, server),
            probe_release,
        ) {
            findings.push(
                NewFinding::new(
                    Check::ProbeOutdated,
                    Level::Suggestion,
                    record,
                    Fix::ProbeOverview,
                    WORDS_PROBE_OUTDATED,
                    Values::one("probe", probe.name.clone())
                        .with("current", current)
                        .with("latest", latest),
                )
                .fix_record(probe.id.clone())
                .build(),
            );
        }
    }

    for runner in &fleet.runners {
        if runner.id.is_empty() {
            continue;
        }
        let record = Record::new(RecordKind::Runner, runner.id.clone(), runner.name.clone());
        if runner.is_disconnected {
            findings.push(
                NewFinding::new(
                    Check::RunnerDisconnected,
                    Level::WorthFixing,
                    record.clone(),
                    Fix::RunnerOverview,
                    WORDS_RUNNER_DISCONNECTED,
                    Values::one("runner", runner.name.clone()),
                )
                .fix_record(runner.id.clone())
                .build(),
            );
        }
        let (Some(server), Some(agent)) = (
            server_version.as_deref(),
            runner.agent_version.as_deref().filter(|v| !v.is_empty()),
        ) else {
            continue;
        };
        if is_agent_outdated(agent, server, ONEUPTIME_FLEET_PLACEHOLDER_VERSIONS) {
            findings.push(
                NewFinding::new(
                    Check::RunnerOutdated,
                    Level::Suggestion,
                    record,
                    Fix::Fleet,
                    WORDS_RUNNER_OUTDATED,
                    Values::one("runner", runner.name.clone())
                        .with(
                            "current",
                            canonical_version(Some(agent)).unwrap_or_else(|| agent.to_string()),
                        )
                        .with("latest", server.to_string()),
                )
                .build(),
            );
        }
    }

    for resource in &fleet.resources {
        if resource.id.is_empty() {
            continue;
        }
        let record = Record::new(resource.kind, resource.id.clone(), resource.name.clone());
        if resource.is_disconnected {
            let disconnected = match resource.kind {
                RecordKind::Host => Some((
                    Check::HostDisconnected,
                    Fix::HostOverview,
                    WORDS_HOST_DISCONNECTED,
                    "host",
                )),
                RecordKind::KubernetesCluster => Some((
                    Check::KubernetesClusterDisconnected,
                    Fix::KubernetesClusterOverview,
                    WORDS_KUBERNETES_CLUSTER_DISCONNECTED,
                    "cluster",
                )),
                RecordKind::DockerHost => Some((
                    Check::DockerHostDisconnected,
                    Fix::DockerHostOverview,
                    WORDS_DOCKER_HOST_DISCONNECTED,
                    "host",
                )),
                _ => None,
            };
            if let Some((check, fix, words, key)) = disconnected {
                findings.push(
                    NewFinding::new(
                        check,
                        Level::WorthFixing,
                        record.clone(),
                        fix,
                        words,
                        Values::one(key, resource.name.clone()),
                    )
                    .fix_record(resource.id.clone())
                    .build(),
                );
            }
        }
        let latest = if resource.kind == RecordKind::Host {
            host_collector_latest.as_deref()
        } else {
            server_version.as_deref()
        };
        let placeholders: &[&str] = if resource.kind == RecordKind::KubernetesCluster {
            ONEUPTIME_FLEET_PLACEHOLDER_VERSIONS
        } else {
            &[]
        };
        let (Some(latest), Some(agent)) = (
            latest,
            resource.agent_version.as_deref().filter(|v| !v.is_empty()),
        ) else {
            continue;
        };
        if is_agent_outdated(agent, latest, placeholders) {
            findings.push(
                NewFinding::new(
                    Check::AgentOutdated,
                    Level::Suggestion,
                    record,
                    Fix::Fleet,
                    WORDS_AGENT_OUTDATED,
                    Values::one("resource", resource.name.clone())
                        .with(
                            "current",
                            canonical_version(Some(agent)).unwrap_or_else(|| agent.to_string()),
                        )
                        .with("latest", latest.to_string()),
                )
                .build(),
            );
        }
    }

    for connection in &fleet.connections {
        if connection.id.is_empty()
            || !connection.is_enabled
            || connection.last_error.as_deref().is_none_or(str::is_empty)
        {
            continue;
        }
        let failed = match connection.kind {
            RecordKind::CloudConnection => Some((
                Check::CloudConnectionFailed,
                Fix::CloudConnect,
                WORDS_CLOUD_CONNECTION_FAILED,
            )),
            RecordKind::SecurityEventConnection => Some((
                Check::SecurityEventConnectionFailed,
                Fix::SecurityEventConnections,
                WORDS_SECURITY_EVENT_CONNECTION_FAILED,
            )),
            RecordKind::DataBiConnection => Some((
                Check::DataConnectionFailed,
                Fix::DataBiConnections,
                WORDS_DATA_CONNECTION_FAILED,
            )),
            _ => None,
        };
        if let Some((check, fix, words)) = failed {
            findings.push(
                NewFinding::new(
                    check,
                    Level::WorthFixing,
                    Record::new(
                        connection.kind,
                        connection.id.clone(),
                        connection.name.clone(),
                    ),
                    fix,
                    words,
                    Values::one("connection", connection.name.clone()),
                )
                .build(),
            );
        }
    }
    findings
}

fn is_same_resource_value(step: &str, resource: Option<&str>) -> bool {
    let step = step.trim().to_lowercase();
    !step.is_empty() && step == resource.unwrap_or_default().trim().to_lowercase()
}

/// Whether a monitor's step covers a collector's record (`doesSetupHealthWatchCover`).
pub fn does_watch_cover(watch: &MonitorWatch, resource: &CollectorResourceFact) -> bool {
    if watch.kind != resource.kind {
        return false;
    }
    if watch.resource_id.is_empty() && watch.identifier.trim().is_empty() {
        return true;
    }
    if !watch.resource_id.is_empty() && watch.resource_id == resource.id {
        return true;
    }
    is_same_resource_value(&watch.identifier, resource.identifier.as_deref())
}

/// A host, cluster or Docker host that reports but that no monitor that is on watches
/// (`getResourceNotWatchedFindings`).
pub fn resource_not_watched_findings(facts: &Facts) -> Vec<Finding> {
    let Some(fleet) = &facts.fleet else {
        return Vec::new();
    };
    if fleet.resources.is_empty() {
        return Vec::new();
    }
    let watches: Vec<&MonitorWatch> = facts
        .monitors
        .iter()
        .filter(|monitor| !monitor.is_turned_off)
        .flat_map(|monitor| monitor.watches.iter())
        .collect();
    let mut findings = Vec::new();
    for resource in &fleet.resources {
        if resource.id.is_empty() || resource.is_disconnected {
            continue;
        }
        if watches
            .iter()
            .any(|watch| does_watch_cover(watch, resource))
        {
            continue;
        }
        let (check, fix, words, key) = match resource.kind {
            RecordKind::Host => (
                Check::HostNotWatched,
                Fix::HostRecommendations,
                WORDS_HOST_NOT_WATCHED,
                "host",
            ),
            RecordKind::KubernetesCluster => (
                Check::KubernetesClusterNotWatched,
                Fix::KubernetesClusterRecommendations,
                WORDS_KUBERNETES_CLUSTER_NOT_WATCHED,
                "cluster",
            ),
            RecordKind::DockerHost => (
                Check::DockerHostNotWatched,
                Fix::DockerHostRecommendations,
                WORDS_DOCKER_HOST_NOT_WATCHED,
                "host",
            ),
            _ => continue,
        };
        let name = if resource.name.is_empty() {
            resource.identifier.clone().unwrap_or_default()
        } else {
            resource.name.clone()
        };
        findings.push(
            NewFinding::new(
                check,
                Level::Suggestion,
                Record::new(resource.kind, resource.id.clone(), name.clone()),
                fix,
                words,
                Values::one(key, name),
            )
            .fix_record(resource.id.clone())
            .build(),
        );
    }
    findings
}

// ============================================================================
// Monitors' chains (`getChainFindings`, `getOwnerNotEmailedFindings`)
// ============================================================================

fn chain_monitor_record(chain: &WhoIsToldResult) -> Record {
    Record::new(
        RecordKind::Monitor,
        chain.monitor_id.clone(),
        chain.monitor_name.clone(),
    )
}

/// A policy's name, as the facts read it (`policyName`).
fn policy_name_of(facts: &Facts, policy_id: &str) -> String {
    facts
        .policies
        .iter()
        .find(|policy| policy.id == policy_id)
        .map(|policy| policy.name.clone())
        .unwrap_or_default()
}

/// Why a person a page can't reach can't be paged, as Readiness says it
/// (`PERSON_PROBLEM_REASONS`); none for one reached only by channels that are off, which is the
/// switch's finding.
fn person_problem_reason(problem: Option<PersonProblem>) -> Option<ResponderReason> {
    match problem {
        None | Some(PersonProblem::NoVerifiedMethod) => Some(ResponderReason::NoVerifiedMethod),
        Some(PersonProblem::NoRuleNoFallback) => Some(ResponderReason::NoRuleNoFallback),
        Some(PersonProblem::OptedOut) => Some(ResponderReason::OptedOut),
        Some(PersonProblem::PagesNotDelivered) => Some(ResponderReason::PagesNotDelivered),
        Some(PersonProblem::ChannelsOff) => None,
    }
}

/// One break of a monitor's chain as a finding (`getBreakFinding`): one about the monitor is the
/// monitor's; about a policy or a person, that record's, with the monitor as what it concerns;
/// about the project's channels or the server, the project's. None for one that names no
/// record to be about.
fn break_finding(facts: &Facts, brk: &Break, monitor: &Record) -> Option<Finding> {
    let values = || Values::one("monitor", monitor.name.clone());
    let policy_record = |policy_id: &str| {
        let name = brk
            .policy_name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| policy_name_of(facts, policy_id));
        Record::new(RecordKind::OnCallDutyPolicy, policy_id, name)
    };
    let policy_id = || brk.policy_id.as_deref().filter(|id| !id.is_empty());
    Some(match brk.kind {
        BreakKind::NothingHappens => NewFinding::new(
            Check::MonitorTellsNobody,
            Level::WorthFixing,
            monitor.clone(),
            Fix::MonitorCriteria,
            WORDS_MONITOR_TELLS_NOBODY,
            values(),
        )
        .fix_record(monitor.id.clone())
        .build(),
        BreakKind::NobodyPaged => {
            let kind = if brk.record_kind == Some(WhoIsToldRecordKind::Alert) {
                EventKind::Alert
            } else {
                EventKind::Incident
            };
            // In a project with no on-call policy yet, email to the owners may be just what
            // they want: a suggestion, whose fix makes the first policy (#7369).
            let has_policies = !facts.policies.is_empty();
            let fix = match (has_policies, kind) {
                (false, _) => Fix::OnCallGuidedSetup,
                (true, EventKind::Alert) => Fix::AlertOnCallRules,
                (true, EventKind::Incident) => Fix::IncidentOnCallRules,
            };
            let words = match kind {
                EventKind::Incident => WORDS_MONITOR_PAGES_NOBODY_INCIDENT,
                EventKind::Alert => WORDS_MONITOR_PAGES_NOBODY_ALERT,
            };
            let level = if has_policies {
                Level::WorthFixing
            } else {
                Level::Suggestion
            };
            NewFinding::new(
                Check::MonitorPagesNobody,
                level,
                monitor.clone(),
                fix,
                words,
                values(),
            )
            .subject(kind.as_str())
            .build()
        }
        BreakKind::OnlyIncidentsHaveRules => NewFinding::new(
            Check::MonitorAlertsPageNobody,
            Level::PagesWillNotArrive,
            monitor.clone(),
            Fix::AlertOnCallRules,
            WORDS_MONITOR_ALERTS_PAGE_NOBODY,
            values(),
        )
        .build(),
        BreakKind::PolicyHasNoLevels | BreakKind::PolicyReachesNobody => {
            let policy = policy_record(policy_id()?);
            let (check, words) = if brk.kind == BreakKind::PolicyHasNoLevels {
                (
                    Check::PolicyHasNoEscalationRules,
                    WORDS_POLICY_HAS_NO_ESCALATION_RULES,
                )
            } else {
                (Check::PolicyReachesNobody, WORDS_POLICY_REACHES_NOBODY)
            };
            let (id, name) = (policy.id.clone(), policy.name.clone());
            NewFinding::new(
                check,
                Level::PagesWillNotArrive,
                policy,
                Fix::OnCallPolicy,
                words,
                Values::one("policy", name),
            )
            .related(vec![monitor.clone()])
            .fix_record(id)
            .build()
        }
        BreakKind::PolicyLaterLevelReachesNobody => {
            let policy = policy_record(policy_id()?);
            let level = brk
                .level_order
                .filter(|order| *order != 0)
                .unwrap_or(2)
                .to_string();
            let (id, name) = (policy.id.clone(), policy.name.clone());
            NewFinding::new(
                Check::PolicyLaterLevelReachesNobody,
                Level::WorthFixing,
                policy,
                Fix::OnCallPolicy,
                WORDS_POLICY_LATER_LEVEL_REACHES_NOBODY,
                Values::one("policy", name).with("level", level.clone()),
            )
            .subject(level)
            .related(vec![monitor.clone()])
            .fix_record(id)
            .build()
        }
        BreakKind::PolicyBrokenRepeatLoop => {
            let policy = policy_record(policy_id()?);
            let (id, name) = (policy.id.clone(), policy.name.clone());
            NewFinding::new(
                Check::PolicyBrokenRepeatLoop,
                Level::WorthFixing,
                policy,
                Fix::OnCallPolicy,
                WORDS_POLICY_BROKEN_REPEAT_LOOP,
                Values::one("policy", name),
            )
            .related(vec![monitor.clone()])
            .fix_record(id)
            .build()
        }
        BreakKind::PersonUnreachable => {
            let reason = person_problem_reason(brk.problem)?;
            let user_id = brk.user_id.as_deref().filter(|id| !id.is_empty())?;
            let mut finding = responder_finding(
                user_id,
                brk.user_name.as_deref().unwrap_or_default(),
                reason,
            );
            finding.related = policy_id()
                .map(|policy_id| vec![policy_record(policy_id)])
                .unwrap_or_default();
            finding
        }
        BreakKind::ChannelOff => {
            let channel = match brk.channel {
                Some(BreakChannel::Page(channel)) => channel,
                _ => Channel::Sms,
            };
            NewFinding::new(
                Check::ChannelOff,
                Level::PagesWillNotArrive,
                project_record(facts),
                Fix::ProjectNotificationSettings,
                WORDS_CHANNEL_OFF,
                // It starts the sentence: "Phone call is off ...".
                Values::one("channel", capitalize_first(channel.name())),
            )
            .subject(channel.as_str())
            .related(vec![monitor.clone()])
            .build()
        }
        BreakKind::NoBalance => NewFinding::new(
            Check::NoBalance,
            Level::PagesWillNotArrive,
            project_record(facts),
            Fix::ProjectBilling,
            WORDS_NO_BALANCE,
            Values::none(),
        )
        .related(vec![monitor.clone()])
        .build(),
        BreakKind::ServerCannotSend => {
            let channel = match brk.channel {
                Some(BreakChannel::Server(WhoIsToldServerChannel::Sms)) => ServerChannel::Sms,
                Some(BreakChannel::Server(WhoIsToldServerChannel::Call)) => ServerChannel::Call,
                _ => ServerChannel::Email,
            };
            server_finding(facts, channel, vec![monitor.clone()])
        }
    })
}

/// One monitor's breaks as findings (`getChainFindings`).
pub fn chain_findings(facts: &Facts, chain: &WhoIsToldResult) -> Vec<Finding> {
    let monitor = chain_monitor_record(chain);
    chain
        .breaks
        .iter()
        .filter_map(|brk| break_finding(facts, brk, &monitor))
        .collect()
}

/// Every chain's breaks as findings.
fn chains_findings(facts: &Facts) -> Vec<Finding> {
    facts
        .chains
        .iter()
        .flat_map(|chain| chain_findings(facts, chain))
        .collect()
}

/// Each incident and alert a chain opens that its reader may see, and the incident an alert
/// incident rule declares from it (`getVisibleEvents`): one hidden from them is left out, with
/// what it declares.
fn visible_events(chain: &WhoIsToldResult) -> Vec<&WhoIsToldEvent> {
    let mut events = Vec::new();
    for item in &chain.criteria {
        for event in item.events.iter().filter(|event| !event.is_hidden) {
            events.push(event);
            if let Some(declares) = event.declares.as_ref() {
                if !declares.incident.is_hidden {
                    events.push(declares.incident.as_ref());
                }
            }
        }
    }
    events
}

/// What names an owner no email reaches, and why (`getOwnerSubject`).
fn owner_subject(owner: &OwnerNotReached) -> OwnerSubject {
    if owner.problem == OwnerProblem::TeamHasNobodyInProject {
        return OwnerSubject::TeamHasNobody;
    }
    let is_person = owner.problem == OwnerProblem::NotInProject;
    match (owner.added_by, is_person) {
        (OwnerAddedBy::NetworkDevice, true) => OwnerSubject::NetworkDeviceNotInProject,
        (OwnerAddedBy::NetworkDevice, false) => OwnerSubject::NetworkDeviceTeamOfAnotherProject,
        (OwnerAddedBy::OwnerRule, true) => OwnerSubject::OwnerRuleNotInProject,
        (OwnerAddedBy::OwnerRule, false) => OwnerSubject::OwnerRuleTeamOfAnotherProject,
        (OwnerAddedBy::Criteria, true) => OwnerSubject::CriteriaNotInProject,
        (OwnerAddedBy::Criteria, false) => OwnerSubject::CriteriaTeamOfAnotherProject,
    }
}

/// One owner no Created email reaches, as a finding about the record that puts it right, as the
/// card links it (`getOwnerNotEmailedFinding`): a team with nobody in it who is a member, the
/// team; one named in a monitor's criteria or owning the network device it watches, that
/// monitor; one an owner rule adds, the rule. None for an owner the card links no page for: a
/// device's owner with no device, an owner rule's with no rule.
fn owner_not_emailed_finding(
    chain: &WhoIsToldResult,
    event: &WhoIsToldEvent,
    owner: &OwnerNotReached,
) -> Option<Finding> {
    let monitor = chain_monitor_record(chain);
    let subject = owner_subject(owner);
    let words = words_owner_not_emailed(subject);
    let finding = |record: Record, fix: Fix, values: Values| {
        NewFinding::new(
            Check::OwnerNotEmailed,
            Level::WorthFixing,
            record,
            fix,
            words,
            values,
        )
        .subject(subject.as_str())
    };
    if subject == OwnerSubject::TeamHasNobody {
        let record = Record::new(RecordKind::Team, owner.id.clone(), owner.name.clone());
        return Some(
            finding(
                record,
                Fix::TeamMembers,
                Values::one("team", owner.name.clone()),
            )
            .related(vec![monitor])
            .fix_record(owner.id.clone())
            .build(),
        );
    }
    match owner.added_by {
        OwnerAddedBy::OwnerRule => {
            let rule = owner.rule.as_ref().filter(|rule| !rule.id.is_empty())?;
            let (kind, fix) = if event.kind == WhoIsToldRecordKind::Alert {
                (RecordKind::AlertOwnerRule, Fix::AlertOwnerRules)
            } else {
                (RecordKind::IncidentOwnerRule, Fix::IncidentOwnerRules)
            };
            let record = Record::new(kind, rule.id.clone(), rule.name.clone());
            Some(
                finding(record, fix, Values::one("rule", rule.name.clone()))
                    .related(vec![monitor])
                    .build(),
            )
        }
        OwnerAddedBy::NetworkDevice => {
            let device = owner
                .network_device_id
                .clone()
                .filter(|id| !id.is_empty())?;
            let name = chain.monitor_name.clone();
            Some(
                finding(
                    monitor,
                    Fix::NetworkDeviceOwners,
                    Values::one("monitor", name),
                )
                .fix_record(device)
                .build(),
            )
        }
        OwnerAddedBy::Criteria => {
            let (id, name) = (monitor.id.clone(), chain.monitor_name.clone());
            Some(
                finding(monitor, Fix::MonitorCriteria, Values::one("monitor", name))
                    .fix_record(id)
                    .build(),
            )
        }
    }
}

/// The owners no Created email reaches (`getOwnerNotEmailedFindings`): every owner the chains'
/// incidents and alerts name that their Created email can't reach, each as a finding about what
/// puts it right - worth fixing, as the email still goes out to the owners it reaches or to the
/// Project Owners. A record hidden from the reader names nobody here, as on the card.
pub fn owner_not_emailed_findings(facts: &Facts) -> Vec<Finding> {
    let mut findings = Vec::new();
    for chain in &facts.chains {
        for event in visible_events(chain) {
            for owner in &event.owners_not_reached {
                findings.extend(owner_not_emailed_finding(chain, event, owner));
            }
        }
    }
    findings
}

/// The policies a monitor's criteria names for what it opens (`getPolicyIdsNamedByCriteria`).
pub fn policy_ids_named_by_criteria(chains: &[WhoIsToldResult]) -> HashSet<String> {
    chains
        .iter()
        .flat_map(|chain| chain.criteria.iter())
        .flat_map(|item| item.events.iter())
        .flat_map(|event| event.policies.iter())
        .filter(|policy| policy.is_named_by_criteria)
        .map(|policy| policy.id.clone())
        .collect()
}

/// Whether some page of some monitor goes out by a channel paid from the balance
/// (`usesPaidMessages`): SMS or calls not sent through the project's own Twilio, WhatsApp,
/// Telegram - by what a criteria opens and the episode it opens.
pub fn uses_paid_messages(facts: &Facts) -> bool {
    let channels = facts.channels.as_ref();
    let own_sms = channels.is_some_and(|channels| channels.has_own_twilio_for_sms);
    let own_calls = channels.is_some_and(|channels| channels.has_own_twilio_for_calls);
    facts
        .chains
        .iter()
        .flat_map(|chain| chain.criteria.iter())
        .flat_map(|item| item.events.iter())
        .flat_map(|event| event.paged_policies())
        .flat_map(|policy| policy.people.iter())
        .flat_map(|person| person.channels.iter())
        .any(|channel| match channel {
            Channel::Sms => !own_sms,
            Channel::Call => !own_calls,
            Channel::WhatsApp | Channel::Telegram => true,
            _ => false,
        })
}

/// The facts as one reader's cards tell them (`getSetupHealthFactsForReader`, #9370): a chain
/// with a private record that is not theirs to see has its breaks worked out again without it,
/// as the card works them out, and the record is marked hidden, so none of its owners is listed
/// for them. The chains are kept whole, so a policy a hidden record's criteria names is still
/// run by something. None when nothing is hidden from them: the project's own facts are theirs.
pub fn facts_for_reader(
    facts: &Facts,
    is_hidden: &dyn Fn(&WhoIsToldEvent) -> bool,
) -> Option<Facts> {
    if !facts
        .chains
        .iter()
        .any(|chain| has_hidden_event(chain, is_hidden))
    {
        return None;
    }
    let mark = |event: &WhoIsToldEvent| {
        let mut shown = event.clone();
        if is_hidden(event) {
            shown.is_hidden = true;
        }
        if let Some(declares) = shown.declares.as_mut() {
            if is_hidden(&declares.incident) {
                declares.incident.is_hidden = true;
            }
        }
        shown
    };
    let mut told = facts.clone();
    for chain in &mut told.chains {
        if !has_hidden_event(chain, is_hidden) {
            continue;
        }
        chain.breaks = breaks_for_reader(chain, is_hidden);
        for item in &mut chain.criteria {
            item.events = item.events.iter().map(mark).collect();
        }
    }
    Some(told)
}

/// Whether some chain would open a private incident or alert (`hasSetupHealthPrivateEvent`).
pub fn has_private_event(facts: &Facts) -> bool {
    facts
        .chains
        .iter()
        .any(|chain| has_hidden_event(chain, &|event| event.is_private))
}

// ============================================================================
// Findings of the facts (`getSetupHealthFindings`)
// ============================================================================

/// Every rule's findings, in the order Node's `SETUP_HEALTH_RULES` runs them.
fn rule_findings(facts: &Facts) -> Vec<Finding> {
    let rules: [fn(&Facts) -> Vec<Finding>; 23] = [
        chains_findings,
        responder_findings,
        responder_phone_findings,
        server_findings,
        project_sender_findings,
        owner_not_emailed_findings,
        policy_not_run_findings,
        schedule_findings,
        low_balance_findings,
        monitor_not_checked_findings,
        monitor_off_for_long_findings,
        status_page_findings,
        |facts| domain_not_verified_findings(facts, &facts.status_page_domains),
        |facts| domain_certificate_findings(facts, &facts.status_page_domains),
        status_page_domain_certificate_ending_findings,
        |facts| domain_not_verified_findings(facts, &facts.dashboard_domains),
        |facts| domain_certificate_findings(facts, &facts.dashboard_domains),
        |facts| domain_not_verified_findings(facts, &facts.form_domains),
        |facts| domain_certificate_findings(facts, &facts.form_domains),
        owner_findings,
        |facts| {
            let mut found = workspace_findings(facts);
            found.extend(workspace_broken_findings(facts));
            found
        },
        |facts| {
            let mut found = telemetry_findings(facts);
            found.extend(ingestion_key_findings(facts));
            found
        },
        |facts| {
            let mut found = fleet_findings(facts);
            found.extend(resource_not_watched_findings(facts));
            found
        },
    ];
    rules.iter().flat_map(|rule| rule(facts)).collect()
}

fn reason_rank(finding: &Finding) -> usize {
    ResponderReason::parse(&finding.reason)
        .and_then(|reason| {
            ResponderReason::ALL
                .iter()
                .position(|known| *known == reason)
        })
        .unwrap_or(ResponderReason::ALL.len())
}

fn level_rank(level: Level) -> usize {
    Level::ALL
        .iter()
        .position(|known| *known == level)
        .unwrap_or(Level::ALL.len())
}

fn check_rank(check: Check) -> isize {
    CHECK_ORDER
        .iter()
        .position(|known| *known == check)
        .map_or(-1, |at| at as isize)
}

/// The order findings are shown in (`compareSetupHealthFindings`).
pub fn compare_findings(a: &Finding, b: &Finding) -> Ordering {
    level_rank(a.level)
        .cmp(&level_rank(b.level))
        .then_with(|| check_rank(a.check).cmp(&check_rank(b.check)))
        .then_with(|| locale_compare(&a.subject, &b.subject))
        .then_with(|| locale_compare(&a.record.name, &b.record.name))
        .then_with(|| locale_compare(&a.key, &b.key))
}

fn add_related(into: &mut Vec<Record>, records: &[Record]) {
    for record in records {
        if !into
            .iter()
            .any(|known| known.kind == record.kind && known.id == record.id)
        {
            into.push(record.clone());
        }
    }
}

/// Every finding of the facts, each once by key, worst first (`getSetupHealthFindings`): one
/// found again keeps the worse reason and every record it concerns.
pub fn get_setup_health_findings(facts: &Facts) -> Vec<Finding> {
    let mut order: Vec<String> = Vec::new();
    let mut by_key: std::collections::HashMap<String, Finding> = std::collections::HashMap::new();
    for finding in rule_findings(facts) {
        match by_key.remove(&finding.key) {
            None => {
                order.push(finding.key.clone());
                by_key.insert(finding.key.clone(), finding);
            }
            Some(known) => {
                let mut kept = if reason_rank(&finding) < reason_rank(&known) {
                    Finding {
                        related: known.related.clone(),
                        ..finding.clone()
                    }
                } else {
                    known
                };
                add_related(&mut kept.related, &finding.related);
                by_key.insert(finding.key.clone(), kept);
            }
        }
    }
    let mut findings: Vec<Finding> = order
        .into_iter()
        .filter_map(|key| by_key.remove(&key))
        .collect();
    findings.sort_by(compare_findings);
    findings
}

// ============================================================================
// Dismissals
// ============================================================================

/// What a dismissal names a finding by: its check, and its subject when it has one
/// (`getSetupHealthDismissalId`).
pub fn dismissal_id(finding: &Finding) -> String {
    if finding.subject.is_empty() {
        finding.check.as_str().to_string()
    } else {
        format!("{}:{}", finding.check.as_str(), finding.subject)
    }
}

/// A finding somebody dismissed (`SetupHealthDismissal`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dismissal {
    /// The dismissal's id.
    pub id: String,
    /// What it names the finding by.
    pub recommendation_id: String,
    /// The finding's record's kind.
    pub resource_type: String,
    /// The finding's record's id.
    pub resource_id: String,
    /// Why.
    pub reason: String,
    /// Who dismissed it.
    pub dismissed_by_name: String,
    /// When.
    pub dismissed_at: Option<String>,
}

/// A dismissed finding, with its dismissal (`DismissedSetupHealthFinding`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DismissedFinding {
    /// The finding.
    pub finding: Finding,
    /// Its dismissal.
    pub dismissal: Dismissal,
}

/// The dismissal of `finding`, if any (`findSetupHealthDismissal`).
pub fn find_dismissal<'a>(finding: &Finding, dismissals: &'a [Dismissal]) -> Option<&'a Dismissal> {
    let id = dismissal_id(finding);
    dismissals.iter().find(|dismissal| {
        dismissal.recommendation_id == id
            && dismissal.resource_type == finding.record.kind.as_str()
            && dismissal.resource_id == finding.record.id
    })
}

/// The findings nobody dismissed, and those somebody did (`applySetupHealthDismissals`).
pub fn apply_dismissals(
    findings: Vec<Finding>,
    dismissals: &[Dismissal],
) -> (Vec<Finding>, Vec<DismissedFinding>) {
    let mut open = Vec::new();
    let mut dismissed = Vec::new();
    for finding in findings {
        match find_dismissal(&finding, dismissals) {
            Some(dismissal) => dismissed.push(DismissedFinding {
                dismissal: dismissal.clone(),
                finding,
            }),
            None => open.push(finding),
        }
    }
    (open, dismissed)
}

/// How many findings of each level (`SetupHealthCounts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    /// Pages will not arrive.
    pub pages_will_not_arrive: usize,
    /// Worth fixing.
    pub worth_fixing: usize,
    /// Suggestions.
    pub suggestion: usize,
    /// The first two together.
    #[serde(rename = "needsALook")]
    pub needs_a_look: usize,
}

/// How many findings of each level (`getSetupHealthCounts`).
pub fn counts(findings: &[Finding]) -> Counts {
    let count = |level: Level| findings.iter().filter(|f| f.level == level).count();
    let pages_will_not_arrive = count(Level::PagesWillNotArrive);
    let worth_fixing = count(Level::WorthFixing);
    Counts {
        pages_will_not_arrive,
        worth_fixing,
        suggestion: count(Level::Suggestion),
        needs_a_look: pages_will_not_arrive + worth_fixing,
    }
}

/// What the Setup health page is handed (`SetupHealthAnswer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    /// The open findings.
    pub findings: Vec<Finding>,
    /// The dismissed ones.
    pub dismissed: Vec<DismissedFinding>,
    /// How many open findings of each level.
    pub counts: Counts,
    /// How many monitors' chains were worked out.
    pub monitor_count: usize,
    /// When the facts were read.
    pub checked_at: String,
}

/// What Home is handed (`SetupHealthSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// How many open findings of each level.
    pub counts: Counts,
    /// When the facts were read.
    pub checked_at: String,
}

/// What a record's page is handed (`SetupHealthRecordAnswer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordAnswer {
    /// Its open findings.
    pub findings: Vec<Finding>,
    /// When the facts were read.
    pub checked_at: String,
}

// ============================================================================
// What a caller may read (`SetupHealthReadable`)
// ============================================================================

/// The records of each kind the caller may read (`SetupHealthReadable`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Readable {
    /// Readable records, by kind.
    pub ids: std::collections::HashMap<RecordKind, HashSet<String>>,
    /// Whether the caller may read who is on call.
    pub can_read_responders: bool,
    /// The records whose provider's words the caller may read.
    pub detail_ids: HashSet<String>,
}

impl Readable {
    fn has(&self, kind: RecordKind, id: &str) -> bool {
        self.ids.get(&kind).is_some_and(|ids| ids.contains(id))
    }
}

/// The record kinds whose rows are read for the caller (`readReadable`'s `readIds`).
pub const READ_KINDS: &[RecordKind] = &[
    RecordKind::Monitor,
    RecordKind::OnCallDutyPolicy,
    RecordKind::OnCallDutyPolicySchedule,
    RecordKind::StatusPage,
    RecordKind::Dashboard,
    RecordKind::Form,
    RecordKind::TelemetryIngestionKey,
    RecordKind::Team,
    RecordKind::IncidentOwnerRule,
    RecordKind::AlertOwnerRule,
    RecordKind::ProjectCallSMSConfig,
    RecordKind::ProjectSmtpConfig,
    RecordKind::WorkspaceProjectAuthToken,
    RecordKind::WorkspaceNotificationRule,
    RecordKind::Probe,
    RecordKind::Runner,
    RecordKind::Host,
    RecordKind::KubernetesCluster,
    RecordKind::DockerHost,
    RecordKind::CloudConnection,
    RecordKind::SecurityEventConnection,
    RecordKind::DataBiConnection,
];

/// Whether the caller may read a record (`isRecordReadable`).
pub fn is_record_readable(record: &Record, readable: &Readable) -> bool {
    match record.kind {
        RecordKind::User => readable.can_read_responders,
        RecordKind::StatusPageDomain | RecordKind::DashboardDomain | RecordKind::FormDomain => {
            false
        }
        RecordKind::Project => true,
        kind => readable.has(kind, &record.id),
    }
}

/// Whether the caller may read a finding: a domain's through what it opens
/// (`isSetupHealthFindingReadable`).
pub fn is_finding_readable(finding: &Finding, readable: &Readable) -> bool {
    let through = match finding.record.kind {
        RecordKind::StatusPageDomain => Some(RecordKind::StatusPage),
        RecordKind::DashboardDomain => Some(RecordKind::Dashboard),
        RecordKind::FormDomain => Some(RecordKind::Form),
        _ => None,
    };
    match through {
        Some(kind) => finding
            .related
            .iter()
            .any(|record| record.kind == kind && readable.has(kind, &record.id)),
        None => is_record_readable(&finding.record, readable),
    }
}

/// The findings the caller may read, each without the records it concerns that they may not,
/// and without the provider's words unless they may read them (`redactSetupHealthFindings`).
pub fn redact_findings(findings: &[Finding], readable: &Readable) -> Vec<Finding> {
    findings
        .iter()
        .filter(|finding| is_finding_readable(finding, readable))
        .map(|finding| {
            let mut redacted = finding.clone();
            redacted
                .related
                .retain(|record| is_record_readable(record, readable));
            if redacted.details.is_some() && !readable.detail_ids.contains(&finding.record.id) {
                redacted.details = None;
            }
            redacted
        })
        .collect()
}

/// The ids of every record of `kind` the findings name (`getSetupHealthRecordIds`).
pub fn record_ids(findings: &[Finding], kind: RecordKind) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for finding in findings {
        for record in std::iter::once(&finding.record).chain(finding.related.iter()) {
            if record.kind == kind && !record.id.is_empty() && !ids.contains(&record.id) {
                ids.push(record.id.clone());
            }
        }
    }
    ids
}

// ============================================================================
// A record's findings
// ============================================================================

/// Whether a finding concerns a record: it is about it, or about a domain of it
/// (`doesSetupHealthFindingConcernRecord`).
pub fn does_finding_concern_record(finding: &Finding, kind: RecordKind, id: &str) -> bool {
    if finding.record.kind == kind && finding.record.id == id {
        return true;
    }
    let domain_kind = match kind {
        RecordKind::StatusPage => RecordKind::StatusPageDomain,
        RecordKind::Dashboard => RecordKind::DashboardDomain,
        RecordKind::Form => RecordKind::FormDomain,
        _ => return false,
    };
    finding.record.kind == domain_kind
        && finding
            .related
            .iter()
            .any(|related| related.kind == kind && related.id == id)
}

/// The findings that concern a record (`getSetupHealthFindingsForRecord`).
pub fn findings_for_record(findings: &[Finding], kind: RecordKind, id: &str) -> Vec<Finding> {
    findings
        .iter()
        .filter(|finding| does_finding_concern_record(finding, kind, id))
        .cloned()
        .collect()
}

/// `at` plus `days` whole days.
pub fn days_after(at: DateTime<Utc>, days: i64) -> DateTime<Utc> {
    at.checked_add_signed(Duration::days(days))
        .unwrap_or(DateTime::<Utc>::MAX_UTC)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::who_is_told::model::{
        BreakFix, Criteria, OwnerIds, OwnerKind, Person, Policy, Rule,
    };

    fn facts(chains: Vec<WhoIsToldResult>) -> Facts {
        Facts {
            project_id: "project".to_string(),
            now: DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap_or_default(),
            policies: vec![PolicyFact {
                id: "p".to_string(),
                name: "Primary".to_string(),
            }],
            policy_ids_run_by_rules: HashSet::new(),
            channels: chains.first().map(|chain| chain.channels.clone()),
            chains,
            responders: Vec::new(),
            schedules: Vec::new(),
            balance: None,
            server_can_send_email: None,
            project_senders: Vec::new(),
            monitors: Vec::new(),
            status_pages: Vec::new(),
            status_page_domains: Vec::new(),
            dashboard_domains: Vec::new(),
            form_domains: Vec::new(),
            owners: None,
            workspaces: Vec::new(),
            broken_workspace_rules: Vec::new(),
            receives_telemetry: None,
            ingestion_keys: Vec::new(),
            fleet: None,
        }
    }

    fn brk(kind: BreakKind) -> Break {
        Break {
            kind,
            message: String::new(),
            fix: BreakFix::MonitorCriteria,
            record_kind: None,
            policy_id: None,
            policy_name: None,
            level_order: None,
            user_id: None,
            user_name: None,
            problem: None,
            channel: None,
        }
    }

    fn chain(breaks: Vec<Break>, criteria: Vec<Criteria>) -> WhoIsToldResult {
        WhoIsToldResult {
            monitor_id: "m".to_string(),
            monitor_name: "Checkout".to_string(),
            criteria,
            breaks,
            ..WhoIsToldResult::default()
        }
    }

    fn checks(findings: &[Finding]) -> Vec<(Check, &str, &str, &str)> {
        findings
            .iter()
            .map(|finding| {
                (
                    finding.check,
                    finding.subject.as_str(),
                    finding.record.id.as_str(),
                    finding.sentence.as_str(),
                )
            })
            .collect()
    }

    #[test]
    fn a_chain_s_breaks_are_findings_about_what_puts_them_right() {
        let breaks = vec![
            brk(BreakKind::NothingHappens),
            Break {
                record_kind: Some(WhoIsToldRecordKind::Alert),
                ..brk(BreakKind::NobodyPaged)
            },
            Break {
                policy_id: Some("p".to_string()),
                ..brk(BreakKind::PolicyHasNoLevels)
            },
            Break {
                policy_id: Some("p".to_string()),
                level_order: Some(0),
                ..brk(BreakKind::PolicyLaterLevelReachesNobody)
            },
            // Reached only by channels that are off: the switch's finding.
            Break {
                user_id: Some("u".to_string()),
                problem: Some(PersonProblem::ChannelsOff),
                ..brk(BreakKind::PersonUnreachable)
            },
            Break {
                user_id: Some("u".to_string()),
                user_name: Some("Ana".to_string()),
                policy_id: Some("p".to_string()),
                ..brk(BreakKind::PersonUnreachable)
            },
            Break {
                channel: Some(BreakChannel::Page(Channel::Call)),
                ..brk(BreakKind::ChannelOff)
            },
            Break {
                channel: Some(BreakChannel::Server(WhoIsToldServerChannel::Sms)),
                ..brk(BreakKind::ServerCannotSend)
            },
        ];
        let facts = facts(vec![chain(breaks, Vec::new())]);
        let found = chain_findings(&facts, &facts.chains[0]);
        assert_eq!(
            checks(&found),
            vec![
                (
                    Check::MonitorTellsNobody,
                    "",
                    "m",
                    "Checkout tells nobody when it goes down: none of its criteria changes its status or opens an incident or an alert."
                ),
                (
                    Check::MonitorPagesNobody,
                    "alert",
                    "m",
                    fill_template(WORDS_MONITOR_PAGES_NOBODY_ALERT, &Values::one("monitor", "Checkout")).as_str()
                ),
                (
                    Check::PolicyHasNoEscalationRules,
                    "",
                    "p",
                    fill_template(WORDS_POLICY_HAS_NO_ESCALATION_RULES, &Values::one("policy", "Primary")).as_str()
                ),
                (
                    Check::PolicyLaterLevelReachesNobody,
                    "2",
                    "p",
                    "On-call policy Primary reaches nobody right now in escalation level 2: nobody is on call there."
                ),
                (
                    Check::ResponderCannotBePaged,
                    "",
                    "u",
                    fill_template(
                        words_responder_cannot_be_paged(ResponderReason::NoVerifiedMethod),
                        &Values::one("name", "Ana")
                    )
                    .as_str()
                ),
                (
                    Check::ChannelOff,
                    "Call",
                    "project",
                    fill_template(WORDS_CHANNEL_OFF, &Values::one("channel", "Phone call")).as_str()
                ),
                (
                    Check::ServerCannotSend,
                    "sms",
                    "project",
                    words_server_cannot_send(ServerChannel::Sms)
                ),
            ]
        );
        // With a policy, nobody paged is worth fixing by the alert rules; with none, the
        // guided setup makes the first.
        assert_eq!(found[1].level, Level::WorthFixing);
        assert_eq!(found[1].fix, Fix::AlertOnCallRules);
        let mut none = facts.clone();
        none.policies.clear();
        let without = chain_findings(&none, &none.chains[0]);
        assert_eq!(without[1].level, Level::Suggestion);
        assert_eq!(without[1].fix, Fix::OnCallGuidedSetup);
        // A policy's and a person's findings concern the monitor, or the policy.
        assert_eq!(found[2].related[0].id, "m");
        assert_eq!(found[4].related[0].id, "p");
        assert_eq!(found[4].related[0].name, "Primary");
    }

    fn owner(problem: OwnerProblem, added_by: OwnerAddedBy) -> OwnerNotReached {
        OwnerNotReached {
            kind: if problem == OwnerProblem::NotInProject {
                OwnerKind::User
            } else {
                OwnerKind::Team
            },
            id: "o".to_string(),
            name: String::new(),
            problem,
            added_by,
            rule: None,
            network_device_id: None,
        }
    }

    fn event(kind: WhoIsToldRecordKind, owners: Vec<OwnerNotReached>) -> WhoIsToldEvent {
        WhoIsToldEvent {
            owners_not_reached: owners,
            ..WhoIsToldEvent::new(kind)
        }
    }

    #[test]
    fn the_owners_no_created_email_reaches_are_findings_unless_hidden_from_the_reader() {
        let owners = vec![
            OwnerNotReached {
                name: "Ghost".to_string(),
                id: "ghost".to_string(),
                ..owner(OwnerProblem::TeamHasNobodyInProject, OwnerAddedBy::Criteria)
            },
            OwnerNotReached {
                rule: Some(Rule {
                    id: "r".to_string(),
                    name: "Payments owners".to_string(),
                }),
                ..owner(OwnerProblem::NotInProject, OwnerAddedBy::OwnerRule)
            },
            // A device's owner with no device: no page to link.
            owner(OwnerProblem::NotInProject, OwnerAddedBy::NetworkDevice),
            OwnerNotReached {
                network_device_id: Some("d".to_string()),
                ..owner(
                    OwnerProblem::TeamOfAnotherProject,
                    OwnerAddedBy::NetworkDevice,
                )
            },
            owner(OwnerProblem::TeamOfAnotherProject, OwnerAddedBy::Criteria),
        ];
        let mut private = event(WhoIsToldRecordKind::Alert, owners);
        private.is_private = true;
        private.owner_ids = OwnerIds {
            user_ids: vec!["ana".to_string()],
            team_ids: Vec::new(),
        };
        let facts = facts(vec![chain(
            Vec::new(),
            vec![Criteria {
                status_name: None,
                events: vec![private],
            }],
        )]);
        let found = owner_not_emailed_findings(&facts);
        assert_eq!(
            found
                .iter()
                .map(|finding| (
                    finding.subject.as_str(),
                    finding.record.kind,
                    finding.record.id.as_str(),
                    finding.fix,
                    finding.fix_record_id.as_str()
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    "team_has_nobody",
                    RecordKind::Team,
                    "ghost",
                    Fix::TeamMembers,
                    "ghost"
                ),
                (
                    "owner_rule_not_in_project",
                    RecordKind::AlertOwnerRule,
                    "r",
                    Fix::AlertOwnerRules,
                    ""
                ),
                (
                    "network_device_team_of_another_project",
                    RecordKind::Monitor,
                    "m",
                    Fix::NetworkDeviceOwners,
                    "d"
                ),
                (
                    "criteria_team_of_another_project",
                    RecordKind::Monitor,
                    "m",
                    Fix::MonitorCriteria,
                    "m"
                ),
            ]
        );
        assert_eq!(
            found[1].sentence,
            "Owner rule Payments owners adds someone who isn't a member of this project as an owner, so they aren't emailed."
        );
        // A reader who may not see the private alert is told nothing of its owners.
        assert!(has_private_event(&facts));
        let told =
            facts_for_reader(&facts, &|event| event.is_private).unwrap_or_else(|| facts.clone());
        assert!(told.chains[0].criteria[0].events[0].is_hidden);
        assert_eq!(owner_not_emailed_findings(&told), Vec::new());
        // Nothing hidden: the project's own facts.
        assert_eq!(facts_for_reader(&facts, &|_| false), None);
    }

    #[test]
    fn a_policy_named_by_a_criteria_is_run_and_texts_are_paid_unless_sent_by_the_project() {
        let person = |channel: Channel| Person {
            user_id: "u".to_string(),
            channels: vec![channel],
            is_reachable: true,
            ..Person::default()
        };
        let paged = |channel: Channel| {
            let mut event = WhoIsToldEvent::new(WhoIsToldRecordKind::Incident);
            event.policies = vec![Policy {
                id: "p".to_string(),
                is_named_by_criteria: true,
                people: vec![person(channel)],
                ..Policy::default()
            }];
            chain(
                Vec::new(),
                vec![Criteria {
                    status_name: Some("Offline".to_string()),
                    events: vec![event],
                }],
            )
        };
        let texted = facts(vec![paged(Channel::Sms)]);
        assert_eq!(
            policy_ids_named_by_criteria(&texted.chains),
            ["p".to_string()].into_iter().collect()
        );
        assert!(policy_not_run_findings(&texted).is_empty());
        assert!(uses_paid_messages(&texted));
        let mut own = texted.clone();
        if let Some(channels) = own.channels.as_mut() {
            channels.has_own_twilio_for_sms = true;
        }
        assert!(!uses_paid_messages(&own));
        assert!(uses_paid_messages(&facts(vec![paged(Channel::WhatsApp)])));
        assert!(!uses_paid_messages(&facts(vec![paged(Channel::Email)])));
    }
}
