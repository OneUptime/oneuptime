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
import AdminHealthRouter, {
  getOpenedAddressMismatch,
} from "../../API/AdminHealth";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Redis from "Common/Server/Infrastructure/Redis";
import { Host, HttpProtocol } from "Common/Server/EnvironmentConfig";
import ClusterKeyAuthorization from "Common/Server/Middleware/ClusterKeyAuthorization";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import CustomDomainServerReadiness from "Common/Server/Utils/CustomDomain/CustomDomainServerReadiness";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Protocol from "Common/Types/API/Protocol";
import Exception from "Common/Types/Exception/Exception";
import InstallationHealthUtil, {
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ServerInstallKind } from "Common/Types/ServerSetup/ServerSetupChecklist";

/*
 * WHERE THE ADMIN DASHBOARD WAS OPENED, AGAINST HOST AND HTTP_PROTOCOL (#12777).
 *
 * The Admin Dashboard's GET of /api/admin/health/doctor says where it was
 * opened (`openedAt`, the browser's window.location.origin). When HOST and
 * HTTP_PROTOCOL make OneUptime's links point elsewhere, its answer says so,
 * with the fix for how this server was installed. The cluster-key POST of
 * `npm run doctor` and diagnose.sh never compares an address, whatever it
 * sends.
 */

// Somewhere HOST and HTTP_PROTOCOL do not point to, whatever the suite's config.env holds.
const ELSEWHERE: string = "https://elsewhere.example.com:8443";

// Where this suite's HOST and HTTP_PROTOCOL point: no mismatch.
const HOME: string = `${HttpProtocol === Protocol.HTTPS ? "https" : "http"}://${Host}`;

describe("the address the Admin Dashboard was opened at", () => {
  let httpServer: Server;
  let baseUrl: string = "";
  const installedWith: string | undefined = process.env["INSTALLED_WITH"];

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
    await new Promise<void>((resolve: () => void) => {
      httpServer.close((): void => {
        resolve();
      });
    });
  });

  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
    // No connection held: every datastore is down, and nothing is dialled.
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(null);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest
      .spyOn(CustomDomainServerReadiness, "createProof")
      .mockReturnValue("nonce.signature");
    // A master admin's session.
    jest.spyOn(UserMiddleware, "readRequestSession").mockResolvedValue({
      kind: "user",
      session: {
        userId: ObjectID.generate(),
        email: "admin@example.com",
        name: "Admin",
        isMasterAdmin: true,
      },
    } as unknown as RequestSession);
    delete process.env["INSTALLED_WITH"];
  });

  afterEach(() => {
    jest.restoreAllMocks();

    if (installedWith === undefined) {
      delete process.env["INSTALLED_WITH"];
    } else {
      process.env["INSTALLED_WITH"] = installedWith;
    }
  });

  const ask: (
    method: "GET" | "POST",
    openedAt: string | null,
  ) => Promise<InstallationHealthAnswer> = async (
    method: "GET" | "POST",
    openedAt: string | null,
  ): Promise<InstallationHealthAnswer> => {
    const query: string = openedAt
      ? `?openedAt=${encodeURIComponent(openedAt)}`
      : "";
    const response: globalThis.Response = await fetch(
      `${baseUrl}/api/admin/health/doctor${query}`,
      {
        method,
        headers:
          method === "POST"
            ? ClusterKeyAuthorization.getClusterKeyHeaders()
            : {},
      },
    );

    expect(response.status).toBe(200);

    return InstallationHealthUtil.parseAnswer(
      (await response.json()) as JSONObject,
    )!;
  };

  const addressFinding: (
    answer: InstallationHealthAnswer,
  ) => InstallationHealthFinding | undefined = (
    answer: InstallationHealthAnswer,
  ): InstallationHealthFinding | undefined => {
    return answer.findings.find((finding: InstallationHealthFinding) => {
      return finding.id === InstallationHealthFindingId.AddressMismatch;
    });
  };

  test("opened elsewhere: the GET's answer names where, HOST and HTTP_PROTOCOL, and where links point", async () => {
    const finding: InstallationHealthFinding | undefined = addressFinding(
      await ask("GET", ELSEWHERE),
    );

    expect(finding).toBeDefined();
    expect(finding!.level).toBe("warn");
    expect(finding!.values["openedAt"]).toBe(ELSEWHERE);
    expect(finding!.values["host"]).toBe(Host);
    expect(finding!.values["linksAt"]).toBe(HOME);
    expect(finding!.sentence).toContain(`You opened OneUptime at ${ELSEWHERE}`);
  });

  test("its fix is the one for how this server was installed", async () => {
    process.env["INSTALLED_WITH"] = "docker-compose";

    expect(addressFinding(await ask("GET", ELSEWHERE))!.fixSentence).toBe(
      `If people open OneUptime at ${ELSEWHERE}, set HOST=elsewhere.example.com:8443 and HTTP_PROTOCOL=https in config.env, then run npm start. Otherwise, open OneUptime at ${HOME}.`,
    );

    expect(getOpenedAddressMismatch(ELSEWHERE)!.installKind).toBe(
      ServerInstallKind.DockerCompose,
    );
  });

  test("opened where HOST and HTTP_PROTOCOL point, or not said: nothing", async () => {
    expect(addressFinding(await ask("GET", HOME))).toBeUndefined();
    expect(addressFinding(await ask("GET", null))).toBeUndefined();
    expect(
      addressFinding(await ask("GET", "javascript:alert(1)")),
    ).toBeUndefined();
  });

  test("the doctor's cluster-key POST never compares an address, whatever it sends", async () => {
    const answer: InstallationHealthAnswer = await ask("POST", ELSEWHERE);

    expect(answer.addressProof).toBe("nonce.signature");
    expect(addressFinding(answer)).toBeUndefined();
  });

  test("an address sent twice, or as anything but text, is not read", () => {
    expect(getOpenedAddressMismatch([ELSEWHERE, ELSEWHERE])).toBeNull();
    expect(getOpenedAddressMismatch({ origin: ELSEWHERE })).toBeNull();
    expect(getOpenedAddressMismatch(undefined)).toBeNull();
  });
});
