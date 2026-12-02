import {
  extractMonitorRowTelemetry,
  MonitorRowTelemetry,
} from "./MonitorListTelemetry";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorProbe from "Common/Models/DatabaseModels/MonitorProbe";
import Includes from "Common/Types/BaseDatabase/Includes";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { MutableRefObject, useCallback, useRef, useState } from "react";

export interface UseMonitorListTelemetryResult {
  getTelemetryForMonitor: (monitor: Monitor) => MonitorRowTelemetry;
  isTelemetryLoadingForMonitor: (monitor: Monitor) => boolean;
  onMonitorsFetched: (monitors: Array<Monitor>) => void;
}

const getMonitorIdString: (monitor: Monitor) => string = (
  monitor: Monitor,
): string => {
  return (monitor._id || monitor.id?.toString() || "").toString();
};

/*
 * Batches MonitorProbe telemetry reads for the current page of MonitorTable
 * (zero N+1 queries). Synthetic monitors are fetched without lastMonitoringLog
 * so base64 screenshots are never downloaded into the fleet list.
 */
const useMonitorListTelemetry: () => UseMonitorListTelemetryResult =
  (): UseMonitorListTelemetryResult => {
    const [probeRowsByMonitorId, setProbeRowsByMonitorId] = useState<
      Record<string, Array<MonitorProbe>>
    >({});
    const [loadingMonitorIds, setLoadingMonitorIds] = useState<Set<string>>(
      new Set(),
    );
    const requestIdRef: MutableRefObject<number> = useRef<number>(0);

    const onMonitorsFetched: (monitors: Array<Monitor>) => void = useCallback(
      (monitors: Array<Monitor>): void => {
        requestIdRef.current = requestIdRef.current + 1;
        const requestId: number = requestIdRef.current;

        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

        if (
          !projectId ||
          !PermissionGate.check(new MonitorProbe(), ModelAction.Read).isAllowed
        ) {
          setLoadingMonitorIds(new Set());
          return;
        }

        const fullProbeMonitorIds: Array<ObjectID> = [];
        const lightProbeMonitorIds: Array<ObjectID> = [];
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

          if (monitor.monitorType === MonitorType.SyntheticMonitor) {
            lightProbeMonitorIds.push(new ObjectID(idString));
          } else {
            fullProbeMonitorIds.push(new ObjectID(idString));
          }
        }

        if (trackedIds.size === 0) {
          setLoadingMonitorIds(new Set());
          return;
        }

        setLoadingMonitorIds(trackedIds);

        const fetchAll: () => Promise<void> = async (): Promise<void> => {
          try {
            const requests: Array<Promise<ListResult<MonitorProbe>>> = [];

            if (fullProbeMonitorIds.length > 0) {
              requests.push(
                ModelAPI.getList<MonitorProbe>({
                  modelType: MonitorProbe,
                  query: {
                    projectId: projectId,
                    monitorId: new Includes(fullProbeMonitorIds),
                  },
                  select: {
                    monitorId: true,
                    isEnabled: true,
                    lastPingAt: true,
                    lastMonitoringLog: true,
                  },
                  limit: LIMIT_PER_PROJECT,
                  skip: 0,
                  sort: {},
                }),
              );
            }

            if (lightProbeMonitorIds.length > 0) {
              requests.push(
                ModelAPI.getList<MonitorProbe>({
                  modelType: MonitorProbe,
                  query: {
                    projectId: projectId,
                    monitorId: new Includes(lightProbeMonitorIds),
                  },
                  select: {
                    monitorId: true,
                    isEnabled: true,
                    lastPingAt: true,
                  },
                  limit: LIMIT_PER_PROJECT,
                  skip: 0,
                  sort: {},
                }),
              );
            }

            const results: Array<ListResult<MonitorProbe>> =
              await Promise.all(requests);

            if (requestId !== requestIdRef.current) {
              return;
            }

            const grouped: Record<string, Array<MonitorProbe>> = {};

            for (const result of results) {
              for (const row of result.data || []) {
                const monitorId: string = row.monitorId?.toString() || "";

                if (!monitorId) {
                  continue;
                }

                if (!grouped[monitorId]) {
                  grouped[monitorId] = [];
                }

                grouped[monitorId]!.push(row);
              }
            }

            setProbeRowsByMonitorId(grouped);
          } catch {
            // Telemetry is supplementary: leave cells as quiet dashes on failure.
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
            idString ? probeRowsByMonitorId[idString] : undefined,
          );
        },
        [probeRowsByMonitorId],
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
