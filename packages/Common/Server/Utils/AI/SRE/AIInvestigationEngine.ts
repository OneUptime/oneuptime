import { InvestigationNotStartedCode } from "../../../../Types/AI/InvestigationNotStartedReason";
import ObjectID from "../../../../Types/ObjectID";
import { CodeRepositoryAllowance } from "../../../../Types/CodeRepository/CodeRepositoryAllowance";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import {
  AIChatCitation,
  AIPromptOmissions,
  AIRunEventResultSummary,
} from "../../../../Types/AI/AIChatTypes";
import PromptText, { PromptTextResult } from "../../../../Utils/AI/PromptText";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunCodeFixRecommendation from "../../../../Types/AI/AIRunCodeFixRecommendation";
import AIRunEventType from "../../../../Types/AI/AIRunEventType";
import AIRunEvent from "../../../../Models/DatabaseModels/AIRunEvent";
import { AIAgentRunLimits } from "../../../../Types/AI/AIAgentRunLimits";
import { readRecordAiTokenLimitStop } from "../../../../Types/AI/RecordAiTokenLimit";
import LogSeverity from "../../../../Types/Log/LogSeverity";
import AIRunLimitsReader from "../AIRunLimitsReader";
import {
  LIST_CLUSTER_ACCESS_TOOL_NAME,
  RUN_KUBECTL_TOOL_NAME,
} from "../../../../Types/Kubernetes/KubernetesClusterAiAccessToolNames";
import {
  LIST_INFRASTRUCTURE_ACCESS_TOOL_NAME,
  RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME,
  isInfrastructureToolName,
} from "../ResourceAccess/ResourceAccessToolNames";
import Project from "../../../../Models/DatabaseModels/Project";
import LlmProvider from "../../../../Models/DatabaseModels/LlmProvider";
import AIRunService from "../../../Services/AIRunService";
import AIRunEventService from "../../../Services/AIRunEventService";
import AIService, {
  PROJECT_DAILY_AI_LIMIT_REACHED_PATTERN,
} from "../../../Services/AIService";
import ProjectService from "../../../Services/ProjectService";
import LlmProviderService from "../../../Services/LlmProviderService";
import LlmProviderChoice, { RuleLlmProviderChoice } from "../LlmProviderChoice";
import AIInvestigationQueue, {
  FailedAttemptResult,
} from "./InvestigationQueue";
import AIConfidenceSignal, { ConfidenceSignal } from "./ConfidenceSignal";
import InvestigationLogStallCheck from "./InvestigationLogStallCheck";
import {
  describeInvestigationLogStall,
  InvestigationLogStall,
  investigationLogStallToJSON,
} from "../../../../Utils/AI/InvestigationLogStall";
import InvestigationTldr from "./InvestigationTldr";
import {
  describeInvestigationImpactNumbers,
  InvestigationImpactNumbers,
  investigationImpactNumbersToJSON,
  takeInvestigationImpactNumbers,
  TakenInvestigationImpactNumbers,
} from "../../../../Utils/AI/InvestigationImpactNumbers";
import ObservabilityAssistant, {
  ObservabilityAssistantExtraTool,
  ObservabilityAssistantResult,
  ObservabilityAssistantStep,
  ObservabilityAssistantStepType,
  ObservabilityAssistantToolOutcome,
} from "../Chat/ObservabilityAssistant";
import InvestigationRecorder from "../Eval/InvestigationRecorder";
import LlmType from "../../../../Types/LLM/LlmType";
import AIRunRecordingService from "../../../Services/AIRunRecordingService";
import InvestigationRecordingSample from "./InvestigationRecordingSample";
import { InvestigationRecordingInputs } from "../../../../Types/AI/InvestigationRecording";
import logger from "../../Logger";
import LLMService from "../../LLM/LLMService";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../../Utils/Markdown/FeedMarkdown";
import {
  AiContextActivity,
  AiContextRule,
} from "../../../../Types/AI/AiContext";
import AiContextReader from "../AiContext/AiContextReader";
import { getAiContextEventSummary } from "../AiContext/AiContextPrompt";
import ReadAudiencePermission from "../../../Types/Database/Permissions/ReadAudiencePermission";
import ReadAudience from "../../../../Types/BaseDatabase/ReadAudience";
import { getReportLanguageInstructions } from "./InvestigationReportLanguagePrompt";

/*
 * AI SRE — the shared autonomous-investigation engine.
 *
 * A single subject-agnostic core that powers "wake on signal" investigations
 * for both incidents and alerts (and, later, anomalies). It:
 *   1. records the run as an AIRun(Investigation) + AIRunEvents (audit trail),
 *   2. runs the existing read-only, tool-grounded, citation-minting agent loop
 *      (ObservabilityAssistant) with the AI persona and the run limits,
 *   3. brands the cited analysis, judges confidence via the structured
 *      ConfidenceSignal (deterministic evidence floor + one constrained
 *      classification call — G6: no control flow from free-form prose), and
 *   4. hands the finished analysis back to the caller to post to the subject's
 *      timeline.
 *
 * The investigation is strictly READ-ONLY: it can never mutate anything.
 * Enablement + provider gating is shared via isEnabledForProject().
 */

/*
 * How far a run goes. An investigation runs until it is done: no count of
 * calls or tokens unless the project set one (Limits per run), loop
 * detection, and a time limit - the lane's, the project's, or the default
 * (Types/AI/AIAgentRunLimits). The runners read the limits once
 * (getRunLimitsForProject) and pass them in as runLimits - and the deadline
 * to the command toolkits - so the loop and every command wait agree on one
 * number. A run nobody passes limits to reads the project's own.
 */
/*
 * Room for a full report. An answer that still reaches the limit is
 * finished with continuation calls, never published half-written. The
 * benchmark (Eval/Benchmark) gives the model under test the same room, and
 * a recording keeps the value a run had, so a replay does too.
 */
export const INVESTIGATION_MAX_OUTPUT_TOKENS: number = 4096;

/*
 * Conditional recommendation persistence is idempotent, so transient
 * database failures can be retried without risking a second decision.
 */
const CODE_FIX_RECOMMENDATION_PERSIST_ATTEMPTS: number = 3;

/*
 * Failures a retry cannot fix within the run's usefulness window: missing/
 * broken provider configuration and the incident's or alert's own daily AI
 * token limit (messages minted by our own gating in AIService/LLMService,
 * so they are stable to match: "token budget exhausted" is how runs failed
 * on the limit before #7157, readRecordAiTokenLimitStop how they do since),
 * the project's own daily AI limits, which hold until midnight UTC, and a
 * model context window too small for the run, which a retry would only fill
 * again until the operator raises it.
 */
const PERMANENT_FAILURE_RE: RegExp =
  /no llm provider configured|llm provider type is not configured|token budget exhausted/i;

// Whether a run's failure is one no retry can get past (see above).
export const isPermanentInvestigationFailure: (message: string) => boolean = (
  message: string,
): boolean => {
  return (
    PERMANENT_FAILURE_RE.test(message) ||
    readRecordAiTokenLimitStop(message) !== null ||
    PROJECT_DAILY_AI_LIMIT_REACHED_PATTERN.test(message) ||
    message.includes(LLMService.CONTEXT_WINDOW_OVERFLOW_ERROR)
  );
};

/*
 * The tools that reach a Kubernetes cluster rather than the project's
 * telemetry: their calls are kubectl commands (or a listing of clusters),
 * never "queries run across your own telemetry". Named from the pure
 * constants module — the kubectl toolkit itself imports this engine.
 */
const CLUSTER_TOOL_NAMES: ReadonlyArray<string> = [
  RUN_KUBECTL_TOOL_NAME,
  LIST_CLUSTER_ACCESS_TOOL_NAME,
];

// Maps a live agent step to the AIRunEvent type persisted for the glass-box trail.
const STEP_EVENT_TYPE: Record<ObservabilityAssistantStepType, AIRunEventType> =
  {
    llm_started: AIRunEventType.LlmCallStarted,
    llm_completed: AIRunEventType.LlmCallCompleted,
    llm_failed: AIRunEventType.LlmCallFailed,
    tool_started: AIRunEventType.ToolCallStarted,
    tool_completed: AIRunEventType.ToolCallCompleted,
    tool_failed: AIRunEventType.ToolCallFailed,
  };

/*
 * Each attempt of a run numbers its events in a block of its own, above
 * every event before it (issue #6437): attempt events used to continue
 * from the run's event count, so an attempt the stale sweep had given up
 * on, still writing, drew its steps in among the next attempt's. A block
 * holds a million events, more than any attempt writes; the sequence
 * column holds two thousand blocks, and a run that ever outgrew that goes
 * on after its last event instead.
 */
export const AI_RUN_ATTEMPT_SEQUENCE_STRIDE: number = 1000000;
const MAX_ATTEMPT_SEQUENCE_BASE: number = 2000000000;

/*
 * How often a running attempt says it is alive, between its steps too: a
 * slow provider's single call can take longer than the stale sweep waits
 * (twelve minutes) once its retries are counted, and the sweep then
 * requeued a run that was still working.
 */
export const AI_RUN_HEARTBEAT_INTERVAL_IN_MS: number = 60 * 1000;

/*
 * What an attempt that no longer owns its run stops with: the stale sweep,
 * a shutdown's hand-back or a cancel moved the run on, so another attempt
 * - or nobody - works on it now.
 */
export const AI_RUN_ATTEMPT_SUPERSEDED_MESSAGE: string =
  "This attempt stopped: the run was handed to another attempt or ended while it was working.";

/*
 * What a completed run keeps of the model that wrote its answer (#7762):
 * its name as the provider named it, and the provider's type when it is one
 * OneUptime knows. Nothing for a loop whose calls named no model.
 */
export function getRunModelColumns(
  result: Pick<ObservabilityAssistantResult, "modelName" | "providerType">,
): { modelName?: string; llmProviderType?: LlmType } {
  const modelName: string = (result.modelName || "").trim();
  const providerType: LlmType | undefined = Object.values(LlmType).find(
    (type: LlmType): boolean => {
      return type === result.providerType;
    },
  );

  return {
    ...(modelName ? { modelName } : {}),
    ...(providerType ? { llmProviderType: providerType } : {}),
  };
}

// The heading of every report but a runner's own (reportHeading).
export const AI_ROOT_CAUSE_REPORT_HEADING: string =
  "Automated Root Cause Analysis";

/*
 * What a report says of the other causes it checked: a section of its own,
 * one bullet per cause, which the AI card draws as causes ruled out
 * (InvestigationReport's RuledOut section). A responder trusts a cause they
 * can see was weighed against the others - the change, the database, the
 * cloud underneath - far more than one named alone.
 *
 * The persona below spells the section's title (RULED_OUT_SECTION_TITLE)
 * and this number out: it is a prompt with no values in it, and a test
 * holds the words to both (InvestigationPersonaRuledOut).
 */
export const MAX_RULED_OUT_CAUSES: number = 5;

/*
 * What a report says first, after its summary: who and what the signal
 * hurts, and how that was worked out (InvestigationReport's Impact
 * section) - the first thing the leading AI SRE tools show, because how bad
 * it is decides who is woken and what customers are told. One cited line
 * each for the users, the services and the SLOs, with what was counted and
 * over which window, and "not measured" rather than a guessed number.
 *
 * The persona spells the section's title (IMPACT_SECTION_TITLE) and the
 * lines' labels (IMPACT_LINE_LABELS) out, and a test holds the words to
 * both (InvestigationPersonaImpact). The starting context names the SLOs
 * that count the subject (InvestigationImpactContext).
 */

export const INVESTIGATION_PERSONA: string = `You are OneUptime AI, OneUptime's autonomous AI Site Reliability Engineer. You have been woken automatically because a NEW signal (an incident or alert) was just declared in this project — no human has asked you a question yet. Investigate it proactively and produce a first-pass root cause analysis that the on-call engineer will read the moment they are paged.

Investigate like a senior on-call engineer:
- Start from the affected monitors/services named in the signal, and from the infrastructure the context lists them linked to (hosts, Docker hosts, clusters) — read the alerts on it first.
- Use your read tools to inspect the telemetry AROUND the signal's creation time: recent exceptions and their trends, error/latency metrics versus their normal range (use baseline_anomaly to judge a metric against its learned hour-of-week baseline quantitatively instead of eyeballing), failing traces, relevant logs, and recent changes / deploys.
- When a service is slow, burns CPU or memory, or times out, and it is profiled, read where its time goes with get_profile_hotspots, and what got slower with compare_profiles (changeTime = a deploy's time, or the signal's start). A function whose share of the time grew is the code to name; get_profile_function shows who calls it and what it calls.
- Work out the impact, the first thing the paged engineer needs to know: how many users or requests it hurts, and since when - count them from the telemetry (failed requests or root spans in query_traces, sessions in the RUM tools, the error rate against its baseline) and name what you counted, since failed requests are not users - which services it reaches (the one it is about, and the ones that call it), and which SLOs it burns: the SLOs the context lists under Impact, read with query_slos (status, error budget left, burn rate). Keep how you worked each out.
- If the context lists recent changes and marks one SUSPECT, check it first: confirm its timing and impact with recent_changes, and see what it shipped with get_change_details. When a change caused the signal, name it in the root cause - with the commit or pull request that broke it when get_change_details lists them, so a fix pull request can revert exactly that - and say in the next steps whether rolling it back is the fastest safe fix.
- Rule the other likely causes in or out, as a senior engineer does before naming one: of a recent change, a capacity limit (CPU, memory, connections, a quota), a dependency (a database, a queue, an upstream API or service), the platform or cloud provider underneath, and the traffic or input itself, test the ones this signal makes plausible with your tools, and keep the evidence that rules each one out.
- Form the single most likely root-cause hypothesis. If the evidence is inconclusive, say so plainly and list what you checked — do NOT guess a cause the data does not support.
- If the context lists past resolved incidents or alerts, check whether this is a RECURRENCE. If the current signal matches one, say so explicitly, reference that incident or alert number, and note how it was resolved before, with the fix OneUptime AI made when it was verified — but still verify against the current telemetry.

Write your final answer as a concise incident-response note with these sections, in this order (use these markdown headings):
**Summary** — one or two sentences a paged engineer can read in five seconds.
**Impact** — who and what it hurts, and how you know: one bullet each, written "- **Users:** ...", "- **Services:** ..." and "- **SLOs:** ...", each with its number and how you worked it out (what you counted, over which window), cited. When the data does not show one, say so in its bullet in a few words ("not measured: checkout sends no traces") - never guess a number.
**Most likely root cause** — your hypothesis, with only the confidence the evidence actually supports, each factual claim carrying its [C#] citation. If you could not determine it, say so plainly and explain what is missing.
**Evidence** — the key findings that support or rule out the hypothesis, each cited.
**Ruled out** — the other likely causes you checked and the evidence that rules each one out: one bullet per cause, written "- **The cause:** why it is ruled out", each cited, at most 5, the most plausible first. Leave this section out when you checked no other cause.
**Suggested next steps** — concrete actions for the on-call engineer.

After the last section, close your answer with the Impact section's numbers, for the incident's or alert's page to show beside the summary: one fenced code block whose language is impact-numbers, holding one JSON object and nothing else, written like this:
\`\`\`impact-numbers
{"users": {"count": 1240, "counted": "requests"}, "services": {"count": 2}, "slos": {"affected": 1, "total": 2}}
\`\`\`
"counted" says what you counted: "users", "sessions" or "requests". "slos" counts the SLOs it burns ("affected") of the SLOs the context lists under Impact ("total"). Leave out each one you did not measure - never guess a number - and write {} when you measured none. OneUptime takes this block off the note: write nothing after it.

Keep it tight and skimmable. You are read-only: never claim to have changed anything.`;

// Which signal an investigation is about — each has its own per-project opt-in.
export type AISubjectType = "Incident" | "Alert";

export interface InvestigationRequest {
  // Label recorded on LlmLog, e.g. "AI Incident Investigation".
  feature: string;
  /*
   * The subject lane used for per-incident / per-alert autonomous budgets.
   * Insight triage is intentionally subjectless and leaves both unset.
   */
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
  /*
   * A compact markdown summary of the subject that seeds the investigation.
   * It is sent with every call to the model, so its free-text fields go in
   * through PromptText.field (Utils/AI/PromptText); anything still embedded
   * in it is left out here before the model reads it.
   */
  contextSummary: string;
  /*
   * What the runner left out of the subject's text while building the
   * summary - embedded images, the end of a long description. The run's
   * activity says so, so responders know what OneUptime AI did not read.
   */
  promptOmissions?: AIPromptOmissions | undefined;
  /*
   * Called with the finished, branded, cited analysis so the caller can post
   * it to the subject's timeline. `confidence` is the structured,
   * server-verified G6 signal (see ConfidenceSignal.ts) — callers must route
   * every control-flow decision through its helpers
   * (shouldSendWorkspaceNotification / shouldEnqueueInstrumentationTask),
   * never through the analysis prose; the helpers encode each consumer's
   * fail direction when the classification itself failed.
   */
  postAnalysis: (data: {
    analysisMarkdown: string;
    confidence: ConfidenceSignal;
    result: ObservabilityAssistantResult;
    /*
     * The same report with another first line of the runner's in place of
     * reportLead: what an alert the run covers gets, opened by the line
     * that names its series (InvestigationCoverage, #12573). The engine
     * always hands it over.
     */
    buildReportWithLead?: ((lead: MarkdownText) => string) | undefined;
  }) => Promise<void>;
  /*
   * Incident and alert RCA runs opt into a persisted code-fix decision.
   * Other users of this engine (insight triage and remediation) omit it and
   * remain NotRecommended throughout their lifecycle.
   */
  persistCodeFixRecommendation?: boolean | undefined;
  /*
   * Incident and alert RCA runs opt into the AI-written TL;DR that the
   * dashboard panel shows above the report. Display-only and best-effort:
   * a failed generation leaves the run without one and changes nothing else.
   * Engine users with no panel (insight triage, remediation) omit it.
   */
  persistAnalysisTldr?: boolean | undefined;
  /*
   * Incident and alert RCA runs opt into recording the impact's numbers
   * their answer closes with (InvestigationImpactNumbers): who and what the
   * signal hurts, as short numbers - the users, sessions or requests, the
   * services, the SLOs - which the AI card's folded Investigation step
   * draws under the summary. Recorded as an InvestigationImpact event right
   * before the report is posted. Display-only and best-effort, like the
   * TL;DR. The block is taken off every engine user's answer either way.
   */
  recordImpactNumbers?: boolean | undefined;
  /*
   * Incident and alert RCA runs opt into saying when the logs stood in the
   * way (InvestigationLogStallCheck): an investigation that could not tell
   * the cause, and whose log searches found no line, records why - no log
   * reached OneUptime from the hour before the record started, or none
   * matched - as an InvestigationStalled event the AI card reads. Engine
   * users with no card (insight triage, remediation) omit it.
   */
  logStallSubject?:
    | {
        subjectType: "incident" | "alert";
        // When the incident or alert started (its creation).
        startedAt?: Date | undefined;
      }
    | undefined;
  /*
   * Runs only after a Recommended decision and its exact analysis snapshot
   * have been durably committed. Incident/alert runners use this for the
   * optional automatic FixFromIncident lane; persistence failure means the
   * callback is never invoked.
   */
  onCodeFixRecommended?:
    | ((data: { analysisMarkdown: string }) => Promise<void>)
    | undefined;
  /*
   * Optional: called exactly once when THIS attempt settles the run into a
   * terminal state — Completed (with or without an analysis, and even when
   * only postAnalysis failed afterwards) or Error once retries are
   * exhausted. NOT called when the attempt was requeued (a later attempt
   * settles) or when another actor won the terminal transition (that actor
   * settles). The investigation runners use it to hand the subject to
   * auto-remediation AFTER the RCA had its chance to post (RCA-first
   * ordering — see RemediationHandoff). Errors are logged, never allowed
   * to fail the run.
   */
  onSettled?: (() => Promise<void>) | undefined;
  /*
   * Optional overrides for non-investigation run kinds that reuse this
   * engine (remediation planning/execution). Defaults preserve the classic
   * investigation behavior exactly.
   */
  // Replaces INVESTIGATION_PERSONA as the appended system instructions.
  personaOverride?: string | undefined;
  /*
   * Appended to the persona (default or overridden). Used to tell an
   * investigation which clusters it may inspect with kubectl, and which it
   * cannot and why — deterministic text from the access service, never
   * model output.
   */
  additionalInstructions?: string | undefined;
  // Replaces the "A new signal has just been declared..." user preamble.
  questionOverride?: string | undefined;
  /*
   * Asked before each model call (ObservabilityAssistantRequest
   * .getNewContext): what the run learned since it started - the alerts of
   * other series that joined an alert's investigation while it worked
   * (CoveredSeriesBriefing, #12573). A run that was handed any keeps no
   * recording (recordForReplay): a replay could not hand its model the same
   * text at the same step.
   */
  getNewContext?: (() => Promise<string | null>) | undefined;
  /*
   * The AI rules whose AI context the run reads after the project's
   * (Types/AI/AiContext): the rules that investigate its incident or alert
   * and match it, or the rule a fix works for. The project's own AI
   * context every run reads, without being asked: the engine reads it.
   */
  aiContextRules?: Array<AiContextRule> | undefined;
  /*
   * What the runner's starting context read, for people: each one is
   * recorded in the run's activity as a ProgressLog event before the model
   * starts (the linked infrastructure and its alerts, why an incident is
   * checked again). Deterministic, never model output.
   */
  contextNotes?: Array<AIRunEventResultSummary> | undefined;
  /*
   * A line placed between the report's heading and the model's analysis,
   * written by the runner from its own data - why this report exists, for a
   * follow-up check. Never model output.
   */
  reportLead?: MarkdownText | undefined;
  /*
   * Run-scoped tools grafted onto the loop (see
   * ObservabilityAssistantExtraTool). The read-only toolbox is always
   * present; extras are additive and own their own authorization.
   */
  extraTools?: Array<ObservabilityAssistantExtraTool> | undefined;
  /*
   * Called with what each successful tool call handed the model (see
   * ObservabilityAssistantRequest.onToolResult). A security case's triage
   * looks over it for text written to steer an AI.
   */
  onToolResult?:
    | ((result: { toolName: string; textForLlm: string }) => void)
    | undefined;
  /*
   * The report's heading, after the brain mark, in place of "AI —
   * Automated Root Cause Analysis": a security case's triage is no root
   * cause analysis ("AI — Security Case Triage"). The dashboard's report
   * parser knows both (Common/Utils/AI/InvestigationReport).
   */
  reportHeading?: string | undefined;
  /*
   * The code repositories the run may read (CodeRepositoryAllowance): the
   * ones the rules that matched its incident (or alert) name. Left out,
   * every connected repository.
   */
  codeRepositoryAllowance?: CodeRepositoryAllowance | undefined;
  /*
   * How far the run may go: an investigation's runner reads its lane's
   * (getRunLimitsForProject). Left out, the project's limits per run.
   */
  runLimits?: AIAgentRunLimits | undefined;
  maxOutputTokens?: number | undefined;
  /*
   * Incident and alert RCA runs may keep what they saw (issue #6800): the
   * starting context and every tool call with the text the model was handed
   * back, as an AIRunRecording, so the run can be replayed on the same data
   * after a prompt or model change (Eval/ReplayInvestigation). Only a run
   * the operator's sample takes keeps one (InvestigationRecordingSample,
   * #12381): none, unless AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT is set.
   * Written once the attempt has completed the run; best-effort, like the
   * TL;DR. Engine users that are not investigations (triage, remediation)
   * omit it.
   */
  recordForReplay?: boolean | undefined;
  /*
   * Everyone who may see the subject reads what the run posts: an
   * incident's or an alert's investigation, a follow-up check and the fixes
   * worked out for it, a security case's triage, an AI insight's triage -
   * so each reads only what every one of them may read
   * (Types/BaseDatabase/ReadAudience, #9576, #9612). Their runners work it
   * out before reading the starting context, which reads the same way.
   * Every tool reads with it (ReadAudiencePermission). Every runner passes
   * it (EngineRunsReadForTheirReaders); left out, the run reads the whole
   * project as OneUptime.
   */
  readAudience?: ReadAudience | undefined;
}

export default class AIInvestigationEngine {
  /*
   * The instructions an investigation adds to the shared system prompt: its
   * persona, what the runner added, and - when it read an AI context, which
   * may ask for another language - each language's words for the persona's
   * headings. Shared with a replay, so both are given the same.
   */
  public static getSystemInstructions(data: {
    persona: string;
    additionalInstructions?: string | undefined;
    hasAiContext: boolean;
  }): string {
    /*
     * Notes may ask for another language (issue #6542): a run that read
     * them is also given each language's words for its persona's headings,
     * which the AI card lays the report out by. Without notes, the prompt
     * is the one it always was.
     */
    const reportLanguageInstructions: string = data.hasAiContext
      ? getReportLanguageInstructions(data.persona)
      : "";

    return `${data.persona}${
      data.additionalInstructions ? `\n\n${data.additionalInstructions}` : ""
    }${reportLanguageInstructions ? `\n\n${reportLanguageInstructions}` : ""}`;
  }

  // What an investigation asks the model, around its subject's context.
  public static getQuestion(data: {
    questionOverride?: string | undefined;
    contextText: string;
  }): string {
    return `${
      data.questionOverride ??
      "A new signal has just been declared and you have been woken to investigate it. Investigate now and produce your root cause analysis."
    }\n\n${data.contextText}`;
  }

  /*
   * Shared gate: AI enabled, the subject's auto-investigation opt-in on, an
   * LLM provider configured, AI credits to pay for it, and room left under
   * the project's own daily AI limits. Incidents and alerts each have their
   * own opt-in so they can be enabled independently. Runs before any
   * (subject-specific) context assembly.
   */
  @CaptureSpan()
  public static async isEnabledForProject(
    projectId: ObjectID,
    subjectType: AISubjectType,
  ): Promise<boolean> {
    return (await this.getDisabledReason(projectId, subjectType)) === null;
  }

  public static async getDisabledReason(
    projectId: ObjectID,
    subjectType: AISubjectType,
    /*
     * The LLM provider the rules that match the subject pick, when known:
     * the provider and AI credits checks ask about the provider the run
     * would use (Types/AI/LlmProviderChoice), not the project's alone.
     */
    options?: { llmProviderId?: ObjectID | undefined },
  ): Promise<InvestigationNotStartedCode | null> {
    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        enableAi: true,
        enableAutomaticIncidentInvestigation: true,
        enableAutomaticAlertInvestigation: true,
        // The project's own daily AI limits, checked last on this same row.
        aiDailyTokenLimit: true,
        aiDailySpendLimitInUSD: true,
        // When each last stopped AI: telling the owners costs no read then.
        aiDailyTokenLimitReachedAt: true,
        aiDailySpendLimitReachedAt: true,
      },
      props: { isRoot: true },
    });

    if (!project) {
      return "eligibility_check_failed";
    }

    if (project.enableAi === false) {
      return "ai_disabled";
    }

    const isOptedIn: boolean =
      subjectType === "Alert"
        ? project.enableAutomaticAlertInvestigation === true
        : project.enableAutomaticIncidentInvestigation === true;

    if (!isOptedIn) {
      return "automatic_investigation_disabled";
    }

    const providerOrBalance:
      | "provider_missing"
      | "insufficient_ai_balance"
      | null = await this.getProviderOrBalanceReason(
      projectId,
      options?.llmProviderId,
    );

    if (providerOrBalance) {
      return providerOrBalance;
    }

    /*
     * The project's own daily AI limits (Project Settings → AI → AI
     * Features → More settings): once one is reached, every model call is refused
     * until midnight UTC, so a run started now would only fail. Fails open
     * like the balance check - the model call still enforces the limits.
     */
    if (
      await AIService.getReachedProjectDailyLimit({
        projectId,
        project,
      })
    ) {
      logger.debug(
        `AI: skipping autonomous AI work for project ${projectId.toString()} — it has reached its own daily AI limit.`,
      );
      return "project_daily_limit_reached";
    }

    return null;
  }

  /*
   * getDisabledReason for one incident or alert. When what stops OneUptime AI
   * is the project's provider - none, or no AI credits for it - the provider
   * the investigation rules that match the subject pick may still run it:
   * it is asked for then, and only then, so the usual path reads nothing
   * more. Every other reason is the project's, whatever a rule picks.
   */
  public static async getDisabledReasonForSubject(data: {
    projectId: ObjectID;
    subjectType: AISubjectType;
    getRuleLlmProviderId: () => Promise<ObjectID | undefined>;
  }): Promise<InvestigationNotStartedCode | null> {
    const disabled: InvestigationNotStartedCode | null =
      await this.getDisabledReason(data.projectId, data.subjectType);

    if (
      disabled !== "provider_missing" &&
      disabled !== "insufficient_ai_balance"
    ) {
      return disabled;
    }

    let llmProviderId: ObjectID | undefined = undefined;

    try {
      llmProviderId = await data.getRuleLlmProviderId();
    } catch (error) {
      logger.error(
        `AI: could not read the LLM provider the AI rules pick for project ${data.projectId.toString()}: ${error}`,
      );
    }

    if (!llmProviderId) {
      return disabled;
    }

    return await this.getDisabledReason(data.projectId, data.subjectType, {
      llmProviderId,
    });
  }

  /*
   * How far an investigation of this lane may run: the project's limits per
   * run (no cap unless it set one), and the lane's time limit when the
   * project set one in its Incident / Alert AI settings - else the
   * project's, else the default. Fails open: a project that cannot be read
   * runs with the defaults rather than not at all (AIRunLimitsReader).
   */
  public static async getRunLimitsForProject(
    projectId: ObjectID,
    subjectType: AISubjectType,
  ): Promise<AIAgentRunLimits> {
    return await AIRunLimitsReader.read({
      projectId,
      lane: subjectType === "Alert" ? "Alert" : "Incident",
    });
  }

  /*
   * The half of the gate that is not a switch: a model to call, and AI
   * credits to pay for it. Shared with the other autonomous AI work that
   * has its own switch (the postmortem draft on resolve), so the two can
   * never disagree about whether AI can run at all.
   *
   * The balance check is the same predicate as the Kubernetes cluster's
   * ai_balance_insufficient gap (AIService.getAiBalanceBlocker): on
   * OneUptime's own billed provider, with no credits left and nothing to
   * refill them first (Auto Recharge off, or its last charge failed), every
   * model call would be refused as out of AI credits —
   * so a run started now would only fail, be retried, and fail again, and
   * nobody would see why. It fails OPEN: a balance that cannot be read
   * never blocks, because the model call itself still enforces the balance.
   */
  public static async getProviderOrBalanceReason(
    projectId: ObjectID,
    /*
     * The LLM provider a rule picks for the work, when one does: the
     * provider asked about is the one the work would use - the pick, or what
     * it falls back to (Server/Utils/AI/LlmProviderChoice).
     */
    pickedLlmProviderId?: ObjectID | undefined,
  ): Promise<"provider_missing" | "insufficient_ai_balance" | null> {
    const llmProvider: LlmProvider | null = pickedLlmProviderId
      ? (
          await LlmProviderChoice.decide({
            projectId,
            pickedProviderId: pickedLlmProviderId,
          })
        ).providerRow || null
      : await LlmProviderService.getLLMProviderForProject(projectId);

    if (!llmProvider) {
      logger.debug(
        `AI: skipping autonomous AI work for project ${projectId.toString()} — no LLM provider configured.`,
      );
      return "provider_missing";
    }

    let balanceBlocker: string | null = null;

    try {
      balanceBlocker = await AIService.getAiBalanceBlocker({
        projectId,
        // Already resolved above — spares the predicate a second lookup.
        llmProvider,
      });
    } catch (error) {
      logger.error(
        `AI: could not check the AI balance for project ${projectId.toString()}; not blocking on it: ${error}`,
      );
      balanceBlocker = null;
    }

    if (balanceBlocker) {
      logger.debug(
        `AI: skipping autonomous AI work for project ${projectId.toString()} — ${balanceBlocker}`,
      );
      return "insufficient_ai_balance";
    }

    return null;
  }

  /*
   * Execute an already-CLAIMED (Running) investigation run end-to-end.
   * Called by AIInvestigationQueue after a successful CAS claim —
   * cap/budget gating and run creation live in the queue now. Never throws;
   * failures are handed to the queue's retry policy (failOrRequeue).
   */
  @CaptureSpan()
  public static async executeRun(data: {
    aiRunId: ObjectID;
    projectId: ObjectID;
    attemptCount: number;
    request: InvestigationRequest;
  }): Promise<void> {
    const { aiRunId, projectId, request } = data;

    /*
     * Retried runs already have events from earlier attempts: this attempt
     * numbers its own in the next block (AI_RUN_ATTEMPT_SEQUENCE_STRIDE),
     * so the glass-box trail shows every attempt, each in one piece.
     */
    let sequence: number = 0;
    try {
      sequence = this.getAttemptSequenceBase(
        await AIRunEventService.getSequenceAfterLastEvent(aiRunId),
      );
    } catch (error) {
      logger.error(
        `AI: failed to read the last event of run ${aiRunId.toString()}; starting sequence at 0: ${error}`,
      );
    }

    await this.emitEvent({
      projectId,
      aiRunId,
      sequence: sequence++,
      eventType: AIRunEventType.RunStarted,
    });

    /*
     * The LLM provider the run uses: the one the rule that started it picks
     * (AIRun.llmProviderId), else what it falls back to - and when a rule
     * picked one, the run says which it used, or why another, first in its
     * activity (Server/Utils/AI/LlmProviderChoice). Every call of the run -
     * the agent loop, the confidence signal, the TL;DR - uses it. A run no
     * rule picked one for reads and says nothing more: each call resolves
     * the project's provider, as it always has.
     */
    const llmProviderChoice: RuleLlmProviderChoice =
      await LlmProviderChoice.decideForRun({ projectId, aiRunId });
    const llmProviderEvent: AIRunEventResultSummary | null =
      LlmProviderChoice.getEventSummary(llmProviderChoice);

    if (llmProviderEvent) {
      await this.emitEvent({
        projectId,
        aiRunId,
        sequence: sequence++,
        eventType: AIRunEventType.ProgressLog,
        resultSummary: llmProviderEvent,
      });
    }

    const llmProviderId: ObjectID | undefined = llmProviderChoice.llmProviderId;

    /*
     * What the project's team wrote for OneUptime AI (issue #5198): the
     * project's AI context, and the AI context of the rules that started
     * the run. Read once, placed first in the system prompt of every call
     * of the agent loop - inside the prefix the provider caches - and
     * recorded word for word in the run's activity, so people can see what
     * OneUptime AI was given. Nothing to read: nothing recorded, and the
     * prompt is the one it always was.
     */
    const aiContext: AiContextActivity | null = await AiContextReader.read({
      projectId,
      rules: request.aiContextRules,
    });

    if (aiContext) {
      await this.emitEvent({
        projectId,
        aiRunId,
        sequence: sequence++,
        eventType: AIRunEventType.ProgressLog,
        resultSummary: getAiContextEventSummary(aiContext),
      });
    }

    const persona: string = request.personaOverride ?? INVESTIGATION_PERSONA;

    /*
     * The model reads text: an image embedded in the subject's text - a
     * synthetic monitor's screenshot is hundreds of kilobytes of base64 -
     * would only be billed, on every call of the run (issue #4587). The
     * runner held each field to its length; whatever is still embedded in
     * the summary (a section quoting another record) is left out here. When
     * anything was, the run's activity says so first, in the reader's
     * language, so responders know what OneUptime AI did not read.
     */
    const seed: PromptTextResult = PromptText.omitEmbeddedData(
      request.contextSummary,
    );
    const promptOmissions: AIPromptOmissions = PromptText.noOmissions();

    if (request.promptOmissions) {
      PromptText.addOmissions(promptOmissions, request.promptOmissions);
    }

    PromptText.addOmissions(promptOmissions, seed.omissions);

    if (PromptText.hasOmissions(promptOmissions)) {
      await this.emitEvent({
        projectId,
        aiRunId,
        sequence: sequence++,
        eventType: AIRunEventType.ProgressLog,
        resultSummary: {
          message: PromptText.describeOmissions(promptOmissions) || undefined,
          severity: "Info",
          promptOmissions,
        },
      });
    }

    // What the starting context read, in the run's activity before anything else.
    for (const contextNote of request.contextNotes || []) {
      await this.emitEvent({
        projectId,
        aiRunId,
        sequence: sequence++,
        eventType: AIRunEventType.ProgressLog,
        resultSummary: contextNote,
      });
    }

    /*
     * Cluster tool calls this attempt started. The run's toolCallCount
     * includes them, and the posted report must not call them telemetry
     * queries.
     */
    let clusterToolCallCount: number = 0;

    /*
     * The same for the tools that reach an infrastructure resource through
     * its AI agent (run_infrastructure_command, list_infrastructure_access):
     * commands on a host, a container engine, a hypervisor, a storage
     * cluster or a database — never telemetry queries either.
     */
    let infrastructureToolCallCount: number = 0;

    /*
     * Whether this attempt still owns its run: the heartbeat moves only a
     * run that is Running at this attempt, so a heartbeat that moves
     * nothing means the stale sweep, a shutdown's hand-back or a cancel
     * moved the run on. The attempt then stops at its next model or tool
     * call (getStopReason) and writes nothing more, instead of drawing its
     * steps in among the next attempt's.
     */
    let isAttemptSuperseded: boolean = false;
    const attemptAbort: AbortController = new AbortController();

    const keepAlive: () => Promise<void> = async (): Promise<void> => {
      if (isAttemptSuperseded) {
        return;
      }

      const isOwned: boolean | null = await this.touchHeartbeat(
        aiRunId,
        data.attemptCount,
      );

      if (isOwned === false) {
        isAttemptSuperseded = true;
        attemptAbort.abort();
        logger.warn(
          `AI: attempt ${data.attemptCount} of run ${aiRunId.toString()} no longer owns the run; it stops at its next step.`,
        );
      }
    };

    /*
     * Live narration: persist each LLM/tool step as an AIRunEvent so the UI can
     * "watch it think" by polling the run's events. Best-effort, ordered.
     */
    const onStep: (step: ObservabilityAssistantStep) => Promise<void> = async (
      step: ObservabilityAssistantStep,
    ): Promise<void> => {
      if (
        step.type === "tool_started" &&
        CLUSTER_TOOL_NAMES.includes(step.toolName || "")
      ) {
        clusterToolCallCount++;
      }

      if (
        step.type === "tool_started" &&
        isInfrastructureToolName(step.toolName)
      ) {
        infrastructureToolCallCount++;
      }

      // An attempt that lost its run writes nothing more to it.
      if (isAttemptSuperseded) {
        return;
      }

      /*
       * A completed tool call also records the citation it minted (label +
       * deep-link target) and — via toolArguments below — the arguments it
       * ran with, so the panel's evidence list can describe and re-run each
       * [C#] from this event alone instead of re-parsing the report text.
       */
      const resultSummary: AIRunEventResultSummary | undefined =
        step.rowCount !== undefined ||
        step.durationMs !== undefined ||
        step.errorMessage !== undefined ||
        step.citationLabel !== undefined ||
        step.citationTarget !== undefined
          ? {
              rowCount: step.rowCount,
              durationInMs: step.durationMs,
              errorMessage: step.errorMessage,
              ...(step.citationLabel !== undefined
                ? { citationLabel: step.citationLabel }
                : {}),
              ...(step.citationTarget !== undefined
                ? { citationTarget: step.citationTarget }
                : {}),
            }
          : undefined;

      await this.emitEvent({
        projectId,
        aiRunId,
        sequence: sequence++,
        eventType: STEP_EVENT_TYPE[step.type],
        toolName: step.toolName,
        toolArguments: step.toolArguments,
        resultSummary,
        citationId: step.citationId,
      });

      /*
       * Keep the run visibly alive for the stale-run sweeper + live UI on
       * EVERY step — a slow self-hosted LLM call can approach the sweeper's
       * timeout, so the heartbeat must be as frequent as we can make it.
       */
      await keepAlive();
    };

    /*
     * Whether THIS attempt won the Running -> Completed transition. Once it
     * did, the run is terminally settled by this attempt no matter what
     * happens afterwards (a postAnalysis failure does not un-complete it),
     * so the settlement callback must still fire from the catch block.
     */
    let settledAsCompleted: boolean = false;

    /*
     * What this attempt is shown, tool call by tool call, for a run that
     * keeps it: one that asks (recordForReplay) and that the operator's
     * sample takes, by its id, so every attempt of the run decides alike
     * (#12381). In memory until the attempt completes the run: an attempt
     * that loses its run keeps nothing.
     */
    const recorder: InvestigationRecorder | null =
      request.recordForReplay === true &&
      InvestigationRecordingSample.isRunRecorded(aiRunId)
        ? new InvestigationRecorder()
        : null;

    // What the run learns as it works, and whether the model was handed any.
    const readNewContext: (() => Promise<string | null>) | undefined =
      request.getNewContext;
    let wasHandedNewContext: boolean = false;

    // Alive between steps too: one slow model call can outlast the sweep.
    const heartbeatTimer: ReturnType<typeof setInterval> = setInterval(() => {
      keepAlive().catch((error: unknown) => {
        logger.error(`AI: heartbeat failed: ${error}`);
      });
    }, AI_RUN_HEARTBEAT_INTERVAL_IN_MS);

    try {
      // The time the prompt names as now: a replay names the same.
      const promptTime: Date = OneUptimeDate.getCurrentDate();
      const runLimits: AIAgentRunLimits =
        request.runLimits ?? (await AIRunLimitsReader.read({ projectId }));
      const maxOutputTokens: number =
        request.maxOutputTokens ?? INVESTIGATION_MAX_OUTPUT_TOKENS;
      /*
       * The chat-facing AI-meta tools are hidden from the investigator:
       * "the latest investigation" for this subject IS this in-flight
       * run, so the model would poll its own unfinished status ("check
       * again in a minute") and spend its calls instead of investigating.
       */
      const excludeToolNames: Array<string> = [
        "get_ai_investigation",
        "start_investigation",
      ];

      const result: ObservabilityAssistantResult =
        await ObservabilityAssistant.answerQuestion({
          projectId,
          incidentId: request.incidentId,
          alertId: request.alertId,
          aiRunId,
          // The rule's pick, when the run uses it; else the project's provider.
          llmProviderId,
          /*
           * System run — read access to the project's telemetry, and to
           * this project only. The tenant is what holds a root read to one
           * project: the model layer adds it to every query of a model with
           * a project column, so a tool that does not name the project
           * itself still reads only this one. A run reads only what
           * everyone who may see its subject may read
           * (request.readAudience): the permission layer narrows every
           * tool's read by it.
           */
          props: request.readAudience
            ? ReadAudiencePermission.getReadProps(request.readAudience)
            : { isRoot: true, tenantId: projectId },
          feature: request.feature,
          // Read above, and recorded: null when there is none to read.
          aiContext,
          systemInstructions: this.getSystemInstructions({
            persona,
            additionalInstructions: request.additionalInstructions,
            hasAiContext: Boolean(aiContext),
          }),
          question: this.getQuestion({
            questionOverride: request.questionOverride,
            contextText: seed.text,
          }),
          currentTime: promptTime,
          signal: attemptAbort.signal,
          runLimits,
          maxOutputTokens,
          onStep,
          getStopReason: (): string | null => {
            return isAttemptSuperseded
              ? AI_RUN_ATTEMPT_SUPERSEDED_MESSAGE
              : null;
          },
          ...(readNewContext
            ? {
                getNewContext: async (): Promise<string | null> => {
                  const newContext: string | null = await readNewContext();

                  if (newContext && newContext.trim()) {
                    wasHandedNewContext = true;
                  }

                  return newContext;
                },
              }
            : {}),
          extraTools: request.extraTools,
          onToolResult: request.onToolResult,
          ...(recorder
            ? {
                onToolOutcome: (
                  outcome: ObservabilityAssistantToolOutcome,
                ): void => {
                  recorder.add(outcome);
                },
              }
            : {}),
          ...(request.codeRepositoryAllowance
            ? { codeRepositoryAllowance: request.codeRepositoryAllowance }
            : {}),
          excludeToolNames,
        });

      /*
       * Atomic Running -> Completed. If we did NOT win this transition,
       * another actor moved the run while we executed — most likely the
       * stale sweeper falsely requeued it (slow LLM call outlasting the
       * heartbeat window) and a second attempt is or will be running. In
       * that case DO NOT post the analysis: the winning attempt will, and
       * posting here would duplicate the RCA in the feed and workspace.
       */
      const completedCount: number = await AIRunService.attemptStatusTransition(
        {
          aiRunId,
          fromStatus: AIRunStatus.Running,
          expectedAttemptCount: data.attemptCount,
          set: {
            status: AIRunStatus.Completed,
            ...(request.persistCodeFixRecommendation === true
              ? {
                  codeFixRecommendation: AIRunCodeFixRecommendation.Pending,
                }
              : {}),
            completedAt: OneUptimeDate.getCurrentDate(),
            lastHeartbeatAt: OneUptimeDate.getCurrentDate(),
            llmCallCount: result.llmCallCount,
            toolCallCount: result.toolCallCount,
            totalTokens: result.totalTokens,
            /*
             * The model that wrote the answer, so AI Results can tell what
             * each model's investigations came to (#7762).
             */
            ...getRunModelColumns(result),
          },
        },
      );

      if (completedCount === 0) {
        logger.warn(
          `AI: run ${aiRunId.toString()} finished but was no longer Running (likely requeued as stale mid-flight); skipping postAnalysis to avoid a duplicate RCA.`,
        );
        return;
      }

      settledAsCompleted = true;

      /*
       * What the run saw, kept for a replay once this attempt has completed
       * it (recordForReplay). Best-effort: a recording that cannot be
       * written changes nothing else about the run. Not for a run handed
       * new context as it worked (getNewContext): a replay would not be.
       */
      if (recorder && !wasHandedNewContext) {
        await this.saveRecording({
          projectId,
          aiRunId,
          recorder,
          inputs: {
            contextText: seed.text,
            ...(request.additionalInstructions
              ? { additionalInstructions: request.additionalInstructions }
              : {}),
            ...(request.personaOverride !== undefined
              ? { personaOverride: request.personaOverride }
              : {}),
            ...(request.questionOverride !== undefined
              ? { questionOverride: request.questionOverride }
              : {}),
            aiContext,
            promptTime: OneUptimeDate.toString(promptTime),
            runLimits,
            maxOutputTokens,
            excludedToolNames: excludeToolNames,
            extraTools: (request.extraTools || []).map(
              (extraTool: ObservabilityAssistantExtraTool) => {
                return {
                  name: extraTool.definition.name,
                  description: extraTool.definition.description,
                  inputSchema: extraTool.definition.inputSchema,
                };
              },
            ),
            ...(result.providerName
              ? { providerName: result.providerName }
              : {}),
            ...(result.modelName ? { modelName: result.modelName } : {}),
            /*
             * Its tools read for its readers (request.readAudience): what
             * it recorded is theirs to read, so a replay shown to them may
             * use it (#9811).
             */
            ...(request.readAudience ? { readForItsReaders: true } : {}),
          },
        });
      }

      /*
       * A run a limit stopped says so in its activity - which limit, and
       * where to change it - whatever it went on to write (the report says
       * it too, under the analysis: buildBrandedMarkdown). The activity
       * draws a line as text, so it gets the note as text, as a warning.
       */
      if (result.stopNoteText) {
        await this.emitEvent({
          projectId,
          aiRunId,
          sequence: sequence++,
          eventType: AIRunEventType.ProgressLog,
          resultSummary: {
            message: result.stopNoteText,
            severity: LogSeverity.Warning,
          },
        });
      }

      /*
       * The impact's numbers the persona asks the answer to close with are
       * taken off before anything reads it: the TL;DR, the confidence
       * classification, the posted report and the chats never see the
       * block. The numbers are recorded below, for the card.
       */
      const taken: TakenInvestigationImpactNumbers =
        takeInvestigationImpactNumbers((result.contentInMarkdown || "").trim());
      const analysis: string = taken.markdown.trim();

      if (!analysis) {
        logger.debug(
          `AI: investigation (run ${aiRunId.toString()}) produced no analysis; nothing posted.`,
        );

        if (request.persistCodeFixRecommendation === true) {
          await this.finalizeCodeFixRecommendation({
            aiRunId,
            recommendation: AIRunCodeFixRecommendation.NotRecommended,
          });
        }

        /*
         * No analysis is still a settled run — the subject must not lose
         * its deferred remediation because the model had nothing to say.
         */
        await this.emitEvent({
          projectId,
          aiRunId,
          sequence: sequence++,
          eventType: AIRunEventType.RunCompleted,
        });

        await this.invokeOnSettled(request, aiRunId);
        return;
      }

      /*
       * G6: judge confidence via the structured signal — the deterministic
       * evidence floor over this run's own server-minted citations, then
       * (only when the floor passes) one constrained classification call.
       * Accounting: that call fires AFTER the agent loop finished, so it is
       * deliberately OUTSIDE the run's limits (they govern the loop, whose
       * counts were already persisted at the Completed transition). It is still metered in
       * LlmLog under an AUTONOMOUS_AI_FEATURES feature, so the G4 daily
       * autonomous budget covers it; a budget rejection degrades the signal
       * to "classification-failed" — never a run failure. Running it after
       * the WON Completed transition also means a falsely-requeued duplicate
       * attempt can never double-spend it.
       */
      /*
       * The display-only TL;DR (see InvestigationTldr) runs CONCURRENTLY with
       * the classification: both are post-loop calls over the same analysis,
       * so serializing them would add their latencies to the delay before the
       * RCA reaches the on-call engineer. Neither call throws — the TL;DR
       * degrades to null and the report is published regardless.
       */
      const [confidence, analysisTldr]: [ConfidenceSignal, string | null] =
        await Promise.all([
          AIConfidenceSignal.computeConfidenceSignal({
            projectId,
            aiRunId,
            llmProviderId,
            incidentId: request.incidentId,
            alertId: request.alertId,
            analysisMarkdown: analysis,
            evidence: AIConfidenceSignal.evidenceFromCitations(
              result.citations || [],
            ),
          }),
          request.persistAnalysisTldr === true
            ? InvestigationTldr.generateTldr({
                projectId,
                aiRunId,
                llmProviderId,
                incidentId: request.incidentId,
                alertId: request.alertId,
                /*
                 * Summarize the model's own analysis, not the branded form —
                 * the branding wrapper is boilerplate plus an evidence list,
                 * and a summary of it would waste the TL;DR on both.
                 */
                analysisMarkdown: analysis,
              }).catch((error: unknown): null => {
                /*
                 * generateTldr is total by construction, but it sits in a
                 * Promise.all inside the main try: a rejection would land in
                 * the catch below AFTER the Completed transition was won, so
                 * the run would be failed and the report never posted at all
                 * — a cosmetic line of text destroying the whole RCA. Belt
                 * and braces, because the blast radius is that asymmetric.
                 */
                logger.error(
                  `AI: TL;DR generation threw for run ${aiRunId.toString()}; publishing the report without one: ${error}`,
                );
                return null;
              })
            : Promise.resolve(null),
        ]);

      /*
       * An investigation that could not tell the cause for lack of logs
       * says so, and the card offers a way forward. Recorded BEFORE the
       * report is posted, like the TL;DR, so the card reads the stall beside
       * the report from its first look. Never throws: a check that fails
       * records nothing, and the report still posts.
       */
      if (request.logStallSubject) {
        const logStall: InvestigationLogStall | null =
          await InvestigationLogStallCheck.check({
            projectId,
            confidence,
            citations: result.citations || [],
            subjectStartedAt: request.logStallSubject.startedAt,
          });

        if (logStall) {
          await this.emitEvent({
            projectId,
            aiRunId,
            sequence: sequence++,
            eventType: AIRunEventType.InvestigationStalled,
            resultSummary: {
              message: describeInvestigationLogStall(
                logStall,
                request.logStallSubject.subjectType,
              ),
              logStall: investigationLogStallToJSON(logStall),
            },
          });
        }
      }

      /*
       * Persist the TL;DR BEFORE the report is posted, so the panel can never
       * render the report for a beat without its summary. Best-effort: a
       * write failure is logged and the report still posts.
       */
      if (analysisTldr) {
        await this.persistAnalysisTldr({ aiRunId, analysisTldr });
      }

      /*
       * Who and what it hurts, in numbers, recorded BEFORE the report is
       * posted, like the TL;DR, so the card reads them beside the report
       * from its first look. A run whose answer measured nothing, or wrote
       * no block that reads, records nothing: the card shows the summary
       * alone, as before.
       */
      if (request.recordImpactNumbers === true && taken.numbers) {
        await this.recordImpactNumbers({
          projectId,
          aiRunId,
          sequence: sequence++,
          numbers: taken.numbers,
        });
      }

      /*
       * Build the posted form exactly once. The same immutable string is
       * handed to the subject feed, persisted with the recommendation, and
       * supplied to the automatic fix trigger by the subject runner.
       */
      const investigationAnalysisMarkdown: string = this.buildBrandedMarkdown(
        result,
        analysis,
        clusterToolCallCount,
        infrastructureToolCallCount,
        request.reportLead,
        request.reportHeading,
      );

      await request.postAnalysis({
        analysisMarkdown: investigationAnalysisMarkdown,
        confidence,
        result,
        buildReportWithLead: (lead: MarkdownText): string => {
          return this.buildBrandedMarkdown(
            result,
            analysis,
            clusterToolCallCount,
            infrastructureToolCallCount,
            lead,
            request.reportHeading,
          );
        },
      });

      /*
       * Only expose the manual Fix PR action after the cited analysis has
       * actually been posted. The same structured, fail-closed decision also
       * gates the automatic FixFromIncident lane in the subject runner.
       */
      if (request.persistCodeFixRecommendation === true) {
        if (AIConfidenceSignal.isCodeFixRecommended(confidence)) {
          const recommendationPersisted: boolean =
            await this.finalizeCodeFixRecommendation({
              aiRunId,
              recommendation: AIRunCodeFixRecommendation.Recommended,
              investigationAnalysisMarkdown,
            });

          if (recommendationPersisted && request.onCodeFixRecommended) {
            try {
              await request.onCodeFixRecommended({
                analysisMarkdown: investigationAnalysisMarkdown,
              });
            } catch (error) {
              logger.error(
                `AI: post-recommendation follow-up failed for run ${aiRunId.toString()}: ${error}`,
              );
            }
          }
        } else {
          await this.finalizeCodeFixRecommendation({
            aiRunId,
            recommendation: AIRunCodeFixRecommendation.NotRecommended,
          });
        }
      }

      /*
       * RunCompleted is the durable publication-settlement signal, not just
       * the earlier status CAS. The dashboard keeps polling a Completed run
       * until either the matching report exists or this final event proves
       * that finalization ended without one. Recommendation settlement and
       * its post-persistence callback have finished before this event. If
       * confidence/postAnalysis throws, the catch path emits RunFailed.
       */
      await this.emitEvent({
        projectId,
        aiRunId,
        sequence: sequence++,
        eventType: AIRunEventType.RunCompleted,
      });

      logger.debug(
        `AI: investigation complete (run ${aiRunId.toString()}, confident=${confidence.confident} via ${confidence.source}, ${result.llmCallCount} LLM calls, ${result.toolCallCount} tools, ${result.totalTokens} tokens).`,
      );

      // The run is settled and the RCA posted — release deferred follow-ups.
      await this.invokeOnSettled(request, aiRunId);
    } catch (error) {
      const message: string =
        error instanceof Error ? error.message : String(error);

      /*
       * A failure after the Running -> Completed transition (classification
       * or posting the RCA) must not strand the panel in Pending forever or
       * offer a PR without a posted analysis. Fail closed.
       */
      if (settledAsCompleted && request.persistCodeFixRecommendation === true) {
        await this.finalizeCodeFixRecommendation({
          aiRunId,
          recommendation: AIRunCodeFixRecommendation.NotRecommended,
        });
      }

      /*
       * Hand the failure to the queue's retry policy: transient errors
       * requeue while attempts remain; permanent ones finalize as Error
       * since retrying cannot help. Classification is by message, NOT by
       * exception type: LLMService wraps transient provider failures (429s,
       * 5xx, timeouts) in BadDataException too, so type-based classification
       * would wrongly make the exact failures retries exist for permanent.
       * Only configuration/budget gating — which a retry cannot change
       * within the run's usefulness window — counts as permanent.
       */
      const failed: FailedAttemptResult =
        await AIInvestigationQueue.failOrRequeueWithDetails({
          aiRunId,
          attemptCount: data.attemptCount,
          errorMessage: message,
          isPermanent: isPermanentInvestigationFailure(message),
          error,
        });
      const outcome: "requeued" | "finalized" | "noop" = failed.outcome;

      /*
       * A requeued attempt ends here, and says so: the steps it had open
       * end with it, and the run's activity says why and when the next
       * attempt starts (issue #6437).
       */
      if (outcome === "requeued") {
        await this.emitEvent({
          projectId,
          aiRunId,
          sequence: sequence++,
          eventType: AIRunEventType.AttemptEnded,
          resultSummary: {
            attemptEnd: failed.attemptEnd,
            errorMessage: message.substring(0, 400),
          },
        });
      }

      /*
       * Settle-once discipline: fire the settlement callback when this
       * attempt terminally owns the run — either it already won the
       * Completed transition (the error came from confidence/postAnalysis
       * afterwards; failOrRequeue no-ops on a Completed run) or this
       * failOrRequeue finalized it as Error. A requeued attempt is NOT
       * settled (the retry owns it), and "noop" without a won Completed
       * means another actor moved the run and owns settlement.
       */
      const ownsTerminalOutcome: boolean =
        settledAsCompleted || outcome === "finalized";

      if (ownsTerminalOutcome) {
        /*
         * Emit terminal failure only after ownership is established. A stale
         * or requeued attempt can finish after the retry's RunStarted; letting
         * it append RunFailed would falsely look like the retry settled.
         */
        await this.emitEvent({
          projectId,
          aiRunId,
          sequence: sequence++,
          eventType: AIRunEventType.RunFailed,
          /*
           * Why, and how many times it was tried: what the dashboard says
           * in the reader's language. A run that failed after it completed
           * (settledAsCompleted) has no attempt end to tell.
           */
          ...(outcome === "finalized"
            ? {
                resultSummary: {
                  attemptEnd: failed.attemptEnd,
                  errorMessage: message.substring(0, 400),
                },
              }
            : {}),
        });

        await this.invokeOnSettled(request, aiRunId);
      }

      logger.error(
        `AI: investigation attempt ${data.attemptCount} failed (run ${aiRunId.toString()}): ${message}`,
      );
    } finally {
      clearInterval(heartbeatTimer);
    }
  }

  /*
   * Where an attempt starts numbering its events: the block after the one
   * the run's last event is in (AI_RUN_ATTEMPT_SEQUENCE_STRIDE), 0 for a
   * run with none - or right after the last event, for a run that would
   * outgrow the sequence column.
   */
  public static getAttemptSequenceBase(sequenceAfterLastEvent: number): number {
    if (sequenceAfterLastEvent <= 0) {
      return 0;
    }

    const lastSequence: number = sequenceAfterLastEvent - 1;
    const nextBlock: number =
      (Math.floor(lastSequence / AI_RUN_ATTEMPT_SEQUENCE_STRIDE) + 1) *
      AI_RUN_ATTEMPT_SEQUENCE_STRIDE;

    return nextBlock > MAX_ATTEMPT_SEQUENCE_BASE
      ? sequenceAfterLastEvent
      : nextBlock;
  }

  /*
   * Fire the caller's settlement callback, exactly at the points where this
   * attempt terminally settled the run. Best-effort by contract: the run is
   * already settled, so a hand-off failure is logged and swallowed.
   */
  private static async invokeOnSettled(
    request: InvestigationRequest,
    aiRunId: ObjectID,
  ): Promise<void> {
    if (!request.onSettled) {
      return;
    }

    try {
      await request.onSettled();
    } catch (error) {
      logger.error(
        `AI: post-settlement follow-up failed for run ${aiRunId.toString()}: ${error}`,
      );
    }
  }

  /*
   * Record the impact's numbers on the run as an InvestigationImpact event,
   * as the log stall is recorded. Display-only: a failed write is logged,
   * and the report still posts.
   */
  private static async recordImpactNumbers(data: {
    projectId: ObjectID;
    aiRunId: ObjectID;
    sequence: number;
    numbers: InvestigationImpactNumbers;
  }): Promise<void> {
    try {
      await this.emitEvent({
        projectId: data.projectId,
        aiRunId: data.aiRunId,
        sequence: data.sequence,
        eventType: AIRunEventType.InvestigationImpact,
        resultSummary: {
          message: describeInvestigationImpactNumbers(data.numbers),
          impactNumbers: investigationImpactNumbersToJSON(data.numbers),
        },
      });
    } catch (error) {
      logger.error(
        `AI: failed to record the impact's numbers for run ${data.aiRunId.toString()}: ${error}`,
      );
    }
  }

  /*
   * Store the display-only TL;DR on the run. Unlike the code-fix decision
   * this authorizes nothing, so it is not retried: a failed write (or a run
   * that is no longer Completed) simply leaves the panel showing the report
   * with no summary above it.
   */
  private static async persistAnalysisTldr(data: {
    aiRunId: ObjectID;
    analysisTldr: string;
  }): Promise<void> {
    try {
      const updatedCount: number =
        await AIRunService.setInvestigationAnalysisTldr(data);

      if (updatedCount === 0) {
        logger.warn(
          `AI: could not store the TL;DR for run ${data.aiRunId.toString()} — it was no longer Completed.`,
        );
      }
    } catch (error) {
      logger.error(
        `AI: failed to store the TL;DR for run ${data.aiRunId.toString()}: ${error}`,
      );
    }
  }

  /*
   * Resolve the recommendation exactly once. Pending is written by the
   * winning Completed CAS, so this conditional update cannot race a stale
   * attempt or overwrite a decision another actor already settled. A
   * Recommended decision carries the exact analysis snapshot it classified;
   * manual and automatic fix tasks never have to re-read mutable feed state.
   *
   * Best-effort like the event trail: transient database errors are retried,
   * but recommendation persistence never turns a completed investigation
   * into a failed run. A zero-row update is safe (the row was already settled
   * or removed) and is logged rather than retried.
   */
  private static async finalizeCodeFixRecommendation(
    data:
      | {
          aiRunId: ObjectID;
          recommendation: AIRunCodeFixRecommendation.Recommended;
          investigationAnalysisMarkdown: string;
        }
      | {
          aiRunId: ObjectID;
          recommendation: AIRunCodeFixRecommendation.NotRecommended;
        },
  ): Promise<boolean> {
    for (
      let attempt: number = 1;
      attempt <= CODE_FIX_RECOMMENDATION_PERSIST_ATTEMPTS;
      attempt++
    ) {
      try {
        const updatedCount: number =
          await AIRunService.finalizeInvestigationCodeFixRecommendation(
            data.recommendation === AIRunCodeFixRecommendation.Recommended
              ? {
                  aiRunId: data.aiRunId,
                  recommendation: data.recommendation,
                  taskContext: {
                    sourceInvestigationRunId: data.aiRunId.toString(),
                    sourceInvestigationAnalysisMarkdown:
                      data.investigationAnalysisMarkdown,
                  },
                }
              : {
                  aiRunId: data.aiRunId,
                  recommendation: data.recommendation,
                },
          );

        if (updatedCount === 0) {
          logger.warn(
            `AI: code-fix recommendation for run ${data.aiRunId.toString()} was no longer Pending; leaving the existing decision unchanged.`,
          );
          return false;
        }
        return true;
      } catch (error) {
        if (attempt === CODE_FIX_RECOMMENDATION_PERSIST_ATTEMPTS) {
          logger.error(
            `AI: failed to persist code-fix recommendation for run ${data.aiRunId.toString()} after ${attempt} attempts: ${error}`,
          );
          return false;
        }

        logger.warn(
          `AI: failed to persist code-fix recommendation for run ${data.aiRunId.toString()} (attempt ${attempt}/${CODE_FIX_RECOMMENDATION_PERSIST_ATTEMPTS}); retrying: ${error}`,
        );
      }
    }

    return false;
  }

  /*
   * Wrap the agent's analysis with AI branding + an evidence list. This is
   * the text posted to the subject's timeline, so each cluster call is
   * described as what it was — a kubectl command that succeeded or where
   * kubectl returned an error, a listing of clusters — never in rows, and
   * the footer counts telemetry queries and kubectl commands apart.
   *
   * The dashboard's report parser reads this text back (InvestigationReport
   * keeps a copy of the format): it recognises a "— N row(s)" entry, and
   * checks the block against the footer's "N queries run" (a block with
   * more row entries than queries, or under "0 queries run", is read as the
   * model's). So a run that made no cluster call posts exactly what it
   * always has, and a run that did writes its telemetry count only when it
   * is not zero.
   *
   * Commands on infrastructure resources (run_infrastructure_command) are
   * counted the same way, as their own "N infrastructure commands run"
   * part appended only when a run used those tools — so every footer of a
   * run that did not stays byte-for-byte what it was.
   *
   * The analysis is written from telemetry, which can carry text meant to
   * steer the model, and this is what the subject's feed, its internal note
   * and its Slack and Teams channels show. It stays the Markdown the model
   * wrote, but nothing in it acts on its own (FeedMarkdown.aiWritten):
   * no chat mention, no image or diagram, no link whose words hide where it
   * goes, no HTML tag. A citation's label and the model's name are text.
   */
  public static buildBrandedMarkdown(
    result: ObservabilityAssistantResult,
    analysisMarkdown: string,
    clusterToolCallCount: number = 0,
    infrastructureToolCallCount: number = 0,
    // The runner's own line under the heading (a follow-up check's why).
    reportLead?: MarkdownText | undefined,
    // The heading after "AI — "; a root cause analysis unless a runner says.
    reportHeading?: string | undefined,
  ): string {
    const heading: string =
      reportHeading && reportHeading.trim()
        ? reportHeading.trim()
        : AI_ROOT_CAUSE_REPORT_HEADING;

    let markdown: string =
      mdText`## 🧠 AI — ${heading}\n\n${FeedMarkdown.aiWritten(analysisMarkdown)}`.toString();

    /*
     * The runner's own lead goes between the heading and the analysis, so
     * the report parser reads it as the report's preamble.
     */
    if (reportLead && reportLead.toString().trim()) {
      markdown =
        mdText`## 🧠 AI — ${heading}\n\n${reportLead}\n\n${FeedMarkdown.aiWritten(analysisMarkdown)}`.toString();
    }

    /*
     * A run a limit stopped says so under its analysis, in OneUptime's own
     * words, with the link to the setting (AIRunLimitsReader.getStopNote):
     * Markdown OneUptime built, placed as it was written.
     */
    if (result.stopNoteInMarkdown) {
      markdown += mdText`\n\n${FeedMarkdown.asMarkdown(result.stopNoteInMarkdown)}`;
    }

    const citations: Array<AIChatCitation> = result.citations || [];

    if (citations.length > 0) {
      markdown += `\n\n**Evidence checked**`;
      for (const citation of citations.slice(0, 15)) {
        const clusterOutcome: string | null =
          AIInvestigationEngine.describeClusterCitationOutcome(citation);

        if (clusterOutcome !== null) {
          markdown += mdText`\n- **[${citation.id}]** ${FeedMarkdown.textWithCode(citation.label)} — ${clusterOutcome}`;
          continue;
        }

        markdown += mdText`\n- **[${citation.id}]** ${FeedMarkdown.textWithCode(citation.label)} — ${citation.rowCount} row(s)`;
      }
    }

    if (clusterToolCallCount <= 0 && infrastructureToolCallCount <= 0) {
      markdown += mdText`\n\n---\n*Investigated automatically by OneUptime AI — read-only, ${result.toolCallCount} quer${
        result.toolCallCount === 1 ? "y" : "ies"
      } run across your own telemetry${
        result.modelName ? ` using ${result.modelName}` : ""
      }. This is an AI-generated first pass; verify before acting.*`;

      return markdown;
    }

    const telemetryQueryCount: number = Math.max(
      0,
      result.toolCallCount -
        Math.max(0, clusterToolCallCount) -
        Math.max(0, infrastructureToolCallCount),
    );
    // Only commands that reached kubectl are cited, so only they are "run".
    const kubectlCommandCount: number = citations.filter(
      (citation: AIChatCitation): boolean => {
        return citation.toolName === RUN_KUBECTL_TOOL_NAME;
      },
    ).length;
    const counts: Array<string> = [];

    if (telemetryQueryCount > 0) {
      counts.push(
        `${telemetryQueryCount} quer${
          telemetryQueryCount === 1 ? "y" : "ies"
        } run across your own telemetry`,
      );
    }

    if (kubectlCommandCount > 0) {
      counts.push(
        `${kubectlCommandCount} kubectl ${
          kubectlCommandCount === 1 ? "command" : "commands"
        } run on your Kubernetes clusters`,
      );
    }

    // Only commands that reached a resource are cited, so only they are "run".
    const infrastructureCommandCount: number = citations.filter(
      (citation: AIChatCitation): boolean => {
        return citation.toolName === RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME;
      },
    ).length;

    if (infrastructureCommandCount > 0) {
      counts.push(
        `${infrastructureCommandCount} infrastructure ${
          infrastructureCommandCount === 1 ? "command" : "commands"
        } run on your infrastructure`,
      );
    }

    if (counts.length === 0 && infrastructureToolCallCount > 0) {
      counts.push(
        clusterToolCallCount > 0
          ? "no telemetry queries, kubectl commands or infrastructure commands run"
          : "no telemetry queries or infrastructure commands run",
      );
    }

    if (counts.length === 0) {
      counts.push("no telemetry queries or kubectl commands run");
    }

    // Three parts read "A, B and C"; one or two read exactly as they always have.
    if (counts.length > 2) {
      counts.splice(0, counts.length - 1, counts.slice(0, -1).join(", "));
    }

    markdown += mdText`\n\n---\n*Investigated automatically by OneUptime AI — read-only, ${FeedMarkdown.join(
      counts,
      " and ",
    )}${
      result.modelName ? ` using ${result.modelName}` : ""
    }. This is an AI-generated first pass; verify before acting.*`;

    return markdown;
  }

  /*
   * What one cited cluster call returned, in its own terms, or null for a
   * telemetry query (whose rowCount really is rows). A kubectl command's
   * rowCount is 1 when kubectl completed and 0 when it ran and returned an
   * error; a cluster listing's is the number of clusters it listed.
   */
  private static describeClusterCitationOutcome(
    citation: AIChatCitation,
  ): string | null {
    if (citation.toolName === RUN_KUBECTL_TOOL_NAME) {
      return citation.rowCount > 0 ? "succeeded" : "kubectl returned an error";
    }

    if (citation.toolName === LIST_CLUSTER_ACCESS_TOOL_NAME) {
      return `${citation.rowCount} cluster(s)`;
    }

    /*
     * A command on an infrastructure resource: 1 when it completed, 0 when
     * it ran and the program returned an error; a listing of resources is
     * the number it listed.
     */
    if (citation.toolName === RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME) {
      return citation.rowCount > 0 ? "succeeded" : "command returned an error";
    }

    if (citation.toolName === LIST_INFRASTRUCTURE_ACCESS_TOOL_NAME) {
      return `${citation.rowCount} resource(s)`;
    }

    return null;
  }

  /*
   * Refresh lastHeartbeatAt so a long-running investigation isn't swept as
   * stale. Whether the attempt still owns the run: true when the heartbeat
   * moved it (Running at this attempt), false when it moved nothing - the
   * run moved on - and null when the update failed, which says neither.
   */
  private static async touchHeartbeat(
    aiRunId: ObjectID,
    attemptCount: number,
  ): Promise<boolean | null> {
    try {
      const touched: number = await AIRunService.attemptStatusTransition({
        aiRunId,
        fromStatus: AIRunStatus.Running,
        expectedAttemptCount: attemptCount,
        set: {
          status: AIRunStatus.Running,
          lastHeartbeatAt: OneUptimeDate.getCurrentDate(),
        },
      });

      return typeof touched === "number" ? touched > 0 : null;
    } catch (error) {
      logger.error(`AI: heartbeat update failed: ${error}`);
      return null;
    }
  }

  private static async emitEvent(data: {
    projectId: ObjectID;
    aiRunId: ObjectID;
    sequence: number;
    eventType: AIRunEventType;
    toolName?: string | undefined;
    toolArguments?: JSONObject | undefined;
    resultSummary?: AIRunEventResultSummary | undefined;
    citationId?: string | undefined;
  }): Promise<void> {
    try {
      const event: AIRunEvent = new AIRunEvent();
      event.projectId = data.projectId;
      event.aiRunId = data.aiRunId;
      event.sequence = data.sequence;
      event.eventType = data.eventType;

      if (data.toolName) {
        event.toolName = data.toolName;
      }
      if (data.toolArguments) {
        event.toolArguments = data.toolArguments;
      }
      if (data.resultSummary) {
        event.resultSummary = data.resultSummary;
      }
      if (data.citationId) {
        event.citationId = data.citationId;
      }

      await AIRunEventService.create({
        data: event,
        props: { isRoot: true },
      });
    } catch (error) {
      // Events are best-effort telemetry — never fail the run because of them.
      logger.error(`AI: failed to emit AIRunEvent: ${error}`);
    }
  }

  // Best-effort: a recording that cannot be written never fails the run.
  private static async saveRecording(data: {
    projectId: ObjectID;
    aiRunId: ObjectID;
    recorder: InvestigationRecorder;
    inputs: InvestigationRecordingInputs;
  }): Promise<void> {
    try {
      await AIRunRecordingService.saveForRun({
        projectId: data.projectId,
        aiRunId: data.aiRunId,
        recording: data.recorder.getRecording(data.inputs),
      });
    } catch (error) {
      logger.error(
        `AI: failed to keep what run ${data.aiRunId.toString()} saw for a replay: ${error}`,
      );
    }
  }
}
