//! What an SLO's burn rate rules and error budget policy tiers need to raise anything: windows
//! that fit in each other, an alert or an incident to raise, words that are text, and a
//! threshold no other tier of the SLO has.

use super::{bad, number, SettingsChecks, Together};
use crate::feed::columns;
use crate::js;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Value};
use std::collections::HashSet;

pub(super) const CHECKS: &[SettingsChecks] = &[
    SettingsChecks {
        table: "ServiceLevelObjectiveBurnRateRule",
        on_create: new_burn_rate_rule,
        on_update: burn_rate_rule,
        together: &[WINDOWS, OUTPUTS],
    },
    SettingsChecks {
        table: POLICY_TIER,
        on_create: new_policy_tier,
        on_update: policy_tier,
        together: &[],
    },
];

pub(super) const POLICY_TIER: &str = "ServiceLevelObjectiveErrorBudgetPolicyTier";

/// The switches of what a record raised by an SLO is, and what each is when nothing is said
/// (`SloRecordOutputOptionFlagDefaults`).
const OUTPUT_SWITCHES: [(&str, bool); 5] = [
    ("isAlertPrivate", false),
    ("autoResolveAlert", true),
    ("isIncidentPrivate", false),
    ("autoResolveIncident", true),
    ("addSloOwnersAsOwners", false),
];

const TITLE_LENGTH: usize = 500;
const MARKDOWN_LENGTH: usize = 50_000;
const WHAT_WE_DO_LENGTH: usize = 10_000;

/// The words of the alerts and incidents an SLO raises (`SLO_RECORD_OUTPUT_TEMPLATE_COLUMNS`).
const TEMPLATES: [(&str, &str, usize); 6] = [
    ("alertTitleTemplate", "Alert title template", TITLE_LENGTH),
    (
        "alertDescriptionTemplate",
        "Alert description template",
        MARKDOWN_LENGTH,
    ),
    (
        "alertRemediationNotes",
        "Alert remediation notes",
        MARKDOWN_LENGTH,
    ),
    (
        "incidentTitleTemplate",
        "Incident title template",
        TITLE_LENGTH,
    ),
    (
        "incidentDescriptionTemplate",
        "Incident description template",
        MARKDOWN_LENGTH,
    ),
    (
        "incidentRemediationNotes",
        "Incident remediation notes",
        MARKDOWN_LENGTH,
    ),
];

/// A switch written as nothing is what it is by default.
fn fill_switches(data: &mut PgRow, switches: &[(&str, bool)]) {
    for (switch, default) in switches {
        if let Some(written) = data.get_mut(*switch).filter(|written| written.is_null()) {
            *written = Value::Bool(*default);
        }
    }
}

/// A template of spaces is none; one that is no text, or too long, is refused.
fn check_templates(data: &mut PgRow) -> Result<(), DbError> {
    for (column, title, most) in TEMPLATES {
        let Some(written) = data.get_mut(column).filter(|written| !written.is_null()) else {
            continue;
        };
        let Some(text) = written.as_str() else {
            return Err(bad(format!("{title} must be text.")));
        };
        let length = js::length(text);
        if js::trim(text).is_empty() {
            *written = Value::Null;
        } else if length > most {
            return Err(bad(format!(
                "{title} must be {most} characters or fewer. It is {length} characters long."
            )));
        }
    }
    Ok(())
}

/// Puts the number `column` spells in its place, if it holds one that `fits`.
fn check_number(
    data: &mut PgRow,
    column: &str,
    fits: fn(f64) -> bool,
    refusal: &str,
) -> Result<(), DbError> {
    let Some(written) = data.get_mut(column).filter(|written| !written.is_null()) else {
        return Ok(());
    };
    let read = number(written).filter(|number| fits(*number));
    *written = js::number_value(read.ok_or_else(|| bad(refusal))?);
    Ok(())
}

const THRESHOLD_REFUSAL: &str = "Burn rate threshold must be greater than 0.";

fn new_burn_rate_rule(data: &mut PgRow) -> Result<(), DbError> {
    if data.get("burnRateThreshold").is_none_or(Value::is_null) {
        return Err(bad(THRESHOLD_REFUSAL));
    }
    burn_rate_rule(data)
}

fn burn_rate_rule(data: &mut PgRow) -> Result<(), DbError> {
    check_number(
        data,
        "burnRateThreshold",
        |threshold| threshold > 0.0,
        THRESHOLD_REFUSAL,
    )?;
    for window in WINDOWS.columns {
        check_number(data, window, |_| true, WINDOWS_ARE_MINUTES)?;
    }
    check_number(
        data,
        "minimumSampleCount",
        |count| count >= 0.0 && count.fract() == 0.0,
        "Minimum sample count must be a whole number greater than or equal to 0.",
    )?;
    check_number(
        data,
        "refireSuppressionMinutes",
        |minutes| minutes >= 0.0,
        "Re-fire suppression must be a number of minutes greater than or equal to 0.",
    )?;
    fill_switches(
        data,
        &[("shouldCreateAlert", true), ("shouldCreateIncident", false)],
    );
    fill_switches(data, &OUTPUT_SWITCHES);
    check_templates(data)
}

const WINDOWS_ARE_MINUTES: &str = "Long window and short window must be a number of minutes.";

/// A rule fires when both windows burn: the short one says that it still does.
const WINDOWS: Together = Together {
    columns: &["longWindowInMinutes", "shortWindowInMinutes"],
    refusal: |rule| {
        let window = |column: &str| rule.get(column).filter(|window| !window.is_null());
        let (Some(long), Some(short)) = (
            window("longWindowInMinutes"),
            window("shortWindowInMinutes"),
        ) else {
            return Some(
                "Long window and short window are required for a burn rate rule.".to_string(),
            );
        };
        let refusal = match (number(long), number(short)) {
            (Some(_), Some(short)) if short <= 0.0 => {
                "Short window must be greater than 0 minutes."
            }
            (Some(long), Some(short)) if long <= short => {
                "Long window must be greater than the short window."
            }
            (Some(_), Some(_)) => return None,
            _ => WINDOWS_ARE_MINUTES,
        };
        Some(refusal.to_string())
    },
    keeps_stored: false,
};

const OUTPUTS: Together = Together {
    columns: &["shouldCreateAlert", "shouldCreateIncident"],
    refusal: |rule| {
        let is_on = |switch: &str, default: bool| {
            let switch = rule.get(switch).and_then(Value::as_bool);
            switch.unwrap_or(default)
        };
        let raises = is_on("shouldCreateAlert", true) || is_on("shouldCreateIncident", false);
        (!raises).then(|| {
            "A burn rate rule must create an alert, declare an incident, or both.".to_string()
        })
    },
    keeps_stored: false,
};

const TIER_THRESHOLD_REFUSAL: &str =
    "The budget-left threshold of an error budget policy tier must be a number from 0 to 100.";

fn new_policy_tier(data: &mut PgRow) -> Result<(), DbError> {
    for column in ["thresholdPercentage", "name", "whatWeDo"] {
        data.entry(column).or_insert(Value::Null);
    }
    policy_tier(data)
}

fn policy_tier(data: &mut PgRow) -> Result<(), DbError> {
    if data.get("thresholdPercentage") == Some(&Value::Null) {
        return Err(bad(TIER_THRESHOLD_REFUSAL));
    }
    check_number(
        data,
        "thresholdPercentage",
        |threshold| (0.0..=100.0).contains(&threshold),
        TIER_THRESHOLD_REFUSAL,
    )?;
    let words = |written: &Value| {
        let text = written.as_str().map(js::trim);
        text.is_some_and(|text| !text.is_empty())
    };
    if let Some(name) = data.get_mut("name") {
        if !words(name) {
            return Err(bad("An error budget policy tier needs a name."));
        }
        *name = Value::from(js::trim(name.as_str().unwrap_or_default()));
    }
    if let Some(what_we_do) = data.get("whatWeDo") {
        if !words(what_we_do) {
            return Err(bad("An error budget policy tier needs a \"what we do\": what the team agreed to do while the SLO is in it."));
        }
        let length = js::length(what_we_do.as_str().unwrap_or_default());
        if length > WHAT_WE_DO_LENGTH {
            return Err(bad(format!("\"What we do\" must be {WHAT_WE_DO_LENGTH} characters or fewer. It is {length} characters long.")));
        }
    }
    fill_switches(
        data,
        &[
            ("shouldCreateAlert", false),
            ("shouldCreateIncident", false),
            ("freezesDeployments", false),
        ],
    );
    fill_switches(data, &OUTPUT_SWITCHES);
    check_templates(data)
}

/// Holds each tier of an SLO's error budget policy to a threshold of its own: of two at one
/// threshold, the budget would only ever reach one (`assertThresholdIsFree`).
#[derive(Debug)]
pub(super) struct TierThresholdHooks;

const SLO_KEYS: [&str; 2] = ["serviceLevelObjectiveId", "serviceLevelObjective"];

impl TierThresholdHooks {
    async fn check_is_free(
        ctx: HookContext<'_>,
        project_id: &str,
        slo_id: &str,
        threshold: f64,
        except_tier: Option<&str>,
    ) -> Result<(), DbError> {
        let of_the_slo = json!({ "projectId": project_id, "serviceLevelObjectiveId": slo_id });
        let tiers = ctx
            .service
            .find_by(
                ctx.table,
                of_the_slo.as_object().cloned().unwrap_or_default(),
                Some(&columns(&["_id", "thresholdPercentage"])),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let is_taken = tiers.rows.iter().any(|tier| {
            let id = tier.get("_id").and_then(relation_id::read);
            let is_itself = id
                .zip(except_tier)
                .is_some_and(|(id, except)| id.eq_ignore_ascii_case(except));
            !is_itself && tier.get("thresholdPercentage").and_then(number) == Some(threshold)
        });
        if is_taken {
            return Err(threshold_is_taken(threshold));
        }
        Ok(())
    }
}

fn threshold_is_taken(threshold: f64) -> DbError {
    let shown = js::to_string(&js::number_value(js::round(threshold * 100.0) / 100.0));
    bad(format!("This SLO's error budget policy already has a tier at {shown}%. Each tier needs a threshold of its own."))
}

#[async_trait]
impl ModelHooks for TierThresholdHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        let tenant = create_by.props.normalized_tenant_id();
        let project_id = tenant.or_else(|| data.get("projectId").and_then(relation_id::read));
        let slo_id = SLO_KEYS
            .iter()
            .find_map(|key| data.get(*key).and_then(relation_id::read));
        let threshold = data.get("thresholdPercentage").and_then(number);
        if let (Some(project_id), Some(slo_id), Some(threshold)) = (project_id, slo_id, threshold) {
            Self::check_is_free(ctx, &project_id, &slo_id, threshold, None).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let written = update_by.data.get("thresholdPercentage").and_then(number);
        let Some(threshold) = written else {
            return Ok(OnUpdate::new(update_by));
        };
        let select = columns(&["_id", "projectId", "serviceLevelObjectiveId"]);
        let tiers = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let mut slos_seen: HashSet<String> = HashSet::new();
        for tier in &tiers {
            let id_in = |column: &str| tier.get(column).and_then(relation_id::read);
            let (Some(id), Some(project_id), Some(slo_id)) = (
                id_in("_id"),
                id_in("projectId"),
                id_in("serviceLevelObjectiveId"),
            ) else {
                continue;
            };
            let slo_id = slo_id.to_lowercase();
            if slos_seen.contains(&slo_id) {
                return Err(threshold_is_taken(threshold));
            }
            Self::check_is_free(ctx, &project_id, &slo_id, threshold, Some(&id)).await?;
            slos_seen.insert(slo_id);
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::saved;
    use super::*;

    const BURN_RATE_RULE: &str = "ServiceLevelObjectiveBurnRateRule";

    /// What `record` with `change` is refused with, or how it is saved.
    fn with(table: &str, mut record: Value, change: &Value) -> Result<Value, String> {
        for (column, value) in change.as_object().into_iter().flatten() {
            record[column] = value.clone();
        }
        saved(CHECKS, table, record)
    }

    fn rule(change: &Value) -> Result<Value, String> {
        let rule = json!({
            "burnRateThreshold": "14.4", "longWindowInMinutes": 60, "shortWindowInMinutes": "5",
        });
        with(BURN_RATE_RULE, rule, change)
    }

    fn tier(change: &Value) -> Result<Value, String> {
        let tier = json!({
            "thresholdPercentage": "25", "name": " Careful ", "whatWeDo": "We stop releases.",
        });
        with(POLICY_TIER, tier, change)
    }

    #[test]
    fn a_burn_rate_rule_keeps_the_numbers_it_was_given() -> Result<(), String> {
        let made = rule(&json!({ "alertTitleTemplate": " ", "autoResolveAlert": null }))?;
        assert_eq!(made["burnRateThreshold"], json!(14.4));
        assert_eq!(made["shortWindowInMinutes"].as_f64(), Some(5.0));
        assert_eq!(made["alertTitleTemplate"], Value::Null);
        assert_eq!(made["autoResolveAlert"], json!(true));
        rule(&json!({ "shouldCreateAlert": false, "shouldCreateIncident": true }))?;
        Ok(())
    }

    #[test]
    fn a_burn_rate_rule_that_could_never_fire_says_why() {
        for (change, answer) in [
            (json!({ "burnRateThreshold": 0 }), THRESHOLD_REFUSAL),
            (json!({ "burnRateThreshold": null }), THRESHOLD_REFUSAL),
            (
                json!({ "longWindowInMinutes": null }),
                "Long window and short window are required for a burn rate rule.",
            ),
            (
                json!({ "longWindowInMinutes": "long" }),
                WINDOWS_ARE_MINUTES,
            ),
            (
                json!({ "shortWindowInMinutes": 0 }),
                "Short window must be greater than 0 minutes.",
            ),
            (
                json!({ "shortWindowInMinutes": 60 }),
                "Long window must be greater than the short window.",
            ),
            (
                json!({ "shouldCreateAlert": false }),
                "A burn rate rule must create an alert, declare an incident, or both.",
            ),
            (
                json!({ "minimumSampleCount": -1 }),
                "Minimum sample count must be a whole number greater than or equal to 0.",
            ),
            (
                json!({ "refireSuppressionMinutes": "" }),
                "Re-fire suppression must be a number of minutes greater than or equal to 0.",
            ),
            (
                json!({ "incidentRemediationNotes": 5 }),
                "Incident remediation notes must be text.",
            ),
            (
                json!({ "alertTitleTemplate": "a".repeat(501) }),
                "Alert title template must be 500 characters or fewer. It is 501 characters long.",
            ),
        ] {
            assert_eq!(rule(&change).err().as_deref(), Some(answer), "{change}");
        }
    }

    #[test]
    fn a_tier_says_when_it_starts_and_what_the_team_does_then() -> Result<(), String> {
        let made = tier(&json!({}))?;
        assert_eq!(made["name"], json!("Careful"));
        assert_eq!(made["thresholdPercentage"].as_f64(), Some(25.0));
        tier(&json!({ "thresholdPercentage": 0 }))?;
        for threshold in [json!(-1), json!(100.5), json!(""), Value::Null] {
            let change = json!({ "thresholdPercentage": threshold });
            assert_eq!(tier(&change).err().as_deref(), Some(TIER_THRESHOLD_REFUSAL));
        }
        let nameless = tier(&json!({ "name": "  " })).err().unwrap_or_default();
        assert_eq!(nameless, "An error budget policy tier needs a name.");
        let aimless = tier(&json!({ "whatWeDo": null })).err().unwrap_or_default();
        assert!(aimless.starts_with("An error budget policy tier needs a \"what we do\""));
        Ok(())
    }
}
