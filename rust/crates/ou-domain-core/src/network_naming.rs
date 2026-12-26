//! Naming rules at work (OneUptime issue #6619), as Node's `NetworkDeviceNamingRuleEngineService`
//! and `DeviceNamingPlanner` run them: what a project's rules name the devices an import makes,
//! and what they would rename the ones it has.
//!
//! The rules are asked in their order - the highest priority first, the oldest of two alike.
//! The first whose conditions a device meets, and whose name pattern it has every value for,
//! names it. A pattern with a number takes the lowest that makes the name unique; one without
//! gives a name only one device can have. A run remembers the names it gave, so two devices of
//! one import never get the same.

use crate::network_import::hosts::{self, DiscoveredHost, EndpointFacts};
use crate::network_import::model::host_key;
use crate::network_import::name_upgrades::NamedDevice;
use crate::network_import::names::MAX_DEVICE_NAME_LENGTH;
use crate::network_manufacturer::{makers_of_scanned, ManufacturerInputs};
use crate::network_rule_matching::{
    criteria_matches, rule_pattern_matches, RuleCriteriaFilter, RuleCriteriaOperator,
    MAX_PATTERN_SUBJECT_LENGTH,
};
use crate::network_rules::naming::{
    is_address_in_range, mac_address_spellings, parse_name_pattern, LookupTable, NameValues,
    ParsedNamePattern, RenderedName, LOOKUP_PLACEHOLDER,
};
use crate::network_site_assignment::{load_site_rules, pick_site, SiteRule, SiteTarget};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::js;
use ou_model_hooks::rule_evaluation::{answered, RuleEvaluation};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Rules of a project a run asks, at most (`MAX_RULES_EVALUATED_PER_PROJECT`).
const MAX_RULES_PER_PROJECT: i64 = 10_000;
/// The highest number a name gets (`MAX_NAME_COUNTER`).
const MAX_NAME_NUMBER: u32 = 99_999;
/// Devices one plan looks at (`MAX_DEVICES_PER_NAMING_PLAN`).
pub const MAX_DEVICES_PER_PLAN: usize = 20_000;
/// Devices one apply renames (`MAX_RENAMES_PER_NAMING_APPLY`).
pub const MAX_RENAMES_PER_APPLY: usize = 5000;

/// `NAMING_APPLY_DEVICE_GONE_REASON`.
const DEVICE_GONE_REASON: &str = "The device was deleted, or is no longer in this project.";
/// `NAMING_APPLY_NAME_CHANGED_REASON`.
const NAME_CHANGED_REASON: &str = "The device was renamed since the preview, so it was left alone.";
/// `NAMING_APPLY_RULES_CHANGED_REASON`.
const RULES_CHANGED_REASON: &str =
    "The naming rules give this device another name now. Preview again to see it.";

/// What the rules look at of a device (`DeviceNamingFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamingFacts {
    /// Its address.
    pub ip_address: Option<String>,
    /// Its MAC.
    pub mac_address: Option<String>,
    /// Who made it, by each name OneUptime has for them: a condition looks at all, and `{vendor}`
    /// writes the first.
    pub vendors: Vec<String>,
    /// The name discovery found.
    pub discovered_name: Option<String>,
    /// Its site and every site above it.
    pub site_ids: Vec<Uuid>,
    /// Its site's name.
    pub site_name: Option<String>,
    /// Its site's code.
    pub site_code: Option<String>,
}

/// One of a project's enabled rules, read (`PreparedNamingRule`).
#[derive(Debug, Clone)]
pub struct NamingRule {
    id: Uuid,
    name: String,
    criteria: Option<Value>,
    ip_match_target: String,
    discovered_name_pattern: String,
    mac_address_pattern: String,
    vendor_pattern: String,
    site_ids: Vec<Uuid>,
    pattern: ParsedNamePattern,
    lookup: Option<LookupTable>,
}

/// A value as a pattern is matched against it (`clampSubject`).
fn subject(value: Option<&str>) -> Option<&str> {
    value.map(|value| js::slice(value, MAX_PATTERN_SUBJECT_LENGTH))
}

/// `matchesTextCondition`: whether one of `values` meets the condition; a condition on what a
/// value is not holds when none of them is. One whose pattern gave no answer holds neither way.
fn text_matches(values: &[&str], filter: &RuleCriteriaFilter) -> bool {
    let expected = filter.value_text();
    let wanted = expected.to_lowercase();
    let any = |test: &dyn Fn(&str) -> bool| values.iter().any(|value| test(value));
    let lower = |test: &dyn Fn(&str) -> bool| any(&|value| test(&value.to_lowercase()));
    let pattern = |value: &str| rule_pattern_matches(Some(value), Some(&expected));
    match filter.operator {
        RuleCriteriaOperator::Equals => lower(&|value| value == wanted),
        RuleCriteriaOperator::NotEquals => !lower(&|value| value == wanted),
        RuleCriteriaOperator::Contains => lower(&|value| value.contains(&wanted)),
        RuleCriteriaOperator::DoesNotContain => !lower(&|value| value.contains(&wanted)),
        RuleCriteriaOperator::StartsWith => lower(&|value| value.starts_with(&wanted)),
        RuleCriteriaOperator::EndsWith => lower(&|value| value.ends_with(&wanted)),
        RuleCriteriaOperator::MatchesPattern => any(&pattern),
        RuleCriteriaOperator::DoesNotMatchPattern => answered(|| any(&pattern)) == Some(false),
        _ => false,
    }
}

/// The ids a relation condition names.
fn relation_ids(value: &Value) -> Vec<Uuid> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| {
            let id = id.as_str().or_else(|| id.get("_id")?.as_str())?;
            Uuid::parse_str(js::trim(id)).ok()
        })
        .collect()
}

/// `matchesConfiguredFilter`.
fn filter_matches(filter: &RuleCriteriaFilter, facts: &NamingFacts) -> bool {
    let text = |values: &[&str]| {
        let values: Vec<&str> = values
            .iter()
            .map(|value| js::slice(value, MAX_PATTERN_SUBJECT_LENGTH))
            .filter(|value| !value.is_empty())
            .collect();
        text_matches(&values, filter)
    };
    let all_of = |values: &[String]| text(&values.iter().map(String::as_str).collect::<Vec<_>>());
    match filter.field.as_str() {
        "ipMatchTarget" => {
            let is_in = is_address_in_range(facts.ip_address.as_deref(), &filter.value_text());
            match filter.operator {
                RuleCriteriaOperator::MatchesPattern => is_in,
                RuleCriteriaOperator::DoesNotMatchPattern => !is_in,
                _ => false,
            }
        }
        "discoveredNamePattern" => text(facts.discovered_name.as_deref().as_slice()),
        "macAddressPattern" => all_of(&mac_address_spellings(facts.mac_address.as_deref())),
        "vendorPattern" => all_of(&facts.vendors),
        "sites" => {
            let wanted = relation_ids(&filter.value);
            let is_in = |site: &Uuid| facts.site_ids.contains(site);
            match filter.operator {
                RuleCriteriaOperator::HasAnyOf => wanted.iter().any(is_in),
                RuleCriteriaOperator::HasAllOf => !wanted.is_empty() && wanted.iter().all(is_in),
                RuleCriteriaOperator::HasNoneOf => !wanted.iter().any(is_in),
                _ => false,
            }
        }
        _ => false,
    }
}

impl NamingRule {
    /// `NamingRuleMatcher.ruleMatches`. A rule with no condition names every device.
    fn matches(&self, facts: &NamingFacts) -> bool {
        if let Some(criteria) = self.criteria.as_ref().filter(|value| !value.is_null()) {
            return criteria_matches(criteria, true, |filter| filter_matches(filter, facts));
        }
        let pattern = |pattern: &str, value: Option<&str>| {
            pattern.is_empty() || rule_pattern_matches(subject(value), Some(pattern))
        };
        (self.ip_match_target.is_empty()
            || is_address_in_range(facts.ip_address.as_deref(), &self.ip_match_target))
            && pattern(
                &self.discovered_name_pattern,
                facts.discovered_name.as_deref(),
            )
            && (self.mac_address_pattern.is_empty()
                || mac_address_spellings(facts.mac_address.as_deref())
                    .iter()
                    .any(|mac| pattern(&self.mac_address_pattern, Some(mac))))
            && (self.vendor_pattern.is_empty()
                || facts
                    .vendors
                    .iter()
                    .any(|vendor| pattern(&self.vendor_pattern, Some(vendor))))
            && (self.site_ids.is_empty()
                || self
                    .site_ids
                    .iter()
                    .any(|site| facts.site_ids.contains(site)))
    }

    /// The name it writes of a device, or the placeholder the device has no value for.
    fn write(&self, facts: &NamingFacts) -> Result<RenderedName, &'static str> {
        let mut values = NameValues {
            discovered_name: facts.discovered_name.as_deref(),
            ip_address: facts.ip_address.as_deref(),
            mac_address: facts.mac_address.as_deref(),
            vendor: facts.vendors.first().map(String::as_str),
            site_name: facts.site_name.as_deref(),
            site_code: facts.site_code.as_deref(),
            lookup_value: None,
        };
        values.lookup_value = self
            .lookup
            .as_ref()
            .and_then(|table| table.look_up(&values));
        self.pattern.render(&values)
    }
}

/// What the rules say of a device (`DeviceNamingOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamingOutcome {
    /// They name it.
    Named,
    /// It has the name they give it.
    FollowsRules,
    /// No rule is about it.
    NoMatchingRule,
    /// The rule about it needs something it does not have.
    MissingValue,
    /// Another device has the name.
    NameTaken,
    /// The name is longer than a device's may be.
    NameTooLong,
}

impl NamingOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Named => "Named",
            Self::FollowsRules => "FollowsRules",
            Self::NoMatchingRule => "NoMatchingRule",
            Self::MissingValue => "MissingValue",
            Self::NameTaken => "NameTaken",
            Self::NameTooLong => "NameTooLong",
        }
    }
}

/// What the rules make of a device's name (`DeviceNamingResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingResult {
    /// What they say of it.
    pub outcome: NamingOutcome,
    /// The name, when they write one.
    pub name: Option<String>,
    /// The rule that decided.
    pub rule: Option<(Uuid, String)>,
    /// The placeholder it has no value for.
    pub missing: Option<&'static str>,
    /// The name as the device that has it writes it.
    pub taken_name: Option<String>,
}

impl NamingResult {
    fn no_rule() -> Self {
        Self {
            outcome: NamingOutcome::NoMatchingRule,
            name: None,
            rule: None,
            missing: None,
            taken_name: None,
        }
    }

    /// Its fields, beside `item`'s.
    fn into_item(self, mut item: Map<String, Value>) -> Value {
        item.insert("outcome".to_string(), json!(self.outcome.as_str()));
        let (rule_id, rule_name) = self.rule.map(|(id, name)| (id.to_string(), name)).unzip();
        let texts = [
            ("name", self.name),
            ("ruleId", rule_id),
            ("ruleName", rule_name),
            ("missing", self.missing.map(str::to_string)),
            ("takenName", self.taken_name),
        ];
        for (key, text) in texts {
            if let Some(text) = text {
                item.insert(key.to_string(), json!(text));
            }
        }
        Value::Object(item)
    }
}

/// The names a project's devices have, alike without case (`DeviceNameRegistry`).
#[derive(Debug, Clone, Default)]
pub struct NameRegistry {
    holders: HashMap<String, (String, HashSet<Option<Uuid>>)>,
}

impl NameRegistry {
    fn key(name: &str) -> String {
        js::trim(name).to_lowercase()
    }

    /// `name` is `device`'s from now on.
    pub fn add(&mut self, name: &str, device: Option<Uuid>) {
        let key = Self::key(name);
        if !key.is_empty() {
            self.holders
                .entry(key)
                .or_insert_with(|| (js::trim(name).to_string(), HashSet::new()))
                .1
                .insert(device);
        }
    }

    /// The name as whoever but `device` has it writes it.
    fn taken(&self, name: &str, device: Option<Uuid>) -> Option<&str> {
        let (held, devices) = self.holders.get(&Self::key(name))?;
        devices
            .iter()
            .any(|holder| device.is_none() || *holder != device)
            .then_some(held.as_str())
    }
}

/// The rules of a project at work on its devices' names (`DeviceNamingSession`).
#[derive(Debug, Clone)]
pub struct NamingSession {
    project_id: Uuid,
    rules: Vec<NamingRule>,
    registry: NameRegistry,
    next_numbers: HashMap<RenderedName, u32>,
}

fn fits(name: &str) -> bool {
    js::length(name) <= MAX_DEVICE_NAME_LENGTH
}

impl NamingSession {
    /// The project's rules at work, with the names `registry` holds taken.
    pub fn new(project_id: Uuid, rules: Vec<NamingRule>, registry: NameRegistry) -> Self {
        Self {
            project_id,
            rules,
            registry,
            next_numbers: HashMap::new(),
        }
    }

    /// What the rules name a device (`planOne`): `device` is one the project has, called
    /// `current_name`.
    pub fn name(
        &mut self,
        facts: &NamingFacts,
        device: Option<Uuid>,
        current_name: &str,
    ) -> NamingResult {
        let mut first_missing = None;
        let evaluation = RuleEvaluation::of("NetworkDeviceNamingRule", Some(self.project_id));
        for rule in &self.rules {
            if !evaluation.matches(|| rule.matches(facts)) {
                continue;
            }
            let rule_of = || Some((rule.id, rule.name.clone()));
            match rule.write(facts) {
                Ok(rendered) => {
                    let rule = rule_of();
                    return Self::resolve(
                        &mut self.registry,
                        &mut self.next_numbers,
                        rendered,
                        rule,
                        device,
                        js::trim(current_name),
                    );
                }
                Err(missing) => {
                    first_missing.get_or_insert_with(|| NamingResult {
                        outcome: NamingOutcome::MissingValue,
                        rule: rule_of(),
                        missing: Some(missing),
                        ..NamingResult::no_rule()
                    });
                }
            }
        }
        first_missing.unwrap_or_else(NamingResult::no_rule)
    }

    /// `resolveName`.
    fn resolve(
        registry: &mut NameRegistry,
        next_numbers: &mut HashMap<RenderedName, u32>,
        rendered: RenderedName,
        rule: Option<(Uuid, String)>,
        device: Option<Uuid>,
        current_name: &str,
    ) -> NamingResult {
        let result =
            |outcome: NamingOutcome, name: String, taken_name: Option<String>| NamingResult {
                outcome,
                name: Some(name),
                rule: rule.clone(),
                missing: None,
                taken_name,
            };
        if rendered.counter_width.is_none() {
            let name = rendered.prefix;
            if !fits(&name) {
                return result(NamingOutcome::NameTooLong, name, None);
            }
            if name == current_name {
                return result(NamingOutcome::FollowsRules, name, None);
            }
            if let Some(held) = registry.taken(&name, device).map(str::to_string) {
                return result(NamingOutcome::NameTaken, name, Some(held));
            }
            registry.add(&name, device);
            return result(NamingOutcome::Named, name, None);
        }
        // A device that has a number keeps it.
        if let Some(number) = rendered.number_of(current_name) {
            let name = rendered.numbered(number);
            if name == current_name {
                return result(NamingOutcome::FollowsRules, name, None);
            }
            if fits(&name) && registry.taken(&name, device).is_none() {
                registry.add(&name, device);
                return result(NamingOutcome::Named, name, None);
            }
        }
        let counter = RenderedName {
            prefix: rendered.prefix.to_lowercase(),
            suffix: rendered.suffix.to_lowercase(),
            counter_width: rendered.counter_width,
        };
        let next = next_numbers.entry(counter).or_insert(1);
        while *next <= MAX_NAME_NUMBER {
            let name = rendered.numbered(*next);
            if !fits(&name) {
                return result(NamingOutcome::NameTooLong, name, None);
            }
            if registry.taken(&name, device).is_none() {
                registry.add(&name, device);
                return result(NamingOutcome::Named, name, None);
            }
            *next += 1;
        }
        let last = rendered.numbered(MAX_NAME_NUMBER);
        result(NamingOutcome::NameTaken, last.clone(), Some(last))
    }
}

/// A site as the rules read it.
#[derive(Debug, Clone)]
struct Site {
    name: Option<String>,
    code: Option<String>,
    parent: Option<Uuid>,
}

/// What a project's naming runs read once (`DeviceNamingContext`).
#[derive(Debug, Clone)]
pub struct NamingContext {
    session: NamingSession,
    sites: HashMap<Uuid, Site>,
    site_rules: Vec<SiteRule>,
}

/// The project's enabled rules whose pattern reads, in the order they are asked
/// (`loadRules`, `prepareNamingRules`).
pub async fn load_rules(pool: &PgPool, project_id: Uuid) -> Result<Vec<NamingRule>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT r."_id", r."name", r."criteria", r."ipMatchTarget", r."discoveredNamePattern",
                  r."macAddressPattern", r."vendorPattern", r."namePattern", r."lookupKey",
                  r."lookupEntries",
                  ARRAY(SELECT s."networkSiteId" FROM "NetworkDeviceNamingRuleSite" s
                        WHERE s."networkDeviceNamingRuleId" = r."_id") AS "siteIds"
           FROM "NetworkDeviceNamingRule" r
           WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
           ORDER BY r."priority" DESC NULLS LAST, r."createdAt" ASC, r."_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_RULES_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let name_pattern: Option<String> = row.try_get("namePattern")?;
        let Ok(pattern) = parse_name_pattern(name_pattern.map(Value::String).as_ref()) else {
            continue;
        };
        let text = |column: &str| -> Result<String, sqlx::Error> {
            let text: Option<String> = row.try_get(column)?;
            Ok(js::trim(&text.unwrap_or_default()).to_string())
        };
        let lookup = if pattern.placeholders.contains(&LOOKUP_PLACEHOLDER) {
            let kind: Option<String> = row.try_get("lookupKey")?;
            let entries: Option<Value> = row.try_get("lookupEntries")?;
            LookupTable::read(kind.map(Value::String).as_ref(), entries.as_ref())
        } else {
            None
        };
        rules.push(NamingRule {
            id: row.try_get("_id")?,
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            criteria: row.try_get("criteria")?,
            ip_match_target: text("ipMatchTarget")?,
            discovered_name_pattern: text("discoveredNamePattern")?,
            mac_address_pattern: text("macAddressPattern")?,
            vendor_pattern: text("vendorPattern")?,
            site_ids: row.try_get("siteIds")?,
            pattern,
            lookup,
        });
    }
    Ok(rules)
}

/// `loadContext`: `None` for a project with no rule.
pub async fn load_context(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<NamingContext>, sqlx::Error> {
    let rules = load_rules(pool, project_id).await?;
    if rules.is_empty() {
        return Ok(None);
    }
    let blank_is_none = |text: Option<String>| text.filter(|text| !js::trim(text).is_empty());
    let sites = sqlx::query(
        r#"SELECT "_id", "name", "code", "parentSiteId" FROM "NetworkSite"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| {
        let site = Site {
            name: blank_is_none(row.try_get("name")?),
            code: blank_is_none(row.try_get("code")?),
            parent: row.try_get("parentSiteId")?,
        };
        Ok((row.try_get("_id")?, site))
    })
    .collect::<Result<HashMap<Uuid, Site>, sqlx::Error>>()?;
    let names: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut registry = NameRegistry::default();
    for (device, name) in names {
        registry.add(&name.unwrap_or_default(), Some(device));
    }
    Ok(Some(NamingContext {
        session: NamingSession::new(project_id, rules, registry),
        sites,
        site_rules: load_site_rules(pool, project_id).await?,
    }))
}

/// What the rules name a device an import makes (`ImportNaming`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportName {
    /// What they say of it.
    pub result: NamingResult,
    /// The name discovery found.
    pub discovered_name: String,
    /// The site it will be put in.
    pub site_id: Option<Uuid>,
}

impl ImportName {
    /// The name they give it.
    pub fn given(&self) -> Option<&str> {
        self.result
            .name
            .as_deref()
            .filter(|_| self.result.outcome == NamingOutcome::Named)
    }

    /// `nameDeviceByRule`: a device made under the rule's name, saying so, with the name
    /// discovery found beside it.
    pub fn put_on(&self, device: &mut PgRow, address: &str, is_discovered_device: bool) {
        if let Some(name) = device.get("name").cloned() {
            device.insert("ruleAssignedName".to_string(), name);
        }
        let discovered = json!(self.discovered_name);
        if is_discovered_device {
            if self.discovered_name == js::trim(address) {
                device.insert("discoveredNameSource".to_string(), json!("address"));
                device.insert("discoveredName".to_string(), discovered);
            }
        } else if device.contains_key("discoveredNameSource") {
            device.insert("discoveredName".to_string(), discovered);
        }
        if let (None, Some(site)) = (device.get("siteId"), self.site_id) {
            device.insert("siteId".to_string(), json!(site.to_string()));
        }
    }
}

impl NamingContext {
    /// The facts of a device in `site` (`withSite`): the site's name and code, and every site
    /// above it.
    fn in_site(&self, mut facts: NamingFacts, site: Option<Uuid>) -> NamingFacts {
        let mut current = site.filter(|site| self.sites.contains_key(site));
        if let Some(site) = current.and_then(|site| self.sites.get(&site)) {
            facts.site_name = site.name.clone();
            facts.site_code = site.code.clone();
        }
        while let Some(id) = current.filter(|id| !facts.site_ids.contains(id)) {
            let Some(site) = self.sites.get(&id) else {
                break;
            };
            facts.site_ids.push(id);
            current = site.parent;
        }
        facts
    }

    /// What the rules name the device made of a host a scan found (`nameScanHost`). Its site is
    /// the one the project's site rules will put it in.
    pub fn name_scan_host(&mut self, host: &DiscoveredHost, use_short_names: bool) -> ImportName {
        self.name_host(host, use_short_names, None)
    }

    /// What the rules name `device`, which was made of the host before the scan had found its
    /// name: what an import would name it now. Where no site rule is about it, its site is the
    /// one it is in.
    pub fn name_known_host(
        &mut self,
        host: &DiscoveredHost,
        use_short_names: bool,
        device: &NamedDevice,
    ) -> ImportName {
        self.name_host(host, use_short_names, Some(device))
    }

    fn name_host(
        &mut self,
        host: &DiscoveredHost,
        use_short_names: bool,
        device: Option<&NamedDevice>,
    ) -> ImportName {
        let address = hosts::host_address(host);
        let found = hosts::device_name(host, use_short_names);
        let discovered_name = if found.is_empty() {
            address.to_string()
        } else {
            found
        };
        let text = |field: &str| {
            hosts::host_text(host, field)
                .map(js::trim)
                .filter(|text| !text.is_empty())
        };
        let site_id = pick_site(
            &self.site_rules,
            &SiteTarget {
                hostname: Some(address),
                sys_name: text("sysName"),
                name: Some(&discovered_name),
                dns_name: text("dnsHostname"),
            },
        );
        let facts = NamingFacts {
            ip_address: Some(address.to_string()),
            mac_address: text("scannedMacAddress").map(str::to_string),
            vendors: makers_of_scanned(text("sysObjectId"), text("sysDescr")),
            discovered_name: Some(discovered_name.clone()),
            ..NamingFacts::default()
        };
        let site_id = site_id.or_else(|| device?.site_id);
        self.name_import(facts, site_id, discovered_name, device)
    }

    /// What the rules name the device made of a discovered one (`nameDiscoveredDevice`). Its site
    /// is the one of the switch it was seen on, else the one the site rules will put it in.
    pub fn name_endpoint(&mut self, address: &str, facts: &EndpointFacts) -> ImportName {
        let address = js::trim(address);
        let name = js::trim(&facts.name);
        let discovered_name = if name.is_empty() { address } else { name }.to_string();
        let given = |text: &str| {
            let text = js::trim(text);
            (!text.is_empty()).then(|| text.to_string())
        };
        let naming = NamingFacts {
            ip_address: Some(address.to_string()),
            mac_address: given(&facts.mac_address),
            vendors: facts
                .vendor
                .as_deref()
                .and_then(given)
                .into_iter()
                .collect(),
            discovered_name: Some(discovered_name.clone()),
            ..NamingFacts::default()
        };
        let site_id = facts.site_id.or_else(|| {
            let target = SiteTarget {
                hostname: Some(address),
                name: Some(&discovered_name),
                ..SiteTarget::default()
            };
            pick_site(&self.site_rules, &target)
        });
        self.name_import(naming, site_id, discovered_name, None)
    }

    fn name_import(
        &mut self,
        facts: NamingFacts,
        site: Option<Uuid>,
        discovered_name: String,
        device: Option<&NamedDevice>,
    ) -> ImportName {
        let facts = self.in_site(facts, site);
        let current_name = device.map_or("", |device| device.name.as_str());
        let device = device.map(|device| device.id);
        let result = self.session.name(&facts, device, current_name);
        ImportName {
            site_id: facts.site_ids.first().copied(),
            result,
            discovered_name,
        }
    }

    /// `name` is a device's from now on (`hold`).
    pub fn hold(&mut self, name: &str) {
        self.session.registry.add(name, None);
    }

    /// `planExistingDevices`.
    fn plan(&mut self, devices: &[PlannedDevice]) -> Vec<(usize, NamingResult)> {
        // Those a person named come after the others, which take the names first.
        let mut results: Vec<(usize, NamingResult)> = Vec::with_capacity(devices.len());
        for by_person in [false, true] {
            for (index, device) in devices.iter().enumerate() {
                if device.is_named_by_person != by_person {
                    continue;
                }
                let facts = self.in_site(device.facts.clone(), device.site_id);
                let result = self
                    .session
                    .name(&facts, Some(device.id), &device.current_name);
                results.push((index, result));
            }
        }
        results.sort_by_key(|(index, _)| *index);
        results
    }
}

/// What the rules would name the devices an import makes, for the person to see first
/// (`previewScanHosts`, `previewDiscoveredDevices`).
pub fn preview(context: Option<NamingContext>, hosts: &[DiscoveredHost], short: bool) -> Value {
    let Some(mut context) = context else {
        return json!({ "hasRules": false, "items": [] });
    };
    let items: Vec<Value> = hosts
        .iter()
        .map(|host| {
            let address = hosts::host_address(host);
            let (key, name) = match EndpointFacts::of(host) {
                Some(facts) => (
                    host_key(address, Some(&facts.endpoint_id), None),
                    context.name_endpoint(address, &facts),
                ),
                None => (
                    host_key(address, None, None),
                    context.name_scan_host(host, short),
                ),
            };
            let mut item = Map::new();
            item.insert("key".to_string(), json!(key));
            item.insert("discoveredName".to_string(), json!(name.discovered_name));
            name.result.into_item(item)
        })
        .collect();
    json!({ "hasRules": true, "items": items })
}

/// A device a plan looks at.
#[derive(Debug, Clone)]
struct PlannedDevice {
    id: Uuid,
    current_name: String,
    site_id: Option<Uuid>,
    is_named_by_person: bool,
    facts: NamingFacts,
}

/// `isDeviceNamedByPerson`: its name is neither its address, nor what discovery or a rule
/// called it.
fn is_named_by_person(name: &str, hostname: &str, discovered: &str, rule_assigned: &str) -> bool {
    !name.is_empty()
        && name.to_lowercase() != hostname.to_lowercase()
        && name != discovered
        && name != rule_assigned
}

/// The devices a plan looks at, oldest first (`readDevicesForPlan`): those asked about, or every
/// one that is not archived.
async fn devices_to_plan(
    pool: &PgPool,
    project_id: Uuid,
    device_ids: Option<&[Uuid]>,
) -> Result<(Vec<PlannedDevice>, bool), sqlx::Error> {
    let limit = i64::try_from(MAX_DEVICES_PER_PLAN + 1).unwrap_or(i64::MAX);
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "hostname", "discoveredName", "ruleAssignedName", "macAddress",
                  "vendor", "sysDescr", "sysObjectId", "lastSnmpSeenAt", "discoveredDetails",
                  "siteId"
           FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND CASE WHEN $2::uuid[] IS NULL THEN COALESCE("isArchived", false) = false
                      ELSE "_id" = ANY($2) END
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(device_ids)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let is_truncated = rows.len() > MAX_DEVICES_PER_PLAN;
    let devices = rows
        .iter()
        .take(MAX_DEVICES_PER_PLAN)
        .map(|row| {
            let text = |column: &str| -> Result<String, sqlx::Error> {
                let text: Option<String> = row.try_get(column)?;
                Ok(js::trim(&text.unwrap_or_default()).to_string())
            };
            let (name, hostname) = (text("name")?, text("hostname")?);
            let (discovered, assigned) = (text("discoveredName")?, text("ruleAssignedName")?);
            let details: Option<Value> = row.try_get("discoveredDetails")?;
            let given = |text: String| (!text.is_empty()).then_some(text);
            let vendor = ManufacturerInputs {
                vendor: Some(&text("vendor")?),
                sys_descr: Some(&text("sysDescr")?),
                sys_object_id: Some(&text("sysObjectId")?),
                last_polled_at: row.try_get("lastSnmpSeenAt")?,
                details: details.as_ref(),
            }
            .manufacturer();
            Ok(PlannedDevice {
                id: row.try_get("_id")?,
                site_id: row.try_get("siteId")?,
                is_named_by_person: is_named_by_person(&name, &hostname, &discovered, &assigned),
                facts: NamingFacts {
                    ip_address: given(hostname),
                    mac_address: given(text("macAddress")?).or_else(|| read_mac(details.as_ref())),
                    vendors: vendor.into_iter().collect(),
                    discovered_name: given(discovered).or_else(|| given(name.clone())),
                    ..NamingFacts::default()
                },
                current_name: name,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok((devices, is_truncated))
}

/// The MAC discovery read of a device that has none saved: a router's, its controller's, its
/// own, or a scan's.
fn read_mac(details: Option<&Value>) -> Option<String> {
    let details = details?;
    let text = |value: &Value| {
        value
            .as_str()
            .filter(|mac| !mac.is_empty())
            .map(str::to_string)
    };
    let detail = |field: &str| details.get(field)?.get("value").and_then(text);
    detail("macAddress")
        .or_else(|| {
            text(
                details
                    .get("controller")?
                    .get("values")?
                    .get("macAddress")?,
            )
        })
        .or_else(|| detail("ownMacAddress"))
        .or_else(|| detail("scannedMacAddress"))
}

/// What the rules would rename of the devices a project has (`planExistingDevices`).
pub async fn plan_existing(
    pool: &PgPool,
    project_id: Uuid,
    device_ids: Option<&[Uuid]>,
) -> Result<Value, sqlx::Error> {
    let Some(mut context) = load_context(pool, project_id).await? else {
        return Ok(json!({
            "hasRules": false, "devicesChecked": 0, "items": [], "followingCount": 0,
            "isTruncated": false
        }));
    };
    let (devices, is_truncated) = devices_to_plan(pool, project_id, device_ids).await?;
    let mut following = 0u64;
    let mut items = Vec::new();
    for (index, result) in context.plan(&devices) {
        if result.outcome == NamingOutcome::FollowsRules {
            following += 1;
            continue;
        }
        let Some(device) = devices.get(index) else {
            continue;
        };
        let mut item = Map::new();
        item.insert("deviceId".to_string(), json!(device.id.to_string()));
        item.insert("currentName".to_string(), json!(device.current_name));
        item.insert(
            "isNamedByPerson".to_string(),
            json!(device.is_named_by_person),
        );
        items.push(result.into_item(item));
    }
    Ok(json!({
        "hasRules": true, "devicesChecked": devices.len(), "items": items,
        "followingCount": following, "isTruncated": is_truncated
    }))
}

/// A rename a person picked in a plan (`DeviceNamingRename`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rename {
    /// The device, as it was sent.
    pub device_id: String,
    /// Its name in the plan.
    pub from: String,
    /// The name the plan gave it.
    pub to: String,
}

/// Renames the devices a person picked (`applyRenames`), each only while it has the name they
/// saw and the rules still give it the other one.
pub async fn apply_renames(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    renames: &[Rename],
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let db = |err: sqlx::Error| DbError::Database(err.to_string());
    let id_of = |rename: &Rename| Uuid::parse_str(&rename.device_id).ok();
    let ids: Vec<Uuid> = renames.iter().filter_map(id_of).collect();
    let mut renamed = 0u64;
    let mut skipped = Vec::new();
    if renames.is_empty() {
        return Ok(json!({ "renamed": renamed, "skipped": skipped }));
    }
    let mut planned: HashMap<Uuid, String> = HashMap::new();
    if let Some(mut context) = load_context(pool, project_id).await.map_err(db)? {
        let (devices, _) = devices_to_plan(pool, project_id, Some(&ids))
            .await
            .map_err(db)?;
        for (index, result) in context.plan(&devices) {
            if let (Some(device), NamingOutcome::Named, Some(name)) =
                (devices.get(index), result.outcome, result.name)
            {
                planned.insert(device.id, name);
            }
        }
    }
    let names: HashMap<Uuid, Option<String>> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(db)?
    .into_iter()
    .collect();
    let table = find_table("NetworkDevice")
        .ok_or_else(|| DbError::NotFound("NetworkDevice".to_string()))?;
    let on_behalf = on_behalf_of(props, project_id);
    for rename in renames {
        let device = id_of(rename).and_then(|id| names.get(&id).map(|name| (id, name)));
        let refusal = match &device {
            None => Some(DEVICE_GONE_REASON.to_string()),
            Some((_, name))
                if js::trim(name.as_deref().unwrap_or_default()) != js::trim(&rename.from) =>
            {
                Some(NAME_CHANGED_REASON.to_string())
            }
            Some((id, _)) if planned.get(id).map(String::as_str) != Some(js::trim(&rename.to)) => {
                Some(RULES_CHANGED_REASON.to_string())
            }
            Some((id, _)) => {
                let mut data = PgRow::new();
                for column in ["name", "ruleAssignedName"] {
                    data.insert(column.to_string(), json!(js::trim(&rename.to)));
                }
                service
                    .update_one_by_id(table, *id, data, None, &on_behalf)
                    .await
                    .err()
                    .map(|err| {
                        tracing::error!(
                            "Naming rules: could not rename network device {id}: {err}"
                        );
                        err.to_string()
                    })
            }
        };
        match refusal {
            None => renamed += 1,
            Some(reason) => {
                skipped.push(json!({ "deviceId": rename.device_id, "reason": reason }));
            }
        }
    }
    Ok(json!({ "renamed": renamed, "skipped": skipped }))
}

/// OneUptime writing in the project on a person's behalf (`RuleRunWriteProps`): the write is
/// theirs in the audit log, and reaches what they may not change themselves.
pub fn on_behalf_of(props: &InteractionProps, project_id: Uuid) -> InteractionProps {
    InteractionProps {
        session_id: props.session_id.clone(),
        request_id: props.request_id.clone(),
        tenant_id: Some(project_id.to_string()),
        ..props.on_behalf_of()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: u128, pattern: &str, criteria: Option<Value>) -> NamingRule {
        NamingRule {
            id: Uuid::from_u128(id),
            name: format!("rule {id}"),
            criteria,
            ip_match_target: String::new(),
            discovered_name_pattern: String::new(),
            mac_address_pattern: String::new(),
            vendor_pattern: String::new(),
            site_ids: Vec::new(),
            pattern: parse_name_pattern(Some(&json!(pattern))).unwrap_or_default(),
            lookup: None,
        }
    }

    fn facts(ip: &str) -> NamingFacts {
        NamingFacts {
            ip_address: Some(ip.to_string()),
            discovered_name: Some("dmb-5".to_string()),
            mac_address: Some("00050bb07ffc".to_string()),
            ..NamingFacts::default()
        }
    }

    fn registry(names: &[(&str, u128)]) -> NameRegistry {
        let mut registry = NameRegistry::default();
        for (name, device) in names {
            registry.add(name, Some(Uuid::from_u128(*device)));
        }
        registry
    }

    #[test]
    fn each_device_gets_the_lowest_free_number() {
        let mut session = NamingSession::new(
            Uuid::nil(),
            vec![rule(1, "AP-{nn}", None)],
            registry(&[("ap-01", 1), ("AP-03", 3)]),
        );
        let mut name = |device: Option<u128>, current: &str| {
            let device = device.map(Uuid::from_u128);
            let result = session.name(&facts("10.0.0.9"), device, current);
            (result.outcome, result.name)
        };
        assert_eq!(
            name(None, ""),
            (NamingOutcome::Named, Some("AP-02".to_string()))
        );
        assert_eq!(
            name(None, ""),
            (NamingOutcome::Named, Some("AP-04".to_string()))
        );
        // One that has a number keeps it, written as the rule writes it.
        assert_eq!(
            name(Some(1), "ap-01"),
            (NamingOutcome::Named, Some("AP-01".to_string()))
        );
        assert_eq!(
            name(Some(3), "AP-03"),
            (NamingOutcome::FollowsRules, Some("AP-03".to_string()))
        );
    }

    #[test]
    fn the_first_rule_a_device_has_every_value_for_names_it() {
        let in_range = json!({
            "schemaVersion": 1, "filterCondition": "All",
            "filters": [{ "field": "ipMatchTarget", "operator": "MatchesPattern", "value": "10.0.*.*" }]
        });
        let rules = vec![
            rule(1, "{site.code}-{nn}", None),
            rule(2, "HQ-{ip.4}", Some(in_range)),
        ];
        let mut session = NamingSession::new(Uuid::nil(), rules, registry(&[("hq-9", 1)]));
        let taken = session.name(&facts("10.0.0.9"), None, "");
        assert_eq!(taken.outcome, NamingOutcome::NameTaken);
        assert_eq!(taken.taken_name.as_deref(), Some("hq-9"));
        assert_eq!(
            session.name(&facts("10.0.0.8"), None, "").name.as_deref(),
            Some("HQ-8")
        );
        // No rule has every value of it: what the first one misses is said.
        let missing = session.name(&facts("192.168.1.1"), None, "");
        assert_eq!(
            (missing.outcome, missing.missing),
            (NamingOutcome::MissingValue, Some("site.code"))
        );
        assert_eq!(missing.rule.map(|(id, _)| id), Some(Uuid::from_u128(1)));
    }

    #[test]
    fn conditions_on_a_mac_take_any_spelling_and_negative_ones_every_value() {
        let condition = |field: &str, operator: &str, value: Value| {
            let rule = rule(
                1,
                "x",
                Some(json!({
                    "schemaVersion": 1, "filterCondition": "All",
                    "filters": [{ "field": field, "operator": operator, "value": value }]
                })),
            );
            rule.matches(&facts("10.0.0.9"))
        };
        assert!(condition(
            "macAddressPattern",
            "StartsWith",
            json!("0005.0B")
        ));
        assert!(condition(
            "macAddressPattern",
            "MatchesPattern",
            json!("^00:05:0b")
        ));
        assert!(!condition(
            "macAddressPattern",
            "NotEquals",
            json!("00-05-0B-B0-7F-FC")
        ));
        assert!(condition("vendorPattern", "DoesNotContain", json!("cisco")));
        assert!(!condition("vendorPattern", "Contains", json!("cisco")));
        let site = json!([Uuid::from_u128(4).to_string()]);
        assert!(condition("sites", "HasNoneOf", site.clone()));
        assert!(!condition("sites", "HasAnyOf", site));
    }

    /// A rule on the maker finds a host by the name that its page will show, too.
    #[test]
    fn a_scanned_host_is_known_by_each_name_of_its_maker() {
        let aruba = json!({
            "ipAddress": "10.0.0.7", "sysObjectId": "1.3.6.1.4.1.11.2.3.7.11.181",
            "sysDescr": "Aruba JL253A 2930F-24G-4SFP+ Switch, revision WC.16.10.0003, ROM WC.16.01.0006"
        });
        let huawei = json!({
            "ipAddress": "10.0.0.7",
            "sysDescr": "S5735-L24T4S-A1\r\nHuawei Versatile Routing Platform Software"
        });
        let agent = "1.3.6.1.4.1.8072.3.2.10";
        let meraki = json!({
            "ipAddress": "10.0.0.7", "sysObjectId": agent,
            "sysDescr": "Meraki MS220-8P Cloud Managed PoE Switch"
        });
        let linux = json!({
            "ipAddress": "10.0.0.7", "sysObjectId": agent,
            "sysDescr": "Linux store-nas 5.10.0-21-amd64"
        });
        let named = |host: &Value, vendor: &str| {
            let by_vendor = json!({
                "schemaVersion": 1, "filterCondition": "All",
                "filters": [{ "field": "vendorPattern", "operator": "Equals", "value": vendor }]
            });
            let mut old_rule = rule(2, "{vendor}-{nn}", None);
            old_rule.vendor_pattern = vendor.to_string();
            [rule(1, "{vendor}-{nn}", Some(by_vendor)), old_rule].map(|rule| {
                let mut context = NamingContext {
                    session: NamingSession::new(Uuid::nil(), vec![rule], NameRegistry::default()),
                    sites: HashMap::new(),
                    site_rules: Vec::new(),
                };
                let host = host.as_object().cloned().unwrap_or_default();
                context.name_scan_host(&host, false).result.name
            })
        };
        for (host, vendor, name) in [
            (&aruba, "HPE", Some("HPE-01")),
            (&aruba, "Aruba", Some("HPE-01")),
            (&huawei, "Huawei", Some("Huawei-01")),
            (&meraki, "Cisco Meraki", Some("Cisco Meraki-01")),
            (&meraki, "Net-SNMP", Some("Cisco Meraki-01")),
            (&linux, "Net-SNMP", Some("Net-SNMP-01")),
            (&linux, "Huawei", None),
        ] {
            let name = name.map(str::to_string);
            assert_eq!(named(host, vendor), [name.clone(), name], "{vendor} {host}");
        }
    }

    #[test]
    fn a_person_named_a_device_when_nothing_else_did() {
        assert!(is_named_by_person("Front desk", "10.0.0.9", "dmb-5", ""));
        assert!(!is_named_by_person("dmb-5", "10.0.0.9", "dmb-5", ""));
        assert!(!is_named_by_person("10.0.0.9", "10.0.0.9", "", ""));
        assert!(!is_named_by_person("AP-01", "10.0.0.9", "dmb-5", "AP-01"));
        assert!(!is_named_by_person("", "10.0.0.9", "", ""));
    }

    #[test]
    fn read_mac_fallbacks_and_on_behalf_of_preserve_actor_and_tenant() {
        assert_eq!(read_mac(None), None);
        assert_eq!(
            read_mac(Some(&json!({"macAddress": {"value": "aa:bb:cc:dd:ee:01"}}))),
            Some("aa:bb:cc:dd:ee:01".into())
        );
        assert_eq!(
            read_mac(Some(
                &json!({"controller": {"values": {"macAddress": "aa:bb:cc:dd:ee:02"}}})
            )),
            Some("aa:bb:cc:dd:ee:02".into())
        );
        assert_eq!(
            read_mac(Some(
                &json!({"ownMacAddress": {"value": "aa:bb:cc:dd:ee:03"}})
            )),
            Some("aa:bb:cc:dd:ee:03".into())
        );
        assert_eq!(
            read_mac(Some(
                &json!({"scannedMacAddress": {"value": "aa:bb:cc:dd:ee:04"}})
            )),
            Some("aa:bb:cc:dd:ee:04".into())
        );
        assert_eq!(read_mac(Some(&json!({"macAddress": {"value": ""}}))), None);

        let pid = Uuid::new_v4();
        let caller = InteractionProps {
            user_id: Some("u-1".into()),
            session_id: Some("s-1".into()),
            api_key_id: Some("k-1".into()),
            api_key_name: Some("Key".into()),
            mcp_oauth_grant_id: Some("g-1".into()),
            mcp_client_name: Some("Mcp".into()),
            request_id: Some("r-1".into()),
            ..InteractionProps::default()
        };
        let proxied = on_behalf_of(&caller, pid);
        assert!(proxied.is_root);
        assert_eq!(proxied.user_id.as_deref(), Some("u-1"));
        assert_eq!(proxied.tenant_id.as_deref(), Some(pid.to_string().as_str()));
        assert_eq!(proxied.request_id.as_deref(), Some("r-1"));
    }

    #[test]
    fn what_is_made_for_somebody_is_theirs_in_the_audit_log() {
        let project = Uuid::new_v4();
        let person = InteractionProps::for_user("ana", Some(project.to_string()));
        let key = InteractionProps {
            user_type: ou_db_pg::UserType::Api,
            api_key_id: Some("deploys".into()),
            ..InteractionProps::default()
        };
        for (caller, kind, id) in [(person, "User", "ana"), (key, "ApiKey", "deploys")] {
            let written = on_behalf_of(&caller, project);
            assert!(written.is_root, "{kind}");
            assert_eq!(
                written.actor_attribution(),
                (kind, Some(id.to_string())),
                "{kind}"
            );
        }
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn coverage_push_filters_outcomes_and_put_on() {
        // Cover remaining text_matches & filter_matches operators & legacy matches fields
        let site_id = Uuid::new_v4();
        let f = NamingFacts {
            ip_address: Some("10.10.0.5".to_string()),
            discovered_name: Some("core-switch-01".to_string()),
            mac_address: Some("aa:bb:cc:dd:ee:ff".to_string()),
            vendors: vec!["Cisco".to_string()],
            site_ids: vec![site_id],
            site_name: Some("HQ".to_string()),
            site_code: Some("HQ".to_string()),
        };
        let make_filter = |field: &str, op: &str, val: Value| NamingRule {
            id: Uuid::new_v4(),
            name: "r".to_string(),
            criteria: Some(json!({
                "schemaVersion": 1, "filterCondition": "All",
                "filters": [{"field": field, "operator": op, "value": val}]
            })),
            ip_match_target: String::new(),
            discovered_name_pattern: String::new(),
            mac_address_pattern: String::new(),
            vendor_pattern: String::new(),
            site_ids: Vec::new(),
            pattern: parse_name_pattern(Some(&json!("SW-{nn}"))).unwrap_or_default(),
            lookup: None,
        };
        assert!(
            make_filter("discoveredNamePattern", "Equals", json!("core-switch-01")).matches(&f)
        );
        assert!(make_filter("discoveredNamePattern", "EndsWith", json!("-01")).matches(&f));
        assert!(make_filter(
            "discoveredNamePattern",
            "DoesNotMatchPattern",
            json!("^router")
        )
        .matches(&f));
        assert!(
            make_filter("ipMatchTarget", "DoesNotMatchPattern", json!("192.168.*.*")).matches(&f)
        );
        assert!(!make_filter("ipMatchTarget", "Equals", json!("10.10.0.5")).matches(&f));
        assert!(make_filter("sites", "HasAllOf", json!([site_id.to_string()])).matches(&f));
        assert!(!make_filter("sites", "Equals", json!([])).matches(&f));
        assert!(!make_filter("unknownField", "Equals", json!("x")).matches(&f));

        // Legacy non-criteria rule matching
        let legacy = NamingRule {
            id: Uuid::new_v4(),
            name: "legacy".to_string(),
            criteria: None,
            ip_match_target: "10.10.0.0/24".to_string(),
            discovered_name_pattern: "core-*".to_string(),
            mac_address_pattern: "aa:bb:*".to_string(),
            vendor_pattern: "Cisco".to_string(),
            site_ids: vec![site_id],
            pattern: parse_name_pattern(Some(&json!("LEG-{nn}"))).unwrap_or_default(),
            lookup: None,
        };
        assert!(legacy.matches(&f));

        // All NamingOutcome::as_str variants
        for o in [
            NamingOutcome::Named,
            NamingOutcome::FollowsRules,
            NamingOutcome::NoMatchingRule,
            NamingOutcome::MissingValue,
            NamingOutcome::NameTaken,
            NamingOutcome::NameTooLong,
        ] {
            assert!(!o.as_str().is_empty());
        }

        // ImportName::put_on for both discovered device & scan device
        let imp = ImportName {
            result: NamingResult {
                outcome: NamingOutcome::Named,
                name: Some("HQ-01".to_string()),
                rule: None,
                missing: None,
                taken_name: None,
            },
            discovered_name: "10.10.0.5".to_string(),
            site_id: Some(site_id),
        };
        let mut row1 = PgRow::new();
        row1.insert("name".to_string(), json!("HQ-01"));
        imp.put_on(&mut row1, "10.10.0.5", true);
        assert_eq!(row1.get("discoveredNameSource"), Some(&json!("address")));
        assert!(row1.get("siteId").is_some());

        let mut row2 = PgRow::new();
        row2.insert("name".to_string(), json!("HQ-01"));
        row2.insert("discoveredNameSource".to_string(), json!("snmp"));
        imp.put_on(&mut row2, "10.10.0.5", false);
        assert_eq!(row2.get("discoveredName"), Some(&json!("10.10.0.5")));

        // preview(None, ...)
        assert_eq!(preview(None, &[], false)["hasRules"], json!(false));
    }

    #[tokio::test]
    async fn coverage_push_naming_plan_preview_and_apply_renames_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let site_id = Uuid::new_v4();
        let dev_rename = Uuid::new_v4();
        let dev_follows = Uuid::new_v4();
        let dev_mismatch = Uuid::new_v4();
        let rule_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'NameCo', $2, 1)"#)
            .bind(pid).bind(format!("nc-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "code", "version") VALUES ($1, $2, 'HQ', $3, 'HQ', 1)"#)
            .bind(site_id).bind(pid).bind(format!("hq-{sfx}")).execute(&pool).await?;

        // No rules yet -> plan_existing returns hasRules: false
        assert_eq!(
            plan_existing(&pool, pid, None).await?["hasRules"],
            json!(false)
        );

        // Seed naming rule + devices
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceNamingRule"
               ("_id", "projectId", "name", "namePattern", "isEnabled", "priority", "version")
               VALUES ($1, $2, 'HQ Pattern', '{site.code}-SW-{nn}', TRUE, 1, 1)"#,
        )
        .bind(rule_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        for (did, nm, ip) in [
            (dev_rename, "old-sw", "10.1.0.1"),
            (dev_follows, "HQ-SW-01", "10.1.0.2"),
            (dev_mismatch, "real-name", "10.1.0.3"),
        ] {
            sqlx::query(
                r#"INSERT INTO "NetworkDevice"
                   ("_id", "projectId", "siteId", "name", "slug", "hostname", "isArchived", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, FALSE, 1)"#,
            )
            .bind(did).bind(pid).bind(site_id).bind(nm).bind(format!("{nm}-{}", did.simple())).bind(ip)
            .execute(&pool).await?;
        }

        // preview with loaded context
        let ctx = load_context(&pool, pid).await?;
        let scan_host: DiscoveredHost = json!({"ipAddress": "10.1.0.9", "hostname": "sw-9"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let prev = preview(ctx, &[scan_host], false);
        assert_eq!(prev["hasRules"], json!(true));

        // plan_existing finds follows + renames
        let plan = plan_existing(&pool, pid, None).await?;
        assert_eq!(plan["hasRules"], json!(true));
        assert_eq!(plan["followingCount"], json!(1));

        // apply_renames: empty, valid rename, missing device, changed current name, changed rules target
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let props = InteractionProps::root();
        assert_eq!(
            apply_renames(&service, &pool, pid, &[], &props).await?["renamed"],
            json!(0)
        );
        let applied = apply_renames(
            &service,
            &pool,
            pid,
            &[
                Rename {
                    device_id: dev_rename.to_string(),
                    from: "old-sw".to_string(),
                    to: "HQ-SW-02".to_string(),
                },
                Rename {
                    device_id: Uuid::new_v4().to_string(),
                    from: "x".to_string(),
                    to: "y".to_string(),
                },
                Rename {
                    device_id: dev_mismatch.to_string(),
                    from: "wrong-from".to_string(),
                    to: "HQ-SW-03".to_string(),
                },
                Rename {
                    device_id: dev_mismatch.to_string(),
                    from: "real-name".to_string(),
                    to: "WRONG-TARGET".to_string(),
                },
            ],
            &props,
        )
        .await?;
        assert_eq!(applied["renamed"], json!(1));
        assert_eq!(applied["skipped"].as_array().map(Vec::len), Some(3));

        Ok(())
    }
}
