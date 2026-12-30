import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import HealthPage from "./HealthPage";
import { formatHealthDateTime } from "./HealthTime";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import ProcessHealthUtil, {
  PROCESS_MEMORY_PRESSURE_PERCENT,
  PROCESS_ROLE_MISSING_WORDS,
  ProcessEnd,
  ProcessEndedBoot,
  ProcessFleet,
  ProcessMissingRole,
  ProcessRunning,
} from "Common/Types/InstallationHealth/ProcessHealth";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * ONEUPTIME HEALTH > PROCESSES (#12763).
 *
 * Every OneUptime server process that reports now - the app, and the
 * worker, ingest and telemetry-writer processes where they run apart - with
 * its version, since when it runs, its heap and how often its host
 * restarted in the last hour; then every run that ended in the last day,
 * and how: stopped, ended without a clean shutdown (probably out of memory
 * when it last used most of its memory), crashed, or failed to start, with
 * the error's first line - kept for a day, so the cause of a crash loop is
 * still here once it is fixed. Read from GET /admin/health/processes, which
 * reads what each process writes to Valkey (ProcessRegistry), on every
 * edition. With Valkey away the page says it cannot list them, never that
 * none run.
 */

export const PROCESSES_API_ROUTE: string = "/admin/health/processes";

export const PROCESSES_COPY: {
  runningTitle: string;
  runningDescription: string;
  endedTitle: string;
  endedDescription: string;
  noneRunning: string;
  noneEnded: string;
  notRead: string;
  loadFailed: string;
  recheck: string;
  checkedAt: string;
  version: string;
  runningSince: string;
  heap: string;
  memory: string;
  usedOfLimit: string;
  restartsLastHour: string;
  ended: string;
  probablyOutOfMemory: string;
} = {
  runningTitle: translationKey("Running processes"),
  runningDescription: translationKey(
    "Every OneUptime server process that reports now, with its version and memory, and how often its container or pod restarted in the last hour.",
  ),
  endedTitle: translationKey("Ended in the last 24 hours"),
  endedDescription: translationKey(
    "How each run of a process ended. A run that failed to start keeps its first error line here for a day.",
  ),
  noneRunning: translationKey(
    "No process has reported yet. Each reports within 10 seconds of starting.",
  ),
  noneEnded: translationKey("No process run has ended in the last 24 hours."),
  notRead: translationKey(
    "Valkey could not be read, so the processes cannot be listed: each process reports to it.",
  ),
  loadFailed: translationKey("The processes could not be read."),
  recheck: translationKey("Re-check"),
  checkedAt: translationKey("Checked {{time}}"),
  version: translationKey("Version"),
  runningSince: translationKey("Running since"),
  heap: translationKey("Heap"),
  memory: translationKey("Memory"),
  usedOfLimit: translationKey("{{used}} of {{limit}}"),
  restartsLastHour: translationKey("Restarts in the last hour"),
  ended: translationKey("Ended"),
  probablyOutOfMemory: translationKey(
    "Probably out of memory: it last used {{percent}}% of its memory.",
  ),
};

// How a run ended, as its chip says it.
export const PROCESS_END_WORDS: Readonly<Record<ProcessEnd, string>> = {
  [ProcessEnd.Stopped]: translationKey("Stopped"),
  [ProcessEnd.Unclean]: translationKey("Ended without a clean shutdown"),
  [ProcessEnd.Crashed]: translationKey("Crashed"),
  [ProcessEnd.FailedToStart]: translationKey("Failed to start"),
};

// A stop is someone's choice: grey. Every other end is what broke.
const END_TONES: Readonly<Record<ProcessEnd, PillTone>> = {
  [ProcessEnd.Stopped]: PillTone.Neutral,
  [ProcessEnd.Unclean]: PillTone.Warning,
  [ProcessEnd.Crashed]: PillTone.Danger,
  [ProcessEnd.FailedToStart]: PillTone.Danger,
};

export type ProcessesState =
  | { kind: "loading" }
  | { kind: "answer"; fleet: ProcessFleet }
  | { kind: "not-read" }
  | { kind: "failed"; message: string };

export const readProcesses: () => Promise<ProcessesState> =
  async (): Promise<ProcessesState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            PROCESSES_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const data: JSONObject = response.data || {};

      // Valkey could not be read: said, never read as no process at all.
      if (data["processes"] === null) {
        return { kind: "not-read" };
      }

      const fleet: ProcessFleet | null = ProcessHealthUtil.readFleet(
        data["processes"],
      );

      return fleet
        ? { kind: "answer", fleet: fleet }
        : { kind: "failed", message: PROCESSES_COPY.loadFailed };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

// A name as it is typed: a role, a pod's or a container's.
const Name: FunctionComponent<{ text: string; testId: string }> = (props: {
  text: string;
  testId: string;
}): ReactElement => {
  return (
    <code
      className="rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800"
      data-testid={props.testId}
    >
      {props.text}
    </code>
  );
};

// One fact of a process: its name, then its value.
const Fact: FunctionComponent<{
  label: string;
  value: string;
  testId: string;
}> = (props: {
  label: string;
  value: string;
  testId: string;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="min-w-0" data-testid={props.testId}>
      <dt className="text-gray-500">
        {translator.translateTemplate(props.label)}
      </dt>
      <dd className="break-words text-gray-900">{props.value}</dd>
    </div>
  );
};

export const RunningProcessRow: FunctionComponent<{
  process: ProcessRunning;
}> = (props: { process: ProcessRunning }): ReactElement => {
  const translator: Translator = useTranslator();
  const process: ProcessRunning = props.process;
  // "1.2 GB of 2 GB", or without a limit "1.2 GB"; nothing when it is not known.
  const usedOf: (used: number | null, limit: number | null) => string = (
    used: number | null,
    limit: number | null,
  ): string => {
    if (used === null) {
      return "";
    }

    return limit
      ? translator.translateTemplate(PROCESSES_COPY.usedOfLimit, {
          used: ProcessHealthUtil.formatBytes(used),
          limit: ProcessHealthUtil.formatBytes(limit),
        })
      : ProcessHealthUtil.formatBytes(used);
  };
  // Only a process of a release before 18.8.0, which runs Node.js, has a heap.
  const heap: string = usedOf(process.heapUsedBytes, process.heapLimitBytes);
  const memory: string = usedOf(process.rssBytes, process.memoryLimitBytes);

  /*
   * The role and its host on one line, then its facts. A host's name too
   * long for the line - a pod's - breaks rather than run out of the card
   * on a phone.
   */
  return (
    <li
      className="space-y-2 break-words px-4 py-3 text-sm"
      data-testid={`process-${process.role}-${process.hostname}`}
    >
      <div className="flex flex-wrap items-center gap-2">
        <span
          className="font-semibold text-gray-900"
          data-testid="process-role"
        >
          {ProcessHealthUtil.getRoleName(process.role)}
        </span>
        <Name text={process.hostname} testId="process-host" />
      </div>
      <dl className="grid grid-cols-1 gap-x-6 gap-y-1 text-xs sm:grid-cols-2 lg:grid-cols-4">
        <Fact
          label={PROCESSES_COPY.version}
          value={process.version}
          testId="process-version"
        />
        <Fact
          label={PROCESSES_COPY.runningSince}
          value={formatHealthDateTime(process.startedAt)}
          testId="process-started"
        />
        {heap ? (
          <Fact
            label={PROCESSES_COPY.heap}
            value={heap}
            testId="process-heap"
          />
        ) : (
          <></>
        )}
        {memory ? (
          <Fact
            label={PROCESSES_COPY.memory}
            value={memory}
            testId="process-memory"
          />
        ) : (
          <></>
        )}
        <Fact
          label={PROCESSES_COPY.restartsLastHour}
          value={translator.formatNumber(process.uncleanRestartsLastHour)}
          testId="process-restarts"
        />
      </dl>
    </li>
  );
};

export const EndedRunRow: FunctionComponent<{
  run: ProcessEndedBoot;
}> = (props: { run: ProcessEndedBoot }): ReactElement => {
  const translator: Translator = useTranslator();
  const run: ProcessEndedBoot = props.run;
  const isProbablyOutOfMemory: boolean =
    run.end === ProcessEnd.Unclean &&
    run.memoryPercent !== null &&
    run.memoryPercent >= PROCESS_MEMORY_PRESSURE_PERCENT;

  return (
    <li
      className="space-y-2 break-words px-4 py-3 text-sm"
      data-testid={`process-run-${run.bootId}`}
      data-end={run.end}
    >
      <div className="flex flex-wrap items-center gap-2">
        <span
          className="font-semibold text-gray-900"
          data-testid="process-role"
        >
          {ProcessHealthUtil.getRoleName(run.role)}
        </span>
        <Name text={run.hostname} testId="process-host" />
        {/*
         * The end's English name, which the pill looks up in the reader's
         * language (#8067).
         */}
        <Pill
          text={PROCESS_END_WORDS[run.end]}
          tone={END_TONES[run.end]}
          size={PillSize.Small}
          isDotHidden={true}
          dataTestId="process-run-end"
        />
      </div>
      {run.error ? (
        <p
          className="break-all font-mono text-xs text-gray-700"
          data-testid="process-run-error"
        >
          {run.error}
        </p>
      ) : (
        <></>
      )}
      {isProbablyOutOfMemory ? (
        <p className="text-gray-700" data-testid="process-run-memory">
          {translator.translateTemplate(PROCESSES_COPY.probablyOutOfMemory, {
            percent: translator.formatNumber(run.memoryPercent || 0),
          })}
        </p>
      ) : (
        <></>
      )}
      <dl className="grid grid-cols-1 gap-x-6 gap-y-1 text-xs sm:grid-cols-2 lg:grid-cols-4">
        <Fact
          label={PROCESSES_COPY.ended}
          value={formatHealthDateTime(run.endedAt)}
          testId="process-run-ended"
        />
        <Fact
          label={PROCESSES_COPY.version}
          value={run.version}
          testId="process-version"
        />
      </dl>
    </li>
  );
};

// A role no process reports any more, though one did in the last hour.
const MissingRole: FunctionComponent<{
  missing: ProcessMissingRole;
}> = (props: { missing: ProcessMissingRole }): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div
      className="flex items-start gap-2 rounded-md bg-amber-50 px-3 py-2 text-sm text-amber-900"
      data-testid={`process-missing-${props.missing.role}`}
    >
      <Icon
        icon={IconProp.ExclaimationCircle}
        size={SizeProp.Small}
        className="mt-0.5 h-4 w-4 flex-shrink-0 text-amber-600"
      />
      <span className="min-w-0 break-words">
        {translator.translateTemplate(PROCESS_ROLE_MISSING_WORDS, {
          role: ProcessHealthUtil.getRoleName(props.missing.role),
          hosts: props.missing.hostnames.join(", "),
          time: formatHealthDateTime(props.missing.lastReportedAt),
        })}
      </span>
    </div>
  );
};

export const ProcessesCards: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<ProcessesState>({ kind: "loading" });
  const [isRechecking, setIsRechecking] = useState<boolean>(false);
  // Bumped by Re-check or Try again: the cards read the processes again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readProcesses()
      .then((next: ProcessesState): void => {
        if (isCurrent) {
          setState(next);
          setIsRechecking(false);
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setState({ kind: "failed", message: API.getFriendlyMessage(err) });
          setIsRechecking(false);
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [attempt]);

  const handleRecheck: () => void = (): void => {
    setIsRechecking(true);
    setAttempt((count: number): number => {
      return count + 1;
    });
  };

  return (
    <>
      <Card
        title={PROCESSES_COPY.runningTitle}
        description={PROCESSES_COPY.runningDescription}
        buttons={[
          {
            title: PROCESSES_COPY.recheck,
            icon: IconProp.Refresh,
            buttonStyle: ButtonStyleType.OUTLINE,
            isLoading: isRechecking,
            disabled: state.kind === "loading" || isRechecking,
            onClick: handleRecheck,
          },
        ]}
      >
        <div data-testid="processes">
          {state.kind === "loading" ? (
            <div data-testid="processes-skeleton">
              <DetailListSkeleton fields={3} columns={1} />
            </div>
          ) : state.kind === "failed" ? (
            <ErrorMessage
              message={state.message}
              whatFailed={translator.translateTemplate(
                PROCESSES_COPY.loadFailed,
              )}
              onRefreshClick={handleRecheck}
            />
          ) : state.kind === "not-read" ? (
            <p
              className="text-sm text-gray-600"
              data-testid="processes-not-read"
            >
              {translator.translateTemplate(PROCESSES_COPY.notRead)}
            </p>
          ) : (
            <div className="space-y-3">
              {state.fleet.missingRoles.map(
                (missing: ProcessMissingRole): ReactElement => {
                  return <MissingRole key={missing.role} missing={missing} />;
                },
              )}
              {state.fleet.running.length > 0 ? (
                <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
                  {state.fleet.running.map(
                    (process: ProcessRunning): ReactElement => {
                      return (
                        <RunningProcessRow
                          key={`${process.hostname}|${process.role}`}
                          process={process}
                        />
                      );
                    },
                  )}
                </ul>
              ) : (
                <p
                  className="text-sm text-gray-600"
                  data-testid="processes-none-running"
                >
                  {translator.translateTemplate(PROCESSES_COPY.noneRunning)}
                </p>
              )}
              <p
                className="text-xs text-gray-500"
                data-testid="processes-checked-at"
              >
                {translator.translateTemplate(PROCESSES_COPY.checkedAt, {
                  time: formatHealthDateTime(state.fleet.checkedAt),
                })}
              </p>
            </div>
          )}
        </div>
      </Card>
      {state.kind === "answer" ? (
        <Card
          title={PROCESSES_COPY.endedTitle}
          description={PROCESSES_COPY.endedDescription}
        >
          <div data-testid="process-runs">
            {state.fleet.ended.length > 0 ? (
              <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
                {state.fleet.ended.map(
                  (run: ProcessEndedBoot): ReactElement => {
                    return <EndedRunRow key={run.bootId} run={run} />;
                  },
                )}
              </ul>
            ) : (
              <p
                className="text-sm text-gray-600"
                data-testid="process-runs-none"
              >
                {translator.translateTemplate(PROCESSES_COPY.noneEnded)}
              </p>
            )}
          </div>
        </Card>
      ) : (
        <></>
      )}
    </>
  );
};

const HealthProcesses: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Processes"
      currentRoute={RouteMap[PageMap.HEALTH_PROCESSES] as Route}
    >
      <ProcessesCards />
    </HealthPage>
  );
};

export default HealthProcesses;
