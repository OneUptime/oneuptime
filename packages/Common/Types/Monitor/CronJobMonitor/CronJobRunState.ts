import { JSONObject } from "../../JSON";

/*
 * What a Cron Job monitor knows about its job's runs, built up one ping at a
 * time and stored on the monitor (Monitor.cronJobRunState). Dates are ISO
 * strings so the state stays plain JSON.
 *
 * A job pings:
 *   - start   when it begins (optional: without it, durations are unknown)
 *   - success when it ends well (a plain heartbeat ping means the same)
 *   - fail    when it ends badly
 * Any of them may carry an exit code; a non-zero code on a finish ping makes
 * the run a failure whatever the ping said. Only the latest run is tracked:
 * a new start while one is running replaces it.
 */
export enum CronJobPingEvent {
  Start = "start",
  Success = "success",
  Fail = "fail",
}

export enum CronJobRunResult {
  Success = "success",
  Fail = "fail",
}

export default interface CronJobRunState {
  lastStartedAt?: string | undefined;
  lastFinishedAt?: string | undefined;
  lastResult?: CronJobRunResult | undefined;
  lastExitCode?: number | undefined;
  lastDurationInSeconds?: number | undefined;
  isRunning: boolean;
}

export class CronJobRunStateUtil {
  public static getEmpty(): CronJobRunState {
    return { isRunning: false };
  }

  // The event a ping's path names, or null for anything else.
  public static parsePingEvent(value: unknown): CronJobPingEvent | null {
    if (typeof value !== "string") {
      return null;
    }

    const event: string = value.trim().toLowerCase();

    return (Object.values(CronJobPingEvent) as Array<string>).includes(event)
      ? (event as CronJobPingEvent)
      : null;
  }

  // An exit code from a query string: a whole number, or undefined.
  public static parseExitCode(value: unknown): number | undefined {
    if (typeof value === "number") {
      return Number.isInteger(value) ? value : undefined;
    }

    const wholeNumber: RegExp = /^-?\d+$/;

    if (typeof value !== "string" || !wholeNumber.test(value.trim())) {
      return undefined;
    }

    return parseInt(value.trim(), 10);
  }

  public static applyPing(data: {
    state: CronJobRunState | undefined | null;
    event: CronJobPingEvent;
    receivedAt: Date;
    exitCode?: number | undefined;
  }): CronJobRunState {
    const previous: CronJobRunState =
      data.state || CronJobRunStateUtil.getEmpty();

    /*
     * A ping no later than the last one heard says nothing new: it is the
     * same ping tried again (its evaluation could not get the monitor's
     * lock), or one that arrived out of order (incoming request coalescing
     * turned off). Applied, it would end a run already ended - losing its
     * duration - or restart a run already finished. The state is returned
     * as it was, the same object, so a caller can tell nothing changed.
     */
    const lastHeardAt: Date | null =
      CronJobRunStateUtil.getLastHeardAt(previous);

    if (lastHeardAt && data.receivedAt.getTime() <= lastHeardAt.getTime()) {
      return previous;
    }

    const receivedAt: string = data.receivedAt.toISOString();

    if (data.event === CronJobPingEvent.Start) {
      return {
        ...previous,
        lastStartedAt: receivedAt,
        isRunning: true,
      };
    }

    const failed: boolean =
      data.event === CronJobPingEvent.Fail ||
      (data.exitCode !== undefined && data.exitCode !== 0);

    let durationInSeconds: number | undefined = undefined;

    if (previous.isRunning && previous.lastStartedAt) {
      const startedAt: number = new Date(previous.lastStartedAt).getTime();
      const elapsed: number = (data.receivedAt.getTime() - startedAt) / 1000;

      if (Number.isFinite(elapsed) && elapsed >= 0) {
        durationInSeconds = Math.round(elapsed);
      }
    }

    return {
      ...previous,
      lastFinishedAt: receivedAt,
      lastResult: failed ? CronJobRunResult.Fail : CronJobRunResult.Success,
      lastExitCode: data.exitCode,
      lastDurationInSeconds: durationInSeconds,
      isRunning: false,
    };
  }

  // The last time the job was heard from at all.
  public static getLastHeardAt(
    state: CronJobRunState | undefined | null,
  ): Date | null {
    const times: Array<number> = [state?.lastStartedAt, state?.lastFinishedAt]
      .filter((value: string | undefined): value is string => {
        return Boolean(value);
      })
      .map((value: string): number => {
        return new Date(value).getTime();
      })
      .filter((value: number): boolean => {
        return Number.isFinite(value);
      });

    return times.length > 0 ? new Date(Math.max(...times)) : null;
  }

  public static fromJSON(json: JSONObject | undefined | null): CronJobRunState {
    if (!json || typeof json !== "object") {
      return CronJobRunStateUtil.getEmpty();
    }

    const asString: (value: unknown) => string | undefined = (
      value: unknown,
    ): string | undefined => {
      return typeof value === "string" && value ? value : undefined;
    };

    const asNumber: (value: unknown) => number | undefined = (
      value: unknown,
    ): number | undefined => {
      return typeof value === "number" && Number.isFinite(value)
        ? value
        : undefined;
    };

    const result: string | undefined = asString(json["lastResult"]);

    return {
      lastStartedAt: asString(json["lastStartedAt"]),
      lastFinishedAt: asString(json["lastFinishedAt"]),
      lastResult:
        result === CronJobRunResult.Success || result === CronJobRunResult.Fail
          ? result
          : undefined,
      lastExitCode: asNumber(json["lastExitCode"]),
      lastDurationInSeconds: asNumber(json["lastDurationInSeconds"]),
      isRunning: json["isRunning"] === true,
    };
  }

  public static toJSON(state: CronJobRunState): JSONObject {
    const json: JSONObject = { isRunning: state.isRunning };

    for (const key of [
      "lastStartedAt",
      "lastFinishedAt",
      "lastResult",
      "lastExitCode",
      "lastDurationInSeconds",
    ] as const) {
      if (state[key] !== undefined) {
        json[key] = state[key] as string | number;
      }
    }

    return json;
  }
}
