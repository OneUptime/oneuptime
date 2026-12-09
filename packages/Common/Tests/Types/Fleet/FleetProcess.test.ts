import { describe, expect, test } from "@jest/globals";
import {
  FLEET_PROCESS_FORGET_AFTER_MS,
  FLEET_PROCESS_MAX_HOSTNAME_LENGTH,
  FLEET_PROCESS_MAX_LISTED,
  FLEET_PROCESS_MAX_VERSION_LENGTH,
  FLEET_PROCESS_REPORT_EVERY_MS,
  FLEET_PROCESS_STALE_AFTER_MS,
  FleetProcess,
  FleetProcessSource,
  FleetProcessesAnswer,
  compareFleetProcesses,
  parseFleetProcess,
  summarizeFleetProcesses,
} from "../../../Types/Fleet/FleetProcess";
import { FleetRole } from "../../../Types/Fleet/FleetRole";

/*
 * EVERY RUNNING ONEUPTIME PROCESS, WITH ITS ROLE, HOSTNAME AND VERSION
 * (#12796): what a process says of itself, read back, and the answer the
 * support bundle and OneUptime Health > Support Bundle give of them all -
 * which run, which stopped reporting, and whether they run one release.
 */

const NOW_MS: number = Date.parse("2026-12-04T12:00:00.000Z");

const seenAgo: (ms: number) => string = (ms: number): string => {
  return new Date(NOW_MS - ms).toISOString();
};

const fleetProcess: (patch?: Partial<FleetProcess>) => FleetProcess = (
  patch?: Partial<FleetProcess>,
): FleetProcess => {
  return {
    role: FleetRole.App,
    hostname: "oneuptime-app-6f7-q2",
    version: "10.0.1",
    gitSha: "a1b2c3d",
    startedAt: "2026-12-04T08:00:00.000Z",
    lastSeenAt: seenAgo(10_000),
    ...patch,
  };
};

const summarize: (processes: Array<FleetProcess>) => FleetProcessesAnswer = (
  processes: Array<FleetProcess>,
): FleetProcessesAnswer => {
  return summarizeFleetProcesses({
    processes,
    nowMs: NOW_MS,
    source: FleetProcessSource.Fleet,
    unavailableReason: null,
  });
};

describe("parseFleetProcess", () => {
  test("reads what a process said of itself", () => {
    expect(
      parseFleetProcess({
        role: "worker",
        hostname: " oneuptime-worker-7d9f8-abcde ",
        version: "10.0.1",
        gitSha: "a1b2c3d",
        startedAt: "2026-12-04T08:00:00Z",
        lastSeenAt: "2026-12-04T11:59:50Z",
      }),
    ).toEqual({
      role: FleetRole.Worker,
      hostname: "oneuptime-worker-7d9f8-abcde",
      version: "10.0.1",
      gitSha: "a1b2c3d",
      startedAt: "2026-12-04T08:00:00.000Z",
      lastSeenAt: "2026-12-04T11:59:50.000Z",
    });
  });

  test("what it did not say is null, and what it said is bounded", () => {
    expect(
      parseFleetProcess({
        role: "probe",
        hostname: "h".repeat(FLEET_PROCESS_MAX_HOSTNAME_LENGTH + 20),
        version: "v".repeat(FLEET_PROCESS_MAX_VERSION_LENGTH + 20),
        gitSha: "",
        startedAt: "not a time",
        lastSeenAt: NOW_MS,
      }),
    ).toEqual({
      role: FleetRole.Probe,
      hostname: "h".repeat(FLEET_PROCESS_MAX_HOSTNAME_LENGTH),
      version: "v".repeat(FLEET_PROCESS_MAX_VERSION_LENGTH),
      gitSha: null,
      startedAt: null,
      lastSeenAt: "2026-12-04T12:00:00.000Z",
    });
  });

  test("anything that is not a process is null", () => {
    for (const value of [
      null,
      undefined,
      "app",
      42,
      [],
      ["app", "host"],
      { hostname: "h", lastSeenAt: "2026-12-04T11:59:50Z" },
      { role: "scheduler", hostname: "h", lastSeenAt: "2026-12-04T11:59:50Z" },
      { role: "app", hostname: "   ", lastSeenAt: "2026-12-04T11:59:50Z" },
      { role: "app", hostname: "h" },
      { role: "app", hostname: "h", lastSeenAt: "yesterday" },
    ]) {
      expect(parseFleetProcess(value)).toBeNull();
    }
  });
});

describe("compareFleetProcesses", () => {
  test("lists by role, as a page does, then by hostname", () => {
    const processes: Array<FleetProcess> = [
      fleetProcess({ role: FleetRole.Runner, hostname: "runner-0" }),
      fleetProcess({ role: FleetRole.Worker, hostname: "worker-b" }),
      fleetProcess({ role: FleetRole.App, hostname: "app-1" }),
      fleetProcess({ role: FleetRole.Worker, hostname: "worker-a" }),
      fleetProcess({ role: FleetRole.Probe, hostname: "probe-0" }),
    ];

    expect(
      processes.sort(compareFleetProcesses).map((p: FleetProcess): string => {
        return `${p.role}/${p.hostname}`;
      }),
    ).toEqual([
      "app/app-1",
      "worker/worker-a",
      "worker/worker-b",
      "probe/probe-0",
      "runner/runner-0",
    ]);
  });
});

describe("summarizeFleetProcesses", () => {
  test("lists every running process, and says they run one release", () => {
    const answer: FleetProcessesAnswer = summarize([
      fleetProcess({ role: FleetRole.Worker, hostname: "worker-0" }),
      fleetProcess(),
      fleetProcess({
        role: FleetRole.Probe,
        hostname: "probe-0",
        gitSha: null,
        lastSeenAt: seenAgo(FLEET_PROCESS_STALE_AFTER_MS),
      }),
    ]);

    expect(answer).toEqual({
      source: FleetProcessSource.Fleet,
      unavailableReason: null,
      processes: [
        fleetProcess(),
        fleetProcess({ role: FleetRole.Worker, hostname: "worker-0" }),
        fleetProcess({
          role: FleetRole.Probe,
          hostname: "probe-0",
          gitSha: null,
          lastSeenAt: seenAgo(FLEET_PROCESS_STALE_AFTER_MS),
        }),
      ],
      stoppedReporting: [],
      versions: [{ version: "10.0.1", processes: 3 }],
      isMixedVersions: false,
      isTruncated: false,
      reportEverySeconds: FLEET_PROCESS_REPORT_EVERY_MS / 1000,
      staleAfterSeconds: FLEET_PROCESS_STALE_AFTER_MS / 1000,
    });
    expect(answer.reportEverySeconds).toBe(60);
    expect(answer.staleAfterSeconds).toBe(180);
  });

  test("says when the running processes do not all run one release, the most common first", () => {
    const answer: FleetProcessesAnswer = summarize([
      fleetProcess({ hostname: "app-0" }),
      fleetProcess({ hostname: "app-1" }),
      fleetProcess({
        role: FleetRole.Worker,
        hostname: "worker-left-behind",
        version: "9.9.0",
      }),
      // A process that does not say its release is not counted.
      fleetProcess({ role: FleetRole.Runner, hostname: "r", version: null }),
    ]);

    expect(answer.isMixedVersions).toBe(true);
    expect(answer.versions).toEqual([
      { version: "10.0.1", processes: 2 },
      { version: "9.9.0", processes: 1 },
    ]);
  });

  test("a process unseen for longer than it reports has stopped reporting; one unseen for a day is left out", () => {
    const answer: FleetProcessesAnswer = summarize([
      fleetProcess({ hostname: "running" }),
      fleetProcess({
        hostname: "killed-an-hour-ago",
        version: "9.9.0",
        lastSeenAt: seenAgo(60 * 60 * 1000),
      }),
      fleetProcess({
        hostname: "killed-just-now",
        version: "9.9.0",
        lastSeenAt: seenAgo(FLEET_PROCESS_STALE_AFTER_MS + 1000),
      }),
      fleetProcess({
        hostname: "gone-for-days",
        lastSeenAt: seenAgo(FLEET_PROCESS_FORGET_AFTER_MS + 1000),
      }),
      // A clock ahead of this one: running.
      fleetProcess({ hostname: "ahead", lastSeenAt: seenAgo(-30_000) }),
    ]);

    expect(
      answer.processes.map((p: FleetProcess): string => {
        return p.hostname;
      }),
    ).toEqual(["ahead", "running"]);
    // The most recently seen first.
    expect(
      answer.stoppedReporting.map((p: FleetProcess): string => {
        return p.hostname;
      }),
    ).toEqual(["killed-just-now", "killed-an-hour-ago"]);
    // Only what runs counts toward the releases.
    expect(answer.isMixedVersions).toBe(false);
  });

  test("lists at most FLEET_PROCESS_MAX_LISTED, the most recently seen, and says so", () => {
    const processes: Array<FleetProcess> = [];

    for (let i: number = 0; i < FLEET_PROCESS_MAX_LISTED + 5; i++) {
      processes.push(
        fleetProcess({
          hostname: `app-${String(i).padStart(4, "0")}`,
          lastSeenAt: seenAgo(i * 100),
        }),
      );
    }

    const answer: FleetProcessesAnswer = summarize(processes);

    expect(answer.isTruncated).toBe(true);
    expect(answer.processes).toHaveLength(FLEET_PROCESS_MAX_LISTED);
    expect(answer.processes[0]!.hostname).toBe("app-0000");
    expect(
      answer.processes.some((p: FleetProcess): boolean => {
        return (
          p.hostname ===
          `app-${String(FLEET_PROCESS_MAX_LISTED).padStart(4, "0")}`
        );
      }),
    ).toBe(false);
    // Every running one counts toward the releases.
    expect(answer.versions).toEqual([
      { version: "10.0.1", processes: FLEET_PROCESS_MAX_LISTED + 5 },
    ]);
  });

  test("says when the answer is the answering process alone, and why", () => {
    expect(
      summarizeFleetProcesses({
        processes: [fleetProcess()],
        nowMs: NOW_MS,
        source: FleetProcessSource.ThisProcess,
        unavailableReason: "Valkey is not connected.",
      }),
    ).toMatchObject({
      source: "this-process",
      unavailableReason: "Valkey is not connected.",
      processes: [fleetProcess()],
    });
  });
});
