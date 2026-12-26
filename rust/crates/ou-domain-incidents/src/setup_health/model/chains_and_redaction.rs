use super::*;

// ============================================================================
// Monitors' chains (`getChainFindings`, `getOwnerNotEmailedFindings`)
// ============================================================================

/// The subject of the finding of a monitor whose alerts page nobody once they are in an episode
/// (`SETUP_HEALTH_EPISODE_SUBJECT`), beside that of the alerts it opens outside one.
const EPISODE_SUBJECT: &str = "alert_episode";

pub(super) fn chain_monitor_record(chain: &WhoIsToldResult) -> Record {
    Record::new(
        RecordKind::Monitor,
        chain.monitor_id.clone(),
        chain.monitor_name.clone(),
    )
}

/// A policy's name, as the facts read it (`policyName`).
pub(super) fn policy_name_of(facts: &Facts, policy_id: &str) -> String {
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
pub(super) fn person_problem_reason(problem: Option<PersonProblem>) -> Option<ResponderReason> {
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
pub(super) fn break_finding(facts: &Facts, brk: &Break, monitor: &Record) -> Option<Finding> {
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
        BreakKind::EpisodePagesNobody => NewFinding::new(
            Check::MonitorPagesNobody,
            Level::WorthFixing,
            monitor.clone(),
            Fix::AlertGroupingRules,
            WORDS_MONITOR_EPISODE_PAGES_NOBODY,
            values(),
        )
        .subject(EPISODE_SUBJECT)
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
                Some(BreakChannel::Server(WhoIsToldServerChannel::Push)) => ServerChannel::Push,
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
pub(super) fn chains_findings(facts: &Facts) -> Vec<Finding> {
    facts
        .chains
        .iter()
        .flat_map(|chain| chain_findings(facts, chain))
        .collect()
}

/// Each incident and alert a chain opens that its reader may see, and the incident an alert
/// incident rule declares from it (`getVisibleEvents`): one hidden from them is left out, with
/// what it declares.
pub(super) fn visible_events(chain: &WhoIsToldResult) -> Vec<&WhoIsToldEvent> {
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
pub(super) fn owner_subject(owner: &OwnerNotReached) -> OwnerSubject {
    if owner.problem == OwnerProblem::TeamHasNobodyInProject {
        return OwnerSubject::TeamHasNobody;
    }
    let is_person = owner.problem == OwnerProblem::NotInProject;
    match (owner.added_by, is_person) {
        (OwnerAddedBy::NetworkDevice, true) => OwnerSubject::NetworkDeviceNotInProject,
        (OwnerAddedBy::NetworkDevice, false) => OwnerSubject::NetworkDeviceTeamOfAnotherProject,
        (OwnerAddedBy::OwnerRule, true) => OwnerSubject::OwnerRuleNotInProject,
        (OwnerAddedBy::OwnerRule, false) => OwnerSubject::OwnerRuleTeamOfAnotherProject,
        (OwnerAddedBy::GroupingRule, true) => OwnerSubject::GroupingRuleNotInProject,
        (OwnerAddedBy::GroupingRule, false) => OwnerSubject::GroupingRuleTeamOfAnotherProject,
        (OwnerAddedBy::EpisodeOwnerRule, true) => OwnerSubject::EpisodeOwnerRuleNotInProject,
        (OwnerAddedBy::EpisodeOwnerRule, false) => {
            OwnerSubject::EpisodeOwnerRuleTeamOfAnotherProject
        }
        (OwnerAddedBy::Criteria, true) => OwnerSubject::CriteriaNotInProject,
        (OwnerAddedBy::Criteria, false) => OwnerSubject::CriteriaTeamOfAnotherProject,
    }
}

/// One owner no Created email reaches, as a finding about the record that puts it right, as the
/// card links it (`getOwnerNotEmailedFinding`): a team with nobody in it who is a member, the
/// team; one named in a monitor's criteria or owning the network device it watches, that
/// monitor; one a rule names - an owner rule, or for an episode the grouping rule that opens it or
/// an owner rule for episodes - the rule. None for an owner the card links no page for: a device's
/// owner with no device, a rule's with no rule.
pub(super) fn owner_not_emailed_finding(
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
    let is_alert = event.kind == WhoIsToldRecordKind::Alert;
    let of_rule = |kind: RecordKind, fix: Fix| -> Option<Finding> {
        let rule = owner.rule.as_ref().filter(|rule| !rule.id.is_empty())?;
        let record = Record::new(kind, rule.id.clone(), rule.name.clone());
        let values = Values::one("rule", rule.name.clone());
        let finding = finding(record, fix, values).related(vec![monitor.clone()]);
        Some(finding.build())
    };
    match owner.added_by {
        OwnerAddedBy::OwnerRule if is_alert => {
            of_rule(RecordKind::AlertOwnerRule, Fix::AlertOwnerRules)
        }
        OwnerAddedBy::OwnerRule => of_rule(RecordKind::IncidentOwnerRule, Fix::IncidentOwnerRules),
        OwnerAddedBy::GroupingRule if is_alert => {
            of_rule(RecordKind::AlertGroupingRule, Fix::AlertGroupingRules)
        }
        OwnerAddedBy::GroupingRule => {
            of_rule(RecordKind::IncidentGroupingRule, Fix::IncidentGroupingRules)
        }
        OwnerAddedBy::EpisodeOwnerRule if is_alert => of_rule(
            RecordKind::AlertEpisodeOwnerRule,
            Fix::AlertEpisodeOwnerRules,
        ),
        OwnerAddedBy::EpisodeOwnerRule => of_rule(
            RecordKind::IncidentEpisodeOwnerRule,
            Fix::IncidentEpisodeOwnerRules,
        ),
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
/// incidents, alerts and episodes name that their Created email can't reach, each as a finding
/// about what puts it right - worth fixing, as the email still goes out to the owners it reaches
/// or to the Project Owners. A record hidden from the reader names nobody here, as on the card.
pub fn owner_not_emailed_findings(facts: &Facts) -> Vec<Finding> {
    let mut findings = Vec::new();
    for chain in &facts.chains {
        for event in visible_events(chain) {
            for owner in event.all_owners_not_reached() {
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
pub(super) fn rule_findings(facts: &Facts) -> Vec<Finding> {
    let rules: [fn(&Facts) -> Vec<Finding>; 24] = [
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
        monitor_condition_without_query_findings,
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

pub(super) fn reason_rank(finding: &Finding) -> usize {
    ResponderReason::parse(&finding.reason)
        .and_then(|reason| {
            ResponderReason::ALL
                .iter()
                .position(|known| *known == reason)
        })
        .unwrap_or(ResponderReason::ALL.len())
}

pub(super) fn level_rank(level: Level) -> usize {
    Level::ALL
        .iter()
        .position(|known| *known == level)
        .unwrap_or(Level::ALL.len())
}

pub(super) fn check_rank(check: Check) -> isize {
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

pub(super) fn add_related(into: &mut Vec<Record>, records: &[Record]) {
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
    pub(super) fn has(&self, kind: RecordKind, id: &str) -> bool {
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
    RecordKind::IncidentGroupingRule,
    RecordKind::AlertGroupingRule,
    RecordKind::IncidentEpisodeOwnerRule,
    RecordKind::AlertEpisodeOwnerRule,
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
    RecordKind::SecurityEventDestination,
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
