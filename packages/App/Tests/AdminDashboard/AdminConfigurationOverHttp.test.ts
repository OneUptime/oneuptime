import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { createServer, Server } from "http";
import { AddressInfo } from "net";

/*
 * ADMIN DASHBOARD > SETTINGS > CONFIGURATION (#12880), over HTTP through
 * the real router: master admins only, every setting of OneUptime's own
 * with the value it runs with, and never a secret's value - a secret is
 * only set, a placeholder or unset.
 *
 * Master-admin sign-in is a header here; what each process runs with is
 * what ProcessRegistry.read answers.
 */

jest.mock("Common/Server/Middleware/MasterAdminAuthorization", () => {
  type Request = { headers: Record<string, string | undefined> };
  type Response = {
    status: (code: number) => { json: (body: unknown) => void };
  };

  return {
    __esModule: true,
    default: {
      isAuthorizedMasterAdminMiddleware: (
        req: Request,
        res: Response,
        next: () => void,
      ): void => {
        if (req.headers["x-test-master-admin"] === "yes") {
          return next();
        }

        res.status(401).json({ message: "Master admins only." });
      },
    },
  };
});

import AdminConfigurationRouter from "../../API/AdminConfiguration";
import {
  createExpressApp,
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import ProcessRegistry from "Common/Server/Utils/InstanceHealth/ProcessRegistry";
import {
  ConfigurationAnswer,
  ConfigurationRow,
} from "Common/Types/Configuration/ConfigurationAnswer";
import Exception from "Common/Types/Exception/Exception";
import {
  ProcessFleet,
  ProcessRunning,
} from "Common/Types/InstallationHealth/ProcessHealth";

// The server's own secrets, set for this test: none may be in an answer.
const SECRETS: Record<string, string> = {
  ENCRYPTION_SECRET: "enc-7c1f9a2b3d4e5f60718293a4",
  ONEUPTIME_SECRET: "one-0b9a8c7d6e5f4a3b2c1d0e9f",
  DATABASE_PASSWORD: "db-5e4d3c2b1a0f9e8d7c6b5a49",
  CLICKHOUSE_PASSWORD: "ch-1a2b3c4d5e6f7a8b9c0d1e2f",
  VALKEY_PASSWORD: "vk-9f8e7d6c5b4a39281706f5e4",
};

const SETTINGS: Record<string, string> = {
  ...SECRETS,
  LOG_LEVEL: "verbose",
  HOST: "oneuptime.acme.org",
};

let httpServer: Server;
let baseUrl: string = "";
const savedEnv: Record<string, string | undefined> = {};

const runningOf: (
  role: string,
  hostname: string,
  settings: Record<string, string>,
) => ProcessRunning = (
  role: string,
  hostname: string,
  settings: Record<string, string>,
): ProcessRunning => {
  return {
    role: role,
    hostname: hostname,
    config: { settings: settings },
  } as unknown as ProcessRunning;
};

const fetchConfiguration: (
  asMasterAdmin: boolean,
) => Promise<{ status: number; text: string }> = async (
  asMasterAdmin: boolean,
): Promise<{ status: number; text: string }> => {
  const response: globalThis.Response = await fetch(
    `${baseUrl}/api/admin/configuration`,
    {
      headers: asMasterAdmin ? { "x-test-master-admin": "yes" } : {},
    },
  );

  return { status: response.status, text: await response.text() };
};

beforeAll(async () => {
  for (const [name, value] of Object.entries(SETTINGS)) {
    savedEnv[name] = process.env[name];
    process.env[name] = value;
  }

  const app: ExpressApplication = createExpressApp();
  app.use("/api/admin/configuration", AdminConfigurationRouter);
  app.use(
    (
      error: Exception,
      _req: ExpressRequest,
      res: ExpressResponse,
      _next: NextFunction,
    ): void => {
      res.status(500).json({ message: error.message });
    },
  );

  httpServer = createServer(app);
  await new Promise<void>((resolve: () => void) => {
    httpServer.listen(0, "127.0.0.1", resolve);
  });
  baseUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}`;
});

afterAll(async () => {
  for (const [name, value] of Object.entries(savedEnv)) {
    if (value === undefined) {
      delete process.env[name];
    } else {
      process.env[name] = value;
    }
  }

  await new Promise<void>((resolve: () => void) => {
    httpServer.close((): void => {
      resolve();
    });
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GET /api/admin/configuration", () => {
  test("refuses anyone but a master admin", async () => {
    jest.spyOn(ProcessRegistry, "read").mockResolvedValue(null);

    const { status, text } = await fetchConfiguration(false);

    expect(status).toBe(401);
    expect(text).not.toContain("LOG_LEVEL");
  });

  test("lists LOG_LEVEL with the level it runs with, where it comes from and what a change needs, and marks a value OneUptime cannot read", async () => {
    jest.spyOn(ProcessRegistry, "read").mockResolvedValue(null);

    const { status, text } = await fetchConfiguration(true);
    const answer: ConfigurationAnswer = JSON.parse(text) as ConfigurationAnswer;
    const logLevel: ConfigurationRow | undefined = answer.settings.find(
      (row: ConfigurationRow): boolean => {
        return row.name === "LOG_LEVEL";
      },
    );

    expect(status).toBe(200);
    expect(logLevel).toEqual(
      expect.objectContaining({
        value: "INFO",
        source: "default",
        restart: "process",
      }),
    );
    expect(logLevel!.warning).toContain("LOG_LEVEL=verbose is not a value");
    expect(answer.hasRoles).toBe(false);
  });

  test("never answers with a secret's value: each is set, a placeholder or unset, in every part of the answer", async () => {
    jest.spyOn(ProcessRegistry, "read").mockResolvedValue({
      checkedAt: new Date().toISOString(),
      installKind: "kubernetes",
      running: [
        // Even what a process says it runs with stays out.
        runningOf("all", "oneuptime-app-1", { ...SECRETS, LOG_LEVEL: "DEBUG" }),
        runningOf("worker", "oneuptime-worker-1", {}),
      ],
      ended: [],
      missingRoles: [],
    } as ProcessFleet);

    const { status, text } = await fetchConfiguration(true);
    const answer: ConfigurationAnswer = JSON.parse(text) as ConfigurationAnswer;

    expect(status).toBe(200);

    for (const value of Object.values(SECRETS)) {
      expect(text).not.toContain(value);
    }

    for (const name of Object.keys(SECRETS)) {
      const row: ConfigurationRow | undefined = answer.settings.find(
        (candidate: ConfigurationRow): boolean => {
          return candidate.name === name;
        },
      );

      expect(row).toEqual(
        expect.objectContaining({ isSecret: true, value: null, roles: [] }),
      );
      expect(["set", "placeholder", "unset"]).toContain(row!.secretState);
    }

    // The value that differs between roles is shown for each.
    expect(
      answer.settings.find((row: ConfigurationRow): boolean => {
        return row.name === "LOG_LEVEL";
      })!.roles,
    ).toEqual([
      { role: "all", value: "DEBUG", hosts: ["oneuptime-app-1"] },
      { role: "worker", value: "INFO", hosts: ["oneuptime-worker-1"] },
    ]);
  });
});
