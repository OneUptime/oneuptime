jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn().mockReturnValue(null),
      isConnected: jest.fn().mockReturnValue(false),
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

jest.mock("../../../Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../Enterprise/TestBillingFlag",
    ) as typeof import("../Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

import DashboardAPI from "../../../Server/API/DashboardAPI";
import PublicDashboardRateLimit from "../../../Server/Middleware/PublicDashboardRateLimit";
import DashboardDomainService from "../../../Server/Services/DashboardDomainService";
import DashboardPrivateUserSessionService from "../../../Server/Services/DashboardPrivateUserSessionService";
import DashboardService from "../../../Server/Services/DashboardService";
import FindOneBy from "../../../Server/Types/Database/FindOneBy";
import CookieUtil from "../../../Server/Utils/Cookie";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import { expressErrorHandler } from "../../../Server/Utils/StartServer";
import Dashboard from "../../../Models/DatabaseModels/Dashboard";
import DashboardDomain from "../../../Models/DatabaseModels/DashboardDomain";
import DashboardPrivateUser from "../../../Models/DatabaseModels/DashboardPrivateUser";
import DashboardPrivateUserSession from "../../../Models/DatabaseModels/DashboardPrivateUserSession";
import File from "../../../Models/DatabaseModels/File";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import { DASHBOARD_MASTER_PASSWORD_COOKIE_IDENTIFIER } from "../../../Types/Dashboard/MasterPassword";
import {
  PUBLIC_DASHBOARD_IMAGES_BY_ROUTE,
  PUBLIC_DASHBOARD_IMAGES_FIELD,
  isPublicDashboardImagesByRouteRequest,
} from "../../../Types/Dashboard/PublicDashboardImages";
import Dictionary from "../../../Types/Dictionary";
import Email from "../../../Types/Email";
import MimeType from "../../../Types/File/MimeType";
import HashedString from "../../../Types/HashedString";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { setTestBillingEnabled } from "../Enterprise/TestBillingFlag";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import CookieParser from "cookie-parser";
import crypto from "crypto";
import express from "express";
import http from "http";
import { AddressInfo } from "net";
import timers from "timers";

/*
 * A real Express app: an error that walks the many routes registered after
 * the one that threw is deferred with setImmediate, which Common's jsdom
 * environment does not expose. Lend it Node's.
 */
if (
  typeof (globalThis as unknown as { setImmediate?: unknown }).setImmediate !==
  "function"
) {
  (globalThis as unknown as { setImmediate: unknown }).setImmediate =
    timers.setImmediate;
}

/*
 * A PUBLIC DASHBOARD'S IMAGES COME FROM THEIR OWN ROUTES (#12479).
 *
 * The public dashboard app's first two answers, the dashboard's metadata
 * and its view config, carried its favicon, logo and dark theme logo as
 * base64 on every load - the logo in both - read from Postgres and encoded
 * again for every visitor, and kept by no browser: about 920 KB of JSON with
 * a 300 KB logo before the board was drawn.
 *
 * Asked as the app now asks ({ images: "routes" }), they name each image by
 * its file and read whose it is, never its bytes. Each image comes from its
 * own route, with a strong ETag and a Cache-Control: any cache may keep the
 * image of a dashboard open to everyone; only the visitor's own browser
 * keeps that of one behind a password, a sign-in or an IP allowlist. The
 * favicon is served to the password prompt and the sign-in page too, as the
 * metadata names it for them; the logos only to a visitor the link lets in.
 *
 * A request without the field - a tab still running the app from before -
 * is answered as it was, with the bytes it draws its images from.
 *
 * Driven through a real Express app with the production error handler;
 * only the data layer is stubbed, and it answers only the columns a read
 * asks for, the File relations' included, as Postgres does.
 */

const OPEN_ID: ObjectID = new ObjectID("12479000-0000-4000-8000-0000000000a1");
const PROTECTED_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000a2",
);
const SIGN_IN_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000a3",
);
const ALLOWLISTED_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000a4",
);
const PRIVATE_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000a5",
);
const FOREIGN_LOGO_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000a6",
);
const NO_IMAGES_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000a7",
);
const MISSING_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000a8",
);

const OPEN_DOMAIN: string = "status.images.example.com";

const PROJECT_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000ee",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000ef",
);

const PRIVATE_USER_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000c1",
);
const SESSION_ID: ObjectID = new ObjectID(
  "12479000-0000-4000-8000-0000000000c2",
);

const ALLOWED_IP: string = "203.0.113.7";
const OTHER_IP: string = "198.51.100.5";

const KB: number = 1024;

// A logo of 1 MB: a PNG's bytes are compressed already, so random ones.
const LOGO_BYTES: Buffer = crypto.randomBytes(1024 * KB);
const DARK_LOGO_BYTES: Buffer = crypto.randomBytes(1024 * KB);
const FAVICON_BYTES: Buffer = crypto.randomBytes(15 * KB);

type ImageColumn = "faviconFile" | "logoFile" | "darkThemeLogoFile";

const IMAGE_COLUMNS: Array<ImageColumn> = [
  "faviconFile",
  "logoFile",
  "darkThemeLogoFile",
];

// Each image's file id, one of its own for every dashboard and column.
const fileIdOf: (dashboardId: ObjectID, column: ImageColumn) => string = (
  dashboardId: ObjectID,
  column: ImageColumn,
): string => {
  const columnSuffix: string = {
    faviconFile: "f1",
    logoFile: "f2",
    darkThemeLogoFile: "f3",
  }[column];

  return `12479000-0000-4000-9000-00000000${dashboardId.toString().slice(-2)}${columnSuffix}`;
};

const imageFile: (data: {
  id: string;
  bytes: Buffer;
  projectId?: ObjectID | undefined;
}) => File = (data: {
  id: string;
  bytes: Buffer;
  projectId?: ObjectID | undefined;
}): File => {
  const file: File = new File();
  file._id = data.id;
  file.file = data.bytes;
  file.fileType = MimeType.png;
  file.name = "image.png";
  file.projectId = data.projectId || PROJECT_ID;
  return file;
};

const storedDashboard: (data: {
  id: ObjectID;
  isPublicDashboard?: boolean | undefined;
  hasMasterPassword?: boolean | undefined;
  requireSignIn?: boolean | undefined;
  ipWhitelist?: string | undefined;
  logoProjectId?: ObjectID | undefined;
  withoutImages?: boolean | undefined;
}) => Dashboard = (data: {
  id: ObjectID;
  isPublicDashboard?: boolean | undefined;
  hasMasterPassword?: boolean | undefined;
  requireSignIn?: boolean | undefined;
  ipWhitelist?: string | undefined;
  logoProjectId?: ObjectID | undefined;
  withoutImages?: boolean | undefined;
}): Dashboard => {
  const dashboard: Dashboard = new Dashboard();
  dashboard.id = data.id;
  dashboard._id = data.id.toString();
  dashboard.projectId = PROJECT_ID;
  dashboard.name = "Checkout";
  dashboard.description = "Orders and payments";
  dashboard.pageTitle = "Checkout status";
  dashboard.pageDescription = "How checkout is doing right now";
  dashboard.dashboardViewConfig = {
    components: [],
    heightInDashboardUnits: 10,
  } as unknown as DashboardViewConfig;
  dashboard.isPublicDashboard = data.isPublicDashboard !== false;
  dashboard.enableMasterPassword = data.hasMasterPassword === true;
  dashboard.requireSignIn = data.requireSignIn === true;
  dashboard.requireSsoForLogin = false;
  dashboard.isArchived = false;

  if (data.hasMasterPassword) {
    dashboard.masterPassword = new HashedString("stored-hash", true);
    dashboard.masterPasswordSalt = "salt";
  }

  if (data.ipWhitelist) {
    dashboard.ipWhitelist = data.ipWhitelist;
  }

  if (!data.withoutImages) {
    dashboard.faviconFile = imageFile({
      id: fileIdOf(data.id, "faviconFile"),
      bytes: FAVICON_BYTES,
    });
    dashboard.logoFile = imageFile({
      id: fileIdOf(data.id, "logoFile"),
      bytes: LOGO_BYTES,
      projectId: data.logoProjectId,
    });
    dashboard.darkThemeLogoFile = imageFile({
      id: fileIdOf(data.id, "darkThemeLogoFile"),
      bytes: DARK_LOGO_BYTES,
    });
  }

  return dashboard;
};

const DASHBOARDS: Dictionary<Dashboard> = {};

for (const dashboard of [
  storedDashboard({ id: OPEN_ID }),
  storedDashboard({ id: PROTECTED_ID, hasMasterPassword: true }),
  storedDashboard({ id: SIGN_IN_ID, requireSignIn: true }),
  storedDashboard({ id: ALLOWLISTED_ID, ipWhitelist: ALLOWED_IP }),
  storedDashboard({ id: PRIVATE_ID, isPublicDashboard: false }),
  // Its logo was uploaded in another project: the dashboard shows only its own.
  storedDashboard({ id: FOREIGN_LOGO_ID, logoProjectId: OTHER_PROJECT_ID }),
  storedDashboard({ id: NO_IMAGES_ID, withoutImages: true }),
]) {
  DASHBOARDS[dashboard._id!] = dashboard;
}

type Lookup = { id: string; select: Dictionary<unknown> };

const lookups: Array<Lookup> = [];

/*
 * The image columns whose bytes a dashboard's reads asked for: a File
 * relation read with `file`.
 */
const bytesRead: (id: ObjectID) => Array<string> = (
  id: ObjectID,
): Array<string> => {
  const read: Set<string> = new Set();

  for (const lookup of lookups) {
    if (lookup.id !== id.toString()) {
      continue;
    }

    for (const column of IMAGE_COLUMNS) {
      const fileSelect: unknown = lookup.select[column];

      if (
        fileSelect &&
        typeof fileSelect === "object" &&
        (fileSelect as Dictionary<unknown>)["file"]
      ) {
        read.add(column);
      }
    }
  }

  return Array.from(read).sort();
};

// What each read asked of each image column, for one dashboard.
const imageSelectsOf: (id: ObjectID) => Array<unknown> = (
  id: ObjectID,
): Array<unknown> => {
  return lookups
    .filter((lookup: Lookup): boolean => {
      return lookup.id === id.toString();
    })
    .flatMap((lookup: Lookup): Array<unknown> => {
      return IMAGE_COLUMNS.filter((column: ImageColumn): boolean => {
        return column in lookup.select;
      }).map((column: ImageColumn): unknown => {
        return lookup.select[column];
      });
    });
};

// Only the columns a read asked for, as Postgres sends them.
const project: (stored: Dashboard, select: Dictionary<unknown>) => Dashboard = (
  stored: Dashboard,
  select: Dictionary<unknown>,
): Dashboard => {
  const projected: Dashboard = new Dashboard();

  for (const [column, wanted] of Object.entries(select)) {
    const value: unknown = (stored as unknown as Dictionary<unknown>)[column];

    if (value instanceof File && wanted && typeof wanted === "object") {
      const file: File = new File();

      for (const fileColumn of Object.keys(wanted)) {
        (file as unknown as Dictionary<unknown>)[fileColumn] = (
          value as unknown as Dictionary<unknown>
        )[fileColumn];
      }

      (projected as unknown as Dictionary<unknown>)[column] = file;
      continue;
    }

    (projected as unknown as Dictionary<unknown>)[column] = value;
  }

  return projected;
};

const unlockCookie: (dashboardId: ObjectID) => string = (
  dashboardId: ObjectID,
): string => {
  return `${CookieUtil.getDashboardMasterPasswordKey(dashboardId)}=${JSONWebToken.signJsonPayload(
    {
      dashboardId: dashboardId.toString(),
      type: DASHBOARD_MASTER_PASSWORD_COOKIE_IDENTIFIER,
    },
    60 * 60,
  )}`;
};

const sessionCookie: (dashboardId: ObjectID) => string = (
  dashboardId: ObjectID,
): string => {
  return `${CookieUtil.getDashboardPrivateUserTokenKey(dashboardId)}=${JSONWebToken.signDashboardPrivateUserSessionToken(
    {
      dashboardId: dashboardId,
      userId: PRIVATE_USER_ID,
      sessionId: SESSION_ID,
      expiresInSeconds: 900,
    },
  )}`;
};

type HttpResult = {
  status: number;
  headers: http.IncomingHttpHeaders;
  bytes: Buffer;
  body: JSONObject | null;
};

let port: number = 0;

function send(options: {
  method: "GET" | "POST";
  path: string;
  body?: JSONObject | undefined;
  cookie?: string | undefined;
  forwardedFor?: string | undefined;
  ifNoneMatch?: string | undefined;
}): Promise<HttpResult> {
  return new Promise<HttpResult>(
    (resolve: (result: HttpResult) => void, reject: (e: Error) => void) => {
      const payload: string =
        options.method === "POST" ? JSON.stringify(options.body || {}) : "";

      // What the public dashboard client sends.
      const headers: http.OutgoingHttpHeaders = { tenantid: "" };

      if (options.method === "POST") {
        headers["content-type"] = "application/json";
        headers["content-length"] = Buffer.byteLength(payload);
      }

      if (options.cookie) {
        headers["cookie"] = options.cookie;
      }

      if (options.forwardedFor) {
        headers["x-forwarded-for"] = options.forwardedFor;
      }

      if (options.ifNoneMatch) {
        headers["if-none-match"] = options.ifNoneMatch;
      }

      const request: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port,
          path: options.path,
          method: options.method,
          headers,
        },
        (response: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];

          response.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });

          response.on("end", () => {
            const bytes: Buffer = Buffer.concat(chunks);
            let body: JSONObject | null = null;

            if (
              String(response.headers["content-type"] || "").includes("json")
            ) {
              try {
                body = JSON.parse(bytes.toString("utf8")) as JSONObject;
              } catch {
                body = null;
              }
            }

            resolve({
              status: response.statusCode || 0,
              headers: response.headers,
              bytes,
              body,
            });
          });
        },
      );

      request.on("error", reject);

      if (payload) {
        request.write(payload);
      }

      request.end();
    },
  );
}

// What the app sends now: the images by their routes.
const BY_ROUTE: JSONObject = {
  [PUBLIC_DASHBOARD_IMAGES_FIELD]: PUBLIC_DASHBOARD_IMAGES_BY_ROUTE,
};

const metadata: (
  id: ObjectID,
  options?: { body?: JSONObject; cookie?: string },
) => Promise<HttpResult> = (
  id: ObjectID,
  options?: { body?: JSONObject; cookie?: string },
): Promise<HttpResult> => {
  return send({
    method: "POST",
    path: `/api/dashboard/metadata/${id.toString()}`,
    body: options?.body,
    cookie: options?.cookie,
  });
};

const viewConfig: (
  id: ObjectID,
  options?: { body?: JSONObject; cookie?: string },
) => Promise<HttpResult> = (
  id: ObjectID,
  options?: { body?: JSONObject; cookie?: string },
): Promise<HttpResult> => {
  return send({
    method: "POST",
    path: `/api/dashboard/view-config/${id.toString()}`,
    body: options?.body,
    cookie: options?.cookie,
  });
};

type ImageRoute = "favicon" | "logo" | "dark-theme-logo";

const image: (
  route: ImageRoute,
  idOrDomain: ObjectID | string,
  options?: { cookie?: string; forwardedFor?: string; ifNoneMatch?: string },
) => Promise<HttpResult> = (
  route: ImageRoute,
  idOrDomain: ObjectID | string,
  options?: { cookie?: string; forwardedFor?: string; ifNoneMatch?: string },
): Promise<HttpResult> => {
  return send({
    method: "GET",
    path: `/api/dashboard/${route}/${idOrDomain.toString()}`,
    cookie: options?.cookie,
    forwardedFor: options?.forwardedFor,
    ifNoneMatch: options?.ifNoneMatch,
  });
};

const base64Of: (bytes: Buffer) => string = (bytes: Buffer): string => {
  return bytes.toString("base64");
};

describe("a public dashboard's images come from their own routes (#12479)", () => {
  let server: http.Server;

  beforeAll(async () => {
    setTestBillingEnabled(false);

    // The public routes' rate limit has suites of its own.
    jest
      .spyOn(PublicDashboardRateLimit, "getMiddleware")
      .mockReturnValue(
        async (
          _req: ExpressRequest,
          _res: ExpressResponse,
          next: NextFunction,
        ): Promise<void> => {
          next();
        },
      );

    jest
      .spyOn(DashboardService, "findOneById")
      .mockImplementation(
        async (data: {
          id: ObjectID;
          select?: unknown;
        }): Promise<Dashboard | null> => {
          const select: Dictionary<unknown> = (data.select ||
            {}) as Dictionary<unknown>;

          lookups.push({ id: data.id.toString(), select });

          const stored: Dashboard | undefined = DASHBOARDS[data.id.toString()];

          return stored ? project(stored, select) : null;
        },
      );

    jest
      .spyOn(DashboardDomainService, "findOneBy")
      .mockImplementation(
        async (
          data: FindOneBy<DashboardDomain>,
        ): Promise<DashboardDomain | null> => {
          if (
            String((data.query as Dictionary<unknown>)["fullDomain"]) !==
            OPEN_DOMAIN
          ) {
            return null;
          }

          const domain: DashboardDomain = new DashboardDomain();
          domain.dashboardId = OPEN_ID;
          return domain;
        },
      );

    // The session the session cookie names is live on the sign-in dashboard.
    jest
      .spyOn(DashboardPrivateUserSessionService, "findSignedInSession")
      .mockImplementation(
        async (lookup: {
          resourceId: ObjectID;
          sessionId: ObjectID;
          privateUserId: ObjectID;
        }): Promise<DashboardPrivateUserSession | null> => {
          if (
            lookup.resourceId.toString() !== SIGN_IN_ID.toString() ||
            lookup.sessionId.toString() !== SESSION_ID.toString() ||
            lookup.privateUserId.toString() !== PRIVATE_USER_ID.toString()
          ) {
            return null;
          }

          const privateUser: DashboardPrivateUser = new DashboardPrivateUser();
          privateUser.id = PRIVATE_USER_ID;
          privateUser.email = new Email("visitor@example.com");

          const session: DashboardPrivateUserSession =
            new DashboardPrivateUserSession();
          session.id = SESSION_ID;
          session.dashboardPrivateUser = privateUser;

          return session;
        },
      );

    const app: express.Express = express();
    app.use(CookieParser());
    app.use(express.json());
    app.use("/api", new DashboardAPI().getRouter());
    app.use(expressErrorHandler);

    server = http.createServer(app);

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    port = (server.address() as AddressInfo).port;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });

    setTestBillingEnabled(false);
    jest.restoreAllMocks();
  });

  beforeEach(() => {
    lookups.length = 0;
  });

  describe("the metadata and the view config, asked for the images by their routes", () => {
    it("name each image of a dashboard anyone may view by its file, and carry none of its bytes: under 1 KB each with a 1 MB logo", async () => {
      const meta: HttpResult = await metadata(OPEN_ID, { body: BY_ROUTE });

      expect(meta.status).toBe(200);
      expect(meta.body?.["faviconFileId"]).toBe(
        fileIdOf(OPEN_ID, "faviconFile"),
      );
      expect(meta.body?.["logoFileId"]).toBe(fileIdOf(OPEN_ID, "logoFile"));
      expect(meta.body).not.toHaveProperty("faviconFile");
      expect(meta.body).not.toHaveProperty("logoFile");
      expect(meta.bytes.length).toBeLessThan(KB);

      const view: HttpResult = await viewConfig(OPEN_ID, { body: BY_ROUTE });

      expect(view.status).toBe(200);
      expect(view.body?.["logoFileId"]).toBe(fileIdOf(OPEN_ID, "logoFile"));
      expect(view.body?.["darkThemeLogoFileId"]).toBe(
        fileIdOf(OPEN_ID, "darkThemeLogoFile"),
      );
      expect(view.body).not.toHaveProperty("logoFile");
      expect(view.body).not.toHaveProperty("darkThemeLogoFile");
      expect(view.bytes.length).toBeLessThan(KB);

      // The rest of each answer is as it was.
      expect(meta.body?.["name"]).toBe("Checkout");
      expect(meta.body?.["description"]).toBe("Orders and payments");
      expect(view.body?.["pageTitle"]).toBe("Checkout status");
      expect(view.body?.["dashboardViewConfig"]).toBeTruthy();
    });

    it("read whose each image is - its id and its project - and never its bytes", async () => {
      await metadata(OPEN_ID, { body: BY_ROUTE });
      await viewConfig(OPEN_ID, { body: BY_ROUTE });

      const selects: Array<unknown> = imageSelectsOf(OPEN_ID);

      // The favicon and the logo by the metadata; both logos by the view config.
      expect(selects).toHaveLength(4);

      for (const select of selects) {
        expect(select).toEqual({ _id: true, projectId: true });
      }

      expect(bytesRead(OPEN_ID)).toEqual([]);
    });

    it("name the favicon of a password-protected dashboard for its prompt, and its logo only once the password is entered", async () => {
      const prompt: HttpResult = await metadata(PROTECTED_ID, {
        body: BY_ROUTE,
      });

      expect(prompt.status).toBe(200);
      expect(prompt.body?.["faviconFileId"]).toBe(
        fileIdOf(PROTECTED_ID, "faviconFile"),
      );
      expect(prompt.body?.["logoFileId"]).toBeNull();

      const unlocked: HttpResult = await metadata(PROTECTED_ID, {
        body: BY_ROUTE,
        cookie: unlockCookie(PROTECTED_ID),
      });

      expect(unlocked.body?.["logoFileId"]).toBe(
        fileIdOf(PROTECTED_ID, "logoFile"),
      );
      expect(bytesRead(PROTECTED_ID)).toEqual([]);
    });

    it("name no image that is not a file of the dashboard's own project, as its bytes were never sent", async () => {
      const meta: HttpResult = await metadata(FOREIGN_LOGO_ID, {
        body: BY_ROUTE,
      });
      const view: HttpResult = await viewConfig(FOREIGN_LOGO_ID, {
        body: BY_ROUTE,
      });

      expect(meta.body?.["logoFileId"]).toBeNull();
      expect(view.body?.["logoFileId"]).toBeNull();

      // Its own favicon and dark theme logo are named as usual.
      expect(meta.body?.["faviconFileId"]).toBe(
        fileIdOf(FOREIGN_LOGO_ID, "faviconFile"),
      );
      expect(view.body?.["darkThemeLogoFileId"]).toBe(
        fileIdOf(FOREIGN_LOGO_ID, "darkThemeLogoFile"),
      );
    });

    it("name none for a dashboard that has no images", async () => {
      const meta: HttpResult = await metadata(NO_IMAGES_ID, {
        body: BY_ROUTE,
      });
      const view: HttpResult = await viewConfig(NO_IMAGES_ID, {
        body: BY_ROUTE,
      });

      expect(meta.body?.["faviconFileId"]).toBeNull();
      expect(meta.body?.["logoFileId"]).toBeNull();
      expect(view.body?.["logoFileId"]).toBeNull();
      expect(view.body?.["darkThemeLogoFileId"]).toBeNull();
    });

    it("still send a tab running the app from before - asking without the field - each image's bytes, as it draws them", async () => {
      const meta: HttpResult = await metadata(OPEN_ID);

      expect(meta.body?.["faviconFile"]).toEqual({
        file: base64Of(FAVICON_BYTES),
        fileType: "image/png",
      });
      expect(meta.body?.["logoFile"]).toEqual({
        file: base64Of(LOGO_BYTES),
        fileType: "image/png",
      });
      expect(meta.body).not.toHaveProperty("faviconFileId");
      expect(meta.body).not.toHaveProperty("logoFileId");

      const view: HttpResult = await viewConfig(OPEN_ID);

      expect(view.body?.["logoFile"]).toEqual({
        file: base64Of(LOGO_BYTES),
        fileType: "image/png",
      });
      expect(view.body?.["darkThemeLogoFile"]).toEqual({
        file: base64Of(DARK_LOGO_BYTES),
        fileType: "image/png",
      });
      expect(view.body).not.toHaveProperty("logoFileId");
      expect(view.body).not.toHaveProperty("darkThemeLogoFileId");
    });

    it("are asked for the images by their routes only by that exact field", () => {
      expect(isPublicDashboardImagesByRouteRequest(BY_ROUTE)).toBe(true);
      expect(
        isPublicDashboardImagesByRouteRequest({
          ...BY_ROUTE,
          password: "ignored",
        }),
      ).toBe(true);

      for (const body of [
        undefined,
        null,
        {},
        "routes",
        [BY_ROUTE],
        { images: "bytes" },
        { images: "Routes" },
        { images: true },
      ]) {
        expect([body, isPublicDashboardImagesByRouteRequest(body)]).toEqual([
          body,
          false,
        ]);
      }
    });
  });

  describe("each image's own route", () => {
    it.each([
      ["favicon", FAVICON_BYTES],
      ["logo", LOGO_BYTES],
      ["dark-theme-logo", DARK_LOGO_BYTES],
    ] as Array<[ImageRoute, Buffer]>)(
      "serves the %s of a dashboard anyone may view to any cache, with a strong ETag, and 304 to a browser that has it",
      async (route: ImageRoute, bytes: Buffer) => {
        const first: HttpResult = await image(route, OPEN_ID);

        expect(first.status).toBe(200);
        expect(first.bytes.equals(bytes)).toBe(true);
        expect(first.headers["content-type"]).toContain("image/png");
        expect(first.headers["cache-control"]).toBe("public, max-age=300");

        const etag: string = String(first.headers["etag"] || "");

        expect(etag).toMatch(/^"[^"]+"$/);

        const again: HttpResult = await image(route, OPEN_ID, {
          ifNoneMatch: etag,
        });

        expect(again.status).toBe(304);
        expect(again.bytes.length).toBe(0);
        expect(again.headers["etag"]).toBe(etag);
      },
    );

    it("serves the same image by the dashboard's custom domain", async () => {
      const byId: HttpResult = await image("logo", OPEN_ID);
      const byDomain: HttpResult = await image("logo", OPEN_DOMAIN);

      expect(byDomain.status).toBe(200);
      expect(byDomain.bytes.equals(LOGO_BYTES)).toBe(true);
      expect(byDomain.headers["etag"]).toBe(byId.headers["etag"]);
      expect(byDomain.headers["cache-control"]).toBe("public, max-age=300");
    });

    it("serves a password-protected dashboard's favicon to its prompt, its logos only once the password is entered, and only to the visitor's own browser", async () => {
      const favicon: HttpResult = await image("favicon", PROTECTED_ID);

      expect(favicon.status).toBe(200);
      expect(favicon.bytes.equals(FAVICON_BYTES)).toBe(true);
      expect(favicon.headers["cache-control"]).toBe("private, max-age=300");

      for (const route of ["logo", "dark-theme-logo"] as Array<ImageRoute>) {
        lookups.length = 0;

        const refused: HttpResult = await image(route, PROTECTED_ID);

        expect([route, refused.status]).toEqual([route, 401]);
        expect([route, bytesRead(PROTECTED_ID)]).toEqual([route, []]);

        const unlocked: HttpResult = await image(route, PROTECTED_ID, {
          cookie: unlockCookie(PROTECTED_ID),
        });

        expect([route, unlocked.status]).toEqual([route, 200]);
        expect([route, unlocked.headers["cache-control"]]).toEqual([
          route,
          "private, max-age=300",
        ]);
      }
    });

    it("serves the favicon of a dashboard only people who sign in can view to its sign-in page, and its logos only to them, signed in", async () => {
      const favicon: HttpResult = await image("favicon", SIGN_IN_ID);

      expect(favicon.status).toBe(200);
      expect(favicon.headers["cache-control"]).toBe("private, max-age=300");

      for (const route of ["logo", "dark-theme-logo"] as Array<ImageRoute>) {
        lookups.length = 0;

        const refused: HttpResult = await image(route, SIGN_IN_ID);

        expect([route, refused.status]).toEqual([route, 401]);
        expect([route, bytesRead(SIGN_IN_ID)]).toEqual([route, []]);

        const signedIn: HttpResult = await image(route, SIGN_IN_ID, {
          cookie: sessionCookie(SIGN_IN_ID),
        });

        expect([route, signedIn.status]).toEqual([route, 200]);
        expect([route, signedIn.headers["cache-control"]]).toEqual([
          route,
          "private, max-age=300",
        ]);
      }
    });

    it("refuses every image, the favicon included, to an address the IP allowlist does not name, and keeps those it serves out of shared caches", async () => {
      for (const route of [
        "favicon",
        "logo",
        "dark-theme-logo",
      ] as Array<ImageRoute>) {
        lookups.length = 0;

        const refused: HttpResult = await image(route, ALLOWLISTED_ID, {
          forwardedFor: OTHER_IP,
        });

        expect([route, refused.status]).toEqual([route, 403]);
        expect([route, bytesRead(ALLOWLISTED_ID)]).toEqual([route, []]);

        const allowed: HttpResult = await image(route, ALLOWLISTED_ID, {
          forwardedFor: ALLOWED_IP,
        });

        expect([route, allowed.status]).toEqual([route, 200]);
        expect([route, allowed.headers["cache-control"]]).toEqual([
          route,
          "private, max-age=300",
        ]);
      }
    });

    it("answers for a dashboard shared only with its project exactly as for one that does not exist, the favicon included", async () => {
      for (const route of [
        "favicon",
        "logo",
        "dark-theme-logo",
      ] as Array<ImageRoute>) {
        lookups.length = 0;

        const missing: HttpResult = await image(route, MISSING_ID);
        const privateOne: HttpResult = await image(route, PRIVATE_ID);

        expect([route, privateOne.status]).toEqual([route, missing.status]);
        expect([route, privateOne.bytes.toString("utf8")]).toEqual([
          route,
          missing.bytes.toString("utf8"),
        ]);
        expect([route, privateOne.status]).not.toEqual([route, 200]);
        expect([route, bytesRead(PRIVATE_ID)]).toEqual([route, []]);
      }
    });

    it("serves no image that is not a file of the dashboard's own project", async () => {
      const logo: HttpResult = await image("logo", FOREIGN_LOGO_ID);

      expect(logo.status).toBe(404);
      expect(logo.bytes.includes(LOGO_BYTES.subarray(0, 64))).toBe(false);
    });
  });
});
