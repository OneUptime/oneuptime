import logger from "Common/Server/Utils/Logger";
import childProcess, { ChildProcess } from "node:child_process";
import net from "node:net";
import os from "node:os";

/*
 * THE DEVICES WHOSE POLLS START TOGETHER, PINGED FROM ONE FPING
 * (OneUptime issue #12650).
 *
 * Every poll of a network device checks that the device answers ping
 * (PingMonitor.checkReachability), beside its SNMP walk. That forked the
 * OS ping once per device per poll, and twice for a device that answered
 * neither echo: a probe polling 1,000 devices a minute forked 1,000 to
 * 2,000 ping processes a minute, each a fork, an exec and ping's start-up.
 *
 * The polls a probe starts together - the devices of one fetch, up to
 * PROBE_NETWORK_DEVICE_POLL_CONCURRENCY of them - ask for their pings in one
 * go, before anything else runs. Their IPv4 addresses are now pinged from
 * one fping, which gives each device the echoes ping gave it: two, a second
 * apart (-C 2 -p 1000), each waiting the device's wait for its reply (-t),
 * where ping waited for both until the wait and two seconds more had passed.
 * A device's answer is read as soon as fping prints what came of its last
 * echo, so a device that answers is not held up by one that does not.
 *
 * fping's answer is taken only where it is certain:
 *   - A device that answered an echo is reachable, with fping's round-trip
 *     times and loss.
 *   - A device that answered neither is checked with ping, as before, less
 *     the try fping made (PingMonitor), so the cause it reports - no reply,
 *     the probe's own network, ICMP not usable here - still comes from what
 *     ping says.
 *   - A device alone in its turn is pinged with ping: there is nothing to
 *     share. So is one named by a host name or an IPv6 address, whose
 *     resolved address and IPv6 causes come from ping.
 *   - On a probe without fping, or not on Linux, or where fping cannot be
 *     started or prints what it should not: ping, one device at a time.
 */

// ping's own spacing between a device's echoes, which fping keeps.
const ECHO_SPACING_IN_MS: number = 1000;

/*
 * How far apart fping sends any two echoes, one device's after another's:
 * 25 devices' echoes in 25 ms, as 25 pings started together sent theirs.
 * The least fping allows a user who is not root.
 */
const ECHO_INTERVAL_IN_MS: number = 1;

/*
 * The most devices one fping pings: a probe that polls more at once runs
 * one fping per this many. Their echoes go out in a quarter of a second.
 */
export const MAX_DEVICES_PER_FPING: number = 256;

/*
 * fping is done once the last device's last echo has had its wait: by its
 * sending time, the spacing and the wait. It is stopped at twice the sending
 * time plus the spacing, the wait and this, so a busy probe that sends late
 * is not cut off and a hung fping does not hold its devices' polls.
 */
const DEADLINE_SLACK_IN_MS: number = 5000;

// What of fping's stderr is kept for its summary: a line a device, with room.
const MAX_STDERR_CHARACTERS: number = 64 * 1024;

/*
 * fping's line for an echo that was answered, in -C mode, and for one that
 * was not: "10.0.0.1 : [0], 64 bytes, 0.52 ms (0.52 avg, 0% loss)" and
 * "10.0.0.2 : [1], timed out (NaN avg, 100% loss)". The address is padded
 * to the longest one's width.
 */
const ANSWERED_ECHO_LINE: RegExp =
  /^(\S+)\s*: \[(\d+)\], \d+ bytes, (\d+(?:\.\d+)?(?:e[+-]?\d+)?) ms(?: |$)/;
const UNANSWERED_ECHO_LINE: RegExp = /^(\S+)\s*: \[(\d+)\], timed out(?: |$)/;

/*
 * fping's -C summary on stderr, a line a device once it is done: each
 * echo's round-trip time, or "-" where none came. "10.0.0.1 : 0.52 0.61".
 */
const SUMMARY_LINE: RegExp =
  /^(\S+)\s*:((?:\s+(?:-|\d+(?:\.\d+)?(?:e[+-]?\d+)?))+)\s*$/;

/*
 * Each echo's round-trip time in milliseconds, in the order sent; null for
 * one that had no reply within the wait.
 */
export type EchoRoundTripTimes = Array<number | null>;

interface Asker {
  address: string;
  answer: (times: EchoRoundTripTimes | null) => void;
}

// The devices asking in one turn for the same echoes and wait.
interface Turn {
  echoes: number;
  replyWaitInMs: number;
  askers: Array<Asker>;
}

export default class NetworkDeviceBatchPing {
  // Set once fping could not be started here: missing, or not allowed.
  private static fpingCannotStart: string | null = null;
  // Said once: fping ran, but printed what it should not.
  private static isUnreadableOutputLogged: boolean = false;
  private static turns: Map<string, Turn> = new Map<string, Turn>();
  private static isTurnQueued: boolean = false;

  /*
   * What came of `echoes` echoes to `address`, each waiting `replyWaitInMs`
   * for its reply, from the fping shared by every device that asks in the
   * same turn. Null when the device is to be pinged with ping instead: see
   * above. Never rejects.
   */
  public static ping(data: {
    address: string;
    echoes: number;
    replyWaitInMs: number;
  }): Promise<EchoRoundTripTimes | null> {
    if (
      NetworkDeviceBatchPing.fpingCannotStart !== null ||
      os.platform() !== "linux" ||
      !net.isIPv4(data.address) ||
      !Number.isInteger(data.echoes) ||
      data.echoes < 1 ||
      !Number.isFinite(data.replyWaitInMs) ||
      data.replyWaitInMs < 1
    ) {
      return Promise.resolve(null);
    }

    return new Promise<EchoRoundTripTimes | null>(
      (answer: (times: EchoRoundTripTimes | null) => void) => {
        const replyWaitInMs: number = Math.ceil(data.replyWaitInMs);
        const key: string = `${data.echoes}/${replyWaitInMs}`;
        let turn: Turn | undefined = NetworkDeviceBatchPing.turns.get(key);

        if (!turn) {
          turn = { echoes: data.echoes, replyWaitInMs, askers: [] };
          NetworkDeviceBatchPing.turns.set(key, turn);
        }

        turn.askers.push({ address: data.address, answer });

        if (!NetworkDeviceBatchPing.isTurnQueued) {
          NetworkDeviceBatchPing.isTurnQueued = true;

          /*
           * At the end of this turn of the event loop: the polls a fetch
           * starts have all asked by then, and nothing waits longer.
           */
          setImmediate(() => {
            NetworkDeviceBatchPing.isTurnQueued = false;
            NetworkDeviceBatchPing.takeTurns();
          });
        }
      },
    );
  }

  // For tests: forgets that fping could not start, and what was said.
  public static reset(): void {
    NetworkDeviceBatchPing.fpingCannotStart = null;
    NetworkDeviceBatchPing.isUnreadableOutputLogged = false;
  }

  private static takeTurns(): void {
    const turns: Array<Turn> = Array.from(
      NetworkDeviceBatchPing.turns.values(),
    );
    NetworkDeviceBatchPing.turns.clear();

    for (const turn of turns) {
      // A device polled twice at once is pinged once, and both get the answer.
      const askersByAddress: Map<string, Array<Asker>> = new Map<
        string,
        Array<Asker>
      >();

      for (const asker of turn.askers) {
        const askers: Array<Asker> = askersByAddress.get(asker.address) || [];
        askers.push(asker);
        askersByAddress.set(asker.address, askers);
      }

      const addresses: Array<string> = Array.from(askersByAddress.keys());

      for (
        let start: number = 0;
        start < addresses.length;
        start += MAX_DEVICES_PER_FPING
      ) {
        const group: Array<string> = addresses.slice(
          start,
          start + MAX_DEVICES_PER_FPING,
        );

        const answer: (
          address: string,
          times: EchoRoundTripTimes | null,
        ) => void = (address: string, times: EchoRoundTripTimes | null) => {
          for (const asker of askersByAddress.get(address) || []) {
            asker.answer(times);
          }
        };

        // Alone: nothing to share, so ping it as before.
        if (group.length < 2 || NetworkDeviceBatchPing.fpingCannotStart) {
          for (const address of group) {
            answer(address, null);
          }
          continue;
        }

        NetworkDeviceBatchPing.runFping({
          addresses: group,
          echoes: turn.echoes,
          replyWaitInMs: turn.replyWaitInMs,
          answer,
        });
      }
    }
  }

  private static runFping(data: {
    addresses: Array<string>;
    echoes: number;
    replyWaitInMs: number;
    answer: (address: string, times: EchoRoundTripTimes | null) => void;
  }): void {
    // Each device's echoes: a time, null for no reply, undefined while unknown.
    const outcomes: Map<string, Array<number | null | undefined>> = new Map<
      string,
      Array<number | null | undefined>
    >();

    for (const address of data.addresses) {
      outcomes.set(address, new Array(data.echoes).fill(undefined));
    }

    const answered: Set<string> = new Set<string>();
    let isDone: boolean = false;
    let deadlineTimer: ReturnType<typeof setTimeout> | undefined = undefined;
    let stdoutRest: string = "";
    let stderr: string = "";

    const answer: (
      address: string,
      times: EchoRoundTripTimes | null,
    ) => void = (address: string, times: EchoRoundTripTimes | null): void => {
      if (answered.has(address)) {
        return;
      }

      answered.add(address);
      data.answer(address, times);
    };

    /*
     * Ends the run: every device without an answer gets the one fping's
     * summary gives it, if it is to be trusted, else null (ping).
     */
    const finish: (summary: Map<string, EchoRoundTripTimes> | null) => void = (
      summary: Map<string, EchoRoundTripTimes> | null,
    ): void => {
      if (isDone) {
        return;
      }

      isDone = true;

      if (deadlineTimer) {
        clearTimeout(deadlineTimer);
      }

      for (const address of data.addresses) {
        answer(address, summary?.get(address) || null);
      }
    };

    // fping printed what it should not: the devices still waiting are pinged with ping.
    const distrust: (child: ChildProcess, what: string) => void = (
      child: ChildProcess,
      what: string,
    ): void => {
      if (!NetworkDeviceBatchPing.isUnreadableOutputLogged) {
        NetworkDeviceBatchPing.isUnreadableOutputLogged = true;
        logger.warn(
          `fping printed ${what}, so the network devices it was pinging are pinged with ping instead. This probe pings each device with ping whenever fping does so.`,
        );
      }

      child.kill("SIGKILL");
      finish(null);
    };

    const readLine: (child: ChildProcess, line: string) => void = (
      child: ChildProcess,
      line: string,
    ): void => {
      if (!line.trim()) {
        return;
      }

      const answeredEcho: RegExpExecArray | null =
        ANSWERED_ECHO_LINE.exec(line);
      const unansweredEcho: RegExpExecArray | null = answeredEcho
        ? null
        : UNANSWERED_ECHO_LINE.exec(line);
      const echo: RegExpExecArray | null = answeredEcho || unansweredEcho;

      if (!echo) {
        distrust(child, `a line this probe cannot read ("${line.trim()}")`);
        return;
      }

      const address: string = echo[1] as string;
      const index: number = Number(echo[2]);
      const echoOutcomes: Array<number | null | undefined> | undefined =
        outcomes.get(address);

      if (!echoOutcomes || index >= data.echoes) {
        distrust(child, `an echo it was not asked to send ("${line.trim()}")`);
        return;
      }

      const time: number | null = answeredEcho ? Number(answeredEcho[3]) : null;

      if (time !== null && !Number.isFinite(time)) {
        distrust(
          child,
          `a round-trip time this probe cannot read ("${line.trim()}")`,
        );
        return;
      }

      echoOutcomes[index] = time;

      if (
        echoOutcomes.every((outcome: number | null | undefined) => {
          return outcome !== undefined;
        })
      ) {
        answer(address, echoOutcomes as EchoRoundTripTimes);
      }
    };

    const sendingTimeInMs: number =
      data.addresses.length * data.echoes * ECHO_INTERVAL_IN_MS;
    const args: Array<string> = [
      "-4",
      "-C",
      String(data.echoes),
      "-p",
      String(ECHO_SPACING_IN_MS),
      "-t",
      String(data.replyWaitInMs),
      "-i",
      String(ECHO_INTERVAL_IN_MS),
      ...data.addresses,
    ];

    let child: ChildProcess;

    try {
      child = childProcess.spawn("fping", args, {
        stdio: ["ignore", "pipe", "pipe"],
        env: { ...process.env, LANG: "C", LC_ALL: "C" },
      });
    } catch (spawnError) {
      /*
       * spawn() throws rather than reports for some failures: EPERM when
       * fping carries a file capability the container's bounding set does
       * not allow.
       */
      NetworkDeviceBatchPing.cannotStart(spawnError);
      finish(null);
      return;
    }

    deadlineTimer = setTimeout(
      () => {
        distrust(child, "nothing more before its deadline");
      },
      2 * sendingTimeInMs +
        (data.echoes - 1) * ECHO_SPACING_IN_MS +
        data.replyWaitInMs +
        DEADLINE_SLACK_IN_MS,
    );

    child.stdout?.setEncoding("utf8");
    child.stdout?.on("data", (chunk: string) => {
      if (isDone) {
        return;
      }

      const lines: Array<string> = (stdoutRest + chunk).split("\n");
      stdoutRest = lines.pop() || "";

      for (const line of lines) {
        if (isDone) {
          return;
        }

        readLine(child, line);
      }
    });

    child.stderr?.setEncoding("utf8");
    child.stderr?.on("data", (chunk: string) => {
      if (stderr.length < MAX_STDERR_CHARACTERS) {
        stderr += chunk;
      }
    });

    child.on("error", (error: Error) => {
      // fping is missing, or the kernel would not run it.
      NetworkDeviceBatchPing.cannotStart(error);
      finish(null);
    });

    child.on("close", (exitCode: number | null) => {
      if (isDone) {
        return;
      }

      if (stdoutRest) {
        readLine(child, stdoutRest);
        stdoutRest = "";
      }

      // 0: every device answered; 1: some did not. Anything else, fping failed.
      if (exitCode !== 0 && exitCode !== 1) {
        finish(null);
        return;
      }

      finish(NetworkDeviceBatchPing.readSummary(stderr, data.echoes, outcomes));
    });
  }

  /*
   * The devices fping's -C summary gives every echo of, and that are its
   * own: a device's line at the end is no more certain than its echoes, so
   * only a device whose echo lines did not all come is read from it (an
   * echo fping could not send has no line of its own).
   */
  private static readSummary(
    stderr: string,
    echoes: number,
    outcomes: Map<string, Array<number | null | undefined>>,
  ): Map<string, EchoRoundTripTimes> {
    const summary: Map<string, EchoRoundTripTimes> = new Map<
      string,
      EchoRoundTripTimes
    >();

    for (const line of stderr.split("\n")) {
      const match: RegExpExecArray | null = SUMMARY_LINE.exec(line);

      if (!match || !outcomes.has(match[1] as string)) {
        continue;
      }

      const times: EchoRoundTripTimes = (match[2] as string)
        .trim()
        .split(/\s+/)
        .map((value: string): number | null => {
          return value === "-" ? null : Number(value);
        });

      if (
        times.length === echoes &&
        times.every((time: number | null) => {
          return time === null || Number.isFinite(time);
        })
      ) {
        summary.set(match[1] as string, times);
      }
    }

    return summary;
  }

  private static cannotStart(error: unknown): void {
    if (NetworkDeviceBatchPing.fpingCannotStart !== null) {
      return;
    }

    NetworkDeviceBatchPing.fpingCannotStart =
      error instanceof Error ? error.message : String(error);

    logger.info(
      `fping could not be started (${NetworkDeviceBatchPing.fpingCannotStart}), so this probe pings each network device it polls with ping, one process a device.`,
    );
  }
}
