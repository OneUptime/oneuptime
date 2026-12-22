import {
  extractMonitorRowTelemetry,
  MonitorRowTelemetry,
} from "./MonitorListTelemetry";
import MonitorListTelemetryApi from "./MonitorListTelemetryApi";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorProbe from "Common/Models/DatabaseModels/MonitorProbe";
import { MonitorTypeHelper } from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { MutableRefObject, useCallback, useRef, useState } from "react";

/*
 * How long a page's Last Checked and Response Time are kept through the
 * list's own reads (#12436).
 *
 * A list that keeps itself current reads its rows again as monitors change
 * - every 5 s while they do, in an outage all the time - and read the
 * page's readings again with every read. Such a read of the same monitors
 * now keeps the readings on show while they are younger than this, and
 * reads them again once they are older: at most once a minute, and never
 * while the tab is hidden, when the list reads nothing. A read the reader
 * makes (a page, a search, a filter, Refresh) reads them, and so does a
 * read that brings other monitors.
 */
export const MONITOR_TELEMETRY_KEPT_FOR_IN_MS: number = 60 * 1000;

// What onMonitorsFetched is told of the read that brought the rows.
export interface MonitorsFetchedRead {
  // The list keeping itself current, not a read the reader made.
  isBackground?: boolean | undefined;
}

export interface UseMonitorListTelemetryResult {
  getTelemetryForMonitor: (monitor: Monitor) => MonitorRowTelemetry;
  isTelemetryLoadingForMonitor: (monitor: Monitor) => boolean;
  onMonitorsFetched: (
    monitors: Array<Monitor>,
    read?: MonitorsFetchedRead,
  ) => void;
}

const getMonitorIdString: (monitor: Monitor) => string = (
  monitor: Monitor,
): string => {
  return (monitor._id || monitor.id?.toString() || "").toString();
};

/*
 * Last Checked and Response Time for the current page of MonitorTable's
 * probe-based monitors: one request for the page (zero N+1 queries) when
 * the list is read, which the server answers with two values a monitor
 * (MonitorListTelemetryApi, #12427). The probes' check responses never
 * leave the server.
 */
const useMonitorListTelemetry: () => UseMonitorListTelemetryResult =
  (): UseMonitorListTelemetryResult => {
    const [telemetryByMonitorId, setTelemetryByMonitorId] = useState<
      Map<string, MonitorRowTelemetry>
    >(new Map());
    const [loadingMonitorIds, setLoadingMonitorIds] = useState<Set<string>>(
      new Set(),
    );
    const requestIdRef: MutableRefObject<number> = useRef<number>(0);

    // The readings on show, or on their way: whose, and when they were asked.
    const shownReadingsRef: MutableRefObject<{
      key: string;
      askedAt: number;
    } | null> = useRef<{ key: string; askedAt: number } | null>(null);

    const onMonitorsFetched: (
      monitors: Array<Monitor>,
      read?: MonitorsFetchedRead,
    ) => void = useCallback(
      (monitors: Array<Monitor>, read?: MonitorsFetchedRead): void => {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

        if (
          !projectId ||
          !PermissionGate.check(new MonitorProbe(), ModelAction.Read).isAllowed
        ) {
          requestIdRef.current = requestIdRef.current + 1;
          shownReadingsRef.current = null;
          setLoadingMonitorIds(new Set());
          return;
        }

        const trackedIds: Set<string> = new Set();

        for (const monitor of monitors) {
          const idString: string = getMonitorIdString(monitor);

          if (
            !idString ||
            !monitor.monitorType ||
            !MonitorTypeHelper.isProbableMonitor(monitor.monitorType)
          ) {
            continue;
          }

          trackedIds.add(idString);
        }

        if (trackedIds.size === 0) {
          requestIdRef.current = requestIdRef.current + 1;
          shownReadingsRef.current = null;
          setLoadingMonitorIds(new Set());
          return;
        }

        // The readings on show are these monitors', and recent: keep them.
        const readingsKey: string = `${projectId.toString()}|${Array.from(
          trackedIds,
        )
          .sort()
          .join(",")}`;
        const shownReadings: { key: string; askedAt: number } | null =
          shownReadingsRef.current;

        if (
          read?.isBackground &&
          shownReadings &&
          shownReadings.key === readingsKey &&
          Date.now() - shownReadings.askedAt < MONITOR_TELEMETRY_KEPT_FOR_IN_MS
        ) {
          return;
        }

        requestIdRef.current = requestIdRef.current + 1;
        const requestId: number = requestIdRef.current;

        shownReadingsRef.current = {
          key: readingsKey,
          askedAt: Date.now(),
        };

        /*
         * A read the reader made shows the readings loading. One the list
         * makes to keep itself current keeps those on show while it reads.
         */
        setLoadingMonitorIds(read?.isBackground ? new Set() : trackedIds);

        const fetchAll: () => Promise<void> = async (): Promise<void> => {
          try {
            const telemetry: Map<string, MonitorRowTelemetry> =
              await MonitorListTelemetryApi.fetchTelemetry(
                Array.from(trackedIds),
              );

            if (requestId !== requestIdRef.current) {
              return;
            }

            setTelemetryByMonitorId(telemetry);
          } catch {
            // Telemetry is supplementary: leave cells as quiet dashes on failure.
            if (requestId === requestIdRef.current) {
              // The next read asks again.
              shownReadingsRef.current = null;
            }
          }

          if (requestId === requestIdRef.current) {
            setLoadingMonitorIds(new Set());
          }
        };

        void fetchAll();
      },
      [],
    );

    const getTelemetryForMonitor: (monitor: Monitor) => MonitorRowTelemetry =
      useCallback(
        (monitor: Monitor): MonitorRowTelemetry => {
          const idString: string = getMonitorIdString(monitor);

          return extractMonitorRowTelemetry(
            monitor,
            idString ? telemetryByMonitorId.get(idString) : undefined,
          );
        },
        [telemetryByMonitorId],
      );

    const isTelemetryLoadingForMonitor: (monitor: Monitor) => boolean =
      useCallback(
        (monitor: Monitor): boolean => {
          const idString: string = getMonitorIdString(monitor);

          return Boolean(idString && loadingMonitorIds.has(idString));
        },
        [loadingMonitorIds],
      );

    return {
      getTelemetryForMonitor,
      isTelemetryLoadingForMonitor,
      onMonitorsFetched,
    };
  };

export default useMonitorListTelemetry;
