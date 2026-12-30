import { InstallationHealthLevel } from "./InstallationHealth";

/*
 * WHAT AN UPGRADE CHANGED, IN ONEUPTIME HEALTH'S LOG (#12894).
 *
 * Once another release has started and run for a while, the server writes an
 * Upgrade entry in the instance health log and emails it to master admins
 * (rust/crates/ou-admin/src/upgrade_report.rs): the releases, how long it
 * took, the schema migrations it applied, and the findings that came and
 * went. The Health log shows the entry from its metadata, read here.
 */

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
