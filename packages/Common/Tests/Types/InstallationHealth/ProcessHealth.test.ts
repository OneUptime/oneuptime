import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import ProcessHealthUtil, {
  PROCESS_BOOTS_KEPT_FOR_MS,
  PROCESS_COMPARED_SETTINGS,
  PROCESS_FINDING_IDS,
  PROCESS_LOG_FIXES,
  PROCESS_MEMORY_FIXES,
  PROCESS_MIXED_VERSIONS_BESIDE_NODE_WORDS,
  PROCESS_MIXED_VERSIONS_FIXES,
  PROCESS_MIXED_VERSIONS_WORDS,
  PROCESS_RESTARTING_WORDS,
  PROCESS_SETTINGS_DIFFER_FIXES,
  PROCESS_SETTINGS_DIFFER_WORDS,
  ProcessBootRecord,
  ProcessConfig,
  ProcessEnd,
  ProcessEndedBoot,
  ProcessFindingKind,
  ProcessFindingSpec,
  ProcessFleet,
  ProcessRunning,
  ProcessSample,
  ProcessView,
} from "../../../Types/InstallationHealth/ProcessHealth";
import { slugifyMarkdownHeading } from "../../../Utils/MarkdownSlugify";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";

/*
 * EVERY SERVER PROCESS, AS ONEUPTIME HEALTH SEES IT (#12763): what the
 * views and the boots each process writes to Valkey say - which processes
 * run, how each run of the last day ended, and what is wrong: a host that
 * keeps restarting, a heap near its limit, an event loop blocked, a role
 * gone. Restarts are counted per host, never starts per role, so a rolling
 * upgrade, a scale-out and a clean restart say nothing.
 */

const NOW: number = Date.parse("2026-12-04T12:00:00.000Z");
const MINUTE: number = 60 * 1000;
const MB: number = 1000 * 1000;

const at: (minutesAgo: number) => string = (minutesAgo: number): string => {
  return new Date(NOW - minutesAgo * MINUTE).toISOString();
};

const sample: (heapPercent: number, longestStallMs: number) => ProcessSample = (
  heapPercent: number,
  longestStallMs: number,
): ProcessSample => {
  return { heapPercent, memoryPercent: null, longestStallMs };
};

function view(overrides: Partial<ProcessView> = {}): ProcessView {
  return {
    bootId: "boot-now",
    hostname: "oneuptime-app-1",
    role: "all",
    version: "18.2.0",
    startedAt: at(5),
    reportedAt: at(0),
    heapUsedBytes: 400 * MB,
    heapLimitBytes: 2000 * MB,
    rssBytes: 600 * MB,
    memoryLimitBytes: 4000 * MB,
    longestGcPauseMs: 12,
    samples: [sample(20, 30), sample(21, 25), sample(20, 40)],
    build: null,
    config: null,
    ...overrides,
  };
}

function started(data: {
  bootId: string;
  minutesAgo: number;
  hostname?: string;
  role?: string;
  version?: string;
  previous?: {
    bootId: string;
    minutesAgo: number;
    version?: string;
    memoryPercent?: number | null;
  } | null;
}): ProcessBootRecord {
  return {
    bootId: data.bootId,
    hostname: data.hostname || "oneuptime-app-1",
    role: data.role || "all",
    version: data.version || "18.2.0",
    startedAt: at(data.minutesAgo),
    at: at(data.minutesAgo),
    event: "started",
    error: null,
    previous: data.previous
      ? {
          bootId: data.previous.bootId,
          version: data.previous.version || data.version || "18.2.0",
          startedAt: at(data.previous.minutesAgo),
          // Its last report, ten seconds before the restart.
          reportedAt: new Date(
            NOW - data.minutesAgo * MINUTE - 10 * 1000,
          ).toISOString(),
          memoryPercent:
            data.previous.memoryPercent === undefined
              ? 40
              : data.previous.memoryPercent,
        }
      : null,
  };
}

function ended(data: {
  bootId: string;
  startedMinutesAgo: number;
  minutesAgo: number;
  event: ProcessEnd.Stopped | ProcessEnd.Crashed | ProcessEnd.FailedToStart;
  error?: string | null;
  hostname?: string;
  role?: string;
  version?: string;
}): ProcessBootRecord {
  return {
    bootId: data.bootId,
    hostname: data.hostname || "oneuptime-app-1",
    role: data.role || "all",
    version: data.version || "18.2.0",
    startedAt: at(data.startedMinutesAgo),
    at: at(data.minutesAgo),
    event: data.event,
    error: data.error || null,
    previous: null,
  };
}

function fleetOf(data: {
  views?: Array<ProcessView>;
  records?: Array<ProcessBootRecord>;
  installKind?: string;
  nowMs?: number;
}): ProcessFleet {
  return ProcessHealthUtil.getFleet({
    views: data.views || [],
    records: data.records || [],
    nowMs: data.nowMs ?? NOW,
    installKind: data.installKind || "docker-compose",
  });
}

function specsOf(fleet: ProcessFleet): Array<ProcessFindingSpec> {
  return ProcessHealthUtil.getFindingSpecs(fleet);
}

function findingsOf(
  fleet: ProcessFleet | null,
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.processFindings({
    processes: fleet,
  } as InstallationHealthFacts);
}

/*
 * A host killed three times in the last half hour, each boot telling the
 * next what it last reported: boot-1 to boot-3 said nothing as they ended,
 * and boot-now reports.
 */
function killedThreeTimes(data: {
  lastMemoryPercent?: number;
  hostname?: string;
  role?: string;
}): {
  views: Array<ProcessView>;
  records: Array<ProcessBootRecord>;
} {
  const hostname: string = data.hostname || "oneuptime-app-1";
  const role: string = data.role || "all";

  return {
    views: [view({ hostname, role, startedAt: at(1) })],
    records: [
      started({ bootId: "boot-1", minutesAgo: 30, hostname, role }),
      started({
        bootId: "boot-2",
        minutesAgo: 20,
        hostname,
        role,
        previous: { bootId: "boot-1", minutesAgo: 30 },
      }),
      started({
        bootId: "boot-3",
        minutesAgo: 10,
        hostname,
        role,
        previous: { bootId: "boot-2", minutesAgo: 20 },
      }),
      started({
        bootId: "boot-now",
        minutesAgo: 1,
        hostname,
        role,
        previous: {
          bootId: "boot-3",
          minutesAgo: 10,
          memoryPercent: data.lastMemoryPercent ?? 40,
        },
      }),
    ],
  };
}

describe("a host that keeps restarting", () => {
  test("killed three times in an hour, it is named with its role and host, ended without a clean shutdown", () => {
    const fleet: ProcessFleet = fleetOf(killedThreeTimes({}));
    const findings: Array<InstallationHealthFinding> = findingsOf(fleet);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe("process-restarting-all-oneuptime-app-1");
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.title).toBe("Process restarts");
    expect(findings[0]!.words).toBe(PROCESS_RESTARTING_WORDS.unclean);
    expect(findings[0]!.sentence).toBe(
      "The app process on oneuptime-app-1 restarted 3 times in the last hour. Its last run ended without a clean shutdown.",
    );
    expect(findings[0]!.plurals).toEqual({
      restarts: { count: 3, one: "{{count}} time", other: "{{count}} times" },
    });
    // Where to read why, on Docker Compose: the service's log.
    expect(findings[0]!.fix).toBe(PROCESS_LOG_FIXES.dockerCompose);
    expect(findings[0]!.fixSentence).toBe(
      "Read what it logged before it stopped: docker compose logs app.",
    );
    expect(findings[0]!.adminPath).toBe(
      INSTALLATION_HEALTH_ADMIN_PATHS.processes,
    );
    expect(findings[0]!.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.processes);

    expect(fleet.running).toHaveLength(1);
    expect(fleet.running[0]!.uncleanRestartsLastHour).toBe(3);
    expect(
      fleet.ended.map((boot: ProcessEndedBoot): [string, ProcessEnd] => {
        return [boot.bootId, boot.end];
      }),
    ).toEqual([
      ["boot-3", ProcessEnd.Unclean],
      ["boot-2", ProcessEnd.Unclean],
      ["boot-1", ProcessEnd.Unclean],
    ]);
  });

  test("twice is not yet worth a look", () => {
    const killed: {
      views: Array<ProcessView>;
      records: Array<ProcessBootRecord>;
    } = killedThreeTimes({});

    // boot-1 is no longer kept: its successor's start says nothing of it.
    const records: Array<ProcessBootRecord> = killed.records
      .filter((record: ProcessBootRecord): boolean => {
        return record.bootId !== "boot-1";
      })
      .map((record: ProcessBootRecord): ProcessBootRecord => {
        return record.bootId === "boot-2"
          ? { ...record, previous: null }
          : record;
      });

    expect(specsOf(fleetOf({ views: killed.views, records }))).toEqual([]);
  });

  test("on Kubernetes the fix reads the pod's previous log", () => {
    const fleet: ProcessFleet = fleetOf({
      ...killedThreeTimes({
        hostname: "oneuptime-worker-5d8c-x2",
        role: "worker",
      }),
      installKind: "kubernetes",
    });
    const finding: InstallationHealthFinding = findingsOf(fleet)[0]!;

    expect(finding.sentence).toBe(
      "The worker process on oneuptime-worker-5d8c-x2 restarted 3 times in the last hour. Its last run ended without a clean shutdown.",
    );
    expect(finding.fixSentence).toBe(
      "Read what it logged before it stopped: kubectl logs --previous oneuptime-worker-5d8c-x2.",
    );
  });

  test("a last run near its memory limit probably ran out of memory, and the fix gives it more", () => {
    const compose: InstallationHealthFinding = findingsOf(
      fleetOf(killedThreeTimes({ lastMemoryPercent: 97 })),
    )[0]!;

    expect(compose.words).toBe(PROCESS_RESTARTING_WORDS.outOfMemory);
    expect(compose.sentence).toBe(
      "The app process on oneuptime-app-1 restarted 3 times in the last hour. Its last run ended without a clean shutdown, probably out of memory: it last used 97% of its memory.",
    );
    expect(compose.fix).toBe(PROCESS_MEMORY_FIXES.dockerCompose);
    // No Node.js heap to raise (#14756): its container's limit holds it, or the server's memory.
    expect(compose.fixSentence).toBe(
      "Give it more memory: if its container has a memory limit, as with the low-RAM profile, raise mem_limit of app in docker-compose.override.yml and run npm start. If it has none, give the server more memory.",
    );

    const kubernetes: InstallationHealthFinding = findingsOf(
      fleetOf({
        ...killedThreeTimes({
          lastMemoryPercent: 95,
          hostname: "oneuptime-telemetry-writer-0",
          role: "telemetry-writer",
        }),
        installKind: "kubernetes",
      }),
    )[0]!;

    expect(kubernetes.fixSentence).toBe(
      "Give it more memory: raise telemetryWriter.resources.limits.memory in your Helm values, and run helm upgrade.",
    );

    // Where OneUptime cannot tell the install, both.
    const unknown: InstallationHealthFinding = findingsOf(
      fleetOf({
        ...killedThreeTimes({ lastMemoryPercent: 95, role: "worker" }),
        installKind: "unknown",
      }),
    )[0]!;

    expect(unknown.fix).toBe(PROCESS_MEMORY_FIXES.unknown);
    expect(unknown.fixSentence).toContain("give the server more memory");
    expect(unknown.fixSentence).toContain("worker.resources.limits.memory");
    expect(unknown.fixSentence).not.toContain("NODE_MAX_HEAP_MB");
    expect(unknown.fixSentence).not.toContain("nodeMaxHeapMb");
  });

  test("ten restarts in an hour are something to fix", () => {
    const records: Array<ProcessBootRecord> = [
      started({ bootId: "boot-0", minutesAgo: 55 }),
    ];

    for (let index: number = 1; index <= 10; index++) {
      records.push(
        started({
          bootId: `boot-${index}`,
          minutesAgo: 55 - index * 5,
          previous: { bootId: `boot-${index - 1}`, minutesAgo: 60 - index * 5 },
        }),
      );
    }

    const findings: Array<InstallationHealthFinding> = findingsOf(
      fleetOf({
        views: [view({ bootId: "boot-10", startedAt: at(5) })],
        records,
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[0]!.values["restarts"]).toBe("10 times");
  });

  test("a boot that failed to start is named with its first error line, and stays listed for a day once fixed", () => {
    const error: string =
      "Authentication failed: password is incorrect, or there is no user with such name.";
    const records: Array<ProcessBootRecord> = [];

    // Three boots fail on a wrong ClickHouse password, a minute apart.
    for (let index: number = 0; index < 3; index++) {
      records.push(
        started({ bootId: `failed-${index}`, minutesAgo: 30 - index }),
        ended({
          bootId: `failed-${index}`,
          startedMinutesAgo: 30 - index,
          minutesAgo: 30 - index - 0.5,
          event: ProcessEnd.FailedToStart,
          error,
        }),
      );
    }

    // The password is fixed, and the next boot runs.
    records.push(started({ bootId: "boot-now", minutesAgo: 20 }));

    const fleet: ProcessFleet = fleetOf({
      views: [view({ startedAt: at(20) })],
      records,
    });
    const finding: InstallationHealthFinding = findingsOf(fleet)[0]!;

    expect(finding.words).toBe(PROCESS_RESTARTING_WORDS.failedToStart);
    expect(finding.sentence).toBe(
      `The app process on oneuptime-app-1 restarted 3 times in the last hour. It failed to start: ${error}`,
    );
    expect(
      fleet.ended.map((boot: ProcessEndedBoot): [ProcessEnd, string | null] => {
        return [boot.end, boot.error];
      }),
    ).toEqual([
      [ProcessEnd.FailedToStart, error],
      [ProcessEnd.FailedToStart, error],
      [ProcessEnd.FailedToStart, error],
    ]);

    // Five hours on: no longer restarting, still listed with why.
    const later: ProcessFleet = fleetOf({
      views: [view({ startedAt: at(20), reportedAt: at(-300) })],
      records,
      nowMs: NOW + 300 * MINUTE,
    });

    expect(specsOf(later)).toEqual([]);
    expect(later.ended).toHaveLength(3);
    expect(later.ended[0]!.error).toBe(error);

    // A day on, they are gone.
    const dayLater: ProcessFleet = fleetOf({
      views: [view({ startedAt: at(20), reportedAt: at(-24 * 60) })],
      records,
      nowMs: NOW + PROCESS_BOOTS_KEPT_FOR_MS,
    });

    expect(dayLater.ended).toEqual([]);
  });

  test("a crash is named with its error", () => {
    const records: Array<ProcessBootRecord> = [];

    for (let index: number = 0; index < 3; index++) {
      records.push(
        started({ bootId: `crash-${index}`, minutesAgo: 40 - index * 10 }),
        ended({
          bootId: `crash-${index}`,
          startedMinutesAgo: 40 - index * 10,
          minutesAgo: 35 - index * 10,
          event: ProcessEnd.Crashed,
          error:
            "TypeError: Cannot read properties of undefined (reading 'id')",
        }),
      );
    }

    records.push(started({ bootId: "boot-now", minutesAgo: 5 }));

    const finding: InstallationHealthFinding = findingsOf(
      fleetOf({ views: [view()], records }),
    )[0]!;

    expect(finding.words).toBe(PROCESS_RESTARTING_WORDS.crashed);
    expect(finding.sentence).toContain(
      "Its last run crashed: TypeError: Cannot read properties of undefined (reading 'id')",
    );
  });

  test("restarts more than an hour ago are not counted, and are still listed", () => {
    const killed: {
      views: Array<ProcessView>;
      records: Array<ProcessBootRecord>;
    } = killedThreeTimes({});
    const fleet: ProcessFleet = fleetOf({
      views: [view({ startedAt: at(1), reportedAt: at(-120) })],
      records: killed.records,
      nowMs: NOW + 120 * MINUTE,
    });

    expect(specsOf(fleet)).toEqual([]);
    expect(fleet.running[0]!.uncleanRestartsLastHour).toBe(0);
    expect(fleet.ended).toHaveLength(3);
  });
});

describe("what is no restart", () => {
  test("a rolling upgrade of three replicas: new pods, the old ones stopped", () => {
    const records: Array<ProcessBootRecord> = [];
    const views: Array<ProcessView> = [];

    for (const index of [1, 2, 3]) {
      records.push(
        started({
          bootId: `old-${index}`,
          minutesAgo: 600,
          hostname: `oneuptime-app-6f9d-${index}`,
        }),
        ended({
          bootId: `old-${index}`,
          startedMinutesAgo: 600,
          minutesAgo: 4 - index,
          event: ProcessEnd.Stopped,
          hostname: `oneuptime-app-6f9d-${index}`,
        }),
        started({
          bootId: `new-${index}`,
          minutesAgo: 5 - index,
          hostname: `oneuptime-app-7c4b-${index}`,
          version: "18.3.0",
        }),
      );
      views.push(
        view({
          bootId: `new-${index}`,
          hostname: `oneuptime-app-7c4b-${index}`,
          version: "18.3.0",
          startedAt: at(5 - index),
        }),
      );
    }

    const fleet: ProcessFleet = fleetOf({
      views,
      records,
      installKind: "kubernetes",
    });

    expect(specsOf(fleet)).toEqual([]);
    expect(
      fleet.running.map((process: ProcessView): string => {
        return `${process.hostname} ${process.version}`;
      }),
    ).toEqual([
      "oneuptime-app-7c4b-1 18.3.0",
      "oneuptime-app-7c4b-2 18.3.0",
      "oneuptime-app-7c4b-3 18.3.0",
    ]);
    expect(
      fleet.ended.map((boot: ProcessEndedBoot): ProcessEnd => {
        return boot.end;
      }),
    ).toEqual([ProcessEnd.Stopped, ProcessEnd.Stopped, ProcessEnd.Stopped]);
  });

  test("a rolling upgrade whose old pods were killed at the end of their grace period: they ran on other hosts", () => {
    const records: Array<ProcessBootRecord> = [];
    const views: Array<ProcessView> = [];

    for (const index of [1, 2, 3]) {
      records.push(
        started({
          bootId: `old-${index}`,
          minutesAgo: 600,
          hostname: `oneuptime-app-6f9d-${index}`,
        }),
        started({
          bootId: `new-${index}`,
          minutesAgo: 5 - index,
          hostname: `oneuptime-app-7c4b-${index}`,
          version: "18.3.0",
        }),
      );
      views.push(
        view({
          bootId: `new-${index}`,
          hostname: `oneuptime-app-7c4b-${index}`,
          version: "18.3.0",
        }),
      );
    }

    expect(specsOf(fleetOf({ views, records }))).toEqual([]);
  });

  test("docker compose restart app, three times: each run stopped cleanly", () => {
    const records: Array<ProcessBootRecord> = [
      started({ bootId: "boot-1", minutesAgo: 30 }),
    ];

    for (const index of [1, 2, 3]) {
      records.push(
        ended({
          bootId: `boot-${index}`,
          startedMinutesAgo: 40 - index * 10,
          minutesAgo: 30 - index * 10 + 1,
          event: ProcessEnd.Stopped,
        }),
        started({ bootId: `boot-${index + 1}`, minutesAgo: 30 - index * 10 }),
      );
    }

    const fleet: ProcessFleet = fleetOf({
      views: [view({ bootId: "boot-4", startedAt: at(0) })],
      records,
    });

    expect(specsOf(fleet)).toEqual([]);
    expect(fleet.running[0]!.uncleanRestartsLastHour).toBe(0);
  });

  test("a start with a new version on the same host is an update, not a restart", () => {
    const records: Array<ProcessBootRecord> = [
      started({ bootId: "boot-1", minutesAgo: 40, version: "18.0.0" }),
      started({
        bootId: "boot-2",
        minutesAgo: 30,
        version: "18.1.0",
        previous: { bootId: "boot-1", minutesAgo: 40, version: "18.0.0" },
      }),
      started({
        bootId: "boot-3",
        minutesAgo: 20,
        version: "18.2.0",
        previous: { bootId: "boot-2", minutesAgo: 30, version: "18.1.0" },
      }),
      started({
        bootId: "boot-now",
        minutesAgo: 10,
        version: "18.3.0",
        previous: { bootId: "boot-3", minutesAgo: 20, version: "18.2.0" },
      }),
    ];

    expect(
      specsOf(
        fleetOf({
          views: [view({ version: "18.3.0", startedAt: at(10) })],
          records,
        }),
      ),
    ).toEqual([]);
  });

  test("a scale-out: three first starts", () => {
    const fleet: ProcessFleet = fleetOf({
      views: [1, 2, 3].map((index: number): ProcessView => {
        return view({
          bootId: `boot-${index}`,
          hostname: `oneuptime-worker-${index}`,
          role: "worker",
        });
      }),
      records: [1, 2, 3].map((index: number): ProcessBootRecord => {
        return started({
          bootId: `boot-${index}`,
          minutesAgo: 2,
          hostname: `oneuptime-worker-${index}`,
          role: "worker",
        });
      }),
    });

    expect(specsOf(fleet)).toEqual([]);
    expect(fleet.ended).toEqual([]);
  });

  test("a process that still reports has not ended, whatever started after it on its host", () => {
    const fleet: ProcessFleet = fleetOf({
      views: [
        view({ bootId: "boot-1", startedAt: at(30) }),
        view({ bootId: "boot-2", startedAt: at(1) }),
      ],
      records: [
        started({ bootId: "boot-1", minutesAgo: 30 }),
        started({ bootId: "boot-2", minutesAgo: 1 }),
      ],
    });

    expect(fleet.ended).toEqual([]);
  });

  test("with Valkey away nothing is read, and nothing is said", () => {
    expect(ProcessHealthUtil.getFindingSpecs(null)).toEqual([]);
    expect(findingsOf(null)).toEqual([]);
    expect(
      InstallationHealthUtil.getChecked({
        queues: [],
        processes: null,
      } as unknown as InstallationHealthFacts),
    ).not.toContain(InstallationHealthCheck.Processes);
    expect(
      InstallationHealthUtil.getChecked({
        queues: [],
        processes: fleetOf({}),
      } as unknown as InstallationHealthFacts),
    ).toContain(InstallationHealthCheck.Processes);
  });
});

describe("a process under strain", () => {
  test("an event loop blocked for 2 s in each of its last three reports is named", () => {
    const fleet: ProcessFleet = fleetOf({
      views: [
        view({
          samples: [sample(30, 2000), sample(31, 2300), sample(30, 2100)],
        }),
      ],
    });
    const findings: Array<InstallationHealthFinding> = findingsOf(fleet);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      "process-event-loop-blocked-all-oneuptime-app-1",
    );
    expect(findings[0]!.title).toBe("Process event loop");
    expect(findings[0]!.sentence).toBe(
      "The app process on oneuptime-app-1 was blocked for 2\u00A0s at a time in each of its last three reports, so its requests and jobs waited.",
    );
  });

  test("a blocked loop in two of three reports, or before three reports, is not", () => {
    expect(
      specsOf(
        fleetOf({
          views: [
            view({
              samples: [sample(30, 2000), sample(31, 200), sample(30, 2100)],
            }),
          ],
        }),
      ),
    ).toEqual([]);
    expect(
      specsOf(
        fleetOf({
          views: [view({ samples: [sample(30, 2000), sample(31, 2300)] })],
        }),
      ),
    ).toEqual([]);
  });

  test("a heap above 90% of its limit in each of its last three reports is named, with the memory fix", () => {
    const finding: InstallationHealthFinding = findingsOf(
      fleetOf({
        views: [
          view({
            heapUsedBytes: 1880 * MB,
            heapLimitBytes: 2000 * MB,
            samples: [sample(92, 10), sample(94, 10), sample(95, 10)],
          }),
        ],
        installKind: "kubernetes",
      }),
    )[0]!;

    expect(finding.id).toBe("process-heap-pressure-all-oneuptime-app-1");
    expect(finding.title).toBe("Process memory");
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "The app process on oneuptime-app-1 used more than 90% of its heap (1.9\u00A0GB of 2\u00A0GB) in each of its last three reports. When the heap runs out, the process crashes and restarts.",
    );
    expect(finding.fixSentence).toBe(
      "Give it more memory: raise app.resources.limits.memory in your Helm values, and run helm upgrade.",
    );
  });

  test("above 90% of its container's memory limit in each of its last three reports, a process is named before it is ended", () => {
    const used: (percents: Array<number>) => ProcessView = (
      percents: Array<number>,
    ): ProcessView => {
      return view({
        heapUsedBytes: null,
        heapLimitBytes: null,
        rssBytes: 1900 * MB,
        memoryLimitBytes: 2000 * MB,
        samples: percents.map((percent: number): ProcessSample => {
          return {
            heapPercent: null,
            memoryPercent: percent,
            longestStallMs: 10,
          };
        }),
      });
    };
    const finding: InstallationHealthFinding = findingsOf(
      fleetOf({ views: [used([92, 94, 95])], installKind: "kubernetes" }),
    )[0]!;

    expect(finding.id).toBe("process-heap-pressure-all-oneuptime-app-1");
    expect(finding.title).toBe("Process memory");
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "The app process on oneuptime-app-1 used more than 90% of its container's memory limit (1.9\u00A0GB of 2\u00A0GB) in each of its last three reports. At the limit, the system ends the process, and it starts again.",
    );
    expect(finding.fixSentence).toBe(
      "Give it more memory: raise app.resources.limits.memory in your Helm values, and run helm upgrade.",
    );

    // In two of three reports, at 90%, or before three reports, it is not named.
    for (const percents of [
      [92, 60, 95],
      [90, 90, 90],
      [95, 96],
    ]) {
      expect(specsOf(fleetOf({ views: [used(percents)] }))).toEqual([]);
    }
  });

  test("a role gone without a clean stop is named, one scaled to zero is not", () => {
    const gone: ProcessFleet = fleetOf({
      views: [
        view(),
        view({
          bootId: "worker-1",
          hostname: "oneuptime-worker-1",
          role: "worker",
          reportedAt: at(12),
        }),
      ],
      records: [
        started({
          bootId: "worker-1",
          minutesAgo: 120,
          hostname: "oneuptime-worker-1",
          role: "worker",
        }),
      ],
    });
    const finding: InstallationHealthFinding = findingsOf(gone)[0]!;

    expect(finding.id).toBe("process-role-missing-worker");
    expect(finding.title).toBe("Missing processes");
    expect(finding.times).toEqual({ time: at(12) });
    expect(finding.sentence).toBe(
      `No worker process has reported since ${InstallationHealthUtil.formatTime(at(12))}, and the last ones did not stop cleanly: oneuptime-worker-1.`,
    );

    const scaledToZero: ProcessFleet = fleetOf({
      views: [
        view(),
        view({
          bootId: "worker-1",
          hostname: "oneuptime-worker-1",
          role: "worker",
          reportedAt: at(12),
        }),
      ],
      records: [
        ended({
          bootId: "worker-1",
          startedMinutesAgo: 120,
          minutesAgo: 12,
          event: ProcessEnd.Stopped,
          hostname: "oneuptime-worker-1",
          role: "worker",
        }),
      ],
    });

    expect(specsOf(scaledToZero)).toEqual([]);
  });
});

describe("what a process writes, read strictly", () => {
  test("a view that is not one is none", () => {
    expect(ProcessHealthUtil.readView(null)).toBe(null);
    expect(ProcessHealthUtil.readView({ bootId: "x" })).toBe(null);
    expect(
      ProcessHealthUtil.readView({ ...view(), reportedAt: "not a date" }),
    ).toBe(null);
    expect(
      ProcessHealthUtil.readView(JSON.parse(JSON.stringify(view()))),
    ).toEqual(view());
    // A report of a release before 18.8.0 does not say what share of its container's memory was used.
    expect(
      ProcessHealthUtil.readView({
        ...view(),
        samples: [{ heapPercent: 20, longestStallMs: 30 }],
      })!.samples,
    ).toEqual([sample(20, 30)]);
  });

  test("a boot record keeps an error only for a crash or a failed start, bounded and on one line", () => {
    const record: ProcessBootRecord | null = ProcessHealthUtil.readBootRecord({
      ...ended({
        bootId: "boot-1",
        startedMinutesAgo: 2,
        minutesAgo: 1,
        event: ProcessEnd.FailedToStart,
      }),
      error: `first line\u0007 ${"x".repeat(1000)}`,
    });

    expect(record!.error!.length).toBe(300);
    expect(record!.error!.startsWith("first line x")).toBe(true);
    expect(
      ProcessHealthUtil.readBootRecord({
        ...started({ bootId: "boot-1", minutesAgo: 1 }),
        error: "not kept",
      })!.error,
    ).toBe(null);
    expect(
      ProcessHealthUtil.readBootRecord({
        ...started({ bootId: "boot-1", minutesAgo: 1 }),
        event: "exploded",
      }),
    ).toBe(null);
  });

  test("an error's first line is what a boot keeps", () => {
    expect(
      ProcessHealthUtil.getFirstLine(
        new Error("\n  connect ECONNREFUSED 10.0.0.4:8123\n    at TCP"),
      ),
    ).toBe("connect ECONNREFUSED 10.0.0.4:8123");
    expect(ProcessHealthUtil.getFirstLine("plain words")).toBe("plain words");
    expect(ProcessHealthUtil.getFirstLine({ message: "from an object" })).toBe(
      "from an object",
    );
    expect(ProcessHealthUtil.getFirstLine(42)).toBe(null);
  });

  test("the fleet a browser reads back is the fleet the server sent", () => {
    const fleet: ProcessFleet = fleetOf({
      ...killedThreeTimes({ lastMemoryPercent: 93 }),
    });

    expect(
      ProcessHealthUtil.readFleet(JSON.parse(JSON.stringify(fleet))),
    ).toEqual(fleet);
    expect(ProcessHealthUtil.readFleet({ html: "<p>proxy</p>" })).toBe(null);
  });

  test("a memory use is the nearer of its limits", () => {
    expect(
      ProcessHealthUtil.getMemoryPercent({
        heapUsedBytes: 500,
        heapLimitBytes: 1000,
        rssBytes: 900,
        memoryLimitBytes: 1000,
      }),
    ).toBe(90);
    expect(
      ProcessHealthUtil.getMemoryPercent({
        heapUsedBytes: null,
        heapLimitBytes: null,
        rssBytes: 900,
        memoryLimitBytes: null,
      }),
    ).toBe(null);
  });
});

describe("the catalogue", () => {
  test("each kind's id is InstallationHealth's, and its words are the catalogue's", () => {
    expect(PROCESS_FINDING_IDS).toEqual({
      [ProcessFindingKind.Restarting]:
        InstallationHealthFindingId.ProcessRestarting,
      [ProcessFindingKind.HeapPressure]:
        InstallationHealthFindingId.ProcessHeapPressure,
      [ProcessFindingKind.EventLoopBlocked]:
        InstallationHealthFindingId.ProcessEventLoopBlocked,
      [ProcessFindingKind.RoleMissing]:
        InstallationHealthFindingId.ProcessRoleMissing,
      [ProcessFindingKind.MixedVersions]:
        InstallationHealthFindingId.ProcessMixedVersions,
      [ProcessFindingKind.SettingsDiffer]:
        InstallationHealthFindingId.ProcessSettingsDiffer,
    });
    expect(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ProcessRestarting]
        .words,
    ).toBe(PROCESS_RESTARTING_WORDS.unclean);
    expect(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.ProcessMixedVersions
      ],
    ).toEqual({
      title: "Mixed versions",
      // Every catalogue entry names its guide (#12794).
      guide: INSTALLATION_HEALTH_GUIDES.versions,
      words: PROCESS_MIXED_VERSIONS_WORDS,
      fix: PROCESS_MIXED_VERSIONS_FIXES.unknown,
      // The standalone quickstart's own (#13059); every other install reads `fix`.
      fixOn: {
        [ServerInstallKind.DockerComposeQuickstart]:
          PROCESS_MIXED_VERSIONS_FIXES.quickstart,
      },
    });
    expect(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.ProcessSettingsDiffer
      ],
    ).toEqual({
      title: "Settings differ between pods",
      guide: INSTALLATION_HEALTH_GUIDES.versions,
      words: PROCESS_SETTINGS_DIFFER_WORDS,
      fix: PROCESS_SETTINGS_DIFFER_FIXES.unknown,
      fixOn: {
        [ServerInstallKind.DockerComposeQuickstart]:
          PROCESS_SETTINGS_DIFFER_FIXES.quickstart,
      },
    });
  });

  test("every restart's words name the role, the host and the restarts", () => {
    for (const words of Object.values(PROCESS_RESTARTING_WORDS)) {
      expect(getTemplatePlaceholders(words)).toEqual(
        expect.arrayContaining(["role", "host", "restarts"]),
      );
    }
  });

  test("every value a fix names is one each finding gives", () => {
    const values: Array<string> = Object.keys(
      ProcessHealthUtil.getFixValues("worker", "oneuptime-worker-1"),
    );

    for (const fix of [
      ...Object.values(PROCESS_LOG_FIXES),
      ...Object.values(PROCESS_MEMORY_FIXES),
    ]) {
      for (const placeholder of getTemplatePlaceholders(fix)) {
        expect(values).toContain(placeholder);
      }
    }
  });

  test.each([
    INSTALLATION_HEALTH_GUIDES.processes,
    INSTALLATION_HEALTH_GUIDES.versions,
  ])(
    "the guide %s is a heading of the English docs page it names",
    (guide: string) => {
      const [page, anchor] = guide.replace("/docs/", "").split("#") as [
        string,
        string,
      ];
      const heading: RegExp = /^#{1,6} /;
      const markdown: string = fs.readFileSync(
        path.resolve(
          __dirname,
          "../../../../App/FeatureSet/Docs/Content/en",
          `${page}.md`,
        ),
        "utf8",
      );

      expect(
        markdown
          .split("\n")
          .filter((line: string): boolean => {
            return heading.test(line);
          })
          .map((line: string): string => {
            return slugifyMarkdownHeading(line.replace(heading, ""));
          }),
      ).toContain(anchor);
    },
  );
});

/*
 * WHAT THE PROCESSES DO NOT AGREE ON (#12772): each process also says its
 * build and what it reads of its settings, so OneUptime Health sees what
 * no one process can - a version, or a value of a setting every process
 * must share, that differs between them - and which processes each
 * runtime check applies to.
 */

const FINGERPRINT_A: string = "0123456789abcdef";
const FINGERPRINT_B: string = "fedcba9876543210";

function configOf(overrides: Partial<ProcessConfig> = {}): ProcessConfig {
  return {
    isTlsVerifyDisabled: false,
    isEncryptionSecretShipped: false,
    isDevelopment: false,
    invalidEnvVars: [],
    fingerprints: Object.fromEntries(
      Object.keys(PROCESS_COMPARED_SETTINGS).map(
        (name: string): [string, string] => {
          return [name, FINGERPRINT_A];
        },
      ),
    ),
    ...overrides,
  };
}

const APP: Partial<ProcessView> = {
  bootId: "app-now",
  hostname: "oneuptime-app-1",
  role: "all",
};

const WORKER: Partial<ProcessView> = {
  bootId: "worker-now",
  hostname: "oneuptime-worker-1",
  role: "worker",
};

function kindsOf(fleet: ProcessFleet): Array<ProcessFindingKind> {
  return specsOf(fleet).map((spec: ProcessFindingSpec): ProcessFindingKind => {
    return spec.kind;
  });
}

describe("processes on different versions", () => {
  test("one worker on an older version for 15 minutes is something to fix, naming that worker", () => {
    const fleet: ProcessFleet = fleetOf({
      views: [
        // The app was upgraded a quarter of an hour ago...
        view({ ...APP, version: "18.4.0", startedAt: at(15) }),
        // ...and the worker, pinned to an old tag, was not.
        view({ ...WORKER, version: "18.3.2", startedAt: at(3 * 24 * 60) }),
      ],
      installKind: "kubernetes",
    });
    const specs: Array<ProcessFindingSpec> = specsOf(fleet);

    expect(specs).toEqual([
      {
        kind: ProcessFindingKind.MixedVersions,
        id: "process-mixed-versions",
        isFix: true,
        words: PROCESS_MIXED_VERSIONS_WORDS,
        fix: PROCESS_MIXED_VERSIONS_FIXES.kubernetes,
        values: {
          versions:
            "18.3.2: worker (oneuptime-worker-1); 18.4.0: app (oneuptime-app-1)",
        },
        times: { time: at(15) },
      },
    ]);

    const [finding] = findingsOf(fleet);

    expect(finding).toMatchObject({
      id: InstallationHealthFindingId.ProcessMixedVersions,
      level: InstallationHealthLevel.Fix,
      title: "Mixed versions",
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.versions,
      guidePath: INSTALLATION_HEALTH_GUIDES.versions,
    });
    expect(finding!.sentence).toContain(
      "18.3.2: worker (oneuptime-worker-1); 18.4.0: app (oneuptime-app-1)",
    );
  });

  test("beside servers of a Node.js release it says who runs the scheduled jobs", () => {
    const [spec] = specsOf(
      fleetOf({
        views: [
          view({ ...APP, version: "18.8.0", startedAt: at(12) }),
          view({ ...WORKER, version: "18.7.6", startedAt: at(3 * 24 * 60) }),
        ],
      }),
    );

    expect(spec!.words).toBe(PROCESS_MIXED_VERSIONS_BESIDE_NODE_WORDS);
    expect(spec!.values).toEqual({
      versions:
        "18.7.6: worker (oneuptime-worker-1); 18.8.0: app (oneuptime-app-1)",
    });
  });

  test("a rolling upgrade that completes in 5 minutes says nothing, while it runs or after", () => {
    // Three minutes in: one old app pod left, the new ones up.
    const during: ProcessFleet = fleetOf({
      views: [
        view({ ...APP, version: "18.3.2", startedAt: at(2 * 24 * 60) }),
        view({
          bootId: "app-new",
          hostname: "oneuptime-app-2",
          role: "all",
          version: "18.4.0",
          startedAt: at(3),
        }),
        view({ ...WORKER, version: "18.4.0", startedAt: at(2) }),
      ],
    });
    // Done: every process on the new release.
    const after: ProcessFleet = fleetOf({
      views: [
        view({
          bootId: "app-new",
          hostname: "oneuptime-app-2",
          role: "all",
          version: "18.4.0",
          startedAt: at(5),
        }),
        view({ ...WORKER, version: "18.4.0", startedAt: at(4) }),
      ],
    });

    expect(kindsOf(during)).toEqual([]);
    expect(kindsOf(after)).toEqual([]);
  });

  test("a process that knows no version of its own is left out", () => {
    expect(
      kindsOf(
        fleetOf({
          views: [
            view({ ...APP, version: "unknown", startedAt: at(60) }),
            view({ ...WORKER, version: "18.4.0", startedAt: at(30) }),
          ],
        }),
      ),
    ).toEqual([]);
  });

  test("each version's hosts are named, at most five a role", () => {
    expect(
      ProcessHealthUtil.describeProcesses(
        [1, 2, 3, 4, 5, 6, 7].map(
          (index: number): { role: string; hostname: string } => {
            return { role: "worker", hostname: `oneuptime-worker-${index}` };
          },
        ),
      ),
    ).toBe(
      "worker (oneuptime-worker-1, oneuptime-worker-2, oneuptime-worker-3, oneuptime-worker-4, oneuptime-worker-5, +2)",
    );
    expect(
      ProcessHealthUtil.describeProcesses([
        { role: "worker", hostname: "w-1" },
        { role: "all", hostname: "a-2" },
        { role: "all", hostname: "a-1" },
      ]),
    ).toBe("app (a-1, a-2), worker (w-1)");
  });

  test("the fix is the install's", () => {
    expect(ProcessHealthUtil.getMixedVersionsFix("docker-compose")).toBe(
      PROCESS_MIXED_VERSIONS_FIXES.dockerCompose,
    );
    expect(ProcessHealthUtil.getMixedVersionsFix("kubernetes")).toBe(
      PROCESS_MIXED_VERSIONS_FIXES.kubernetes,
    );
    expect(ProcessHealthUtil.getMixedVersionsFix("unknown")).toBe(
      PROCESS_MIXED_VERSIONS_FIXES.unknown,
    );
  });
});

describe("settings that differ between processes", () => {
  test("two pods with different ENCRYPTION_SECRET values: settings differ between pods, naming the setting and the roles, never a value", () => {
    const fleet: ProcessFleet = fleetOf({
      views: [
        view({ ...APP, startedAt: at(30), config: configOf() }),
        view({
          ...WORKER,
          startedAt: at(20),
          config: configOf({
            fingerprints: {
              ...configOf().fingerprints,
              ENCRYPTION_SECRET: FINGERPRINT_B,
            },
          }),
        }),
      ],
      installKind: "docker-compose",
    });

    expect(specsOf(fleet)).toEqual([
      {
        kind: ProcessFindingKind.SettingsDiffer,
        id: "process-settings-differ",
        isFix: true,
        words: PROCESS_SETTINGS_DIFFER_WORDS,
        fix: PROCESS_SETTINGS_DIFFER_FIXES.dockerCompose,
        values: {
          settings:
            "ENCRYPTION_SECRET: app (oneuptime-app-1) \u2260 worker (oneuptime-worker-1)",
        },
        times: { time: at(20) },
      },
    ]);

    const [finding] = findingsOf(fleet);

    expect(finding).toMatchObject({
      id: InstallationHealthFindingId.ProcessSettingsDiffer,
      level: InstallationHealthLevel.Fix,
      title: "Settings differ between pods",
      guidePath: INSTALLATION_HEALTH_GUIDES.versions,
    });
    expect(finding!.sentence).toContain("ENCRYPTION_SECRET");
    // Each setting links its row in Settings > Configuration (#12880).
    expect(finding!.links).toEqual([
      {
        text: "ENCRYPTION_SECRET",
        adminPath: "/admin/settings/configuration#ENCRYPTION_SECRET",
      },
    ]);
    expect(JSON.stringify(finding)).not.toContain(FINGERPRINT_A);
    expect(JSON.stringify(finding)).not.toContain(FINGERPRINT_B);
  });

  test("a setting only some roles read is compared among them alone", () => {
    const replayLimit: (fingerprint: string) => ProcessConfig = (
      fingerprint: string,
    ): ProcessConfig => {
      return configOf({
        fingerprints: {
          ...configOf().fingerprints,
          SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: fingerprint,
        },
      });
    };

    // The telemetry writer does not read the replay limit.
    expect(
      kindsOf(
        fleetOf({
          views: [
            view({
              ...APP,
              startedAt: at(30),
              config: replayLimit(FINGERPRINT_A),
            }),
            view({
              bootId: "writer-now",
              hostname: "oneuptime-telemetry-writer-0",
              role: "telemetry-writer",
              startedAt: at(30),
              config: replayLimit(FINGERPRINT_B),
            }),
          ],
        }),
      ),
    ).toEqual([]);

    // The worker measures against it.
    expect(
      specsOf(
        fleetOf({
          views: [
            view({
              ...APP,
              startedAt: at(30),
              config: replayLimit(FINGERPRINT_A),
            }),
            view({
              ...WORKER,
              startedAt: at(30),
              config: replayLimit(FINGERPRINT_B),
            }),
          ],
        }),
      )[0]!.values["settings"],
    ).toBe(
      "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: app (oneuptime-app-1) \u2260 worker (oneuptime-worker-1)",
    );
  });

  test("a changed Secret rolling out says nothing for its first 10 minutes, nor do processes that do not say their settings", () => {
    const changed: ProcessConfig = configOf({
      fingerprints: {
        ...configOf().fingerprints,
        ENCRYPTION_SECRET: FINGERPRINT_B,
      },
    });

    expect(
      kindsOf(
        fleetOf({
          views: [
            view({ ...APP, startedAt: at(60), config: configOf() }),
            view({ ...WORKER, startedAt: at(4), config: changed }),
          ],
        }),
      ),
    ).toEqual([]);
    expect(
      kindsOf(
        fleetOf({
          views: [
            view({ ...APP, startedAt: at(60), config: null }),
            view({ ...WORKER, startedAt: at(60), config: changed }),
          ],
        }),
      ),
    ).toEqual([]);
  });

  test("the fix is the install's", () => {
    expect(ProcessHealthUtil.getSettingsDifferFix("docker-compose")).toBe(
      PROCESS_SETTINGS_DIFFER_FIXES.dockerCompose,
    );
    expect(ProcessHealthUtil.getSettingsDifferFix("kubernetes")).toBe(
      PROCESS_SETTINGS_DIFFER_FIXES.kubernetes,
    );
    expect(ProcessHealthUtil.getSettingsDifferFix("unknown")).toBe(
      PROCESS_SETTINGS_DIFFER_FIXES.unknown,
    );
  });
});

describe("what each process says of its settings", () => {
  test("is read strictly: only the settings compared, each a fingerprint, and only names of settings", () => {
    expect(ProcessHealthUtil.readConfig("yes")).toBe(null);
    expect(
      ProcessHealthUtil.readConfig({
        isTlsVerifyDisabled: "true",
        isEncryptionSecretShipped: true,
        invalidEnvVars: [
          "DATABASE_MAX_OPEN_CONNECTIONS",
          "DATABASE_MAX_OPEN_CONNECTIONS",
          "not a name; rm -rf /",
          42,
        ],
        fingerprints: {
          ENCRYPTION_SECRET: FINGERPRINT_A,
          HOST: "example.com",
          SMTP_PASSWORD: FINGERPRINT_B,
        },
      }),
    ).toEqual({
      isTlsVerifyDisabled: false,
      isEncryptionSecretShipped: true,
      isDevelopment: false,
      invalidEnvVars: ["DATABASE_MAX_OPEN_CONNECTIONS"],
      fingerprints: { ENCRYPTION_SECRET: FINGERPRINT_A },
    });
  });

  test("a view keeps its build and its settings, and a browser reads them back", () => {
    const fleet: ProcessFleet = fleetOf({
      views: [
        view({
          ...APP,
          build: "3f2a9c1",
          config: configOf({
            invalidEnvVars: ["DATABASE_MAX_OPEN_CONNECTIONS"],
          }),
        }),
      ],
    });

    expect(
      ProcessHealthUtil.readFleet(JSON.parse(JSON.stringify(fleet))),
    ).toEqual(fleet);
  });

  test("the processes each check applies to, and each invalid setting with the roles that found it", () => {
    const fleet: ProcessFleet = fleetOf({
      views: [
        view({
          ...APP,
          config: configOf({
            invalidEnvVars: ["DATABASE_STATEMENT_TIMEOUT_MS"],
          }),
        }),
        view({
          ...WORKER,
          config: configOf({
            isTlsVerifyDisabled: true,
            invalidEnvVars: [
              "DATABASE_STATEMENT_TIMEOUT_MS",
              "DATABASE_MAX_OPEN_CONNECTIONS",
            ],
          }),
        }),
        // From before #12772: it says nothing of its settings.
        view({
          bootId: "ingest-now",
          hostname: "oneuptime-ingest-1",
          role: "ingest",
          config: null,
        }),
      ],
    });

    expect(
      ProcessHealthUtil.getProcessesWhere(
        fleet,
        (config: ProcessConfig): boolean => {
          return config.isTlsVerifyDisabled;
        },
      ).map((running: ProcessRunning): string => {
        return running.hostname;
      }),
    ).toEqual(["oneuptime-worker-1"]);
    expect(ProcessHealthUtil.getInvalidEnvVars(fleet)).toEqual([
      { name: "DATABASE_MAX_OPEN_CONNECTIONS", roles: ["worker"] },
      { name: "DATABASE_STATEMENT_TIMEOUT_MS", roles: ["app", "worker"] },
    ]);
  });

  test("the fingerprints are compared on the server, and never sent", () => {
    const fleet: ProcessFleet = fleetOf({
      views: [
        view({ ...APP, config: configOf({ isTlsVerifyDisabled: true }) }),
      ],
    });
    const sent: ProcessFleet = ProcessHealthUtil.withoutFingerprints(fleet);

    expect(JSON.stringify(sent)).not.toContain(FINGERPRINT_A);
    expect(sent.running[0]!.config).toEqual({
      ...configOf({ isTlsVerifyDisabled: true }),
      fingerprints: {},
    });
    // What it was given is left as it was.
    expect(JSON.stringify(fleet)).toContain(FINGERPRINT_A);
  });
});
