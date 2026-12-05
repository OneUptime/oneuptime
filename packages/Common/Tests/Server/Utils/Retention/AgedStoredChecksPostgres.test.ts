import Entities from "../../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import AgedStoredChecks, {
  AGED_CHECK_TABLES,
  AGED_CHECK_TIME_COLUMNS,
  AgedCheckCursor,
  AgedStoredChecksSummary,
  CANDIDATE_MIN_STORED_BYTES,
  DEFAULT_LIMITS,
  LOCK_TIMEOUT_MS,
  STATEMENT_TIMEOUT_MS,
  TRIMMED_FOR_AGE_FIELD,
  TRIMMED_FOR_AGE_NOTE,
  TRIMMED_MAX_JSON_BYTES,
  ZERO_UUID,
  buildPageCandidatesStatement,
  buildPageEndStatement,
  getCutoff,
} from "../../../../Server/Utils/Retention/AgedStoredChecks";
import {
  STORED_LOG_COLUMNS,
  StoredLogTable,
} from "../../../../Server/Utils/Retention/StoredLogScreenshots";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { KEEP_EVERY_CHECK_IN_FULL } from "../../../../Types/Retention/StoredCheckRetention";
import { getChangeLogFindings } from "../../../../Utils/Monitor/StatusChangeCauseWording";
import StoredCheckEvidence from "../../../../Utils/Monitor/StoredCheckEvidence";
import crypto from "crypto";
import timers from "timers";
import { DataSource, QueryRunner } from "typeorm";

/*
 * TRIMMING THE CHECKS INCIDENTS, ALERTS AND STATUS CHANGES KEEP, ONCE THEY
 * ARE OLD, against a migrated Postgres (issue #12203): the real statements,
 * through the real transaction runner, over rows written as the product
 * writes them - a Website monitor's check of 90 KB of HTML, stored past
 * the threshold, behind each of the five tables' records. Pinned:
 *
 *   - each record older than the length keeps its evaluation summary - and
 *     View Cause the findings it words - and its smaller fields, loses its
 *     response body, and says so (isEvidenceTruncated,
 *     evidenceTrimmedForAge), within 16 KB; what it takes as stored drops
 *     to a fraction;
 *   - records newer than the length, small checks and records with no
 *     check are not written at all - not even a new row version (xmin) -
 *     nor are "updatedAt" and "version" of the rows trimmed; a deleted
 *     record is trimmed too;
 *   - the cutoff to the microsecond: a check of the cutoff's own moment is
 *     kept in full, one a microsecond older is trimmed;
 *   - a second walk writes nothing;
 *   - a summary too big to keep goes, and the smaller fields stay, the
 *     smallest first, within the limit;
 *   - a check Postgres cannot trim within its statement timeout is
 *     replaced by the markers alone, with the real timeout error;
 *   - a walk keeps where it got to to the microsecond, as Postgres gives it;
 *   - Forever trims nothing; the length is read from the server's settings,
 *     a new server's at 90 days;
 *   - each walk reads through an index on its age column.
 *
 * Opt in with RUN_POSTGRES_AGED_STORED_CHECKS_TESTS=true against a database
 * the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_AGED_STORED_CHECKS_TESTS=true \
 *   AGED_STORED_CHECKS_TEST_DATABASE_HOST=127.0.0.1 \
 *   AGED_STORED_CHECKS_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Utils/Retention/AgedStoredChecksPostgres.test.ts
 *
 * Every row is written under a project of the test's own, deleted
 * afterwards, and dated in a year of each test's own, long past: each walk
 * starts at that year, through the cursor seam, and the clock is that
 * year's June, so the walk covers only that test's rows.
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_AGED_STORED_CHECKS_TESTS"] === "true"
    ? describe
    : describe.skip;

const PROJECT_NAME: string = "Aged stored checks test";

// This run's ids: ffffffff-<run>-4fff-8<test>-<n>, above any random id.
const RUN: string = crypto.randomBytes(2).toString("hex");

function rowId(test: number, n: number): string {
  return `ffffffff-${RUN}-4fff-8${test.toString(16).padStart(3, "0")}-${n.toString(16).padStart(12, "0")}`;
}

// Each test's own year, long past, so no walk reaches another test's rows.
function yearOf(test: number): number {
  return 1990 + test;
}

// A moment of a test's year, as Postgres keeps it: "01-10", "10:00:00.000000".
function at(test: number, monthDay: string, time: string = "10:00:00"): string {
  return `${yearOf(test)}-${monthDay}T${time}Z`;
}

// The test's clock: its year's June. 90 days before is March 3rd.
function nowOf(test: number): Date {
  return new Date(`${yearOf(test)}-06-01T00:00:00.000Z`);
}

/*
 * HTML as a status page serves it: rows of markup with a random id each,
 * so Postgres cannot compress it away. About 90 KB.
 */
function html(rows: number = 520): string {
  const lines: Array<string> = [];

  for (let n: number = 0; n < rows; n++) {
    lines.push(
      `<li class="status-row"><span class="name">Service ${n}</span><span class="state">${["Operational", "Degraded", "Down"][n % 3]}</span><a href="/incidents/${crypto.randomBytes(16).toString("hex")}">details</a></li>`,
    );
  }

  return `<!DOCTYPE html><html><head><title>Status</title></head><body><ul>${lines.join("\n")}</ul></body></html>`;
}

const SUMMARY: JSONObject = {
  evaluatedAt: "2001-01-10T10:00:00.000Z",
  criteriaResults: [
    {
      criteriaId: "c-offline",
      criteriaName: "Offline",
      met: true,
      filters: [
        {
          checkOn: "Response Status Code",
          met: true,
          message:
            "Response Status Code was 503, at or above the 500 threshold.",
          messageSentence: {
            template: "{0} was {1}, at or above the {2} threshold.",
            values: ["Response Status Code", "503", "500"],
          },
        },
        {
          checkOn: "Is Online",
          met: true,
          message: "Monitor is offline.",
          messageSentence: { template: "Monitor is offline.", values: [] },
        },
      ],
    },
  ],
  events: [{ type: "monitor-status-changed", title: "Status changed to Down" }],
};

const HEADERS: JSONObject = {
  "content-type": "text/html; charset=utf-8",
  "cache-control": "public, max-age=0, must-revalidate",
  date: "Wed, 10 Jan 2001 10:00:00 GMT",
  server: "nginx",
  "strict-transport-security": "max-age=31536000; includeSubDomains",
  "x-frame-options": "SAMEORIGIN",
  "x-content-type-options": "nosniff",
  vary: "Accept-Encoding",
  etag: 'W/"16a2f-abcdef0123456789"',
  connection: "keep-alive",
};

// A Website monitor's check, as a record keeps it.
function websiteCheck(body: string = html()): JSONObject {
  return {
    monitorId: "6c9b6a52-3f3e-4c4a-8c1e-3a9a2f1f2b10",
    probeId: "9e0f3c1e-7a51-4bb1-a0c3-5f5d6f7a8b90",
    monitorStepId: "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e",
    isOnline: false,
    responseCode: 503,
    responseTimeInMs: 412.53,
    responseHeaders: HEADERS,
    responseBody: body,
    monitorDestination: "https://status.example.com/",
    monitoredAt: "2001-01-10T10:00:00.000Z",
    failureCause: "Response Status Code was 503.",
    evaluationSummary: SUMMARY,
  };
}

// An API monitor's check with a small JSON body: stored under the threshold.
function apiCheck(): JSONObject {
  return {
    monitorStepId: "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e",
    isOnline: true,
    responseCode: 200,
    responseTimeInMs: 88.1,
    responseBody: { ok: true, version: "1.2.3" },
    evaluationSummary: SUMMARY,
  };
}

interface RowState {
  id: string;
  xmin: string;
  updatedAt: string;
  version: number;
  log: string | null;
  storedBytes: number | null;
}

describePostgres(
  "trimming aged stored checks against a migrated Postgres",
  () => {
    let database: DataSource;
    let projectId: string;
    let incidentStateId: string;
    let incidentSeverityId: string;
    let alertStateId: string;
    let alertSeverityId: string;
    let monitorStatusId: string;
    let monitorId: string;

    let clock: Date = new Date();
    let keptInFullForDays: number = 90;
    let forceTrimTimeoutMs: number | undefined = undefined;

    const cursors: Map<StoredLogTable, AgedCheckCursor> = new Map<
      StoredLogTable,
      AgedCheckCursor
    >();
    const savedCursors: Array<{
      table: StoredLogTable;
      cursor: AgedCheckCursor;
    }> = [];
    const statements: Array<{ sql: string; params: Array<unknown> }> = [];
    const timeouts: Array<{
      statementTimeoutMs: number;
      lockTimeoutMs: number;
    }> = [];

    const originals: {
      runQuery: typeof AgedStoredChecks.runQuery;
      runStatement: typeof AgedStoredChecks.runStatement;
      readCursor: typeof AgedStoredChecks.readCursor;
      saveCursor: typeof AgedStoredChecks.saveCursor;
      now: typeof AgedStoredChecks.now;
      isBillingEnabled: typeof AgedStoredChecks.isBillingEnabled;
      readServerLength: typeof AgedStoredChecks.readServerLength;
    } = {
      runQuery: AgedStoredChecks.runQuery,
      runStatement: AgedStoredChecks.runStatement,
      readCursor: AgedStoredChecks.readCursor,
      saveCursor: AgedStoredChecks.saveCursor,
      now: AgedStoredChecks.now,
      isBillingEnabled: AgedStoredChecks.isBillingEnabled,
      readServerLength: AgedStoredChecks.readServerLength,
    };

    const id: () => string = (): string => {
      return ObjectID.generate().toString();
    };

    // Each walk of `test` starts at its year and the clock is its June.
    function startWalksAt(test: number): void {
      clock = nowOf(test);

      for (const table of AGED_CHECK_TABLES) {
        cursors.set(table, {
          at: `${yearOf(test)}-01-01T00:00:00.000000Z`,
          id: ZERO_UUID,
        });
      }
    }

    async function insertAlert(
      rowIdText: string,
      log: JSONObject | null,
      createdAt: string,
      deletedAt: string | null = null,
    ): Promise<void> {
      await database.query(
        `INSERT INTO "Alert" ("_id","projectId","title","currentAlertStateId","alertSeverityId","version","createdStateLog","createdAt","updatedAt","deletedAt") VALUES ($1,$2,'Website down',$3,$4,1,$5::jsonb,$6::timestamptz,$6::timestamptz,$7::timestamptz)`,
        [
          rowIdText,
          projectId,
          alertStateId,
          alertSeverityId,
          log === null ? null : JSON.stringify(log),
          createdAt,
          deletedAt,
        ],
      );
    }

    async function insertIncident(
      rowIdText: string,
      log: JSONObject | null,
      declaredAt: string,
    ): Promise<void> {
      await database.query(
        `INSERT INTO "Incident" ("_id","projectId","title","slug","currentIncidentStateId","incidentSeverityId","version","createdStateLog","declaredAt","createdAt","updatedAt") VALUES ($1,$2,'Website down',$3,$4,$5,1,$6::jsonb,$7::timestamptz,$7::timestamptz,$7::timestamptz)`,
        [
          rowIdText,
          projectId,
          `incident-${rowIdText}`,
          incidentStateId,
          incidentSeverityId,
          log === null ? null : JSON.stringify(log),
          declaredAt,
        ],
      );
    }

    async function insertAlertState(
      rowIdText: string,
      alertId: string,
      log: JSONObject | null,
      startsAt: string,
    ): Promise<void> {
      await database.query(
        `INSERT INTO "AlertStateTimeline" ("_id","projectId","alertId","alertStateId","version","startsAt","createdAt","updatedAt","stateChangeLog") VALUES ($1,$2,$3,$4,1,$5::timestamptz,$5::timestamptz,$5::timestamptz,$6::jsonb)`,
        [
          rowIdText,
          projectId,
          alertId,
          alertStateId,
          startsAt,
          log === null ? null : JSON.stringify(log),
        ],
      );
    }

    async function insertIncidentState(
      rowIdText: string,
      incidentId: string,
      log: JSONObject | null,
      startsAt: string,
    ): Promise<void> {
      await database.query(
        `INSERT INTO "IncidentStateTimeline" ("_id","projectId","incidentId","incidentStateId","version","startsAt","createdAt","updatedAt","stateChangeLog") VALUES ($1,$2,$3,$4,1,$5::timestamptz,$5::timestamptz,$5::timestamptz,$6::jsonb)`,
        [
          rowIdText,
          projectId,
          incidentId,
          incidentStateId,
          startsAt,
          log === null ? null : JSON.stringify(log),
        ],
      );
    }

    async function insertMonitorStatus(
      rowIdText: string,
      log: JSONObject | null,
      startsAt: string,
    ): Promise<void> {
      await database.query(
        `INSERT INTO "MonitorStatusTimeline" ("_id","projectId","monitorId","monitorStatusId","version","startsAt","createdAt","updatedAt","statusChangeLog") VALUES ($1,$2,$3,$4,1,$5::timestamptz,$5::timestamptz,$5::timestamptz,$6::jsonb)`,
        [
          rowIdText,
          projectId,
          monitorId,
          monitorStatusId,
          startsAt,
          log === null ? null : JSON.stringify(log),
        ],
      );
    }

    async function stateOf(
      table: StoredLogTable,
      rowIdText: string,
    ): Promise<RowState> {
      const column: string = STORED_LOG_COLUMNS[table];
      const rows: Array<RowState> = await database.query(
        `SELECT "_id"::text AS "id", xmin::text AS "xmin", "updatedAt"::text AS "updatedAt", "version", "${column}"::text AS "log", pg_column_size("${column}") AS "storedBytes" FROM "${table}" WHERE "_id" = $1::uuid`,
        [rowIdText],
      );

      return rows[0]!;
    }

    function parsed(state: RowState): JSONObject {
      return JSON.parse(state.log!) as JSONObject;
    }

    function trimWrites(): Array<{ sql: string; params: Array<unknown> }> {
      return statements.filter((statement: { sql: string }): boolean => {
        return statement.sql.includes("UPDATE");
      });
    }

    // A trimmed website check: what it kept, what it lost, what it says.
    function expectTrimmedSummary(log: JSONObject, days: number): void {
      const whole: JSONObject = websiteCheck("");

      expect(log["evaluationSummary"]).toEqual(SUMMARY);
      expect(getChangeLogFindings(log)).toEqual(getChangeLogFindings(whole));
      expect(getChangeLogFindings(log).length).toBe(2);

      for (const field of [
        "monitorId",
        "probeId",
        "monitorStepId",
        "isOnline",
        "responseCode",
        "responseTimeInMs",
        "responseHeaders",
        "monitorDestination",
        "monitoredAt",
        "failureCause",
      ]) {
        expect({ field, value: log[field] }).toEqual({
          field,
          value: whole[field],
        });
      }

      expect(log["responseBody"]).toBeUndefined();
      expect(log["isEvidenceTruncated"]).toBe(true);
      expect(log[TRIMMED_FOR_AGE_FIELD]).toEqual({
        note: TRIMMED_FOR_AGE_NOTE,
        keptInFullForDays: days,
        removedFields: ["responseBody"],
      });
      expect(StoredCheckEvidence.isTrimmed(log)).toBe(true);
      expect(StoredCheckEvidence.isTrimmedForAge(log)).toBe(true);
      expect(
        Buffer.byteLength(JSON.stringify(log), "utf8"),
      ).toBeLessThanOrEqual(TRIMMED_MAX_JSON_BYTES);
    }

    beforeAll(async () => {
      /*
       * The walk yields between rows with setImmediate, which Common's jsdom
       * environment has not: the real Node one, for this suite.
       */
      if (typeof globalThis.setImmediate !== "function") {
        globalThis.setImmediate =
          timers.setImmediate as typeof globalThis.setImmediate;
      }

      database = new DataSource({
        type: "postgres",
        host:
          process.env["AGED_STORED_CHECKS_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["AGED_STORED_CHECKS_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["AGED_STORED_CHECKS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        synchronize: false,
      });
      await database.initialize();

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);

      await database.query(`DELETE FROM "Project" WHERE "name" = $1`, [
        PROJECT_NAME,
      ]);

      projectId = id();
      await database.query(
        `INSERT INTO "Project" ("_id","name","slug","version") VALUES ($1,$2,$3,1)`,
        [projectId, PROJECT_NAME, `aged-stored-checks-${projectId}`],
      );

      incidentStateId = id();
      incidentSeverityId = id();
      alertStateId = id();
      alertSeverityId = id();
      monitorStatusId = id();
      monitorId = id();

      await database.query(
        `INSERT INTO "IncidentState" ("_id","projectId","name","slug","color","order","version","isCreatedState") VALUES ($1,$2,'Created',$3,'#000000',1,1,true)`,
        [incidentStateId, projectId, `created-${projectId}`],
      );
      await database.query(
        `INSERT INTO "IncidentSeverity" ("_id","projectId","name","slug","color","order","version") VALUES ($1,$2,'High',$3,'#ff0000',1,1)`,
        [incidentSeverityId, projectId, `high-${projectId}`],
      );
      await database.query(
        `INSERT INTO "AlertState" ("_id","projectId","name","color","order","version","isCreatedState") VALUES ($1,$2,'Created','#000000',1,1,true)`,
        [alertStateId, projectId],
      );
      await database.query(
        `INSERT INTO "AlertSeverity" ("_id","projectId","name","slug","color","order","version") VALUES ($1,$2,'High',$3,'#ff0000',1,1)`,
        [alertSeverityId, projectId, `high-${projectId}`],
      );
      await database.query(
        `INSERT INTO "MonitorStatus" ("_id","projectId","name","slug","color","priority","version","isOfflineState") VALUES ($1,$2,'Offline',$3,'#ff0000',2,1,true)`,
        [monitorStatusId, projectId, `offline-${projectId}`],
      );
      await database.query(
        `INSERT INTO "Monitor" ("_id","projectId","name","slug","monitorType","currentMonitorStatusId","version") VALUES ($1,$2,'Status page',$3,'Website',$4,1)`,
        [monitorId, projectId, `monitor-${monitorId}`, monitorStatusId],
      );

      AgedStoredChecks.readCursor = async (
        table: StoredLogTable,
      ): Promise<AgedCheckCursor | undefined> => {
        return cursors.get(table);
      };
      AgedStoredChecks.saveCursor = async (
        table: StoredLogTable,
        cursor: AgedCheckCursor,
      ): Promise<void> => {
        savedCursors.push({ table, cursor });
        cursors.set(table, cursor);
      };
      AgedStoredChecks.now = (): Date => {
        return new Date(clock.getTime());
      };
      AgedStoredChecks.isBillingEnabled = (): boolean => {
        return false;
      };
      AgedStoredChecks.readServerLength = async (): Promise<number> => {
        return keptInFullForDays;
      };
      AgedStoredChecks.runQuery = async (
        sql: string,
        params: Array<unknown>,
      ): Promise<Array<Record<string, unknown>>> => {
        statements.push({ sql, params });
        return await originals.runQuery(sql, params);
      };
      AgedStoredChecks.runStatement = async (data: {
        sql: string;
        params: Array<unknown>;
        statementTimeoutMs: number;
        lockTimeoutMs: number;
      }): Promise<Array<Record<string, unknown>>> => {
        statements.push({ sql: data.sql, params: data.params });
        timeouts.push({
          statementTimeoutMs: data.statementTimeoutMs,
          lockTimeoutMs: data.lockTimeoutMs,
        });

        return await originals.runStatement({
          ...data,
          statementTimeoutMs:
            forceTrimTimeoutMs !== undefined && data.sql.startsWith("WITH")
              ? forceTrimTimeoutMs
              : data.statementTimeoutMs,
        });
      };
    }, 120000);

    beforeEach(() => {
      statements.length = 0;
      timeouts.length = 0;
      savedCursors.length = 0;
      forceTrimTimeoutMs = undefined;
      keptInFullForDays = 90;
    });

    afterAll(async () => {
      Object.assign(AgedStoredChecks, originals);

      if (!database?.isInitialized) {
        return;
      }

      for (const table of [
        "AlertStateTimeline",
        "IncidentStateTimeline",
        "MonitorStatusTimeline",
        "Alert",
        "Incident",
        "Monitor",
      ]) {
        await database.query(`DELETE FROM "${table}" WHERE "projectId" = $1`, [
          projectId,
        ]);
      }

      await database.query(`DELETE FROM "Project" WHERE "_id" = $1`, [
        projectId,
      ]);
      await database.destroy();
      jest.restoreAllMocks();
    }, 120000);

    test("a website check of 90 KB of HTML is stored past the threshold, compressed", async () => {
      const test: number = 1;
      const probe: string = rowId(test, 1);
      const check: JSONObject = websiteCheck();

      await insertMonitorStatus(probe, check, at(test, "01-10"));

      const state: RowState = await stateOf(
        StoredLogTable.MonitorStatusTimeline,
        probe,
      );

      expect(Buffer.byteLength(JSON.stringify(check), "utf8")).toBeGreaterThan(
        85 * 1024,
      );
      expect(state.storedBytes).toBeGreaterThanOrEqual(
        CANDIDATE_MIN_STORED_BYTES,
      );
      expect(Buffer.byteLength(state.log!, "utf8")).toBeGreaterThan(
        state.storedBytes!,
      );

      await database.query(
        `DELETE FROM "MonitorStatusTimeline" WHERE "_id" = $1::uuid`,
        [probe],
      );
    }, 120000);

    test("every record older than the length keeps its summary, in each of the five tables; newer, small and empty ones are not written; a second walk writes nothing", async () => {
      const test: number = 2;

      const oldAlert: string = rowId(test, 1);
      const deletedAlert: string = rowId(test, 2);
      const newAlert: string = rowId(test, 3);
      const smallAlert: string = rowId(test, 4);
      const emptyAlert: string = rowId(test, 5);
      const oldIncident: string = rowId(test, 6);
      const newIncident: string = rowId(test, 7);
      const oldAlertState: string = rowId(test, 8);
      const newAlertState: string = rowId(test, 9);
      const oldIncidentState: string = rowId(test, 10);
      const smallIncidentState: string = rowId(test, 11);
      const oldStatus: string = rowId(test, 12);
      const newStatus: string = rowId(test, 13);
      const emptyStatus: string = rowId(test, 14);

      await insertAlert(oldAlert, websiteCheck(), at(test, "01-10"));
      await insertAlert(
        deletedAlert,
        websiteCheck(),
        at(test, "01-11"),
        at(test, "01-12"),
      );
      await insertAlert(newAlert, websiteCheck(), at(test, "04-01"));
      await insertAlert(smallAlert, apiCheck(), at(test, "01-13"));
      await insertAlert(emptyAlert, null, at(test, "01-14"));
      await insertIncident(oldIncident, websiteCheck(), at(test, "02-01"));
      await insertIncident(newIncident, websiteCheck(), at(test, "05-01"));
      await insertAlertState(
        oldAlertState,
        oldAlert,
        websiteCheck(),
        at(test, "01-10"),
      );
      await insertAlertState(
        newAlertState,
        newAlert,
        websiteCheck(),
        at(test, "04-01"),
      );
      await insertIncidentState(
        oldIncidentState,
        oldIncident,
        websiteCheck(),
        at(test, "02-01"),
      );
      await insertIncidentState(
        smallIncidentState,
        oldIncident,
        apiCheck(),
        at(test, "02-02"),
      );
      await insertMonitorStatus(oldStatus, websiteCheck(), at(test, "03-01"));
      await insertMonitorStatus(newStatus, websiteCheck(), at(test, "03-04"));
      await insertMonitorStatus(emptyStatus, null, at(test, "01-05"));

      const trimmed: Array<[StoredLogTable, string]> = [
        [StoredLogTable.Alert, oldAlert],
        [StoredLogTable.Alert, deletedAlert],
        [StoredLogTable.Incident, oldIncident],
        [StoredLogTable.AlertStateTimeline, oldAlertState],
        [StoredLogTable.IncidentStateTimeline, oldIncidentState],
        [StoredLogTable.MonitorStatusTimeline, oldStatus],
      ];
      const untouched: Array<[StoredLogTable, string]> = [
        [StoredLogTable.Alert, newAlert],
        [StoredLogTable.Alert, smallAlert],
        [StoredLogTable.Alert, emptyAlert],
        [StoredLogTable.Incident, newIncident],
        [StoredLogTable.AlertStateTimeline, newAlertState],
        [StoredLogTable.IncidentStateTimeline, smallIncidentState],
        [StoredLogTable.MonitorStatusTimeline, newStatus],
        [StoredLogTable.MonitorStatusTimeline, emptyStatus],
      ];

      const before: Map<string, RowState> = new Map<string, RowState>();

      for (const [table, rowIdText] of [...trimmed, ...untouched]) {
        before.set(rowIdText, await stateOf(table, rowIdText));
      }

      startWalksAt(test);

      const summary: AgedStoredChecksSummary = await AgedStoredChecks.run({
        limits: { ...DEFAULT_LIMITS, scanPageSize: 2 },
      });

      expect(summary.keptInFullForDays).toBe(90);
      expect(summary.rowsTrimmed).toBe(trimmed.length);
      expect(summary.rowsReplacedByMarkers).toBe(0);
      expect(summary.failedRows).toBe(0);
      expect(summary.failedTables).toBe(0);
      expect(summary.isCutShort).toBe(false);

      // One UPDATE a trimmed row, each with its own timeouts.
      expect(trimWrites().length).toBe(trimmed.length);
      expect(timeouts).toEqual(
        trimmed.map(() => {
          return {
            statementTimeoutMs: STATEMENT_TIMEOUT_MS,
            lockTimeoutMs: LOCK_TIMEOUT_MS,
          };
        }),
      );

      let storedBefore: number = 0;
      let storedAfter: number = 0;

      for (const [table, rowIdText] of trimmed) {
        const was: RowState = before.get(rowIdText)!;
        const is: RowState = await stateOf(table, rowIdText);

        expectTrimmedSummary(parsed(is), 90);

        // A storage change, not an edit: no new updatedAt, no new version.
        expect(is.updatedAt).toBe(was.updatedAt);
        expect(is.version).toBe(was.version);
        expect(is.xmin).not.toBe(was.xmin);

        // A fraction of what the whole check took as stored.
        expect(is.storedBytes!).toBeLessThan(was.storedBytes! / 5);

        storedBefore += was.storedBytes!;
        storedAfter += is.storedBytes!;
      }

      expect(summary.storedBytesBefore).toBe(storedBefore);
      /*
       * After, as the UPDATE's RETURNING measures the value it wrote: what
       * the row then stores, but for a varlena header's bytes.
       */
      expect(
        Math.abs(summary.storedBytesAfter - storedAfter),
      ).toBeLessThanOrEqual(4 * trimmed.length);
      expect(storedAfter).toBeLessThan(storedBefore / 5);

      for (const [table, rowIdText] of untouched) {
        expect(await stateOf(table, rowIdText)).toEqual(before.get(rowIdText));
      }

      // Each walk ran to the cutoff, which its next run starts at.
      for (const table of AGED_CHECK_TABLES) {
        expect(cursors.get(table)).toEqual({
          at: getCutoff(nowOf(test), 90).toISOString(),
          id: ZERO_UUID,
        });
      }

      // A second walk, from the start of the year again: nothing to write.
      const afterFirst: Map<string, RowState> = new Map<string, RowState>();

      for (const [table, rowIdText] of trimmed) {
        afterFirst.set(rowIdText, await stateOf(table, rowIdText));
      }

      statements.length = 0;
      startWalksAt(test);

      const second: AgedStoredChecksSummary = await AgedStoredChecks.run();

      expect(second.rowsTrimmed).toBe(0);
      expect(trimWrites()).toEqual([]);

      for (const [table, rowIdText] of trimmed) {
        expect(await stateOf(table, rowIdText)).toEqual(
          afterFirst.get(rowIdText),
        );
      }
    }, 180000);

    test("the cutoff, to the microsecond: a check of the cutoff's own moment is kept in full, one a microsecond older is trimmed", async () => {
      const test: number = 3;
      const cutoff: Date = getCutoff(nowOf(test), 90);

      expect(cutoff.toISOString()).toBe(`${yearOf(test)}-03-03T00:00:00.000Z`);

      const older: string = rowId(test, 1);
      const atCutoff: string = rowId(test, 2);

      await insertMonitorStatus(
        older,
        websiteCheck(),
        at(test, "03-02", "23:59:59.999999"),
      );
      await insertMonitorStatus(
        atCutoff,
        websiteCheck(),
        at(test, "03-03", "00:00:00.000000"),
      );

      const kept: RowState = await stateOf(
        StoredLogTable.MonitorStatusTimeline,
        atCutoff,
      );

      startWalksAt(test);
      await AgedStoredChecks.run();

      expect(
        StoredCheckEvidence.isTrimmedForAge(
          parsed(await stateOf(StoredLogTable.MonitorStatusTimeline, older)),
        ),
      ).toBe(true);
      expect(
        await stateOf(StoredLogTable.MonitorStatusTimeline, atCutoff),
      ).toEqual(kept);

      // An hour on, it is past the length, and the next run trims it.
      clock = new Date(nowOf(test).getTime() + 60 * 60 * 1000);
      await AgedStoredChecks.run();

      expectTrimmedSummary(
        parsed(await stateOf(StoredLogTable.MonitorStatusTimeline, atCutoff)),
        90,
      );
    }, 120000);

    test("a summary too big to keep goes; the smaller fields stay, the smallest first, within the limit", async () => {
      const test: number = 4;
      const rowIdText: string = rowId(test, 1);

      // A summary of 20 KB, and fields of 1, 2, ... 12 KB besides the body.
      const bigSummary: JSONObject = {
        criteriaResults: [
          {
            criteriaName: "Offline",
            met: true,
            filters: [
              {
                message: crypto.randomBytes(10 * 1024).toString("hex"),
              },
            ],
          },
        ],
      };
      const check: JSONObject = {
        ...websiteCheck(),
        evaluationSummary: bigSummary,
      };

      for (let n: number = 1; n <= 12; n++) {
        check[`extra${String(n).padStart(2, "0")}`] = crypto
          .randomBytes(n * 512)
          .toString("hex");
      }

      await insertIncident(rowIdText, check, at(test, "01-20"));

      startWalksAt(test);
      const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

      expect(summary.rowsTrimmed).toBe(1);

      const log: JSONObject = parsed(
        await stateOf(StoredLogTable.Incident, rowIdText),
      );
      const marker: JSONObject = log[TRIMMED_FOR_AGE_FIELD] as JSONObject;
      const removed: Array<string> = marker["removedFields"] as Array<string>;

      expect(log["evaluationSummary"]).toBeUndefined();
      expect(removed).toContain("evaluationSummary");
      expect(removed).toContain("responseBody");
      expect(
        Buffer.byteLength(JSON.stringify(log), "utf8"),
      ).toBeLessThanOrEqual(TRIMMED_MAX_JSON_BYTES);

      // The small fields all stay; of the extra ones, the smallest first.
      expect(log["responseCode"]).toBe(503);
      expect(log["responseHeaders"]).toEqual(HEADERS);

      const keptExtras: Array<string> = Object.keys(log)
        .filter((key: string): boolean => {
          return key.startsWith("extra");
        })
        .sort();

      expect(keptExtras.length).toBeGreaterThan(0);
      expect(keptExtras).toEqual(
        [
          "extra01",
          "extra02",
          "extra03",
          "extra04",
          "extra05",
          "extra06",
          "extra07",
          "extra08",
          "extra09",
          "extra10",
          "extra11",
          "extra12",
        ].slice(0, keptExtras.length),
      );

      for (const key of keptExtras) {
        expect(log[key]).toBe(check[key]);
      }

      // Every field is either kept or listed as gone.
      expect(
        [...Object.keys(log), ...removed]
          .filter((key: string): boolean => {
            return (
              key !== "isEvidenceTruncated" && key !== TRIMMED_FOR_AGE_FIELD
            );
          })
          .sort(),
      ).toEqual(Object.keys(check).sort());
    }, 120000);

    test("a check Postgres cannot trim within its statement timeout is replaced by the markers alone, with the real timeout error", async () => {
      const test: number = 5;
      const huge: string = rowId(test, 1);
      const next: string = rowId(test, 2);

      // A check stored before #9189's limit: 8 MB of body.
      await insertAlert(
        huge,
        websiteCheck(crypto.randomBytes(4 * 1024 * 1024).toString("hex")),
        at(test, "01-10"),
      );
      await insertAlert(next, websiteCheck(), at(test, "01-11"));

      forceTrimTimeoutMs = 1;
      startWalksAt(test);

      const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

      expect(summary.rowsReplacedByMarkers).toBeGreaterThanOrEqual(1);
      expect(summary.rowsTrimmed + summary.rowsReplacedByMarkers).toBe(2);
      expect(summary.failedRows).toBe(0);

      const log: JSONObject = parsed(await stateOf(StoredLogTable.Alert, huge));

      expect(log).toEqual({
        isEvidenceTruncated: true,
        [TRIMMED_FOR_AGE_FIELD]: {
          note: TRIMMED_FOR_AGE_NOTE,
          keptInFullForDays: 90,
          removedFields: "all",
        },
      });
      expect(StoredCheckEvidence.isTrimmedForAge(log)).toBe(true);
    }, 180000);

    test("a walk keeps where it got to to the microsecond, as Postgres gives it back", async () => {
      const test: number = 6;
      const first: string = rowId(test, 1);
      const second: string = rowId(test, 2);
      const third: string = rowId(test, 3);

      // The incident they belong to, with no check of its own.
      await insertIncident(rowId(test, 9), null, at(test, "01-10"));
      await insertIncidentState(
        first,
        rowId(test, 9),
        websiteCheck(),
        at(test, "01-10", "10:00:00.000001"),
      );
      await insertIncidentState(
        second,
        rowId(test, 9),
        websiteCheck(),
        at(test, "01-10", "10:00:00.000002"),
      );
      await insertIncidentState(
        third,
        rowId(test, 9),
        apiCheck(),
        at(test, "01-10", "10:00:00.000002"),
      );

      startWalksAt(test);
      await AgedStoredChecks.run({
        limits: { ...DEFAULT_LIMITS, scanPageSize: 1 },
      });

      const walked: Array<AgedCheckCursor> = savedCursors
        .filter((saved: { table: StoredLogTable }): boolean => {
          return saved.table === StoredLogTable.IncidentStateTimeline;
        })
        .map((saved: { cursor: AgedCheckCursor }): AgedCheckCursor => {
          return saved.cursor;
        });

      expect(walked).toEqual([
        { at: `${yearOf(test)}-01-10T10:00:00.000001Z`, id: first },
        { at: `${yearOf(test)}-01-10T10:00:00.000002Z`, id: second },
        { at: `${yearOf(test)}-01-10T10:00:00.000002Z`, id: third },
        {
          at: getCutoff(nowOf(test), 90).toISOString(),
          id: ZERO_UUID,
        },
      ]);

      for (const trimmedId of [first, second]) {
        expectTrimmedSummary(
          parsed(
            await stateOf(StoredLogTable.IncidentStateTimeline, trimmedId),
          ),
          90,
        );
      }
    }, 120000);

    test("Forever trims nothing", async () => {
      const test: number = 7;
      const rowIdText: string = rowId(test, 1);

      await insertMonitorStatus(rowIdText, websiteCheck(), at(test, "01-10"));

      const was: RowState = await stateOf(
        StoredLogTable.MonitorStatusTimeline,
        rowIdText,
      );

      keptInFullForDays = KEEP_EVERY_CHECK_IN_FULL;
      startWalksAt(test);

      const summary: AgedStoredChecksSummary = await AgedStoredChecks.run();

      expect(summary.keptInFullForDays).toBe(KEEP_EVERY_CHECK_IN_FULL);
      expect(statements).toEqual([]);
      expect(
        await stateOf(StoredLogTable.MonitorStatusTimeline, rowIdText),
      ).toEqual(was);

      // Two years kept in full: still within it.
      keptInFullForDays = 730;
      clock = new Date(`${yearOf(test) + 2}-01-09T00:00:00.000Z`);
      await AgedStoredChecks.run();

      expect(
        await stateOf(StoredLogTable.MonitorStatusTimeline, rowIdText),
      ).toEqual(was);

      // Past it.
      clock = new Date(`${yearOf(test) + 2}-01-11T00:00:00.000Z`);
      await AgedStoredChecks.run();

      expectTrimmedSummary(
        parsed(await stateOf(StoredLogTable.MonitorStatusTimeline, rowIdText)),
        730,
      );
    }, 120000);

    test("the length is read from the server's settings: a new server's start at 90 days, then its master admin's pick", async () => {
      const zero: string = ObjectID.getZeroObjectID().toString();
      const existing: Array<{ days: number | null }> = await database.query(
        `SELECT "fullCheckRetentionInDays" AS "days" FROM "GlobalConfig" WHERE "_id" = $1`,
        [zero],
      );

      try {
        if (existing.length === 0) {
          await database.query(
            `INSERT INTO "GlobalConfig" ("_id","version") VALUES ($1,1)`,
            [zero],
          );

          expect(await originals.readServerLength()).toBe(90);
        }

        await database.query(
          `UPDATE "GlobalConfig" SET "fullCheckRetentionInDays" = 365 WHERE "_id" = $1`,
          [zero],
        );
        expect(await originals.readServerLength()).toBe(365);

        await database.query(
          `UPDATE "GlobalConfig" SET "fullCheckRetentionInDays" = NULL WHERE "_id" = $1`,
          [zero],
        );
        expect(await originals.readServerLength()).toBe(
          KEEP_EVERY_CHECK_IN_FULL,
        );
      } finally {
        if (existing.length === 0) {
          await database.query(`DELETE FROM "GlobalConfig" WHERE "_id" = $1`, [
            zero,
          ]);
        } else {
          await database.query(
            `UPDATE "GlobalConfig" SET "fullCheckRetentionInDays" = $2 WHERE "_id" = $1`,
            [zero, existing[0]!.days],
          );
        }
      }
    }, 120000);

    test("each walk reads through an index on its age column", async () => {
      const before: Date = getCutoff(nowOf(8), 90);
      const after: AgedCheckCursor = {
        at: `${yearOf(8)}-01-01T00:00:00.000000Z`,
        id: ZERO_UUID,
      };

      for (const table of AGED_CHECK_TABLES) {
        const column: string = AGED_CHECK_TIME_COLUMNS[table];
        const indexes: Array<{ name: string }> = await database.query(
          `SELECT i.relname AS "name"
           FROM pg_index x
           JOIN pg_class i ON i.oid = x.indexrelid
           JOIN pg_class t ON t.oid = x.indrelid
           JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = x.indkey[0]
           WHERE t.relname = $1 AND a.attname = $2 AND x.indisvalid`,
          [table, column],
        );

        expect({ table, column, indexed: indexes.length > 0 }).toEqual({
          table,
          column,
          indexed: true,
        });

        const runner: QueryRunner = database.createQueryRunner();

        await runner.connect();

        try {
          await runner.startTransaction();
          await runner.query(`SET LOCAL enable_seqscan = off`);

          for (const statement of [
            buildPageEndStatement({ table, before, after }),
            buildPageCandidatesStatement({ table, before, after }),
          ]) {
            const plan: string = (
              (await runner.query(
                `EXPLAIN ${statement.sql}`,
                statement.params,
              )) as Array<{ "QUERY PLAN": string }>
            )
              .map((line: { "QUERY PLAN": string }): string => {
                return line["QUERY PLAN"];
              })
              .join("\n");

            expect({
              table,
              usesAnAgeIndex: indexes.some((index: { name: string }) => {
                return plan.includes(index.name);
              }),
              plan,
            }).toEqual({ table, usesAnAgeIndex: true, plan });
          }
        } finally {
          await runner.rollbackTransaction();
          await runner.release();
        }
      }
    }, 120000);
  },
);
