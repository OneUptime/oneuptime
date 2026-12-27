//! The plans a server sells (Node's `Common/Types/Billing/SubscriptionPlan.ts`),
//! read from its `SUBSCRIPTION_PLAN_*` environment variables as Node reads
//! them.

use crate::BillingError;

/// A plan one `SUBSCRIPTION_PLAN_*` variable defines (Node's
/// `SubscriptionPlan`):
/// `name,monthlyPlanId,yearlyPlanId,monthlyUSD,yearlyUSD,order,trialDays`.
///
/// Its numbers are read as JavaScript's `parseInt` reads them: `None` where
/// Node has `NaN`. A part the value leaves out is `None` too, as Node's is
/// `undefined`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionPlan {
    name: String,
    monthly_plan_id: Option<String>,
    yearly_plan_id: Option<String>,
    monthly_subscription_amount_in_usd: Option<i64>,
    yearly_subscription_amount_in_usd: Option<i64>,
    order: Option<i64>,
    trial_period_in_days: Option<i64>,
}

impl SubscriptionPlan {
    /// The plan one variable's value defines.
    pub fn from_env_value(value: &str) -> Self {
        let parts: Vec<&str> = value.split(',').collect();
        let part = |at: usize| parts.get(at).copied();
        Self {
            name: part(0).unwrap_or_default().to_string(),
            monthly_plan_id: part(1).map(str::to_string),
            yearly_plan_id: part(2).map(str::to_string),
            monthly_subscription_amount_in_usd: parse_int(part(3)),
            yearly_subscription_amount_in_usd: parse_int(part(4)),
            order: parse_int(part(5)),
            trial_period_in_days: parse_int(part(6)),
        }
    }

    /// Its name, which is the project's `PlanType` (`getName`).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The payment provider's id of its monthly price (`getMonthlyPlanId`).
    pub fn monthly_plan_id(&self) -> Option<&str> {
        self.monthly_plan_id.as_deref()
    }

    /// The payment provider's id of its yearly price (`getYearlyPlanId`).
    pub fn yearly_plan_id(&self) -> Option<&str> {
        self.yearly_plan_id.as_deref()
    }

    /// What it costs a month, in dollars (`getMonthlySubscriptionAmountInUSD`).
    pub fn monthly_subscription_amount_in_usd(&self) -> Option<i64> {
        self.monthly_subscription_amount_in_usd
    }

    /// What it costs a year, in dollars (`getYearlySubscriptionAmountInUSD`).
    pub fn yearly_subscription_amount_in_usd(&self) -> Option<i64> {
        self.yearly_subscription_amount_in_usd
    }

    /// Where it ranks among the plans (`getPlanOrder`).
    pub fn plan_order(&self) -> Option<i64> {
        self.order
    }

    /// The days a new subscription to it is a trial (`getTrialPeriod`).
    pub fn trial_period(&self) -> Option<i64> {
        self.trial_period_in_days
    }

    /// Whether its price is agreed with each customer: a monthly price of
    /// -1 (`isCustomPricing`).
    pub fn is_custom_pricing(&self) -> bool {
        self.monthly_subscription_amount_in_usd == Some(-1)
    }

    /// Whether `plan_id` is its monthly or its yearly price.
    fn has_plan_id(&self, plan_id: &str) -> bool {
        self.monthly_plan_id() == Some(plan_id) || self.yearly_plan_id() == Some(plan_id)
    }
}

/// The variables a server's plans are defined in.
const PLAN_VARIABLES: [&str; 5] = [
    "SUBSCRIPTION_PLAN_FREE",
    "SUBSCRIPTION_PLAN_BASIC",
    "SUBSCRIPTION_PLAN_GROWTH",
    "SUBSCRIPTION_PLAN_SCALE",
    "SUBSCRIPTION_PLAN_ENTERPRISE",
];

/// The plans the server's environment defines, in their order (Node's
/// `SubscriptionPlan.getSubscriptionPlans` and the lookups it serves).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubscriptionPlans {
    plans: Vec<SubscriptionPlan>,
}

impl SubscriptionPlans {
    /// The plans of a server whose settings `setting` reads: what one of them holds, by its name.
    pub fn from_settings(setting: impl Fn(&str) -> Option<String>) -> Self {
        Self::from_env(
            PLAN_VARIABLES
                .into_iter()
                .filter_map(|name| Some((name, setting(name)?))),
        )
    }

    /// The plans the `SUBSCRIPTION_PLAN_*` variables among `vars` define,
    /// by their order. A plan whose order is not a number sorts as 0: Node
    /// compares its `NaN` as equal to every order, and leaves it wherever
    /// its sort meets it.
    pub fn from_env<I, K, V>(vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut plans: Vec<SubscriptionPlan> = vars
            .into_iter()
            .filter(|(name, _)| name.as_ref().starts_with("SUBSCRIPTION_PLAN_"))
            .map(|(_, value)| SubscriptionPlan::from_env_value(value.as_ref()))
            .collect();
        plans.sort_by_key(|plan| plan.order.unwrap_or_default());
        Self { plans }
    }

    /// Every plan, by its order (`getSubscriptionPlans`).
    pub fn plans(&self) -> &[SubscriptionPlan] {
        &self.plans
    }

    /// The plan whose monthly or yearly price is `plan_id`
    /// (`getSubscriptionPlanById`).
    pub fn by_id(&self, plan_id: &str) -> Option<&SubscriptionPlan> {
        self.plans.iter().find(|plan| plan.has_plan_id(plan_id))
    }

    /// Whether `plan_id` is one of the plans' prices (`isValidPlanId`).
    pub fn is_valid_plan_id(&self, plan_id: &str) -> bool {
        self.by_id(plan_id).is_some()
    }

    /// The name of the plan `plan_id` is a price of (`getPlanType`), or
    /// Node's 400 "Plan ID is invalid".
    pub fn plan_type(&self, plan_id: &str) -> Result<&str, BillingError> {
        self.by_id(plan_id)
            .map(SubscriptionPlan::name)
            .ok_or_else(|| BillingError::BadData("Plan ID is invalid".to_string()))
    }

    /// The plan named `plan_type` (`getSubscriptionPlanFromPlanSelect`), or
    /// Node's 400 "Invalid Plan".
    pub fn by_plan_type(&self, plan_type: &str) -> Result<&SubscriptionPlan, BillingError> {
        self.plans
            .iter()
            .find(|plan| plan.name == plan_type)
            .ok_or_else(|| BillingError::BadData("Invalid Plan".to_string()))
    }

    /// Whether a feature sold from `feature_plan` up is part of
    /// `current_plan` (`isFeatureAccessibleOnCurrentPlan`). An order that is
    /// not a number never ranks above another, as Node's `NaN` does not.
    pub fn is_feature_accessible_on_current_plan(
        &self,
        feature_plan: &str,
        current_plan: &str,
    ) -> Result<bool, BillingError> {
        let feature = self.by_plan_type(feature_plan)?.order;
        let current = self.by_plan_type(current_plan)?.order;
        Ok(!matches!((feature, current), (Some(feature), Some(current)) if feature > current))
    }

    /// Whether `plan_id` is a plan's yearly price (`isYearlyPlan`).
    pub fn is_yearly_plan(&self, plan_id: &str) -> bool {
        self.by_id(plan_id)
            .is_some_and(|plan| plan.yearly_plan_id() == Some(plan_id))
    }

    /// Whether `plan_id` is a price of nothing (`isFreePlan`): the monthly
    /// price of a plan costing 0 a month, or the yearly price of one costing
    /// 0 a year.
    pub fn is_free_plan(&self, plan_id: &str) -> bool {
        self.by_id(plan_id).is_some_and(|plan| {
            (plan.monthly_plan_id() == Some(plan_id)
                && plan.monthly_subscription_amount_in_usd == Some(0))
                || (plan.yearly_plan_id() == Some(plan_id)
                    && plan.yearly_subscription_amount_in_usd == Some(0))
        })
    }

    /// Whether a project is on the Free plan, whose row names its plan `plan_name` and the
    /// price it pays `plan_id`: either of them says so.
    pub fn is_on_free_plan(&self, plan_name: Option<&str>, plan_id: Option<&str>) -> bool {
        let is_free = |name: &str| name.eq_ignore_ascii_case("Free");
        plan_name.is_some_and(is_free)
            || plan_id
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .and_then(|id| self.by_id(id))
                .is_some_and(|plan| is_free(plan.name()))
    }

    /// Whether `plan_id` is the monthly price of a plan priced with each
    /// customer (`isCustomPricingPlan`).
    pub fn is_custom_pricing_plan(&self, plan_id: &str) -> bool {
        self.by_id(plan_id)
            .is_some_and(|plan| plan.monthly_plan_id() == Some(plan_id) && plan.is_custom_pricing())
    }
}

/// Maximum active monitors allowed on the Free plan (`AllowedActiveMonitorCountInFreePlan`).
pub const ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN: usize = 10;

/// The switch column that turns a plan-gated table's record off below the plan
/// (`PlanGatedTable.ts`).
pub const PLAN_GATED_TABLE_SWITCH_COLUMN: &str = "isEnabled";

/// Formats Node's 402 plan-upgrade refusal (`BillingPermission.ts`).
pub fn plan_upgrade_required_message(required_plan: &str) -> String {
    format!("Please upgrade your plan to {required_plan} to access this feature")
}

/// Returns `true` when an update payload writes at least one key and every written key is
/// `isEnabled = false` on a table that has a boolean `isEnabled` switch column
/// (`PlanGatedTable.isPlanGatedTableSwitchOff`).
pub fn is_plan_gated_table_switch_off(
    table_has_is_enabled_bool: bool,
    written_columns: &[(String, bool)],
) -> bool {
    if !table_has_is_enabled_bool || written_columns.is_empty() {
        return false;
    }
    written_columns
        .iter()
        .all(|(col, is_false)| col == PLAN_GATED_TABLE_SWITCH_COLUMN && *is_false)
}

/// Which plan sets a project's active monitor limit (`ActiveMonitorLimitKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveMonitorLimitKind {
    /// A reseller or project-specific limit (`Project.activeMonitorsLimit`).
    Plan,
    /// OneUptime Cloud's Free plan cap (`10`).
    FreePlan,
}

/// Active monitor limit applied to a project (`ActiveMonitorPlanLimit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveMonitorPlanLimit {
    /// Maximum allowed active monitors.
    pub limit: usize,
    /// Which plan enforces this limit.
    pub kind: ActiveMonitorLimitKind,
}

impl ActiveMonitorPlanLimit {
    /// Resolves the lower of `project_limit` (`Project.activeMonitorsLimit`, ignoring `<= 0`)
    /// and the default Free plan cap (`10`, when `is_free_plan` is true), matching Node's
    /// `ActiveMonitorLimit.getLimitOfPlan`.
    pub fn resolve(project_limit: Option<i64>, is_free_plan: bool) -> Option<Self> {
        Self::resolve_with_free_limit(
            project_limit,
            is_free_plan,
            ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN,
        )
    }

    /// Resolves the lower of `project_limit` (`Project.activeMonitorsLimit`, ignoring `<= 0`)
    /// and `free_plan_limit` (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`, when `is_free_plan`
    /// is true), matching Node's `ActiveMonitorLimit.getLimitOfPlan`.
    pub fn resolve_with_free_limit(
        project_limit: Option<i64>,
        is_free_plan: bool,
        free_plan_limit: usize,
    ) -> Option<Self> {
        let project = project_limit
            .filter(|&v| v >= 1)
            .and_then(|v| usize::try_from(v).ok())
            .map(|limit| Self {
                limit,
                kind: ActiveMonitorLimitKind::Plan,
            });
        let free = is_free_plan.then_some(Self {
            limit: free_plan_limit,
            kind: ActiveMonitorLimitKind::FreePlan,
        });
        match (project, free) {
            (Some(p), Some(f)) => {
                if p.limit <= f.limit {
                    Some(p)
                } else {
                    Some(f)
                }
            }
            (Some(p), None) => Some(p),
            (None, Some(f)) => Some(f),
            (None, None) => None,
        }
    }
}

/// `count` as `Intl.NumberFormat("en-US")` writes it: "2,881".
fn en_us_count(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Node's `ActiveMonitorLimit.getRefusalMessage` when adding `adding` active monitors exceeds
/// `limit` (`refuseUnlessRoom`), or `None` when there is room: which limit, how many active
/// monitors the project has, what to do, and what counts.
pub fn active_monitor_limit_refusal_message(
    limit: ActiveMonitorPlanLimit,
    active_monitors: usize,
    adding: usize,
) -> Option<String> {
    if active_monitors.saturating_add(adding) <= limit.limit {
        return None;
    }
    let is_free = limit.kind == ActiveMonitorLimitKind::FreePlan;
    let room = limit.limit.saturating_sub(active_monitors);
    let plan = if is_free {
        "the Free plan allows"
    } else {
        "its plan includes"
    };
    let monitors = |n: usize| {
        format!(
            "{} active monitor{}",
            en_us_count(n),
            if n == 1 { "" } else { "s" }
        )
    };
    let state = if room > 0 {
        format!(
            "This project has {} and {plan} {}, so it has room for {} more, not {}.",
            monitors(active_monitors),
            en_us_count(limit.limit),
            en_us_count(room),
            en_us_count(adding)
        )
    } else if active_monitors > limit.limit {
        format!(
            "This project has {} and {plan} {}, so no more can be added until it has fewer than {}. All of its monitors keep running.",
            monitors(active_monitors),
            en_us_count(limit.limit),
            en_us_count(limit.limit)
        )
    } else {
        format!(
            "This project has reached {} limit of {}, so no more can be added.",
            if is_free {
                "the Free plan's"
            } else {
                "its plan's"
            },
            monitors(limit.limit)
        )
    };
    let what_to_do = if is_free {
        "Upgrade the plan in Project Settings > Billing and Invoices > Billing to add more."
    } else {
        "Delete monitors you no longer need, or change the plan in Project Settings > Billing and Invoices > Billing."
    };
    Some(format!(
        "{state} {what_to_do} Manual monitors do not count towards the limit; monitors that are turned off or archived do."
    ))
}

/// JavaScript's `parseInt(text)` without a radix: past leading white space
/// and a sign, the longest run of digits, hexadecimal after `0x`. `None`
/// where it gives `NaN`: no text, no digits, or more than an `i64` holds.
fn parse_int(text: Option<&str>) -> Option<i64> {
    let text = text?.trim_start();
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (radix, digits) = match unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
    {
        Some(hex) => (16, hex),
        None => (10, unsigned),
    };
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    let value = i64::from_str_radix(&digits[..end], radix).ok()?;
    Some(if negative { -value } else { value })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn plans() -> SubscriptionPlans {
        SubscriptionPlans::from_env([
            (
                "SUBSCRIPTION_PLAN_ENTERPRISE",
                "Enterprise,price_em,price_ey,-1,-1,4,14",
            ),
            ("PATH", "/usr/bin"),
            (
                "SUBSCRIPTION_PLAN_GROWTH",
                "Growth,price_gm,price_gy,22,220,2,14",
            ),
            ("SUBSCRIPTION_PLAN_FREE", "Free,price_fm,price_fy,0,0,1,0"),
            (
                "SUBSCRIPTION_PLAN_SCALE",
                "Scale,price_sm,price_sy,99,0,3,30",
            ),
        ])
    }

    #[test]
    fn plans_are_read_from_the_environment_by_their_order() {
        let plans = plans();
        let names: Vec<&str> = plans.plans().iter().map(SubscriptionPlan::name).collect();
        assert_eq!(names, ["Free", "Growth", "Scale", "Enterprise"]);
        let growth = &plans.plans()[1];
        assert_eq!(growth.monthly_plan_id(), Some("price_gm"));
        assert_eq!(growth.yearly_plan_id(), Some("price_gy"));
        assert_eq!(growth.monthly_subscription_amount_in_usd(), Some(22));
        assert_eq!(growth.yearly_subscription_amount_in_usd(), Some(220));
        assert_eq!(growth.plan_order(), Some(2));
        assert_eq!(growth.trial_period(), Some(14));
        assert!(!growth.is_custom_pricing());
        assert!(plans.plans()[3].is_custom_pricing());
        assert!(SubscriptionPlans::default().plans().is_empty());
    }

    #[test]
    fn a_plan_is_found_by_either_of_its_prices() -> TestResult {
        let plans = plans();
        assert_eq!(
            plans.by_id("price_gy").map(SubscriptionPlan::name),
            Some("Growth")
        );
        assert_eq!(
            plans.by_id("price_gm").map(SubscriptionPlan::name),
            Some("Growth")
        );
        assert!(plans.is_valid_plan_id("price_sm"));
        assert!(!plans.is_valid_plan_id("price_unknown"));
        assert_eq!(plans.plan_type("price_ey")?, "Enterprise");
        assert_eq!(
            plans.plan_type("price_unknown"),
            Err(BillingError::BadData("Plan ID is invalid".into()))
        );
        assert_eq!(
            plans.by_plan_type("Scale")?.monthly_plan_id(),
            Some("price_sm")
        );
        assert_eq!(
            plans.by_plan_type("Platinum"),
            Err(BillingError::BadData("Invalid Plan".into()))
        );
        Ok(())
    }

    #[test]
    fn a_feature_is_part_of_its_plan_and_every_plan_above() -> TestResult {
        let plans = plans();
        assert!(plans.is_feature_accessible_on_current_plan("Growth", "Scale")?);
        assert!(plans.is_feature_accessible_on_current_plan("Growth", "Growth")?);
        assert!(!plans.is_feature_accessible_on_current_plan("Scale", "Growth")?);
        assert_eq!(
            plans.is_feature_accessible_on_current_plan("Platinum", "Growth"),
            Err(BillingError::BadData("Invalid Plan".into()))
        );
        assert_eq!(
            plans.is_feature_accessible_on_current_plan("Growth", "Platinum"),
            Err(BillingError::BadData("Invalid Plan".into()))
        );
        // An order that is not a number ranks neither above nor below.
        let unordered = SubscriptionPlans::from_env([
            ("SUBSCRIPTION_PLAN_A", "A,a_m,a_y,1,1,high,0"),
            ("SUBSCRIPTION_PLAN_B", "B,b_m,b_y,1,1,1,0"),
        ]);
        assert!(unordered.is_feature_accessible_on_current_plan("A", "B")?);
        assert!(unordered.is_feature_accessible_on_current_plan("B", "A")?);
        Ok(())
    }

    #[test]
    fn prices_say_whether_they_are_yearly_free_or_agreed() {
        let plans = plans();
        assert!(plans.is_yearly_plan("price_gy"));
        assert!(!plans.is_yearly_plan("price_gm"));
        assert!(!plans.is_yearly_plan("price_unknown"));
        assert!(plans.is_free_plan("price_fm"));
        assert!(plans.is_free_plan("price_fy"));
        // Scale costs nothing a year, but 99 a month.
        assert!(plans.is_free_plan("price_sy"));
        assert!(!plans.is_free_plan("price_sm"));
        assert!(!plans.is_free_plan("price_gm"));
        assert!(!plans.is_free_plan("price_unknown"));
        assert!(plans.is_custom_pricing_plan("price_em"));
        assert!(!plans.is_custom_pricing_plan("price_ey"));
        assert!(!plans.is_custom_pricing_plan("price_gm"));
        assert!(!plans.is_custom_pricing_plan("price_unknown"));
    }

    #[test]
    fn a_short_variable_leaves_its_missing_parts_undefined() {
        let plans = SubscriptionPlans::from_env([("SUBSCRIPTION_PLAN_X", "Custom")]);
        let plan = &plans.plans()[0];
        assert_eq!(plan.name(), "Custom");
        assert_eq!(plan.monthly_plan_id(), None);
        assert_eq!(plan.yearly_plan_id(), None);
        assert_eq!(plan.monthly_subscription_amount_in_usd(), None);
        assert_eq!(plan.trial_period(), None);
        // A missing price is never asked for, not even as "".
        assert!(!plans.is_valid_plan_id(""));
        assert_eq!(SubscriptionPlan::from_env_value("").name(), "");
    }

    #[test]
    fn numbers_are_read_as_javascripts_parse_int_reads_them() {
        let read = |text: &str| parse_int(Some(text));
        assert_eq!(read("14"), Some(14));
        assert_eq!(read("  7 days"), Some(7));
        assert_eq!(read("-1"), Some(-1));
        assert_eq!(read("+5"), Some(5));
        assert_eq!(read("12.9"), Some(12));
        assert_eq!(read("0x1F"), Some(31));
        assert_eq!(read("0Xa"), Some(10));
        assert_eq!(read("-0x10"), Some(-16));
        assert_eq!(read(""), None);
        assert_eq!(read("days"), None);
        assert_eq!(read("-"), None);
        assert_eq!(read("0x"), None);
        assert_eq!(read("99999999999999999999"), None);
        assert_eq!(parse_int(None), None);
    }

    #[test]
    fn plan_gated_table_and_active_monitor_limit_helpers_match_node() {
        assert_eq!(
            plan_upgrade_required_message("Scale"),
            "Please upgrade your plan to Scale to access this feature"
        );
        assert!(is_plan_gated_table_switch_off(
            true,
            &[("isEnabled".to_string(), true)]
        ));
        assert!(!is_plan_gated_table_switch_off(
            false,
            &[("isEnabled".to_string(), true)]
        ));
        assert!(!is_plan_gated_table_switch_off(true, &[]));
        assert!(!is_plan_gated_table_switch_off(
            true,
            &[("isEnabled".to_string(), false)]
        ));
        assert!(!is_plan_gated_table_switch_off(
            true,
            &[("isEnabled".to_string(), true), ("name".to_string(), true)]
        ));

        let free = ActiveMonitorPlanLimit::resolve(None, true);
        assert_eq!(
            free,
            Some(ActiveMonitorPlanLimit {
                limit: 10,
                kind: ActiveMonitorLimitKind::FreePlan,
            })
        );
        let tie = ActiveMonitorPlanLimit::resolve(Some(10), true);
        assert_eq!(
            tie,
            Some(ActiveMonitorPlanLimit {
                limit: 10,
                kind: ActiveMonitorLimitKind::Plan,
            })
        );
        let higher_project = ActiveMonitorPlanLimit::resolve(Some(25), true);
        assert_eq!(higher_project, free);
        let reseller = ActiveMonitorPlanLimit::resolve(Some(5), false);
        assert_eq!(
            reseller,
            Some(ActiveMonitorPlanLimit {
                limit: 5,
                kind: ActiveMonitorLimitKind::Plan,
            })
        );
        assert_eq!(ActiveMonitorPlanLimit::resolve(Some(0), false), None);
        assert_eq!(
            ActiveMonitorPlanLimit::resolve_with_free_limit(None, true, 25),
            Some(ActiveMonitorPlanLimit {
                limit: 25,
                kind: ActiveMonitorLimitKind::FreePlan,
            })
        );
        assert_eq!(
            ActiveMonitorPlanLimit::resolve_with_free_limit(Some(15), true, 25),
            Some(ActiveMonitorPlanLimit {
                limit: 15,
                kind: ActiveMonitorLimitKind::Plan,
            })
        );
        assert_eq!(
            ActiveMonitorPlanLimit::resolve_with_free_limit(None, true, 0),
            Some(ActiveMonitorPlanLimit {
                limit: 0,
                kind: ActiveMonitorLimitKind::FreePlan,
            })
        );

        let free_lim = free.unwrap_or(ActiveMonitorPlanLimit {
            limit: 10,
            kind: ActiveMonitorLimitKind::FreePlan,
        });
        assert_eq!(active_monitor_limit_refusal_message(free_lim, 9, 1), None);
        let at_limit = active_monitor_limit_refusal_message(free_lim, 10, 1).unwrap_or_default();
        assert!(at_limit.contains("the Free plan's limit of 10 active monitors"));
        assert!(at_limit.contains("Upgrade the plan"));
        let over_limit = active_monitor_limit_refusal_message(free_lim, 12, 1).unwrap_or_default();
        assert!(over_limit.contains("fewer than 10"));
        assert!(over_limit.contains("All of its monitors keep running."));
        let partial = active_monitor_limit_refusal_message(free_lim, 8, 5).unwrap_or_default();
        assert!(partial.contains("room for 2 more, not 5"));

        let res_lim = ActiveMonitorPlanLimit {
            limit: 1,
            kind: ActiveMonitorLimitKind::Plan,
        };
        let one_mon = active_monitor_limit_refusal_message(res_lim, 1, 1).unwrap_or_default();
        assert_eq!(
            one_mon,
            "This project has reached its plan's limit of 1 active monitor, so no more can be added. Delete monitors you no longer need, or change the plan in Project Settings > Billing and Invoices > Billing. Manual monitors do not count towards the limit; monitors that are turned off or archived do."
        );
        let big = ActiveMonitorPlanLimit {
            limit: 2500,
            kind: ActiveMonitorLimitKind::Plan,
        };
        assert_eq!(
            active_monitor_limit_refusal_message(big, 2881, 1).unwrap_or_default(),
            "This project has 2,881 active monitors and its plan includes 2,500, so no more can be added until it has fewer than 2,500. All of its monitors keep running. Delete monitors you no longer need, or change the plan in Project Settings > Billing and Invoices > Billing. Manual monitors do not count towards the limit; monitors that are turned off or archived do."
        );
    }

    #[test]
    fn a_project_is_on_the_free_plan_by_the_name_or_the_price_in_its_row() {
        let plans = plans();
        for (name, price, is_free) in [
            (Some("Free"), None, true),
            (None, Some("price_fm"), true),
            (None, Some(" price_fy "), true),
            (Some("Growth"), Some("price_gm"), false),
            // Costs nothing a year, and is not the Free plan.
            (Some("Scale"), Some("price_sy"), false),
            (None, Some("price_unknown"), false),
            (None, Some(""), false),
            (None, None, false),
        ] {
            assert_eq!(
                plans.is_on_free_plan(name, price),
                is_free,
                "{name:?} {price:?}"
            );
        }
        assert!(SubscriptionPlans::default().is_on_free_plan(Some("Free"), Some("price_fm")));
    }
}
