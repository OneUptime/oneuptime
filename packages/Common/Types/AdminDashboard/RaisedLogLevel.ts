/*
 * A LOG LEVEL RAISED FOR A WHILE, FOR ONE KIND OF SERVICE (#12835).
 *
 * LOG_LEVEL is read once, when a service starts. To see one service's debug
 * lines an operator changed it for every service and restarted them all:
 * npm start recreates every container, and the chart's logLevel rolls every
 * Deployment. The restart could clear what was being debugged - a stuck
 * job, a probe that stopped checking - DEBUG everywhere is verbose and, as
 * config.example.env warns, sensitive, and it was easy to leave on.
 *
 * So a master admin raises one kind of service's level from OneUptime Health
 * > Diagnostic Logs, for 15 minutes, an hour or at most 4 hours, and it goes
 * back to LOG_LEVEL by itself. Each service reads the raise every 10 seconds
 * (the global probes and the global Runner in what their check-in is
 * answered with), and no restart is needed. A raise only ever adds lines: a service whose
 * LOG_LEVEL already logs as much keeps it, and LOG_LEVEL=OFF still prints
 * nothing.
 *
 * Shared by the server, which keeps a raise in Valkey and applies it, and by
 * the Admin Dashboard, which sets one.
 */

// Which services a raise is for.
export enum RaisedLogLevelService {
  // The app: the API, the dashboards and, on Docker Compose, everything else.
  App = "app",
  /*
   * The queues' consumers: the worker and critical worker containers or
   * pods (#12914), or the app that runs them.
   */
  Worker = "worker",
  // The Helm chart's telemetry writer pods.
  TelemetryWriter = "telemetry-writer",
  /*
   * The global probes, those this install runs: never a project's own
   * probes, which their project runs on its own machines.
   */
  Probe = "probe",
  // The global Runner, likewise: never a project's own Runners.
  Runner = "runner",
}

export const RAISED_LOG_LEVEL_SERVICES: ReadonlyArray<RaisedLogLevelService> = [
  RaisedLogLevelService.App,
  RaisedLogLevelService.Worker,
  RaisedLogLevelService.TelemetryWriter,
  RaisedLogLevelService.Probe,
  RaisedLogLevelService.Runner,
];

// What the server's log lines and its audit trail call each, in English.
export const RAISED_LOG_LEVEL_SERVICE_NAMES: Readonly<
  Record<RaisedLogLevelService, string>
> = {
  [RaisedLogLevelService.App]: "app",
  [RaisedLogLevelService.Worker]: "worker",
  [RaisedLogLevelService.TelemetryWriter]: "telemetry writer",
  [RaisedLogLevelService.Probe]: "global probes",
  [RaisedLogLevelService.Runner]: "global Runner",
};

/*
 * The levels a service may be raised to: those that log more than ERROR.
 * The names LOG_LEVEL takes (Server/Types/ConfigLogLevel).
 */
export type RaisedLogLevelName = "DEBUG" | "INFO" | "WARN";

export const RAISED_LOG_LEVEL_NAMES: ReadonlyArray<RaisedLogLevelName> = [
  "DEBUG",
  "INFO",
  "WARN",
];

// How long a raise lasts, as the Admin Dashboard offers it.
export const RAISED_LOG_LEVEL_DURATIONS_IN_MINUTES: ReadonlyArray<number> = [
  15, 60, 240,
];

// The longest a raise may last: DEBUG is easy to forget to turn off.
export const MAX_RAISED_LOG_LEVEL_MINUTES: number = 240;

export interface RaisedLogLevel {
  service: RaisedLogLevelService;
  level: RaisedLogLevelName;
  // When it was raised, and when it goes back by itself: ISO-8601, in UTC.
  raisedAt: string;
  until: string;
  // The master admin who raised it, when known.
  raisedByUserId: string | null;
}

export const isRaisedLogLevelService: (
  value: unknown,
) => value is RaisedLogLevelService = (
  value: unknown,
): value is RaisedLogLevelService => {
  return RAISED_LOG_LEVEL_SERVICES.includes(value as RaisedLogLevelService);
};

export const isRaisedLogLevelName: (
  value: unknown,
) => value is RaisedLogLevelName = (
  value: unknown,
): value is RaisedLogLevelName => {
  return RAISED_LOG_LEVEL_NAMES.includes(value as RaisedLogLevelName);
};

/*
 * A raise as stored or sent, or null when it is not one: a value from an
 * older or newer server, or none at all, raises nothing, and nor does one
 * said to last longer than a raise may.
 */
export const parseRaisedLogLevel: (value: unknown) => RaisedLogLevel | null = (
  value: unknown,
): RaisedLogLevel | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;

  if (
    !isRaisedLogLevelService(record["service"]) ||
    !isRaisedLogLevelName(record["level"]) ||
    typeof record["raisedAt"] !== "string" ||
    typeof record["until"] !== "string" ||
    isNaN(Date.parse(record["until"])) ||
    isNaN(Date.parse(record["raisedAt"]))
  ) {
    return null;
  }

  const lastsMs: number =
    Date.parse(record["until"]) - Date.parse(record["raisedAt"]);

  if (lastsMs <= 0 || lastsMs > MAX_RAISED_LOG_LEVEL_MINUTES * 60 * 1000) {
    return null;
  }

  return {
    service: record["service"],
    level: record["level"],
    raisedAt: record["raisedAt"],
    until: record["until"],
    raisedByUserId:
      typeof record["raisedByUserId"] === "string"
        ? record["raisedByUserId"]
        : null,
  };
};

// Whether a raise still holds at `nowMs`: until its time is up.
export const isRaisedLogLevelActive: (
  raise: RaisedLogLevel,
  nowMs: number,
) => boolean = (raise: RaisedLogLevel, nowMs: number): boolean => {
  return Date.parse(raise.until) > nowMs;
};

/*
 * Where a probe's /alive and a Runner's heartbeat are answered with the
 * raise for them, while one holds. An older probe or Runner ignores it, and
 * an answer without it - from an older server too - means LOG_LEVEL.
 */
export const RAISED_LOG_LEVEL_ANSWER_FIELD: string = "raisedLogLevel";

/*
 * The answer's field for `raise`, or nothing for none. Who raised it stays
 * on the server.
 */
export const raisedLogLevelAnswer: (
  raise: RaisedLogLevel | null,
) => Record<string, RaisedLogLevel> = (
  raise: RaisedLogLevel | null,
): Record<string, RaisedLogLevel> => {
  if (!raise) {
    return {};
  }

  return {
    [RAISED_LOG_LEVEL_ANSWER_FIELD]: { ...raise, raisedByUserId: null },
  };
};

// The raise a probe's or a Runner's answer carries, or null for none.
export const readRaisedLogLevelFromAnswer: (
  answer: unknown,
) => RaisedLogLevel | null = (answer: unknown): RaisedLogLevel | null => {
  if (!answer || typeof answer !== "object" || Array.isArray(answer)) {
    return null;
  }

  return parseRaisedLogLevel(
    (answer as Record<string, unknown>)[RAISED_LOG_LEVEL_ANSWER_FIELD],
  );
};
