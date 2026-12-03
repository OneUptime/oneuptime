import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import childProcess from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import logger from "Common/Server/Utils/Logger";
import NetworkDeviceBatchPing, {
  EchoRoundTripTimes,
  MAX_DEVICES_PER_FPING,
} from "../../../Utils/NetworkDevice/NetworkDeviceBatchPing";

/*
 * The devices whose polls start together, pinged from one fping (OneUptime
 * issue #12650).
 *
 * A script stands in for fping, first on PATH. It keeps what each run was
 * asked and prints what fping 5.1 prints in -C mode - a line on stdout for
 * each echo as it is answered or times out, the summary on stderr at the
 * end - so this suite pins what the probe asks fping and how it reads the
 * answer. NetworkDeviceBatchPingRealFping.test.ts holds the reading to the
 * real fping.
 */

const temporaryDirectories: Array<string> = [];
const originalPath: string | undefined = process.env["PATH"];
// What the probe gives fping before the addresses: -4 -C 2 -p 1000 -t 5000 -i 1.
const OPTION_ARGUMENTS: number = 9;

let warnSpy: SpyInstance<typeof logger.warn>;
let infoSpy: SpyInstance<typeof logger.info>;

beforeEach(() => {
  NetworkDeviceBatchPing.reset();
  jest.spyOn(os, "platform").mockReturnValue("linux");
  warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {
    return logger;
  });
  infoSpy = jest.spyOn(logger, "info").mockImplementation(() => {
    return logger;
  });
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
  NetworkDeviceBatchPing.reset();

  if (originalPath === undefined) {
    delete process.env["PATH"];
  } else {
    process.env["PATH"] = originalPath;
  }

  for (const directory of temporaryDirectories.splice(0)) {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

/*
 * Puts a stand-in fping first on PATH. Each run keeps its arguments in a
 * file of its own, then runs `body` with the addresses as "$@". Answers the
 * directory.
 */
function installFping(body: string): string {
  const directory: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "device-batch-ping-"),
  );
  temporaryDirectories.push(directory);
  fs.writeFileSync(
    path.join(directory, "fping"),
    [
      "#!/bin/sh",
      `printf "%s\\n" "$@" > "$(mktemp '${directory}/run.XXXXXX')"`,
      `shift ${OPTION_ARGUMENTS}`,
      body,
    ].join("\n") + "\n",
    { mode: 0o755 },
  );
  process.env["PATH"] = `${directory}:${originalPath || ""}`;
  return directory;
}

// fping as it answers when every device answers both echoes.
const EVERY_DEVICE_ANSWERS: string = [
  'for a in "$@"; do echo "$a : [0], 64 bytes, 0.512 ms (0.512 avg, 0% loss)"; done',
  'for a in "$@"; do echo "$a : [1], 64 bytes, 0.734 ms (0.623 avg, 0% loss)"; done',
  "echo >&2",
  'for a in "$@"; do echo "$a : 0.512 0.734" >&2; done',
  "exit 0",
].join("\n");

// The arguments of each run fping was started with.
function runsOf(directory: string): Array<Array<string>> {
  return fs
    .readdirSync(directory)
    .filter((name: string) => {
      return name.startsWith("run.");
    })
    .map((name: string): Array<string> => {
      return fs
        .readFileSync(path.join(directory, name), "utf8")
        .split("\n")
        .filter((argument: string) => {
          return argument !== "";
        });
    });
}

function addressesOf(run: Array<string>): Array<string> {
  return run.slice(OPTION_ARGUMENTS);
}

// Every device asks in the same turn, as the polls a fetch starts do.
function ask(
  addresses: Array<string>,
  options: { echoes?: number; replyWaitInMs?: number } = {},
): Promise<Array<EchoRoundTripTimes | null>> {
  return Promise.all(
    addresses.map((address: string) => {
      return NetworkDeviceBatchPing.ping({
        address,
        echoes: options.echoes ?? 2,
        replyWaitInMs: options.replyWaitInMs ?? 5000,
      });
    }),
  );
}

describe("devices that ask together", () => {
  it("share one fping, asked for two echoes a second apart, each waiting the device's wait, sent a millisecond apart", async () => {
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);

    const answers: Array<EchoRoundTripTimes | null> = await ask([
      "10.0.0.1",
      "10.0.0.2",
      "10.0.0.3",
    ]);

    expect(answers).toEqual([
      [0.512, 0.734],
      [0.512, 0.734],
      [0.512, 0.734],
    ]);

    const runs: Array<Array<string>> = runsOf(directory);
    expect(runs).toHaveLength(1);
    expect(runs[0]).toEqual([
      "-4",
      "-C",
      "2",
      "-p",
      "1000",
      "-t",
      "5000",
      "-i",
      "1",
      "10.0.0.1",
      "10.0.0.2",
      "10.0.0.3",
    ]);
  });

  it("a device alone in its turn is left to ping: no fping runs, as there is nothing to share", async () => {
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);

    expect(await ask(["10.0.0.1"])).toEqual([null]);
    expect(runsOf(directory)).toHaveLength(0);
  });

  it("devices that ask in different turns get an fping each", async () => {
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);

    await ask(["10.0.0.1", "10.0.0.2"]);
    await ask(["10.0.0.3", "10.0.0.4"]);

    expect(runsOf(directory).map(addressesOf)).toEqual(
      expect.arrayContaining([
        ["10.0.0.1", "10.0.0.2"],
        ["10.0.0.3", "10.0.0.4"],
      ]),
    );
    expect(runsOf(directory)).toHaveLength(2);
  });

  it("devices with different waits get an fping for each wait", async () => {
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);

    await Promise.all([
      ask(["10.0.0.1", "10.0.0.2"], { replyWaitInMs: 5000 }),
      ask(["10.0.0.3", "10.0.0.4"], { replyWaitInMs: 2000 }),
    ]);

    const waits: Array<string> = runsOf(directory)
      .map((run: Array<string>): string => {
        return `${run[6]}: ${addressesOf(run).join(",")}`;
      })
      .sort();
    expect(waits).toEqual([
      "2000: 10.0.0.3,10.0.0.4",
      "5000: 10.0.0.1,10.0.0.2",
    ]);
  });

  it("a device polled twice at once is pinged once, and both polls get its answer", async () => {
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);

    const answers: Array<EchoRoundTripTimes | null> = await ask([
      "10.0.0.1",
      "10.0.0.2",
      "10.0.0.1",
    ]);

    expect(answers).toEqual([
      [0.512, 0.734],
      [0.512, 0.734],
      [0.512, 0.734],
    ]);
    expect(runsOf(directory).map(addressesOf)).toEqual([
      ["10.0.0.1", "10.0.0.2"],
    ]);
  });

  it(`more than ${MAX_DEVICES_PER_FPING} devices take an fping per ${MAX_DEVICES_PER_FPING}, and one left over is left to ping`, async () => {
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);
    const addresses: Array<string> = Array.from(
      { length: MAX_DEVICES_PER_FPING + 1 },
      (_value: unknown, index: number): string => {
        return `10.1.${Math.floor(index / 250)}.${(index % 250) + 1}`;
      },
    );

    const answers: Array<EchoRoundTripTimes | null> = await ask(addresses);

    expect(runsOf(directory).map(addressesOf)).toEqual([
      addresses.slice(0, MAX_DEVICES_PER_FPING),
    ]);
    expect(answers.slice(0, MAX_DEVICES_PER_FPING)).toEqual(
      new Array(MAX_DEVICES_PER_FPING).fill([0.512, 0.734]),
    );
    expect(answers[MAX_DEVICES_PER_FPING]).toBeNull();
  });
});

describe("what fping says of each device", () => {
  it("a device's answer comes as soon as its last echo is printed, not when fping is done", async () => {
    installFping(
      [
        'echo "10.0.0.1 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "10.0.0.1 : [1], 64 bytes, 0.7 ms (0.6 avg, 0% loss)"',
        "sleep 2",
        'echo "10.0.0.2 : [0], timed out (NaN avg, 100% loss)"',
        'echo "10.0.0.2 : [1], timed out (NaN avg, 100% loss)"',
        "exit 1",
      ].join("\n"),
    );

    const startedAt: number = Date.now();
    const answeredAt: Map<string, number> = new Map<string, number>();
    const answers: Array<EchoRoundTripTimes | null> = await Promise.all(
      ["10.0.0.1", "10.0.0.2"].map(async (address: string) => {
        const answer: EchoRoundTripTimes | null =
          await NetworkDeviceBatchPing.ping({
            address,
            echoes: 2,
            replyWaitInMs: 5000,
          });
        answeredAt.set(address, Date.now() - startedAt);
        return answer;
      }),
    );

    expect(answers).toEqual([
      [0.5, 0.7],
      [null, null],
    ]);
    expect(answeredAt.get("10.0.0.1")!).toBeLessThan(1500);
    expect(answeredAt.get("10.0.0.2")!).toBeGreaterThanOrEqual(1900);
  });

  it("an echo answered and one not: the times of the one, null for the other", async () => {
    installFping(
      [
        'echo "10.0.0.1 : [0], 64 bytes, 12.4 ms (12.4 avg, 0% loss)"',
        'echo "10.0.0.2 : [0], timed out (NaN avg, 100% loss)"',
        'echo "10.0.0.2 : [1], 64 bytes, 1500 ms (1500 avg, 50% loss)"',
        'echo "10.0.0.1 : [1], timed out (12.4 avg, 50% loss)"',
        "exit 0",
      ].join("\n"),
    );

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([
      [12.4, null],
      [null, 1500],
    ]);
  });

  it("a device that answered neither echo gets two nulls, for ping to look into", async () => {
    installFping(
      [
        'echo "10.0.0.1 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "10.0.0.1 : [1], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "ICMP Host Unreachable from 10.0.0.254 for ICMP Echo sent to 10.0.0.2" >&2',
        'echo "10.0.0.2 : [0], timed out (NaN avg, 100% loss)"',
        'echo "10.0.0.2 : [1], timed out (NaN avg, 100% loss)"',
        "exit 1",
      ].join("\n"),
    );

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([
      [0.5, 0.5],
      [null, null],
    ]);
  });

  it("an echo fping could not send has no line of its own: its device is read from the summary at the end", async () => {
    installFping(
      [
        'echo "10.0.0.1 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "10.0.0.1 : [1], 64 bytes, 0.6 ms (0.55 avg, 0% loss)"',
        'echo "10.0.0.2 : [1], 64 bytes, 2.25 ms (2.25 avg, 0% loss)"',
        "echo >&2",
        'echo "10.0.0.1 : 0.5 0.6" >&2',
        'echo "10.0.0.2 : - 2.25" >&2',
        "exit 0",
      ].join("\n"),
    );

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([
      [0.5, 0.6],
      [null, 2.25],
    ]);
  });

  it("round-trip times as fping writes them, from three decimals to none and to an exponent", async () => {
    installFping(
      [
        'echo "10.0.0.1 : [0], 64 bytes, 0.035 ms (0.035 avg, 0% loss)"',
        'echo "10.0.0.1 : [1], 64 bytes, 3000 ms (-1.3e+03 avg, 0% loss)"',
        'echo "10.0.0.2 : [0], 64 bytes, 45.6 ms (45.6 avg, 0% loss)"',
        'echo "10.0.0.2 : [1], 64 bytes, 1.000e+06 ms (5e+05 avg, 0% loss)"',
        "exit 0",
      ].join("\n"),
    );

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([
      [0.035, 3000],
      [45.6, 1000000],
    ]);
  });
});

describe("when fping's answer cannot be taken", () => {
  it("fping stops with an error: devices it had answered keep their answers, the rest are left to ping", async () => {
    installFping(
      [
        'echo "10.0.0.1 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "10.0.0.1 : [1], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "10.0.0.2 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "fping: select: Interrupted system call" >&2',
        'echo "10.0.0.2 : - -" >&2',
        "exit 4",
      ].join("\n"),
    );

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([[0.5, 0.5], null]);
  });

  it("a line it cannot read: the devices still waiting are left to ping, fping is stopped, and the probe says so once", async () => {
    const script: string = [
      'echo "10.0.0.1 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
      'echo "10.0.0.1 : [1], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
      'echo "10.0.0.2 answered in some new way"',
      'echo "10.0.0.2 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
      'echo "10.0.0.2 : [1], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
      "exit 0",
    ].join("\n");
    installFping(script);

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([[0.5, 0.5], null]);
    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([[0.5, 0.5], null]);

    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(String(warnSpy.mock.calls[0]![0])).toBe(
      'fping printed a line this probe cannot read ("10.0.0.2 answered in some new way"), so the network devices it was pinging are pinged with ping instead. This probe pings each device with ping whenever fping does so.',
    );
  });

  it("an address it was not asked about: the devices still waiting are left to ping", async () => {
    installFping(
      [
        'echo "10.0.0.9 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "10.0.0.1 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "10.0.0.1 : [1], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        "exit 0",
      ].join("\n"),
    );

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([null, null]);
  });

  it("an echo it was not asked to send: the devices still waiting are left to ping", async () => {
    installFping(
      [
        'echo "10.0.0.1 : [2], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        "exit 0",
      ].join("\n"),
    );

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([null, null]);
  });

  it("a summary it cannot read gives nothing: a device without its echo lines is left to ping", async () => {
    installFping(
      [
        'echo "10.0.0.1 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "10.0.0.1 : [1], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"',
        'echo "10.0.0.2 : 0.5" >&2',
        "exit 0",
      ].join("\n"),
    );

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([[0.5, 0.5], null]);
  });

  it("fping that says nothing more by its deadline is stopped, and its devices are left to ping", async () => {
    jest.useFakeTimers({
      doNotFake: ["nextTick", "setImmediate", "queueMicrotask", "performance"],
    });
    installFping("exec sleep 30");

    const answers: Promise<Array<EchoRoundTripTimes | null>> = ask(
      ["10.0.0.1", "10.0.0.2"],
      { replyWaitInMs: 1000 },
    );

    // The turn ends and fping is started, its deadline with it.
    await new Promise((resolve: (value: unknown) => void) => {
      setImmediate(resolve);
    });

    // Sending (2 devices x 2 echoes x 1 ms, twice), the spacing, the wait and 5 s.
    jest.advanceTimersByTime(8 + 1000 + 1000 + 5000);

    expect(await answers).toEqual([null, null]);
    expect(String(warnSpy.mock.calls[0]![0])).toContain(
      "fping printed nothing more before its deadline",
    );
  });
});

describe("where fping is not used", () => {
  it("fping is missing: every device is left to ping, and fping is not tried again", async () => {
    const empty: string = fs.mkdtempSync(path.join(os.tmpdir(), "no-fping-"));
    temporaryDirectories.push(empty);
    process.env["PATH"] = empty;

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([null, null]);
    expect(infoSpy).toHaveBeenCalledTimes(1);
    expect(String(infoSpy.mock.calls[0]![0])).toContain(
      "so this probe pings each network device it polls with ping, one process a device.",
    );

    // Installed later, it is still not used: the process lives without it.
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);
    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([null, null]);
    expect(runsOf(directory)).toHaveLength(0);
    expect(infoSpy).toHaveBeenCalledTimes(1);
  });

  it("fping may not be started here (EPERM): every device is left to ping, and fping is not tried again", async () => {
    jest.spyOn(childProcess, "spawn").mockImplementation((() => {
      throw Object.assign(new Error("spawn EPERM"), { code: "EPERM" });
    }) as never);

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([null, null]);
    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([null, null]);

    // spyOn put the mock in spawn's place.
    expect(childProcess.spawn).toHaveBeenCalledTimes(1);
    expect(String(infoSpy.mock.calls[0]![0])).toBe(
      "fping could not be started (spawn EPERM), so this probe pings each network device it polls with ping, one process a device.",
    );
  });

  it("not on Linux: every device is left to ping", async () => {
    jest.spyOn(os, "platform").mockReturnValue("darwin");
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);

    expect(await ask(["10.0.0.1", "10.0.0.2"])).toEqual([null, null]);
    expect(runsOf(directory)).toHaveLength(0);
  });

  it("a host name, an IPv6 address or an address ping would read otherwise: left to ping, which reports what they resolve to", async () => {
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);

    expect(
      await ask(["core-sw-01.example", "2001:db8::1", "010.0.0.1", "10.0.0.1"]),
    ).toEqual([null, null, null, null]);
    expect(runsOf(directory)).toHaveLength(0);
  });

  it("asked for no echo or no wait: left to ping", async () => {
    const directory: string = installFping(EVERY_DEVICE_ANSWERS);

    expect(await ask(["10.0.0.1", "10.0.0.2"], { echoes: 0 })).toEqual([
      null,
      null,
    ]);
    expect(await ask(["10.0.0.1", "10.0.0.2"], { replyWaitInMs: 0 })).toEqual([
      null,
      null,
    ]);
    expect(runsOf(directory)).toHaveLength(0);
  });
});
