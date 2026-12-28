export type InvestigationNotStartedCode =
  | "ai_disabled"
  | "automatic_investigation_disabled"
  | "provider_missing"
  /*
   * The project runs on OneUptime's own (billed) LLM provider and has no AI
   * credits left, and Auto Recharge cannot refill them first (it is off, or
   * its last charge failed) — every model call would be refused because the
   * project's AI credits are used up, so no run is started.
   */
  | "insufficient_ai_balance"
  /*
   * The project had reached one of its own daily AI limits (Project
   * Settings → AI Features → More settings) - the token limit, or the
   * spend limit on billed AI - so no run is started until midnight UTC.
   */
  | "project_daily_limit_reached"
  | "severity_below_threshold"
  | "monitor_cooldown"
  /*
   * Investigation rules are set up for this kind of signal, and the record
   * matched none of them: with rules, only the records that match one are
   * investigated automatically.
   */
  | "no_investigation_rule_matched"
  /*
   * The incident or alert was created already resolved (its Initial State,
   * a template's, the API...): it was over before it was recorded, so there
   * was nothing to investigate (Common/Utils/StartingStage). Only ever
   * recorded at creation.
   */
  | "created_resolved"
  /*
   * An investigation rule made OneUptime AI wait before investigating the
   * record, to see whether it would still be open (issue #5074), and it
   * was resolved before the investigation started, so it was not
   * investigated. Only ever recorded when the wait ends
   * (Server/Utils/AI/SRE/InvestigationRuleWait).
   */
  | "resolved_before_investigation"
  /*
   * An alert OneUptime AI was already investigating alike: another alert
   * of the same monitor and criteria - of the same series (#12350) or of
   * another (#12573) - or of the same alert episode (#12573), whose
   * investigation was queued or running when this one was created. The
   * alert joined that investigation instead of starting one of its own
   * (Server/Utils/AI/SRE/InvestigationCoverage): its report is posted on
   * this alert's timeline too, and this alert's auto remediation waits for
   * it. Alerts only, and only ever recorded at creation.
   */
  | "covered_by_investigation"
  | "daily_budget_exhausted"
  | "budget_check_failed"
  | "enqueue_failed"
  | "eligibility_check_failed"
  | "no_run_recorded";

/**
 * A recorded decision is evidence from the creation hook. Current settings
 * explain eligibility now, and must never be presented as a historical fact.
 */
export default interface InvestigationNotStartedReason {
  code: InvestigationNotStartedCode;
  title: string;
  description: string;
  nextStep: string;
  source: "recorded" | "current_configuration" | "unknown";
  evaluatedAt: string;
  /*
   * Set on a decision recorded when an investigation rule's wait ended,
   * rather than when the record was created: the wait, in minutes. The
   * record's AI card then says the decision was taken after the wait.
   */
  decidedAfterWaitMinutes?: number | undefined;
  /*
   * The facts the Dashboard words the reason from, beside its code, its
   * source and decidedAfterWaitMinutes: the Dashboard says why in its
   * reader's language (InvestigationNotStartedWords), while `title`,
   * `description` and `nextStep` stay the server's English, for API readers
   * and older Dashboards. Only the facts the reason had are set, and a
   * decision recorded before facts were sent has none: the Dashboard then
   * words it without them.
   */
  facts?: InvestigationNotStartedFacts | undefined;
}

/*
 * Nothing in here is secret: each fact is already in the English sentences
 * beside it, which the record's readers see.
 */
export interface InvestigationNotStartedFacts {
  // severity_below_threshold: the record's severity, by name.
  severityName?: string | undefined;
  // severity_below_threshold: the lowest severity investigated, by name.
  minimumSeverityName?: string | undefined;
  // monitor_cooldown: the re-investigation cooldown, in minutes.
  cooldownWindowMinutes?: number | undefined;
  /*
   * daily_budget_exhausted: the daily token limit of AI work on this kind
   * of record. 0 pauses that work rather than running out.
   */
  dailyTokenLimit?: number | undefined;
  /*
   * covered_by_investigation: the alert whose investigation covers this
   * one, numbered as the Dashboard numbers alerts (ALT-42, #42).
   */
  coveringAlertNumber?: string | undefined;
}

export interface InvestigationGateDetails {
  severityName?: string | undefined;
  minimumSeverityName?: string | undefined;
  cooldownWindowMinutes?: number | undefined;
  // no_investigation_rule_matched: how many enabled rules were checked.
  rulesChecked?: number | undefined;
  // covered_by_investigation: the alert whose investigation covers it.
  coveringAlertNumber?: string | undefined;
  /*
   * Decided when an investigation rule's wait ended (issue #5074): the
   * wait, in minutes. resolved_before_investigation always has it; with any
   * other code, the decision's words say it was taken after the wait
   * instead of when the record was created.
   */
  waitMinutes?: number | undefined;
}
