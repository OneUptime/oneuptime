import OneUptimeDate from "../Date";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "./RunnerLiveStatus";

/*
 * WHEN A RUNNER IS OFFLINE, AND WHEN IT IS BACK (#12963).
 *
 * A Runner heartbeats every minute, and is offline once it has been silent
 * for RUNNER_ALIVE_WINDOW_IN_MINUTES of the time OneUptime was receiving
 * (ReceivingCoverage: time OneUptime itself was down or behind does not
 * count against it). Workers Runner:UpdateLiveStatus reads every Runner by
 * these rules each minute, and keeps where it stands in
 * Runner.markedOfflineAt:
 *
 *   - WentOffline: silent, and not marked. It is marked, and a project
 *     Runner's owners are told - once, for the whole time it is away. A
 *     project Runner silent for longer than
 *     RUNNER_OFFLINE_NOTICE_LOOKBACK_IN_HOURS is not told of: OneUptime
 *     reading it for the first time, after an upgrade, must not tell of a
 *     Runner that stopped months ago. A global Runner is marked whenever it
 *     is silent: its owners are the master admins, whom Outage
 *     Notifications tell from the mark, and who are never told on the first
 *     look anyway.
 *   - StillOffline: marked, heartbeated since, and silent again. It is
 *     marked again, and nobody is told: a Runner that comes and goes is one
 *     that is still away.
 *   - BackOnline: marked, heartbeating now
 *     (RUNNER_BACK_ONLINE_HEARTBEAT_WITHIN_IN_MINUTES), and last found
 *     silent at least RUNNER_BACK_ONLINE_AFTER_IN_MINUTES ago. The mark goes,
 *     and a project Runner's owners are told it is back. So one that keeps
 *     dropping out is told of once, and back once it has stayed back; and
 *     an Outage Notification, which looks every five minutes, never misses
 *     a global Runner that was away.
 *
 * A Runner that never heartbeated is never offline: it is a setup step its
 * owners still owe it, as its page says (RunnerLiveStatus.NeverConnected).
 * Nothing is marked while canMarkOffline is false: the grace after
 * OneUptime's own downtime (ProbeConnectionDowntimeGrace), when every
 * Runner's last heartbeat is old for a reason that is not the Runner's.
 *
 * Pure, with no Node or browser APIs.
 */

export const RUNNER_OFFLINE_NOTICE_LOOKBACK_IN_HOURS: number = 24;

// Heartbeated within this long: running now, as two heartbeats say.
export const RUNNER_BACK_ONLINE_HEARTBEAT_WITHIN_IN_MINUTES: number = 2;

/*
 * Last found silent at least this long ago: one minute more than the five
 * between two looks of Outage Notifications, so a global Runner that was
 * away is marked through at least one of them.
 */
export const RUNNER_BACK_ONLINE_AFTER_IN_MINUTES: number =
  RUNNER_ALIVE_WINDOW_IN_MINUTES + 1;

export enum RunnerOfflineEpisodeAction {
  WentOffline = "went-offline",
  StillOffline = "still-offline",
  BackOnline = "back-online",
}

// What a Runner is read with.
export interface RunnerOfflineEpisodeRead {
  isGlobalRunner?: boolean | null | undefined;
  lastAlive?: Date | string | null | undefined;
  markedOfflineAt?: Date | string | null | undefined;
}

// When the Runners are read.
export interface RunnerOfflineEpisodeLook {
  now: Date;
  /*
   * A Runner whose last heartbeat is at or before this has been silent for
   * the alive window of the time OneUptime was receiving
   * (ReceivingCoverage.getSilenceCutoff). With no gap, the window ago.
   */
  silentBefore: Date;
  // False in the grace after OneUptime's own downtime: nothing is marked.
  canMarkOffline: boolean;
}

const readDate: (value: Date | string | null | undefined) => Date | null = (
  value: Date | string | null | undefined,
): Date | null => {
  if (!value) {
    return null;
  }

  const date: Date = OneUptimeDate.fromString(value);

  return Number.isNaN(date.getTime()) ? null : date;
};

export default class RunnerOfflineEpisodeUtil {
  // The oldest last heartbeat a project Runner's owners are told of.
  public static getLookbackStart(now: Date): Date {
    return new Date(
      now.getTime() - RUNNER_OFFLINE_NOTICE_LOOKBACK_IN_HOURS * 60 * 60 * 1000,
    );
  }

  // A heartbeat after this says the Runner runs now.
  public static getHeartbeatingAfter(now: Date): Date {
    return new Date(
      now.getTime() -
        RUNNER_BACK_ONLINE_HEARTBEAT_WITHIN_IN_MINUTES * 60 * 1000,
    );
  }

  // A Runner marked at or before this may be back.
  public static getBackOnlineMarkedBefore(now: Date): Date {
    return new Date(
      now.getTime() - RUNNER_BACK_ONLINE_AFTER_IN_MINUTES * 60 * 1000,
    );
  }

  // What to do with a Runner now, by the rules at the top of this file; null: nothing.
  public static decide(
    runner: RunnerOfflineEpisodeRead,
    look: RunnerOfflineEpisodeLook,
  ): RunnerOfflineEpisodeAction | null {
    const lastAlive: Date | null = readDate(runner.lastAlive);

    // Never heartbeated: never offline.
    if (!lastAlive) {
      return null;
    }

    const isSilent: boolean =
      lastAlive.getTime() <= look.silentBefore.getTime();
    const markedOfflineAt: Date | null = readDate(runner.markedOfflineAt);

    if (!markedOfflineAt) {
      if (!isSilent || !look.canMarkOffline) {
        return null;
      }

      if (
        !runner.isGlobalRunner &&
        lastAlive.getTime() <
          RunnerOfflineEpisodeUtil.getLookbackStart(look.now).getTime()
      ) {
        return null;
      }

      return RunnerOfflineEpisodeAction.WentOffline;
    }

    if (isSilent) {
      // Silent again after a heartbeat since it was marked.
      return look.canMarkOffline &&
        lastAlive.getTime() > markedOfflineAt.getTime()
        ? RunnerOfflineEpisodeAction.StillOffline
        : null;
    }

    const isHeartbeating: boolean =
      lastAlive.getTime() >
      RunnerOfflineEpisodeUtil.getHeartbeatingAfter(look.now).getTime();
    const wasMarkedLongEnoughAgo: boolean =
      markedOfflineAt.getTime() <=
      RunnerOfflineEpisodeUtil.getBackOnlineMarkedBefore(look.now).getTime();

    return isHeartbeating && wasMarkedLongEnoughAgo
      ? RunnerOfflineEpisodeAction.BackOnline
      : null;
  }
}
