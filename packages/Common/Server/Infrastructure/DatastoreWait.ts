import logger from "../Utils/Logger";
import GracefulShutdown from "../Utils/GracefulShutdown";
import Sleep from "../../Types/Sleep";
import DatastoreFailures, {
  Datastore,
  DatastoreFailure,
  DatastoreHintOptions,
} from "./DatastoreFailure";

export { Datastore };

/*
 * HOW A PROCESS CONNECTS TO POSTGRESQL, VALKEY AND CLICKHOUSE (#12920).
 *
 * Each connect() tried three more times, five seconds apart, said so at
 * debug level, and threw. The App then exited, and was started again: in
 * Kubernetes into CrashLoopBackOff, which kept it down for up to five
 * minutes after the datastore was back; on Docker Compose, after a reboot
 * that started the containers in any order, in a restart loop until the
 * datastores were up. A wrong password looked the same as a datastore that
 * was not up yet.
 *
 * Now each failed round is classified (DatastoreFailures) and logged, with
 * the setting to check. And while the App starts (BootStatus, which answers
 * the status routes meanwhile), the datastores it needs are waited for, not
 * given up on: a round every 5, 10, 20 and then 30 seconds, one ERROR line
 * each, until the datastore answers:
 *
 *   Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS).
 *   Check VALKEY_PASSWORD in config.env (Helm: ...). Trying again in 20 s.
 *
 * The doctor (Scripts/Install/Doctor.js) and HelmChart/Public/diagnose.sh
 * read that line, by its "Waiting for <datastore> at <address>: " and its
 * cause, which ends at the first ". ".
 *
 * What waiting cannot fix still ends the boot: a schema migration that ran
 * out of time for its locks or for the migrate Job (the caller's isFatal),
 * a failure the classifier cannot place - a migration that failed, a bug -
 * after the three retries it always had, and, when it is set,
 * DATASTORE_BOOT_WAIT_TIMEOUT_MS.
 *
 * Everywhere else - the migrate Job, a restore, a script, a pool connected
 * later - connect() keeps its three retries five seconds apart, and says why
 * each failed.
 */

// While the App starts: the pause after each failed round, in seconds. The last repeats.
export const BOOT_RETRY_DELAYS_SECONDS: ReadonlyArray<number> = [5, 10, 20, 30];

/*
 * While the App starts, transient startup waits (a datastore container still
 * starting or being recreated) log at WARN for this many rounds and within this
 * window before escalating to ERROR, so routine container recreations and host
 * reboots do not page on ERROR logs while persistent outages and
 * misconfigurations (WRONGPASS, missing DB, TLS, disk full) still log at ERROR
 * immediately.
 */
export const BOOT_TRANSIENT_WARN_ROUNDS: number = 3;
export const BOOT_TRANSIENT_WARN_WINDOW_MS: number = 60 * 1000;

// Otherwise, and for a failure waiting cannot help: three more rounds, 5 s apart.
export const BOUNDED_RETRIES: number = 3;
export const BOUNDED_RETRY_DELAY_SECONDS: number = 5;

// Optional: how long the App waits for its datastores, all told, before it exits.
export const DATASTORE_BOOT_WAIT_TIMEOUT_ENV: string =
  "DATASTORE_BOOT_WAIT_TIMEOUT_MS";

const WHOLE_NUMBER: RegExp = /^\d+$/;

// What the status routes say while the App starts (BootStatus).
export interface DatastoreWaitStatus {
  datastore: Datastore;
  name: string;
  target: string;
  /*
   * Why the last round failed, while the wait pauses before the next;
   * "connecting" while a round is under way, so a failed round's reason is
   * not kept once a later round has connected and what follows the connect
   * - such as the wait for the schema migrations - runs in it (#13078).
   */
  reason: string;
  since: Date;
}

export interface DatastoreConnectRequest<T> {
  datastore: Datastore;
  // Where it is reached, without credentials: "postgres:5432".
  target: string;
  // One round: connects, or throws why it could not.
  attempt: () => Promise<T>;
  // A failure that ends the wait at once, whatever it is.
  isFatal?: ((error: unknown) => boolean) | undefined;
  // Which settings the hints name (DatastoreFailures.getHint).
  hintOptions?: DatastoreHintOptions | undefined;
  /*
   * Ends a pause early: called before each pause with a function that ends
   * it, and returns a function that stops listening. Valkey's client
   * reconnects by itself, so the wait for it ends as soon as it is ready.
   */
  onWakeUp?: ((wakeUp: () => void) => () => void) | undefined;
  /*
   * One round, and nothing logged when it fails: for a caller that tries
   * again itself and says why (ClickhouseReconnect, #12925).
   */
  once?: boolean | undefined;
}

export default class DatastoreWait {
  private static bootDatastores: Set<Datastore> | null = null;
  private static bootStartedAt: number = 0;
  private static bootTimeoutMs: number | null = null;
  private static waits: Map<Datastore, DatastoreWaitStatus> = new Map();

  /*
   * While the process starts: wait for these datastores until they answer
   * (or DATASTORE_BOOT_WAIT_TIMEOUT_MS), instead of giving up on them.
   * BootStatus calls it, as it starts answering the status routes.
   */
  public static waitAtBoot(data: {
    datastores: Array<Datastore>;
    env?: NodeJS.ProcessEnv | undefined;
  }): void {
    this.bootDatastores = new Set<Datastore>(data.datastores);
    this.bootStartedAt = Date.now();
    this.bootTimeoutMs = this.readBootTimeoutMs(data.env || process.env);
  }

  // The process has started: connect() gives up again as it always did.
  public static stopWaitingAtBoot(): void {
    this.bootDatastores = null;
  }

  public static isWaitingUntilConnected(datastore: Datastore): boolean {
    return Boolean(this.bootDatastores?.has(datastore));
  }

  // The datastore a connect() is waiting for now, if one is.
  public static getWaitingFor(): DatastoreWaitStatus | null {
    let latest: DatastoreWaitStatus | null = null;

    for (const wait of this.waits.values()) {
      if (!latest || wait.since.getTime() >= latest.since.getTime()) {
        latest = wait;
      }
    }

    return latest;
  }

  // For tests.
  public static reset(): void {
    this.bootDatastores = null;
    this.bootStartedAt = 0;
    this.bootTimeoutMs = null;
    this.waits.clear();
  }

  public static async connect<T>(
    request: DatastoreConnectRequest<T>,
  ): Promise<T> {
    if (request.once) {
      return await request.attempt();
    }

    const name: string = DatastoreFailures.getName(request.datastore);
    const startedAt: number = Date.now();
    const status: DatastoreWaitStatus = {
      datastore: request.datastore,
      name: name,
      target: request.target,
      reason: "connecting",
      since: new Date(startedAt),
    };

    // Rounds that failed in a way waiting can help, and rounds that did not.
    let waitedRounds: number = 0;
    let boundedFailures: number = 0;

    this.waits.set(request.datastore, status);

    try {
      for (;;) {
        status.reason = "connecting";

        try {
          const result: T = await request.attempt();

          if (waitedRounds + boundedFailures > 0) {
            logger.info(
              `Connected to ${name} at ${request.target} after ${this.describeDuration(Date.now() - startedAt)}.`,
            );
          }

          return result;
        } catch (error) {
          if (request.isFatal && request.isFatal(error)) {
            throw error;
          }

          const failure: DatastoreFailure = DatastoreFailures.classify(
            request.datastore,
            error,
          );
          const cause: string = DatastoreFailures.describe(failure);
          const hint: string = DatastoreFailures.getHint(
            request.datastore,
            failure.kind,
            request.hintOptions,
          );

          status.reason = failure.reason;
          logger.debug(error);

          const waitsUntilConnected: boolean =
            this.isWaitingUntilConnected(request.datastore) &&
            DatastoreFailures.isWorthWaitingFor(failure);

          if (!waitsUntilConnected) {
            boundedFailures++;
          }

          if (!waitsUntilConnected && boundedFailures > BOUNDED_RETRIES) {
            logger.error(
              `Could not connect to ${name} at ${request.target}: ${cause}.${hint ? ` ${hint}` : ""}`,
            );
            throw error;
          }

          if (waitsUntilConnected && this.isBootWaitOver()) {
            logger.error(
              `Gave up waiting for ${name} at ${request.target} after ${this.describeDuration(Date.now() - this.bootStartedAt)} (${DATASTORE_BOOT_WAIT_TIMEOUT_ENV}): ${cause}.${hint ? ` ${hint}` : ""}`,
            );
            throw error;
          }

          const delaySeconds: number = waitsUntilConnected
            ? BOOT_RETRY_DELAYS_SECONDS[
                Math.min(waitedRounds, BOOT_RETRY_DELAYS_SECONDS.length - 1)
              ]!
            : BOUNDED_RETRY_DELAY_SECONDS;

          if (waitsUntilConnected) {
            waitedRounds++;
          }

          if (this.isWaitingUntilConnected(request.datastore)) {
            const waitingLine: string = `Waiting for ${name} at ${request.target}: ${cause}.${hint ? ` ${hint}` : ""} Trying again in ${delaySeconds} s.`;
            const withinTransientGrace: boolean =
              waitsUntilConnected &&
              DatastoreFailures.isTransientStartupFailure(failure) &&
              waitedRounds <= BOOT_TRANSIENT_WARN_ROUNDS &&
              Date.now() - startedAt < BOOT_TRANSIENT_WARN_WINDOW_MS;

            // The line the doctor and diagnose.sh read: see the top of this file.
            if (withinTransientGrace) {
              logger.warn(waitingLine);
            } else {
              logger.error(waitingLine);
            }
          } else {
            logger.warn(
              `Could not connect to ${name} at ${request.target}: ${cause}. Trying again in ${delaySeconds} s.`,
            );
          }

          await this.pause(delaySeconds * 1000, request);
        }
      }
    } finally {
      if (this.waits.get(request.datastore) === status) {
        this.waits.delete(request.datastore);
      }
    }
  }

  /*
   * The pause between rounds. Ends early when the caller's wake-up fires,
   * and never ends once a graceful shutdown has begun: the process is
   * stopping, so no further round is started, and GracefulShutdown ends it.
   */
  private static async pause<T>(
    milliseconds: number,
    request: DatastoreConnectRequest<T>,
  ): Promise<void> {
    if (GracefulShutdown.isInProgress()) {
      return this.stopForShutdown(request);
    }

    const listening: { stop: (() => void) | null } = { stop: null };
    const wokenUp: Promise<void> = new Promise<void>((resolve: () => void) => {
      if (!request.onWakeUp) {
        return;
      }

      try {
        listening.stop = request.onWakeUp(resolve);
      } catch {
        // A wake-up only shortens the pause: without one, the pause runs out.
      }
    });

    try {
      await Promise.race([
        Sleep.sleep(milliseconds),
        wokenUp,
        GracefulShutdown.whenStarted(),
      ]);
    } finally {
      if (listening.stop) {
        listening.stop();
      }
    }

    if (GracefulShutdown.isInProgress()) {
      return this.stopForShutdown(request);
    }
  }

  private static stopForShutdown<T>(
    request: DatastoreConnectRequest<T>,
  ): Promise<never> {
    logger.info(
      `Stopped waiting for ${DatastoreFailures.getName(request.datastore)} at ${request.target}: shutting down.`,
    );

    return new Promise<never>(() => {
      // Never settles: GracefulShutdown ends the process.
    });
  }

  private static isBootWaitOver(): boolean {
    return (
      this.bootTimeoutMs !== null &&
      Date.now() - this.bootStartedAt >= this.bootTimeoutMs
    );
  }

  private static readBootTimeoutMs(env: NodeJS.ProcessEnv): number | null {
    const raw: string = (env[DATASTORE_BOOT_WAIT_TIMEOUT_ENV] || "").trim();

    if (!raw) {
      return null;
    }

    if (!WHOLE_NUMBER.test(raw) || Number(raw) <= 0) {
      logger.warn(
        `${DATASTORE_BOOT_WAIT_TIMEOUT_ENV}="${raw}" is not a number of milliseconds above 0: waiting for the datastores for as long as they take.`,
      );
      return null;
    }

    return Number(raw);
  }

  // "45 s", "3 min 20 s".
  public static describeDuration(milliseconds: number): string {
    const seconds: number = Math.max(0, Math.round(milliseconds / 1000));

    if (seconds < 60) {
      return `${seconds} s`;
    }

    const minutes: number = Math.floor(seconds / 60);
    const rest: number = seconds % 60;

    return rest > 0 ? `${minutes} min ${rest} s` : `${minutes} min`;
  }
}
