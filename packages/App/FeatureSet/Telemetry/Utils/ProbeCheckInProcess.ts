import FleetProcessRegistry from "Common/Server/Utils/Fleet/FleetProcessRegistry";
import logger from "Common/Server/Utils/Logger";
import GlobalProbeReader from "Common/Server/Utils/Probe/GlobalProbeReader";
import { FleetRole } from "Common/Types/Fleet/FleetRole";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  PROBE_REPLICA_DIAGNOSTICS_FIELD,
  ProbeReplicaDiagnostics,
  parseProbeReplicaDiagnostics,
} from "Common/Types/Probe/ProbeReplicaDiagnostics";

/*
 * A GLOBAL PROBE THAT CHECKS IN IS A RUNNING ONEUPTIME PROCESS (#12796).
 *
 * Every /alive carries the probe replica's diagnostics: its hostname, the
 * release it runs and how long it has run (Probe/Utils/
 * ProbeReplicaDiagnosticsCollector). A global probe's say a OneUptime
 * process runs, so OneUptime Health > Support Bundle and the support
 * bundle list it beside the server's own (Fleet/FleetProcessRegistry). A
 * project's own probe is its project's, and is never listed.
 *
 * Scheduled, never awaited: /alive is answered as fast as before, and a
 * Postgres or Valkey that cannot be reached only leaves it unlisted.
 */

// When the replica started, as its diagnostics say: null when they do not.
export const probeStartedAt: (
  diagnostics: ProbeReplicaDiagnostics,
) => string | null = (diagnostics: ProbeReplicaDiagnostics): string | null => {
  const reportedAtMs: number = Date.parse(diagnostics.reportedAt);

  if (!Number.isFinite(reportedAtMs) || !(diagnostics.uptimeSeconds >= 0)) {
    return null;
  }

  return new Date(
    reportedAtMs - diagnostics.uptimeSeconds * 1000,
  ).toISOString();
};

export default class ProbeCheckInProcess {
  public static record(
    probeId: ObjectID | null,
    body: JSONObject | undefined,
  ): void {
    const sent: unknown = body?.[PROBE_REPLICA_DIAGNOSTICS_FIELD];

    if (!probeId || sent === undefined || sent === null) {
      return;
    }

    const diagnostics: ProbeReplicaDiagnostics | null =
      parseProbeReplicaDiagnostics(sent);

    if (!diagnostics) {
      return;
    }

    GlobalProbeReader.isGlobalProbe(probeId)
      .then(async (isGlobalProbe: boolean): Promise<void> => {
        if (!isGlobalProbe) {
          return;
        }

        await FleetProcessRegistry.record({
          role: FleetRole.Probe,
          hostname: diagnostics.hostname,
          version: diagnostics.reportedVersion,
          startedAt: probeStartedAt(diagnostics),
        });
      })
      .catch((err: unknown): void => {
        logger.debug(
          `Could not read whether probe ${probeId.toString()} is a global probe, so it is not listed among the running OneUptime processes.`,
        );
        logger.debug(err);
      });
  }
}
