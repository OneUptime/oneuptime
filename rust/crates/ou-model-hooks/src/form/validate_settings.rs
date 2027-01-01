//! Validation of `Form.targetSettings`, `Form.templates`, and `Form.ipWhitelist`.

use super::schema::{target_settings_defs, FormTargetType, SettingKind};
use super::validate_fields::{format_problem_list, is_valid_field_id, normalize_uuid_value};
use super::*;
use crate::js;
use serde_json::Value;
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use url::Url;

/// Validates `Form.targetSettings` against `target_type` (`validateFormTargetSettings`).
pub fn validate_form_target_settings(value: &Value, target_type: FormTargetType) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let Some(obj) = value.as_object() else {
        return Some("Target settings must be an object.".to_string());
    };

    let defs = target_settings_defs(target_type);
    let mut problems: Vec<String> = Vec::new();
    let target = target_type.noun_with_article();

    for (key, raw) in obj {
        let Some(def) = defs.iter().find(|candidate| candidate.key == key) else {
            let allowed_keys: Vec<&str> = defs.iter().map(|d| d.key).collect();
            problems.push(format!(
                "\"{}\" is not a setting of forms that create {target}. Settings: {}.",
                js::slice(key, 60),
                allowed_keys.join(", ")
            ));
            continue;
        };

        if raw.is_null() {
            continue;
        }

        match def.kind {
            SettingKind::Title => match raw.as_str() {
                None => problems.push(format!("{} must be text.", def.title)),
                Some(text) => {
                    let max_len = target_type.title_max_length();
                    if js::length(js::trim(text)) > max_len {
                        problems.push(format!(
                            "{} cannot be more than {max_len} characters.",
                            def.title
                        ));
                    }
                }
            },
            SettingKind::Id(_) => {
                if raw.as_str() != Some("") && normalize_uuid_value(raw).is_none() {
                    problems.push(format!("{} must be an id.", def.title));
                }
            }
            SettingKind::Ids(_) => match raw.as_array() {
                None => problems.push(format!("{} must be a list of ids.", def.title)),
                Some(arr) if arr.len() > FORM_TARGET_SETTING_MAX_IDS => {
                    problems.push(format!(
                        "{} cannot name more than {FORM_TARGET_SETTING_MAX_IDS} records.",
                        def.title
                    ));
                }
                Some(arr) if arr.iter().any(|item| normalize_uuid_value(item).is_none()) => {
                    problems.push(format!("{} must be a list of ids.", def.title));
                }
                Some(_) => {}
            },
            SettingKind::Boolean => {
                if !raw.is_boolean() {
                    problems.push(format!("{} must be true or false.", def.title));
                }
            }
            SettingKind::Url => match raw.as_str() {
                None => problems.push(format!("{} must be a valid URL.", def.title)),
                Some(text) => {
                    let trimmed = js::trim(text);
                    if !trimmed.is_empty() {
                        let lower = trimmed.to_ascii_lowercase();
                        if js::length(trimmed) > WEBHOOK_URL_MAX_LENGTH {
                            problems.push(format!(
                                "{} cannot be more than {WEBHOOK_URL_MAX_LENGTH} characters.",
                                def.title
                            ));
                        } else if !lower.starts_with("http://") && !lower.starts_with("https://") {
                            problems.push(format!(
                                "{} must start with http:// or https://.",
                                def.title
                            ));
                        } else {
                            match Url::parse(trimmed) {
                                Ok(parsed)
                                    if parsed.scheme() == "http" || parsed.scheme() == "https" => {}
                                Ok(_) => problems.push(format!(
                                    "{} must start with http:// or https://.",
                                    def.title
                                )),
                                Err(_) => {
                                    problems.push(format!("{} must be a valid URL.", def.title))
                                }
                            }
                        }
                    }
                }
            },
        }
    }

    if problems.is_empty() {
        None
    } else {
        Some(problems.join(" "))
    }
}

/// How a problem names the template it is about: by its place, and its name once it has one.
pub fn describe_form_template(index: usize, name: Option<&str>) -> String {
    let text = name.map(js::trim).map(|s| js::slice(s, 60)).unwrap_or("");
    if text.is_empty() {
        format!("Template {}", index + 1)
    } else {
        format!("Template {} (\"{text}\")", index + 1)
    }
}

fn is_template_answer_scalar(value: &Value) -> bool {
    match value {
        Value::String(_) | Value::Bool(_) => true,
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        _ => false,
    }
}

fn is_template_answer_value(value: &Value) -> bool {
    match value {
        Value::String(s) => js::length(s) <= FORM_TEMPLATE_ANSWER_MAX_LENGTH,
        Value::Array(items) => {
            items.len() <= FORM_TEMPLATE_MAX_CHOICES
                && items.iter().all(|entry| {
                    is_template_answer_scalar(entry)
                        && entry
                            .as_str()
                            .is_none_or(|s| js::length(s) <= FORM_TEMPLATE_ANSWER_MAX_LENGTH)
                })
        }
        other => is_template_answer_scalar(other),
    }
}

/// Validates `Form.templates` (`validateFormTemplates`).
pub fn validate_form_templates(value: &Value) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let Some(items) = value.as_array() else {
        return Some("Templates must be a list.".to_string());
    };
    if items.len() > FORM_MAX_TEMPLATES {
        return Some(format!(
            "A form cannot have more than {FORM_MAX_TEMPLATES} templates."
        ));
    }

    let mut problems: Vec<String> = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    let mut names: HashSet<String> = HashSet::new();
    let mut defaults: usize = 0;

    for (index, entry) in items.iter().enumerate() {
        let Some(obj) = entry.as_object() else {
            problems.push(format!(
                "{} must be an object.",
                describe_form_template(index, None)
            ));
            continue;
        };

        let label = describe_form_template(index, obj.get("name").and_then(Value::as_str));

        match obj.get("id").and_then(Value::as_str) {
            Some(id) if is_valid_field_id(id) => {
                if !ids.insert(id.to_string()) {
                    problems.push(format!("{label} has the same id as another template."));
                }
            }
            _ => {
                problems.push(format!(
                    "{label} needs an id of letters, digits, \"-\" and \"_\", starting with a letter or digit, at most 64 characters."
                ));
            }
        }

        match obj.get("name").and_then(Value::as_str) {
            Some(name) => {
                let trimmed = js::trim(name);
                if trimmed.is_empty() {
                    problems.push(format!("{label} needs a name."));
                } else if js::length(trimmed) > FORM_TEMPLATE_NAME_MAX_LENGTH {
                    problems.push(format!(
                        "{label}: the name cannot be more than {FORM_TEMPLATE_NAME_MAX_LENGTH} characters."
                    ));
                } else if !names.insert(trimmed.to_ascii_lowercase()) {
                    problems.push(format!("{label} has the same name as another template."));
                }
            }
            None => problems.push(format!("{label} needs a name.")),
        }

        if let Some(is_default) = obj.get("isDefault").filter(|v| !v.is_null()) {
            match is_default.as_bool() {
                None => problems.push(format!("{label}: Default must be true or false.")),
                Some(true) => defaults += 1,
                Some(false) => {}
            }
        }

        if let Some(fs) = obj.get("fieldSettings").filter(|v| !v.is_null()) {
            match fs.as_object() {
                None => problems.push(format!(
                    "{label}: its field settings must be an object keyed by question."
                )),
                Some(settings) => {
                    if settings.len() > FORM_MAX_FIELDS {
                        problems.push(format!(
                            "{label} cannot set more than {FORM_MAX_FIELDS} questions."
                        ));
                    } else if settings.keys().any(|k| !is_valid_field_id(k)) {
                        problems.push(format!(
                            "{label}: its field settings must be keyed by question id."
                        ));
                    } else if settings.values().any(|v| {
                        !v.is_null()
                            && v.as_str()
                                .is_none_or(|s| !FORM_TEMPLATE_FIELD_SETTINGS.contains(&s))
                    }) {
                        problems.push(format!(
                            "{label}: each field setting must be Required, Optional or Hidden."
                        ));
                    }
                }
            }
        }

        if let Some(answers) = obj.get("answers").filter(|v| !v.is_null()) {
            match answers.as_object() {
                None => problems.push(format!(
                    "{label}: its answers must be an object keyed by question."
                )),
                Some(map) => {
                    if map.len() > FORM_MAX_FIELDS {
                        problems.push(format!(
                            "{label} cannot answer more than {FORM_MAX_FIELDS} questions."
                        ));
                    } else if map.keys().any(|k| !is_valid_field_id(k)) {
                        problems.push(format!(
                            "{label}: its answers must be keyed by question id."
                        ));
                    } else if map.values().any(|v| !is_template_answer_value(v)) {
                        problems.push(format!(
                            "{label}: each answer must be text of at most {FORM_TEMPLATE_ANSWER_MAX_LENGTH} characters, a number, true or false, or a list of at most {FORM_TEMPLATE_MAX_CHOICES} of those."
                        ));
                    }
                }
            }
        }
    }

    if defaults > 1 {
        problems.push("Only one template can be the default.".to_string());
    }

    if problems.is_empty() {
        None
    } else {
        Some(format_problem_list(&problems, FORM_MAX_LISTED_PROBLEMS))
    }
}

fn quote_ip_entry(value: &str) -> String {
    if js::length(value) > IP_ALLOWLIST_MAX_QUOTED_LENGTH {
        format!(
            "\"{}...\"",
            js::slice(value, IP_ALLOWLIST_MAX_QUOTED_LENGTH)
        )
    } else {
        format!("\"{value}\"")
    }
}

fn get_ip_entry_problem(entry: &str) -> Option<String> {
    if let Ok(addr) = entry.parse::<IpAddr>() {
        if let IpAddr::V6(v6) = addr {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return Some(format!(
                    "is an IPv4 address written as an IPv6 address - write it as {v4}"
                ));
            }
        }
        return None;
    }

    if let Some((address, prefix)) = entry.split_once('/') {
        if !prefix.contains('/') && !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit())
        {
            if let Ok(v6) = address.parse::<Ipv6Addr>() {
                if let Some(v4) = v6.to_ipv4_mapped() {
                    return Some(format!(
                        "is an IPv4 address written as an IPv6 address - write it as {v4}"
                    ));
                }
                if prefix.len() <= 3 {
                    if let Ok(len) = prefix.parse::<u8>() {
                        if len == 0 {
                            return Some(
                                "is a /0 range, which would match only its own address rather than every network - leave the list empty to allow every network"
                                    .to_string(),
                            );
                        }
                        if len <= 128 {
                            return None;
                        }
                    }
                }
            }
            if address.parse::<Ipv4Addr>().is_ok() && prefix.len() <= 2 {
                if let Ok(len) = prefix.parse::<u8>() {
                    if len == 0 {
                        return Some(
                            "is a /0 range, which would match only its own address rather than every network - leave the list empty to allow every network"
                                .to_string(),
                        );
                    }
                    if len <= 32 {
                        return None;
                    }
                }
            }
        }
    }

    Some("is not an IP address or a CIDR range".to_string())
}

/// Validates the IP allowlist of a status page or a dashboard. One of blank lines only would let
/// nobody in: it is refused in the Dashboard's words (`IpAllowlistCopy.blank`).
pub fn validate_page_ip_allowlist(value: &Value) -> Option<String> {
    if value
        .as_str()
        .is_some_and(|text| !text.is_empty() && js::trim(text).is_empty())
    {
        return Some(
            "Enter at least one IP address or range, or clear the list to allow every address."
                .to_string(),
        );
    }
    validate_form_ip_allowlist(value)
}

/// Validates `Form.ipWhitelist` (`validateFormIpAllowlist`).
pub fn validate_form_ip_allowlist(value: &Value) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let Some(text) = value.as_str() else {
        return Some(format!("IP Allowlist must be text. {IP_ALLOWLIST_HINT}"));
    };

    let mut problems: Vec<String> = Vec::new();
    for (index, raw_line) in text.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let entry = js::trim(line);
        if entry.is_empty() {
            continue;
        }
        if let Some(problem) = get_ip_entry_problem(entry) {
            problems.push(format!(
                "line {} ({}) {problem}",
                index + 1,
                quote_ip_entry(entry)
            ));
        }
    }

    if problems.is_empty() {
        return None;
    }

    let shown = problems
        .iter()
        .take(IP_ALLOWLIST_MAX_PROBLEMS)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    let more = problems.len().saturating_sub(IP_ALLOWLIST_MAX_PROBLEMS);
    let tail = if more > 0 {
        let phrase = if more == 1 { "line is" } else { "lines are" };
        format!("; and {more} more {phrase} not valid either")
    } else {
        String::new()
    };
    Some(format!("IP Allowlist: {shown}{tail}. {IP_ALLOWLIST_HINT}"))
}
