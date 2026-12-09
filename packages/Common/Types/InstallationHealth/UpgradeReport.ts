import {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "./InstallationHealth";
import { InstallationHealthHistoryPeriod } from "./InstallationHealthHistory";
import {
  getInstanceChangeNames,
  InstanceChange,
  InstanceChangeKind,
  isKnownAppVersion,
} from "./InstanceChanges";
import { forHowLong } from "../ServerSending/ServerChannelAlerts";
import VersionUtil from "../../Utils/VersionUtil";

/*
 * WHAT AN UPGRADE CHANGED, IN ONEUPTIME HEALTH'S LOG (#12894).
 *
 * After an upgrade nothing said that it had happened, so "what changed?"
 * could not be answered a week later. Now, once the first process of
 * another release has started (InstanceChangeKind.VersionChanged) and run
 * for UPGRADE_REPORT_SETTLE_MINUTES, the Workers write an Upgrade entry in
 * the instance health log - OneUptime Health > Health log - and email it to
 * master admins (RecordUpgradeReports). It says:
 *
 *   - the release it came from and the one it went to;
 *   - how long it took: from the first thing it did to the database - the
 *     backup taken before its migrations (#12908), or the start of its
 *     migrations (MigrationRun, #12883), its first try within
 *     UPGRADE_REPORT_STARTED_WITHIN_HOURS - to the new release's first
 *     process starting. Not known when it did neither: a release with no
 *     migration to run, which only restarted;
 *   - the schema migrations it applied (InstanceChangeKind.MigrationsRan);
 *   - OneUptime Health's findings before it and after it, and which came
 *     and which went (InstanceHealthFindingPeriod, #12786): those the last
 *     check before it began saw, and those seen UPGRADE_REPORT_SETTLE_MINUTES
 *     after the new release started, when what a restart sets off has had
 *     time to clear.
 *
 * Every way of upgrading gets one - npm run upgrade, npm run update, a
 * plain docker compose pull && npm start, helm upgrade - as each starts
 * another release. A release going back (npm run rollback, a helm
 * rollback) gets one too, said as going back.
 *
 * Pure, with no Node or browser APIs: the Workers and the Admin Dashboard
 * read it.
 */

/*
 * How long the new release runs before its report is written: three of
 * OneUptime Health's checks, every 5 minutes.
 */
export const UPGRADE_REPORT_SETTLE_MINUTES: number = 15;

// A version change older than this gets no report: one from before the Workers wrote them.
export const UPGRADE_REPORT_LOOKBACK_DAYS: number = 7;

/*
 * How long before the new release started the backup taken before it, or
 * its migrations, may have begun to count as its start.
 */
export const UPGRADE_REPORT_STARTED_WITHIN_HOURS: number = 24;

// The most findings each list of a report keeps; the counts say the rest.
export const UPGRADE_REPORT_MAX_FINDINGS: number = 50;

export enum UpgradeReportDirection {
  // To a newer release.
  Up = "up",
  // Back to an older one.
  Down = "down",
}

// What the upgrade did first, that its time is counted from.
export enum UpgradeReportStartedBy {
  Backup = "backup",
  Migrations = "migrations",
}

// A finding of OneUptime Health, as a report names it.
export interface UpgradeReportFinding {
  // The finding's id, with what tells one of its kind from another.
  key: string;
  level: InstallationHealthLevel;
  // English, and the key the Admin Dashboard translates it by.
  title: string;
}

/*
 * The report, as the Upgrade entry keeps it in its metadata. Times are ISO.
 * Only added to: a field keeps its name and its meaning.
 */
export interface UpgradeReport {
  // The version change it reports: one report each.
  versionChangeId: string;
  fromVersion: string | null;
  toVersion: string;
  direction: UpgradeReportDirection;
  startedAt: string | null;
  startedBy: UpgradeReportStartedBy | null;
  // When the new release's first process started.
  finishedAt: string;
  durationMs: number | null;
  migrations: Array<string>;
  migrationCount: number;
  // When the findings after it were read.
  judgedAt: string;
  findingsBefore: Array<UpgradeReportFinding>;
  findingsAfter: Array<UpgradeReportFinding>;
  // Seen after it, and not before; seen before it, and not after.
  findingsAppeared: Array<UpgradeReportFinding>;
  findingsCleared: Array<UpgradeReportFinding>;
  findingsBeforeCount: number;
  findingsAfterCount: number;
  findingsAppearedCount: number;
  findingsClearedCount: number;
}

// Where an upgrade began: the backup taken before it, or a run of its migrations.
export interface UpgradeReportStart {
  // The release it was for.
  toVersion: string;
  at: string;
  startedBy: UpgradeReportStartedBy;
}

const HOUR_MS: number = 60 * 60 * 1000;
const MINUTE_MS: number = 60 * 1000;

const toTime: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = Date.parse(value);
  return Number.isFinite(time) ? time : null;
};

// Whether a version change has run long enough for its report.
export function isUpgradeReportDue(data: {
  change: InstanceChange;
  now: Date;
}): boolean {
  const at: number | null = toTime(data.change.at);

  if (
    at === null ||
    data.change.kind !== InstanceChangeKind.VersionChanged ||
    !isKnownAppVersion(data.change.appVersion)
  ) {
    return false;
  }

  const age: number = data.now.getTime() - at;

  return (
    age >= UPGRADE_REPORT_SETTLE_MINUTES * MINUTE_MS &&
    age <= UPGRADE_REPORT_LOOKBACK_DAYS * 24 * HOUR_MS
  );
}

/*
 * Whether a period's finding asks for something to be done, at its worst: a
 * fix or a warning, not info (#12885), as InstallationHealthUtil.needsAttention
 * judges a finding. A report names only those.
 */
const needsAttention: (level: InstallationHealthLevel) => boolean = (
  level: InstallationHealthLevel,
): boolean => {
  return level !== InstallationHealthLevel.Info;
};

/*
 * The findings a period of the record says were seen at `time`: by the last
 * check at or before it. Each finding once, by its key; worst first; only
 * those that need attention.
 */
export function getFindingsSeenAt(data: {
  periods: ReadonlyArray<InstallationHealthHistoryPeriod>;
  time: number;
}): Array<UpgradeReportFinding> {
  const seen: Map<string, UpgradeReportFinding> = new Map<
    string,
    UpgradeReportFinding
  >();

  for (const period of data.periods) {
    const openedAt: number | null = toTime(period.openedAt);
    const clearedAt: number | null = toTime(period.clearedAt);

    if (
      openedAt === null ||
      openedAt > data.time ||
      (clearedAt !== null && clearedAt <= data.time) ||
      !needsAttention(period.level) ||
      seen.has(period.findingKey)
    ) {
      continue;
    }

    const finding: InstallationHealthFinding | undefined =
      period.finding || period.worstFinding;

    seen.set(period.findingKey, {
      key: period.findingKey,
      level: period.level,
      title: finding?.title || period.kind || period.findingKey,
    });
  }

  return Array.from(seen.values()).sort(
    (a: UpgradeReportFinding, b: UpgradeReportFinding): number => {
      if (a.level !== b.level) {
        return a.level === InstallationHealthLevel.Fix ? -1 : 1;
      }

      return a.title.localeCompare(b.title) || a.key.localeCompare(b.key);
    },
  );
}

const without: (
  findings: Array<UpgradeReportFinding>,
  others: Array<UpgradeReportFinding>,
) => Array<UpgradeReportFinding> = (
  findings: Array<UpgradeReportFinding>,
  others: Array<UpgradeReportFinding>,
): Array<UpgradeReportFinding> => {
  const keys: Set<string> = new Set<string>(
    others.map((finding: UpgradeReportFinding): string => {
      return finding.key;
    }),
  );

  return findings.filter((finding: UpgradeReportFinding): boolean => {
    return !keys.has(finding.key);
  });
};

/*
 * The report of the version change `change`, from what the server keeps:
 * `changes`, every change read around it (for the migrations that ran and
 * the next version change), `starts`, the backups taken before upgrades
 * and the runs of migrations, and `periods`, OneUptime Health's record.
 */
export function getUpgradeReport(data: {
  change: InstanceChange;
  changes: ReadonlyArray<InstanceChange>;
  starts: ReadonlyArray<UpgradeReportStart>;
  periods: ReadonlyArray<InstallationHealthHistoryPeriod>;
  now: Date;
}): UpgradeReport {
  const toVersion: string = data.change.appVersion || "";
  const fromVersion: string | null = isKnownAppVersion(data.change.fromVersion)
    ? data.change.fromVersion
    : null;
  const finishedAt: number = toTime(data.change.at) ?? data.now.getTime();

  // The version change before this one, and the one after it.
  let previousAt: number | null = null;
  let nextAt: number | null = null;

  for (const change of data.changes) {
    const at: number | null = toTime(change.at);

    if (
      at === null ||
      change.kind !== InstanceChangeKind.VersionChanged ||
      change.id === data.change.id
    ) {
      continue;
    }

    if (at < finishedAt && (previousAt === null || at > previousAt)) {
      previousAt = at;
    }

    if (at > finishedAt && (nextAt === null || at < nextAt)) {
      nextAt = at;
    }
  }

  // Its first step: the earliest of its backup and its migrations, since the release before started.
  const earliestStart: number = Math.max(
    finishedAt - UPGRADE_REPORT_STARTED_WITHIN_HOURS * HOUR_MS,
    previousAt ?? Number.NEGATIVE_INFINITY,
  );
  let start: UpgradeReportStart | null = null;
  let startedAt: number | null = null;

  for (const candidate of data.starts) {
    const at: number | null = toTime(candidate.at);

    if (
      at === null ||
      candidate.toVersion !== toVersion ||
      at < earliestStart ||
      at > finishedAt
    ) {
      continue;
    }

    if (startedAt === null || at < startedAt) {
      start = candidate;
      startedAt = at;
    }
  }

  // The migrations it applied: by the release it went to, from its start until its report.
  const migrations: Array<string> = [];
  let migrationCount: number = 0;
  const judgedAt: number = Math.min(data.now.getTime(), nextAt ?? Infinity);

  for (const change of data.changes) {
    const at: number | null = toTime(change.at);

    if (
      at === null ||
      change.kind !== InstanceChangeKind.MigrationsRan ||
      change.appVersion !== toVersion ||
      at < (startedAt ?? earliestStart) ||
      at > judgedAt
    ) {
      continue;
    }

    migrations.push(...change.migrations);
    migrationCount += Math.max(
      change.migrationCount || 0,
      change.migrations.length,
    );
  }

  const before: Array<UpgradeReportFinding> = getFindingsSeenAt({
    periods: data.periods,
    time: startedAt ?? finishedAt,
  });
  const after: Array<UpgradeReportFinding> = getFindingsSeenAt({
    periods: data.periods,
    time: judgedAt,
  });
  const appeared: Array<UpgradeReportFinding> = without(after, before);
  const cleared: Array<UpgradeReportFinding> = without(before, after);
  const kept: (
    findings: Array<UpgradeReportFinding>,
  ) => Array<UpgradeReportFinding> = (
    findings: Array<UpgradeReportFinding>,
  ): Array<UpgradeReportFinding> => {
    return findings.slice(0, UPGRADE_REPORT_MAX_FINDINGS);
  };

  return {
    versionChangeId: data.change.id,
    fromVersion: fromVersion,
    toVersion: toVersion,
    direction:
      fromVersion && (VersionUtil.compare(toVersion, fromVersion) ?? 1) < 0
        ? UpgradeReportDirection.Down
        : UpgradeReportDirection.Up,
    startedAt: startedAt === null ? null : new Date(startedAt).toISOString(),
    startedBy: start ? start.startedBy : null,
    finishedAt: new Date(finishedAt).toISOString(),
    durationMs: startedAt === null ? null : finishedAt - startedAt,
    migrations: getInstanceChangeNames(migrations),
    migrationCount: migrationCount,
    judgedAt: new Date(judgedAt).toISOString(),
    findingsBefore: kept(before),
    findingsAfter: kept(after),
    findingsAppeared: kept(appeared),
    findingsCleared: kept(cleared),
    findingsBeforeCount: before.length,
    findingsAfterCount: after.length,
    findingsAppearedCount: appeared.length,
    findingsClearedCount: cleared.length,
  };
}

// Whether something to fix came with the upgrade: its entry is then Partial.
export function hasUpgradeReportNewFix(report: UpgradeReport): boolean {
  return report.findingsAppeared.some(
    (finding: UpgradeReportFinding): boolean => {
      return finding.level === InstallationHealthLevel.Fix;
    },
  );
}

const plural: (count: number, one: string, other: string) => string = (
  count: number,
  one: string,
  other: string,
): string => {
  return count === 1 ? one : other.replace("{{count}}", String(count));
};

// "Valkey memory, PostgreSQL storage and 2 more".
const titlesOf: (
  findings: Array<UpgradeReportFinding>,
  count: number,
) => string = (
  findings: Array<UpgradeReportFinding>,
  count: number,
): string => {
  const named: Array<string> = findings
    .slice(0, 3)
    .map((finding: UpgradeReportFinding): string => {
      return finding.title;
    });
  const more: number = count - named.length;

  if (more > 0) {
    return `${named.join(", ")} and ${more} more`;
  }

  if (named.length <= 1) {
    return named.join("");
  }

  return `${named.slice(0, -1).join(", ")} and ${named[named.length - 1]}`;
};

// The email's subject, and the first sentence of the entry.
export function getUpgradeReportSubject(report: UpgradeReport): string {
  if (!report.fromVersion) {
    return `OneUptime started running ${report.toVersion}`;
  }

  return report.direction === UpgradeReportDirection.Down
    ? `OneUptime went back from ${report.fromVersion} to ${report.toVersion}`
    : `OneUptime upgraded from ${report.fromVersion} to ${report.toVersion}`;
}

/*
 * The entry's message, in English, as the Health log keeps it and the email
 * says it: one sentence each for the versions, the time, the migrations
 * and the findings.
 */
export function getUpgradeReportMessage(report: UpgradeReport): string {
  const sentences: Array<string> = [`${getUpgradeReportSubject(report)}.`];

  if (report.durationMs !== null) {
    sentences.push(
      `It took ${forHowLong(report.durationMs)}, from ${
        report.startedBy === UpgradeReportStartedBy.Backup
          ? "the backup taken before it"
          : "the start of its migrations"
      } to ${report.toVersion} starting.`,
    );
  }

  sentences.push(
    report.migrationCount === 0
      ? "It applied no schema migration."
      : plural(
          report.migrationCount,
          "It applied 1 schema migration.",
          "It applied {{count}} schema migrations.",
        ),
  );

  if (report.findingsAppearedCount === 0 && report.findingsClearedCount === 0) {
    sentences.push(
      report.findingsAfterCount === 0
        ? "Nothing needed attention in OneUptime Health before it or after it."
        : "OneUptime Health found what it found before it: no finding came or went.",
    );
  } else {
    if (report.findingsAppearedCount > 0) {
      sentences.push(
        `New in OneUptime Health since the upgrade: ${titlesOf(
          report.findingsAppeared,
          report.findingsAppearedCount,
        )}.`,
      );
    }

    if (report.findingsClearedCount > 0) {
      sentences.push(
        `Cleared since the upgrade: ${titlesOf(
          report.findingsCleared,
          report.findingsClearedCount,
        )}.`,
      );
    }
  }

  return sentences.join(" ");
}

const isText: (value: unknown) => value is string = (
  value: unknown,
): value is string => {
  return typeof value === "string";
};

const readFindings: (value: unknown) => Array<UpgradeReportFinding> = (
  value: unknown,
): Array<UpgradeReportFinding> => {
  if (!Array.isArray(value)) {
    return [];
  }

  const findings: Array<UpgradeReportFinding> = [];

  for (const item of value) {
    const entry: Record<string, unknown> = (item || {}) as Record<
      string,
      unknown
    >;

    if (!isText(entry["key"]) || !isText(entry["title"])) {
      continue;
    }

    findings.push({
      key: entry["key"],
      title: entry["title"],
      level:
        entry["level"] === InstallationHealthLevel.Fix
          ? InstallationHealthLevel.Fix
          : InstallationHealthLevel.Warn,
    });
  }

  return findings;
};

const readCount: (value: unknown, fallback: number) => number = (
  value: unknown,
  fallback: number,
): number => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.floor(value)
    : fallback;
};

/*
 * A report as an Upgrade entry's metadata keeps it, read back: null when
 * it is not one. What a newer server added and this one does not know is
 * left out.
 */
export function readUpgradeReport(value: unknown): UpgradeReport | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const entry: Record<string, unknown> = value as Record<string, unknown>;

  if (
    !isText(entry["toVersion"]) ||
    !entry["toVersion"] ||
    !isText(entry["finishedAt"])
  ) {
    return null;
  }

  const appeared: Array<UpgradeReportFinding> = readFindings(
    entry["findingsAppeared"],
  );
  const cleared: Array<UpgradeReportFinding> = readFindings(
    entry["findingsCleared"],
  );
  const before: Array<UpgradeReportFinding> = readFindings(
    entry["findingsBefore"],
  );
  const after: Array<UpgradeReportFinding> = readFindings(
    entry["findingsAfter"],
  );
  const migrations: Array<string> = Array.isArray(entry["migrations"])
    ? (entry["migrations"] as Array<unknown>).filter(isText)
    : [];

  return {
    versionChangeId: isText(entry["versionChangeId"])
      ? entry["versionChangeId"]
      : "",
    fromVersion:
      isText(entry["fromVersion"]) && entry["fromVersion"]
        ? entry["fromVersion"]
        : null,
    toVersion: entry["toVersion"],
    direction:
      entry["direction"] === UpgradeReportDirection.Down
        ? UpgradeReportDirection.Down
        : UpgradeReportDirection.Up,
    startedAt: isText(entry["startedAt"]) ? entry["startedAt"] : null,
    startedBy:
      entry["startedBy"] === UpgradeReportStartedBy.Backup
        ? UpgradeReportStartedBy.Backup
        : entry["startedBy"] === UpgradeReportStartedBy.Migrations
          ? UpgradeReportStartedBy.Migrations
          : null,
    finishedAt: entry["finishedAt"],
    durationMs:
      typeof entry["durationMs"] === "number" &&
      Number.isFinite(entry["durationMs"]) &&
      entry["durationMs"] >= 0
        ? entry["durationMs"]
        : null,
    migrations: migrations,
    migrationCount: readCount(entry["migrationCount"], migrations.length),
    judgedAt: isText(entry["judgedAt"]) ? entry["judgedAt"] : "",
    findingsBefore: before,
    findingsAfter: after,
    findingsAppeared: appeared,
    findingsCleared: cleared,
    findingsBeforeCount: readCount(entry["findingsBeforeCount"], before.length),
    findingsAfterCount: readCount(entry["findingsAfterCount"], after.length),
    findingsAppearedCount: readCount(
      entry["findingsAppearedCount"],
      appeared.length,
    ),
    findingsClearedCount: readCount(
      entry["findingsClearedCount"],
      cleared.length,
    ),
  };
}
