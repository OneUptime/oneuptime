//! What a test page will send, as its dialog shows it before it is sent
//! (`OnCallTestPageService.getPreview`): whom it pages, why them and by which of their methods,
//! which targets reach nobody and why, and what it costs. A fire drill shows the same for each
//! policy it tests.

use super::test_page::assert_target_is_project_member;
use super::*;
use crate::readiness::is_channel_on;
use crate::state::{EscalationRuleRecord, TestPagePreviewRuleMethod, TestPageUserPagingRules};
use crate::who_is_told::levels::{Level, LevelReader, LevelTarget};
use crate::who_is_told::targets::NotPaged;
use ou_config::EnvSource;
use ou_notifications::project_messaging::{CannotSend, PaidMessagingChannel};
use ou_notifications::push_switch::PUSH_TURNED_OFF_MESSAGE;
use serde_json::Map;

/// How long a test waits to be acknowledged (`ON_CALL_TEST_PAGE_ANSWER_WINDOW_IN_MINUTES`).
const ANSWER_WINDOW_MINUTES: i64 = 15;

/// The longest a test waits between two levels (`ON_CALL_TEST_PAGE_ESCALATION_WAIT_IN_MINUTES`).
const LONGEST_WAIT_MINUTES: i64 = 2;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TestPagePreviewRequest {
    #[serde(default, alias = "policyId")]
    on_call_duty_policy_id: Option<String>,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    record_kind: Option<String>,
    #[serde(default)]
    severity_id: Option<String>,
}

/// What the preview of one test is read with.
pub(super) struct TestPreview<'a> {
    state: &'a IncidentsDomainState,
    project_id: &'a str,
    /// Who looks at it. They see where their own messages go, and nobody else's.
    caller_id: &'a str,
    record_kind: &'a str,
    severity_id: Option<&'a str>,
    settings: ProjectReadinessSettings,
    has_own_twilio_for_sms: bool,
    has_own_twilio_for_calls: bool,
}

/// One person of a preview (`OnCallTestPagePreviewPerson`), and the channels of the messages
/// that they are sent.
#[derive(Debug, Clone)]
pub(super) struct PreviewedPerson {
    pub(super) shown: Map<String, Value>,
    pub(super) channels: Vec<String>,
}

/// What a test of a policy sends (`OnCallTestPagePreview`), and by which channels: by its first
/// level, and by every level that it reaches when it walks them.
#[derive(Debug, Clone)]
pub(super) struct PreviewedPolicy {
    pub(super) shown: Value,
    pub(super) first_channels: Vec<String>,
    pub(super) walk_channels: Vec<String>,
}

/// One level of a preview.
struct PreviewedLevel {
    people: Vec<Value>,
    channels: Vec<String>,
    not_paged: Vec<NotPaged>,
}

/// Reads the levels of one policy.
struct PolicyLevels<'a> {
    policy: &'a OnCallPolicyRecord,
    /// `None` for a store in memory, as tests have one: it knows who is paged, and no names.
    reader: Option<LevelReader<'a>>,
    /// Who was read already, however many levels page them.
    people: HashMap<String, PreviewedPerson>,
}

fn uuid_of_record(id: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(id)
        .map_err(|error| DomainError::Internal(format!("{id} is no ID of a record: {error}")))
}

fn messages_of(not_paged: &[NotPaged]) -> Vec<String> {
    not_paged.iter().map(NotPaged::message).collect()
}

fn codes_of(not_paged: &[NotPaged]) -> Vec<Value> {
    not_paged.iter().map(NotPaged::to_json).collect()
}

impl<'a> TestPreview<'a> {
    pub(super) async fn read(
        state: &'a IncidentsDomainState,
        project_id: &'a str,
        caller_id: &'a str,
        record_kind: &'a str,
        severity_id: Option<&'a str>,
    ) -> Result<Self, DomainError> {
        let (has_own_twilio_for_sms, has_own_twilio_for_calls) = state
            .oncall_store
            .get_project_own_twilio_defaults(project_id, &state.encryption_secret)
            .await?;
        Ok(Self {
            state,
            project_id,
            caller_id,
            record_kind,
            severity_id,
            settings: state
                .oncall_store
                .get_project_readiness_settings(project_id)
                .await?,
            has_own_twilio_for_sms,
            has_own_twilio_for_calls,
        })
    }

    /// One person's methods for the test's severity, in the order that a page reaches them, or
    /// the ones that the fallback picks when none of their rules can send it (`getPersonPreview`).
    /// Where it finds none, those of their rules are shown with why each sends nothing.
    pub(super) async fn person(&self, user_id: &str) -> Result<PreviewedPerson, DomainError> {
        let store = &self.state.oncall_store;
        let user_name = store
            .resolve_user_profiles(self.project_id, &[user_id.to_string()])
            .await?
            .remove(&user_id.to_lowercase())
            .and_then(|person| person.name.or(person.email))
            .unwrap_or_default();
        let rules = store
            .list_user_paging_rules_for_severity(
                self.project_id,
                user_id,
                self.record_kind,
                self.severity_id,
            )
            .await?;
        let is_sent_by_rules = rules
            .methods
            .iter()
            .any(|method| method.is_verified && is_channel_on(channel_of(method), &self.settings));
        let falls_back =
            !is_sent_by_rules && !rules.is_opted_out && self.settings.is_fallback_enabled;
        let has_nothing_left = falls_back && rules.fallback.is_empty();
        let is_fallback = falls_back && !has_nothing_left;
        let methods = if is_fallback {
            &rules.fallback
        } else {
            &rules.methods
        };
        let shows_addresses = user_id.eq_ignore_ascii_case(self.caller_id);
        let shown_methods: Vec<Value> = methods
            .iter()
            .map(|method| {
                let channel = channel_of(method);
                let mut shown = Map::new();
                shown.insert("channel".to_string(), json!(channel));
                if shows_addresses && !method.address.is_empty() {
                    shown.insert("address".to_string(), json!(method.address));
                }
                shown.insert(
                    "notifyAfterMinutes".to_string(),
                    json!(method.notify_after_minutes),
                );
                shown.insert("isVerified".to_string(), json!(method.is_verified));
                shown.insert(
                    "canAcknowledge".to_string(),
                    json!(can_acknowledge_test_page_channel(channel)),
                );
                if is_fallback {
                    shown.insert("isFallback".to_string(), json!(true));
                }
                Value::Object(shown)
            })
            .collect();
        let mut warnings = Vec::new();
        if !is_sent_by_rules {
            warnings.push(nothing_by_rules(&rules, &self.settings));
        }
        warnings.extend(method_warnings(&rules, &self.settings, has_nothing_left));
        let mut shown = Map::new();
        shown.insert("userId".to_string(), json!(user_id));
        shown.insert("userName".to_string(), json!(user_name));
        shown.insert("methods".to_string(), Value::Array(shown_methods));
        shown.insert("hasNoRule".to_string(), json!(!rules.has_rule));
        shown.insert("isOptedOut".to_string(), json!(rules.is_opted_out));
        shown.insert(
            "warnings".to_string(),
            warnings
                .iter()
                .map(|warning| warning["message"].clone())
                .collect(),
        );
        shown.insert("warningCodes".to_string(), Value::Array(warnings));
        Ok(PreviewedPerson {
            shown,
            channels: methods
                .iter()
                .filter(|method| method.is_verified)
                .map(|method| channel_of(method).to_string())
                .collect(),
        })
    }

    /// Whom the first level of a policy pages right now, and each level after it that a test
    /// which walks them all pages before it ends.
    pub(super) async fn policy(
        &self,
        policy: &OnCallPolicyRecord,
    ) -> Result<PreviewedPolicy, DomainError> {
        let rules = self
            .state
            .oncall_store
            .list_escalation_rules(&policy.id)
            .await?;
        let now = self.state.clock.now();
        let mut levels = PolicyLevels {
            policy,
            reader: match self.state.incidents_store.pg_pool() {
                Some(pool) => Some(LevelReader::new(
                    pool,
                    self.state,
                    uuid_of_record(self.project_id)?,
                    now,
                )),
                None => None,
            },
            people: HashMap::new(),
        };

        let mut later = rules.iter();
        let first = match later.next() {
            Some(rule) => self.level(&mut levels, rule, now).await?,
            None => PreviewedLevel {
                people: Vec::new(),
                channels: Vec::new(),
                not_paged: vec![NotPaged::PolicyHasNoLevels],
            },
        };
        let mut walk_channels = first.channels.clone();
        let mut walk_levels: Vec<Value> = Vec::new();
        let mut starts_after = 0;
        let mut pages_anybody = !first.people.is_empty();
        for (rule, before) in later.zip(&rules) {
            // A run moves past a level that pages nobody at once (`getOnCallTestPageWalkStart`).
            if pages_anybody {
                starts_after += before
                    .escalate_after_in_minutes
                    .clamp(0, LONGEST_WAIT_MINUTES);
            }
            if starts_after >= ANSWER_WINDOW_MINUTES {
                break;
            }
            let level = self.level(&mut levels, rule, now).await?;
            pages_anybody = !level.people.is_empty();
            walk_levels.push(json!({
                "order": rule.order,
                "startsAfterMinutes": starts_after,
                "people": level.people,
                "notPaged": messages_of(&level.not_paged),
                "notPagedCodes": codes_of(&level.not_paged),
            }));
            walk_channels.extend(level.channels);
        }

        let shown = json!({
            "kind": "Policy",
            "people": first.people,
            "notPaged": messages_of(&first.not_paged),
            "notPagedCodes": codes_of(&first.not_paged),
            "levelCount": rules.len(),
            "cost": self.cost(&first.channels),
            "walkUnreachedLevelCount": rules.len().saturating_sub(1 + walk_levels.len()),
            "walkLevels": walk_levels,
            "walkCost": self.cost(&walk_channels),
        });
        Ok(PreviewedPolicy {
            shown,
            first_channels: first.channels,
            walk_channels,
        })
    }

    async fn level(
        &self,
        levels: &mut PolicyLevels<'_>,
        rule: &EscalationRuleRecord,
        now: DateTime<Utc>,
    ) -> Result<PreviewedLevel, DomainError> {
        let level = match &mut levels.reader {
            Some(reader) => {
                reader
                    .read_level(
                        uuid_of_record(&levels.policy.id)?,
                        uuid_of_record(&rule.id)?,
                        i64::from(rule.order),
                    )
                    .await?
            }
            None => self.level_without_names(levels.policy, rule, now).await?,
        };
        let mut previewed = PreviewedLevel {
            people: Vec::new(),
            channels: Vec::new(),
            not_paged: level.not_paged,
        };
        for target in level.targets {
            let key = target.user_id.to_lowercase();
            let mut person = match levels.people.get(&key) {
                Some(known) => known.clone(),
                None => {
                    let read = self.person(&target.user_id).await?;
                    levels.people.insert(key, read.clone());
                    read
                }
            };
            if let Some(through) = target.reached_through {
                person
                    .shown
                    .insert("reachedThrough".to_string(), json!(through.text()));
                person
                    .shown
                    .insert("reachedThroughCode".to_string(), through.to_json());
            }
            previewed.people.push(Value::Object(person.shown));
            previewed.channels.extend(person.channels);
        }
        Ok(previewed)
    }

    async fn level_without_names(
        &self,
        policy: &OnCallPolicyRecord,
        rule: &EscalationRuleRecord,
        now: DateTime<Utc>,
    ) -> Result<Level, DomainError> {
        let overrides: Vec<UserOverrideRecord> = self
            .state
            .oncall_store
            .list_overrides(self.project_id)
            .await?
            .into_iter()
            .map(|stored| stored.record)
            .collect();
        let (paged, _) = self
            .state
            .escalation_engine
            .resolve_rule_targets(policy, rule, &overrides, &HashSet::new(), now)
            .await?;
        Ok(Level {
            not_paged: if paged.is_empty() {
                vec![NotPaged::LevelNamesNobody(i64::from(rule.order))]
            } else {
                Vec::new()
            },
            targets: paged
                .into_iter()
                .map(|user_id| LevelTarget {
                    user_id,
                    reached_through: None,
                })
                .collect(),
        })
    }

    /// What messages by these channels cost the project (`getOnCallTestPageCost`): none on a
    /// channel that the project has off, which are not sent. OneUptime Cloud takes them from the
    /// project's balance, except the SMS and calls of its own Twilio account.
    pub(super) fn cost(&self, channels: &[String]) -> Value {
        let count = |channel: &str, is_on: bool| {
            if is_on {
                channels.iter().filter(|sent| *sent == channel).count() as u64
            } else {
                0
            }
        };
        let sms_count = count("SMS", self.settings.enable_sms_notifications);
        let call_count = count("Call", self.settings.enable_call_notifications);
        let whatsapp_count = count("WhatsApp", self.settings.enable_whatsapp_notifications);
        let telegram_count = count("Telegram", self.settings.enable_telegram_notifications);

        let is_billed = self.state.is_billing_enabled();
        let paid = |count: u64, pays_itself: bool| {
            if is_billed && !pays_itself {
                count
            } else {
                0
            }
        };
        let paid_sms = paid(sms_count, self.has_own_twilio_for_sms);
        let paid_call = paid(call_count, self.has_own_twilio_for_calls);
        let paid_whatsapp = paid(whatsapp_count, false);
        let paid_telegram = paid(telegram_count, false);
        let is_paid = paid_sms + paid_call + paid_whatsapp + paid_telegram > 0;

        let mut cost = json!({
            "isPaid": is_paid,
            "smsCount": sms_count,
            "callCount": call_count,
            "whatsAppCount": whatsapp_count,
            "telegramCount": telegram_count,
            "paidSmsCount": paid_sms,
            "paidCallCount": paid_call,
            "paidWhatsAppCount": paid_whatsapp,
            "paidTelegramCount": paid_telegram,
        });
        if is_paid {
            let env = EnvSource::from_process_env().unwrap_or_default();
            // A test call is a short one: a minute.
            let estimate = [
                (paid_sms, "SMS_DEFAULT_COST_IN_CENTS"),
                (paid_call, "CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE"),
                (paid_whatsapp, "WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS"),
                (paid_telegram, "TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS"),
            ]
            .into_iter()
            .map(|(count, price)| count.saturating_mul(read_price_cents(&env, price)))
            .fold(0, u64::saturating_add);
            if estimate > 0 {
                cost["estimatedCostInUSDCents"] = json!(estimate);
            }
        }
        cost
    }
}

fn read_price_cents(env: &EnvSource, key: &str) -> u64 {
    let mut warnings = Vec::new();
    let val = env.parse_int(key, 0, Some(0), None, &mut warnings);
    u64::try_from(val).unwrap_or(0)
}

fn channel_of(method: &TestPagePreviewRuleMethod) -> &str {
    canonical_page_channel(&method.channel).unwrap_or(method.channel.as_str())
}

/// What the dialog warns about somebody none of whose rules can send the test, as a code with its
/// English sentence (`getPreviewWarningCodes`).
fn nothing_by_rules(rules: &TestPageUserPagingRules, settings: &ProjectReadinessSettings) -> Value {
    if rules.is_opted_out {
        return json!({
            "code": "OptedOut",
            "message": "Opted out of pages of this severity, so the test sends nothing.",
        });
    }
    let mut channels: Vec<&str> = Vec::new();
    for method in &rules.methods {
        let channel = channel_of(method);
        if !channels.contains(&channel) {
            channels.push(channel);
        }
    }
    if !channels.is_empty() {
        let (why, rules_do) = if rules.methods.iter().all(|method| method.is_verified) {
            ("ChannelsOff", "goes through a channel that is off")
        } else {
            ("UnusableMethods", "names a method that cannot be used")
        };
        let (ending, becomes) = if !settings.is_fallback_enabled {
            (
                "NoFallback",
                "and this project does not fall back to verified methods, so nothing is sent.",
            )
        } else if rules.fallback.is_empty() {
            (
                "NothingToFallBackTo",
                "and no other verified method can be used instead, so nothing is sent.",
            )
        } else {
            (
                "FallsBack",
                "so their other verified methods are used instead.",
            )
        };
        return json!({
            "code": format!("{why}{ending}"),
            "channels": channels,
            "message": format!("Every on-call rule for this severity {rules_do} ({}), {becomes}", channels.join(", ")),
        });
    }
    let (code, message) = match rules.fallback.len() {
        _ if !settings.is_fallback_enabled => (
            "NoRuleNoFallback",
            "No on-call rule covers this severity, and this project does not fall back to verified methods: the test sends nothing.",
        ),
        0 => (
            "NoRuleNothingToFallBackTo",
            "No on-call rule covers this severity, and no verified method can be used instead: the test sends nothing.",
        ),
        1 => (
            "NoRuleFallsBackToListed",
            "No on-call rule covers this severity: like a real page, the test falls back to the method above.",
        ),
        _ => (
            "NoRuleFallsBackToListed",
            "No on-call rule covers this severity: like a real page, the test falls back to the methods above.",
        ),
    };
    json!({ "code": code, "message": message })
}

/// What the dialog warns about the methods of somebody's rules, and about all of theirs when the
/// fallback `has_nothing_left` to pick: that their channel is off, or that they are not verified.
fn method_warnings(
    rules: &TestPageUserPagingRules,
    settings: &ProjectReadinessSettings,
    has_nothing_left: bool,
) -> Vec<Value> {
    let mut warnings = Vec::new();
    for (channel, message) in [
        ("Push", PUSH_TURNED_OFF_MESSAGE.to_string()),
        (
            "SMS",
            CannotSend::ChannelOff.message(PaidMessagingChannel::Sms),
        ),
        (
            "Call",
            CannotSend::ChannelOff.message(PaidMessagingChannel::Call),
        ),
        (
            "WhatsApp",
            CannotSend::ChannelOff.message(PaidMessagingChannel::WhatsApp),
        ),
        (
            "Telegram",
            CannotSend::ChannelOff.message(PaidMessagingChannel::Telegram),
        ),
    ] {
        let is_wanted = rules
            .methods
            .iter()
            .any(|method| channel_of(method) == channel)
            || (has_nothing_left && rules.verified_channels.iter().any(|on| on == channel));
        if is_wanted && !is_channel_on(channel, settings) {
            warnings.push(json!({
                "code": "ChannelOff",
                "channel": channel,
                "message": message,
            }));
        }
    }

    for method in rules.methods.iter().filter(|method| !method.is_verified) {
        let channel = channel_of(method);
        let message = if channel == "Custom Channel" {
            "This custom channel is turned off, so the test can't use it.".to_string()
        } else {
            format!("This {channel} method is not verified, so the test can't use it.")
        };
        warnings.push(json!({
            "code": "MethodNotVerified",
            "channel": channel,
            "message": message,
        }));
    }
    warnings
}

pub(super) async fn test_page_preview(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<TestPagePreviewRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let record_kind = parse_test_page_record_kind(body.record_kind.as_deref())?;
    let severity_id = validate_test_page_severity(
        &state,
        &project_id,
        record_kind,
        body.severity_id.as_deref(),
    )
    .await?;
    let test = TestPreview::read(
        &state,
        &project_id,
        &caller_id,
        record_kind,
        severity_id.as_deref(),
    )
    .await?;

    if let Some(policy_id) = body.on_call_duty_policy_id.as_deref() {
        let policy_id = parse_uuid(policy_id, "Invalid policy ID.")?;
        let policy = policy_to_test(
            &state,
            &props,
            &project_id,
            &policy_id,
            TEST_POLICY_NOT_ALLOWED,
        )
        .await?;
        return Ok(json_no_cache(&test.policy(&policy).await?.shown));
    }

    let user_id = match body.user_id.as_deref() {
        Some(raw) => parse_uuid(raw, "Invalid user ID.")?,
        None => caller_id.clone(),
    };
    let is_self = user_id.eq_ignore_ascii_case(&caller_id);
    if !is_self {
        assert_may_act_on_member(&props, &project_id)?;
    }
    assert_target_is_project_member(&state, &project_id, &user_id).await?;
    let person = test.person(&user_id).await?;
    Ok(json_no_cache(&json!({
        "kind": if is_self { "Self" } else { "Member" },
        "people": [person.shown],
        "notPaged": [],
        "notPagedCodes": [],
        "cost": test.cost(&person.channels),
    })))
}
