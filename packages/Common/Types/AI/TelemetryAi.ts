import AIInsightType from "./AIInsightType";
import {
  AiRuleFix,
  doesAiRuleFix,
  doesAiRuleInvestigate,
  getAiRuleFix,
} from "./AiRule";
import { TELEMETRY_AI_RULE_CRITERIA_FIELDS } from "./AiRuleCriteria";
import {
  getInvestigationRuleWaitMinutes,
  getShortestInvestigationRuleWait,
} from "./InvestigationRuleWait";
import { getRulesLlmProviderId } from "./LlmProviderChoice";
import AutoRemediationTriggerEntity from "../AutoRemediation/AutoRemediationTriggerEntity";
import CodeFixTaskType from "./CodeFixTaskType";
import ErrorClass from "../Telemetry/ErrorClass";
import {
  CodeRepositoryAllowance,
  EVERY_CODE_REPOSITORY,
  NO_CODE_REPOSITORY,
  getCodeRepositoryAllowance,
} from "../CodeRepository/CodeRepositoryAllowance";
import {
  EVERY_EXTERNAL_MCP_SERVER,
  ExternalMcpServerAllowance,
  NO_EXTERNAL_MCP_SERVER,
  getExternalMcpServerAllowance,
} from "./ExternalMcpServer/ExternalMcpServerAllowance";

/*
 * ONEUPTIME AI IN THE TELEMETRY PRODUCTS: WHAT IT DOES WITH THE PROBLEMS
 * ONEUPTIME FINDS IN THEIR DATA - the one reading, for the insight scanner,
 * the routing, the rule service, the Dashboard and the docs tests alike.
 *
 * "Just like we have remediation rules in incidents, can we have a section
 * for AI, like insights, logs, and settings in the Profiles product? In
 * settings, we can have a rule that is turned on by default, which says,
 * 'Investigate and remediate performance issues automatically.' ...
 * Remediate performance issues with these code repos on these runners ...
 * OneUptime would create PRs for you for that code repo" - the maintainer.
 *
 * Each telemetry product is a lane (TelemetryAiLane): Profiles first, then
 * Traces, Exceptions, Logs and Metrics, the same way. A lane has:
 *
 *   - the problems OneUptime finds in its data, filed as AI insights of the
 *     lane's own types (insightTypes) by deterministic detectors - no LLM
 *     decides what is a problem (Server/Utils/AI/SRE/Insights/Detectors).
 *     For Profiles: slow code (AIInsightType.ProfileHotspot). For Traces:
 *     slow operations, failing operations, and the ones whose traces cannot
 *     say why (Utils/Traces/TraceInsight). For Exceptions: new and rising
 *     exceptions, and the services whose exceptions carry no stack trace
 *     (Utils/Exceptions/ExceptionInsight). For Logs: error logs, missing
 *     logging and noisy logs (Utils/Logs/LogInsight). For Metrics: metrics
 *     with too many series, histograms whose buckets do not fit, and busy
 *     services that send no metrics, or none for the requests they handle
 *     (Utils/Metrics/MetricInsight);
 *   - two project switches: an insights switch (insightsSwitchColumn), on
 *     by default for every project (existing and new), so OneUptime looks
 *     for those problems and OneUptime AI looks into them read-only without
 *     changing any code; and a fix switch (fixSwitchColumn), off by default
 *     (for new projects too), which opts into OneUptime AI opening pull
 *     requests automatically;
 *   - AI rules of its own: the one AI rule (AutoRemediationRule) with the
 *     lane's triggerEntityType, in the shape incidents' rules have - Match
 *     (which services), Investigate (right away, or only if the problem is
 *     still there after a wait), Fix (don't fix, ask before fixing, fix
 *     without asking) - and, under More fields, the code repositories, the
 *     MCP servers and the LLM provider OneUptime AI may use.
 *
 * Investigating is OneUptime AI's read-only look at the problem - its
 * insight's triage, written onto the insight. Fixing is a pull request: a
 * Code task in the repository that holds the code, with the evidence as its
 * context, that shows in Code with what started it, and whose pull request
 * says why it was opened. Nothing is ever merged. Asking first means the
 * insight offers the pull request, and a person opens it with one click.
 * The code is changed on the Runner the repository picks in Code: only that
 * Runner is ever handed the repository (Types/Runner/CodeRepositoryRunner).
 *
 * With the insights switch on and no rule, OneUptime AI investigates every
 * problem right away, and opens a pull request for each only while the fix
 * switch is also on. With rules, only the problems a rule matches are
 * worked on, each as its rules say:
 *
 *   - investigated when a matching rule investigates;
 *   - fixed only while the fix switch is on and a matching rule fixes -
 *     asking first when any of them asks (the careful answer wins) - in the
 *     repositories those rules name, or any connected one when one of them
 *     names none;
 *   - after the shortest wait of the matching rules, counted from when the
 *     problem was first found, and only while it is still being found;
 *   - with the LLM provider of the first of them by name that picks one.
 *
 * A kind of problem whose fix is only as good as the verdict on it - a
 * failing operation may fail on purpose (a refused sign-in recorded as an
 * error) - waits for its investigation before OneUptime AI opens a pull
 * request on its own (fixAfterVerdictInsightTypes): only a problem the
 * investigation classified as a fault of the code is fixed without asking,
 * and a person can still ask for the fix from the insight. A lane may open
 * its fix on other verdicts too (handlingFixClassifications): an exception
 * the investigation found to be an expected error - a user's bad input, an
 * intentional denial - gets a pull request that improves how the code
 * handles it, rather than one that "fixes" a check that fired correctly.
 *
 * A lane may share kinds of problem with AI Insights
 * (sharedWithAiInsightsInsightTypes): new and spiking exceptions were AI
 * Insights' before Exceptions had an AI section, and are still found and
 * worked on there, as they always were, in a project whose Exceptions
 * switch is off. While it is on, the lane works on them, as its rules say.
 *
 * Enable AI, the project's one AI switch, comes first: with it off, nothing
 * here runs. Pure, so the server and the Dashboard import it alike.
 */

export enum TelemetryAiLane {
  Profile = "Profile",
  Trace = "Trace",
  Exception = "Exception",
  Log = "Log",
  Metric = "Metric",
}

// The project switch that finds a lane's insights (read-only, on by default).
export type TelemetryAiInsightsSwitchColumn =
  | "enableProfileInsights"
  | "enableTraceInsights"
  | "enableExceptionInsights"
  | "enableLogInsights"
  | "enableMetricInsights";

// The project switch that opens pull requests for a lane (opt-in, off by default).
export type TelemetryAiFixSwitchColumn =
  | "enableAutomaticProfileRemediation"
  | "enableAutomaticTraceRemediation"
  | "enableAutomaticExceptionRemediation"
  | "enableAutomaticLogRemediation"
  | "enableAutomaticMetricRemediation";

// Any project switch of a lane.
export type TelemetryAiSwitchColumn =
  | TelemetryAiInsightsSwitchColumn
  | TelemetryAiFixSwitchColumn;

export interface TelemetryAiLaneDefinition {
  lane: TelemetryAiLane;
  // Its AI rules: AutoRemediationRule.triggerEntityType.
  triggerEntityType: AutoRemediationTriggerEntity;
  // The problems OneUptime files for it (AIInsight.insightType).
  insightTypes: ReadonlyArray<AIInsightType>;
  // On (default): OneUptime looks for those problems and investigates them read-only.
  insightsSwitchColumn: TelemetryAiInsightsSwitchColumn;
  // On (opt-in): OneUptime AI opens pull requests for what it can fix.
  fixSwitchColumn: TelemetryAiFixSwitchColumn;
  /*
   * How often its detector looks, in minutes. A problem not found again for
   * longer than STILL_FOUND_TICKS of these is no longer being found: it is
   * not worked on until it is found again.
   */
  scanEveryMinutes: number;
  /*
   * Where its product lives in the Dashboard, under the project: its AI
   * section is <dashboardPath>/ai/insights, /ai/logs and /ai/settings.
   */
  dashboardPath: string;
  /*
   * Its insight types whose pull request OneUptime AI opens on its own only
   * once the investigation classified the problem as a fault of the code
   * (see the module comment).
   */
  fixAfterVerdictInsightTypes: ReadonlyArray<AIInsightType>;
  /*
   * The investigation's verdicts, besides a fault of the code, on which a
   * fix that waits for one opens on its own - a pull request that improves
   * how the code handles the problem, since it is no defect: for
   * exceptions, an expected error (user-error, expected-denial). Absent:
   * only a fault of the code opens the fix.
   */
  handlingFixClassifications?: ReadonlyArray<string> | undefined;
  /*
   * Its insight types AI Insights' own detectors file too, and that AI
   * Insights works on as it always did while the lane's switch is off (see
   * the module comment). Absent: none - its types are the lane's alone.
   */
  sharedWithAiInsightsInsightTypes?: ReadonlyArray<AIInsightType> | undefined;
  /*
   * The Code recipes its pull requests are (AIRun.codeFixTaskType): what
   * the day's share and the active-fix lookup count (Server/Utils/AI/
   * TelemetryAi/TelemetryAiFix). Absent: a request in Code (CodeRequest),
   * as Profiles' and Traces' are. Exceptions' fixes are the exception's own
   * AI tasks - the ones its AI Assistance page starts.
   */
  fixTaskTypes?: ReadonlyArray<CodeFixTaskType> | undefined;
}

export const TELEMETRY_AI_LANES: Readonly<
  Record<TelemetryAiLane, TelemetryAiLaneDefinition>
> = {
  [TelemetryAiLane.Profile]: {
    lane: TelemetryAiLane.Profile,
    triggerEntityType: AutoRemediationTriggerEntity.Profile,
    insightTypes: [AIInsightType.ProfileHotspot],
    insightsSwitchColumn: "enableProfileInsights",
    fixSwitchColumn: "enableAutomaticProfileRemediation",
    scanEveryMinutes: 60,
    dashboardPath: "profiles",
    fixAfterVerdictInsightTypes: [],
  },
  [TelemetryAiLane.Trace]: {
    lane: TelemetryAiLane.Trace,
    triggerEntityType: AutoRemediationTriggerEntity.Trace,
    insightTypes: [
      AIInsightType.TraceSlowOperation,
      AIInsightType.TraceFailingOperation,
      AIInsightType.TraceMissingTracing,
    ],
    insightsSwitchColumn: "enableTraceInsights",
    fixSwitchColumn: "enableAutomaticTraceRemediation",
    scanEveryMinutes: 60,
    dashboardPath: "traces",
    fixAfterVerdictInsightTypes: [AIInsightType.TraceFailingOperation],
  },
  /*
   * Exceptions: new and rising exceptions - AI Insights' own findings until
   * Exceptions had an AI section, so shared with it - and the services
   * whose exceptions carry no stack trace. Looked for on every look of the
   * scanner, as AI Insights always looked for exceptions: an exception is
   * the most urgent of the lanes' problems, and finding one reads only the
   * exception groups' table. An exception's pull request waits for the
   * investigation's verdict: a fault of the code is fixed, and an expected
   * error gets better handling. The pull requests are the exception's own
   * AI tasks (FixException, ImproveExceptionHandling); a service's missing
   * stack traces are a request in Code.
   */
  [TelemetryAiLane.Exception]: {
    lane: TelemetryAiLane.Exception,
    triggerEntityType: AutoRemediationTriggerEntity.Exception,
    insightTypes: [
      AIInsightType.NewException,
      AIInsightType.ExceptionSpike,
      AIInsightType.ExceptionMissingStackTrace,
    ],
    insightsSwitchColumn: "enableExceptionInsights",
    fixSwitchColumn: "enableAutomaticExceptionRemediation",
    scanEveryMinutes: 15,
    dashboardPath: "exceptions",
    fixAfterVerdictInsightTypes: [
      AIInsightType.NewException,
      AIInsightType.ExceptionSpike,
    ],
    handlingFixClassifications: [
      ErrorClass.UserError,
      ErrorClass.ExpectedDenial,
    ],
    sharedWithAiInsightsInsightTypes: [
      AIInsightType.NewException,
      AIInsightType.ExceptionSpike,
    ],
    fixTaskTypes: [
      CodeFixTaskType.FixException,
      CodeFixTaskType.ImproveExceptionHandling,
      CodeFixTaskType.CodeRequest,
    ],
  },
  /*
   * Logs: the errors a service logs again and again, the logging it lacks -
   * requests that fail without a log line, logs with no trace context - and
   * the lines that flood its logs (Utils/Logs/LogInsight). An error log may
   * be logged on purpose (a refused sign-in at Error), so its pull request
   * opens on its own only once the investigation finds the code at fault.
   */
  [TelemetryAiLane.Log]: {
    lane: TelemetryAiLane.Log,
    triggerEntityType: AutoRemediationTriggerEntity.Log,
    insightTypes: [
      AIInsightType.LogErrorPattern,
      AIInsightType.LogMissingLogging,
      AIInsightType.LogNoisyPattern,
    ],
    insightsSwitchColumn: "enableLogInsights",
    fixSwitchColumn: "enableAutomaticLogRemediation",
    scanEveryMinutes: 60,
    dashboardPath: "logs",
    fixAfterVerdictInsightTypes: [AIInsightType.LogErrorPattern],
  },
  /*
   * Metrics: attributes that take too many values and metric names with ids
   * in them, histograms whose buckets do not fit their values, busy
   * services that send no metrics at all, and busy services that send
   * metrics but none for the requests they handle (Utils/Metrics/
   * MetricInsight). Each is a fact about the code read straight off the
   * data - nothing a dependency or a caller could cause - so no fix waits
   * for a verdict.
   */
  [TelemetryAiLane.Metric]: {
    lane: TelemetryAiLane.Metric,
    triggerEntityType: AutoRemediationTriggerEntity.Metric,
    insightTypes: [
      AIInsightType.MetricHighCardinality,
      AIInsightType.MetricHistogramBuckets,
      AIInsightType.MetricMissingMetrics,
      AIInsightType.MetricMissingRequestMetrics,
    ],
    insightsSwitchColumn: "enableMetricInsights",
    fixSwitchColumn: "enableAutomaticMetricRemediation",
    scanEveryMinutes: 60,
    dashboardPath: "metrics",
    fixAfterVerdictInsightTypes: [],
  },
};

export const TELEMETRY_AI_LANE_LIST: ReadonlyArray<TelemetryAiLane> =
  Object.values(TelemetryAiLane);

/*
 * A problem is still being found while its detector found it on one of
 * this many of its last looks: one missed look (a slow scan, a restart) is
 * not the problem going away.
 */
export const STILL_FOUND_TICKS: number = 2;

/*
 * The most pull requests OneUptime AI opens on its own for a project's
 * telemetry problems in a day (UTC), whatever its rules say: a project that
 * connects its profiles for the first time may hold many findings at once,
 * and a team reviews a few pull requests a day, not a queue of them. Each
 * repository's own cap on open AI pull requests applies too, and the
 * project's daily AI limits. A person can always open more from an insight.
 */
export const TELEMETRY_AI_MAX_AUTOMATIC_FIXES_PER_DAY: number = 5;

/*
 * How many problems of a lane one look works on, newest first: the rest
 * wait for the next look.
 */
export const TELEMETRY_AI_MAX_PROBLEMS_PER_SWEEP: number = 50;

/*
 * How often the insight scanner looks (Workers' AIInsight:ScanForInsights).
 * A lane that looks less often - once an hour - looks on each project's
 * first scan of the hour (UTC), its detectors and the work on its problems
 * both (InsightScanner, InsightScanSchedule).
 */
export const INSIGHT_SCAN_EVERY_MINUTES: number = 15;

/*
 * The wait a rule's form starts on when "Only if still found after a wait"
 * is picked: one look of the lane - slow code found again on the next look.
 * A shorter wait reads as more than the lane can tell apart: nothing is
 * looked at again before then.
 */
export function getTelemetryAiDefaultWaitMinutes(
  lane: TelemetryAiLane,
): number {
  return TELEMETRY_AI_LANES[lane].scanEveryMinutes;
}

/*
 * The triage verdict that lets a waiting fix open, as the triage writes it
 * onto the insight (ExceptionAIClassification, the same vocabulary).
 */
export const TELEMETRY_AI_CODE_FAULT_CLASSIFICATION: string =
  ErrorClass.CodeFault;

/*
 * Whether OneUptime AI opens the pull request for an insight of this type on
 * its own only after the investigation's verdict (the lane's
 * fixAfterVerdictInsightTypes). False for a type no lane works on.
 */
export function doesTelemetryAiFixWaitForVerdict(
  insightType: unknown,
): boolean {
  const lane: TelemetryAiLane | null =
    getTelemetryAiLaneOfInsightType(insightType);

  return Boolean(
    lane &&
      (
        TELEMETRY_AI_LANES[lane]
          .fixAfterVerdictInsightTypes as ReadonlyArray<unknown>
      ).includes(insightType),
  );
}

/*
 * Where a problem's automatic fix stands with the investigation's verdict:
 * it needs none (NotNeeded), the verdict is not in yet (Pending), or the
 * investigation classified the problem as a fault of the code (CodeFault),
 * as an error the lane opens a handling fix for (ExpectedError - its
 * handlingFixClassifications), or as anything else (NotCodeFault - a
 * person may still ask for the fix).
 */
export enum TelemetryAiFixVerdict {
  NotNeeded = "NotNeeded",
  Pending = "Pending",
  CodeFault = "CodeFault",
  NotCodeFault = "NotCodeFault",
  ExpectedError = "ExpectedError",
}

/*
 * The verdicts, besides a fault of the code, a waiting fix of this insight
 * type opens on (its lane's handlingFixClassifications): none for a type
 * no lane works on.
 */
export function getTelemetryAiHandlingFixClassifications(
  insightType: unknown,
): ReadonlyArray<string> {
  const lane: TelemetryAiLane | null =
    getTelemetryAiLaneOfInsightType(insightType);

  return (lane && TELEMETRY_AI_LANES[lane].handlingFixClassifications) || [];
}

// Whether a verdict lets a waiting fix open on its own.
export function doesTelemetryAiFixVerdictOpenFix(
  verdict: TelemetryAiFixVerdict,
): boolean {
  return (
    verdict === TelemetryAiFixVerdict.NotNeeded ||
    verdict === TelemetryAiFixVerdict.CodeFault ||
    verdict === TelemetryAiFixVerdict.ExpectedError
  );
}

/*
 * The verdict a problem's fix waits on, from its type and what its
 * investigation concluded: the triage's classification (ExceptionAI
 * Classification - "code-fault" is the one that lets the fix open), or none
 * while the triage has not completed.
 */
export function getTelemetryAiFixVerdict(data: {
  insightType: unknown;
  hasTriageCompleted: boolean;
  classification: unknown;
}): TelemetryAiFixVerdict {
  if (!doesTelemetryAiFixWaitForVerdict(data.insightType)) {
    return TelemetryAiFixVerdict.NotNeeded;
  }

  if (!data.hasTriageCompleted) {
    return TelemetryAiFixVerdict.Pending;
  }

  if (data.classification === TELEMETRY_AI_CODE_FAULT_CLASSIFICATION) {
    return TelemetryAiFixVerdict.CodeFault;
  }

  return typeof data.classification === "string" &&
    getTelemetryAiHandlingFixClassifications(data.insightType).includes(
      data.classification,
    )
    ? TelemetryAiFixVerdict.ExpectedError
    : TelemetryAiFixVerdict.NotCodeFault;
}

// What every lane's rules match on: the service the problem is in.
export const TELEMETRY_AI_CRITERIA_FIELDS: ReadonlyArray<string> =
  TELEMETRY_AI_RULE_CRITERIA_FIELDS;

export function isTelemetryAiLane(value: unknown): value is TelemetryAiLane {
  return (
    typeof value === "string" &&
    (TELEMETRY_AI_LANE_LIST as ReadonlyArray<string>).includes(value)
  );
}

// The lane an insight type belongs to, or null for one no lane works on.
export function getTelemetryAiLaneOfInsightType(
  insightType: unknown,
): TelemetryAiLane | null {
  for (const lane of TELEMETRY_AI_LANE_LIST) {
    if (
      (
        TELEMETRY_AI_LANES[lane].insightTypes as ReadonlyArray<unknown>
      ).includes(insightType)
    ) {
      return lane;
    }
  }

  return null;
}

/*
 * Where an insight opens in the Dashboard, after the Dashboard's own
 * address: in its lane's product (the Profiler's AI section for slow code),
 * or in AI Insights for every other kind.
 */
export function getAiInsightDashboardPath(data: {
  projectId: string;
  insightId: string;
  insightType?: unknown;
}): string {
  const lane: TelemetryAiLane | null = getTelemetryAiLaneOfInsightType(
    data.insightType,
  );

  return lane
    ? `/${data.projectId}/${TELEMETRY_AI_LANES[lane].dashboardPath}/ai/insights/${data.insightId}`
    : `/${data.projectId}/ai/insights/${data.insightId}`;
}

// The lane of an AI rule's triggerEntityType, or null for incidents and alerts.
export function getTelemetryAiLaneOfTrigger(
  triggerEntityType: unknown,
): TelemetryAiLane | null {
  for (const lane of TELEMETRY_AI_LANE_LIST) {
    if (TELEMETRY_AI_LANES[lane].triggerEntityType === triggerEntityType) {
      return lane;
    }
  }

  return null;
}

// Every insight type some lane works on.
export function getTelemetryAiInsightTypes(): Array<AIInsightType> {
  return TELEMETRY_AI_LANE_LIST.flatMap(
    (lane: TelemetryAiLane): ReadonlyArray<AIInsightType> => {
      return TELEMETRY_AI_LANES[lane].insightTypes;
    },
  );
}

/*
 * Whether AI Insights files and works on this insight type too while its
 * lane's switch is off (its lane's sharedWithAiInsightsInsightTypes).
 */
export function isTelemetryAiInsightTypeSharedWithAiInsights(
  insightType: unknown,
): boolean {
  const lane: TelemetryAiLane | null =
    getTelemetryAiLaneOfInsightType(insightType);

  return Boolean(
    lane &&
      (
        (TELEMETRY_AI_LANES[lane].sharedWithAiInsightsInsightTypes ||
          []) as ReadonlyArray<unknown>
      ).includes(insightType),
  );
}

/*
 * The lane that works on an insight of this type, in a project whose
 * lanes' switches `isLaneOn` reads: its lane - unless AI Insights shares
 * the type and the lane's switch is off, when AI Insights works on it as
 * it always did (null, as for every type no lane has).
 */
export function getTelemetryAiLaneWorkingOn(
  insightType: unknown,
  isLaneOn: (lane: TelemetryAiLane) => boolean,
): TelemetryAiLane | null {
  const lane: TelemetryAiLane | null =
    getTelemetryAiLaneOfInsightType(insightType);

  if (!lane) {
    return null;
  }

  return isTelemetryAiInsightTypeSharedWithAiInsights(insightType) &&
    !isLaneOn(lane)
    ? null
    : lane;
}

/*
 * The insight types the lanes work on in such a project: every lane's,
 * but the shared ones of a lane whose switch is off - AI Insights' then.
 */
export function getTelemetryAiInsightTypesWorkedOn(
  isLaneOn: (lane: TelemetryAiLane) => boolean,
): Array<AIInsightType> {
  return getTelemetryAiInsightTypes().filter(
    (insightType: AIInsightType): boolean => {
      return getTelemetryAiLaneWorkingOn(insightType, isLaneOn) !== null;
    },
  );
}

// The Code recipes a lane's pull requests are (its fixTaskTypes).
export function getTelemetryAiLaneFixTaskTypes(
  lane: TelemetryAiLane,
): ReadonlyArray<CodeFixTaskType> {
  return TELEMETRY_AI_LANES[lane].fixTaskTypes || [CodeFixTaskType.CodeRequest];
}

// Every lane's, once each: what OneUptime's own pull requests may be.
export function getTelemetryAiFixTaskTypes(): Array<CodeFixTaskType> {
  return Array.from(
    new Set(
      TELEMETRY_AI_LANE_LIST.flatMap(
        (lane: TelemetryAiLane): ReadonlyArray<CodeFixTaskType> => {
          return getTelemetryAiLaneFixTaskTypes(lane);
        },
      ),
    ),
  );
}

// What the decision reads off an AI rule of the lane that matched.
export interface TelemetryAiRuleFacts {
  _id?: unknown;
  name?: unknown;
  investigates?: unknown;
  fixes?: unknown;
  executionMode?: unknown;
  onlyIfOpenAfterMinutes?: unknown;
  codeRepositories?: unknown;
  externalMcpServers?: unknown;
  llmProviderId?: unknown;
}

// Why OneUptime AI does nothing with a problem.
export enum TelemetryAiSkip {
  // Enable AI, the project's one AI switch, is off.
  AiOff = "AiOff",
  // The lane's switch is off.
  LaneOff = "LaneOff",
  /*
   * The rules could not be read: nothing is done that a rule may have kept
   * out.
   */
  RulesUnreadable = "RulesUnreadable",
  // The lane has rules, and none of them matches the problem.
  NoMatchingRule = "NoMatchingRule",
}

export interface TelemetryAiWork {
  // Why nothing is done, or null.
  skip: TelemetryAiSkip | null;
  investigate: boolean;
  fix: AiRuleFix;
  // From when the problem was first found; 0 is right away.
  waitMinutes: number;
  // What the investigation may read: the matching rules' repositories.
  investigationRepositories: CodeRepositoryAllowance;
  // The MCP servers the investigation may use (their tools that read).
  mcpServers: ExternalMcpServerAllowance;
  // Where a pull request may open: the fixing rules' repositories.
  repositories: CodeRepositoryAllowance;
  // The rules' pick: "" for the project's default, else the global one.
  llmProviderId: string;
  // The matching rules that decided, for what a log line says.
  rules: Array<TelemetryAiRuleFacts>;
}

const NOTHING: (skip: TelemetryAiSkip) => TelemetryAiWork = (
  skip: TelemetryAiSkip,
): TelemetryAiWork => {
  return {
    skip,
    investigate: false,
    fix: AiRuleFix.DoNotFix,
    waitMinutes: 0,
    investigationRepositories: NO_CODE_REPOSITORY,
    mcpServers: NO_EXTERNAL_MCP_SERVER,
    repositories: NO_CODE_REPOSITORY,
    llmProviderId: "",
    rules: [],
  };
};

/*
 * What OneUptime AI does with one problem a lane found, from the project's
 * switches (Enable AI, the lane's insights switch, and the lane's fix
 * switch) and the lane's rules (see the module comment). `rules` is null
 * when they could not be read; `rulesSetUp` is whether the lane has any
 * enabled rule, and `matchingRules` the enabled ones the problem matches.
 * While `isFixOn` is false, OneUptime AI still investigates (read-only)
 * and never opens pull requests on its own.
 */
export function decideTelemetryAiWork(data: {
  isAiEnabled: boolean;
  isInsightsOn: boolean;
  isFixOn: boolean;
  rules: {
    rulesSetUp: boolean;
    matchingRules: ReadonlyArray<TelemetryAiRuleFacts>;
  } | null;
}): TelemetryAiWork {
  if (!data.isAiEnabled) {
    return NOTHING(TelemetryAiSkip.AiOff);
  }

  if (!data.isInsightsOn) {
    return NOTHING(TelemetryAiSkip.LaneOff);
  }

  if (!data.rules) {
    return NOTHING(TelemetryAiSkip.RulesUnreadable);
  }

  // With no rule: investigate right away, and fix only while fixing is on.
  if (!data.rules.rulesSetUp) {
    return {
      skip: null,
      investigate: true,
      fix: data.isFixOn ? AiRuleFix.WithoutAsking : AiRuleFix.DoNotFix,
      waitMinutes: 0,
      investigationRepositories: EVERY_CODE_REPOSITORY,
      mcpServers: EVERY_EXTERNAL_MCP_SERVER,
      repositories: data.isFixOn ? EVERY_CODE_REPOSITORY : NO_CODE_REPOSITORY,
      llmProviderId: "",
      rules: [],
    };
  }

  const matching: Array<TelemetryAiRuleFacts> = [...data.rules.matchingRules];

  if (matching.length === 0) {
    return NOTHING(TelemetryAiSkip.NoMatchingRule);
  }

  const investigating: Array<TelemetryAiRuleFacts> = matching.filter(
    (rule: TelemetryAiRuleFacts): boolean => {
      return doesAiRuleInvestigate(rule);
    },
  );

  // Automatic fixing runs only while the lane's fix switch is on.
  const fixing: Array<TelemetryAiRuleFacts> = data.isFixOn
    ? matching.filter((rule: TelemetryAiRuleFacts): boolean => {
        return doesAiRuleFix(rule);
      })
    : [];

  const asksFirst: boolean = fixing.some(
    (rule: TelemetryAiRuleFacts): boolean => {
      return getAiRuleFix(rule) === AiRuleFix.AskFirst;
    },
  );

  const fix: AiRuleFix =
    fixing.length === 0
      ? AiRuleFix.DoNotFix
      : asksFirst
        ? AiRuleFix.AskFirst
        : AiRuleFix.WithoutAsking;

  return {
    skip: null,
    investigate: investigating.length > 0,
    fix,
    waitMinutes: getShortestInvestigationRuleWait(
      matching.map((rule: TelemetryAiRuleFacts): unknown => {
        return rule.onlyIfOpenAfterMinutes;
      }),
    ),
    investigationRepositories:
      investigating.length === 0
        ? NO_CODE_REPOSITORY
        : getCodeRepositoryAllowance({
            rulesSetUp: true,
            matchingRules: investigating,
          }),
    mcpServers:
      investigating.length === 0
        ? NO_EXTERNAL_MCP_SERVER
        : getExternalMcpServerAllowance({
            rulesSetUp: true,
            matchingRules: investigating,
          }),
    repositories:
      fixing.length === 0
        ? NO_CODE_REPOSITORY
        : getCodeRepositoryAllowance({
            rulesSetUp: true,
            matchingRules: fixing,
          }),
    llmProviderId: getRulesLlmProviderId(matching),
    rules: matching,
  };
}

// Whether the work does anything at all.
export function isTelemetryAiWorkToDo(work: TelemetryAiWork): boolean {
  return (
    work.skip === null && (work.investigate || work.fix !== AiRuleFix.DoNotFix)
  );
}

/*
 * A problem as the routing reads it off its insight: when it was first and
 * last found, and what OneUptime AI already did for it.
 */
export interface TelemetryAiProblemState {
  firstSeenAt: Date;
  lastSeenAt: Date;
  // A triage run was started (whatever came of it).
  hasInvestigation: boolean;
  // A fix (a Code task) was started, or a person already opened one.
  hasFix: boolean;
  // Resolved or dismissed by a person: never worked on again.
  isClosed: boolean;
  /*
   * Where its automatic fix stands with the investigation's verdict
   * (getTelemetryAiFixVerdict); absent is NotNeeded.
   */
  fixVerdict?: TelemetryAiFixVerdict | undefined;
}

export interface TelemetryAiNextSteps {
  // Start the triage now.
  startInvestigation: boolean;
  // Start the fix - a Code task in a repository - now.
  startFix: boolean;
  // The insight offers the fix: a person opens the pull request.
  offerFix: boolean;
  // The rules' wait is not over yet: look again on a later scan.
  isWaiting: boolean;
  // The problem is no longer being found: nothing starts for it.
  isNoLongerFound: boolean;
  /*
   * The pull request OneUptime AI would open on its own waits for the
   * investigation's verdict: looked at again on a later scan.
   */
  isWaitingForVerdict: boolean;
}

const NO_STEPS: TelemetryAiNextSteps = {
  startInvestigation: false,
  startFix: false,
  offerFix: false,
  isWaiting: false,
  isNoLongerFound: false,
  isWaitingForVerdict: false,
};

// The minutes after which a problem not found again is no longer found.
export function getStillFoundMinutes(lane: TelemetryAiLane): number {
  return TELEMETRY_AI_LANES[lane].scanEveryMinutes * STILL_FOUND_TICKS;
}

/*
 * What to do for one problem now, from the work its rules decided and what
 * was already done: one triage and one fix per problem, ever - a problem
 * found again refreshes its insight and changes nothing else. A fix that
 * waits for the investigation's verdict opens on its own only once the
 * verdict says the code is at fault (or, for a lane that opens a handling
 * fix, that it is an expected error), and is investigated for that verdict
 * even when its rules would only fix.
 */
export function getTelemetryAiNextSteps(data: {
  lane: TelemetryAiLane;
  work: TelemetryAiWork;
  problem: TelemetryAiProblemState;
  now: Date;
}): TelemetryAiNextSteps {
  if (data.problem.isClosed || !isTelemetryAiWorkToDo(data.work)) {
    return NO_STEPS;
  }

  const sinceLastFoundMs: number =
    data.now.getTime() - data.problem.lastSeenAt.getTime();

  if (sinceLastFoundMs > getStillFoundMinutes(data.lane) * 60 * 1000) {
    return { ...NO_STEPS, isNoLongerFound: true };
  }

  const waitMs: number =
    getInvestigationRuleWaitMinutes(data.work.waitMinutes) * 60 * 1000;

  if (data.now.getTime() - data.problem.firstSeenAt.getTime() < waitMs) {
    return { ...NO_STEPS, isWaiting: true };
  }

  const verdict: TelemetryAiFixVerdict =
    data.problem.fixVerdict || TelemetryAiFixVerdict.NotNeeded;
  const wantsFixWithoutAsking: boolean =
    data.work.fix === AiRuleFix.WithoutAsking && !data.problem.hasFix;
  const needsVerdict: boolean =
    wantsFixWithoutAsking && verdict !== TelemetryAiFixVerdict.NotNeeded;

  return {
    startInvestigation:
      (data.work.investigate || needsVerdict) && !data.problem.hasInvestigation,
    startFix:
      wantsFixWithoutAsking && doesTelemetryAiFixVerdictOpenFix(verdict),
    offerFix: data.work.fix === AiRuleFix.AskFirst && !data.problem.hasFix,
    isWaiting: false,
    isNoLongerFound: false,
    isWaitingForVerdict:
      wantsFixWithoutAsking && verdict === TelemetryAiFixVerdict.Pending,
  };
}
