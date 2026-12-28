//! What a CrowdSec scenario is (`CrowdSecScenarioReading.ts`, `CrowdSecBehavior.ts`, #11158): its
//! behaviour, severity, MITRE ATT&CK techniques and tactics, and its name as people read it.
//!
//! A scenario of CrowdSec's own (`crowdsecurity/*`) is read from the Hub's labels
//! ([`CROWDSEC_HUB_SCENARIOS`]). Any other - from the Hub's community, or a team's own - is read by
//! its name, the way the Hub names scenarios: `-bf` is a brute force, `cve-2021-41773` an exploit,
//! `http-probing` a scan. When the name reads nothing, the scenario is Unknown, which is Medium: it
//! fired, and nothing says more. The rules are tried in order, first match wins, so a
//! `post-exploit` name is never read as an exploit, nor a `spam` one as a scan. Pure.
//!
//! A CrowdSec alert carries no severity of its own, so the severity OneUptime gives it is its
//! behaviour's:
//!
//! - High: an exploit of a vulnerability (a CVE, a virtual patch the AppSec component blocked, an
//!   SQL injection), or what an attacker does once inside (post-exploitation, a local privilege
//!   escalation);
//! - Medium: brute force, denial of service, card fraud, a sign-in that cannot be (impossible
//!   travel), and a scenario OneUptime cannot place;
//! - Low: scans, probes, crawls, bots, spam, and cloud audit changes (the CIS benchmark
//!   scenarios), which legitimate admins make every day;
//! - Informational: CrowdSec's own test scenarios.
//!
//! With a connection's Open Cases From left at High and above, CrowdSec's exploits open cases, and
//! its routine bans of scanners and brute forcers stay events for the detection rules to read.

use super::crowdsec_hub::CROWDSEC_HUB_SCENARIOS;
use crate::log_parsers::js::{js_lower, js_trim};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::mitre::mitre_technique_tactics;
use regex_automata::meta::Regex;
use std::sync::LazyLock;

/// What a scenario detects, as the Hub labels every scenario's behaviour (`ssh:bruteforce`,
/// `http:exploit`, `http:scan`): the part after the service, folded into these families.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrowdSecBehavior {
    /// An exploit of a vulnerability.
    Exploit,
    /// What an attacker does once inside.
    PostExploitation,
    /// A brute force.
    BruteForce,
    /// A denial of service.
    DenialOfService,
    /// Card fraud.
    Fraud,
    /// A sign-in that cannot be (impossible travel).
    UnusualActivity,
    /// A cloud audit change (the CIS benchmark scenarios).
    Audit,
    /// A scan or a probe.
    Scan,
    /// A crawl.
    Crawl,
    /// A bot.
    Bot,
    /// Spam.
    Spam,
    /// CrowdSec's own test scenarios.
    Test,
    /// Nothing says.
    Unknown,
}

impl CrowdSecBehavior {
    /// As Node writes it (`CrowdSecBehavior`'s values).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exploit => "exploit",
            Self::PostExploitation => "post-exploitation",
            Self::BruteForce => "bruteforce",
            Self::DenialOfService => "dos",
            Self::Fraud => "fraud",
            Self::UnusualActivity => "unusual-activity",
            Self::Audit => "audit",
            Self::Scan => "scan",
            Self::Crawl => "crawl",
            Self::Bot => "bot",
            Self::Spam => "spam",
            Self::Test => "test",
            Self::Unknown => "unknown",
        }
    }

    /// The severity a scenario of this family is given (`CROWDSEC_BEHAVIOR_SEVERITY`).
    pub fn severity(self) -> OcsfSeverity {
        match self {
            Self::Exploit | Self::PostExploitation => OcsfSeverity::High,
            Self::BruteForce
            | Self::DenialOfService
            | Self::Fraud
            | Self::UnusualActivity
            | Self::Unknown => OcsfSeverity::Medium,
            Self::Audit | Self::Scan | Self::Crawl | Self::Bot | Self::Spam => OcsfSeverity::Low,
            Self::Test => OcsfSeverity::Informational,
        }
    }

    /// The technique the family stands for when a scenario names none of its own: the one the
    /// Hub gives most of that family's scenarios; none for a family the Hub classifies too many
    /// ways to pick one (`CROWDSEC_BEHAVIOR_TECHNIQUE`).
    pub fn technique(self) -> Option<&'static str> {
        match self {
            Self::Exploit => Some("T1190"),
            Self::PostExploitation => Some("T1059"),
            Self::BruteForce => Some("T1110"),
            Self::DenialOfService => Some("T1498"),
            Self::Scan | Self::Crawl => Some("T1595"),
            _ => None,
        }
    }
}

/// What a scenario is (`CrowdSecScenarioReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrowdSecScenarioReading {
    /// The scenario, trimmed.
    pub scenario: String,
    /// Its family.
    pub behavior: CrowdSecBehavior,
    /// Its family's severity.
    pub severity: OcsfSeverity,
    /// `T1110`, `T1595.003`: the Hub's own, or the family's.
    pub techniques: Vec<String>,
    /// The tactics the techniques serve, in matrix order: `TA0006`.
    pub tactics: Vec<String>,
    /// The Hub's name for it ("SSH Bruteforce"); empty for a scenario the Hub does not label.
    pub label: String,
    /// Whether the Hub's own labels said all this, rather than the scenario's name.
    pub is_from_hub: bool,
}

/// Read by the scenario's name, lower cased; first match wins (`NAME_RULES`). JavaScript's `\d`
/// is `[0-9]`, which is how these say it.
const NAME_RULES: [(CrowdSecBehavior, &str); 9] = [
    (CrowdSecBehavior::Test, r"(^|[-_/])(generic-)?test($|[-_])"),
    (
        CrowdSecBehavior::PostExploitation,
        r"post-?exploit|postexploit",
    ),
    (
        CrowdSecBehavior::Exploit,
        r"cve[-_]?[0-9]{4}|vpatch|exploit|(^|[-_/])rce($|[-_])|sqli|xss|xxe|csrf|open-redirect|(^|[-_/])lfi($|[-_])|(^|[-_/])rfi($|[-_])|traversal|log4j|shellshock|spring4shell|injection|(^|[-_/])crs[-_]|modsecurity|naxsi",
    ),
    (
        CrowdSecBehavior::DenialOfService,
        r"(^|[-_/])d?dos($|[-_])|req-limit|rate-?limit|flood",
    ),
    (
        CrowdSecBehavior::BruteForce,
        r"(^|[-_/])bf($|[-_])|[-_]bf$|bruteforce|brute-force|brute_force|user[-_]enum|password-spray|spray|credential-stuffing|auth-?fail|failed-?auth|login-?fail",
    ),
    (CrowdSecBehavior::Crawl, r"crawl"),
    (CrowdSecBehavior::Spam, r"spam"),
    (CrowdSecBehavior::Bot, r"(^|[-_/])bots?($|[-_])|likely-bot"),
    (
        CrowdSecBehavior::Scan,
        r"(^|[-_/])(port-?)?scan(ner|ning)?($|[-_])|prob(e|ing)|bad-user-agent|sensitive-files|backdoor|(^|[-_/])enum($|[-_])|admin-interface",
    ),
];

/// The rules, compiled once. A pattern that does not compile (none does not) matches nothing;
/// a test holds them all to compiling.
static COMPILED_NAME_RULES: LazyLock<Vec<(CrowdSecBehavior, Option<Regex>)>> =
    LazyLock::new(|| {
        NAME_RULES
            .iter()
            .map(|(behavior, pattern)| (*behavior, Regex::new(pattern).ok()))
            .collect()
    });

/// Whether every name rule compiled: what a test holds them to.
#[cfg(any(test, feature = "testkit"))]
pub fn name_rules_compile() -> bool {
    COMPILED_NAME_RULES.iter().all(|(_, rule)| rule.is_some())
}

/// A scenario's behaviour as its name says it, or Unknown (`readCrowdSecBehaviorFromName`).
pub fn read_crowdsec_behavior_from_name(scenario: &str) -> CrowdSecBehavior {
    let name = js_lower(js_trim(scenario));
    if name.is_empty() {
        return CrowdSecBehavior::Unknown;
    }
    COMPILED_NAME_RULES
        .iter()
        .find(|(_, rule)| rule.as_ref().is_some_and(|rule| rule.is_match(&name)))
        .map_or(CrowdSecBehavior::Unknown, |(behavior, _)| *behavior)
}

/// The tactics techniques serve, each once, in the order the techniques name them
/// (`getCrowdSecTactics`).
pub fn get_crowdsec_tactics<S: AsRef<str>>(techniques: &[S]) -> Vec<String> {
    let mut tactics: Vec<String> = Vec::new();
    for technique in techniques {
        for tactic in mitre_technique_tactics(technique.as_ref()) {
            if !tactics.iter().any(|kept| kept == tactic) {
                tactics.push(tactic.to_string());
            }
        }
    }
    tactics
}

/// What a scenario is: the Hub's labels for one of CrowdSec's own, or what its name says
/// (`readCrowdSecScenario`).
pub fn read_crowdsec_scenario(scenario: &str) -> CrowdSecScenarioReading {
    let name = js_trim(scenario);
    if let Some((_, behavior, techniques, label)) = CROWDSEC_HUB_SCENARIOS
        .iter()
        .find(|(hub_name, _, _, _)| *hub_name == name)
    {
        let techniques: Vec<String> = techniques.iter().map(|id| (*id).to_string()).collect();
        return CrowdSecScenarioReading {
            scenario: name.to_string(),
            behavior: *behavior,
            severity: behavior.severity(),
            tactics: get_crowdsec_tactics(&techniques),
            techniques,
            label: (*label).to_string(),
            is_from_hub: true,
        };
    }
    let behavior = read_crowdsec_behavior_from_name(name);
    let techniques: Vec<String> = behavior
        .technique()
        .map(str::to_string)
        .into_iter()
        .collect();
    CrowdSecScenarioReading {
        scenario: name.to_string(),
        behavior,
        severity: behavior.severity(),
        tactics: get_crowdsec_tactics(&techniques),
        techniques,
        label: String::new(),
        is_from_hub: false,
    }
}
