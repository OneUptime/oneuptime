import { ReceivingHistory } from "./ReceivingHistory";

/*
 * WHEN VALKEY RESTARTED, AND WHETHER IT KEPT WHAT IT HELD (#12773, #13097).
 *
 * By default Valkey keeps nothing on disk: Docker Compose runs it without
 * an append-only file unless VALKEY_APPEND_ONLY=yes, and the Helm chart
 * leaves valkey.master.persistence off. A Valkey that restarts - killed for
 * its memory, its node drained, its container restarted, its host rebooted
 * - comes back empty. The background jobs are in PostgreSQL, so none of
 * them is lost with it (#17287). What it held is: workflow approvals nobody
 * had answered yet, the locks that keep two servers from doing the same
 * work, counts such as wrong two-factor codes, and caches.
 *
 * So OneUptime Health says, for a day (VALKEY_RESTART_TOLD_FOR_SECONDS),
 * that Valkey restarted, and when: its uptime back from when the receiving
 * record was read, on the database's clock, which every time of that record
 * is on. It says what it held was kept when Valkey keeps an append-only
 * file.
 *
 * Valkey's first start is no restart. On a new install it starts before
 * OneUptime first records that it is receiving, so a start the receiving
 * record does not reach back past, by VALKEY_RESTART_RECORD_MARGIN_MS, is
 * not told; nor one when the record could not be read, or Valkey did not
 * say how long it has run.
 *
 * Pure, with no Node or browser APIs.
 */

// How long a restart is told: a day.
export const VALKEY_RESTART_TOLD_FOR_SECONDS: number = 24 * 60 * 60;

/*
 * How long before Valkey's start the receiving record must begin for that
 * start to be a restart. On a new install OneUptime first records that it
 * is receiving a minute or more after Valkey's first start, once its
 * migrations have run.
 */
export const VALKEY_RESTART_RECORD_MARGIN_MS: number = 5 * 60 * 1000;

export interface ValkeyRestart {
  // On the database's clock.
  restartedAt: Date;
  // It keeps an append-only file.
  isKept: boolean;
}

export default class ValkeyRestartUtil {
  /*
   * When Valkey restarted, in the last day, and whether it kept what it
   * held; null when it has run for longer, or it cannot be told.
   */
  public static getRestart(data: {
    uptimeInSeconds: number | null | undefined;
    isAofEnabled: boolean | null | undefined;
    history: ReceivingHistory | null | undefined;
  }): ValkeyRestart | null {
    const uptime: number | null | undefined = data.uptimeInSeconds;
    const history: ReceivingHistory | null | undefined = data.history;

    // 0 is what a reader says of an INFO without uptime_in_seconds.
    if (
      typeof uptime !== "number" ||
      !Number.isFinite(uptime) ||
      uptime <= 0 ||
      uptime >= VALKEY_RESTART_TOLD_FOR_SECONDS ||
      !history ||
      !history.recordStartsAt
    ) {
      return null;
    }

    const restartedAtMs: number =
      history.readAt.getTime() - Math.floor(uptime) * 1000;
    const recordStartsAtMs: number = history.recordStartsAt.getTime();

    if (!Number.isFinite(restartedAtMs) || !Number.isFinite(recordStartsAtMs)) {
      return null;
    }

    /*
     * A record that reaches back to the start of what was read reaches past
     * any start in the last day; else it must begin before this one.
     */
    const isRestart: boolean =
      recordStartsAtMs <= history.startsAt.getTime() ||
      recordStartsAtMs <= restartedAtMs - VALKEY_RESTART_RECORD_MARGIN_MS;

    if (!isRestart) {
      return null;
    }

    return {
      restartedAt: new Date(restartedAtMs),
      isKept: data.isAofEnabled === true,
    };
  }
}
