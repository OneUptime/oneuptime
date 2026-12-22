import {
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "./InstallationHealth";
import { InstanceChange, parseInstanceChanges } from "./InstanceChanges";
import moment from "moment-timezone";

/*
 * WHAT NEEDED ATTENTION, AND WHEN (#12786).
 *
 * The doctor's answer (InstallationHealth) says what needs attention now.
 * Asked only while someone looks, it kept nothing: a global probe behind for
 * twenty minutes overnight, or ClickHouse refusing inserts through a burst,
 * left no trace by morning, and the page said "Everything looks right."
 *
 * So the Workers check every 5 minutes (InstanceHealth:RecordFindings) and
 * keep two records, both in PostgreSQL for 90 days:
 *
 *   - each check: when it ran, how many findings of each level it had, and
 *     whether every check could run (InstanceHealthCheckRun). The daily
 *     score is the share of a day's checks with nothing to fix, and a stretch
 *     with no check is drawn as one, never as healthy;
 *   - each finding's periods: from the first check that saw it to the first
 *     check that no longer did (InstanceHealthFindingPeriod), one row per
 *     period, keyed by the finding's id ("global-probe-behind-<id>",
 *     "valkey-memory-queue", "setup-email").
 *
 * Any finding is recorded by its id, whoever adds it: a new
 * InstallationHealthFindingId needs nothing here. Its kind - the lane it is
 * drawn in - is the longest id its key starts with
 * (getInstallationHealthFindingKind), so every probe's "behind" shares one.
 *
 * A finding that flaps does not make a row each time: its period closes only
 * after INSTALLATION_HEALTH_HISTORY_CLEAR_CHECKS_TO_CLOSE checks in a row did
 * not see it, and it closes at the first of them. A check that could not run
 * everything - a datastore that did not answer - closes nothing, since what
 * it did not see it may not have looked at.
 *
 * Pure, with no Node or browser APIs: the recorder, the API and the Admin
 * Dashboard all read it.
 */

// How often the Workers check, in minutes.
export const INSTALLATION_HEALTH_HISTORY_CHECK_EVERY_MINUTES: number = 5;

// A period closes after this many checks in a row that did not see it.
export const INSTALLATION_HEALTH_HISTORY_CLEAR_CHECKS_TO_CLOSE: number = 2;

// Checks and periods are kept this long.
export const INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS: number = 90;

// The days the History page shows, and the most the API answers.
export const INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS: number = 30;
export const INSTALLATION_HEALTH_HISTORY_MAX_DAYS: number =
  INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS;

/*
 * No check for this long is a gap in the record. Three checks missed in a
 * row: one late or skipped check (a busy queue, a restart) is not.
 */
export const INSTALLATION_HEALTH_HISTORY_GAP_IN_MINUTES: number = 15;

/*
 * The answer the Workers stored is served while it is younger than this, so
 * loading OneUptime Health does not ask every datastore again (#12786).
 */
export const INSTALLATION_HEALTH_STORED_ANSWER_MAX_AGE_IN_SECONDS: number =
  INSTALLATION_HEALTH_HISTORY_CHECK_EVERY_MINUTES * 60;

/*
 * "Re-check" runs every check again, unless an answer this young is there:
 * a button pressed over and over, or many tabs, ask the datastores once.
 */
export const INSTALLATION_HEALTH_LIVE_CHECK_MIN_INTERVAL_IN_SECONDS: number = 15;

// What the card counts and lists from the record.
export const INSTALLATION_HEALTH_ALSO_SEEN_DAYS: number = 7;
export const INSTALLATION_HEALTH_CLEARED_RECENTLY_HOURS: number = 24;

// The most periods one read of the record returns, newest first.
export const INSTALLATION_HEALTH_HISTORY_MAX_PERIODS: number = 5000;

/*
 * A datastore that did not answer: while one is listed, the checks that
 * read it could not run, so what they did not report may still be there.
 */
const UNREACHABLE_DATASTORE_FINDINGS: ReadonlyArray<string> = [
  InstallationHealthFindingId.Postgres,
  InstallationHealthFindingId.Clickhouse,
  InstallationHealthFindingId.Valkey,
  InstallationHealthFindingId.QueueValkey,
];

// Longest first, so "valkey-memory-queue" is a "valkey-memory", not a "valkey".
const FINDING_IDS_LONGEST_FIRST: ReadonlyArray<string> = (
  Object.values(InstallationHealthFindingId) as Array<string>
).sort((left: string, right: string): number => {
  return right.length - left.length;
});

/*
 * The kind of finding a key is: the longest InstallationHealthFindingId it
 * is, or starts with followed by "-" - "global-probe-behind-<id>" is a
 * "global-probe-behind", "valkey-memory-queue" a "valkey-memory". A key that
 * starts with none, a step of the server setup checklist ("setup-email"),
 * is a kind of its own.
 */
export function getInstallationHealthFindingKind(findingKey: string): string {
  for (const id of FINDING_IDS_LONGEST_FIRST) {
    if (findingKey === id || findingKey.startsWith(`${id}-`)) {
      return id;
    }
  }

  return findingKey;
}

/*
 * Whether every check ran: no datastore went unanswered, and the answer
 * lists every check as checked. An answer that names checks it could not
 * run (`unchecked`, #12759) is not complete either, once the doctor says so.
 */
export function isInstallationHealthCheckComplete(
  answer: InstallationHealthAnswer,
): boolean {
  const isDatastoreUnreachable: boolean = answer.findings.some(
    (finding: InstallationHealthFinding): boolean => {
      return UNREACHABLE_DATASTORE_FINDINGS.includes(finding.id);
    },
  );

  if (isDatastoreUnreachable) {
    return false;
  }

  const checked: Set<string> = new Set<string>(answer.checked || []);

  const isEveryCheckChecked: boolean = Object.values(
    InstallationHealthCheck,
  ).every((check: InstallationHealthCheck): boolean => {
    return checked.has(check);
  });

  if (!isEveryCheckChecked) {
    return false;
  }

  const unchecked: unknown = (answer as unknown as { unchecked?: unknown })
    .unchecked;

  return !(Array.isArray(unchecked) && unchecked.length > 0);
}

// Fix is worse than Warn.
export function getWorseInstallationHealthLevel(
  left: InstallationHealthLevel,
  right: InstallationHealthLevel,
): InstallationHealthLevel {
  return left === InstallationHealthLevel.Fix ||
    right === InstallationHealthLevel.Fix
    ? InstallationHealthLevel.Fix
    : InstallationHealthLevel.Warn;
}

export function isInstallationHealthLevel(
  value: unknown,
): value is InstallationHealthLevel {
  return (
    value === InstallationHealthLevel.Fix ||
    value === InstallationHealthLevel.Warn
  );
}

/*
 * ---------------------------------------------------------------------------
 * Recording a check
 * ---------------------------------------------------------------------------
 */

// A period still open, as the recorder reads it.
export interface InstallationHealthOpenPeriod {
  id: string;
  findingKey: string;
  // The worst level it has had.
  level: InstallationHealthLevel;
  checkCount: number;
  // Checks in a row that did not see it, and the first of them.
  clearCheckCount: number;
  clearedAt: Date | null;
  openedAt: Date;
  // What it said when last seen, for whoever is told it cleared.
  lastFinding?: InstallationHealthFinding | null | undefined;
}

// A finding no period was open for: a new period, opened by this check.
export interface InstallationHealthPeriodToOpen {
  findingKey: string;
  kind: string;
  finding: InstallationHealthFinding;
}

// An open period this check saw again.
export interface InstallationHealthPeriodSeen {
  id: string;
  findingKey: string;
  finding: InstallationHealthFinding;
  // Its worst level, with this check's.
  level: InstallationHealthLevel;
  // This check's level is worse than any before: its worst finding is this one.
  isWorse: boolean;
  checkCount: number;
}

// An open period this check did not see.
export interface InstallationHealthPeriodNotSeen {
  id: string;
  findingKey: string;
  clearCheckCount: number;
  clearedAt: Date;
  // It closes with this check, at clearedAt.
  isClosed: boolean;
}

export interface InstallationHealthPeriodChanges {
  isComplete: boolean;
  toOpen: Array<InstallationHealthPeriodToOpen>;
  seen: Array<InstallationHealthPeriodSeen>;
  notSeen: Array<InstallationHealthPeriodNotSeen>;
}

/*
 * What one check changes in the record, given the periods open before it:
 *
 *   - a finding with no open period opens one;
 *   - an open period whose finding is there again is seen: its count of
 *     clear checks starts over;
 *   - an open period whose finding is not there is one clear check closer
 *     to closing, from the first check that did not see it, and closes at
 *     INSTALLATION_HEALTH_HISTORY_CLEAR_CHECKS_TO_CLOSE. A check that could
 *     not run everything marks when it was first missed, and counts nothing.
 *
 * A key the answer lists twice is one finding, the worse of them. A finding
 * that is only worth knowing - info (#12885), such as a newer release with
 * nothing to read before taking it - is as if it were not listed: it opens
 * no period, and closes the one its key had while it needed attention.
 */
export function planInstallationHealthPeriodChanges(data: {
  openPeriods: Array<InstallationHealthOpenPeriod>;
  answer: InstallationHealthAnswer;
  checkedAt: Date;
}): InstallationHealthPeriodChanges {
  const isComplete: boolean = isInstallationHealthCheckComplete(data.answer);
  const findingsByKey: Map<string, InstallationHealthFinding> = new Map<
    string,
    InstallationHealthFinding
  >();

  for (const finding of data.answer.findings) {
    if (!finding || typeof finding.id !== "string" || !finding.id) {
      continue;
    }

    // Info (#12885) needs nothing done: the record keeps what needed attention.
    if (!isInstallationHealthLevel(finding.level)) {
      continue;
    }

    const earlier: InstallationHealthFinding | undefined = findingsByKey.get(
      finding.id,
    );

    if (
      !earlier ||
      (earlier.level !== InstallationHealthLevel.Fix &&
        finding.level === InstallationHealthLevel.Fix)
    ) {
      findingsByKey.set(finding.id, finding);
    }
  }

  const openByKey: Map<string, InstallationHealthOpenPeriod> = new Map<
    string,
    InstallationHealthOpenPeriod
  >();

  for (const period of data.openPeriods) {
    if (!openByKey.has(period.findingKey)) {
      openByKey.set(period.findingKey, period);
    }
  }

  const changes: InstallationHealthPeriodChanges = {
    isComplete: isComplete,
    toOpen: [],
    seen: [],
    notSeen: [],
  };

  for (const [findingKey, finding] of findingsByKey) {
    const period: InstallationHealthOpenPeriod | undefined =
      openByKey.get(findingKey);

    if (!period) {
      changes.toOpen.push({
        findingKey: findingKey,
        kind: getInstallationHealthFindingKind(findingKey),
        finding: finding,
      });
      continue;
    }

    const level: InstallationHealthLevel = getWorseInstallationHealthLevel(
      period.level,
      finding.level,
    );

    changes.seen.push({
      id: period.id,
      findingKey: findingKey,
      finding: finding,
      level: level,
      isWorse: level !== period.level,
      checkCount: period.checkCount + 1,
    });
  }

  for (const [findingKey, period] of openByKey) {
    if (findingsByKey.has(findingKey)) {
      continue;
    }

    const clearCheckCount: number = isComplete
      ? period.clearCheckCount + 1
      : period.clearCheckCount;

    changes.notSeen.push({
      id: period.id,
      findingKey: findingKey,
      clearCheckCount: clearCheckCount,
      clearedAt: period.clearedAt || data.checkedAt,
      isClosed:
        clearCheckCount >= INSTALLATION_HEALTH_HISTORY_CLEAR_CHECKS_TO_CLOSE,
    });
  }

  return changes;
}

/*
 * What a check changed, for whoever acts on it (the alerts of #12788): the
 * periods it opened and closed, and every period open after it.
 */
export interface InstallationHealthTransition {
  findingKey: string;
  kind: string;
  level: InstallationHealthLevel;
  openedAt: Date;
  // When it closed; null while it is open.
  closedAt: Date | null;
  checkCount: number;
  finding: InstallationHealthFinding;
}

export interface InstallationHealthRecordedCheck {
  checkedAt: Date;
  isComplete: boolean;
  opened: Array<InstallationHealthTransition>;
  closed: Array<InstallationHealthTransition>;
  open: Array<InstallationHealthTransition>;
}

/*
 * ---------------------------------------------------------------------------
 * Reading the record: GET /admin/health/findings-history
 * ---------------------------------------------------------------------------
 */

// One check, as the record keeps it.
export interface InstallationHealthCheckSample {
  checkedAt: Date;
  fixCount: number;
  warnCount: number;
  isComplete: boolean;
}

// One period of a finding, as the API answers it (times are ISO).
export interface InstallationHealthHistoryPeriod {
  findingKey: string;
  kind: string;
  // The worst level it had, and its level when last seen.
  level: InstallationHealthLevel;
  lastLevel: InstallationHealthLevel;
  openedAt: string;
  lastSeenAt: string;
  // The first check that no longer saw it; null while it is seen.
  clearedAt: string | null;
  // When it closed (its clearedAt); null while it is open.
  closedAt: string | null;
  checkCount: number;
  // What the finding said when last seen, and at its worst.
  finding: InstallationHealthFinding;
  worstFinding: InstallationHealthFinding;
}

// One day of checks, in the reader's zone.
export interface InstallationHealthDayScore {
  // Its first moment, ISO.
  startsAt: string;
  checkCount: number;
  // Checks with nothing to fix.
  checksWithoutFix: number;
  // Checks with a warning, and nothing to fix.
  checksWithWarning: number;
  // checksWithoutFix of checkCount, as a percent; null with no checks.
  scorePercent: number | null;
}

// A stretch with no check: nothing is known of it.
export interface InstallationHealthHistoryGap {
  from: string;
  to: string;
}

export interface InstallationHealthHistoryAnswer {
  // The window: the start of its first day, and now.
  from: string;
  to: string;
  // The zone its days were counted in.
  timezone: string;
  // The oldest check kept and the newest; null before the first.
  firstCheckAt: string | null;
  lastCheckAt: string | null;
  // The newest check is recent: the Workers are recording.
  isRecording: boolean;
  periods: Array<InstallationHealthHistoryPeriod>;
  days: Array<InstallationHealthDayScore>;
  gaps: Array<InstallationHealthHistoryGap>;
  /*
   * What changed on the server in the window, and in the 2 hours before
   * it, newest first (InstanceChanges, #12800). None from a server older
   * than that.
   */
  changes: Array<InstanceChange>;
}

// The zone days are counted in: the reader's, when it is one; else UTC.
export function getInstallationHealthHistoryTimezone(value: unknown): string {
  if (typeof value === "string" && value && moment.tz.zone(value)) {
    return value;
  }

  return "UTC";
}

// The days asked for, from 1 to INSTALLATION_HEALTH_HISTORY_MAX_DAYS.
export function getInstallationHealthHistoryDays(value: unknown): number {
  const days: number =
    typeof value === "number" ? value : Number.parseInt(String(value), 10);

  if (!Number.isFinite(days) || days < 1) {
    return INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS;
  }

  return Math.min(Math.floor(days), INSTALLATION_HEALTH_HISTORY_MAX_DAYS);
}

/*
 * The window of `days` days ending now, in `timezone`: today and the days
 * before it, from the start of the first.
 */
export function getInstallationHealthHistoryWindow(data: {
  now: Date;
  days: number;
  timezone: string;
}): { from: Date; to: Date } {
  const from: Date = moment
    .tz(data.now, data.timezone)
    .startOf("day")
    .subtract(Math.max(1, data.days) - 1, "days")
    .toDate();

  return { from: from, to: data.now };
}

/*
 * Each day of the window, in `timezone`, with its checks: the daily score is
 * the share of a day's checks with nothing to fix. A day with no check has
 * no score, never 100%.
 */
export function getInstallationHealthDayScores(data: {
  samples: Array<InstallationHealthCheckSample>;
  from: Date;
  to: Date;
  timezone: string;
}): Array<InstallationHealthDayScore> {
  const days: Array<InstallationHealthDayScore> = [];
  const starts: Array<number> = [];
  let day: moment.Moment = moment.tz(data.from, data.timezone).startOf("day");

  while (day.toDate().getTime() <= data.to.getTime()) {
    starts.push(day.toDate().getTime());
    days.push({
      startsAt: day.toDate().toISOString(),
      checkCount: 0,
      checksWithoutFix: 0,
      checksWithWarning: 0,
      scorePercent: null,
    });
    day = day.clone().add(1, "day");
  }

  for (const sample of data.samples) {
    const time: number = sample.checkedAt.getTime();

    if (time < data.from.getTime() || time > data.to.getTime()) {
      continue;
    }

    let index: number = starts.length - 1;

    while (index > 0 && (starts[index] as number) > time) {
      index--;
    }

    const score: InstallationHealthDayScore | undefined = days[index];

    if (!score) {
      continue;
    }

    score.checkCount++;

    if (sample.fixCount === 0) {
      score.checksWithoutFix++;

      if (sample.warnCount > 0) {
        score.checksWithWarning++;
      }
    }
  }

  for (const score of days) {
    score.scorePercent =
      score.checkCount > 0
        ? Math.floor((score.checksWithoutFix / score.checkCount) * 1000) / 10
        : null;
  }

  return days;
}

/*
 * The stretches of [from, to] with no check for longer than
 * INSTALLATION_HEALTH_HISTORY_GAP_IN_MINUTES: between two checks, from the
 * window's start to its first check while the record is older than the
 * window, and from the last check to now. Before the record began is not a
 * gap: it is said as when it began (firstCheckAt).
 */
export function getInstallationHealthCheckGaps(data: {
  samples: Array<InstallationHealthCheckSample>;
  from: Date;
  to: Date;
  firstCheckAt: Date | null;
}): Array<InstallationHealthHistoryGap> {
  const gapMs: number = INSTALLATION_HEALTH_HISTORY_GAP_IN_MINUTES * 60 * 1000;
  const gaps: Array<InstallationHealthHistoryGap> = [];

  if (!data.firstCheckAt) {
    return gaps;
  }

  const times: Array<number> = data.samples
    .map((sample: InstallationHealthCheckSample): number => {
      return sample.checkedAt.getTime();
    })
    .filter((time: number): boolean => {
      return time >= data.from.getTime() && time <= data.to.getTime();
    })
    .sort((left: number, right: number): number => {
      return left - right;
    });

  let previous: number = Math.max(
    data.from.getTime(),
    data.firstCheckAt.getTime(),
  );

  for (const time of [...times, data.to.getTime()]) {
    if (time - previous > gapMs) {
      gaps.push({
        from: new Date(previous).toISOString(),
        to: new Date(time).toISOString(),
      });
    }

    previous = Math.max(previous, time);
  }

  return gaps;
}

// Whether the newest check is recent enough that the Workers are recording.
export function isInstallationHealthHistoryRecording(data: {
  lastCheckAt: Date | null;
  now: Date;
}): boolean {
  return Boolean(
    data.lastCheckAt &&
      data.now.getTime() - data.lastCheckAt.getTime() <=
        INSTALLATION_HEALTH_HISTORY_GAP_IN_MINUTES * 60 * 1000,
  );
}

/*
 * ---------------------------------------------------------------------------
 * What the card and the History page say from the record
 * ---------------------------------------------------------------------------
 */

const toTime: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = Date.parse(value);
  return Number.isFinite(time) ? time : null;
};

// When a period ended, as far as is known: closed, cleared, or not yet (null).
export function getInstallationHealthPeriodEnd(
  period: InstallationHealthHistoryPeriod,
): string | null {
  return period.closedAt || period.clearedAt || null;
}

// How long a period lasted, or has lasted until `now`, in seconds.
export function getInstallationHealthPeriodSeconds(data: {
  period: InstallationHealthHistoryPeriod;
  now: Date;
}): number {
  const openedAt: number | null = toTime(data.period.openedAt);
  const endedAt: number =
    toTime(getInstallationHealthPeriodEnd(data.period)) ?? data.now.getTime();

  if (openedAt === null) {
    return 0;
  }

  return Math.max(0, Math.floor((endedAt - openedAt) / 1000));
}

// The period a finding listed now is in: its open one, if the record has it.
export function getInstallationHealthOpenPeriod(data: {
  history: InstallationHealthHistoryAnswer;
  findingKey: string;
}): InstallationHealthHistoryPeriod | null {
  let open: InstallationHealthHistoryPeriod | null = null;

  for (const period of data.history.periods) {
    if (period.findingKey !== data.findingKey || period.closedAt) {
      continue;
    }

    if (
      !open ||
      (toTime(period.openedAt) ?? 0) < (toTime(open.openedAt) ?? 0)
    ) {
      open = period;
    }
  }

  return open;
}

/*
 * How many other times a finding was there in the last `days` days: its
 * periods that ended in them, the one open now left out.
 */
export function countInstallationHealthEarlierPeriods(data: {
  history: InstallationHealthHistoryAnswer;
  findingKey: string;
  now: Date;
  days?: number | undefined;
}): number {
  const since: number =
    data.now.getTime() -
    (data.days ?? INSTALLATION_HEALTH_ALSO_SEEN_DAYS) * 24 * 60 * 60 * 1000;

  return data.history.periods.filter(
    (period: InstallationHealthHistoryPeriod): boolean => {
      const endedAt: number | null = toTime(period.closedAt);

      return (
        period.findingKey === data.findingKey &&
        endedAt !== null &&
        endedAt >= since
      );
    },
  ).length;
}

/*
 * The findings that were there in the last `hours` hours and are not now
 * (`listedKeys`): newest end first. A period that has cleared but not yet
 * closed - not seen by one check - counts, ending where it was first missed.
 */
export function getInstallationHealthClearedRecently(data: {
  history: InstallationHealthHistoryAnswer;
  listedKeys: ReadonlyArray<string>;
  now: Date;
  hours?: number | undefined;
}): Array<InstallationHealthHistoryPeriod> {
  const since: number =
    data.now.getTime() -
    (data.hours ?? INSTALLATION_HEALTH_CLEARED_RECENTLY_HOURS) * 60 * 60 * 1000;
  const listed: Set<string> = new Set<string>(data.listedKeys);

  return data.history.periods
    .filter((period: InstallationHealthHistoryPeriod): boolean => {
      const endedAt: number | null = toTime(
        getInstallationHealthPeriodEnd(period),
      );

      return (
        endedAt !== null && endedAt >= since && !listed.has(period.findingKey)
      );
    })
    .sort(
      (
        left: InstallationHealthHistoryPeriod,
        right: InstallationHealthHistoryPeriod,
      ): number => {
        return (
          (toTime(getInstallationHealthPeriodEnd(right)) ?? 0) -
          (toTime(getInstallationHealthPeriodEnd(left)) ?? 0)
        );
      },
    );
}

/*
 * ---------------------------------------------------------------------------
 * Reading the API's answer, in the Admin Dashboard
 * ---------------------------------------------------------------------------
 */

const isRecord: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return typeof value === "object" && value !== null && !Array.isArray(value);
};

const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && Number.isFinite(Date.parse(value))
    ? value
    : null;
};

const readCount: (value: unknown) => number = (value: unknown): number => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : 0;
};

const readFinding: (value: unknown) => InstallationHealthFinding | null = (
  value: unknown,
): InstallationHealthFinding | null => {
  if (
    !isRecord(value) ||
    typeof value["id"] !== "string" ||
    !isInstallationHealthLevel(value["level"]) ||
    typeof value["title"] !== "string" ||
    typeof value["words"] !== "string"
  ) {
    return null;
  }

  return {
    ...(value as unknown as InstallationHealthFinding),
    values: isRecord(value["values"])
      ? (value["values"] as Record<string, string>)
      : {},
    fix: typeof value["fix"] === "string" ? value["fix"] : null,
    adminPath:
      typeof value["adminPath"] === "string" ? value["adminPath"] : null,
    guidePath:
      typeof value["guidePath"] === "string" ? value["guidePath"] : null,
  };
};

const readPeriod: (value: unknown) => InstallationHealthHistoryPeriod | null = (
  value: unknown,
): InstallationHealthHistoryPeriod | null => {
  if (!isRecord(value) || typeof value["findingKey"] !== "string") {
    return null;
  }

  const finding: InstallationHealthFinding | null = readFinding(
    value["finding"],
  );
  const openedAt: string | null = readTime(value["openedAt"]);
  const lastSeenAt: string | null = readTime(value["lastSeenAt"]);

  if (
    !finding ||
    !openedAt ||
    !lastSeenAt ||
    !isInstallationHealthLevel(value["level"])
  ) {
    return null;
  }

  return {
    findingKey: value["findingKey"],
    kind:
      typeof value["kind"] === "string" && value["kind"]
        ? value["kind"]
        : getInstallationHealthFindingKind(value["findingKey"]),
    level: value["level"],
    lastLevel: isInstallationHealthLevel(value["lastLevel"])
      ? value["lastLevel"]
      : value["level"],
    openedAt: openedAt,
    lastSeenAt: lastSeenAt,
    clearedAt: readTime(value["clearedAt"]),
    closedAt: readTime(value["closedAt"]),
    checkCount: readCount(value["checkCount"]),
    finding: finding,
    worstFinding: readFinding(value["worstFinding"]) || finding,
  };
};

const readDay: (value: unknown) => InstallationHealthDayScore | null = (
  value: unknown,
): InstallationHealthDayScore | null => {
  if (!isRecord(value)) {
    return null;
  }

  const startsAt: string | null = readTime(value["startsAt"]);

  if (!startsAt) {
    return null;
  }

  return {
    startsAt: startsAt,
    checkCount: readCount(value["checkCount"]),
    checksWithoutFix: readCount(value["checksWithoutFix"]),
    checksWithWarning: readCount(value["checksWithWarning"]),
    scorePercent:
      typeof value["scorePercent"] === "number" &&
      Number.isFinite(value["scorePercent"])
        ? value["scorePercent"]
        : null,
  };
};

const readGap: (value: unknown) => InstallationHealthHistoryGap | null = (
  value: unknown,
): InstallationHealthHistoryGap | null => {
  if (!isRecord(value)) {
    return null;
  }

  const from: string | null = readTime(value["from"]);
  const to: string | null = readTime(value["to"]);

  return from && to ? { from: from, to: to } : null;
};

function readList<T>(
  value: unknown,
  read: (item: unknown) => T | null,
): Array<T> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value.map(read).filter((item: T | null): item is T => {
    return item !== null;
  });
}

// The API's answer, or null when it is not one (a proxy's page, say).
export function parseInstallationHealthHistoryAnswer(
  value: unknown,
): InstallationHealthHistoryAnswer | null {
  if (!isRecord(value)) {
    return null;
  }

  const from: string | null = readTime(value["from"]);
  const to: string | null = readTime(value["to"]);

  if (!from || !to || !Array.isArray(value["periods"])) {
    return null;
  }

  return {
    from: from,
    to: to,
    timezone: getInstallationHealthHistoryTimezone(value["timezone"]),
    firstCheckAt: readTime(value["firstCheckAt"]),
    lastCheckAt: readTime(value["lastCheckAt"]),
    isRecording: value["isRecording"] === true,
    periods: readList(value["periods"], readPeriod),
    days: readList(value["days"], readDay),
    gaps: readList(value["gaps"], readGap),
    changes: parseInstanceChanges(value["changes"]),
  };
}
