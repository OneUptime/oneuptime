import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import http from "http";
import Queue from "Common/Server/Infrastructure/Queue";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import TelemetryIngestionBudgetCounter, {
  TelemetryIngestionBudgetCounterDecision,
  TelemetryIngestionBudgetCounterOutcome,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetCounter";
import TelemetryIngestionBudgetSettings from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetSettings";
import TelemetryIngestionKeyRateLimiter, {
  TelemetryIngestionKeyLimitDecision,
  TelemetryIngestionKeyLimitOutcome,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyRateLimiter";
import TelemetryIngestRefusalRecorder from "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import TelemetryIngestUnknownKeyRefusals from "Common/Server/Utils/Telemetry/TelemetryIngestUnknownKeyRefusals";
import { expressErrorHandler } from "Common/Server/Utils/StartServer";
import ObjectID from "Common/Types/ObjectID";
import { getEmptyTelemetryIngestionBudgetStoredSettings } from "Common/Types/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import SecurityEventsIngestAPI from "../../FeatureSet/Telemetry/API/SecurityEventsIngest";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import PushedConnectionAlerts from "Common/Server/Utils/SecurityEvent/Connectors/PushedConnectionAlerts";
import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import SecurityEventConnectorProvider from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";

const VALID_KEY: string = "11811000-0000-4000-8000-000000011811";
const WRONG_KEY: string = "00000000-0000-4000-8000-000000000000";
const PROJECT_ID: ObjectID = ObjectID.generate();
const CONNECTION_ID: string = "77777777-7777-4777-8777-777777777777";

let server: http.Server;
let baseUrl: string;
let queuedJobs: Array<unknown>;

function postJson(data: {
  path: string;
  headers: Record<string, string>;
  body: string;
}): Promise<{ statusCode: number; body: string }> {
  return new Promise(
    (
      resolve: (value: { statusCode: number; body: string }) => void,
      reject: (reason?: unknown) => void,
    ): void => {
      const url: URL = new URL(data.path, baseUrl);
      const req: http.ClientRequest = http.request(
        url,
        {
          method: "POST",
          headers: {
            "content-type": "application/json",
            "content-length": String(Buffer.byteLength(data.body)),
            ...data.headers,
          },
        },
        (res: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];
          res.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });
          res.on("end", () => {
            resolve({
              statusCode: res.statusCode || 0,
              body: Buffer.concat(chunks).toString("utf8"),
            });
          });
        },
      );
      req.on("error", reject);
      req.write(data.body);
      req.end();
    },
  );
}

beforeAll(async () => {
  const app: ExpressApplication = Express.getExpressApp();
  app.use("/", SecurityEventsIngestAPI);
  app.use(expressErrorHandler);

  await new Promise<void>((resolve: () => void): void => {
    server = http.createServer(app);
    server.listen(0, "127.0.0.1", () => {
      const address: { port: number } = server.address() as { port: number };
      baseUrl = `http://127.0.0.1:${address.port}`;
      resolve();
    });
  });
});

afterAll(async () => {
  await new Promise<void>(
    (resolve: () => void, reject: (reason?: unknown) => void): void => {
      server.close((err?: Error) => {
        if (err) {
          reject(err);
        } else {
          resolve();
        }
      });
    },
  );
});

beforeEach(() => {
  queuedJobs = [];

  jest
    .spyOn(TelemetryIngestionKeyService, "getPolicyFromSecretKey")
    .mockImplementation((async (secretKey: string) => {
      if (secretKey !== VALID_KEY) {
        return null;
      }

      const policy: TelemetryIngestionKeyPolicy = {
        ingestionKeyId: ObjectID.generate(),
        projectId: PROJECT_ID,
        keyType: TelemetryIngestionKeyType.Server,
        allowedOrigins: [],
        pinnedServiceName: null,
        isEnabled: true,
        expiresAt: null,
        requestsPerMinuteLimit: null,
      };
      return policy;
    }) as never);

  jest
    .spyOn(TelemetryIngestionKeyService, "markUsed")
    .mockResolvedValue(undefined);

  jest.spyOn(TelemetryIngestionKeyRateLimiter, "consume").mockResolvedValue({
    outcome: TelemetryIngestionKeyLimitOutcome.Allowed,
  } as TelemetryIngestionKeyLimitDecision);

  jest
    .spyOn(TelemetryIngestionBudgetSettings, "getInstanceSettings")
    .mockResolvedValue({
      budgets: getEmptyTelemetryIngestionBudgetStoredSettings(),
      warningPercent: 80,
      resetTime: "00:00",
      timezone: "UTC",
    });

  jest
    .spyOn(TelemetryIngestionBudgetSettings, "getProjectOverrides")
    .mockResolvedValue(null);

  jest.spyOn(TelemetryIngestionBudgetCounter, "consume").mockResolvedValue({
    outcome: TelemetryIngestionBudgetCounterOutcome.Admitted,
  } as TelemetryIngestionBudgetCounterDecision);

  jest
    .spyOn(TelemetryIngestRefusalRecorder, "record")
    .mockImplementation(() => {
      return undefined;
    });

  jest
    .spyOn(TelemetryIngestUnknownKeyRefusals, "record")
    .mockImplementation(() => {
      return undefined;
    });

  jest.spyOn(Queue, "addJob").mockImplementation((async (job: unknown) => {
    queuedJobs.push(job);
    return undefined;
  }) as never);

  /*
   * A job's body is kept in the queue's Valkey before the job is queued
   * (TelemetryBodyStore): held here as the queue is, so no Valkey is needed.
   */
  jest
    .spyOn(TelemetryBodyStore, "storeBody")
    .mockResolvedValue("telemetry:body:security-events");

  jest
    .spyOn(PushedConnectionAlerts, "findConnection")
    .mockImplementation((async () => {
      const conn: SecurityEventConnection = new SecurityEventConnection();
      conn._id = CONNECTION_ID;
      conn.projectId = PROJECT_ID;
      conn.provider = SecurityEventConnectorProvider.NeuVector;
      conn.isEnabled = true;
      return conn;
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Security Events HTTP Basic Auth for webhook senders (#11811)", () => {
  const sampleNeuVectorBody: string = JSON.stringify({
    cluster: "prod-eu-1",
    name: "Container.Suspicious.Process",
    level: "Critical",
    reported_at: new Date().toISOString(),
    host_name: "worker-01",
    workload_id: "wl-1",
    workload_name: "checkout-1",
    workload_domain: "payments",
    proc_name: "nc",
  });

  test("accepts NeuVector JSON webhook authenticated via HTTP Basic Auth (oneuptime:<ingestion-key>) and answers 200", async () => {
    const basic: string = Buffer.from(`oneuptime:${VALID_KEY}`).toString(
      "base64",
    );

    const res: { statusCode: number; body: string } = await postJson({
      path: `/security-events/v1/ingest?connection=${CONNECTION_ID}&format=neuvector`,
      headers: {
        authorization: `Basic ${basic}`,
      },
      body: sampleNeuVectorBody,
    });

    expect(res.statusCode).toBe(200);
    expect(queuedJobs).toHaveLength(1);
    expect(TelemetryBodyStore.storeBody).toHaveBeenCalledTimes(1);
  });

  test("refuses an invalid Basic Auth key with 401 and queues nothing", async () => {
    const basic: string = Buffer.from(`oneuptime:${WRONG_KEY}`).toString(
      "base64",
    );

    const res: { statusCode: number; body: string } = await postJson({
      path: `/security-events/v1/ingest?connection=${CONNECTION_ID}&format=neuvector`,
      headers: {
        authorization: `Basic ${basic}`,
      },
      body: sampleNeuVectorBody,
    });

    expect(res.statusCode).toBe(401);
    expect(queuedJobs).toHaveLength(0);
    expect(TelemetryBodyStore.storeBody).not.toHaveBeenCalled();
  });

  test("keeps x-oneuptime-token working and taking precedence over Basic Auth", async () => {
    const badBasic: string = Buffer.from(`oneuptime:${WRONG_KEY}`).toString(
      "base64",
    );

    const res: { statusCode: number; body: string } = await postJson({
      path: `/security-events/v1/ingest?connection=${CONNECTION_ID}&format=neuvector`,
      headers: {
        authorization: `Basic ${badBasic}`,
        "x-oneuptime-token": VALID_KEY,
      },
      body: sampleNeuVectorBody,
    });

    expect(res.statusCode).toBe(200);
    expect(queuedJobs).toHaveLength(1);
  });
});
