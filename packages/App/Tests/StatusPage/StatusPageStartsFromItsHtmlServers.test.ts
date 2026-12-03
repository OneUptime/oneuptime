/**
 * What the servers that render a status page hand its template so that the
 * page starts from its HTML (#12396): the app's environment, which the page
 * waited on as env.js before its scripts could run, and - on the page's own
 * domain - which page the address is, which the app asked the API for
 * before it could ask for anything else, and whether anyone may read it,
 * when the app asks for its overview alongside its settings (Common/Types/
 * StatusPage/StatusPageBootstrap). The template's half is Common/Tests/App/StatusPage/
 * StatusPageStartsFromItsHtml.test.ts; the app's, StatusPageStartsWithout
 * AskingWhichPage.test.tsx there.
 *
 * Everything runs through the servers' real renderers (PageServerHarness).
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
import {
  FRONTEND_ENVIRONMENT_CACHE_CONTROL,
  FRONTEND_ENVIRONMENT_VIEW_VARIABLE,
} from "Common/Server/Utils/FrontendEnvironment";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import {
  getBootstrappedStatusPage,
  getBootstrappedStatusPageId,
  STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE,
} from "Common/Types/StatusPage/StatusPageBootstrap";
import {
  FakeResponse,
  PageServers,
  SpiedApi,
  answerSeo,
  loadPageServers,
  pageRequest,
  spyOnApi,
} from "./PageServerHarness";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "@jest/globals";

const PAGE_ID: string = "5c000000-0000-4000-8000-000000012396";
const OTHER_PAGE_ID: string = "5c000000-0000-4000-8000-000000022396";
const MISSING_PAGE_ID: string = "5c000000-0000-4000-8000-000000032396";
const DASHBOARD_ID: string = "5d000000-0000-4000-8000-000000012396";
const DOMAIN: string = "status.acme.example";
const OTHER_DOMAIN: string = "status.other.example";
// A page anyone may read, on its own domain.
const OPEN_PAGE_ID: string = "5c000000-0000-4000-8000-000000042396";
const OPEN_DOMAIN: string = "status.open.example";

const seoAnswer: (id: string) => HTTPResponse<JSONObject> = (
  id: string,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(
    200,
    {
      _id: id,
      title: "Acme Status",
      description: "How Acme is doing.",
      enableSearchEngineIndexing: true,
    },
    {},
  );
};

let apiGet: SpiedApi;
let servers: PageServers;

beforeAll(async () => {
  servers = await loadPageServers();
});

beforeEach(() => {
  apiGet = spyOnApi("get");
  answerSeo(
    apiGet,
    {
      [PAGE_ID]: seoAnswer(PAGE_ID),
      [DOMAIN]: seoAnswer(PAGE_ID),
      [OTHER_DOMAIN]: seoAnswer(OTHER_PAGE_ID),
      [OPEN_PAGE_ID]: seoAnswer(OPEN_PAGE_ID),
      [OPEN_DOMAIN]: seoAnswer(OPEN_PAGE_ID),
      [DASHBOARD_ID]: seoAnswer(DASHBOARD_ID),
      [MISSING_PAGE_ID]: new HTTPErrorResponse(
        404,
        { message: "Status Page not found" },
        {},
      ),
      "status.missing.example": new HTTPErrorResponse(
        404,
        { message: "Status Page not found" },
        {},
      ),
    },
    { openToEveryone: [OPEN_PAGE_ID, OPEN_DOMAIN] },
  );

  // A custom domain here is a status page's, not a public dashboard's.
  jest.spyOn(DashboardDomainService, "findOneBy").mockResolvedValue(null);
});

afterEach(() => {
  jest.restoreAllMocks();
});

const bootstrapOf: (res: FakeResponse) => unknown = (
  res: FakeResponse,
): unknown => {
  const json: unknown =
    res.rendered?.variables[STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE];

  return typeof json === "string" ? JSON.parse(json) : json;
};

const environmentOf: (res: FakeResponse) => unknown = (
  res: FakeResponse,
): unknown => {
  return res.rendered?.variables[FRONTEND_ENVIRONMENT_VIEW_VARIABLE];
};

describe("the combined App container's status page, on its own domain", () => {
  it("names the page the address is, and the address it was found by", async () => {
    const res: FakeResponse = await servers.combined.customDomain(
      pageRequest({ host: DOMAIN, path: "/" }),
    );

    expect(res.statusCode).toBe(200);
    expect(bootstrapOf(res)).toEqual({
      statusPageId: PAGE_ID,
      host: DOMAIN,
      isOpenToEveryone: false,
    });
  });

  it("says when anyone may read the page: the app asks for its overview with its settings", async () => {
    const res: FakeResponse = await servers.combined.customDomain(
      pageRequest({ host: OPEN_DOMAIN, path: "/" }),
    );

    expect(res.statusCode).toBe(200);
    expect(bootstrapOf(res)).toEqual({
      statusPageId: OPEN_PAGE_ID,
      host: OPEN_DOMAIN,
      isOpenToEveryone: true,
    });
    expect(
      getBootstrappedStatusPage({
        bootstrap: bootstrapOf(res),
        hostname: OPEN_DOMAIN,
      }),
    ).toEqual({ statusPageId: OPEN_PAGE_ID, isOpenToEveryone: true });
  });

  it("says no page is open to everyone that the lookup did not say is", async () => {
    // A page behind a sign-in, an allow list or a master password: as any other.
    const res: FakeResponse = await servers.combined.customDomain(
      pageRequest({ host: DOMAIN, path: "/" }),
    );

    expect(
      getBootstrappedStatusPage({
        bootstrap: bootstrapOf(res),
        hostname: DOMAIN,
      }),
    ).toEqual({ statusPageId: PAGE_ID, isOpenToEveryone: false });
  });

  it("on every page of the domain, the address with its port or not", async () => {
    const res: FakeResponse = await servers.combined.customDomain(
      pageRequest({
        host: `${DOMAIN}:443`,
        hostname: DOMAIN,
        path: "/incidents",
      }),
    );

    expect(bootstrapOf(res)).toEqual({
      statusPageId: PAGE_ID,
      host: DOMAIN,
      isOpenToEveryone: false,
    });
  });

  it("names the address it looked the page up by, which the app takes only there", async () => {
    /*
     * Express names the request by X-Forwarded-Host where it trusts a proxy,
     * and a caller can write that header: the page is the one that address
     * has, and it comes with that address - so a copy a cache kept for the
     * Host the browser connected to is not taken there.
     */
    const res: FakeResponse = await servers.combined.customDomain(
      pageRequest({ host: DOMAIN, hostname: OTHER_DOMAIN, path: "/" }),
    );

    expect(bootstrapOf(res)).toEqual({
      statusPageId: OTHER_PAGE_ID,
      host: OTHER_DOMAIN,
      isOpenToEveryone: false,
    });
    expect(
      getBootstrappedStatusPageId({
        bootstrap: bootstrapOf(res),
        hostname: DOMAIN,
      }),
    ).toBeNull();
    expect(
      getBootstrappedStatusPageId({
        bootstrap: bootstrapOf(res),
        hostname: OTHER_DOMAIN,
      }),
    ).toBe(OTHER_PAGE_ID);
  });

  it("names no page at an address no page has: the app asks, and says so", async () => {
    const res: FakeResponse = await servers.combined.customDomain(
      pageRequest({ host: "status.missing.example", path: "/" }),
    );

    expect(res.statusCode).toBe(404);
    expect(bootstrapOf(res)).toBeUndefined();
  });

  it("names no page when the page could not be looked up", async () => {
    answerSeo(apiGet, { [DOMAIN]: new HTTPErrorResponse(500, {}, {}) });

    const res: FakeResponse = await servers.combined.customDomain(
      pageRequest({ host: DOMAIN, path: "/" }),
    );

    expect(bootstrapOf(res)).toBeUndefined();
  });
});

describe("the combined App container's status page, on its preview link", () => {
  it("names no page: the link names its own", async () => {
    const res: FakeResponse = await servers.combined.statusPage(
      pageRequest({
        host: "oneuptime.example",
        path: `/status-page/${PAGE_ID}/incidents`,
      }),
    );

    expect(res.statusCode).toBe(200);
    expect(bootstrapOf(res)).toBeNull();
  });

  it("names no page for a page anyone may read either: a preview reads its overview as it did", async () => {
    const res: FakeResponse = await servers.combined.statusPage(
      pageRequest({
        host: "oneuptime.example",
        path: `/status-page/${OPEN_PAGE_ID}`,
      }),
    );

    expect(res.statusCode).toBe(200);
    expect(bootstrapOf(res)).toBeNull();
  });
});

describe("the app's environment, written into the page", () => {
  const RENDERS: Array<[string, () => Promise<FakeResponse>]> = [
    [
      "a status page on its domain",
      () => {
        return servers.combined.customDomain(
          pageRequest({ host: DOMAIN, path: "/" }),
        );
      },
    ],
    [
      "a status page on its preview link",
      () => {
        return servers.combined.statusPage(
          pageRequest({
            host: "oneuptime.example",
            path: `/status-page/${PAGE_ID}`,
          }),
        );
      },
    ],
    [
      "a status page that does not exist",
      () => {
        return servers.combined.statusPage(
          pageRequest({
            host: "oneuptime.example",
            path: `/status-page/${MISSING_PAGE_ID}`,
          }),
        );
      },
    ],
    [
      "a public dashboard",
      () => {
        return servers.combined.publicDashboard(
          pageRequest({
            host: "oneuptime.example",
            path: `/public-dashboard/${DASHBOARD_ID}`,
          }),
        );
      },
    ],
  ];

  it.each(RENDERS)(
    "%s carries the script env.js is, under env.js's cache policy",
    async (_name: string, renderPage: () => Promise<FakeResponse>) => {
      const res: FakeResponse = await renderPage();

      expect(String(environmentOf(res))).toContain("window.process.env = {");
      expect(String(environmentOf(res))).toContain('"IS_ENTERPRISE_EDITION"');
      /*
       * Kept by no browser or cache, as env.js never is: the page carries
       * what env.js carried.
       */
      expect(res.headers["cache-control"]).toBe(
        FRONTEND_ENVIRONMENT_CACHE_CONTROL,
      );
      expect(res.headers["pragma"]).toBe("no-cache");
      expect(res.headers["expires"]).toBe("0");
    },
  );
});

describe("the standalone status page container", () => {
  it("writes neither: its page loads env.js, and the app asks which page it is", async () => {
    const res: FakeResponse = await servers.standalone.statusPage(
      pageRequest({ host: DOMAIN, path: "/" }),
    );

    expect(environmentOf(res)).toBeUndefined();
    expect(bootstrapOf(res)).toBeUndefined();
  });

  it("writes no page for a page anyone may read: its app reads the overview as it did", async () => {
    const res: FakeResponse = await servers.standalone.statusPage(
      pageRequest({ host: OPEN_DOMAIN, path: "/" }),
    );

    expect(bootstrapOf(res)).toBeUndefined();
  });
});
