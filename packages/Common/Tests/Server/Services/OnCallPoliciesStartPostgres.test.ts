import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertService from "../../../Server/Services/AlertService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentService from "../../../Server/Services/IncidentService";
import OnCallPoliciesStart, {
  OnCallPoliciesStarted,
  OnCallPoliciesStartRecord,
} from "../../../Server/Utils/OnCall/OnCallPoliciesStart";
import ObjectID from "../../../Types/ObjectID";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource } from "typeorm";

jest.mock("../../../Server/Utils/Logger");

/*
 * THE MARK THAT A NEW RECORD'S ON-CALL POLICIES STARTED, ON A REAL POSTGRES
 * (onCallPoliciesStartedAt, #12323 for an incident or an alert, #12531 for an
 * incident or alert episode).
 *
 * A record's create steps can run twice - where it was made, and in its
 * follow-up job taking over from a server that stopped - and both may reach
 * its pages at once. Each claims the start first, with one compare-and-set
 * that writes the mark only while it is empty: exactly one of them wins and
 * pages everything; the other reads the execution logs and pages only what
 * none names. Here the real services run the claim against copies of the
 * migrated Incident, Alert, IncidentEpisode, AlertEpisode and
 * OnCallDutyPolicyExecutionLog tables, racing on separate connections.
 *
 * Opt in with RUN_POSTGRES_ON_CALL_POLICIES_START_TESTS=true and a migrated
 * database (ON_CALL_POLICIES_START_TEST_DATABASE_HOST, _PORT, _NAME;
 * DATABASE_USERNAME, DATABASE_PASSWORD). Every write is to a schema of its
 * own; only the tables' structure is copied, never their rows.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_ON_CALL_POLICIES_START_TESTS"] === "true"
    ? describe
    : describe.skip;

type Kind = "Incident" | "Alert" | "IncidentEpisode" | "AlertEpisode";

const KINDS: Array<Kind> = [
  "Incident",
  "Alert",
  "IncidentEpisode",
  "AlertEpisode",
];

const PROJECT_ID: ObjectID = ObjectID.generate();

interface Claimer {
  claimOnCallPoliciesStart: (id: ObjectID) => Promise<boolean>;
}

const SERVICE: Record<Kind, Claimer> = {
  Incident: IncidentService as unknown as Claimer,
  Alert: AlertService as unknown as Claimer,
  IncidentEpisode: IncidentEpisodeService as unknown as Claimer,
  AlertEpisode: AlertEpisodeService as unknown as Claimer,
};

// The execution logs' column that names a record of the kind.
const LOG_COLUMN: Record<Kind, string> = {
  Incident: "triggeredByIncidentId",
  Alert: "triggeredByAlertId",
  IncidentEpisode: "triggeredByIncidentEpisodeId",
  AlertEpisode: "triggeredByAlertEpisodeId",
};

// What its policies' pages are sent as.
const EVENT_TYPE: Record<Kind, string> = {
  Incident: "Incident Created",
  Alert: "Alert Created",
  IncidentEpisode: "Incident Episode Created",
  AlertEpisode: "Alert Episode Created",
};

function recordOf(kind: Kind, id: ObjectID): OnCallPoliciesStartRecord {
  switch (kind) {
    case "Incident":
      return { triggeredByIncidentId: id };
    case "Alert":
      return { triggeredByAlertId: id };
    case "IncidentEpisode":
      return { triggeredByIncidentEpisodeId: id };
    case "AlertEpisode":
      return { triggeredByAlertEpisodeId: id };
  }
}

describePostgres("the on-call policies' start mark, against Postgres", () => {
  const schema: string = `on_call_start_test_${ObjectID.generate().toString().replace(/-/g, "")}`;
  let database: DataSource;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["ON_CALL_POLICIES_START_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["ON_CALL_POLICIES_START_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["ON_CALL_POLICIES_START_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      // Connections enough for the race below to run its writes side by side.
      extra: { options: `-c search_path=${schema},public`, max: 10 },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    for (const table of [...KINDS, "OnCallDutyPolicyExecutionLog"]) {
      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
    }

    const currentSchema: Array<{ current_schema: string }> =
      await database.query("SELECT current_schema()");
    expect(currentSchema[0]?.current_schema).toBe(schema);

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
  });

  afterAll(async () => {
    jest.restoreAllMocks();

    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  describe.each(KINDS)("a new %s", (kind: Kind) => {
    // A record as its insert writes it: its policies not started.
    async function seed(): Promise<ObjectID> {
      const id: ObjectID = ObjectID.generate();

      if (kind === "IncidentEpisode" || kind === "AlertEpisode") {
        const stateColumn: string =
          kind === "IncidentEpisode"
            ? "currentIncidentStateId"
            : "currentAlertStateId";

        await database.query(
          `INSERT INTO "${schema}"."${kind}" ("_id", "projectId", "title", "${stateColumn}", "version")
             VALUES ($1, $2, $3, $4, 1)`,
          [
            id.toString(),
            PROJECT_ID.toString(),
            "Checkout is down",
            ObjectID.generate().toString(),
          ],
        );

        return id;
      }

      const severityColumn: string =
        kind === "Alert" ? "alertSeverityId" : "incidentSeverityId";

      await database.query(
        `INSERT INTO "${schema}"."${kind}" ("_id", "projectId", "title", "current${kind}StateId", "${severityColumn}", "version"${kind === "Incident" ? ', "slug"' : ""})
           VALUES ($1, $2, $3, $4, $5, 1${kind === "Incident" ? ", $6" : ""})`,
        [
          id.toString(),
          PROJECT_ID.toString(),
          "Checkout is down",
          ObjectID.generate().toString(),
          ObjectID.generate().toString(),
          ...(kind === "Incident" ? [`checkout-${id.toString()}`] : []),
        ],
      );

      return id;
    }

    async function startedAt(id: ObjectID): Promise<Date | null> {
      const rows: Array<{ startedAt: Date | null }> = await database.query(
        `SELECT "onCallPoliciesStartedAt" AS "startedAt" FROM "${schema}"."${kind}" WHERE "_id" = $1`,
        [id.toString()],
      );

      expect(rows).toHaveLength(1);
      return rows[0]!.startedAt;
    }

    // A policy's execution log for the record, as executePolicy writes it.
    async function logRun(
      recordId: ObjectID,
      policyId: ObjectID,
    ): Promise<void> {
      await database.query(
        `INSERT INTO "${schema}"."OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId", "${LOG_COLUMN[kind]}", "status", "statusMessage", "userNotificationEventType", "version")
           VALUES ($1, $2, $3, $4, 'Executing', 'Started', $5, 1)`,
        [
          ObjectID.generate().toString(),
          PROJECT_ID.toString(),
          policyId.toString(),
          recordId.toString(),
          EVENT_TYPE[kind],
        ],
      );
    }

    test("is kept in a nullable timestamp with time zone, with no default: a new record's policies are not started", async () => {
      const columns: Array<Record<string, unknown>> = await database.query(
        `SELECT data_type, is_nullable, column_default FROM information_schema.columns
           WHERE table_schema = $1 AND table_name = $2 AND column_name = 'onCallPoliciesStartedAt'`,
        [schema, kind],
      );

      expect(columns).toEqual([
        {
          data_type: "timestamp with time zone",
          is_nullable: "YES",
          column_default: null,
        },
      ]);

      expect(await startedAt(await seed())).toBeNull();
    });

    test("the first claim marks the start; a later one finds it marked and leaves the mark as it was", async () => {
      const id: ObjectID = await seed();

      expect(await SERVICE[kind].claimOnCallPoliciesStart(id)).toBe(true);
      const marked: Date | null = await startedAt(id);
      expect(marked).toBeInstanceOf(Date);

      expect(await SERVICE[kind].claimOnCallPoliciesStart(id)).toBe(false);
      expect(await startedAt(id)).toEqual(marked);
    });

    test("REGRESSION: ten runs of its create's steps reaching its pages at once - exactly one starts them", async () => {
      const id: ObjectID = await seed();

      const claims: Array<boolean> = await Promise.all(
        Array.from({ length: 10 }, (): Promise<boolean> => {
          return SERVICE[kind].claimOnCallPoliciesStart(id);
        }),
      );

      expect(
        claims.filter((claimed: boolean): boolean => {
          return claimed;
        }),
      ).toHaveLength(1);
    });

    test("a later run reads which policies ran for this record, and only this record", async () => {
      const id: ObjectID = await seed();
      const other: ObjectID = await seed();
      const ran: ObjectID = ObjectID.generate();
      const notReached: ObjectID = ObjectID.generate();
      const ranForAnother: ObjectID = ObjectID.generate();

      const claim: () => Promise<OnCallPoliciesStarted> =
        (): Promise<OnCallPoliciesStarted> => {
          return OnCallPoliciesStart.claim({
            claim: (): Promise<boolean> => {
              return SERVICE[kind].claimOnCallPoliciesStart(id);
            },
            record: recordOf(kind, id),
            logAttributes: {},
          });
        };

      // The first run: it pages everything, and its pages leave logs.
      expect((await claim()).startedBefore).toBe(false);
      await logRun(id, ran);
      await logRun(other, ranForAnother);

      const later: OnCallPoliciesStarted = await claim();

      expect(later.startedBefore).toBe(true);
      expect(OnCallPoliciesStart.hasRun(later, ran)).toBe(true);
      expect(OnCallPoliciesStart.hasRun(later, notReached)).toBe(false);
      expect(OnCallPoliciesStart.hasRun(later, ranForAnother)).toBe(false);
    });
  });
});
