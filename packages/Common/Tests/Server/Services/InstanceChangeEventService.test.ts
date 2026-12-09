import { recordSchemaMigrationsRan } from "../../../Server/Infrastructure/Postgres/SchemaMigrationsRanChange";
import InstanceChangeEventService, {
  InstanceChangeEventRead,
} from "../../../Server/Services/InstanceChangeEventService";
import {
  InstanceChangeQueryable,
  writeInstanceChangeEvent,
} from "../../../Server/Utils/InstanceHealth/InstanceChangeEventWrites";
import logger from "../../../Server/Utils/Logger";
import InstanceChangeEvent from "../../../Models/DatabaseModels/InstanceChangeEvent";
import ColumnLength from "../../../Types/Database/ColumnLength";
import {
  INSTANCE_CHANGE_MAX_PER_READ,
  INSTANCE_CHANGE_RETENTION_IN_DAYS,
  InstanceChangeKind,
} from "../../../Types/InstallationHealth/InstanceChanges";
import { JSONObject } from "../../../Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { Repository } from "typeorm";

/*
 * WHAT CHANGED ON THE SERVER, IN POSTGRESQL (#12800).
 *
 * Each change is one row, written once: a change more than one process may
 * write is written by the first, and the others' are left out on its key.
 * Read for a window - each kind's newest, so a process that restarts all
 * day long never hides an upgrade - and pruned with the record of findings.
 * The SQL runs on Postgres in the drift check's database; here it is
 * recorded against a fake connection.
 */

interface QueryCall {
  sql: string;
  parameters: Array<unknown>;
}

let calls: Array<QueryCall>;
let answer: unknown;
let query: Mock<(sql: string, parameters?: Array<unknown>) => Promise<unknown>>;

beforeEach(() => {
  calls = [];
  answer = [];
  query = jest.fn(
    async (sql: string, parameters?: Array<unknown>): Promise<unknown> => {
      calls.push({ sql: sql, parameters: parameters || [] });
      return answer;
    },
  );
  jest.spyOn(InstanceChangeEventService, "getRepository").mockReturnValue({
    manager: { query: query },
  } as unknown as Repository<InstanceChangeEvent>);
  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("writing a change", () => {
  const queryable: InstanceChangeQueryable = {
    query: (sql: string, parameters?: Array<unknown>): Promise<unknown> => {
      return query(sql, parameters);
    },
  };

  test("one row, its id time-ordered, its metadata as JSON, at version 1", async () => {
    answer = [{ _id: "x" }];
    const occurredAt: Date = new Date("2026-12-04T14:02:00.000Z");

    const isWritten: boolean = await writeInstanceChangeEvent(queryable, {
      kind: InstanceChangeKind.VersionChanged,
      occurredAt: occurredAt,
      appVersion: "18.2.0",
      actorUserId: null,
      summary: "The version changed from 18.1.0 to 18.2.0.",
      metadata: { fromVersion: "18.1.0" },
      dedupeKey: "version-changed:e1:18.2.0",
    });

    expect(isWritten).toBe(true);
    expect(calls).toHaveLength(1);
    expect(calls[0]!.sql).toContain(`INSERT INTO "InstanceChangeEvent"`);
    expect(calls[0]!.sql).toContain(
      `ON CONFLICT ("dedupeKey") WHERE "dedupeKey" IS NOT NULL`,
    );
    expect(calls[0]!.sql).toContain("DO NOTHING");
    // BaseModel's version column has no default: a row starts at 1.
    expect(calls[0]!.sql).toMatch(/"version"\)\s+VALUES \([^)]*\$8, 1\)/);
    expect(calls[0]!.parameters.slice(1)).toEqual([
      InstanceChangeKind.VersionChanged,
      occurredAt,
      "18.2.0",
      null,
      "The version changed from 18.1.0 to 18.2.0.",
      JSON.stringify({ fromVersion: "18.1.0" }),
      "version-changed:e1:18.2.0",
    ]);
    expect(String(calls[0]!.parameters[0])).toMatch(
      /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}$/,
    );
  });

  test("one another process wrote first, on its key, is not written again", async () => {
    answer = [];

    expect(
      await writeInstanceChangeEvent(queryable, {
        kind: InstanceChangeKind.VersionChanged,
        occurredAt: new Date(),
        appVersion: "18.2.0",
        actorUserId: null,
        summary: "The version changed from 18.1.0 to 18.2.0.",
        metadata: null,
        dedupeKey: "version-changed:e1:18.2.0",
      }),
    ).toBe(false);
  });

  test("each text as long as its column takes", async () => {
    answer = [{ _id: "x" }];

    await writeInstanceChangeEvent(queryable, {
      kind: InstanceChangeKind.MigrationsRan,
      occurredAt: new Date(),
      appVersion: "v".repeat(ColumnLength.ShortText + 50),
      actorUserId: null,
      summary: "s".repeat(ColumnLength.LongText + 50),
      metadata: null,
      dedupeKey: null,
    });

    expect((calls[0]!.parameters[3] as string).length).toBe(
      ColumnLength.ShortText,
    );
    expect((calls[0]!.parameters[5] as string).length).toBe(
      ColumnLength.LongText,
    );
    expect(calls[0]!.parameters[7]).toBeNull();
  });
});

describe("the schema migrations that ran", () => {
  const queryable: InstanceChangeQueryable = {
    query: (sql: string, parameters?: Array<unknown>): Promise<unknown> => {
      return query(sql, parameters);
    },
  };

  test("are one change, with their names and how many", async () => {
    answer = [{ _id: "x" }];

    await recordSchemaMigrationsRan({
      queryable: queryable,
      migrations: ["AddA1809210010000", "AddB1809210020000"],
      now: new Date("2026-12-04T14:01:00.000Z"),
    });

    expect(calls).toHaveLength(1);
    expect(calls[0]!.parameters[1]).toBe(InstanceChangeKind.MigrationsRan);
    expect(calls[0]!.parameters[5]).toBe(
      "2 schema migrations ran: AddA1809210010000, AddB1809210020000.",
    );
    expect(JSON.parse(calls[0]!.parameters[6] as string)).toEqual({
      migrations: ["AddA1809210010000", "AddB1809210020000"],
      migrationCount: 2,
    });
  });

  test("none ran: nothing is written", async () => {
    await recordSchemaMigrationsRan({ queryable: queryable, migrations: [] });

    expect(calls).toEqual([]);
  });

  test("a record that cannot be written never fails the boot", async () => {
    query.mockRejectedValue(new Error("connection refused"));

    await expect(
      recordSchemaMigrationsRan({
        queryable: queryable,
        migrations: ["AddA1809210010000"],
      }),
    ).resolves.toBeUndefined();
  });
});

describe("reading the changes", () => {
  test("of a window, newest first, at most the newest of each kind", async () => {
    answer = [
      {
        _id: "b",
        kind: "settings-changed",
        occurredAt: new Date("2026-12-04T13:55:00.000Z"),
        appVersion: "18.2.0",
        actorUserId: "user-1",
        summary: "Server settings saved: smtpHost.",
        metadata: { fields: [{ name: "smtpHost", title: "SMTP Host" }] },
      },
      {
        _id: "a",
        kind: "version-changed",
        occurredAt: "2026-12-04T13:50:00.000Z",
        appVersion: "18.2.0",
        actorUserId: null,
        summary: null,
        metadata: '{"fromVersion":"18.1.0"}',
      },
      {
        _id: "z",
        kind: "process-started",
        occurredAt: "not a time",
        appVersion: null,
        actorUserId: null,
        summary: "",
        metadata: null,
      },
    ];
    const from: Date = new Date("2026-12-04T00:00:00.000Z");
    const to: Date = new Date("2026-12-04T15:00:00.000Z");

    const events: Array<InstanceChangeEventRead> =
      await InstanceChangeEventService.readEvents({ from: from, to: to });

    expect(calls[0]!.parameters).toEqual([
      from,
      to,
      INSTANCE_CHANGE_MAX_PER_READ,
    ]);
    expect(calls[0]!.sql).toContain(`PARTITION BY "kind"`);
    expect(calls[0]!.sql).toContain(`ORDER BY "occurredAt" DESC`);
    expect(events).toEqual([
      {
        id: "b",
        kind: "settings-changed",
        occurredAt: new Date("2026-12-04T13:55:00.000Z"),
        appVersion: "18.2.0",
        actorUserId: "user-1",
        summary: "Server settings saved: smtpHost.",
        metadata: {
          fields: [{ name: "smtpHost", title: "SMTP Host" }],
        } as JSONObject,
      },
      {
        id: "a",
        kind: "version-changed",
        occurredAt: new Date("2026-12-04T13:50:00.000Z"),
        appVersion: "18.2.0",
        actorUserId: null,
        summary: "",
        metadata: { fromVersion: "18.1.0" },
      },
    ]);
  });

  test("the version recorded last, of the process starts and version changes that name one", async () => {
    answer = [{ _id: "e1", appVersion: "18.1.0" }];

    expect(await InstanceChangeEventService.readLastVersion()).toEqual({
      eventId: "e1",
      appVersion: "18.1.0",
    });
    expect(calls[0]!.parameters).toEqual([
      InstanceChangeKind.ProcessStarted,
      InstanceChangeKind.VersionChanged,
    ]);
    expect(calls[0]!.sql).toContain(`lower(btrim("appVersion")) <> 'unknown'`);

    answer = [];
    expect(await InstanceChangeEventService.readLastVersion()).toBeNull();
  });

  test("pruned after as many days as the record of findings is kept", async () => {
    answer = [{ deletedCount: "12" }];

    expect(await InstanceChangeEventService.pruneOldEvents()).toBe(12);
    expect(calls[0]!.sql).toContain(`DELETE FROM "InstanceChangeEvent"`);
    expect(calls[0]!.parameters).toEqual([INSTANCE_CHANGE_RETENTION_IN_DAYS]);
  });
});
