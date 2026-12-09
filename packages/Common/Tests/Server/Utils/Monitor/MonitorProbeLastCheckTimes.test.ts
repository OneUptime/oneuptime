import { listProductFiles } from "../../../Helpers/CodeScanning";
import { REPOSITORY_DIRECTORY } from "../../../Helpers/TagStripScan";
import MonitorProbeService from "../../../../Server/Services/MonitorProbeService";
import {
  getLastCheckTimesAssignmentSql,
  getLastCheckTimesOfLogSql,
} from "../../../../Server/Utils/Monitor/MonitorProbeLastCheckTimes";
import MonitorProbe from "../../../../Models/DatabaseModels/MonitorProbe";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * MONITORPROBE.LASTCHECKTIMES GOES WITH LASTMONITORINGLOG (#12493).
 *
 * The Monitors list reads each step's check time and response time from
 * lastCheckTimes, and from lastMonitoringLog only where a row has no
 * lastCheckTimes (MonitorListTelemetryQuery). So every write of the log
 * writes the column too - the step's two fields merged in, a cleared
 * column, or an emptied one - or the list would show a check the log no
 * longer holds. Held here, read from the source of all product code: the
 * statements that store a result, and the ORM's writes that replace the
 * log. What the statements do to the two columns runs against Postgres in
 * MonitorProbeLastResultsPostgres.test.ts.
 */

const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;
const LOG_SET_IN_SQL: RegExp = /"lastMonitoringLog"\s*=/;
const CHECK_TIMES_SET_IN_SQL: RegExp =
  /"lastCheckTimes"\s*=|getLastCheckTimesAssignmentSql\(/;

interface Write {
  file: string;
  line: number;
  writesCheckTimes: boolean;
}

function lineOf(sourceFile: ts.SourceFile, node: ts.Node): number {
  return (
    sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line + 1
  );
}

function propertyNamed(
  literal: ts.ObjectLiteralExpression,
  name: string,
  sourceFile: ts.SourceFile,
): boolean {
  return literal.properties.some((property: ts.ObjectLiteralElementLike) => {
    return property.name?.getText(sourceFile) === name;
  });
}

/*
 * Every write of the log in a file: an SQL text that sets it (a string or a
 * template, its substitutions as written), and an object the ORM is handed
 * as a row's data (`data: { lastMonitoringLog: ... }`).
 */
function writesOfTheLogIn(
  relativePath: string,
  text: string = fs.readFileSync(
    path.join(REPOSITORY_DIRECTORY, relativePath),
    "utf8",
  ),
): {
  sql: Array<Write>;
  orm: Array<Write>;
} {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    relativePath,
    text,
    ts.ScriptTarget.Latest,
    true,
  );
  const sql: Array<Write> = [];
  const orm: Array<Write> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isStringLiteral(node) ||
      ts.isNoSubstitutionTemplateLiteral(node) ||
      ts.isTemplateExpression(node)
    ) {
      const text: string = node.getText(sourceFile);

      if (LOG_SET_IN_SQL.test(text)) {
        sql.push({
          file: relativePath,
          line: lineOf(sourceFile, node),
          writesCheckTimes: CHECK_TIMES_SET_IN_SQL.test(text),
        });
      }

      // A template's substitutions are read as part of its text.
      return;
    }

    if (
      ts.isPropertyAssignment(node) &&
      node.name.getText(sourceFile) === "data" &&
      ts.isObjectLiteralExpression(node.initializer) &&
      propertyNamed(node.initializer, "lastMonitoringLog", sourceFile)
    ) {
      orm.push({
        file: relativePath,
        line: lineOf(sourceFile, node),
        writesCheckTimes: propertyNamed(
          node.initializer,
          "lastCheckTimes",
          sourceFile,
        ),
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return { sql, orm };
}

describe("every write of a probe's last checks writes their check times too", () => {
  const files: Array<string> = listProductFiles(REPOSITORY_DIRECTORY, [
    "packages",
  ]).filter((relativePath: string): boolean => {
    return TYPESCRIPT_FILE.test(relativePath);
  });

  const writes: { sql: Array<Write>; orm: Array<Write> } = {
    sql: [],
    orm: [],
  };

  for (const file of files) {
    const found: { sql: Array<Write>; orm: Array<Write> } =
      writesOfTheLogIn(file);
    writes.sql.push(...found.sql);
    writes.orm.push(...found.orm);
  }

  test("the scan finds the writes there are: a result's three statements, a move's one, and the service's two ORM writes", () => {
    expect(
      writes.sql.map((write: Write): string => {
        return write.file;
      }),
    ).toEqual([
      "packages/Common/Server/Utils/Monitor/MonitorProbeLastResults.ts",
      "packages/Common/Server/Utils/Monitor/MonitorProbeLastResults.ts",
      "packages/Common/Server/Utils/Monitor/MonitorProbeLastResults.ts",
      // Move Monitors empties both on each monitor it gives a probe (#12952).
      "packages/Common/Server/Utils/Probe/GlobalProbeMonitorMove.ts",
    ]);
    expect(
      writes.orm.map((write: Write): string => {
        return write.file;
      }),
    ).toEqual([
      "packages/Common/Server/Services/MonitorProbeService.ts",
      "packages/Common/Server/Services/MonitorProbeService.ts",
    ]);
  });

  test("every statement that sets the log sets the check times", () => {
    expect(
      writes.sql.filter((write: Write): boolean => {
        return !write.writesCheckTimes;
      }),
    ).toEqual([]);
  });

  test("every ORM write of the log writes the check times", () => {
    expect(
      writes.orm.filter((write: Write): boolean => {
        return !write.writesCheckTimes;
      }),
    ).toEqual([]);
  });

  test("the scan tells a write that sets both from one that sets the log alone", () => {
    const found: { sql: Array<Write>; orm: Array<Write> } = writesOfTheLogIn(
      "packages/Common/Server/Writes.ts",
      [
        'const both: string = `UPDATE "MonitorProbe" SET "lastMonitoringLog" = $1, ${getLastCheckTimesAssignmentSql({ step: "$2", result: "$1" })}`;',
        'const alone: string = `UPDATE "MonitorProbe" SET "lastMonitoringLog" = $1`;',
        'const quoted: string = \'UPDATE "MonitorProbe" SET "lastMonitoringLog" = $1, "lastCheckTimes" = NULL\';',
        "service.updateOneById({ id, data: { lastMonitoringLog: {}, lastCheckTimes: {} } });",
        "service.updateOneById({ id, data: { lastMonitoringLog: {} } });",
        // Read, not written: a select, and a comparison.
        "service.findBy({ query: {}, select: { lastMonitoringLog: true } });",
        'const read: string = `SELECT 1 WHERE "lastMonitoringLog" IS NOT NULL`;',
      ].join("\n"),
    );

    expect(
      found.sql.map((write: Write): [number, boolean] => {
        return [write.line, write.writesCheckTimes];
      }),
    ).toEqual([
      [1, true],
      [2, false],
      [3, true],
    ]);
    expect(
      found.orm.map((write: Write): [number, boolean] => {
        return [write.line, write.writesCheckTimes];
      }),
    ).toEqual([
      [4, true],
      [5, false],
    ]);
  });
});

describe("the SQL that keeps a step's check time and response time", () => {
  test("reads each step's two fields, and nothing else of its check, leaving out a step that is not an object", () => {
    const sql: string = getLastCheckTimesOfLogSql('mp."lastMonitoringLog"');

    expect(sql).toContain(`'monitoredAt', step.value -> 'monitoredAt'`);
    expect(sql).toContain(
      `'responseTimeInMs', step.value -> 'responseTimeInMs'`,
    );
    expect(sql).toContain(`WHERE jsonb_typeof(step.value) = 'object'`);
    // A log that is not an object is read as one with no steps, not an error.
    expect(sql).toContain(
      `CASE WHEN jsonb_typeof(mp."lastMonitoringLog") = 'object' THEN mp."lastMonitoringLog" ELSE '{}'::jsonb END`,
    );
    expect(sql.match(/step\.value -> '/g)).toHaveLength(2);
  });

  test("a result merges its step's two fields into the column, started from the log where the row has none", () => {
    const sql: string = getLastCheckTimesAssignmentSql({
      step: "$4",
      result: "$7",
    });

    expect(sql).toMatch(/^"lastCheckTimes" = COALESCE\(\s+"lastCheckTimes",/);
    // The log as the UPDATE reads it: as it was, before this result.
    expect(sql).toContain(getLastCheckTimesOfLogSql('"lastMonitoringLog"'));
    expect(sql).toContain(`'monitoredAt', $7::jsonb -> 'monitoredAt'`);
    expect(sql).toContain(
      `'responseTimeInMs', $7::jsonb -> 'responseTimeInMs'`,
    );
    expect(sql).toContain(`$4::text,`);
    // The step's own entry is merged in last, over any it had.
    expect(sql.indexOf("'{}'::jsonb\n")).toBeLessThan(
      sql.indexOf(") || jsonb_build_object("),
    );
  });
});

describe("the service's writes that replace the log", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a step taken out of the log clears the column, so the list reads the pruned log", async () => {
    const kept: string = ObjectID.generate().toString();
    const removed: string = ObjectID.generate().toString();
    const rowId: ObjectID = ObjectID.generate();

    jest.spyOn(MonitorProbeService, "findBy").mockResolvedValue([
      Object.assign(new MonitorProbe(), {
        _id: rowId.toString(),
        lastMonitoringLog: {
          [kept]: { responseTimeInMs: 1 },
          [removed]: { responseTimeInMs: 2 },
        },
      }),
    ] as never);

    const updates: Array<Record<string, unknown>> = [];
    jest.spyOn(MonitorProbeService, "updateOneById").mockImplementation(((
      args: Record<string, unknown>,
    ): Promise<void> => {
      updates.push(args);
      return Promise.resolve();
    }) as never);

    await MonitorProbeService.pruneStaleLastMonitoringLogEntries({
      monitorId: ObjectID.generate(),
      validMonitorStepIds: [kept],
    });

    expect(updates).toHaveLength(1);
    expect(updates[0]!["data"]).toEqual({
      lastMonitoringLog: { [kept]: { responseTimeInMs: 1 } },
      lastCheckTimes: null,
    });
  });

  test("a log with nothing to take out is not written, nor its column", async () => {
    const kept: string = ObjectID.generate().toString();

    jest.spyOn(MonitorProbeService, "findBy").mockResolvedValue([
      Object.assign(new MonitorProbe(), {
        _id: ObjectID.generate().toString(),
        lastMonitoringLog: { [kept]: { responseTimeInMs: 1 } },
      }),
    ] as never);

    const update: ReturnType<typeof jest.fn> = jest.fn();
    jest
      .spyOn(MonitorProbeService, "updateOneById")
      .mockImplementation(update as never);

    await MonitorProbeService.pruneStaleLastMonitoringLogEntries({
      monitorId: ObjectID.generate(),
      validMonitorStepIds: [kept],
    });

    expect(update).not.toHaveBeenCalled();
  });
});
