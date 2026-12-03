import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { describe, expect, jest, test } from "@jest/globals";

/*
 * RunCron registers a repeatable BullMQ job at import time, so it is
 * stubbed out — the job module is imported here for its exported copy
 * statements and retention logic.
 */
jest.mock("../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

import {
  buildChunkCopyStatement,
  buildHeaderCopyStatement,
  buildHeaderRetentionRevertStatement,
  buildOrdinaryRetentionStatement,
  buildRetainedChunkCountStatement,
  getCopiedColumnList,
  PINNED_DEFAULT_RETENTION_DAYS,
  resolvePinnedRetentionDate,
} from "../../FeatureSet/Workers/Jobs/Rum/MaterializePinnedSessions";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import RumSession from "Common/Models/AnalyticsModels/RumSession";
import RumSessionChunk from "Common/Models/AnalyticsModels/RumSessionChunk";
import RumSessionPin from "Common/Models/DatabaseModels/RumSessionPin";

const projectId: ObjectID = new ObjectID("6600000000000000000000a1");
const rumApplicationId: ObjectID = new ObjectID("6600000000000000000000b2");
const sessionId: string = "1f0c9a4b6d2e47f8a1b3c5d7e9f00112";
const databaseName: string = "oneuptime";

const statementArgs: {
  databaseName: string;
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  sessionId: string;
  versionUnixMs: number;
  retentionDate: Date;
} = {
  databaseName: databaseName,
  projectId: projectId,
  rumApplicationId: rumApplicationId,
  sessionId: sessionId,
  versionUnixMs: 1_800_000_000_000,
  retentionDate: new Date("2028-07-30T00:00:00.000Z"),
};

/*
 * A pin only protects what it actually copies. The column list is derived
 * from the MODEL at runtime precisely so it cannot drift from the physical
 * schema; these tests pin the invariants that make the copy correct.
 */
describe("Rum:MaterializePinnedSessions copy statements", () => {
  test("the copied column list is model-derived, complete, and excludes only the overrides", () => {
    const chunkColumns: Array<string> = getCopiedColumnList(
      new RumSessionChunk(),
    );

    /* The recording itself must travel, or the pin preserves a husk. */
    expect(chunkColumns).toContain("payload");
    expect(chunkColumns).toContain("payloadBytes");
    expect(chunkColumns).toContain("sessionId");
    expect(chunkColumns).toContain("_id");
    /* The six signal counters are declared via a loop — easy to lose. */
    expect(chunkColumns).toContain("errorCount");
    expect(chunkColumns).toContain("routeCount");

    for (const overridden of ["version", "retentionDate", "isPinnedCopy"]) {
      expect(chunkColumns).not.toContain(overridden);
    }

    const headerColumns: Array<string> = getCopiedColumnList(new RumSession());

    expect(headerColumns).toContain("isFinalized");
    expect(headerColumns).toContain("sealedReason");
    expect(headerColumns).not.toContain("version");
  });

  test("the chunk copy dedupes to each chunk's winning version and stamps the overrides", () => {
    const statement: Statement = buildChunkCopyStatement(statementArgs);

    expect(statement.query).toContain("LIMIT 1 BY tabId, chunkIndex");
    expect(statement.query).toContain("ORDER BY tabId ASC, chunkIndex ASC");
    expect(statement.query).toContain("true AS pinnedCopy");

    /* Copies are not re-copied: a re-run must converge, not multiply. */
    expect(statement.query).toContain("isPinnedCopy = false");

    /* An expired chunk cannot be resurrected by pinning. */
    expect(statement.query).toContain("retentionDate >= now()");

    const bound: Array<unknown> = Object.values(statement.query_params);

    expect(bound).toContain(statementArgs.versionUnixMs);
    expect(bound).toContain(
      OneUptimeDate.toClickhouseDateTime64(statementArgs.retentionDate),
    );
    expect(bound).toContain(sessionId);
  });

  test("the version rides as a UInt64 parameter, never an Int32", () => {
    /*
     * Statement maps TableColumnType.Number to an Int32 placeholder, and
     * ClickHouse silently WRAPS an out-of-range Int32 param instead of
     * rejecting it — a unix-ms version (~1.8e12) would truncate, lose the
     * ReplacingMergeTree version race to the original rows, and the
     * pinned copies would protect nothing.
     */
    for (const statement of [
      buildChunkCopyStatement(statementArgs),
      buildHeaderCopyStatement(statementArgs),
    ]) {
      expect(statement.query).toContain(":UInt64} AS pinnedVersion");
      expect(statement.query).not.toContain(":Int32} AS pinnedVersion");
    }
  });

  test("both copies are pinned to project, application and session", () => {
    for (const statement of [
      buildChunkCopyStatement(statementArgs),
      buildHeaderCopyStatement(statementArgs),
    ]) {
      expect(statement.query).toContain("projectId =");
      expect(statement.query).toContain("rumApplicationId =");
      expect(statement.query).toContain("sessionId =");
    }
  });

  test("the header copy takes only the winning header version", () => {
    const statement: Statement = buildHeaderCopyStatement(statementArgs);

    expect(statement.query).toContain("ORDER BY version DESC");
    expect(statement.query).toContain("LIMIT 1");
  });

  /*
   * #12559. ClickHouse reads a SELECT alias before a column of the same
   * name, in WHERE and ORDER BY too, so a value named after the column it
   * fills is what the statement's own filter and order read. With
   * `true AS isPinnedCopy`, `isPinnedCopy = false` read `true = false` and
   * no chunk was ever copied. With `{v} AS version`, ORDER BY version DESC
   * read a constant and the copies took any version. With
   * `max(retentionDate) AS retentionDate`, the WHERE read an aggregate and
   * every revert failed. INSERT ... SELECT fills its columns by position,
   * so the values need no column names.
   */
  test("no value a statement writes or returns is named after a column of its table", () => {
    const scope: {
      databaseName: string;
      projectId: ObjectID;
      rumApplicationId: ObjectID;
      sessionId: string;
    } = {
      databaseName: databaseName,
      projectId: projectId,
      rumApplicationId: rumApplicationId,
      sessionId: sessionId,
    };
    const chunkColumns: Set<string> = columnsOf(new RumSessionChunk());
    const headerColumns: Set<string> = columnsOf(new RumSession());

    const statements: Array<[string, Statement, Set<string>]> = [
      ["chunk copy", buildChunkCopyStatement(statementArgs), chunkColumns],
      ["header copy", buildHeaderCopyStatement(statementArgs), headerColumns],
      [
        "header revert",
        buildHeaderRetentionRevertStatement({
          ...scope,
          versionUnixMs: statementArgs.versionUnixMs,
          retentionDateText: "2028-07-30",
        }),
        headerColumns,
      ],
      [
        "ordinary retention",
        buildOrdinaryRetentionStatement(scope),
        chunkColumns,
      ],
      [
        "retained chunk count",
        buildRetainedChunkCountStatement(scope),
        chunkColumns,
      ],
    ];

    for (const [name, statement, columns] of statements) {
      const aliases: Array<string> = aliasesOf(statement.query);

      // Each statement names its values, so an empty answer below means something.
      expect([name, aliases.length > 0]).toEqual([name, true]);
      expect([
        name,
        aliases.filter((alias: string): boolean => {
          return columns.has(alias);
        }),
      ]).toEqual([name, []]);
    }
  });

  test("the alias scan finds the names #12559's copy gave its values", () => {
    const shipped: string =
      "SELECT payload, {p0:UInt64} AS version, {p1:DateTime64} AS retentionDate, true AS isPinnedCopy FROM oneuptime.RumSessionChunkV1 WHERE retentionDate >= now() AND isPinnedCopy = false";
    const chunkColumns: Set<string> = columnsOf(new RumSessionChunk());

    expect(
      aliasesOf(shipped).filter((alias: string): boolean => {
        return chunkColumns.has(alias);
      }),
    ).toEqual(["version", "retentionDate", "isPinnedCopy"]);
  });
});

/*
 * Every name a statement gives a value with AS. None of these statements
 * has a CAST, whose `AS Type` would be read as one too.
 */
function aliasesOf(query: string): Array<string> {
  return Array.from(
    query.matchAll(/\bAS\s+([A-Za-z_][A-Za-z0-9_]*)/g),
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
}

function columnsOf(model: {
  tableColumns: Array<AnalyticsTableColumn>;
}): Set<string> {
  return new Set<string>(
    model.tableColumns.map((column: AnalyticsTableColumn): string => {
      return column.key;
    }),
  );
}

describe("resolvePinnedRetentionDate", () => {
  const now: Date = new Date("2026-07-30T12:00:00.000Z");

  test("a future expiresAt is honoured exactly", () => {
    const pin: RumSessionPin = new RumSessionPin();
    pin.expiresAt = new Date("2027-01-01T00:00:00.000Z");

    expect(resolvePinnedRetentionDate(pin, now).getTime()).toBe(
      pin.expiresAt.getTime(),
    );
  });

  test("no expiry (or a past one) falls back to the long default", () => {
    const pin: RumSessionPin = new RumSessionPin();

    const resolved: Date = resolvePinnedRetentionDate(pin, now);
    const expected: Date = OneUptimeDate.addRemoveDays(
      now,
      PINNED_DEFAULT_RETENTION_DAYS,
    );

    expect(resolved.getTime()).toBe(expected.getTime());

    pin.expiresAt = new Date("2020-01-01T00:00:00.000Z");

    expect(resolvePinnedRetentionDate(pin, now).getTime()).toBe(
      expected.getTime(),
    );
  });
});
