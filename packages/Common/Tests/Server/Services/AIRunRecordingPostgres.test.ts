import { DataSource } from "typeorm";
import ObjectID from "../../../Types/ObjectID";
import {
  INVESTIGATION_RECORDING_VERSION,
  InvestigationRecordedToolCall,
  InvestigationRecording,
} from "../../../Types/AI/InvestigationRecording";
import Entities from "../../../Models/DatabaseModels/Index";
import AIRunRecordingService from "../../../Server/Services/AIRunRecordingService";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import { toStorableJson } from "../../../Server/Utils/Database/PostgresStorableValue";
import InvestigationRecordingCompression from "../../../Server/Utils/AI/SRE/InvestigationRecordingCompression";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A RECORDING, STORED (#12381).
 *
 * A recording used to be one jsonb value, which Postgres compresses itself
 * (TOAST). It is now Brotli in a bytea column. Here, on a real AIRunRecording
 * table: the same recording - 60 tool results of logs, metrics and traces,
 * over a megabyte of JSON - stored both ways, measured with pg_column_size,
 * what is stored on disk and carried by the WAL; and the replay's read
 * (AIRunRecordingService.getForRun) of each.
 *
 * Opt in with RUN_POSTGRES_AI_INVESTIGATION_TESTS=true against a migrated
 * database (AI_INVESTIGATION_TEST_DATABASE_HOST, _PORT, _NAME). The suite
 * writes to a schema of its own, an AIRunRecording table cloned from
 * public's structure, and drops it afterwards.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_AI_INVESTIGATION_TESTS"] === "true"
    ? describe
    : describe.skip;

const PROJECT_ID: ObjectID = ObjectID.generate();

const SERVICES: Array<string> = [
  "checkout-api",
  "payments",
  "cart",
  "inventory",
  "gateway",
  "auth",
];

// Telemetry as the tools hand it to the model: JSON rows, varied as real ones are.
function telemetry(random: SeededRandom): (kind: number) => string {
  const pick: <T>(items: Array<T>) => T = <T>(items: Array<T>): T => {
    return items[random(items.length)]!;
  };
  const hex: (length: number) => string = (length: number): string => {
    return Array.from({ length }, (): string => {
      return random(16).toString(16);
    }).join("");
  };
  const at: (minute: number) => string = (minute: number): string => {
    return new Date(
      Date.UTC(2026, 11, 3, 9, minute, random(60), random(1000)),
    ).toISOString();
  };

  const logs: () => string = (): string => {
    return JSON.stringify({
      rows: Array.from({ length: 50 }, () => {
        const service: string = pick(SERVICES);
        return {
          time: at(15 + random(45)),
          severityText: pick(["ERROR", "WARN", "INFO", "ERROR"]),
          serviceName: service,
          body: pick([
            `Payment provider timeout after ${random(30000)} ms for order ${hex(12)}`,
            `GET /api/cart/${hex(12)} 504 Gateway Timeout in ${random(30000)} ms`,
            `Connection pool exhausted: 50 of 50 connections in use, waited ${random(30000)} ms`,
            `Retrying request ${hex(12)} (attempt ${1 + random(5)} of 5) after upstream error ECONNRESET`,
            `Order ${hex(12)} committed in ${random(3000)} ms`,
            `Cache miss for key product:${random(5000)}:inventory, loading from database`,
          ]),
          traceId: hex(32),
          spanId: hex(16),
          attributes: {
            "k8s.pod.name": `${service}-${hex(9)}-${hex(5)}`,
            "k8s.namespace.name": "production",
            "http.status_code": pick([200, 500, 502, 504]),
          },
        };
      }),
      count: 50,
      truncated: true,
    });
  };

  const metrics: () => string = (): string => {
    return JSON.stringify({
      series: Array.from({ length: 6 }, () => {
        return {
          name: "http.server.duration",
          aggregation: "p95",
          attributes: {
            "service.name": pick(SERVICES),
            "http.route": `/api/${pick(["cart", "pay", "items"])}`,
          },
          points: Array.from(
            { length: 60 },
            (_value: unknown, minute: number) => {
              return { time: at(minute), value: (20000 + random(80000)) / 100 };
            },
          ),
        };
      }),
    });
  };

  const traces: () => string = (): string => {
    return JSON.stringify({
      spans: Array.from({ length: 50 }, () => {
        return {
          traceId: hex(32),
          spanId: hex(16),
          parentSpanId: hex(16),
          name: pick([
            "POST /api/pay",
            "SELECT orders",
            "redis GET",
            "HTTP POST provider.example.com/charge",
          ]),
          serviceName: pick(SERVICES),
          startTime: at(15 + random(45)),
          durationInMs: random(30000),
          statusCode: pick(["Error", "Ok", "Unset"]),
        };
      }),
      count: 50,
    });
  };

  return (kind: number): string => {
    return [logs, metrics, traces][kind % 3]!();
  };
}

function recordingOf(toolCalls: number, seed: number): InvestigationRecording {
  const result: (kind: number) => string = telemetry(seededRandom(seed));

  return {
    version: INVESTIGATION_RECORDING_VERSION,
    inputs: {
      contextText:
        "Alert ALT-42: checkout-api p95 latency above 2 s for 5 minutes.",
      aiContext: null,
      promptTime: "2026-12-03T10:15:00.000Z",
      runLimits: {},
      maxOutputTokens: 8000,
      excludedToolNames: [],
      extraTools: [],
    },
    toolCalls: Array.from(
      { length: toolCalls },
      (_value: unknown, index: number): InvestigationRecordedToolCall => {
        return {
          toolName: ["search_logs", "query_metrics", "search_traces"][
            index % 3
          ]!,
          arguments: {
            query: "service.name = checkout-api",
            startTime: "2026-12-03T09:15:00.000Z",
            endTime: "2026-12-03T10:15:00.000Z",
          },
          success: true,
          text: result(index),
        };
      },
    ),
    toolCallsNotKept: 0,
  } as unknown as InvestigationRecording;
}

describePostgres("a recording, stored, on Postgres", () => {
  const schema: string = `ai_run_recording_test_${ObjectID.generate().toString().replace(/-/g, "")}`;
  let database: DataSource;

  // The recording as it was kept until #12381: one jsonb value.
  async function insertAsJsonb(
    aiRunId: ObjectID,
    recording: InvestigationRecording,
    createdAt: Date = new Date(),
  ): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."AIRunRecording"
        ("_id", "version", "projectId", "aiRunId", "recording", "createdAt", "updatedAt")
       VALUES ($1, 1, $2, $3, $4::jsonb, $5, $5)`,
      [
        ObjectID.generate().toString(),
        PROJECT_ID.toString(),
        aiRunId.toString(),
        JSON.stringify(toStorableJson(recording)),
        createdAt,
      ],
    );
  }

  async function storedSizes(aiRunId: ObjectID): Promise<{
    jsonb: number | null;
    compressed: number | null;
  }> {
    const rows: Array<{ jsonb: number | null; compressed: number | null }> =
      await database.query(
        `SELECT pg_column_size("recording") AS "jsonb",
                pg_column_size("compressedRecording") AS "compressed"
           FROM "${schema}"."AIRunRecording" WHERE "aiRunId" = $1`,
        [aiRunId.toString()],
      );

    return rows[0]!;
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
      extra: { options: `-c search_path=${schema},public`, max: 4 },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    // LIKE copies no foreign key: a recording needs no project or run row here.
    await database.query(
      `CREATE TABLE "${schema}"."AIRunRecording" (LIKE public."AIRunRecording" INCLUDING ALL)`,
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

  test("a recording of over a megabyte of telemetry is stored in about half the bytes it took as TOASTed jsonb", async () => {
    const recording: InvestigationRecording = recordingOf(60, 12381);
    const asJsonb: ObjectID = ObjectID.generate();
    const asWrittenNow: ObjectID = ObjectID.generate();

    expect(JSON.stringify(recording).length).toBeGreaterThan(1000000);

    await insertAsJsonb(asJsonb, recording);
    await AIRunRecordingService.saveForRun({
      projectId: PROJECT_ID,
      aiRunId: asWrittenNow,
      recording,
    });

    const before: { jsonb: number | null; compressed: number | null } =
      await storedSizes(asJsonb);
    const now: { jsonb: number | null; compressed: number | null } =
      await storedSizes(asWrittenNow);

    // What it took: what Postgres's own compression made of the jsonb.
    expect(before.compressed).toBeNull();
    expect(before.jsonb).toBeLessThan(JSON.stringify(recording).length / 2);
    // What it takes now: the jsonb left empty, the Brotli at most 0.6 of that.
    expect(now.jsonb).toBeNull();
    expect(now.compressed).toBeLessThanOrEqual(before.jsonb! * 0.6);
  });

  test("the replay reads a recording written now as it was recorded", async () => {
    const recording: InvestigationRecording = recordingOf(9, 271);
    const aiRunId: ObjectID = ObjectID.generate();

    await AIRunRecordingService.saveForRun({
      projectId: PROJECT_ID,
      aiRunId,
      recording,
    });

    await expect(
      AIRunRecordingService.getForRun({ projectId: PROJECT_ID, aiRunId }),
    ).resolves.toEqual(toStorableJson(recording));
  });

  test("and one written before, as jsonb, for the rest of its 30 days", async () => {
    const recording: InvestigationRecording = recordingOf(6, 314);
    const aiRunId: ObjectID = ObjectID.generate();

    await insertAsJsonb(aiRunId, recording);

    await expect(
      AIRunRecordingService.getForRun({ projectId: PROJECT_ID, aiRunId }),
    ).resolves.toEqual(toStorableJson(recording));
  });

  test("a run's latest recording is read, whichever way it is kept", async () => {
    const older: InvestigationRecording = recordingOf(3, 1);
    const newer: InvestigationRecording = recordingOf(3, 2);
    const aiRunId: ObjectID = ObjectID.generate();

    await insertAsJsonb(aiRunId, older, new Date(Date.now() - 60000));
    await AIRunRecordingService.saveForRun({
      projectId: PROJECT_ID,
      aiRunId,
      recording: newer,
    });

    await expect(
      AIRunRecordingService.getForRun({ projectId: PROJECT_ID, aiRunId }),
    ).resolves.toEqual(toStorableJson(newer));
  });

  test("what is stored is the recording's JSON, compressed: nothing else", async () => {
    const recording: InvestigationRecording = recordingOf(3, 3);
    const aiRunId: ObjectID = ObjectID.generate();

    await AIRunRecordingService.saveForRun({
      projectId: PROJECT_ID,
      aiRunId,
      recording,
    });

    const rows: Array<{ compressedRecording: Buffer }> = await database.query(
      `SELECT "compressedRecording" FROM "${schema}"."AIRunRecording" WHERE "aiRunId" = $1`,
      [aiRunId.toString()],
    );

    await expect(
      InvestigationRecordingCompression.inflate(rows[0]!.compressedRecording),
    ).resolves.toEqual(toStorableJson(recording));
  });
});
