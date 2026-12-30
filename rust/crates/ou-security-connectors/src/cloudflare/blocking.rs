//! Checking whether a Cloudflare API token can enforce a project's blocklist
//! (`CloudflareBlocking.ts` & `Types/SecurityBlocklist/CloudflareBlocking.ts`, #10343, #10894):
//!
//! - `read_account`: reads the zones, account lists, and each zone's custom ruleset without
//!   writing anything.
//! - `choose_blocking_mechanisms`: picks IP Lists + custom rules vs IP Access Rules for Block and
//!   Challenge (Block first), honoring plan limits and already-owned OneUptime lists/rules.
//! - `check_write_access`: probes the write permissions needed by the chosen mechanisms (without
//!   creating anything) and, when both actions use lists, checks ASN IP Access Rules permission as
//!   an advisory warning.
//! - `is_blocking_ready`: true when checks ran and every check passed, allowing an advisory check
//!   (`blocking-asn-access-rules`) to warn.

pub use super::client::{
    is_busy_error_message, is_limit_message as is_limit_error_message, API as CLOUDFLARE_API_BASE,
    CUSTOM_RULES_PHASE,
};
use super::client::{
    CloudflareClient, CloudflareList, CloudflareRule, CloudflareRuleset, FailureKind, WriteAccess,
    WriteProbe, Zone,
};
use crate::{CheckStatus, ConnectorCheck};
use ou_security::log_parsers::js::js_trim;
use std::collections::HashMap;
use std::time::Instant;

/// Maximum pages of zones listed for one Cloudflare account.
pub const MAX_ZONE_PAGES: u64 = 4;

/// Token permission label required to edit Cloudflare account IP lists.
pub const LIST_EDIT_PERMISSION: &str = "Account > Account Filter Lists > Edit";
/// Token permission label required to edit Cloudflare zone custom rules.
pub const WAF_EDIT_PERMISSION: &str = "Zone > Zone WAF > Edit";
/// Token permission label required to edit Cloudflare account IP Access Rules.
pub const ACCESS_RULES_EDIT_PERMISSION: &str = "Account > Account Firewall Access Rules > Edit";

/// Prefix placed at the start of every OneUptime-managed Cloudflare list description.
pub const LIST_DESCRIPTION_START: &str = "Managed by OneUptime project ";

/// Advisory check key: Campaigns' Challenge This Network uses IP Access Rules even when blocks and
/// challenges use IP lists (`CLOUDFLARE_BLOCKING_ASN_CHECK_KEY`).
pub const CLOUDFLARE_BLOCKING_ASN_CHECK_KEY: &str = "blocking-asn-access-rules";

const CHECK_UNREADABLE: (&str, &str) = ("blocking-setup", "Read what blocking needs");
const CHECK_SETUP: (&str, &str) = ("blocking-setup", "How blocking is set up");
const CHECK_LISTS: (&str, &str) = ("blocking-lists", "Edit the lists");
const CHECK_RULES: (&str, &str) = ("blocking-rules", "Edit custom rules in each zone");
const CHECK_ACCESS_RULES: (&str, &str) = ("blocking-access-rules", "Edit IP Access Rules");
const CHECK_ASN_CHALLENGES: (&str, &str) = (
    CLOUDFLARE_BLOCKING_ASN_CHECK_KEY,
    "Challenge a network by its ASN",
);

/// Address actions enforced at Cloudflare (`SECURITY_BLOCK_ADDRESS_ACTIONS`), Block first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressAction {
    Block,
    Challenge,
}

const ADDRESS_ACTIONS: [AddressAction; 2] = [AddressAction::Block, AddressAction::Challenge];

impl AddressAction {
    const fn list_name(self) -> &'static str {
        match self {
            Self::Block => "oneuptime_block",
            Self::Challenge => "oneuptime_challenge",
        }
    }

    const fn rule_ref(self) -> &'static str {
        match self {
            Self::Block => "oneuptime_blocklist_block",
            Self::Challenge => "oneuptime_blocklist_challenge",
        }
    }

    const fn plural_label(self) -> &'static str {
        match self {
            Self::Block => "Blocks",
            Self::Challenge => "Challenges",
        }
    }
}

/// Cloudflare zone/account plan (`CloudflarePlan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CloudflarePlan {
    Free,
    Pro,
    Business,
    Enterprise,
}

impl CloudflarePlan {
    pub fn read(legacy_id: &str) -> Self {
        match js_trim(legacy_id).to_lowercase().as_str() {
            "pro" => Self::Pro,
            "business" => Self::Business,
            "enterprise" => Self::Enterprise,
            _ => Self::Free,
        }
    }

    pub const fn list_limit(self) -> usize {
        match self {
            Self::Free => 1,
            Self::Pro | Self::Business => 10,
            Self::Enterprise => 1000,
        }
    }

    /// Maximum items allowed across custom IP lists on this Cloudflare plan.
    pub const fn list_items_limit(self) -> usize {
        match self {
            Self::Free | Self::Pro | Self::Business => 10_000,
            Self::Enterprise => 500_000,
        }
    }

    pub const fn custom_rules_per_zone(self) -> usize {
        match self {
            Self::Free => 5,
            Self::Pro => 20,
            Self::Business => 100,
            Self::Enterprise => 1000,
        }
    }
}

/// Enforcement mechanism chosen for an action (`CloudflareBlockingMechanism`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockingMechanism {
    List,
    AccessRules,
}

/// Why an action falls back to IP Access Rules (`CloudflareAccessRulesReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessRulesReason {
    NoListLeft,
    NoRuleLeft,
}

/// Chosen mechanism and why (`CloudflareMechanismChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MechanismChoice {
    pub mechanism: BlockingMechanism,
    pub reason: Option<AccessRulesReason>,
    pub lists: Option<usize>,
    pub zone_name: Option<String>,
    pub rules_used: Option<usize>,
    pub rules_limit: Option<usize>,
}

/// Room remaining in one zone's custom rules phase (`CloudflareZoneRoom`).
#[derive(Debug, Clone)]
pub struct ZoneRoom {
    pub id: String,
    pub name: String,
    pub plan: CloudflarePlan,
    pub rule_count: usize,
    pub one_uptime_rules: Vec<AddressAction>,
}

/// Scope of blocking for a Cloudflare connection (`CloudflareBlockingScope`).
#[derive(Debug, Clone)]
pub struct BlockingScope<'a> {
    pub project_id: &'a str,
    pub account_id: &'a str,
    pub read_zone_ids: &'a [String],
    pub block_zone_ids: &'a [String],
}

/// Result of checking write access for Cloudflare blocking (`CloudflareBlockingCheckResult`).
#[derive(Debug, Clone)]
pub struct BlockingCheckResult {
    /// True when checks ran and every non-advisory check passed.
    pub is_ready: bool,
    /// Ordered diagnostic checks.
    pub checks: Vec<ConnectorCheck>,
}

struct ZoneReading {
    zone: Zone,
    plan: CloudflarePlan,
    ruleset: Option<CloudflareRuleset>,
    one_uptime_rules: HashMap<AddressAction, CloudflareRule>,
}

struct AccountReading {
    plan: CloudflarePlan,
    zones: Vec<ZoneReading>,
    missing_zone_ids: Vec<String>,
    lists: HashMap<AddressAction, CloudflareList>,
    foreign_list_names: Vec<String>,
    customer_list_count: usize,
}

struct ReadAccountError {
    message: String,
    is_permission: bool,
}

/// Project ID parsed from a OneUptime-managed list's description (`readCloudflareBlockListProjectId`).
pub fn read_list_project_id(description: &str) -> Option<String> {
    let text = js_trim(description);
    let rest = text.strip_prefix(LIST_DESCRIPTION_START)?;
    let id = js_trim(rest.split(':').next().unwrap_or("")).to_lowercase();
    let bytes = id.as_bytes();
    let is_uuid = bytes.len() == 36
        && bytes.iter().enumerate().all(|(idx, &b)| {
            if matches!(idx, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        });
    is_uuid.then_some(id)
}

/// Whether blocking may be turned on (`isCloudflareBlockingReady`): at least one check ran, every
/// check passed, and an advisory check (`blocking-asn-access-rules`) may warn.
pub fn is_blocking_ready(checks: &[ConnectorCheck]) -> bool {
    !checks.is_empty()
        && checks.iter().all(|check| {
            check.status == CheckStatus::Pass
                || (check.key == CLOUDFLARE_BLOCKING_ASN_CHECK_KEY
                    && check.status == CheckStatus::Warn)
        })
}

/// Picks IP list vs IP Access Rules for Block and Challenge (`chooseCloudflareBlockingMechanisms`).
pub fn choose_blocking_mechanisms(
    plan: CloudflarePlan,
    customer_list_count: usize,
    one_uptime_lists: &[AddressAction],
    zones: &[ZoneRoom],
) -> HashMap<AddressAction, MechanismChoice> {
    let list_limit = plan.list_limit();
    let mut lists_left = list_limit
        .saturating_sub(customer_list_count)
        .saturating_sub(one_uptime_lists.len());
    let mut rules_left: HashMap<&str, usize> = zones
        .iter()
        .map(|zone| {
            (
                zone.id.as_str(),
                zone.plan
                    .custom_rules_per_zone()
                    .saturating_sub(zone.rule_count),
            )
        })
        .collect();

    let mut choices = HashMap::new();
    for action in ADDRESS_ACTIONS {
        let has_list = one_uptime_lists.contains(&action);
        if !has_list && lists_left == 0 {
            choices.insert(
                action,
                MechanismChoice {
                    mechanism: BlockingMechanism::AccessRules,
                    reason: Some(AccessRulesReason::NoListLeft),
                    lists: Some(list_limit),
                    zone_name: None,
                    rules_used: None,
                    rules_limit: None,
                },
            );
            continue;
        }
        let full_zone = zones.iter().find(|zone| {
            !zone.one_uptime_rules.contains(&action)
                && rules_left.get(zone.id.as_str()).copied().unwrap_or(0) == 0
        });
        if let Some(full_zone) = full_zone {
            choices.insert(
                action,
                MechanismChoice {
                    mechanism: BlockingMechanism::AccessRules,
                    reason: Some(AccessRulesReason::NoRuleLeft),
                    lists: None,
                    zone_name: Some(full_zone.name.clone()),
                    rules_used: Some(full_zone.rule_count),
                    rules_limit: Some(full_zone.plan.custom_rules_per_zone()),
                },
            );
            continue;
        }
        if !has_list {
            lists_left = lists_left.saturating_sub(1);
        }
        for zone in zones {
            if !zone.one_uptime_rules.contains(&action) {
                if let Some(left) = rules_left.get_mut(zone.id.as_str()) {
                    *left = left.saturating_sub(1);
                }
            }
        }
        choices.insert(
            action,
            MechanismChoice {
                mechanism: BlockingMechanism::List,
                reason: None,
                lists: None,
                zone_name: None,
                rules_used: None,
                rules_limit: None,
            },
        );
    }
    choices
}

async fn read_account(
    client: &CloudflareClient,
    scope: &BlockingScope<'_>,
) -> Result<AccountReading, ReadAccountError> {
    let all_zones = client
        .zones(scope.account_id, MAX_ZONE_PAGES)
        .await
        .map_err(|failure| ReadAccountError {
            message: failure.error.message().to_owned(),
            is_permission: failure.kind == FailureKind::MissingPermission,
        })?;
    let active: Vec<Zone> = all_zones
        .iter()
        .filter(|zone| zone.status.is_empty() || zone.status == "active")
        .cloned()
        .collect();
    let read: Vec<Zone> = if scope.read_zone_ids.is_empty() {
        active
    } else {
        active
            .into_iter()
            .filter(|zone| scope.read_zone_ids.iter().any(|id| id == &zone.id))
            .collect()
    };
    let chosen: Vec<Zone> = if scope.block_zone_ids.is_empty() {
        read
    } else {
        read.into_iter()
            .filter(|zone| scope.block_zone_ids.iter().any(|id| id == &zone.id))
            .collect()
    };
    let missing_zone_ids: Vec<String> = scope
        .block_zone_ids
        .iter()
        .filter(|id| !chosen.iter().any(|zone| &zone.id == *id))
        .cloned()
        .collect();

    let lists = client
        .list_lists(scope.account_id)
        .await
        .map_err(|failure| {
            if failure.kind == FailureKind::MissingPermission {
                ReadAccountError {
                    message: format!(
                        "The API token cannot read the account's lists: give it {LIST_EDIT_PERMISSION}. {}",
                        failure.error.message()
                    ),
                    is_permission: false,
                }
            } else {
                ReadAccountError {
                    message: failure.error.message().to_owned(),
                    is_permission: false,
                }
            }
        })?;

    let project_lower = scope.project_id.to_lowercase();
    let mut one_uptime_lists = HashMap::new();
    let mut foreign_list_names = Vec::new();
    let mut customer_list_count = 0;

    for list in lists {
        let Some(action) = ADDRESS_ACTIONS
            .into_iter()
            .find(|action| action.list_name() == list.name)
        else {
            customer_list_count += 1;
            continue;
        };
        if read_list_project_id(&list.description).as_deref() != Some(project_lower.as_str()) {
            foreign_list_names.push(list.name);
            customer_list_count += 1;
            continue;
        }
        one_uptime_lists.insert(action, list);
    }

    let mut zones = Vec::with_capacity(chosen.len());
    for zone in chosen {
        let ruleset = client
            .get_custom_rules_entrypoint(&zone.id)
            .await
            .map_err(|failure| {
                if failure.kind == FailureKind::MissingPermission {
                    ReadAccountError {
                        message: format!(
                            "The API token cannot read the custom rules of {}: give it {WAF_EDIT_PERMISSION} on that zone. {}",
                            zone.name,
                            failure.error.message()
                        ),
                        is_permission: false,
                    }
                } else {
                    ReadAccountError {
                        message: failure.error.message().to_owned(),
                        is_permission: false,
                    }
                }
            })?;
        let mut one_uptime_rules = HashMap::new();
        if let Some(ruleset) = &ruleset {
            for rule in &ruleset.rules {
                if let Some(action) = ADDRESS_ACTIONS
                    .into_iter()
                    .find(|action| action.rule_ref() == rule.r#ref)
                {
                    one_uptime_rules.insert(action, rule.clone());
                }
            }
        }
        let plan = CloudflarePlan::read(&zone.plan_legacy_id);
        zones.push(ZoneReading {
            zone,
            plan,
            ruleset,
            one_uptime_rules,
        });
    }

    let plan = all_zones
        .iter()
        .map(|zone| CloudflarePlan::read(&zone.plan_legacy_id))
        .max()
        .unwrap_or(CloudflarePlan::Free);

    Ok(AccountReading {
        plan,
        zones,
        missing_zone_ids,
        lists: one_uptime_lists,
        foreign_list_names,
        customer_list_count,
    })
}

fn describe_setup_plan(
    reading: &AccountReading,
    mechanisms: &HashMap<AddressAction, MechanismChoice>,
) -> String {
    let mut sentences = Vec::new();
    if !reading.foreign_list_names.is_empty() {
        sentences.push(format!(
            "{} already exists in this account, made by another OneUptime project or a person.",
            reading.foreign_list_names.join(" and ")
        ));
    }
    if !reading.missing_zone_ids.is_empty() {
        let count = if reading.missing_zone_ids.len() == 1 {
            "one of the zones".to_owned()
        } else {
            format!("{} of the zones", reading.missing_zone_ids.len())
        };
        sentences.push(format!(
            "The token no longer reads {count} chosen to block in."
        ));
    }
    for action in ADDRESS_ACTIONS {
        let Some(choice) = mechanisms.get(&action) else {
            continue;
        };
        let what = action.plural_label();
        if choice.mechanism == BlockingMechanism::List {
            sentences.push(format!(
                "{what} go to the list {}, with a custom rule in each zone.",
                action.list_name()
            ));
            continue;
        }
        let sentence = match choice.reason {
            Some(AccessRulesReason::NoRuleLeft) => format!(
                "{what} go to IP Access Rules: {} uses {} of its {} custom rules.",
                choice.zone_name.as_deref().unwrap_or_default(),
                choice.rules_used.unwrap_or(0),
                choice.rules_limit.unwrap_or(0)
            ),
            _ => {
                let lists = choice.lists.unwrap_or(0);
                let list_words = if lists == 1 {
                    "one list".to_owned()
                } else {
                    format!("{lists} lists")
                };
                format!(
                    "{what} go to IP Access Rules: the account's plan has {list_words}, and none is left."
                )
            }
        };
        sentences.push(sentence);
    }
    let taken = ADDRESS_ACTIONS
        .iter()
        .filter(|action| {
            mechanisms
                .get(action)
                .is_some_and(|c| c.mechanism == BlockingMechanism::List)
        })
        .count();
    if taken > 0 {
        let rule_words = if taken == 1 {
            "rule takes 1".to_owned()
        } else {
            format!("rules take {taken}")
        };
        for zone in &reading.zones {
            if zone.plan == CloudflarePlan::Free {
                sentences.push(format!(
                    "On {}'s Free plan, OneUptime's {rule_words} of its {} custom rules.",
                    zone.zone.name,
                    CloudflarePlan::Free.custom_rules_per_zone()
                ));
            }
        }
    }
    sentences.join(" ")
}

async fn probe_check(
    client: &CloudflareClient,
    step: (&str, &str),
    permission: &str,
    probe: WriteProbe<'_>,
    pass_message: String,
) -> ConnectorCheck {
    let started = Instant::now();
    match client.probe_write_access(probe).await {
        Ok(WriteAccess::Granted) => {
            ConnectorCheck::new(step.0, step.1, CheckStatus::Pass, started, pass_message)
        }
        Ok(WriteAccess::Missing) => ConnectorCheck::new(
            step.0,
            step.1,
            CheckStatus::Fail,
            started,
            format!("The API token lacks {permission}."),
        )
        .with_remediation(format!(
            "Edit the token in Cloudflare and add {permission}, or paste a new token that has it."
        )),
        Err(failure) => ConnectorCheck::new(
            step.0,
            step.1,
            CheckStatus::Warn,
            started,
            format!(
                "OneUptime could not tell whether the API token has {permission}: {}",
                failure.error.message()
            ),
        )
        .with_remediation("Test again in a few minutes."),
    }
}

async fn check_asn_challenges(client: &CloudflareClient, account_id: &str) -> ConnectorCheck {
    let started = Instant::now();
    match client
        .probe_write_access(WriteProbe::AccessRules { account_id })
        .await
    {
        Ok(WriteAccess::Granted) => ConnectorCheck::new(
            CHECK_ASN_CHALLENGES.0,
            CHECK_ASN_CHALLENGES.1,
            CheckStatus::Pass,
            started,
            format!(
                "The API token can challenge a whole network by its ASN from Campaigns ({ACCESS_RULES_EDIT_PERMISSION})."
            ),
        ),
        Ok(WriteAccess::Missing) => ConnectorCheck::new(
            CHECK_ASN_CHALLENGES.0,
            CHECK_ASN_CHALLENGES.1,
            CheckStatus::Warn,
            started,
            format!(
                "Challenging a network by its ASN needs {ACCESS_RULES_EDIT_PERMISSION}, which the API token lacks. Blocking works without it: only Challenge This Network on Campaigns fails."
            ),
        )
        .with_remediation(format!(
            "To challenge networks by their ASN, edit the token in Cloudflare and add {ACCESS_RULES_EDIT_PERMISSION}, or paste a new token that has it."
        )),
        Err(failure) => ConnectorCheck::new(
            CHECK_ASN_CHALLENGES.0,
            CHECK_ASN_CHALLENGES.1,
            CheckStatus::Warn,
            started,
            format!(
                "OneUptime could not tell whether the API token can challenge a network by its ASN ({ACCESS_RULES_EDIT_PERMISSION}): {}",
                failure.error.message()
            ),
        )
        .with_remediation("Test again in a few minutes."),
    }
}

/// Checks how blocking would be set up and whether the token holds the write permissions it needs
/// (`CloudflareBlocking.checkWriteAccess`).
pub(super) async fn check_write_access(
    client: &CloudflareClient,
    scope: &BlockingScope<'_>,
) -> BlockingCheckResult {
    let mut checks = Vec::new();
    let started = Instant::now();
    let reading = match read_account(client, scope).await {
        Ok(reading) => reading,
        Err(error) => {
            let remediation = if error.is_permission {
                format!(
                    "Give the token {LIST_EDIT_PERMISSION}, and {WAF_EDIT_PERMISSION} on each zone to block in."
                )
            } else {
                "Test again in a few minutes.".to_owned()
            };
            checks.push(
                ConnectorCheck::new(
                    CHECK_UNREADABLE.0,
                    CHECK_UNREADABLE.1,
                    CheckStatus::Fail,
                    started,
                    error.message,
                )
                .with_remediation(remediation),
            );
            return BlockingCheckResult {
                is_ready: false,
                checks,
            };
        }
    };

    let one_uptime_lists: Vec<AddressAction> = ADDRESS_ACTIONS
        .into_iter()
        .filter(|action| reading.lists.contains_key(action))
        .collect();
    let rooms: Vec<ZoneRoom> = reading
        .zones
        .iter()
        .map(|zone| ZoneRoom {
            id: zone.zone.id.clone(),
            name: zone.zone.name.clone(),
            plan: zone.plan,
            rule_count: zone.ruleset.as_ref().map_or(0, |rs| rs.rules.len()),
            one_uptime_rules: ADDRESS_ACTIONS
                .into_iter()
                .filter(|action| zone.one_uptime_rules.contains_key(action))
                .collect(),
        })
        .collect();
    let mechanisms = choose_blocking_mechanisms(
        reading.plan,
        reading.customer_list_count,
        &one_uptime_lists,
        &rooms,
    );
    let uses_lists = ADDRESS_ACTIONS.iter().any(|action| {
        mechanisms
            .get(action)
            .is_some_and(|choice| choice.mechanism == BlockingMechanism::List)
    });
    let uses_access_rules = ADDRESS_ACTIONS.iter().any(|action| {
        mechanisms
            .get(action)
            .is_some_and(|choice| choice.mechanism == BlockingMechanism::AccessRules)
    });

    let setup_status =
        if !reading.foreign_list_names.is_empty() || !reading.missing_zone_ids.is_empty() {
            CheckStatus::Fail
        } else {
            CheckStatus::Pass
        };
    let mut setup_check = ConnectorCheck::new(
        CHECK_SETUP.0,
        CHECK_SETUP.1,
        setup_status,
        started,
        describe_setup_plan(&reading, &mechanisms),
    );
    if !reading.foreign_list_names.is_empty() {
        setup_check = setup_check.with_remediation(format!(
            "OneUptime never changes a list it did not make for this project. Rename or delete {} in Cloudflare, or turn blocking off in the project that made it.",
            reading.foreign_list_names.join(" and ")
        ));
    } else if !reading.missing_zone_ids.is_empty() {
        setup_check = setup_check.with_remediation(
            "Choose the zones to block in again: the token no longer reads some of them.",
        );
    }
    checks.push(setup_check);

    if uses_lists {
        checks.push(
            probe_check(
                client,
                CHECK_LISTS,
                LIST_EDIT_PERMISSION,
                WriteProbe::Lists {
                    account_id: scope.account_id,
                },
                format!(
                    "The API token can make and change OneUptime's lists ({LIST_EDIT_PERMISSION})."
                ),
            )
            .await,
        );

        let started = Instant::now();
        let mut missing = Vec::new();
        let mut unknown = Vec::new();
        for zone in &reading.zones {
            match client
                .probe_write_access(WriteProbe::Rules {
                    zone_id: &zone.zone.id,
                    ruleset_id: zone.ruleset.as_ref().map(|rs| rs.id.as_str()),
                })
                .await
            {
                Ok(WriteAccess::Granted) => {}
                Ok(WriteAccess::Missing) => missing.push(zone.zone.name.clone()),
                Err(_) => unknown.push(zone.zone.name.clone()),
            }
        }
        let (status, message) = if !missing.is_empty() {
            (
                CheckStatus::Fail,
                format!(
                    "The API token cannot change the custom rules of {}: it lacks {WAF_EDIT_PERMISSION} there.",
                    missing.join(", ")
                ),
            )
        } else if !unknown.is_empty() {
            (
                CheckStatus::Warn,
                format!(
                    "OneUptime could not tell whether the API token can change the custom rules of {}. Test again in a few minutes.",
                    unknown.join(", ")
                ),
            )
        } else {
            let which = if reading.zones.len() == 1 {
                "the zone".to_owned()
            } else {
                format!("all {} zones", reading.zones.len())
            };
            (
                CheckStatus::Pass,
                format!(
                    "The API token can add OneUptime's rules in {which} ({WAF_EDIT_PERMISSION})."
                ),
            )
        };
        let mut rules_check =
            ConnectorCheck::new(CHECK_RULES.0, CHECK_RULES.1, status, started, message);
        if !missing.is_empty() {
            let zones_word = if missing.len() == 1 {
                "this zone"
            } else {
                "these zones"
            };
            rules_check = rules_check.with_remediation(format!(
                "Edit the token in Cloudflare and give it {WAF_EDIT_PERMISSION} on {zones_word}, or choose only the zones it can change."
            ));
        }
        checks.push(rules_check);
    }

    if uses_access_rules {
        checks.push(
            probe_check(
                client,
                CHECK_ACCESS_RULES,
                ACCESS_RULES_EDIT_PERMISSION,
                WriteProbe::AccessRules {
                    account_id: scope.account_id,
                },
                format!(
                    "The API token can add and remove IP Access Rules ({ACCESS_RULES_EDIT_PERMISSION}), and so challenge a network by its ASN from Campaigns."
                ),
            )
            .await,
        );
    } else {
        checks.push(check_asn_challenges(client, scope.account_id).await);
    }

    let is_ready = is_blocking_ready(&checks);
    BlockingCheckResult { is_ready, checks }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_plan_picks_list_for_block_and_access_rules_for_challenge() {
        let zones = vec![ZoneRoom {
            id: "z1".to_owned(),
            name: "example.com".to_owned(),
            plan: CloudflarePlan::Free,
            rule_count: 1,
            one_uptime_rules: vec![],
        }];
        let chosen = choose_blocking_mechanisms(CloudflarePlan::Free, 0, &[], &zones);
        assert_eq!(
            chosen[&AddressAction::Block].mechanism,
            BlockingMechanism::List
        );
        assert_eq!(
            chosen[&AddressAction::Challenge].mechanism,
            BlockingMechanism::AccessRules
        );
        assert_eq!(
            chosen[&AddressAction::Challenge].reason,
            Some(AccessRulesReason::NoListLeft)
        );
    }

    #[test]
    fn pro_plan_picks_lists_for_both_unless_a_zone_is_out_of_rules() {
        let full_zone = vec![ZoneRoom {
            id: "z1".to_owned(),
            name: "full.example.com".to_owned(),
            plan: CloudflarePlan::Free,
            rule_count: 5,
            one_uptime_rules: vec![],
        }];
        let chosen = choose_blocking_mechanisms(CloudflarePlan::Pro, 0, &[], &full_zone);
        assert_eq!(
            chosen[&AddressAction::Block].reason,
            Some(AccessRulesReason::NoRuleLeft)
        );
        assert_eq!(
            chosen[&AddressAction::Block].zone_name.as_deref(),
            Some("full.example.com")
        );
    }

    #[test]
    fn advisory_asn_warning_still_allows_turning_blocking_on() {
        let started = Instant::now();
        let checks = vec![
            ConnectorCheck::new("blocking-setup", "Setup", CheckStatus::Pass, started, "ok"),
            ConnectorCheck::new("blocking-lists", "Lists", CheckStatus::Pass, started, "ok"),
            ConnectorCheck::new("blocking-rules", "Rules", CheckStatus::Pass, started, "ok"),
            ConnectorCheck::new(
                CLOUDFLARE_BLOCKING_ASN_CHECK_KEY,
                "ASN",
                CheckStatus::Warn,
                started,
                "warn",
            ),
        ];
        assert!(is_blocking_ready(&checks));

        let mut with_fail = checks.clone();
        with_fail[3].status = CheckStatus::Fail;
        assert!(!is_blocking_ready(&with_fail));
    }

    #[test]
    fn list_project_id_reads_only_oneuptime_project_prefix() {
        let id = "11111111-2222-3333-4444-555555555555";
        let desc = format!(
            "Managed by OneUptime project {id}: addresses blocked from security cases. Change them in OneUptime."
        );
        assert_eq!(read_list_project_id(&desc).as_deref(), Some(id));
        assert_eq!(read_list_project_id("Customer list"), None);
        assert_eq!(
            read_list_project_id("Managed by OneUptime project not-a-uuid: foo"),
            None
        );
    }
}
