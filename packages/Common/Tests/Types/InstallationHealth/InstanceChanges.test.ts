import {
  getInstanceChangeNames,
  getInstanceChangesShortlyBefore,
  getInstanceChangeSummary,
  INSTANCE_CHANGE_MAX_NAMES,
  INSTANCE_CHANGE_RETENTION_IN_DAYS,
  InstanceChange,
  InstanceChangeKind,
  isKnownAppVersion,
  parseInstanceChange,
  parseInstanceChanges,
} from "../../../Types/InstallationHealth/InstanceChanges";
import { INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS } from "../../../Types/InstallationHealth/InstallationHealthHistory";
import { INSTANCE_CHANGE_EVENT_KINDS } from "../../../Models/DatabaseModels/InstanceChangeEvent";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT CHANGED ON THE SERVER, BESIDE WHAT NEEDED ATTENTION (#12800).
 *
 * The changes a finding that began shortly after them is shown with, their
 * sentences for the support bundle - never a setting's value - and the
 * API's answer read back in the Admin Dashboard.
 */

function change(
  data: Partial<InstanceChange> & { id: string; kind: InstanceChangeKind },
): InstanceChange {
  return {
    at: "2026-12-04T14:00:00.000Z",
    appVersion: "18.2.0",
    role: null,
    hostname: null,
    fromVersion: null,
    fields: [],
    actorUserId: null,
    actorName: null,
    credential: null,
    migrations: [],
    migrationCount: 0,
    summary: "",
    ...data,
  };
}

describe("what is kept, and for how long", () => {
  test("as long as the record of what needed attention", () => {
    expect(INSTANCE_CHANGE_RETENTION_IN_DAYS).toBe(
      INSTALLATION_HEALTH_HISTORY_RETENTION_IN_DAYS,
    );
  });

  test("the kinds the table takes are the kinds of change, and no other", () => {
    expect([...INSTANCE_CHANGE_EVENT_KINDS].sort()).toEqual(
      Object.values(InstanceChangeKind).sort(),
    );
  });

  test("a name once each, trimmed, in order, never blank", () => {
    expect(
      getInstanceChangeNames([
        " smtpHost",
        "smtpHost",
        "",
        3,
        null,
        "smtpPort",
      ]),
    ).toEqual(["smtpHost", "smtpPort"]);
  });

  test("at most the first names a change keeps", () => {
    const names: Array<string> = Array.from(
      { length: INSTANCE_CHANGE_MAX_NAMES + 20 },
      (_value: unknown, index: number): string => {
        return `Migration${index}`;
      },
    );

    expect(getInstanceChangeNames(names)).toEqual(
      names.slice(0, INSTANCE_CHANGE_MAX_NAMES),
    );
  });

  test("a version a build named, never an empty or an unknown one", () => {
    expect(isKnownAppVersion("18.2.0")).toBe(true);
    expect(isKnownAppVersion("unknown")).toBe(false);
    expect(isKnownAppVersion(" Unknown ")).toBe(false);
    expect(isKnownAppVersion("")).toBe(false);
    expect(isKnownAppVersion(null)).toBe(false);
    expect(isKnownAppVersion(undefined)).toBe(false);
  });
});

describe("each change in a sentence, for the support bundle", () => {
  test("a process start names its role, host and version", () => {
    expect(
      getInstanceChangeSummary({
        kind: InstanceChangeKind.ProcessStarted,
        role: "worker",
        hostname: "oneuptime-worker-7d9f",
        appVersion: "18.2.0",
      }),
    ).toBe(
      "A worker process started on oneuptime-worker-7d9f, running 18.2.0.",
    );
  });

  test("a version change names both versions", () => {
    expect(
      getInstanceChangeSummary({
        kind: InstanceChangeKind.VersionChanged,
        fromVersion: "18.1.0",
        appVersion: "18.2.0",
      }),
    ).toBe("The version changed from 18.1.0 to 18.2.0.");
  });

  test("settings saved are named by their fields, and nothing else", () => {
    expect(
      getInstanceChangeSummary({
        kind: InstanceChangeKind.SettingsChanged,
        fieldNames: ["smtpHost", "smtpPassword"],
      }),
    ).toBe("Server settings saved: smtpHost, smtpPassword.");
  });

  test("a migration run names its first migrations and counts the rest", () => {
    expect(
      getInstanceChangeSummary({
        kind: InstanceChangeKind.MigrationsRan,
        migrations: ["A1", "B2", "C3", "D4", "E5", "F6"],
        migrationCount: 40,
      }),
    ).toBe("40 schema migrations ran: A1, B2, C3, D4, E5, and more.");
    expect(
      getInstanceChangeSummary({
        kind: InstanceChangeKind.MigrationsRan,
        migrations: ["A1"],
        migrationCount: 1,
      }),
    ).toBe("1 schema migration ran: A1.");
  });
});

describe("the changes a finding that began shortly after them is shown with", () => {
  const changes: Array<InstanceChange> = [
    change({
      id: "restart",
      kind: InstanceChangeKind.ProcessStarted,
      at: "2026-12-04T13:59:00.000Z",
    }),
    change({
      id: "upgrade",
      kind: InstanceChangeKind.VersionChanged,
      at: "2026-12-04T14:02:00.000Z",
    }),
    change({
      id: "retention",
      kind: InstanceChangeKind.SettingsChanged,
      at: "2026-12-04T13:55:00.000Z",
    }),
    change({
      id: "migrations",
      kind: InstanceChangeKind.MigrationsRan,
      at: "2026-12-04T14:01:00.000Z",
    }),
    change({
      id: "yesterday",
      kind: InstanceChangeKind.SettingsChanged,
      at: "2026-12-03T14:00:00.000Z",
    }),
    change({
      id: "after",
      kind: InstanceChangeKind.SettingsChanged,
      at: "2026-12-04T14:30:00.000Z",
    }),
  ];

  test("the upgrade, the migrations and the settings of the 2 hours before, newest first", () => {
    // A queue backlog since 14:10.
    expect(
      getInstanceChangesShortlyBefore({
        changes: changes,
        at: "2026-12-04T14:10:00.000Z",
      }).map((shown: InstanceChange): string => {
        return shown.id;
      }),
    ).toEqual(["upgrade", "migrations", "retention"]);
  });

  test("a process start is not: a fleet starts many, and an upgrade is a version change", () => {
    expect(
      getInstanceChangesShortlyBefore({
        changes: changes,
        at: "2026-12-04T14:00:00.000Z",
      }).map((shown: InstanceChange): string => {
        return shown.id;
      }),
    ).toEqual(["retention"]);
  });

  test("2 hours to the minute, both ends kept", () => {
    expect(
      getInstanceChangesShortlyBefore({
        changes: changes,
        at: "2026-12-04T15:55:00.000Z",
      }).map((shown: InstanceChange): string => {
        return shown.id;
      }),
    ).toEqual(["after", "upgrade", "migrations", "retention"]);
    expect(
      getInstanceChangesShortlyBefore({
        changes: changes,
        at: "2026-12-04T15:55:00.001Z",
      }).map((shown: InstanceChange): string => {
        return shown.id;
      }),
    ).toEqual(["after", "upgrade", "migrations"]);
  });

  test("none for a time that is not one", () => {
    expect(
      getInstanceChangesShortlyBefore({ changes: changes, at: "not a time" }),
    ).toEqual([]);
  });
});

describe("the API's answer, read back in the Admin Dashboard", () => {
  test("is read change by change, leaving out what it cannot read", () => {
    const changes: Array<InstanceChange> = parseInstanceChanges([
      {
        id: "a",
        kind: "settings-changed",
        at: "2026-12-04T13:55:00.000Z",
        appVersion: "18.2.0",
        fields: [
          { name: "smtpHost", title: "SMTP Host" },
          { name: "smtpPort" },
          { title: "no name" },
        ],
        actorUserId: "user-1",
        actorName: "Ada Admin",
        credential: "Master API Key",
        summary: "Server settings saved: smtpHost, smtpPort.",
      },
      {
        id: "b",
        kind: "a-kind-from-a-newer-server",
        at: "2026-12-04T13:55:00Z",
      },
      { id: "c", kind: "version-changed", at: "not a time" },
      { kind: "version-changed", at: "2026-12-04T13:55:00Z" },
      "not a change",
    ]);

    expect(changes).toEqual([
      {
        id: "a",
        kind: InstanceChangeKind.SettingsChanged,
        at: "2026-12-04T13:55:00.000Z",
        appVersion: "18.2.0",
        role: null,
        hostname: null,
        fromVersion: null,
        fields: [
          { name: "smtpHost", title: "SMTP Host" },
          { name: "smtpPort", title: "smtpPort" },
        ],
        actorUserId: "user-1",
        actorName: "Ada Admin",
        credential: "Master API Key",
        migrations: [],
        migrationCount: 0,
        summary: "Server settings saved: smtpHost, smtpPort.",
      },
    ]);
  });

  test("a migration run counts at least the migrations it names", () => {
    expect(
      parseInstanceChange({
        id: "m",
        kind: "migrations-ran",
        at: "2026-12-04T14:01:00.000Z",
        migrations: ["A1", "B2", "A1"],
        migrationCount: 1,
      }),
    ).toMatchObject({ migrations: ["A1", "B2"], migrationCount: 2 });
  });

  test("a server older than #12800 says nothing of what changed", () => {
    expect(parseInstanceChanges(undefined)).toEqual([]);
    expect(parseInstanceChanges({ id: "a" })).toEqual([]);
  });
});
