/*
 * The Admin Dashboard's server, Serve.ts, as `npm start` loads it - with
 * StartServer standing in, so that nothing listens and nothing connects:
 * what Serve.ts hands StartServer to gate its page with is kept, and the
 * page is served with it below, over HTTP. Nothing else is held still.
 */
const mockStartServer: {
  initOptions: Array<Record<string, unknown>>;
} = { initOptions: [] };

jest.mock("Common/Server/Utils/StartServer", () => {
  return {
    __esModule: true,
    default: {
      init: async (options: Record<string, unknown>): Promise<unknown> => {
        mockStartServer.initOptions.push(options);
        return {};
      },
      addDefaultRoutes: async (): Promise<void> => {},
    },
  };
});

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn().mockReturnValue(null),
      isConnected: jest.fn().mockReturnValue(false),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      getLogLevel: jest.fn().mockReturnValue("ERROR"),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

import "../../FeatureSet/AdminDashboard/Serve";
import UserMiddleware from "Common/Server/Middleware/UserAuthorization";
import UserService from "Common/Server/Services/UserService";
import UserSessionService from "Common/Server/Services/UserSessionService";
import {
  createExpressApp,
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import JSONWebToken from "Common/Server/Utils/JsonWebToken";
import { NOT_A_MASTER_ADMIN_MESSAGE } from "Common/Server/Utils/MasterAdminPageAccess";
import Email from "Common/Types/Email";
import { JSONObject } from "Common/Types/JSON";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { createServer, Server } from "http";
import { AddressInfo } from "net";

/*
 * THE ADMIN DASHBOARD'S OWN SERVER STILL SERVES ITS PAGE TO MASTER ADMINS
 * ONLY, OVER HTTP (#11572).
 *
 * Its server, Serve.ts, gates the page with the server's master admin
 * check (Common/Server/Utils/MasterAdminPageAccess), which reads the
 * session and the account through the user-auth middleware and the
 * services. Type-checked with the Admin Dashboard's frontend, that brought
 * most of the server into the frontend's program; Serve.ts is checked with
 * App's now (FrontendProgramsLeaveTheServerOut), and the gate is the same.
 * So the page is asked for here as a browser asks: a member who is no
 * master admin is refused, a master admin is served, someone whose master
 * admin access was taken away since they signed in is refused with the
 * session they already hold, and a visitor with no session is served the
 * shell, which sends them to sign in (MasterAdminPageAccess says why).
 */

type IndexPageGate = (
  req: ExpressRequest,
  res: ExpressResponse,
) => Promise<JSONObject>;

interface PageAnswer {
  status: number;
  body: string;
}

const MASTER_ADMIN: ObjectID = ObjectID.generate();
const FORMER_MASTER_ADMIN: ObjectID = ObjectID.generate();
const MEMBER: ObjectID = ObjectID.generate();

let server: Server | null = null;
let port: number = 0;

// An access token, as a sign-in gives it, saying whether its person was a master admin.
function sessionOf(userId: ObjectID, isMasterAdmin: boolean): string {
  return JSONWebToken.signUserLoginToken({
    tokenData: {
      userId: userId,
      email: new Email(`${userId.toString()}@example.com`),
      name: new Name("Someone"),
      timezone: null,
      isMasterAdmin: isMasterAdmin,
      isGlobalLogin: true,
      sessionId: ObjectID.generate(),
    },
    expiresInSeconds: 15 * 60,
  });
}

// The page, asked for with a session or without one.
async function askForThePage(token: string | null): Promise<PageAnswer> {
  const response: Response = await fetch(`http://127.0.0.1:${port}/admin`, {
    headers: token ? { authorization: `Bearer ${token}` } : {},
  });

  return { status: response.status, body: await response.text() };
}

beforeAll(async () => {
  const options: Record<string, unknown> | undefined =
    mockStartServer.initOptions[0];
  const gate: IndexPageGate = options?.[
    "getVariablesToRenderIndexPage"
  ] as IndexPageGate;

  // The page, served as StartServer serves a frontend's index page.
  const app: ExpressApplication = createExpressApp();

  app.get(
    "/admin",
    async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      try {
        try {
          await gate(req, res);
        } catch {
          // StartServer logs a gate that throws, and renders the page anyway.
        }

        if (res.headersSent) {
          return;
        }

        res.status(200).send("<html>Admin Dashboard</html>");
      } catch (error) {
        next(error);
      }
    },
  );

  const started: Server = createServer(app);

  await new Promise<void>((resolve: () => void) => {
    started.listen(0, "127.0.0.1", resolve);
  });

  server = started;
  port = (started.address() as AddressInfo).port;
});

afterAll(async () => {
  jest.restoreAllMocks();

  const started: Server | null = server;
  server = null;

  if (started) {
    await new Promise<void>((resolve: () => void) => {
      started.close(() => {
        resolve();
      });
    });
  }
});

beforeEach(() => {
  jest.restoreAllMocks();

  // The session is the server's to say is live; here, every one is.
  jest
    .spyOn(UserMiddleware, "getSessionLengthEndReason")
    .mockResolvedValue(null as never);
  jest.spyOn(UserService, "isUserBlocked").mockResolvedValue(false);
  jest.spyOn(UserSessionService, "isSessionLive").mockResolvedValue(true);
  // Whether each person's account is a master admin's now.
  jest
    .spyOn(UserService, "isUserMasterAdmin")
    .mockImplementation(async (userId: ObjectID): Promise<boolean> => {
      return userId.toString() === MASTER_ADMIN.toString();
    });
});

describe("the Admin Dashboard's own server, over HTTP", () => {
  test("hands StartServer the server's master admin gate for its page", () => {
    expect(mockStartServer.initOptions).toHaveLength(1);
    expect(mockStartServer.initOptions[0]).toMatchObject({
      appName: "admin",
      isFrontendApp: true,
    });
    expect(
      typeof mockStartServer.initOptions[0]?.["getVariablesToRenderIndexPage"],
    ).toBe("function");
  });

  test("refuses the page to a member who is not a master admin", async () => {
    const answer: PageAnswer = await askForThePage(sessionOf(MEMBER, false));

    expect(answer.status).toBeGreaterThanOrEqual(400);
    expect(answer.body).toContain(NOT_A_MASTER_ADMIN_MESSAGE);
    expect(answer.body).not.toContain("Admin Dashboard</html>");
  });

  test("refuses it to one whose master admin access was taken away, with the session they hold", async () => {
    const answer: PageAnswer = await askForThePage(
      sessionOf(FORMER_MASTER_ADMIN, true),
    );

    expect(answer.status).toBeGreaterThanOrEqual(400);
    expect(answer.body).toContain(NOT_A_MASTER_ADMIN_MESSAGE);
  });

  test("serves it to a master admin", async () => {
    const answer: PageAnswer = await askForThePage(
      sessionOf(MASTER_ADMIN, true),
    );

    expect(answer).toEqual({
      status: 200,
      body: "<html>Admin Dashboard</html>",
    });
  });

  test("serves the shell to a visitor with no session, which sends them to sign in", async () => {
    expect(await askForThePage(null)).toEqual({
      status: 200,
      body: "<html>Admin Dashboard</html>",
    });
  });
});
