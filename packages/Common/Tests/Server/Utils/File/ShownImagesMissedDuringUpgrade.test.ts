import PostgresAdminConnection, {
  PostgresAdminClient,
  PostgresAdminConnectionOptions,
  PostgresConnectionTarget,
  PostgresRow,
} from "../../../../Server/Infrastructure/Postgres/PostgresAdminConnection";
import {
  getShownImageSourceSql,
  SHOWN_IMAGE_SOURCES,
  SHOWN_IMAGE_TOKEN_PATTERN,
  ShownImageSource,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809187821479-BackfillShownImages";
import ShownImagesMissedDuringUpgrade, {
  APPLICATION_NAME,
  CLIENT_TIMEOUT_MARGIN_MS,
  FIRST_RUN_MARKER,
  getTableMarkerName,
  LOCK_TIMEOUT_MS,
  MIN_STATEMENT_TIME_MS,
  READ_MARKERS_SQL,
  RECORD_MISSED_JOB_NAME,
  RECORDED_MARKER,
  RecordMissedOutcome,
  RecordMissedStatementRunner,
  SAVED_SINCE,
  TABLE_STATEMENT_TIMEOUT_MS,
} from "../../../../Server/Utils/File/ShownImagesMissedDuringUpgrade";
import { RECORD_SHOWN_IMAGES_SQL } from "../../../../Server/Utils/File/ShownImages";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import {
  SETTLE_PERIOD_MS,
  SqlRunner,
} from "../../../../Server/Utils/PresentedKey/PresentedKeysAtRest";
import AllModelTypes from "../../../../Models/DatabaseModels/Index";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentInternalNote from "../../../../Models/DatabaseModels/IncidentInternalNote";
import Columns from "../../../../Types/Database/Columns";
import { getImageColumns } from "../../../../Types/File/MarkdownRecords";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * THE IMAGES SHOWN BY RECORDS A SERVER OF THE RELEASE BEFORE SAVED WHILE THE
 * UPGRADE ROLLED OUT, RECORDED A DAY LATER (#11554).
 *
 * The statements run against Postgres, through the image route, in
 * Tests/Server/API/ShownImagesMissedDuringUpgradePostgres.test.ts; here,
 * with the DataMigrations table and the statements fakes, what a run does
 * and when:
 *
 *   - the first run on a server of this release records when it ran, and
 *     reads nothing; a run within the day after reads nothing either;
 *   - a run after the day reads each table the backfill read once, records
 *     each table read, and once every one is, records that it is done:
 *     every run after reads the markers alone;
 *   - a table whose read fails is logged and read again at the next run,
 *     and the others go on; a run out of time stops between tables;
 *   - each table's statement is the backfill's, with the records saved
 *     before SAVED_SINCE left out, in a transaction of its own with its own
 *     timeouts, on a connection of its own.
 */

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const FIRST_RUN_AT: Date = new Date("2026-12-01T10:00:00.000Z");

// A DataMigrations table: the markers recorded, by name, every time each was.
interface MarkerTable {
  rows: Array<{ name: string; executedAt: Date }>;
  reads: Array<Array<unknown> | undefined>;
  runner: SqlRunner;
  failReads: Error | null;
}

const markerTable: (initial?: Record<string, Date>) => MarkerTable = (
  initial: Record<string, Date> = {},
): MarkerTable => {
  const table: MarkerTable = {
    rows: Object.entries(initial).map(([name, executedAt]: [string, Date]) => {
      return { name: name, executedAt: executedAt };
    }),
    reads: [],
    failReads: null,
    runner: {
      query: async (): Promise<unknown> => {
        return [];
      },
    },
  };

  table.runner = {
    query: async (sql: string, parameters?: Array<unknown>) => {
      expect(sql).toBe(READ_MARKERS_SQL);
      table.reads.push(parameters);

      if (table.failReads) {
        throw table.failReads;
      }

      const names: Array<string> = (parameters?.[0] as Array<string>) || [];
      const earliest: Map<string, Date> = new Map();

      for (const row of table.rows) {
        const known: Date | undefined = earliest.get(row.name);

        if (
          names.includes(row.name) &&
          (!known || row.executedAt.getTime() < known.getTime())
        ) {
          earliest.set(row.name, row.executedAt);
        }
      }

      return Array.from(earliest.entries()).map(
        ([name, executedAt]: [string, Date]) => {
          return { name: name, executedAt: executedAt };
        },
      );
    },
  };

  return table;
};

interface StatementCall {
  sql: string;
  params: Array<unknown>;
  statementTimeoutInMs: number;
  lockTimeoutInMs: number;
}

// The statements a run sends, answered with how many rows each table's wrote.
const statementsAnswering: (
  recordedByTable?: Record<string, number>,
  failingTables?: Record<string, Error>,
) => {
  calls: Array<StatementCall>;
  runStatement: RecordMissedStatementRunner;
} = (
  recordedByTable: Record<string, number> = {},
  failingTables: Record<string, Error> = {},
) => {
  const calls: Array<StatementCall> = [];

  return {
    calls: calls,
    runStatement: async (data: StatementCall): Promise<Array<PostgresRow>> => {
      calls.push(data);

      const table: string | undefined = SHOWN_IMAGE_SOURCES.find(
        (source: ShownImageSource): boolean => {
          return data.sql.includes(`FROM "${source.table}" WHERE`);
        },
      )?.table;

      if (table && failingTables[table]) {
        throw failingTables[table];
      }

      return [{ recorded: (table && recordedByTable[table]) || 0 }];
    },
  };
};

// Which table each statement read, in order.
const tablesRead: (calls: Array<StatementCall>) => Array<string> = (
  calls: Array<StatementCall>,
): Array<string> => {
  return calls.map((call: StatementCall): string => {
    return (
      SHOWN_IMAGE_SOURCES.find((source: ShownImageSource): boolean => {
        return call.sql.includes(`FROM "${source.table}" WHERE`);
      })?.table || "?"
    );
  });
};

const markerWriter: (table: MarkerTable) => {
  written: Array<string>;
  recordMarker: (name: string, at: Date) => Promise<void>;
} = (table: MarkerTable) => {
  const written: Array<string> = [];

  return {
    written: written,
    recordMarker: async (name: string, at: Date): Promise<void> => {
      written.push(name);
      table.rows.push({ name: name, executedAt: at });
    },
  };
};

const TWO_SOURCES: Array<ShownImageSource> = [
  { table: "Incident", columns: ["description", "customFields"] },
  { table: "IncidentInternalNote", columns: ["note"] },
];

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what it is called, and what it reads again", () => {
  test("one job name, and markers named after it", () => {
    expect(RECORD_MISSED_JOB_NAME).toBe(
      "ShownImages:RecordMissedDuringUpgrade",
    );
    expect(RECORDED_MARKER).toBe(RECORD_MISSED_JOB_NAME);
    expect(FIRST_RUN_MARKER).toBe(`${RECORD_MISSED_JOB_NAME}:FirstRun`);
    expect(getTableMarkerName("Incident")).toBe(
      `${RECORD_MISSED_JOB_NAME}:Incident`,
    );
  });

  test("no table marker is called as another marker is", () => {
    for (const source of SHOWN_IMAGE_SOURCES) {
      expect([
        getTableMarkerName(source.table) === FIRST_RUN_MARKER,
        getTableMarkerName(source.table) === RECORDED_MARKER,
      ]).toEqual([false, false]);
    }
  });

  test("the records saved since a week before ShownImage was first recorded", () => {
    // #11528, which first recorded ShownImage rows, was merged on 2026-11-28.
    const firstRecordedAt: Date = new Date("2026-11-28T14:52:15.000Z");

    expect(SAVED_SINCE.getTime()).toBeLessThan(firstRecordedAt.getTime());
    expect(firstRecordedAt.getTime() - SAVED_SINCE.getTime()).toBeLessThan(
      8 * DAY_IN_MS,
    );
    expect(SAVED_SINCE.toISOString()).toBe("2026-11-21T00:00:00.000Z");
  });

  test("a day's wait, the one the keys presented to OneUptime wait", () => {
    expect(SETTLE_PERIOD_MS).toBe(DAY_IN_MS);
  });

  test("a table's read gets half an hour at most, a lock three seconds", () => {
    expect(TABLE_STATEMENT_TIMEOUT_MS).toBe(30 * 60 * 1000);
    expect(LOCK_TIMEOUT_MS).toBe(3000);
    expect(MIN_STATEMENT_TIME_MS).toBeLessThan(TABLE_STATEMENT_TIMEOUT_MS);
  });
});

describe("getSources: the tables and columns the backfill read, as the models still have them", () => {
  test("today, the backfill's list whole, in its order", () => {
    expect(ShownImagesMissedDuringUpgrade.getSources()).toEqual(
      SHOWN_IMAGE_SOURCES.map((source: ShownImageSource) => {
        return {
          table: source.table,
          columns: source.columns,
          ...(source.tenantColumn ? { tenantColumn: source.tenantColumn } : {}),
        };
      }),
    );
  });

  test("every column of it is one its model can show images in", () => {
    const models: Array<BaseModel> = AllModelTypes.map(
      (modelType: { new (): BaseModel }): BaseModel => {
        return new modelType();
      },
    );

    for (const source of ShownImagesMissedDuringUpgrade.getSources()) {
      const model: BaseModel | undefined = models.find(
        (candidate: BaseModel): boolean => {
          return candidate.tableName === source.table;
        },
      );

      expect([source.table, Boolean(model)]).toEqual([source.table, true]);

      for (const column of source.columns) {
        expect([source.table, column, true]).toEqual([
          source.table,
          column,
          getImageColumns(model!).includes(column),
        ]);
      }
    }
  });

  test("a table whose model is gone is left out", () => {
    const models: Array<BaseModel> = [new IncidentInternalNote()];

    expect(
      ShownImagesMissedDuringUpgrade.getSources(models).map(
        (source: ShownImageSource): string => {
          return source.table;
        },
      ),
    ).toEqual(["IncidentInternalNote"]);
  });

  test("a column a model no longer has is left out, and the rest of its table is read", () => {
    const incident: Incident = new Incident();
    const columns: Array<string> = incident
      .getTableColumns()
      .columns.filter((column: string): boolean => {
        return column !== "rootCause";
      });

    jest
      .spyOn(incident, "getTableColumns")
      .mockReturnValue(new Columns(columns));

    const sources: Array<ShownImageSource> =
      ShownImagesMissedDuringUpgrade.getSources([incident]);

    expect(sources).toHaveLength(1);
    expect(sources[0]!.table).toBe("Incident");
    expect(sources[0]!.columns).not.toContain("rootCause");
    expect(sources[0]!.columns).toContain("description");
  });

  test("a table none of whose listed columns can show images any more is left out", () => {
    const note: IncidentInternalNote = new IncidentInternalNote();
    const columns: Array<string> = note
      .getTableColumns()
      .columns.filter((column: string): boolean => {
        return column !== "note";
      });

    jest.spyOn(note, "getTableColumns").mockReturnValue(new Columns(columns));

    expect(ShownImagesMissedDuringUpgrade.getSources([note])).toEqual([]);
  });

  test("a table whose project is named by another column now is left out", () => {
    const note: IncidentInternalNote = new IncidentInternalNote();

    jest.spyOn(note, "getTenantColumn").mockReturnValue("ownerProjectId");

    expect(ShownImagesMissedDuringUpgrade.getSources([note])).toEqual([]);
  });
});

describe("getRecordMissedSql: one table's records saved since then, as the backfill reads them", () => {
  test("the backfill's read of the table, with the records saved before $1 left out before their text is read", () => {
    for (const source of SHOWN_IMAGE_SOURCES) {
      const backfillRead: string = getShownImageSourceSql(source);
      const own: string =
        ShownImagesMissedDuringUpgrade.getRecordMissedSql(source);

      expect(own).toContain(
        backfillRead.replace(
          'WHERE "deletedAt" IS NULL AND ',
          'WHERE "deletedAt" IS NULL AND "updatedAt" >= $1::timestamptz AND ',
        ),
      );
    }
  });

  test("each image matched to a file of the record's own project, not deleted, and each row written once", () => {
    const sql: string = ShownImagesMissedDuringUpgrade.getRecordMissedSql(
      TWO_SOURCES[0]!,
    );

    expect(sql).toContain(
      'INNER JOIN "File" AS "file" ON "file"."imageAccessToken" = "shown"."token" AND "file"."projectId" = "shown"."projectId" AND "file"."deletedAt" IS NULL',
    );
    expect(sql).toContain(
      'ON CONFLICT ("fileId", "recordTableName", "recordId") DO NOTHING',
    );
    expect(sql).toContain(
      'INSERT INTO "ShownImage" ("projectId", "fileId", "recordTableName", "recordId", "version")',
    );
    // The key every write's rows have (ShownImages).
    expect(RECORD_SHOWN_IMAGES_SQL).toContain(
      'ON CONFLICT ("fileId", "recordTableName", "recordId") DO NOTHING',
    );
    expect(sql).toContain(SHOWN_IMAGE_TOKEN_PATTERN);
    expect(sql).toContain('WHERE "shown"."projectId" IS NOT NULL');
  });

  test("answers with how many rows it wrote, in one row", () => {
    const sql: string = ShownImagesMissedDuringUpgrade.getRecordMissedSql(
      TWO_SOURCES[1]!,
    );

    expect(sql.startsWith('WITH "recorded" AS (INSERT INTO "ShownImage"')).toBe(
      true,
    );
    expect(
      sql.endsWith('SELECT count(*)::int AS "recorded" FROM "recorded"'),
    ).toBe(true);
    expect(sql).toContain("DO NOTHING RETURNING 1)");
  });

  test("reads one table, and takes its one parameter as a time", () => {
    const sql: string = ShownImagesMissedDuringUpgrade.getRecordMissedSql(
      TWO_SOURCES[1]!,
    );

    expect(sql.match(/ FROM "[A-Za-z]+" WHERE/g)).toEqual([
      ' FROM "IncidentInternalNote" WHERE',
    ]);
    expect(sql.match(/\$\d+/g)).toEqual(["$1"]);
    expect(sql).toContain(`'IncidentInternalNote'::text AS "recordTableName"`);
  });

  test("a project's own record names its project by its id", () => {
    const project: ShownImageSource | undefined = SHOWN_IMAGE_SOURCES.find(
      (source: ShownImageSource): boolean => {
        return source.table === "Project";
      },
    );

    expect(
      ShownImagesMissedDuringUpgrade.getRecordMissedSql(project!),
    ).toContain(`SELECT "_id" AS "projectId", 'Project'::text`);
  });

  test("refuses a name that is not a plain table or column name", () => {
    expect(() => {
      return ShownImagesMissedDuringUpgrade.getRecordMissedSql({
        table: 'Incident" WHERE true; --',
        columns: ["description"],
      });
    }).toThrow("is not a table or column name the backfill could have listed");
    expect(() => {
      return ShownImagesMissedDuringUpgrade.getRecordMissedSql({
        table: "Incident",
        columns: ['description"::text, (SELECT 1)'],
      });
    }).toThrow("is not a table or column name the backfill could have listed");
    expect(() => {
      return ShownImagesMissedDuringUpgrade.getRecordMissedSql({
        table: "Project",
        columns: ["aiContext"],
        tenantColumn: "_id' OR '1",
      });
    }).toThrow("is not a table or column name the backfill could have listed");
  });
});

describe("run: when a run reads the tables, and what it records", () => {
  test("the first run records when it ran, reads no table, and waits", async () => {
    const table: MarkerTable = markerTable();
    const { written, recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: FIRST_RUN_AT,
        sources: TWO_SOURCES,
        runStatement: runStatement,
        recordMarker: recordMarker,
      }),
    ).toBe(RecordMissedOutcome.Waiting);

    expect(written).toEqual([FIRST_RUN_MARKER]);
    expect(table.rows).toEqual([
      { name: FIRST_RUN_MARKER, executedAt: FIRST_RUN_AT },
    ]);
    expect(calls).toEqual([]);
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining("A day from now"),
    );
  });

  test("every run within the day after waits, and reads no table", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
    });
    const { written, recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();

    for (const after of [0, 60 * 1000, 6 * 60 * 60 * 1000, DAY_IN_MS - 1]) {
      expect(
        await ShownImagesMissedDuringUpgrade.run({
          runner: table.runner,
          now: new Date(FIRST_RUN_AT.getTime() + after),
          sources: TWO_SOURCES,
          runStatement: runStatement,
          recordMarker: recordMarker,
        }),
      ).toBe(RecordMissedOutcome.Waiting);
    }

    expect(written).toEqual([]);
    expect(calls).toEqual([]);
  });

  test("a day after the first run, each table is read once, in the backfill's order, then the run records that it is done", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
    });
    const { written, recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering({
      Incident: 3,
      IncidentInternalNote: 2,
    });
    const now: Date = new Date(FIRST_RUN_AT.getTime() + DAY_IN_MS);

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: now,
        sources: TWO_SOURCES,
        runStatement: runStatement,
        recordMarker: recordMarker,
      }),
    ).toBe(RecordMissedOutcome.Recorded);

    expect(tablesRead(calls)).toEqual(["Incident", "IncidentInternalNote"]);

    for (const call of calls) {
      expect(call.params).toEqual([SAVED_SINCE.toISOString()]);
      expect(call.statementTimeoutInMs).toBe(TABLE_STATEMENT_TIMEOUT_MS);
      expect(call.lockTimeoutInMs).toBe(LOCK_TIMEOUT_MS);
    }

    expect(calls[0]!.sql).toBe(
      ShownImagesMissedDuringUpgrade.getRecordMissedSql(TWO_SOURCES[0]!),
    );
    expect(written).toEqual([
      getTableMarkerName("Incident"),
      getTableMarkerName("IncidentInternalNote"),
      RECORDED_MARKER,
    ]);
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining("(5 more in this run)"),
    );
  });

  test("once it is done, a run is one read of the markers, ever after", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
      [RECORDED_MARKER]: new Date(FIRST_RUN_AT.getTime() + DAY_IN_MS),
    });
    const { written, recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();

    for (const days of [1, 2, 30, 400]) {
      expect(
        await ShownImagesMissedDuringUpgrade.run({
          runner: table.runner,
          now: new Date(FIRST_RUN_AT.getTime() + days * DAY_IN_MS),
          sources: TWO_SOURCES,
          runStatement: runStatement,
          recordMarker: recordMarker,
        }),
      ).toBe(RecordMissedOutcome.AlreadyRecorded);
    }

    expect(table.reads).toHaveLength(4);
    expect(written).toEqual([]);
    expect(calls).toEqual([]);
  });

  test("the markers are read once a run, every name in one statement", async () => {
    const table: MarkerTable = markerTable();
    const { recordMarker } = markerWriter(table);
    const { runStatement } = statementsAnswering();

    await ShownImagesMissedDuringUpgrade.run({
      runner: table.runner,
      now: FIRST_RUN_AT,
      sources: TWO_SOURCES,
      runStatement: runStatement,
      recordMarker: recordMarker,
    });

    expect(table.reads).toEqual([
      [
        [
          RECORDED_MARKER,
          FIRST_RUN_MARKER,
          getTableMarkerName("Incident"),
          getTableMarkerName("IncidentInternalNote"),
        ],
      ],
    ]);
  });

  test("a table read before is not read again", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
      [getTableMarkerName("Incident")]: new Date(
        FIRST_RUN_AT.getTime() + DAY_IN_MS,
      ),
    });
    const { written, recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: new Date(FIRST_RUN_AT.getTime() + 2 * DAY_IN_MS),
        sources: TWO_SOURCES,
        runStatement: runStatement,
        recordMarker: recordMarker,
      }),
    ).toBe(RecordMissedOutcome.Recorded);

    expect(tablesRead(calls)).toEqual(["IncidentInternalNote"]);
    expect(written).toEqual([
      getTableMarkerName("IncidentInternalNote"),
      RECORDED_MARKER,
    ]);
  });

  test("a table whose read fails is logged and left for the next run; the others go on", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
    });
    const { written, recordMarker } = markerWriter(table);
    const lockTimeout: Error & { code?: string } = new Error(
      "canceling statement due to lock timeout",
    );
    lockTimeout.code = "55P03";

    const failing: {
      calls: Array<StatementCall>;
      runStatement: RecordMissedStatementRunner;
    } = statementsAnswering(
      { IncidentInternalNote: 1 },
      { Incident: lockTimeout },
    );
    const now: Date = new Date(FIRST_RUN_AT.getTime() + DAY_IN_MS + 1);

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: now,
        sources: TWO_SOURCES,
        runStatement: failing.runStatement,
        recordMarker: recordMarker,
      }),
    ).toBe(RecordMissedOutcome.NotDoneYet);

    expect(tablesRead(failing.calls)).toEqual([
      "Incident",
      "IncidentInternalNote",
    ]);
    expect(written).toEqual([getTableMarkerName("IncidentInternalNote")]);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        "could not read the Incident records saved since 2026-11-21T00:00:00.000Z; the next run reads them again, and the other tables go on: canceling statement due to lock timeout (SQLSTATE 55P03)",
      ),
    );

    // The next run reads the table that failed, and nothing else.
    const next: {
      calls: Array<StatementCall>;
      runStatement: RecordMissedStatementRunner;
    } = statementsAnswering({ Incident: 4 });

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: new Date(now.getTime() + 15 * 60 * 1000),
        sources: TWO_SOURCES,
        runStatement: next.runStatement,
        recordMarker: recordMarker,
      }),
    ).toBe(RecordMissedOutcome.Recorded);

    expect(tablesRead(next.calls)).toEqual(["Incident"]);
    expect(written).toEqual([
      getTableMarkerName("IncidentInternalNote"),
      getTableMarkerName("Incident"),
      RECORDED_MARKER,
    ]);
  });

  test("a run whose deadline has passed reads no table", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
    });
    const { written, recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();
    const deadline: JobDeadline = new JobDeadline();
    deadline.end(new Error("The run's time limit ran out."));

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: new Date(FIRST_RUN_AT.getTime() + DAY_IN_MS),
        sources: TWO_SOURCES,
        runStatement: runStatement,
        recordMarker: recordMarker,
        deadline: deadline,
      }),
    ).toBe(RecordMissedOutcome.NotDoneYet);

    expect(calls).toEqual([]);
    expect(written).toEqual([]);
  });

  test("a run whose time runs out between tables stops there, and the next run goes on", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
    });
    const { written, recordMarker } = markerWriter(table);
    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now() + 60 * 60 * 1000),
    });
    const calls: Array<StatementCall> = [];

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: new Date(FIRST_RUN_AT.getTime() + DAY_IN_MS),
        sources: TWO_SOURCES,
        runStatement: async (data: StatementCall) => {
          calls.push(data);
          // The first table takes what is left of the run.
          deadline.end(new Error("The run's time limit ran out."));
          return [{ recorded: 1 }];
        },
        recordMarker: recordMarker,
        deadline: deadline,
      }),
    ).toBe(RecordMissedOutcome.NotDoneYet);

    expect(tablesRead(calls)).toEqual(["Incident"]);
    expect(written).toEqual([getTableMarkerName("Incident")]);
  });

  test("a table's read is given what is left of the run, never more than half an hour", () => {
    const now: Date = new Date("2026-12-02T10:00:00.000Z");
    const within: (remainingInMs: number) => number | null = (
      remainingInMs: number,
    ): number | null => {
      return ShownImagesMissedDuringUpgrade.getStatementTimeoutInMs(
        new JobDeadline({ endsAt: new Date(now.getTime() + remainingInMs) }),
        now,
      );
    };

    expect(
      ShownImagesMissedDuringUpgrade.getStatementTimeoutInMs(
        JobDeadline.none(),
        now,
      ),
    ).toBe(TABLE_STATEMENT_TIMEOUT_MS);
    expect(within(45 * 60 * 1000)).toBe(TABLE_STATEMENT_TIMEOUT_MS);
    expect(within(10 * 60 * 1000)).toBe(
      10 * 60 * 1000 - CLIENT_TIMEOUT_MARGIN_MS,
    );
    expect(within(MIN_STATEMENT_TIME_MS + CLIENT_TIMEOUT_MARGIN_MS)).toBe(
      MIN_STATEMENT_TIME_MS,
    );
    expect(within(MIN_STATEMENT_TIME_MS + CLIENT_TIMEOUT_MARGIN_MS - 1)).toBe(
      null,
    );
    expect(within(0)).toBe(null);
  });

  test("a run with too little of its time left reads no table", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
    });
    const { recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: new Date(FIRST_RUN_AT.getTime() + DAY_IN_MS),
        sources: TWO_SOURCES,
        runStatement: runStatement,
        recordMarker: recordMarker,
        deadline: new JobDeadline({ endsAt: new Date(Date.now() + 1000) }),
      }),
    ).toBe(RecordMissedOutcome.NotDoneYet);

    expect(calls).toEqual([]);
  });

  test("the wait counts from the first run recorded: two first runs at once wait from the earlier", async () => {
    const table: MarkerTable = markerTable();
    table.rows.push(
      { name: FIRST_RUN_MARKER, executedAt: FIRST_RUN_AT },
      {
        name: FIRST_RUN_MARKER,
        executedAt: new Date(FIRST_RUN_AT.getTime() + 60 * 1000),
      },
    );
    const { recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: new Date(FIRST_RUN_AT.getTime() + DAY_IN_MS + 30 * 1000),
        sources: TWO_SOURCES,
        runStatement: runStatement,
        recordMarker: recordMarker,
      }),
    ).toBe(RecordMissedOutcome.Recorded);

    expect(tablesRead(calls)).toEqual(["Incident", "IncidentInternalNote"]);
  });

  test("a settle period of its own is waited instead", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
    });
    const { recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: new Date(FIRST_RUN_AT.getTime() + 61 * 1000),
        sources: TWO_SOURCES,
        runStatement: runStatement,
        recordMarker: recordMarker,
        settlePeriodInMs: 60 * 1000,
      }),
    ).toBe(RecordMissedOutcome.Recorded);

    expect(calls).toHaveLength(2);
  });

  test("markers that cannot be read: the run throws, and nothing is read or recorded", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
    });
    table.failReads = new Error("Connection terminated unexpectedly");
    const { written, recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();

    await expect(
      ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: new Date(FIRST_RUN_AT.getTime() + DAY_IN_MS),
        sources: TWO_SOURCES,
        runStatement: runStatement,
        recordMarker: recordMarker,
      }),
    ).rejects.toThrow("Connection terminated unexpectedly");

    expect(calls).toEqual([]);
    expect(written).toEqual([]);
  });

  test("by default, every table the backfill read", async () => {
    const table: MarkerTable = markerTable({
      [FIRST_RUN_MARKER]: FIRST_RUN_AT,
    });
    const { written, recordMarker } = markerWriter(table);
    const { calls, runStatement } = statementsAnswering();

    expect(
      await ShownImagesMissedDuringUpgrade.run({
        runner: table.runner,
        now: new Date(FIRST_RUN_AT.getTime() + DAY_IN_MS),
        runStatement: runStatement,
        recordMarker: recordMarker,
      }),
    ).toBe(RecordMissedOutcome.Recorded);

    expect(tablesRead(calls)).toEqual(
      SHOWN_IMAGE_SOURCES.map((source: ShownImageSource): string => {
        return source.table;
      }),
    );
    expect(written).toHaveLength(SHOWN_IMAGE_SOURCES.length + 1);
  });
});

describe("readMarkers: what the DataMigrations table answers, as dates", () => {
  test("each name once, a date it can read, and nothing else", async () => {
    const markers: Map<string, Date> =
      await ShownImagesMissedDuringUpgrade.readMarkers(
        {
          query: async (): Promise<unknown> => {
            return [
              { name: FIRST_RUN_MARKER, executedAt: "2026-12-01T10:00:00Z" },
              { name: RECORDED_MARKER, executedAt: "not a date" },
              { name: 42, executedAt: "2026-12-01T10:00:00Z" },
              { name: getTableMarkerName("Incident"), executedAt: null },
              null,
            ];
          },
        },
        [FIRST_RUN_MARKER],
      );

    expect(Array.from(markers.entries())).toEqual([
      [FIRST_RUN_MARKER, new Date("2026-12-01T10:00:00.000Z")],
    ]);
  });

  test("an answer that is no list reads as no markers", async () => {
    expect(
      (
        await ShownImagesMissedDuringUpgrade.readMarkers(
          {
            query: async (): Promise<unknown> => {
              return undefined;
            },
          },
          [FIRST_RUN_MARKER],
        )
      ).size,
    ).toBe(0);
  });

  test("the statement asks for executed markers that are not deleted, the earliest of each name", () => {
    expect(READ_MARKERS_SQL).toBe(
      `SELECT "name", MIN("executedAt") AS "executedAt" FROM "DataMigrations" WHERE "name" = ANY($1::text[]) AND "executed" = true AND "deletedAt" IS NULL GROUP BY "name"`,
    );
  });
});

describe("runInTransaction and runOnOwnConnection: a table's statement, on a connection of its own", () => {
  let sent: Array<{ sql: string; params: Array<unknown> | undefined }> = [];

  const clientFailingOn: (
    failOn?: string,
    failRollback?: boolean,
  ) => PostgresAdminClient = (
    failOn?: string,
    failRollback: boolean = false,
  ): PostgresAdminClient => {
    return {
      query: async (
        sql: string,
        params?: Array<unknown>,
      ): Promise<Array<PostgresRow>> => {
        sent.push({ sql: sql, params: params });

        if (failOn && sql.startsWith(failOn)) {
          throw new Error("canceling statement due to statement timeout");
        }

        if (failRollback && sql === "ROLLBACK") {
          throw new Error("Connection terminated");
        }

        return sql.startsWith("WITH") ? [{ recorded: 7 }] : [];
      },
    };
  };

  beforeEach(() => {
    sent = [];
  });

  test("its timeouts, set on its transaction alone, then the statement, then the commit", async () => {
    expect(
      await ShownImagesMissedDuringUpgrade.runInTransaction(clientFailingOn(), {
        sql: "WITH x",
        params: ["2026-11-21T00:00:00.000Z"],
        statementTimeoutInMs: 1_800_000,
        lockTimeoutInMs: 3_000,
      }),
    ).toEqual([{ recorded: 7 }]);

    expect(sent).toEqual([
      { sql: "BEGIN", params: undefined },
      { sql: "SET LOCAL statement_timeout = 1800000", params: undefined },
      { sql: "SET LOCAL lock_timeout = 3000", params: undefined },
      { sql: "WITH x", params: ["2026-11-21T00:00:00.000Z"] },
      { sql: "COMMIT", params: undefined },
    ]);
  });

  test("a statement that fails is rolled back, and its error is the one thrown", async () => {
    await expect(
      ShownImagesMissedDuringUpgrade.runInTransaction(clientFailingOn("WITH"), {
        sql: "WITH x",
        params: [],
        statementTimeoutInMs: 1000,
        lockTimeoutInMs: 1000,
      }),
    ).rejects.toThrow("canceling statement due to statement timeout");

    expect(
      sent.map((statement: { sql: string }): string => {
        return statement.sql;
      }),
    ).toEqual([
      "BEGIN",
      "SET LOCAL statement_timeout = 1000",
      "SET LOCAL lock_timeout = 1000",
      "WITH x",
      "ROLLBACK",
    ]);
  });

  test("a rollback that cannot be sent does not hide why the statement failed", async () => {
    await expect(
      ShownImagesMissedDuringUpgrade.runInTransaction(
        clientFailingOn("WITH", true),
        {
          sql: "WITH x",
          params: [],
          statementTimeoutInMs: 1000,
          lockTimeoutInMs: 1000,
        },
      ),
    ).rejects.toThrow("canceling statement due to statement timeout");
  });

  test("a timeout is written as whole milliseconds, at least one", async () => {
    await ShownImagesMissedDuringUpgrade.runInTransaction(clientFailingOn(), {
      sql: "WITH x",
      params: [],
      statementTimeoutInMs: 1500.9,
      lockTimeoutInMs: -4,
    });

    expect(sent[1]!.sql).toBe("SET LOCAL statement_timeout = 1500");
    expect(sent[2]!.sql).toBe("SET LOCAL lock_timeout = 1");
  });

  test("on the app's server, named as this job's, its client waiting a little longer than Postgres", async () => {
    const target: PostgresConnectionTarget = {
      host: "postgres.example",
      port: 5432,
      user: "postgres",
      password: "secret",
      database: "oneuptimedb",
    };
    const opened: Array<{
      target: PostgresConnectionTarget;
      options: PostgresAdminConnectionOptions | undefined;
    }> = [];

    jest.spyOn(PostgresAdminConnection, "getAppTarget").mockReturnValue(target);
    jest
      .spyOn(PostgresAdminConnection, "withClient")
      .mockImplementation((async (
        openedTarget: PostgresConnectionTarget,
        run: (client: PostgresAdminClient) => Promise<unknown>,
        options?: PostgresAdminConnectionOptions,
      ): Promise<unknown> => {
        opened.push({ target: openedTarget, options: options });
        return await run(clientFailingOn());
      }) as typeof PostgresAdminConnection.withClient);

    expect(
      await ShownImagesMissedDuringUpgrade.runOnOwnConnection({
        sql: "WITH x",
        params: [],
        statementTimeoutInMs: 600_000,
        lockTimeoutInMs: 3_000,
      }),
    ).toEqual([{ recorded: 7 }]);

    expect(opened).toEqual([
      {
        target: target,
        options: {
          applicationName: APPLICATION_NAME,
          queryTimeoutInMs: 600_000 + CLIENT_TIMEOUT_MARGIN_MS,
        },
      },
    ]);
    expect(APPLICATION_NAME).toBe("oneuptime-shown-images");
    expect(
      sent.map((statement: { sql: string }): string => {
        return statement.sql;
      }),
    ).toEqual([
      "BEGIN",
      "SET LOCAL statement_timeout = 600000",
      "SET LOCAL lock_timeout = 3000",
      "WITH x",
      "COMMIT",
    ]);
  });
});
