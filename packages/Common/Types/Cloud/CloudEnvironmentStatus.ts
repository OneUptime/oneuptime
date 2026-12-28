import type CloudResource from "../../Models/DatabaseModels/CloudResource";
import IsNull from "../BaseDatabase/IsNull";
import NotEqualOrNull from "../BaseDatabase/NotEqualOrNull";
import NotNull from "../BaseDatabase/NotNull";
import Query from "../BaseDatabase/Query";

/*
 * WHETHER AN APP PLATFORMS ENVIRONMENT REPORTS (#9751): one rule for All
 * Environments' Status column and chip, and for the counts of the strip on
 * App Platforms' Overview, which the server works out (AppPlatformsSummary,
 * #12437).
 *
 *   - Connected: its collector reports (otelCollectorStatus "connected");
 *   - Disconnected: it reported once and stopped - not connected, and last
 *     seen;
 *   - Waiting: never heard from - not connected, and never seen (just
 *     added, waiting for its first data). Grey, not red: nothing broke yet.
 *
 * A row that has never reported stores no status (NULL), so "not
 * connected" is anything but "connected", none included (NotEqualOrNull):
 * the three split every environment between them.
 */

export enum CloudEnvironmentStatus {
  Connected = "connected",
  Disconnected = "disconnected",
  Waiting = "waiting",
}

// What an environment's status is read from.
export interface CloudEnvironmentReporting {
  otelCollectorStatus?: string | null | undefined;
  lastSeenAt?: Date | string | null | undefined;
}

// An environment's status, as the Status column says it.
export function getCloudEnvironmentStatus(
  environment: CloudEnvironmentReporting,
): CloudEnvironmentStatus {
  if (environment.otelCollectorStatus === "connected") {
    return CloudEnvironmentStatus.Connected;
  }

  return environment.lastSeenAt
    ? CloudEnvironmentStatus.Disconnected
    : CloudEnvironmentStatus.Waiting;
}

export function isCloudEnvironmentStatus(
  value: unknown,
): value is CloudEnvironmentStatus {
  return (
    typeof value === "string" &&
    (Object.values(CloudEnvironmentStatus) as Array<string>).includes(value)
  );
}

// The environments of one status, as a query (getCloudEnvironmentStatus's rule).
export function buildCloudEnvironmentStatusQuery(
  status: CloudEnvironmentStatus,
): Query<CloudResource> {
  switch (status) {
    case CloudEnvironmentStatus.Connected:
      return { otelCollectorStatus: "connected" } as Query<CloudResource>;
    case CloudEnvironmentStatus.Disconnected:
      return {
        otelCollectorStatus: new NotEqualOrNull("connected"),
        lastSeenAt: new NotNull(),
      } as Query<CloudResource>;
    default:
      return {
        otelCollectorStatus: new NotEqualOrNull("connected"),
        lastSeenAt: new IsNull(),
      } as Query<CloudResource>;
  }
}
