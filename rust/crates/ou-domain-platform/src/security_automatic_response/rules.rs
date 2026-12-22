//! The Rule Library rules each ready automatic response policy acts on, run in real time when a
//! ready policy is turned into its trial run or on (Node's
//! `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseRules.ts` and
//! `Utils/SecurityEvent/SecurityTemplateRecords.ts`).
//!
//! Each rule the project already has is switched to real time unless the project turned it off or
//! already runs it in real time; each it has not got yet is added from the Rule Library (enabled,
//! opening cases, real-time, with the library's response steps). A project runs at most
//! [`MAX_REAL_TIME_RULES`] rules in real time: past that, remaining rules stay on their schedule
//! and the policy's page says so.

use super::overview::{is_rule_from_library_entry, ProjectRule};
use crate::security_data_hooks::common::{id_of, object, select, table, text_of};
use ou_db_pg::{CreateBy, InteractionProps, PgRow, PgService};
use ou_security_rules::real_time::MAX_REAL_TIME_RULES;
use serde_json::{json, Value};
use uuid::Uuid;

/// The most rules of a project one read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// One response step bundled with a Rule Library entry (`DetectionRuleResponseStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryResponseStep {
    /// Stable step identifier.
    pub id: &'static str,
    /// `Confirm`, `Contain`, or `Fix`.
    pub phase: &'static str,
    /// Action text.
    pub text: &'static str,
}

/// A Rule Library entry as built into a project's `DetectionRule`
/// (`DetectionRuleLibraryEntry` + `buildDetectionRuleFromLibrary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryRuleTemplate {
    /// The Sigma `id` in the YAML.
    pub id: &'static str,
    /// The rule's title.
    pub title: &'static str,
    /// The rule's description.
    pub description: &'static str,
    /// The Sigma YAML.
    pub sigma_rule_yaml: &'static str,
    /// Evaluation interval in minutes.
    pub evaluation_interval_in_minutes: i64,
    /// Optional `groupByField`.
    pub group_by_field: Option<&'static str>,
    /// Optional `distinctCountField`.
    pub distinct_count_field: Option<&'static str>,
    /// Match count threshold.
    pub match_count_threshold: i64,
    /// Library response steps bundled with the rule.
    pub response_steps: &'static [LibraryResponseStep],
}

impl LibraryRuleTemplate {
    /// Builds the `DetectionRule` create payload (`buildDetectionRuleFromLibrary`) with
    /// `isRealTime = true`.
    pub fn build_real_time_record(&self, project_id: Uuid) -> PgRow {
        let steps: Vec<Value> = self
            .response_steps
            .iter()
            .map(|step| {
                json!({
                    "id": step.id,
                    "phase": step.phase,
                    "text": step.text,
                })
            })
            .collect();
        let mut data = object([
            ("projectId", json!(project_id.to_string())),
            ("name", json!(self.title)),
            ("description", json!(self.description)),
            ("sigmaRuleYaml", json!(self.sigma_rule_yaml)),
            ("isEnabled", json!(true)),
            ("isRealTime", json!(true)),
            (
                "evaluationIntervalInMinutes",
                json!(self.evaluation_interval_in_minutes),
            ),
            ("matchCountThreshold", json!(self.match_count_threshold)),
            ("shouldCreateCase", json!(true)),
            ("shouldCreateAlert", json!(false)),
            ("shouldCreateIncident", json!(false)),
            ("shouldWriteDetectionFinding", json!(true)),
            ("responseSteps", Value::Array(steps)),
        ]);
        if let Some(group_by) = self.group_by_field {
            data.insert("groupByField".to_string(), json!(group_by));
        }
        if let Some(distinct) = self.distinct_count_field {
            data.insert("distinctCountField".to_string(), json!(distinct));
        }
        data
    }
}

const SCANNERS_RULES: &[LibraryRuleTemplate] = &[
    LibraryRuleTemplate {
        id: "cfdf6ad4-7138-4201-8a1c-6bf962335cee",
        title: "SQL injection attempts",
        description: "Three or more requests from one IP address within five minutes carrying SQL injection patterns.",
        sigma_rule_yaml: "title: SQL injection attempts\nid: cfdf6ad4-7138-4201-8a1c-6bf962335cee\ndescription: Requests carrying SQL injection patterns.\nlevel: high\ntags:\n  - attack.initial_access\n  - attack.t1190\ndetection:\n  selection:\n    targetResource|contains:\n      - \"' or '1'='1\"\n      - \"' or 1=1\"\n      - '%27%20or%201%3D1'\n      - 'union select'\n      - 'union all select'\n      - 'union%20select'\n      - 'sleep('\n      - 'benchmark('\n      - 'information_schema'\n  condition: selection\n",
        evaluation_interval_in_minutes: 5,
        group_by_field: Some("principalIp"),
        distinct_count_field: None,
        match_count_threshold: 3,
        response_steps: &[
            LibraryResponseStep {
                id: "check-db-queries",
                phase: "Confirm",
                text: "Check the database's logs for queries the attack may have changed.",
            },
            LibraryResponseStep {
                id: "parameterized-queries",
                phase: "Fix",
                text: "Build the route's database queries with parameters, never by joining in what the request sent.",
            },
        ],
    },
    LibraryRuleTemplate {
        id: "68d61e5d-79d2-4f41-8c1b-c017f6d0bd52",
        title: "Path traversal attempts",
        description: "Three or more requests from one IP address within five minutes trying to climb out of the web root with ../ sequences.",
        sigma_rule_yaml: "title: Path traversal attempts\nid: 68d61e5d-79d2-4f41-8c1b-c017f6d0bd52\ndescription: Requests trying to read files outside the web root.\nlevel: medium\ntags:\n  - attack.initial_access\n  - attack.t1190\ndetection:\n  selection:\n    targetResource|contains:\n      - '../../'\n      - '..%2f'\n      - '..%2F'\n      - '%2e%2e%2f'\n      - '%2E%2E%2F'\n      - '/etc/passwd'\n  condition: selection\n",
        evaluation_interval_in_minutes: 5,
        group_by_field: Some("principalIp"),
        distinct_count_field: None,
        match_count_threshold: 3,
        response_steps: &[LibraryResponseStep {
            id: "safe-file-paths",
            phase: "Fix",
            text: "Check how the route builds file paths, and serve files only from a folder you allow.",
        }],
    },
    LibraryRuleTemplate {
        id: "866b7566-304e-442b-b1ad-ca08264af493",
        title: "Log4Shell exploit attempt",
        description: "A request or log line carrying a JNDI lookup, the Log4Shell (CVE-2021-44228) exploit string.",
        sigma_rule_yaml: "title: Log4Shell exploit attempt\nid: 866b7566-304e-442b-b1ad-ca08264af493\ndescription: A request carrying a JNDI lookup string.\nlevel: high\ntags:\n  - attack.initial_access\n  - attack.t1190\ndetection:\n  selection_resource:\n    targetResource|contains: '${jndi:'\n  selection_message:\n    message|contains: '${jndi:'\n  condition: 1 of selection_*\n",
        evaluation_interval_in_minutes: 5,
        group_by_field: Some("principalIp"),
        distinct_count_field: None,
        match_count_threshold: 1,
        response_steps: &[
            LibraryResponseStep {
                id: "check-log4j",
                phase: "Confirm",
                text: "Check whether any of your services runs a Log4j older than 2.17.1.",
            },
            LibraryResponseStep {
                id: "upgrade-log4j",
                phase: "Fix",
                text: "Upgrade Log4j to 2.17.1 or later in every service.",
            },
        ],
    },
    LibraryRuleTemplate {
        id: "37aac329-ce8b-4ced-9255-4ae49d564451",
        title: "Scanning for sensitive files",
        description: "Requests from one IP address for three or more different well-known sensitive files or admin pages, such as /.env, /.git/config and /wp-admin, that your site refused or does not have, within five minutes: a scanner looking for secrets left on the server. A page your site serves never counts.",
        sigma_rule_yaml: "title: Scanning for sensitive files\nid: 37aac329-ce8b-4ced-9255-4ae49d564451\ndescription: Requests for well-known sensitive files and admin pages that the site refused or does not have.\nlevel: medium\ntags:\n  - attack.reconnaissance\n  - attack.t1595.003\ndetection:\n  selection:\n    web.attack.kind: sensitive-file\n  condition: selection\n",
        evaluation_interval_in_minutes: 5,
        group_by_field: Some("principalIp"),
        distinct_count_field: Some("web.sensitive_file.path"),
        match_count_threshold: 3,
        response_steps: &[
            LibraryResponseStep {
                id: "check-sensitive-files-served",
                phase: "Confirm",
                text: "Ask your site for each file the address asked for, from outside your network, and check that none of them is served.",
            },
            LibraryResponseStep {
                id: "rotate-served-secrets",
                phase: "Contain",
                text: "If one was served, rotate every secret it holds now: its passwords, keys and tokens.",
            },
            LibraryResponseStep {
                id: "keep-secrets-out-of-web-root",
                phase: "Fix",
                text: "Keep secrets and repositories out of the folders your web server serves, and have it refuse paths that start with a dot.",
            },
        ],
    },
    LibraryRuleTemplate {
        id: "00146e5e-0b2d-4e09-ad97-91f6f54715fc",
        title: "Many Cloudflare managed rule hits from one address",
        description: "Twenty or more requests from one IP address within ten minutes that Cloudflare's WAF managed rules matched, blocked or not: a scanner working through your site, or an exploit being tried until it works.",
        sigma_rule_yaml: "title: Many Cloudflare managed rule hits from one address\nid: 00146e5e-0b2d-4e09-ad97-91f6f54715fc\ndescription: Cloudflare's WAF managed rules matched many requests from one address.\nlevel: medium\ntags:\n  - attack.initial_access\n  - attack.t1190\n  - attack.reconnaissance\n  - attack.t1595.002\ndetection:\n  selection:\n    productName: 'Cloudflare WAF'\n    cloudflare.source:\n      - firewallManaged\n      - waf\n  condition: selection\n",
        evaluation_interval_in_minutes: 10,
        group_by_field: Some("principalIp"),
        distinct_count_field: None,
        match_count_threshold: 20,
        response_steps: &[
            LibraryResponseStep {
                id: "check-cloudflare-hits-reached-app",
                phase: "Confirm",
                text: "Check whether any of the address's requests got past Cloudflare to your app: the case's Impact shows Cloudflare's actions beside what reached it.",
            },
            LibraryResponseStep {
                id: "block-with-managed-rules",
                phase: "Fix",
                text: "Set the Cloudflare managed rules that only logged these requests to Block, on the routes they target.",
            },
        ],
    },
];

const PASSWORD_GUESSING_RULES: &[LibraryRuleTemplate] = &[
    LibraryRuleTemplate {
        id: "acf2a37e-301a-46de-87c7-d4343f3a8445",
        title: "Brute force from one IP address",
        description: "Ten or more failed sign-ins from the same IP address within five minutes: someone guessing passwords.",
        sigma_rule_yaml: "title: Brute force from one IP address\nid: acf2a37e-301a-46de-87c7-d4343f3a8445\ndescription: Many failed sign-ins from one IP address in a short time.\nlevel: high\ntags:\n  - attack.credential_access\n  - attack.t1110.001\ndetection:\n  selection:\n    className: Authentication\n    statusName: Failure\n  condition: selection\n",
        evaluation_interval_in_minutes: 5,
        group_by_field: Some("principalIp"),
        distinct_count_field: None,
        match_count_threshold: 10,
        response_steps: &[
            LibraryResponseStep {
                id: "signin-success-after-failures",
                phase: "Confirm",
                text: "Check whether any sign-in from the same address succeeded during or after the failures.",
            },
            LibraryResponseStep {
                id: "reset-signed-in-accounts",
                phase: "Contain",
                text: "Reset the password of every account that signed in from the same address, and end its sessions.",
            },
            LibraryResponseStep {
                id: "mfa-and-lockout",
                phase: "Fix",
                text: "Make sure every account it went after uses MFA, and lock an account out after repeated failed sign-ins.",
            },
        ],
    },
    LibraryRuleTemplate {
        id: "c6b500e1-8b3c-4be3-b303-ef90a0355345",
        title: "Password spraying",
        description: "One IP address failing to sign in as five or more different accounts within ten minutes: one common password tried against many users.",
        sigma_rule_yaml: "title: Password spraying\nid: c6b500e1-8b3c-4be3-b303-ef90a0355345\ndescription: One IP address failing to sign in as many different accounts.\nlevel: high\ntags:\n  - attack.credential_access\n  - attack.t1110.003\ndetection:\n  selection:\n    className: Authentication\n    statusName: Failure\n  condition: selection\n",
        evaluation_interval_in_minutes: 10,
        group_by_field: Some("principalIp"),
        distinct_count_field: Some("principalUser"),
        match_count_threshold: 5,
        response_steps: &[
            LibraryResponseStep {
                id: "spray-accounts-signed-in",
                phase: "Confirm",
                text: "List the accounts it tried, and check whether any of them signed in successfully afterwards.",
            },
            LibraryResponseStep {
                id: "reset-signed-in-accounts",
                phase: "Contain",
                text: "Reset the password of every account that signed in from the same address, and end its sessions.",
            },
            LibraryResponseStep {
                id: "ban-weak-passwords",
                phase: "Fix",
                text: "Block common and breached passwords, and require MFA for every account.",
            },
        ],
    },
    LibraryRuleTemplate {
        id: "1e112332-583d-4fd9-b688-9b5d715d5896",
        title: "Failed sign-ins, then a success from the same address",
        description: "Five or more failed sign-ins from one IP address, then one from it that worked, within ten minutes: a password that was guessed.",
        sigma_rule_yaml: "title: Failed sign-ins, then a success from the same address\nid: 1e112332-583d-4fd9-b688-9b5d715d5896\ndescription: Many failed sign-ins from one IP address, then one from it that worked.\nlevel: high\ntags:\n  - attack.credential_access\n  - attack.t1110\n  - attack.initial_access\n  - attack.t1078\ncorrelation:\n  type: temporal_ordered\n  rules:\n    - failed_sign_ins\n    - successful_sign_in\n  group-by:\n    - principalIp\n  timespan: 10m\n---\ntitle: Five failed sign-ins\nname: failed_sign_ins\ncorrelation:\n  type: event_count\n  rules:\n    - failed_sign_in\n  group-by:\n    - principalIp\n  timespan: 10m\n  condition:\n    gte: 5\n---\ntitle: Failed sign-in\nname: failed_sign_in\ndetection:\n  selection:\n    className: Authentication\n    statusName: Failure\n  condition: selection\n---\ntitle: Successful sign-in\nname: successful_sign_in\ndetection:\n  selection:\n    className: Authentication\n    statusName: Success\n  condition: selection\n",
        evaluation_interval_in_minutes: 5,
        group_by_field: None,
        distinct_count_field: None,
        match_count_threshold: 1,
        response_steps: &[
            LibraryResponseStep {
                id: "ask-owner-success-theirs",
                phase: "Confirm",
                text: "Ask the account's owner whether the successful sign-in after the failures was theirs.",
            },
            LibraryResponseStep {
                id: "reset-password-end-sessions",
                phase: "Contain",
                text: "If the sign-in was not the owner's, reset the account's password and end every session it has.",
            },
            LibraryResponseStep {
                id: "mfa-and-lockout",
                phase: "Fix",
                text: "Make sure every account it went after uses MFA, and lock an account out after repeated failed sign-ins.",
            },
        ],
    },
];

/// The Rule Library entries a ready policy acts on (`getSecurityAutomaticResponseLibraryEntries`).
pub fn library_rule_templates(kind: &str) -> &'static [LibraryRuleTemplate] {
    match kind {
        "Scanners" => SCANNERS_RULES,
        "PasswordGuessing" => PASSWORD_GUESSING_RULES,
        _ => &[],
    }
}

/// Runs a ready policy's Rule Library rules in real time, adding those the project has not got:
/// a rule turned off by the project is left off, one already running in real time is left alone,
/// and past [`MAX_REAL_TIME_RULES`] real-time rules remaining rules stay on their schedule.
///
/// Never returns an error: the policy change stands either way, and the policy's overview shows
/// where each rule stands (`SecurityAutomaticResponseRules.runInRealTime`).
pub async fn run_in_real_time(
    service: &PgService,
    project_id: Uuid,
    kind: &str,
    library_rule_ids: Option<&[&str]>,
) {
    let entries: Vec<&LibraryRuleTemplate> = library_rule_templates(kind)
        .iter()
        .filter(|entry| library_rule_ids.is_none_or(|ids| ids.contains(&entry.id)))
        .collect();
    if entries.is_empty() {
        return;
    }

    let rule_table = match table("DetectionRule") {
        Ok(t) => t,
        Err(error) => {
            tracing::error!(%project_id, kind, %error, "SecurityAutomaticResponseRules: DetectionRule table missing");
            return;
        }
    };

    let root = InteractionProps::root();
    let project_str = project_id.to_string();

    let found = match service
        .find_by(
            rule_table,
            object([("projectId", json!(project_str))]),
            Some(&select(&[
                "_id",
                "name",
                "sigmaRuleYaml",
                "isEnabled",
                "isRealTime",
            ])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &root,
            false,
        )
        .await
    {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(%project_id, kind, %error, "SecurityAutomaticResponseRules: could not read project's detection rules");
            return;
        }
    };

    let rules: Vec<ProjectRule> = found
        .rows
        .iter()
        .filter_map(|row| {
            let id = id_of(row, "_id")?;
            Some(ProjectRule {
                id,
                name: text_of(row, "name").map(String::from),
                sigma_rule_yaml: text_of(row, "sigmaRuleYaml").map(String::from),
                is_enabled: row.get("isEnabled").and_then(Value::as_bool),
                is_real_time: row.get("isRealTime").and_then(Value::as_bool),
            })
        })
        .collect();

    let mut real_time = match service
        .count_by(
            rule_table,
            object([
                ("projectId", json!(project_str)),
                ("isRealTime", json!(true)),
            ]),
            None,
            &root,
            false,
        )
        .await
    {
        Ok(result) => i64::try_from(result.count).unwrap_or(i64::MAX),
        Err(error) => {
            tracing::error!(%project_id, kind, %error, "SecurityAutomaticResponseRules: could not count project's real-time detection rules");
            return;
        }
    };

    for entry in entries {
        if real_time >= MAX_REAL_TIME_RULES {
            tracing::info!(
                %project_id,
                max = MAX_REAL_TIME_RULES,
                rule = entry.title,
                "SecurityAutomaticResponseRules: project runs {MAX_REAL_TIME_RULES} rules in real time already; rule stays on its schedule"
            );
            return;
        }

        let existing = rules
            .iter()
            .find(|rule| is_rule_from_library_entry(rule, (entry.id, entry.title)));

        match existing {
            None => {
                let data = entry.build_real_time_record(project_id);
                match service
                    .create_with(rule_table, CreateBy::new(data, root.clone()))
                    .await
                {
                    Ok(_) => {
                        real_time += 1;
                    }
                    Err(error) => {
                        tracing::warn!(
                            %project_id,
                            rule = entry.title,
                            %error,
                            "SecurityAutomaticResponseRules: library rule could not be added in real time"
                        );
                    }
                }
            }
            Some(rule) => {
                if rule.is_enabled == Some(false) || rule.is_real_time == Some(true) {
                    continue;
                }
                let Ok(rule_id) = Uuid::parse_str(&rule.id) else {
                    continue;
                };
                match service
                    .update_one_by_id(
                        rule_table,
                        rule_id,
                        object([("isRealTime", json!(true))]),
                        None,
                        &root,
                    )
                    .await
                {
                    Ok(_) => {
                        real_time += 1;
                    }
                    Err(error) => {
                        tracing::warn!(
                            %project_id,
                            rule = entry.title,
                            %error,
                            "SecurityAutomaticResponseRules: rule stays on its schedule"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_automatic_response::overview::library_rules;
    use crate::sigma_clickhouse::compile;
    use ou_security::sigma::{parse_definition, DetectionRuleDefinition};
    use ou_security_rules::real_time::real_time_problem;

    #[test]
    fn every_ready_policy_library_rule_parses_compiles_and_fits_real_time() {
        for kind in [
            "Scanners",
            "PasswordGuessing",
            "KnownBadAddresses",
            "Custom",
        ] {
            let templates = library_rule_templates(kind);
            let listed = library_rules(kind);
            assert_eq!(templates.len(), listed.len(), "{kind}");
            for (template, (id, title)) in templates.iter().zip(listed) {
                assert_eq!(template.id, *id);
                assert_eq!(template.title, *title);
                assert!(!template.response_steps.is_empty(), "{title}");
                let parsed = parse_definition(template.sigma_rule_yaml, None);
                assert!(
                    parsed.is_ok(),
                    "library rule `{title}` failed parse: {:?}",
                    parsed.err()
                );
                if let Ok(def) = parsed {
                    assert_eq!(
                        real_time_problem(&def),
                        None,
                        "library rule `{title}` must fit real time"
                    );
                    match &def {
                        DetectionRuleDefinition::Single { rule, .. } => {
                            assert!(compile(rule).is_ok(), "failed to compile `{title}`");
                        }
                        DetectionRuleDefinition::Correlation { steps, .. } => {
                            for step in steps {
                                if let Some(rule) = &step.rule {
                                    assert!(
                                        compile(rule).is_ok(),
                                        "failed to compile step in `{title}`"
                                    );
                                }
                                if let Some(count) = &step.count {
                                    for rule in &count.rules {
                                        assert!(
                                            compile(rule).is_ok(),
                                            "failed to compile count rule in `{title}`"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
