import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import fs from "fs";
import http from "http";
import { AddressInfo } from "net";
import path from "path";
import {
  RouteAttributes,
  pageRoutesIn,
  routesAt,
} from "../../Helpers/PageRoutes";

/*
 * A self-hosted server waiting for its first account (#5229's follow-ups).
 * A new install's sign-in page asked for an email and a password nobody had,
 * and the first visitor had to find "Register" for themselves. While a
 * self-hosted server has no user and no project (the state in which the
 * next signup becomes its admin, with the server's setup link, #12837),
 * whether or not its sign-up is turned off:
 *
 *   - its sign-in page (/accounts, /accounts/login) sends the browser on to
 *     /accounts/register, keeping the query, never stored;
 *   - POST /identity/first-account says so, for the register page.
 *
 * OneUptime Cloud is never waiting and never asks the database. Once the
 * server has had an account this process stops asking.
 *
 * The real helper, router and redirect hook, behind a real HTTP server
 * (express 4 from Common, as the server resolves it); the two reads the
 * helper makes are stubbed.
 */

const mockState: {
  awaiting: boolean;
  signupDisabled: boolean;
  fails: boolean;
  asked: number;
} = { awaiting: true, signupDisabled: false, fails: false, asked: 0 };

jest.mock("Common/Server/Services/UserService", () => {
  return {
    __esModule: true,
    default: {
      isAwaitingFirstAccount: async (): Promise<boolean> => {
        mockState.asked++;
        if (mockState.fails) {
          throw new Error("database down");
        }
        return mockState.awaiting;
      },
    },
  };
});

jest.mock("Common/Server/DatabaseConfig", () => {
  return {
    __esModule: true,
    default: {
      shouldDisableSignup: async (): Promise<boolean> => {
        return mockState.signupDisabled;
      },
    },
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      warn: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      debug: jest.fn(),
    },
  };
});

import FirstAccountAPI from "../../../FeatureSet/Identity/API/FirstAccount";
import {
  FirstAccountSources,
  REGISTER_PAGE_PATH,
  SIGN_IN_PAGE_PATHS,
  forgetFirstAccountForTests,
  isFirstAdminSignUp,
  isSignInPagePath,
  isWaitingForFirstAccount,
  mayProviderSignInCreateAccount,
  sendToRegisterBeforeFirstAccount,
} from "../../../FeatureSet/Identity/Utils/FirstAccount";

const REPO_PACKAGES: string = path.resolve(__dirname, "../../../..");

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const express: any = require(
  path.join(REPO_PACKAGES, "Common", "node_modules", "express"),
);
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

interface Reply {
  status: number;
  location: string | undefined;
  cacheControl: string | undefined;
  body: string;
}

let server: http.Server;
let origin: string;

const request: (method: string, url: string) => Promise<Reply> = (
  method: string,
  url: string,
): Promise<Reply> => {
  return new Promise(
    (resolve: (reply: Reply) => void, reject: (error: Error) => void) => {
      const sent: http.ClientRequest = http.request(
        `${origin}${url}`,
        {
          method,
          headers: { "content-type": "application/json" },
        },
        (response: http.IncomingMessage) => {
          let body: string = "";
          response.setEncoding("utf8");
          response.on("data", (chunk: string) => {
            body += chunk;
          });
          response.on("end", () => {
            resolve({
              status: response.statusCode || 0,
              location: response.headers.location,
              cacheControl: response.headers["cache-control"] as
                | string
                | undefined,
              body,
            });
          });
        },
      );
      sent.on("error", reject);
      sent.end(method === "POST" ? "{}" : undefined);
    },
  );
};

beforeAll(async () => {
  const app: any = express();
  app.use(express.json());
  // Mounted as Identity/Index.ts mounts it.
  app.use(["/api/identity", "/"], FirstAccountAPI);
  // The Accounts app's index page, through its hook as Frontend/Index.ts renders it.
  app.get(["/accounts", "/accounts/*"], async (req: any, res: any) => {
    await sendToRegisterBeforeFirstAccount(req, res);
    if (!res.headersSent) {
      res.status(200).send("<html>the Accounts app</html>");
    }
  });

  server = http.createServer(app);
  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
});

beforeEach(() => {
  mockState.awaiting = true;
  mockState.signupDisabled = false;
  mockState.fails = false;
  mockState.asked = 0;
  forgetFirstAccountForTests();
});

describe("the sign-in page of a server with no account yet", () => {
  test.each(["/accounts", "/accounts/", "/accounts/login", "/accounts/login/"])(
    "%s sends the browser to register, and the redirect is never stored",
    async (page: string) => {
      const reply: Reply = await request("GET", page);

      expect(reply.status).toBe(302);
      expect(reply.location).toBe(REGISTER_PAGE_PATH);
      expect(reply.cacheControl).toBe("no-store");
    },
  );

  test("the query the visitor came with goes along", async () => {
    const reply: Reply = await request(
      "GET",
      "/accounts/login?email=ada%40example.com&utm_source=readme",
    );

    expect(reply.location).toBe(
      "/accounts/register?email=ada%40example.com&utm_source=readme",
    );
  });

  test.each([
    "/accounts/register",
    "/accounts/sso",
    "/accounts/forgot-password",
    "/accounts/verify-email/abc",
    "/accounts/loginx",
  ])("%s is drawn as usual", async (page: string) => {
    const reply: Reply = await request("GET", page);

    expect(reply.status).toBe(200);
    expect(reply.location).toBeUndefined();
  });

  test("POST /identity/first-account says the server is waiting, at both mounts, never stored", async () => {
    for (const route of ["/api/identity/first-account", "/first-account"]) {
      const reply: Reply = await request("POST", route);

      expect(reply.status).toBe(200);
      expect(JSON.parse(reply.body)).toEqual({ isAwaitingFirstAccount: true });
      expect(reply.cacheControl).toBe("no-store");
    }
  });
});

describe("once the server has an account", () => {
  test("the sign-in page is drawn, and the server says it is not waiting", async () => {
    mockState.awaiting = false;

    expect((await request("GET", "/accounts/login")).status).toBe(200);
    expect(
      JSON.parse((await request("POST", "/api/identity/first-account")).body),
    ).toEqual({ isAwaitingFirstAccount: false });
  });

  test("this process stops asking: an account is never taken back", async () => {
    mockState.awaiting = false;
    await request("GET", "/accounts/login");
    const asked: number = mockState.asked;

    mockState.awaiting = true;
    const later: Reply = await request("GET", "/accounts/login");

    expect(later.status).toBe(200);
    expect(mockState.asked).toBe(asked);
  });

  test("while it waits, every load asks again, so the first signup ends the redirect", async () => {
    await request("GET", "/accounts/login");
    await request("GET", "/accounts/login");
    expect(mockState.asked).toBe(2);

    mockState.awaiting = false;
    expect((await request("GET", "/accounts/login")).status).toBe(200);
  });
});

describe("a server whose sign-up is turned off (DISABLE_SIGNUP)", () => {
  test("still waits for its first account, which only its setup link creates (#12837)", async () => {
    mockState.signupDisabled = true;

    const reply: Reply = await request("GET", "/accounts/login");

    expect(reply.status).toBe(302);
    expect(reply.location).toBe(REGISTER_PAGE_PATH);
    expect(JSON.parse((await request("POST", "/first-account")).body)).toEqual({
      isAwaitingFirstAccount: true,
    });
  });
});

describe("when there is nowhere to send anyone", () => {
  test("a read that fails draws the usual sign-in page", async () => {
    mockState.fails = true;

    expect((await request("GET", "/accounts/login")).status).toBe(200);
    expect(JSON.parse((await request("POST", "/first-account")).body)).toEqual({
      isAwaitingFirstAccount: false,
    });
  });
});

describe("isWaitingForFirstAccount", () => {
  const sources: (
    overrides: Partial<FirstAccountSources>,
  ) => FirstAccountSources & { asked: Array<string> } = (
    overrides: Partial<FirstAccountSources>,
  ): FirstAccountSources & { asked: Array<string> } => {
    const asked: Array<string> = [];
    return {
      asked,
      isBillingEnabled: false,
      isAwaitingFirstAccount: async (): Promise<boolean> => {
        asked.push("accounts");
        return true;
      },
      ...overrides,
    };
  };

  test("OneUptime Cloud is never waiting, and the database is never asked", async () => {
    const cloud: FirstAccountSources & { asked: Array<string> } = sources({
      isBillingEnabled: true,
    });

    await expect(isWaitingForFirstAccount(cloud)).resolves.toBe(false);
    expect(cloud.asked).toEqual([]);
  });

  test("a self-hosted server with no account is waiting, whatever its sign-up switch says", async () => {
    const selfHosted: FirstAccountSources & { asked: Array<string> } = sources(
      {},
    );

    await expect(isWaitingForFirstAccount(selfHosted)).resolves.toBe(true);
    expect(selfHosted.asked).toEqual(["accounts"]);
  });
});

describe("isFirstAdminSignUp: the setup link, past a sign-up switch that is off (#12837)", () => {
  const SETUP_TOKEN: string = "the-servers-setup-token";

  const sources: (
    awaiting: boolean,
    isBillingEnabled?: boolean,
  ) => FirstAccountSources & { asked: Array<string> } = (
    awaiting: boolean,
    isBillingEnabled: boolean = false,
  ): FirstAccountSources & { asked: Array<string> } => {
    const asked: Array<string> = [];
    return {
      asked,
      isBillingEnabled,
      isAwaitingFirstAccount: async (): Promise<boolean> => {
        asked.push("accounts");
        return awaiting;
      },
    };
  };

  let tokenBefore: string | undefined;

  beforeEach(() => {
    tokenBefore = process.env["ONEUPTIME_SETUP_TOKEN"];
    process.env["ONEUPTIME_SETUP_TOKEN"] = SETUP_TOKEN;
  });

  afterEach(() => {
    if (tokenBefore === undefined) {
      delete process.env["ONEUPTIME_SETUP_TOKEN"];
    } else {
      process.env["ONEUPTIME_SETUP_TOKEN"] = tokenBefore;
    }
  });

  test("the server's token, while it waits for its first account", async () => {
    await expect(isFirstAdminSignUp(SETUP_TOKEN, sources(true))).resolves.toBe(
      true,
    );
  });

  test("never once the server has an account: the switch decides again", async () => {
    const withAccount: FirstAccountSources & { asked: Array<string> } =
      sources(false);

    await expect(isFirstAdminSignUp(SETUP_TOKEN, withAccount)).resolves.toBe(
      false,
    );
    // Asked each time: it lets a sign-up past the switch.
    await isFirstAdminSignUp(SETUP_TOKEN, withAccount);
    expect(withAccount.asked).toEqual(["accounts", "accounts"]);
  });

  test("never without the token, or with another, and the database is not asked", async () => {
    const waiting: FirstAccountSources & { asked: Array<string> } =
      sources(true);

    await expect(isFirstAdminSignUp(undefined, waiting)).resolves.toBe(false);
    await expect(isFirstAdminSignUp("a-guess", waiting)).resolves.toBe(false);
    expect(waiting.asked).toEqual([]);
  });

  test("never on OneUptime Cloud", async () => {
    await expect(
      isFirstAdminSignUp(SETUP_TOKEN, sources(true, true)),
    ).resolves.toBe(false);
  });
});

describe("mayProviderSignInCreateAccount: Google and Microsoft, before the first account (#12837)", () => {
  test("creates no account while a self-hosted server waits for its first one", async () => {
    await expect(
      mayProviderSignInCreateAccount({
        isBillingEnabled: false,
        isAwaitingFirstAccount: async (): Promise<boolean> => {
          return true;
        },
      }),
    ).resolves.toBe(false);
  });

  test("creates them as before once the server has an account", async () => {
    await expect(
      mayProviderSignInCreateAccount({
        isBillingEnabled: false,
        isAwaitingFirstAccount: async (): Promise<boolean> => {
          return false;
        },
      }),
    ).resolves.toBe(true);
  });

  test("OneUptime Cloud is never asked", async () => {
    let asked: boolean = false;

    await expect(
      mayProviderSignInCreateAccount({
        isBillingEnabled: true,
        isAwaitingFirstAccount: async (): Promise<boolean> => {
          asked = true;
          return true;
        },
      }),
    ).resolves.toBe(true);
    expect(asked).toBe(false);
  });

  test("a read that fails creates nothing: it is not taken as no", async () => {
    await expect(
      mayProviderSignInCreateAccount({
        isBillingEnabled: false,
        isAwaitingFirstAccount: async (): Promise<boolean> => {
          throw new Error("database down");
        },
      }),
    ).rejects.toThrow("database down");
  });

  test("ProviderSignIn asks before it creates an account, after the sign-up switch", () => {
    const source: string = fs.readFileSync(
      path.join(
        REPO_PACKAGES,
        "App/FeatureSet/Identity/Utils/ProviderSignIn.ts",
      ),
      "utf8",
    );
    const switchAt: number = source.indexOf(
      "await DatabaseConfig.shouldDisableSignup()",
    );
    const askedAt: number = source.indexOf(
      "await mayProviderSignInCreateAccount()",
    );
    const createdAt: number = source.indexOf("UserService.createByEmail(");

    expect(switchAt).toBeGreaterThan(-1);
    expect(askedAt).toBeGreaterThan(switchAt);
    expect(createdAt).toBeGreaterThan(askedAt);
    expect(source).toContain(
      "getFirstAdminProviderSignInMessage(provider.name)",
    );
  });
});

describe("isSignInPagePath", () => {
  test("the Accounts app's sign-in routes, with or without a trailing slash", () => {
    expect(SIGN_IN_PAGE_PATHS).toEqual(["/accounts", "/accounts/login"]);
    for (const page of [
      "/accounts",
      "/accounts/",
      "/accounts/login",
      "/accounts/login//",
    ]) {
      expect(isSignInPagePath(page)).toBe(true);
    }
    for (const page of [
      "/",
      "/accounts/register",
      "/accounts/login/x",
      "/dashboard",
    ]) {
      expect(isSignInPagePath(page)).toBe(false);
    }
  });

  test("they are the routes the Accounts app draws its sign-in page at", () => {
    // The Accounts app mounts react-router's <Route> by its own name.
    const routes: Array<RouteAttributes> = pageRoutesIn(
      path.join(REPO_PACKAGES, "App/FeatureSet/Accounts/src/App.tsx"),
      "Route",
    );

    for (const page of SIGN_IN_PAGE_PATHS) {
      expect(routesAt(routes, `"${page}"`)).toEqual([
        { path: `"${page}"`, element: "<LoginPage />" },
      ]);
    }
    expect(routesAt(routes, `"${REGISTER_PAGE_PATH}"`)).toEqual([
      { path: `"${REGISTER_PAGE_PATH}"`, element: "<RegisterPage />" },
    ]);
  });
});

describe("the wiring", () => {
  test("Frontend/Index.ts gives the Accounts app the redirect hook, and Identity/Index.ts mounts the route", () => {
    const frontend: string = fs.readFileSync(
      path.join(REPO_PACKAGES, "App/FeatureSet/Frontend/Index.ts"),
      "utf8",
    );
    const identity: string = fs.readFileSync(
      path.join(REPO_PACKAGES, "App/FeatureSet/Identity/Index.ts"),
      "utf8",
    );
    const accountsRegistration: string = frontend.slice(
      frontend.indexOf('routePrefix: "/accounts"'),
    );

    expect(
      accountsRegistration.slice(0, accountsRegistration.indexOf("});")),
    ).toContain(
      "getVariablesToRenderIndexPage: sendToRegisterBeforeFirstAccount",
    );
    expect(identity).toContain(
      'app.use([`/${APP_NAME}`, "/"], FirstAccountAPI);',
    );
  });
});
