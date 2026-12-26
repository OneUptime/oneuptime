use super::*;

// ============================================================================
// Rules (`SETUP_HEALTH_RULES`)
// ============================================================================

pub(super) fn project_record(facts: &Facts) -> Record {
    Record::new(RecordKind::Project, facts.project_id.clone(), "")
}

pub(super) fn ms_since(now: DateTime<Utc>, at: DateTime<Utc>) -> i64 {
    (now - at).num_milliseconds()
}

/// A responder who can't be paged, for one reason.
pub(super) fn responder_finding(user_id: &str, name: &str, reason: ResponderReason) -> Finding {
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

pub(super) fn server_finding(
    facts: &Facts,
    channel: ServerChannel,
    related: Vec<Record>,
) -> Finding {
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

pub(super) fn monitor_record(monitor: &MonitorFact) -> Record {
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

/// A monitor with a condition that names a query or formula it does not have
/// (`getMonitorConditionWithoutQueryFindings`).
pub fn monitor_condition_without_query_findings(facts: &Facts) -> Vec<Finding> {
    let judged = facts
        .monitors
        .iter()
        .filter(|monitor| !monitor.is_turned_off);
    judged
        .filter_map(|monitor| {
            let condition = monitor.condition_without_query.as_ref()?;
            let values = Values::one("monitor", monitor.name.clone())
                .with("name", condition.name.clone())
                .with("criteria", condition.criteria.clone())
                .with("judgedBy", condition.judged_by.clone());
            let finding = NewFinding::new(
                Check::MonitorConditionWithoutQuery,
                Level::WorthFixing,
                monitor_record(monitor),
                Fix::MonitorCriteria,
                WORDS_MONITOR_CONDITION_WITHOUT_QUERY,
                values,
            );
            Some(finding.fix_record(monitor.id.clone()).build())
        })
        .collect()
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

pub(super) fn domain_record(domain: &DomainFact) -> Record {
    Record::new(
        domain.parent.domain_kind(),
        domain.id.clone(),
        domain.full_domain.clone(),
    )
}

pub(super) fn domain_parent_record(domain: &DomainFact) -> Record {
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
pub(super) fn uploaded_certificate_reason(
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

pub(super) fn moment_of(text: &str) -> Option<DateTime<Utc>> {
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
pub(super) fn canonical_version(value: Option<&str>) -> Option<String> {
    value.and_then(ou_workers::update_check::version::canonicalize)
}

/// `VersionUtil.compareReleases`: the two versions' releases compared, ignoring pre-releases.
pub(super) fn compare_releases(a: &str, b: &str) -> Option<Ordering> {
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
            RecordKind::SecurityEventDestination => Some((
                Check::SecurityEventDestinationFailed,
                Fix::SecurityEventConnections,
                WORDS_SECURITY_EVENT_DESTINATION_FAILED,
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

pub(super) fn is_same_resource_value(step: &str, resource: Option<&str>) -> bool {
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
