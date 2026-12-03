import { afterEach, describe, expect, it, jest } from "@jest/globals";
import childProcess, { ChildProcess } from "node:child_process";
import { SpyInstance } from "jest-mock";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import DiscoveryPing from "../../../Utils/Discovery/DiscoveryPing";

const temporaryDirectories: Array<string> = [];
const originalPath: string | undefined = process.env["PATH"];

afterEach(() => {
  jest.restoreAllMocks();
  if (originalPath === undefined) {
    delete process.env["PATH"];
  } else {
    process.env["PATH"] = originalPath;
  }
  for (const directory of temporaryDirectories.splice(0)) {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

function installPingScript(script: string): void {
  const directory: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "discovery-ping-"),
  );
  temporaryDirectories.push(directory);
  fs.writeFileSync(path.join(directory, "ping"), `#!/bin/sh\n${script}\n`, {
    mode: 0o755,
  });
  process.env["PATH"] = `${directory}:${originalPath || ""}`;
  jest.spyOn(os, "platform").mockReturnValue("linux");
}

/*
 * Puts a stand-in fping first on PATH: `script` runs with $DIR set to its
 * own directory, where it can keep what it was given. Answers that
 * directory.
 */
function installFpingScript(script: string): string {
  const directory: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "discovery-fping-"),
  );
  temporaryDirectories.push(directory);
  fs.writeFileSync(
    path.join(directory, "fping"),
    `#!/bin/sh\nDIR='${directory}'\n${script}\n`,
    { mode: 0o755 },
  );
  process.env["PATH"] = `${directory}:${originalPath || ""}`;
  jest.spyOn(os, "platform").mockReturnValue("linux");
  return directory;
}

// fping that keeps its arguments and stdin, prints `answers` and exits so.
function installRecordingFping(
  answers: Array<string>,
  exitCode: number,
): string {
  return installFpingScript(
    [
      'printf "%s\\n" "$@" > "$DIR/args"',
      'cat > "$DIR/stdin"',
      ...answers.map((answer: string): string => {
        return `echo '${answer}'`;
      }),
      `exit ${exitCode}`,
    ].join("\n"),
  );
}

const SWEEP: Array<string> = [
  "192.0.2.1",
  "192.0.2.2",
  "192.0.2.3",
  "192.0.2.4",
];

describe("DiscoveryPing process bounds and reachability", () => {
  it("passes native and parent-side deadlines without a shell", async () => {
    installPingScript("exit 0");
    const execute: SpyInstance<
      (
        ...args: Parameters<typeof childProcess.execFile>
      ) => ReturnType<typeof childProcess.execFile>
    > = jest.spyOn(childProcess, "execFile");
    await expect(DiscoveryPing.probe("192.0.2.1")).resolves.toBe(true);
    expect(execute).toHaveBeenCalledWith(
      "ping",
      ["-n", "-c", "1", "-W", "1", "-w", "2", "192.0.2.1"],
      expect.objectContaining({
        timeout: 2500,
        killSignal: "SIGKILL",
        maxBuffer: 16384,
      }),
      expect.any(Function),
    );
  });

  it("treats no replies as an ordinary unreachable host", async () => {
    installPingScript("exit 1");
    await expect(DiscoveryPing.probe("192.0.2.1")).resolves.toBe(false);
  });

  it("surfaces an ICMP privilege failure instead of declaring the subnet empty", async () => {
    installPingScript(
      "echo 'ping: socket: Operation not permitted' >&2\nexit 2",
    );
    await expect(DiscoveryPing.probe("192.0.2.1")).rejects.toThrow(
      "ICMP ping is not usable",
    );
  });

  it("kills a real stalled child when its scan is aborted", async () => {
    installPingScript("exec /bin/sleep 60");
    const execute: SpyInstance<
      (
        ...args: Parameters<typeof childProcess.execFile>
      ) => ReturnType<typeof childProcess.execFile>
    > = jest.spyOn(childProcess, "execFile");
    const controller: AbortController = new AbortController();
    const probing: Promise<boolean> = DiscoveryPing.probe(
      "192.0.2.1",
      controller.signal,
    );
    const child: ChildProcess = execute.mock.results[0]!.value as ChildProcess;
    const closed: Promise<void> = new Promise<void>((resolve: () => void) => {
      child.once("close", () => {
        resolve();
      });
    });
    const rejected: Promise<void> =
      expect(probing).rejects.toThrow("scan deadline");
    controller.abort(new Error("scan deadline"));
    await rejected;
    await closed;
    expect(child.killed).toBe(true);
    expect(() => {
      process.kill(child.pid!, 0);
    }).toThrow();
  });

  it("enforces its hard deadline and reaps a real unresponsive child", async () => {
    installPingScript("exec /bin/sleep 60");
    const execute: SpyInstance<
      (
        ...args: Parameters<typeof childProcess.execFile>
      ) => ReturnType<typeof childProcess.execFile>
    > = jest.spyOn(childProcess, "execFile");
    const probing: Promise<boolean> = DiscoveryPing.probe("192.0.2.1");
    const child: ChildProcess = execute.mock.results[0]!.value as ChildProcess;
    await expect(probing).resolves.toBe(false);
    expect(child.killed).toBe(true);
    expect(() => {
      process.kill(child.pid!, 0);
    }).toThrow();
  }, 10000);

  it("does not spawn a child for an already-aborted scan", async () => {
    const execute: SpyInstance<
      (
        ...args: Parameters<typeof childProcess.execFile>
      ) => ReturnType<typeof childProcess.execFile>
    > = jest.spyOn(childProcess, "execFile");
    const controller: AbortController = new AbortController();
    controller.abort(new Error("expired"));
    await expect(
      DiscoveryPing.probe("192.0.2.1", controller.signal),
    ).rejects.toThrow("expired");
    expect(execute).not.toHaveBeenCalled();
  });
});

/*
 * ONE fping FOR A BATCH OF ADDRESSES (OneUptime issue #12314).
 *
 * The sweep's ICMP pass forked the OS ping once per address. probeMany asks
 * one fping process about the whole batch, giving each address the two
 * echoes a second apart that ping gave it, and reads which answered. When
 * fping is missing it answers null, and the sweep pings each address as
 * before; when fping ran but cannot be trusted it rejects, and the sweep
 * pings each address too.
 */
describe("DiscoveryPing.probeMany", () => {
  const FPING_ARGS: Array<string> = [
    "-a",
    "-q",
    "-r",
    "1",
    "-B",
    "1",
    "-t",
    "1000",
    "-i",
    "8",
    "-f",
    "-",
  ];

  function spyOnExecFile(): SpyInstance<
    (
      ...args: Parameters<typeof childProcess.execFile>
    ) => ReturnType<typeof childProcess.execFile>
  > {
    return jest.spyOn(childProcess, "execFile");
  }

  it("pings the whole batch from one fping, without a shell, with ping's two echoes a second apart per address", async () => {
    const directory: string = installRecordingFping(
      ["192.0.2.2", "192.0.2.4"],
      1,
    );
    const execute: ReturnType<typeof spyOnExecFile> = spyOnExecFile();

    await expect(
      DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 8 }),
    ).resolves.toEqual(new Set<string>(["192.0.2.2", "192.0.2.4"]));

    expect(execute).toHaveBeenCalledTimes(1);
    expect(execute).toHaveBeenCalledWith(
      "fping",
      FPING_ARGS,
      expect.objectContaining({
        /*
         * Twice the 64 ms it takes to send eight echoes, two to each silent
         * address, the two seconds an address can wait, and the slack.
         */
        timeout: 2 * 4 * 2 * 8 + 2 * 1000 + 2000,
        killSignal: "SIGKILL",
      }),
      expect.any(Function),
    );
    expect(
      fs.readFileSync(path.join(directory, "args"), "utf8").trim().split("\n"),
    ).toEqual(FPING_ARGS);
    // Every address on stdin, one to a line, as `-f -` reads them.
    expect(fs.readFileSync(path.join(directory, "stdin"), "utf8")).toBe(
      "192.0.2.1\n192.0.2.2\n192.0.2.3\n192.0.2.4\n",
    );
  });

  it("reads exit status 1 with nothing printed as every address silent", async () => {
    installRecordingFping([], 1);

    await expect(
      DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 10 }),
    ).resolves.toEqual(new Set<string>());
  });

  it("reads exit status 0 as every address answering", async () => {
    installRecordingFping(SWEEP, 0);

    await expect(
      DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 10 }),
    ).resolves.toEqual(new Set<string>(SWEEP));
  });

  it("never sends faster than one echo a millisecond", async () => {
    const directory: string = installRecordingFping([], 1);

    await DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 0.2 });

    const args: Array<string> = fs
      .readFileSync(path.join(directory, "args"), "utf8")
      .trim()
      .split("\n");
    expect(args[args.indexOf("-i") + 1]).toBe("1");
  });

  it("answers null when the probe has no fping, so the sweep pings each address", async () => {
    const directory: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "discovery-no-fping-"),
    );
    temporaryDirectories.push(directory);
    process.env["PATH"] = directory;
    jest.spyOn(os, "platform").mockReturnValue("linux");

    await expect(
      DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 10 }),
    ).resolves.toBeNull();
  });

  it("answers null on Windows, whose fping is another program, without starting one", async () => {
    jest.spyOn(os, "platform").mockReturnValue("win32");
    const execute: ReturnType<typeof spyOnExecFile> = spyOnExecFile();

    await expect(
      DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 10 }),
    ).resolves.toBeNull();
    expect(execute).not.toHaveBeenCalled();
  });

  it("starts nothing for an empty batch", async () => {
    const execute: ReturnType<typeof spyOnExecFile> = spyOnExecFile();

    await expect(
      DiscoveryPing.probeMany({ hosts: [], intervalInMs: 10 }),
    ).resolves.toEqual(new Set<string>());
    expect(execute).not.toHaveBeenCalled();
  });

  it("rejects when fping cannot open an ICMP socket, saying what fping said", async () => {
    installFpingScript(
      [
        "cat > /dev/null",
        'echo "fping: can\'t create socket (must run as root?) : Operation not permitted" >&2',
        "exit 4",
      ].join("\n"),
    );

    await expect(
      DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 10 }),
    ).rejects.toThrow(
      "fping stopped with 4. It said: fping: can't create socket (must run as root?) : Operation not permitted",
    );
  });

  it("rejects a bad option, which fping reports with exit status 1 and a line on stderr", async () => {
    installFpingScript(
      [
        "cat > /dev/null",
        "echo \"fping: invalid option -- 'x'\" >&2",
        "exit 1",
      ].join("\n"),
    );

    await expect(
      DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 10 }),
    ).rejects.toThrow("fping reported an error, so its answers were not used");
  });

  it("rejects an answer for an address it was not asked to ping", async () => {
    installRecordingFping(["192.0.2.1", "198.51.100.7"], 1);

    await expect(
      DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 10 }),
    ).rejects.toThrow(
      "fping printed 198.51.100.7, which it was not asked to ping, so its answers were not used.",
    );
  });

  it("rejects, rather than throws, when fping is installed but may not be run", async () => {
    jest.spyOn(os, "platform").mockReturnValue("linux");
    jest.spyOn(childProcess, "execFile").mockImplementation(((): never => {
      throw Object.assign(new Error("spawn EPERM"), { code: "EPERM" });
    }) as unknown as typeof childProcess.execFile);

    await expect(
      DiscoveryPing.probeMany({ hosts: SWEEP, intervalInMs: 10 }),
    ).rejects.toThrow("spawn EPERM");
  });

  it("is not crashed by an fping that exits before it reads the batch", async () => {
    // Too many addresses for a pipe's buffer, so writing them hits a closed pipe.
    installFpingScript("exit 1");
    const hosts: Array<string> = [];
    for (let index: number = 0; index < 20000; index++) {
      hosts.push(
        `10.${Math.floor(index / 65536)}.${Math.floor(index / 256) % 256}.${index % 256}`,
      );
    }

    await expect(
      DiscoveryPing.probeMany({ hosts: hosts, intervalInMs: 1 }),
    ).resolves.toEqual(new Set<string>());
  });

  it("kills a stalled fping at its deadline, reaps it, and rejects", async () => {
    installFpingScript("exec /bin/sleep 60");
    const execute: ReturnType<typeof spyOnExecFile> = spyOnExecFile();
    const probing: Promise<Set<string> | null> = DiscoveryPing.probeMany({
      hosts: ["192.0.2.1"],
      intervalInMs: 1,
    });
    const child: ChildProcess = execute.mock.results[0]!.value as ChildProcess;

    await expect(probing).rejects.toThrow(
      "fping did not finish in time, so it was stopped.",
    );
    expect(child.killed).toBe(true);
    expect(() => {
      process.kill(child.pid!, 0);
    }).toThrow();
  }, 10000);

  it("kills fping when its scan is aborted, and rejects with the scan's reason", async () => {
    installFpingScript("exec /bin/sleep 60");
    const execute: ReturnType<typeof spyOnExecFile> = spyOnExecFile();
    const controller: AbortController = new AbortController();
    const probing: Promise<Set<string> | null> = DiscoveryPing.probeMany({
      hosts: SWEEP,
      intervalInMs: 10,
      signal: controller.signal,
    });
    const child: ChildProcess = execute.mock.results[0]!.value as ChildProcess;
    const closed: Promise<void> = new Promise<void>((resolve: () => void) => {
      child.once("close", () => {
        resolve();
      });
    });
    const rejected: Promise<void> =
      expect(probing).rejects.toThrow("scan deadline");

    controller.abort(new Error("scan deadline"));

    await rejected;
    await closed;
    expect(child.killed).toBe(true);
  });

  it("does not start fping for a scan already aborted", async () => {
    const execute: ReturnType<typeof spyOnExecFile> = spyOnExecFile();
    const controller: AbortController = new AbortController();
    controller.abort(new Error("expired"));

    await expect(
      DiscoveryPing.probeMany({
        hosts: SWEEP,
        intervalInMs: 10,
        signal: controller.signal,
      }),
    ).rejects.toThrow("expired");
    expect(execute).not.toHaveBeenCalled();
  });
});
