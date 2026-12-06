import { JSONObject } from "../JSON";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeFleetProbeDiagnostics,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
} from "../Probe/ProbeReplicaDiagnostics";
import ProbeReplicaFactsUtil, {
  ProbeReplicaFacts,
} from "../Probe/ProbeReplicaFacts";
import ProbeReportedVersionUtil from "../Probe/ProbeReportedVersion";
import { translationKey } from "../Translator";

/*
 * EACH COPY OF EACH PROBE, ON THE GLOBAL PROBES PAGE (#12791).
 *
 * A probe can run as several copies - replicas - and each reports how it
 * runs every few minutes (ProbeReplicaDiagnostics, kept for 5 minutes). The
 * Global Probes page listed each probe's name, status and version only, so
 * the finding about a probe's copies sent the admin to settings the page
 * did not show. Its "Probe replicas" card now lists the copies of each
 * connected probe that reported lately: the hostname, the version, when it
 * last reported, and what is wrong with it (GET
 * /admin/health/probe-replicas, which reads what the support bundle reads).
 * Under each copy, what it reported (#12956): its checks, browser checks
 * and device polls of how many it may run at once, the results waiting and
 * dropped, its longest stall, memory, ping and browser, the number a
 * finding is about marked (ProbeReplicaFacts).
 */

export interface ProbeReplicaRow {
  instanceId: string;
  hostname: string;
  // Its release, as the Version column says it; null when it says none.
  version: string | null;
  reportedAt: string | null;
  // What is wrong with it, in the order it was found: none when nothing is.
  issues: Array<ProbeReplicaIssueKind>;
  // What it reported (#12956); left out by an answer that did not carry it.
  facts?: ProbeReplicaFacts | undefined;
}

export interface ProbeReplicasOfProbe {
  probeId: string;
  probeName: string;
  replicas: Array<ProbeReplicaRow>;
}

export interface ProbeReplicasAnswer {
  // False while PostgreSQL or Valkey, which keep them, do not answer.
  checked: boolean;
  probes: Array<ProbeReplicasOfProbe>;
}

export const UNCHECKED_PROBE_REPLICAS: ProbeReplicasAnswer = {
  checked: false,
  probes: [],
};

// What the card calls each kind of trouble a copy has.
export const PROBE_REPLICA_ISSUE_LABELS: Readonly<
  Record<ProbeReplicaIssueKind, string>
> = {
  [ProbeReplicaIssueKind.InvertedBatching]: translationKey(
    "Asks for work too often",
  ),
  [ProbeReplicaIssueKind.IcmpUnavailable]: translationKey("Cannot ping"),
  [ProbeReplicaIssueKind.PlaywrightNotReady]:
    translationKey("Browser not ready"),
  [ProbeReplicaIssueKind.LowDevShm]: translationKey("Little shared memory"),
  [ProbeReplicaIssueKind.SyntheticSaturated]: translationKey(
    "Synthetic checks waiting",
  ),
  [ProbeReplicaIssueKind.DevicePollSaturated]: translationKey(
    "Device polls waiting",
  ),
  [ProbeReplicaIssueKind.BatcherDrops]: translationKey("Dropped results"),
  [ProbeReplicaIssueKind.HighEventLoopDrift]: translationKey("Short of CPU"),
};

const ISSUE_KINDS: ReadonlyArray<string> = Object.values(ProbeReplicaIssueKind);

const byName: (a: string, b: string) => number = (
  a: string,
  b: string,
): number => {
  return a.localeCompare(b);
};

// The answer of GET /admin/health/probe-replicas, from the fleet's reports.
export function getProbeReplicasAnswer(
  fleet: ProbeFleetDiagnosticsSummary | null,
): ProbeReplicasAnswer {
  if (!fleet) {
    return UNCHECKED_PROBE_REPLICAS;
  }

  return {
    checked: true,
    probes: fleet.probes
      .map((probe: ProbeFleetProbeDiagnostics): ProbeReplicasOfProbe => {
        const issues: Map<string, Array<ProbeReplicaIssueKind>> = new Map<
          string,
          Array<ProbeReplicaIssueKind>
        >();

        for (const issue of probe.evaluation?.issues || []) {
          const kinds: Array<ProbeReplicaIssueKind> =
            issues.get(issue.instanceId) || [];

          if (!kinds.includes(issue.kind)) {
            kinds.push(issue.kind);
          }

          issues.set(issue.instanceId, kinds);
        }

        return {
          probeId: probe.probeId,
          probeName: probe.probeName,
          replicas: (probe.replicas || [])
            .map((replica: ProbeReplicaDiagnostics): ProbeReplicaRow => {
              return {
                instanceId: replica.instanceId,
                hostname: replica.hostname,
                version:
                  ProbeReportedVersionUtil.getRelease(
                    replica.reportedVersion,
                  ) ||
                  replica.reportedVersion ||
                  null,
                reportedAt: replica.reportedAt || null,
                issues: issues.get(replica.instanceId) || [],
                facts: ProbeReplicaFactsUtil.getFacts(
                  replica,
                  probe.evaluation?.issues || [],
                ),
              };
            })
            .sort((a: ProbeReplicaRow, b: ProbeReplicaRow): number => {
              return byName(a.hostname, b.hostname);
            }),
        };
      })
      .sort((a: ProbeReplicasOfProbe, b: ProbeReplicasOfProbe): number => {
        return byName(a.probeName, b.probeName);
      }),
  };
}

const readString: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value : null;
};

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const asArray: (value: unknown) => Array<unknown> = (
  value: unknown,
): Array<unknown> => {
  return Array.isArray(value) ? value : [];
};

/*
 * The answer of GET /admin/health/probe-replicas, read in a browser, or
 * null when it is not one. A probe or copy without its name is left out,
 * and an issue that is no kind OneUptime knows.
 */
export function parseProbeReplicasAnswer(
  value: unknown,
): ProbeReplicasAnswer | null {
  if (!isObject(value) || typeof value["checked"] !== "boolean") {
    return null;
  }

  const probes: Array<ProbeReplicasOfProbe> = [];

  for (const probe of asArray(value["probes"])) {
    if (!isObject(probe)) {
      continue;
    }

    const probeId: string | null = readString(probe["probeId"]);
    const probeName: string | null = readString(probe["probeName"]);

    if (!probeId || !probeName) {
      continue;
    }

    const replicas: Array<ProbeReplicaRow> = [];

    for (const replica of asArray(probe["replicas"])) {
      if (!isObject(replica)) {
        continue;
      }

      const instanceId: string | null = readString(replica["instanceId"]);
      const hostname: string | null = readString(replica["hostname"]);

      if (!instanceId || !hostname) {
        continue;
      }

      // What it reported (#12956), when the answer carries it and it reads.
      const facts: ProbeReplicaFacts | null = ProbeReplicaFactsUtil.readFacts(
        replica["facts"],
      );

      replicas.push({
        instanceId: instanceId,
        hostname: hostname,
        version: readString(replica["version"]),
        reportedAt: readString(replica["reportedAt"]),
        issues: asArray(replica["issues"]).filter(
          (kind: unknown): kind is ProbeReplicaIssueKind => {
            return typeof kind === "string" && ISSUE_KINDS.includes(kind);
          },
        ),
        ...(facts ? { facts: facts } : {}),
      });
    }

    probes.push({ probeId: probeId, probeName: probeName, replicas: replicas });
  }

  return { checked: value["checked"], probes: probes };
}
