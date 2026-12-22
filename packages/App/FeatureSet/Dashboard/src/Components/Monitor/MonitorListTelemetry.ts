import Monitor from "Common/Models/DatabaseModels/Monitor";
import OneUptimeDate from "Common/Types/Date";
import { MonitorRowTelemetry } from "Common/Types/Monitor/MonitorListTelemetry";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";

export type { MonitorRowTelemetry };

const NO_TELEMETRY: MonitorRowTelemetry = {
  lastCheckedAt: null,
  responseTimeInMs: null,
};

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

/*
 * Derives inline fleet telemetry (Last Checked + Latest Response Time) for one
 * MonitorTable row. A probe-based monitor's comes from its probes, which the
 * server works out (POST /monitor/list-telemetry, #12427) and the list hands
 * in as `probeTelemetry`; every other monitor's comes from its own row. Pure
 * and React-free for direct unit testing.
 */
export function extractMonitorRowTelemetry(
  monitor: Monitor,
  probeTelemetry?: MonitorRowTelemetry | undefined,
): MonitorRowTelemetry {
  const monitorType: MonitorType | undefined = monitor.monitorType;

  if (!monitorType || monitorType === MonitorType.Manual) {
    return { ...NO_TELEMETRY };
  }

  if (MonitorTypeHelper.isProbableMonitor(monitorType)) {
    return probeTelemetry ? { ...probeTelemetry } : { ...NO_TELEMETRY };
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
