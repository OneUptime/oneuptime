//! What a rule's fixes say of how much it may do without asking (the rules' half of Node's
//! `Utils/AI/AdaptiveAutonomyPolicy.ts`).
//!
//! A rule that fixes without asking (`FullAuto`) and whose fixes stopped helping asks again:
//! fewer than 60% of at least five judged fixes of the last 30 days helped. One that asks
//! (`Suggest`) and whose fixes people approve and that help is said to be ready to stop asking;
//! nobody but a person ever makes it.
//!
//! Every share is none when there is nothing to share out, and a small sample decides nothing.
//! A rule is never turned down twice for the same failures: only the fixes made since it last
//! changed count, and it is left alone for a day after a change.

use chrono::{DateTime, Duration, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::js;
use ou_notifications::installation_brand;

use crate::auto_remediation::suggestion::{SuggestionStatus, VerificationStatus};

/// How far back a rule's fixes are read.
pub const LOOKBACK_DAYS: i64 = 30;
/// The fewest judged fixes that turn a rule down.
pub const MIN_JUDGED_TO_TURN_DOWN: usize = 5;
/// The least share of them that has to have helped.
pub const MIN_HELPED_SHARE: f64 = 0.6;
/// How long a rule is left alone after it changed.
pub const COOLDOWN_HOURS: i64 = 24;
/// The fewest fixes people decided on that make a rule ready to stop asking.
pub const MIN_DECIDED_TO_BE_READY: usize = 20;
/// The fewest judged ones that do.
pub const MIN_JUDGED_TO_BE_READY: usize = 10;
/// The least share people have to have approved.
pub const MIN_APPROVED_SHARE_TO_BE_READY: f64 = 0.9;
/// The least share that has to have helped.
pub const MIN_HELPED_SHARE_TO_BE_READY: f64 = 0.85;
/// How many of the last judged fixes have to have helped, every one.
pub const HELPED_STREAK_TO_BE_READY: usize = 5;
/// How long after a rule was turned down it may be ready again.
pub const COOLDOWN_HOURS_TO_BE_READY: i64 = 72;

/// The most of a name that is told.
const MAX_NAME_CHARS: usize = 120;

/// One fix of a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleRun {
    /// When it was judged, else approved, else made.
    pub at: DateTime<Utc>,
    /// Where it stands.
    pub status: SuggestionStatus,
    /// Whether it helped.
    pub verification: Option<VerificationStatus>,
}

impl RuleRun {
    /// Whether it ran, and was judged: whether it helped.
    fn helped(&self) -> Option<bool> {
        let has_run = matches!(
            self.status,
            SuggestionStatus::AutoExecuted | SuggestionStatus::Approved
        );
        match self.verification.filter(|_| has_run)? {
            VerificationStatus::Verified => Some(true),
            VerificationStatus::Failed => Some(false),
            VerificationStatus::Pending | VerificationStatus::Skipped => None,
        }
    }
}

/// What is remembered of a rule between evaluations (`AdaptiveRuleHysteresisState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleState {
    /// When OneUptime last turned it down.
    pub last_demoted_at: Option<DateTime<Utc>>,
    /// When it was last let fix without asking.
    pub last_promoted_at: Option<DateTime<Utc>>,
    /// When it last changed, whoever changed it.
    pub last_mode_changed_at: Option<DateTime<Utc>>,
    /// How many times OneUptime turned it down.
    pub demotion_count: u64,
    /// What was said of it the last time.
    pub last_audit_note: Option<String>,
}

impl RuleState {
    /// The same, of a rule whose row last changed at `updated_at`: a person who changed it
    /// after it was turned down - let it fix without asking again, say - starts it over
    /// (`mergeRuleStateWithRow`).
    #[must_use]
    pub fn with_row_changed_at(mut self, updated_at: Option<DateTime<Utc>>) -> Self {
        if let (Some(updated_at), Some(demoted_at)) = (updated_at, self.last_demoted_at) {
            if updated_at > demoted_at && self.last_mode_changed_at.is_none_or(|at| updated_at > at)
            {
                self.last_mode_changed_at = Some(updated_at);
            }
        }
        self
    }
}

/// The judged fixes of a rule: whether each helped, the last first.
fn judged<'a>(runs: impl Iterator<Item = &'a RuleRun>) -> Vec<bool> {
    let mut judged: Vec<(DateTime<Utc>, bool)> = runs
        .filter_map(|run| Some((run.at, run.helped()?)))
        .collect();
    judged.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    judged.into_iter().map(|(_, helped)| helped).collect()
}

/// How many of `judged` have the same answer from its start.
fn streak(judged: &[bool], helped: bool) -> usize {
    judged.iter().take_while(|is| **is == helped).count()
}

/// `part` of `whole`, or none of nothing.
fn share(part: usize, whole: usize) -> Option<f64> {
    (whole > 0).then_some(part as f64 / whole as f64)
}

/// The fixes of `runs` from after `changed_at`, where that is inside the days looked back on,
/// to `now`.
fn runs_since(
    runs: &[RuleRun],
    changed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> impl Iterator<Item = &RuleRun> {
    let start = now - Duration::days(LOOKBACK_DAYS);
    runs.iter().filter(move |run| {
        run.at <= now
            && run.at >= start
            && changed_at.is_none_or(|changed_at| changed_at <= start || run.at > changed_at)
    })
}

/// What a rule that fixes without asking should do (`AdaptiveRuleDemotionReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullAutoVerdict {
    /// Ask again: too few of its fixes helped.
    TurnDown,
    /// Go on: it changed within the last day.
    ChangedRecently,
    /// Go on: too few of its fixes were judged.
    TooFewJudged,
    /// Go on: its fixes help.
    Helps,
}

/// How the fixes of a rule that makes them without asking went (`RuleDemotionEvaluation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullAutoHealth {
    /// What the rule should do.
    pub verdict: FullAutoVerdict,
    /// How many helped.
    pub helped: usize,
    /// How many did not.
    pub failed: usize,
    /// How many of the last, one after the other, did not.
    pub recent_failures: usize,
}

impl FullAutoHealth {
    /// How many were judged.
    pub fn judged(&self) -> usize {
        self.helped + self.failed
    }

    /// The share of them that helped.
    pub fn helped_share(&self) -> Option<f64> {
        share(self.helped, self.judged())
    }
}

/// How the fixes of a rule that makes them without asking went, at `now`
/// (`evaluateRuleDemotion`).
pub fn judge_full_auto(runs: &[RuleRun], state: &RuleState, now: DateTime<Utc>) -> FullAutoHealth {
    let changed_at = [
        state.last_demoted_at,
        state.last_mode_changed_at,
        state.last_promoted_at,
    ]
    .into_iter()
    .flatten()
    .max();
    let judged = judged(runs_since(runs, changed_at, now));
    let helped = judged.iter().filter(|helped| **helped).count();
    let health = FullAutoHealth {
        verdict: FullAutoVerdict::Helps,
        helped,
        failed: judged.len() - helped,
        recent_failures: streak(&judged, false),
    };
    let is_cooling_down = state
        .last_demoted_at
        .max(state.last_mode_changed_at)
        .is_some_and(|at| now < at + Duration::hours(COOLDOWN_HOURS));
    let verdict = if is_cooling_down {
        FullAutoVerdict::ChangedRecently
    } else if judged.len() < MIN_JUDGED_TO_TURN_DOWN {
        FullAutoVerdict::TooFewJudged
    } else if health
        .helped_share()
        .is_some_and(|share| share < MIN_HELPED_SHARE)
    {
        FullAutoVerdict::TurnDown
    } else {
        FullAutoVerdict::Helps
    };
    FullAutoHealth { verdict, ..health }
}

/// How the fixes of a rule that asks first went (`RulePromotionEvaluation`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SuggestHealth {
    /// Whether it is ready to stop asking.
    pub is_ready: bool,
    /// How many people approved.
    pub approved: usize,
    /// How many they turned down.
    pub dismissed: usize,
    /// How many helped.
    pub helped: usize,
    /// How many were judged.
    pub judged: usize,
    /// How many of the last, one after the other, helped.
    pub recent_helped: usize,
    /// How sure this is, from 0 to 1: the shares, and how near the samples are to enough.
    pub confidence: f64,
}

impl SuggestHealth {
    /// How many people decided on.
    pub fn decided(&self) -> usize {
        self.approved + self.dismissed
    }

    /// The share of those they approved.
    pub fn approved_share(&self) -> Option<f64> {
        share(self.approved, self.decided())
    }

    /// The share of the judged that helped.
    pub fn helped_share(&self) -> Option<f64> {
        share(self.helped, self.judged)
    }
}

/// Whether a rule that asks first is ready to stop, at `now` (`evaluateRulePromotionReadiness`).
pub fn judge_suggest(runs: &[RuleRun], state: &RuleState, now: DateTime<Utc>) -> SuggestHealth {
    let count = |status: SuggestionStatus| {
        runs_since(runs, state.last_demoted_at, now)
            .filter(|run| run.status == status)
            .count()
    };
    let judged = judged(runs_since(runs, state.last_demoted_at, now));
    let health = SuggestHealth {
        is_ready: false,
        approved: count(SuggestionStatus::Approved),
        dismissed: count(SuggestionStatus::Dismissed),
        helped: judged.iter().filter(|helped| **helped).count(),
        judged: judged.len(),
        recent_helped: streak(&judged, true),
        confidence: 0.0,
    };
    let depth = |count: usize, enough: usize| (count as f64 / enough as f64).min(1.0);
    let confidence = match (health.approved_share(), health.helped_share()) {
        (Some(approved), Some(helped)) => {
            approved
                * helped
                * depth(health.decided(), MIN_DECIDED_TO_BE_READY)
                    .min(depth(health.judged, MIN_JUDGED_TO_BE_READY))
        }
        _ => 0.0,
    };
    let is_cooling_down = state
        .last_demoted_at
        .is_some_and(|at| now < at + Duration::hours(COOLDOWN_HOURS_TO_BE_READY));
    SuggestHealth {
        is_ready: !is_cooling_down
            && health.decided() >= MIN_DECIDED_TO_BE_READY
            && health.judged >= MIN_JUDGED_TO_BE_READY
            && health.recent_helped >= HELPED_STREAK_TO_BE_READY
            && health
                .approved_share()
                .is_some_and(|share| share >= MIN_APPROVED_SHARE_TO_BE_READY)
            && health
                .helped_share()
                .is_some_and(|share| share >= MIN_HELPED_SHARE_TO_BE_READY),
        confidence: js::round(confidence * 100.0) / 100.0,
        ..health
    }
}

/// What is told of a rule that was turned down (`AdaptiveAutonomyOwnerNotification`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemotionNotice {
    /// The owners' email's subject.
    pub subject: String,
    /// What it says, as text.
    pub summary: String,
    /// What the feed says, in Markdown.
    pub markdown: String,
}

impl DemotionNotice {
    /// What is told of the rule `rule_id`, called `rule_name`, of the project `project_name`
    /// (`buildDemotionOwnerNotification`).
    pub fn of(
        rule_id: &str,
        rule_name: &str,
        project_name: Option<&str>,
        health: &FullAutoHealth,
    ) -> Self {
        let brand = installation_brand();
        Self::for_product(rule_id, rule_name, project_name, health, brand.name())
    }

    fn for_product(
        rule_id: &str,
        rule_name: &str,
        project_name: Option<&str>,
        health: &FullAutoHealth,
        product: &str,
    ) -> Self {
        let rule = told_name(rule_name);
        let project = project_name
            .map(one_line)
            .filter(|name| !name.is_empty())
            .map(|name| format!(" · {name}"))
            .unwrap_or_default();
        let rate = percent(health.helped_share());
        let floor = percent(Some(MIN_HELPED_SHARE));
        let (helped, failed, judged) = (health.helped, health.failed, health.judged());
        // The name is what somebody typed: text in the Markdown of the feed.
        let name = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&rule)]).into_string();
        let mut lines = vec![
            "**Adaptive Autonomy Policy: Rule Demoted to Approval Required**".to_string(),
            String::new(),
            format!("- **Rule:** {name} (`{rule_id}`)"),
            "- **Mode change:** `FullAuto` -> `Suggest`".to_string(),
            format!("- **Rolling verified-fixed rate ({LOOKBACK_DAYS}d):** {rate} ({helped}/{judged} verified, {failed} failed)"),
            format!("- **Safety floor:** {floor} (minimum {MIN_JUDGED_TO_TURN_DOWN} settled runs)"),
        ];
        if health.recent_failures > 0 {
            lines.push(format!(
                "- **Recent consecutive failures:** {}",
                health.recent_failures
            ));
        }
        lines.push(String::new());
        lines.push("Matches will now propose remediations for human approval. Review recent failed runs before re-enabling autonomous mode.".to_string());
        Self {
            subject: format!("[{product} AI{project}] Auto-remediation rule \"{rule}\" demoted to approval-required ({rate} verified)"),
            summary: format!("{product} AI automatically switched rule \"{rule}\" from FullAuto to Suggest (approval required) because its rolling {LOOKBACK_DAYS}-day verified-fixed rate dropped to {rate} ({helped} verified, {failed} failed across {judged} settled runs), below the {floor} safety floor. Future matches will propose fixes for one-click approval until an admin reviews the rule and re-enables autonomous execution."),
            markdown: lines.join("\n"),
        }
    }
}

/// What is said of a rule that is ready to stop asking: a sentence, and the Markdown of it
/// (`buildPromotionRecommendationSummary`).
pub fn promotion_texts(rule_id: &str, rule_name: &str, health: &SuggestHealth) -> (String, String) {
    let rule = told_name(rule_name);
    let approved = percent(health.approved_share());
    let helped = percent(health.helped_share());
    let SuggestHealth {
        approved: approved_count,
        helped: helped_count,
        judged,
        recent_helped,
        ..
    } = health;
    let decided = health.decided();
    let summary = format!("Rule \"{rule}\" is eligible for promotion from Suggest to FullAuto: {approved} human approval ({approved_count}/{decided}) and {helped} verified-fixed ({helped_count}/{judged}) over the last {LOOKBACK_DAYS}\u{a0}days with {recent_helped} consecutive recent verified recoveries.");
    let name = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&rule)]).into_string();
    let markdown = [
        "**Adaptive Autonomy Policy: Promotion Readiness Recommendation**".to_string(),
        String::new(),
        format!("- **Rule:** {name} (`{rule_id}`)"),
        "- **Recommended transition:** `Suggest` -> `FullAuto`".to_string(),
        format!("- **Human approval rate ({LOOKBACK_DAYS}d):** {approved} ({approved_count}/{decided})"),
        format!("- **Verified-fixed rate ({LOOKBACK_DAYS}d):** {helped} ({helped_count}/{judged})"),
        format!("- **Recent verified streak:** {recent_helped} consecutive recoveries (0 recent regressions)"),
    ]
    .join("\n");
    (summary, markdown)
}

/// A rule's name as it is told (`sanitizeLabel`).
pub fn told_name(name: &str) -> String {
    let name = one_line(name);
    if name.is_empty() {
        "AI Remediation Rule".to_string()
    } else {
        name
    }
}

/// `text` on one line, held to what a name is told at.
fn one_line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let text = words.join(" ");
    if js::length(&text) > MAX_NAME_CHARS {
        format!("{}...", js::slice(&text, MAX_NAME_CHARS - 3).trim_end())
    } else {
        text
    }
}

/// A share as whole percents, "N/A" for none (`formatPercent`).
fn percent(share: Option<f64>) -> String {
    share.map_or_else(
        || "N/A".to_string(),
        |share| format!("{}%", js::round(share * 100.0)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_797_494_700, 0).unwrap_or_default()
    }

    /// Fixes made without asking, an hour apart, the last an hour ago: 'h' helped, 'f' did not,
    /// 'p' is still watched.
    fn auto(outcomes: &str) -> Vec<RuleRun> {
        outcomes
            .chars()
            .zip(1..)
            .map(|(outcome, hours)| RuleRun {
                at: now() - Duration::hours(hours),
                status: SuggestionStatus::AutoExecuted,
                verification: Some(match outcome {
                    'h' => VerificationStatus::Verified,
                    'f' => VerificationStatus::Failed,
                    _ => VerificationStatus::Pending,
                }),
            })
            .collect()
    }

    #[test]
    fn a_rule_is_turned_down_once_too_few_of_enough_fixes_helped() {
        let judge = |outcomes: &str| judge_full_auto(&auto(outcomes), &RuleState::default(), now());
        assert_eq!(judge("fffpp").verdict, FullAutoVerdict::TooFewJudged);
        assert_eq!(judge("ffhhh").verdict, FullAutoVerdict::Helps);
        let health = judge("ffhfhp");
        assert_eq!(
            health,
            FullAutoHealth {
                verdict: FullAutoVerdict::TurnDown,
                helped: 2,
                failed: 3,
                recent_failures: 2,
            }
        );
    }

    #[test]
    fn a_rule_is_never_turned_down_again_for_the_same_failures() {
        let runs = auto("fffff");
        // Turned down two days ago, and let fix without asking again an hour and a half ago.
        let state = RuleState {
            last_demoted_at: Some(now() - Duration::days(2)),
            ..RuleState::default()
        };
        let back_on = state
            .clone()
            .with_row_changed_at(Some(now() - Duration::minutes(90)));
        assert_eq!(
            judge_full_auto(&runs, &back_on, now()).verdict,
            FullAutoVerdict::ChangedRecently
        );
        // A day later it is judged by what it did since: nothing yet.
        let later = judge_full_auto(&runs, &back_on, now() + Duration::days(1));
        assert_eq!(later.verdict, FullAutoVerdict::TooFewJudged);
        assert_eq!(later.judged(), 1);
        // The row changed when it was turned down: that is no change of a person's.
        assert_eq!(
            state.clone().with_row_changed_at(state.last_demoted_at),
            state
        );
    }

    #[test]
    fn what_is_too_old_or_did_not_run_is_not_counted() {
        let mut runs = auto("ffff");
        runs.push(RuleRun {
            at: now() - Duration::days(LOOKBACK_DAYS + 1),
            ..runs[0]
        });
        runs.push(RuleRun {
            status: SuggestionStatus::Dismissed,
            ..runs[0]
        });
        assert_eq!(
            judge_full_auto(&runs, &RuleState::default(), now()).judged(),
            4
        );
    }

    /// Fixes people approved ('h' helped, 'f' did not) or turned down ('d').
    fn asked(outcomes: &str) -> Vec<RuleRun> {
        outcomes
            .chars()
            .zip(auto(outcomes))
            .map(|(outcome, run)| match outcome {
                'd' => RuleRun {
                    status: SuggestionStatus::Dismissed,
                    verification: None,
                    ..run
                },
                _ => RuleRun {
                    status: SuggestionStatus::Approved,
                    ..run
                },
            })
            .collect()
    }

    #[test]
    fn a_rule_whose_fixes_people_approve_and_that_help_is_ready() {
        let ready = asked("hhhhhhhhhdhhhhhhhfhh");
        let state = RuleState::default();
        let health = judge_suggest(&ready, &state, now());
        assert!(health.is_ready, "{health:?}");
        assert_eq!((health.approved, health.dismissed), (19, 1));
        assert_eq!(
            (health.helped, health.judged, health.recent_helped),
            (18, 19, 16)
        );
        assert_eq!(health.confidence, 0.9);
        // One of the last five did not help; too few were decided; two in twenty turned down
        // is a tenth, three is more.
        for not_ready in [
            "hhhhfhhhhhhhhhhhhhhh",
            "hhhhhhhhhhhhhhhhhhh",
            "hhhhhhhhdddhhhhhhhhh",
        ] {
            let health = judge_suggest(&asked(not_ready), &state, now());
            assert!(!health.is_ready, "{not_ready}: {health:?}");
        }
        // Turned down two days ago: it has to earn it again.
        let turned_down = RuleState {
            last_demoted_at: Some(now() - Duration::days(2)),
            ..RuleState::default()
        };
        assert!(!judge_suggest(&ready, &turned_down, now()).is_ready);
    }

    #[test]
    fn a_name_is_told_on_one_line_and_is_text_in_the_feed() {
        let health = judge_full_auto(&auto("ffhfh"), &RuleState::default(), now());
        let notice =
            DemotionNotice::of("a-rule", " Restart\n[it](http://x) ", Some("Shop"), &health);
        assert_eq!(
            notice.subject,
            "[OneUptime AI · Shop] Auto-remediation rule \"Restart [it](http://x)\" demoted to approval-required (40% verified)"
        );
        assert!(
            notice.markdown.contains("\\[it\\]"),
            "the feed would show a link: {}",
            notice.markdown
        );
        assert_eq!(told_name("  "), "AI Remediation Rule");
        assert_eq!(
            told_name(&"r".repeat(130)),
            format!("{}...", "r".repeat(117))
        );
    }

    #[test]
    fn a_demotion_notice_names_the_installation() {
        let health = judge_full_auto(&auto("ffhfh"), &RuleState::default(), now());
        let notice = DemotionNotice::for_product(
            "a-rule",
            "Restart OneUptime worker",
            Some("Shop"),
            &health,
            "Acme Ops",
        );
        assert_eq!(
            notice.subject,
            "[Acme Ops AI · Shop] Auto-remediation rule \"Restart OneUptime worker\" demoted to approval-required (40% verified)"
        );
        assert!(
            notice.summary.starts_with(
                "Acme Ops AI automatically switched rule \"Restart OneUptime worker\""
            ),
            "{}",
            notice.summary
        );
    }
}
