/*
 * WHAT CHANGED ON THIS SERVER, BESIDE WHAT NEEDED ATTENTION (#12800).
 *
 * When something starts needing attention, the first question is what
 * changed. The record of findings (InstallationHealthHistory) says when it
 * began; this says what happened around it. Kept in PostgreSQL for 90 days
 * (InstanceChangeEvent), on every edition, whether or not audit logs are:
 *
 *   - a process started: its role (APP_ROLE), its host and the version it
 *     runs, so after an upgrade the History shows when the new version
 *     started on each process;
 *   - the version changed: written by the first process of another version
 *     to start, with the version before it;
 *   - a master admin saved server settings: the names of the fields whose
 *     values changed, and who saved them - never the values;
 *   - schema migrations ran: which.
 *
 * A finding that began within 2 hours after a version change, a settings
 * change or a migration run is shown with it ("Changed shortly before").
 * Process starts are only drawn on the timeline: a fleet starts many, and
 * each upgrade is already a version change.
 *
 * Pure, with no Node or browser APIs: the recorder, the API and the Admin
 * Dashboard all read it.
 */

export enum InstanceChangeKind {
  ProcessStarted = "process-started",
  VersionChanged = "version-changed",
  SettingsChanged = "settings-changed",
  MigrationsRan = "migrations-ran",
}

// How long changes are kept, in days: as long as the record of findings.
export const INSTANCE_CHANGE_RETENTION_IN_DAYS: number = 90;

// How long before a finding began a change is shown with it, in hours.
export const INSTANCE_CHANGE_SHORTLY_BEFORE_HOURS: number = 2;

/*
 * The most changes of each kind one read answers: the newest. A process
 * that restarts all day long then never hides the version changes and the
 * settings saved behind its starts.
 */
export const INSTANCE_CHANGE_MAX_PER_READ: number = 500;

// The most names - of settings, of migrations - one change keeps.
export const INSTANCE_CHANGE_MAX_NAMES: number = 100;

// The kinds a finding that began shortly after one is shown with.
export const INSTANCE_CHANGE_KINDS_SHOWN_WITH_FINDINGS: ReadonlyArray<InstanceChangeKind> =
  [
    InstanceChangeKind.VersionChanged,
    InstanceChangeKind.SettingsChanged,
    InstanceChangeKind.MigrationsRan,
  ];

/*
 * A version a build named: not empty, and not "unknown", which a process
 * started without APP_VERSION runs (EnvironmentConfig's AppVersion).
 */
export function isKnownAppVersion(
  version: string | null | undefined,
): version is string {
  const trimmed: string = (version || "").trim();
  return trimmed.length > 0 && trimmed.toLowerCase() !== "unknown";
}

// A setting saved: its field's name, and its title for the reader.
export interface InstanceChangeField {
  name: string;
  title: string;
}

// One change, as the API answers it (times are ISO).
export interface InstanceChange {
  id: string;
  kind: InstanceChangeKind;
  at: string;
  // The version that ran then; for a version change, the new one.
  appVersion: string | null;
  // A process start's role and host.
  role: string | null;
  hostname: string | null;
  // A version change's version before.
  fromVersion: string | null;
  // A settings change's fields, never their values.
  fields: Array<InstanceChangeField>;
  /*
   * Who saved them: the person, by id, and by name or email while the
   * server still has them; and the credential, when not their own sign-in
   * (the master API key).
   */
  actorUserId: string | null;
  actorName: string | null;
  credential: string | null;
  // A migration run's migrations, and how many ran.
  migrations: Array<string>;
  migrationCount: number;
  // The change in a sentence, in English, as it was kept.
  summary: string;
}

const toTime: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = Date.parse(value);
  return Number.isFinite(time) ? time : null;
};

// The names a change keeps: each once, in order, at most INSTANCE_CHANGE_MAX_NAMES.
export function getInstanceChangeNames(
  names: ReadonlyArray<unknown>,
): Array<string> {
  const kept: Array<string> = [];

  for (const name of names) {
    const trimmed: string = typeof name === "string" ? name.trim() : "";

    if (!trimmed || kept.includes(trimmed)) {
      continue;
    }

    kept.push(trimmed);

    if (kept.length >= INSTANCE_CHANGE_MAX_NAMES) {
      break;
    }
  }

  return kept;
}

/*
 * The change in a sentence, in English, kept with it for the support
 * bundle: the Admin Dashboard words each kind itself, in the reader's
 * language. Never a setting's value: only the names of the fields.
 */
export function getInstanceChangeSummary(data: {
  kind: InstanceChangeKind;
  appVersion?: string | null | undefined;
  role?: string | null | undefined;
  hostname?: string | null | undefined;
  fromVersion?: string | null | undefined;
  fieldNames?: ReadonlyArray<string> | undefined;
  migrations?: ReadonlyArray<string> | undefined;
  migrationCount?: number | undefined;
}): string {
  switch (data.kind) {
    case InstanceChangeKind.ProcessStarted:
      return `A ${data.role || "OneUptime"} process started on ${
        data.hostname || "a host with no name"
      }, running ${data.appVersion || "a version with no name"}.`;
    case InstanceChangeKind.VersionChanged:
      return `The version changed from ${data.fromVersion || "an earlier one"} to ${
        data.appVersion || "a version with no name"
      }.`;
    case InstanceChangeKind.SettingsChanged:
      return `Server settings saved: ${(data.fieldNames || []).join(", ")}.`;
    case InstanceChangeKind.MigrationsRan: {
      const migrations: ReadonlyArray<string> = data.migrations || [];
      const count: number = Math.max(
        data.migrationCount || 0,
        migrations.length,
      );

      return `${count} schema migration${count === 1 ? "" : "s"} ran${
        migrations.length > 0
          ? `: ${migrations.slice(0, 5).join(", ")}${count > 5 ? ", and more" : ""}`
          : ""
      }.`;
    }
  }
}

/*
 * The changes shown with a finding that began at `at`: the version
 * changes, settings changes and migration runs of the 2 hours before it,
 * newest first. Process starts are not: a fleet starts many.
 */
export function getInstanceChangesShortlyBefore(data: {
  changes: ReadonlyArray<InstanceChange>;
  at: string;
  hours?: number | undefined;
}): Array<InstanceChange> {
  const at: number | null = toTime(data.at);

  if (at === null) {
    return [];
  }

  const since: number =
    at - (data.hours ?? INSTANCE_CHANGE_SHORTLY_BEFORE_HOURS) * 60 * 60 * 1000;

  return data.changes
    .filter((change: InstanceChange): boolean => {
      const time: number | null = toTime(change.at);

      return (
        time !== null &&
        time >= since &&
        time <= at &&
        INSTANCE_CHANGE_KINDS_SHOWN_WITH_FINDINGS.includes(change.kind)
      );
    })
    .sort((left: InstanceChange, right: InstanceChange): number => {
      return (toTime(right.at) ?? 0) - (toTime(left.at) ?? 0);
    });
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

const readText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value ? value : null;
};

const isInstanceChangeKind: (value: unknown) => value is InstanceChangeKind = (
  value: unknown,
): value is InstanceChangeKind => {
  return Object.values(InstanceChangeKind).includes(
    value as InstanceChangeKind,
  );
};

const readField: (value: unknown) => InstanceChangeField | null = (
  value: unknown,
): InstanceChangeField | null => {
  if (!isRecord(value) || typeof value["name"] !== "string") {
    return null;
  }

  return {
    name: value["name"],
    title:
      typeof value["title"] === "string" && value["title"]
        ? value["title"]
        : value["name"],
  };
};

/*
 * One change of the API's answer, or null when it is not one - a kind this
 * page does not know, from a newer server, is left out.
 */
export function parseInstanceChange(value: unknown): InstanceChange | null {
  if (
    !isRecord(value) ||
    typeof value["id"] !== "string" ||
    !isInstanceChangeKind(value["kind"]) ||
    typeof value["at"] !== "string" ||
    toTime(value["at"]) === null
  ) {
    return null;
  }

  const fields: Array<InstanceChangeField> = Array.isArray(value["fields"])
    ? value["fields"]
        .map(readField)
        .filter(
          (field: InstanceChangeField | null): field is InstanceChangeField => {
            return field !== null;
          },
        )
    : [];
  const migrations: Array<string> = Array.isArray(value["migrations"])
    ? getInstanceChangeNames(value["migrations"])
    : [];
  const migrationCount: number =
    typeof value["migrationCount"] === "number" &&
    Number.isFinite(value["migrationCount"])
      ? Math.max(Math.floor(value["migrationCount"]), migrations.length)
      : migrations.length;

  return {
    id: value["id"],
    kind: value["kind"],
    at: value["at"],
    appVersion: readText(value["appVersion"]),
    role: readText(value["role"]),
    hostname: readText(value["hostname"]),
    fromVersion: readText(value["fromVersion"]),
    fields: fields,
    actorUserId: readText(value["actorUserId"]),
    actorName: readText(value["actorName"]),
    credential: readText(value["credential"]),
    migrations: migrations,
    migrationCount: migrationCount,
    summary: typeof value["summary"] === "string" ? value["summary"] : "",
  };
}

// The changes of the API's answer: none from a server older than #12800.
export function parseInstanceChanges(value: unknown): Array<InstanceChange> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value
    .map(parseInstanceChange)
    .filter((change: InstanceChange | null): change is InstanceChange => {
      return change !== null;
    });
}
