import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  ReactNode,
  useEffect,
  useRef,
  useState,
} from "react";
import Host from "Common/Models/DatabaseModels/Host";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import Route from "Common/Types/API/Route";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import {
  HOST_COLLECTOR_OTLP_PATH,
  HostCollectorOsType,
  getHostCollectorOsType,
} from "Common/Types/HostCollector/HostCollector";
import { ANDROID_HOST_OS_TYPE } from "Common/Utils/Host/HostOperatingSystem";
import {
  getHostCollectorServiceCommands,
  trimHostCollectorUrl,
} from "Common/Utils/HostCollector/HostCollectorInstallCommand";
import AppLink from "../AppLink/AppLink";
import CopyableCommand from "../SetupGuide/CopyableCommand";
import { getConfiguredOneUptimeUrl } from "../SetupGuide/ConfiguredOneUptimeUrl";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import {
  HOST_ANDROID_CONNECTION_HELP_TEXT,
  HOST_CONNECTION_HELP_TEXT,
  HOST_CONNECTION_STAGE_SENTENCES,
  HOST_FIRST_DATA_HELP_TEXT,
  HostConnectionStage,
  getHostConnectionErrorSummary,
  getHostConnectionStage,
  hasHostReportedSinceRegistering,
  shouldOfferHostConnectionHelp,
} from "./HostConnectionProgress";

/*
 * The last step of adding a host: waiting for it, until its data arrives.
 * Every few seconds it asks for a host whose collector registered since the
 * guide opened - a new host, or one installed again
 * (Host.collectorRegisteredAt) - and then follows that host
 * (HostConnectionProgress):
 *
 *   Waiting for the host to connect.            (a pulsing dot)
 *   web-09 is connected. Waiting for its first data.          View host
 *   web-09 is connected and sending data.       (green)       View host
 *
 * or, when its collector says why it may never send anything, that reason
 * with the way to its Collector page. A stage that should have moved on by
 * now - no host after a few minutes, or no data a few minutes after it
 * connected - says what to check, with the command that reads the
 * collector's log on the host.
 *
 * Registered, not merely reporting: every managed host reports, and one
 * already running would read as the host just added.
 */

export const HOST_CONNECTION_POLL_INTERVAL_MS: number = 5000;

/*
 * The browser's clock and the server's can differ a little: a host that
 * registered this long before the guide opened still counts.
 */
export const HOST_CONNECTION_CLOCK_MARGIN_MS: number = 2 * 60 * 1000;

/*
 * What the step says while it waits: for any new host, or - on a host's own
 * page, handing its collector over - for that host's new collector.
 */
export const HOST_CONNECTION_WAITING_TEXT: string = translationKey(
  "Waiting for the host to connect. This step updates by itself.",
);
export const HOST_HAND_OVER_WAITING_TEXT: string = translationKey(
  "Waiting for the new collector to connect. This step updates by itself.",
);

// The earliest registration this guide counts as the host it added.
export function getHostConnectionWatchStart(since: Date): Date {
  return OneUptimeDate.addRemoveSeconds(
    since,
    -HOST_CONNECTION_CLOCK_MARGIN_MS / 1000,
  );
}

/*
 * The columns of a host the step reads (HostConnectionFields, and its
 * name), and its identifier: the Host monitor form picks the host it hands
 * back by it (HostMonitorStepForm).
 */
export const HOST_CONNECTION_SELECT: Select<Host> = {
  _id: true,
  name: true,
  hostIdentifier: true,
  osType: true,
  createdAt: true,
  collectorRegisteredAt: true,
  lastSeenAt: true,
  collectorInstanceUid: true,
  collectorLastContactAt: true,
  collectorConfigStatus: true,
  collectorConfigError: true,
  isCollectorHealthy: true,
  collectorHealthError: true,
};

export interface ComponentProps {
  // When the guide opened: a host that registered since then just connected.
  since: Date;
  /*
   * Only this host: on a host's own page, which waits for that host's
   * collector to be handed over, not for any host of the project.
   */
  hostId?: ObjectID | undefined;
  /*
   * What the host runs, as the guide was told: which command reads the
   * collector's log, until the host says what it runs.
   */
  osType?: HostCollectorOsType | null | undefined;
  /*
   * Watching for a newly reporting Android device (OTLP, no OpAMP collector)
   * instead of an OpAMP-managed collector registration.
   */
  isAndroid?: boolean | undefined;
  // Its collector registered: the host is in the project from now on.
  onHostConnected?: ((host: Host) => void) | undefined;
  // Its first data since it registered arrived.
  onHostReporting?: ((host: Host) => void) | undefined;
}

interface ProblemTone {
  name: string;
  box: string;
  icon: string;
  link: string;
}

/*
 * The box says it in the tone of the host's Collector pill: red for a
 * config that did not start, amber for a collector that runs but reports
 * an error (HostCollectorCard).
 */
const PROBLEM_TONES: Record<
  HostConnectionStage.ConfigFailed | HostConnectionStage.CollectorError,
  ProblemTone
> = {
  [HostConnectionStage.ConfigFailed]: {
    name: "danger",
    box: "border-red-200 bg-red-50 text-red-800",
    icon: "text-red-600",
    link: "text-red-800 hover:text-red-900",
  },
  [HostConnectionStage.CollectorError]: {
    name: "warning",
    box: "border-amber-200 bg-amber-50 text-amber-900",
    icon: "text-amber-600",
    link: "text-amber-900 hover:text-amber-800",
  },
};

// The dot of a step still waiting: indigo, a mid-tone that reads the same in the dark theme.
const PulsingDot: FunctionComponent<{
  className?: string | undefined;
}> = (props: { className?: string | undefined }): ReactElement => {
  return (
    <span
      className={`relative flex h-2.5 w-2.5 flex-shrink-0 ${props.className || ""}`}
      aria-hidden="true"
    >
      <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-indigo-500 opacity-75 motion-reduce:animate-none" />
      <span className="relative inline-flex h-2.5 w-2.5 rounded-full bg-indigo-500" />
    </span>
  );
};

/*
 * What to check, under a stage that has not moved on: a sentence, and the
 * command that reads the collector's log on the host. Lined up with the
 * words above it, past the dot.
 */
const ConnectionHelp: FunctionComponent<{
  text: ReactNode;
  command?: string | undefined;
}> = (props: {
  text: ReactNode;
  command?: string | undefined;
}): ReactElement => {
  return (
    <div
      className="mt-3 space-y-2 border-t border-gray-200 pt-3 sm:pl-[1.375rem]"
      data-testid="host-connection-help"
    >
      <p className="text-gray-600">{props.text}</p>
      {props.command ? (
        <CopyableCommand
          command={props.command}
          dataTestId="host-connection-log-command"
        />
      ) : (
        <></>
      )}
    </div>
  );
};

const HostConnectionWatch: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [host, setHost] = useState<Host | null>(null);
  // When the step opened, when it first saw the host, and its last look.
  const [openedAt] = useState<number>((): number => {
    return Date.now();
  });
  const [connectedAt, setConnectedAt] = useState<number | null>(null);
  const [now, setNow] = useState<number>(openedAt);

  /*
   * The host this step follows once it has seen it, and the moments it has
   * told the page about: each is told once.
   */
  const followedHostId: MutableRefObject<string | null> = useRef<string | null>(
    null,
  );
  const hasToldConnected: MutableRefObject<boolean> = useRef<boolean>(false);
  const hasToldReporting: MutableRefObject<boolean> = useRef<boolean>(false);
  const callbacks: MutableRefObject<
    Pick<ComponentProps, "onHostConnected" | "onHostReporting">
  > = useRef<Pick<ComponentProps, "onHostConnected" | "onHostReporting">>({});
  callbacks.current = {
    onHostConnected: props.onHostConnected,
    onHostReporting: props.onHostReporting,
  };

  const stage: HostConnectionStage = getHostConnectionStage(
    host,
    new Date(now),
  );
  // Done once its data is in, and nothing its collector says holds it back.
  const isDone: boolean = stage === HostConnectionStage.Reporting;

  /*
   * Bumped when the checks the step runs change - the guide's start or
   * host changed, the host's data is in, or the step went away: a check
   * asked before then is dropped when it answers.
   */
  const checkRun: MutableRefObject<number> = useRef<number>(0);

  const check: () => Promise<void> = async (): Promise<void> => {
    const run: number = checkRun.current;

    try {
      const hostId: string | null = followedHostId.current;
      const watchStart: Date = getHostConnectionWatchStart(props.since);
      const query: Query<Host> = hostId
        ? { _id: new ObjectID(hostId) }
        : props.isAndroid
          ? {
              ...(props.hostId ? { _id: props.hostId } : {}),
              osType: ANDROID_HOST_OS_TYPE,
              createdAt: new GreaterThanOrEqual<Date>(watchStart),
            }
          : {
              ...(props.hostId ? { _id: props.hostId } : {}),
              collectorRegisteredAt: new GreaterThanOrEqual<Date>(watchStart),
            };

      const result: ListResult<Host> = await ModelAPI.getList<Host>({
        modelType: Host,
        query: query,
        select: HOST_CONNECTION_SELECT,
        sort: props.isAndroid
          ? {
              createdAt: SortOrder.Descending,
            }
          : {
              collectorRegisteredAt: SortOrder.Descending,
            },
        limit: 1,
        skip: 0,
      });

      if (run !== checkRun.current) {
        return;
      }

      setNow(Date.now());

      const found: Host | undefined = result.data[0];

      if (!found) {
        return;
      }

      if (!followedHostId.current) {
        followedHostId.current = found._id?.toString() || null;
        setConnectedAt(Date.now());
      }

      setHost(found);

      if (!hasToldConnected.current) {
        hasToldConnected.current = true;
        callbacks.current.onHostConnected?.(found);
      }

      if (!hasToldReporting.current && hasHostReportedSinceRegistering(found)) {
        hasToldReporting.current = true;
        callbacks.current.onHostReporting?.(found);
      }
    } catch {
      // A failed check waits for the next one; the step keeps waiting.
    }
  };

  // A check at once, and again whenever the guide's start or host changes.
  useEffect(() => {
    if (isDone) {
      return;
    }

    void check();

    return () => {
      checkRun.current += 1;
    };
  }, [isDone, props.since, props.hostId?.toString(), props.isAndroid]);

  /*
   * Then a check every HOST_CONNECTION_POLL_INTERVAL_MS until the host's
   * data is in, paused while the tab is hidden (#12692): none while it is
   * hidden, one on coming back, and none while the last check is still
   * running.
   */
  useVisibilityAwareInterval(
    check,
    isDone ? null : HOST_CONNECTION_POLL_INTERVAL_MS,
  );

  const oneuptimeUrl: string = trimHostCollectorUrl(
    getConfiguredOneUptimeUrl(),
  );
  const logCommand: string = getHostCollectorServiceCommands(
    getHostCollectorOsType(host?.osType) ||
      props.osType ||
      HostCollectorOsType.Linux,
  ).logs;
  const showHelp: boolean = shouldOfferHostConnectionHelp({
    stage: stage,
    forMs:
      now -
      (stage === HostConnectionStage.Waiting
        ? openedAt
        : connectedAt || openedAt),
  });

  if (!host) {
    return (
      <div
        className="rounded-lg border border-gray-200 bg-gray-50 px-4 py-3 text-sm text-gray-600"
        role="status"
        aria-live="polite"
        data-testid="host-connection-waiting"
      >
        <div className="flex items-center gap-3">
          <PulsingDot />
          <span>
            {translator.translateTemplate(
              props.hostId
                ? HOST_HAND_OVER_WAITING_TEXT
                : HOST_CONNECTION_WAITING_TEXT,
            )}
          </span>
        </div>
        {showHelp ? (
          props.isAndroid ? (
            <ConnectionHelp
              text={
                <TranslatedSentence
                  template={HOST_ANDROID_CONNECTION_HELP_TEXT}
                  slots={{
                    address: (
                      <code
                        className="font-mono text-xs text-gray-800 [overflow-wrap:anywhere]"
                        data-testid="host-connection-otlp-address"
                      >
                        {`${oneuptimeUrl}${HOST_COLLECTOR_OTLP_PATH}`}
                      </code>
                    ),
                  }}
                />
              }
            />
          ) : (
            <ConnectionHelp
              text={translator.translateTemplate(HOST_CONNECTION_HELP_TEXT)}
              command={logCommand}
            />
          )
        ) : (
          <></>
        )}
      </div>
    );
  }

  const hostId: ObjectID = new ObjectID(host._id as string);
  const hostName: ReactElement = (
    <span className="font-semibold" data-testid="connected-host-name">
      {host.name || ""}
    </span>
  );

  if (
    stage === HostConnectionStage.ConfigFailed ||
    stage === HostConnectionStage.CollectorError
  ) {
    const tone: ProblemTone = PROBLEM_TONES[stage];
    const reason: string | null = getHostConnectionErrorSummary(
      host,
      new Date(now),
    );

    return (
      <div
        className={`flex items-start gap-3 rounded-lg border px-4 py-3 text-sm ${tone.box}`}
        role="status"
        aria-live="polite"
        data-testid="host-connection-problem"
        data-stage={stage}
        data-tone={tone.name}
      >
        <Icon
          icon={IconProp.Alert}
          className={`h-5 w-5 flex-shrink-0 ${tone.icon}`}
        />
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
            <span className="min-w-0 flex-1 basis-56 break-words">
              <TranslatedSentence
                template={HOST_CONNECTION_STAGE_SENTENCES[stage]}
                slots={{ host: hostName }}
              />
            </span>
            {/* The page that says why in full, and offers Try again. */}
            <AppLink
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.HOST_VIEW_DOCUMENTATION] as Route,
                { modelId: hostId },
              )}
              className={`font-medium underline ${tone.link}`}
            >
              {translator.translateTemplate("Open the Collector page")}
            </AppLink>
          </div>
          {reason ? (
            <p
              className="mt-1 break-words font-mono text-xs"
              data-testid="host-connection-error"
            >
              {reason}
            </p>
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  }

  const hostRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.HOST_VIEW] as Route,
    { modelId: hostId },
  );

  if (stage === HostConnectionStage.Reporting) {
    return (
      <div
        className="flex items-start gap-3 rounded-lg border border-emerald-200 bg-emerald-50 px-4 py-3 text-sm text-emerald-800"
        role="status"
        aria-live="polite"
        data-testid="host-connection-reporting"
      >
        <Icon
          icon={IconProp.CheckCircle}
          className="h-5 w-5 flex-shrink-0 text-emerald-600"
        />
        {/*
         * The sentence keeps at least 14rem: in a narrow box (a phone) the
         * link goes under it, lined up with it, instead of squeezing it into
         * a column a word wide.
         */}
        <div className="flex min-w-0 flex-1 flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
          <span className="min-w-0 flex-1 basis-56 break-words">
            <TranslatedSentence
              template={HOST_CONNECTION_STAGE_SENTENCES[stage]}
              slots={{ host: hostName }}
            />
          </span>
          <AppLink
            to={hostRoute}
            className="font-medium text-emerald-700 underline hover:text-emerald-900"
          >
            {translator.translateTemplate("View host")}
          </AppLink>
        </div>
      </div>
    );
  }

  // Connected: its first data is on its way.
  return (
    <div
      className="rounded-lg border border-gray-200 bg-gray-50 px-4 py-3 text-sm text-gray-600"
      role="status"
      aria-live="polite"
      data-testid="host-connection-connected"
    >
      <div className="flex items-start gap-3">
        {/* On the first line's middle, whatever wraps after it. */}
        <PulsingDot className="mt-[0.3125rem]" />
        <div className="flex min-w-0 flex-1 flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
          <span className="min-w-0 flex-1 basis-56 break-words">
            <TranslatedSentence
              template={
                HOST_CONNECTION_STAGE_SENTENCES[HostConnectionStage.Connected]
              }
              slots={{ host: hostName }}
            />
          </span>
          <AppLink
            to={hostRoute}
            className="font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
          >
            {translator.translateTemplate("View host")}
          </AppLink>
        </div>
      </div>
      {showHelp ? (
        <ConnectionHelp
          text={
            <TranslatedSentence
              template={HOST_FIRST_DATA_HELP_TEXT}
              slots={{
                address: (
                  <code
                    className="font-mono text-xs text-gray-800 [overflow-wrap:anywhere]"
                    data-testid="host-connection-otlp-address"
                  >
                    {`${oneuptimeUrl}${HOST_COLLECTOR_OTLP_PATH}`}
                  </code>
                ),
              }}
            />
          }
          command={logCommand}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default HostConnectionWatch;
