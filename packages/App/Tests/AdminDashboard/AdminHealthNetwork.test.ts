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
import { SpyInstance } from "jest-mock";
import fs from "fs";
import { createServer, Server } from "http";
import net, { AddressInfo } from "net";
import os from "os";
import path from "path";
import AdminHealthRouter, {
  DEFAULT_INSTALLATION_HEALTH_READERS,
  NETWORK_PAGE_READERS,
  readCustomDomainCertificateCounts,
} from "../../API/AdminHealth";
import { getNetworkCheckOptions } from "../../API/AdminHealthNetwork";
import TwilioHttpClient from "../../FeatureSet/Notification/Utils/TwilioHttpClient";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Queue from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { CustomDomainPageKind } from "Common/Server/Utils/CustomDomain/CustomDomainPages";
import UploadedCertificateExpiry from "Common/Server/Utils/CustomDomain/UploadedCertificateExpiry";
import GreenlockUtil, {
  TlsCertificateDiagnosticItem,
} from "Common/Server/Utils/Greenlock/Greenlock";
import logger from "Common/Server/Utils/Logger";
import AddressCheck from "Common/Server/Utils/Network/AddressCheck";
import AddressCheckStore from "Common/Server/Utils/Network/AddressCheckStore";
import NetworkCheck, {
  NetworkCheckOptions,
} from "Common/Server/Utils/Network/NetworkCheck";
import NetworkCheckStore from "Common/Server/Utils/Network/NetworkCheckStore";
import NetworkCheckTargets, {
  NetworkCheckSettings,
} from "Common/Server/Utils/Network/NetworkCheckTargets";
import { clearOutboundProxyEnvironmentForEachTest } from "Common/Tests/Server/TestingUtils/OutboundProxyFixture";
import { CertificateOrderFailureCause } from "Common/Types/CustomDomain/CertificateOrderFailureCause";
import Exception from "Common/Types/Exception/Exception";
import AddressCheckUtil, {
  ADDRESS_CHECK_KEEP_FOR_MS,
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
} from "Common/Types/InstallationHealth/AddressCheck";
import InstallationHealthUtil, {
  InstallationHealthAnswer,
  InstallationHealthFinding,
} from "Common/Types/InstallationHealth/InstallationHealth";
import NetworkCheckUtil, {
  NETWORK_CHECK_KEEP_FOR_MS,
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckService,
  NetworkCheckTarget,
} from "Common/Types/InstallationHealth/NetworkCheck";
import NetworkPageUtil, {
  NetworkPageAnswer,
  NetworkPageRow,
  NetworkPageRowState,
} from "Common/Types/InstallationHealth/NetworkPage";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * THE HEALTH PAGE'S NETWORK CHECK, THROUGH THE REAL ADMIN HEALTH ROUTER (#12778).
 *
 * Real HTTP through the real router and master-admin middleware, with the
 * session it reads stood in for, the settings the check reads stood in for
 * (NetworkCheckTargets.read: no database here) and, but for one test that
 * dials a closed port on this machine, the check itself:
 *
 *   - loading the Health page (GET) reads what the last check found and
 *     never runs one; the button (POST) runs one, for the hosts the settings
 *     use, and both take a master admin's session only;
 *   - what it found is kept: the page, What needs attention and the
 *     support bundle read it back;
 *   - a check that cannot run is an error, never an answer that all is
 *     well;
 *   - each host is reached as OneUptime's own requests reach it: through
 *     the outbound proxy, and Twilio's as Twilio's client sends them;
 *   - both answer Admin > Health > Network & domains too (#12982): the
 *     page around what the check found, whose Run again runs the address
 *     check beside it.
 */

clearOutboundProxyEnvironmentForEachTest();

interface HttpResult {
  status: number;
  body: JSONObject;
}

type RouteLayer = {
  route?: {
    path: string;
    methods: Record<string, boolean>;
    stack: Array<{ handle: unknown }>;
  };
};

// SMS and calls through the server's Twilio account, and nothing else set up.
const TWILIO_ONLY: NetworkCheckSettings = {
  email: null,
  callAndSmsGatewayUrl: null,
  isTwilioSetUp: true,
  isWhatsAppSetUp: false,
  isTelegramSetUp: false,
  isSlackSetUp: false,
  microsoftTeamsOrigins: [],
  ordersCertificates: false,
  updateCheckUrl: null,
  llmBaseUrls: [],
  licenseServerUrl: null,
};

const TWILIO: NetworkCheckTarget = {
  service: NetworkCheckService.SmsAndCalls,
  host: "api.twilio.com",
  port: 443,
  isTls: true,
  usesProxy: true,
};

const SENDGRID: NetworkCheckTarget = {
  service: NetworkCheckService.Email,
  host: "api.sendgrid.com",
  port: 443,
  isTls: true,
  usesProxy: true,
};

const TWILIO_FINDING: string =
  "network-unreachable-sms-and-calls-api.twilio.com-443";

// Twilio blocked, as a firewall that refuses it does: checked just now.
const twilioRefused: () => NetworkCheckResult = (): NetworkCheckResult => {
  return {
    checkedAt: new Date().toISOString(),
    resolvers: ["127.0.0.11"],
    hosts: [
      {
        ...TWILIO,
        outcome: NetworkCheckOutcome.Refused,
        via: null,
        latencyMs: null,
        addresses: ["203.0.113.7"],
        issuer: null,
        error: "ECONNREFUSED",
      },
    ],
  };
};

const asJson: (value: unknown) => JSONObject = (value: unknown): JSONObject => {
  return JSON.parse(JSON.stringify(value)) as JSONObject;
};

// Behind Nginx that passes no Upgrade header on: checked just now.
const nginxDropsUpgrade: () => AddressCheckResult = (): AddressCheckResult => {
  return {
    checkedAt: new Date().toISOString(),
    address: "https://oneuptime.example.com",
    proxy: AddressCheckProxy.Nginx,
    server: "nginx",
    proxyHeaders: [],
    forwardedForCount: 2,
    steps: [
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Reach,
        outcome: AddressCheckOutcome.Ok,
        status: 200,
      }),
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.WebSocket,
        outcome: AddressCheckOutcome.Failed,
        reason: AddressCheckReason.UpgradeDropped,
        status: 400,
      }),
    ],
  };
};

// The page, as the route answered it.
const pageOf: (body: JSONObject) => NetworkPageAnswer = (
  body: JSONObject,
): NetworkPageAnswer => {
  const page: NetworkPageAnswer | null = NetworkPageUtil.parse(body["page"]);

  expect(page).not.toBeNull();

  return page!;
};

let httpServer: Server;
let baseUrl: string = "";

const session: (data: {
  isMasterAdmin: boolean;
  kind?: "user" | "blocked";
}) => RequestSession = (data: {
  isMasterAdmin: boolean;
  kind?: "user" | "blocked";
}): RequestSession => {
  return {
    kind: data.kind || "user",
    session: {
      userId: ObjectID.generate(),
      email: "admin@example.com",
      name: "Admin",
      isMasterAdmin: data.isMasterAdmin,
    },
  } as unknown as RequestSession;
};

const signInAs: (requestSession: RequestSession) => void = (
  requestSession: RequestSession,
): void => {
  jest
    .spyOn(UserMiddleware, "readRequestSession")
    .mockResolvedValue(requestSession);
};

const ask: (
  method: "GET" | "POST",
  route?: string,
  headers?: Record<string, string>,
) => Promise<HttpResult> = async (
  method: "GET" | "POST",
  route: string = "/network",
  headers: Record<string, string> = {},
): Promise<HttpResult> => {
  const response: globalThis.Response = await fetch(
    `${baseUrl}/api/admin/health${route}`,
    {
      method: method,
      headers: { "content-type": "application/json", ...headers },
      ...(method === "POST" ? { body: "{}" } : {}),
    },
  );

  return {
    status: response.status,
    body: (await response.json()) as JSONObject,
  };
};

// A port on this machine that nothing listens on: connecting is refused.
const closedPort: () => Promise<number> = async (): Promise<number> => {
  const server: net.Server = net.createServer();

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  const port: number = (server.address() as AddressInfo).port;

  await new Promise<void>((resolve: () => void) => {
    server.close((): void => {
      resolve();
    });
  });

  return port;
};

const findingIds: (answer: InstallationHealthAnswer | null) => Array<string> = (
  answer: InstallationHealthAnswer | null,
): Array<string> => {
  return (answer?.findings || []).map(
    (finding: InstallationHealthFinding): string => {
      return finding.id;
    },
  );
};

beforeAll(async () => {
  const app: ExpressApplication = createExpressApp();
  app.use(ExpressJson());
  app.use("/api/admin/health", AdminHealthRouter);
  app.use(
    (
      error: Exception,
      _req: ExpressRequest,
      res: ExpressResponse,
      _next: NextFunction,
    ): void => {
      const status: number =
        typeof error.code === "number" && error.code >= 400 && error.code < 600
          ? error.code
          : 500;
      res.status(status).json({ message: error.message });
    },
  );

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

beforeEach(async () => {
  /*
   * No connection held: every datastore is down, and nothing is dialled.
   * Without Valkey, what a check found is kept in this process.
   */
  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);
  jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(null);
  jest.spyOn(Redis, "getClient").mockReturnValue(null);
  jest.spyOn(Redis, "isConnected").mockReturnValue(false);
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });

  // Each test starts from a check older than a day: none to read.
  await NetworkCheckStore.save({
    ...twilioRefused(),
    checkedAt: new Date(
      Date.now() - NETWORK_CHECK_KEEP_FOR_MS - 60_000,
    ).toISOString(),
  });
  await AddressCheckStore.save({
    ...nginxDropsUpgrade(),
    checkedAt: new Date(
      Date.now() - ADDRESS_CHECK_KEEP_FOR_MS - 60_000,
    ).toISOString(),
  });

  // What Network & domains reads besides the checks: no datastore here.
  jest.spyOn(NETWORK_PAGE_READERS, "servedCertificate").mockResolvedValue(null);
  jest.spyOn(NETWORK_PAGE_READERS, "visitors").mockResolvedValue({
    trustedProxyHops: 1,
    windowDays: 30,
    sharedAddresses: [],
  });
  jest.spyOn(NETWORK_PAGE_READERS, "customDomainCounts").mockResolvedValue({
    total: 3,
    verified: 3,
    issued: 2,
    uploaded: 1,
  });
  jest
    .spyOn(NETWORK_PAGE_READERS, "customDomainCertificates")
    .mockResolvedValue({
      failing: 0,
      expiring: 0,
      uploadedExpiring: 0,
      reasons: [],
    });
  jest
    .spyOn(NETWORK_PAGE_READERS, "tlsCertificateIssues")
    .mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who may run the Network check", () => {
  test("reading and running take a master admin's session only, never the master API key", () => {
    const layers: Array<RouteLayer> = (
      AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
    ).stack.filter((layer: RouteLayer): boolean => {
      return layer.route?.path === "/network";
    });

    expect(
      layers.map((layer: RouteLayer): Record<string, boolean> | undefined => {
        return layer.route?.methods;
      }),
    ).toEqual([{ get: true }, { post: true }]);

    for (const layer of layers) {
      expect(layer.route?.stack).toHaveLength(2);
      expect(layer.route?.stack[0]?.handle).toBe(
        MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      );
    }
  });

  test("without a session: 401, and no check runs", async () => {
    signInAs({ kind: "none" });
    const read: SpyInstance<typeof NetworkCheckTargets.read> = jest
      .spyOn(NetworkCheckTargets, "read")
      .mockResolvedValue(TWILIO_ONLY);
    const run: SpyInstance<typeof NetworkCheck.run> = jest.spyOn(
      NetworkCheck,
      "run",
    );

    expect((await ask("POST")).status).toBe(401);
    expect(
      (
        await ask("POST", "/network", {
          apikey: ObjectID.generate().toString(),
        })
      ).status,
    ).toBe(401);
    expect((await ask("GET")).status).toBe(401);
    expect(read).not.toHaveBeenCalled();
    expect(run).not.toHaveBeenCalled();
  });

  test("a user who is not a master admin: refused, and no check runs", async () => {
    signInAs(session({ isMasterAdmin: false }));
    const run: SpyInstance<typeof NetworkCheck.run> = jest.spyOn(
      NetworkCheck,
      "run",
    );

    const result: HttpResult = await ask("POST");

    expect(result.status).toBe(422);
    expect(result.body["result"]).toBeUndefined();
    expect(run).not.toHaveBeenCalled();
  });
});

describe("what a master admin reads and runs", () => {
  test("loading the Health page reads what the last check found, and runs none", async () => {
    signInAs(session({ isMasterAdmin: true }));
    const read: SpyInstance<typeof NetworkCheckTargets.read> = jest.spyOn(
      NetworkCheckTargets,
      "read",
    );
    const run: SpyInstance<typeof NetworkCheck.run> = jest.spyOn(
      NetworkCheck,
      "run",
    );

    const result: HttpResult = await ask("GET");

    expect(result.status).toBe(200);
    expect(result.body["result"]).toBeNull();
    expect(pageOf(result.body).network).toBeNull();
    expect(read).not.toHaveBeenCalled();
    expect(run).not.toHaveBeenCalled();
  });

  test("the button runs one, for the hosts the settings use, as OneUptime's own requests reach them", async () => {
    signInAs(session({ isMasterAdmin: true }));
    const found: NetworkCheckResult = twilioRefused();
    jest.spyOn(NetworkCheckTargets, "read").mockResolvedValue(TWILIO_ONLY);
    const run: SpyInstance<typeof NetworkCheck.run> = jest
      .spyOn(NetworkCheck, "run")
      .mockResolvedValue(found);

    const result: HttpResult = await ask("POST");

    expect(result.status).toBe(200);
    expect(result.body["result"]).toEqual(asJson(found));
    expect(run).toHaveBeenCalledTimes(1);
    expect(run.mock.calls[0]?.[0]).toEqual([TWILIO]);
    // Every check gets the same options, loaded once.
    expect(run.mock.calls[0]?.[1]).toBe(await getNetworkCheckOptions());
  });

  test("what it found is kept: the page reads it back, What needs attention warns of it, the support bundle carries it", async () => {
    signInAs(session({ isMasterAdmin: true }));
    const found: NetworkCheckResult = twilioRefused();
    jest.spyOn(NetworkCheckTargets, "read").mockResolvedValue(TWILIO_ONLY);
    const run: SpyInstance<typeof NetworkCheck.run> = jest
      .spyOn(NetworkCheck, "run")
      .mockResolvedValue(found);
    jest.spyOn(Queue, "getQueueStats").mockResolvedValue({
      waiting: 0,
      active: 0,
      completed: 0,
      failed: 0,
      delayed: 0,
      scheduled: 0,
      repeatable: 0,
      total: 0,
    });
    jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue([]);

    expect((await ask("POST")).status).toBe(200);

    // The page.
    expect((await ask("GET")).body["result"]).toEqual(asJson(found));

    // What needs attention: the doctor's own reader, and its answer.
    expect(await DEFAULT_INSTALLATION_HEALTH_READERS.networkCheck!()).toEqual(
      found,
    );

    const doctor: HttpResult = await ask("GET", "/doctor");
    const answer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(doctor.body);

    expect(doctor.status).toBe(200);
    expect(findingIds(answer)).toContain(TWILIO_FINDING);
    expect(
      answer?.findings.find((finding: InstallationHealthFinding): boolean => {
        return finding.id === TWILIO_FINDING;
      })?.sentence,
    ).toBe(
      "OneUptime could not connect to api.twilio.com on port 443: the connection was refused.",
    );

    // The support bundle, with the doctor's answer it carries.
    const bundle: HttpResult = await ask("GET", "/support-bundle");

    expect(bundle.status).toBe(200);
    expect(bundle.body["network"]).toEqual(asJson(found));
    // And Network & domains around it, as the page shows it (#12982).
    expect(
      NetworkPageUtil.parse(bundle.body["networkAndDomains"])?.network,
    ).toEqual(found);
    expect(
      findingIds(InstallationHealthUtil.parseAnswer(bundle.body["doctor"])),
    ).toContain(TWILIO_FINDING);

    // None of them ran another.
    expect(run).toHaveBeenCalledTimes(1);
  });

  test("SMS set up and its gateway refusing connections: the check finds it, and What needs attention warns", async () => {
    signInAs(session({ isMasterAdmin: true }));
    const port: number = await closedPort();
    jest.spyOn(NetworkCheckTargets, "read").mockResolvedValue({
      ...TWILIO_ONLY,
      isTwilioSetUp: false,
      callAndSmsGatewayUrl: `http://127.0.0.1:${port}/sms`,
    });

    const result: HttpResult = await ask("POST");

    expect(result.status).toBe(200);

    const found: NetworkCheckResult | null = NetworkCheckUtil.parse(
      result.body["result"],
    );

    expect(found?.hosts).toEqual([
      expect.objectContaining({
        service: NetworkCheckService.SmsAndCalls,
        host: "127.0.0.1",
        port: port,
        outcome: NetworkCheckOutcome.Refused,
        via: null,
        error: "ECONNREFUSED",
      }),
    ]);

    const doctor: HttpResult = await ask("GET", "/doctor");

    expect(
      findingIds(InstallationHealthUtil.parseAnswer(doctor.body)),
    ).toContain(`network-unreachable-sms-and-calls-127.0.0.1-${port}`);
  });

  test("a check that cannot run is an error, never an answer that all is well, and nothing is kept", async () => {
    signInAs(session({ isMasterAdmin: true }));
    jest
      .spyOn(NetworkCheckTargets, "read")
      .mockRejectedValue(new Error("connect ECONNREFUSED 127.0.0.1:5432"));
    const run: SpyInstance<typeof NetworkCheck.run> = jest.spyOn(
      NetworkCheck,
      "run",
    );

    const result: HttpResult = await ask("POST");

    expect(result.status).toBe(500);
    expect(result.body["result"]).toBeUndefined();
    expect(run).not.toHaveBeenCalled();
    expect((await ask("GET")).body["result"]).toBeNull();
  });
});

describe("Admin > Health > Network & domains (#12982)", () => {
  const askWith: (body: JSONObject) => Promise<HttpResult> = async (
    body: JSONObject,
  ): Promise<HttpResult> => {
    const response: globalThis.Response = await fetch(
      `${baseUrl}/api/admin/health/network`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      },
    );

    return {
      status: response.status,
      body: (await response.json()) as JSONObject,
    };
  };

  const rowOf: (rows: Array<NetworkPageRow>, key: string) => NetworkPageRow = (
    rows: Array<NetworkPageRow>,
    key: string,
  ): NetworkPageRow => {
    const row: NetworkPageRow | undefined = rows.find(
      (candidate: NetworkPageRow): boolean => {
        return candidate.key === key;
      },
    );

    expect(row).toBeDefined();

    return row!;
  };

  test("opening the page answers every part from what was last found, and runs no check", async () => {
    signInAs(session({ isMasterAdmin: true }));
    const runNetwork: SpyInstance<typeof NetworkCheck.run> = jest.spyOn(
      NetworkCheck,
      "run",
    );
    const runAddress: SpyInstance<typeof AddressCheck.run> = jest.spyOn(
      AddressCheck,
      "run",
    );

    const result: HttpResult = await ask("GET");
    const page: NetworkPageAnswer = pageOf(result.body);

    expect(result.status).toBe(200);
    expect(page.address).toBeNull();
    expect(page.network).toBeNull();
    expect(page.visitors).toEqual({
      trustedProxyHops: 1,
      windowDays: 30,
      sharedAddresses: [],
    });
    expect(page.customDomains).toMatchObject({
      total: 3,
      verified: 3,
      issued: 2,
      uploaded: 1,
      failing: 0,
    });
    // Nothing checked in the last day: every row of Your address says so.
    expect(
      NetworkPageUtil.getAddressRows(page).every(
        (row: NetworkPageRow): boolean => {
          return row.state === NetworkPageRowState.NotChecked;
        },
      ),
    ).toBe(true);
    expect(runNetwork).not.toHaveBeenCalled();
    expect(runAddress).not.toHaveBeenCalled();
  });

  test("Run again runs the address check beside the Network check, and the WebSocket row says what the proxy stopped", async () => {
    signInAs(session({ isMasterAdmin: true }));
    jest.spyOn(NetworkCheckTargets, "read").mockResolvedValue(TWILIO_ONLY);
    jest.spyOn(NetworkCheck, "run").mockResolvedValue(twilioRefused());
    const runAddress: SpyInstance<typeof AddressCheck.run> = jest
      .spyOn(AddressCheck, "run")
      .mockResolvedValue(nginxDropsUpgrade());

    const result: HttpResult = await askWith({ address: true });
    const page: NetworkPageAnswer = pageOf(result.body);

    expect(result.status).toBe(200);
    expect(runAddress).toHaveBeenCalledTimes(1);
    expect(page.address?.proxy).toBe(AddressCheckProxy.Nginx);
    expect(
      rowOf(NetworkPageUtil.getAddressRows(page), AddressCheckStep.WebSocket)
        .state,
    ).toBe(NetworkPageRowState.Failed);
    expect(
      rowOf(
        NetworkPageUtil.getOutboundRows(page),
        `${NetworkCheckService.SmsAndCalls}-api.twilio.com-443`,
      ).state,
    ).toBe(NetworkPageRowState.Failed);

    // Kept: opening the page again reads it, and runs nothing.
    expect(pageOf((await ask("GET")).body).address?.proxy).toBe(
      AddressCheckProxy.Nginx,
    );
    expect(runAddress).toHaveBeenCalledTimes(1);
  });

  test("the Health page's Network button runs no address check", async () => {
    signInAs(session({ isMasterAdmin: true }));
    jest.spyOn(NetworkCheckTargets, "read").mockResolvedValue(TWILIO_ONLY);
    jest.spyOn(NetworkCheck, "run").mockResolvedValue(twilioRefused());
    const runAddress: SpyInstance<typeof AddressCheck.run> = jest.spyOn(
      AddressCheck,
      "run",
    );

    expect((await askWith({})).status).toBe(200);
    expect((await askWith({ address: "yes" })).status).toBe(200);
    expect(runAddress).not.toHaveBeenCalled();
  });

  test("an address check that cannot run leaves the page as it was, and the Network check still answers", async () => {
    signInAs(session({ isMasterAdmin: true }));
    const found: NetworkCheckResult = twilioRefused();
    jest.spyOn(NetworkCheckTargets, "read").mockResolvedValue(TWILIO_ONLY);
    jest.spyOn(NetworkCheck, "run").mockResolvedValue(found);
    jest
      .spyOn(AddressCheck, "run")
      .mockRejectedValue(new Error("getaddrinfo ENOTFOUND"));

    const result: HttpResult = await askWith({ address: true });

    expect(result.status).toBe(200);
    expect(result.body["result"]).toEqual(asJson(found));
    expect(pageOf(result.body).address).toBeNull();
    expect(logger.error).toHaveBeenCalled();
  });

  test("a part that cannot be read is not read, never none, and the rest still come", async () => {
    signInAs(session({ isMasterAdmin: true }));
    jest
      .spyOn(NETWORK_PAGE_READERS, "customDomainCounts")
      .mockRejectedValue(new Error("connect ECONNREFUSED 127.0.0.1:5432"));
    jest
      .spyOn(NETWORK_PAGE_READERS, "visitors")
      .mockRejectedValue(new Error("connect ECONNREFUSED 127.0.0.1:5432"));

    const result: HttpResult = await ask("GET");
    const page: NetworkPageAnswer = pageOf(result.body);

    expect(result.status).toBe(200);
    expect(page.customDomains).toBeNull();
    expect(page.visitors).toBeNull();
    expect(
      rowOf(NetworkPageUtil.getVisitorRows(page), "shared-addresses").state,
    ).toBe(NetworkPageRowState.NotChecked);
  });

  test("the custom domains' certificates are counted from every certificate OneUptime got, never HOST's, with the uploaded ones that expire within the same days (#13012)", async () => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({} as never);
    const certificate: (
      data: Partial<TlsCertificateDiagnosticItem> & { domain: string },
    ) => TlsCertificateDiagnosticItem = (
      data: Partial<TlsCertificateDiagnosticItem> & { domain: string },
    ): TlsCertificateDiagnosticItem => {
      return {
        isPrimaryHost: false,
        expiresAt: new Date("2026-12-17T10:00:00.000Z"),
        daysUntilExpiry: 10,
        status: "expiring_soon",
        recentOrderFailures: 0,
        ...data,
      };
    };
    const host: TlsCertificateDiagnosticItem = certificate({
      domain: "oneuptime.example.com",
      isPrimaryHost: true,
      status: "expired",
      daysUntilExpiry: 0,
      recentOrderFailures: 4,
      lastOrderCause: CertificateOrderFailureCause.Connection,
    });
    const failing: TlsCertificateDiagnosticItem = certificate({
      domain: "status.one.example",
      recentOrderFailures: 3,
      lastOrderCause: CertificateOrderFailureCause.CnameRemoved,
    });

    jest
      .spyOn(GreenlockUtil, "getTlsCertificateExpirySummary")
      .mockResolvedValue({
        checkedAt: new Date("2026-12-07T10:00:00.000Z"),
        warningThresholdDays: 14,
        repeatedFailureThreshold: 3,
        totalCertificates: 4,
        healthyCount: 1,
        expiringSoonCount: 2,
        expiredCount: 1,
        repeatedFailureCount: 2,
        primaryHostDomain: "oneuptime.example.com",
        primaryHostCertificate: host,
        primaryHostNotIssued: null,
        expired: [host],
        expiringSoon: [failing, certificate({ domain: "status.two.example" })],
        // Expiring and failing to renew: one domain, counted once.
        repeatedFailures: [host, failing],
      });
    const findExpiringBy: SpyInstance<
      typeof UploadedCertificateExpiry.findExpiringBy
    > = jest
      .spyOn(UploadedCertificateExpiry, "findExpiringBy")
      .mockResolvedValue([
        {
          kind: CustomDomainPageKind.StatusPage,
          domainId: ObjectID.generate().toString(),
          domain: "status.acme.example",
          projectId: ObjectID.generate().toString(),
          pageId: ObjectID.generate().toString(),
          expiresAt: new Date("2026-12-12T10:00:00.000Z"),
        },
      ]);

    expect(await readCustomDomainCertificateCounts()).toEqual({
      failing: 1,
      expiring: 2,
      uploadedExpiring: 1,
      reasons: [
        { cause: CertificateOrderFailureCause.CnameRemoved, domains: 1 },
      ],
    });
    // Within the days the free certificates are judged by.
    expect(findExpiringBy).toHaveBeenCalledWith(
      new Date("2026-12-21T10:00:00.000Z"),
    );

    // No database: not read, never none.
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);
    expect(await readCustomDomainCertificateCounts()).toBeNull();
  });
});

describe("how the check reaches each host: as OneUptime's own requests do", () => {
  const urlOf: (target: NetworkCheckTarget) => URL = (
    target: NetworkCheckTarget,
  ): URL => {
    return new URL(`https://${target.host}:${target.port}`);
  };

  const savedCaBundle: string | undefined = process.env["TWILIO_CA_BUNDLE"];
  let directory: string = "";
  let options: NetworkCheckOptions = {};

  beforeEach(async () => {
    options = await getNetworkCheckOptions();
    TwilioHttpClient.resetFallbackLog();
    delete process.env["TWILIO_CA_BUNDLE"];
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "network-check-"));
  });

  afterEach(() => {
    if (savedCaBundle === undefined) {
      delete process.env["TWILIO_CA_BUNDLE"];
    } else {
      process.env["TWILIO_CA_BUNDLE"] = savedCaBundle;
    }

    fs.rmSync(directory, { recursive: true, force: true });
  });

  test("with no proxy set, every host directly", () => {
    expect(options.getProxyFor!(urlOf(TWILIO), TWILIO)).toBeNull();
    expect(options.getProxyFor!(urlOf(SENDGRID), SENDGRID)).toBeNull();
  });

  test("with HTTP_PROXY the only proxy set: Twilio's API through it, as Twilio's client sends; the other HTTPS hosts directly", () => {
    process.env["HTTP_PROXY"] = "http://proxy.corp.example:3128";

    expect(options.getProxyFor!(urlOf(TWILIO), TWILIO)?.toString()).toBe(
      "http://proxy.corp.example:3128/",
    );
    expect(options.getProxyFor!(urlOf(SENDGRID), SENDGRID)).toBeNull();
  });

  test("with HTTPS_PROXY set: every host through it", () => {
    process.env["HTTPS_PROXY"] = "http://proxy.corp.example:3128";

    for (const target of [TWILIO, SENDGRID]) {
      expect(options.getProxyFor!(urlOf(target), target)?.toString()).toBe(
        "http://proxy.corp.example:3128/",
      );
    }
  });

  test("TWILIO_CA_BUNDLE is trusted for Twilio's API alone; one that cannot be read leaves Node's", () => {
    const bundlePath: string = path.join(directory, "twilio-ca.pem");
    fs.writeFileSync(bundlePath, "twilio's CA bundle");

    expect(options.getCa!(TWILIO)).toBeUndefined();

    process.env["TWILIO_CA_BUNDLE"] = bundlePath;

    expect(options.getCa!(TWILIO)?.toString()).toBe("twilio's CA bundle");
    expect(options.getCa!(SENDGRID)).toBeUndefined();
    expect(
      options.getCa!({
        ...TWILIO,
        service: NetworkCheckService.Ai,
      }),
    ).toBeUndefined();

    process.env["TWILIO_CA_BUNDLE"] = path.join(directory, "missing.pem");

    expect(options.getCa!(TWILIO)).toBeUndefined();
  });
});
