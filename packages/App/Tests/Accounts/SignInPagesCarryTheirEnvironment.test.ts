/**
 * The sign-in pages carry their environment in their HTML (#12396), as the
 * combined App container renders them: the sign-in pages on OneUptime's own
 * host, and the page of a form on its owner's domain, which is the same
 * template (FormDomainPage).
 *
 * Each waited, before its scripts could run, on /accounts/env.js: a script
 * that no browser or cache may keep, so every view asked the App for it. The
 * server that renders the page builds the same script - with where the
 * server sends its people for help, which the sign-in pages' env.js carries
 * (Types/HelpAndSupport/HelpAndSupport) - and writes it into the page, which
 * then goes out under env.js's own cache policy: kept by none. env.js still
 * answers, for a tab running an older page.
 *
 * The template's half is Common/Tests/App/Accounts/
 * SignInPagesCarryTheirEnvironment.test.ts. Everything here runs through the
 * container's real routes (PageServerHarness).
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

import DashboardDomainService from "Common/Server/Services/DashboardDomainService";
import FormDomainService from "Common/Server/Services/FormDomainService";
import FormService from "Common/Server/Services/FormService";
import {
  FRONTEND_ENVIRONMENT_CACHE_CONTROL,
  FRONTEND_ENVIRONMENT_VIEW_VARIABLE,
} from "Common/Server/Utils/FrontendEnvironment";
import HelpAndSupportServerSettings from "Common/Server/Utils/HelpAndSupport/HelpAndSupportServerSettings";
import {
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "Common/Tests/Server/Enterprise/FakeEnterpriseModule";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import {
  getDefaultHelpAndSupportSettings,
  HELP_AND_SUPPORT_ENVIRONMENT_KEY,
  HelpAndSupportSettings,
  HelpChoice,
  HelpItem,
  toHelpAndSupportEnvironmentValue,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import {
  FakeResponse,
  PageServers,
  answerSeo,
  loadPageServers,
  pageRequest,
  spyOnApi,
} from "../StatusPage/PageServerHarness";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "@jest/globals";

const ACCOUNTS_VIEW: string =
  "/usr/src/app/FeatureSet/Accounts/views/index.ejs";
const FORM_DOMAIN: string = "forms.acme.com";
const PRIMARY_HOST: string = "localhost";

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

  // The custom domain is a form's, and nothing else's.
  jest.spyOn(DashboardDomainService, "findOneBy").mockResolvedValue(null);
  jest
    .spyOn(FormDomainService, "isFormDomain")
    .mockImplementation(async (hostname: string | null | undefined) => {
      return hostname === FORM_DOMAIN;
    });
  jest
    .spyOn(FormService, "getFormNameOnCustomDomain")
    .mockResolvedValue("Report a Problem");
  answerSeo(spyOnApi("get"), {
    [FORM_DOMAIN]: new HTTPErrorResponse(404, {}, {}),
  });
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

const signInPage: (path: string) => Promise<FakeResponse> = async (
  path: string,
): Promise<FakeResponse> => {
  const result: { res: FakeResponse; passedOn: boolean } =
    await servers.combined.route(
      "get",
      "/accounts/*",
    )(pageRequest({ host: PRIMARY_HOST, path: path }));

  expect(result.passedOn).toBe(false);

  return result.res;
};

const formDomainPage: () => Promise<FakeResponse> =
  async (): Promise<FakeResponse> => {
    return await servers.combined.customDomain(
      pageRequest({ host: FORM_DOMAIN, path: "/" }),
    );
  };

describe("the sign-in pages, on OneUptime's own host", () => {
  it("carry the script env.js is, under env.js's cache policy", async () => {
    const res: FakeResponse = await signInPage("/accounts/forgot-password");

    expect(res.rendered?.view).toBe(ACCOUNTS_VIEW);
    expect(environmentOf(res)).toContain("window.process.env = {");
    expect(environmentJsonOf(res)["IS_ENTERPRISE_EDITION"]).toMatch(
      /^(true|false)$/,
    );
    expect(res.headers["cache-control"]).toBe(
      FRONTEND_ENVIRONMENT_CACHE_CONTROL,
    );
    expect(res.headers["pragma"]).toBe("no-cache");
    expect(res.headers["expires"]).toBe("0");
  });

  it("with where this server sends its people for help, as their env.js says it", async () => {
    const res: FakeResponse = await signInPage("/accounts/forgot-password");

    expect(environmentJsonOf(res)[HELP_AND_SUPPORT_ENVIRONMENT_KEY]).toBe(
      toHelpAndSupportEnvironmentValue(HELP_AND_SUPPORT),
    );
    expect(
      String(environmentJsonOf(res)[HELP_AND_SUPPORT_ENVIRONMENT_KEY]),
    ).toContain("help@acme.example");
  });

  it("on Community Edition, never carries HELP_AND_SUPPORT in the sign-in page environment", async () => {
    uninstallEnterpriseModule();

    const res: FakeResponse = await signInPage("/accounts/forgot-password");

    expect(environmentJsonOf(res)).not.toHaveProperty(
      HELP_AND_SUPPORT_ENVIRONMENT_KEY,
    );
  });

  it("carry the same script env.js answers with", async () => {
    const page: FakeResponse = await signInPage("/accounts/forgot-password");

    const envJs: { res: FakeResponse; passedOn: boolean } =
      await servers.combined.route(
        "get",
        "/accounts/env.js",
      )(pageRequest({ host: PRIMARY_HOST, path: "/accounts/env.js" }));

    expect(envJs.passedOn).toBe(false);
    expect(envJs.res.headers["content-type"]).toBe("text/javascript");

    expect(environmentJsonOf(page)).toEqual(
      environmentJsonIn(String(envJs.res.body)),
    );
    expect(
      environmentJsonOf(page)[HELP_AND_SUPPORT_ENVIRONMENT_KEY],
    ).toBeDefined();
  });

  it("a page whose environment could not be built loads env.js, as it always did", async () => {
    jest
      .spyOn(HelpAndSupportServerSettings, "getSettings")
      .mockRejectedValue(new Error("the database is away"));

    const res: FakeResponse = await signInPage("/accounts/forgot-password");

    expect(res.rendered?.view).toBe(ACCOUNTS_VIEW);
    expect(
      res.rendered?.variables[FRONTEND_ENVIRONMENT_VIEW_VARIABLE],
    ).toBeUndefined();
  });
});

describe("a form on its owner's domain", () => {
  it("carries the sign-in app's environment, as the domain's env.js has it", async () => {
    const res: FakeResponse = await formDomainPage();

    expect(res.rendered?.view).toBe(ACCOUNTS_VIEW);
    expect(res.rendered?.variables["isFormDomainPage"]).toBe(true);
    expect(environmentJsonOf(res)[HELP_AND_SUPPORT_ENVIRONMENT_KEY]).toBe(
      toHelpAndSupportEnvironmentValue(HELP_AND_SUPPORT),
    );
  });

  it("goes out under env.js's cache policy, never framed, its type never guessed", async () => {
    const res: FakeResponse = await formDomainPage();

    expect(res.headers["cache-control"]).toBe(
      FRONTEND_ENVIRONMENT_CACHE_CONTROL,
    );
    expect(res.headers["pragma"]).toBe("no-cache");
    expect(res.headers["expires"]).toBe("0");
    expect(res.headers["x-content-type-options"]).toBe("nosniff");
    expect(res.headers["x-frame-options"]).toBe("DENY");
  });

  it("whose environment could not be built loads env.js, with the link page's headers", async () => {
    jest
      .spyOn(HelpAndSupportServerSettings, "getSettings")
      .mockRejectedValue(new Error("the database is away"));

    const res: FakeResponse = await formDomainPage();

    expect(res.rendered?.view).toBe(ACCOUNTS_VIEW);
    expect(
      res.rendered?.variables[FRONTEND_ENVIRONMENT_VIEW_VARIABLE],
    ).toBeNull();
    expect(res.headers["cache-control"]).toBe(
      "no-cache, no-store, must-revalidate",
    );
  });
});
