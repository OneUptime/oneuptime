import GlobalCache from "../Infrastructure/GlobalCache";
import ConfigLogLevel, {
  moreVerboseConfigLogLevel,
  parseConfigLogLevel,
} from "../Types/ConfigLogLevel";
import logger from "./Logger";
import { applyRaisedLogLevel } from "./RaisedLogLevel";
import RaisedLogLevelAudit from "./RaisedLogLevelAudit";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import {
  MAX_RAISED_LOG_LEVEL_MINUTES,
  RAISED_LOG_LEVEL_SERVICES,
  RaisedLogLevel,
  RaisedLogLevelName,
  RaisedLogLevelService,
  isRaisedLogLevelActive,
  isRaisedLogLevelName,
  isRaisedLogLevelService,
  parseRaisedLogLevel,
  raisedLogLevelAnswer,
} from "../../Types/AdminDashboard/RaisedLogLevel";
import { isCriticalWorkerRole } from "../../Types/Queue/WorkerQueues";

/*
 * WHERE A RAISED LOG LEVEL IS KEPT, AND HOW THE APP'S PROCESSES TAKE IT UP
 * (#12835).
 *
 * A raise (Types/AdminDashboard/RaisedLogLevel) is a key of its own in
 * Valkey for each kind of service, `log-level-<service>`, which runs out
 * when the raise does. Every app process reads all of them in one round
 * trip every 10 seconds - never one a line - and keeps them: its own decide
 * the level it logs at (RaisedLogLevel.ts), and the probes' and the
 * Runners' are what /alive and the Runner heartbeat answer with.
 *
 * When Valkey cannot be read, the raises read last are kept: each still
 * ends on time.
 */

export const RAISED_LOG_LEVEL_NAMESPACE: string = "log-level";

export const RAISED_LOG_LEVEL_REFRESH_MS: number = 10 * 1000;

/*
 * Which kinds of service an app process is, by its APP_ROLE: a worker pod
 * the worker, and so a critical worker's (#12914), a telemetry writer pod
 * the telemetry writer, and any other the app - and the worker too when it
 * runs the queues' consumers, as Docker Compose's app and the chart's app
 * pods do without worker pods.
 */
export const raisedLogLevelServicesOf: (data: {
  appRole: string;
  runsQueueWorkers: boolean;
}) => Array<RaisedLogLevelService> = (data: {
  appRole: string;
  runsQueueWorkers: boolean;
}): Array<RaisedLogLevelService> => {
  if (data.appRole === "worker" || isCriticalWorkerRole(data.appRole)) {
    return [RaisedLogLevelService.Worker];
  }

  if (data.appRole === "telemetry-writer") {
    return [RaisedLogLevelService.TelemetryWriter];
  }

  return data.runsQueueWorkers
    ? [RaisedLogLevelService.App, RaisedLogLevelService.Worker]
    : [RaisedLogLevelService.App];
};

/*
 * Of these raises, the one that logs the most, among those for `services`
 * that hold at `nowMs`: what a process that is all of them logs at.
 */
export const raiseFor: (data: {
  raises: ReadonlyArray<RaisedLogLevel>;
  services: ReadonlyArray<RaisedLogLevelService>;
  nowMs: number;
}) => RaisedLogLevel | null = (data: {
  raises: ReadonlyArray<RaisedLogLevel>;
  services: ReadonlyArray<RaisedLogLevelService>;
  nowMs: number;
}): RaisedLogLevel | null => {
  let chosen: RaisedLogLevel | null = null;

  for (const raise of data.raises) {
    if (
      !data.services.includes(raise.service) ||
      !isRaisedLogLevelActive(raise, data.nowMs)
    ) {
      continue;
    }

    if (!chosen) {
      chosen = raise;
      continue;
    }

    const level: ConfigLogLevel = parseConfigLogLevel(raise.level)!;
    const chosenLevel: ConfigLogLevel = parseConfigLogLevel(chosen.level)!;

    if (
      level !== chosenLevel &&
      moreVerboseConfigLogLevel(level, chosenLevel) === level
    ) {
      chosen = raise;
    }
  }

  return chosen;
};

export default class RaisedLogLevelStore {
  // The raises read last, by service.
  private static known: Map<RaisedLogLevelService, RaisedLogLevel> = new Map();

  // The kinds of service this process is: none until start().
  private static services: Array<RaisedLogLevelService> = [];

  private static timer: ReturnType<typeof setInterval> | null = null;

  /*
   * Raise `service`'s level to `level` for `minutes`, at most 4 hours: what
   * a master admin asks for. Takes effect here at once, and in every other
   * process within 10 seconds, a probe's or a Runner's at its next check-in.
   */
  public static async raise(data: {
    service: unknown;
    level: unknown;
    minutes: unknown;
    raisedByUserId?: string | null | undefined;
  }): Promise<RaisedLogLevel> {
    if (!isRaisedLogLevelService(data.service)) {
      throw new BadDataException(
        `Choose which services to raise the log level of: one of ${RAISED_LOG_LEVEL_SERVICES.join(", ")}.`,
      );
    }

    if (!isRaisedLogLevelName(data.level)) {
      throw new BadDataException(
        "Choose the level to raise the log level to: DEBUG, INFO or WARN.",
      );
    }

    const minutes: number = Number(data.minutes);

    if (
      !Number.isInteger(minutes) ||
      minutes < 1 ||
      minutes > MAX_RAISED_LOG_LEVEL_MINUTES
    ) {
      throw new BadDataException(
        `Choose how long the log level stays raised: from 1 to ${MAX_RAISED_LOG_LEVEL_MINUTES} minutes.`,
      );
    }

    const nowMs: number = Date.now();
    const level: RaisedLogLevelName = data.level;
    const raise: RaisedLogLevel = {
      service: data.service,
      level: level,
      raisedAt: new Date(nowMs).toISOString(),
      until: new Date(nowMs + minutes * 60 * 1000).toISOString(),
      raisedByUserId: data.raisedByUserId || null,
    };

    await GlobalCache.setString(
      RAISED_LOG_LEVEL_NAMESPACE,
      raise.service,
      JSON.stringify(raise),
      { expiresInSeconds: minutes * 60 },
    );

    this.known.set(raise.service, raise);
    this.apply();

    return raise;
  }

  /*
   * End `service`'s raise now, before its time is up: back to LOG_LEVEL.
   * The raise that held, or null when none did.
   */
  public static async end(service: unknown): Promise<RaisedLogLevel | null> {
    if (!isRaisedLogLevelService(service)) {
      throw new BadDataException(
        `Choose which services to end the raised log level of: one of ${RAISED_LOG_LEVEL_SERVICES.join(", ")}.`,
      );
    }

    const value: string | null = await GlobalCache.getAndDeleteString(
      RAISED_LOG_LEVEL_NAMESPACE,
      service,
    );

    this.known.delete(service);
    this.apply();

    const raise: RaisedLogLevel | null = RaisedLogLevelStore.parse(
      value,
      service,
    );

    return raise && isRaisedLogLevelActive(raise, Date.now()) ? raise : null;
  }

  // Every raise that holds now, read from Valkey: one round trip.
  public static async readAll(): Promise<Array<RaisedLogLevel>> {
    const values: Array<string | null> = await GlobalCache.getStrings(
      RAISED_LOG_LEVEL_NAMESPACE,
      [...RAISED_LOG_LEVEL_SERVICES],
    );
    const nowMs: number = Date.now();
    const raises: Array<RaisedLogLevel> = [];

    RAISED_LOG_LEVEL_SERVICES.forEach(
      (service: RaisedLogLevelService, index: number): void => {
        const raise: RaisedLogLevel | null = RaisedLogLevelStore.parse(
          values[index] || null,
          service,
        );

        if (raise && isRaisedLogLevelActive(raise, nowMs)) {
          raises.push(raise);
        }
      },
    );

    return raises;
  }

  /*
   * `service`'s raise as this process read it last, while it holds: what a
   * global probe's /alive and the global Runner's heartbeat are answered
   * with. No Valkey round trip of its own.
   */
  public static getRaise(
    service: RaisedLogLevelService,
  ): RaisedLogLevel | null {
    const raise: RaisedLogLevel | undefined = this.known.get(service);

    return raise && isRaisedLogLevelActive(raise, Date.now()) ? raise : null;
  }

  /*
   * What a check-in is answered with besides its own answer: `service`'s
   * raise while one holds (Types/AdminDashboard/RaisedLogLevel's field), or
   * nothing.
   */
  public static answerFor(service: RaisedLogLevelService): JSONObject {
    return raisedLogLevelAnswer(
      this.getRaise(service),
    ) as unknown as JSONObject;
  }

  /*
   * Read the raises now and every 10 seconds, and log at the one for
   * `services`, the kinds of service this process is (raisedLogLevelServicesOf).
   */
  public static start(services: Array<RaisedLogLevelService>): void {
    this.services = [...services];

    if (this.timer) {
      return;
    }

    void this.refresh();

    this.timer = setInterval((): void => {
      void this.refresh();
    }, RAISED_LOG_LEVEL_REFRESH_MS);

    // Never what keeps the process up.
    this.timer.unref?.();
  }

  /*
   * Stop reading the raises, and forget them: this process logs at
   * LOG_LEVEL again.
   */
  public static stop(): void {
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = null;
    }

    this.services = [];
    this.known = new Map();
    applyRaisedLogLevel(null);
  }

  public static async refresh(): Promise<void> {
    try {
      const raises: Array<RaisedLogLevel> = await this.readAll();
      const previous: Array<RaisedLogLevel> = Array.from(this.known.values());
      const nowMs: number = Date.now();

      this.known = new Map(
        raises.map(
          (raise: RaisedLogLevel): [RaisedLogLevelService, RaisedLogLevel] => {
            return [raise.service, raise];
          },
        ),
      );

      /*
       * A raise read before whose time is now up ran out: Instance Logs
       * says so, once whichever processes saw it. One a master admin ended
       * early is recorded where it was ended.
       */
      for (const raise of previous) {
        if (!isRaisedLogLevelActive(raise, nowMs)) {
          RaisedLogLevelAudit.recordRanOut(raise).catch((err: unknown) => {
            logger.error(
              `Could not record in OneUptime Health > Instance Logs that the log level of the ${raise.service} went back to LOG_LEVEL at ${raise.until}.`,
            );
            logger.error(err);
          });
        }
      }
    } catch (err) {
      // Valkey unreachable: the raises read last stay, each to its end.
      logger.debug("Could not read the raised log levels from Valkey.");
      logger.debug(err);
    }

    this.apply();
  }

  // Log at the raise for this process's services, if one holds.
  private static apply(): void {
    if (this.services.length === 0) {
      return;
    }

    applyRaisedLogLevel(
      raiseFor({
        raises: Array.from(this.known.values()),
        services: this.services,
        nowMs: Date.now(),
      }),
    );
  }

  // A stored raise, or null: one that is not, or that is another service's.
  private static parse(
    value: string | null,
    service: RaisedLogLevelService,
  ): RaisedLogLevel | null {
    if (!value) {
      return null;
    }

    try {
      const raise: RaisedLogLevel | null = parseRaisedLogLevel(
        JSON.parse(value) as JSONObject,
      );

      return raise && raise.service === service ? raise : null;
    } catch {
      return null;
    }
  }
}
