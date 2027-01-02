import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import FixProductionVerdict from "../AI/FixProductionVerdict";
import {
  getAvatarTone,
  getInitials,
} from "../AI/InvestigationConversation/InvestigationConversationData";
import CodeTaskChangesView from "./CodeTaskChanges";
import CodeHostMark from "./CodeHostMark";
import {
  CODE_VIEW_ON_HOST,
  CodePullRequestCopy,
  getCodeHostName,
  getPullRequestCopy,
} from "./CodeHostCopy";
import {
  CODE_TASK_ASKED_AGAIN,
  CODE_TASK_CONTEXT_KINDS,
  CODE_TASK_CONTEXT_RECORD_PAGES,
  CODE_TASK_ORIGIN_SENTENCES,
  CODE_TASK_PROFILE_CHIP_LABEL,
} from "./CodeTaskCopy";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import CodeTaskRetryNote, {
  RETRY_NOTE_CONTAINER_CLASS_NAME,
  WIDE_NOTE_ROW_CLASS_NAME,
} from "./CodeTaskRetryNote";
import { getFailedTurnTitle } from "./CodeTaskStatusCopy";
import CodeTaskStateBadge from "./CodeTaskStateBadge";
import CodeTaskSteps, { ARRIVED_STEP_CLASS_NAME } from "./CodeTaskSteps";
import CodeTimeAgo from "./CodeTimeAgo";
import {
  EventDurationPart,
  formatEventDurationParts,
  getEventDurationParts,
  LESS_THAN_A_MINUTE,
} from "../../Utils/EventDuration";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { TELEMETRY_AI_PAGES } from "../TelemetryAi/TelemetryAiCopy";
import {
  getTelemetryAiLaneOfInsightType,
  TelemetryAiLane,
} from "Common/Types/AI/TelemetryAi";
import {
  ProfilesUrlState,
  buildProfilesRoute,
} from "../../Utils/ProfilesUrlState";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import {
  CodeTaskContextItemJSON,
  CodeTaskContextType,
  CodeTaskOriginJSON,
  CodeTaskOriginType,
  CodeTaskPullRequestJSON,
  CodeTaskState,
  CodeTaskTurnJSON,
} from "Common/Types/AI/CodeTask";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Icon from "Common/UI/Components/Icon/Icon";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import Link from "Common/UI/Components/Link/Link";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useClockTick from "Common/UI/Utils/UseClockTick";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
} from "react";

/*
 * AI's side of a turn - and what OneUptime started a task from - is its
 * mark, a line saying who and how it stands, and what it did under it, at
 * the conversation's full width: the AI investigation card's layout, so a
 * conversation with AI reads the same across OneUptime. From sm up the mark
 * stands beside both; on a phone the text takes the full width under it.
 * A person's request is their message on the right, as a chat draws what
 * was sent.
 */
const MESSAGE_CLASS_NAME: string =
  "grid grid-cols-[1.75rem_minmax(0,1fr)] gap-x-3";
const MESSAGE_MARK_CLASS_NAME: string = "self-start sm:row-span-2";
const MESSAGE_BYLINE_CLASS_NAME: string =
  "flex min-h-[1.75rem] min-w-0 flex-wrap items-center gap-x-2 gap-y-1 self-center";
const MESSAGE_BODY_CLASS_NAME: string =
  "col-span-2 mt-1.5 min-w-0 sm:col-span-1 sm:col-start-2 sm:mt-0.5";

// How long a queued turn waits before the page says what to check.
export const SLOW_QUEUE_IN_MINUTES: number = 5;

/*
 * A turn's byline facts - when it was asked, how long AI worked, its Log -
 * in a gray that still reads on the page's gray (gray-400 did not).
 */
const BYLINE_FACT_CLASS_NAME: string = "text-xs text-gray-500";

/*
 * How long a turn has taken, or took, in the reader's words: "8 minutes",
 * "1 hour, 5 minutes", "8 Minuten" - the two largest units, as the
 * Dashboard's other durations say them. Under a minute is "less than a
 * minute".
 */
export const getTurnDurationText: (data: {
  start: Date;
  end: Date;
  translator: Translator;
}) => string = (data: {
  start: Date;
  end: Date;
  translator: Translator;
}): string => {
  const parts: Array<EventDurationPart> = getEventDurationParts(
    data.start,
    data.end,
    { maxUnits: 2 },
  );

  if (parts.length === 0) {
    return (
      data.translator.translateText(LESS_THAN_A_MINUTE) || LESS_THAN_A_MINUTE
    );
  }

  return formatEventDurationParts(parts, data.translator.language);
};

export interface ComponentProps {
  turn: CodeTaskTurnJSON;
  isLatest: boolean;
  // What started the task, for a first turn nobody asked for in Code.
  origin?: CodeTaskOriginJSON | undefined;
  /*
   * Show "Try again" on a failed or stopped latest turn: a request, or a
   * fix OneUptime started.
   */
  onRetry?: (() => void) | undefined;
  isRetrying?: boolean | undefined;
  /*
   * Why a failed or stopped latest turn - a fix OneUptime started - is not
   * asked again (it may already have written): said where Try again would
   * be (#6509).
   */
  tryAgainRefusal?: string | undefined;
  /*
   * Start the next attempt of a latest turn AI tries again by itself now,
   * instead of after its wait (Retry now).
   */
  onRetryNow?: (() => void) | undefined;
  // Link to this turn's full log.
  logRoute?: Route | undefined;
  /*
   * The task's repository's settings, where its Runner is picked: what a
   * turn that waits long for a Runner links to.
   */
  repositorySettingsRoute?: Route | undefined;
  /*
   * Where the task's repository is hosted: its pull request's mark, how
   * the host names it (a merge request, "!12", on GitLab) and where it is
   * viewed ("View on GitLab"). Unknown is GitHub.
   */
  repositoryHost?: CodeTaskTurnHost | undefined;
}

export interface CodeTaskTurnHost {
  provider?: string | undefined;
  hostProduct?: string | undefined;
}

// The page a context chip opens, when it names a record.
export const getContextItemRoute: (
  item: CodeTaskContextItemJSON,
) => Route | URL | null = (
  item: CodeTaskContextItemJSON,
): Route | URL | null => {
  if (item.type === CodeTaskContextType.Link && item.url) {
    try {
      return URL.fromString(item.url);
    } catch {
      return null;
    }
  }

  if (item.type === CodeTaskContextType.Trace && item.traceId) {
    return RouteUtil.populateRouteParams(
      RouteMap[PageMap.TRACE_VIEW] as Route,
      { modelId: item.traceId },
    );
  }

  // A profile opens the Profiler on the function, in the window it was read.
  if (
    item.type === CodeTaskContextType.Profile &&
    item.serviceId &&
    item.functionName
  ) {
    const state: ProfilesUrlState = {
      serviceId: item.serviceId,
      functionName: item.functionName,
    };

    if (item.fileName) {
      state.fileName = item.fileName;
    }

    if (item.profileType) {
      state.profileType = item.profileType;
    }

    const startTime: Date | null = item.startTime
      ? new Date(item.startTime)
      : null;
    const endTime: Date | null = item.endTime ? new Date(item.endTime) : null;

    if (
      startTime &&
      endTime &&
      !isNaN(startTime.getTime()) &&
      !isNaN(endTime.getTime())
    ) {
      state.startTime = startTime;
      state.endTime = endTime;
    }

    return buildProfilesRoute(state);
  }

  const pageMap: PageMap | undefined =
    CODE_TASK_CONTEXT_RECORD_PAGES[item.type];

  if (pageMap && item.recordId) {
    return RouteUtil.populateRouteParams(RouteMap[pageMap] as Route, {
      modelId: new ObjectID(item.recordId),
    });
  }

  return null;
};

export const ContextChips: FunctionComponent<{
  items: Array<CodeTaskContextItemJSON>;
  // Under a person's message, on the right: the chips line up at its end.
  isAlignedEnd?: boolean | undefined;
}> = (props: {
  items: Array<CodeTaskContextItemJSON>;
  isAlignedEnd?: boolean | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.items.length === 0) {
    return <></>;
  }

  return (
    <ul
      data-testid="code-turn-context"
      aria-label={translator.translateText("Context")}
      className={`mt-2 flex flex-wrap gap-1.5 ${
        props.isAlignedEnd ? "max-w-[88%] justify-end sm:max-w-[80%]" : ""
      }`}
    >
      {props.items.map((item: CodeTaskContextItemJSON, index: number) => {
        const route: Route | URL | null = getContextItemRoute(item);
        /*
         * The server keeps an English label beside a search or a trace;
         * they are worded here in the reader's language from their own
         * fields. Records keep their own names.
         */
        const label: string =
          item.type === CodeTaskContextType.Logs && item.search
            ? translator.translateTemplate('Logs matching "{{search}}"', {
                search: item.search,
              })
            : item.type === CodeTaskContextType.Trace && item.traceId
              ? translator.translateTemplate("Trace {{traceId}}", {
                  traceId: `${item.traceId.substring(0, 8)}…`,
                })
              : item.type === CodeTaskContextType.Profile && item.functionName
                ? translator.translateTemplate(CODE_TASK_PROFILE_CHIP_LABEL, {
                    function: item.functionName,
                  })
                : item.label;
        const chip: ReactElement = (
          <span className="inline-flex max-w-full items-center gap-1.5 rounded-lg border border-gray-200 bg-white px-2 py-1 text-xs text-gray-700">
            <Icon
              icon={CODE_TASK_CONTEXT_KINDS[item.type]?.icon || IconProp.Circle}
              className="h-3.5 w-3.5 flex-shrink-0 text-gray-400"
            />
            <span
              className={`truncate ${
                item.type === CodeTaskContextType.File ? "font-mono" : ""
              }`}
              title={item.text || label}
            >
              {label}
            </span>
          </span>
        );

        return (
          <li
            key={`${item.type}-${index}`}
            data-testid="code-turn-context-chip"
            data-context-type={item.type}
            className="max-w-full"
          >
            {route ? (
              <Link
                to={route}
                openInNewTab={item.type === CodeTaskContextType.Link}
                className="block max-w-full hover:opacity-80"
              >
                {chip}
              </Link>
            ) : (
              chip
            )}
          </li>
        );
      })}
    </ul>
  );
};

// A person's initials, small, beside their name over what they asked.
export const PersonMark: FunctionComponent<{
  name: string;
  seed: string;
}> = (props: { name: string; seed: string }): ReactElement => {
  return (
    <div
      aria-hidden="true"
      title={props.name}
      className={`flex h-5 w-5 flex-shrink-0 items-center justify-center rounded-full text-[10px] font-semibold ${getAvatarTone(
        props.seed,
      )}`}
    >
      {getInitials(props.name)}
    </div>
  );
};

const AIMark: FunctionComponent = (): ReactElement => {
  return (
    <div
      aria-hidden="true"
      className="flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-full bg-indigo-600 text-white"
    >
      <Icon icon={IconProp.Sparkles} className="h-3.5 w-3.5" />
    </div>
  );
};

const OneUptimeMark: FunctionComponent = (): ReactElement => {
  return (
    <div
      aria-hidden="true"
      className="flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-full bg-gray-900 text-white"
    >
      <Icon icon={IconProp.Bolt} className="h-3.5 w-3.5" />
    </div>
  );
};

const PullRequestLine: FunctionComponent<{
  pullRequest: CodeTaskPullRequestJSON;
  isUpdate: boolean;
  host?: CodeTaskTurnHost | undefined;
}> = (props: {
  pullRequest: CodeTaskPullRequestJSON;
  isUpdate: boolean;
  host?: CodeTaskTurnHost | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const pullRequest: CodeTaskPullRequestJSON = props.pullRequest;
  const number: string = pullRequest.number?.toString() || "";
  const copy: CodePullRequestCopy = getPullRequestCopy(props.host?.provider);

  /*
   * A pull request is open until someone merges or closes it, so only those
   * two are said. (The Dashboard's "Open" is the verb - German "Öffnen".)
   */
  const stateText: string =
    pullRequest.state === "merged"
      ? translator.translateTemplate("Merged")
      : pullRequest.state === "closed"
        ? translator.translateTemplate("Closed")
        : "";

  return (
    <div>
      <div
        data-testid="code-turn-pull-request"
        className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm"
      >
        <span className="inline-flex text-gray-700">
          <CodeHostMark
            provider={props.host?.provider}
            hostProduct={props.host?.hostProduct}
            className="h-4 w-4"
          />
        </span>
        <span className="font-medium text-gray-900">
          {translator.translateTemplate(
            props.isUpdate ? copy.pushed : copy.opened,
            {
              number,
            },
          )}
        </span>
        {stateText ? (
          <span
            data-testid="code-turn-pull-request-state"
            className={`rounded-full px-2 py-0.5 text-xs font-medium ${
              pullRequest.state === "merged"
                ? "bg-violet-50 text-violet-700"
                : "bg-gray-100 text-gray-600"
            }`}
          >
            {stateText}
          </span>
        ) : (
          <></>
        )}
        {pullRequest.url ? (
          <Link
            to={URL.fromString(pullRequest.url)}
            openInNewTab={true}
            className="inline-flex items-center gap-1 font-medium text-indigo-600 hover:text-indigo-500"
          >
            <>
              {translator.translateTemplate(CODE_VIEW_ON_HOST, {
                host: getCodeHostName({
                  provider: props.host?.provider,
                  hostProduct: props.host?.hostProduct,
                }),
              })}
              <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5" />
            </>
          </Link>
        ) : (
          <></>
        )}
      </div>
      {/*
        Merged is not fixed: what production showed once the fix shipped
        (FixProductionVerifier).
      */}
      {pullRequest.production ? (
        <FixProductionVerdict
          production={pullRequest.production}
          testId="code-turn-pull-request-production"
          className="mt-2"
        />
      ) : (
        <></>
      )}
    </div>
  );
};

/*
 * How long the turn has taken, or took. While it works the time counts up
 * on its own clock (useClockTick): the page reads only what is new as AI
 * works (CodeTaskLive), so through a long quiet step - a test suite that
 * runs for minutes - nothing else draws the turn again.
 */
const TurnDuration: FunctionComponent<{ turn: CodeTaskTurnJSON }> = (props: {
  turn: CodeTaskTurnJSON;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const now: Date = useClockTick(true, {
    isEnabled: Boolean(props.turn.startedAt) && !props.turn.completedAt,
  });

  if (!props.turn.startedAt) {
    return <></>;
  }

  const start: Date = new Date(props.turn.startedAt);
  const end: Date = props.turn.completedAt
    ? new Date(props.turn.completedAt)
    : now;

  if (Number.isNaN(start.getTime()) || Number.isNaN(end.getTime())) {
    return <></>;
  }

  const duration: string = getTurnDurationText({
    start,
    end,
    translator,
  });

  return (
    <span data-testid="code-turn-duration" className={BYLINE_FACT_CLASS_NAME}>
      {props.turn.completedAt
        ? translator.translateTemplate("worked {{duration}}", { duration })
        : translator.translateTemplate("{{duration}} so far", { duration })}
    </span>
  );
};

/*
 * A turn no Runner has picked up for long says what to check, and where:
 * the repository's Runner in its settings, or the project's Runners. Its
 * own clock tells when the wait has grown long - nothing is announced while
 * a turn waits, so nothing else draws it again.
 */
const SlowQueueHint: FunctionComponent<{
  queuedAt: string;
  repositorySettingsRoute?: Route | undefined;
}> = (props: {
  queuedAt: string;
  repositorySettingsRoute?: Route | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const now: Date = useClockTick(true);
  const queuedMinutes: number = Math.floor(
    (now.getTime() - new Date(props.queuedAt).getTime()) / 60000,
  );

  if (Number.isNaN(queuedMinutes) || queuedMinutes < SLOW_QUEUE_IN_MINUTES) {
    return <></>;
  }

  return (
    <span
      data-testid="code-turn-slow-queue"
      className="mt-1 block text-xs text-gray-500"
    >
      {props.repositorySettingsRoute ? (
        <TranslatedSentence
          template="Taking longer than usual? Check that this repository's Runner is online in its {{settings}}."
          slots={{
            settings: (
              <Link
                to={props.repositorySettingsRoute}
                className="font-medium text-indigo-600 hover:text-indigo-500"
              >
                <>{translator.translateText("Settings")}</>
              </Link>
            ),
          }}
        />
      ) : (
        <TranslatedSentence
          template="Taking longer than usual? Check that a Runner is online and up to date in {{runners}}."
          slots={{
            runners: (
              <Link
                to={RouteUtil.populateRouteParams(
                  RouteMap[PageMap.RUNBOOKS_RUNNERS] as Route,
                )}
                className="font-medium text-indigo-600 hover:text-indigo-500"
              >
                <>{translator.translateText("Runners")}</>
              </Link>
            ),
          }}
        />
      )}
    </span>
  );
};

/*
 * The page a task's origin opens, for the kinds of record it can name: the
 * exception, the incident, the alert, or the AI insight OneUptime found the
 * problem in (AI Insights' view of it, for a kind no product's AI section
 * files - see getCodeTaskOriginRecordPage).
 */
export const CODE_TASK_ORIGIN_RECORD_PAGES: Partial<
  Record<CodeTaskOriginType, PageMap>
> = {
  [CodeTaskOriginType.Exception]: PageMap.EXCEPTIONS_VIEW,
  [CodeTaskOriginType.Incident]: PageMap.INCIDENT_VIEW,
  [CodeTaskOriginType.Alert]: PageMap.ALERT_VIEW,
  [CodeTaskOriginType.Insight]: PageMap.AI_INSIGHT_VIEW,
  [CodeTaskOriginType.SecurityCase]: PageMap.SECURITY_CASE_VIEW,
  // A service's telemetry leaks (#10367): the riskiest issue its fix is for.
  [CodeTaskOriginType.DataSecurityTelemetryLeaks]:
    PageMap.DATA_SECURITY_ISSUE_VIEW,
};

/*
 * Where an origin's record opens. A finding a telemetry product's AI
 * section filed opens on that section's own page of it - slow code in the
 * Profiler, an error log in Logs, a failing operation in Traces - where
 * its side menu, its Fix with AI and its Activity are, as the pull
 * request's own link opens it (TelemetryAi getAiInsightDashboardPath).
 * It opened in AI Insights' view, a product away from where it was found.
 */
export function getCodeTaskOriginRecordPage(
  origin: CodeTaskOriginJSON,
): PageMap | undefined {
  if (origin.type === CodeTaskOriginType.Insight) {
    const lane: TelemetryAiLane | null = getTelemetryAiLaneOfInsightType(
      origin.insightType,
    );

    if (lane) {
      return TELEMETRY_AI_PAGES[lane].insightView;
    }
  }

  return CODE_TASK_ORIGIN_RECORD_PAGES[origin.type];
}

/*
 * What started a task, by name, linked to where it is: the OneUptime record
 * (an exception, an incident), or another host's thread (a GitHub issue) in
 * a new tab. A name with nowhere to open is said in bold. The conversation's
 * first message and the task's Details both draw it.
 */
export const CodeTaskOriginLabel: FunctionComponent<{
  origin: CodeTaskOriginJSON;
  className?: string | undefined;
  dataTestId?: string | undefined;
}> = (props: {
  origin: CodeTaskOriginJSON;
  className?: string | undefined;
  dataTestId?: string | undefined;
}): ReactElement => {
  const origin: CodeTaskOriginJSON = props.origin;
  const recordPage: PageMap | undefined = origin.recordId
    ? getCodeTaskOriginRecordPage(origin)
    : undefined;
  const linkClassName: string = `font-medium text-indigo-600 hover:text-indigo-500 ${props.className || ""}`;

  if (recordPage && origin.recordId) {
    return (
      <Link
        to={RouteUtil.populateRouteParams(RouteMap[recordPage] as Route, {
          modelId: new ObjectID(origin.recordId),
        })}
        className={linkClassName}
        dataTestId={props.dataTestId}
      >
        <>{origin.label}</>
      </Link>
    );
  }

  if (origin.url) {
    return (
      <Link
        to={URL.fromString(origin.url)}
        openInNewTab={true}
        className={linkClassName}
        dataTestId={props.dataTestId}
      >
        <>{origin.label}</>
      </Link>
    );
  }

  return (
    <span
      data-testid={props.dataTestId}
      className={`font-medium text-gray-900 ${props.className || ""}`}
    >
      {origin.label}
    </span>
  );
};

/*
 * One turn of a task's conversation: what the person asked (or what started
 * the task, for one OneUptime started) and the AI's side of it - how it
 * stands, the steps it is taking or took, its reply, the files it changed
 * and the pull request it opened or added to; why it failed, when it did.
 */
const CodeTaskTurn: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const turn: CodeTaskTurnJSON = props.turn;
  const isWorking: boolean = turn.state === CodeTaskState.Working;
  const isQueued: boolean = turn.status === "Queued";
  const personName: string =
    turn.requestedBy?.name || translator.translateTemplate("Someone");

  /*
   * AI's side of the turn rises into place when the turn ends while the
   * page watches it work (ou-ai-rise, as Ask AI's answers do): the steps
   * fold into their summary and the reply comes in. A turn the page opened
   * on already finished never moves.
   */
  const isSeenWorkingRef: MutableRefObject<boolean> = useRef<boolean>(false);
  const hasEndedInView: boolean = !isWorking && isSeenWorkingRef.current;

  useEffect(() => {
    if (isWorking) {
      isSeenWorkingRef.current = true;
    }
  }, [isWorking]);

  /*
   * A request nobody typed - OneUptime wrote it from a problem it found
   * (CodeTaskOrigin.isStartedByOneUptime): one message of OneUptime's, on
   * the left as the AI's are, saying what started it and then what it
   * asked. The right is where people ask: drawn there too, OneUptime
   * spoke twice in a row, once on each side.
   */
  const isRequestByOneUptime: boolean = Boolean(
    turn.request &&
      !turn.requestedBy &&
      props.origin &&
      props.origin.type !== CodeTaskOriginType.Request,
  );

  const renderAsk: () => ReactElement = (): ReactElement => {
    if (turn.request && isRequestByOneUptime) {
      return renderOrigin();
    }

    if (turn.request) {
      return renderRequest();
    }

    if (props.origin) {
      return renderOrigin();
    }

    // A fix OneUptime started, asked again by a person (#6509).
    if (turn.recipe !== CodeFixTaskType.CodeRequest) {
      return renderAskedAgain();
    }

    return <></>;
  };

  /*
   * A fix asked again has no words of its own - it is asked with the
   * context it started with - so its side of the turn says who asked it
   * again, on the right, where people ask.
   */
  const renderAskedAgain: () => ReactElement = (): ReactElement => {
    return (
      <li
        data-testid="code-turn-asked-again"
        data-turn-id={turn.runId}
        tabIndex={-1}
        className="flex flex-col items-end focus:outline-none"
      >
        <div className="flex max-w-full items-center gap-2">
          <PersonMark
            name={personName}
            seed={turn.requestedBy?.id || personName}
          />
          <span className="min-w-0 text-xs font-medium text-gray-700">
            {translator.translateTemplate(CODE_TASK_ASKED_AGAIN, {
              name: personName,
            })}
          </span>
          <CodeTimeAgo
            date={turn.createdAt}
            className={`${BYLINE_FACT_CLASS_NAME} whitespace-nowrap`}
          />
        </div>
      </li>
    );
  };

  const renderRequest: () => ReactElement = (): ReactElement => {
    if (!turn.request) {
      return <></>;
    }

    return (
      <li
        data-testid="code-turn-request"
        data-turn-id={turn.runId}
        tabIndex={-1}
        className="flex flex-col items-end focus:outline-none"
      >
        <div className="flex max-w-full items-center gap-2">
          <PersonMark
            name={personName}
            seed={turn.requestedBy?.id || personName}
          />
          <span className="truncate text-xs font-medium text-gray-700">
            {personName}
          </span>
          <CodeTimeAgo
            date={turn.createdAt}
            className={`${BYLINE_FACT_CLASS_NAME} whitespace-nowrap`}
          />
        </div>
        <div
          data-testid="code-turn-request-message"
          className="mt-1.5 max-w-[88%] rounded-2xl rounded-tr-md bg-white px-4 py-3 shadow-sm ring-1 ring-inset ring-gray-200 sm:max-w-[80%] xl:max-w-3xl"
        >
          {/*
            The person's own words, laid out the way they wrote them
            (dir="auto"): an English request on a Persian page keeps its
            full stop at its end.
          */}
          <p
            dir="auto"
            className="whitespace-pre-wrap break-words text-sm leading-6 text-gray-900"
          >
            {turn.request.message}
          </p>
        </div>
        <ContextChips items={turn.request.context} isAlignedEnd={true} />
      </li>
    );
  };

  const renderOrigin: () => ReactElement = (): ReactElement => {
    if (props.origin) {
      const origin: CodeTaskOriginJSON = props.origin;
      const label: ReactElement = <CodeTaskOriginLabel origin={origin} />;

      return (
        <li
          data-testid="code-turn-origin"
          data-turn-id={turn.runId}
          tabIndex={-1}
          className={`${MESSAGE_CLASS_NAME} rounded-2xl border border-gray-200 bg-white p-4 shadow-sm focus:outline-none sm:p-5`}
        >
          <div className={MESSAGE_MARK_CLASS_NAME}>
            <OneUptimeMark />
          </div>
          <div className={MESSAGE_BYLINE_CLASS_NAME}>
            <span className="text-sm font-semibold text-gray-900">
              {translator.translateText("OneUptime")}
            </span>
            {/* What kind of task it is, the header already says. */}
            <CodeTimeAgo
              date={turn.createdAt}
              className={BYLINE_FACT_CLASS_NAME}
            />
          </div>
          <div className={MESSAGE_BODY_CLASS_NAME}>
            <p className="mt-0.5 break-words text-sm leading-6 text-gray-700">
              {origin.label ? (
                <TranslatedSentence
                  template={CODE_TASK_ORIGIN_SENTENCES[origin.type]}
                  slots={{ label: label }}
                />
              ) : (
                translator.translateText(
                  CODE_TASK_ORIGIN_SENTENCES[CodeTaskOriginType.Unknown],
                )
              )}
            </p>
            {/*
              What OneUptime asked, quoted under why: its own words, as
              they were sent, with the context it attached.
            */}
            {turn.request && isRequestByOneUptime ? (
              <>
                <div
                  data-testid="code-turn-request-message"
                  className="mt-2 rounded-xl bg-gray-50 px-4 py-2.5 ring-1 ring-inset ring-gray-200"
                >
                  <p
                    dir="auto"
                    className="whitespace-pre-wrap break-words text-sm leading-6 text-gray-800"
                  >
                    {turn.request.message}
                  </p>
                </div>
                <ContextChips items={turn.request.context} />
              </>
            ) : (
              <></>
            )}
          </div>
        </li>
      );
    }

    return <></>;
  };

  const renderReply: () => ReactElement = (): ReactElement => {
    const summary: string = turn.outcome?.summary || "";
    const filesChanged: number = turn.outcome?.filesChanged?.length || 0;

    return (
      <li
        data-testid="code-turn-reply"
        data-turn-state={turn.state}
        data-turn-id={turn.runId}
        tabIndex={-1}
        className={`${MESSAGE_CLASS_NAME} rounded-2xl border border-gray-200 bg-white p-4 shadow-sm focus:outline-none sm:p-5`}
      >
        <div className={MESSAGE_MARK_CLASS_NAME}>
          <AIMark />
        </div>
        <div className={MESSAGE_BYLINE_CLASS_NAME}>
          <span className="text-sm font-semibold text-gray-900">
            {translator.translateText("OneUptime AI")}
          </span>
          {/* Done is what a turn usually ends as: its reply says so. */}
          {turn.state === CodeTaskState.Done ? (
            <></>
          ) : (
            <CodeTaskStateBadge
              state={turn.state}
              isQueued={isQueued}
              isRetrying={Boolean(isQueued && turn.retry?.nextAttemptAt)}
            />
          )}
          {/*
            How long it took and its Log go together: on a phone they wrap
            onto the next line as one, never "Log" alone.
          */}
          <span
            data-testid="code-turn-facts"
            className="inline-flex flex-wrap items-center gap-x-2 gap-y-1"
          >
            <TurnDuration turn={turn} />
            {props.logRoute && !isQueued ? (
              <Link
                to={props.logRoute}
                className="inline-flex items-center rounded-md bg-gray-50 px-2 py-0.5 text-xs font-medium text-gray-500 ring-1 ring-inset ring-gray-200 transition-colors hover:bg-gray-100 hover:text-gray-900"
              >
                <>{translator.translateText("Log")}</>
              </Link>
            ) : (
              <></>
            )}
          </span>
        </div>
        <div
          data-testid="code-turn-body"
          data-turn-ended-in-view={hasEndedInView ? "true" : undefined}
          className={`${MESSAGE_BODY_CLASS_NAME} space-y-3${
            hasEndedInView ? ` ${ARRIVED_STEP_CLASS_NAME}` : ""
          }`}
        >
          {/*
            A turn AI tries again by itself: its attempt, why the one before
            failed, and while it waits, when the next starts.
          */}
          {isWorking && turn.retry ? (
            <CodeTaskRetryNote
              retry={turn.retry}
              onRetryNow={props.isLatest ? props.onRetryNow : undefined}
              isRetryingNow={props.isRetrying}
              dataTestId="code-turn-retry-note"
            />
          ) : (
            <></>
          )}

          {isWorking &&
          !turn.retry?.nextAttemptAt &&
          (isQueued || turn.steps.length === 0) ? (
            <div
              role="status"
              data-testid="code-turn-working"
              className="mt-1 flex items-start gap-2 text-sm text-gray-600"
            >
              <span className="mt-1 h-3.5 w-3.5 flex-shrink-0 rounded-full border-2 border-indigo-200 border-t-indigo-600 motion-safe:animate-spin" />
              <span>
                {isQueued
                  ? translator.translateText(
                      "Waiting for a Runner to pick this up…",
                    )
                  : translator.translateText("Working on it…")}
                {isQueued ? (
                  <SlowQueueHint
                    queuedAt={turn.createdAt}
                    repositorySettingsRoute={props.repositorySettingsRoute}
                  />
                ) : (
                  <></>
                )}
              </span>
            </div>
          ) : (
            <></>
          )}

          {/*
            Drawn from the turn's start, before its first step, so the
            steps that arrive - its first ones too - rise into place.
          */}
          <CodeTaskSteps steps={turn.steps} isLive={isWorking} />

          {summary ? (
            <div
              data-testid="code-turn-summary"
              className={
                turn.needsInput
                  ? "rounded-r-lg border-l-2 border-amber-400 bg-amber-50 py-2 pl-3 pr-3"
                  : ""
              }
            >
              {turn.needsInput ? (
                <p className="mb-1 text-xs font-semibold uppercase tracking-wide text-amber-800">
                  {translator.translateText("AI asks")}
                </p>
              ) : (
                <></>
              )}
              <div className="text-sm leading-6 text-gray-800">
                {/* A model wrote it: no links to click, no images to load. */}
                <MarkdownViewer text={summary} safeMode={true} />
              </div>
            </div>
          ) : (
            <></>
          )}

          {filesChanged > 0 ? (
            <CodeTaskChangesView
              files={turn.outcome?.filesChanged || []}
              changes={turn.changes}
            />
          ) : (
            <></>
          )}

          {turn.pullRequests.map((pullRequest: CodeTaskPullRequestJSON) => {
            return (
              <PullRequestLine
                key={`${pullRequest.number}-${pullRequest.url}`}
                pullRequest={pullRequest}
                isUpdate={false}
                host={props.repositoryHost}
              />
            );
          })}

          {turn.pullRequests.length === 0 &&
          turn.outcome?.pullRequestNumber &&
          filesChanged > 0 ? (
            <PullRequestLine
              pullRequest={{
                number: turn.outcome.pullRequestNumber,
                url: turn.outcome.pullRequestUrl,
                state: "open",
              }}
              isUpdate={turn.outcome.openedPullRequest === false}
              host={props.repositoryHost}
            />
          ) : (
            <></>
          )}

          {turn.state === CodeTaskState.Done &&
          !summary &&
          filesChanged === 0 &&
          turn.pullRequests.length === 0 ? (
            <p className="text-sm text-gray-600">
              {turn.errorMessage
                ? turn.errorMessage
                : translator.translateText(
                    "Finished without changing any code.",
                  )}
            </p>
          ) : (
            <></>
          )}

          {turn.state === CodeTaskState.Failed ? (
            /*
             * Try again beside the reason where the turn is wide, under it
             * on a phone: beside it there, a long reason ran a word a line.
             */
            <div
              data-testid="code-turn-failed"
              className={RETRY_NOTE_CONTAINER_CLASS_NAME}
            >
              <div className="flex items-start gap-2.5 rounded-xl border border-red-200 bg-red-50 px-4 py-3 text-sm text-red-800">
                <Icon
                  icon={IconProp.ExclaimationCircle}
                  className="mt-0.5 h-4 w-4 flex-shrink-0 text-red-600"
                />
                <div
                  className={`flex min-w-0 flex-1 flex-col items-start gap-3 ${WIDE_NOTE_ROW_CLASS_NAME}`}
                >
                  <div className="min-w-0 max-w-full flex-1">
                    {/*
                     * After how many attempts, when AI tried it again by
                     * itself: "AI could not finish after 3 attempts."
                     */}
                    <p
                      data-testid="code-turn-failed-title"
                      data-attempts={
                        turn.retry && turn.retry.attempt > 1
                          ? turn.retry.attempt
                          : undefined
                      }
                      className="font-medium"
                    >
                      {getFailedTurnTitle({ retry: turn.retry, translator })}
                    </p>
                    {turn.errorMessage ? (
                      <p className="mt-1 break-words text-red-700">
                        {/* As it was written: its full stop at its end. */}
                        <IsolatedText text={turn.errorMessage} />
                      </p>
                    ) : (
                      <></>
                    )}
                    {props.isLatest && props.tryAgainRefusal ? (
                      <p
                        data-testid="code-turn-try-again-refusal"
                        className="mt-1.5 break-words text-red-800"
                      >
                        <ErrorInSentence message={props.tryAgainRefusal} />
                      </p>
                    ) : (
                      <></>
                    )}
                  </div>
                  {props.isLatest && props.onRetry ? (
                    <button
                      type="button"
                      data-testid="code-turn-retry"
                      disabled={props.isRetrying}
                      onClick={props.onRetry}
                      className={`flex-shrink-0 rounded-lg bg-white px-3 py-1.5 text-xs font-medium text-red-700 shadow-sm ring-1 ring-inset ring-red-200 ${getHandDrawnButtonStateClassName(
                        {
                          isBusy: props.isRetrying,
                          hoverClassName: "hover:bg-red-50",
                        },
                      )}`}
                    >
                      {translator.translateText("Try again")}
                    </button>
                  ) : (
                    <></>
                  )}
                </div>
              </div>
            </div>
          ) : (
            <></>
          )}

          {turn.state === CodeTaskState.Stopped &&
          props.isLatest &&
          props.tryAgainRefusal ? (
            <p
              data-testid="code-turn-try-again-refusal"
              className="break-words text-sm text-gray-600"
            >
              <ErrorInSentence message={props.tryAgainRefusal} />
            </p>
          ) : (
            <></>
          )}

          {turn.state === CodeTaskState.Stopped ? (
            <div
              data-testid="code-turn-stopped"
              className="flex items-center gap-2 text-sm text-gray-500"
            >
              <Icon icon={IconProp.StopCircle} className="h-4 w-4" />
              <span>
                {turn.errorMessage ||
                  translator.translateText("Stopped before it finished.")}
              </span>
              {props.isLatest && props.onRetry ? (
                <button
                  type="button"
                  data-testid="code-turn-retry"
                  disabled={props.isRetrying}
                  onClick={props.onRetry}
                  className={`ml-1 font-medium text-indigo-600 ${getHandDrawnButtonStateClassName(
                    {
                      isBusy: props.isRetrying,
                      hoverClassName: "hover:text-indigo-500",
                    },
                  )}`}
                >
                  {translator.translateText("Try again")}
                </button>
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>
      </li>
    );
  };

  return (
    <>
      {renderAsk()}
      {renderReply()}
    </>
  );
};

export default CodeTaskTurn;
