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
import { createServer, Server } from "http";
import { AddressInfo } from "net";
import AdminHealthRouter from "../../API/AdminHealth";
import ClusterKeyAuthorization, {
  CLUSTER_KEY_IN_URL_MESSAGE,
  CLUSTER_KEY_NOT_FOUND_MESSAGE,
  INVALID_CLUSTER_KEY_MESSAGE,
  SHIPPED_CLUSTER_KEY_MESSAGE,
} from "Common/Server/Middleware/ClusterKeyAuthorization";
import ProjectMiddleware from "Common/Server/Middleware/ProjectAuthorization";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import HostChecksStore from "Common/Server/Utils/InstanceHealth/HostChecksStore";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import { expressErrorHandler } from "Common/Server/Utils/StartServer";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import {
  HOST_CHECKS_URL_PATH,
  HostCheckFinding,
  HostChecksFact,
  HostChecksSource,
} from "Common/Types/InstallationHealth/HostChecks";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * POST /api/admin/health/host-checks (#12820): the scheduled doctor - `npm
 * run doctor -- --report` on the Docker Compose server, the Helm chart's
 * doctor CronJob in the cluster - says what it saw, and OneUptime Health
 * lists it with the time it came.
 *
 *   - The cluster key, through ClusterKeyAuthorization's one check, and
 *     nothing else first: only the server's operator holds it. No session -
 *     a project's member's, or a master admin's - and no master API key
 *     stands in for it, so nobody else can say what the host saw.
 *   - Of the report it keeps the doctor's own findings to fix or worth a
 *     look, with the server's own time - never a finding's details, which
 *     hold log lines, nor where the doctor ran; a body that is no report is
 *     refused, and nothing is written.
 *   - { stopped: true, tool } forgets the source's report: its schedule was
 *     turned off.
 *
 * Real HTTP through the real router and the real check, with the session a
 * check reads, the master API key's lookup and the one settings row stood
 * in for.
 */

type RouteLayer = {
  route?: {
    path: string;
    methods: Record<string, boolean>;
    stack: Array<{ handle: unknown }>;
  };
};

const MASTER_API_KEY: string = ObjectID.generate().toString();

function hostChecksLayers(): Array<RouteLayer> {
  return (
    (AdminHealthRouter as unknown as { stack: Array<RouteLayer> }).stack || []
  ).filter((layer: RouteLayer): boolean => {
    return layer.route?.path === "/host-checks";
  });
}

// What the doctor posts after a run that found a container restarting.
function reportBody(everyMinutes: number | null = 15): JSONObject {
  return {
    everyMinutes: everyMinutes,
    report: {
      schemaVersion: 1,
      tool: "npm-run-doctor",
      version: "18.4.0",
      checkedAt: "2026-12-06T07:59:30.000Z",
      target: {
        kind: "docker-compose",
        context: null,
        namespace: null,
        release: null,
        folder: null,
        host: null,
      },
      findings: [
        {
          id: "container-restarting",
          level: "fix",
          source: "host",
          component: "app",
          title: "app restarted 6 times in the last hour.",
          fix: "Run npm run logs --services=app to see why it stops.",
          details: ["Error: connect ECONNREFUSED 10.0.0.4:5432"],
        },
      ],
      skipped: [],
      summary: "1 to fix.",
      exitCode: 1,
    },
  };
}

describe("who may say what the host saw", () => {
  test("a POST alone, handed ClusterKeyAuthorization's one check first", () => {
    const layers: Array<RouteLayer> = hostChecksLayers();

    expect(
      layers.map((layer: RouteLayer): Record<string, boolean> => {
        return layer.route?.methods || {};
      }),
    ).toEqual([{ post: true }]);
    expect(layers[0]?.route?.stack).toHaveLength(2);
    expect(layers[0]?.route?.stack[0]?.handle).toBe(
      ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
    );
  });
});

describe("over HTTP", () => {
  let httpServer: Server;
  let baseUrl: string = "";

  // The one settings row, as the route writes it and OneUptime Health reads it.
  let stored: JSONObject | null = null;
  let writes: Array<JSONObject> = [];

  interface Asked {
    status: number;
    body: JSONObject;
  }

  beforeAll(async () => {
    const app: ExpressApplication = createExpressApp();
    app.use(ExpressJson());
    app.use("/api/admin/health", AdminHealthRouter);
    // As the app answers what a route hands on: a refusal in its own words.
    app.use(expressErrorHandler);

    httpServer = createServer(app);
    await new Promise<void>((resolve: () => void) => {
      httpServer.listen(0, "127.0.0.1", resolve);
    });
    baseUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}`;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      httpServer.close((): void => {
        resolve();
      });
    });
  });

  beforeEach(() => {
    stored = null;
    writes = [];

    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });
    jest
      .spyOn(GlobalConfigService, "writeHostChecks")
      .mockImplementation(async (state: JSONObject): Promise<void> => {
        writes.push(state);
        stored = state;
      });
    jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockImplementation(async (): Promise<GlobalConfig> => {
        return Object.assign(new GlobalConfig(), { hostChecks: stored });
      });
    jest
      .spyOn(ProjectMiddleware, "isMasterApiKey")
      .mockImplementation(async (apiKey: ObjectID): Promise<boolean> => {
        return apiKey.toString() === MASTER_API_KEY;
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const signInAs: (requestSession: RequestSession) => void = (
    requestSession: RequestSession,
  ): void => {
    jest
      .spyOn(UserMiddleware, "readRequestSession")
      .mockResolvedValue(requestSession);
  };

  const tell: (
    headers: Record<string, string>,
    body: unknown,
    query?: string,
  ) => Promise<Asked> = async (
    headers: Record<string, string>,
    body: unknown,
    query: string = "",
  ): Promise<Asked> => {
    const response: globalThis.Response = await fetch(
      `${baseUrl}${HOST_CHECKS_URL_PATH}${query}`,
      {
        method: "POST",
        headers: { "content-type": "application/json", ...headers },
        body: JSON.stringify(body),
      },
    );

    return {
      status: response.status,
      body: (await response.json()) as JSONObject,
    };
  };

  test("with the server's cluster key: kept with the server's own time, and OneUptime Health reads it, without its log lines", async () => {
    const before: number = Date.now();
    const result: Asked = await tell(
      ClusterKeyAuthorization.getClusterKeyHeaders(),
      reportBody(),
    );

    expect(result.status).toBe(200);
    expect(result.body).toMatchObject({
      received: true,
      source: HostChecksSource.Host,
      findings: 1,
    });
    expect(writes).toHaveLength(1);
    expect(JSON.stringify(writes[0])).not.toContain("ECONNREFUSED");

    const facts: Array<HostChecksFact> = await HostChecksStore.readFacts(
      new Date(),
    );

    expect(facts).toHaveLength(1);
    expect(facts[0]!.isOverdue).toBe(false);
    expect(
      facts[0]!.report.findings.map((finding: HostCheckFinding): string => {
        return finding.id;
      }),
    ).toEqual(["container-restarting"]);
    expect(Date.parse(facts[0]!.report.receivedAt)).toBeGreaterThanOrEqual(
      before - 1000,
    );
  });

  test("a schedule turned off forgets the report", async () => {
    await tell(ClusterKeyAuthorization.getClusterKeyHeaders(), reportBody());

    const result: Asked = await tell(
      ClusterKeyAuthorization.getClusterKeyHeaders(),
      { stopped: true, tool: "npm-run-doctor" },
    );

    expect(result).toEqual({
      status: 200,
      body: { source: HostChecksSource.Host, forgotten: true },
    });
    expect(await HostChecksStore.readFacts(new Date())).toEqual([]);
  });

  test("a body that is no report is refused, and nothing is written", async () => {
    for (const body of [
      {},
      { everyMinutes: 15 },
      { ...reportBody(), everyMinutes: 7 },
      { stopped: true, tool: "kubectl" },
      "ok",
    ]) {
      const result: Asked = await tell(
        ClusterKeyAuthorization.getClusterKeyHeaders(),
        body,
      );

      expect(result.status).toBe(400);
    }

    expect(writes).toEqual([]);
  });

  test("without the key it is refused: an outsider, a master admin's session and the master API key alike", async () => {
    expect(await tell({}, reportBody())).toEqual({
      status: 400,
      body: { message: CLUSTER_KEY_NOT_FOUND_MESSAGE },
    });
    expect(await tell({ apikey: MASTER_API_KEY }, reportBody())).toEqual({
      status: 400,
      body: { message: CLUSTER_KEY_NOT_FOUND_MESSAGE },
    });

    signInAs({
      kind: "user",
      session: {
        userId: ObjectID.generate(),
        email: "admin@example.com",
        name: "Admin",
        isMasterAdmin: true,
      },
    } as unknown as RequestSession);
    expect(await tell({}, { stopped: true, tool: "diagnose-sh" })).toEqual({
      status: 400,
      body: { message: CLUSTER_KEY_NOT_FOUND_MESSAGE },
    });

    expect(writes).toEqual([]);
  });

  test("a wrong key, a value this repository ships, or the key in its URL, is refused, and nothing is written", async () => {
    expect(await tell({ clusterkey: "not-the-key" }, reportBody())).toEqual({
      status: 400,
      body: { message: INVALID_CLUSTER_KEY_MESSAGE },
    });

    for (const shipped of ["please-change-this-to-random-value", "secret"]) {
      expect(await tell({ clusterkey: shipped }, reportBody())).toEqual({
        status: 400,
        body: { message: SHIPPED_CLUSTER_KEY_MESSAGE },
      });
    }

    const headers: Record<string, string> =
      ClusterKeyAuthorization.getClusterKeyHeaders();

    expect(
      await tell(
        headers,
        reportBody(),
        `?clusterkey=${encodeURIComponent(Object.values(headers)[0]!)}`,
      ),
    ).toEqual({ status: 400, body: { message: CLUSTER_KEY_IN_URL_MESSAGE } });

    expect(writes).toEqual([]);
  });
});
