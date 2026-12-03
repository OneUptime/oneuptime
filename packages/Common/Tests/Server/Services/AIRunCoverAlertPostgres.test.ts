import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AIRunService from "../../../Server/Services/AIRunService";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import AIRunType from "../../../Types/AI/AIRunType";
import ObjectID from "../../../Types/ObjectID";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { DataSource } from "typeorm";

/*
 * AN ALERT JOINS AN INVESTIGATION IN ONE STATEMENT (#12350), ON POSTGRES.
 *
 * AIRunService.coverAlert adds a new alert to the alerts an investigation
 * of its signal covers (InvestigationCoverage) in one conditional UPDATE:
 * only while the run is a Queued or Running alert investigation of the
 * project, of another alert, not deleted, not covering the alert yet and
 * covering fewer than the most it may. The run settles by another
 * conditional UPDATE of the same row (attemptStatusTransition), so an alert
 * joins before the run settles, and is on the list whoever settles it
 * reads, or does not join at all. Here: each condition, the jsonb append,
 * the cap and a run settling while alerts join, on a real AIRun table.
 *
 * Opt in with RUN_POSTGRES_AI_INVESTIGATION_TESTS=true against a migrated
 * database (AI_INVESTIGATION_TEST_DATABASE_HOST, _PORT, _NAME). The suite
 * writes to a schema of its own, an AIRun table cloned from public's
 * structure, and drops it afterwards.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_AI_INVESTIGATION_TESTS"] === "true"
    ? describe
    : describe.skip;

const PROJECT_ID: ObjectID = ObjectID.generate();

describePostgres("an alert joining an investigation, on Postgres", () => {
  const schema: string = `ai_cover_alert_test_${ObjectID.generate().toString().replace(/-/g, "")}`;
  let database: DataSource;

  interface SeededRun {
    status?: AIRunStatus | undefined;
    runType?: AIRunType | undefined;
    projectId?: ObjectID | undefined;
    alertId?: ObjectID | null | undefined;
    incidentId?: ObjectID | null | undefined;
    deleted?: boolean | undefined;
    covered?: Array<string> | null | undefined;
  }

  async function seedRun(data: SeededRun = {}): Promise<{
    runId: ObjectID;
    alertId: ObjectID | null;
  }> {
    const runId: ObjectID = ObjectID.generate();
    const alertId: ObjectID | null =
      data.alertId === undefined ? ObjectID.generate() : data.alertId;

    await database.query(
      `INSERT INTO "${schema}"."AIRun"
        ("_id", "version", "projectId", "runType", "status",
         "triggeredByAlertId", "triggeredByIncidentId", "deletedAt", "coveredAlertIds")
       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)`,
      [
        runId.toString(),
        (data.projectId || PROJECT_ID).toString(),
        data.runType || AIRunType.Investigation,
        data.status || AIRunStatus.Queued,
        alertId?.toString() || null,
        data.incidentId?.toString() || null,
        data.deleted ? new Date() : null,
        data.covered === undefined || data.covered === null
          ? null
          : JSON.stringify(data.covered),
      ],
    );

    return { runId, alertId };
  }

  async function coveredBy(runId: ObjectID): Promise<Array<string> | null> {
    const rows: Array<{ coveredAlertIds: Array<string> | null }> =
      await database.query(
        `SELECT "coveredAlertIds" FROM "${schema}"."AIRun" WHERE "_id" = $1`,
        [runId.toString()],
      );

    return rows[0]?.coveredAlertIds ?? null;
  }

  function cover(
    runId: ObjectID,
    alertId: ObjectID,
    maxCoveredAlerts: number = 200,
  ): Promise<boolean> {
    return AIRunService.coverAlert({
      runId,
      projectId: PROJECT_ID,
      alertId,
      maxCoveredAlerts,
    });
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["AI_INVESTIGATION_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["AI_INVESTIGATION_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["AI_INVESTIGATION_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema},public`, max: 12 },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    // LIKE copies no foreign key: a run needs no project or alert row here.
    await database.query(
      `CREATE TABLE "${schema}"."AIRun" (LIKE public."AIRun" INCLUDING ALL)`,
    );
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

  test("a Queued or Running alert investigation takes each new alert, in the order they join", async () => {
    for (const status of [AIRunStatus.Queued, AIRunStatus.Running]) {
      const { runId } = await seedRun({ status });
      const first: ObjectID = ObjectID.generate();
      const second: ObjectID = ObjectID.generate();

      await expect(cover(runId, first)).resolves.toBe(true);
      await expect(cover(runId, second)).resolves.toBe(true);
      await expect(coveredBy(runId)).resolves.toEqual([
        first.toString(),
        second.toString(),
      ]);
    }
  });

  test("a list already started is added to", async () => {
    const earlier: string = ObjectID.generate().toString();
    const { runId } = await seedRun({ covered: [earlier] });
    const alertId: ObjectID = ObjectID.generate();

    await expect(cover(runId, alertId)).resolves.toBe(true);
    await expect(coveredBy(runId)).resolves.toEqual([
      earlier,
      alertId.toString(),
    ]);
  });

  test("an alert is on the list once, however often it asks", async () => {
    const { runId } = await seedRun();
    const alertId: ObjectID = ObjectID.generate();

    await expect(cover(runId, alertId)).resolves.toBe(true);
    await expect(cover(runId, alertId)).resolves.toBe(false);
    await expect(coveredBy(runId)).resolves.toEqual([alertId.toString()]);
  });

  test("a run never covers its own alert", async () => {
    const { runId, alertId } = await seedRun();

    await expect(cover(runId, alertId!)).resolves.toBe(false);
    await expect(coveredBy(runId)).resolves.toBeNull();
  });

  test.each([
    ["a run that completed", { status: AIRunStatus.Completed }],
    ["a run that failed", { status: AIRunStatus.Error }],
    ["a run that was cancelled", { status: AIRunStatus.Cancelled }],
    ["a run of another project", { projectId: ObjectID.generate() }],
    ["a chat", { runType: AIRunType.Chat }],
    [
      "an incident's investigation",
      { alertId: null, incidentId: ObjectID.generate() },
    ],
    ["a deleted run", { deleted: true }],
  ] as Array<[string, SeededRun]>)(
    "%s takes no alert",
    async (_how: string, seeded: SeededRun) => {
      const { runId } = await seedRun(seeded);

      await expect(cover(runId, ObjectID.generate())).resolves.toBe(false);
      await expect(coveredBy(runId)).resolves.toBeNull();
    },
  );

  test("a run that covers as many alerts as it may takes no more", async () => {
    const { runId } = await seedRun();

    for (let index: number = 0; index < 3; index++) {
      await expect(cover(runId, ObjectID.generate(), 3)).resolves.toBe(true);
    }

    await expect(cover(runId, ObjectID.generate(), 3)).resolves.toBe(false);
    await expect(coveredBy(runId)).resolves.toHaveLength(3);
  });

  test("alerts joining at once never take more than the most a run covers, nor one place twice", async () => {
    const { runId } = await seedRun({ status: AIRunStatus.Running });
    const alertIds: Array<ObjectID> = Array.from({ length: 30 }, () => {
      return ObjectID.generate();
    });

    const joined: Array<boolean> = await Promise.all(
      [...alertIds, ...alertIds.slice(0, 10)].map(
        (alertId: ObjectID): Promise<boolean> => {
          return cover(runId, alertId, 20);
        },
      ),
    );

    const list: Array<string> = (await coveredBy(runId)) || [];

    expect(
      joined.filter((each: boolean): boolean => {
        return each;
      }),
    ).toHaveLength(20);
    expect(list).toHaveLength(20);
    expect(new Set(list).size).toBe(20);
  });

  test("a run that settles while alerts join: every alert told it joined is on the list its settler reads, and none joins after", async () => {
    const { runId } = await seedRun({ status: AIRunStatus.Running });
    const alertIds: Array<ObjectID> = Array.from({ length: 40 }, () => {
      return ObjectID.generate();
    });

    const joining: Array<Promise<boolean>> = alertIds.map(
      (alertId: ObjectID): Promise<boolean> => {
        return cover(runId, alertId);
      },
    );
    // The engine's Running -> Completed, while the alerts join.
    const settled: number = await AIRunService.attemptStatusTransition({
      aiRunId: runId,
      fromStatus: AIRunStatus.Running,
      set: { status: AIRunStatus.Completed },
    });
    // What postAnalysis and the hand-off read, once the run has settled.
    const readBySettler: Array<string> = (await coveredBy(runId)) || [];
    const joined: Array<boolean> = await Promise.all(joining);

    expect(settled).toBe(1);

    const toldTheyJoined: Array<string> = alertIds
      .filter((_alertId: ObjectID, index: number): boolean => {
        return joined[index] === true;
      })
      .map((alertId: ObjectID): string => {
        return alertId.toString();
      });

    expect([...readBySettler].sort()).toEqual([...toldTheyJoined].sort());
    await expect(coveredBy(runId)).resolves.toEqual(readBySettler);
    await expect(cover(runId, ObjectID.generate())).resolves.toBe(false);
  });
});
