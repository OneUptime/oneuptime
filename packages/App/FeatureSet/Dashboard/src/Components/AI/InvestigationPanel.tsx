import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import ChatActivityFeed, {
  hasRenderableActivity,
  KubectlActivitySummary,
  summarizeKubectlActivity,
} from "../AIChat/ChatActivityFeed";
import {
  ActivityFeedRun,
  readActivityFeedRun,
} from "../AIChat/ActivityFeedRun";
import AiRunFailureNotice from "./AiRunFailureNotice";
import { describeAiRunRefusal, formatAiRunTime } from "./AiRunFailureWords";
import { readAiRunRefusalCode } from "Common/Types/AI/AiRunRefusal";
import OneUptimeDate from "Common/Types/Date";
import RemediationFixLock from "../AutoRemediation/RemediationFixLock";
import RemediationStep from "../AutoRemediation/RemediationStep";
import AiCardStep from "./AiCardStep";
import useAiCardFold, { AiCardFoldWiring } from "./useAiCardFold";
import InvestigationReportView from "./InvestigationReport/InvestigationReportView";
import InvestigationWaiting from "./InvestigationWaiting";
import {
  INVESTIGATE_NOW_FAILED,
  INVESTIGATION_WAITING_STATUS,
  WaitingInvestigationState,
  parseWaitingInvestigation,
} from "./InvestigationWaitingState";
import InvestigationNotice, { noticeFailedIcon } from "./InvestigationNotice";
import InvestigationNotStarted, {
  getInvestigationNotStartedStatus,
  parseInvestigationNotStartedReason,
} from "./InvestigationNotStarted";
import { InvestigationStatusIndicator } from "./InvestigationStatusBadge";
import AiOffSummary from "./AiOffSummary";
import {
  AiCardFold,
  AiOffSummary as AiOffSummaryCopy,
  canAiCardFold,
  getAiCardFold,
  getAiOffSummary,
  InvestigationConversationFold,
  isAiOffInvestigationReason,
  isFixingDecidableAgainNow,
  RemediationFoldState,
} from "./AiOffSummaryData";
import useAiLaneSwitchStates, {
  AiLaneSwitchRead,
} from "./useAiLaneSwitchStates";
import ClusterAccessNotice, {
  ClusterAccessNoticeRow,
  getClusterAccessSignature,
  parseClusterAccess,
} from "./ClusterAccessNotice";
import { EvidenceFocusRequest } from "./InvestigationReport/InvestigationEvidenceList";
import InvestigationLogStallNotice from "./InvestigationLogStallNotice";
import { getInvestigationLogStall } from "./InvestigationLogStallCopy";
import { getInvestigationImpactNumbers } from "./InvestigationImpactCopy";
import InvestigationFoldedImpact from "./InvestigationFoldedImpact";
import { InvestigationImpactNumbers } from "Common/Utils/AI/InvestigationImpactNumbers";
import InvestigationRunDetails, {
  InvestigationRunUsage,
  InvestigationUsageLine,
} from "./InvestigationReport/InvestigationRunDetails";
import {
  getInvestigationReportSummaryText,
  parseInvestigationEvidence,
  parseInvestigationReferences,
} from "./InvestigationReport/InvestigationReportData";
import AIRunEvent from "Common/Models/DatabaseModels/AIRunEvent";
import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import AIRunCodeFixRecommendation from "Common/Types/AI/AIRunCodeFixRecommendation";
import AIRunHumanVerdict from "Common/Types/AI/AIRunHumanVerdict";
import AIRunStatus from "Common/Types/AI/AIRunStatus";
import InvestigationNotStartedReason from "Common/Types/AI/InvestigationNotStartedReason";
import {
  InvestigationEventReference,
  InvestigationEvidenceItem,
} from "Common/Types/AI/InvestigationEvidence";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import IconProp from "Common/Types/Icon/IconProp";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import AiHoldNotice from "./AiHoldNotice";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import { MAX_INVESTIGATION_PANEL_EVENTS } from "Common/Types/AI/InvestigationPanelRead";
import {
  addEventsSince,
  getInvestigationPollIntervalInMs,
  HeldEvents,
  MAX_DISCOVERY_POLLS,
  POLL_INTERVAL_MS,
  useReadWhenShown,
} from "./InvestigationPolling";
import { LANDS_UNDER_SLIM_BAR_CLASS_NAME } from "Common/UI/Utils/PageTop";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { usePrivateRecordGateOptions } from "Common/UI/Utils/PrivateRecordScope";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useAiOffered from "../../Utils/UseAiOffered";
import {
  ParsedInvestigationReport,
  parseInvestigationReport,
} from "Common/Utils/AI/InvestigationReport";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  AI_INVESTIGATION_PANEL_ID,
  AI_INVESTIGATION_OPEN_REPORT_EVENT,
  AIInvestigationStage,
  getAIInvestigationStage,
  getAIInvestigationVerdict,
  isFollowUpCheckRun,
} from "./AIInvestigationStatus";

export type InvestigationSubjectType = "incident" | "alert";

const SUBJECT_MODELS: Readonly<
  Record<InvestigationSubjectType, Incident | Alert>
> = {
  incident: new Incident(),
  alert: new Alert(),
};

export type InvestigationVerdict = "Confirmed" | "Rejected";

// What the card tells the conversation it closes with.
export interface InvestigationConversationSlot {
  /*
   * Where the automatic investigation stands, so the conversation can say
   * "follow-up" only under a report and lead with the root-cause question
   * when there is none to read.
   */
  investigationStage: AIInvestigationStage;
  /*
   * Set while the card is the one-line "AI investigation is off" summary
   * (AiOffSummary): an empty conversation is folded into the line's Ask
   * OneUptime AI, and shows once something is in it or the reader asks for
   * it there. Left out, the conversation shows as it always does.
   */
  fold?: InvestigationConversationFold | undefined;
}

export interface ComponentProps {
  subjectType: InvestigationSubjectType;
  subjectId: ObjectID;
  onStatusChange?: ((status: AIRunStatus | null) => void) | undefined;
  // Once per run whose report the card has, with the run's id.
  onAnalysisAvailable?: ((runId: string) => void) | undefined;
  /*
   * The completed report's short summary for the event header: the TL;DR,
   * or the report's own Summary as plain text when there is no TL;DR. Called
   * whenever it changes, and with null on a subject change or when there is
   * no report to summarise - but not before the card has read its first
   * subject: until then the host keeps what it shows, which the page's own
   * read of the header's summary put there (InvestigationHeaderReader).
   */
  onReportSummaryChange?: ((summary: string | null) => void) | undefined;
  /*
   * A responder's verdict on that report, for the same header. Reported
   * alongside the summary (null while there is none), on the same terms,
   * and it follows the rating control's optimistic value, rollback included.
   */
  onVerdictChange?: ((verdict: AIRunHumanVerdict | null) => void) | undefined;
  /*
   * The two-way conversation with OneUptime AI about this subject. The page
   * supplies it (so the panel stays independent of it) and the panel closes
   * the card with it in every state: under a report, under a run that is
   * still going or stopped, and under the explanation of why nothing ran.
   * There is one AI card on the page, whatever OneUptime AI did.
   */
  renderConversation?:
    | ((slot: InvestigationConversationSlot) => ReactElement)
    | undefined;
  /*
   * What OneUptime AI read in the transcripts of the incident's calls
   * (issue #4875), supplied by the page like the conversation: a flat
   * section between the report and the conversation, rendering nothing
   * while no call's transcript has been read.
   */
  renderCallSummaries?: (() => ReactElement) | undefined;
  /*
   * The record is resolved now (its page reads its state timeline): its
   * Remediation step does not offer to try fixing it again.
   */
  isRecordResolved?: boolean | undefined;
}

/*
 * The card's description, whatever the state: what OneUptime AI found, and
 * what it is doing about it - the two steps under it (block 43).
 */
export const AI_CARD_DESCRIPTION: string = translationKey(
  "What OneUptime AI found, and what it is doing about it.",
);

export const AI_CARD_TITLE: string = translationKey("OneUptime AI");

// The investigation step's words.
export const INVESTIGATION_STEP_TITLE: string = translationKey("Investigation");
export const INVESTIGATION_STEP_STATUS_LABEL: string = translationKey(
  "Investigation status",
);
export const SHOW_FULL_REPORT: string = translationKey("Show full report");
export const HIDE_FULL_REPORT: string = translationKey("Show less");

/*
 * Folded, the card has no header: its one line is the header, and takes a
 * header's room - 20px over and under it, where the body of a card under a
 * header starts 24px below it and ends 24px above the card's foot.
 */
export const FOLDED_CARD_BODY_CLASS_NAME: string = "pt-5 -mb-1";

// How often the card reads its investigation again: see InvestigationPolling.
const RECOMMENDATION_SETTLEMENT_MAX_AGE_MS: number = 3 * 60 * 1000;
const MAX_RECOMMENDATION_POLL_RESPONSES: number = Math.ceil(
  RECOMMENDATION_SETTLEMENT_MAX_AGE_MS / POLL_INTERVAL_MS,
);

/*
 * What the card holds of its subject's run, so its next look asks only for
 * what changed (Common/Types/AI/InvestigationPanelRead): the run, the status
 * it was read in, its events, and its report once it has one.
 */
interface HeldReport {
  markdown: string;
  tldr: string | null;
  evidence: Array<InvestigationEvidenceItem>;
  references: Array<InvestigationEventReference>;
}

interface HeldRead {
  subjectKey: string;
  runId: string;
  runStatus: string;
  events: HeldEvents;
  report: HeldReport | null;
}

// The hint a look sends: what the card holds of the run (InvestigationPanelRead).
function getHeldInvestigationJson(heldRead: HeldRead): JSONObject {
  const lastEvent: JSONObject | undefined =
    heldRead.events.eventsJson[heldRead.events.eventsJson.length - 1];
  const lastEventSequence: unknown = lastEvent?.["sequence"];

  return {
    runId: heldRead.runId,
    runStatus: heldRead.runStatus,
    ...(typeof lastEventSequence === "number" ? { lastEventSequence } : {}),
    ...(heldRead.report ? { hasReport: true } : {}),
  };
}

interface ReportedValue<T> {
  subjectKey: string;
  value: T;
}

/*
 * Hands a value the event header shows to the host: once per change, and
 * afresh for every subject, so a new subject always starts from its own
 * first value (null until its report loads) and the header can never show
 * the previous subject's. The callback is read through a ref, so a host that
 * passes a new function on every render neither re-reports nor goes stale.
 *
 * Nothing is handed on before the card has read its first subject
 * (`isRead`): the card mounts when its tab is first opened, and the header
 * already shows what the page's own read of it found (#12512) - it is not
 * cleared for the moment the card takes to read the same.
 */
function useReportToHost<T>(
  subjectKey: string,
  value: T,
  callbackRef: React.MutableRefObject<((value: T) => void) | undefined>,
  isRead: boolean,
): void {
  const reportedRef: React.MutableRefObject<ReportedValue<T> | null> =
    useRef<ReportedValue<T> | null>(null);

  useEffect(() => {
    const reported: ReportedValue<T> | null = reportedRef.current;

    if (!reported && !isRead) {
      return;
    }

    if (
      reported &&
      reported.subjectKey === subjectKey &&
      reported.value === value
    ) {
      return;
    }

    reportedRef.current = { subjectKey, value };
    callbackRef.current?.(value);
  }, [callbackRef, subjectKey, value, isRead]);
}

/*
 * The rating row's question, and the name of its two-answer group. An
 * English key, translated where it is drawn.
 */
export const VERDICT_QUESTION: string = translationKey(
  "Was this analysis correct?",
);

/*
 * The AI Investigation card, shared by the incident and alert view pages:
 * the one place on the page where OneUptime AI reports and is asked.
 *
 * It shows the autonomous investigation narrating its steps in real time
 * (reusing ChatActivityFeed over the run's AIRunEvents) and its status.
 * When no run exists, the recorded decision or current eligibility explains
 * why this subject was not investigated. Once complete, the published
 * report becomes the primary content and the reasoning trail moves into a
 * quiet disclosure. Whatever the state, the same card, header and status
 * pill frame it, and the conversation the page supplies closes it.
 */
const InvestigationPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * "Open Fix PR from this analysis" is an AI action: with the project's AI
   * switched off the server refuses it, so it is not offered
   * (Common/Utils/Suggestions/AiSuggestion).
   */
  const isAiOffered: boolean = useAiOffered();
  const subjectType: InvestigationSubjectType = props.subjectType;
  const subjectIdString: string = props.subjectId.toString();
  const subjectKey: string = `${subjectType}:${subjectIdString}`;
  /*
   * Everybody who reads a public record may say whether its analysis was
   * correct. On a private record's page that takes what editing the record
   * takes, as the server holds it: why it is locked for this reader, or
   * undefined while they may.
   */
  const subjectGateOptions: PermissionGateOptions | undefined =
    usePrivateRecordGateOptions(SUBJECT_MODELS[subjectType]);
  const verdictGate: PermissionGateResult = subjectGateOptions?.held
    ? PermissionGate.check(
        SUBJECT_MODELS[subjectType],
        ModelAction.Update,
        subjectGateOptions,
      )
    : { isAllowed: true };
  const verdictLockReason: string | undefined = verdictGate.isAllowed
    ? undefined
    : verdictGate.disabledReason;
  const [runStatus, setRunStatus] = useState<AIRunStatus | null>(null);
  const [runId, setRunId] = useState<string | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [notInvestigatedReason, setNotInvestigatedReason] =
    useState<InvestigationNotStartedReason | null>(null);
  /*
   * While an investigation rule makes OneUptime AI wait before it
   * investigates this subject (issue #5074): until when, and whether this
   * reader may start it now. Investigate now's progress and its refusal.
   */
  const [waitingInvestigation, setWaitingInvestigation] =
    useState<WaitingInvestigationState | null>(null);
  const [isStartingInvestigation, setIsStartingInvestigation] =
    useState<boolean>(false);
  const [startInvestigationError, setStartInvestigationError] = useState<
    string | null
  >(null);
  /*
   * How many times Investigate now has had its answer, and the card read
   * where it stands since: the keyboard is put back on the step then (see
   * the effect below startInvestigationNow).
   */
  const [investigateNowAnswerCount, setInvestigateNowAnswerCount] =
    useState<number>(0);
  const investigateNowButtonId: string = `investigate-now-${useId()}`;
  const investigationHeadingRef: React.RefObject<HTMLHeadingElement> =
    useRef<HTMLHeadingElement>(null);
  const [hasFetchError, setHasFetchError] = useState<boolean>(false);
  const [hasSuccessfulResponse, setHasSuccessfulResponse] =
    useState<boolean>(false);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  /*
   * The one-line "AI investigation is off" summary: whether its "What you
   * can do" is open, how many times its Ask OneUptime AI was pressed (the
   * conversation it folds away shows once it has been), and whether that
   * conversation has something in it by itself.
   */
  const [isOffSummaryOpen, setIsOffSummaryOpen] = useState<boolean>(false);
  const [askAiRequest, setAskAiRequest] = useState<number>(0);
  const [conversationHasContent, setConversationHasContent] =
    useState<boolean>(false);
  const [events, setEvents] = useState<Array<AIRunEvent>>([]);
  // Whether the run's first steps were left out of `events` (issue #6489).
  const [hasEarlierEvents, setHasEarlierEvents] = useState<boolean>(false);
  /*
   * The run's times, for its activity's times and how long it took, and
   * whether this reader may start an investigation that did not finish
   * again (issues #6437, #6438).
   */
  const [runTimes, setRunTimes] = useState<ActivityFeedRun | null>(null);
  const [mayTryAgain, setMayTryAgain] = useState<boolean>(false);
  const [analysisMarkdown, setAnalysisMarkdown] = useState<string | null>(null);
  /*
   * The AI-written one-liner shown above the report. Purely a summary of the
   * report below it, so the panel treats it as decoration: it is rendered as
   * plain text (never markdown) and its absence changes nothing else.
   */
  const [analysisTldr, setAnalysisTldr] = useState<string | null>(null);
  const [isAnalysisPending, setIsAnalysisPending] = useState<boolean>(false);
  /*
   * Structured evidence and resolved incident/alert references that come with
   * a report. API replicas that predate them omit both, which reads as empty.
   */
  const [evidence, setEvidence] = useState<Array<InvestigationEvidenceItem>>(
    [],
  );
  const [references, setReferences] = useState<
    Array<InvestigationEventReference>
  >([]);
  const [stats, setStats] = useState<InvestigationRunUsage | null>(null);
  /*
   * Which clusters this signal is about and whether OneUptime AI can reach
   * them with kubectl — current configuration, so it can say "here is what
   * is missing" even for a run that has long finished.
   */
  const [clusterAccess, setClusterAccess] = useState<
    Array<ClusterAccessNoticeRow>
  >([]);
  /*
   * The latest citation chip a reader activated in the report. The run
   * details below it open on that query; a new request id repeats it.
   */
  const [evidenceFocusRequest, setEvidenceFocusRequest] =
    useState<EvidenceFocusRequest | null>(null);
  const [hasLoadedOnce, setHasLoadedOnce] = useState<boolean>(false);
  const [loadedSubjectKey, setLoadedSubjectKey] = useState<string | null>(null);
  const [supportsSettledPolling, setSupportsSettledPolling] =
    useState<boolean>(false);
  // The quick looks for a run that is about to be queued (InvestigationPolling).
  const [discoveryPollCount, setDiscoveryPollCount] = useState<number>(0);
  const heldReadRef: React.MutableRefObject<HeldRead | null> =
    useRef<HeldRead | null>(null);
  const signatureRef: React.MutableRefObject<string> = useRef<string>("");
  const latestFetchRequestRef: React.MutableRefObject<number> =
    useRef<number>(0);
  const activeSubjectKeyRef: React.MutableRefObject<string> =
    useRef<string>(subjectKey);
  const activeRunIdRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const loadedSubjectKeyRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const notifiedAnalysisRef: React.MutableRefObject<Set<string>> = useRef<
    Set<string>
  >(new Set<string>());
  const previousSubjectKeyRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const onStatusChangeRef: React.MutableRefObject<
    ((status: AIRunStatus | null) => void) | undefined
  > = useRef<((status: AIRunStatus | null) => void) | undefined>(
    props.onStatusChange,
  );
  onStatusChangeRef.current = props.onStatusChange;
  const onReportSummaryChangeRef: React.MutableRefObject<
    ((summary: string | null) => void) | undefined
  > = useRef<((summary: string | null) => void) | undefined>(
    props.onReportSummaryChange,
  );
  onReportSummaryChangeRef.current = props.onReportSummaryChange;
  const onVerdictChangeRef: React.MutableRefObject<
    ((verdict: AIRunHumanVerdict | null) => void) | undefined
  > = useRef<((verdict: AIRunHumanVerdict | null) => void) | undefined>(
    props.onVerdictChange,
  );
  onVerdictChangeRef.current = props.onVerdictChange;
  const isMountedRef: React.MutableRefObject<boolean> = useRef<boolean>(true);
  const focusRequestCounterRef: React.MutableRefObject<number> =
    useRef<number>(0);
  const inFlightFetchRef: React.MutableRefObject<{
    subjectKey: string;
    promise: Promise<void>;
  } | null> = useRef<{
    subjectKey: string;
    promise: Promise<void>;
  } | null>(null);
  const unsettledPollRef: React.MutableRefObject<{
    runId: string | null;
    responseCount: number;
    firstObservedAt: number | null;
  }> = useRef<{
    runId: string | null;
    responseCount: number;
    firstObservedAt: number | null;
  }>({
    runId: null,
    responseCount: 0,
    firstObservedAt: null,
  });

  /*
   * Update during render so a response from the previous route can never
   * commit between this render and the next effect.
   */
  activeSubjectKeyRef.current = subjectKey;

  /*
   * Whether the investigation recommends a fix in the code (the
   * FixFromIncident recipe): the Remediation step reads what came of it.
   */
  const [codeFixRecommendation, setCodeFixRecommendation] =
    useState<AIRunCodeFixRecommendation | null>(null);
  const [
    recommendationSettlementDeadlineAt,
    setRecommendationSettlementDeadlineAt,
  ] = useState<number | null>(null);
  /*
   * A finished investigation folds to its summary (block 43: "Investigation
   * would basically fold into one step"); the whole report is one press
   * away, and "View full report" in the page's header opens it.
   */
  const [isReportOpen, setIsReportOpen] = useState<boolean>(false);
  // What the report's toggle opens and closes.
  const reportRegionId: string = useId();
  /*
   * What the Remediation step read about this record (useAiCardFold): the
   * card folds into one line only when fixing did nothing for a reason the
   * project chose too. The step is handed how the card is drawn, and leaves
   * saying so to that line.
   */
  const aiCardFold: AiCardFoldWiring = useAiCardFold(subjectKey);

  // "Was this analysis correct?" human verdict state.
  const [humanVerdict, setHumanVerdict] = useState<string | null>(null);
  const [isSavingVerdict, setIsSavingVerdict] = useState<boolean>(false);
  const [verdictError, setVerdictError] = useState<string | null>(null);
  const [isChangingVerdict, setIsChangingVerdict] = useState<boolean>(false);
  /*
   * Guards the polled payload from clobbering the optimistic verdict while
   * a save is in flight; once the POST settles, the server value (returned
   * on every investigation payload) is the source of truth again.
   */
  const isSavingVerdictRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  useEffect(() => {
    isMountedRef.current = true;

    return () => {
      isMountedRef.current = false;
    };
  }, []);

  /*
   * This component can survive route changes while the subject id changes.
   * Clear subject-owned state before the next response arrives so actions,
   * verdicts, and reports from the previous subject are never displayed on
   * the new one. Incrementing the generation also invalidates any request
   * that was already in flight for the old route.
   */
  useEffect(() => {
    const isSubjectChange: boolean =
      previousSubjectKeyRef.current !== null &&
      previousSubjectKeyRef.current !== subjectKey;
    previousSubjectKeyRef.current = subjectKey;

    latestFetchRequestRef.current += 1;
    signatureRef.current = "";
    heldReadRef.current = null;
    loadedSubjectKeyRef.current = null;
    activeRunIdRef.current = null;
    isSavingVerdictRef.current = false;
    unsettledPollRef.current = {
      runId: null,
      responseCount: 0,
      firstObservedAt: null,
    };

    setRunStatus(null);
    setRunId(null);
    setErrorMessage(null);
    setNotInvestigatedReason(null);
    setWaitingInvestigation(null);
    setIsStartingInvestigation(false);
    setStartInvestigationError(null);
    setHasFetchError(false);
    setHasSuccessfulResponse(false);
    setIsRefreshing(false);
    setEvents([]);
    setHasEarlierEvents(false);
    setAnalysisMarkdown(null);
    setAnalysisTldr(null);
    setIsAnalysisPending(false);
    setEvidence([]);
    setReferences([]);
    setStats(null);
    setEvidenceFocusRequest(null);
    setHasLoadedOnce(false);
    setLoadedSubjectKey(null);
    setSupportsSettledPolling(false);
    setDiscoveryPollCount(0);
    setCodeFixRecommendation(null);
    setRecommendationSettlementDeadlineAt(null);
    setIsReportOpen(false);
    setHumanVerdict(null);
    setIsSavingVerdict(false);
    setVerdictError(null);
    setIsChangingVerdict(false);
    setIsOffSummaryOpen(false);
    setAskAiRequest(0);
    setConversationHasContent(false);

    if (isSubjectChange) {
      onStatusChangeRef.current?.(null);
    }
  }, [subjectKey]);

  const fetchData: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const requestId: number = latestFetchRequestRef.current + 1;
      latestFetchRequestRef.current = requestId;
      const requestedSubjectKey: string = subjectKey;
      const isLatestRequest: () => boolean = (): boolean => {
        return (
          isMountedRef.current &&
          requestId === latestFetchRequestRef.current &&
          requestedSubjectKey === activeSubjectKeyRef.current
        );
      };
      /*
       * What the card holds of this subject's run: the look asks only for
       * what changed since (#12430).
       */
      const heldRead: HeldRead | null =
        heldReadRef.current?.subjectKey === requestedSubjectKey
          ? heldReadRef.current
          : null;

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(
              APP_API_URL.toString() + `/ai-investigation/${subjectType}`,
            ),
            data: {
              [`${subjectType}Id`]: subjectIdString,
              ...(heldRead ? { held: getHeldInvestigationJson(heldRead) } : {}),
            },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (!isLatestRequest()) {
          return;
        }

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        const data: JSONObject = response.data as JSONObject;
        const runJson: JSONObject | null =
          (data["run"] as JSONObject | null) || null;
        const status: AIRunStatus | null =
          (runJson?.["status"] as AIRunStatus | undefined) || null;
        const nextRunId: string | null =
          (runJson?.["_id"] as string | undefined) || null;
        /*
         * Sent only what changed of the run the card holds: the events after
         * its newest, added to the ones it has, and - of a report it shows -
         * nothing, as the report is still the run's.
         */
        const holdsThisRun: boolean =
          heldRead !== null && heldRead.runId === nextRunId;
        const isSentEventsSince: boolean =
          typeof data["eventsAfterSequence"] === "number";
        const isSentReportUnchanged: boolean =
          data["isReportUnchanged"] === true;

        if (
          (isSentEventsSince && !holdsThisRun) ||
          (isSentReportUnchanged && (!holdsThisRun || !heldRead?.report))
        ) {
          // Not what the card holds: it reads the run whole on its next look.
          heldReadRef.current = null;
          return;
        }

        const sentEventsJson: Array<JSONObject> = ((data[
          "events"
        ] as JSONArray) || []) as Array<JSONObject>;
        const nextHeldEvents: HeldEvents =
          isSentEventsSince && heldRead
            ? addEventsSince({
                held: heldRead.events,
                eventsSince: sentEventsJson,
                maxEvents: MAX_INVESTIGATION_PANEL_EVENTS,
              })
            : {
                eventsJson: sentEventsJson,
                hasEarlierEvents: data["hasEarlierEvents"] === true,
              };
        const heldReport: HeldReport | null =
          isSentReportUnchanged && heldRead ? heldRead.report : null;
        const eventsJson: Array<JSONObject> = nextHeldEvents.eventsJson;
        const nextHasEarlierEvents: boolean = nextHeldEvents.hasEarlierEvents;
        /*
         * The run's latest event: past the read's cap, a run's newest
         * events are always as many, so their count no longer says that
         * a new one came in (issue #6489).
         */
        const lastEventId: string = String(
          eventsJson[eventsJson.length - 1]?.["_id"] || "",
        );
        const nextNotInvestigatedReason: InvestigationNotStartedReason | null =
          !runJson
            ? parseInvestigationNotStartedReason(data["notInvestigatedReason"])
            : null;
        // Only while no run exists: a run, once there, is what the card shows.
        const nextWaitingInvestigation: WaitingInvestigationState | null =
          !runJson
            ? parseWaitingInvestigation(data["waitingInvestigation"])
            : null;
        const verdictFromServer: string | null =
          (runJson?.["humanVerdict"] as string | undefined) || null;
        const rawRecommendationValue: unknown =
          runJson?.["codeFixRecommendation"];
        const rawCodeFixRecommendation: AIRunCodeFixRecommendation | null =
          rawRecommendationValue === AIRunCodeFixRecommendation.Pending ||
          rawRecommendationValue === AIRunCodeFixRecommendation.Recommended ||
          rawRecommendationValue === AIRunCodeFixRecommendation.NotRecommended
            ? rawRecommendationValue
            : null;
        const analysisFromServer: string =
          typeof data["analysisMarkdown"] === "string"
            ? (data["analysisMarkdown"] as string).trim()
            : "";
        const nextAnalysisMarkdown: string | null = heldReport
          ? heldReport.markdown
          : analysisFromServer || null;
        /*
         * Only meaningful next to the report it summarizes — an API replica
         * that predates the TL;DR simply omits the field. Rendered as text,
         * so no markdown/HTML from it can reach the DOM.
         */
        const tldrFromServer: string =
          typeof data["analysisTldr"] === "string"
            ? (data["analysisTldr"] as string).trim()
            : "";
        const nextAnalysisTldr: string | null = heldReport
          ? heldReport.tldr
          : nextAnalysisMarkdown
            ? tldrFromServer || null
            : null;
        const nextIsAnalysisPending: boolean =
          data["isAnalysisPending"] === true;
        /*
         * Evidence and references only describe the report they came with,
         * so neither outlives it.
         */
        const nextEvidence: Array<InvestigationEvidenceItem> = heldReport
          ? heldReport.evidence
          : nextAnalysisMarkdown
            ? parseInvestigationEvidence(data["evidence"])
            : [];
        const nextReferences: Array<InvestigationEventReference> = heldReport
          ? heldReport.references
          : nextAnalysisMarkdown
            ? parseInvestigationReferences(data["references"])
            : [];
        const nextToolCallCount: number =
          (runJson?.["toolCallCount"] as number | undefined) || 0;
        const nextTotalTokens: number =
          (runJson?.["totalTokens"] as number | undefined) || 0;
        const nextErrorMessage: string | null =
          (runJson?.["errorMessage"] as string | undefined) || null;
        const nextRunTimes: ActivityFeedRun | null = runJson
          ? readActivityFeedRun(runJson)
          : null;
        const nextMayTryAgain: boolean = data["mayTryAgain"] === true;
        const nextClusterAccess: Array<ClusterAccessNoticeRow> =
          parseClusterAccess(data["clusterAccess"]);
        const nextSupportsSettledPolling: boolean =
          Object.prototype.hasOwnProperty.call(data, "analysisMarkdown") ||
          Object.prototype.hasOwnProperty.call(data, "isAnalysisPending") ||
          Object.prototype.hasOwnProperty.call(data, "notInvestigatedReason");

        if (nextRunId !== activeRunIdRef.current) {
          activeRunIdRef.current = nextRunId;
          isSavingVerdictRef.current = false;
          unsettledPollRef.current = {
            runId: nextRunId,
            responseCount: 0,
            firstObservedAt: null,
          };
          // A new investigation's report starts folded, as the first did.
          setIsReportOpen(false);
          setIsSavingVerdict(false);
          setVerdictError(null);
          setIsChangingVerdict(false);
          // A chip from the previous run's report never opens this run's.
          setEvidenceFocusRequest(null);
        }

        let codeFixRecommendationFromServer: AIRunCodeFixRecommendation | null =
          rawCodeFixRecommendation;
        let settlementDeadlineAtFromServer: number | null = null;

        /*
         * Completed is persisted before the small code-fix classifier and
         * analysis post finish. During that bounded settlement window,
         * Pending (and a missing value from an older API replica) keeps the
         * panel polling but never exposes the action. A crashed/mixed-version
         * worker must not make every viewer poll forever, so both server age
         * and a local response cap fail closed after three minutes.
         */
        if (
          status === AIRunStatus.Completed &&
          (rawCodeFixRecommendation === null ||
            rawCodeFixRecommendation === AIRunCodeFixRecommendation.Pending)
        ) {
          const now: number = Date.now();
          const completedAtValue: unknown = runJson?.["completedAt"];
          const completedAtInMs: number =
            typeof completedAtValue === "string"
              ? Date.parse(completedAtValue)
              : Number.NaN;
          const pollState: {
            runId: string | null;
            responseCount: number;
            firstObservedAt: number | null;
          } = unsettledPollRef.current;
          const firstObservedAt: number = pollState.firstObservedAt ?? now;
          const localDeadlineAt: number =
            firstObservedAt + RECOMMENDATION_SETTLEMENT_MAX_AGE_MS;
          /*
           * Use the server completion time only when it is not ahead of the
           * browser. A client clock a few seconds behind must not suppress a
           * valid Pending -> Recommended transition. The first-observed local
           * deadline is always present, so failures and skew still terminate.
           */
          const serverDeadlineAt: number = Number.isFinite(completedAtInMs)
            ? completedAtInMs <= now
              ? completedAtInMs + RECOMMENDATION_SETTLEMENT_MAX_AGE_MS
              : localDeadlineAt
            : Number.NEGATIVE_INFINITY;
          /*
           * An explicit Pending value was authored by the upgraded server,
           * so its first-observed local window is authoritative. This avoids
           * a browser clock that is ahead of the server expiring a fresh
           * recommendation immediately. A missing value can be a genuinely
           * old legacy row, so retain the server-age cap for that case.
           */
          const settlementDeadlineAt: number =
            rawCodeFixRecommendation === AIRunCodeFixRecommendation.Pending
              ? localDeadlineAt
              : Math.min(localDeadlineAt, serverDeadlineAt);
          const withinResponseCap: boolean =
            pollState.runId === nextRunId &&
            pollState.responseCount < MAX_RECOMMENDATION_POLL_RESPONSES;
          const withinAgeCap: boolean = now < settlementDeadlineAt;

          if (withinAgeCap && withinResponseCap) {
            codeFixRecommendationFromServer =
              AIRunCodeFixRecommendation.Pending;
            settlementDeadlineAtFromServer = settlementDeadlineAt;
            unsettledPollRef.current = {
              runId: nextRunId,
              responseCount: pollState.responseCount + 1,
              firstObservedAt,
            };
          } else {
            codeFixRecommendationFromServer =
              rawCodeFixRecommendation === AIRunCodeFixRecommendation.Pending
                ? AIRunCodeFixRecommendation.NotRecommended
                : null;
          }
        }

        setRecommendationSettlementDeadlineAt(settlementDeadlineAtFromServer);

        /*
         * The report and recommendation can both arrive after the run first
         * becomes Completed. Include them in the signature so either
         * completion race produces the final render.
         */
        const signature: string = JSON.stringify([
          status,
          nextRunId,
          eventsJson.length,
          lastEventId,
          nextHasEarlierEvents,
          nextRunTimes,
          nextMayTryAgain,
          verdictFromServer,
          nextErrorMessage,
          nextToolCallCount,
          nextTotalTokens,
          nextAnalysisMarkdown,
          nextAnalysisTldr,
          nextIsAnalysisPending,
          codeFixRecommendationFromServer,
          nextEvidence,
          nextReferences,
          nextNotInvestigatedReason,
          nextWaitingInvestigation,
          /*
           * What the notice renders, not the raw rows: each row carries the
           * time it was evaluated and the Runner's latest heartbeat, which
           * change on every poll and would re-commit the whole panel.
           */
          getClusterAccessSignature(nextClusterAccess),
        ]);
        if (signature !== signatureRef.current) {
          signatureRef.current = signature;
          setRunStatus(status);
          setRunId(nextRunId);
          setRunTimes(nextRunTimes);
          setMayTryAgain(nextMayTryAgain);
          setNotInvestigatedReason(nextNotInvestigatedReason);
          setWaitingInvestigation(nextWaitingInvestigation);
          setCodeFixRecommendation(codeFixRecommendationFromServer);
          setErrorMessage(nextErrorMessage);
          setAnalysisMarkdown(nextAnalysisMarkdown);
          setAnalysisTldr(nextAnalysisTldr);
          setIsAnalysisPending(nextIsAnalysisPending);
          setEvidence(nextEvidence);
          setReferences(nextReferences);
          setClusterAccess(nextClusterAccess);
          if (!isSavingVerdictRef.current) {
            setHumanVerdict(verdictFromServer);
          }
          setEvents(AIRunEvent.fromJSONArray(eventsJson, AIRunEvent));
          setHasEarlierEvents(nextHasEarlierEvents);
          setStats(
            runJson
              ? {
                  toolCallCount: nextToolCallCount,
                  totalTokens: nextTotalTokens,
                }
              : null,
          );
        }

        // What the next look tells the server the card holds.
        heldReadRef.current =
          nextRunId && status
            ? {
                subjectKey: requestedSubjectKey,
                runId: nextRunId,
                runStatus: status,
                events: nextHeldEvents,
                report:
                  status === AIRunStatus.Completed && nextAnalysisMarkdown
                    ? {
                        markdown: nextAnalysisMarkdown,
                        tldr: nextAnalysisTldr,
                        evidence: nextEvidence,
                        references: nextReferences,
                      }
                    : null,
              }
            : null;

        loadedSubjectKeyRef.current = requestedSubjectKey;
        setLoadedSubjectKey(requestedSubjectKey);
        setSupportsSettledPolling(nextSupportsSettledPolling);
        setHasLoadedOnce(true);
        setHasFetchError(false);
        setHasSuccessfulResponse(true);
      } catch {
        if (!isLatestRequest()) {
          return;
        }

        // Keep a known run or explanation through transient failures.
        if (loadedSubjectKeyRef.current !== requestedSubjectKey) {
          setRunStatus(null);
        }
        loadedSubjectKeyRef.current = requestedSubjectKey;
        setLoadedSubjectKey(requestedSubjectKey);
        setHasLoadedOnce(true);
        setHasFetchError(true);
      }
    }, [subjectIdString, subjectKey, subjectType]);

  /*
   * Effects can change cadence while a request is still unresolved (for
   * example, when the recommendation deadline expires). Reuse that request
   * for the same subject so an effect restart cannot overlap it. A route
   * change is allowed to start the new subject immediately; stale-response
   * guards keep the old subject from committing later.
   */
  const fetchDataSequentially: () => Promise<void> = useCallback(() => {
    const inFlightFetch: {
      subjectKey: string;
      promise: Promise<void>;
    } | null = inFlightFetchRef.current;

    if (inFlightFetch?.subjectKey === subjectKey) {
      return inFlightFetch.promise;
    }

    const promise: Promise<void> = fetchData().finally(() => {
      if (inFlightFetchRef.current?.promise === promise) {
        inFlightFetchRef.current = null;
      }
    });
    inFlightFetchRef.current = { subjectKey, promise };
    return promise;
  }, [fetchData, subjectKey]);

  /*
   * The first read of a subject: now, or - in a tab that is hidden - once
   * it is shown (InvestigationPolling).
   */
  const readSubject: () => void = useCallback((): void => {
    fetchDataSequentially().catch(() => {
      // handled inside fetchData
    });
  }, [fetchDataSequentially]);

  useReadWhenShown(readSubject);

  useEffect(() => {
    if (hasLoadedOnce && loadedSubjectKey === subjectKey) {
      onStatusChangeRef.current?.(runStatus);
    }
  }, [hasLoadedOnce, loadedSubjectKey, runStatus, subjectKey]);

  /*
   * Request ids only ever grow, even across a reset to null, so a request
   * can never be mistaken for one the details already handled.
   */
  const focusCitation: (citationId: string) => void = useCallback(
    (citationId: string): void => {
      focusRequestCounterRef.current += 1;
      setEvidenceFocusRequest({
        citationId,
        requestId: focusRequestCounterRef.current,
      });
    },
    [],
  );

  /*
   * Human verdict on a completed analysis ("Was this analysis correct?").
   * Optimistic — the pill renders immediately; a failed POST rolls the
   * verdict back and shows the error inline. Idempotent overwrite on the
   * server, so changing a verdict is the same call.
   */
  const submitVerdict: (verdict: InvestigationVerdict) => Promise<void> =
    useCallback(
      async (verdict: InvestigationVerdict): Promise<void> => {
        const requestedSubjectKey: string = subjectKey;
        const requestedRunId: string | null = runId;
        const previousVerdict: string | null = humanVerdict;
        const isCurrentRun: () => boolean = (): boolean => {
          return (
            isMountedRef.current &&
            requestedSubjectKey === activeSubjectKeyRef.current &&
            requestedRunId === activeRunIdRef.current
          );
        };

        if (!requestedRunId) {
          setVerdictError("The investigation run could not be identified.");
          return;
        }

        setIsSavingVerdict(true);
        isSavingVerdictRef.current = true;
        setVerdictError(null);
        setHumanVerdict(verdict);
        setIsChangingVerdict(false);

        try {
          const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
            await API.post<JSONObject>({
              url: URL.fromString(
                APP_API_URL.toString() + "/ai-investigation/verdict",
              ),
              data: {
                subjectType,
                subjectId: subjectIdString,
                investigationRunId: requestedRunId,
                verdict: verdict,
              },
              headers: ModelAPI.getCommonHeaders(),
            });

          if (response instanceof HTTPErrorResponse) {
            throw response;
          }

          if (!isCurrentRun()) {
            return;
          }

          /*
           * Any GET that started before this mutation carries the old verdict.
           * Invalidate it before releasing the optimistic-state guard.
           */
          latestFetchRequestRef.current += 1;
        } catch (err) {
          if (!isCurrentRun()) {
            return;
          }

          // Roll back the optimistic update.
          setHumanVerdict(previousVerdict);
          setVerdictError(API.getFriendlyMessage(err));
        }

        if (isCurrentRun()) {
          setIsSavingVerdict(false);
          isSavingVerdictRef.current = false;
        }
      },
      [humanVerdict, runId, subjectIdString, subjectKey, subjectType],
    );

  const isRunning: boolean = runStatus === AIRunStatus.Running;
  const isQueued: boolean = runStatus === AIRunStatus.Queued;
  /*
   * An attempt failed and the run waits to try again (issue #6438): when,
   * or null for a run that waits for a worker.
   */
  const retryAt: Date | null =
    isQueued &&
    runTimes?.retryAt &&
    OneUptimeDate.isInTheFuture(runTimes.retryAt)
      ? OneUptimeDate.fromString(runTimes.retryAt)
      : null;
  // Poll while the run can still make progress (queued runs get claimed).
  const isActive: boolean = isRunning || isQueued;
  /*
   * Pending is an explicit, bounded lifecycle state for a newly completed
   * analysis whose code-fix classifier/post has not settled yet.
   */
  const isCodeFixRecommendationPending: boolean =
    runStatus === AIRunStatus.Completed &&
    codeFixRecommendation === AIRunCodeFixRecommendation.Pending;
  /*
   * A run is marked Completed just before its report is posted to the feed.
   * Both post-run states are bounded, so neither can poll forever after a
   * failed or empty post-analysis step.
   */
  const shouldPoll: boolean =
    isActive || isAnalysisPending || isCodeFixRecommendationPending;
  /*
   * Active/finalizing runs and the first few no-run discovery checks keep
   * the fast live cadence; after that, a much quieter watch, so a new
   * investigation launched elsewhere appears without a page refresh - but
   * none on a resolved record, and nothing while the tab is hidden
   * (InvestigationPolling).
   */
  const pollIntervalInMs: number | null = getInvestigationPollIntervalInMs({
    hasLoaded: hasLoadedOnce && loadedSubjectKey === subjectKey,
    isRunInProgress: shouldPoll,
    hasRun: runStatus !== null,
    discoveryPollCount,
    supportsSettledPolling,
    isRecordResolved: props.isRecordResolved === true,
  });

  /*
   * One look. A look that found no run counts towards the quick ones; the
   * next is never started before this one has settled, so a slow
   * deployment cannot invalidate every in-flight response.
   */
  const pollInvestigation: () => Promise<void> =
    useCallback((): Promise<void> => {
      const polledSubjectKey: string = subjectKey;
      const isLookingForRun: boolean = activeRunIdRef.current === null;

      return fetchDataSequentially()
        .catch(() => {
          // handled inside fetchData
        })
        .then(() => {
          if (
            isLookingForRun &&
            isMountedRef.current &&
            activeSubjectKeyRef.current === polledSubjectKey &&
            activeRunIdRef.current === null
          ) {
            setDiscoveryPollCount((count: number): number => {
              return Math.min(count + 1, MAX_DISCOVERY_POLLS);
            });
          }
        });
    }, [fetchDataSequentially, subjectKey]);

  useVisibilityAwareInterval(pollInvestigation, pollIntervalInMs);

  /*
   * The deadline is independent of HTTP success. It stops a Pending panel
   * even when every request fails or one request never resolves; sequential
   * polling above also guarantees that a slow request cannot create a request
   * storm. Recommendation stays fail-closed and no error banner is shown.
   */
  useEffect(() => {
    if (
      !isCodeFixRecommendationPending ||
      recommendationSettlementDeadlineAt === null
    ) {
      return;
    }

    const timeout: ReturnType<typeof setTimeout> = setTimeout(
      () => {
        setCodeFixRecommendation(AIRunCodeFixRecommendation.NotRecommended);
        setRecommendationSettlementDeadlineAt(null);
      },
      Math.max(0, recommendationSettlementDeadlineAt - Date.now()),
    );

    return () => {
      clearTimeout(timeout);
    };
  }, [isCodeFixRecommendationPending, recommendationSettlementDeadlineAt]);

  /*
   * The report's presence proves the matching RootCause feed item exists.
   * Notify the host exactly once so an already-mounted incident/alert feed
   * can refresh at the correct side of the completion race.
   */
  useEffect(() => {
    if (
      loadedSubjectKey !== subjectKey ||
      runStatus !== AIRunStatus.Completed ||
      !analysisMarkdown ||
      !runId
    ) {
      return;
    }

    const notificationKey: string = `${subjectKey}:${runId}`;

    if (notifiedAnalysisRef.current.has(notificationKey)) {
      return;
    }

    notifiedAnalysisRef.current.add(notificationKey);
    props.onAnalysisAvailable?.(runId);
  }, [
    analysisMarkdown,
    loadedSubjectKey,
    props.onAnalysisAvailable,
    runId,
    runStatus,
    subjectKey,
  ]);

  /*
   * Parsed once per report so the sections, the header summary and the
   * usage strip's model name all read the same structure.
   */
  const parsedReport: ParsedInvestigationReport | null =
    useMemo((): ParsedInvestigationReport | null => {
      return analysisMarkdown
        ? parseInvestigationReport(analysisMarkdown)
        : null;
    }, [analysisMarkdown]);

  const isShowingReport: boolean =
    loadedSubjectKey === subjectKey &&
    runStatus === AIRunStatus.Completed &&
    Boolean(analysisMarkdown);
  const reportSummary: string | null = isShowingReport
    ? getInvestigationReportSummaryText({
        analysisTldr,
        report: parsedReport,
      })
    : null;

  /*
   * The verdict goes with the summary it judges, so it is only reported
   * while the report is on screen. It is the control's own value, so a
   * rating shows in the header at once and a failed save takes it back out.
   */
  const reportVerdict: AIRunHumanVerdict | null = isShowingReport
    ? getAIInvestigationVerdict(humanVerdict)
    : null;

  // The answer about this subject's run has arrived.
  const isInvestigationLoaded: boolean =
    hasLoadedOnce && loadedSubjectKey === subjectKey;

  // The host shows both in the event header.
  useReportToHost<string | null>(
    subjectKey,
    reportSummary,
    onReportSummaryChangeRef,
    isInvestigationLoaded,
  );
  useReportToHost<AIRunHumanVerdict | null>(
    subjectKey,
    reportVerdict,
    onVerdictChangeRef,
    isInvestigationLoaded,
  );

  /*
   * Not investigated for a reason the project chose (AiOffSummaryData):
   * the card is one line when fixing did nothing for one either.
   */
  const offReason: InvestigationNotStartedReason | null =
    isInvestigationLoaded &&
    !runStatus &&
    !waitingInvestigation &&
    isAiOffInvestigationReason(notInvestigatedReason)
      ? notInvestigatedReason
      : null;
  /*
   * What the Remediation step (the card's second step) read: whether fixing
   * did anything with this record, or why not.
   */
  const remediationState: RemediationFoldState = aiCardFold.remediationState;
  /*
   * The record's switches as they are now, which the line's title and steps
   * say (is on now, was off): read as soon as the card may fold - beside the
   * Remediation step's own read - and only then, since most cards never do.
   */
  const laneSwitches: AiLaneSwitchRead = useAiLaneSwitchStates({
    subjectType,
    isEnabled: canAiCardFold({
      offReason,
      remediation: remediationState,
    }),
  });
  const cardFold: AiCardFold = getAiCardFold({
    isInvestigationLoaded,
    offReason,
    remediation: remediationState,
    areSwitchesRead: laneSwitches.isRead,
    /*
     * The fixing switch is on now for an open record it stopped: the card
     * is whole, and its Remediation step offers Try again.
     */
    isFixingDecidableAgain: isFixingDecidableAgainNow({
      remediation: remediationState,
      isAiOn: isAiOffered,
      switches: laneSwitches.states,
      isRecordResolved: Boolean(props.isRecordResolved),
    }),
  });
  const isFolded: boolean = cardFold === "folded";
  /*
   * The card is still asking whether this subject has a run - or, with no
   * run for a reason the project chose, still waiting to know whether
   * fixing did anything, and what is on now. Until then it cannot tell
   * whether it is one line or the whole card, and draws its checking state
   * rather than one and then the other.
   */
  const isCheckingStatus: boolean = cardFold === "checking";
  const hasRun: boolean = !isCheckingStatus && Boolean(runStatus);
  // No run yet because an investigation rule waits: the card says until when.
  const isWaiting: boolean =
    !hasRun && !isCheckingStatus && Boolean(waitingInvestigation);

  /*
   * "View full report" in the page's header opens the report it jumps to
   * (scrollToAIInvestigationPanel announces it).
   */
  useEffect(() => {
    const openReport: () => void = (): void => {
      setIsReportOpen(true);
    };

    window.addEventListener(AI_INVESTIGATION_OPEN_REPORT_EVENT, openReport);

    return () => {
      window.removeEventListener(
        AI_INVESTIGATION_OPEN_REPORT_EVENT,
        openReport,
      );
    };
  }, []);

  const offSummary: AiOffSummaryCopy | null =
    isFolded && offReason && remediationState?.kind === "off"
      ? getAiOffSummary({
          subjectType,
          reason: offReason,
          remediationReason: remediationState.reason,
          ruleName: remediationState.ruleName,
          isAiOn: isAiOffered,
          switches: laneSwitches.states,
          translator,
        })
      : null;

  /*
   * The conversation, while the card is one line: folded into the line's
   * Ask OneUptime AI until it has something in it or the reader asks for
   * it, and offered there only while AI is on - with AI off for the
   * project, OneUptime AI would refuse the question.
   */
  const conversationFold: InvestigationConversationFold | undefined = isFolded
    ? {
        askRequest: askAiRequest,
        onHasContentChange: setConversationHasContent,
      }
    : undefined;
  const isAskAiOnLine: boolean =
    Boolean(props.renderConversation) &&
    isAiOffered &&
    askAiRequest === 0 &&
    !conversationHasContent;

  /*
   * Try again (issue #6438): start the investigation again after it did
   * not finish. The server queues a new run, which the card reads from
   * then on; a refusal is thrown for the button to show.
   */
  const tryAgainInvestigation: () => Promise<void> =
    async (): Promise<void> => {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(
            APP_API_URL.toString() + "/ai-investigation/try-again",
          ),
          data: { subjectType, subjectId: subjectIdString },
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      await fetchDataSequentially();
    };

  /*
   * Investigate now: start the investigation the rule makes wait, at once.
   * The server checks who may (the one who may change the record); the run
   * it queues appears on the next read, and a refusal says why.
   */
  const startInvestigationNow: () => void = (): void => {
    const startedForSubjectKey: string = subjectKey;

    setIsStartingInvestigation(true);
    setStartInvestigationError(null);

    API.post<JSONObject>({
      url: URL.fromString(
        APP_API_URL.toString() + "/ai-investigation/investigate-now",
      ),
      data: { subjectType, subjectId: subjectIdString },
      headers: ModelAPI.getCommonHeaders(),
    })
      .then((response: HTTPResponse<JSONObject> | HTTPErrorResponse) => {
        if (response instanceof HTTPErrorResponse) {
          throw response;
        }
      })
      .catch((err: unknown) => {
        if (
          isMountedRef.current &&
          activeSubjectKeyRef.current === startedForSubjectKey
        ) {
          /*
           * The server's refusal, in the reader's language: by the code
           * beside its message, or by the message (describeAiRunRefusal).
           */
          const refusal: string = API.getFriendlyMessage(err);

          setStartInvestigationError(
            (refusal &&
              describeAiRunRefusal(
                refusal,
                translator,
                err instanceof HTTPErrorResponse
                  ? readAiRunRefusalCode(err.data)
                  : null,
              )) ||
              translator.translateText(INVESTIGATE_NOW_FAILED) ||
              INVESTIGATE_NOW_FAILED,
          );
        }
      })
      .finally(() => {
        if (
          !isMountedRef.current ||
          activeSubjectKeyRef.current !== startedForSubjectKey
        ) {
          return;
        }

        setIsStartingInvestigation(false);
        // Started or not, the card reads where it stands now.
        fetchDataSequentially()
          .catch(() => {
            // handled inside fetchData
          })
          .finally(() => {
            if (
              isMountedRef.current &&
              activeSubjectKeyRef.current === startedForSubjectKey
            ) {
              setInvestigateNowAnswerCount((count: number): number => {
                return count + 1;
              });
            }
          });
      });
  };

  /*
   * Once Investigate now has its answer, the keyboard stays on the step, as
   * it does after the Remediation step's Try again. The button is locked
   * while it works, which takes the focus off it, and a run that started
   * takes the button away altogether: the focus fell to the top of the
   * page, and a screen reader said nothing of what changed. It goes back to
   * Investigate now while it is offered (a refusal, under it), else to the
   * step's title, so the run's progress is read from there. A reader who
   * has moved on meanwhile keeps their place.
   */
  useEffect(() => {
    if (investigateNowAnswerCount === 0) {
      return;
    }

    const active: Element | null = document.activeElement;

    if (active && active !== document.body) {
      return;
    }

    const button: HTMLElement | null = document.getElementById(
      investigateNowButtonId,
    );

    if (button) {
      button.focus();
      return;
    }

    investigationHeadingRef.current?.focus();
  }, [investigateNowAnswerCount, investigateNowButtonId]);

  const refreshStatus: () => void = (): void => {
    setIsRefreshing(true);
    const refresh: Promise<void> = fetchDataSequentially();
    const requestId: number = latestFetchRequestRef.current;
    refresh
      .catch(() => {
        // handled inside fetchData
      })
      .finally(() => {
        if (
          isMountedRef.current &&
          activeSubjectKeyRef.current === subjectKey &&
          latestFetchRequestRef.current === requestId
        ) {
          setIsRefreshing(false);
        }
      });
  };

  interface StatusMeta {
    /*
     * Short, because it sits beside the card's title: "AI Investigation ·
     * Completed" says in two words what "AI Investigation · Investigation
     * complete" said in four, and a long label pushed the description onto
     * a second line.
     */
    text: string;
    indicator: InvestigationStatusIndicator;
  }

  let statusMeta: StatusMeta = {
    text: "Did not finish",
    indicator: "failed",
  };
  let isFailed: boolean = true;

  if (isWaiting) {
    statusMeta = { text: INVESTIGATION_WAITING_STATUS, indicator: "waiting" };
    isFailed = false;
  } else if (!hasRun) {
    statusMeta = getInvestigationNotStartedStatus({
      isLoading: isCheckingStatus,
      hasError: hasFetchError,
      hasSuccessfulResponse,
    });
    isFailed = false;
  } else if (runStatus === AIRunStatus.Running) {
    statusMeta = { text: "Investigating…", indicator: "live" };
    isFailed = false;
  } else if (retryAt) {
    /*
     * An attempt failed, and the next one waits (issue #6438): nothing
     * moves until its time, so the mark is the calm clock, not the pulse.
     */
    statusMeta = { text: "Trying again soon", indicator: "waiting" };
    isFailed = false;
  } else if (runStatus === AIRunStatus.Queued) {
    statusMeta = { text: "Queued", indicator: "live" };
    isFailed = false;
  } else if (runStatus === AIRunStatus.Completed) {
    statusMeta = !supportsSettledPolling
      ? { text: "Completed", indicator: "done" }
      : isAnalysisPending
        ? { text: "Preparing report…", indicator: "live" }
        : analysisMarkdown
          ? { text: "Completed", indicator: "done" }
          : { text: "No report", indicator: "attention" };
    isFailed = false;
  }

  /*
   * The investigation recommends a fix in the code: the Remediation step
   * reads what came of it - a pull request OneUptime AI opened on its own,
   * or why it did not - and offers to open it. It was a row of the
   * investigation's own ("Act on this investigation"), but a pull request
   * is a fix, so it is told with the fixes. The pull request is written
   * from the report, so only once there is one (the button was disabled
   * without it).
   */
  const isCodeFixRecommended: boolean =
    isShowingReport &&
    codeFixRecommendation === AIRunCodeFixRecommendation.Recommended;
  /*
   * A verdict judges the report on screen, so the rating row only exists
   * beside one. While the report is still being prepared, or when the run
   * finished without one, there is nothing to rate; the row used to stay
   * there with both answers disabled. The header drops its verdict on the
   * same terms (reportVerdict above). The report folds to its summary, and
   * the question waits with the rest of it, where it has been read.
   */
  const canRateInvestigation: boolean = isShowingReport;
  // With a report on screen, the only lock left is a save in flight.
  const isVerdictLocked: boolean = isSavingVerdict;
  const isConfirmed: boolean = humanVerdict === "Confirmed";
  /*
   * Ask the feed whether it will draw anything rather than counting events:
   * several event types only close a step an earlier event opened, so a run
   * can carry events yet render no steps, and a raw count would promise
   * steps that never appear.
   */
  const hasActivity: boolean = hasRenderableActivity(events);

  /*
   * What the run's kubectl calls did — ran (and whether kubectl succeeded)
   * or never ran — for the notice and the usage line, which count kubectl
   * apart from telemetry queries.
   */
  const kubectlActivity: KubectlActivitySummary =
    summarizeKubectlActivity(events);

  /*
   * The model name only comes from the report's own footer, so it is shown
   * only next to a report.
   */
  const modelName: string | undefined = analysisMarkdown
    ? parsedReport?.footer?.modelName
    : undefined;

  /*
   * What stood in the way when the investigation could not tell the cause
   * for lack of logs, as the run recorded it (InvestigationStalled): said
   * under the report, with the way forward.
   */
  const logStall: ReturnType<typeof getInvestigationLogStall> =
    analysisMarkdown && parsedReport ? getInvestigationLogStall(events) : null;

  /*
   * Who and what it hurts, in numbers, as the run recorded them
   * (InvestigationImpact): drawn under the folded step's summary. Only
   * next to the report they measured, as the TL;DR is.
   */
  const impactNumbers: InvestigationImpactNumbers | null =
    analysisMarkdown && parsedReport
      ? getInvestigationImpactNumbers(events)
      : null;

  const investigationStage: AIInvestigationStage = getAIInvestigationStage({
    isChecking: isCheckingStatus,
    runStatus,
    hasReport: Boolean(analysisMarkdown),
    isReportPending: isAnalysisPending,
  });

  /*
   * "Was this analysis correct?": a quiet human verdict on the analysis,
   * at the end of the open report, where it has been read. The server
   * returns `humanVerdict` on every investigation payload, so the state
   * survives polling refreshes; the buttons update optimistically. The two
   * choices sit in one segmented control so they read as a single question
   * with two answers rather than two unrelated actions, and the prompt
   * collapses to a pill once answered.
   */
  const verdictRow: ReactElement = canRateInvestigation ? (
    <div
      data-testid="investigation-actions"
      className="border-t border-gray-200 pt-5"
    >
      <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3">
        <div className="min-w-[12rem] flex-1">
          <h3 className="text-sm font-semibold text-gray-900">
            {translator.translateText(VERDICT_QUESTION)}
          </h3>
          <p className="mt-1 text-xs leading-5 text-gray-500">
            {translator.translateText(
              "Your verdict helps measure OneUptime AI's public accuracy.",
            )}
          </p>
        </div>

        {/*
          On a phone the two answers share the row's width, half each: side
          by side at their own width they reached past a 320px card.
        */}
        <div className="w-full max-w-full sm:w-auto">
          {humanVerdict && !isChangingVerdict ? (
            <div className="flex flex-wrap items-center gap-2">
              <Pill
                text={
                  isConfirmed
                    ? "You confirmed this analysis"
                    : "You rejected this analysis"
                }
                tone={isConfirmed ? PillTone.Success : PillTone.Danger}
                icon={isConfirmed ? IconProp.Check : IconProp.Close}
              />
              {verdictLockReason ? (
                <></>
              ) : (
                <button
                  type="button"
                  className="rounded-md px-2 py-1 text-xs font-medium text-gray-500 underline-offset-2 hover:bg-gray-100 hover:text-gray-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  onClick={() => {
                    setIsChangingVerdict(true);
                  }}
                >
                  {translator.translateText("Change")}
                </button>
              )}
            </div>
          ) : verdictLockReason ? (
            <RemediationFixLock
              reason={verdictLockReason}
              testId="investigation-verdict-locked"
            />
          ) : (
            <div
              role="group"
              aria-label={translator.translateText(VERDICT_QUESTION)}
              className="flex w-full items-center rounded-lg border border-gray-300 bg-white p-0.5 shadow-sm sm:inline-flex sm:w-auto"
            >
              <button
                type="button"
                disabled={isVerdictLocked}
                className={`inline-flex min-w-0 flex-1 items-center justify-center gap-1.5 rounded-md px-2.5 py-1.5 text-sm font-medium text-gray-600 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 sm:flex-none sm:px-3 ${getHandDrawnButtonStateClassName(
                  {
                    isLocked: isVerdictLocked,
                    hoverClassName: "hover:bg-green-50 hover:text-green-700",
                  },
                )}`}
                onClick={() => {
                  submitVerdict("Confirmed").catch(() => {
                    // handled inside submitVerdict
                  });
                }}
              >
                <Icon icon={IconProp.Check} className="h-4 w-4" />
                {translator.translateText("Confirmed")}
              </button>
              <span
                aria-hidden="true"
                className="mx-0.5 h-5 w-px flex-shrink-0 bg-gray-200"
              />
              <button
                type="button"
                disabled={isVerdictLocked}
                className={`inline-flex min-w-0 flex-1 items-center justify-center gap-1.5 rounded-md px-2.5 py-1.5 text-sm font-medium text-gray-600 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 sm:flex-none sm:px-3 ${getHandDrawnButtonStateClassName(
                  {
                    isLocked: isVerdictLocked,
                    hoverClassName: "hover:bg-rose-50 hover:text-rose-700",
                  },
                )}`}
                onClick={() => {
                  submitVerdict("Rejected").catch(() => {
                    // handled inside submitVerdict
                  });
                }}
              >
                <Icon icon={IconProp.Close} className="h-4 w-4" />
                {translator.translateText("Rejected")}
              </button>
            </div>
          )}
        </div>
      </div>

      {verdictError ? (
        <div className="mt-3">
          <InvestigationNotice
            role="alert"
            testId="investigation-verdict-error"
            indicator={noticeFailedIcon}
            title="Could not save your verdict"
          >
            {translator.translateText(verdictError)}
          </InvestigationNotice>
        </div>
      ) : (
        <></>
      )}
    </div>
  ) : (
    <></>
  );

  /*
   * The investigation could not tell the cause for lack of logs: what stood
   * in its way, and the way forward - under the summary too, since it is
   * something to act on.
   */
  const logStallNotice: ReactElement = logStall ? (
    <InvestigationLogStallNotice stall={logStall} subjectType={subjectType} />
  ) : (
    <></>
  );

  /*
   * A report folds to its summary. One with nothing to fold to - neither a
   * TL;DR nor a Summary of its own, as an older report may be - is shown
   * whole: a fold that hid all of it would leave only a button.
   */
  const canFoldReport: boolean = Boolean(reportSummary);
  const isFullReportShown: boolean = isReportOpen || !canFoldReport;

  /*
   * A report shown whole for want of a summary stays whole when a later
   * poll brings one: the reader is not folded out of what they are
   * reading. A new run, or another record, starts folded again.
   */
  const isWholeForWantOfSummary: boolean =
    isShowingReport && Boolean(parsedReport) && !canFoldReport;
  useEffect(() => {
    if (isWholeForWantOfSummary) {
      setIsReportOpen(true);
    }
  }, [isWholeForWantOfSummary, runId, subjectKey]);

  // Shows the whole report, or folds it back to its summary.
  const reportToggle: ReactElement = canFoldReport ? (
    <button
      type="button"
      data-testid="investigation-report-toggle"
      aria-expanded={isFullReportShown}
      aria-controls={reportRegionId}
      onClick={() => {
        setIsReportOpen(!isFullReportShown);
      }}
      className="inline-flex items-center gap-1 rounded text-sm font-medium text-indigo-600 hover:text-indigo-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2"
    >
      <span>
        {translator.translateText(
          isFullReportShown ? HIDE_FULL_REPORT : SHOW_FULL_REPORT,
        )}
      </span>
      <Icon
        icon={isFullReportShown ? IconProp.ChevronUp : IconProp.ChevronDown}
        className="h-4 w-4 flex-shrink-0"
      />
    </button>
  ) : (
    <></>
  );

  /*
   * The investigation step's body: why nothing ran, the wait, the live
   * steps, or - once it is done - its report, folded to its summary with
   * the rest one press away (block 43: "Investigation would basically fold
   * into one step").
   */
  const renderInvestigationBody: () => ReactElement = (): ReactElement => {
    if (isWaiting && waitingInvestigation) {
      return (
        <InvestigationWaiting
          subjectType={subjectType}
          waiting={waitingInvestigation}
          onStartNow={startInvestigationNow}
          isStarting={isStartingInvestigation}
          startError={startInvestigationError}
          startNowButtonId={investigateNowButtonId}
        />
      );
    }

    if (!hasRun) {
      return (
        <InvestigationNotStarted
          subjectType={subjectType}
          reason={isCheckingStatus ? null : notInvestigatedReason}
          isLoading={isCheckingStatus}
          hasError={!isCheckingStatus && hasFetchError}
          hasSuccessfulResponse={!isCheckingStatus && hasSuccessfulResponse}
          isRefreshing={isRefreshing}
          onRefresh={refreshStatus}
        />
      );
    }

    if (runStatus === AIRunStatus.Completed) {
      /*
       * One run finished, with or without a report: the same slots in the
       * same order whatever it holds, so the run's details keep their state
       * (open, on which tab) when a report comes or goes on a later poll.
       */
      const report: ParsedInvestigationReport | null =
        analysisMarkdown && parsedReport ? parsedReport : null;
      const isFoldedToSummary: boolean = Boolean(report) && !isFullReportShown;
      const isReportDrawn: boolean = Boolean(report) && isFullReportShown;

      return (
        <div
          id={reportRegionId}
          data-testid={
            !report
              ? "investigation-report-none"
              : isFullReportShown
                ? "investigation-report-open"
                : "investigation-report-folded"
          }
          className="space-y-6"
        >
          {/*
            Folded, the answer comes first: the AI-written TL;DR, set larger,
            or the report's own Summary when there is none. Plain text, never
            markdown, like the event header's, in its own reading direction
            (dir="auto"): the AI's words are in whatever language it wrote.
          */}
          {/*
            Under it, who and what it hurts, in short numbers: the users
            (or sessions, or requests), the services and the SLOs - the full
            report's Impact section, folded to what it counted.
          */}
          {isFoldedToSummary && reportSummary ? (
            <div className="space-y-2">
              <p
                data-testid="investigation-report-summary"
                dir="auto"
                className={
                  analysisTldr
                    ? "break-words text-base font-semibold leading-7 text-gray-900"
                    : "break-words text-sm leading-6 text-gray-700"
                }
              >
                {reportSummary}
              </p>
              {impactNumbers ? (
                <InvestigationFoldedImpact numbers={impactNumbers} />
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}

          {isReportDrawn && report && analysisMarkdown ? (
            <InvestigationReportView
              analysisMarkdown={analysisMarkdown}
              report={report}
              analysisTldr={analysisTldr}
              evidence={evidence}
              references={references}
              subjectType={subjectType}
              onCitationActivate={focusCitation}
            />
          ) : (
            <></>
          )}

          {!report && isAnalysisPending ? (
            <InvestigationNotice
              role="status"
              indicator={
                <span className="h-4 w-4 flex-shrink-0 rounded-full border-2 border-indigo-200 border-t-indigo-600 motion-safe:animate-spin" />
              }
              title="Preparing the final report"
            >
              {translator.translateText(
                "The investigation is complete. OneUptime AI is organizing the findings and evidence.",
              )}
            </InvestigationNotice>
          ) : (
            <></>
          )}

          {!report && !isAnalysisPending ? (
            <InvestigationNotice
              indicator={
                <Icon
                  icon={IconProp.Info}
                  className="h-4 w-4 flex-shrink-0 text-amber-500"
                />
              }
              title="No investigation report was published."
            >
              {hasActivity
                ? translator.translateText(
                    "The run finished without a final analysis. Its steps are under Investigation activity below.",
                  )
                : translator.translateText(
                    "The run finished without a final analysis.",
                  )}
            </InvestigationNotice>
          ) : (
            <></>
          )}

          {/*
            The investigation could not tell the cause for lack of logs:
            what stood in its way, and the way forward - folded or not, since
            it is something to act on.
          */}
          {logStallNotice}

          {/*
            How the run reached the clusters, and whether it can now: context
            for trusting the report, so it follows it. Evidence, activity and
            usage share one collapsed section: the report above is the
            answer, this is its working. Evidence only ever describes the
            report it came with. Both wait with the report while it is folded.
          */}
          {!isFoldedToSummary ? (
            <ClusterAccessNotice
              clusterAccess={clusterAccess}
              isRunFinished={true}
              kubectlActivity={kubectlActivity}
            />
          ) : (
            <></>
          )}

          {!isFoldedToSummary ? (
            <InvestigationRunDetails
              evidence={report ? evidence : []}
              legacyEntries={report ? report.evidenceChecked : []}
              events={events}
              usage={stats}
              kubectlActivity={kubectlActivity}
              modelName={modelName}
              subjectType={subjectType}
              subjectId={subjectIdString}
              runId={runId}
              focusRequest={evidenceFocusRequest}
              run={runTimes}
            />
          ) : (
            <></>
          )}

          {isReportDrawn ? verdictRow : <></>}

          {report ? reportToggle : <></>}
        </div>
      );
    }

    /*
     * Before the report exists the reasoning trail IS the content: a
     * heading that says what is happening in plain words, the steps under
     * it, and, once the run has stopped, what it ran. The step's pill
     * pulses while the run can still move, so the trail needs no frame or
     * progress bar of its own.
     */
    return (
      <section
        aria-label={translator.translateText(
          isFailed ? "Investigation activity" : "Live investigation",
        )}
        className="space-y-4"
      >
        <div>
          <h3 className="text-sm font-semibold text-gray-900">
            {/*
              Between attempts nothing is investigating: the heading says
              what comes next, as the pill's clock does (issue #6438).
            */}
            {translator.translateText(
              isFailed
                ? "What the investigation got through"
                : retryAt
                  ? "OneUptime AI will try again"
                  : isFollowUpCheckRun(events)
                    ? "OneUptime AI is checking again"
                    : "OneUptime AI is investigating",
            )}
          </h3>
          <p className="mt-1 text-sm leading-6 text-gray-500">
            {retryAt
              ? translator.translateTemplate(
                  "The last attempt did not finish. OneUptime tries again at {{time}}; its steps so far are below.",
                  { time: formatAiRunTime(retryAt) },
                )
              : translator.translateText(
                  isFailed
                    ? "The steps this run completed before it stopped."
                    : isQueued
                      ? "Waiting for a worker to pick this up. Steps appear here the moment it starts."
                      : clusterAccess.some((status: ClusterAccessNoticeRow) => {
                            return status.isInvestigationReady;
                          })
                        ? "Reading this project's telemetry and running read-only kubectl on the cluster, narrating every step. Nothing is changed."
                        : "Reading this project's own telemetry and narrating every step. Read-only — nothing is changed.",
                )}
          </p>
        </div>
        <ClusterAccessNotice
          clusterAccess={clusterAccess}
          isRunFinished={isFailed}
          kubectlActivity={kubectlActivity}
        />
        {hasActivity ? (
          <ChatActivityFeed
            events={events}
            hideChrome={true}
            showLiveIndicator={false}
            maxVisibleSteps={10}
            run={
              runTimes
                ? { ...runTimes, status: runStatus || undefined }
                : undefined
            }
            showStepTimes={true}
            hasEarlierEvents={hasEarlierEvents}
          />
        ) : (
          <p className="text-sm text-gray-500">
            {translator.translateText(
              isActive
                ? "Starting investigation…"
                : "No investigation steps were recorded.",
            )}
          </p>
        )}
        {/*
          Gated on isActive: a queued run's counts are all zero, and a
          past-tense "ran 0 queries" under "waiting for a worker" would
          report on work that has not begun.
        */}
        {!isActive && stats ? (
          <InvestigationUsageLine
            usage={stats}
            kubectlActivity={kubectlActivity}
            className="border-t border-gray-200 pt-4"
          />
        ) : (
          <></>
        )}
      </section>
    );
  };

  /*
   * Whether the Remediation step is drawn under the investigation: always,
   * but while the card is one line or still deciding whether it is. The
   * investigation's rail runs down to it only then.
   */
  const isRemediationStepDrawn: boolean = cardFold === "full";

  /*
   * One card for every state, in two steps: what OneUptime AI found (the
   * investigation), then what it is doing to fix it (remediation) - each
   * with its own pill, so both read at a glance (block 43). The remediation
   * step was a card of its own far down the page, under the telemetry, and
   * easy to miss. The conversation closes the card in every state.
   */
  return (
    <Card
      title={AI_CARD_TITLE}
      /*
       * Folded, the one line is the header: the card draws none of its own,
       * and the line takes a header's room.
       */
      isHeaderHidden={isFolded}
      bodyClassName={isFolded ? FOLDED_CARD_BODY_CLASS_NAME : "mt-6"}
      description={AI_CARD_DESCRIPTION}
    >
      {/*
        The card is the only frame. Everything inside it is plain content
        with one heading style and one body style, spaced apart rather than
        boxed.
      */}
      <div
        id={AI_INVESTIGATION_PANEL_ID}
        tabIndex={-1}
        role="region"
        aria-label={translator.translateText(AI_CARD_TITLE)}
        aria-busy={isCheckingStatus}
        className={`${LANDS_UNDER_SLIM_BAR_CLASS_NAME} space-y-6 outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-4`}
      >
        {/*
          The region always holds the same slots in the same order (the page
          OneUptime AI holds, the one-line summary, the steps, the calls,
          the conversation), whatever the state, and a slot with nothing to
          show renders nothing. React therefore keeps the conversation - and
          the Remediation step, which reads what the card folds by - mounted
          when the body changes: a question someone is typing is not thrown
          away by an investigation starting.
        */}
        <AiHoldNotice subjectType={subjectType} subjectId={props.subjectId} />

        {offSummary ? (
          <AiOffSummary
            summary={offSummary}
            isOpen={isOffSummaryOpen}
            onToggle={() => {
              setIsOffSummaryOpen(!isOffSummaryOpen);
            }}
            onAskAi={
              isAskAiOnLine
                ? () => {
                    setAskAiRequest((count: number): number => {
                      return count + 1;
                    });
                  }
                : undefined
            }
          />
        ) : (
          <></>
        )}

        <div data-testid="ai-card-steps" hidden={isFolded}>
          {!isFolded ? (
            <AiCardStep
              number={1}
              title={INVESTIGATION_STEP_TITLE}
              status={statusMeta}
              statusLabel={INVESTIGATION_STEP_STATUS_LABEL}
              isLast={!isRemediationStepDrawn}
              testId="ai-card-step-investigation"
              headingRef={investigationHeadingRef}
            >
              {hasRun && isFailed ? (
                /*
                 * What stopped it, in words to act on, how many times it
                 * was tried, and Try again for whoever may start it
                 * (issues #6437, #6438).
                 */
                <AiRunFailureNotice
                  testId="investigation-error"
                  title="The investigation stopped before it could report."
                  events={events}
                  errorMessage={errorMessage}
                  onTryAgain={mayTryAgain ? tryAgainInvestigation : undefined}
                />
              ) : (
                <></>
              )}
              {renderInvestigationBody()}
            </AiCardStep>
          ) : (
            <></>
          )}

          <RemediationStep
            {...(subjectType === "incident"
              ? { incidentId: props.subjectId }
              : { alertId: props.subjectId })}
            investigationStage={investigationStage}
            isRecordResolved={props.isRecordResolved}
            codeFix={{
              isRecommended: isCodeFixRecommended,
              investigationRunId: runId,
            }}
            onFoldStateChange={aiCardFold.onRemediationStateChange}
            aiCardFold={cardFold}
          />
        </div>

        {/*
          What the incident's calls said: one more thing OneUptime AI read,
          after its two steps and before the conversation.
        */}
        {props.renderCallSummaries ? props.renderCallSummaries() : <></>}

        {/*
          The conversation closes the card: whatever OneUptime AI did (or
          did not do) above is its first pass, and this is where responders
          take it from there.
        */}
        {props.renderConversation ? (
          props.renderConversation({
            investigationStage,
            fold: conversationFold,
          })
        ) : (
          <></>
        )}
      </div>
    </Card>
  );
};

export default InvestigationPanel;
