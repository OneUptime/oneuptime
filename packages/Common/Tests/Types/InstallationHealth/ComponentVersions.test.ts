import { describe, expect, test } from "@jest/globals";
import ComponentVersionsUtil, {
  ComponentRelease,
  GLOBAL_PROBE_RELEASE_FIXES,
  GLOBAL_PROBE_RELEASE_WORDS,
  GlobalProbeReleaseRead,
  GlobalProbeReleaseSpec,
  GlobalProbeReplicaRead,
} from "../../../Types/InstallationHealth/ComponentVersions";

/*
 * EVERY PART OF ONEUPTIME, AND THE RELEASE EACH RUNS (#12772): how a part's
 * release stands against the server's, and which global probes are worth a
 * finding - one a minor release or more from the server's, once the
 * server's release has run for a while, and one whose replicas run
 * different releases side by side - while a probe on the server's release,
 * a patch apart or during a rollout says nothing.
 */

const NOW: number = Date.parse("2026-12-04T12:00:00.000Z");
const MINUTE: number = 60 * 1000;

const at: (minutesAgo: number) => string = (minutesAgo: number): string => {
  return new Date(NOW - minutesAgo * MINUTE).toISOString();
};

const probe: (
  version: string | null,
  name?: string,
) => GlobalProbeReleaseRead = (
  version: string | null,
  name: string = "Probe 1",
): GlobalProbeReleaseRead => {
  return { probeId: "probe-1-id", name: name, version: version };
};

// A replica that reported a minute ago, up for upMinutes.
const replica: (
  hostname: string,
  version: string | null,
  upMinutes: number,
) => GlobalProbeReplicaRead = (
  hostname: string,
  version: string | null,
  upMinutes: number,
): GlobalProbeReplicaRead => {
  return {
    hostname: hostname,
    reportedVersion: version,
    reportedAt: at(1),
    uptimeSeconds: (upMinutes - 1) * 60,
  };
};

const specsOf: (data: {
  serverVersion?: string;
  serverReleaseSince?: string | null;
  probes: Array<GlobalProbeReleaseRead>;
  replicas?: Array<GlobalProbeReplicaRead>;
}) => Array<GlobalProbeReleaseSpec> = (data: {
  serverVersion?: string;
  serverReleaseSince?: string | null;
  probes: Array<GlobalProbeReleaseRead>;
  replicas?: Array<GlobalProbeReplicaRead>;
}): Array<GlobalProbeReleaseSpec> => {
  return ComponentVersionsUtil.getGlobalProbeReleaseSpecs({
    serverVersion: data.serverVersion || "18.4.0",
    serverReleaseSince:
      data.serverReleaseSince === undefined ? at(60) : data.serverReleaseSince,
    nowMs: NOW,
    probes: data.probes,
    replicasOf: (): Array<GlobalProbeReplicaRead> => {
      return data.replicas || [];
    },
  });
};

describe("a part's release against the server's", () => {
  test.each([
    ["18.4.0", "18.4.0", ComponentRelease.Same],
    ["18.4.0", "18.3.2", ComponentRelease.Older],
    ["18.4.0", "18.4.1", ComponentRelease.Newer],
    // A test build of the server's own release is level with it.
    ["18.4.0", "18.4.0-test", ComponentRelease.Same],
    // A part that says no release, and a server on a test build, are not compared.
    ["18.4.0", "unknown", ComponentRelease.Unknown],
    ["18.4.0", null, ComponentRelease.Unknown],
    ["18.5.0-rc.1", "18.4.0", ComponentRelease.Unknown],
    ["unknown", "18.4.0", ComponentRelease.Unknown],
  ])(
    "a server on %p and a part on %p: %p",
    (server: string, version: string | null, expected: ComponentRelease) => {
      expect(ComponentVersionsUtil.getRelease(server, version)).toBe(expected);
    },
  );
});

describe("a global probe on another release", () => {
  test("a connected global probe one minor release behind is a finding naming both releases", () => {
    const specs: Array<GlobalProbeReleaseSpec> = specsOf({
      probes: [probe("18.3.4", "Europe")],
    });

    expect(specs).toEqual([
      {
        id: "global-probe-release-probe-1-id",
        probeId: "probe-1-id",
        words: GLOBAL_PROBE_RELEASE_WORDS.differs,
        values: {
          probe: "Europe",
          probeRelease: "18.3.4",
          serverRelease: "18.4.0",
          replicas: "",
        },
      },
    ]);
  });

  test("a probe ahead of the server by a minor release is one too", () => {
    expect(
      specsOf({ probes: [probe("18.5.0")] }).map(
        (spec: GlobalProbeReleaseSpec): string => {
          return spec.values["probeRelease"] || "";
        },
      ),
    ).toEqual(["18.5.0"]);
  });

  test("bundled probes on the server's release, a patch apart, or saying no release are no finding", () => {
    expect(
      specsOf({
        probes: [
          probe("18.4.0"),
          probe("18.4.3"),
          probe(null),
          probe("unknown"),
        ],
      }),
    ).toEqual([]);
  });

  test("while the server's release has run for less than 10 minutes the probes may still follow it, and nothing is said", () => {
    expect(
      specsOf({ probes: [probe("18.3.4")], serverReleaseSince: at(5) }),
    ).toEqual([]);
    expect(
      specsOf({ probes: [probe("18.3.4")], serverReleaseSince: at(15) }),
    ).toHaveLength(1);
    // When it started is not known: said.
    expect(
      specsOf({ probes: [probe("18.3.4")], serverReleaseSince: null }),
    ).toHaveLength(1);
  });

  test("nothing is said while the server runs a test or pre-release build, or no release", () => {
    expect(
      specsOf({ serverVersion: "18.5.0-test", probes: [probe("18.3.4")] }),
    ).toEqual([]);
    expect(
      specsOf({ serverVersion: "unknown", probes: [probe("18.3.4")] }),
    ).toEqual([]);
  });
});

describe("a global probe's replicas on different releases", () => {
  test("two replicas on different releases for 15 minutes are named, each with its release", () => {
    const specs: Array<GlobalProbeReleaseSpec> = specsOf({
      probes: [probe("18.4.0")],
      replicas: [
        replica("probe-7d9f-new", "18.4.0", 15),
        replica("probe-5c2a-old", "18.3.4", 300),
      ],
    });

    expect(specs).toHaveLength(1);
    expect(specs[0]!.words).toBe(GLOBAL_PROBE_RELEASE_WORDS.replicasDiffer);
    expect(specs[0]!.values["replicas"]).toBe(
      "probe-5c2a-old 18.3.4, probe-7d9f-new 18.4.0",
    );
    expect(specs[0]!.values["serverRelease"]).toBe("18.4.0");
  });

  test("a probe behind whose replicas differ too says both", () => {
    const specs: Array<GlobalProbeReleaseSpec> = specsOf({
      probes: [probe("18.3.4")],
      replicas: [
        replica("probe-a", "18.3.4", 300),
        replica("probe-b", "18.4.0", 20),
      ],
    });

    expect(specs[0]!.words).toBe(GLOBAL_PROBE_RELEASE_WORDS.both);
    expect(specs[0]!.values).toEqual(
      expect.objectContaining({
        probeRelease: "18.3.4",
        replicas: "probe-a 18.3.4, probe-b 18.4.0",
      }),
    );
  });

  test("a rollout - the new release up for 5 minutes beside the old - says nothing, nor does a replica gone since", () => {
    expect(
      specsOf({
        probes: [probe("18.4.0")],
        replicas: [
          replica("probe-new", "18.4.0", 5),
          replica("probe-old", "18.3.4", 300),
        ],
      }),
    ).toEqual([]);

    // The old replica stopped reporting 10 minutes ago: it is gone.
    expect(
      specsOf({
        probes: [probe("18.4.0")],
        replicas: [
          replica("probe-new", "18.4.0", 30),
          {
            hostname: "probe-old",
            reportedVersion: "18.3.4",
            reportedAt: at(10),
            uptimeSeconds: 300 * 60,
          },
        ],
      }),
    ).toEqual([]);
  });
});

test("the fix is the install's", () => {
  expect(ComponentVersionsUtil.getGlobalProbeReleaseFix("docker-compose")).toBe(
    GLOBAL_PROBE_RELEASE_FIXES.dockerCompose,
  );
  expect(ComponentVersionsUtil.getGlobalProbeReleaseFix("kubernetes")).toBe(
    GLOBAL_PROBE_RELEASE_FIXES.kubernetes,
  );
  expect(ComponentVersionsUtil.getGlobalProbeReleaseFix("unknown")).toBe(
    GLOBAL_PROBE_RELEASE_FIXES.unknown,
  );
});
