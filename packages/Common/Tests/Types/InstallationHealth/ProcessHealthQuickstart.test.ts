import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ProcessHealthUtil, {
  PROCESS_EVENT_LOOP_BLOCKED_FIX,
  PROCESS_LOG_FIXES,
  PROCESS_MEMORY_FIXES,
  PROCESS_MIXED_VERSIONS_FIXES,
  PROCESS_ROLE_MISSING_FIX,
  PROCESS_ROLE_MISSING_FIX_ON,
  PROCESS_SETTINGS_DIFFER_FIXES,
  ProcessEnd,
  ProcessEndedBoot,
  ProcessFindingKind,
  ProcessFindingSpec,
  ProcessFleet,
  ProcessRunning,
  ProcessSample,
} from "../../../Types/InstallationHealth/ProcessHealth";
import { getInstallKindWords } from "../../../Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";

/*
 * THE SERVER'S PROCESSES, IN THE STANDALONE QUICKSTART'S OWN WORDS (#13059).
 *
 * The quickstart (compose.quickstart.yml) runs every role in its one app
 * container, and has no config.env, no npm start, no low-RAM profile and no
 * Helm values: its settings go in the .env beside compose.quickstart.yml,
 * docker compose -f compose.quickstart.yml up -d applies them, and its
 * update downloads compose.quickstart.yml again and pulls. Every fix the
 * processes' findings give there names its steps, while Docker Compose,
 * Kubernetes and a server that cannot tell read what they read before.
 */

const QUICKSTART: string = ServerInstallKind.DockerComposeQuickstart;

/*
 * What the quickstart has none of: config.env, npm, the full install's
 * compose files, profiles and diagnose.sh, Helm and kubectl, a bare docker
 * compose that does not name its file, and a Helm value's camelCase or
 * dotted path.
 */
const NOT_THE_QUICKSTARTS: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

// A setting's name, as config.env and the quickstart's .env write it.
const SETTING_NAME: RegExp = /\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b/g;

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const COMPOSE_QUICKSTART: string = fs.readFileSync(
  path.join(
    path.resolve(__dirname, "../../../../.."),
    "compose.quickstart.yml",
  ),
  "utf8",
);

// Whether compose.quickstart.yml reads a setting from its .env.
const isReadByTheQuickstart: (name: string) => boolean = (
  name: string,
): boolean => {
  return (
    COMPOSE_QUICKSTART.includes(`\${${name}:`) ||
    COMPOSE_QUICKSTART.includes(`\${${name}}`)
  );
};

const NOW: number = Date.parse("2026-12-08T12:00:00.000Z");
const MINUTE: number = 60 * 1000;
const MB: number = 1000 * 1000;

const at: (minutesAgo: number) => string = (minutesAgo: number): string => {
  return new Date(NOW - minutesAgo * MINUTE).toISOString();
};

const samples: (
  heapPercent: number,
  stallMs: number,
) => Array<ProcessSample> = (
  heapPercent: number,
  stallMs: number,
): Array<ProcessSample> => {
  return [1, 2, 3].map((): ProcessSample => {
    return { heapPercent: heapPercent, longestStallMs: stallMs };
  });
};

function running(overrides: Partial<ProcessRunning>): ProcessRunning {
  return {
    bootId: "boot-a",
    hostname: "3f2a9c1d0b7e",
    role: "all",
    version: "18.2.0",
    startedAt: at(30),
    reportedAt: at(0),
    heapUsedBytes: 400 * MB,
    heapLimitBytes: 2000 * MB,
    rssBytes: 600 * MB,
    memoryLimitBytes: null,
    longestGcPauseMs: 12,
    samples: samples(20, 30),
    build: null,
    config: null,
    uncleanRestartsLastHour: 0,
    ...overrides,
  };
}

// Three restarts of a host in the last hour, each ended as `end` says.
function restarts(data: {
  hostname: string;
  role: string;
  end: ProcessEnd;
  error: string | null;
  memoryPercent: number | null;
}): Array<ProcessEndedBoot> {
  return [5, 10, 15].map((minutesAgo: number): ProcessEndedBoot => {
    return {
      bootId: `${data.hostname}-${minutesAgo}`,
      hostname: data.hostname,
      role: data.role,
      version: "18.2.0",
      startedAt: at(minutesAgo + 4),
      endedAt: at(minutesAgo),
      end: data.end,
      error: data.error,
      memoryPercent: data.memoryPercent,
      isRestarted: true,
    };
  });
}

/*
 * A fleet with everything the processes' findings say wrong: two versions
 * and two ENCRYPTION_SECRETs side by side for half an hour, a heap near its
 * limit, an event loop blocked, a host that crashed and one that ran out of
 * memory three times in the last hour, and a role gone.
 */
function everythingWrong(installKind: string, role: string): ProcessFleet {
  return {
    checkedAt: new Date(NOW).toISOString(),
    installKind: installKind,
    running: [
      running({
        bootId: "boot-a",
        hostname: "3f2a9c1d0b7e",
        role: role,
        version: "18.2.0",
        samples: samples(95, 1500),
        config: {
          isTlsVerifyDisabled: false,
          isEncryptionSecretShipped: false,
          isDevelopment: false,
          invalidEnvVars: [],
          fingerprints: { ENCRYPTION_SECRET: "0123456789abcdef" },
        },
      }),
      running({
        bootId: "boot-b",
        hostname: "8c1e5d2f4a6b",
        role: role,
        version: "18.3.0",
        config: {
          isTlsVerifyDisabled: false,
          isEncryptionSecretShipped: false,
          isDevelopment: false,
          invalidEnvVars: [],
          fingerprints: { ENCRYPTION_SECRET: "fedcba9876543210" },
        },
      }),
    ],
    ended: [
      ...restarts({
        hostname: "5b7d9e1f3a2c",
        role: role,
        end: ProcessEnd.Crashed,
        error: "Error: connect ECONNREFUSED 172.18.0.3:5432",
        memoryPercent: null,
      }),
      ...restarts({
        hostname: "9a8b7c6d5e4f",
        role: role,
        end: ProcessEnd.Unclean,
        error: null,
        memoryPercent: 97,
      }),
    ],
    missingRoles: [
      { role: role, lastReportedAt: at(20), hostnames: ["1a2b3c4d5e6f"] },
    ],
  };
}

const specsOf: (fleet: ProcessFleet) => Array<ProcessFindingSpec> = (
  fleet: ProcessFleet,
): Array<ProcessFindingSpec> => {
  return ProcessHealthUtil.getFindingSpecs(fleet);
};

const filledFix: (spec: ProcessFindingSpec) => string = (
  spec: ProcessFindingSpec,
): string => {
  return fillTemplate(spec.fix, spec.values);
};

describe("the server's processes on the standalone quickstart (#13059)", () => {
  test("every finding is said, and its fix, filled, names none of config.env, npm, Helm and kubectl, and leaves no placeholder", () => {
    const specs: Array<ProcessFindingSpec> = specsOf(
      everythingWrong(QUICKSTART, "all"),
    );

    expect(
      Array.from(
        new Set(
          specs.map((spec: ProcessFindingSpec): ProcessFindingKind => {
            return spec.kind;
          }),
        ),
      ).sort(),
    ).toEqual(Object.values(ProcessFindingKind).sort());

    for (const spec of specs) {
      const fix: string = filledFix(spec);

      expect({
        id: spec.id,
        named: NOT_THE_QUICKSTARTS.exec(fix)?.[0],
        unfilled: fix.includes("{{"),
      }).toEqual({ id: spec.id, named: undefined, unfilled: false });
    }
  });

  test("each fix whose steps differ by install names the quickstart's: docker compose -f compose.quickstart.yml", () => {
    for (const spec of specsOf(everythingWrong(QUICKSTART, "all"))) {
      if (spec.kind === ProcessFindingKind.EventLoopBlocked) {
        // Its fix names no install's steps: the same on every install.
        expect(spec.fix).toBe(PROCESS_EVENT_LOOP_BLOCKED_FIX);
        continue;
      }

      expect({ id: spec.id, fix: filledFix(spec) }).toEqual({
        id: spec.id,
        fix: expect.stringContaining(
          "docker compose -f compose.quickstart.yml",
        ),
      });
    }
  });

  test("whichever role a process says, its setting is the app's heap, and its log the app's: the quickstart runs every role in its app", () => {
    for (const role of ["all", "worker", "telemetry-writer", "ingest"]) {
      const specs: Array<ProcessFindingSpec> = specsOf(
        everythingWrong(QUICKSTART, role),
      );
      const restarted: Array<string> = specs
        .filter((spec: ProcessFindingSpec): boolean => {
          return (
            spec.kind === ProcessFindingKind.Restarting ||
            spec.kind === ProcessFindingKind.HeapPressure
          );
        })
        .map(filledFix);

      expect(restarted.sort()).toEqual(
        [
          "Give it more memory: raise APP_NODE_MAX_HEAP_MB in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
          "Give it more memory: raise APP_NODE_MAX_HEAP_MB in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
          "Read what it logged before it stopped: docker compose -f compose.quickstart.yml logs app.",
        ].sort(),
      );
    }

    expect(isReadByTheQuickstart("APP_NODE_MAX_HEAP_MB")).toBe(true);
  });

  test("every setting a quickstart fix names is one compose.quickstart.yml reads from its .env", () => {
    for (const spec of specsOf(everythingWrong(QUICKSTART, "all"))) {
      for (const name of filledFix(spec).match(SETTING_NAME) || []) {
        expect({
          id: spec.id,
          name,
          read: isReadByTheQuickstart(name),
        }).toEqual({ id: spec.id, name, read: true });
      }
    }
  });

  test("the mixed versions' fix is the quickstart's update; settings that differ are set once in its .env", () => {
    const byKind: Map<ProcessFindingKind, string> = new Map<
      ProcessFindingKind,
      string
    >(
      specsOf(everythingWrong(QUICKSTART, "all")).map(
        (spec: ProcessFindingSpec): [ProcessFindingKind, string] => {
          return [spec.kind, filledFix(spec)];
        },
      ),
    );

    expect(byKind.get(ProcessFindingKind.MixedVersions)).toBe(
      "Run the update: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d, so every container is recreated on the release compose.quickstart.yml names (APP_TAG). docker compose -f compose.quickstart.yml ps shows the image each container runs.",
    );
    expect(byKind.get(ProcessFindingKind.SettingsDiffer)).toBe(
      "Set each of them once, in .env beside compose.quickstart.yml, take it out of compose.quickstart.yml or any compose file you add with -f where one service sets it, and run docker compose -f compose.quickstart.yml up -d --force-recreate so every container is recreated with it.",
    );
    expect(byKind.get(ProcessFindingKind.RoleMissing)).toBe(
      "Check that its containers are running (docker compose -f compose.quickstart.yml ps), and read their log for why they stopped: docker compose -f compose.quickstart.yml logs app.",
    );
  });

  test("each quickstart sentence has the placeholders of its Docker Compose sentence", () => {
    const pairs: Array<[string, string]> = [
      [PROCESS_LOG_FIXES.quickstart, PROCESS_LOG_FIXES.dockerCompose],
      [PROCESS_MEMORY_FIXES.quickstart, PROCESS_MEMORY_FIXES.dockerCompose],
      [
        PROCESS_MIXED_VERSIONS_FIXES.quickstart,
        PROCESS_MIXED_VERSIONS_FIXES.dockerCompose,
      ],
      [
        PROCESS_SETTINGS_DIFFER_FIXES.quickstart,
        PROCESS_SETTINGS_DIFFER_FIXES.dockerCompose,
      ],
      [
        getInstallKindWords({
          installKind: ServerInstallKind.DockerComposeQuickstart,
          both: PROCESS_ROLE_MISSING_FIX,
          byInstallKind: PROCESS_ROLE_MISSING_FIX_ON,
        }),
        PROCESS_ROLE_MISSING_FIX,
      ],
    ];

    for (const [quickstart, sibling] of pairs) {
      expect(quickstart).not.toBe(sibling);
      expect(getTemplatePlaceholders(quickstart).sort()).toEqual(
        getTemplatePlaceholders(sibling).sort(),
      );
    }
  });
});

describe("the other installs read what they read before", () => {
  test("Docker Compose, Kubernetes and a server that cannot tell keep their own fixes", () => {
    const expected: Array<[string, keyof typeof PROCESS_LOG_FIXES, string]> = [
      [
        ServerInstallKind.DockerCompose,
        "dockerCompose",
        PROCESS_ROLE_MISSING_FIX,
      ],
      [ServerInstallKind.Kubernetes, "kubernetes", PROCESS_ROLE_MISSING_FIX],
      [ServerInstallKind.Unknown, "unknown", PROCESS_ROLE_MISSING_FIX],
      ["", "unknown", PROCESS_ROLE_MISSING_FIX],
    ];

    for (const [installKind, key, roleMissing] of expected) {
      expect(ProcessHealthUtil.getLogFix(installKind)).toBe(
        PROCESS_LOG_FIXES[key],
      );
      expect(ProcessHealthUtil.getMemoryFix(installKind)).toBe(
        PROCESS_MEMORY_FIXES[key],
      );
      expect(ProcessHealthUtil.getMixedVersionsFix(installKind)).toBe(
        PROCESS_MIXED_VERSIONS_FIXES[key],
      );
      expect(ProcessHealthUtil.getSettingsDifferFix(installKind)).toBe(
        PROCESS_SETTINGS_DIFFER_FIXES[key],
      );
      expect(ProcessHealthUtil.getRoleMissingFix(installKind)).toBe(
        roleMissing,
      );
    }
  });

  test("Docker Compose still names each role's own setting and service", () => {
    const specs: Array<ProcessFindingSpec> = specsOf(
      everythingWrong(ServerInstallKind.DockerCompose, "worker"),
    );
    const restarted: Array<string> = specs
      .filter((spec: ProcessFindingSpec): boolean => {
        return spec.kind === ProcessFindingKind.Restarting;
      })
      .map(filledFix);

    expect(restarted.sort()).toEqual(
      [
        "Give it more memory: raise WORKER_NODE_MAX_HEAP_MB in config.env and run npm start. On a small server, turn on the low-RAM profile instead: set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages in config.env, then run npm start.",
        "Read what it logged before it stopped: docker compose logs worker.",
      ].sort(),
    );
    expect(ProcessHealthUtil.getFixValues("worker", "host-1")).toEqual({
      setting: "WORKER_NODE_MAX_HEAP_MB",
      component: "worker",
      service: "worker",
      host: "host-1",
    });
    expect(
      ProcessHealthUtil.getFixValues(
        "telemetry-writer",
        "host-1",
        ServerInstallKind.Kubernetes,
      ),
    ).toEqual({
      setting: "TELEMETRY_WRITER_NODE_MAX_HEAP_MB",
      component: "telemetryWriter",
      service: "telemetry-writer",
      host: "host-1",
    });
  });

  test("a role gone reads the words for both, but on the quickstart", () => {
    const roleMissingFix: (installKind: string) => string | undefined = (
      installKind: string,
    ): string | undefined => {
      return specsOf(everythingWrong(installKind, "all")).find(
        (spec: ProcessFindingSpec): boolean => {
          return spec.kind === ProcessFindingKind.RoleMissing;
        },
      )?.fix;
    };

    expect(roleMissingFix(ServerInstallKind.DockerCompose)).toBe(
      PROCESS_ROLE_MISSING_FIX,
    );
    expect(roleMissingFix(ServerInstallKind.Kubernetes)).toBe(
      PROCESS_ROLE_MISSING_FIX,
    );
    expect(roleMissingFix(ServerInstallKind.Unknown)).toBe(
      PROCESS_ROLE_MISSING_FIX,
    );
    expect(roleMissingFix(QUICKSTART)).not.toBe(PROCESS_ROLE_MISSING_FIX);
  });
});
