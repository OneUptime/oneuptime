import {
  TelemetryIngestLossReason,
  TelemetryIngestLossReasonCounts,
} from "../Telemetry/TelemetryIngestLossReason";
import { ReceivingHistory, ReceivingHistoryLoss } from "./ReceivingHistory";

/*
 * WHEN A VALKEY RESTARTED, AND WHETHER IT KEPT WHAT IT HELD (#12773,
 * #13097).
 *
 * By default Valkey keeps nothing on disk: Docker Compose runs it without
 * an append-only file unless VALKEY_APPEND_ONLY=yes, and the Helm chart
 * leaves valkey.master.persistence off. A Valkey that restarts - killed for
 * its memory, its node drained, its container restarted, its host rebooted
 * - comes back empty, and the jobs queued in it are gone: notifications not
 * yet sent, workflow runs and the retries waiting their turn, monitor
 * results and telemetry not yet stored. Its schedules are not: each server
 * adds them again once Valkey is back (Queue). Nothing said so, so an
 * operator asking why last night's page never went out could not learn
 * from OneUptime Health that Valkey had restarted empty at 02:13.
 *
 * So OneUptime Health says, for a day (VALKEY_RESTART_TOLD_FOR_SECONDS),
 * that the Valkey holding the queues restarted, and when: its uptime back
 * from when the receiving record was read, on the database's clock, which
 * every time of that record is on. It says the queued jobs were kept when
 * Valkey keeps an append-only file, unless a process saw the queues lose
 * what they held since (TelemetryQueueLossWatch): the restart that turned
 * the file on, or one after which Valkey could not load it.
 *
 * Valkey's first start is no restart. On a new install it starts before
 * OneUptime first records that it is receiving, so a start the receiving
 * record does not reach back past, by VALKEY_RESTART_RECORD_MARGIN_MS, is
 * not told; nor one when the record could not be read, or Valkey did not
 * say how long it has run.
 *
 * With the queues on a Valkey of their own (VALKEY_QUEUE_HOST,
 * valkey.queue.enabled), the main Valkey holds no queued job, but it is
 * read for a restart too (#13097): it holds the push notifications whose
 * delivery is not checked yet, the locks that keep two servers from doing
 * the same work, counts such as wrong two-factor codes, and caches. What
 * the queues lost says nothing of it: it kept what it held when it keeps an
 * append-only file (`holdsQueues: false`).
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
  /*
   * It keeps an append-only file, and - for the Valkey that holds the
   * queues - no process saw the queues lose what they held since.
   */
  isKept: boolean;
}

export default class ValkeyRestartUtil {
  /*
   * When a Valkey restarted, in the last day, and whether it kept what it
   * held; null when it has run for longer, or it cannot be told. Of the
   * Valkey that holds the queues unless `holdsQueues` is false: a main
   * Valkey whose queues have one of their own, which the queues' losses
   * say nothing of.
   */
  public static getRestart(data: {
    uptimeInSeconds: number | null | undefined;
    isAofEnabled: boolean | null | undefined;
    history: ReceivingHistory | null | undefined;
    holdsQueues?: boolean | undefined;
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
      isKept:
        data.isAofEnabled === true &&
        (data.holdsQueues === false ||
          !ValkeyRestartUtil.isQueueLostSince(history, restartedAtMs)),
    };
  }

  // Whether a process recorded that the queues lost what they held at `sinceMs` or later.
  private static isQueueLostSince(
    history: ReceivingHistory,
    sinceMs: number,
  ): boolean {
    return history.losses.some((loss: ReceivingHistoryLoss): boolean => {
      const reasons: TelemetryIngestLossReasonCounts = loss.reasons || {};

      return (
        (reasons[TelemetryIngestLossReason.QueueLost] || 0) > 0 &&
        loss.endsAt.getTime() >= sinceMs
      );
    });
  }
}
