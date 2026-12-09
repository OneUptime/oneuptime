import VersionUtil, { ParsedVersion } from "../../Utils/VersionUtil";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";
import {
  InstallKindWords,
  getInstallKindWords,
  readServerInstallKind,
} from "./InstallKindWords";

/*
 * EVERY PART OF ONEUPTIME, AND THE RELEASE EACH RUNS (#12772).
 *
 * The release an install runs was the release of the one app process that
 * answered: each global probe's was a column of its own page, a global
 * Runner's a note on another, the datastores' only in the support bundle.
 * After an upgrade nothing showed what did not follow it: a probe on an old
 * image, a Runner, a pod of the last ReplicaSet.
 *
 * OneUptime Health > Versions lists them together (InstallationVersions,
 * from GET /api/admin/health/versions): the server, every server process,
 * every global probe and its replicas, every global Runner, and each
 * datastore with its version. A part of OneUptime on a release other than
 * the server's is marked (getRelease), with how to update it.
 *
 * And a global probe is no longer assumed current: OneUptime updates the
 * probes it bundles, and only when their rollout succeeds. One a minor
 * release or more from the server's, or whose replicas run different
 * releases, is a finding (getGlobalProbeReleaseSpecs).
 *
 * A release is compared by its numbers alone, as a custom probe's is
 * (VersionUtil.compareReleases, ProbeReportedVersion): nothing is said while
 * the server runs a test or pre-release build, or knows no release of its
 * own, nor of a part that says none.
 *
 * Pure, with no Node or browser APIs.
 */

/*
 * How long a server release runs before a global probe still on another one
 * is a finding: the probes follow an upgrade, and a rollout takes minutes.
 */
export const GLOBAL_PROBE_RELEASE_GRACE_MS: number = 10 * 60 * 1000;

// How long two releases among one probe's replicas run side by side before that is a finding.
export const GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS: number = 10 * 60 * 1000;

// A probe replica that has not reported for this long is gone.
export const GLOBAL_PROBE_REPLICA_FRESH_FOR_MS: number = 3 * 60 * 1000;

// The most replicas a finding names.
const REPLICAS_NAMED_AT_MOST: number = 10;

// How a part of OneUptime stands against the server's release.
export enum ComponentRelease {
  Same = "same",
  Older = "older",
  Newer = "newer",
  // The server, or the part, says no release that can be compared.
  Unknown = "unknown",
}

// A server process, from the process registry (ProcessRegistry, #12763).
export interface ComponentProcessVersion {
  role: string;
  hostname: string;
  version: string;
  build: string | null;
  startedAt: string;
}

// A global probe's replica, as it last reported (ProbeReplicaDiagnostics).
export interface ComponentProbeReplicaVersion {
  hostname: string;
  version: string | null;
}

// A global probe: the release it last reported, and each replica's.
export interface ComponentProbeVersion {
  id: string;
  name: string;
  version: string | null;
  isConnected: boolean;
  replicas: Array<ComponentProbeReplicaVersion>;
}

// A global Runner, and the release it last reported.
export interface ComponentRunnerVersion {
  id: string;
  name: string;
  version: string | null;
  isConnected: boolean;
}

// A datastore, and its version: null when it does not answer.
export interface ComponentDatastoreVersion {
  name: string;
  version: string | null;
}

// What OneUptime Health > Versions shows.
export interface InstallationVersions {
  checkedAt: string;
  // How the server was installed (ServerInstallKind), for how to update a part.
  installKind: string;
  server: {
    version: string;
    build: string | null;
    edition: string;
  };
  // Null while Valkey cannot be read.
  processes: Array<ComponentProcessVersion> | null;
  // Null while PostgreSQL cannot be read.
  globalProbes: Array<ComponentProbeVersion> | null;
  // Null while PostgreSQL cannot be read.
  globalRunners: Array<ComponentRunnerVersion> | null;
  datastores: Array<ComponentDatastoreVersion>;
}

// A global probe, as OneUptime Health's finding reads it.
export interface GlobalProbeReleaseRead {
  probeId: string;
  name: string;
  // What its replicas last said (Probe.reportedVersion); null when none.
  version: string | null;
}

// A replica of it, as it last reported (ProbeReplicaDiagnostics).
export interface GlobalProbeReplicaRead {
  hostname: string;
  reportedVersion: string | null;
  reportedAt: string;
  uptimeSeconds: number;
}

// A finding about a global probe's release, for InstallationHealth to word.
export interface GlobalProbeReleaseSpec {
  id: string;
  probeId: string;
  words: string;
  values: Record<string, string>;
}

export const GLOBAL_PROBE_RELEASE_FINDING_ID: string = "global-probe-release";

export const GLOBAL_PROBE_RELEASE_WORDS: Readonly<{
  differs: string;
  replicasDiffer: string;
  both: string;
}> = {
  differs: translationKey(
    "Global probe {{probe}} runs {{probeRelease}}; this OneUptime runs {{serverRelease}}.",
  ),
  replicasDiffer: translationKey(
    "The replicas of global probe {{probe}} run different releases: {{replicas}}. This OneUptime runs {{serverRelease}}.",
  ),
  both: translationKey(
    "Global probe {{probe}} runs {{probeRelease}}; this OneUptime runs {{serverRelease}}. Its replicas run different releases: {{replicas}}.",
  ),
};

// How to bring a global probe to the server's release, by install.
export const GLOBAL_PROBE_RELEASE_FIXES: Readonly<{
  dockerCompose: string;
  kubernetes: string;
  unknown: string;
  quickstart: string;
}> = {
  dockerCompose: translationKey(
    "Run npm run update to update the probes Docker Compose runs. A probe you started yourself: pull oneuptime/probe:{{serverRelease}} and start it again.",
  ),
  kubernetes: translationKey(
    "Run helm upgrade, and check that the probe's new pods start: kubectl rollout status deployment for the probe. A probe you started yourself: pull oneuptime/probe:{{serverRelease}} and start it again.",
  ),
  unknown: translationKey(
    "Update the probe to {{serverRelease}}: npm run update on Docker Compose, helm upgrade on Kubernetes, or pull oneuptime/probe:{{serverRelease}} and start it again for a probe you started yourself.",
  ),
  /*
   * The standalone quickstart's (#13059): its update pulls probe-1, the one
   * global probe it runs, again.
   */
  quickstart: translationKey(
    "Download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d to update probe-1, the probe the quickstart runs. A probe you started yourself: pull oneuptime/probe:{{serverRelease}} and start it again.",
  ),
};

/*
 * How to bring a global Runner to the server's release: Docker Compose and
 * the Helm chart run one each (global-runner, globalRunner), and an admin
 * may start one of their own.
 */
export const GLOBAL_RUNNER_RELEASE_FIX: string = translationKey(
  "Update the Runner to {{serverRelease}}: npm run update on Docker Compose, helm upgrade on Kubernetes, or pull oneuptime/runner:{{serverRelease}} and start it again for a Runner you started yourself.",
);

/*
 * The standalone quickstart's own (#13059): its update pulls global-runner
 * again. Docker Compose, Kubernetes and a server that cannot tell read the
 * words for both (getGlobalRunnerReleaseFix).
 */
export const GLOBAL_RUNNER_RELEASE_FIX_ON: InstallKindWords = {
  [ServerInstallKind.DockerComposeQuickstart]: translationKey(
    "Update the Runner to {{serverRelease}}: for global-runner, the Runner the quickstart runs, download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d; for a Runner you started yourself, pull oneuptime/runner:{{serverRelease}} and start it again.",
  ),
};

const timeOf: (value: string | null | undefined) => number = (
  value: string | null | undefined,
): number => {
  const time: number = Date.parse(value || "");

  return Number.isFinite(time) ? time : 0;
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

// A text as a page shows it: trimmed and bounded; null when there is none.
const readText: (value: unknown, limit?: number) => string | null = (
  value: unknown,
  limit: number = 255,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, limit) : null;
};

// A list read item by item: what is not one is left out; null when it is no list.
const readList: <T>(
  value: unknown,
  readItem: (item: Record<string, unknown>) => T | null,
) => Array<T> | null = <T>(
  value: unknown,
  readItem: (item: Record<string, unknown>) => T | null,
): Array<T> | null => {
  if (!Array.isArray(value)) {
    return null;
  }

  const items: Array<T> = [];

  for (const entry of value) {
    const item: T | null = isObject(entry) ? readItem(entry) : null;

    if (item) {
      items.push(item);
    }
  }

  return items;
};

export default class ComponentVersionsUtil {
  // What GET /admin/health/versions answered, as a page reads it back; null when it is not that.
  public static readVersions(value: unknown): InstallationVersions | null {
    if (!isObject(value) || !isObject(value["server"])) {
      return null;
    }

    const server: Record<string, unknown> = value["server"];
    const checkedAt: string | null = readText(value["checkedAt"], 64);

    if (!checkedAt) {
      return null;
    }

    return {
      checkedAt: checkedAt,
      installKind: readText(value["installKind"], 64) || "unknown",
      server: {
        version: readText(server["version"], 100) || "unknown",
        build: readText(server["build"], 100),
        edition: readText(server["edition"], 100) || "",
      },
      processes: readList<ComponentProcessVersion>(
        value["processes"],
        (item: Record<string, unknown>): ComponentProcessVersion | null => {
          const role: string | null = readText(item["role"], 64);
          const hostname: string | null = readText(item["hostname"]);

          return role && hostname
            ? {
                role: role,
                hostname: hostname,
                version: readText(item["version"], 100) || "unknown",
                build: readText(item["build"], 100),
                startedAt: readText(item["startedAt"], 64) || "",
              }
            : null;
        },
      ),
      globalProbes: readList<ComponentProbeVersion>(
        value["globalProbes"],
        (item: Record<string, unknown>): ComponentProbeVersion | null => {
          const id: string | null = readText(item["id"], 100);

          return id
            ? {
                id: id,
                name: readText(item["name"]) || id,
                version: readText(item["version"], 100),
                isConnected: item["isConnected"] === true,
                replicas:
                  readList<ComponentProbeReplicaVersion>(
                    item["replicas"],
                    (
                      replica: Record<string, unknown>,
                    ): ComponentProbeReplicaVersion | null => {
                      const hostname: string | null = readText(
                        replica["hostname"],
                      );

                      return hostname
                        ? {
                            hostname: hostname,
                            version: readText(replica["version"], 100),
                          }
                        : null;
                    },
                  ) || [],
              }
            : null;
        },
      ),
      globalRunners: readList<ComponentRunnerVersion>(
        value["globalRunners"],
        (item: Record<string, unknown>): ComponentRunnerVersion | null => {
          const id: string | null = readText(item["id"], 100);

          return id
            ? {
                id: id,
                name: readText(item["name"]) || id,
                version: readText(item["version"], 100),
                isConnected: item["isConnected"] === true,
              }
            : null;
        },
      ),
      datastores:
        readList<ComponentDatastoreVersion>(
          value["datastores"],
          (item: Record<string, unknown>): ComponentDatastoreVersion | null => {
            const name: string | null = readText(item["name"], 100);

            return name
              ? { name: name, version: readText(item["version"], 100) }
              : null;
          },
        ) || [],
    };
  }

  /*
   * The server's release, written canonically, or null when nothing is
   * compared against it: no release ("unknown" in development), or a test
   * or pre-release build.
   */
  public static getServerRelease(serverVersion: unknown): string | null {
    const server: ParsedVersion | null = VersionUtil.parse(serverVersion);

    if (!server || server.prerelease) {
      return null;
    }

    return `${server.major}.${server.minor}.${server.patch}`;
  }

  // How a part's release stands against the server's, by the numbers alone.
  public static getRelease(
    serverVersion: unknown,
    version: unknown,
  ): ComponentRelease {
    const serverRelease: string | null =
      ComponentVersionsUtil.getServerRelease(serverVersion);

    if (!serverRelease) {
      return ComponentRelease.Unknown;
    }

    const comparison: number | null = VersionUtil.compareReleases(
      version,
      serverRelease,
    );

    if (comparison === null) {
      return ComponentRelease.Unknown;
    }

    if (comparison < 0) {
      return ComponentRelease.Older;
    }

    return comparison > 0 ? ComponentRelease.Newer : ComponentRelease.Same;
  }

  // Whether two releases are a minor release or more apart; false when either says none.
  public static isMinorReleaseApart(a: unknown, b: unknown): boolean {
    const left: ParsedVersion | null = VersionUtil.parse(a);
    const right: ParsedVersion | null = VersionUtil.parse(b);

    if (!left || !right) {
      return false;
    }

    return left.major !== right.major || left.minor !== right.minor;
  }

  /*
   * The global probes to say something of: a connected one a minor release
   * or more from the server's - once the server's release has run for
   * GLOBAL_PROBE_RELEASE_GRACE_MS, when when it started is known - and one
   * whose replicas have run different releases side by side for
   * GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS, naming each replica. Nothing
   * while the server runs a test or pre-release build, or no release.
   */
  public static getGlobalProbeReleaseSpecs(data: {
    serverVersion: unknown;
    // When the server's release started running here; null when not known.
    serverReleaseSince: string | null;
    nowMs: number;
    probes: ReadonlyArray<GlobalProbeReleaseRead>;
    replicasOf: (probeId: string) => ReadonlyArray<GlobalProbeReplicaRead>;
  }): Array<GlobalProbeReleaseSpec> {
    const serverRelease: string | null = ComponentVersionsUtil.getServerRelease(
      data.serverVersion,
    );

    if (!serverRelease) {
      return [];
    }

    const isPastGrace: boolean =
      !data.serverReleaseSince ||
      timeOf(data.serverReleaseSince) <=
        data.nowMs - GLOBAL_PROBE_RELEASE_GRACE_MS;
    const specs: Array<GlobalProbeReleaseSpec> = [];

    for (const probe of data.probes) {
      const probeRelease: string | null = VersionUtil.canonicalize(
        probe.version,
      );
      const isApart: boolean =
        isPastGrace &&
        probeRelease !== null &&
        ComponentVersionsUtil.isMinorReleaseApart(probeRelease, serverRelease);
      const replicas: Array<{ hostname: string; release: string }> =
        ComponentVersionsUtil.getMixedReplicas(
          data.replicasOf(probe.probeId),
          data.nowMs,
        );

      if (!isApart && replicas.length === 0) {
        continue;
      }

      let words: string = GLOBAL_PROBE_RELEASE_WORDS.differs;

      if (isApart && replicas.length > 0) {
        words = GLOBAL_PROBE_RELEASE_WORDS.both;
      } else if (replicas.length > 0) {
        words = GLOBAL_PROBE_RELEASE_WORDS.replicasDiffer;
      }

      specs.push({
        id: `${GLOBAL_PROBE_RELEASE_FINDING_ID}-${probe.probeId}`,
        probeId: probe.probeId,
        words: words,
        values: {
          probe: probe.name || probe.probeId,
          probeRelease: probeRelease || "",
          serverRelease: serverRelease,
          replicas: ComponentVersionsUtil.describeReplicas(replicas),
        },
      });
    }

    return specs;
  }

  /*
   * A probe's replicas that still report, when they run more than one
   * release and have for GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS: each release
   * has had a replica up that long. Empty otherwise, as during a rollout.
   */
  public static getMixedReplicas(
    replicas: ReadonlyArray<GlobalProbeReplicaRead>,
    nowMs: number,
  ): Array<{ hostname: string; release: string }> {
    const fresh: Array<{ hostname: string; release: string; upMs: number }> =
      [];

    for (const replica of replicas) {
      const release: string | null = VersionUtil.canonicalize(
        replica.reportedVersion,
      );
      const reportedAtMs: number = timeOf(replica.reportedAt);

      if (
        !release ||
        !reportedAtMs ||
        reportedAtMs < nowMs - GLOBAL_PROBE_REPLICA_FRESH_FOR_MS
      ) {
        continue;
      }

      fresh.push({
        hostname: replica.hostname,
        release: release,
        // Up since it started, to now.
        upMs:
          nowMs -
          reportedAtMs +
          Math.max(0, Number(replica.uptimeSeconds) || 0) * 1000,
      });
    }

    // The longest any replica of each release has been up.
    const longestUp: Map<string, number> = new Map<string, number>();

    for (const replica of fresh) {
      longestUp.set(
        replica.release,
        Math.max(longestUp.get(replica.release) || 0, replica.upMs),
      );
    }

    if (longestUp.size < 2) {
      return [];
    }

    const sideBySideMs: number = Math.min(...Array.from(longestUp.values()));

    if (sideBySideMs < GLOBAL_PROBE_REPLICAS_MIXED_AFTER_MS) {
      return [];
    }

    return fresh
      .map(
        (replica: {
          hostname: string;
          release: string;
        }): { hostname: string; release: string } => {
          return { hostname: replica.hostname, release: replica.release };
        },
      )
      .sort(
        (
          a: { hostname: string; release: string },
          b: { hostname: string; release: string },
        ): number => {
          return (
            VersionUtil.compareReleases(a.release, b.release) ||
            a.hostname.localeCompare(b.hostname)
          );
        },
      );
  }

  // Replicas as a finding names them: "probe-7d9f-abc 18.3.0, probe-7d9f-def 18.4.0".
  public static describeReplicas(
    replicas: ReadonlyArray<{ hostname: string; release: string }>,
  ): string {
    const named: Array<string> = replicas
      .slice(0, REPLICAS_NAMED_AT_MOST)
      .map((replica: { hostname: string; release: string }): string => {
        return `${replica.hostname} ${replica.release}`;
      });

    if (replicas.length > REPLICAS_NAMED_AT_MOST) {
      named.push(`+${replicas.length - REPLICAS_NAMED_AT_MOST}`);
    }

    return named.join(", ");
  }

  // The fix for a global probe on another release, for the install.
  public static getGlobalProbeReleaseFix(installKind: string): string {
    if (installKind === "docker-compose") {
      return GLOBAL_PROBE_RELEASE_FIXES.dockerCompose;
    }

    if (installKind === ServerInstallKind.DockerComposeQuickstart) {
      return GLOBAL_PROBE_RELEASE_FIXES.quickstart;
    }

    if (installKind === "kubernetes") {
      return GLOBAL_PROBE_RELEASE_FIXES.kubernetes;
    }

    return GLOBAL_PROBE_RELEASE_FIXES.unknown;
  }

  // The fix for a global Runner on another release, for the install.
  public static getGlobalRunnerReleaseFix(installKind: string): string {
    return getInstallKindWords({
      installKind: readServerInstallKind(installKind),
      both: GLOBAL_RUNNER_RELEASE_FIX,
      byInstallKind: GLOBAL_RUNNER_RELEASE_FIX_ON,
    });
  }
}
