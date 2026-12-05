import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import Alert from "../../../../Models/DatabaseModels/Alert";
import AlertStateTimeline from "../../../../Models/DatabaseModels/AlertStateTimeline";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentStateTimeline from "../../../../Models/DatabaseModels/IncidentStateTimeline";
import MonitorStatusTimeline from "../../../../Models/DatabaseModels/MonitorStatusTimeline";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import GlobalConfigService from "../../../../Server/Services/GlobalConfigService";
import EventLoop from "../../../../Server/Utils/EventLoop";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import AgedStoredChecks, {
  AGED_CHECK_TABLES,
  AGED_CHECK_TIME_COLUMNS,
  AgedCheckCursor,
  AgedStoredChecksSummary,
  CANDIDATE_MIN_STORED_BYTES,
  CURSOR_CACHE_NAMESPACE,
  CURSOR_EXPIRES_IN_DAYS,
  DEFAULT_LIMITS,
  EVALUATION_SUMMARY_FIELD,
  KEPT_FIELDS_MAX_BYTES,
  LOCK_TIMEOUT_MS,
  MARKERS_MAX_BYTES,
  SCAN_PAGE_SIZE,
  STATEMENT_TIMEOUT_MS,
  TRIMMED_FOR_AGE_FIELD,
  TRIMMED_FOR_AGE_NOTE,
  TRIMMED_MAX_JSON_BYTES,
  TRIM_TIME_BUDGET_MS,
  TrimOutcome,
  ZERO_UUID,
  buildMarkersOnlyStatement,
  buildPageCandidatesStatement,
  buildPageEndStatement,
  buildTrimStatement,
  getCutoff,
  isCursorAfter,
  isTooBigToTrim,
  readCursorText,
} from "../../../../Server/Utils/Retention/AgedStoredChecks";
import { CURSOR_CACHE_NAMESPACE as OVERSIZED_CURSOR_CACHE_NAMESPACE } from "../../../../Server/Utils/Retention/OversizedStoredChecks";
import {
  CURSOR_CACHE_NAMESPACE as SCREENSHOTS_CURSOR_CACHE_NAMESPACE,
  STORED_LOG_COLUMNS,
  STORED_LOG_TABLES,
  StoredLogTable,
} from "../../../../Server/Utils/Retention/StoredLogScreenshots";
import {
  CLOUD_FULL_CHECK_RETENTION_IN_DAYS,
  KEEP_EVERY_CHECK_IN_FULL,
} from "../../../../Types/Retention/StoredCheckRetention";
import {
  EVIDENCE_TRIMMED_FOR_AGE_FIELD,
  EVIDENCE_TRUNCATED_FIELD,
  STORED_CHECK_MAX_SIZE_IN_BYTES,
} from "../../../../Utils/Monitor/StoredCheckEvidence";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import { getMetadataArgsStorage } from "typeorm";
import { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";

/*
 * TRIMMING THE CHECKS INCIDENTS, ALERTS AND STATUS CHANGES KEEP, ONCE THEY
 * ARE OLD (issue #12203): Server/Utils/Retention/AgedStoredChecks, which the
 * Workers job Monitor:TrimAgedStoredChecks runs every hour.
 *
 * Here, without a database: the statements - that the check is only ever
 * read by Postgres, that nothing a caller gives is written into their text,
 * that each trim is bounded, idempotent and writes the check's column alone
 * - and how a run walks the tables by age, over a stand-in that answers its
 * statements: the cutoff the length sets, where a walk keeps where it got
 * to (to the microsecond), what the next run reads, a length made longer or
 * shorter, Forever, OneUptime Cloud, the time budget, a row too big to trim
 * and a row that fails. What the statements do to real rows is
 * AgedStoredChecksPostgres.test.ts's, against a migrated Postgres.
 */

const NOW: Date = new Date("2026-12-01T12:00:00.000Z");
const DAY_MS: number = 24 * 60 * 60 * 1000;

const PREFIX_BY_TABLE: Record<StoredLogTable, string> = {
  [StoredLogTable.IncidentStateTimeline]: "a1220301",
  [StoredLogTable.AlertStateTimeline]: "a1220302",
  [StoredLogTable.Alert]: "a1220303",
  [StoredLogTable.Incident]: "a1220304",
  [StoredLogTable.MonitorStatusTimeline]: "a1220305",
};

function rowId(table: StoredLogTable, n: number): string {
  return `${PREFIX_BY_TABLE[table]}-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
}

/*
 * A time as Postgres gives it back for a cursor: UTC, to the microsecond.
 * `daysAgo` before NOW, plus `micros` microseconds.
 */
function agedAt(daysAgo: number, micros: number = 0): string {
  const base: Date = new Date(NOW.getTime() - daysAgo * DAY_MS);
  const withMillis: Date = new Date(base.getTime() + Math.floor(micros / 1000));

  return withMillis
    .toISOString()
    .replace(/\.(\d{3})Z$/, (_whole: string, millis: string): string => {
      return `.${millis}${String(micros % 1000).padStart(3, "0")}Z`;
    });
}

function words(sql: string): string {
  return sql.replace(/\s+/g, " ").trim();
}

// A time to the microsecond, as a number Postgres would order by.
const TIME_TO_THE_MICROSECOND: RegExp = /^(.*?)(?:\.(\d{1,6}))?Z$/;

function microsOf(at: string): number {
  const match: RegExpExecArray = TIME_TO_THE_MICROSECOND.exec(at)!;

  return (
    Date.parse(`${match[1]!}Z`) * 1000 + Number((match[2] || "").padEnd(6, "0"))
  );
}

function compareRows(
  a: { at: string; id: string },
  b: { at: string; id: string },
): number {
  const byTime: number = microsOf(a.at) - microsOf(b.at);

  if (byTime !== 0) {
    return byTime;
  }

  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

describe("AgedStoredChecks - what it walks and how far", () => {
  test("the five tables that keep a check, in the order the screenshot clean-up walks them", () => {
    expect(AGED_CHECK_TABLES).toEqual(STORED_LOG_TABLES);
    expect(AGED_CHECK_TABLES).toEqual([
      StoredLogTable.IncidentStateTimeline,
      StoredLogTable.AlertStateTimeline,
      StoredLogTable.Alert,
      StoredLogTable.Incident,
      StoredLogTable.MonitorStatusTimeline,
    ]);
  });

  test("each table is walked by its age: when the state or status began, when the incident was declared, when the alert was created", () => {
    expect(AGED_CHECK_TIME_COLUMNS).toEqual({
      [StoredLogTable.IncidentStateTimeline]: "startsAt",
      [StoredLogTable.AlertStateTimeline]: "startsAt",
      [StoredLogTable.Alert]: "createdAt",
      [StoredLogTable.Incident]: "declaredAt",
      [StoredLogTable.MonitorStatusTimeline]: "startsAt",
    });
  });

  test("each age column has an index of its own, so a walk reads only the rows it covers", () => {
    const models: Record<StoredLogTable, unknown> = {
      [StoredLogTable.IncidentStateTimeline]: IncidentStateTimeline,
      [StoredLogTable.AlertStateTimeline]: AlertStateTimeline,
      [StoredLogTable.Alert]: Alert,
      [StoredLogTable.Incident]: Incident,
      [StoredLogTable.MonitorStatusTimeline]: MonitorStatusTimeline,
    };

    for (const table of AGED_CHECK_TABLES) {
      const column: string = AGED_CHECK_TIME_COLUMNS[table];
      const indexed: boolean = getMetadataArgsStorage().indices.some(
        (index: IndexMetadataArgs): boolean => {
          const columns: unknown =
            typeof index.columns === "function"
              ? undefined
              : (index.columns as Array<string> | undefined);

          return (
            index.target === models[table] &&
            Array.isArray(columns) &&
            columns[0] === column
          );
        },
      );

      expect({ table, column, indexed }).toEqual({
        table,
        column,
        indexed: true,
      });
    }
  });

  test("a check is trimmed from 8 KB stored, to 16 KB of JSON at most, markers included", () => {
    expect(CANDIDATE_MIN_STORED_BYTES).toBe(8 * 1024);
    expect(TRIMMED_MAX_JSON_BYTES).toBe(16 * 1024);
    expect(KEPT_FIELDS_MAX_BYTES + MARKERS_MAX_BYTES).toBe(
      TRIMMED_MAX_JSON_BYTES,
    );
    // Far less than a check kept in full may take.
    expect(TRIMMED_MAX_JSON_BYTES).toBeLessThan(STORED_CHECK_MAX_SIZE_IN_BYTES);
    expect(TRIMMED_FOR_AGE_NOTE.length).toBeLessThan(MARKERS_MAX_BYTES / 2);
  });

  test("its bounds: a statement timeout and a lock timeout a row, a time budget a run, a page a read", () => {
    expect(STATEMENT_TIMEOUT_MS).toBe(30 * 1000);
    expect(LOCK_TIMEOUT_MS).toBe(3 * 1000);
    expect(TRIM_TIME_BUDGET_MS).toBe(10 * 60 * 1000);
    expect(SCAN_PAGE_SIZE).toBe(1000);
    expect(DEFAULT_LIMITS).toEqual({
      scanPageSize: SCAN_PAGE_SIZE,
      statementTimeoutMs: STATEMENT_TIMEOUT_MS,
      lockTimeoutMs: LOCK_TIMEOUT_MS,
    });
  });

  test("its cursors are its own, never the other clean-ups'", () => {
    expect(CURSOR_CACHE_NAMESPACE).toBe("trim-aged-stored-checks");
    expect(CURSOR_CACHE_NAMESPACE).not.toBe(OVERSIZED_CURSOR_CACHE_NAMESPACE);
    expect(CURSOR_CACHE_NAMESPACE).not.toBe(SCREENSHOTS_CURSOR_CACHE_NAMESPACE);
  });

  test("its marker is the one View Logs reads, beside isEvidenceTruncated", () => {
    expect(TRIMMED_FOR_AGE_FIELD).toBe(EVIDENCE_TRIMMED_FOR_AGE_FIELD);
    expect(TRIMMED_FOR_AGE_FIELD).toBe("evidenceTrimmedForAge");
    expect(EVALUATION_SUMMARY_FIELD).toBe("evaluationSummary");
  });

  test("the cutoff is now less the length", () => {
    expect(getCutoff(NOW, 90).toISOString()).toBe("2026-09-02T12:00:00.000Z");
    expect(getCutoff(NOW, 730).toISOString()).toBe("2024-12-01T12:00:00.000Z");
  });
});

describe("buildPageEndStatement", () => {
  const BEFORE: Date = getCutoff(NOW, 90);

  test("finds the last row of a page, by age then id, older than the cutoff, from the oldest row", () => {
    const statement: { sql: string; params: Array<unknown> } =
      buildPageEndStatement({
        table: StoredLogTable.IncidentStateTimeline,
        before: BEFORE,
      });

    expect(words(statement.sql)).toBe(
      words(`SELECT to_char(t."startsAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS "at", t."_id"::text AS "id"
FROM "IncidentStateTimeline" t
WHERE t."startsAt" < $1::timestamptz
ORDER BY t."startsAt" ASC, t."_id" ASC
OFFSET $2 LIMIT 1`),
    );
    expect(statement.params).toEqual([
      "2026-09-02T12:00:00.000Z",
      SCAN_PAGE_SIZE - 1,
    ]);
  });

  test("after a cursor: from its age, through the index, past the rows of that age it is done with", () => {
    const statement: { sql: string; params: Array<unknown> } =
      buildPageEndStatement({
        table: StoredLogTable.Alert,
        before: BEFORE,
        after: {
          at: "2026-06-01T10:00:00.123456Z",
          id: rowId(StoredLogTable.Alert, 7),
        },
        pageSize: 50,
      });

    expect(words(statement.sql)).toContain(
      `WHERE t."createdAt" < $1::timestamptz AND t."createdAt" >= $2::timestamptz AND (t."createdAt", t."_id") > ($2::timestamptz, $3::uuid)`,
    );
    expect(words(statement.sql)).toContain(`FROM "Alert" t`);
    expect(words(statement.sql)).toContain(`OFFSET $4 LIMIT 1`);
    expect(statement.params).toEqual([
      "2026-09-02T12:00:00.000Z",
      "2026-06-01T10:00:00.123456Z",
      rowId(StoredLogTable.Alert, 7),
      49,
    ]);
  });

  test("an incident is walked by when it was declared", () => {
    expect(
      buildPageEndStatement({
        table: StoredLogTable.Incident,
        before: BEFORE,
      }).sql,
    ).toContain(`ORDER BY t."declaredAt" ASC, t."_id" ASC`);
  });

  test("a page is one row at least, whatever it is handed", () => {
    for (const pageSize of [0, -5, 0.5]) {
      expect(
        buildPageEndStatement({
          table: StoredLogTable.Alert,
          before: BEFORE,
          pageSize,
        }).params,
      ).toEqual(["2026-09-02T12:00:00.000Z", 0]);
    }
  });

  test("reads no check", () => {
    for (const table of AGED_CHECK_TABLES) {
      expect(
        buildPageEndStatement({ table, before: BEFORE }).sql,
      ).not.toContain(STORED_LOG_COLUMNS[table]);
    }
  });
});

describe("buildPageCandidatesStatement", () => {
  const BEFORE: Date = getCutoff(NOW, 90);

  test("the page's rows whose check is stored at 8 KB or more, with their age and size, in the walk's order", () => {
    const statement: { sql: string; params: Array<unknown> } =
      buildPageCandidatesStatement({
        table: StoredLogTable.MonitorStatusTimeline,
        before: BEFORE,
        after: {
          at: "2026-01-01T00:00:00.000001Z",
          id: rowId(StoredLogTable.MonitorStatusTimeline, 1),
        },
        through: {
          at: "2026-02-01T00:00:00.999999Z",
          id: rowId(StoredLogTable.MonitorStatusTimeline, 9),
        },
      });

    expect(words(statement.sql)).toBe(
      words(`SELECT t."_id"::text AS "id", to_char(t."startsAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS "at",
  pg_column_size(t."statusChangeLog") AS "storedBytes"
FROM "MonitorStatusTimeline" t
WHERE t."startsAt" < $1::timestamptz
  AND t."startsAt" >= $2::timestamptz
  AND (t."startsAt", t."_id") > ($2::timestamptz, $3::uuid)
  AND t."startsAt" <= $4::timestamptz
  AND (t."startsAt", t."_id") <= ($4::timestamptz, $5::uuid)
  AND pg_column_size(t."statusChangeLog") >= $6
ORDER BY t."startsAt" ASC, t."_id" ASC`),
    );
    expect(statement.params).toEqual([
      "2026-09-02T12:00:00.000Z",
      "2026-01-01T00:00:00.000001Z",
      rowId(StoredLogTable.MonitorStatusTimeline, 1),
      "2026-02-01T00:00:00.999999Z",
      rowId(StoredLogTable.MonitorStatusTimeline, 9),
      CANDIDATE_MIN_STORED_BYTES,
    ]);
  });

  test("the last page runs to the cutoff; the first from the oldest row", () => {
    const statement: { sql: string; params: Array<unknown> } =
      buildPageCandidatesStatement({
        table: StoredLogTable.Incident,
        before: BEFORE,
        minStoredBytes: 100,
      });

    expect(statement.sql).not.toContain(") > (");
    expect(statement.sql).not.toContain(") <= (");
    expect(statement.params).toEqual(["2026-09-02T12:00:00.000Z", 100]);
  });

  test("reads the check's size from its TOAST pointer, never the check", () => {
    for (const table of AGED_CHECK_TABLES) {
      const sql: string = buildPageCandidatesStatement({
        table,
        before: BEFORE,
      }).sql;
      const column: string = STORED_LOG_COLUMNS[table];

      expect(sql.split(`t."${column}"`).length - 1).toBe(
        sql.split(`pg_column_size(t."${column}")`).length - 1,
      );
    }
  });
});

describe("buildTrimStatement", () => {
  const ID: string = rowId(StoredLogTable.AlertStateTimeline, 3);

  function trim(
    overrides?: Partial<Parameters<typeof buildTrimStatement>[0]>,
  ): { sql: string; params: Array<unknown> } {
    return buildTrimStatement({
      table: StoredLogTable.AlertStateTimeline,
      id: ID,
      keptInFullForDays: 90,
      ...overrides,
    });
  }

  test("trims one row by its id, while it is still stored at 8 KB or more and was not trimmed for its age, and returns its size after", () => {
    const statement: { sql: string; params: Array<unknown> } = trim();
    const sql: string = words(statement.sql);

    expect(statement.params).toEqual([
      ID,
      CANDIDATE_MIN_STORED_BYTES,
      KEPT_FIELDS_MAX_BYTES,
      TRIMMED_FOR_AGE_NOTE,
      90,
    ]);
    expect(sql).toContain(`WHERE t."_id" = $1::uuid`);
    expect(sql).toContain(`AND pg_column_size(t."stateChangeLog") >= $2`);
    expect(sql).toContain(`AND jsonb_typeof(t."stateChangeLog") = 'object'`);
    expect(sql).toContain(
      `AND NOT (t."stateChangeLog" ? 'evidenceTrimmedForAge')`,
    );
    expect(sql).toContain(
      `RETURNING t."_id"::text AS "id", pg_column_size(t."stateChangeLog") AS "storedBytes"`,
    );
    // Checked again as the row is written.
    expect(
      sql.split(`pg_column_size(t."stateChangeLog") >= $2`).length - 1,
    ).toBe(2);
  });

  test("writes the check's column alone: not updatedAt, not version", () => {
    const sql: string = words(trim().sql);

    expect(sql).toContain(
      `UPDATE "AlertStateTimeline" t SET "stateChangeLog" = r."log" FROM "result" r`,
    );
    expect(sql).not.toContain("updatedAt");
    expect(sql).not.toContain("version");
  });

  test("never hands the check to Node: nothing of it is returned", () => {
    const returning: string = words(trim().sql).split("RETURNING")[1]!;

    expect(returning).not.toContain(`t."stateChangeLog" AS`);
    expect(returning).not.toContain(`r."log"`);
  });

  test("keeps the evaluation summary first, when it fits, then the other fields, the smallest first, while they fit", () => {
    const sql: string = words(trim().sql);

    expect(sql).toContain(
      `max(f."bytes") FILTER (WHERE f."key" = 'evaluationSummary' AND f."bytes" <= $3)`,
    );
    expect(sql).toContain(
      `sum(f."bytes") OVER (ORDER BY f."bytes", f."key" ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)`,
    );
    expect(sql).toContain(`WHERE o."running" + s."bytes" <= $3`);
    // A field counts its name, its value and the punctuation between them.
    expect(sql).toContain(
      `octet_length(e."key") + octet_length(e."value"::text) + 6 AS "bytes"`,
    );
  });

  test("marks what it kept: trimmed, why, after how many days, and which fields went", () => {
    const sql: string = words(trim().sql);

    expect(sql).toContain(
      `jsonb_build_object('${EVIDENCE_TRUNCATED_FIELD}', true, 'evidenceTrimmedForAge', jsonb_build_object('note', $4::text, 'keptInFullForDays', $5::integer, 'removedFields', COALESCE((SELECT jsonb_agg(f."key" ORDER BY f."key") FROM "fields" f WHERE NOT EXISTS (SELECT 1 FROM "kept" k WHERE k."key" = f."key")), '[]'::jsonb)))`,
    );
  });

  test("the row's id and every size are parameters, never part of the statement", () => {
    const hostile: string = `'); DROP TABLE "Alert"; --`;
    const statement: { sql: string; params: Array<unknown> } = trim({
      id: hostile,
    });

    expect(statement.sql).not.toContain(hostile);
    expect(statement.params[0]).toBe(hostile);
    expect(statement.sql).not.toContain(String(CANDIDATE_MIN_STORED_BYTES));
    expect(statement.sql).not.toContain(String(KEPT_FIELDS_MAX_BYTES));
  });

  test("its sizes and days are whole positive numbers, whatever it is handed", () => {
    expect(
      trim({
        keptInFullForDays: 30.9,
        minStoredBytes: 0,
        keptFieldsMaxBytes: -1,
      }).params,
    ).toEqual([ID, 1, 1, TRIMMED_FOR_AGE_NOTE, 30]);
  });

  test("each table's own column", () => {
    for (const table of AGED_CHECK_TABLES) {
      const sql: string = buildTrimStatement({
        table,
        id: ID,
        keptInFullForDays: 90,
      }).sql;

      expect(sql).toContain(`UPDATE "${table}" t`);
      expect(sql).toContain(`SET "${STORED_LOG_COLUMNS[table]}" = r."log"`);
    }
  });
});

describe("buildMarkersOnlyStatement", () => {
  test("replaces a check by the markers alone, reading none of it, while it is still stored at 8 KB or more", () => {
    const id: string = rowId(StoredLogTable.Incident, 4);
    const statement: { sql: string; params: Array<unknown> } =
      buildMarkersOnlyStatement({
        table: StoredLogTable.Incident,
        id,
        keptInFullForDays: 365,
      });

    expect(words(statement.sql)).toBe(
      words(`UPDATE "Incident" t
SET "createdStateLog" = jsonb_build_object('isEvidenceTruncated', true, 'evidenceTrimmedForAge', jsonb_build_object('note', $3::text, 'keptInFullForDays', $4::integer, 'removedFields', '"all"'::jsonb))
WHERE t."_id" = $1::uuid
  AND pg_column_size(t."createdStateLog") >= $2
RETURNING t."_id"::text AS "id", pg_column_size(t."createdStateLog") AS "storedBytes"`),
    );
    expect(statement.params).toEqual([
      id,
      CANDIDATE_MIN_STORED_BYTES,
      TRIMMED_FOR_AGE_NOTE,
      365,
    ]);
  });
});

describe("isTooBigToTrim", () => {
  test("a statement timeout or the backend's memory: replaced by the markers", () => {
    for (const code of ["57014", "53200", "54000"]) {
      expect(isTooBigToTrim({ code })).toBe(true);
      expect(isTooBigToTrim({ driverError: { code } })).toBe(true);
    }
  });

  test("a lock waited for too long, a lost connection, anything else: tried again next run", () => {
    expect(isTooBigToTrim({ code: "55P03" })).toBe(false);
    expect(isTooBigToTrim(new Error("Connection terminated"))).toBe(false);
    expect(isTooBigToTrim(undefined)).toBe(false);
  });
});

describe("a cursor", () => {
  const ID: string = rowId(StoredLogTable.Alert, 1);

  test("is read back as the cache kept it, to the microsecond", () => {
    expect(
      readCursorText(
        JSON.stringify({ at: "2026-06-01T10:00:00.123456Z", id: ID }),
      ),
    ).toEqual({ at: "2026-06-01T10:00:00.123456Z", id: ID });
    // A cutoff: a time to the millisecond, and the id below every other.
    expect(
      readCursorText(
        JSON.stringify({ at: "2026-09-02T12:00:00.000Z", id: ZERO_UUID }),
      ),
    ).toEqual({ at: "2026-09-02T12:00:00.000Z", id: ZERO_UUID });
  });

  test.each([
    undefined,
    null,
    "",
    "not json",
    "42",
    "null",
    JSON.stringify({ at: "2026-06-01T10:00:00Z" }),
    JSON.stringify({ id: ID }),
    JSON.stringify({ at: "yesterday", id: ID }),
    JSON.stringify({ at: "2026-06-01 10:00:00", id: ID }),
    JSON.stringify({ at: "2026-06-01T10:00:00.1234567Z", id: ID }),
    JSON.stringify({ at: "2026-06-01T10:00:00Z", id: "not-an-id" }),
    JSON.stringify({ at: "2026-06-01T10:00:00Z", id: `${ID}' OR 1=1` }),
  ])("%p is none: the walk starts at the oldest row", (text: unknown) => {
    expect(readCursorText(text)).toBeUndefined();
  });

  test("is after another by age, to the microsecond, then by id", () => {
    const a: AgedCheckCursor = { at: "2026-06-01T10:00:00.123456Z", id: ID };

    expect(isCursorAfter(a, undefined)).toBe(true);
    expect(
      isCursorAfter(a, { at: "2026-06-01T10:00:00.123455Z", id: ID }),
    ).toBe(true);
    expect(
      isCursorAfter(a, { at: "2026-06-01T10:00:00.123457Z", id: ID }),
    ).toBe(false);
    expect(
      isCursorAfter(a, { at: "2026-06-01T10:00:01.000000Z", id: ID }),
    ).toBe(false);
    expect(
      isCursorAfter(a, {
        at: "2026-06-01T10:00:00.123456Z",
        id: rowId(StoredLogTable.Alert, 0),
      }),
    ).toBe(true);
    expect(isCursorAfter(a, a)).toBe(false);
  });

  test("a time to the millisecond is the same time to the microsecond: .123Z is .123000Z, before .123456Z", () => {
    const millis: AgedCheckCursor = {
      at: "2026-06-01T10:00:00.123Z",
      id: ZERO_UUID,
    };
    const micros: AgedCheckCursor = {
      at: "2026-06-01T10:00:00.123456Z",
      id: ID,
    };

    expect(isCursorAfter(micros, millis)).toBe(true);
    expect(isCursorAfter(millis, micros)).toBe(false);
    expect(
      isCursorAfter(
        { at: "2026-06-01T10:00:00.123000Z", id: ID },
        { at: "2026-06-01T10:00:00.123Z", id: ZERO_UUID },
      ),
    ).toBe(true);
    expect(
      isCursorAfter(
        { at: "2026-06-01T10:00:00Z", id: ID },
        { at: "2026-06-01T10:00:00.000000Z", id: ID },
      ),
    ).toBe(false);
  });

  test("a cutoff is before every row of its own age", () => {
    const cutoff: AgedCheckCursor = {
      at: "2026-09-02T12:00:00.000Z",
      id: ZERO_UUID,
    };

    expect(
      isCursorAfter({ at: "2026-09-02T12:00:00.000000Z", id: ID }, cutoff),
    ).toBe(true);
  });
});

describe("where a walk got to, in the cache", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is kept as JSON under its own namespace, a table a key, for 30 days", async () => {
    const setString: SpyInstance<typeof GlobalCache.setString> = jest
      .spyOn(GlobalCache, "setString")
      .mockResolvedValue(undefined);
    const cursor: AgedCheckCursor = {
      at: "2026-06-01T10:00:00.123456Z",
      id: rowId(StoredLogTable.Alert, 2),
    };

    await AgedStoredChecks.saveCursor(StoredLogTable.Alert, cursor);

    expect(setString).toHaveBeenCalledWith(
      CURSOR_CACHE_NAMESPACE,
      StoredLogTable.Alert,
      JSON.stringify(cursor),
      { expiresInSeconds: CURSOR_EXPIRES_IN_DAYS * 24 * 60 * 60 },
    );
  });

  test("is read back from there", async () => {
    const cursor: AgedCheckCursor = {
      at: "2026-06-01T10:00:00.123456Z",
      id: rowId(StoredLogTable.Incident, 2),
    };
    const getString: SpyInstance<typeof GlobalCache.getString> = jest
      .spyOn(GlobalCache, "getString")
      .mockResolvedValue(JSON.stringify(cursor));

    expect(await AgedStoredChecks.readCursor(StoredLogTable.Incident)).toEqual(
      cursor,
    );
    expect(getString).toHaveBeenCalledWith(
      CURSOR_CACHE_NAMESPACE,
      StoredLogTable.Incident,
    );
  });

  test("a cache that cannot be reached starts the walk at the oldest row, and keeps nothing, without failing the run", async () => {
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined as never;
    });
    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("Redis is down"));
    jest
      .spyOn(GlobalCache, "setString")
      .mockRejectedValue(new Error("Redis is down"));

    expect(
      await AgedStoredChecks.readCursor(StoredLogTable.Alert),
    ).toBeUndefined();
    await expect(
      AgedStoredChecks.saveCursor(StoredLogTable.Alert, {
        at: "2026-06-01T10:00:00.000000Z",
        id: rowId(StoredLogTable.Alert, 1),
      }),
    ).resolves.toBeUndefined();
  });
});

describe("how long checks are kept in full", () => {
  const originals: {
    isBillingEnabled: typeof AgedStoredChecks.isBillingEnabled;
    readServerLength: typeof AgedStoredChecks.readServerLength;
  } = {
    isBillingEnabled: AgedStoredChecks.isBillingEnabled,
    readServerLength: AgedStoredChecks.readServerLength,
  };

  afterEach(() => {
    Object.assign(AgedStoredChecks, originals);
    jest.restoreAllMocks();
  });

  function serverSays(
    value: unknown,
  ): SpyInstance<typeof GlobalConfigService.findOneById> {
    return jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockImplementation(async (): Promise<GlobalConfig | null> => {
        if (value === "no settings") {
          return null;
        }

        const config: GlobalConfig = new GlobalConfig();
        config.setColumnValue("fullCheckRetentionInDays", value as never);
        return config;
      });
  }

  test("a self-hosted server: its master admin's pick, read from its settings as root", async () => {
    const findOneById: SpyInstance<typeof GlobalConfigService.findOneById> =
      serverSays(180);

    AgedStoredChecks.isBillingEnabled = (): boolean => {
      return false;
    };

    expect(await AgedStoredChecks.readKeptInFullForDays()).toBe(180);

    const request: {
      id: { toString(): string };
      select: Record<string, unknown>;
      props: Record<string, unknown>;
    } = findOneById.mock.calls[0]![0] as never;

    expect(request.id.toString()).toBe("00000000-0000-0000-0000-000000000000");
    expect(request.select).toEqual({ fullCheckRetentionInDays: true });
    expect(request.props).toEqual({ isRoot: true });
  });

  test.each([
    [null, KEEP_EVERY_CHECK_IN_FULL],
    [0, KEEP_EVERY_CHECK_IN_FULL],
    ["no settings", KEEP_EVERY_CHECK_IN_FULL],
    [90, 90],
    [730, 730],
    // Written around the service: trims no more than the shortest pick.
    [7, 30],
  ])(
    "a server whose settings say %p keeps checks in full for %p days (0: Forever)",
    async (value: unknown, days: number) => {
      serverSays(value);

      expect(await AgedStoredChecks.readServerLength()).toBe(days);
    },
  );

  test("OneUptime Cloud: 90 days, whatever its settings say, which are not read", async () => {
    let read: number = 0;

    AgedStoredChecks.isBillingEnabled = (): boolean => {
      return true;
    };
    AgedStoredChecks.readServerLength = async (): Promise<number> => {
      read += 1;
      return KEEP_EVERY_CHECK_IN_FULL;
    };

    expect(await AgedStoredChecks.readKeptInFullForDays()).toBe(
      CLOUD_FULL_CHECK_RETENTION_IN_DAYS,
    );
    expect(read).toBe(0);
  });
});

/*
 * A stand-in for Postgres: each table's rows, with their age, their id and
 * the size each check is stored at; it answers the walk's reads as Postgres
 * would, by age then id, and the trims by what `answers` says.
 */
interface FakeRow {
  id: string;
  at: string;
  storedBytes: number;
  isTrimmedForAge?: boolean;
}

type TrimAnswer = { kind: "error"; error: unknown } | { kind: "gone" };

const TRIMMED_STORED_BYTES: number = 2100;
const MARKERS_STORED_BYTES: number = 240;

class FakeDatabase {
  public rows: Map<StoredLogTable, Array<FakeRow>> = new Map();
  public cursors: Map<StoredLogTable, AgedCheckCursor> = new Map();
  public statements: Array<{
    sql: string;
    params: Array<unknown>;
    statementTimeoutMs?: number;
    lockTimeoutMs?: number;
  }> = [];
  public answers: Map<string, Array<TrimAnswer>> = new Map();
  public failingTables: Set<StoredLogTable> = new Set<StoredLogTable>();
  // Called as each row is written: a test's clock moves here.
  public onWrite: (id: string) => void = (): void => {};

  public add(table: StoredLogTable, rows: Array<FakeRow>): void {
    this.rows.set(table, [...(this.rows.get(table) || []), ...rows]);
  }

  private tableOf(sql: string): StoredLogTable {
    return AGED_CHECK_TABLES.find((candidate: StoredLogTable): boolean => {
      return sql.includes(`"${candidate}" t`);
    })!;
  }

  public query(
    sql: string,
    params: Array<unknown>,
  ): Array<Record<string, unknown>> {
    this.statements.push({ sql, params });

    const table: StoredLogTable = this.tableOf(sql);

    if (this.failingTables.has(table)) {
      throw new Error(`${table} could not be read`);
    }

    const rows: Array<FakeRow> = [...(this.rows.get(table) || [])].sort(
      compareRows,
    );

    let index: number = 0;
    const before: string = params[index++] as string;
    const after: AgedCheckCursor | undefined = sql.includes(") > (")
      ? {
          at: params[index++] as string,
          id: params[index++] as string,
        }
      : undefined;

    const inWalk: Array<FakeRow> = rows.filter((row: FakeRow): boolean => {
      return (
        microsOf(row.at) < microsOf(before) &&
        (!after || compareRows(row, after) > 0)
      );
    });

    if (sql.includes("OFFSET")) {
      const offset: number = params[index] as number;
      const end: FakeRow | undefined = inWalk[offset];

      return end ? [{ at: end.at, id: end.id }] : [];
    }

    const through: AgedCheckCursor | undefined = sql.includes(") <= (")
      ? {
          at: params[index++] as string,
          id: params[index++] as string,
        }
      : undefined;
    const min: number = params[index] as number;

    return inWalk
      .filter((row: FakeRow): boolean => {
        return (
          (!through || compareRows(row, through) <= 0) && row.storedBytes >= min
        );
      })
      .map((row: FakeRow): Record<string, unknown> => {
        return { id: row.id, at: row.at, storedBytes: row.storedBytes };
      });
  }

  public statement(data: {
    sql: string;
    params: Array<unknown>;
    statementTimeoutMs: number;
    lockTimeoutMs: number;
  }): Array<Record<string, unknown>> {
    this.statements.push(data);

    const id: string = data.params[0] as string;
    const min: number = data.params[1] as number;
    const kind: string = data.sql.startsWith("WITH") ? "trim" : "markers";
    const answer: TrimAnswer | undefined = (
      this.answers.get(`${kind}:${id}`) || []
    ).shift();

    this.onWrite(id);

    if (answer?.kind === "error") {
      throw answer.error;
    }

    const row: FakeRow | undefined = [...this.rows.values()]
      .flat()
      .find((candidate: FakeRow): boolean => {
        return candidate.id === id;
      });

    if (
      answer?.kind === "gone" ||
      !row ||
      row.storedBytes < min ||
      (kind === "trim" && row.isTrimmedForAge)
    ) {
      return [];
    }

    row.storedBytes =
      kind === "trim" ? TRIMMED_STORED_BYTES : MARKERS_STORED_BYTES;
    row.isTrimmedForAge = true;

    return [{ id, storedBytes: row.storedBytes }];
  }

  public writes(): Array<{
    sql: string;
    params: Array<unknown>;
    statementTimeoutMs?: number;
    lockTimeoutMs?: number;
  }> {
    return this.statements.filter((statement: { sql: string }): boolean => {
      return statement.sql.includes("UPDATE");
    });
  }

  public writtenIds(): Array<string> {
    return this.writes().map(
      (statement: { params: Array<unknown> }): string => {
        return statement.params[0] as string;
      },
    );
  }
}

describe("AgedStoredChecks - a run, over a stand-in database", () => {
  let database: FakeDatabase;
  let clock: Date;
  let keptInFullForDays: number;
  let isBillingEnabled: boolean;
  let yields: number;
  const originals: Partial<typeof AgedStoredChecks> = {};

  const BIG: number = 26 * 1024;
  const SMALL: number = 2 * 1024;

  beforeEach(() => {
    database = new FakeDatabase();
    clock = new Date(NOW.getTime());
    keptInFullForDays = 90;
    isBillingEnabled = false;
    yields = 0;

    Object.assign(originals, {
      runQuery: AgedStoredChecks.runQuery,
      runStatement: AgedStoredChecks.runStatement,
      readCursor: AgedStoredChecks.readCursor,
      saveCursor: AgedStoredChecks.saveCursor,
      now: AgedStoredChecks.now,
      isBillingEnabled: AgedStoredChecks.isBillingEnabled,
      readServerLength: AgedStoredChecks.readServerLength,
    });

    AgedStoredChecks.runQuery = async (
      sql: string,
      params: Array<unknown>,
    ): Promise<Array<Record<string, unknown>>> => {
      return database.query(sql, params);
    };
    AgedStoredChecks.runStatement = async (data: {
      sql: string;
      params: Array<unknown>;
      statementTimeoutMs: number;
      lockTimeoutMs: number;
    }): Promise<Array<Record<string, unknown>>> => {
      return database.statement(data);
    };
    AgedStoredChecks.readCursor = async (
      table: StoredLogTable,
    ): Promise<AgedCheckCursor | undefined> => {
      return database.cursors.get(table);
    };
    AgedStoredChecks.saveCursor = async (
      table: StoredLogTable,
      cursor: AgedCheckCursor,
    ): Promise<void> => {
      database.cursors.set(table, cursor);
    };
    AgedStoredChecks.now = (): Date => {
      return new Date(clock.getTime());
    };
    AgedStoredChecks.isBillingEnabled = (): boolean => {
      return isBillingEnabled;
    };
    AgedStoredChecks.readServerLength = async (): Promise<number> => {
      return keptInFullForDays;
    };

    jest.spyOn(EventLoop, "yieldToEventLoop").mockImplementation(async () => {
      yields += 1;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined as never;
    });
  });

  afterEach(() => {
    Object.assign(AgedStoredChecks, originals);
    jest.restoreAllMocks();
  });

  // Rows of `table`, one a size, `daysAgo` old each, in id order.
  function seed(
    table: StoredLogTable,
    rows: Array<{ daysAgo: number; storedBytes: number; micros?: number }>,
    firstN: number = 1,
  ): Array<string> {
    const seeded: Array<FakeRow> = rows.map(
      (
        row: { daysAgo: number; storedBytes: number; micros?: number },
        n: number,
      ): FakeRow => {
        return {
          id: rowId(table, firstN + n),
          at: agedAt(row.daysAgo, row.micros || 0),
          storedBytes: row.storedBytes,
        };
      },
    );

    database.add(table, seeded);

    return seeded.map((row: FakeRow): string => {
      return row.id;
    });
  }

  function cutoffCursor(days: number): AgedCheckCursor {
    return {
      at: getCutoff(clock, days).toISOString(),
      id: ZERO_UUID,
    };
  }

  test("trims each big check older than the length, in every table, by one statement of its own with its timeouts, yielding between rows", async () => {
    const written: Array<string> = [];

    for (const table of AGED_CHECK_TABLES) {
      const ids: Array<string> = seed(table, [
        { daysAgo: 400, storedBytes: BIG },
        { daysAgo: 200, storedBytes: SMALL },
        { daysAgo: 91, storedBytes: BIG },
        { daysAgo: 89, storedBytes: BIG },
        { daysAgo: 1, storedBytes: BIG },
      ]);

      written.push(ids[0]!, ids[2]!);
    }

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary).toEqual({
      keptInFullForDays: 90,
      rowsTrimmed: 10,
      rowsReplacedByMarkers: 0,
      storedBytesBefore: 10 * BIG,
      storedBytesAfter: 10 * TRIMMED_STORED_BYTES,
      failedRows: 0,
      failedTables: 0,
      isCutShort: false,
      isLengthUnread: false,
    });

    expect(database.writtenIds()).toEqual(written);

    for (const write of database.writes()) {
      expect(write.sql.startsWith("WITH")).toBe(true);
      expect(write.statementTimeoutMs).toBe(STATEMENT_TIMEOUT_MS);
      expect(write.lockTimeoutMs).toBe(LOCK_TIMEOUT_MS);
      // The length it was kept in full for, in its marker.
      expect(write.params[4]).toBe(90);
    }

    expect(yields).toBe(10);

    // Every table walked to the cutoff, which its next run starts at.
    for (const table of AGED_CHECK_TABLES) {
      expect(database.cursors.get(table)).toEqual(cutoffCursor(90));
    }

    // The newer checks and the small one are as they were.
    for (const table of AGED_CHECK_TABLES) {
      const rows: Array<FakeRow> = database.rows.get(table)!;

      expect(
        rows.map((row: FakeRow): number => {
          return row.storedBytes;
        }),
      ).toEqual([TRIMMED_STORED_BYTES, SMALL, TRIMMED_STORED_BYTES, BIG, BIG]);
    }
  });

  test("walks each table by its own age column", async () => {
    await AgedStoredChecks.run();

    for (const table of AGED_CHECK_TABLES) {
      const reads: Array<string> = database.statements
        .filter((statement: { sql: string }): boolean => {
          return statement.sql.includes(`FROM "${table}" t`);
        })
        .map((statement: { sql: string }): string => {
          return statement.sql;
        });

      expect(reads.length).toBeGreaterThan(0);

      for (const sql of reads) {
        expect(sql).toContain(
          `ORDER BY t."${AGED_CHECK_TIME_COLUMNS[table]}" ASC, t."_id" ASC`,
        );
      }
    }
  });

  test("reads a page at a time, and keeps where it got to after each", async () => {
    const ids: Array<string> = seed(StoredLogTable.Alert, [
      { daysAgo: 500, storedBytes: BIG },
      { daysAgo: 400, storedBytes: SMALL },
      { daysAgo: 300, storedBytes: BIG },
      { daysAgo: 200, storedBytes: SMALL },
      { daysAgo: 100, storedBytes: BIG },
    ]);
    const saved: Array<AgedCheckCursor> = [];
    const save: typeof AgedStoredChecks.saveCursor =
      AgedStoredChecks.saveCursor;

    AgedStoredChecks.saveCursor = async (
      table: StoredLogTable,
      cursor: AgedCheckCursor,
    ): Promise<void> => {
      if (table === StoredLogTable.Alert) {
        saved.push(cursor);
      }
      await save(table, cursor);
    };

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run({
      limits: { ...DEFAULT_LIMITS, scanPageSize: 2 },
    });

    expect(summary.rowsTrimmed).toBe(3);
    expect(database.writtenIds()).toEqual([ids[0], ids[2], ids[4]]);
    expect(saved).toEqual([
      { at: agedAt(400), id: ids[1] },
      { at: agedAt(200), id: ids[3] },
      cutoffCursor(90),
    ]);

    const pageEnds: Array<{ params: Array<unknown> }> =
      database.statements.filter((statement: { sql: string }): boolean => {
        return (
          statement.sql.includes(`FROM "Alert" t`) &&
          statement.sql.includes("OFFSET")
        );
      });

    expect(pageEnds.length).toBe(3);
    expect(pageEnds[0]!.params[pageEnds[0]!.params.length - 1]).toBe(1);
  });

  test("the next run, an hour on, reads only the rows that aged past the length since", async () => {
    const ids: Array<string> = seed(StoredLogTable.IncidentStateTimeline, [
      { daysAgo: 300, storedBytes: BIG },
      // Aged past 90 days half an hour from now.
      { daysAgo: 90 - 1 / 48, storedBytes: BIG },
      { daysAgo: 10, storedBytes: BIG },
    ]);

    await AgedStoredChecks.run();

    expect(database.writtenIds()).toEqual([ids[0]]);

    database.statements.length = 0;
    clock = new Date(NOW.getTime() + 60 * 60 * 1000);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.rowsTrimmed).toBe(1);
    expect(database.writtenIds()).toEqual([ids[1]]);

    // From the last run's cutoff: the walk never reads the oldest row again.
    const candidates: { params: Array<unknown> } = database.statements.find(
      (statement: { sql: string }): boolean => {
        return (
          statement.sql.includes(`FROM "IncidentStateTimeline" t`) &&
          !statement.sql.includes("OFFSET")
        );
      },
    )!;

    expect(candidates.params.slice(0, 3)).toEqual([
      getCutoff(clock, 90).toISOString(),
      getCutoff(NOW, 90).toISOString(),
      ZERO_UUID,
    ]);
    expect(database.cursors.get(StoredLogTable.IncidentStateTimeline)).toEqual(
      cutoffCursor(90),
    );
  });

  test("a run at the cutoff reads nothing; an hour on, with nothing newly aged, two reads a table and no write", async () => {
    seed(StoredLogTable.Alert, [
      { daysAgo: 300, storedBytes: BIG },
      { daysAgo: 30, storedBytes: BIG },
    ]);

    await AgedStoredChecks.run();
    database.statements.length = 0;

    // The same moment: every walk is at the cutoff already.
    expect((await AgedStoredChecks.run()).rowsTrimmed).toBe(0);
    expect(database.statements).toEqual([]);

    clock = new Date(NOW.getTime() + 60 * 60 * 1000);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.rowsTrimmed).toBe(0);
    expect(database.writes()).toEqual([]);
    // Where the page ends, and its candidates: none, an hour's rows.
    expect(database.statements.length).toBe(2 * AGED_CHECK_TABLES.length);
  });

  test("rows of the same age are walked by id, and a walk cut short between them keeps its place to the microsecond", async () => {
    const ids: Array<string> = seed(StoredLogTable.MonitorStatusTimeline, [
      { daysAgo: 200, storedBytes: BIG, micros: 1 },
      { daysAgo: 200, storedBytes: BIG, micros: 1 },
      { daysAgo: 200, storedBytes: BIG, micros: 2 },
      { daysAgo: 200, storedBytes: BIG, micros: 999 },
    ]);

    // The budget runs out once two rows are written.
    let writes: number = 0;
    database.onWrite = (): void => {
      writes += 1;
      if (writes === 2) {
        clock = new Date(clock.getTime() + TRIM_TIME_BUDGET_MS);
      }
    };

    const first: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(first.isCutShort).toBe(true);
    expect(database.writtenIds()).toEqual([ids[0], ids[1]]);
    expect(database.cursors.get(StoredLogTable.MonitorStatusTimeline)).toEqual({
      at: agedAt(200, 1),
      id: ids[1],
    });

    database.statements.length = 0;
    database.onWrite = (): void => {};
    clock = new Date(NOW.getTime());

    const second: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(second.rowsTrimmed).toBe(2);
    expect(database.writtenIds()).toEqual([ids[2], ids[3]]);
  });

  test("Forever trims nothing, and reads nothing", async () => {
    keptInFullForDays = KEEP_EVERY_CHECK_IN_FULL;
    seed(StoredLogTable.Alert, [{ daysAgo: 3000, storedBytes: BIG }]);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary).toEqual({
      keptInFullForDays: KEEP_EVERY_CHECK_IN_FULL,
      rowsTrimmed: 0,
      rowsReplacedByMarkers: 0,
      storedBytesBefore: 0,
      storedBytesAfter: 0,
      failedRows: 0,
      failedTables: 0,
      isCutShort: false,
      isLengthUnread: false,
    });
    expect(database.statements).toEqual([]);
  });

  test("a length that cannot be read trims nothing, and says so", async () => {
    AgedStoredChecks.readServerLength = async (): Promise<number> => {
      throw new Error("The database is not reachable.");
    };
    seed(StoredLogTable.Alert, [{ daysAgo: 3000, storedBytes: BIG }]);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.isLengthUnread).toBe(true);
    expect(summary.rowsTrimmed).toBe(0);
    expect(database.statements).toEqual([]);
    expect(logger.error).toHaveBeenCalledWith(
      "Aged stored checks: how long checks are kept in full could not be read, so no check is trimmed this run.",
    );
  });

  test("OneUptime Cloud keeps checks in full for 90 days, whatever the server's settings say", async () => {
    isBillingEnabled = true;
    keptInFullForDays = KEEP_EVERY_CHECK_IN_FULL;

    const ids: Array<string> = seed(StoredLogTable.Incident, [
      { daysAgo: 120, storedBytes: BIG },
      { daysAgo: 60, storedBytes: BIG },
    ]);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.keptInFullForDays).toBe(CLOUD_FULL_CHECK_RETENTION_IN_DAYS);
    expect(database.writtenIds()).toEqual([ids[0]]);
  });

  test("a length made longer leaves what was trimmed, and the walk waits where it is until checks age past the new length", async () => {
    const ids: Array<string> = seed(StoredLogTable.Alert, [
      { daysAgo: 400, storedBytes: BIG },
      { daysAgo: 200, storedBytes: BIG },
      { daysAgo: 100, storedBytes: BIG },
    ]);

    await AgedStoredChecks.run();
    expect(database.writtenIds()).toEqual(ids);

    keptInFullForDays = 365;
    database.statements.length = 0;
    clock = new Date(NOW.getTime() + 60 * 60 * 1000);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.keptInFullForDays).toBe(365);
    expect(summary.rowsTrimmed).toBe(0);
    // Not one read: every walk is past the new cutoff.
    expect(database.statements).toEqual([]);
    // And stays where it was, never moved back.
    expect(database.cursors.get(StoredLogTable.Alert)).toEqual({
      at: getCutoff(NOW, 90).toISOString(),
      id: ZERO_UUID,
    });
  });

  test("a length made shorter trims what is newly past it, at the next run", async () => {
    keptInFullForDays = 365;

    const ids: Array<string> = seed(StoredLogTable.AlertStateTimeline, [
      { daysAgo: 400, storedBytes: BIG },
      { daysAgo: 200, storedBytes: BIG },
      { daysAgo: 40, storedBytes: BIG },
      { daysAgo: 20, storedBytes: BIG },
    ]);

    await AgedStoredChecks.run();
    expect(database.writtenIds()).toEqual([ids[0]]);

    keptInFullForDays = 30;
    database.statements.length = 0;

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.keptInFullForDays).toBe(30);
    expect(database.writtenIds()).toEqual([ids[1], ids[2]]);
  });

  test("where the cache lost the walk, it starts over at the oldest row: that costs reads, not writes", async () => {
    const ids: Array<string> = seed(StoredLogTable.Incident, [
      { daysAgo: 400, storedBytes: BIG },
      { daysAgo: 300, storedBytes: BIG },
    ]);

    await AgedStoredChecks.run();
    expect(database.writtenIds()).toEqual(ids);

    database.cursors.clear();
    database.statements.length = 0;

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.rowsTrimmed).toBe(0);
    expect(database.writes()).toEqual([]);
    expect(database.cursors.get(StoredLogTable.Incident)).toEqual(
      cutoffCursor(90),
    );
  });

  test("a row trimmed or deleted since its page was read is skipped, and the walk goes on", async () => {
    const ids: Array<string> = seed(StoredLogTable.Alert, [
      { daysAgo: 400, storedBytes: BIG },
      { daysAgo: 300, storedBytes: BIG },
    ]);

    database.answers.set(`trim:${ids[0]}`, [{ kind: "gone" }]);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.rowsTrimmed).toBe(1);
    expect(summary.storedBytesBefore).toBe(BIG);
    expect(database.writtenIds()).toEqual([ids[0], ids[1]]);
    expect(database.cursors.get(StoredLogTable.Alert)).toEqual(
      cutoffCursor(90),
    );
  });

  test("a check Postgres cannot trim within its limits is replaced by the markers alone", async () => {
    const ids: Array<string> = seed(StoredLogTable.IncidentStateTimeline, [
      { daysAgo: 400, storedBytes: 12 * 1024 * 1024 },
      { daysAgo: 300, storedBytes: BIG },
    ]);

    database.answers.set(`trim:${ids[0]}`, [
      {
        kind: "error",
        error: Object.assign(
          new Error("canceling statement due to statement timeout"),
          {
            code: "57014",
          },
        ),
      },
    ]);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.rowsTrimmed).toBe(1);
    expect(summary.rowsReplacedByMarkers).toBe(1);
    expect(summary.storedBytesBefore).toBe(12 * 1024 * 1024 + BIG);
    expect(summary.storedBytesAfter).toBe(
      MARKERS_STORED_BYTES + TRIMMED_STORED_BYTES,
    );

    const writes: Array<{ sql: string; params: Array<unknown> }> =
      database.writes();

    expect(
      writes.map((write: { sql: string; params: Array<unknown> }) => {
        return [
          write.params[0],
          write.sql.startsWith("WITH") ? "trim" : "markers",
        ];
      }),
    ).toEqual([
      [ids[0], "trim"],
      [ids[0], "markers"],
      [ids[1], "trim"],
    ]);
    expect(logger.warn).toHaveBeenCalledTimes(1);
  });

  test("a row that fails otherwise stops its table's walk there: the cursor stays on the row before, and the next run starts at it", async () => {
    const ids: Array<string> = seed(StoredLogTable.Alert, [
      { daysAgo: 400, storedBytes: BIG },
      { daysAgo: 300, storedBytes: BIG },
      { daysAgo: 200, storedBytes: BIG },
    ]);
    const others: Array<string> = seed(StoredLogTable.Incident, [
      { daysAgo: 400, storedBytes: BIG },
    ]);

    database.answers.set(`trim:${ids[1]}`, [
      {
        kind: "error",
        error: Object.assign(
          new Error("canceling statement due to lock timeout"),
          {
            code: "55P03",
          },
        ),
      },
    ]);

    const first: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(first.failedRows).toBe(1);
    expect(first.failedTables).toBe(0);
    expect(first.rowsTrimmed).toBe(2);
    expect(database.writtenIds()).toEqual([ids[0], ids[1], others[0]]);
    expect(database.cursors.get(StoredLogTable.Alert)).toEqual({
      at: agedAt(400),
      id: ids[0],
    });
    expect(logger.error).toHaveBeenCalledWith(
      `Aged stored checks: trimming Alert.createdStateLog of row ${ids[1]} failed. It is tried again next run.`,
    );

    database.statements.length = 0;

    const second: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(second.failedRows).toBe(0);
    expect(database.writtenIds()).toEqual([ids[1], ids[2]]);
    expect(database.cursors.get(StoredLogTable.Alert)).toEqual(
      cutoffCursor(90),
    );
  });

  test("a row whose markers cannot be written either fails, and is tried again next run", async () => {
    const ids: Array<string> = seed(StoredLogTable.Incident, [
      { daysAgo: 400, storedBytes: BIG },
    ]);

    database.answers.set(`trim:${ids[0]}`, [
      { kind: "error", error: { code: "53200" } },
    ]);
    database.answers.set(`markers:${ids[0]}`, [
      { kind: "error", error: new Error("Connection terminated") },
    ]);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.failedRows).toBe(1);
    expect(summary.rowsReplacedByMarkers).toBe(0);
    expect(database.cursors.get(StoredLogTable.Incident)).toBeUndefined();
  });

  test("the time budget stops a run between rows, keeping where it got to", async () => {
    const ids: Array<string> = seed(StoredLogTable.IncidentStateTimeline, [
      { daysAgo: 400, storedBytes: BIG },
      { daysAgo: 300, storedBytes: BIG },
      { daysAgo: 200, storedBytes: BIG },
    ]);

    database.onWrite = (): void => {
      clock = new Date(clock.getTime() + 1000);
    };

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run({
      timeBudgetMs: 1500,
    });

    expect(summary.isCutShort).toBe(true);
    expect(summary.rowsTrimmed).toBe(2);
    expect(database.writtenIds()).toEqual([ids[0], ids[1]]);
    expect(database.cursors.get(StoredLogTable.IncidentStateTimeline)).toEqual({
      at: agedAt(300),
      id: ids[1],
    });
    // The tables after it wait for the next run.
    expect(
      database.statements.some((statement: { sql: string }): boolean => {
        return statement.sql.includes(`"AlertStateTimeline" t`);
      }),
    ).toBe(false);
  });

  test("the job's deadline stops a run too", async () => {
    seed(StoredLogTable.IncidentStateTimeline, [
      { daysAgo: 400, storedBytes: BIG },
    ]);

    const deadline: JobDeadline = new JobDeadline({});
    deadline.end(new Error("lock lost"));

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run({
      deadline,
    });

    expect(summary.isCutShort).toBe(true);
    expect(database.statements).toEqual([]);
  });

  test("one table's failure is logged and the others go on", async () => {
    database.failingTables.add(StoredLogTable.AlertStateTimeline);

    const ids: Array<string> = seed(StoredLogTable.MonitorStatusTimeline, [
      { daysAgo: 400, storedBytes: BIG },
    ]);

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.failedTables).toBe(1);
    expect(database.writtenIds()).toEqual([ids[0]]);
    expect(logger.error).toHaveBeenCalledWith(
      "Aged stored checks: trimming the checks kept in AlertStateTimeline.stateChangeLog failed. It is tried again next run, from where its walk got to.",
    );
    expect(database.cursors.get(StoredLogTable.AlertStateTimeline)).toBe(
      undefined,
    );
  });

  test("a page whose end Postgres gives back unreadable fails its table, and writes nothing there", async () => {
    seed(StoredLogTable.Alert, [{ daysAgo: 400, storedBytes: BIG }]);

    const query: typeof AgedStoredChecks.runQuery = AgedStoredChecks.runQuery;

    AgedStoredChecks.runQuery = async (
      sql: string,
      params: Array<unknown>,
    ): Promise<Array<Record<string, unknown>>> => {
      if (sql.includes(`"Alert" t`) && sql.includes("OFFSET")) {
        return [{ at: "not a time", id: "not an id" }];
      }

      return await query(sql, params);
    };

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.failedTables).toBe(1);
    expect(database.writes()).toEqual([]);
  });

  test("a candidate Postgres gives back unreadable is passed over", async () => {
    const ids: Array<string> = seed(StoredLogTable.Alert, [
      { daysAgo: 400, storedBytes: BIG },
    ]);

    const query: typeof AgedStoredChecks.runQuery = AgedStoredChecks.runQuery;

    AgedStoredChecks.runQuery = async (
      sql: string,
      params: Array<unknown>,
    ): Promise<Array<Record<string, unknown>>> => {
      const rows: Array<Record<string, unknown>> = await query(sql, params);

      if (sql.includes(`"Alert" t`) && !sql.includes("OFFSET")) {
        return [{ id: "x", at: "y", storedBytes: BIG }, ...rows];
      }

      return rows;
    };

    const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

    expect(summary.rowsTrimmed).toBe(1);
    expect(database.writtenIds()).toEqual([ids[0]]);
  });

  test("trimRow never throws: a failure is reported as one", async () => {
    AgedStoredChecks.runStatement = async (): Promise<
      Array<Record<string, unknown>>
    > => {
      throw new Error("Connection terminated");
    };

    await expect(
      AgedStoredChecks.trimRow({
        table: StoredLogTable.Alert,
        candidate: {
          id: rowId(StoredLogTable.Alert, 1),
          at: agedAt(400),
          storedBytes: BIG,
        },
        keptInFullForDays: 90,
      }),
    ).resolves.toEqual({ outcome: TrimOutcome.Failed, storedBytesAfter: 0 });
  });
});
