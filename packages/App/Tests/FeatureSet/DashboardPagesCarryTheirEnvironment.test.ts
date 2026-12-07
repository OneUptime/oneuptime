/**
 * The Dashboard and the Admin Dashboard carry their environment in their
 * HTML (#12423), as the combined App container renders them - as the sign-in
 * pages, status pages and public dashboards do (#12396).
 *
 * Each waited, before its scripts could run, on its env.js: a script that no
 * browser or cache may keep, so every view of every page asked the App for
 * it, one round trip ahead of the bundle. The server that renders the page
 * builds the same script - the Dashboard's with where the server sends its
 * people for help (Types/HelpAndSupport/HelpAndSupport), as its env.js has
 * it - and writes it into the page, which then goes out under env.js's own
 * cache policy: kept by none. env.js still answers, for a tab running an
 * older page.
 *
 * The templates' half is Common/Tests/App/DashboardPagesCarryTheir
 * Environment.test.ts. Everything here runs through the container's real
 * routes (PageServerHarness).
 */

jest.mock("Common/Server/Utils/StartServer", () => {
  return {
    __esModule: true,
    default: {
      init: jest.fn(),
      addDefaultRoutes: jest.fn(),
    },
  };
});

import UserMiddleware from "Common/Server/Middleware/UserAuthorization";
import {
  FRONTEND_ENVIRONMENT_CACHE_CONTROL,
  FRONTEND_ENVIRONMENT_VIEW_VARIABLE,
} from "Common/Server/Utils/FrontendEnvironment";
import HelpAndSupportServerSettings from "Common/Server/Utils/HelpAndSupport/HelpAndSupportServerSettings";
import {
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "Common/Tests/Server/Enterprise/FakeEnterpriseModule";
import {
  getDefaultHelpAndSupportSettings,
  HELP_AND_SUPPORT_ENVIRONMENT_KEY,
  HelpAndSupportSettings,
  HelpChoice,
  HelpItem,
  toHelpAndSupportEnvironmentValue,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import JSONWebTokenData from "Common/Types/JsonWebTokenData";
import {
  FakeResponse,
  PageServers,
  loadPageServers,
  pageRequest,
} from "../StatusPage/PageServerHarness";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "@jest/globals";

const DASHBOARD_VIEW: string =
  "/usr/src/app/FeatureSet/Dashboard/views/index.ejs";
const ADMIN_VIEW: string =
  "/usr/src/app/FeatureSet/AdminDashboard/views/index.ejs";
const PRIMARY_HOST: string = "localhost";
const PROJECT_ID: string = "5e000000-0000-4000-8000-000000012423";

// Where this server sends its people for help: off OneUptime's default.
const HELP_AND_SUPPORT: HelpAndSupportSettings = {
  ...getDefaultHelpAndSupportSettings(),
  [HelpItem.SupportEmail]: {
    choice: HelpChoice.Email,
    value: "help@acme.example",
  },
};

let servers: PageServers;

beforeAll(async () => {
  servers = await loadPageServers();
});

beforeEach(() => {
  installFakeEnterpriseModule();
  jest
    .spyOn(HelpAndSupportServerSettings, "getSettings")
    .mockResolvedValue(HELP_AND_SUPPORT);
});

afterEach(() => {
  uninstallEnterpriseModule();
  jest.restoreAllMocks();
});

// What the page was rendered with as its environment.
const environmentOf: (res: FakeResponse) => string = (
  res: FakeResponse,
): string => {
  return String(res.rendered?.variables[FRONTEND_ENVIRONMENT_VIEW_VARIABLE]);
};

/*
 * An environment script's JSON, read back as the script sets it: its last
 * statement, window.process.env = {...}; (the first ones only make sure
 * window.process.env is there).
 */
const ASSIGNMENT: string = "window.process.env = ";

const environmentJsonIn: (script: string) => Record<string, unknown> = (
  script: string,
): Record<string, unknown> => {
  const json: string = script
    .slice(script.lastIndexOf(ASSIGNMENT) + ASSIGNMENT.length)
    .trim()
    .replace(/;$/, "");

  return JSON.parse(json) as Record<string, unknown>;
};

const environmentJsonOf: (res: FakeResponse) => Record<string, unknown> = (
  res: FakeResponse,
): Record<string, unknown> => {
  return environmentJsonIn(environmentOf(res));
};

// A page of a frontend, as its route on OneUptime's own host answers it.
const pageOf: (
  routePath: string,
  path: string,
) => Promise<{ res: FakeResponse; passedOn: boolean }> = async (
  routePath: string,
  path: string,
): Promise<{ res: FakeResponse; passedOn: boolean }> => {
  return await servers.combined.route(
    "get",
    routePath,
  )(pageRequest({ host: PRIMARY_HOST, path: path }));
};

const renderedPage: (
  routePath: string,
  path: string,
) => Promise<FakeResponse> = async (
  routePath: string,
  path: string,
): Promise<FakeResponse> => {
  const result: { res: FakeResponse; passedOn: boolean } = await pageOf(
    routePath,
    path,
  );

  expect(result.passedOn).toBe(false);

  return result.res;
};

// What a frontend's env.js answers with.
const envJsOf: (path: string) => Promise<FakeResponse> = async (
  path: string,
): Promise<FakeResponse> => {
  const result: { res: FakeResponse; passedOn: boolean } = await pageOf(
    path,
    path,
  );

  expect(result.passedOn).toBe(false);
  expect(result.res.headers["content-type"]).toBe("text/javascript");

  return result.res;
};

const expectEnvironmentCachePolicy: (res: FakeResponse) => void = (
  res: FakeResponse,
): void => {
  expect(res.headers["cache-control"]).toBe(FRONTEND_ENVIRONMENT_CACHE_CONTROL);
  expect(res.headers["pragma"]).toBe("no-cache");
  expect(res.headers["expires"]).toBe("0");
};

// A signed-in session, of a master admin or not.
const signedIn: (isMasterAdmin: boolean) => void = (
  isMasterAdmin: boolean,
): void => {
  jest.spyOn(UserMiddleware, "readRequestSession").mockResolvedValue({
    kind: "user",
    session: { isMasterAdmin: isMasterAdmin } as unknown as JSONWebTokenData,
  });
};

describe("the Dashboard", () => {
  it.each([
    ["its root", "/dashboard", "/dashboard"],
    ["a project's page", "/dashboard/*", `/dashboard/${PROJECT_ID}/home`],
  ])(
    "%s carries the script env.js is, under env.js's cache policy",
    async (_name: string, routePath: string, path: string) => {
      const res: FakeResponse = await renderedPage(routePath, path);

      expect(res.rendered?.view).toBe(DASHBOARD_VIEW);
      expect(environmentOf(res)).toContain("window.process.env = {");
      expect(environmentJsonOf(res)["IS_ENTERPRISE_EDITION"]).toMatch(
        /^(true|false)$/,
      );
      expectEnvironmentCachePolicy(res);
    },
  );

  it("with where this server sends its people for help, as its env.js says it", async () => {
    const res: FakeResponse = await renderedPage(
      "/dashboard/*",
      `/dashboard/${PROJECT_ID}/home`,
    );

    expect(environmentJsonOf(res)[HELP_AND_SUPPORT_ENVIRONMENT_KEY]).toBe(
      toHelpAndSupportEnvironmentValue(HELP_AND_SUPPORT),
    );
  });

  it("on Community Edition, never carries HELP_AND_SUPPORT in the Dashboard environment", async () => {
    uninstallEnterpriseModule();

    const res: FakeResponse = await renderedPage(
      "/dashboard/*",
      `/dashboard/${PROJECT_ID}/home`,
    );

    expect(environmentJsonOf(res)).not.toHaveProperty(
      HELP_AND_SUPPORT_ENVIRONMENT_KEY,
    );
  });

  it("carries the same script env.js answers with", async () => {
    const page: FakeResponse = await renderedPage(
      "/dashboard/*",
      `/dashboard/${PROJECT_ID}/home`,
    );
    const envJs: FakeResponse = await envJsOf("/dashboard/env.js");

    expect(environmentJsonOf(page)).toEqual(
      environmentJsonIn(String(envJs.body)),
    );
    expect(
      environmentJsonOf(page)[HELP_AND_SUPPORT_ENVIRONMENT_KEY],
    ).toBeDefined();
  });

  it("a page whose environment could not be built loads env.js, as it always did", async () => {
    jest
      .spyOn(HelpAndSupportServerSettings, "getSettings")
      .mockRejectedValue(new Error("the database is away"));

    const res: FakeResponse = await renderedPage(
      "/dashboard/*",
      `/dashboard/${PROJECT_ID}/home`,
    );

    expect(res.rendered?.view).toBe(DASHBOARD_VIEW);
    expect(
      res.rendered?.variables[FRONTEND_ENVIRONMENT_VIEW_VARIABLE],
    ).toBeUndefined();
  });

  it("on any host but OneUptime's own, is not served", async () => {
    const result: { res: FakeResponse; passedOn: boolean } =
      await servers.combined.route(
        "get",
        "/dashboard/*",
      )(
        pageRequest({
          host: "status.acme.example",
          path: `/dashboard/${PROJECT_ID}/home`,
        }),
      );

    expect(result.passedOn).toBe(true);
    expect(result.res.rendered).toBeNull();
  });
});

describe("the Admin Dashboard", () => {
  it("carries the script env.js is, for a master admin, under env.js's cache policy", async () => {
    signedIn(true);

    const res: FakeResponse = await renderedPage("/admin/*", "/admin/users");

    expect(res.rendered?.view).toBe(ADMIN_VIEW);
    expect(environmentJsonOf(res)["IS_ENTERPRISE_EDITION"]).toMatch(
      /^(true|false)$/,
    );
    expectEnvironmentCachePolicy(res);
  });

  it("and for a visitor with no session, whose app then sends them to sign in", async () => {
    jest
      .spyOn(UserMiddleware, "readRequestSession")
      .mockResolvedValue({ kind: "none" });

    const res: FakeResponse = await renderedPage("/admin", "/admin");

    expect(res.rendered?.view).toBe(ADMIN_VIEW);
    expect(environmentOf(res)).toContain("window.process.env = {");
  });

  it("carries the same script env.js answers with: never where the server sends its people for help", async () => {
    signedIn(true);

    const page: FakeResponse = await renderedPage("/admin/*", "/admin/users");
    const envJs: FakeResponse = await envJsOf("/admin/env.js");

    expect(environmentJsonOf(page)).toEqual(
      environmentJsonIn(String(envJs.body)),
    );
    expect(
      environmentJsonOf(page)[HELP_AND_SUPPORT_ENVIRONMENT_KEY],
    ).toBeUndefined();
  });

  it("is refused to a signed-in person who is not a master admin, as it was", async () => {
    signedIn(false);

    const res: FakeResponse = await renderedPage("/admin/*", "/admin/users");

    // NotAuthorizedException: 422 (MasterAdminPageAccess).
    expect(res.rendered).toBeNull();
    expect(res.statusCode).toBe(422);
  });
});
