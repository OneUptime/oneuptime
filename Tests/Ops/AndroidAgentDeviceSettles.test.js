"use strict";

/**
 * The Android agent's on-device tests wait for CI's emulator to settle
 * after its boot (#11275).
 *
 * They started the moment the Android 15 emulator was up, and a timing test
 * that takes 0.5 to 0.75 s on a settled emulator took 3.2 to 7.9 s there,
 * over its 5 s budget in 2 of 7 runs: the emulator goes on compiling and
 * setting itself up for minutes after sys.boot_completed. The on-device job
 * now runs agents/AndroidAgent/scripts/wait-for-device-to-settle.sh first,
 * which measures the device's busy share of CPU time over windows and waits
 * for three quiet ones in a row, rather than sleeping for a while.
 *
 * Here the script is run against a stand-in adb (Fixtures/StandInAdb/adb)
 * that serves the device's /proc/stat from samples each test writes, with
 * windows of no time at all, under every POSIX shell this machine has.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const AGENT = "agents/AndroidAgent";
const SCRIPT = path.join(
  REPO_ROOT,
  AGENT,
  "scripts",
  "wait-for-device-to-settle.sh",
);
const STAND_IN_ADB = path.join(__dirname, "Fixtures", "StandInAdb", "adb");
const SETTLE_LINE = "sh scripts/wait-for-device-to-settle.sh";

// The POSIX shells this machine can run the script with, by their command.
const SHELLS = [
  ["sh", ["sh"]],
  ["dash", ["dash"]],
  ["bash in POSIX mode", ["bash", "--posix"]],
  ["busybox sh", ["busybox", "sh"]],
].filter(([, command]) => {
  return (
    spawnSync(command[0], [...command.slice(1), "-c", "exit 0"], {
      encoding: "utf8",
    }).status === 0
  );
});

const scratchDirs = [];

afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

/*
 * The device's /proc/stat first lines, one a window and one before them:
 * each window spends the ticks given in each field (`busy` as user time,
 * `idle` as idle). "FAIL" is a read adb cannot make, "SAME" a counter that
 * did not move.
 */
function samplesOf(windows, options = {}) {
  // user nice system idle iowait irq softirq steal guest guest_nice
  const ticks = [52000, 300, 9000, 410000, 800, 0, 250, 0, 0, 0];
  const lines = [`cpu  ${ticks.join(" ")}`];

  for (const window of windows) {
    if (window === "FAIL" || window === "SAME") {
      lines.push(window === "FAIL" ? "FAIL" : `cpu  ${ticks.join(" ")}`);
      continue;
    }

    ticks[0] += window.busy || 0;
    ticks[3] += window.idle || 0;
    ticks[4] += window.iowait || 0;
    ticks[5] += window.irq || 0;
    ticks[6] += window.softirq || 0;
    ticks[7] += window.steal || 0;
    lines.push(`cpu  ${ticks.join(" ")}`);
  }

  return lines.map((line) => {
    return options.crlf && line !== "FAIL" ? `CRLF ${line}` : line;
  });
}

// A window that is `percent` busy, of 200 ticks: two cores for a second.
function busy(percent) {
  return { busy: percent * 2, idle: (100 - percent) * 2 };
}

// Runs the script against the stand-in adb serving `samples`.
function settle(samples, options = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "device-settles-"));
  scratchDirs.push(dir);
  fs.writeFileSync(path.join(dir, "samples"), `${samples.join("\n")}\n`);

  const shell = options.shell || ["sh"];
  const result = spawnSync(shell[0], [...shell.slice(1), SCRIPT], {
    encoding: "utf8",
    timeout: 20000,
    env: {
      PATH: process.env.PATH,
      ADB: STAND_IN_ADB,
      ADB_SAMPLES: path.join(dir, "samples"),
      ADB_CALLS: path.join(dir, "calls"),
      SETTLE_WINDOW_SECONDS: "0",
      ...(options.env || {}),
    },
  });
  const calls = fs.existsSync(path.join(dir, "calls"))
    ? Number(fs.readFileSync(path.join(dir, "calls"), "utf8").trim())
    : 0;

  return {
    status: result.status,
    stderr: result.stderr,
    lines: (result.stdout || "").split("\n").filter(Boolean),
    // How many times the device's /proc/stat was read.
    reads: calls,
  };
}

// The share each window was busy, as the script printed it.
function sharesOf(lines) {
  return lines
    .map((line) => {
      return /^Window \d+: (\d+)% busy/.exec(line);
    })
    .filter(Boolean)
    .map((match) => {
      return Number(match[1]);
    });
}

describe("wait-for-device-to-settle.sh", () => {
  test.each(SHELLS)(
    "under %s: waits through a busy device until three windows in a row are at most a quarter busy",
    (_name, shell) => {
      const run = settle(
        samplesOf([busy(96), busy(81), busy(57), busy(22), busy(9), busy(14)]),
        { shell },
      );

      expect(run.stderr).toBe("");
      expect(run.status).toBe(0);
      expect(sharesOf(run.lines)).toEqual([96, 81, 57, 22, 9, 14]);
      expect(run.lines).toEqual(
        expect.arrayContaining([
          "Window 1: 96% busy (0 of 3 quiet in a row).",
          "Window 4: 22% busy (1 of 3 quiet in a row).",
          "Window 6: 14% busy (3 of 3 quiet in a row).",
        ]),
      );
      expect(run.lines[run.lines.length - 1]).toMatch(
        /^The device settled 6 windows, \d+ s, after it was asked\.$/,
      );
      // Once before the first window, then once after each: none more.
      expect(run.reads).toBe(7);
    },
  );

  test("a window busier than a quarter, between quiet ones, starts the count again", () => {
    const run = settle(
      samplesOf([busy(10), busy(12), busy(70), busy(8), busy(25), busy(11)]),
    );

    expect(run.status).toBe(0);
    expect(run.lines).toEqual(
      expect.arrayContaining([
        "Window 2: 12% busy (2 of 3 quiet in a row).",
        "Window 3: 70% busy (0 of 3 quiet in a row).",
        "Window 5: 25% busy (2 of 3 quiet in a row).",
      ]),
    );
    expect(run.lines[run.lines.length - 1]).toMatch(
      /^The device settled 6 windows/,
    );
  });

  test("only idle time is idle: waiting on a disk and serving interrupts are busy, and time the host kept from the device counts for neither", () => {
    const run = settle(
      samplesOf([
        { idle: 80, iowait: 60, busy: 20, steal: 40 },
        { idle: 150, irq: 20, softirq: 30 },
        { idle: 60, busy: 20, steal: 120 },
      ]),
      { env: { SETTLE_MOST_WINDOWS: "3" } },
    );

    // 80 of 160 ticks of its own, 50 of 200, then 20 of 80.
    expect(sharesOf(run.lines)).toEqual([50, 25, 25]);
  });

  test("a device that never settles is waited for SETTLE_MOST_WINDOWS windows, then a warning says so and the tests go on", () => {
    const run = settle(samplesOf([busy(90), busy(10), busy(95), busy(40)]), {
      env: { SETTLE_MOST_WINDOWS: "4" },
    });

    expect(run.status).toBe(0);
    expect(run.reads).toBe(5);
    expect(sharesOf(run.lines)).toEqual([90, 10, 95, 40]);
    expect(run.lines[run.lines.length - 1]).toBe(
      "::warning title=The device did not settle::In 4 windows of 0 s it was never at or under 25% busy for 3 in a row. The on-device tests run on it all the same, and a timing test may run over.",
    );
  });

  test("a read adb cannot make counts as no quiet window, on either side of it", () => {
    const run = settle(
      samplesOf([busy(5), busy(5), "FAIL", busy(5), busy(5), busy(5), busy(5)]),
    );

    expect(run.lines).toEqual(
      expect.arrayContaining([
        "Window 2: 5% busy (2 of 3 quiet in a row).",
        "Window 3: the device's CPU time could not be read.",
        "Window 4: the device's CPU time could not be read.",
        "Window 7: 5% busy (3 of 3 quiet in a row).",
      ]),
    );
    expect(run.lines[run.lines.length - 1]).toMatch(
      /^The device settled 7 windows/,
    );
  });

  test("a device adb never reaches is waited for no longer than SETTLE_MOST_WINDOWS windows", () => {
    const run = settle(["FAIL", "FAIL", "FAIL", "FAIL"], {
      env: { SETTLE_MOST_WINDOWS: "3" },
    });

    expect(run.status).toBe(0);
    expect(
      run.lines.filter((line) => {
        return line.endsWith("could not be read.");
      }),
    ).toHaveLength(3);
    expect(run.lines[run.lines.length - 1]).toMatch(
      /^::warning title=The device did not settle::/,
    );
  });

  test("a counter that did not move is no quiet window", () => {
    const run = settle(
      samplesOf(["SAME", busy(5), busy(5), busy(5)], { crlf: false }),
    );

    expect(run.lines).toEqual(
      expect.arrayContaining([
        "Window 1: no CPU time passed on the device.",
        "Window 4: 5% busy (3 of 3 quiet in a row).",
      ]),
    );
  });

  test("an older adb's carriage returns are read the same", () => {
    const run = settle(
      samplesOf([busy(20), busy(20), busy(20)], { crlf: true }),
    );

    expect(sharesOf(run.lines)).toEqual([20, 20, 20]);
    expect(run.lines[run.lines.length - 1]).toMatch(
      /^The device settled 3 windows/,
    );
  });

  test("its windows, quiet share, quiet run and most windows are the ones the workflow means: 5 s, 25%, three, 120", () => {
    const script = fs.readFileSync(SCRIPT, "utf8");

    for (const line of [
      'window_seconds="${SETTLE_WINDOW_SECONDS:-5}"',
      'quiet_windows_needed="${SETTLE_QUIET_WINDOWS:-3}"',
      'most_busy_percent="${SETTLE_MOST_BUSY_PERCENT:-25}"',
      'most_windows="${SETTLE_MOST_WINDOWS:-120}"',
    ]) {
      expect(script.split("\n")).toContain(line);
    }

    // And what it says it waits for, before its first window.
    const run = settle(samplesOf([]), {
      env: { SETTLE_WINDOW_SECONDS: "5", SETTLE_MOST_WINDOWS: "0" },
    });

    expect(run.lines[0]).toBe(
      "Waiting for the device to settle: 3 windows of 5 s in a row at or under 25% busy, for 0 windows at most.",
    );
  });
});

describe("test.android-agent.yaml waits for the emulator to settle before the on-device tests", () => {
  const workflow = yaml.load(
    fs.readFileSync(
      path.join(REPO_ROOT, ".github/workflows/test.android-agent.yaml"),
      "utf8",
    ),
  );
  const job = workflow.jobs["on-device"];
  const step = job.steps.find((each) => {
    return each.name === "Run the on-device tests";
  });
  // The emulator runner runs each line of its script as a command of its own.
  const lines = step.with.script.split("\n").filter(Boolean);

  test("once the APKs are in and READ_LOGS is granted, right before the tests start", () => {
    const settleAt = lines.indexOf(SETTLE_LINE);
    const instrumentAt = lines.findIndex((line) => {
      return line.startsWith("adb shell am instrument -w");
    });

    expect(settleAt).toBeGreaterThan(-1);
    expect(instrumentAt).toBe(settleAt + 1);
    for (const before of [
      "adb install -r app/build/outputs/apk/debug/app-debug.apk",
      "adb install -r app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk",
      "adb shell pm grant com.oneuptime.androidagent android.permission.READ_LOGS",
    ]) {
      expect({ before, at: lines.indexOf(before) < settleAt }).toEqual({
        before,
        at: true,
      });
    }
    // From the agent's folder, where scripts/ is.
    expect(step.with["working-directory"]).toBe(AGENT);
    // With the times it says it waits for: none set here.
    expect(step.env).toBeUndefined();
  });

  test("on the job's two cores, with room for the longest wait in its time", () => {
    expect(step.with.cores).toBeUndefined();
    // Boot, build and tests take about four minutes; 120 windows of 5 s are ten more.
    expect(job["timeout-minutes"]).toBeGreaterThanOrEqual(30);
  });

  test("the script is in the agent's checkout and can be run", () => {
    expect(fs.statSync(SCRIPT).mode & 0o111).not.toBe(0);
    expect(fs.statSync(STAND_IN_ADB).mode & 0o111).not.toBe(0);
    expect(fs.readFileSync(SCRIPT, "utf8").startsWith("#!/bin/sh\n")).toBe(
      true,
    );
  });
});
