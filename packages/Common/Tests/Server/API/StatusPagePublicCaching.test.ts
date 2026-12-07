import File from "../../../Models/DatabaseModels/File";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageLiveRefreshUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/LiveRefresh";
import StatusPageAPI, {
  PUBLIC_STATUS_PAGE_CACHE_CONTROL,
} from "../../../Server/API/StatusPageAPI";
import ProjectService from "../../../Server/Services/ProjectService";
import StatusPageDomainService from "../../../Server/Services/StatusPageDomainService";
import StatusPageFooterLinkService from "../../../Server/Services/StatusPageFooterLinkService";
import StatusPageHeaderLinkService from "../../../Server/Services/StatusPageHeaderLinkService";
import StatusPageService, {
  Service as StatusPageServiceType,
} from "../../../Server/Services/StatusPageService";
import StatusPageSsoService from "../../../Server/Services/StatusPageSsoService";
import CookieUtil from "../../../Server/Utils/Cookie";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import { STATUS_PAGE_IMAGE_MAX_AGE_SECONDS } from "../../../Server/Utils/StatusPage/StatusPageAccessRules";
import StatusPageImageCache from "../../../Server/Utils/StatusPage/StatusPageImageCache";
import StatusPageOverviewCache, {
  STATUS_PAGE_OVERVIEW_CACHE_NAMESPACE,
  StatusPageOverviewBase,
} from "../../../Server/Utils/StatusPage/StatusPageOverviewCache";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { MASTER_PASSWORD_COOKIE_IDENTIFIER } from "../../../Types/StatusPage/MasterPassword";
import FakeGlobalCacheStrings from "../TestingUtils/Redis/FakeGlobalCacheStrings";
import { mockRouter } from "./Helpers";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT A STATUS PAGE KEEPS FOR ITS VISITORS, AND WHO IT IS NEVER KEPT FOR.
 *
 * A public status page's view reads nothing from Postgres once it is kept:
 * the page's rules of who may read it, its SEO row and settings, its
 * overview, the lists its tabs read and its images (StatusPageReadCache,
 * StatusPageOverviewCache, StatusPageImageCache). These run every route as
 * a browser reaches it - the real caches, the real read check and the real
 * Response - over a stand-in for the page's rows, and pin down:
 *
 *   - hits, misses, and what starts a new generation of a page's copies,
 *     here and in another pod;
 *   - every page kept apart from every other;
 *   - privacy, the hard rule: a page that limits who sees it - signing in,
 *     a master password, single sign-on, an IP allow list - is never served
 *     from a copy to a visitor it does not let in, never sent a public
 *     Cache-Control, also when it is made private while its copies are kept,
 *     on its custom domain or on OneUptime's;
 *   - images: Cache-Control, ETag and 304;
 *   - how stale a page can be: what a visitor sees right after an incident
 *     is posted, and that the lifetime is short enough for an outage.
 *
 * Redis is a stand-in every "pod" shares (FakeGlobalCacheStrings). Another
 * pod is this process with its own memory cleared.
 */

jest.mock("../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: class PasswordHashStub {},
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Logger");

const API_PATH: string = "/status-page";

const ROUTES: Dictionary<string> = {
  seo: `${API_PATH}/seo/:statusPageIdOrDomain`,
  domain: `${API_PATH}/domain`,
  masterPage: `${API_PATH}/master-page/:statusPageId`,
  overview: `${API_PATH}/overview/:statusPageIdOrDomain`,
  summary: `${API_PATH}/summary/:statusPageIdOrDomain`,
  favicon: `${API_PATH}/favicon/:statusPageIdOrDomain`,
  logo: `${API_PATH}/logo/:statusPageIdOrDomain`,
  darkThemeLogo: `${API_PATH}/dark-theme-logo/:statusPageIdOrDomain`,
  coverImage: `${API_PATH}/cover-image/:statusPageIdOrDomain`,
  incidents: `${API_PATH}/incidents/:statusPageIdOrDomain`,
  incident: `${API_PATH}/incidents/:statusPageIdOrDomain/:incidentId`,
  episodes: `${API_PATH}/episodes/:statusPageIdOrDomain`,
  scheduledMaintenance: `${API_PATH}/scheduled-maintenance-events/:statusPageIdOrDomain`,
  announcements: `${API_PATH}/announcements/:statusPageIdOrDomain`,
};

// The lists a page's tabs read, and what builds each.
const LISTS: Array<{ route: string; builder: string }> = [
  { route: ROUTES["incidents"]!, builder: "incidents" },
  { route: ROUTES["episodes"]!, builder: "episodes" },
  {
    route: ROUTES["scheduledMaintenance"]!,
    builder: "scheduledMaintenance",
  },
  { route: ROUTES["announcements"]!, builder: "announcements" },
];

const PRIMARY_HOST: string = "oneuptime.example.com";
const VISITOR_IP: string = "203.0.113.9";

// A status page as its rows hold it.
interface PageState {
  id: ObjectID;
  projectId: ObjectID;
  domain: string;
  pageTitle: string;
  isPublicStatusPage: boolean;
  enableMasterPassword: boolean;
  masterPassword: string | undefined;
  ipWhitelist: string | undefined;
  requireSsoForLogin: boolean;
  isArchived: boolean;
  customJavaScript: string;
  favicon: Buffer | undefined;
  logo: Buffer | undefined;
  darkThemeLogo: Buffer | undefined;
  coverImage: Buffer | undefined;
  // The file each image is, by the relation the page reads it through.
  fileIds: Dictionary<string>;
  // What the page's lists show, by list.
  incidents: Array<string>;
}

// The page's images: the relation each is read through, and its id column.
const IMAGES: Array<{
  relation: string;
  idColumn: string;
  bytesOf: (page: PageState) => Buffer | undefined;
}> = [
  {
    relation: "faviconFile",
    idColumn: "faviconFileId",
    bytesOf: (page: PageState) => {
      return page.favicon;
    },
  },
  {
    relation: "logoFile",
    idColumn: "logoFileId",
    bytesOf: (page: PageState) => {
      return page.logo;
    },
  },
  {
    relation: "darkThemeLogoFile",
    idColumn: "darkThemeLogoFileId",
    bytesOf: (page: PageState) => {
      return page.darkThemeLogo;
    },
  },
  {
    relation: "coverImageFile",
    idColumn: "coverImageFileId",
    bytesOf: (page: PageState) => {
      return page.coverImage;
    },
  },
];

let pages: Map<string, PageState>;

// Each read of a page's row, by what it was for.
let rowReads: Array<string>;

// Each image whose bytes a read of a page's row asked Postgres for.
let imageBytesRead: Array<string>;

// Each build of a page's overview, list or uptime history.
let builds: Array<string>;

let redis: FakeGlobalCacheStrings;

function addPage(overrides?: Partial<PageState>): PageState {
  const id: ObjectID = ObjectID.generate();

  const page: PageState = {
    id: id,
    projectId: ObjectID.generate(),
    domain: `status-${id.toString().slice(0, 8)}.example.test`,
    pageTitle: "Acme status",
    isPublicStatusPage: true,
    enableMasterPassword: false,
    masterPassword: undefined,
    ipWhitelist: undefined,
    requireSsoForLogin: false,
    isArchived: false,
    customJavaScript: "window.tenantCode = true;",
    favicon: Buffer.from(`favicon of ${id.toString()}`),
    logo: Buffer.from(`logo of ${id.toString()}`),
    darkThemeLogo: undefined,
    coverImage: undefined,
    fileIds: {},
    incidents: ["Website is slow"],
    ...(overrides || {}),
  };

  for (const image of IMAGES) {
    page.fileIds[image.relation] = ObjectID.generate().toString();
  }

  pages.set(id.toString(), page);

  return page;
}

function pageOf(id: unknown): PageState | undefined {
  return pages.get(String(id));
}

/*
 * One of a page's images, as a read of its row gets it: with its bytes only
 * when the read selects them, as Postgres sends them (each such read is
 * counted in imageBytesRead).
 */
function fileOf(
  page: PageState,
  relation: string,
  bytes: Buffer | undefined,
  select: unknown,
): File | undefined {
  if (!bytes) {
    return undefined;
  }

  const selected: Dictionary<unknown> =
    select && typeof select === "object" ? (select as Dictionary<unknown>) : {};

  const file: File = new File();
  file._id = page.fileIds[relation]!;
  file.projectId = page.projectId;

  if (selected["file"] === true) {
    imageBytesRead.push(relation);
    file.file = bytes;
  }

  if (selected["fileType"] === true) {
    file.fileType = "image/png" as never;
  }

  if (selected["name"] === true) {
    file.name = "image.png";
  }

  return file;
}

// A page's row with the columns a read selects.
function rowOf(page: PageState, select: Dictionary<unknown>): StatusPage {
  const row: StatusPage = new StatusPage();
  row._id = page.id.toString();

  const images: Dictionary<unknown> = {};

  for (const image of IMAGES) {
    const bytes: Buffer | undefined = image.bytesOf(page);

    if (image.relation in select) {
      images[image.relation] = fileOf(
        page,
        image.relation,
        bytes,
        select[image.relation],
      );
    }

    images[image.idColumn] = bytes
      ? new ObjectID(page.fileIds[image.relation]!)
      : undefined;
  }

  const columns: Dictionary<unknown> = {
    projectId: page.projectId,
    pageTitle: page.pageTitle,
    name: page.pageTitle,
    isPublicStatusPage: page.isPublicStatusPage,
    enableMasterPassword: page.enableMasterPassword,
    masterPassword: page.masterPassword,
    ipWhitelist: page.ipWhitelist,
    requireSsoForLogin: page.requireSsoForLogin,
    isArchived: page.isArchived,
    customJavaScript: page.customJavaScript,
    customCSS: "body { color: red; }",
    headerHTML: "<b>tenant header</b>",
    footerHTML: "<b>tenant footer</b>",
    ...images,
    showIncidentsOnStatusPage: true,
  };

  for (const column of Object.keys(select)) {
    if (column in columns && columns[column] !== undefined) {
      (row as unknown as Dictionary<unknown>)[column] = columns[column];
    }
  }

  return row;
}

// What a read of a page's row was for, by what it selects.
function purposeOf(select: Dictionary<unknown>): string {
  if ("enableSearchEngineIndexing" in select) {
    return "seo";
  }

  if ("ipWhitelist" in select) {
    return "access-rules";
  }

  if ("logoAltText" in select) {
    return "master-page";
  }

  for (const image of [
    "faviconFile",
    "logoFile",
    "darkThemeLogoFile",
    "coverImageFile",
  ]) {
    if (image in select) {
      return `image:${image}`;
    }
  }

  if (Object.keys(select).join(",") === "projectId") {
    return "project";
  }

  return `other:${Object.keys(select).join(",")}`;
}

function installPageRows(): void {
  jest
    .spyOn(StatusPageService, "findOneById")
    .mockImplementation((async (args: {
      id: ObjectID;
      select: Dictionary<unknown>;
    }) => {
      const page: PageState | undefined = pageOf(args.id);
      rowReads.push(purposeOf(args.select));
      return page ? rowOf(page, args.select) : null;
    }) as never);

  jest.spyOn(StatusPageService, "findOneBy").mockImplementation((async (args: {
    query: Dictionary<unknown>;
    select: Dictionary<unknown>;
  }) => {
    const page: PageState | undefined = pageOf(args.query["_id"]);
    rowReads.push(purposeOf(args.select));

    if (!page || (args.query["isArchived"] === false && page.isArchived)) {
      return null;
    }

    return rowOf(page, args.select);
  }) as never);

  // A custom domain: verified, for its own page only.
  jest
    .spyOn(StatusPageDomainService, "findOneBy")
    .mockImplementation((async (args: { query: Dictionary<unknown> }) => {
      const page: PageState | undefined = Array.from(pages.values()).find(
        (candidate: PageState): boolean => {
          return candidate.domain === args.query["fullDomain"];
        },
      );

      if (
        !page ||
        (args.query["statusPageId"] &&
          String(args.query["statusPageId"]) !== page.id.toString())
      ) {
        return null;
      }

      rowReads.push("domain");

      return { _id: ObjectID.generate().toString(), statusPageId: page.id };
    }) as never);

  jest
    .spyOn(StatusPageSsoService, "countBy")
    .mockResolvedValue(new PositiveNumber(0) as never);
  jest
    .spyOn(StatusPageFooterLinkService, "findBy")
    .mockResolvedValue([] as never);
  jest
    .spyOn(StatusPageHeaderLinkService, "findBy")
    .mockResolvedValue([] as never);
  jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);

  // What the page shows, built from its rows - counted per build.
  jest
    .spyOn(StatusPageAPI.prototype, "buildOverviewBase")
    .mockImplementation(async (statusPageId: ObjectID) => {
      const page: PageState = pageOf(statusPageId)!;
      builds.push(`overview:${page.id.toString()}`);

      const base: StatusPageOverviewBase = {
        response: {
          pageTitle: page.pageTitle,
          activeIncidents: page.incidents.map((title: string) => {
            return { title: title };
          }),
        },
        uptimeHistory: {
          monitorIds: [],
          monitorGroups: [],
          rankedMonitorStatusIds: [],
          startDate: new Date(Date.now() - 90 * 24 * 60 * 60 * 1000),
          endDate: new Date(),
        },
      };

      return base;
    });

  jest.spyOn(StatusPageAPI.prototype, "buildUptimeHistory").mockImplementation(
    async (data: {
      timezone: string;
    }): Promise<{
      json: JSONObject;
      cutIn: string;
    }> => {
      builds.push(`history:${data.timezone}`);
      return {
        json: { uptimeDailyAggregate: { timezone: data.timezone } },
        cutIn: data.timezone,
      };
    },
  );

  const list: (
    name: string,
  ) => (statusPageId: ObjectID) => Promise<JSONObject> = (name: string) => {
    return async (statusPageId: ObjectID): Promise<JSONObject> => {
      const page: PageState = pageOf(statusPageId)!;
      builds.push(`${name}:${page.id.toString()}`);
      return {
        list: name,
        page: page.id.toString(),
        incidents: [...page.incidents],
      };
    };
  };

  jest
    .spyOn(StatusPageAPI.prototype, "readShownIncidents")
    .mockImplementation(list("incidents"));
  jest
    .spyOn(StatusPageAPI.prototype, "readShownEpisodes")
    .mockImplementation(list("episodes"));
  jest
    .spyOn(StatusPageAPI.prototype, "readShownAnnouncements")
    .mockImplementation(list("announcements"));
  jest
    .spyOn(StatusPageAPI, "readShownScheduledMaintenanceEvents")
    .mockImplementation(
      async (data: { statusPageId: ObjectID }): Promise<JSONObject> => {
        return await list("scheduledMaintenance")(data.statusPageId);
      },
    );
}

// What a request answered, as a browser sees it.
interface Answer {
  status: number;
  headers: Dictionary<string>;
  body: unknown;
  error: unknown;
}

function makeRequest(data: {
  params: Dictionary<string>;
  host: string;
  body?: JSONObject | undefined;
  headers?: Dictionary<string> | undefined;
  cookies?: Dictionary<string> | undefined;
  query?: Dictionary<string> | undefined;
}): ExpressRequest {
  const headers: Dictionary<string> = {
    host: data.host,
    "x-forwarded-for": VISITOR_IP,
    ...(data.headers || {}),
  };

  return {
    params: data.params,
    body: data.body || {},
    query: data.query || {},
    cookies: data.cookies || {},
    headers: headers,
    hostname: data.host,
    socket: { remoteAddress: VISITOR_IP },
    ip: VISITOR_IP,
    ips: [],
    method: "GET",
    get: (name: string): string | undefined => {
      return headers[name.toLowerCase()];
    },
  } as unknown as ExpressRequest;
}

function makeResponse(answer: Answer): ExpressResponse {
  const response: Record<string, unknown> = {
    headersSent: false,
    locals: {},
    set: (key: string, value: string): unknown => {
      answer.headers[key.toLowerCase()] = String(value);
      return response;
    },
    setHeader: (key: string, value: string): unknown => {
      answer.headers[key.toLowerCase()] = String(value);
      return response;
    },
    getHeader: (key: string): string | undefined => {
      return answer.headers[key.toLowerCase()];
    },
    removeHeader: (key: string): void => {
      delete answer.headers[key.toLowerCase()];
    },
    status: (code: number): unknown => {
      answer.status = code;
      return response;
    },
    send: (body: unknown): unknown => {
      answer.body = body;
      return response;
    },
    end: (body?: unknown): unknown => {
      answer.body = body;
      return response;
    },
    sendFile: (): void => {
      answer.body = "the default favicon";
    },
  };

  return response as unknown as ExpressResponse;
}

/*
 * A request, as Express runs it: the page's gate first, then the route.
 * `responseHeaders` are what earlier middleware set on the response.
 */
async function call(data: {
  route: string;
  params: Dictionary<string>;
  method?: "get" | "post" | undefined;
  host?: string | undefined;
  body?: JSONObject | undefined;
  headers?: Dictionary<string> | undefined;
  cookies?: Dictionary<string> | undefined;
  query?: Dictionary<string> | undefined;
  responseHeaders?: Dictionary<string> | undefined;
}): Promise<Answer> {
  const answer: Answer = {
    status: 200,
    headers: { ...(data.responseHeaders || {}) },
    body: undefined,
    error: undefined,
  };
  const req: ExpressRequest = makeRequest({
    params: data.params,
    host: data.host || PRIMARY_HOST,
    body: data.body,
    headers: data.headers,
    cookies: data.cookies,
    query: data.query,
  });
  const res: ExpressResponse = makeResponse(answer);

  for (const param of mockRouter.params) {
    const value: string | undefined = data.params[param.name];

    if (value === undefined) {
      continue;
    }

    let isLetThrough: boolean = false;

    await new Promise<void>((resolve: () => void) => {
      void param.handler(
        req,
        res,
        ((err?: unknown) => {
          isLetThrough = !err;
          resolve();
        }) as NextFunction,
        value,
        param.name,
      );
      setTimeout(resolve, 50);
    });

    if (!isLetThrough) {
      return answer;
    }
  }

  const methods: Array<"get" | "post"> = data.method
    ? [data.method]
    : ["get", "post"];

  const route:
    | {
        handlerFunction: (
          req: ExpressRequest,
          res: ExpressResponse,
          next: NextFunction,
        ) => void | Promise<void>;
      }
    | undefined = methods
    .map((method: "get" | "post") => {
      try {
        return mockRouter.match(method, data.route);
      } catch {
        return undefined;
      }
    })
    .find(Boolean);

  await route!.handlerFunction(req, res, ((err?: unknown) => {
    answer.error = err;
  }) as NextFunction);

  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });

  return answer;
}

function page(route: string, statusPageIdOrDomain: string): Dictionary<string> {
  void route;
  return { statusPageIdOrDomain: statusPageIdOrDomain };
}

async function overview(
  target: PageState,
  options?: {
    host?: string;
    cookies?: Dictionary<string>;
    timezone?: string;
  },
): Promise<Answer> {
  return await call({
    route: ROUTES["overview"]!,
    method: "post",
    params: page("overview", target.id.toString()),
    host: options?.host,
    cookies: options?.cookies,
    body: { timezone: options?.timezone || "Europe/Berlin" },
  });
}

async function image(
  target: PageState,
  route: string,
  headers?: Dictionary<string>,
): Promise<Answer> {
  return await call({
    route: route,
    method: "get",
    params: page(route, target.domain),
    host: target.domain,
    headers: headers,
  });
}

async function openList(
  target: PageState,
  route: string,
  cookies?: Dictionary<string>,
): Promise<Answer> {
  return await call({
    route: route,
    method: "post",
    params: page(route, target.id.toString()),
    host: target.domain,
    cookies: cookies,
  });
}

async function openItem(
  target: PageState,
  incidentId: string,
  cookies?: Dictionary<string>,
): Promise<Answer> {
  return await call({
    route: ROUTES["incident"]!,
    method: "post",
    params: {
      statusPageIdOrDomain: target.id.toString(),
      incidentId: incidentId,
    },
    host: target.domain,
    cookies: cookies,
  });
}

/*
 * The page's settings, read as the status page app reads them: with GET
 * (#12390). POST is what a tab still running the app from before sends.
 */
async function masterPage(
  target: PageState,
  host: string,
  options?: {
    method?: "get" | "post";
    headers?: Dictionary<string>;
    query?: Dictionary<string>;
  },
): Promise<Answer> {
  return await call({
    route: ROUTES["masterPage"]!,
    method: options?.method || "get",
    params: { statusPageId: target.id.toString() },
    host: host,
    headers: options?.headers,
    query: options?.query,
  });
}

function count(list: Array<string>, entry: string): number {
  return list.filter((item: string): boolean => {
    return item === entry;
  }).length;
}

// The page's settings changed by a write, as DatabaseService reports it.
async function writePage(
  target: PageState,
  written: Partial<PageState> & Dictionary<unknown>,
): Promise<void> {
  Object.assign(target, written);

  await StatusPageOverviewCache.afterUpdate({
    tableName: "StatusPage",
    rows: [{ projectId: target.projectId.toString() }],
    written: written,
  });
}

/*
 * Another pod of the install: its own memory - every cache, the domains
 * and projects it resolved - and the same Redis.
 */
function becomeAnotherPod(): void {
  StatusPageAPI.clearOverviewResponseCache();
  StatusPageService.clearStatusPageDomainToIdCache();
  StatusPageService.clearProjectIdOfStatusPageCache();
}

// A write in another pod: the project's new generation, in Redis alone.
function changeInAnotherPod(target: PageState): void {
  redis.setRaw(
    `${STATUS_PAGE_OVERVIEW_CACHE_NAMESPACE}-generation-${target.projectId
      .toString()
      .toLowerCase()}`,
    `changed-${ObjectID.generate().toString()}`,
  );
}

// Moves the clock on, for everything that reads Date.now().
function advanceClock(ms: number): void {
  const now: number = Date.now() + ms;
  jest.spyOn(Date, "now").mockReturnValue(now);
}

function masterPasswordCookie(target: PageState): Dictionary<string> {
  return {
    [CookieUtil.getStatusPageMasterPasswordKey(target.id)]:
      JSONWebToken.signJsonPayload(
        {
          statusPageId: target.id.toString(),
          type: MASTER_PASSWORD_COOKIE_IDENTIFIER,
        },
        3600,
      ),
  };
}

beforeAll(() => {
  mockRouter.routes.length = 0;
  mockRouter.params.length = 0;
  new StatusPageAPI();
});

beforeEach(() => {
  pages = new Map<string, PageState>();
  rowReads = [];
  imageBytesRead = [];
  builds = [];

  StatusPageAPI.clearOverviewResponseCache();
  StatusPageService.clearStatusPageDomainToIdCache();
  StatusPageService.clearProjectIdOfStatusPageCache();

  redis = new FakeGlobalCacheStrings().install();
  installPageRows();

  process.env["HOST"] = PRIMARY_HOST;
});

afterEach(() => {
  jest.restoreAllMocks();
  StatusPageAPI.clearOverviewResponseCache();
});

describe("a public page's view, kept for every visitor", () => {
  test("the second visitor of a page reads none of its rows and builds nothing", async () => {
    const acme: PageState = addPage();

    const first: Answer = await overview(acme);
    expect(first.error).toBeUndefined();

    const readsAfterFirst: number = rowReads.length;
    const buildsAfterFirst: number = builds.length;

    const second: Answer = await overview(acme);

    expect(second.error).toBeUndefined();
    expect(rowReads.length).toBe(readsAfterFirst);
    expect(builds.length).toBe(buildsAfterFirst);
    expect(second.body).toEqual(first.body);

    // Kept by no cache in front of OneUptime, as before.
    expect(second.headers["cache-control"]).toBe(
      "no-store, no-cache, must-revalidate",
    );
  });

  test("the page's rules of who may read it are read once, not once per request of a view", async () => {
    const acme: PageState = addPage();

    for (let i: number = 0; i < 5; i++) {
      expect((await overview(acme)).error).toBeUndefined();
      for (const list of LISTS) {
        expect((await openList(acme, list.route)).error).toBeUndefined();
      }
    }

    expect(count(rowReads, "access-rules")).toBe(1);
  });

  test("SEO, settings, lists and images are each read once for every visitor", async () => {
    const acme: PageState = addPage();

    for (let i: number = 0; i < 3; i++) {
      expect(
        (
          await call({
            route: ROUTES["seo"]!,
            method: "get",
            params: { statusPageIdOrDomain: acme.domain },
          })
        ).status,
      ).toBe(200);
      expect((await masterPage(acme, acme.domain)).status).toBe(200);
      expect((await image(acme, ROUTES["favicon"]!)).status).toBe(200);

      for (const list of LISTS) {
        expect((await openList(acme, list.route)).status).toBe(200);
      }
    }

    expect(count(rowReads, "seo")).toBe(1);
    expect(count(rowReads, "master-page")).toBe(1);
    expect(count(rowReads, "image:faviconFile")).toBe(1);

    for (const list of LISTS) {
      expect(count(builds, `${list.builder}:${acme.id.toString()}`)).toBe(1);
    }
  });

  test("the summary reads the overview the page keeps", async () => {
    const acme: PageState = addPage();

    await overview(acme);
    const builtBefore: number = builds.length;

    const summary: Answer = await call({
      route: ROUTES["summary"]!,
      method: "get",
      params: { statusPageIdOrDomain: acme.id.toString() },
    });

    expect(summary.error).toBeUndefined();
    expect(builds.length).toBe(builtBefore);
  });

  test("an item opened by its id - a subscriber's email link - is kept like its list, and apart from it", async () => {
    const acme: PageState = addPage();
    const incidentId: string = ObjectID.generate().toString();

    for (let i: number = 0; i < 3; i++) {
      const answer: Answer = await openItem(acme, incidentId);

      expect(answer.error).toBeUndefined();
      expect((answer.body as JSONObject)["incidents"]).toEqual(acme.incidents);
      // A page's item, too, is kept by no cache in front of OneUptime.
      expect(answer.headers["cache-control"]).toBe(
        "no-store, no-cache, must-revalidate",
      );
    }

    expect(count(builds, `incidents:${acme.id.toString()}`)).toBe(1);

    // Another item, and the list, are each their own.
    await openItem(acme, ObjectID.generate().toString());
    await openList(acme, ROUTES["incidents"]!);

    expect(count(builds, `incidents:${acme.id.toString()}`)).toBe(3);
  });

  test("an item the page does not show - or an id nobody has - is read every time, never kept", async () => {
    const acme: PageState = addPage({ incidents: [] });

    for (let i: number = 0; i < 3; i++) {
      expect(
        (
          (await openItem(acme, ObjectID.generate().toString()))
            .body as JSONObject
        )["incidents"],
      ).toEqual([]);
    }

    const sameId: string = ObjectID.generate().toString();
    await openItem(acme, sameId);
    await openItem(acme, sameId);

    expect(count(builds, `incidents:${acme.id.toString()}`)).toBe(5);
    expect(
      redis.keys().filter((key: string): boolean => {
        return key.includes("|item-");
      }),
    ).toEqual([]);
  });

  test("an item taken off the page leaves its copy at once", async () => {
    const acme: PageState = addPage({ incidents: ["Website is slow"] });
    const incidentId: string = ObjectID.generate().toString();

    await openItem(acme, incidentId);

    acme.incidents = [];
    await StatusPageOverviewCache.afterUpdate({
      tableName: "Incident",
      rows: [{ projectId: acme.projectId.toString() }],
      written: { isVisibleOnStatusPage: false },
    });

    expect(
      ((await openItem(acme, incidentId)).body as JSONObject)["incidents"],
    ).toEqual([]);
  });
});

describe("every page kept apart", () => {
  test("each page is served its own overview, lists, settings and images - in one project or two", async () => {
    const acme: PageState = addPage({ pageTitle: "Acme", incidents: ["A"] });
    const sameProject: PageState = addPage({
      pageTitle: "Acme EU",
      projectId: acme.projectId,
      incidents: ["B"],
    });
    const otherProject: PageState = addPage({
      pageTitle: "Globex",
      incidents: ["C"],
    });

    for (const target of [acme, sameProject, otherProject, acme]) {
      const shown: Answer = await overview(target);
      expect((shown.body as JSONObject)["pageTitle"]).toBe(target.pageTitle);

      const incidents: Answer = await openList(target, ROUTES["incidents"]!);
      expect((incidents.body as JSONObject)["page"]).toBe(target.id.toString());
      expect((incidents.body as JSONObject)["incidents"]).toEqual(
        target.incidents,
      );

      const favicon: Answer = await image(target, ROUTES["favicon"]!);
      expect(favicon.body).toEqual(target.favicon);

      const settings: Answer = await masterPage(target, target.domain);
      expect(
        ((settings.body as JSONObject)["statusPage"] as JSONObject)["_id"],
      ).toBe(target.id.toString());
    }
  });

  test("a change to one project's page leaves another project's pages kept", async () => {
    const acme: PageState = addPage();
    const globex: PageState = addPage();

    await overview(acme);
    await overview(globex);

    await writePage(acme, { pageTitle: "Acme, renamed" });

    builds = [];
    await overview(acme);
    await overview(globex);

    expect(builds).toEqual([
      `overview:${acme.id.toString()}`,
      "history:Europe/Berlin",
    ]);
  });
});

describe("what takes a page's copies away", () => {
  test("a write to the page's settings shows at once: a new title, a new favicon", async () => {
    const acme: PageState = addPage();

    const before: Answer = await image(acme, ROUTES["favicon"]!);
    expect((await overview(acme)).body).toMatchObject({
      pageTitle: "Acme status",
    });

    await writePage(acme, {
      pageTitle: "Acme, renamed",
      favicon: Buffer.from("a new favicon"),
    });

    expect((await overview(acme)).body).toMatchObject({
      pageTitle: "Acme, renamed",
    });

    const after: Answer = await image(acme, ROUTES["favicon"]!);
    expect(after.body).toEqual(Buffer.from("a new favicon"));
    expect(after.headers["etag"]).not.toBe(before.headers["etag"]);
  });

  test("an incident taken off the page leaves its lists at once", async () => {
    const acme: PageState = addPage({ incidents: ["Website is slow"] });

    expect(
      ((await openList(acme, ROUTES["incidents"]!)).body as JSONObject)[
        "incidents"
      ],
    ).toEqual(["Website is slow"]);

    acme.incidents = [];
    await StatusPageOverviewCache.afterUpdate({
      tableName: "Incident",
      rows: [{ projectId: acme.projectId.toString() }],
      written: { isPrivate: true },
    });

    expect(
      ((await openList(acme, ROUTES["incidents"]!)).body as JSONObject)[
        "incidents"
      ],
    ).toEqual([]);
  });

  test("a change made in another pod leaves this pod's copies within SHARED_GENERATION_READ_TTL_MS", async () => {
    const acme: PageState = addPage({ incidents: ["Website is slow"] });

    await openList(acme, ROUTES["incidents"]!);

    acme.incidents = [];
    changeInAnotherPod(acme);

    advanceClock(StatusPageOverviewCache.SHARED_GENERATION_READ_TTL_MS + 1);

    expect(
      ((await openList(acme, ROUTES["incidents"]!)).body as JSONObject)[
        "incidents"
      ],
    ).toEqual([]);
  });
});

describe("a page built once for every pod", () => {
  test("another pod serves the overview, its uptime history and the lists one pod built", async () => {
    const acme: PageState = addPage();

    const here: Answer = await overview(acme);
    const lists: Array<Answer> = [];
    for (const list of LISTS) {
      lists.push(await openList(acme, list.route));
    }

    becomeAnotherPod();
    builds = [];

    const there: Answer = await overview(acme);

    expect(there.body).toEqual(here.body);

    for (let i: number = 0; i < LISTS.length; i++) {
      expect((await openList(acme, LISTS[i]!.route)).body).toEqual(
        lists[i]!.body,
      );
    }

    // Nothing built again: not the overview, not its history, not a list.
    expect(builds).toEqual([]);
  });

  test("an overview read from Redis is served no longer than one built here: the TTL_MS of its build", async () => {
    const acme: PageState = addPage();

    await overview(acme);

    // Another pod reads it 10 s after it was built...
    advanceClock(10_000);
    becomeAnotherPod();
    builds = [];
    await overview(acme);
    expect(builds).toEqual([]);

    // ...and keeps it only for the 5 s its build has left.
    advanceClock(5_001);
    await overview(acme);
    expect(builds).toContain(`overview:${acme.id.toString()}`);
  });

  test("while Redis cannot be reached, each pod builds its own, as before", async () => {
    const acme: PageState = addPage();
    redis.isReachable = false;

    await overview(acme);
    becomeAnotherPod();
    await overview(acme);

    expect(count(builds, `overview:${acme.id.toString()}`)).toBe(2);
  });
});

/*
 * PRIVACY: every way a page limits who sees it. Anonymous visitors are
 * refused - never served a copy kept for those it lets in - and nothing of
 * the page is sent with a public Cache-Control.
 */
const PRIVATE_PAGES: Array<{
  name: string;
  state: Partial<PageState>;
  error: string;
}> = [
  {
    name: "a page its readers sign in to",
    state: { isPublicStatusPage: false },
    error: "NotAuthenticatedException",
  },
  {
    name: "a page behind a master password",
    state: {
      isPublicStatusPage: false,
      enableMasterPassword: true,
      masterPassword: "a-password-hash",
    },
    error: "MasterPasswordRequiredException",
  },
  {
    name: "a page that requires single sign-on",
    state: { isPublicStatusPage: false, requireSsoForLogin: true },
    error: "NotAuthenticatedException",
  },
  {
    name: "a public page with an IP allow list the visitor is not on",
    state: { isPublicStatusPage: true, ipWhitelist: "198.51.100.0/24" },
    error: "ForbiddenException",
  },
];

describe("privacy: a page that limits who sees it", () => {
  test.each(PRIVATE_PAGES)(
    "$name: an anonymous visitor is refused the overview and every list, before any copy is asked for",
    async ({ state, error }: { state: Partial<PageState>; error: string }) => {
      const restricted: PageState = addPage(state);

      const shown: Answer = await overview(restricted);
      expect((shown.error as Error).constructor.name).toBe(error);
      expect(shown.body).toBeUndefined();

      for (const list of LISTS) {
        const answer: Answer = await openList(restricted, list.route);
        expect((answer.error as Error).constructor.name).toBe(error);
        expect(answer.body).toBeUndefined();
      }

      // Nor an incident opened from an email's link.
      const item: Answer = await openItem(
        restricted,
        ObjectID.generate().toString(),
      );
      expect((item.error as Error).constructor.name).toBe(error);
      expect(item.body).toBeUndefined();

      // Nothing was built for a visitor the page does not let in.
      expect(builds).toEqual([]);
    },
  );

  test.each(PRIVATE_PAGES)(
    "$name: its images are never sent with a public Cache-Control",
    async ({ state }: { state: Partial<PageState> }) => {
      const restricted: PageState = addPage(state);

      for (const route of [ROUTES["favicon"]!, ROUTES["logo"]!]) {
        for (let i: number = 0; i < 2; i++) {
          const answer: Answer = await image(restricted, route);

          expect(answer.status).toBe(200);
          expect(answer.headers["cache-control"]).toBe(
            `private, max-age=${STATUS_PAGE_IMAGE_MAX_AGE_SECONDS}`,
          );
          expect(answer.headers["cache-control"]).not.toContain("public");
        }
      }
    },
  );

  test("a visitor a page lets in is served its copy, which a page's other visitor is refused", async () => {
    const restricted: PageState = addPage({
      isPublicStatusPage: false,
      enableMasterPassword: true,
      masterPassword: "a-password-hash",
    });

    const allowed: Answer = await overview(restricted, {
      cookies: masterPasswordCookie(restricted),
    });
    expect(allowed.error).toBeUndefined();
    expect(allowed.body).toMatchObject({ pageTitle: "Acme status" });
    expect(allowed.headers["cache-control"]).toBe(
      "no-store, no-cache, must-revalidate",
    );

    // The copy is kept - and still not served to a visitor without the password.
    const refused: Answer = await overview(restricted);
    expect((refused.error as Error).constructor.name).toBe(
      "MasterPasswordRequiredException",
    );
    expect(refused.body).toBeUndefined();

    // A password for another page lets nobody in here.
    const otherPage: PageState = addPage();
    const wrongCookie: Answer = await overview(restricted, {
      cookies: {
        [CookieUtil.getStatusPageMasterPasswordKey(restricted.id)]:
          masterPasswordCookie(otherPage)[
            CookieUtil.getStatusPageMasterPasswordKey(otherPage.id)
          ]!,
      },
    });
    expect(wrongCookie.body).toBeUndefined();
  });

  test("an archived page is served from no copy: it reads as a page that does not exist", async () => {
    const acme: PageState = addPage();

    await overview(acme);
    await image(acme, ROUTES["logo"]!);

    await writePage(acme, { isArchived: true });

    const shown: Answer = await overview(acme);
    expect((shown.error as Error).constructor.name).toBe("NotFoundException");

    const logo: Answer = await image(acme, ROUTES["logo"]!);
    expect(logo.status).toBe(404);
  });
});

describe("privacy: a page made private while it is kept", () => {
  test("made private here: refused at once, and its images are private at once", async () => {
    const acme: PageState = addPage();
    const incidentId: string = ObjectID.generate().toString();

    expect((await overview(acme)).error).toBeUndefined();
    for (const list of LISTS) {
      expect((await openList(acme, list.route)).error).toBeUndefined();
    }
    expect((await openItem(acme, incidentId)).error).toBeUndefined();
    expect(
      (await image(acme, ROUTES["favicon"]!)).headers["cache-control"],
    ).toBe(`public, max-age=${STATUS_PAGE_IMAGE_MAX_AGE_SECONDS}`);

    await writePage(acme, { isPublicStatusPage: false });

    const shown: Answer = await overview(acme);
    expect((shown.error as Error).constructor.name).toBe(
      "NotAuthenticatedException",
    );
    expect(shown.body).toBeUndefined();

    for (const list of LISTS) {
      const answer: Answer = await openList(acme, list.route);
      expect(answer.body).toBeUndefined();
    }
    expect((await openItem(acme, incidentId)).body).toBeUndefined();

    expect(
      (await image(acme, ROUTES["favicon"]!)).headers["cache-control"],
    ).toBe(`private, max-age=${STATUS_PAGE_IMAGE_MAX_AGE_SECONDS}`);
  });

  test.each([
    ["an IP allow list added", { ipWhitelist: "198.51.100.0/24" }],
    [
      "a master password",
      {
        isPublicStatusPage: false,
        enableMasterPassword: true,
        masterPassword: "a-password-hash",
      },
    ],
    [
      "single sign-on required",
      { isPublicStatusPage: false, requireSsoForLogin: true },
    ],
  ])(
    "%s here: refused at once",
    async (_name: string, written: Partial<PageState>) => {
      const acme: PageState = addPage();

      expect((await overview(acme)).error).toBeUndefined();

      await writePage(acme, written);

      expect((await overview(acme)).body).toBeUndefined();
      expect(
        (await image(acme, ROUTES["favicon"]!)).headers["cache-control"],
      ).toContain("private");
    },
  );

  test("made private in another pod: refused here within SHARED_GENERATION_READ_TTL_MS, though this pod's copies have not run out", async () => {
    const acme: PageState = addPage();

    expect((await overview(acme)).error).toBeUndefined();

    acme.isPublicStatusPage = false;
    changeInAnotherPod(acme);

    advanceClock(StatusPageOverviewCache.SHARED_GENERATION_READ_TTL_MS + 1);

    // Well within the 5 s the rules are kept, and the overview's 15 s.
    const shown: Answer = await overview(acme);
    expect((shown.error as Error).constructor.name).toBe(
      "NotAuthenticatedException",
    );
    expect(shown.body).toBeUndefined();
    expect(
      (await image(acme, ROUTES["favicon"]!)).headers["cache-control"],
    ).toBe(`private, max-age=${STATUS_PAGE_IMAGE_MAX_AGE_SECONDS}`);
  });

  test("while Redis cannot be reached, the rules are read on every request: a change made in another pod is seen at once", async () => {
    const acme: PageState = addPage();
    redis.isReachable = false;

    expect((await overview(acme)).error).toBeUndefined();

    // Another pod makes the page private; nothing can tell this one.
    acme.isPublicStatusPage = false;

    const shown: Answer = await overview(acme);
    expect((shown.error as Error).constructor.name).toBe(
      "NotAuthenticatedException",
    );
    expect(shown.body).toBeUndefined();
    expect(count(rowReads, "access-rules")).toBe(2);
  });
});

describe("privacy: custom domains", () => {
  test.each([["get" as const], ["post" as const]])(
    "the settings kept with a page's custom code for its own domain are never served on OneUptime's host (%s)",
    async (method: "get" | "post") => {
      const acme: PageState = addPage();

      const onItsDomain: Answer = await masterPage(acme, acme.domain, {
        method,
      });
      expect(
        (onItsDomain.body as JSONObject)["allowStatusPageCustomizations"],
      ).toBe(true);
      expect(
        ((onItsDomain.body as JSONObject)["statusPage"] as JSONObject)[
          "customJavaScript"
        ],
      ).toBe(acme.customJavaScript);

      const onOneUptime: Answer = await masterPage(acme, PRIMARY_HOST, {
        method,
      });
      expect(
        (onOneUptime.body as JSONObject)["allowStatusPageCustomizations"],
      ).toBe(false);
      expect(JSON.stringify(onOneUptime.body)).not.toContain("tenantCode");
      expect(JSON.stringify(onOneUptime.body)).not.toContain("tenant header");

      // And the other way round, from a copy kept for OneUptime's host first.
      const globex: PageState = addPage();
      await masterPage(globex, PRIMARY_HOST, { method });
      expect(
        JSON.stringify(
          (await masterPage(globex, globex.domain, { method })).body,
        ),
      ).toContain("tenantCode");
    },
  );

  test("a private page on its custom domain is refused there too, and its images are private", async () => {
    const acme: PageState = addPage({ isPublicStatusPage: false });

    const shown: Answer = await call({
      route: ROUTES["overview"]!,
      method: "post",
      params: { statusPageIdOrDomain: acme.domain },
      host: acme.domain,
    });

    expect((shown.error as Error).constructor.name).toBe(
      "NotAuthenticatedException",
    );
    expect(
      (await image(acme, ROUTES["favicon"]!)).headers["cache-control"],
    ).toBe(`private, max-age=${STATUS_PAGE_IMAGE_MAX_AGE_SECONDS}`);
  });

  test("a page served on its domain and by its id is one page: one overview", async () => {
    const acme: PageState = addPage();

    await call({
      route: ROUTES["overview"]!,
      method: "post",
      params: { statusPageIdOrDomain: acme.domain },
      host: acme.domain,
    });
    await overview(acme);

    expect(count(builds, `overview:${acme.id.toString()}`)).toBe(1);
  });

  test("the app's question, which page is this domain, is answered from the domain kept for the page's HTML", async () => {
    const acme: PageState = addPage();

    await call({
      route: ROUTES["seo"]!,
      method: "get",
      params: { statusPageIdOrDomain: acme.domain },
    });

    const before: number = count(rowReads, "domain");

    const answer: Answer = await call({
      route: ROUTES["domain"]!,
      method: "post",
      params: {},
      host: acme.domain,
      body: { domain: acme.domain },
    });

    expect(answer.body).toEqual({ statusPageId: acme.id.toString() });
    expect(count(rowReads, "domain")).toBe(before);
  });
});

/*
 * THE PAGE'S SETTINGS AS THE APP READS THEM: GET, WITH NONE OF ITS IMAGES'
 * BYTES (#12390).
 *
 * The app read its page's settings with POST, and they carried the logo,
 * the dark theme logo, the cover image and the favicon as arrays of numbers
 * - several times each image's size - on every view, kept by no cache; once
 * they passed 4 MiB, by no copy here either, so every view read the images
 * from Postgres and encoded them again. The app reads them with GET now:
 * they name each image's file and route and carry no bytes, a page for
 * everyone sends them with a public Cache-Control and an ETag, and the
 * images come from their own routes. POST answers as it did, for a tab
 * still running the app from before.
 */
describe("the page's settings, as the app reads them: GET, with no image's bytes (#12390)", () => {
  const THREE_MB: number = 3 * 1024 * 1024;

  function withEveryImage(overrides?: Partial<PageState>): PageState {
    return addPage({
      darkThemeLogo: Buffer.from("dark theme logo"),
      // A cover photo as a customer uploads one.
      coverImage: Buffer.alloc(THREE_MB, 0x89),
      ...(overrides || {}),
    });
  }

  const ROUTE_OF_IMAGE: Dictionary<string> = {
    logoUrl: "logo",
    darkThemeLogoUrl: "dark-theme-logo",
    coverImageUrl: "cover-image",
    faviconUrl: "favicon",
  };

  test("name each image by its file and its route, and carry none of their bytes: a few KB beside a 3 MB cover image", async () => {
    const acme: PageState = withEveryImage();

    const answer: Answer = await masterPage(acme, acme.domain);

    expect(answer.error).toBeUndefined();
    expect(answer.status).toBe(200);

    const body: JSONObject = answer.body as JSONObject;
    const sent: string = JSON.stringify(body);

    expect(Buffer.byteLength(sent, "utf8")).toBeLessThan(20 * 1024);
    expect(sent).not.toContain('"Buffer"');

    const statusPage: JSONObject = body["statusPage"] as JSONObject;

    for (const image of IMAGES) {
      // No image itself...
      expect(statusPage).not.toHaveProperty(image.relation);
      // ...only which file it is...
      expect(JSON.stringify(statusPage[image.idColumn])).toContain(
        acme.fileIds[image.relation]!,
      );
    }

    // ...and where it is read from.
    for (const [key, route] of Object.entries(ROUTE_OF_IMAGE)) {
      expect(body[key]).toBe(`/status-page-api/${route}/${acme.id.toString()}`);
    }
  });

  test("read none of the images' bytes from Postgres", async () => {
    const acme: PageState = withEveryImage();

    expect((await masterPage(acme, acme.domain)).status).toBe(200);
    expect((await masterPage(acme, PRIMARY_HOST)).status).toBe(200);

    expect(count(rowReads, "master-page")).toBe(2);
    expect(imageBytesRead).toEqual([]);
  });

  test("are kept for every visitor, however large the images: a page with a 3 MB cover image is read once", async () => {
    const acme: PageState = withEveryImage();

    const answers: Array<Answer> = [];

    for (let i: number = 0; i < 3; i++) {
      answers.push(await masterPage(acme, acme.domain));
    }

    expect(count(rowReads, "master-page")).toBe(1);
    expect(answers[2]!.body).toEqual(answers[0]!.body);
  });

  test("a page without images names none", async () => {
    const acme: PageState = addPage({ favicon: undefined, logo: undefined });

    const body: JSONObject = (await masterPage(acme, acme.domain))
      .body as JSONObject;

    for (const key of Object.keys(ROUTE_OF_IMAGE)) {
      expect(body).not.toHaveProperty(key);
    }

    for (const image of IMAGES) {
      expect(body["statusPage"] as JSONObject).not.toHaveProperty(
        image.idColumn,
      );
    }
  });

  test("an image of another project is named neither by its file nor by its route", async () => {
    const acme: PageState = withEveryImage();

    // The page points at a file of another project (FileOwnership).
    jest
      .spyOn(StatusPageService, "findOneById")
      .mockImplementation((async (args: {
        id: ObjectID;
        select: Dictionary<unknown>;
      }) => {
        rowReads.push(purposeOf(args.select));
        const row: StatusPage = rowOf(acme, args.select);

        if (row.logoFile) {
          row.logoFile.projectId = ObjectID.generate();
        }

        return row;
      }) as never);

    const body: JSONObject = (await masterPage(acme, acme.domain))
      .body as JSONObject;

    expect(body).not.toHaveProperty("logoUrl");
    expect(body["statusPage"] as JSONObject).not.toHaveProperty("logoFileId");
    expect(JSON.stringify(body)).not.toContain(acme.fileIds["logoFile"]!);
    // The page's own images are still named.
    expect(body["coverImageUrl"]).toBe(
      `/status-page-api/cover-image/${acme.id.toString()}`,
    );
  });

  test("a page for everyone: a public Cache-Control and an ETag, and 304 for a browser that has them", async () => {
    const acme: PageState = withEveryImage();

    const first: Answer = await masterPage(acme, acme.domain);

    expect(first.headers["cache-control"]).toBe(
      PUBLIC_STATUS_PAGE_CACHE_CONTROL,
    );
    expect(first.headers["etag"]).toMatch(/^"[0-9a-f]{32}"$/);
    expect(first.headers["pragma"]).toBeUndefined();

    const fresh: Answer = await masterPage(acme, acme.domain, {
      headers: { "if-none-match": first.headers["etag"]! },
    });

    expect(fresh.status).toBe(304);
    expect(fresh.body).toBeUndefined();

    const stale: Answer = await masterPage(acme, acme.domain, {
      headers: { "if-none-match": '"an-older-tag"' },
    });

    expect(stale.status).toBe(200);
    expect(stale.body).toEqual(first.body);
  });

  test("the copy for the page's own domain and the one for OneUptime's host have tags of their own", async () => {
    const acme: PageState = withEveryImage();

    const onItsDomain: Answer = await masterPage(acme, acme.domain);
    const onOneUptime: Answer = await masterPage(acme, PRIMARY_HOST);

    expect(onItsDomain.headers["etag"]).toBeDefined();
    expect(onOneUptime.headers["etag"]).toBeDefined();
    expect(onItsDomain.headers["etag"]).not.toBe(onOneUptime.headers["etag"]);

    // A browser that has OneUptime's copy is sent the custom domain's in full.
    const across: Answer = await masterPage(acme, acme.domain, {
      headers: { "if-none-match": onOneUptime.headers["etag"]! },
    });

    expect(across.status).toBe(200);
    expect(JSON.stringify(across.body)).toContain("tenantCode");
  });

  test.each(PRIVATE_PAGES)(
    "$name: still answered, as its sign-in page needs them, but never with a public Cache-Control or an ETag",
    async ({ state }: { state: Partial<PageState> }) => {
      const restricted: PageState = withEveryImage(state);

      for (let i: number = 0; i < 2; i++) {
        const answer: Answer = await masterPage(restricted, restricted.domain);

        expect(answer.error).toBeUndefined();
        expect(answer.status).toBe(200);
        expect(answer.headers["cache-control"]).toBe(
          "no-store, no-cache, must-revalidate",
        );
        expect(answer.headers["etag"]).toBeUndefined();
        expect(JSON.stringify(answer.body)).not.toContain('"Buffer"');
      }

      // A tag a browser sends is never answered 304 for such a page.
      const tagged: Answer = await masterPage(restricted, restricted.domain, {
        headers: { "if-none-match": "*" },
      });

      expect(tagged.status).toBe(200);
      expect(tagged.body).toBeDefined();
    },
  );

  test("made private while its settings are kept: no cache in front of OneUptime may keep them from the next read on", async () => {
    const acme: PageState = withEveryImage();

    expect((await masterPage(acme, acme.domain)).headers["cache-control"]).toBe(
      PUBLIC_STATUS_PAGE_CACHE_CONTROL,
    );

    await writePage(acme, { isPublicStatusPage: false });

    const after: Answer = await masterPage(acme, acme.domain);

    expect(after.headers["cache-control"]).toBe(
      "no-store, no-cache, must-revalidate",
    );
    expect(after.headers["etag"]).toBeUndefined();
    expect(
      ((after.body as JSONObject)["statusPage"] as JSONObject)[
        "isPublicStatusPage"
      ],
    ).toBe(false);
  });

  test("asking GET for the images' bytes brings none back", async () => {
    const acme: PageState = withEveryImage();

    const answer: Answer = await masterPage(acme, acme.domain, {
      query: { includeImageFiles: "true" },
    });

    expect(answer.status).toBe(200);
    expect(JSON.stringify(answer.body)).not.toContain('"Buffer"');
    expect(imageBytesRead).toEqual([]);
  });

  test("a tab still running the app from before reads them with POST, and is still sent the images it draws its header from", async () => {
    const acme: PageState = withEveryImage({
      coverImage: Buffer.from("a small cover image"),
    });

    const answer: Answer = await masterPage(acme, acme.domain, {
      method: "post",
    });

    expect(answer.error).toBeUndefined();

    const statusPage: JSONObject = (answer.body as JSONObject)[
      "statusPage"
    ] as JSONObject;

    for (const [relation, bytes] of [
      ["logoFile", acme.logo],
      ["darkThemeLogoFile", acme.darkThemeLogo],
      ["coverImageFile", acme.coverImage],
    ] as Array<[string, Buffer]>) {
      const file: JSONObject = statusPage[relation] as JSONObject;

      expect(file).toBeDefined();
      expect(
        Buffer.from(
          (file["file"] as JSONObject)["value"] as unknown as Uint8Array,
        ).equals(bytes),
      ).toBe(true);
    }

    // Never with a public Cache-Control: a POST is kept by no cache.
    expect(answer.headers["cache-control"] || "").not.toContain("public");

    // And kept apart from what GET answers.
    const read: Answer = await masterPage(acme, acme.domain);
    expect(JSON.stringify(read.body)).not.toContain('"Buffer"');
  });
});

/*
 * THE OVERVIEW, THE LISTS A PAGE'S TABS READ AND AN ITEM OF EACH: GET
 * (#12391).
 *
 * The app read them with POST, which no cache keeps: each visitor of an
 * outage page asked OneUptime for each of them, every time. It reads them
 * with GET now: a page open to everyone sends them with a public
 * Cache-Control and an ETag, so a browser asks again with If-None-Match and
 * is answered 304, and a cache in front of OneUptime answers a crowd from
 * one copy. Any other page's answer, and every POST - a tab still running
 * the app from before - is no-store, as before.
 */
interface TabRead {
  name: string;
  route: string;
  // The route parameter that names the item, for an item of a list.
  itemParam?: string | undefined;
}

const TAB_READS: Array<TabRead> = [
  ...LISTS.map((list: { route: string; builder: string }): TabRead => {
    return { name: `the ${list.builder} list`, route: list.route };
  }),
  {
    name: "an incident",
    route: ROUTES["incident"]!,
    itemParam: "incidentId",
  },
  {
    name: "an episode",
    route: `${ROUTES["episodes"]!}/:episodeId`,
    itemParam: "episodeId",
  },
  {
    name: "a scheduled maintenance event",
    route: `${ROUTES["scheduledMaintenance"]!}/:scheduledMaintenanceId`,
    itemParam: "scheduledMaintenanceId",
  },
  {
    name: "an announcement",
    route: `${ROUTES["announcements"]!}/:announcementId`,
    itemParam: "announcementId",
  },
];

const ITEM_ID: string = ObjectID.generate().toString();

async function readTab(
  target: PageState,
  tabRead: TabRead,
  options?: {
    method?: "get" | "post";
    statusPageIdOrDomain?: string;
    host?: string;
    headers?: Dictionary<string>;
    cookies?: Dictionary<string> | undefined;
    responseHeaders?: Dictionary<string>;
  },
): Promise<Answer> {
  const params: Dictionary<string> = {
    statusPageIdOrDomain: options?.statusPageIdOrDomain || target.id.toString(),
  };

  if (tabRead.itemParam) {
    params[tabRead.itemParam] = ITEM_ID;
  }

  return await call({
    route: tabRead.route,
    method: options?.method || "get",
    params: params,
    host: options?.host || target.domain,
    headers: options?.headers,
    cookies: options?.cookies,
    responseHeaders: options?.responseHeaders,
  });
}

const NO_STORE: string = "no-store, no-cache, must-revalidate";

/*
 * What UserMiddleware sets on a response for a member signed in to
 * OneUptime whose browser's copy is out of date - their projects and
 * permissions. A page read on OneUptime's own host carries their session
 * cookie.
 */
const ABOUT_A_SIGNED_IN_MEMBER: Dictionary<string> = {
  "global-permissions": '{"projectIds":["a project of the member"]}',
  "global-permissions-hash": "the member's hash",
  "project-permissions": '{"permissions":["a permission of the member"]}',
  "project-permissions-hash": "the member's other hash",
};

function aboutTheMember(answer: Answer): Dictionary<string> {
  const found: Dictionary<string> = {};

  for (const name of Object.keys(ABOUT_A_SIGNED_IN_MEMBER)) {
    if (answer.headers[name] !== undefined) {
      found[name] = answer.headers[name]!;
    }
  }

  return found;
}

describe("the overview, the lists and an item of each, as the app reads them: GET (#12391)", () => {
  test.each(TAB_READS)(
    "$name, of a page for everyone: a public Cache-Control and an ETag, and 304 for a browser that has them",
    async (tabRead: TabRead) => {
      const acme: PageState = addPage({ incidents: ["Website is slow"] });

      const first: Answer = await readTab(acme, tabRead);

      expect(first.error).toBeUndefined();
      expect(first.status).toBe(200);
      expect((first.body as JSONObject)["page"]).toBe(acme.id.toString());
      expect(first.headers["cache-control"]).toBe(
        PUBLIC_STATUS_PAGE_CACHE_CONTROL,
      );
      expect(first.headers["etag"]).toMatch(/^"[0-9a-f]{32}"$/);
      expect(first.headers["pragma"]).toBeUndefined();

      const fresh: Answer = await readTab(acme, tabRead, {
        headers: { "if-none-match": first.headers["etag"]! },
      });

      expect(fresh.status).toBe(304);
      expect(fresh.body).toBeUndefined();

      const stale: Answer = await readTab(acme, tabRead, {
        headers: { "if-none-match": '"an-older-tag"' },
      });

      expect(stale.status).toBe(200);
      expect(stale.body).toEqual(first.body);
    },
  );

  test("each list is read once for every visitor, with GET as with POST", async () => {
    const acme: PageState = addPage();

    for (let i: number = 0; i < 3; i++) {
      for (const list of LISTS) {
        expect((await openList(acme, list.route)).status).toBe(200);
        expect(
          (
            await readTab(acme, {
              name: list.builder,
              route: list.route,
            })
          ).status,
        ).toBe(200);
      }
    }

    for (const list of LISTS) {
      expect(count(builds, `${list.builder}:${acme.id.toString()}`)).toBe(1);
    }
  });

  test.each(TAB_READS)(
    "$name: a tab still running the app from before reads it with POST, and is answered the same, kept by no cache",
    async (tabRead: TabRead) => {
      const acme: PageState = addPage({ incidents: ["Website is slow"] });

      const read: Answer = await readTab(acme, tabRead);
      const posted: Answer = await readTab(acme, tabRead, { method: "post" });

      expect(posted.error).toBeUndefined();
      expect(posted.status).toBe(200);
      expect(posted.body).toEqual(read.body);
      expect(posted.headers["cache-control"]).toBe(NO_STORE);
      expect(posted.headers["etag"]).toBeUndefined();

      // A POST is never answered 304, whatever tag it sends.
      const postedWithTag: Answer = await readTab(acme, tabRead, {
        method: "post",
        headers: { "if-none-match": read.headers["etag"]! },
      });

      expect(postedWithTag.status).toBe(200);
      expect(postedWithTag.body).toEqual(read.body);
    },
  );

  test.each(PRIVATE_PAGES)(
    "$name: an anonymous visitor's GET of every list and item is refused, before any copy is asked for, and carries no public Cache-Control or ETag",
    async ({ state, error }: { state: Partial<PageState>; error: string }) => {
      const restricted: PageState = addPage(state);

      for (const tabRead of TAB_READS) {
        const answer: Answer = await readTab(restricted, tabRead);

        expect({
          read: tabRead.name,
          error: (answer.error as Error).constructor.name,
        }).toEqual({ read: tabRead.name, error: error });
        expect(answer.body).toBeUndefined();
        expect(answer.headers["cache-control"] || "").not.toContain("public");
        expect(answer.headers["etag"]).toBeUndefined();
      }

      expect(builds).toEqual([]);
    },
  );

  test.each([
    [
      "its master password",
      {
        isPublicStatusPage: false,
        enableMasterPassword: true,
        masterPassword: "a-password-hash",
      },
    ],
    // The visitor is on it: let in, though the page is not open to everyone.
    ["an IP allow list", { ipWhitelist: "203.0.113.0/24" }],
  ])(
    "a visitor a page lets in by %s is answered every list and item, never with a public Cache-Control or an ETag",
    async (_name: string, state: Partial<PageState>) => {
      const restricted: PageState = addPage(state);
      const cookies: Dictionary<string> | undefined =
        restricted.enableMasterPassword
          ? masterPasswordCookie(restricted)
          : undefined;

      for (const tabRead of TAB_READS) {
        const answer: Answer = await readTab(restricted, tabRead, { cookies });

        expect(answer.error).toBeUndefined();
        expect(answer.status).toBe(200);
        expect({
          read: tabRead.name,
          cacheControl: answer.headers["cache-control"],
          etag: answer.headers["etag"],
        }).toEqual({ read: tabRead.name, cacheControl: NO_STORE });

        // A tag a browser sends is never answered 304 for such a page.
        const tagged: Answer = await readTab(restricted, tabRead, {
          cookies,
          headers: { "if-none-match": "*" },
        });

        expect(tagged.status).toBe(200);
        expect(tagged.body).toEqual(answer.body);
      }
    },
  );

  test("made private while its lists are kept: from the next read on, no cache in front of OneUptime may keep them", async () => {
    const acme: PageState = addPage({ incidents: ["Website is slow"] });

    for (const tabRead of TAB_READS) {
      expect((await readTab(acme, tabRead)).headers["cache-control"]).toBe(
        PUBLIC_STATUS_PAGE_CACHE_CONTROL,
      );
    }

    // An allow list the visitor is on: still let in, no longer open to everyone.
    await writePage(acme, { ipWhitelist: "203.0.113.0/24" });

    for (const tabRead of TAB_READS) {
      const answer: Answer = await readTab(acme, tabRead);

      expect(answer.error).toBeUndefined();
      expect(answer.headers["cache-control"]).toBe(NO_STORE);
      expect(answer.headers["etag"]).toBeUndefined();
    }

    // Signing in required: refused.
    await writePage(acme, {
      isPublicStatusPage: false,
      ipWhitelist: undefined,
    });

    for (const tabRead of TAB_READS) {
      const answer: Answer = await readTab(acme, tabRead);

      expect((answer.error as Error).constructor.name).toBe(
        "NotAuthenticatedException",
      );
      expect(answer.body).toBeUndefined();
      expect(answer.headers["cache-control"] || "").not.toContain("public");
    }
  });

  test("on a page's custom domain as by its id: one answer, kept for everyone - and a private page's refused there too", async () => {
    const acme: PageState = addPage({ incidents: ["Website is slow"] });

    for (const tabRead of TAB_READS) {
      const onItsDomain: Answer = await readTab(acme, tabRead, {
        statusPageIdOrDomain: acme.domain,
        host: acme.domain,
      });
      const byItsId: Answer = await readTab(acme, tabRead, {
        host: PRIMARY_HOST,
      });

      expect(onItsDomain.error).toBeUndefined();
      expect(onItsDomain.headers["cache-control"]).toBe(
        PUBLIC_STATUS_PAGE_CACHE_CONTROL,
      );
      expect(onItsDomain.body).toEqual(byItsId.body);
    }

    const restricted: PageState = addPage({ isPublicStatusPage: false });

    for (const tabRead of TAB_READS) {
      const answer: Answer = await readTab(restricted, tabRead, {
        statusPageIdOrDomain: restricted.domain,
        host: restricted.domain,
      });

      expect((answer.error as Error).constructor.name).toBe(
        "NotAuthenticatedException",
      );
      expect(answer.body).toBeUndefined();
      expect(answer.headers["cache-control"] || "").not.toContain("public");
    }
  });

  test("a member signed in to OneUptime reads a page for everyone on its host: no answer any cache may keep carries their projects or permissions", async () => {
    const acme: PageState = addPage({ incidents: ["Website is slow"] });

    const answers: Array<{ read: string; answer: Answer }> = [];

    for (const tabRead of TAB_READS) {
      answers.push({
        read: tabRead.name,
        answer: await readTab(acme, tabRead, {
          host: PRIMARY_HOST,
          responseHeaders: ABOUT_A_SIGNED_IN_MEMBER,
        }),
      });
    }

    answers.push({
      read: "the overview",
      answer: await call({
        route: ROUTES["overview"]!,
        method: "get",
        params: page("overview", acme.id.toString()),
        host: PRIMARY_HOST,
        responseHeaders: ABOUT_A_SIGNED_IN_MEMBER,
      }),
    });
    answers.push({
      read: "the settings",
      answer: await call({
        route: ROUTES["masterPage"]!,
        method: "get",
        params: { statusPageId: acme.id.toString() },
        host: PRIMARY_HOST,
        responseHeaders: ABOUT_A_SIGNED_IN_MEMBER,
      }),
    });
    answers.push({
      read: "the favicon",
      answer: await call({
        route: ROUTES["favicon"]!,
        method: "get",
        params: { statusPageIdOrDomain: acme.id.toString() },
        host: PRIMARY_HOST,
        responseHeaders: ABOUT_A_SIGNED_IN_MEMBER,
      }),
    });

    for (const { read, answer } of answers) {
      expect({
        read,
        public: (answer.headers["cache-control"] || "").startsWith("public"),
        aboutTheMember: aboutTheMember(answer),
      }).toEqual({ read, public: true, aboutTheMember: {} });
    }

    // A page not for everyone: kept by the member's own browser alone, which is still sent them.
    const restricted: PageState = addPage({ ipWhitelist: "203.0.113.0/24" });

    for (const tabRead of TAB_READS) {
      const answer: Answer = await readTab(restricted, tabRead, {
        host: PRIMARY_HOST,
        responseHeaders: ABOUT_A_SIGNED_IN_MEMBER,
      });

      expect(answer.headers["cache-control"]).toBe(NO_STORE);
      expect(aboutTheMember(answer)).toEqual(ABOUT_A_SIGNED_IN_MEMBER);
    }
  });

  test("the overview, read with GET and the visitor's ?timezone=: its history cut in their zone, kept for everyone", async () => {
    const acme: PageState = addPage();

    const answer: Answer = await call({
      route: ROUTES["overview"]!,
      method: "get",
      params: page("overview", acme.id.toString()),
      host: acme.domain,
      query: { timezone: "Asia/Shanghai" },
    });

    expect(answer.error).toBeUndefined();
    expect(answer.headers["cache-control"]).toBe(
      PUBLIC_STATUS_PAGE_CACHE_CONTROL,
    );
    expect(answer.headers["etag"]).toMatch(/^"[0-9a-f]{32}"$/);
    expect(builds).toContain("history:Asia/Shanghai");
    expect(JSON.stringify(answer.body)).toContain("Asia/Shanghai");
  });

  /*
   * A cache in front of OneUptime - the ingress's micro-cache, a CDN -
   * keeps a GET's answer by its URL. A GET sent with a body naming a zone,
   * or asking for no timeline rows, was answered for that body, and the
   * answer kept for every visitor of the URL: anyone could choose what a
   * page's visitors were served for a while.
   */
  test("the overview's GET answers for its URL alone: a body sent with it changes nothing a cache keeps by the URL", async () => {
    const acme: PageState = addPage();
    const read: (body?: JSONObject) => Promise<Answer> = async (
      body?: JSONObject,
    ): Promise<Answer> => {
      return await call({
        route: ROUTES["overview"]!,
        method: "get",
        params: page("overview", acme.id.toString()),
        host: acme.domain,
        body: body,
      });
    };

    const plain: Answer = await read();
    const withBody: Answer = await read({
      timezone: "Pacific/Kiritimati",
      monitorStatusTimelines: false,
    });

    for (const answer of [plain, withBody]) {
      expect(answer.error).toBeUndefined();
      expect(answer.headers["cache-control"]).toBe(
        PUBLIC_STATUS_PAGE_CACHE_CONTROL,
      );
    }
    expect(withBody.headers["etag"]).toBe(plain.headers["etag"]);
    expect(JSON.stringify(withBody.body)).not.toContain("Pacific/Kiritimati");
    expect(builds).not.toContain("history:Pacific/Kiritimati");

    // A POST, which no cache keeps, still reads its body.
    const posted: Answer = await call({
      route: ROUTES["overview"]!,
      method: "post",
      params: page("overview", acme.id.toString()),
      host: acme.domain,
      body: { timezone: "Pacific/Kiritimati" },
    });

    expect(posted.headers["cache-control"]).toBe(NO_STORE);
    expect(JSON.stringify(posted.body)).toContain("Pacific/Kiritimati");
  });
});

/*
 * The app reads the overview without its timeline rows (#12393): another
 * answer, at another address, kept by the same rules as the overview with
 * them - for everyone's page only, and only after the page lets the
 * visitor in.
 */
describe("the overview without its timeline rows, as the app reads it (#12393)", () => {
  const AS_THE_APP_READS_IT: Dictionary<string> = {
    timezone: "Europe/Berlin",
    monitorStatusTimelines: "false",
  };

  // The rows a reader that asks is sent, read for it - counted.
  function countRowReads(): void {
    jest
      .spyOn(StatusPageAPI.prototype, "buildMonitorStatusTimelines")
      .mockImplementation(async (): Promise<JSONObject> => {
        builds.push("timeline-rows");
        return { monitorStatusTimelines: [{ _id: "a-row" }] };
      });
  }

  async function readOverview(
    target: PageState,
    options?: {
      query?: Dictionary<string>;
      cookies?: Dictionary<string> | undefined;
      headers?: Dictionary<string>;
      method?: "get" | "post";
    },
  ): Promise<Answer> {
    return await call({
      route: ROUTES["overview"]!,
      method: options?.method || "get",
      params: page("overview", target.id.toString()),
      host: target.domain,
      cookies: options?.cookies,
      headers: options?.headers,
      query: options?.query || AS_THE_APP_READS_IT,
    });
  }

  test("of a page for everyone: a public Cache-Control and an ETag of its own, apart from the overview with the rows", async () => {
    countRowReads();
    const acme: PageState = addPage({ incidents: ["Website is slow"] });

    const lean: Answer = await readOverview(acme);
    const full: Answer = await readOverview(acme, {
      query: { timezone: "Europe/Berlin" },
    });

    for (const answer of [lean, full]) {
      expect(answer.error).toBeUndefined();
      expect(answer.status).toBe(200);
      expect(answer.headers["cache-control"]).toBe(
        PUBLIC_STATUS_PAGE_CACHE_CONTROL,
      );
      expect(answer.headers["etag"]).toMatch(/^"[0-9a-f]{32}"$/);
    }

    expect(lean.body).not.toHaveProperty("monitorStatusTimelines");
    expect(full.body).toHaveProperty("monitorStatusTimelines");
    expect(lean.headers["etag"]).not.toBe(full.headers["etag"]);

    // One build of the page for both; the rows read for the reader that asked.
    expect(count(builds, `overview:${acme.id.toString()}`)).toBe(1);
    expect(count(builds, "timeline-rows")).toBe(1);

    // 304 for a browser that has it - and only for its own answer's ETag.
    expect(
      (
        await readOverview(acme, {
          headers: { "if-none-match": lean.headers["etag"]! },
        })
      ).status,
    ).toBe(304);
    expect(
      (
        await readOverview(acme, {
          query: { timezone: "Europe/Berlin" },
          headers: { "if-none-match": lean.headers["etag"]! },
        })
      ).status,
    ).toBe(200);
  });

  test("a tab still running the app from before asks with POST and no such word, and is sent the rows, kept by no cache", async () => {
    countRowReads();
    const acme: PageState = addPage();

    const posted: Answer = await readOverview(acme, {
      method: "post",
      query: {},
    });

    expect(posted.error).toBeUndefined();
    expect(posted.body).toHaveProperty("monitorStatusTimelines");
    expect(posted.headers["cache-control"]).toBe(NO_STORE);
    expect(posted.headers["etag"]).toBeUndefined();
  });

  test.each(PRIVATE_PAGES)(
    "$name: an anonymous visitor's GET is refused, before any copy is asked for, and carries no public Cache-Control or ETag",
    async ({ state, error }: { state: Partial<PageState>; error: string }) => {
      countRowReads();
      const restricted: PageState = addPage(state);

      const answer: Answer = await readOverview(restricted);

      expect((answer.error as Error).constructor.name).toBe(error);
      expect(answer.body).toBeUndefined();
      expect(answer.headers["cache-control"] || "").not.toContain("public");
      expect(answer.headers["etag"]).toBeUndefined();
      expect(builds).toEqual([]);
    },
  );

  test.each([
    [
      "its master password",
      {
        isPublicStatusPage: false,
        enableMasterPassword: true,
        masterPassword: "a-password-hash",
      },
    ],
    // The visitor is on it: let in, though the page is not open to everyone.
    ["an IP allow list", { ipWhitelist: "203.0.113.0/24" }],
  ])(
    "a visitor a page lets in by %s is answered without the rows, never with a public Cache-Control or an ETag",
    async (_name: string, state: Partial<PageState>) => {
      countRowReads();
      const restricted: PageState = addPage(state);
      const cookies: Dictionary<string> | undefined =
        restricted.enableMasterPassword
          ? masterPasswordCookie(restricted)
          : undefined;

      const answer: Answer = await readOverview(restricted, { cookies });

      expect(answer.error).toBeUndefined();
      expect(answer.status).toBe(200);
      expect(answer.body).not.toHaveProperty("monitorStatusTimelines");
      expect(answer.headers["cache-control"]).toBe(NO_STORE);
      expect(answer.headers["etag"]).toBeUndefined();
      expect(count(builds, "timeline-rows")).toBe(0);

      // A tag a browser sends is never answered 304 for such a page.
      const tagged: Answer = await readOverview(restricted, {
        cookies,
        headers: { "if-none-match": "*" },
      });

      expect(tagged.status).toBe(200);
      expect(tagged.body).toEqual(answer.body);
    },
  );
});

describe("images: kept in memory, with Cache-Control and an ETag", () => {
  test.each([
    ["favicon", ROUTES["favicon"]!],
    ["logo", ROUTES["logo"]!],
  ])(
    "the %s carries a public Cache-Control and a strong ETag, and a browser that has it gets 304",
    async (_name: string, route: string) => {
      const acme: PageState = addPage();

      const first: Answer = await image(acme, route);

      expect(first.status).toBe(200);
      expect(first.headers["cache-control"]).toBe(
        `public, max-age=${STATUS_PAGE_IMAGE_MAX_AGE_SECONDS}`,
      );
      expect(first.headers["etag"]).toBe(
        StatusPageImageCache.getETag(first.body as Buffer),
      );
      expect(first.headers["x-content-type-options"]).toBe("nosniff");
      expect(first.headers["pragma"]).toBeUndefined();

      const fresh: Answer = await image(acme, route, {
        "if-none-match": first.headers["etag"]!,
      });

      expect(fresh.status).toBe(304);
      expect(fresh.body).toBeUndefined();
      expect(fresh.headers["etag"]).toBe(first.headers["etag"]);

      const stale: Answer = await image(acme, route, {
        "if-none-match": '"an-older-tag"',
      });

      expect(stale.status).toBe(200);
      expect(stale.body).toEqual(first.body);
    },
  );

  test("a page without a favicon gets the default one, as before - from its kept answer", async () => {
    const acme: PageState = addPage({ favicon: undefined });

    for (let i: number = 0; i < 2; i++) {
      const answer: Answer = await image(acme, ROUTES["favicon"]!);
      expect(answer.body).toBe("the default favicon");
    }

    expect(count(rowReads, "image:faviconFile")).toBe(1);
  });

  test("a page without a logo answers 404, as before", async () => {
    const acme: PageState = addPage({ logo: undefined });

    const answer: Answer = await image(acme, ROUTES["logo"]!);

    expect(answer.status).toBe(404);
    expect(answer.headers["cache-control"]).toBeUndefined();
  });

  test("a page that does not exist is never kept", async () => {
    const missing: string = ObjectID.generate().toString();

    for (let i: number = 0; i < 2; i++) {
      await call({
        route: ROUTES["logo"]!,
        method: "get",
        params: { statusPageIdOrDomain: missing },
      });
    }

    expect(count(rowReads, "image:logoFile")).toBe(2);
    expect(StatusPageImageCache.getSize().entries).toBe(0);
  });
});

describe("how stale a page can be", () => {
  test("TTL_MS is short enough for an outage page: 15 seconds", () => {
    expect(StatusPageOverviewCache.TTL_MS).toBe(15_000);
    expect(StatusPageServiceType.ACCESS_RULES_TTL_MS).toBeLessThanOrEqual(
      StatusPageOverviewCache.TTL_MS,
    );
  });

  test("an incident posted while the page is kept is shown within TTL_MS - on the overview and its list", async () => {
    const acme: PageState = addPage({ incidents: [] });

    expect((await overview(acme)).body).toMatchObject({ activeIncidents: [] });
    expect(
      ((await openList(acme, ROUTES["incidents"]!)).body as JSONObject)[
        "incidents"
      ],
    ).toEqual([]);

    // Posted now: a write that can only show more starts no new generation.
    acme.incidents = ["Checkout is down"];

    // Within the lifetime, a visitor may still see the page as it was...
    advanceClock(StatusPageOverviewCache.TTL_MS - 1_000);
    expect((await overview(acme)).body).toMatchObject({ activeIncidents: [] });

    // ...and once it runs out, every visitor sees the incident.
    advanceClock(1_001);
    expect((await overview(acme)).body).toMatchObject({
      activeIncidents: [{ title: "Checkout is down" }],
    });
    expect(
      ((await openList(acme, ROUTES["incidents"]!)).body as JSONObject)[
        "incidents"
      ],
    ).toEqual(["Checkout is down"]);
  });

  /*
   * A page left open reads its overview again a minute or so after the last
   * read (StatusPageLiveRefreshUtil). A cache answers a request with a copy
   * it may still serve stale, and fetches the page behind it - the browser,
   * and the ingress's micro-cache, which updates in the background. With 60
   * seconds of stale-while-revalidate, each refresh was answered with the copy
   * the refresh before it got: the page a minute late, every minute (#12391).
   */
  test("a page left open: no cache answers a refresh with the copy the refresh before it got", () => {
    const seconds: (directive: string) => number = (
      directive: string,
    ): number => {
      const found: string | undefined = PUBLIC_STATUS_PAGE_CACHE_CONTROL.split(
        ",",
      )
        .map((part: string): string => {
          return part.trim();
        })
        .find((part: string): boolean => {
          return part.startsWith(`${directive}=`);
        });

      expect({ directive, found: found !== undefined }).toEqual({
        directive,
        found: true,
      });

      return Number(found!.split("=")[1]);
    };

    // The soonest a page left open reads its overview again, in seconds.
    const soonestRefresh: number =
      StatusPageLiveRefreshUtil.getJitteredRefreshDelayInMs({
        random: () => {
          return 0;
        },
      }) / 1000;

    expect(soonestRefresh).toBe(60);

    // The visitor's browser.
    expect(seconds("max-age") + seconds("stale-while-revalidate")).toBeLessThan(
      soonestRefresh,
    );

    // A cache in front of OneUptime: a CDN, or the ingress's micro-cache.
    expect(
      seconds("s-maxage") + seconds("stale-while-revalidate"),
    ).toBeLessThan(soonestRefresh);

    // Still kept long enough to answer an outage's crowd from one copy.
    expect(seconds("s-maxage")).toBeGreaterThanOrEqual(10);
    expect(seconds("stale-while-revalidate")).toBeGreaterThan(0);
  });

  test("a page's settings are kept no longer than SETTINGS_TTL_MS, even with no write to mark a change", async () => {
    const acme: PageState = addPage();

    await masterPage(acme, acme.domain);
    expect(count(rowReads, "master-page")).toBe(1);

    advanceClock(StatusPageAPI.SETTINGS_TTL_MS + 1);
    await masterPage(acme, acme.domain);
    expect(count(rowReads, "master-page")).toBe(2);
  });
});
