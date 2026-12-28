import {
  DIAGNOSTIC_MAX_CONSECUTIVE_POLL_FAILURES,
  DIAGNOSTIC_MAX_POLL_ATTEMPTS,
  DIAGNOSTIC_POLL_INTERVAL_IN_MS,
  LATEST_CHECK_TYPES,
  LATEST_CHECK_WINDOW_IN_MINUTES,
  getResumedPollAttempt,
} from "./DeviceDiagnosticsViewModel";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkDeviceDiagnostic from "Common/Models/DatabaseModels/NetworkDeviceDiagnostic";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import Includes from "Common/Types/BaseDatabase/Includes";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import {
  NetworkDeviceDiagnosticStatus,
  isNetworkDeviceDiagnosticSettled,
} from "Common/Types/NetworkDevice/NetworkDeviceDiagnosticStatus";
import NetworkDeviceDiagnosticType, {
  NetworkDeviceDiagnosticTypeUtil,
} from "Common/Types/NetworkDevice/NetworkDeviceDiagnosticType";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import useTranslateValue from "Common/UI/Utils/Translation";
import {
  translateTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import React, { useEffect, useRef, useState } from "react";

export type DiagnosticOutcomeKind =
  | "completed"
  | "failed"
  | "timeout"
  | "error";

export interface DiagnosticOutcome {
  kind: DiagnosticOutcomeKind;
  type: NetworkDeviceDiagnosticType;
  row?: NetworkDeviceDiagnostic | undefined;
  message?: string | undefined;
}

/*
 * The run on show: which check it is, when it was asked for and when the
 * probe answered, and who asked for it when that is known. A run started
 * on the page carries no name: it was the reader's own.
 */
export interface DiagnosticRunFacts {
  type: NetworkDeviceDiagnosticType;
  requestedAt?: Date | undefined;
  completedAt?: Date | undefined;
  requestedByName?: string | undefined;
}

export interface UseDeviceDiagnosticsOptions {
  networkDeviceId: ObjectID;
  /*
   * Test seam, the same one ModelTable and ModelDetail expose: the real
   * ModelAPI reads `window` at import and talks to the network.
   */
  modelAPI?: typeof ModelAPI | undefined;
  /*
   * Whether to read the device's latest ping or traceroute of the past hour
   * when it is opened, and pick up a run still waiting for its probe (issue
   * #12546). The device Overview does: it is where a person comes back to
   * after running one, or to see what a teammate's found. The topology
   * drawer does not: it opens for every device clicked across the map, and
   * a teammate's traceroute from forty minutes ago would push each one's
   * links down the drawer.
   */
  readsLatestCheck?: boolean | undefined;
}

export interface DeviceDiagnosticsState {
  device: NetworkDevice | null;
  isDeviceLoading: boolean;
  deviceError: string;
  isLatestCheckLoading: boolean;
  runningType: NetworkDeviceDiagnosticType | null;
  isRunning: boolean;
  outcome: DiagnosticOutcome | null;
  runFacts: DiagnosticRunFacts | null;
  run: (type: NetworkDeviceDiagnosticType) => void;
}

interface PollData {
  // Bumped per run; a poll whose runId is stale belongs to a superseded run.
  runId: number;
  diagnosticId: ObjectID;
  type: NetworkDeviceDiagnosticType;
  attempt: number;
  // Rejected reads in a row. A read that returns a row resets it.
  consecutiveFailures: number;
}

const GONE_MESSAGE: string = translationKey(
  "This diagnostic no longer exists. The device or its probe may have been deleted.",
);

// What the poll reads of the run's row: its state and the probe's result.
const RESULT_SELECT: {
  status: true;
  statusMessage: true;
  pingResult: true;
  traceRouteResult: true;
  hostname: true;
  completedAt: true;
} = {
  status: true,
  statusMessage: true,
  pingResult: true,
  traceRouteResult: true,
  hostname: true,
  completedAt: true,
};

/*
 * Ping / Traceroute on demand, from the device's own probe (issue #3745),
 * for the topology drawer and the device Overview alike.
 *
 * Follows the MonitorTest pattern rather than a synchronous endpoint: the
 * probe is the only thing that can reach the device, and the probe pulls
 * work - so a run creates a NetworkDeviceDiagnostic row and reads it back
 * every few seconds until the probe has written a result into it.
 *
 * The device itself is read once per device, for the facts the buttons
 * need: whether there is a probe to run from at all, how the device is
 * monitored (a bound monitor's device has no Polling settings to assign a
 * probe in), and the hostname and probe name the result and the timeout
 * message are labelled with. With readsLatestCheck, the device's latest
 * ping or traceroute of the past hour is read beside it: shown as the run
 * on show, or polled on if its probe has not answered yet. Nothing else is
 * requested before a button is pressed.
 */
export default function useDeviceDiagnostics(
  options: UseDeviceDiagnosticsOptions,
): DeviceDiagnosticsState {
  const { translateString } = useTranslateValue();
  const modelAPI: typeof ModelAPI = options.modelAPI || ModelAPI;
  const readsLatestCheck: boolean = Boolean(options.readsLatestCheck);

  const [device, setDevice] = useState<NetworkDevice | null>(null);
  const [isDeviceLoading, setIsDeviceLoading] = useState<boolean>(true);
  const [deviceError, setDeviceError] = useState<string>("");
  const [isLatestCheckLoading, setIsLatestCheckLoading] =
    useState<boolean>(readsLatestCheck);

  const [runningType, setRunningType] =
    useState<NetworkDeviceDiagnosticType | null>(null);
  const [outcome, setOutcome] = useState<DiagnosticOutcome | null>(null);
  const [runFacts, setRunFacts] = useState<DiagnosticRunFacts | null>(null);

  /*
   * Refs, not state: the poll loop closes over them, and a timer that reads
   * a stale `isMounted` from a closure would set state on an unmounted
   * drawer after the operator clicked the next device.
   */
  const timerRef: React.MutableRefObject<ReturnType<typeof setTimeout> | null> =
    useRef<ReturnType<typeof setTimeout> | null>(null);
  const isMountedRef: React.MutableRefObject<boolean> = useRef<boolean>(true);
  // Bumped per run so a late poll from a superseded run is ignored.
  const runIdRef: React.MutableRefObject<number> = useRef<number>(0);

  type StopPollingFunction = () => void;
  const stopPolling: StopPollingFunction = (): void => {
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  };

  useEffect(() => {
    isMountedRef.current = true;

    return () => {
      isMountedRef.current = false;
      stopPolling();
    };
  }, []);

  type FinishFunction = (result: DiagnosticOutcome) => void;
  const finish: FinishFunction = (result: DiagnosticOutcome): void => {
    stopPolling();

    if (!isMountedRef.current) {
      return;
    }

    setOutcome(result);
    setRunningType(null);

    const completedAt: Date | undefined = result.row?.completedAt;

    if (completedAt) {
      setRunFacts((facts: DiagnosticRunFacts | null) => {
        return facts ? { ...facts, completedAt } : facts;
      });
    }
  };

  type ScheduleNextPollFunction = (data: PollData) => void;
  const scheduleNextPoll: ScheduleNextPollFunction = (data: PollData): void => {
    /*
     * Chained timeouts rather than setInterval: the next read is scheduled
     * only after this one returned, so a slow API never stacks overlapping
     * reads of the same row.
     */
    timerRef.current = setTimeout(() => {
      poll(data).catch(() => {
        // poll reports its own failures through finish().
      });
    }, DIAGNOSTIC_POLL_INTERVAL_IN_MS);
  };

  type PollFunction = (data: PollData) => Promise<void>;

  const poll: PollFunction = async (data: PollData): Promise<void> => {
    if (!isMountedRef.current || data.runId !== runIdRef.current) {
      return;
    }

    let row: NetworkDeviceDiagnostic | null = null;

    try {
      row = await modelAPI.getItem<NetworkDeviceDiagnostic>({
        modelType: NetworkDeviceDiagnostic,
        id: data.diagnosticId,
        select: RESULT_SELECT,
      });
    } catch (err) {
      if (!isMountedRef.current || data.runId !== runIdRef.current) {
        return;
      }

      const consecutiveFailures: number = data.consecutiveFailures + 1;

      /*
       * One rejected read is not a verdict on the run: the probe is still
       * working the row, and an API that just timed out will very likely
       * answer three seconds later. Only a streak of failures ends the run
       * with an error; hitting the two-minute cap mid-streak is still a
       * timeout, because that is what the operator has been waiting on.
       */
      if (consecutiveFailures >= DIAGNOSTIC_MAX_CONSECUTIVE_POLL_FAILURES) {
        finish({
          kind: "error",
          type: data.type,
          message: API.getFriendlyMessage(err),
        });
        return;
      }

      if (data.attempt >= DIAGNOSTIC_MAX_POLL_ATTEMPTS) {
        finish({ kind: "timeout", type: data.type });
        return;
      }

      scheduleNextPoll({
        ...data,
        attempt: data.attempt + 1,
        consecutiveFailures,
      });
      return;
    }

    if (!isMountedRef.current || data.runId !== runIdRef.current) {
      return;
    }

    /*
     * Both foreign keys cascade and hard-delete: delete the device or its
     * probe mid-run and the row is gone. BaseAPI then answers {} and
     * ModelAPI builds an EMPTY model from it, not null - a row with no id
     * that would otherwise be polled as "still pending" until the cap.
     */
    if (!row || !row.id) {
      finish({
        kind: "error",
        type: data.type,
        message: translateString(GONE_MESSAGE) || GONE_MESSAGE,
      });
      return;
    }

    if (isNetworkDeviceDiagnosticSettled(row.status)) {
      finish({
        kind:
          row.status === NetworkDeviceDiagnosticStatus.Completed
            ? "completed"
            : "failed",
        type: data.type,
        row,
      });
      return;
    }

    if (data.attempt >= DIAGNOSTIC_MAX_POLL_ATTEMPTS) {
      finish({ kind: "timeout", type: data.type });
      return;
    }

    scheduleNextPoll({
      ...data,
      attempt: data.attempt + 1,
      consecutiveFailures: 0,
    });
  };

  type ShowLatestCheckFunction = (
    row: NetworkDeviceDiagnostic,
    runId: number,
  ) => void;

  /*
   * The latest ping or traceroute, as the person would have seen it had
   * they stayed on the page: settled, its result; still waiting for its
   * probe, the wait, polled on from where its two minutes stand; waiting
   * past them, the timeout.
   */
  const showLatestCheck: ShowLatestCheckFunction = (
    row: NetworkDeviceDiagnostic,
    runId: number,
  ): void => {
    const type: NetworkDeviceDiagnosticType | undefined =
      NetworkDeviceDiagnosticTypeUtil.parse(row.diagnosticType);

    if (!type || !LATEST_CHECK_TYPES.includes(type) || !row.id) {
      return;
    }

    const requestedAt: Date | undefined = row.createdAt
      ? OneUptimeDate.fromString(row.createdAt)
      : undefined;

    setRunFacts({
      type,
      requestedAt,
      completedAt: row.completedAt
        ? OneUptimeDate.fromString(row.completedAt)
        : undefined,
      requestedByName: row.createdByUser?.name?.toString() || undefined,
    });

    if (isNetworkDeviceDiagnosticSettled(row.status)) {
      setOutcome({
        kind:
          row.status === NetworkDeviceDiagnosticStatus.Completed
            ? "completed"
            : "failed",
        type,
        row,
      });
      return;
    }

    const attempt: number | null = getResumedPollAttempt(
      requestedAt
        ? OneUptimeDate.getCurrentDate().getTime() - requestedAt.getTime()
        : 0,
    );

    if (attempt === null) {
      setOutcome({ kind: "timeout", type });
      return;
    }

    setRunningType(type);
    scheduleNextPoll({
      runId,
      diagnosticId: row.id,
      type,
      attempt,
      consecutiveFailures: 0,
    });
  };

  const networkDeviceIdString: string = options.networkDeviceId.toString();

  /*
   * The topology drawer hands this same instance the next node the operator
   * clicks (SideOver has no backdrop and the panel is not remounted), so a
   * run started for device A must never paint its result under device B.
   * Bumping the run id orphans A's in-flight read; the panel also keys the
   * section per node, but a reused instance has to be safe on its own.
   * The device read, and the latest check's, follow the same switch, for
   * the same reason.
   */
  useEffect(() => {
    runIdRef.current += 1;
    const runId: number = runIdRef.current;
    stopPolling();
    setOutcome(null);
    setRunningType(null);
    setRunFacts(null);

    let isCancelled: boolean = false;

    setDevice(null);
    setDeviceError("");
    setIsDeviceLoading(true);
    setIsLatestCheckLoading(readsLatestCheck);

    modelAPI
      .getItem<NetworkDevice>({
        modelType: NetworkDevice,
        id: options.networkDeviceId,
        select: {
          hostname: true,
          probeId: true,
          probe: {
            name: true,
          },
          monitoringMethod: true,
        },
      })
      .then((item: NetworkDevice | null) => {
        if (isCancelled) {
          return;
        }

        setDevice(item);
        setIsDeviceLoading(false);
      })
      .catch((err: unknown) => {
        if (isCancelled) {
          return;
        }

        setDeviceError(API.getFriendlyMessage(err));
        setIsDeviceLoading(false);
      });

    if (readsLatestCheck) {
      type ReadLatestCheckFunction = () => Promise<void>;

      const readLatestCheck: ReadLatestCheckFunction =
        async (): Promise<void> => {
          const result: ListResult<NetworkDeviceDiagnostic> =
            await modelAPI.getList<NetworkDeviceDiagnostic>({
              modelType: NetworkDeviceDiagnostic,
              query: {
                networkDeviceId: options.networkDeviceId,
                diagnosticType: new Includes([...LATEST_CHECK_TYPES]),
                createdAt: new GreaterThanOrEqual<Date>(
                  OneUptimeDate.addRemoveMinutes(
                    OneUptimeDate.getCurrentDate(),
                    -LATEST_CHECK_WINDOW_IN_MINUTES,
                  ),
                ),
              },
              limit: 1,
              skip: 0,
              select: {
                ...RESULT_SELECT,
                diagnosticType: true,
                createdAt: true,
                createdByUser: {
                  name: true,
                },
              },
              sort: {
                createdAt: SortOrder.Descending,
              },
            });

          /*
           * A run pressed while this read was out is newer than anything
           * it found, and the device may have been switched: either way
           * this answer is not the one on show.
           */
          if (isCancelled || runId !== runIdRef.current) {
            return;
          }

          const latest: NetworkDeviceDiagnostic | undefined = result.data[0];

          if (latest) {
            showLatestCheck(latest, runId);
          }
        };

      readLatestCheck()
        .catch(() => {
          /*
           * The latest check is what was found, not what may be done: a
           * read that failed leaves the buttons as they are, with nothing
           * shown above them.
           */
        })
        .finally(() => {
          if (!isCancelled) {
            setIsLatestCheckLoading(false);
          }
        });
    }

    return () => {
      isCancelled = true;
    };
  }, [networkDeviceIdString]);

  type RunFunction = (type: NetworkDeviceDiagnosticType) => Promise<void>;
  const startRun: RunFunction = async (
    type: NetworkDeviceDiagnosticType,
  ): Promise<void> => {
    stopPolling();
    runIdRef.current += 1;
    const runId: number = runIdRef.current;

    setOutcome(null);
    setRunningType(type);
    setRunFacts({ type, requestedAt: OneUptimeDate.getCurrentDate() });
    /*
     * A run pressed before the latest check was read is the latest now:
     * the read's answer is dropped on arrival (runId).
     */
    setIsLatestCheckLoading(false);

    try {
      const diagnostic: NetworkDeviceDiagnostic = new NetworkDeviceDiagnostic();
      diagnostic.networkDeviceId = options.networkDeviceId;
      diagnostic.diagnosticType = type;

      const response: HTTPResponse<
        | JSONObject
        | JSONArray
        | NetworkDeviceDiagnostic
        | Array<NetworkDeviceDiagnostic>
      > = await modelAPI.create<NetworkDeviceDiagnostic>({
        model: diagnostic,
        modelType: NetworkDeviceDiagnostic,
      });

      const created: NetworkDeviceDiagnostic =
        response.data as NetworkDeviceDiagnostic;
      const diagnosticId: ObjectID | null =
        created.id ||
        ((created as unknown as JSONObject)["_id"]
          ? new ObjectID(String((created as unknown as JSONObject)["_id"]))
          : null);

      if (!diagnosticId) {
        throw new Error(
          translateTemplate(
            "The diagnostic was created but its id did not come back.",
          ),
        );
      }

      if (!isMountedRef.current || runId !== runIdRef.current) {
        return;
      }

      scheduleNextPoll({
        runId,
        diagnosticId,
        type,
        attempt: 1,
        consecutiveFailures: 0,
      });
    } catch (err) {
      if (runId === runIdRef.current) {
        finish({
          kind: "error",
          type,
          message: API.getFriendlyMessage(err),
        });
      }
    }
  };

  return {
    device,
    isDeviceLoading,
    deviceError,
    isLatestCheckLoading,
    runningType,
    isRunning: runningType !== null,
    outcome,
    runFacts,
    run: (type: NetworkDeviceDiagnosticType): void => {
      startRun(type).catch(() => {
        // startRun reports its own failures through finish().
      });
    },
  };
}
