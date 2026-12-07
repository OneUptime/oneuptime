import { spawnSync, SpawnSyncReturns } from "child_process";
import os from "os";
import path from "path";

jest.setTimeout(900_000);

/*
 * A PROBE WITH A MEMORY LIMIT, AND FOUR SYNTHETIC CHECKS DUE AT ONCE (#12132).
 *
 * Each case runs Fixtures/SyntheticChecksUnderMemoryLimit.ts - the probe's
 * Config and SyntheticMonitor, with real Chromium checks - in a transient
 * systemd scope whose MemoryMax is the limit, as a container's is. The probe
 * reads that limit where its start script does, fits how many checks run at
 * once and how much each may hold to it, and runs the four one at a time.
 * Nothing in the scope may be killed for want of memory: memory.events'
 * oom_kill stays 0.
 *
 * Before #12132 the probe ran all four at once, each allowed 1.5 GiB. In a
 * 1.5 GiB scope the kernel then killed processes of it within seven seconds:
 * nine of them, two of the four checks failing with "Target crashed"; with
 * systemd's default OOM policy, as with Kubernetes', the whole scope was
 * stopped. In a 768 MiB scope it killed the probe's own process.
 *
 * The scope needs systemd: the user's manager (systemd-run --user), or the
 * system's through sudo without a password, running the probe as this user.
 * Where neither is there, the cases are skipped and say why.
 */

const MEBIBYTE: number = 1024 * 1024;
const PROBE_DIRECTORY: string = path.resolve(__dirname, "../../../..");
const DRIVER: string = path.join(
  __dirname,
  "Fixtures/SyntheticChecksUnderMemoryLimit.ts",
);

interface DriverResult {
  concurrency: number;
  perCheckBytes: number;
  memoryLimitBytes: number | null;
  note: string | null;
  outcomes: Array<{ result: unknown; error: string | null }>;
  mostAtOnce: number;
  memoryEvents: Record<string, number>;
}

type ScopeLauncher = (
  memoryMax: string,
  command: Array<string>,
) => Array<string>;

// systemd-run in front of a command, so it runs in a scope with that MemoryMax.
function findScopeLauncher(): ScopeLauncher | null {
  const scopeProperties: (memoryMax: string) => Array<string> = (
    memoryMax: string,
  ): Array<string> => {
    return [
      "--scope",
      "--quiet",
      "-p",
      `MemoryMax=${memoryMax}`,
      "-p",
      "MemorySwapMax=0",
      // Keep the scope when a process is killed, so the run can report it.
      "-p",
      "OOMPolicy=continue",
    ];
  };

  const userLauncher: ScopeLauncher = (
    memoryMax: string,
    command: Array<string>,
  ): Array<string> => {
    return ["systemd-run", "--user", ...scopeProperties(memoryMax), ...command];
  };

  const uid: number = process.getuid ? process.getuid() : 0;
  const gid: number = process.getgid ? process.getgid() : 0;
  const sudoLauncher: ScopeLauncher = (
    memoryMax: string,
    command: Array<string>,
  ): Array<string> => {
    return [
      "sudo",
      "-n",
      "systemd-run",
      ...scopeProperties(memoryMax),
      `--uid=${uid}`,
      `--gid=${gid}`,
      ...command,
    ];
  };

  for (const launcher of [userLauncher, sudoLauncher]) {
    const [program, ...args] = launcher("64M", ["true"]);
    const probe: SpawnSyncReturns<string> = spawnSync(program as string, args, {
      encoding: "utf8",
      timeout: 30_000,
    });
    if (probe.status === 0) {
      return launcher;
    }
  }

  return null;
}

const launcher: ScopeLauncher | null =
  process.platform === "linux" ? findScopeLauncher() : null;

if (!launcher) {
  // eslint-disable-next-line no-console
  console.warn(
    "Skipping the synthetic checks under a memory limit: they need Linux and systemd-run, as this user's (systemd-run --user) or through sudo without a password.",
  );
}

function runFourChecksWithin(memoryMax: string): DriverResult {
  /*
   * The environment is spelled out, as sudo would not pass it on: what the
   * probe needs to start, and where Playwright's browsers are.
   */
  const environment: Array<string> = [
    `PATH=${process.env["PATH"] || ""}`,
    `HOME=${process.env["HOME"] || os.homedir()}`,
    `PLAYWRIGHT_BROWSERS_PATH=${process.env["PLAYWRIGHT_BROWSERS_PATH"] || path.join(os.homedir(), ".cache/ms-playwright")}`,
    "ONEUPTIME_URL=https://oneuptime.example.com",
    "PROBE_KEY=synthetic-memory-budget-test",
    "PROBE_ID=11111111-2222-3333-4444-555555555555",
    "LOG_LEVEL=ERROR",
    "CHECKS=4",
  ];
  const [program, ...args] = (launcher as ScopeLauncher)(memoryMax, [
    "env",
    "-i",
    ...environment,
    process.execPath,
    "--require",
    "ts-node/register/transpile-only",
    DRIVER,
  ]);

  const run: SpawnSyncReturns<string> = spawnSync(program as string, args, {
    cwd: PROBE_DIRECTORY,
    encoding: "utf8",
    timeout: 600_000,
    maxBuffer: 64 * MEBIBYTE,
  });

  const line: string | undefined = run.stdout
    .split("\n")
    .find((candidate: string): boolean => {
      return candidate.startsWith("RESULT ");
    });

  if (!line) {
    throw new Error(
      `The probe in a ${memoryMax} scope reported nothing (status ${run.status}, signal ${run.signal}): status 137 is the kernel killing it for want of memory.\n${run.stderr.slice(-4000)}`,
    );
  }

  return JSON.parse(line.slice("RESULT ".length)) as DriverResult;
}

(launcher ? describe : describe.skip)(
  "four synthetic checks due at once on a probe with a memory limit",
  () => {
    test("1536 MiB, docker-compose.low-ram.yml's: one at a time, each held to the 1152 MiB left, all four pass and nothing is killed", () => {
      const result: DriverResult = runFourChecksWithin("1536M");

      expect(result.memoryLimitBytes).toBe(1536 * MEBIBYTE);
      expect(result.concurrency).toBe(1);
      expect(result.perCheckBytes).toBe(1152 * MEBIBYTE);
      expect(result.note).toBe(
        "Synthetic monitors: 1 check at a time, each held to 1.1 GiB, to fit this probe's memory limit of 1.5 GiB with 384 MiB for the probe itself. Give the probe more memory to run more at once.",
      );
      expect(result.mostAtOnce).toBe(1);
      expect(result.outcomes).toEqual([
        { result: "OneUptime", error: null },
        { result: "OneUptime", error: null },
        { result: "OneUptime", error: null },
        { result: "OneUptime", error: null },
      ]);
      expect(result.memoryEvents["oom_kill"]).toBe(0);
    });

    test("2048 MiB, the GLOBAL_PROBE_1_MEMORY_LIMIT npm start gives probe-1 on a server under 16 GB (#12514): one at a time, each held to 1.5 GiB, all four pass and nothing is killed", () => {
      const result: DriverResult = runFourChecksWithin("2048M");

      expect(result.memoryLimitBytes).toBe(2048 * MEBIBYTE);
      expect(result.concurrency).toBe(1);
      expect(result.perCheckBytes).toBe(1536 * MEBIBYTE);
      expect(result.note).toBe(
        "Synthetic monitors: 1 check at a time, each held to 1.5 GiB, to fit this probe's memory limit of 2 GiB with 384 MiB for the probe itself. Give the probe more memory to run more at once.",
      );
      expect(result.mostAtOnce).toBe(1);
      expect(result.outcomes).toEqual([
        { result: "OneUptime", error: null },
        { result: "OneUptime", error: null },
        { result: "OneUptime", error: null },
        { result: "OneUptime", error: null },
      ]);
      expect(result.memoryEvents["oom_kill"]).toBe(0);
    });

    test("768 MiB: one at a time, each held to the 384 MiB left, which the probe warns about; a check over it is stopped by the probe, not the kernel", () => {
      const result: DriverResult = runFourChecksWithin("768M");

      expect(result.memoryLimitBytes).toBe(768 * MEBIBYTE);
      expect(result.concurrency).toBe(1);
      expect(result.perCheckBytes).toBe(384 * MEBIBYTE);
      expect(result.note).toBe(
        "Synthetic monitors: a check is held to 384 MiB to fit 1 check at a time in this probe's memory limit of 768 MiB, and a browser usually takes 600 to 900 MiB, so most checks will stop at that limit and fail. Give the probe at least 2 GiB of memory.",
      );
      expect(result.mostAtOnce).toBe(1);
      expect(result.outcomes).toHaveLength(4);
      for (const outcome of result.outcomes) {
        // Passed, or stopped at its limit by the probe's watchdog.
        if (outcome.error !== null) {
          expect(outcome.error).toContain(
            `Synthetic worker process tree exceeded memory limit of ${384 * MEBIBYTE} bytes`,
          );
        }
      }
      expect(result.memoryEvents["oom_kill"]).toBe(0);
    });
  },
);
