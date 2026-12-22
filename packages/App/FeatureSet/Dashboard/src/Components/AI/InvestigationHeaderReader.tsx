import AIRunHumanVerdict from "Common/Types/AI/AIRunHumanVerdict";
import AIRunStatus from "Common/Types/AI/AIRunStatus";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { TabPanelOpenedContext } from "Common/UI/Components/Tabs/MountWhenTabOpened";
import { APP_API_URL } from "Common/UI/Config";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { parseInvestigationReport } from "Common/Utils/AI/InvestigationReport";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  getAIInvestigationVerdict,
  isActiveAIInvestigationStatus,
} from "./AIInvestigationStatus";
import type { InvestigationSubjectType } from "./InvestigationPanel";
import {
  getInvestigationPollIntervalInMs,
  MAX_DISCOVERY_POLLS,
  useReadWhenShown,
} from "./InvestigationPolling";
import { getInvestigationReportSummaryText } from "./InvestigationReport/InvestigationReportData";

/*
 * WHAT THE INCIDENT AND ALERT HEADER SHOWS OF THE AI INVESTIGATION, UNTIL
 * THE AI CARD IS DRAWN (#12512).
 *
 * The header leads with the investigation's status, its report's summary
 * and a responder's verdict on it. They came from the AI card on "Telemetry
 * & AI", which the page kept mounted, hidden, for them alone: so every open
 * of an incident or an alert read the whole investigation - up to 500 of the
 * run's events, the report, its evidence and references, the clusters'
 * access - for a tab most responders never open.
 *
 * The card now mounts when its tab is first opened (MountWhenTabOpened),
 * and this reads what the header shows until then, and no more
 * (POST /ai-investigation/{incident|alert} with `summaryOnly`): the run's
 * status, whether its report is out, the report's summary and the verdict.
 * It reads at the card's cadence (InvestigationPolling): every 2.5 seconds
 * while the run goes or its report is being written, every 30 seconds after
 * on an open record, no more on a resolved one, nothing while the browser
 * tab is hidden. It hands what it finds to the page through the card's own
 * callbacks - and the report's arrival too, with the run's id, so the page
 * refreshes its feed once for the run whoever saw the report first.
 *
 * It sits in the tab's panel beside the card and reads the panel's
 * TabPanelOpenedContext: once the tab is opened it reads no more, and the
 * card reports the same from then on. It draws nothing.
 */

export interface ComponentProps {
  subjectType: InvestigationSubjectType;
  subjectId: ObjectID;
  // The record is resolved now: its settled investigation is not read again.
  isRecordResolved?: boolean | undefined;
  onStatusChange?: ((status: AIRunStatus | null) => void) | undefined;
  onReportSummaryChange?: ((summary: string | null) => void) | undefined;
  onVerdictChange?: ((verdict: AIRunHumanVerdict | null) => void) | undefined;
  // Once per run whose report is out, with the run's id.
  onAnalysisAvailable?: ((runId: string) => void) | undefined;
}

export interface InvestigationHeaderSummaryOptions extends ComponentProps {
  // Whether to read: not once the AI card reads for the header.
  isEnabled: boolean;
}

// What a read found of the subject's latest run.
export interface InvestigationHeaderRead {
  runId: string | null;
  status: AIRunStatus | null;
  // Its report is out.
  hasReport: boolean;
  // It completed, and its report is still being written.
  isAnalysisPending: boolean;
  // Next to a report only.
  analysisTldr: string | null;
  // The report's own Summary (markdown): the header shows it without a TL;DR.
  reportSummary: string | null;
  verdict: AIRunHumanVerdict | null;
  // The server answers a settled reader's looks (not a replica predating them).
  supportsSettledPolling: boolean;
}

/*
 * One answer, read as the card reads it. The server's summary answer, or -
 * from a replica that predates it - the card's whole answer, which carries
 * the same and more. Null for an answer that keeps a report this reader
 * does not hold: its next look asks for the run whole.
 */
export function readInvestigationHeaderAnswer(data: {
  answer: JSONObject;
  held: InvestigationHeaderRead | null;
}): InvestigationHeaderRead | null {
  const answer: JSONObject = data.answer;
  const runJson: JSONObject | null =
    answer["run"] && typeof answer["run"] === "object"
      ? (answer["run"] as JSONObject)
      : null;
  const runId: string | null =
    typeof runJson?.["_id"] === "string" && runJson["_id"]
      ? (runJson["_id"] as string)
      : null;
  const status: AIRunStatus | null =
    (runJson?.["status"] as AIRunStatus | undefined) || null;
  /*
   * The report this reader holds, when the answer keeps it rather than
   * sending it again. Only then: an answer that sends a report, or none, is
   * read as it is - a run tried again keeps its id, and its new report
   * replaces the one held.
   */
  const isReportUnchanged: boolean = answer["isReportUnchanged"] === true;
  const heldReport: InvestigationHeaderRead | null =
    isReportUnchanged &&
    data.held &&
    data.held.hasReport &&
    data.held.runId === runId
      ? data.held
      : null;

  if (isReportUnchanged && !heldReport) {
    return null;
  }

  // The card's whole answer carries the report itself.
  const analysisMarkdown: string =
    typeof answer["analysisMarkdown"] === "string"
      ? (answer["analysisMarkdown"] as string).trim()
      : "";
  const hasReport: boolean =
    Boolean(heldReport) ||
    answer["hasReport"] === true ||
    analysisMarkdown !== "";
  let reportSummary: string | null = null;

  if (heldReport) {
    reportSummary = heldReport.reportSummary;
  } else if (typeof answer["reportSummary"] === "string") {
    reportSummary = (answer["reportSummary"] as string) || null;
  } else if (analysisMarkdown) {
    reportSummary = parseInvestigationReport(analysisMarkdown).summary || null;
  }

  const analysisTldr: string =
    typeof answer["analysisTldr"] === "string"
      ? (answer["analysisTldr"] as string).trim()
      : "";

  return {
    runId,
    status,
    hasReport,
    isAnalysisPending: answer["isAnalysisPending"] === true,
    analysisTldr: hasReport ? analysisTldr || null : null,
    reportSummary: hasReport ? reportSummary : null,
    verdict: getAIInvestigationVerdict(runJson?.["humanVerdict"]),
    supportsSettledPolling: [
      "isSummary",
      "analysisMarkdown",
      "isAnalysisPending",
      "notInvestigatedReason",
    ].some((key: string): boolean => {
      return Object.prototype.hasOwnProperty.call(answer, key);
    }),
  };
}

// The hint a look sends: the run it holds, and its report once it has one.
function getHeldJson(held: InvestigationHeaderRead): JSONObject | null {
  if (!held.runId || !held.status) {
    return null;
  }

  return {
    runId: held.runId,
    runStatus: held.status,
    ...(held.hasReport ? { hasReport: true } : {}),
  };
}

interface SubjectRead {
  subjectKey: string;
  // The last answer read, null while every look has failed.
  read: InvestigationHeaderRead | null;
}

interface HandedValue<T> {
  subjectKey: string;
  value: T;
}

/*
 * Hands the page one value the header shows: once a read of the subject
 * has been answered, then once per change. Read through a ref, so a page
 * passing a new callback on every render neither re-reports nor goes stale.
 */
function useHandToPage<T>(
  subjectKey: string,
  value: T,
  callback: ((value: T) => void) | undefined,
  canHand: boolean,
): void {
  const callbackRef: React.MutableRefObject<((value: T) => void) | undefined> =
    useRef<((value: T) => void) | undefined>(callback);
  callbackRef.current = callback;
  const handedRef: React.MutableRefObject<HandedValue<T> | null> =
    useRef<HandedValue<T> | null>(null);

  useEffect(() => {
    if (!canHand) {
      return;
    }

    const handed: HandedValue<T> | null = handedRef.current;

    if (handed && handed.subjectKey === subjectKey && handed.value === value) {
      return;
    }

    handedRef.current = { subjectKey, value };
    callbackRef.current?.(value);
  }, [canHand, subjectKey, value]);
}

export function useInvestigationHeaderSummary(
  options: InvestigationHeaderSummaryOptions,
): void {
  const subjectType: InvestigationSubjectType = options.subjectType;
  const subjectIdString: string = options.subjectId.toString();
  const subjectKey: string = `${subjectType}:${subjectIdString}`;
  const isEnabled: boolean = options.isEnabled;

  const [subjectRead, setSubjectRead] = useState<SubjectRead | null>(null);
  // The quick looks for a run about to be queued, per subject.
  const [discovery, setDiscovery] = useState<{
    subjectKey: string;
    count: number;
  }>({ subjectKey, count: 0 });
  const heldRef: React.MutableRefObject<{
    subjectKey: string;
    read: InvestigationHeaderRead;
  } | null> = useRef<{
    subjectKey: string;
    read: InvestigationHeaderRead;
  } | null>(null);
  const notifiedRunsRef: React.MutableRefObject<Set<string>> = useRef<
    Set<string>
  >(new Set<string>());
  /*
   * Bumped when the subject changes, when the card takes over and on
   * unmount: an answer on its way for what was is not drawn.
   */
  const generationRef: React.MutableRefObject<number> = useRef<number>(0);

  useEffect(() => {
    return () => {
      generationRef.current += 1;
    };
  }, [subjectKey, isEnabled]);

  const holdsRunOfSubject: () => boolean = useCallback((): boolean => {
    return (
      heldRef.current?.subjectKey === subjectKey &&
      Boolean(heldRef.current.read.runId)
    );
  }, [subjectKey]);

  const read: () => Promise<void> = useCallback(async (): Promise<void> => {
    const generation: number = generationRef.current;
    const held: InvestigationHeaderRead | null =
      heldRef.current?.subjectKey === subjectKey ? heldRef.current.read : null;
    const heldJson: JSONObject | null = held ? getHeldJson(held) : null;
    let answer: JSONObject | null = null;

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(
            APP_API_URL.toString() + `/ai-investigation/${subjectType}`,
          ),
          data: {
            [`${subjectType}Id`]: subjectIdString,
            summaryOnly: true,
            ...(heldJson ? { held: heldJson } : {}),
          },
          headers: ModelAPI.getCommonHeaders(),
        });

      if (!(response instanceof HTTPErrorResponse)) {
        answer = (response.data as JSONObject) || {};
      }
    } catch {
      // As an error answer: the header keeps what it shows.
    }

    if (generation !== generationRef.current) {
      return;
    }

    const next: InvestigationHeaderRead | null = answer
      ? readInvestigationHeaderAnswer({ answer, held })
      : null;

    if (next) {
      heldRef.current = { subjectKey, read: next };
    } else if (answer) {
      // Not what it holds: its next look reads the run whole.
      heldRef.current = null;
    }

    setSubjectRead((current: SubjectRead | null): SubjectRead => {
      if (next) {
        return { subjectKey, read: next };
      }

      return current?.subjectKey === subjectKey
        ? current
        : { subjectKey, read: null };
    });
  }, [subjectIdString, subjectKey, subjectType]);

  // The first read of a subject: now, or once the browser tab is shown.
  const readFirst: () => void = useCallback((): void => {
    if (!isEnabled) {
      return;
    }

    read().catch(() => {
      // handled inside read
    });
  }, [isEnabled, read]);

  useReadWhenShown(readFirst);

  const current: InvestigationHeaderRead | null =
    subjectRead?.subjectKey === subjectKey ? subjectRead.read : null;
  const discoveryPollCount: number =
    discovery.subjectKey === subjectKey ? discovery.count : 0;

  const pollIntervalInMs: number | null = getInvestigationPollIntervalInMs({
    hasLoaded: isEnabled && subjectRead?.subjectKey === subjectKey,
    isRunInProgress: current
      ? isActiveAIInvestigationStatus(current.status) ||
        current.isAnalysisPending
      : false,
    hasRun: Boolean(current?.status),
    discoveryPollCount,
    supportsSettledPolling: current?.supportsSettledPolling === true,
    isRecordResolved: options.isRecordResolved === true,
  });

  // One look; one that found no run counts towards the quick ones.
  const poll: () => Promise<void> = useCallback((): Promise<void> => {
    const generation: number = generationRef.current;
    const isLookingForRun: boolean = !holdsRunOfSubject();

    return read().then(() => {
      if (
        isLookingForRun &&
        generation === generationRef.current &&
        !holdsRunOfSubject()
      ) {
        setDiscovery(
          (state: {
            subjectKey: string;
            count: number;
          }): {
            subjectKey: string;
            count: number;
          } => {
            const count: number =
              state.subjectKey === subjectKey ? state.count : 0;

            return {
              subjectKey,
              count: Math.min(count + 1, MAX_DISCOVERY_POLLS),
            };
          },
        );
      }
    });
  }, [holdsRunOfSubject, read, subjectKey]);

  useVisibilityAwareInterval(poll, pollIntervalInMs);

  // What the header shows, as the card works it out.
  const canHand: boolean = isEnabled && current !== null;
  const status: AIRunStatus | null = current?.status || null;
  const isShowingReport: boolean = Boolean(
    current && status === AIRunStatus.Completed && current.hasReport,
  );
  const summary: string | null =
    current && isShowingReport
      ? getInvestigationReportSummaryText({
          analysisTldr: current.analysisTldr,
          report: { summary: current.reportSummary || undefined },
        })
      : null;
  const verdict: AIRunHumanVerdict | null =
    current && isShowingReport ? current.verdict : null;

  useHandToPage<AIRunStatus | null>(
    subjectKey,
    status,
    options.onStatusChange,
    canHand,
  );
  useHandToPage<string | null>(
    subjectKey,
    summary,
    options.onReportSummaryChange,
    canHand,
  );
  useHandToPage<AIRunHumanVerdict | null>(
    subjectKey,
    verdict,
    options.onVerdictChange,
    canHand,
  );

  /*
   * The report is out, so is its entry in the feed: the page reads its feed
   * again, once per run (as the card tells it).
   */
  const onAnalysisAvailableRef: React.MutableRefObject<
    ((runId: string) => void) | undefined
  > = useRef<((runId: string) => void) | undefined>(
    options.onAnalysisAvailable,
  );
  onAnalysisAvailableRef.current = options.onAnalysisAvailable;
  const reportRunId: string | null =
    current && isShowingReport ? current.runId : null;

  useEffect(() => {
    if (!canHand || !reportRunId) {
      return;
    }

    const notificationKey: string = `${subjectKey}:${reportRunId}`;

    if (notifiedRunsRef.current.has(notificationKey)) {
      return;
    }

    notifiedRunsRef.current.add(notificationKey);
    onAnalysisAvailableRef.current?.(reportRunId);
  }, [canHand, reportRunId, subjectKey]);
}

const InvestigationHeaderReader: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const isTabOpened: boolean | null = useContext(TabPanelOpenedContext);
  /*
   * Tabs picks the tab it opens on in an effect, after a first render in
   * which none is open yet. This waits for it: its own effect's update and
   * Tabs' come from the same pass of effects, and are drawn together - so a
   * page opened on "Telemetry & AI", which mounts the card at once, reads
   * nothing here.
   */
  const [hasTabsSettled, setHasTabsSettled] = useState<boolean>(false);

  useEffect(() => {
    setHasTabsSettled(true);
  }, []);

  useInvestigationHeaderSummary({
    subjectType: props.subjectType,
    subjectId: props.subjectId,
    isRecordResolved: props.isRecordResolved,
    onStatusChange: props.onStatusChange,
    onReportSummaryChange: props.onReportSummaryChange,
    onVerdictChange: props.onVerdictChange,
    onAnalysisAvailable: props.onAnalysisAvailable,
    isEnabled: hasTabsSettled && isTabOpened === false,
  });

  return <></>;
};

export default InvestigationHeaderReader;
