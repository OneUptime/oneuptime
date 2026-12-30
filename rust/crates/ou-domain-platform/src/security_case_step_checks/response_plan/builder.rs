//! Response Plan phase builder (`build_response_plan`).

use super::extractors::*;
use super::*;
use crate::security_case_context::matches::{
    DetectionRuleResponseStepJson, SecurityCaseMatchedDetectionJson,
};
use crate::security_case_ingest::SOURCE_DETECTION_RULE;
use crate::security_case_step_checks::helpers::{event_field, get_opening_matched_detection_json};
use crate::security_case_step_checks::types::{
    ResponseLink, SecurityCaseStepCheckState, SentenceTemplate,
};
use crate::security_connections::crowdsec_own_address::{
    crowdsec_allowlist_add_command, crowdsec_allowlist_create_command, crowdsec_lift_command,
};
use crate::security_signals::entities::{
    SecurityEntity, ENTITY_DOMAIN, ENTITY_FILE_HASH, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER,
};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use std::collections::{BTreeMap, HashMap, HashSet};

const FIX_RULES: &[(&str, &[&str], &str)] = &[
    (
        "fix:impact",
        &["TA0040", "T1485", "T1486", "T1490", "T1496"],
        plan_words::STEP_FIX_IMPACT,
    ),
    (
        "fix:data",
        &["TA0010", "TA0009", "T1530", "T1537", "T1567", "T1048"],
        plan_words::STEP_FIX_DATA,
    ),
    ("fix:c2", C2_ATTACK_IDS, plan_words::STEP_FIX_C2),
    (
        "fix:execution",
        &[
            "TA0002", "T1059", "T1053", "T1569", "T1204", "T1609", "T1610",
        ],
        plan_words::STEP_FIX_EXECUTION,
    ),
    (
        RESPONSE_STEP_KINDS.fix_account_changes,
        &["T1098", "T1136", "T1556"],
        plan_words::STEP_FIX_ACCOUNT_CHANGES,
    ),
    (
        "fix:persistence",
        &["TA0003", "T1543", "T1547"],
        plan_words::STEP_FIX_PERSISTENCE,
    ),
    (
        "fix:privilege",
        &["TA0004", "T1548", "T1611"],
        plan_words::STEP_FIX_PRIVILEGE,
    ),
    (
        RESPONSE_STEP_KINDS.fix_brute_force,
        &["T1110", "T1621"],
        plan_words::STEP_FIX_BRUTE_FORCE,
    ),
    (
        RESPONSE_STEP_KINDS.fix_credentials,
        &["TA0006", "T1078", "T1003", "T1552", "T1528"],
        plan_words::STEP_FIX_CREDENTIALS,
    ),
    (
        "fix:defenses",
        &["TA0112", "TA0005", "T1562", "T1685", "T1070"],
        plan_words::STEP_FIX_DEFENSES,
    ),
    ("fix:lateral", &["TA0008"], plan_words::STEP_FIX_LATERAL),
    (
        "fix:discovery",
        &["TA0007", "TA0043", "T1046", "T1018"],
        plan_words::STEP_FIX_DISCOVERY,
    ),
];

struct PlanBuilder<'a> {
    input: &'a ResponsePlanInput,
    steps: Vec<ResponseStep>,
    tasks_by_key: HashMap<String, &'a ResponseTask>,
    checks_by_key: HashMap<String, &'a ResponseStepCheck>,
    is_closed: bool,
    opening: Option<&'a SecurityCaseMatchedDetectionJson>,
    ran: HashSet<&'a str>,
    playbooks_by_id: HashMap<&'a str, &'a ResponsePlaybook>,
    rule_steps: Vec<DetectionRuleResponseStepJson>,
    attack_ids: Vec<String>,
    own_address_bans: Vec<CrowdSecOwnAddressBanStep>,
}

impl<'a> PlanBuilder<'a> {
    fn new(input: &'a ResponsePlanInput) -> Self {
        let mut tasks_by_key: HashMap<String, &ResponseTask> = HashMap::new();
        let mut checks_by_key: HashMap<String, &ResponseStepCheck> = HashMap::new();

        for task in &input.tasks {
            let key = task.response_step_key.trim().to_string();
            if !key.is_empty() && (!tasks_by_key.contains_key(&key) || task.is_done) {
                tasks_by_key.insert(key, task);
            }
        }
        for check in &input.checks {
            let key = check.step_key.trim().to_string();
            if !key.is_empty() {
                checks_by_key.insert(key, check);
            }
        }

        let is_closed = input.stage == SecurityCaseStage::Closed;
        let opening = input
            .matches
            .as_ref()
            .and_then(get_opening_matched_detection_json);
        let ran: HashSet<&str> = input.ran_playbook_ids.iter().map(String::as_str).collect();
        let playbooks_by_id: HashMap<&str, &ResponsePlaybook> =
            input.playbooks.iter().map(|p| (p.id.as_str(), p)).collect();
        let rule_steps = get_rule_response_steps(input.matches.as_ref());
        let attack_ids = input
            .mitre_tactics
            .iter()
            .chain(input.mitre_techniques.iter())
            .cloned()
            .collect();
        let own_address_bans = get_crowdsec_own_address_bans(input.matches.as_ref());

        Self {
            input,
            steps: Vec::new(),
            tasks_by_key,
            checks_by_key,
            is_closed,
            opening,
            ran,
            playbooks_by_id,
            rule_steps,
            attack_ids,
            own_address_bans,
        }
    }

    fn playbook_run(&self, playbook_id: &str) -> (bool, bool, Option<ResponseText>, bool) {
        if self.ran.contains(playbook_id) {
            return (true, false, None, false);
        }
        match self.input.playbook_run_states.get(playbook_id) {
            Some(ResponsePlaybookRunState::Waiting) => (
                false,
                false,
                Some(ResponseText::plain(plan_words::STEP_RUN_WAITING)),
                false,
            ),
            Some(ResponsePlaybookRunState::Running) => (
                false,
                false,
                Some(ResponseText::plain(plan_words::STEP_RUN_RUNNING)),
                false,
            ),
            Some(ResponsePlaybookRunState::Failed) => (
                false,
                true,
                Some(ResponseText::plain(plan_words::STEP_RUN_FAILED)),
                true,
            ),
            None => (false, true, None, false),
        }
    }

    fn add(&mut self, step: StepToAdd) {
        if self.steps.iter().any(|existing| existing.key == step.key) {
            return;
        }
        let task = if step.is_only_done_by_case {
            None
        } else {
            self.tasks_by_key.get(&step.key).copied()
        };
        let check = self.checks_by_key.get(&step.key).copied().cloned();
        let is_done_by_case = step.is_done_by_case;
        let is_task_done = task.is_some_and(|t| t.is_done);
        let is_checked_by_oneuptime = check.as_ref().is_some_and(|c| c.state.is_done());
        let completion = if is_done_by_case || step.is_only_done_by_case {
            ResponseStepCompletion::ByCase
        } else {
            ResponseStepCompletion::ByTask
        };
        let action = if self.is_closed
            || is_done_by_case
            || check
                .as_ref()
                .is_some_and(|c| c.state == SecurityCaseStepCheckState::Verified)
        {
            None
        } else {
            step.action
        };
        self.steps.push(ResponseStep {
            key: step.key,
            phase: step.phase,
            text: step.text,
            ai_text: step.ai_text,
            rule_text: step.rule_text,
            detail: step.detail,
            is_detail_warning: step.is_detail_warning,
            quotes: step.quotes,
            is_outside_oneuptime: step.is_outside_oneuptime,
            copy_value: step.copy_value,
            unvouched_forwarding: step.unvouched_forwarding,
            action,
            completion,
            is_done: is_done_by_case || is_task_done || is_checked_by_oneuptime,
            task_id: task.map(|t| t.id.clone()),
            done_by_name: task
                .filter(|t| t.is_done)
                .and_then(|t| t.done_by_name.clone()),
            done_at: task.filter(|t| t.is_done).and_then(|t| t.done_at),
            check,
            is_checked_by_oneuptime,
        });
    }

    fn add_rule_steps(&mut self, phase_name: &str, plan_phase: ResponsePhase) -> usize {
        let matching: Vec<(String, String)> = self
            .rule_steps
            .iter()
            .filter(|rs| rs.phase == phase_name)
            .map(|rs| (rs.id.clone(), rs.text.clone()))
            .collect();
        let added = matching.len();
        for (id, text) in matching {
            let mut s = StepToAdd::new(
                get_detection_rule_response_step_key(&id),
                plan_phase,
                ResponseText::plain(""),
            );
            s.rule_text = Some(text);
            self.add(s);
        }
        added
    }

    fn add_confirm_phase(&mut self) {
        let mut take = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.take, None),
            ResponsePhase::Confirm,
            ResponseText::plain(plan_words::STEP_TAKE),
        );
        take.action = Some(ResponseAction {
            kind: ResponseActionKind::AssignToMe,
            title: plan_words::ACTION_ASSIGN_TO_ME.to_string(),
            playbook_id: None,
            detection_rule_id: None,
            entity: None,
            link: None,
        });
        take.is_done_by_case = self.input.is_assigned || self.is_closed;
        take.is_only_done_by_case = true;
        self.add(take);

        self.add_rule_steps("Confirm", ResponsePhase::Confirm);

        let Some(op) = self.opening else {
            return;
        };

        let outcomes = get_request_outcome_summary(&op.outcomes);
        let has_traces = op
            .events
            .iter()
            .any(|ev| !event_field(ev, "traceId").is_empty());

        if outcomes.kind == RequestOutcomeSummaryKind::SomeGotThrough {
            let detail = ResponseText {
                template: SentenceTemplate::from(plan_words::REQUESTS_GOT_THROUGH),
                values: BTreeMap::new(),
                numbers: BTreeMap::from([("through".to_string(), outcomes.through as f64)]),
                count: Some(outcomes.followed),
                lists: BTreeMap::new(),
            };
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.requests, None),
                ResponsePhase::Confirm,
                ResponseText::plain(plan_words::STEP_REQUESTS_THROUGH),
            );
            s.detail = Some(detail);
            s.is_detail_warning = true;
            s.action = get_request_traces_link(op, true).map(|link| ResponseAction {
                kind: ResponseActionKind::OpenRoute,
                title: plan_words::ACTION_OPEN_TRACES.to_string(),
                playbook_id: None,
                detection_rule_id: None,
                entity: None,
                link: Some(link),
            });
            self.add(s);
        } else if outcomes.kind == RequestOutcomeSummaryKind::AllTurnedAway
            && !op.group_value.trim().is_empty()
        {
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.requests, None),
                ResponsePhase::Confirm,
                ResponseText::with_values(
                    plan_words::STEP_REQUESTS_TURNED_AWAY,
                    [("value", op.group_value.trim().to_string())],
                ),
            );
            s.detail = Some(ResponseText {
                template: SentenceTemplate::from(plan_words::REQUESTS_ALL_TURNED_AWAY),
                values: BTreeMap::new(),
                numbers: BTreeMap::new(),
                count: Some(outcomes.followed),
                lists: BTreeMap::new(),
            });
            s.action = get_detection_events_link(op).map(|link| ResponseAction {
                kind: ResponseActionKind::OpenRoute,
                title: plan_words::ACTION_OPEN_EVENTS.to_string(),
                playbook_id: None,
                detection_rule_id: None,
                entity: None,
                link: Some(link),
            });
            self.add(s);
        } else if has_traces {
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.requests, None),
                ResponsePhase::Confirm,
                ResponseText::plain(plan_words::STEP_REQUESTS_UNKNOWN),
            );
            s.action = get_request_traces_link(op, false).map(|link| ResponseAction {
                kind: ResponseActionKind::OpenRoute,
                title: plan_words::ACTION_OPEN_TRACES.to_string(),
                playbook_id: None,
                detection_rule_id: None,
                entity: None,
                link: Some(link),
            });
            self.add(s);
        }

        if op.source == SOURCE_DETECTION_RULE {
            if let Some(rule) = &op.rule {
                let entity = get_detection_exception_entity(
                    &op.group_value,
                    &get_contain_entities(Some(op), &self.input.entities),
                );
                let text = match &entity {
                    Some(e) => ResponseText::with_values(
                        plan_words::STEP_FALSE_POSITIVE_VALUE,
                        [("value", e.value.clone())],
                    ),
                    None => ResponseText::plain(plan_words::STEP_FALSE_POSITIVE),
                };
                let mut s = StepToAdd::new(
                    get_response_step_key(RESPONSE_STEP_KINDS.false_positive, Some(&rule.id)),
                    ResponsePhase::Confirm,
                    text,
                );
                s.quotes = rule.false_positives.clone();
                s.action = Some(ResponseAction {
                    kind: ResponseActionKind::AddRuleException,
                    title: plan_words::ACTION_ADD_EXCEPTION.to_string(),
                    playbook_id: None,
                    detection_rule_id: Some(rule.id.clone()),
                    entity,
                    link: None,
                });
                self.add(s);
            }
        }
    }

    fn add_contain_entities(
        &mut self,
        used_playbook_ids: &mut HashSet<String>,
    ) -> Vec<SecurityEntity> {
        self.add_rule_steps("Contain", ResponsePhase::Contain);

        let own_addresses: HashSet<String> = self
            .own_address_bans
            .iter()
            .map(|b| canonical_address(&b.value).unwrap_or_else(|| b.value.clone()))
            .collect();
        let ban_values: Vec<String> = self
            .own_address_bans
            .iter()
            .map(|b| b.value.clone())
            .collect();
        for ban_value in ban_values {
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.lift_crowdsec_ban, Some(&ban_value)),
                ResponsePhase::Contain,
                ResponseText::with_values(
                    plan_words::STEP_LIFT_CROWDSEC_BAN_BY_HAND,
                    [("value", ban_value.clone())],
                ),
            );
            s.copy_value = Some(crowdsec_lift_command(&ban_value).unwrap_or(ban_value));
            s.is_outside_oneuptime = true;
            self.add(s);
        }

        let claimed_only = get_case_claimed_only_addresses(self.input.matches.as_ref());
        let contain_entities: Vec<SecurityEntity> =
            get_contain_entities(self.opening, &self.input.entities)
                .into_iter()
                .filter(|e| {
                    if e.entity_type != ENTITY_IP_ADDRESS {
                        return true;
                    }
                    match canonical_address(&e.value) {
                        Some(addr) => {
                            !claimed_only.contains(&addr) && !own_addresses.contains(&addr)
                        }
                        None => true,
                    }
                })
                .collect();

        let is_c2 = holds_attack_id(&self.attack_ids, C2_ATTACK_IDS);
        let mut unvouched_by_addr: HashMap<String, ResponseUnvouchedForwarding> = HashMap::new();
        if let Some(unvouched_list) = self
            .input
            .matches
            .as_ref()
            .and_then(|m| m.unvouched_addresses.as_ref())
        {
            for u in unvouched_list {
                if let Some(addr) = canonical_address(&u.address) {
                    unvouched_by_addr
                        .entry(addr)
                        .or_insert(ResponseUnvouchedForwarding {
                            proxy: u.proxy.clone(),
                            reason: u.reason,
                        });
                }
            }
        }

        let ai_pref_id = self
            .input
            .ai
            .as_ref()
            .and_then(|ai| ai.suggested_playbook_id.as_deref());

        for entity in &contain_entities {
            self.add_one_contain_entity(
                entity,
                is_c2,
                &unvouched_by_addr,
                ai_pref_id,
                used_playbook_ids,
            );
        }

        contain_entities
    }

    fn add_one_contain_entity(
        &mut self,
        entity: &SecurityEntity,
        is_c2: bool,
        unvouched_by_addr: &HashMap<String, ResponseUnvouchedForwarding>,
        ai_pref_id: Option<&str>,
        used_playbook_ids: &mut HashSet<String>,
    ) {
        match entity.entity_type.as_str() {
            ENTITY_IP_ADDRESS => {
                let is_public =
                    get_security_address_scope(&entity.value) == Some(SecurityAddressScope::Public);
                let unvouched = canonical_address(&entity.value)
                    .and_then(|c| unvouched_by_addr.get(&c).cloned());
                let mut s = StepToAdd::new(
                    get_response_step_key(
                        if is_public {
                            RESPONSE_STEP_KINDS.block_ip
                        } else {
                            RESPONSE_STEP_KINDS.find_ip
                        },
                        Some(&entity.value),
                    ),
                    ResponsePhase::Contain,
                    ResponseText::with_values(
                        if is_public {
                            plan_words::STEP_BLOCK_PUBLIC_IP
                        } else {
                            plan_words::STEP_ISOLATE_PRIVATE_IP
                        },
                        [("value", entity.value.clone())],
                    ),
                );
                s.is_outside_oneuptime = true;
                s.copy_value = Some(entity.value.clone());
                if is_public {
                    s.unvouched_forwarding = unvouched;
                }
                self.add(s);

                if is_public && is_c2 {
                    let mut c2 = StepToAdd::new(
                        get_response_step_key(
                            RESPONSE_STEP_KINDS.block_ip_everywhere,
                            Some(&entity.value),
                        ),
                        ResponsePhase::Contain,
                        ResponseText::with_values(
                            plan_words::STEP_BLOCK_C2_BY_HAND,
                            [("value", entity.value.clone())],
                        ),
                    );
                    c2.is_outside_oneuptime = true;
                    c2.copy_value = Some(entity.value.clone());
                    self.add(c2);
                }
            }
            ENTITY_USER | ENTITY_HOST => {
                let is_user = entity.entity_type == ENTITY_USER;
                let playbook = find_playbook_doing(
                    &self.input.playbooks,
                    if is_user {
                        USER_CONTAINMENT_ACTIONS
                    } else {
                        HOST_CONTAINMENT_ACTIONS
                    },
                    ai_pref_id,
                );
                let key = get_response_step_key(
                    if is_user {
                        RESPONSE_STEP_KINDS.user
                    } else {
                        RESPONSE_STEP_KINDS.host
                    },
                    Some(&entity.value),
                );
                if let Some(pb) = playbook {
                    used_playbook_ids.insert(pb.id.clone());
                    let (is_done, can_run, detail, is_warn) = self.playbook_run(&pb.id);
                    let mut s = StepToAdd::new(
                        key,
                        ResponsePhase::Contain,
                        ResponseText::with_values(
                            if is_user {
                                plan_words::STEP_CONTAIN_USER_PLAYBOOK
                            } else {
                                plan_words::STEP_CONTAIN_HOST_PLAYBOOK
                            },
                            [
                                ("value", entity.value.clone()),
                                ("playbook", pb.name.clone()),
                            ],
                        ),
                    );
                    s.detail = detail;
                    s.is_detail_warning = is_warn;
                    if can_run {
                        s.action = Some(ResponseAction {
                            kind: ResponseActionKind::RunPlaybook,
                            title: plan_words::ACTION_RUN_PLAYBOOK.to_string(),
                            playbook_id: Some(pb.id.clone()),
                            detection_rule_id: None,
                            entity: None,
                            link: None,
                        });
                    }
                    s.is_done_by_case = is_done;
                    self.add(s);
                } else {
                    let mut s = StepToAdd::new(
                        key,
                        ResponsePhase::Contain,
                        ResponseText::with_values(
                            if is_user {
                                plan_words::STEP_CONTAIN_USER
                            } else {
                                plan_words::STEP_CONTAIN_HOST
                            },
                            [("value", entity.value.clone())],
                        ),
                    );
                    s.is_outside_oneuptime = true;
                    s.copy_value = Some(entity.value.clone());
                    self.add(s);
                }
            }
            ENTITY_DOMAIN => {
                let mut s = StepToAdd::new(
                    get_response_step_key(RESPONSE_STEP_KINDS.block_domain, Some(&entity.value)),
                    ResponsePhase::Contain,
                    ResponseText::with_values(
                        plan_words::STEP_BLOCK_DOMAIN,
                        [("value", entity.value.clone())],
                    ),
                );
                s.is_outside_oneuptime = true;
                s.copy_value = Some(entity.value.clone());
                self.add(s);
            }
            ENTITY_FILE_HASH => {
                let mut s = StepToAdd::new(
                    get_response_step_key(RESPONSE_STEP_KINDS.quarantine_file, Some(&entity.value)),
                    ResponsePhase::Contain,
                    ResponseText::with_values(
                        plan_words::STEP_QUARANTINE_FILE,
                        [("value", entity.value.clone())],
                    ),
                );
                s.is_outside_oneuptime = true;
                s.copy_value = Some(entity.value.clone());
                self.add(s);
            }
            _ => {}
        }
    }

    fn add_contain_hidden_and_case_steps(
        &mut self,
        contain_entities: &[SecurityEntity],
        used_playbook_ids: &HashSet<String>,
    ) {
        let has_ip_entity = contain_entities
            .iter()
            .any(|e| e.entity_type == ENTITY_IP_ADDRESS);
        let hidden_address = if has_ip_entity {
            None
        } else {
            get_case_hidden_client_address(self.input.matches.as_ref())
        };
        if let Some(hidden) = &hidden_address {
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.hidden_address, None),
                ResponsePhase::Contain,
                ResponseText::plain(plan_words::STEP_FIND_HIDDEN_ADDRESS),
            );
            s.detail = Some(if !hidden.rule_name.is_empty() {
                ResponseText::with_values(
                    plan_words::ADDRESS_HIDDEN_FROM_CASE_BY_RULE,
                    [("rule", hidden.rule_name.clone())],
                )
            } else {
                ResponseText::plain(plan_words::ADDRESS_HIDDEN_FROM_CASE)
            });
            s.is_detail_warning = true;
            s.is_outside_oneuptime = true;
            if let Some(sig) = &hidden.signal {
                s.action = Some(ResponseAction {
                    kind: ResponseActionKind::OpenRoute,
                    title: plan_words::ACTION_OPEN_SCRUB_RULES.to_string(),
                    playbook_id: None,
                    detection_rule_id: None,
                    entity: None,
                    link: Some(ResponseLink::OpenScrubRules {
                        signal: sig.as_str().to_string(),
                    }),
                });
            }
            self.add(s);
        }

        let claimed_address = if hidden_address.is_some() || has_ip_entity {
            None
        } else {
            get_case_claimed_client_address(self.input.matches.as_ref())
        };
        if let Some(claimed) = claimed_address {
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.claimed_address, None),
                ResponsePhase::Contain,
                ResponseText::plain(plan_words::STEP_FIND_HIDDEN_ADDRESS),
            );
            s.detail = Some(if !claimed.is_empty() {
                ResponseText::with_values(
                    plan_words::CLAIMED_ADDRESS_NOT_VERIFIED,
                    [("address", claimed)],
                )
            } else {
                ResponseText::plain(plan_words::CLAIMED_NOT_VERIFIED)
            });
            s.is_detail_warning = true;
            s.is_outside_oneuptime = true;
            self.add(s);
        }

        let has_user_entity = contain_entities
            .iter()
            .any(|e| e.entity_type == ENTITY_USER);
        let hidden_user = if has_user_entity {
            None
        } else {
            get_case_hidden_user(self.input.matches.as_ref())
        };
        if let Some(hidden) = hidden_user {
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.hidden_user, None),
                ResponsePhase::Contain,
                ResponseText::plain(plan_words::STEP_FIND_HIDDEN_USER),
            );
            s.detail = Some(ResponseText::plain(plan_words::USER_HIDDEN_FROM_CASE));
            s.is_detail_warning = true;
            s.is_outside_oneuptime = true;
            if let Some(sig) = hidden.signal {
                s.action = Some(ResponseAction {
                    kind: ResponseActionKind::OpenRoute,
                    title: plan_words::ACTION_OPEN_SCRUB_RULES.to_string(),
                    playbook_id: None,
                    detection_rule_id: None,
                    entity: None,
                    link: Some(ResponseLink::OpenScrubRules { signal: sig }),
                });
            }
            self.add(s);
        }

        let ai_playbook = self
            .input
            .ai
            .as_ref()
            .and_then(|ai| ai.suggested_playbook_id.as_deref())
            .and_then(|id| self.playbooks_by_id.get(id).copied());
        if let Some(pb) = ai_playbook {
            if !used_playbook_ids.contains(&pb.id) {
                let contains = pb.actions.iter().any(|a| {
                    USER_CONTAINMENT_ACTIONS.contains(&a.as_str())
                        || HOST_CONTAINMENT_ACTIONS.contains(&a.as_str())
                });
                let (is_done, can_run, detail, is_warn) = self.playbook_run(&pb.id);
                let mut s = StepToAdd::new(
                    get_response_step_key(RESPONSE_STEP_KINDS.playbook, Some(&pb.id)),
                    if contains {
                        ResponsePhase::Contain
                    } else {
                        ResponsePhase::Confirm
                    },
                    ResponseText::with_values(
                        plan_words::STEP_AI_PLAYBOOK,
                        [("playbook", pb.name.clone())],
                    ),
                );
                s.detail = detail;
                s.is_detail_warning = is_warn;
                if can_run {
                    s.action = Some(ResponseAction {
                        kind: ResponseActionKind::RunPlaybook,
                        title: plan_words::ACTION_RUN_PLAYBOOK.to_string(),
                        playbook_id: Some(pb.id.clone()),
                        detection_rule_id: None,
                        entity: None,
                        link: None,
                    });
                }
                s.is_done_by_case = is_done;
                self.add(s);
            }
        }

        let mut inc = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.incident, None),
            ResponsePhase::Contain,
            ResponseText::plain(plan_words::STEP_DECLARE_INCIDENT),
        );
        inc.action = Some(ResponseAction {
            kind: ResponseActionKind::DeclareIncident,
            title: plan_words::ACTION_DECLARE_INCIDENT.to_string(),
            playbook_id: None,
            detection_rule_id: None,
            entity: None,
            link: None,
        });
        inc.is_done_by_case = self.input.has_incident;
        inc.is_only_done_by_case = true;
        self.add(inc);

        if self.input.has_contained_status {
            let mut mark = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.mark_contained, None),
                ResponsePhase::Contain,
                ResponseText::plain(plan_words::STEP_MARK_CONTAINED),
            );
            mark.action = Some(ResponseAction {
                kind: ResponseActionKind::MarkContained,
                title: plan_words::ACTION_MARK_CONTAINED.to_string(),
                playbook_id: None,
                detection_rule_id: None,
                entity: None,
                link: None,
            });
            mark.is_done_by_case = self.input.stage >= SecurityCaseStage::Contained;
            mark.is_only_done_by_case = true;
            self.add(mark);
        }
    }

    fn add_fix_phase(&mut self) {
        let ban_values: Vec<String> = self
            .own_address_bans
            .iter()
            .map(|b| b.value.clone())
            .collect();
        let mut has_fix_step = !ban_values.is_empty();
        for ban_value in ban_values {
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.allowlist_in_crowdsec, Some(&ban_value)),
                ResponsePhase::Fix,
                ResponseText::with_values(
                    plan_words::STEP_ALLOWLIST_IN_CROWDSEC,
                    [("value", ban_value.clone())],
                ),
            );
            s.detail = Some(ResponseText::with_values(
                plan_words::STEP_ALLOWLIST_IN_CROWDSEC_DETAIL,
                [("command", crowdsec_allowlist_create_command())],
            ));
            s.is_outside_oneuptime = true;
            s.copy_value = Some(crowdsec_allowlist_add_command(&ban_value).unwrap_or(ban_value));
            self.add(s);
        }

        let rule_fixes = self.add_rule_steps("Fix", ResponsePhase::Fix);
        if rule_fixes > 0 {
            has_fix_step = true;
        }
        let requested_route = self
            .opening
            .map(|op| get_requested_route(&op.events))
            .unwrap_or_default();

        if rule_fixes == 0
            && (holds_attack_id(&self.attack_ids, &["T1190"])
                || (holds_attack_id(&self.attack_ids, &["TA0001"]) && !requested_route.is_empty()))
        {
            let text = if !requested_route.is_empty() {
                ResponseText::with_values(
                    plan_words::STEP_FIX_PUBLIC_APP_ROUTE,
                    [("route", requested_route)],
                )
            } else {
                ResponseText::plain(plan_words::STEP_FIX_PUBLIC_APP)
            };
            self.add(StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.fix_public_app, None),
                ResponsePhase::Fix,
                text,
            ));
            has_fix_step = true;
        }

        let mut tactic_fixes = 0;
        for &(key, ids, template) in FIX_RULES {
            if rule_fixes > 0 || tactic_fixes >= RESPONSE_MAX_FIX_STEPS {
                break;
            }
            if holds_attack_id(&self.attack_ids, ids) {
                let text = if key == RESPONSE_STEP_KINDS.fix_credentials {
                    let user = first_actionable_user(&self.input.entities);
                    if !user.is_empty() {
                        ResponseText::with_values(
                            plan_words::STEP_FIX_CREDENTIALS_VALUE,
                            [("value", user)],
                        )
                    } else {
                        ResponseText::plain(template)
                    }
                } else {
                    ResponseText::plain(template)
                };
                self.add(StepToAdd::new(
                    get_response_step_key(key, None),
                    ResponsePhase::Fix,
                    text,
                ));
                tactic_fixes += 1;
            }
        }

        if !has_fix_step && tactic_fixes == 0 {
            self.add(StepToAdd::new(
                get_response_step_key("fix:general", None),
                ResponsePhase::Fix,
                ResponseText::plain(plan_words::STEP_FIX_GENERAL),
            ));
        }

        for suggestion in
            read_ai_suggested_steps(self.input.ai.as_ref().and_then(|a| a.report.as_deref()))
        {
            let mut s = StepToAdd::new(
                get_response_step_key(
                    RESPONSE_STEP_KINDS.ai,
                    Some(&hash_text(&suggestion.to_lowercase())),
                ),
                ResponsePhase::Fix,
                ResponseText::plain(""),
            );
            s.ai_text = Some(suggestion);
            self.add(s);
        }
    }

    fn add_close_phase(&mut self) {
        let mut close = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.close, None),
            ResponsePhase::Close,
            ResponseText::plain(plan_words::STEP_CLOSE),
        );
        close.action = Some(ResponseAction {
            kind: ResponseActionKind::CloseCase,
            title: plan_words::ACTION_CLOSE_CASE.to_string(),
            playbook_id: None,
            detection_rule_id: None,
            entity: None,
            link: None,
        });
        close.is_done_by_case = self.is_closed;
        close.is_only_done_by_case = true;
        self.add(close);
    }

    fn finish(self) -> ResponsePlan {
        let ordered: Vec<ResponseStep> = RESPONSE_PHASES
            .iter()
            .flat_map(|&phase| self.steps.iter().filter(move |s| s.phase == phase).cloned())
            .collect();

        let contain_steps = get_containment_steps(&ordered);
        let is_contained = self.input.stage >= SecurityCaseStage::Contained;
        let done = ordered.iter().filter(|s| s.is_done).count();
        let total = ordered.len();
        let checked = ordered.iter().filter(|s| s.is_checked_by_oneuptime).count();
        let is_ready_to_mark_contained = self.input.has_contained_status
            && !is_contained
            && !contain_steps.is_empty()
            && contain_steps.iter().all(|s| s.is_done);
        let is_containment_verified =
            !contain_steps.is_empty() && contain_steps.iter().all(|s| s.is_checked_by_oneuptime);
        let regressed_step_keys = ordered
            .iter()
            .filter(|s| {
                s.check
                    .as_ref()
                    .is_some_and(|c| c.state == SecurityCaseStepCheckState::Regressed)
            })
            .map(|s| s.key.clone())
            .collect();

        ResponsePlan {
            steps: ordered,
            done,
            total,
            checked,
            is_ready_to_mark_contained,
            is_containment_verified,
            regressed_step_keys,
        }
    }
}

/// Builds a case's Response Plan (`buildResponsePlan`).
pub fn build_response_plan(input: &ResponsePlanInput) -> ResponsePlan {
    let mut builder = PlanBuilder::new(input);
    builder.add_confirm_phase();
    let mut used_playbook_ids = HashSet::new();
    let contain_entities = builder.add_contain_entities(&mut used_playbook_ids);
    builder.add_contain_hidden_and_case_steps(&contain_entities, &used_playbook_ids);
    builder.add_fix_phase();
    builder.add_close_phase();
    builder.finish()
}
