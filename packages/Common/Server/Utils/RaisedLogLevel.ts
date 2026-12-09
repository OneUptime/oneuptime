import ConfigLogLevel, {
  moreVerboseConfigLogLevel,
  parseConfigLogLevel,
} from "../Types/ConfigLogLevel";
import logger, { OPERATOR_NOTICE } from "./Logger";
import {
  RAISED_LOG_LEVEL_SERVICE_NAMES,
  RaisedLogLevel,
  isRaisedLogLevelActive,
} from "../../Types/AdminDashboard/RaisedLogLevel";

/*
 * A RAISED LOG LEVEL, TAKEN UP BY THIS PROCESS (#12835).
 *
 * The raise a master admin set in OneUptime Health > Diagnostic Logs for
 * this kind of service (Types/AdminDashboard/RaisedLogLevel): an app process
 * reads it from Valkey every 10 seconds (RaisedLogLevelStore), a global
 * probe or the global Runner from what its check-in is answered with.
 * Either hands it here.
 *
 * The logger logs at the raised level until the raise's time is up, and at
 * LOG_LEVEL again then, whether or not the raise is read again: the level
 * goes back on time even when Valkey or the server cannot be reached. Never
 * at less than LOG_LEVEL logs, and LOG_LEVEL=OFF still prints nothing.
 *
 * The process says when it starts logging at the raised level and when it
 * goes back, whatever LOG_LEVEL is: the lines to look for in each service's
 * own log.
 */

// The raise this process logs at, as last applied: null for none.
let applied: RaisedLogLevel | null = null;

// Says the raise is over when its time is up, between two reads of it.
let endTimer: ReturnType<typeof setTimeout> | null = null;

/*
 * The longest the end timer waits before it looks again. A raise lasts 4
 * hours at most, but a clock far behind the server's would ask for a wait
 * longer than a timer can hold, and Node would fire it at once, again and
 * again.
 */
const MAX_END_TIMER_MS: number = 60 * 60 * 1000;

export const getAppliedRaisedLogLevel: () => RaisedLogLevel | null =
  (): RaisedLogLevel | null => {
    return applied;
  };

const sameRaise: (
  left: RaisedLogLevel | null,
  right: RaisedLogLevel | null,
) => boolean = (
  left: RaisedLogLevel | null,
  right: RaisedLogLevel | null,
): boolean => {
  if (!left || !right) {
    return left === right;
  }

  return (
    left.service === right.service &&
    left.level === right.level &&
    left.until === right.until
  );
};

const nameOf: (raise: RaisedLogLevel) => string = (
  raise: RaisedLogLevel,
): string => {
  return RAISED_LOG_LEVEL_SERVICE_NAMES[raise.service] || raise.service;
};

const clearEndTimer: () => void = (): void => {
  if (endTimer) {
    clearTimeout(endTimer);
    endTimer = null;
  }
};

/*
 * Say `raise` is over when its time is up. A timer that fires a moment
 * early - the clock it runs on is not the one Date reads - waits again.
 */
const scheduleEnd: (raise: RaisedLogLevel, nowMs: number) => void = (
  raise: RaisedLogLevel,
  nowMs: number,
): void => {
  clearEndTimer();

  endTimer = setTimeout(
    (): void => {
      endTimer = null;

      if (applied !== raise) {
        return;
      }

      if (isRaisedLogLevelActive(raise, Date.now())) {
        scheduleEnd(raise, Date.now());
        return;
      }

      applyRaisedLogLevel(raise);
    },
    Math.min(Math.max(Date.parse(raise.until) - nowMs, 0), MAX_END_TIMER_MS),
  );

  // Never what keeps the process up.
  endTimer.unref?.();
};

/*
 * Log at `raise`'s level until its time is up, or at LOG_LEVEL when it is
 * null or over. Says so when that changes; the same raise again changes
 * nothing.
 */
export const applyRaisedLogLevel: (
  raise: RaisedLogLevel | null,
  nowMs?: number,
) => void = (
  raise: RaisedLogLevel | null,
  nowMs: number = Date.now(),
): void => {
  const active: RaisedLogLevel | null =
    raise && isRaisedLogLevelActive(raise, nowMs) ? raise : null;

  if (sameRaise(active, applied)) {
    return;
  }

  const previous: RaisedLogLevel | null = applied;
  const configured: ConfigLogLevel = logger.getConfiguredLogLevel();

  applied = active;
  clearEndTimer();

  if (!active) {
    logger.setLogLevelOverride(null);

    if (previous) {
      logger.info(
        `Logging at LOG_LEVEL=${configured} again: the log level of the ${nameOf(previous)} is no longer raised to ${previous.level}.`,
        OPERATOR_NOTICE,
      );
    }

    return;
  }

  const level: ConfigLogLevel =
    parseConfigLogLevel(active.level) || ConfigLogLevel.INFO;

  logger.setLogLevelOverride({
    level: level,
    untilMs: Date.parse(active.until),
  });
  scheduleEnd(active, nowMs);

  logger.info(
    moreVerboseConfigLogLevel(configured, level) === configured
      ? `The log level of the ${nameOf(active)} is raised to ${active.level} until ${active.until} in OneUptime Health > Diagnostic Logs: LOG_LEVEL=${configured} logs as much already, so this process logs as it did.`
      : `Logging at ${active.level} until ${active.until}, not LOG_LEVEL=${configured}: the log level of the ${nameOf(active)} is raised in OneUptime Health > Diagnostic Logs. It goes back by itself then.`,
    OPERATOR_NOTICE,
  );
};
