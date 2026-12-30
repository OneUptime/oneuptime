//! The words an SLO's burn rate rules and the tiers of its error budget policy raise their
//! alerts and incidents with (Node's `SloBurnRateTemplate`): the variables a title, a
//! description or remediation notes may name, the built-in templates a blank one follows,
//! and the replacer that fills them in.
//!
//! The Dashboard's forms offer the same variables and prefill the same built-in templates
//! (`packages/Common/Utils/Slo/SloBurnRateTemplate.ts`); the tests below hold these to them.

use crate::slo_feed::{
    format_budget_duration, format_template_number, format_template_request_budget,
    read_policy_tier_threshold, SloFeedRequestBudget,
};
use ou_model_hooks::js;

/// What `{{policyTier}}` says while the SLO is in no tier (`SLO_POLICY_TIER_NONE_TEXT`).
pub const SLO_POLICY_TIER_NONE_TEXT: &str = "None";

/// A burn rate rule's built-in title (`DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE`).
pub const DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE: &str = "SLO burn rate: {{sloName}} — {{ruleName}}";

/// A burn rate rule's built-in description (`DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE`).
pub const DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE: &str = r#"SLO "{{sloName}}" is burning its error budget too fast. Rule "{{ruleName}}": burn rate over the last {{longWindowInMinutes}} minutes is {{longWindowBurnRate}}x and over the last {{shortWindowInMinutes}} minutes is {{shortWindowBurnRate}}x — both at or above the threshold of {{burnRateThreshold}}x. Error budget remaining: {{errorBudgetRemainingPercentage}}% ({{errorBudgetRemainingMinutes}} minutes)."#;

/// The same for a request SLO, whose budget is counted in requests
/// (`DEFAULT_SLO_REQUEST_BURN_RATE_DESCRIPTION_TEMPLATE`).
pub const DEFAULT_SLO_REQUEST_BURN_RATE_DESCRIPTION_TEMPLATE: &str = r#"SLO "{{sloName}}" is burning its error budget too fast. Rule "{{ruleName}}": burn rate over the last {{longWindowInMinutes}} minutes is {{longWindowBurnRate}}x and over the last {{shortWindowInMinutes}} minutes is {{shortWindowBurnRate}}x — both at or above the threshold of {{burnRateThreshold}}x. Error budget remaining: {{errorBudgetRemainingPercentage}}% ({{errorBudgetRemaining}})."#;

/// A policy tier's built-in title (`DEFAULT_SLO_POLICY_TIER_TITLE_TEMPLATE`).
pub const DEFAULT_SLO_POLICY_TIER_TITLE_TEMPLATE: &str =
    "SLO error budget policy: {{sloName}} — {{policyTier}}";

/// A policy tier's built-in description (`DEFAULT_SLO_POLICY_TIER_DESCRIPTION_TEMPLATE`).
pub const DEFAULT_SLO_POLICY_TIER_DESCRIPTION_TEMPLATE: &str = "SLO \"{{sloName}}\" is in the \"{{policyTier}}\" tier of its error budget policy: {{errorBudgetRemainingPercentage}}% of its error budget is left ({{errorBudgetRemaining}}), at or below the tier's {{policyTierThresholdPercentage}}%.\n\n**What we do:** {{policyTierWhatWeDo}}";

/// The most characters an alert's or an incident's title holds (`ColumnLength.LongText`).
pub const RECORD_TITLE_MAX_LENGTH: usize = 500;

/// The description template a burn rate rule's record is rendered with
/// (`getSloBurnRateDescriptionTemplate`): the rule's own. A request SLO's rule whose template
/// is still the built-in text - the form fills it in, so most rules store it - follows the
/// request SLO's built-in text instead, rather than say "( minutes)".
pub fn burn_rate_description_template(
    template: Option<&str>,
    is_request_sli: bool,
) -> Option<&str> {
    let is_built_in =
        template.is_some_and(|text| js::trim(text) == DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE);
    if is_request_sli && is_built_in {
        return Some(DEFAULT_SLO_REQUEST_BURN_RATE_DESCRIPTION_TEMPLATE);
    }
    template.filter(|text| !text.is_empty())
}

/// What the evaluation knows of the SLO when a rule or a tier raises something
/// (`SloPolicyTierTemplateContext`).
#[derive(Debug, Clone)]
pub struct SloTemplateContext<'a> {
    /// The SLO.
    pub slo_id: String,
    /// Its name.
    pub slo_name: &'a str,
    /// Its page in the Dashboard.
    pub slo_link: String,
    /// Its status after this evaluation.
    pub slo_status: &'a str,
    /// Its target, in percent.
    pub target_percentage: f64,
    /// Its SLI over its window, in percent.
    pub current_sli_percentage: f64,
    /// The error budget left, in percent.
    pub error_budget_remaining_percentage: f64,
    /// The error budget left, in seconds (signed).
    pub error_budget_remaining_seconds: f64,
    /// A request SLO's budget, said in requests in place of the seconds.
    pub request_budget: Option<&'a SloFeedRequestBudget>,
    /// Whether its window is a calendar month rather than a rolling one.
    pub is_calendar_month: bool,
    /// A rolling window's days.
    pub window_days: Option<u32>,
    /// A calendar month's time zone.
    pub timezone: Option<&'a str>,
    /// The time zone of its service hours, when it is measured over them alone.
    pub service_hours_timezone: Option<&'a str>,
    /// The tier of its error budget policy it is in after this evaluation.
    pub policy_tier: Option<SloTemplatePolicyTier<'a>>,
}

/// A tier of the error budget policy as the templates read it (`SloPolicyTierTemplateValues`).
#[derive(Debug, Clone, Copy)]
pub struct SloTemplatePolicyTier<'a> {
    /// Its name.
    pub name: &'a str,
    /// Its threshold, in percent of the budget left.
    pub threshold_percentage: f64,
    /// What the team agreed to do in it.
    pub what_we_do: &'a str,
}

/// The burn that made a rule fire.
#[derive(Debug, Clone, Copy)]
pub struct SloTemplateBurnRate<'a> {
    /// The rule's name.
    pub rule_name: &'a str,
    /// Its threshold.
    pub threshold: f64,
    /// The burn rate over its long window.
    pub long_window_burn_rate: f64,
    /// The burn rate over its short window.
    pub short_window_burn_rate: f64,
    /// Its long window, in minutes.
    pub long_window_in_minutes: u32,
    /// Its short window, in minutes.
    pub short_window_in_minutes: u32,
}

/// What each variable says (`SloBurnRateTemplateVariables`): what `{{name}}` is replaced by,
/// also quoted by the feed items, which say the numbers the record carries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SloTemplateVariables {
    pub slo_name: String,
    pub slo_id: String,
    pub slo_link: String,
    pub slo_status: String,
    pub rule_name: String,
    pub burn_rate_threshold: String,
    pub long_window_burn_rate: String,
    pub short_window_burn_rate: String,
    pub long_window_in_minutes: String,
    pub short_window_in_minutes: String,
    pub target_percentage: String,
    pub current_sli_percentage: String,
    pub error_budget_remaining_percentage: String,
    pub error_budget_remaining: String,
    pub error_budget_remaining_minutes: String,
    pub window_description: String,
    pub policy_tier: String,
    pub policy_tier_threshold_percentage: String,
    pub policy_tier_what_we_do: String,
}

impl SloTemplateVariables {
    /// The variables of a record of the SLO (`buildSloBurnRateTemplateVariables`): `burn` says
    /// what made a rule fire. A tier has none (`buildSloPolicyTierTemplateVariables`), and the
    /// rule's variables are empty in its templates.
    pub fn new(context: &SloTemplateContext<'_>, burn: Option<&SloTemplateBurnRate<'_>>) -> Self {
        let burn_number = |of: fn(&SloTemplateBurnRate<'_>) -> f64| {
            burn.map(|burn| format_template_number(of(burn)))
                .unwrap_or_default()
        };
        let tier = context.policy_tier.as_ref();
        Self {
            slo_name: context.slo_name.to_string(),
            slo_id: context.slo_id.clone(),
            slo_link: context.slo_link.clone(),
            slo_status: context.slo_status.to_string(),
            rule_name: burn
                .map(|burn| burn.rule_name.to_string())
                .unwrap_or_default(),
            burn_rate_threshold: burn_number(|burn| burn.threshold),
            long_window_burn_rate: burn_number(|burn| burn.long_window_burn_rate),
            short_window_burn_rate: burn_number(|burn| burn.short_window_burn_rate),
            long_window_in_minutes: burn_number(|burn| f64::from(burn.long_window_in_minutes)),
            short_window_in_minutes: burn_number(|burn| f64::from(burn.short_window_in_minutes)),
            target_percentage: format_template_number(context.target_percentage),
            current_sli_percentage: format_template_number(context.current_sli_percentage),
            error_budget_remaining_percentage: format_template_number(
                context.error_budget_remaining_percentage,
            ),
            error_budget_remaining: match context.request_budget {
                Some(budget) => format_template_request_budget(budget),
                None => format_budget_duration(context.error_budget_remaining_seconds),
            },
            error_budget_remaining_minutes: match context.request_budget {
                Some(_) => String::new(),
                None => format_template_number(context.error_budget_remaining_seconds / 60.0),
            },
            window_description: describe_window(context),
            policy_tier: tier
                .map(|tier| js::trim(tier.name))
                .filter(|name| !name.is_empty())
                .unwrap_or(SLO_POLICY_TIER_NONE_TEXT)
                .to_string(),
            policy_tier_threshold_percentage: tier
                .and_then(|tier| read_policy_tier_threshold(Some(tier.threshold_percentage)))
                .map(format_template_number)
                .unwrap_or_default(),
            policy_tier_what_we_do: tier
                .map(|tier| tier.what_we_do.to_string())
                .unwrap_or_default(),
        }
    }

    /// What the variable `name` says; `None` for a name that is none of them.
    pub fn get(&self, name: &str) -> Option<&str> {
        Some(match name {
            "sloName" => &self.slo_name,
            "sloId" => &self.slo_id,
            "sloLink" => &self.slo_link,
            "sloStatus" => &self.slo_status,
            "ruleName" => &self.rule_name,
            "burnRateThreshold" => &self.burn_rate_threshold,
            "longWindowBurnRate" => &self.long_window_burn_rate,
            "shortWindowBurnRate" => &self.short_window_burn_rate,
            "longWindowInMinutes" => &self.long_window_in_minutes,
            "shortWindowInMinutes" => &self.short_window_in_minutes,
            "targetPercentage" => &self.target_percentage,
            "currentSliPercentage" => &self.current_sli_percentage,
            "errorBudgetRemainingPercentage" => &self.error_budget_remaining_percentage,
            "errorBudgetRemaining" => &self.error_budget_remaining,
            "errorBudgetRemainingMinutes" => &self.error_budget_remaining_minutes,
            "windowDescription" => &self.window_description,
            "policyTier" => &self.policy_tier,
            "policyTierThresholdPercentage" => &self.policy_tier_threshold_percentage,
            "policyTierWhatWeDo" => &self.policy_tier_what_we_do,
            _ => return None,
        })
    }
}

/// The SLO's window in words (`describeWindow`): `rolling 30-day window`, or
/// `calendar month (Europe/Madrid)`, and `during service hours (Europe/Madrid)` when only they
/// count.
fn describe_window(context: &SloTemplateContext<'_>) -> String {
    let window = if context.is_calendar_month {
        let timezone = context.timezone.filter(|zone| !zone.is_empty());
        format!("calendar month ({})", timezone.unwrap_or("UTC"))
    } else {
        let days = context.window_days.filter(|days| *days > 0).unwrap_or(30);
        format!("rolling {days}-day window")
    };
    match context.service_hours_timezone {
        Some(timezone) => format!("{window} during service hours ({timezone})"),
        None => window,
    }
}

/// `template` with its `{{variables}}` filled in (`renderSloBurnRateTemplate`), or `None` for
/// a blank one. One pass over the template: a value that holds `{{ruleName}}` itself is
/// written as it is. Spaces inside the braces are allowed, and a name that is no variable is
/// left as written, so a typo shows up in the alert.
pub fn render_slo_template(
    template: Option<&str>,
    variables: &SloTemplateVariables,
) -> Option<String> {
    let template = template.filter(|text| !js::trim(text).is_empty())?;
    let mut rendered = String::with_capacity(template.len() + 64);
    let mut rest = template;
    while let Some(at) = rest.find("{{") {
        rendered.push_str(&rest[..at]);
        rest = &rest[at..];
        let value =
            placeholder(rest).and_then(|(name, length)| Some((variables.get(name)?, length)));
        match value {
            Some((value, length)) => {
                rendered.push_str(value);
                rest = &rest[length..];
            }
            // No placeholder of a variable opens here: one may at the next brace.
            None => {
                rendered.push_str(&rest[..1]);
                rest = &rest[1..];
            }
        }
    }
    rendered.push_str(rest);
    Some(rendered)
}

/// The placeholder `text` opens with - `{{`, a name of letters, digits and underscores that
/// white space may surround, `}}` - as its name and its length; `None` when it opens none.
fn placeholder(text: &str) -> Option<(&str, usize)> {
    let inside = text.strip_prefix("{{")?.trim_start_matches(js::is_space);
    let name_length = inside
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|length| *length > 0)?;
    let after = inside[name_length..]
        .trim_start_matches(js::is_space)
        .strip_prefix("}}")?;
    Some((&inside[..name_length], text.len() - after.len()))
}

/// What one output of a rule or a tier says, an alert or an incident (`SloRecordOutputCopy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloRecordCopy {
    /// Its title.
    pub title: String,
    /// Its description.
    pub description: String,
    /// Its remediation notes, when its template has any: there are no built-in ones.
    pub remediation_notes: Option<String>,
}

impl SloRecordCopy {
    /// Renders an output's templates (`renderSloRecordOutputCopy`); a blank title or
    /// description follows the built-in one.
    pub fn render(
        title: Option<&str>,
        description: Option<&str>,
        remediation_notes: Option<&str>,
        built_in: &SloBuiltInTemplates,
        variables: &SloTemplateVariables,
    ) -> Self {
        let built_in_of =
            |template: &str| render_slo_template(Some(template), variables).unwrap_or_default();
        Self {
            title: to_record_title(render_slo_template(title, variables), || {
                built_in_of(built_in.title)
            }),
            description: render_slo_template(description, variables)
                .unwrap_or_else(|| built_in_of(built_in.description)),
            remediation_notes: render_slo_template(remediation_notes, variables)
                .filter(|notes| !notes.is_empty()),
        }
    }
}

/// The built-in templates a blank title or description follows.
#[derive(Debug, Clone, Copy)]
pub struct SloBuiltInTemplates {
    /// The title's.
    pub title: &'static str,
    /// The description's.
    pub description: &'static str,
}

impl SloBuiltInTemplates {
    /// A burn rate rule's, for a request SLO or one that measures time.
    pub const fn burn_rate(is_request_sli: bool) -> Self {
        Self {
            title: DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE,
            description: if is_request_sli {
                DEFAULT_SLO_REQUEST_BURN_RATE_DESCRIPTION_TEMPLATE
            } else {
                DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE
            },
        }
    }

    /// A policy tier's.
    pub const POLICY_TIER: Self = Self {
        title: DEFAULT_SLO_POLICY_TIER_TITLE_TEMPLATE,
        description: DEFAULT_SLO_POLICY_TIER_DESCRIPTION_TEMPLATE,
    };
}

/// A rendered title as a record's title holds it (`toRecordTitle`): on one line, the built-in
/// one when nothing is left of it, and cut with an ellipsis where its column ends.
fn to_record_title(rendered: Option<String>, built_in: impl FnOnce() -> String) -> String {
    let title = rendered
        .map(|title| collapse_line_break_runs(&title))
        .filter(|title| !js::trim(title).is_empty())
        .unwrap_or_else(built_in);
    if title.chars().count() <= RECORD_TITLE_MAX_LENGTH {
        return title;
    }
    let mut cut: String = title.chars().take(RECORD_TITLE_MAX_LENGTH - 1).collect();
    cut.push('…');
    cut
}

/// `text` with every run of white space (as JavaScript's `\s` reads it) that holds a `\r` or a
/// `\n` made one space, and every other run left as it is (`collapseLineBreakRuns`,
/// `Common/Utils/LineBreakRuns.ts`): a title is one line. Each run is read once.
fn collapse_line_break_runs(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if !js::is_space(c) {
            collapsed.push(c);
            continue;
        }
        let mut end = start + c.len_utf8();
        let mut holds_line_break = matches!(c, '\r' | '\n');
        while let Some(&(at, next)) = chars.peek() {
            if !js::is_space(next) {
                break;
            }
            holds_line_break |= matches!(next, '\r' | '\n');
            end = at + next.len_utf8();
            chars.next();
        }
        if holds_line_break {
            collapsed.push(' ');
        } else {
            collapsed.push_str(&text[start..end]);
        }
    }
    collapsed
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODE_MODULE: &str =
        include_str!("../../../../packages/Common/Utils/Slo/SloBurnRateTemplate.ts");

    fn context() -> SloTemplateContext<'static> {
        SloTemplateContext {
            slo_id: "slo-1".to_string(),
            slo_name: "Checkout availability",
            slo_link: "https://oneuptime.test/dashboard/p/slos/slo-1".to_string(),
            slo_status: "At Risk",
            target_percentage: 99.9,
            current_sli_percentage: 99.874_9,
            error_budget_remaining_percentage: 42.504,
            error_budget_remaining_seconds: 1102.2,
            request_budget: None,
            is_calendar_month: false,
            window_days: Some(30),
            timezone: None,
            service_hours_timezone: None,
            policy_tier: Some(SloTemplatePolicyTier {
                name: " Reliability first ",
                threshold_percentage: 50.0,
                what_we_do: "Only reliability work ships.",
            }),
        }
    }

    const BURN: SloTemplateBurnRate<'static> = SloTemplateBurnRate {
        rule_name: "Fast burn",
        threshold: 14.4,
        long_window_burn_rate: 21.504,
        short_window_burn_rate: 36.0,
        long_window_in_minutes: 60,
        short_window_in_minutes: 5,
    };

    #[test]
    fn the_built_in_templates_are_the_ones_the_dashboard_prefills() {
        // As the module writes each: a string between single or double quotes.
        let as_written = |text: &str| text.replace('\n', "\\n");
        for (template, quote) in [
            (DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE, '"'),
            (DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE, '\''),
            (DEFAULT_SLO_REQUEST_BURN_RATE_DESCRIPTION_TEMPLATE, '\''),
            (DEFAULT_SLO_POLICY_TIER_TITLE_TEMPLATE, '"'),
            (DEFAULT_SLO_POLICY_TIER_DESCRIPTION_TEMPLATE, '\''),
        ] {
            let mut text = as_written(template);
            if quote == '\'' {
                text = text.replace('\'', "\\'");
            }
            assert!(
                NODE_MODULE.contains(&format!("{quote}{text}{quote}")),
                "{text}"
            );
        }
        assert!(NODE_MODULE.contains(&format!(
            "SLO_POLICY_TIER_NONE_TEXT: string = \"{SLO_POLICY_TIER_NONE_TEXT}\""
        )));
    }

    #[test]
    fn every_variable_the_dashboard_offers_is_filled_in() -> Result<(), &'static str> {
        let names: Vec<&str> = NODE_MODULE
            .split_once("export enum SloBurnRateTemplateVariable {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .ok_or("the enum")?
            .0
            .lines()
            .filter_map(|line| line.split('"').nth(1))
            .collect();
        assert_eq!(names.len(), 19, "{names:?}");
        let variables = SloTemplateVariables::new(&context(), Some(&BURN));
        for name in names {
            let value = variables.get(name).ok_or("a variable the server lacks")?;
            assert!(!value.is_empty(), "{name}");
        }
        assert_eq!(variables.get("constructor"), None);
        Ok(())
    }

    #[test]
    fn a_rule_says_the_numbers_that_made_it_fire() {
        let variables = SloTemplateVariables::new(&context(), Some(&BURN));
        let render = |template| render_slo_template(Some(template), &variables);
        assert_eq!(
            render(DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE).as_deref(),
            Some("SLO burn rate: Checkout availability — Fast burn")
        );
        assert_eq!(
            render(DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE).as_deref(),
            Some(
                r#"SLO "Checkout availability" is burning its error budget too fast. Rule "Fast burn": burn rate over the last 60 minutes is 21.5x and over the last 5 minutes is 36x — both at or above the threshold of 14.4x. Error budget remaining: 42.5% (18.37 minutes)."#
            )
        );
        assert_eq!(
            render("{{windowDescription}}|{{policyTier}}|{{policyTierThresholdPercentage}}|{{errorBudgetRemaining}}|{{currentSliPercentage}}")
                .as_deref(),
            Some("rolling 30-day window|Reliability first|50|18m 22s|99.87")
        );
    }

    #[test]
    fn a_tier_has_none_of_the_rules_variables() {
        let variables = SloTemplateVariables::new(&context(), None);
        assert_eq!(
            render_slo_template(
                Some("[{{ruleName}}{{burnRateThreshold}}{{longWindowBurnRate}}{{shortWindowBurnRate}}{{longWindowInMinutes}}{{shortWindowInMinutes}}]"),
                &variables
            )
            .as_deref(),
            Some("[]")
        );
        assert_eq!(
            render_slo_template(Some(DEFAULT_SLO_POLICY_TIER_DESCRIPTION_TEMPLATE), &variables)
                .as_deref(),
            Some("SLO \"Checkout availability\" is in the \"Reliability first\" tier of its error budget policy: 42.5% of its error budget is left (18m 22s), at or below the tier's 50%.\n\n**What we do:** Only reliability work ships.")
        );
    }

    #[test]
    fn a_request_slo_says_its_budget_in_requests() {
        let budget = SloFeedRequestBudget {
            sli_type: "Request Success".to_string(),
            remaining_events: -1234.4,
        };
        let context = SloTemplateContext {
            request_budget: Some(&budget),
            is_calendar_month: true,
            timezone: Some("Europe/Madrid"),
            policy_tier: None,
            ..context()
        };
        let variables = SloTemplateVariables::new(&context, Some(&BURN));
        assert_eq!(
            render_slo_template(
                Some("{{errorBudgetRemaining}}|{{errorBudgetRemainingMinutes}}|{{windowDescription}}|{{policyTier}}|{{policyTierWhatWeDo}}"),
                &variables
            )
            .as_deref(),
            Some("-1,234 failed requests||calendar month (Europe/Madrid)|None|")
        );
        let window_during = |context: SloTemplateContext<'_>| {
            describe_window(&SloTemplateContext {
                service_hours_timezone: Some("America/Detroit"),
                ..context
            })
        };
        assert_eq!(
            window_during(context),
            "calendar month (Europe/Madrid) during service hours (America/Detroit)"
        );
        assert_eq!(
            window_during(self::context()),
            "rolling 30-day window during service hours (America/Detroit)"
        );
        // The template the form stored is the built-in one, which says minutes.
        let stored = format!(" {DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE}\n");
        assert_eq!(
            burn_rate_description_template(Some(&stored), true),
            Some(DEFAULT_SLO_REQUEST_BURN_RATE_DESCRIPTION_TEMPLATE)
        );
        assert_eq!(
            burn_rate_description_template(Some(&stored), false),
            Some(stored.as_str())
        );
        assert_eq!(
            burn_rate_description_template(Some("Ours."), true),
            Some("Ours.")
        );
        assert_eq!(burn_rate_description_template(Some(""), false), None);
    }

    #[test]
    fn a_template_is_read_once_and_a_typo_is_left_as_written() {
        let mut variables = SloTemplateVariables::new(&context(), Some(&BURN));
        variables.slo_name = "{{ruleName}} $& {{sloName}}".to_string();
        let render = |template| render_slo_template(Some(template), &variables);
        assert_eq!(
            render("{{ sloName\n}}!").as_deref(),
            Some("{{ruleName}} $& {{sloName}}!")
        );
        assert_eq!(
            render("{{slonname}} {{#each}} {{}} {{ruleName} {{{ruleName}}} {{").as_deref(),
            Some("{{slonname}} {{#each}} {{}} {{ruleName} {Fast burn} {{")
        );
        assert_eq!(
            render("{{ rule name }} é{{ruleName}}é").as_deref(),
            Some("{{ rule name }} éFast burné")
        );
        for blank in [None, Some(""), Some(" \n\t")] {
            assert_eq!(render_slo_template(blank, &variables), None);
        }
    }

    #[test]
    fn a_title_is_one_line_never_blank_and_fits_its_column() {
        let built_in = || "Built in".to_string();
        assert_eq!(
            to_record_title(Some("Two \n lines  kept".to_string()), built_in),
            "Two lines  kept"
        );
        // A template that renders to nothing follows the built-in one.
        assert_eq!(
            to_record_title(Some("\r\n ".to_string()), built_in),
            "Built in"
        );
        assert_eq!(to_record_title(None, built_in), "Built in");
        let long = to_record_title(Some("🔥".repeat(501)), built_in);
        assert_eq!(long.chars().count(), RECORD_TITLE_MAX_LENGTH);
        assert!(long.ends_with("🔥…"), "{long}");
        let fits = "a".repeat(RECORD_TITLE_MAX_LENGTH);
        assert_eq!(to_record_title(Some(fits.clone()), built_in), fits);
    }

    #[test]
    fn only_runs_of_white_space_that_hold_a_line_break_become_one_space() {
        assert_eq!(
            collapse_line_break_runs("a\t \u{a0}b \r\n\u{2028} c\n"),
            "a\t \u{a0}b c "
        );
        // U+2028 is white space to `\s` but no line break to `[\r\n]`.
        assert_eq!(collapse_line_break_runs("a\u{2028}b"), "a\u{2028}b");
        assert_eq!(collapse_line_break_runs("é\n\nè"), "é è");
        assert_eq!(collapse_line_break_runs(""), "");
    }

    #[test]
    fn blank_templates_follow_the_built_in_ones_and_blank_notes_are_none() {
        let variables = SloTemplateVariables::new(&context(), Some(&BURN));
        let copy = SloRecordCopy::render(
            Some(" "),
            None,
            Some("\n"),
            &SloBuiltInTemplates::burn_rate(false),
            &variables,
        );
        assert_eq!(
            copy.title,
            "SLO burn rate: Checkout availability — Fast burn"
        );
        assert!(copy.description.ends_with("42.5% (18.37 minutes)."));
        assert_eq!(copy.remediation_notes, None);
        let copy = SloRecordCopy::render(
            Some("{{policyTierThresholdPercentage}}"),
            Some("{{ruleName}}"),
            Some("Roll back {{sloName}}."),
            &SloBuiltInTemplates::POLICY_TIER,
            &SloTemplateVariables::new(
                &SloTemplateContext {
                    policy_tier: None,
                    ..self::context()
                },
                None,
            ),
        );
        // The title rendered to nothing, so the built-in one stands in; a description may be
        // empty, as its template asked.
        assert_eq!(
            copy.title,
            "SLO error budget policy: Checkout availability — None"
        );
        assert_eq!(copy.description, "");
        assert_eq!(
            copy.remediation_notes.as_deref(),
            Some("Roll back Checkout availability.")
        );
    }
}
