import { JSONObject } from "../JSON";
import { translationKey } from "../Translator";
import {
  LostQueueJobs,
  TelemetryIngestLossReason,
  TelemetryIngestLossReasonCounts,
  addLostQueueJobs,
  isTelemetryIngestLossReason,
  joinLostQueueJobs,
  readLostQueueJobs,
} from "../Telemetry/TelemetryIngestLossReason";
import ReceivingGapsUtil, {
  RECEIVING_GAP_THRESHOLD_MS,
  ReceivingGap,
  ReceivingGapReason,
  ReceivingPeriod,
} from "../../Utils/Telemetry/ReceivingGaps";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { InstallKindWords, getInstallKindWords } from "./InstallKindWords";

/*
 * WHEN ONEUPTIME WAS NOT RECEIVING, AND THE TELEMETRY IT ACCEPTED AND LOST
 * (#12761).
 *
 * OneUptime keeps two records of itself:
 *
 *   - the receiving record (InstanceReceivingPeriod, #2825): every process
 *     that takes in data writes that it is receiving every 30 seconds, so its
 *     gaps are the stretches no process could take in and store data - every
 *     replica down for a restart or an upgrade, or a datastore down;
 *   - the loss record (InstanceIngestLossPeriod, #11820): telemetry it
 *     answered 2xx and then lost, with how many batches and why (ClickHouse
 *     refused it, its body ran out of time in Valkey, the queue's Valkey lost
 *     what it held, its scrub rules could not be read).
 *
 * Both used to be read only so monitors do not page for that time. The
 * operator who has to explain the missing hour saw neither. Now OneUptime
 * Health shows them: a finding for each in the last day (InstallationHealth,
 * so `npm run doctor` and diagnose.sh print it too), the last week on the
 * Health page ("Downtime and lost telemetry"), and the last month in the
 * support bundle.
 *
 * Every time here is on the database's clock, the one both records are
 * written with. Pure, with no Node or browser APIs: the server works the
 * history out, and the Admin Dashboard reads it back (parseAnswer).
 */

// Where the Admin Dashboard reads the history (App/API/AdminHealth.ts).
export const RECEIVING_HISTORY_API_ROUTE: string = "/admin/health/receiving";

// The guide that says what OneUptime does while it is not receiving.
export const RECEIVING_HISTORY_GUIDE: string =
  "/docs/monitor/when-oneuptime-is-not-receiving";

// The Health page shows the last week.
export const RECEIVING_HISTORY_CARD_DAYS: number = 7;

// The support bundle holds the last month.
export const RECEIVING_HISTORY_BUNDLE_DAYS: number = 30;

// The most days one reading covers.
export const RECEIVING_HISTORY_MAX_DAYS: number = 90;

// What the findings read: a day.
export const RECEIVING_FINDING_DAYS: number = 1;

// A loss, or a time OneUptime was not receiving, is a finding for a day after it ended.
export const RECEIVING_FINDING_WINDOW_MS: number = 24 * 60 * 60 * 1000;

// A loss this recent is something to fix; one older, worth a look.
export const TELEMETRY_LOST_FIX_WITHIN_MS: number = 30 * 60 * 1000;

/*
 * The most stretches of each kind one reading holds, the newest kept. Both
 * records join what happens within 90 seconds into one stretch, so this is
 * far more than any real month holds.
 */
export const RECEIVING_HISTORY_MAX_STRETCHES: number = 2000;

const DAY_MS: number = 24 * 60 * 60 * 1000;

// A time OneUptime was not receiving: no process could take in and store data.
export interface ReceivingHistoryOutage {
  startsAt: Date;
  // The database's clock when it was read, while it lasts.
  endsAt: Date;
  isOngoing: boolean;
}

// A stretch of telemetry OneUptime accepted and then lost.
export interface ReceivingHistoryLoss {
  // When the earliest batch lost in it reached OneUptime.
  startsAt: Date;
  // When the latest loss of it was recorded.
  endsAt: Date;
  // The batches lost; null when not known (recorded before they were counted).
  lostBatches: number | null;
  // How many times each reason was recorded; null when not known.
  reasons: TelemetryIngestLossReasonCounts | null;
  /*
   * The queues the queue's Valkey held jobs in when it lost them, with how
   * many each held (#12773); left out when it names none.
   */
  lostQueues?: LostQueueJobs | undefined;
}

export interface ReceivingHistory {
  // The database's clock when it was read: every time here is on it.
  readAt: Date;
  // The start of what was read: `days` before readAt.
  startsAt: Date;
  days: number;
  /*
   * The earliest time inside the window the receiving record covers:
   * startsAt when it reaches back further, later when OneUptime began
   * keeping it since, and null when it holds nothing at all - then nothing
   * can be said about when OneUptime was not receiving.
   */
  recordStartsAt: Date | null;
  // Oldest first.
  outages: Array<ReceivingHistoryOutage>;
  losses: Array<ReceivingHistoryLoss>;
}

/*
 * What the route answers: the history, or that it could not be read
 * (PostgreSQL does not answer), which is never shown as nothing to report.
 */
export type ReceivingHistoryAnswer =
  | { checked: true; history: ReceivingHistory }
  | { checked: false; days: number };

// A loss stretch as the ledger reads it (InstanceIngestLossPeriodService.readLossStretches).
export interface ReceivingHistoryLossRecord {
  startedAt: Date;
  lastLostAt: Date;
  lostBatches: number | null;
  reasons: TelemetryIngestLossReasonCounts | null;
  lostQueues?: LostQueueJobs | null | undefined;
}

/*
 * The telemetry lost in the last day for one reason: from the earliest
 * arrival among its stretches to the latest loss. `reason` is null for
 * stretches recorded before the reasons were kept.
 */
export interface TelemetryLostVerdict {
  reason: TelemetryIngestLossReason | null;
  startsAt: Date;
  endsAt: Date;
  stretchCount: number;
  // The latest loss is within TELEMETRY_LOST_FIX_WITHIN_MS: it may still be going on.
  isRecent: boolean;
  /*
   * For the queue's Valkey losing what it held: the queues it held jobs in,
   * with the most each held (#12773). Left out when its stretches name none.
   */
  lostQueues?: LostQueueJobs | undefined;
}

/*
 * The times OneUptime was not receiving in the last day: the one that has
 * not ended, or those that ended in the last day, from the earliest start
 * to the latest end, with their total length.
 */
export interface NotReceivingVerdict {
  isOngoing: boolean;
  startsAt: Date;
  endsAt: Date;
  count: number;
  totalMs: number;
}

/*
 * What each reason a loss was recorded for says in a finding, and its fix:
 * `fix` for every install, and `fixOn`, where its steps differ, the words
 * of an install of its own (InstallKindWords), which getTelemetryLostFix
 * picks. The fix of the queue's Valkey names config.env, npm start and the
 * Helm values, none of which the standalone quickstart has: its Valkey
 * reads VALKEY_APPEND_ONLY from the .env beside compose.quickstart.yml and
 * keeps its file in the valkey volume, as the full install's does (#13059).
 */
export const TELEMETRY_LOST_WORDS: Readonly<
  Record<
    TelemetryIngestLossReason,
    { words: string; fix: string; fixOn?: InstallKindWords | undefined }
  >
> = {
  [TelemetryIngestLossReason.StorageRefused]: {
    words: translationKey(
      "OneUptime accepted telemetry between {{from}} and {{to}} and could not store it: ClickHouse refused it until OneUptime gave up.",
    ),
    fix: translationKey(
      "Find why ClickHouse refused it, such as a full disk or too many parts: read the ClickHouse findings here, the disk under ClickHouse capacity and the mutations under Mutations and merges on the ClickHouse page of OneUptime Health, and ClickHouse's log.",
    ),
  },
  [TelemetryIngestLossReason.QueueLost]: {
    words: translationKey(
      "OneUptime accepted telemetry between {{from}} and {{to}} and lost it before it was stored: the queue's Valkey lost what it held, as when it restarts without keeping its data.",
    ),
    fix: translationKey(
      "Keep Valkey's data across restarts. On Docker Compose, set VALKEY_APPEND_ONLY=yes in config.env and run npm start. On Kubernetes, set valkey.queue.enabled: true for a queue Valkey kept on disk, or valkey.master.persistence.enabled: true, and run helm upgrade. If Valkey already keeps its data, read its log for a flush or a failover.",
    ),
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Keep Valkey's data across restarts: set VALKEY_APPEND_ONLY=yes in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. If Valkey already keeps its data, read its log (docker compose -f compose.quickstart.yml logs valkey) for a flush or a failover.",
      ),
    },
  },
  [TelemetryIngestLossReason.BodyExpired]: {
    words: translationKey(
      "OneUptime accepted telemetry between {{from}} and {{to}} and lost it before it was stored: it waited in the queue longer than OneUptime keeps it, as the workers were too far behind.",
    ),
    fix: translationKey(
      "Give the workers that store telemetry more CPU and memory, or more replicas, and read the reasons under Why jobs failed on the Background Queues page of OneUptime Health.",
    ),
    // The quickstart's app container works its queues itself: it has no workers to add replicas of.
    fixOn: {
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Give the app container, which stores telemetry, more CPU and memory, such as a larger server, and read the reasons under Why jobs failed on the Background Queues page of OneUptime Health.",
      ),
    },
  },
  [TelemetryIngestLossReason.ScrubRulesUnreadable]: {
    words: translationKey(
      "OneUptime accepted telemetry between {{from}} and {{to}} and did not store it: its project's scrub rules could not be read, and OneUptime never stores telemetry without them.",
    ),
    fix: translationKey(
      "Check that PostgreSQL answers and keeps up: read the PostgreSQL findings here, the queries under Lock waits on the PostgreSQL page of OneUptime Health, and PostgreSQL's log.",
    ),
  },
};

/*
 * What a loss of the queue's Valkey says when it names the queues that held
 * jobs then (#12773): those jobs - notifications not yet sent, workflow
 * runs, retries - were lost with the telemetry. Its fix is the reason's.
 */
export const TELEMETRY_LOST_QUEUES_WORDS: string = translationKey(
  "The queue's Valkey lost what it held between {{from}} and {{to}}, as when it restarts without keeping its data: the jobs waiting then were lost, by queue {{queues}}, and so was any telemetry OneUptime had accepted and not yet stored.",
);

/*
 * What the not-receiving finding says beside its catalogue words (one time
 * that ended): several times that ended, or one that has not, with its fix
 * when datastores do not answer now and when they all do.
 */
export const NOT_RECEIVING_WORDS: Readonly<{
  several: string;
  ongoing: string;
  ongoingDatastoresFix: string;
  ongoingFix: string;
}> = {
  several: translationKey(
    "OneUptime was not receiving data {{times}} between {{from}} and {{to}}, for {{duration}} in all: no process could take it in and store it, as during a restart or an upgrade.",
  ),
  ongoing: translationKey(
    "No OneUptime process has been able to take in and store data since {{from}}, for {{duration}}, so telemetry and heartbeats sent now are lost unless their senders send them again.",
  ),
  ongoingDatastoresFix: translationKey(
    "Fix the datastores that do not answer first: {{datastores}}. OneUptime takes in data only while PostgreSQL, ClickHouse and Valkey answer.",
  ),
  ongoingFix: translationKey(
    "Check that the containers or pods that take in data are running, and read their log. A process with RECEIVES_INGRESS_TRAFFIC=false does not count.",
  ),
};

/*
 * The not-receiving fix in the standalone quickstart's own words (#13059),
 * which getNotReceivingFix picks: its app container is the one process
 * that takes in data, as it sets no RECEIVES_INGRESS_TRAFFIC, and it has no
 * pods.
 */
export const NOT_RECEIVING_ONGOING_FIX_ON: Readonly<{
  [ServerInstallKind.DockerComposeQuickstart]: string;
}> = {
  [ServerInstallKind.DockerComposeQuickstart]: translationKey(
    "Check that the app container, which takes in data, is running (docker compose -f compose.quickstart.yml ps), and read its log (docker compose -f compose.quickstart.yml logs app).",
  ),
};

// How many times OneUptime was not receiving: "3 times".
export const NOT_RECEIVING_TIMES: Readonly<{ one: string; other: string }> = {
  one: translationKey("{{count}} time"),
  other: translationKey("{{count}} times"),
};

// A count: a finite number, not below zero.
const isCount: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readDate: (value: unknown) => Date | null = (
  value: unknown,
): Date | null => {
  if (typeof value !== "string" && !(value instanceof Date)) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);

  return Number.isFinite(date.getTime()) ? date : null;
};

// Days as a query string writes them.
const WHOLE_NUMBER: RegExp = /^\d+$/;

export default class ReceivingHistoryUtil {
  // The days a request asks for: a whole number from 1 to RECEIVING_HISTORY_MAX_DAYS.
  public static readDays(value: unknown, fallback: number): number {
    const days: number =
      typeof value === "string" && WHOLE_NUMBER.test(value.trim())
        ? Number(value.trim())
        : typeof value === "number"
          ? value
          : NaN;

    if (!Number.isInteger(days) || days < 1) {
      return fallback;
    }

    return Math.min(days, RECEIVING_HISTORY_MAX_DAYS);
  }

  /*
   * The history the two records hold of the `days` before `now`, the
   * database's clock when they were read.
   *
   * `periods` and `latestReceivingAt` are the receiving record as
   * InstanceReceivingPeriodService.readLedger reads it: every period that
   * overlaps the window and the nearest on either side. The gaps between
   * them are worked out as every check works them out (ReceivingGapsUtil),
   * and only the time no process could take in data is kept - not the
   * Reconnecting grace that follows it. A gap that has not closed runs to
   * now here, however long: the checks stop believing it after an hour so a
   * record that stopped being written cannot silence them, but the operator
   * is told all of it.
   *
   * `losses` are the loss record's stretches that overlap the window. Two
   * workers that both start a stretch leave two that overlap; they are
   * joined, as their times and counts say one loss.
   */
  public static fromLedgers(data: {
    days: number;
    now: Date;
    periods: Array<ReceivingPeriod>;
    latestReceivingAt: Date | null;
    losses: Array<ReceivingHistoryLossRecord>;
  }): ReceivingHistory {
    const days: number = ReceivingHistoryUtil.readDays(data.days, 1);
    const nowMs: number = data.now.getTime();
    const startsAtMs: number = nowMs - days * DAY_MS;

    return {
      readAt: new Date(nowMs),
      startsAt: new Date(startsAtMs),
      days: days,
      recordStartsAt: ReceivingHistoryUtil.getRecordStart(
        data.periods,
        startsAtMs,
        nowMs,
      ),
      outages: ReceivingHistoryUtil.getOutages({
        periods: data.periods,
        latestReceivingAt: data.latestReceivingAt,
        nowMs: nowMs,
        startsAtMs: startsAtMs,
      }),
      losses: ReceivingHistoryUtil.joinLosses(data.losses, startsAtMs, nowMs),
    };
  }

  /*
   * Telemetry lost in the last day, by why: one verdict a reason, the most
   * recent first. A stretch recorded for several reasons counts for each.
   */
  public static getTelemetryLost(
    history: ReceivingHistory,
  ): Array<TelemetryLostVerdict> {
    const readAtMs: number = history.readAt.getTime();
    const byReason: Map<
      TelemetryIngestLossReason | null,
      TelemetryLostVerdict
    > = new Map();

    for (const loss of history.losses) {
      if (loss.endsAt.getTime() < readAtMs - RECEIVING_FINDING_WINDOW_MS) {
        continue;
      }

      const reasons: Array<TelemetryIngestLossReason | null> =
        ReceivingHistoryUtil.getReasons(loss);

      for (const reason of reasons.length > 0 ? reasons : [null]) {
        const verdict: TelemetryLostVerdict | undefined = byReason.get(reason);
        // The queues the queue's Valkey took jobs from, on its own verdict (#12773).
        const lostQueues: LostQueueJobs | null =
          reason === TelemetryIngestLossReason.QueueLost
            ? readLostQueueJobs(loss.lostQueues)
            : null;

        if (!verdict) {
          byReason.set(reason, {
            reason: reason,
            startsAt: loss.startsAt,
            endsAt: loss.endsAt,
            stretchCount: 1,
            isRecent: false,
            ...(lostQueues ? { lostQueues: lostQueues } : {}),
          });
          continue;
        }

        verdict.stretchCount++;

        /*
         * Stretches of one loss are joined already (joinLosses): these are
         * separate losses, each of the jobs that waited then.
         */
        if (lostQueues) {
          verdict.lostQueues =
            addLostQueueJobs(verdict.lostQueues, lostQueues) || undefined;
        }

        if (loss.startsAt.getTime() < verdict.startsAt.getTime()) {
          verdict.startsAt = loss.startsAt;
        }

        if (loss.endsAt.getTime() > verdict.endsAt.getTime()) {
          verdict.endsAt = loss.endsAt;
        }
      }
    }

    return Array.from(byReason.values())
      .map((verdict: TelemetryLostVerdict): TelemetryLostVerdict => {
        return {
          ...verdict,
          isRecent:
            readAtMs - verdict.endsAt.getTime() <= TELEMETRY_LOST_FIX_WITHIN_MS,
        };
      })
      .sort((a: TelemetryLostVerdict, b: TelemetryLostVerdict): number => {
        return b.endsAt.getTime() - a.endsAt.getTime();
      });
  }

  /*
   * The fix of telemetry lost for a reason, on this install: its own words
   * where the reason has them (`fixOn`), otherwise the words for every
   * install, as a server that cannot tell, or a caller that does not say,
   * reads them.
   */
  public static getTelemetryLostFix(
    reason: TelemetryIngestLossReason,
    installKind?: ServerInstallKind | null | undefined,
  ): string {
    const words: { fix: string; fixOn?: InstallKindWords | undefined } =
      TELEMETRY_LOST_WORDS[reason];

    return getInstallKindWords({
      installKind: installKind,
      both: words.fix,
      byInstallKind: words.fixOn,
    });
  }

  /*
   * The fix of a time OneUptime is still not receiving while every
   * datastore answers, on this install: the standalone quickstart's own
   * words, otherwise the words for every install.
   */
  public static getNotReceivingFix(
    installKind?: ServerInstallKind | null | undefined,
  ): string {
    return getInstallKindWords({
      installKind: installKind,
      both: NOT_RECEIVING_WORDS.ongoingFix,
      byInstallKind: NOT_RECEIVING_ONGOING_FIX_ON,
    });
  }

  /*
   * The times OneUptime was not receiving in the last day, or null when
   * there were none: the one that has not ended, if any, else those that
   * ended in the last day.
   */
  public static getNotReceiving(
    history: ReceivingHistory,
  ): NotReceivingVerdict | null {
    const ongoing: ReceivingHistoryOutage | undefined = history.outages.find(
      (outage: ReceivingHistoryOutage): boolean => {
        return outage.isOngoing;
      },
    );

    if (ongoing) {
      return {
        isOngoing: true,
        startsAt: ongoing.startsAt,
        endsAt: ongoing.endsAt,
        count: 1,
        totalMs: ongoing.endsAt.getTime() - ongoing.startsAt.getTime(),
      };
    }

    const readAtMs: number = history.readAt.getTime();
    const recent: Array<ReceivingHistoryOutage> = history.outages.filter(
      (outage: ReceivingHistoryOutage): boolean => {
        return (
          outage.endsAt.getTime() >= readAtMs - RECEIVING_FINDING_WINDOW_MS
        );
      },
    );

    if (recent.length === 0) {
      return null;
    }

    return {
      isOngoing: false,
      startsAt: new Date(
        Math.min(
          ...recent.map((outage: ReceivingHistoryOutage): number => {
            return outage.startsAt.getTime();
          }),
        ),
      ),
      endsAt: new Date(
        Math.max(
          ...recent.map((outage: ReceivingHistoryOutage): number => {
            return outage.endsAt.getTime();
          }),
        ),
      ),
      count: recent.length,
      totalMs: recent.reduce(
        (total: number, outage: ReceivingHistoryOutage): number => {
          return total + (outage.endsAt.getTime() - outage.startsAt.getTime());
        },
        0,
      ),
    };
  }

  /*
   * The reasons a stretch was recorded for, in the order they are listed
   * (TelemetryIngestLossReason): empty when they are not known.
   */
  public static getReasons(
    loss: ReceivingHistoryLoss,
  ): Array<TelemetryIngestLossReason> {
    if (!loss.reasons) {
      return [];
    }

    return Object.values(TelemetryIngestLossReason).filter(
      (reason: TelemetryIngestLossReason): boolean => {
        const count: number | undefined = loss.reasons?.[reason];

        return isCount(count) && count > 0;
      },
    );
  }

  // The history as the route answers it, and as the support bundle holds it.
  public static toJSON(history: ReceivingHistory): JSONObject {
    return {
      checked: true,
      readAt: history.readAt.toISOString(),
      startsAt: history.startsAt.toISOString(),
      days: history.days,
      recordStartsAt: history.recordStartsAt
        ? history.recordStartsAt.toISOString()
        : null,
      outages: history.outages.map(
        (outage: ReceivingHistoryOutage): JSONObject => {
          return {
            startsAt: outage.startsAt.toISOString(),
            endsAt: outage.endsAt.toISOString(),
            durationMs: outage.endsAt.getTime() - outage.startsAt.getTime(),
            isOngoing: outage.isOngoing,
          };
        },
      ),
      losses: history.losses.map((loss: ReceivingHistoryLoss): JSONObject => {
        return {
          startsAt: loss.startsAt.toISOString(),
          endsAt: loss.endsAt.toISOString(),
          durationMs: loss.endsAt.getTime() - loss.startsAt.getTime(),
          lostBatches: loss.lostBatches,
          reasons: loss.reasons ? { ...loss.reasons } : null,
          ...(loss.lostQueues ? { lostQueues: { ...loss.lostQueues } } : {}),
        };
      }),
    };
  }

  // What the route answers when the history could not be read.
  public static uncheckedJSON(days: number): JSONObject {
    return { checked: false, days: days };
  }

  /*
   * The route's answer, read in a browser, or null when it is not one (a
   * failed read, a proxy's page). An entry that is not one is left out.
   */
  public static parseAnswer(value: unknown): ReceivingHistoryAnswer | null {
    if (!isObject(value) || typeof value["checked"] !== "boolean") {
      return null;
    }

    const days: number = ReceivingHistoryUtil.readDays(
      value["days"],
      RECEIVING_HISTORY_CARD_DAYS,
    );

    if (value["checked"] === false) {
      return { checked: false, days: days };
    }

    const readAt: Date | null = readDate(value["readAt"]);
    const startsAt: Date | null = readDate(value["startsAt"]);

    if (!readAt || !startsAt) {
      return null;
    }

    const outages: Array<ReceivingHistoryOutage> = [];

    for (const entry of Array.isArray(value["outages"])
      ? (value["outages"] as Array<unknown>)
      : []) {
      if (!isObject(entry)) {
        continue;
      }

      const outageStartsAt: Date | null = readDate(entry["startsAt"]);
      const outageEndsAt: Date | null = readDate(entry["endsAt"]);

      if (
        outageStartsAt &&
        outageEndsAt &&
        outageEndsAt.getTime() >= outageStartsAt.getTime()
      ) {
        outages.push({
          startsAt: outageStartsAt,
          endsAt: outageEndsAt,
          isOngoing: entry["isOngoing"] === true,
        });
      }
    }

    const losses: Array<ReceivingHistoryLoss> = [];

    for (const entry of Array.isArray(value["losses"])
      ? (value["losses"] as Array<unknown>)
      : []) {
      if (!isObject(entry)) {
        continue;
      }

      const lossStartsAt: Date | null = readDate(entry["startsAt"]);
      const lossEndsAt: Date | null = readDate(entry["endsAt"]);

      if (
        lossStartsAt &&
        lossEndsAt &&
        lossEndsAt.getTime() >= lossStartsAt.getTime()
      ) {
        const lostQueues: LostQueueJobs | null = readLostQueueJobs(
          entry["lostQueues"],
        );

        losses.push({
          startsAt: lossStartsAt,
          endsAt: lossEndsAt,
          lostBatches: isCount(entry["lostBatches"])
            ? Math.floor(entry["lostBatches"])
            : null,
          reasons: ReceivingHistoryUtil.readReasonCounts(entry["reasons"]),
          ...(lostQueues ? { lostQueues: lostQueues } : {}),
        });
      }
    }

    return {
      checked: true,
      history: {
        readAt: readAt,
        startsAt: startsAt,
        days: days,
        recordStartsAt: readDate(value["recordStartsAt"]),
        outages: outages,
        losses: losses,
      },
    };
  }

  private static readReasonCounts(
    value: unknown,
  ): TelemetryIngestLossReasonCounts | null {
    if (!isObject(value)) {
      return null;
    }

    const reasons: TelemetryIngestLossReasonCounts = {};

    for (const [key, count] of Object.entries(value)) {
      if (isTelemetryIngestLossReason(key) && isCount(count) && count > 0) {
        reasons[key] = Math.floor(count);
      }
    }

    return reasons;
  }

  /*
   * The earliest time in [startsAtMs, nowMs] the receiving record covers:
   * the window's start when a period began before it, else the first
   * period's start; null when the record holds nothing.
   */
  private static getRecordStart(
    periods: Array<ReceivingPeriod>,
    startsAtMs: number,
    nowMs: number,
  ): Date | null {
    let earliestMs: number | null = null;

    for (const period of periods || []) {
      const startedAt: Date | null = readDate(period?.startedAt);

      if (
        startedAt &&
        (earliestMs === null || startedAt.getTime() < earliestMs)
      ) {
        earliestMs = startedAt.getTime();
      }
    }

    if (earliestMs === null) {
      return null;
    }

    return new Date(Math.min(Math.max(earliestMs, startsAtMs), nowMs));
  }

  private static getOutages(data: {
    periods: Array<ReceivingPeriod>;
    latestReceivingAt: Date | null;
    nowMs: number;
    startsAtMs: number;
  }): Array<ReceivingHistoryOutage> {
    const gaps: Array<ReceivingGap> = ReceivingGapsUtil.gapsFromPeriods({
      periods: data.periods || [],
      latestReceivingAt: data.latestReceivingAt,
      now: new Date(data.nowMs),
    }).filter((gap: ReceivingGap): boolean => {
      return gap.reason === ReceivingGapReason.NotReceiving;
    });

    /*
     * No process has recorded that it receives for longer than a gap takes:
     * the latest gap is the one still open, however long it has lasted.
     */
    const latestMs: number | null = data.latestReceivingAt
      ? data.latestReceivingAt.getTime()
      : null;
    const isOpen: boolean =
      latestMs !== null &&
      Number.isFinite(latestMs) &&
      data.nowMs - latestMs > RECEIVING_GAP_THRESHOLD_MS;
    const lastGap: ReceivingGap | undefined = gaps[gaps.length - 1];

    const outages: Array<ReceivingHistoryOutage> = gaps.map(
      (gap: ReceivingGap): ReceivingHistoryOutage => {
        const isOngoing: boolean =
          isOpen &&
          gap === lastGap &&
          gap.startsAt.getTime() >= (latestMs as number) - 1;

        return {
          startsAt: gap.startsAt,
          endsAt: isOngoing ? new Date(data.nowMs) : gap.endsAt,
          isOngoing: isOngoing,
        };
      },
    );

    return outages
      .filter((outage: ReceivingHistoryOutage): boolean => {
        return outage.endsAt.getTime() > data.startsAtMs;
      })
      .slice(-RECEIVING_HISTORY_MAX_STRETCHES);
  }

  /*
   * The loss stretches in the window, those that overlap joined, oldest
   * first. A joined stretch's batches are known only when every one it
   * joins knew them.
   */
  private static joinLosses(
    records: Array<ReceivingHistoryLossRecord>,
    startsAtMs: number,
    nowMs: number,
  ): Array<ReceivingHistoryLoss> {
    const valid: Array<ReceivingHistoryLoss> = [];

    for (const record of records || []) {
      const startedAt: Date | null = readDate(record?.startedAt);
      const lastLostAt: Date | null = readDate(record?.lastLostAt);

      if (!startedAt || !lastLostAt) {
        continue;
      }

      const endsAtMs: number = Math.min(
        Math.max(lastLostAt.getTime(), startedAt.getTime()),
        nowMs,
      );
      const startMs: number = Math.min(startedAt.getTime(), endsAtMs);

      if (endsAtMs < startsAtMs) {
        continue;
      }

      const lostQueues: LostQueueJobs | null = readLostQueueJobs(
        record.lostQueues,
      );

      valid.push({
        startsAt: new Date(startMs),
        endsAt: new Date(endsAtMs),
        lostBatches: isCount(record.lostBatches)
          ? Math.floor(record.lostBatches)
          : null,
        reasons: record.reasons
          ? ReceivingHistoryUtil.readReasonCounts(record.reasons)
          : null,
        ...(lostQueues ? { lostQueues: lostQueues } : {}),
      });
    }

    valid.sort((a: ReceivingHistoryLoss, b: ReceivingHistoryLoss): number => {
      return a.startsAt.getTime() - b.startsAt.getTime();
    });

    const joined: Array<ReceivingHistoryLoss> = [];

    for (const loss of valid) {
      const previous: ReceivingHistoryLoss | undefined =
        joined[joined.length - 1];

      if (!previous || loss.startsAt.getTime() > previous.endsAt.getTime()) {
        joined.push({
          ...loss,
          reasons: loss.reasons ? { ...loss.reasons } : null,
        });
        continue;
      }

      if (loss.endsAt.getTime() > previous.endsAt.getTime()) {
        previous.endsAt = loss.endsAt;
      }

      previous.lostBatches =
        previous.lostBatches === null || loss.lostBatches === null
          ? null
          : previous.lostBatches + loss.lostBatches;

      if (loss.reasons) {
        const reasons: TelemetryIngestLossReasonCounts = previous.reasons || {};

        for (const reason of Object.values(TelemetryIngestLossReason)) {
          const count: number | undefined = loss.reasons[reason];

          if (isCount(count) && count > 0) {
            reasons[reason] = (reasons[reason] || 0) + count;
          }
        }

        previous.reasons = reasons;
      }

      // The most each queue was seen to hold: overlapping stretches say one loss.
      if (loss.lostQueues) {
        previous.lostQueues =
          joinLostQueueJobs(previous.lostQueues, loss.lostQueues) || undefined;
      }
    }

    return joined.slice(-RECEIVING_HISTORY_MAX_STRETCHES);
  }
}
