import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import HostOperatingSystem from "Common/Utils/Host/HostOperatingSystem";
import {
  HostCollectorFields,
  HostCollectorState,
  getHostCollectorErrorSummary,
  getHostCollectorState,
} from "./HostCollectorStatus";

/*
 * Where a host being added stands, for the last step of the Add Host guide
 * (HostConnectionWatch): from waiting for it, to connected, to sending its
 * data. The command on the host says when OneUptime answered; only
 * OneUptime can say whether the host's metrics and logs then arrive.
 *
 *   waiting    ─ no host has registered since the guide opened
 *   connected  ─ its collector registered; its first data is on its way
 *   reporting  ─ its first data since it registered has arrived
 *   config-failed / collector-error
 *              ─ registered, and its collector says why it may never
 *                report: the config OneUptime sent did not start, or the
 *                collector reports an error
 *
 * A stage that should have moved on by now - no host after a few minutes,
 * or no data a few minutes after it connected - says what to check, right
 * in the step (shouldOfferHostConnectionHelp).
 *
 * React-free: App tests read it.
 */

export enum HostConnectionStage {
  Waiting = "waiting",
  Connected = "connected",
  Reporting = "reporting",
  ConfigFailed = "config-failed",
  CollectorError = "collector-error",
}

/*
 * How long the step waits for a host before it says what to check. Long
 * enough to open a terminal on the host and run the command, which takes
 * about a minute.
 */
export const HOST_CONNECTION_HELP_AFTER_MS: number = 5 * 60 * 1000;

/*
 * How long a connected host may take to send its first data before the
 * step says what to check. The collector reads the host every 30 seconds,
 * and OneUptime notes its data about once a minute.
 */
export const HOST_FIRST_DATA_HELP_AFTER_MS: number = 3 * 60 * 1000;

// The columns of a host the step reads.
export interface HostConnectionFields extends HostCollectorFields {
  osType?: string | null | undefined;
  createdAt?: Date | string | null | undefined;
  collectorRegisteredAt?: Date | string | null | undefined;
  lastSeenAt?: Date | string | null | undefined;
}

function toTime(value: Date | string | null | undefined): number | null {
  if (!value) {
    return null;
  }
  const time: number = new Date(value).getTime();
  return isNaN(time) ? null : time;
}

/*
 * Its data has arrived since its collector registered. Both times are the
 * server's: OneUptime notes when the collector registered and when data
 * last arrived. A host OneUptime registers has no data yet; one installed
 * again, or handed over from a collector installed by hand, has data from
 * before - only newer data counts.
 *
 * An Android device has no OpAMP collector: it registers when its first OTLP
 * metrics arrive, so having lastSeenAt means it is already reporting.
 */
export function hasHostReportedSinceRegistering(
  host: HostConnectionFields,
): boolean {
  const lastSeenAt: number | null = toTime(host.lastSeenAt);

  if (HostOperatingSystem.isAndroid(host.osType)) {
    return lastSeenAt !== null;
  }

  const registeredAt: number | null = toTime(host.collectorRegisteredAt);

  if (lastSeenAt === null || registeredAt === null) {
    return false;
  }

  return lastSeenAt >= registeredAt;
}

export function getHostConnectionStage(
  host: HostConnectionFields | null | undefined,
  now: Date = new Date(),
): HostConnectionStage {
  if (!host) {
    return HostConnectionStage.Waiting;
  }

  if (HostOperatingSystem.isAndroid(host.osType)) {
    return hasHostReportedSinceRegistering(host)
      ? HostConnectionStage.Reporting
      : HostConnectionStage.Connected;
  }

  /*
   * What its collector says comes first: a config that did not start
   * holds even while the host sends what the last config that worked
   * collects.
   */
  switch (getHostCollectorState(host, now)) {
    case HostCollectorState.Failed:
      return HostConnectionStage.ConfigFailed;
    case HostCollectorState.Unhealthy:
      return HostConnectionStage.CollectorError;
    default:
      break;
  }

  return hasHostReportedSinceRegistering(host)
    ? HostConnectionStage.Reporting
    : HostConnectionStage.Connected;
}

/*
 * Whether the step says what to check: the host has not connected, or has
 * sent nothing since it did, for longer than it should take. A stage with
 * a reason of its own (a config that did not start, a collector error)
 * says that instead.
 */
export function shouldOfferHostConnectionHelp(data: {
  stage: HostConnectionStage;
  // How long the step has shown this stage.
  forMs: number;
}): boolean {
  switch (data.stage) {
    case HostConnectionStage.Waiting:
      return data.forMs >= HOST_CONNECTION_HELP_AFTER_MS;
    case HostConnectionStage.Connected:
      return data.forMs >= HOST_FIRST_DATA_HELP_AFTER_MS;
    default:
      return false;
  }
}

// Why its collector may never report, in one line: null when it says nothing.
export function getHostConnectionErrorSummary(
  host: HostConnectionFields | null | undefined,
  now: Date = new Date(),
): string | null {
  return host ? getHostCollectorErrorSummary(host, now) : null;
}

/*
 * What the step says once the host has registered, with {{host}} for its
 * name. English translation keys.
 */
export const HOST_CONNECTION_STAGE_SENTENCES: Record<
  Exclude<HostConnectionStage, HostConnectionStage.Waiting>,
  string
> = {
  [HostConnectionStage.Connected]: translationKey(
    "{{host}} is connected. Waiting for its first data.",
  ),
  [HostConnectionStage.Reporting]: translationKey(
    "{{host}} is connected and sending data.",
  ),
  [HostConnectionStage.ConfigFailed]: translationKey(
    "{{host}} is connected, but the config OneUptime sent did not start.",
  ),
  [HostConnectionStage.CollectorError]: translationKey(
    "{{host}} is connected, but its collector reports an error.",
  ),
};

/*
 * What the step says to check, above the command that reads the
 * collector's log. While no host has connected: the command run on the
 * host says why it could not connect. Connected, with no data: the
 * collector sends to {{address}} (this OneUptime's /otlp), which has to be
 * let through as well as the address the collector connected to.
 */
export const HOST_CONNECTION_HELP_TEXT: string = translationKey(
  "Ran the command? Its last lines say why the host could not connect, and the collector's log on the host says more:",
);

export const HOST_FIRST_DATA_HELP_TEXT: string = translationKey(
  "No data after a few minutes? A proxy or firewall between the host and OneUptime must let {{address}} through too. The collector's log says what it could not send:",
);

export const HOST_ANDROID_CONNECTION_HELP_TEXT: string = translationKey(
  "No device yet? Open the OneUptime Android Agent app on the device to check its status, make sure it was opened once (or Launch on Start is enabled), and check that the device can reach {{address}} over HTTPS.",
);
