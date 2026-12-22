import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import AutoRemediationSuggestion from "Common/Models/DatabaseModels/AutoRemediationSuggestion";
import AutoRemediationDecision from "Common/Models/DatabaseModels/AutoRemediationDecision";
import AutoRemediationSuggestionStatus from "Common/Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationVerificationStatus from "Common/Types/AutoRemediation/AutoRemediationVerificationStatus";
import AutoRemediationSuggestionType from "Common/Types/AutoRemediation/AutoRemediationSuggestionType";
import {
  AutoRemediationDecisionEntry,
  AutoRemediationDecisionReason,
  AutoRemediationDecisionStage,
} from "Common/Types/AutoRemediation/AutoRemediationDecision";
import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import {
  AiRemediationCommandPlan,
  AiRemediationCommandPlanUtil,
  AiRemediationPlanExecutionStatus,
} from "Common/Types/AutoRemediation/AiRemediationCommandPlan";
import {
  ExternalMcpToolCall,
  ExternalMcpToolCallPlan,
  ExternalMcpToolCallPlanUtil,
  ExternalMcpToolCallStatus,
} from "Common/Types/AutoRemediation/ExternalMcpToolCallPlan";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGateOptions } from "Common/UI/Utils/PrivateRecordScope";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import {
  InvestigationCodeFixSuggestion,
  parseInvestigationCodeFixSuggestion,
} from "Common/Utils/Suggestions/InvestigationCodeFixSuggestion";
import SuggestionOffer from "Common/Utils/Suggestions/SuggestionOffer";
import { getVerifiedFixRunbookOffer } from "Common/Utils/Suggestions/VerifiedFixRunbookSuggestion";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import Link from "Common/UI/Components/Link/Link";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { useAiSwitchState } from "../../Utils/UseAiOffered";
import AiCardStep from "../AI/AiCardStep";
import InvestigationNotice, {
  noticeDoneIcon,
  noticeFailedIcon,
} from "../AI/InvestigationNotice";
import { InvestigationStatusIndicator } from "../AI/InvestigationStatusBadge";
import { AIInvestigationStage } from "../AI/AIInvestigationStatus";
import useAiLaneSwitchStates, {
  AiLaneSwitchRead,
} from "../AI/useAiLaneSwitchStates";
import RemediationCodeFix from "./RemediationCodeFix";
import RemediationTrackRecordLine from "./RemediationTrackRecordLine";
import {
  getRemediationFixActGate,
  getRemediationFixWhoMayAct,
} from "./RemediationFixActGate";
import {
  parseRemediationTrackRecord,
  RemediationTrackRecord,
} from "Common/Types/AutoRemediation/RemediationTrackRecord";
import RemediationFixFact, {
  RemediationFixFactVisual,
} from "./RemediationFixFact";
import {
  getRemediationFixApprovals,
  getRemediationFixFailedCount,
  getRemediationFixStepKey,
  getRemediationFixSteps,
  RemediationFixApprovals,
  RemediationFixStep,
  RemediationFixStepKind,
  sortRemediationFixesOldestFirst,
} from "./RemediationFixSteps";
import useTwoApprovalsRule from "./useTwoApprovalsRule";
import useRemediationRounds, {
  RemediationRounds,
} from "./useRemediationRounds";
import {
  getCurrentRemediationRound,
  isRemediationRoundUnfinished,
  RemediationRoundView,
} from "./RemediationRoundView";
import {
  RemediationRoundEvidence,
  RemediationRoundLead,
} from "./RemediationRoundDetails";
import {
  REMEDIATION_ROUND_TRY_AGAIN_PATH,
  RemediationRoundTryAgainRefusal,
} from "Common/Types/AutoRemediation/RemediationRound";
import {
  encodeRemediationApprovalStep,
  getRiskierRemediationCommands,
  isRiskierWhateverItChanges,
  RemediationApprovalStepKind,
} from "Common/Types/AutoRemediation/RemediationApprovals";
import { getRemediationPlanFingerprint } from "Common/Types/AutoRemediation/RemediationPlanFingerprint";
import UserUtil from "Common/UI/Utils/User";
import RemediationFixStepList, {
  getRemediationFixStepDetailsId,
  getRemediationFixStepTitleId,
} from "./RemediationFixStepList";
import AiRunTryAgainButton from "../AI/AiRunTryAgainButton";
import {
  hasRemovedSshCommand,
  RemediationCommandPlanList,
  RemediationCommandRollbackList,
  RemediationCommandRunList,
  REMOVED_SSH_PLAN_NOTE,
} from "./RemediationFixStepDetails";
import {
  REMEDIATION_FIX_DISMISS,
  REMEDIATION_FIX_FAILED_COUNT,
  REMEDIATION_FIX_HIDE_DETAILS,
  REMEDIATION_FIX_REVIEW_AND_APPROVE,
  REMEDIATION_STEP_NOT_TRIED,
  REMEDIATION_STEP_STATUS_LABEL,
  REMEDIATION_STEP_TITLE,
  REMEDIATION_STEP_WAITING,
  REMEDIATION_TRY_AGAIN_BUTTON,
  REMEDIATION_TRY_AGAIN_FAILED,
  REMEDIATION_TRY_AGAIN_HINT,
  REMEDIATION_ALREADY_APPROVED_FIRST_REFUSED,
  REMEDIATION_ROUND_TRY_AGAIN_REFUSAL_KEYS,
  REMEDIATION_TWO_APPROVALS_COPY,
} from "./RemediationStepCopy";
import {
  canOfferRemediationTryAgain,
  getRemediationFixFacts,
  getRemediationStepStatus,
  isRemediationWaitingForInvestigation,
  RemediationFixFacts,
  RemediationStepStatus,
  RemediationStepTone,
} from "./RemediationStepStatus";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import RemediationDecisionList from "./RemediationDecisionList";
import {
  getRemediationFixSource,
  getRemediationFixTitle,
} from "./RemediationFixHeader";
import {
  describeRemediationStepSummary,
  getRemediationStepSummary,
  RemediationStepSummary,
} from "./RemediationStepSummary";
import McpToolCallList from "./McpToolCallList";
import {
  getRemediationDecisionLines,
  pickRemediationDecision,
  RemediationDecision,
  RemediationDecisionLine,
  RemediationDecisionSignal,
  RemediationSwitchesNow,
} from "./RemediationDecisionLines";
import {
  CLOUD_DRY_RUN_COPY,
  getCloudDryRunButtonTitle,
} from "./CloudDryRunCopy";
import { isCloudDryRunInFlight } from "Common/Utils/AiRemediation/CloudChangeDryRunPlan";
import OneUptimeDate from "Common/Types/Date";
import {
  AiCardFold,
  getRemediationFoldState,
  isRemediationFoldedIntoAiCard,
  isSameRemediationFoldState,
  RemediationFoldState,
} from "../AI/AiOffSummaryData";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";

export interface ComponentProps {
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
  /*
   * Where the record's AI investigation stands (the step above): fixing is
   * decided once it is done, so while it runs, the step says it waits.
   */
  investigationStage: AIInvestigationStage;
  /*
   * The record is resolved now: OneUptime AI does not try to fix it again,
   * so Try again is not offered, and no line says it tries again.
   */
  isRecordResolved?: boolean | undefined;
  /*
   * The investigation recommends a fix in the code: the step reads what
   * came of it (InvestigationCodeFixSuggestion) and offers to open it.
   */
  codeFix?: RemediationStepCodeFix | undefined;
  /*
   * What the step read, for the AI card (RemediationFoldState,
   * AiOffSummaryData): still reading, fixing did something or has
   * something to say, or it did nothing because it was off - and why.
   * Called on every change, and afresh for every incident or alert.
   */
  onFoldStateChange?: ((state: RemediationFoldState) => void) | undefined;
  /*
   * How the AI card is drawn. While it is the one-line "AI investigation is
   * off" summary - or is still deciding whether it is - that line says
   * why nothing was fixed too, so the step draws nothing. It stays mounted
   * all the same: what it reads is what the card folds by.
   */
  aiCardFold?: AiCardFold | undefined;
}

export interface RemediationStepCodeFix {
  isRecommended: boolean;
  // The investigation whose report a pull request is opened from.
  investigationRunId: string | null;
}

// A round Try again started again: whose, and how many times so far.
interface RoundTriedAgain {
  suggestionId: string;
  count: number;
}

// A press on a fix that has its answer: whose fix, which press, how many so far.
interface ActionAnswered {
  suggestionId: string;
  action: RemediationSuggestionAction;
  count: number;
}

/*
 * The id of a fix's action button (Approve, Approve & Run, its dry run,
 * Dismiss fix, Save as Runbook): where the keyboard goes back to when a
 * press is answered and the button is still offered.
 */
export function getRemediationFixActionButtonId(
  idPrefix: string,
  action: RemediationSuggestionAction,
): string {
  return `${idPrefix}-${action}-button`;
}

/*
 * Where a fix stands, as the fact beside its title says it
 * (RemediationFixFact): a dot and its words, not a pill.
 */
const STATUS_VISUAL: Record<
  AutoRemediationSuggestionStatus,
  RemediationFixFactVisual
> = {
  [AutoRemediationSuggestionStatus.Planning]: {
    label: "AI is picking a runbook…",
    dot: "bg-blue-500",
  },
  [AutoRemediationSuggestionStatus.Suggested]: {
    label: "Waiting for approval",
    dot: "bg-amber-500",
  },
  [AutoRemediationSuggestionStatus.Approved]: {
    label: "Approved & started",
    dot: "bg-emerald-500",
  },
  [AutoRemediationSuggestionStatus.AutoExecuted]: {
    label: "Auto-executed",
    dot: "bg-emerald-500",
  },
  [AutoRemediationSuggestionStatus.Dismissed]: {
    label: "Dismissed",
    dot: "bg-gray-400",
  },
  [AutoRemediationSuggestionStatus.NoneApplicable]: {
    label: "No runbook applies",
    dot: "bg-gray-400",
  },
};

/*
 * A plan waiting for approval that can no longer be approved: it holds an
 * SSH command, composed before runbook credentials were removed. "Waiting
 * for approval" would wait for what nobody can give.
 */
const UNAPPROVABLE_PLAN_VISUAL: RemediationFixFactVisual = {
  label: translationKey("Can't be approved"),
  dot: "bg-gray-400",
};

/*
 * A fix whose round stopped before it found one (issue #6436): it did not
 * find that no fix is safe - it did not finish.
 */
const UNFINISHED_ROUND_VISUAL: RemediationFixFactVisual = {
  label: translationKey("Did not finish"),
  dot: "bg-rose-500",
};

function StatusFact({
  status,
  isCommandPlan,
  isUnapprovable,
  isWaitingForSecondApproval,
  isUnfinished,
}: {
  status: AutoRemediationSuggestionStatus;
  isCommandPlan?: boolean | undefined;
  isUnapprovable?: boolean | undefined;
  // A riskier fix whose first of two approvals is in (RemediationFixSteps).
  isWaitingForSecondApproval?: boolean | undefined;
  // Its round stopped before it found a fix (RemediationRoundView).
  isUnfinished?: boolean | undefined;
}): ReactElement {
  if (isUnfinished) {
    return (
      <RemediationFixFact
        visual={UNFINISHED_ROUND_VISUAL}
        label={UNFINISHED_ROUND_VISUAL.label}
        testId="remediation-fix-status"
      />
    );
  }

  const visual: RemediationFixFactVisual = isUnapprovable
    ? UNAPPROVABLE_PLAN_VISUAL
    : STATUS_VISUAL[status] ||
      STATUS_VISUAL[AutoRemediationSuggestionStatus.Planning]!;
  // A command plan is composed, not picked from runbooks.
  const label: string =
    isCommandPlan && status === AutoRemediationSuggestionStatus.Planning
      ? translationKey("AI is composing a fix…")
      : isCommandPlan &&
          status === AutoRemediationSuggestionStatus.NoneApplicable
        ? translationKey("No safe fix found")
        : isWaitingForSecondApproval &&
            status === AutoRemediationSuggestionStatus.Suggested
          ? REMEDIATION_TWO_APPROVALS_COPY.waitingForSecondApproval
          : visual.label;
  return (
    <RemediationFixFact
      visual={visual}
      label={label}
      testId="remediation-fix-status"
    />
  );
}

/*
 * The words and facts of a fix's commands live with its steps
 * (RemediationFixSteps, RemediationFixStepDetails); the suites and pages
 * that read them here still do.
 */
export {
  getCommandProgramChip,
  getCommandStepLabel,
  getCommandTargetLabel,
  getRemediationFixFailedCount,
  getRemediationFixSentence,
} from "./RemediationFixSteps";
export {
  CommandApprovalPillKind,
  getCommandApprovalPillKind,
  getResourceCommandTierLabel,
  hasRemovedSshCommand,
  REMOVED_SSH_PLAN_NOTE,
} from "./RemediationFixStepDetails";

// The red fact of a fix's failures: "1 failed".
const FIX_FAILED_VISUAL: RemediationFixFactVisual = {
  label: translationKey("Failed"),
  dot: "bg-rose-500",
  isAlarming: true,
};

/*
 * What pressing Approve & Run does, said right over it - inside the fix,
 * under the commands it runs (or the runbook it names), and only while it
 * is offered. It was the Remediation card's description, which also listed
 * every kind of fix there is ("kubectl on a cluster, commands on a Runner,
 * or a runbook ... for this signal"); inside the step each fix says what it
 * is, so only the part that matters before the press is left. Over the
 * fixes it read "exactly what is shown" while every fix was folded to its
 * sentence and nothing was shown.
 */
/*
 * A verified fix saved as a runbook (#6801): the runbook, linked to its
 * steps, where it is reviewed and turned on.
 */
export const VERIFIED_FIX_SAVED_AS_RUNBOOK: string = translationKey(
  "This fix worked and is saved as the runbook {{runbook}}. It stays off until someone reviews its steps and turns it on.",
);

export const REMEDIATION_APPROVAL_NOTE: string = translationKey(
  "Approving runs exactly what is shown, under your name.",
);

/*
 * Whether the reader can approve a fix: it waits for approval, and it is
 * not a plan that can no longer be approved (an SSH command from before
 * runbook credentials were removed). Its Approve & Run is offered beside
 * what it runs - its opened commands or changes, or a runbook's name - with
 * what approving does right over it (REMEDIATION_APPROVAL_NOTE).
 */
export function isRemediationFixApprovable(
  suggestion: Pick<
    AutoRemediationSuggestion,
    "status" | "suggestionType" | "commandPlan"
  >,
): boolean {
  if (suggestion.status !== AutoRemediationSuggestionStatus.Suggested) {
    return false;
  }

  const plan: AiRemediationCommandPlan | null =
    suggestion.suggestionType === AutoRemediationSuggestionType.CommandPlan
      ? AiRemediationCommandPlanUtil.parse(suggestion.commandPlan || null)
      : null;

  return !hasRemovedSshCommand(plan);
}

/*
 * Whether a fix through MCP servers is still being made: a change sent and
 * not answered yet, or an approved fix whose changes are not sent yet.
 */
export function isMcpFixInProgress(
  suggestion: Pick<
    AutoRemediationSuggestion,
    "suggestionType" | "status" | "mcpToolCallPlan"
  >,
): boolean {
  if (
    suggestion.suggestionType !== AutoRemediationSuggestionType.McpToolCalls
  ) {
    return false;
  }

  const plan: ExternalMcpToolCallPlan | null =
    ExternalMcpToolCallPlanUtil.parse(suggestion.mcpToolCallPlan || null);

  if (!plan) {
    return false;
  }

  if (ExternalMcpToolCallPlanUtil.isInFlight(plan)) {
    return true;
  }

  return (
    (suggestion.status === AutoRemediationSuggestionStatus.Approved ||
      suggestion.status === AutoRemediationSuggestionStatus.AutoExecuted) &&
    ExternalMcpToolCallPlanUtil.getProposedCalls(plan).length > 0
  );
}

const VERIFICATION_VISUAL: Record<
  AutoRemediationVerificationStatus,
  RemediationFixFactVisual
> = {
  [AutoRemediationVerificationStatus.Pending]: {
    label: "Verifying recovery\u2026",
    dot: "bg-blue-500",
  },
  [AutoRemediationVerificationStatus.Verified]: {
    label: "Verified fixed",
    dot: "bg-emerald-500",
  },
  [AutoRemediationVerificationStatus.Failed]: {
    label: "Verification failed",
    dot: "bg-rose-500",
    isAlarming: true,
  },
  [AutoRemediationVerificationStatus.Skipped]: {
    label: "Verification skipped",
    dot: "bg-gray-400",
  },
};

function VerificationFact({
  status,
}: {
  status: AutoRemediationVerificationStatus;
}): ReactElement {
  return (
    <RemediationFixFact
      visual={
        VERIFICATION_VISUAL[status] ||
        VERIFICATION_VISUAL[AutoRemediationVerificationStatus.Pending]!
      }
      testId="remediation-fix-verification"
    />
  );
}

const POLL_INTERVAL_MS: number = 15 * 1000;

// Who is reading the card, or "" when it cannot be told.
function readReaderUserId(): string {
  try {
    return UserUtil.getUserId()?.toString() || "";
  } catch {
    return "";
  }
}

/*
 * A riskier fix that waits for approval - a command plan holding a riskier
 * change, a fix through MCP servers, or one somebody approved first - for
 * which the project's two-approvals rule is worth reading.
 */
function isRiskierFixWaiting(suggestion: AutoRemediationSuggestion): boolean {
  if (suggestion.status !== AutoRemediationSuggestionStatus.Suggested) {
    return false;
  }

  if (isRiskierWhateverItChanges(suggestion.suggestionType)) {
    return true;
  }

  if (suggestion.suggestionType !== AutoRemediationSuggestionType.CommandPlan) {
    return false;
  }

  return (
    Boolean(suggestion.firstApprovedByUserId) ||
    getRiskierRemediationCommands(
      AiRemediationCommandPlanUtil.parse(suggestion.commandPlan || null),
    ).length > 0
  );
}

export type RemediationSuggestionAction =
  | "approve"
  | "dismiss"
  | "dry-run"
  // A verified fix written down as a runbook (VerifiedFixRunbookSave, #6801).
  | "save-as-runbook";

// The suggestion has left "waiting": someone approved it, or it ran unattended.
function isAlreadyStarted(
  status: AutoRemediationSuggestionStatus | undefined,
): boolean {
  return (
    status === AutoRemediationSuggestionStatus.Approved ||
    status === AutoRemediationSuggestionStatus.AutoExecuted
  );
}

/*
 * The refusal's headline: the action that failed, and what the reloaded
 * suggestion says really happened. The server refuses an approval BEFORE
 * it claims the plan when the plan cannot run — the cluster's remediation
 * was switched off, its Runner changed — so a refused approval of a plan
 * that is still waiting ran nothing. But it also refuses an approval that
 * lost to another one ("Only suggested remediations can be approved — this
 * one is Approved", "This suggestion was just actioned by someone else"):
 * then the plan WAS approved and is running, and "nothing ran" would tell
 * the reader the opposite of what happened to the cluster.
 */
export function getActionErrorTitle(
  action: RemediationSuggestionAction | null,
  statusAfterReload?: AutoRemediationSuggestionStatus | undefined,
): string {
  // English keys: the alert that shows the headline translates it.
  if (action === "approve") {
    if (statusAfterReload === AutoRemediationSuggestionStatus.Approved) {
      return translationKey(
        "Your approval was not recorded: this fix had already been approved, and it has started — see its commands below",
      );
    }
    if (statusAfterReload === AutoRemediationSuggestionStatus.AutoExecuted) {
      return translationKey(
        "Your approval was not recorded: this fix already ran without approval — see its commands below",
      );
    }
    return translationKey(
      "Could not save your action: the fix was not approved and nothing ran",
    );
  }
  if (action === "dry-run") {
    return CLOUD_DRY_RUN_COPY.dryRunActionError;
  }
  if (action === "save-as-runbook") {
    return translationKey("The fix was not saved as a runbook");
  }
  /*
   * "fix", as Dismiss fix and every other line of the step say it - never
   * "suggestion", the model's name for it.
   */
  if (action === "dismiss") {
    if (isAlreadyStarted(statusAfterReload)) {
      return translationKey(
        "Could not save your action: the fix was not dismissed — it had already started; see its commands below",
      );
    }
    return translationKey(
      "Could not save your action: the fix was not dismissed",
    );
  }
  return translationKey("Could not save your action");
}

/*
 * Whether a refused Approve is the person who gave a riskier fix its first
 * approval pressing again (two people must approve it, and RemediationApproval
 * refuses the same person's second press with ALREADY_APPROVED_FIRST_MESSAGE)
 * - from a tab opened before their approval, or after they approved in a
 * chat. Their approval stands and nothing went wrong, so the card says so
 * in one calm line instead of a refusal (#6148's follow-up, UI review: the
 * red headline and the server's sentence repeated the step above twice).
 * Told apart by the server's own words, so a refusal for any other reason -
 * the cluster's remediation turned off meanwhile - still reads as one.
 */
export function isAlreadyApprovedFirstRefusal(
  action: RemediationSuggestionAction | null,
  refusal: string,
): boolean {
  return (
    action === "approve" &&
    refusal.trim() === REMEDIATION_ALREADY_APPROVED_FIRST_REFUSED
  );
}

// How each step status's tone is marked: with the investigation's marks.
const STEP_TONE_INDICATOR: Record<
  RemediationStepTone,
  InvestigationStatusIndicator
> = {
  checking: "checking",
  waiting: "waiting",
  live: "live",
  attention: "attention",
  done: "done",
  failed: "failed",
  idle: "idle",
};

// How often the fix in the code is read again while it is being written.
const CODE_FIX_POLL_INTERVAL_MS: number = 15 * 1000;

/*
 * THE REMEDIATION STEP OF THE AI CARD (block 43): step 2, under the
 * investigation - what OneUptime AI is doing to fix the incident or alert,
 * or why it is not. It was a card of its own, far down the page under the
 * telemetry, and easy to miss entirely: "Up there, it should show the
 * remediation card."
 *
 * It says, in this order: what OneUptime AI decided for each way it fixes
 * (the decision's lines - with what to do and where, when something stood
 * in the way), the fixes it proposed or ran, oldest first, each as the steps
 * it went through (RemediationFixSteps, issue #5598: planned, approved, ran,
 * recovered or not, rolled back - each opening to why, the commands and
 * their output, with Approve & Run where a fix waits for approval), the fix
 * in the code the investigation recommends, and - when nothing was fixed
 * and the record is open - Try again, which decides again with the
 * project's settings of now.
 */
// What Try again's gate asks about: the record itself.
const PRIVATE_RECORD_INCIDENT: Incident = new Incident();
const PRIVATE_RECORD_ALERT: Alert = new Alert();
/*
 * What a fix's Approve, Dry run again and Dismiss start - a runbook
 * execution, as the server asks it (RemediationApproval) - which on a
 * private incident or alert only the teams that own it may (#8913).
 */
const PRIVATE_RECORD_FIX_RUN: RunbookExecution = new RunbookExecution();

const RemediationStep: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [suggestions, setSuggestions] = useState<
    Array<AutoRemediationSuggestion>
  >([]);
  /*
   * What the rule engine did with the signal, or why it did nothing - shown
   * even when there is no suggestion, so a signal nothing fixed says why.
   */
  const [decision, setDecision] = useState<RemediationDecision | null>(null);
  /*
   * The stage of the decision as last read. An evaluated decision does not
   * change - approving or dismissing a suggestion does not touch it - so it
   * is read again only while remediation still waits for the investigation,
   * or after Try again wrote a new one.
   */
  const decisionStageRef: React.MutableRefObject<AutoRemediationDecisionStage | null> =
    useRef<AutoRemediationDecisionStage | null>(null);
  const [isLoaded, setIsLoaded] = useState<boolean>(false);
  /*
   * The incident or alert what the step holds was read for: the card can
   * stay on the page while it moves to the next one, and what it tells the
   * AI card is only ever about the one on the page.
   */
  const [loadedSubjectId, setLoadedSubjectId] = useState<string>("");
  const [actionError, setActionError] = useState<string>("");
  const [failedAction, setFailedAction] =
    useState<RemediationSuggestionAction | null>(null);
  // Which suggestion the refused action was on, to read its reloaded status.
  const [failedSuggestionId, setFailedSuggestionId] = useState<string>("");
  const [busySuggestionId, setBusySuggestionId] = useState<string>("");
  const [busyAction, setBusyAction] =
    useState<RemediationSuggestionAction | null>(null);
  const [expandedIds, setExpandedIds] = useState<Set<string>>(
    new Set<string>(),
  );
  // Try again: in flight, and what the server said when it refused.
  const [isTryingAgain, setIsTryingAgain] = useState<boolean>(false);
  const [tryAgainError, setTryAgainError] = useState<string>("");
  /*
   * How many times Try again has had its answer, and where the keyboard's
   * place goes then: Try again itself while it is still offered, else the
   * step's title (useEffect below).
   */
  const [tryAgainAnswerCount, setTryAgainAnswerCount] = useState<number>(0);
  // The last press on a fix that has its answer, for where the keyboard goes.
  const [actionAnswered, setActionAnswered] = useState<ActionAnswered | null>(
    null,
  );
  const tryAgainButtonId: string = useId();
  // What each folded fix's Review and approve opens is named after this.
  const fixDetailsIdPrefix: string = useId();
  /*
   * On a private incident's or alert's page, what the reader holds on it
   * for a fix's buttons (PrivateRecordScope): approving, dry-running or
   * dismissing a fix for it is allowed only through a team of theirs that
   * owns it (#8913), and is locked here saying why otherwise.
   */
  const fixPrivateRecordOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(PRIVATE_RECORD_FIX_RUN);
  /*
   * Whether the reader may approve a fix that waits, as the server asks
   * (RemediationFixActGate): someone it certainly refuses reads that a
   * fix needs approval - never their approval - on the pill and on the
   * fix. Until the permission snapshot lands, theirs: the buttons stay.
   */
  const mayApproveFixes: boolean = !getRemediationFixWhoMayAct(
    getRemediationFixActGate("approveOrDismiss", fixPrivateRecordOptions),
  );
  /*
   * A riskier fix two people must approve (Project
   * .requireTwoApprovalsForRiskierFixes): who is reading - the one who
   * approved it first is told why approving again does nothing - and the
   * project's rule, read only while a riskier fix waits, so the first
   * approver's press says "Approve" rather than "Approve & Run".
   */
  const readerUserId: string = readReaderUserId();
  /*
   * Moved after every Approve, so the rule is read again with the fixes
   * (useTwoApprovalsRule): the server read it as it is now.
   */
  const [twoApprovalsRuleReadCount, setTwoApprovalsRuleReadCount] =
    useState<number>(0);
  const isTwoApprovalsRuleOn: boolean | undefined = useTwoApprovalsRule(
    suggestions.some((suggestion: AutoRemediationSuggestion): boolean => {
      return isRiskierFixWaiting(suggestion);
    }),
    twoApprovalsRuleReadCount,
  );
  /*
   * The fix whose Approve this reader just pressed turned out to be the
   * first of two approvals: its button is gone and nothing ran, so a screen
   * reader is told what happened (each fix's status line, below), as the
   * steps show it on screen.
   */
  const [firstApprovalPressedId, setFirstApprovalPressedId] =
    useState<string>("");
  const stepHeadingRef: React.RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);
  // The fix in the code the investigation recommends, once read.
  const [codeFixSuggestion, setCodeFixSuggestion] =
    useState<InvestigationCodeFixSuggestion | null>(null);
  const [codeFixSubjectKey, setCodeFixSubjectKey] = useState<string>("");
  /*
   * An approve/dismiss is in flight — from the click until the reload that
   * shows its outcome has landed. It is both the single-submit guard and
   * what keeps a background poll from clobbering the list meanwhile.
   */
  const isActionInFlightRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const isTryAgainInFlightRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const incidentIdString: string | undefined = props.incidentId?.toString();
  const alertIdString: string | undefined = props.alertId?.toString();
  const subjectIdString: string = incidentIdString || alertIdString || "";
  const signal: RemediationDecisionSignal = incidentIdString
    ? "incident"
    : "alert";
  /*
   * On a private incident's or alert's page, what the reader holds on it
   * (PrivateRecordScope): Try again changes the record, which the server
   * allows only through a team of theirs that owns it.
   */
  const privateRecordOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(
      incidentIdString ? PRIVATE_RECORD_INCIDENT : PRIVATE_RECORD_ALERT,
    );
  const currentSubjectIdRef: React.MutableRefObject<string> =
    useRef<string>(subjectIdString);
  currentSubjectIdRef.current = subjectIdString;

  /*
   * Enable AI as the selected project holds it now - followed live when it
   * is switched - or unknown while the project is not loaded: never "it is
   * on now" of a switch nobody read. With AI off, the fix in the code is
   * not asked about: nothing new can start, and the server says nothing.
   */
  const isAiOnNow: boolean | undefined = useAiSwitchState();
  const isCodeFixRecommended: boolean =
    Boolean(props.codeFix?.isRecommended) && isAiOnNow !== false;
  const codeFixKey: string = `${subjectIdString}:${
    props.codeFix?.investigationRunId || ""
  }`;

  /*
   * Each record starts from nothing: a refusal or a Try again of the record
   * before never shows on the next one.
   */
  useEffect(() => {
    setTryAgainError("");
    setIsTryingAgain(false);
    isTryAgainInFlightRef.current = false;
  }, [subjectIdString]);

  const load: (options?: {
    isActionReload?: boolean;
    isDecisionRead?: boolean;
  }) => Promise<void> = useCallback(
    async (options?: {
      isActionReload?: boolean;
      isDecisionRead?: boolean;
    }): Promise<void> => {
      /*
       * Don't clobber the list while an approve/dismiss is in flight —
       * except for that action's own reload, which is what ends it.
       */
      if (isActionInFlightRef.current && !options?.isActionReload) {
        return;
      }
      const requestedSubjectId: string =
        incidentIdString || alertIdString || "";
      try {
        const query: Record<string, ObjectID> = {};
        if (incidentIdString) {
          query["incidentId"] = new ObjectID(incidentIdString);
        } else if (alertIdString) {
          query["alertId"] = new ObjectID(alertIdString);
        } else {
          // Nothing to read for: nothing to show, and nothing to wait on.
          setLoadedSubjectId("");
          setIsLoaded(true);
          return;
        }

        /*
         * The decisions are read beside the suggestions, and a failed
         * read of them (an older server, say) only leaves them out.
         */
        const shouldReadDecision: boolean =
          options?.isDecisionRead === true ||
          (!options?.isActionReload &&
            decisionStageRef.current !==
              AutoRemediationDecisionStage.Evaluated);

        const [result, decisionRows]: [
          ListResult<AutoRemediationSuggestion>,
          ListResult<AutoRemediationDecision> | null,
        ] = await Promise.all([
          ModelAPI.getList<AutoRemediationSuggestion>({
            modelType: AutoRemediationSuggestion,
            query,
            limit: 10,
            skip: 0,
            select: {
              _id: true,
              status: true,
              ruleNameSnapshot: true,
              // No rule: the project's own pick, "From OneUptime AI".
              autoRemediationRuleId: true,
              runbookNameSnapshot: true,
              // How the proposed runbook went the last times it ran.
              runbookTrackRecord: true,
              rationaleMarkdown: true,
              runbookId: true,
              runbookExecutionId: true,
              // The runbook a verified fix was saved as, when it was (#6801).
              savedAsRunbookId: true,
              savedAsRunbook: {
                _id: true,
                name: true,
              },
              suggestionType: true,
              commandPlan: true,
              mcpToolCallPlan: true,
              verificationStatus: true,
              verificationNote: true,
              kubernetesClusterId: true,
              resourceType: true,
              resourceId: true,
              createdAt: true,
              /*
               * When each of its steps happened, and who approved or
               * dismissed it (RemediationFixSteps).
               */
              approvedAt: true,
              approvedByUserId: true,
              approvedByUser: {
                _id: true,
                name: true,
                email: true,
              },
              // The card, Slack or Microsoft Teams: said beside who approved it.
              approvedFrom: true,
              /*
               * The first of two approvals, where a riskier fix needs two:
               * who gave it, when and where.
               */
              firstApprovedAt: true,
              firstApprovedByUserId: true,
              firstApprovedByUser: {
                _id: true,
                name: true,
                email: true,
              },
              firstApprovedFrom: true,
              dismissedAt: true,
              dismissedByUser: {
                _id: true,
                name: true,
                email: true,
              },
              verificationCompletedAt: true,
              verificationWindowMinutes: true,
              /*
               * The run that worked it out: the step reads its round
               * (useRemediationRounds) - how it went, what it checked,
               * why it found no fix.
               */
              aiRunId: true,
            },
            sort: {
              createdAt: SortOrder.Descending,
            },
          }),
          shouldReadDecision
            ? ModelAPI.getList<AutoRemediationDecision>({
                modelType: AutoRemediationDecision,
                query,
                limit: 5,
                skip: 0,
                select: {
                  _id: true,
                  stage: true,
                  entries: true,
                  createdAt: true,
                },
                sort: {
                  createdAt: SortOrder.Descending,
                },
              }).catch((): null => {
                return null;
              })
            : Promise.resolve(null),
        ]);

        // An answer for the incident or alert the page has moved on from.
        if (currentSubjectIdRef.current !== requestedSubjectId) {
          return;
        }

        setSuggestions(result.data);
        if (decisionRows) {
          const picked: RemediationDecision | null = pickRemediationDecision(
            decisionRows.data,
          );
          decisionStageRef.current = picked?.stage || null;
          setDecision(picked);
        }
        setLoadedSubjectId(requestedSubjectId);
        setIsLoaded(true);
      } catch {
        // Best-effort step — a failed refresh keeps the previous state.
        if (currentSubjectIdRef.current === requestedSubjectId) {
          setLoadedSubjectId(requestedSubjectId);
          setIsLoaded(true);
        }
      }
    },
    [incidentIdString, alertIdString],
  );

  useEffect(() => {
    load().catch(() => {
      // handled inside load
    });
  }, [load]);

  /*
   * How each fix's round went (issue #6436): read beside the fixes, again
   * when one moves on, and while one is at work.
   */
  const remediationRounds: RemediationRounds = useRemediationRounds({
    suggestions,
    subjectKey: subjectIdString,
  });
  // The fix whose round a Try again last started again (see below).
  const [roundTriedAgain, setRoundTriedAgain] =
    useState<RoundTriedAgain | null>(null);

  /*
   * Try again on a fix whose round stopped before it found one (issue
   * #6487): the round starts again with a new run (POST
   * /auto-remediation/round-try-again). The fix is read again either way -
   * a refusal may say it moved on - and a refusal is said in the reader's
   * language, under the button.
   */
  const tryAgainRound: (
    suggestion: AutoRemediationSuggestion,
  ) => Promise<void> = async (
    suggestion: AutoRemediationSuggestion,
  ): Promise<void> => {
    let refusal: string = "";

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(
            APP_API_URL.toString() + REMEDIATION_ROUND_TRY_AGAIN_PATH,
          ),
          data: { suggestionId: suggestion.id?.toString() || "" },
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }
    } catch (err) {
      refusal =
        API.getFriendlyMessage(err) ||
        REMEDIATION_ROUND_TRY_AGAIN_REFUSAL_KEYS[
          RemediationRoundTryAgainRefusal.NotStarted
        ];
    }

    await load();

    if (refusal) {
      await remediationRounds.reloadRound(suggestion);
      throw new Error(translator.translateText(refusal) as string);
    }

    setRoundTriedAgain((previous: RoundTriedAgain | null): RoundTriedAgain => {
      return {
        suggestionId: suggestion.id?.toString() || "",
        count: (previous?.count || 0) + 1,
      };
    });
  };

  /*
   * Once a round started again, the keyboard stays on its fix. The Try
   * again that was pressed goes with the step that offered it - the step
   * is "Working out a fix…" now - and the focus fell to the top of the
   * page. It goes to that step's title, so the new line is read from
   * there. A reader who has moved on meanwhile keeps their place.
   */
  useEffect(() => {
    if (!roundTriedAgain) {
      return;
    }

    const active: Element | null = document.activeElement;

    if (active && active !== document.body) {
      return;
    }

    document
      .getElementById(
        getRemediationFixStepTitleId(
          `${fixDetailsIdPrefix}-${roundTriedAgain.suggestionId}`,
          "plan",
        ),
      )
      ?.focus();
  }, [roundTriedAgain, fixDetailsIdPrefix]);

  /*
   * While the investigation runs, remediation waits for it. The moment it
   * is done, the decision that follows is read: the step moves on from
   * "Waiting" without a reload.
   */
  const previousStageRef: React.MutableRefObject<AIInvestigationStage> =
    useRef<AIInvestigationStage>(props.investigationStage);
  useEffect(() => {
    const previous: AIInvestigationStage = previousStageRef.current;
    previousStageRef.current = props.investigationStage;

    if (previous === "underway" && props.investigationStage !== "underway") {
      load({ isDecisionRead: true }).catch(() => {
        // handled inside load
      });
    }
  }, [props.investigationStage, load]);

  /*
   * The fix in the code the investigation recommends: read when it does,
   * and again while it is being written. A failed read says nothing.
   */
  const loadCodeFix: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const requestedKey: string = codeFixKey;

      if (!isCodeFixRecommended || !subjectIdString) {
        setCodeFixSuggestion(null);
        setCodeFixSubjectKey(requestedKey);
        return;
      }

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(
              APP_API_URL.toString() + "/ai-investigation/code-fix-suggestion",
            ),
            data: { subjectType: signal, subjectId: subjectIdString },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        if (`${currentSubjectIdRef.current}` !== subjectIdString) {
          return;
        }

        setCodeFixSuggestion(
          parseInvestigationCodeFixSuggestion(response.data),
        );
        setCodeFixSubjectKey(requestedKey);
      } catch {
        if (`${currentSubjectIdRef.current}` === subjectIdString) {
          setCodeFixSuggestion(null);
          setCodeFixSubjectKey(requestedKey);
        }
      }
    }, [codeFixKey, isCodeFixRecommended, signal, subjectIdString]);

  useEffect(() => {
    loadCodeFix().catch(() => {
      // handled inside loadCodeFix
    });
  }, [loadCodeFix]);

  const codeFix: InvestigationCodeFixSuggestion | null =
    codeFixSubjectKey === codeFixKey ? codeFixSuggestion : null;
  const isCodeFixInProgress: boolean =
    codeFix?.offer === SuggestionOffer.InProgress;

  /*
   * While its pull request is being written, the fix in the code is read
   * again every 15 seconds - paused while the tab is hidden, and read once
   * on coming back (#12692). A read still on its way is left to land.
   */
  useVisibilityAwareInterval(
    (): Promise<void> => {
      return loadCodeFix().catch(() => {
        // handled inside loadCodeFix
      });
    },
    isCodeFixInProgress ? CODE_FIX_POLL_INTERVAL_MS : null,
  );

  // Poll while an AI plan is still in flight so the pick lands live.
  const hasPlanning: boolean =
    decision?.stage === AutoRemediationDecisionStage.WaitingForInvestigation ||
    suggestions.some((s: AutoRemediationSuggestion): boolean => {
      if (
        s.status === AutoRemediationSuggestionStatus.Planning ||
        s.verificationStatus === AutoRemediationVerificationStatus.Pending
      ) {
        return true;
      }
      // A cloud change's dry run is on its way: its answer lands on the plan.
      if (
        s.status === AutoRemediationSuggestionStatus.Suggested &&
        s.suggestionType === AutoRemediationSuggestionType.CommandPlan &&
        isCloudDryRunInFlight(
          AiRemediationCommandPlanUtil.parse(s.commandPlan || null),
          OneUptimeDate.getCurrentDate(),
        )
      ) {
        return true;
      }
      /*
       * An approved fix through MCP servers is made detached: keep polling
       * while a change is still on its way or not yet sent.
       */
      if (isMcpFixInProgress(s)) {
        return true;
      }
      // An approved command plan settles asynchronously — keep polling until it does.
      if (
        s.suggestionType === AutoRemediationSuggestionType.CommandPlan &&
        (s.status === AutoRemediationSuggestionStatus.Approved ||
          s.status === AutoRemediationSuggestionStatus.AutoExecuted)
      ) {
        const plan: AiRemediationCommandPlan | null =
          AiRemediationCommandPlanUtil.parse(s.commandPlan || null);
        if (!plan) {
          return false;
        }
        // A missing executionStatus right after approval means the sweep has not started yet.
        const executionStatus: AiRemediationPlanExecutionStatus =
          plan.executionStatus || AiRemediationPlanExecutionStatus.NotStarted;
        return (
          executionStatus === AiRemediationPlanExecutionStatus.Running ||
          executionStatus === AiRemediationPlanExecutionStatus.NotStarted
        );
      }
      return false;
    });

  /*
   * While a plan or its outcome is still on its way, the fixes and the
   * decision are read again every 15 seconds - paused while the tab is
   * hidden, and read once on coming back (#12692). A read still on its way
   * is left to land, and while an approve or dismiss is in flight a read
   * leaves the list alone (load).
   */
  useVisibilityAwareInterval(
    (): Promise<void> => {
      return load().catch(() => {
        // handled inside load
      });
    },
    hasPlanning ? POLL_INTERVAL_MS : null,
  );

  const toggleExpanded: (key: string) => void = (key: string): void => {
    setExpandedIds((prev: Set<string>): Set<string> => {
      const next: Set<string> = new Set<string>(prev);
      if (next.has(key)) {
        next.delete(key);
      } else {
        next.add(key);
      }
      return next;
    });
  };

  const performAction: (
    suggestion: AutoRemediationSuggestion,
    action: RemediationSuggestionAction,
    options?: { isFirstOfTwoApprovals?: boolean | undefined },
  ) => Promise<void> = async (
    suggestion: AutoRemediationSuggestion,
    action: RemediationSuggestionAction,
    options?: { isFirstOfTwoApprovals?: boolean | undefined },
  ): Promise<void> => {
    const suggestionId: string | undefined = suggestion.id?.toString();
    if (!suggestionId) {
      return;
    }

    /*
     * An approval names what it approves (RemediationApproval): the
     * fingerprint of the fix this card shows - a fix that changed since is
     * not approved - and, where its press only records the first of two
     * approvals ("Approve"), that it does: if someone else approved first
     * meanwhile, or the rule was turned off, the press would run the fix,
     * and the server does nothing instead. Every other press runs the fix
     * or records a first approval, which the answer says.
     */
    const body: JSONObject = { suggestionId };

    if (action === "approve") {
      body["expectedPlanFingerprint"] = getRemediationPlanFingerprint({
        suggestionType: suggestion.suggestionType,
        commandPlan: suggestion.commandPlan || null,
        mcpToolCallPlan: suggestion.mcpToolCallPlan || null,
        runbookId: suggestion.runbookId || null,
      });

      if (options?.isFirstOfTwoApprovals) {
        body["expectedApprovalStep"] = encodeRemediationApprovalStep({
          kind: RemediationApprovalStepKind.First,
        });
      }
    }

    /*
     * One action at a time, decided on the ref rather than on state: a
     * double click lands both clicks before React re-renders the button
     * as disabled, and each click would otherwise post its own approve.
     */
    if (isActionInFlightRef.current) {
      return;
    }
    isActionInFlightRef.current = true;

    setActionError("");
    setFailedAction(null);
    setFailedSuggestionId("");
    setFirstApprovalPressedId("");
    setBusySuggestionId(suggestionId);
    setBusyAction(action);

    let refusal: string = "";

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            `/auto-remediation/${action}`,
          ),
          data: body,
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      if (action === "approve") {
        if (response.data?.["isWaitingForSecondApproval"] === true) {
          /*
           * The first of two approvals: recorded, and nothing runs until
           * someone else approves it too (RemediationApproval).
           */
          setFirstApprovalPressedId(suggestionId);
        } else {
          /*
           * Approved: the fix's run step opens as it appears, so the reader
           * who pressed Approve & Run watches its commands run and their
           * output come in, without a second press.
           */
          setExpandedIds((previous: Set<string>): Set<string> => {
            const next: Set<string> = new Set<string>(previous);
            next.add(getRemediationFixStepKey(suggestionId, "run"));
            return next;
          });
        }
      }
    } catch (err) {
      /*
       * The server re-checks a kubectl plan at approval time — the cluster's
       * remediation may have been switched off, or what runs its kubectl
       * changed, since the plan was composed — and refuses the click with
       * the reason and what to do. It also refuses a click that lost to
       * someone else's; the reload below says which.
       */
      refusal = API.getFriendlyMessage(err);
    }

    /*
     * Reload either way — a refusal usually means the plan's state moved
     * on — and only then release the guard. Until the reloaded row
     * replaces the one the click was made on, that row still shows
     * "Approve & Run", and a second click there would post again. The
     * refusal is shown together with the reloaded row, so its headline can
     * say what really happened.
     */
    try {
      await load({ isActionReload: true });
    } finally {
      if (refusal) {
        setActionError(refusal);
        setFailedAction(action);
        setFailedSuggestionId(suggestionId);
      }
      /*
       * The server read the project's two-approvals rule as it is now: the
       * card reads it again too, so a rule flipped on another screen since
       * this page opened shows the fix as the server counts its approvals.
       */
      if (action === "approve") {
        setTwoApprovalsRuleReadCount((count: number): number => {
          return count + 1;
        });
      }
      setBusySuggestionId("");
      setBusyAction(null);
      isActionInFlightRef.current = false;
      // Where the keyboard goes now that the press is answered (below).
      setActionAnswered((previous: ActionAnswered | null): ActionAnswered => {
        return {
          suggestionId,
          action,
          count: (previous?.count || 0) + 1,
        };
      });
    }
  };

  /*
   * Once a press of Approve, Approve & Run, Dismiss fix or a dry run has its
   * answer, the keyboard stays on its fix, as it does after Try again. The
   * pressed button goes away (an approved or dismissed fix offers none) or is
   * locked while it works, and the focus fell to the top of the page with
   * nothing said of what changed (#6422). It goes to the title of the step
   * the press made - the run of an approved fix, the first of two approvals,
   * the dismissal - or else to the fix's plan, so the new lines are read
   * from there. A button still offered keeps it, and a reader who has moved
   * on meanwhile keeps their place.
   */
  useEffect(() => {
    if (!actionAnswered) {
      return;
    }

    const active: Element | null = document.activeElement;

    if (active && active !== document.body) {
      return;
    }

    // The pressed button, while it is still offered (a refused press, a dry run).
    const pressed: HTMLElement | null = document.getElementById(
      getRemediationFixActionButtonId(
        `${fixDetailsIdPrefix}-${actionAnswered.suggestionId}`,
        actionAnswered.action,
      ),
    );

    if (pressed && !(pressed as HTMLButtonElement).disabled) {
      pressed.focus();
      return;
    }

    const stepKinds: Array<RemediationFixStepKind> =
      actionAnswered.action === "approve"
        ? ["run", "firstApproval", "approval", "plan"]
        : actionAnswered.action === "dismiss"
          ? ["approval", "plan"]
          : ["plan"];

    for (const kind of stepKinds) {
      const title: HTMLElement | null = document.getElementById(
        getRemediationFixStepTitleId(
          `${fixDetailsIdPrefix}-${actionAnswered.suggestionId}`,
          kind,
        ),
      );

      if (title) {
        title.focus();
        return;
      }
    }

    stepHeadingRef.current?.focus();
  }, [actionAnswered, fixDetailsIdPrefix]);

  /*
   * Try again: OneUptime AI decides again, now, with the project's settings
   * of now (POST /auto-remediation/try-again). The new decision - and any
   * fix it started - is read at once; a refusal says why, in the reader's
   * language.
   */
  const tryAgain: () => Promise<void> = async (): Promise<void> => {
    if (isTryAgainInFlightRef.current || !subjectIdString) {
      return;
    }

    const requestedSubjectId: string = subjectIdString;
    isTryAgainInFlightRef.current = true;
    setIsTryingAgain(true);
    setTryAgainError("");

    let refusal: string = "";

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(
            APP_API_URL.toString() + "/auto-remediation/try-again",
          ),
          data: incidentIdString
            ? { incidentId: incidentIdString }
            : { alertId: alertIdString || "" },
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }
    } catch (err) {
      refusal = API.getFriendlyMessage(err) || REMEDIATION_TRY_AGAIN_FAILED;
    }

    try {
      await load({ isDecisionRead: true });
      await loadCodeFix();
    } finally {
      if (currentSubjectIdRef.current === requestedSubjectId) {
        setTryAgainError(refusal);
        setIsTryingAgain(false);
        setTryAgainAnswerCount((count: number): number => {
          return count + 1;
        });
      }
      isTryAgainInFlightRef.current = false;
    }
  };

  /*
   * Once Try again has its answer, the keyboard stays on the step. The
   * button is locked while it works, which takes the focus off it, and a
   * new decision that started a fix takes the button away altogether: the
   * focus fell to the top of the page, and a screen reader said nothing of
   * what changed. It goes back to Try again while it is offered, else to
   * the step's title, so the new lines are read from there. A reader who
   * has moved on meanwhile keeps their place.
   */
  useEffect(() => {
    if (tryAgainAnswerCount === 0) {
      return;
    }

    const active: Element | null = document.activeElement;

    if (active && active !== document.body) {
      return;
    }

    const button: HTMLElement | null =
      document.getElementById(tryAgainButtonId);

    if (button) {
      button.focus();
      return;
    }

    stepHeadingRef.current?.focus();
  }, [tryAgainAnswerCount, tryAgainButtonId]);

  /*
   * The project's switches as they are now: a decision that found fixing,
   * or AI, off says so in the past tense once it is on again - with Try
   * again as the next step. The fixing switch is read only for such a
   * decision; Enable AI comes with the selected project.
   */
  const isRemediationOffEntry: boolean = Boolean(
    decision?.entries.some((entry: AutoRemediationDecisionEntry): boolean => {
      return entry.reason === AutoRemediationDecisionReason.RemediationOff;
    }),
  );
  const laneSwitches: AiLaneSwitchRead = useAiLaneSwitchStates({
    subjectType: signal,
    isEnabled: isRemediationOffEntry,
  });
  const switchesNow: RemediationSwitchesNow = {
    isAiOn: isAiOnNow,
    isFixingOn: laneSwitches.states.fix,
  };

  /*
   * A resolved record's lines say what happened: OneUptime AI decides about
   * it again only while it is open, so none of them says it tries again.
   */
  const decisionLines: Array<RemediationDecisionLine> = decision
    ? getRemediationDecisionLines({
        decision,
        signal,
        translator,
        switchesNow,
        isRecordResolved: Boolean(props.isRecordResolved),
        // A line a fix below tells is marked, and not drawn (issue #6860).
        fixes: suggestions,
      })
    : [];

  /*
   * What the page's AI card needs to know to fold into one line: whether
   * fixing did anything with this incident or alert, or why not. Still
   * reading until what the step holds was read for this one. Told once per
   * change, and afresh for each incident or alert.
   */
  const foldState: RemediationFoldState = getRemediationFoldState({
    isLoaded: isLoaded && loadedSubjectId === subjectIdString,
    suggestionCount: suggestions.length,
    decision,
  });
  const onFoldStateChangeRef: React.MutableRefObject<
    ((state: RemediationFoldState) => void) | undefined
  > = useRef<((state: RemediationFoldState) => void) | undefined>(
    props.onFoldStateChange,
  );
  onFoldStateChangeRef.current = props.onFoldStateChange;
  const reportedFoldStateRef: React.MutableRefObject<{
    subjectId: string;
    state: RemediationFoldState;
  } | null> = useRef<{
    subjectId: string;
    state: RemediationFoldState;
  } | null>(null);

  useEffect(() => {
    const reported: {
      subjectId: string;
      state: RemediationFoldState;
    } | null = reportedFoldStateRef.current;

    if (
      reported &&
      reported.subjectId === subjectIdString &&
      isSameRemediationFoldState(reported.state, foldState)
    ) {
      return;
    }

    reportedFoldStateRef.current = {
      subjectId: subjectIdString,
      state: foldState,
    };
    onFoldStateChangeRef.current?.(foldState);
  });

  /*
   * Why an approve, a dry run or a dismiss was refused, headed by what
   * really happened to the fix (getActionErrorTitle): under the buttons of
   * the fix that was pressed, where the reader is looking - a long fix on a
   * phone put the step's own top out of sight - or over the step when that
   * fix is gone from it.
   */
  const renderActionError: (
    statusAfterReload: AutoRemediationSuggestionStatus | undefined,
    isFirstApprovedByReader?: boolean | undefined,
  ) => ReactElement = (
    statusAfterReload: AutoRemediationSuggestionStatus | undefined,
    isFirstApprovedByReader?: boolean | undefined,
  ): ReactElement => {
    /*
     * The first approver pressing again: their approval stands, so one calm
     * line says so (isAlreadyApprovedFirstRefusal). The steps above say the
     * rest - "You approved it first. It runs once someone else approves it
     * too." - so the server's sentence is added only where they cannot
     * (the fix is gone from the step, or not read as the reader's yet).
     */
    if (isAlreadyApprovedFirstRefusal(failedAction, actionError)) {
      return (
        <InvestigationNotice
          role="status"
          testId="remediation-already-approved"
          indicator={noticeDoneIcon}
          title={REMEDIATION_TWO_APPROVALS_COPY.alreadyApprovedTitle}
          onDismiss={() => {
            setActionError("");
          }}
        >
          {isFirstApprovedByReader
            ? undefined
            : translator.translateText(actionError)}
        </InvestigationNotice>
      );
    }

    return (
      <InvestigationNotice
        role="alert"
        testId="remediation-action-error"
        indicator={noticeFailedIcon}
        title={getActionErrorTitle(failedAction, statusAfterReload)}
        onDismiss={() => {
          setActionError("");
        }}
      >
        {translator.translateText(actionError)}
      </InvestigationNotice>
    );
  };

  /*
   * One fix: its name, where it came from and where it stands, then the
   * steps it went through, in the order they happened (RemediationFixSteps,
   * issue #5598) - planned, approved, ran, recovered or not, rolled back -
   * each one line, each opening to its reasoning, its commands and their
   * output. What the reader can do with the fix is under the step it
   * belongs to: Review and approve and Approve & Run under its approval,
   * View Execution under its run.
   */
  const renderSuggestion: (
    suggestion: AutoRemediationSuggestion,
  ) => ReactElement = (suggestion: AutoRemediationSuggestion): ReactElement => {
    const suggestionId: string = suggestion.id?.toString() || "";
    const status: AutoRemediationSuggestionStatus =
      (suggestion.status as AutoRemediationSuggestionStatus) ||
      AutoRemediationSuggestionStatus.Planning;
    const isBusy: boolean = busySuggestionId === suggestionId;
    const isCommandPlan: boolean =
      suggestion.suggestionType === AutoRemediationSuggestionType.CommandPlan;
    const isMcpFix: boolean =
      suggestion.suggestionType === AutoRemediationSuggestionType.McpToolCalls;
    const plan: AiRemediationCommandPlan | null = isCommandPlan
      ? AiRemediationCommandPlanUtil.parse(suggestion.commandPlan || null)
      : null;
    const mcpPlan: ExternalMcpToolCallPlan | null = isMcpFix
      ? ExternalMcpToolCallPlanUtil.parse(suggestion.mcpToolCallPlan || null)
      : null;
    /*
     * A plan waiting for approval that holds an SSH command can no longer
     * be approved: the step says so in place of "Approve & Run", and leaves
     * Dismiss.
     */
    const isUnapprovablePlan: boolean =
      status === AutoRemediationSuggestionStatus.Suggested &&
      hasRemovedSshCommand(plan);
    // A fix that changes a cloud account can be dry-run first.
    const dryRunTitle: string | null = isUnapprovablePlan
      ? null
      : getCloudDryRunButtonTitle({ status, plan });
    /*
     * What the fix is and where it works - 'Fix on cluster "prod"',
     * 'Runbook "Restart checkout"' - and why OneUptime AI tried it: the AI
     * rule it came from, or OneUptime AI itself (RemediationFixHeader,
     * issue #6860). A cluster's or resource's round is named for the rule
     * that matched there, as the decision wrote it down.
     */
    const title: string = getRemediationFixTitle({
      suggestion,
      translator,
      entries: decision?.entries,
    });
    const sourceLabel: string = getRemediationFixSource({
      suggestion,
      translator,
      entries: decision?.entries,
    });

    const failedCount: number = getRemediationFixFailedCount({
      plan,
      mcpPlan,
    });
    // How its round went, once read (issue #6436).
    const round: RemediationRoundView | undefined = getCurrentRemediationRound(
      remediationRounds.rounds,
      suggestion,
    );
    const isUnfinishedRound: boolean = isRemediationRoundUnfinished({
      status,
      round,
    });
    const steps: Array<RemediationFixStep> = getRemediationFixSteps({
      suggestion,
      translator,
      mayApprove: mayApproveFixes,
      isTwoApprovalsRuleOn,
      readerUserId,
      round,
    });
    /*
     * A riskier fix two people must approve: the first approval runs
     * nothing, so its press says "Approve"; the person who gave it is
     * offered no Approve at all, and the step above says why.
     */
    const approvals: RemediationFixApprovals = getRemediationFixApprovals({
      suggestion,
      isTwoApprovalsRuleOn,
      readerUserId,
    });
    const isFirstOfTwoApprovals: boolean =
      approvals.needsTwoApprovals && !approvals.isWaitingForSecondApproval;
    /*
     * Where the fix stands, beside its name - unless its one step says it:
     * a fix being worked out, one that found no fix and one that stopped
     * read "Working out a fix…", "Found no safe fix" or "Stopped before it
     * found a fix" right under the name, and the fact beside it said the
     * same again ("No safe fix found"), with the step's pill a third time
     * (issue #6860).
     */
    const isStatusFactShown: boolean = steps.length > 1;
    const stepsIdPrefix: string = `${fixDetailsIdPrefix}-${suggestionId}`;
    const getStepKey: (kind: RemediationFixStepKind) => string = (
      kind: RemediationFixStepKind,
    ): string => {
      return getRemediationFixStepKey(suggestionId, kind);
    };
    const isStepOpen: (kind: RemediationFixStepKind) => boolean = (
      kind: RemediationFixStepKind,
    ): boolean => {
      return expandedIds.has(getStepKey(kind));
    };
    // The fix ran, or is running: its commands are read where they ran.
    const hasRunStep: boolean = steps.some(
      (step: RemediationFixStep): boolean => {
        return step.kind === "run";
      },
    );

    // What can be done with the fix now.
    const canApprove: boolean = isRemediationFixApprovable(suggestion);
    // The reader's own approval would add nothing: theirs is the first of two.
    const canApproveNow: boolean =
      canApprove && !approvals.isFirstApprovedByReader;
    const canDismiss: boolean =
      status === AutoRemediationSuggestionStatus.Suggested ||
      status === AutoRemediationSuggestionStatus.Planning;
    const canViewExecution: boolean = Boolean(
      !isCommandPlan &&
        (status === AutoRemediationSuggestionStatus.Approved ||
          status === AutoRemediationSuggestionStatus.AutoExecuted) &&
        suggestion.runbookId &&
        suggestion.runbookExecutionId,
    );
    /*
     * A fix of commands or changes is approved with them in sight:
     * approving runs exactly what is shown. Until its plan step is open it
     * offers one press, Review and approve, which opens the plan step - the
     * reasoning, each command and why - with Approve & Run, its dry run and
     * Dismiss under it (#5413's UI review: Dismiss alone under a closed fix
     * was the one button the reader saw, heavier than the press that opens
     * it). A runbook's name is what it runs, so its buttons are in sight
     * from the start; so is Dismiss under a fix that cannot be approved (an
     * SSH plan) or is still being worked out: it is all there is to do.
     */
    const hasPlanToReview: boolean = Boolean(
      (plan && plan.commands.length > 0) ||
        (mcpPlan && mcpPlan.calls.length > 0),
    );
    const isReviewed: boolean = !hasPlanToReview || isStepOpen("plan");
    /*
     * Approve & Run, its dry run and Dismiss fix are for someone who may
     * start runbook executions, as the server asks (RemediationFixActGate).
     * A reader the permission snapshot certainly refuses sees none of them -
     * nor Review and approve, which leads to them: the plan step still opens
     * on its own line - and a quiet line in their place saying who may act.
     */
    const whoMayAct: string | undefined =
      canApprove || canDismiss
        ? getRemediationFixWhoMayAct(
            getRemediationFixActGate(
              canApprove ? "approveOrDismiss" : "dismiss",
              fixPrivateRecordOptions,
            ),
          )
        : undefined;
    const mayAct: boolean = !whoMayAct;
    const isReviewToggleShown: boolean =
      mayAct && canApproveNow && hasPlanToReview;
    const isApproveShown: boolean = mayAct && canApproveNow && isReviewed;
    const isDryRunShown: boolean = mayAct && Boolean(dryRunTitle) && isReviewed;
    const isDismissShown: boolean =
      mayAct && canDismiss && (!canApproveNow || isReviewed);
    /*
     * Try again for a round that stopped, in sight while its step is
     * folded (issue #6487): the notice its step opens to offers it there
     * instead, with why it stopped.
     */
    const isRoundTryAgainShown: boolean =
      isUnfinishedRound && Boolean(round?.mayTryAgain) && !isStepOpen("plan");
    /*
     * A fix that worked, written down as a runbook (#6801): offered once it
     * is verified, to someone who may create runbooks; once saved, the
     * runbook it was saved as, linked.
     */
    const saveAsRunbookOffer: SuggestionOffer = getVerifiedFixRunbookOffer({
      suggestionType: suggestion.suggestionType,
      verificationStatus: suggestion.verificationStatus,
      commandPlan: plan,
      mcpToolCallPlan: mcpPlan,
      savedAsRunbookId: suggestion.savedAsRunbookId?.toString(),
      subject: { kind: "incident", handle: "", title: "" },
      mayCreateRunbook: PermissionGate.check(new Runbook(), ModelAction.Create)
        .isAllowed,
    });
    const isSaveAsRunbookShown: boolean =
      saveAsRunbookOffer === SuggestionOffer.Act;
    // Saved already: the runbook it was saved as, where the button would be.
    const isSavedAsRunbookShown: boolean =
      saveAsRunbookOffer === SuggestionOffer.Done &&
      Boolean(suggestion.savedAsRunbookId);
    const hasButtons: boolean =
      isRoundTryAgainShown ||
      isApproveShown ||
      isDryRunShown ||
      isDismissShown ||
      canViewExecution ||
      isSaveAsRunbookShown;
    const planDetailsId: string = getRemediationFixStepDetailsId(
      stepsIdPrefix,
      "plan",
    );
    // Changes a fix through MCP servers has sent: read where they ran.
    const hasSentMcpCalls: boolean = Boolean(
      mcpPlan?.calls.some((call: ExternalMcpToolCall): boolean => {
        return call.status !== ExternalMcpToolCallStatus.Proposed;
      }),
    );
    /*
     * The step the fix's buttons are under - what they act on - and where
     * a refusal of one of them is said, right under them.
     */
    const actionsStepKind: RemediationFixStepKind = canViewExecution
      ? "run"
      : steps.some((step: RemediationFixStep): boolean => {
            return step.kind === "approval";
          })
        ? "approval"
        : "plan";
    const isActionErrorOnThisFix: boolean =
      Boolean(actionError) && failedSuggestionId === suggestionId;
    /*
     * How the runbook a fix waits to start went the last times OneUptime AI
     * ran it for other incidents and alerts here: what the person approving
     * it weighs, over Approve & Run, as a change of a plan says it under the
     * change. Gone once it is decided, as a change's is once it ran.
     */
    const runbookTrackRecord: RemediationTrackRecord | undefined =
      !isCommandPlan &&
      !isMcpFix &&
      status === AutoRemediationSuggestionStatus.Suggested
        ? parseRemediationTrackRecord(suggestion.runbookTrackRecord)
        : undefined;

    const renderStepDetails: (kind: RemediationFixStepKind) => ReactElement = (
      kind: RemediationFixStepKind,
    ): ReactElement => {
      if (kind === "plan") {
        /*
         * The answer first, then what it runs, then how its round got
         * there (issue #6436): why it stopped (with Try again), why it
         * found no fix (the AI's whole answer folded under it) or why
         * OneUptime AI proposes the fix - the reasoning is part of what is
         * reviewed; the commands or changes it runs; then the fixes it
         * ruled out, what it checked, and that nothing was asked.
         */
        return (
          <>
            <RemediationRoundLead
              round={round}
              status={status}
              isUnfinished={isUnfinishedRound}
              onTryAgain={() => {
                return tryAgainRound(suggestion);
              }}
              reasoningMarkdown={suggestion.rationaleMarkdown || undefined}
            />
            {plan ? (
              <RemediationCommandPlanList
                plan={plan}
                suggestionStatus={status}
                isUnapprovable={isUnapprovablePlan}
                /*
                 * A step's pull request to the code is under the step as it
                 * ran once the fix has a run step, and only there: with both
                 * steps open, it was said twice.
                 */
                suggestionId={hasRunStep ? undefined : suggestionId}
              />
            ) : (
              <></>
            )}
            {mcpPlan && !hasSentMcpCalls ? (
              <McpToolCallList plan={mcpPlan} suggestionId={suggestionId} />
            ) : (
              <></>
            )}
            {round ||
            status === AutoRemediationSuggestionStatus.NoneApplicable ? (
              <RemediationRoundEvidence
                round={round}
                status={status}
                isRunbook={!isCommandPlan && !isMcpFix}
                isUnfinished={isUnfinishedRound}
              />
            ) : (
              <></>
            )}
          </>
        );
      }

      if (kind === "run") {
        if (plan) {
          return (
            <RemediationCommandRunList
              plan={plan}
              suggestionId={suggestionId}
            />
          );
        }

        if (mcpPlan) {
          return <McpToolCallList plan={mcpPlan} suggestionId={suggestionId} />;
        }
      }

      if (kind === "rollback" && plan) {
        return <RemediationCommandRollbackList plan={plan} />;
      }

      return <></>;
    };

    const renderStepActions: (
      kind: RemediationFixStepKind,
    ) => ReactElement | null = (
      kind: RemediationFixStepKind,
    ): ReactElement | null => {
      if (
        kind !== actionsStepKind ||
        (!isUnapprovablePlan &&
          !isReviewToggleShown &&
          !hasButtons &&
          !whoMayAct &&
          !isActionErrorOnThisFix &&
          !isSavedAsRunbookShown)
      ) {
        return null;
      }

      /*
       * What the reader can do with the fix, each button as wide as its
       * words: a Button fills the row below md, which made Approve & Run a
       * bar of its own over the others on a phone.
       */
      const renderButtons: (className: string) => ReactElement | null = (
        className: string,
      ): ReactElement | null => {
        if (!hasButtons) {
          return null;
        }

        return (
          <div
            data-testid="remediation-fix-actions"
            className={`${className} flex flex-wrap items-center gap-2`}
          >
            {isRoundTryAgainShown ? (
              <AiRunTryAgainButton
                testId="remediation-round-try-again"
                onTryAgain={() => {
                  return tryAgainRound(suggestion);
                }}
              />
            ) : (
              <></>
            )}

            {isApproveShown ? (
              <Button
                id={getRemediationFixActionButtonId(stepsIdPrefix, "approve")}
                title={isFirstOfTwoApprovals ? "Approve" : "Approve & Run"}
                icon={IconProp.Check}
                buttonStyle={ButtonStyleType.SUCCESS_OUTLINE}
                buttonSize={ButtonSize.Small}
                disabled={isBusy}
                isLoading={isBusy && busyAction === "approve"}
                dataTestId="remediation-approve-button"
                onClick={() => {
                  performAction(suggestion, "approve", {
                    isFirstOfTwoApprovals,
                  }).catch(() => {
                    // handled inside performAction
                  });
                }}
              />
            ) : (
              <></>
            )}

            {isDryRunShown && dryRunTitle ? (
              <Button
                id={getRemediationFixActionButtonId(stepsIdPrefix, "dry-run")}
                title={dryRunTitle}
                icon={IconProp.Search}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                disabled={
                  isBusy ||
                  isCloudDryRunInFlight(plan, OneUptimeDate.getCurrentDate())
                }
                isLoading={isBusy && busyAction === "dry-run"}
                dataTestId="remediation-dry-run-button"
                onClick={() => {
                  performAction(suggestion, "dry-run").catch(() => {
                    // handled inside performAction
                  });
                }}
              />
            ) : (
              <></>
            )}

            {/*
              Its own words, never the shared Dismiss: that reads as Hide
              in most languages, and declining a fix is not hiding it.
            */}
            {isDismissShown ? (
              <Button
                id={getRemediationFixActionButtonId(stepsIdPrefix, "dismiss")}
                title={REMEDIATION_FIX_DISMISS}
                icon={IconProp.Close}
                dataTestId="remediation-dismiss-button"
                buttonStyle={ButtonStyleType.HOVER_DANGER_OUTLINE}
                buttonSize={ButtonSize.Small}
                disabled={isBusy}
                onClick={() => {
                  performAction(suggestion, "dismiss").catch(() => {
                    // handled inside performAction
                  });
                }}
              />
            ) : (
              <></>
            )}

            {isSaveAsRunbookShown ? (
              <Button
                id={getRemediationFixActionButtonId(
                  stepsIdPrefix,
                  "save-as-runbook",
                )}
                title="Save as Runbook"
                icon={IconProp.BookOpen}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                disabled={isBusy}
                isLoading={isBusy && busyAction === "save-as-runbook"}
                dataTestId="remediation-save-as-runbook-button"
                onClick={() => {
                  performAction(suggestion, "save-as-runbook").catch(() => {
                    // handled inside performAction
                  });
                }}
              />
            ) : (
              <></>
            )}

            {canViewExecution ? (
              <Button
                title="View Execution"
                icon={IconProp.List}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                onClick={() => {
                  Navigation.navigate(
                    RouteUtil.populateRouteParams(
                      RouteMap[PageMap.RUNBOOK_VIEW_EXECUTION] as Route,
                      {
                        modelId: suggestion.runbookId!,
                        subModelId: suggestion.runbookExecutionId!.toString(),
                      },
                    ),
                  );
                }}
              />
            ) : (
              <></>
            )}
          </div>
        );
      };

      return (
        <div className="space-y-3">
          {isSavedAsRunbookShown && suggestion.savedAsRunbookId ? (
            <p
              className="text-sm leading-6 text-gray-700"
              data-testid="remediation-saved-as-runbook"
            >
              <TranslatedSentence
                template={VERIFIED_FIX_SAVED_AS_RUNBOOK}
                slots={{
                  runbook: (
                    <Link
                      to={RouteUtil.populateRouteParams(
                        RouteMap[PageMap.RUNBOOK_VIEW_STEPS] as Route,
                        {
                          modelId: new ObjectID(
                            suggestion.savedAsRunbookId.toString(),
                          ),
                        },
                      )}
                      className="font-medium text-indigo-600 hover:text-indigo-500 hover:underline"
                      dataTestId="remediation-saved-as-runbook-link"
                    >
                      <IsolatedText
                        text={
                          suggestion.savedAsRunbook?.name?.toString() ||
                          translator.translateText("Runbook") ||
                          "Runbook"
                        }
                      />
                    </Link>
                  ),
                }}
              />
            </p>
          ) : (
            <></>
          )}

          {isUnapprovablePlan ? (
            <p
              className="text-xs leading-5 text-gray-600"
              data-testid="remediation-removed-ssh-note"
            >
              {translator.translateText(REMOVED_SSH_PLAN_NOTE)}
            </p>
          ) : (
            <></>
          )}

          {/*
            Review and approve: opens the plan step above - the reasoning
            and each command - with Approve & Run under it; Hide details
            closes it again. The same press, in the same place, either way,
            so the keyboard stays on it.
          */}
          {isReviewToggleShown ? (
            <button
              type="button"
              data-testid="remediation-fix-details-toggle"
              aria-expanded={isReviewed}
              // Names what it opens while that is drawn.
              aria-controls={isReviewed ? planDetailsId : undefined}
              onClick={() => {
                toggleExpanded(getStepKey("plan"));
              }}
              className="inline-flex items-center gap-1 rounded text-sm font-medium text-indigo-600 hover:text-indigo-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2"
            >
              <span>
                {translator.translateText(
                  isReviewed
                    ? REMEDIATION_FIX_HIDE_DETAILS
                    : REMEDIATION_FIX_REVIEW_AND_APPROVE,
                )}
              </span>
              <Icon
                icon={isReviewed ? IconProp.ChevronUp : IconProp.ChevronDown}
                className="h-4 w-4 flex-shrink-0"
              />
            </button>
          ) : (
            <></>
          )}

          {runbookTrackRecord ? (
            <div data-testid="remediation-runbook-track-record">
              <RemediationTrackRecordLine
                record={runbookTrackRecord}
                className=""
              />
            </div>
          ) : (
            <></>
          )}

          {/*
            Who may approve or dismiss the fix, in place of the buttons the
            reader may not press: a mark, the sentence, and what would let
            them, quiet, like the note over Approve & Run.
          */}
          {whoMayAct ? (
            <div
              data-testid="remediation-fix-who-may-act"
              className="flex items-start gap-1.5 text-xs leading-5 text-gray-500"
            >
              <Icon
                icon={IconProp.Lock}
                className="mt-0.5 h-3.5 w-3.5 flex-none text-gray-400"
              />
              <span
                data-testid="remediation-fix-who-may-act-words"
                className="min-w-0"
              >
                {whoMayAct}
              </span>
            </div>
          ) : (
            <></>
          )}

          {/*
            What approving does, right over Approve & Run: it runs exactly
            what the opened plan step shows, under the reader's name.
          */}
          {isApproveShown ? (
            <div>
              <p
                data-testid="remediation-approval-note"
                className="text-xs leading-5 text-gray-500"
              >
                {translator.translateText(
                  isFirstOfTwoApprovals
                    ? REMEDIATION_TWO_APPROVALS_COPY.firstApprovalNote
                    : REMEDIATION_APPROVAL_NOTE,
                )}
              </p>
              {renderButtons("mt-2")}
            </div>
          ) : (
            renderButtons("") || <></>
          )}

          {/*
            A refused press says why right under the buttons that were
            pressed, headed by what really happened to the fix.
          */}
          {isActionErrorOnThisFix ? (
            renderActionError(status, approvals.isFirstApprovedByReader)
          ) : (
            <></>
          )}
        </div>
      );
    };

    return (
      <div
        key={suggestionId}
        data-testid="remediation-fix"
        data-status={status}
        className="py-5 first:pt-0 last:pb-0"
      >
        {/*
          The fix's name and where it came from, and where it stands beside
          them: at the end of the name's line while both fit, under the name
          on a narrow card, where it starts like the lines it heads.
        */}
        <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-1">
          <div className="flex min-w-0 flex-col">
            <span
              data-testid="remediation-fix-title"
              className="break-words text-sm font-medium text-gray-900"
            >
              {title}
            </span>
            {/*
              Why OneUptime AI tried it - 'From AI rule "All alerts"', or
              "From OneUptime AI" - in the reader's words, the rule by the
              name it was given: set apart (bdi) so it reads its own way and
              keeps its quotes in place on a right-to-left page, where it
              still sits under the title.
            */}
            <span
              data-testid="remediation-fix-source"
              className="break-words text-xs text-gray-500"
            >
              <bdi>{sourceLabel}</bdi>
            </span>
          </div>
          {isStatusFactShown ||
          suggestion.verificationStatus ||
          failedCount > 0 ? (
            <div
              data-testid="remediation-fix-facts"
              className="flex flex-wrap items-center gap-x-3 gap-y-1 sm:pt-0.5"
            >
              {isStatusFactShown ? (
                <StatusFact
                  status={status}
                  isCommandPlan={isCommandPlan || isMcpFix}
                  isUnapprovable={isUnapprovablePlan}
                  isWaitingForSecondApproval={
                    approvals.isWaitingForSecondApproval
                  }
                  isUnfinished={isUnfinishedRound}
                />
              ) : (
                <></>
              )}
              {suggestion.verificationStatus ? (
                <VerificationFact
                  status={
                    suggestion.verificationStatus as AutoRemediationVerificationStatus
                  }
                />
              ) : (
                <></>
              )}
              {failedCount > 0 ? (
                <RemediationFixFact
                  visual={FIX_FAILED_VISUAL}
                  words={translator.translatePlural(
                    REMEDIATION_FIX_FAILED_COUNT,
                    failedCount,
                  )}
                  testId="remediation-fix-failed-count"
                />
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>

        <RemediationFixStepList
          steps={steps}
          idPrefix={stepsIdPrefix}
          isStepOpen={isStepOpen}
          onToggleStep={(kind: RemediationFixStepKind) => {
            toggleExpanded(getStepKey(kind));
          }}
          renderDetails={renderStepDetails}
          renderActions={renderStepActions}
        />

        {/*
          Said to a screen reader when this reader's Approve was the first
          of two: the button it pressed is gone and nothing ran, while the
          steps above say so on screen. Always in the page, so what it
          says is announced the moment it changes; empty once the fix moves
          on (approved a second time, or dismissed).
        */}
        <div
          className="sr-only"
          role="status"
          aria-live="polite"
          data-testid="remediation-fix-announcement"
        >
          {firstApprovalPressedId === suggestionId &&
          approvals.isFirstApprovedByReader
            ? translator.translateText(
                REMEDIATION_TWO_APPROVALS_COPY.youApprovedFirst,
              )
            : ""}
        </div>
      </div>
    );
  };

  // The AI card is one line that says why nothing was fixed, or deciding.
  if (
    props.aiCardFold === "folded" ||
    props.aiCardFold === "checking" ||
    isRemediationFoldedIntoAiCard({
      state: foldState,
      aiCardFold: props.aiCardFold,
    })
  ) {
    return <Fragment />;
  }

  const isLoadedForSubject: boolean =
    isLoaded && loadedSubjectId === subjectIdString;
  // A refusal shows under the fix that was pressed while it is on the step.
  const isActionErrorOnItsFix: boolean = suggestions.some(
    (suggestion: AutoRemediationSuggestion): boolean => {
      return (
        Boolean(failedSuggestionId) &&
        suggestion.id?.toString() === failedSuggestionId
      );
    },
  );
  const fixes: Array<RemediationFixFacts> = suggestions.map(
    (suggestion: AutoRemediationSuggestion): RemediationFixFacts => {
      return getRemediationFixFacts(suggestion, {
        isTwoApprovalsRuleOn,
        readerUserId,
        round: getCurrentRemediationRound(remediationRounds.rounds, suggestion),
      });
    },
  );
  const isWaiting: boolean =
    isLoadedForSubject &&
    isRemediationWaitingForInvestigation({
      decision,
      investigationStage: props.investigationStage,
    });
  const stepStatus: RemediationStepStatus = getRemediationStepStatus({
    isLoaded: isLoadedForSubject,
    decision,
    lines: decisionLines,
    fixes,
    investigationStage: props.investigationStage,
    codeFix,
    isOffByChoice: foldState.kind === "off",
    mayApprove: mayApproveFixes,
  });
  const updateGate: PermissionGateResult = PermissionGate.check(
    incidentIdString ? new Incident() : new Alert(),
    ModelAction.Update,
    privateRecordOptions,
  );
  const isTryAgainOffered: boolean =
    updateGate.isAllowed &&
    canOfferRemediationTryAgain({
      isLoaded: isLoadedForSubject,
      isRecordResolved: Boolean(props.isRecordResolved),
      decision,
      lines: decisionLines,
      fixes,
      investigationStage: props.investigationStage,
      codeFix,
      switchesNow,
    });

  /*
   * While remediation waits for the investigation, its one line says so.
   * Written down (WaitingForInvestigation) or not yet: fixing is decided
   * once the investigation is done, whether it is on or off.
   */
  const waitingLines: Array<RemediationDecisionLine> = isWaiting
    ? [
        {
          key: "waiting-for-investigation",
          tone: "waiting",
          text: translator.translateText(
            REMEDIATION_STEP_WAITING[signal],
          ) as string,
          links: [],
        },
      ]
    : [];
  /*
   * A line a fix tells is not drawn: the cluster round it says started is
   * the fix named for that cluster, the rule it says matched is the one the
   * fix says it came from (issue #6860). The pill and Try again read them
   * all.
   */
  const linesToDraw: Array<RemediationDecisionLine> = isWaiting
    ? waitingLines
    : decisionLines.filter((line: RemediationDecisionLine): boolean => {
        return !line.isToldByFix;
      });
  /*
   * What came of fixing, in one sentence, first (issue #6860): set like the
   * investigation's answer, as the pill reads it - a fix that waits for the
   * reader, one at work, how the fixes that ran went, or why none ran.
   */
  const stepSummary: RemediationStepSummary | null =
    isLoadedForSubject && !isWaiting
      ? getRemediationStepSummary({
          fixes,
          mayApprove: mayApproveFixes,
          codeFix,
        })
      : null;
  /*
   * Nothing was ever decided about the record, no fix was proposed, and
   * there is no fix in the code to speak of: a pull request being written
   * or opened is OneUptime AI trying, and its own line says so.
   */
  const hasCodeFixLine: boolean = Boolean(
    codeFix && codeFix.offer !== SuggestionOffer.None,
  );
  const isNotTried: boolean =
    isLoadedForSubject &&
    !isWaiting &&
    !decision &&
    suggestions.length === 0 &&
    !hasCodeFixLine;

  return (
    <AiCardStep
      number={2}
      title={REMEDIATION_STEP_TITLE}
      status={{
        text: stepStatus.text,
        indicator: STEP_TONE_INDICATOR[stepStatus.tone],
      }}
      statusLabel={REMEDIATION_STEP_STATUS_LABEL}
      isLast={true}
      testId="ai-card-step-remediation"
      headingRef={stepHeadingRef}
    >
      {actionError && !isActionErrorOnItsFix ? (
        renderActionError(undefined)
      ) : (
        <></>
      )}

      {!isLoadedForSubject ? (
        <p
          data-testid="remediation-step-checking"
          className="text-sm leading-6 text-gray-500"
        >
          {translator.translateText(
            "Checking what OneUptime AI did to fix this…",
          )}
        </p>
      ) : (
        <></>
      )}

      {stepSummary ? (
        <p
          data-testid="remediation-step-summary"
          data-summary={stepSummary.kind}
          className="break-words text-base font-semibold leading-7 text-gray-900"
        >
          {describeRemediationStepSummary(stepSummary, { translator, signal })}
        </p>
      ) : (
        <></>
      )}

      <RemediationDecisionList lines={linesToDraw} />

      {isNotTried ? (
        <p
          data-testid="remediation-step-not-tried"
          className="text-sm leading-6 text-gray-600"
        >
          {translator.translateText(REMEDIATION_STEP_NOT_TRIED[signal])}
        </p>
      ) : (
        <></>
      )}

      {suggestions.length > 0 ? (
        <div data-testid="remediation-fixes">
          {/*
            What approving does is said inside each fix, right over its
            Approve & Run (REMEDIATION_APPROVAL_NOTE): over the fixes it was
            about nothing in sight, their commands being in steps not open.
          */}
          <div className="divide-y divide-gray-200">
            {sortRemediationFixesOldestFirst(suggestions).map(
              (suggestion: AutoRemediationSuggestion): ReactElement => {
                return renderSuggestion(suggestion);
              },
            )}
          </div>
        </div>
      ) : (
        <></>
      )}

      {codeFix && codeFix.offer !== SuggestionOffer.None ? (
        <RemediationCodeFix
          key={codeFixKey}
          signal={signal}
          subjectId={subjectIdString}
          investigationRunId={props.codeFix?.investigationRunId || null}
          suggestion={codeFix}
          onChanged={() => {
            loadCodeFix().catch(() => {
              // handled inside loadCodeFix
            });
          }}
        />
      ) : (
        <></>
      )}

      {isTryAgainOffered ? (
        <div
          data-testid="remediation-try-again"
          className="flex flex-wrap items-center gap-x-4 gap-y-2"
        >
          <div className="flex-none">
            <Button
              id={tryAgainButtonId}
              title={REMEDIATION_TRY_AGAIN_BUTTON}
              icon={IconProp.Refresh}
              buttonStyle={ButtonStyleType.NORMAL}
              buttonSize={ButtonSize.Small}
              isLoading={isTryingAgain}
              disabled={isTryingAgain}
              dataTestId="remediation-try-again-button"
              onClick={() => {
                tryAgain().catch(() => {
                  // handled inside tryAgain
                });
              }}
            />
          </div>
          <p className="min-w-0 flex-[1_1_14rem] text-xs leading-5 text-gray-500">
            {translator.translateText(REMEDIATION_TRY_AGAIN_HINT[signal])}
          </p>
        </div>
      ) : (
        <></>
      )}

      {tryAgainError ? (
        <InvestigationNotice
          role="alert"
          testId="remediation-try-again-error"
          indicator={noticeFailedIcon}
          title={REMEDIATION_TRY_AGAIN_FAILED}
          onDismiss={() => {
            setTryAgainError("");
          }}
        >
          {translator.translateText(tryAgainError)}
        </InvestigationNotice>
      ) : (
        <></>
      )}
    </AiCardStep>
  );
};

export default RemediationStep;
