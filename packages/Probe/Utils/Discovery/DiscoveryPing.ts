import childProcess, {
  ChildProcess,
  ExecFileException,
} from "node:child_process";
import os from "node:os";

/*
 * The echoes fping gives an address that does not answer, each waiting this
 * long for its reply: what probe() below gives it. `ping -c 1 -W 1 -w 2`
 * sends a silent address a second echo a second after the first, and stops
 * at two seconds. fping does the same with one retry (-r 1) that waits as
 * long as the first echo (-B 1, no backoff).
 */
const BATCH_ECHOES_PER_HOST: number = 2;
const BATCH_REPLY_TIMEOUT_IN_MS: number = 1000;

/*
 * fping sends every echo, retries included, at least the interval apart, and
 * is done a reply timeout after the last: by (echoes x interval) plus two
 * seconds. It is killed at twice that sending time plus the two seconds and
 * this, so a busy probe that sends late is not cut off, and a hung fping
 * does not hold its sweep for long.
 */
const BATCH_DEADLINE_SLACK_IN_MS: number = 2000;

// The most stdout an address can take: "255.255.255.255\n" with room to spare.
const BATCH_OUTPUT_BYTES_PER_HOST: number = 64;

const PING_FAILURE_MARKERS: Array<string> = [
  "operation not permitted",
  "permission denied",
  "must be superuser",
  "lacks privilege",
  "socket:",
  "not found",
  "no such file",
  "cannot open",
];

export default class DiscoveryPing {
  public static async probe(
    host: string,
    scanSignal?: AbortSignal,
  ): Promise<boolean> {
    /*
     * Each request has its own signal so large pools do not attach hundreds
     * of listeners to the scan's shared AbortSignal.
     */
    const signal: AbortSignal | undefined = scanSignal
      ? AbortSignal.any([scanSignal])
      : undefined;
    signal?.throwIfAborted();
    const platform: string = os.platform();
    const windows: boolean = platform === "win32";
    const mac: boolean = platform === "darwin" || platform === "freebsd";
    const command: string = mac ? "/sbin/ping" : "ping";
    const args: Array<string> = windows
      ? ["-n", "1", "-w", "1000", host]
      : mac
        ? ["-n", "-c", "1", "-W", "1000", "-t", "2", host]
        : ["-n", "-c", "1", "-W", "1", "-w", "2", host];

    return await new Promise<boolean>(
      (resolve: (alive: boolean) => void, reject: (error: unknown) => void) => {
        /*
         * A reply timeout does not bound the process lifetime. Enforce both
         * the native deadline and a parent-side kill, including scan aborts.
         */
        childProcess.execFile(
          command,
          args,
          {
            encoding: "utf8",
            timeout: 2500,
            killSignal: "SIGKILL",
            maxBuffer: 16 * 1024,
            signal: signal,
            env: { ...process.env, LANG: "C", LC_ALL: "C" },
          },
          (
            error: ExecFileException | null,
            stdout: string,
            stderr: string,
          ): void => {
            if (signal?.aborted) {
              reject(signal.reason);
              return;
            }
            const output: string = `${stdout}\n${stderr}`.toLowerCase();
            if (
              PING_FAILURE_MARKERS.some((marker: string) => {
                return output.includes(marker);
              }) ||
              (error && typeof error.code === "string")
            ) {
              reject(
                new Error(
                  `ICMP ping is not usable: ${stderr.trim() || error?.message || stdout.trim()}`,
                ),
              );
              return;
            }
            // Windows can exit successfully for an unreachable destination.
            resolve(!error && (!windows || stdout.search(/ttl=\d+/i) >= 0));
          },
        );
      },
    );
  }

  /*
   * Pings every address in `hosts` from ONE fping process and answers the
   * ones that replied (OneUptime issue #12314). probe() forks the OS ping
   * once per address, and a discovery sweep's ICMP pass used to run it over
   * every address it covers: 32,768 processes for the largest one.
   *
   * fping sends an address an echo and, if no reply comes within a second,
   * one more: the two echoes a second apart that probe() gives it. Its echoes
   * go out `intervalInMs` apart. It reads the addresses from stdin and prints
   * each one that answered (-a), and nothing else (-q). One difference
   * remains: fping takes a reply only within a second of its echo, where
   * ping takes one until its two seconds are up, so an address whose replies
   * take longer than a second answers probe() and not fping.
   *
   * Resolves null when this probe has no fping, or runs on Windows, whose
   * fping is another program: the caller pings each address with probe().
   * Rejects when fping ran but its answer cannot be trusted: it could not be
   * started, it exited with an error, wrote to stderr, printed an address it
   * was not asked about, or ran past its deadline. Exit status 1 alone is no
   * error: it means some address did not answer, and fping also exits 1 for
   * a bad option, which is why anything on stderr rejects. An aborted scan
   * kills fping and rejects with the scan's reason.
   */
  public static async probeMany(data: {
    hosts: Array<string>;
    intervalInMs: number;
    signal?: AbortSignal | undefined;
  }): Promise<Set<string> | null> {
    data.signal?.throwIfAborted();

    if (data.hosts.length === 0) {
      return new Set<string>();
    }

    if (os.platform() === "win32") {
      return null;
    }

    const asked: Set<string> = new Set<string>(data.hosts);
    const intervalInMs: number = Math.max(1, Math.round(data.intervalInMs));
    const sendingTimeInMs: number =
      data.hosts.length * BATCH_ECHOES_PER_HOST * intervalInMs;
    const args: Array<string> = [
      "-a",
      "-q",
      "-r",
      String(BATCH_ECHOES_PER_HOST - 1),
      "-B",
      "1",
      "-t",
      String(BATCH_REPLY_TIMEOUT_IN_MS),
      "-i",
      String(intervalInMs),
      "-f",
      "-",
    ];

    return await new Promise<Set<string> | null>(
      (
        resolve: (answered: Set<string> | null) => void,
        reject: (error: unknown) => void,
      ) => {
        let child: ChildProcess;

        try {
          child = childProcess.execFile(
            "fping",
            args,
            {
              encoding: "utf8",
              timeout:
                2 * sendingTimeInMs +
                BATCH_ECHOES_PER_HOST * BATCH_REPLY_TIMEOUT_IN_MS +
                BATCH_DEADLINE_SLACK_IN_MS,
              killSignal: "SIGKILL",
              maxBuffer:
                data.hosts.length * BATCH_OUTPUT_BYTES_PER_HOST + 16 * 1024,
              signal: data.signal,
              env: { ...process.env, LANG: "C", LC_ALL: "C" },
            },
            (
              error: ExecFileException | null,
              stdout: string,
              stderr: string,
            ): void => {
              if (data.signal?.aborted) {
                reject(data.signal.reason);
                return;
              }

              if (error?.code === "ENOENT") {
                resolve(null);
                return;
              }

              const exitCode: unknown = error ? error.code : 0;

              if (exitCode !== 0 && exitCode !== 1) {
                reject(
                  new Error(
                    error?.killed
                      ? "fping did not finish in time, so it was stopped."
                      : `fping stopped with ${String(exitCode ?? error?.signal)}. It said: ${stderr.trim() || error?.message}`,
                  ),
                );
                return;
              }

              if (stderr.trim()) {
                reject(
                  new Error(
                    `fping reported an error, so its answers were not used. It said: ${stderr.trim()}`,
                  ),
                );
                return;
              }

              const answered: Set<string> = new Set<string>();

              for (const line of stdout.split("\n")) {
                const host: string = line.trim();

                if (!host) {
                  continue;
                }

                if (!asked.has(host)) {
                  reject(
                    new Error(
                      `fping printed ${host}, which it was not asked to ping, so its answers were not used.`,
                    ),
                  );
                  return;
                }

                answered.add(host);
              }

              resolve(answered);
            },
          );
        } catch (spawnError) {
          /*
           * spawn() throws rather than reports for some failures: EPERM when
           * fping is installed with a file capability the container's
           * bounding set does not allow.
           */
          reject(spawnError);
          return;
        }

        /*
         * fping reads every address before it sends anything, so the list is
         * written whole. A child that died first, fping missing among them,
         * closes the pipe: its outcome reaches the callback above, so the
         * write's EPIPE is not one.
         */
        child.stdin?.on("error", () => {});
        child.stdin?.end(`${data.hosts.join("\n")}\n`);
      },
    );
  }
}
