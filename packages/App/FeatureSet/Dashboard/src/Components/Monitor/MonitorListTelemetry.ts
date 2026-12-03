import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorProbe, {
  MonitorStepProbeResponse,
} from "Common/Models/DatabaseModels/MonitorProbe";
import OneUptimeDate from "Common/Types/Date";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";

export interface MonitorRowTelemetry {
  lastCheckedAt: Date | null;
  responseTimeInMs: number | null;
}

const toValidDate: (value: Date | string | undefined | null) => Date | null = (
  value: Date | string | undefined | null,
): Date | null => {
  if (!value) {
    return null;
  }

  try {
    const parsed: Date = OneUptimeDate.fromString(value);

    return Number.isNaN(parsed.getTime()) ? null : parsed;
  } catch {
    return null;
  }
};

const toFiniteResponseTime: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return null;
  }

  return value;
};

/*
 * Derives inline fleet telemetry (Last Checked + Latest Response Time) for one
 * MonitorTable row from the Monitor row itself and, for probeable monitors,
 * its batched MonitorProbe rows. Pure and React-free for direct unit testing.
 */
export function extractMonitorRowTelemetry(
  monitor: Monitor,
  probeRows?: ReadonlyArray<MonitorProbe> | undefined,
): MonitorRowTelemetry {
  const monitorType: MonitorType | undefined = monitor.monitorType;

  if (!monitorType || monitorType === MonitorType.Manual) {
    return {
      lastCheckedAt: null,
      responseTimeInMs: null,
    };
  }

  if (MonitorTypeHelper.isProbableMonitor(monitorType)) {
    const rows: ReadonlyArray<MonitorProbe> = probeRows || [];
    const enabledRows: Array<MonitorProbe> = rows.filter(
      (row: MonitorProbe): boolean => {
        return row.isEnabled !== false;
      },
    );
    const candidateRows: ReadonlyArray<MonitorProbe> =
      enabledRows.length > 0 ? enabledRows : rows;

    let latestCheckedAt: Date | null = null;
    let latestResponseAtMs: number = -1;
    let latestResponseTimeInMs: number | null = null;

    for (const row of candidateRows) {
      const rowPingAt: Date | null = toValidDate(row.lastPingAt);

      if (
        rowPingAt &&
        (!latestCheckedAt || rowPingAt.getTime() > latestCheckedAt.getTime())
      ) {
        latestCheckedAt = rowPingAt;
      }

      const log: MonitorStepProbeResponse | undefined = row.lastMonitoringLog;

      if (!log || typeof log !== "object") {
        continue;
      }

      for (const response of Object.values(log) as Array<
        ProbeMonitorResponse | undefined
      >) {
        if (!response || typeof response !== "object") {
          continue;
        }

        const stepAt: Date | null =
          toValidDate(response.monitoredAt) || rowPingAt;

        if (
          stepAt &&
          (!latestCheckedAt || stepAt.getTime() > latestCheckedAt.getTime())
        ) {
          latestCheckedAt = stepAt;
        }

        const responseMs: number | null = toFiniteResponseTime(
          response.responseTimeInMs,
        );

        if (responseMs !== null) {
          const responseTimestamp: number = stepAt ? stepAt.getTime() : 0;

          if (
            latestResponseTimeInMs === null ||
            responseTimestamp >= latestResponseAtMs
          ) {
            latestResponseAtMs = responseTimestamp;
            latestResponseTimeInMs = responseMs;
          }
        }
      }
    }

    return {
      lastCheckedAt: latestCheckedAt,
      responseTimeInMs: latestResponseTimeInMs,
    };
  }

  if (monitorType === MonitorType.Server) {
    return {
      lastCheckedAt: toValidDate(monitor.serverMonitorRequestReceivedAt),
      responseTimeInMs: null,
    };
  }

  if (monitorType === MonitorType.IncomingRequest) {
    return {
      lastCheckedAt: toValidDate(
        monitor.incomingRequestMonitorHeartbeatCheckedAt,
      ),
      responseTimeInMs: null,
    };
  }

  if (monitorType === MonitorType.IncomingEmail) {
    return {
      lastCheckedAt: toValidDate(
        monitor.incomingEmailMonitorLastEmailReceivedAt ||
          monitor.incomingEmailMonitorHeartbeatCheckedAt,
      ),
      responseTimeInMs: null,
    };
  }

  return {
    lastCheckedAt: toValidDate(monitor.telemetryMonitorLastMonitorAt),
    responseTimeInMs: null,
  };
}
