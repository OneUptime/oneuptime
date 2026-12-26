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
    Readership, RecordKind as WhoIsToldRecordKind, ServerChannel as WhoIsToldServerChannel,
    WhoIsToldResult,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::ser::{SerializeMap, Serializer};
use serde::Serialize;
use std::borrow::Cow;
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
        /// A condition of a monitor names a query it does not have.
        MonitorConditionWithoutQuery => "monitor_condition_without_query",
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
        /// A SIEM does not get every security event.
        SecurityEventDestinationFailed => "security_event_destination_failed",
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
    Check::MonitorConditionWithoutQuery,
    Check::ProbeDisconnected,
    Check::RunnerDisconnected,
    Check::HostDisconnected,
    Check::KubernetesClusterDisconnected,
    Check::DockerHostDisconnected,
    Check::CloudConnectionFailed,
    Check::SecurityEventConnectionFailed,
    Check::SecurityEventDestinationFailed,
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
        /// An incident grouping rule.
        IncidentGroupingRule => "IncidentGroupingRule",
        /// An alert grouping rule.
        AlertGroupingRule => "AlertGroupingRule",
        /// An owner rule for incident episodes.
        IncidentEpisodeOwnerRule => "IncidentEpisodeOwnerRule",
        /// An owner rule for alert episodes.
        AlertEpisodeOwnerRule => "AlertEpisodeOwnerRule",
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
        /// A SIEM security events are sent to.
        SecurityEventDestination => "SecurityEventDestination",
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
        /// Incident grouping rules.
        IncidentGroupingRules => "IncidentGroupingRules",
        /// Alert grouping rules.
        AlertGroupingRules => "AlertGroupingRules",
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
        /// The owner rules for incident episodes.
        IncidentEpisodeOwnerRules => "IncidentEpisodeOwnerRules",
        /// The owner rules for alert episodes.
        AlertEpisodeOwnerRules => "AlertEpisodeOwnerRules",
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
        /// Verified methods on channels alone that are off.
        ChannelsOff => "channels_off",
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
        /// Push notifications.
        Push => "push",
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
        /// Somebody in a grouping rule's Episode Owners who is not a member.
        GroupingRuleNotInProject => "grouping_rule_not_in_project",
        /// A team of another project in a grouping rule's Episode Owners.
        GroupingRuleTeamOfAnotherProject => "grouping_rule_team_of_another_project",
        /// Somebody an owner rule for episodes adds who is not a member.
        EpisodeOwnerRuleNotInProject => "episode_owner_rule_not_in_project",
        /// A team of another project an owner rule for episodes adds.
        EpisodeOwnerRuleTeamOfAnotherProject => "episode_owner_rule_team_of_another_project",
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
/// `monitorEpisodePagesNobody`.
pub const WORDS_MONITOR_EPISODE_PAGES_NOBODY: &str = "Nobody is paged for the alerts of {{monitor}} once they are in an episode: their grouping rule notifies on the episode instead of each alert, and no on-call policy runs for the episode.";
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
/// `securityEventDestinationFailed`.
pub const WORDS_SECURITY_EVENT_DESTINATION_FAILED: &str =
    "SIEM destination {{connection}} does not get every security event.";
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
        ResponderReason::ChannelsOff => {
            "{{name}} can be reached only by channels that are switched off, so pages don't reach them."
        }
        ResponderReason::PagesNotDelivered => {
            "The last pages sent to {{name}} were not delivered, so pages don't reach them."
        }
        ResponderReason::NoRuleNoFallback => {
            "{{name}} has no on-call rule that works for some pages an on-call policy sends them, and this project doesn't fall back to verified methods."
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
        OwnerSubject::GroupingRuleNotInProject => "Grouping rule {{rule}} names someone who isn't a member of this project as an episode owner, so they aren't emailed.",
        OwnerSubject::GroupingRuleTeamOfAnotherProject => "Grouping rule {{rule}} names a team of another project as an episode owner, so nobody is emailed through it.",
        OwnerSubject::EpisodeOwnerRuleNotInProject => "Episode owner rule {{rule}} adds someone who isn't a member of this project as an owner, so they aren't emailed.",
        OwnerSubject::EpisodeOwnerRuleTeamOfAnotherProject => "Episode owner rule {{rule}} adds a team of another project as an owner, so nobody is emailed through it.",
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
        ServerChannel::Push => {
            "Push notifications are turned off on this server, so push pages are not sent."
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

/// `monitorConditionWithoutQuery`.
pub const WORDS_MONITOR_CONDITION_WITHOUT_QUERY: &str =
    "{{monitor}} has no query or formula \"{{name}}\", which its criteria \"{{criteria}}\" compares. It is judged by \"{{judgedBy}}\" instead.";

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
pub const HOST_COLLECTOR_PINNED_VERSION: &str = "0.167.0";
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
    ou_i18n::fill_placeholders(template, |key| values.get(key).map(Cow::Borrowed))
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

/// A condition that names a query or formula its monitor does not have
/// (`SetupHealthConditionWithoutQuery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConditionWithoutQueryFact {
    /// The name of its criteria.
    pub criteria: String,
    /// What it names.
    pub name: String,
    /// The query it is judged by instead.
    pub judged_by: String,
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
    /// The first condition that names a query or formula it does not have.
    pub condition_without_query: Option<ConditionWithoutQueryFact>,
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
    /// `CloudConnection`, `SecurityEventConnection`, `SecurityEventDestination` or
    /// `DataBiConnection`.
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

mod chains_and_redaction;
#[cfg(test)]
mod comprehensive_tests;
mod findings;

pub use chains_and_redaction::{
    apply_dismissals, chain_findings, compare_findings, counts, days_after, dismissal_id,
    does_finding_concern_record, facts_for_reader, find_dismissal, findings_for_record,
    get_setup_health_findings, has_private_event, is_finding_readable, is_record_readable,
    owner_not_emailed_findings, policy_ids_named_by_criteria, record_ids, redact_findings,
    uses_paid_messages, Answer, Counts, Dismissal, DismissedFinding, Readable, RecordAnswer,
    Summary, READ_KINDS,
};
use findings::*;
pub use findings::{
    does_watch_cover, domain_certificate_findings, domain_certificate_reason,
    domain_not_verified_findings, fleet_findings, ingestion_key_findings, is_agent_outdated,
    is_ingestion_key_never_used, low_balance_findings, monitor_condition_without_query_findings,
    monitor_not_checked_findings, monitor_off_for_long_findings, outdated_probe_server_release,
    owner_findings, policy_not_run_findings, project_sender_findings,
    resource_not_watched_findings, responder_findings, responder_phone_findings, schedule_findings,
    server_findings, status_page_domain_certificate_ending_findings, status_page_findings,
    telemetry_findings, twilio_words, workspace_broken_findings, workspace_findings,
    FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::who_is_told::model::{
        BreakFix, Criteria, Episode, GroupingRule, OwnerIds, OwnerKind, Person, Policy, Rule,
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
            Break {
                channel: Some(BreakChannel::Server(WhoIsToldServerChannel::Push)),
                ..brk(BreakKind::ServerCannotSend)
            },
            Break {
                record_kind: Some(WhoIsToldRecordKind::Alert),
                ..brk(BreakKind::EpisodePagesNobody)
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
                (
                    Check::ServerCannotSend,
                    "push",
                    "project",
                    "Push notifications are turned off on this server, so push pages are not sent."
                ),
                (
                    Check::MonitorPagesNobody,
                    "alert_episode",
                    "m",
                    "Nobody is paged for the alerts of Checkout once they are in an episode: their grouping rule notifies on the episode instead of each alert, and no on-call policy runs for the episode."
                ),
            ]
        );
        // An episode that pages nobody is put right on its grouping rule, and dismissed for
        // itself: the alerts outside of it may page nobody too.
        assert_eq!(found[8].level, Level::WorthFixing);
        assert_eq!(found[8].fix, Fix::AlertGroupingRules);
        assert_ne!(found[8].key, found[1].key);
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
    fn an_episode_s_owners_whom_no_email_reaches_are_findings_about_the_rules_that_name_them() {
        let named_by =
            |problem: OwnerProblem, added_by: OwnerAddedBy, rule: &str| OwnerNotReached {
                rule: Some(Rule {
                    id: rule.to_lowercase(),
                    name: rule.to_string(),
                }),
                ..owner(problem, added_by)
            };
        let opens = |kind: WhoIsToldRecordKind, owners: Vec<OwnerNotReached>| WhoIsToldEvent {
            grouping_rule: Some(GroupingRule {
                episode: Some(Episode {
                    owners_not_reached: owners,
                    ..Episode::default()
                }),
                ..GroupingRule::default()
            }),
            ..WhoIsToldEvent::new(kind)
        };
        let (person, team) = (
            OwnerProblem::NotInProject,
            OwnerProblem::TeamOfAnotherProject,
        );
        let facts = facts(vec![chain(
            Vec::new(),
            vec![Criteria {
                status_name: None,
                events: vec![
                    opens(
                        WhoIsToldRecordKind::Incident,
                        vec![
                            named_by(person, OwnerAddedBy::GroupingRule, "Outages"),
                            named_by(team, OwnerAddedBy::EpisodeOwnerRule, "Payments"),
                        ],
                    ),
                    opens(
                        WhoIsToldRecordKind::Alert,
                        vec![
                            named_by(team, OwnerAddedBy::GroupingRule, "Database"),
                            named_by(person, OwnerAddedBy::EpisodeOwnerRule, "Storage"),
                            // A rule that is not known: no page to link.
                            owner(person, OwnerAddedBy::GroupingRule),
                        ],
                    ),
                ],
            }],
        )]);
        let found = owner_not_emailed_findings(&facts);
        assert_eq!(
            found
                .iter()
                .map(|finding| (
                    finding.record.kind,
                    finding.record.id.as_str(),
                    finding.fix,
                    finding.sentence.as_str()
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    RecordKind::IncidentGroupingRule,
                    "outages",
                    Fix::IncidentGroupingRules,
                    "Grouping rule Outages names someone who isn't a member of this project as an episode owner, so they aren't emailed."
                ),
                (
                    RecordKind::IncidentEpisodeOwnerRule,
                    "payments",
                    Fix::IncidentEpisodeOwnerRules,
                    "Episode owner rule Payments adds a team of another project as an owner, so nobody is emailed through it."
                ),
                (
                    RecordKind::AlertGroupingRule,
                    "database",
                    Fix::AlertGroupingRules,
                    "Grouping rule Database names a team of another project as an episode owner, so nobody is emailed through it."
                ),
                (
                    RecordKind::AlertEpisodeOwnerRule,
                    "storage",
                    Fix::AlertEpisodeOwnerRules,
                    "Episode owner rule Storage adds someone who isn't a member of this project as an owner, so they aren't emailed."
                ),
            ]
        );
        assert!(found.iter().all(|finding| finding.related[0].id == "m"));
    }

    #[test]
    fn the_owners_of_an_episode_hidden_from_the_reader_are_no_findings_of_theirs() {
        let named_by = |added_by: OwnerAddedBy, rule: &str| OwnerNotReached {
            rule: Some(Rule {
                id: rule.to_lowercase(),
                name: rule.to_string(),
            }),
            ..owner(OwnerProblem::NotInProject, added_by)
        };
        for (kind, of_record, of_episode) in [
            (
                WhoIsToldRecordKind::Incident,
                Fix::IncidentOwnerRules,
                Fix::IncidentGroupingRules,
            ),
            (
                WhoIsToldRecordKind::Alert,
                Fix::AlertOwnerRules,
                Fix::AlertGroupingRules,
            ),
        ] {
            let opens = WhoIsToldEvent {
                grouping_rule: Some(GroupingRule {
                    episode: Some(Episode {
                        owners_not_reached: vec![named_by(OwnerAddedBy::GroupingRule, "Outages")],
                        is_private: true,
                        ..Episode::default()
                    }),
                    ..GroupingRule::default()
                }),
                ..event(kind, vec![named_by(OwnerAddedBy::OwnerRule, "Checkout")])
            };
            let project = facts(vec![chain(
                Vec::new(),
                vec![Criteria {
                    status_name: None,
                    events: vec![opens],
                }],
            )]);
            let fixes = |facts: &Facts| {
                let found = owner_not_emailed_findings(facts);
                found.iter().map(|finding| finding.fix).collect::<Vec<_>>()
            };
            assert_eq!(fixes(&project), vec![of_record, of_episode]);
            assert!(has_private_event(&project));
            let told = facts_for_reader(&project, &|record| record.is_private);
            assert_eq!(told.as_ref().map(fixes), Some(vec![of_record]));
        }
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
