import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import AccessTokenService from "../../../Server/Services/AccessTokenService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import { ExpressRequest, ExpressResponse } from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import PublicCacheHeaders from "../../../Server/Utils/PublicCacheHeaders";
import Response, {
  PreEncodedJsonPayload,
} from "../../../Server/Utils/Response";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import { UserGlobalAccessPermission } from "../../../Types/Permission";
import { getJestSpyOn } from "../../Spy";
import { treatEverySessionAsLive } from "../TestingUtils/LiveSessions";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import cookieParser from "cookie-parser";
import { createHash } from "crypto";
import express from "express";
import http from "http";
import { AddressInfo } from "net";
import zlib from "zlib";

jest.mock("../../../Server/Utils/Logger");

/*
 * A RESPONSE THAT ANY CACHE MAY KEEP CARRIES NOTHING ABOUT WHO ASKED.
 *
 * UserMiddleware sends a member signed in to OneUptime their permission
 * snapshots - their projects and permissions - on a response whenever their
 * browser's copy is out of date, and the public routes run it too: a status
 * page or a public dashboard read on OneUptime's own host carries the
 * member's session cookie. A status page's settings, overview and lists,
 * and its images, go out to a page for everyone with a public
 * Cache-Control, and a cache in front of OneUptime (a CDN, the ingress's
 * micro-cache) hands what it keeps - headers and all - to everyone who asks
 * after the member: their projects and permissions to every visitor, and
 * into the dashboard of every member who reads the page on that host
 * (Common/UI/Utils/API keeps the snapshots it is sent). Found while the
 * status page app moved its reads to GET (#12391).
 *
 * Through a real Express server and the real middleware, with a real
 * session token in the cookie the dashboard sets.
 */

const PUBLIC_CACHE_CONTROL: string =
  "public, max-age=10, s-maxage=15, stale-while-revalidate=15";

const NO_STORE: string = "no-store, no-cache, must-revalidate";

const MEMBER_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const MEMBERS_PROJECT_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);

const MEMBERS_PERMISSION: UserGlobalAccessPermission = {
  _type: "UserGlobalAccessPermission",
  projectIds: [MEMBERS_PROJECT_ID],
  globalPermissions: [],
};

const PAGE: JSONObject = { pageTitle: "Acme status", activeIncidents: [] };

function encoded(item: JSONObject): PreEncodedJsonPayload {
  const raw: Buffer = Buffer.from(JSON.stringify(item), "utf8");

  return {
    jsonObject: item,
    raw: raw,
    gzip: zlib.gzipSync(raw),
    etag: '"0123456789abcdef0123456789abcdef"',
    bytes: raw.length,
  };
}

const LOGO: {
  bytes: Buffer;
  fileType: string;
  name: string;
  etag: string;
} = {
  bytes: Buffer.from("PNG image bytes"),
  fileType: "image/png",
  name: "logo.png",
  etag: '"fedcba9876543210fedcba9876543210"',
};

describe("PublicCacheHeaders.isKeptForEveryone", () => {
  test.each([
    [PUBLIC_CACHE_CONTROL, true],
    ["public, max-age=300", true],
    // A shared cache may keep what says neither private nor no-store.
    ["max-age=300", true],
    ["s-maxage=60", true],
    ["private, max-age=300", false],
    ["Private, max-age=300", false],
    [NO_STORE, false],
    ["public, no-store", false],
  ])("%s: %s", (cacheControl: string, isKept: boolean) => {
    expect(PublicCacheHeaders.isKeptForEveryone(cacheControl)).toBe(isKept);
  });
});

describe("PublicCacheHeaders.setCacheControl", () => {
  function responseWith(headers: Record<string, string>): {
    response: ExpressResponse;
    headers: Record<string, string>;
  } {
    const held: Record<string, string> = {};

    for (const [name, value] of Object.entries(headers)) {
      held[name.toLowerCase()] = value;
    }

    const response: Record<string, unknown> = {
      setHeader: (name: string, value: string): void => {
        held[name.toLowerCase()] = value;
      },
      removeHeader: (name: string): void => {
        delete held[name.toLowerCase()];
      },
    };

    return { response: response as unknown as ExpressResponse, headers: held };
  }

  // What UserMiddleware and setNoCacheHeaders leave on a response before the route answers.
  const BEFORE: Record<string, string> = {
    "global-permissions": '{"projectIds":["a member\'s project"]}',
    "global-permissions-hash": "a-hash",
    "project-permissions": '{"permissions":[]}',
    "project-permissions-hash": "another-hash",
    Pragma: "no-cache",
    Expires: "0",
  };

  test("one any cache may keep: its Cache-Control, no no-cache headers, and nothing about who asked", () => {
    const { response, headers } = responseWith(BEFORE);

    PublicCacheHeaders.setCacheControl(response, PUBLIC_CACHE_CONTROL);

    expect(headers).toEqual({ "cache-control": PUBLIC_CACHE_CONTROL });
  });

  test("one only the asker's own browser keeps: their permission snapshots stay", () => {
    const { response, headers } = responseWith(BEFORE);

    PublicCacheHeaders.setCacheControl(response, "private, max-age=300");

    expect(headers).toEqual({
      "global-permissions": BEFORE["global-permissions"],
      "global-permissions-hash": "a-hash",
      "project-permissions": BEFORE["project-permissions"],
      "project-permissions-hash": "another-hash",
      "cache-control": "private, max-age=300",
    });
  });
});

describe("a member signed in to OneUptime reads a page for everyone on OneUptime's host", () => {
  let server: http.Server;
  let port: number;

  beforeAll(async () => {
    const app: express.Express = express();

    app.use(cookieParser());

    // The middleware every public status page and dashboard route runs.
    app.use(
      (
        req: express.Request,
        res: express.Response,
        next: express.NextFunction,
      ) => {
        void UserMiddleware.getPublicRouteUserMiddleware(
          req as unknown as ExpressRequest,
          res as unknown as ExpressResponse,
          next,
        );
      },
    );

    // A page for everyone's settings, overview or list, read with GET.
    app.get(
      "/kept-for-everyone",
      (req: express.Request, res: express.Response) => {
        Response.sendCachedJsonResponse(
          req as unknown as ExpressRequest,
          res as unknown as ExpressResponse,
          encoded(PAGE),
          { cacheControl: PUBLIC_CACHE_CONTROL },
        );
      },
    );

    // Any other page's, and every POST.
    app.get(
      "/kept-by-nobody",
      (req: express.Request, res: express.Response) => {
        Response.sendCachedJsonResponse(
          req as unknown as ExpressRequest,
          res as unknown as ExpressResponse,
          encoded(PAGE),
          { setNoCache: true },
        );
      },
    );

    // A page for everyone's logo, and a private page's.
    app.get("/logo", (req: express.Request, res: express.Response) => {
      Response.sendCachedFileResponse(
        req as unknown as ExpressRequest,
        res as unknown as ExpressResponse,
        LOGO,
        "public, max-age=300",
      );
    });

    app.get("/private-logo", (req: express.Request, res: express.Response) => {
      Response.sendCachedFileResponse(
        req as unknown as ExpressRequest,
        res as unknown as ExpressResponse,
        LOGO,
        "private, max-age=300",
      );
    });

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
  });

  beforeEach(() => {
    jest.restoreAllMocks();

    getJestSpyOn(
      AccessTokenService,
      "getUserGlobalAccessPermission",
    ).mockResolvedValue(MEMBERS_PERMISSION);
    getJestSpyOn(UserService, "updateLastActive").mockResolvedValue(undefined);
    getJestSpyOn(ProjectService, "updateLastActive").mockResolvedValue(
      undefined,
    );
    getJestSpyOn(UserService, "isUserBlocked").mockResolvedValue(false);
    getJestSpyOn(UserService, "isUserMasterAdmin").mockResolvedValue(false);
    treatEverySessionAsLive();
  });

  // The member's session, in the cookie the dashboard sets on OneUptime's host.
  function memberSessionCookie(): string {
    const token: string = JSONWebToken.signUserLoginToken({
      tokenData: {
        userId: MEMBER_ID,
        email: new Email("member@example.com"),
        name: new Name("Member"),
        timezone: null,
        isMasterAdmin: false,
        isGlobalLogin: true,
        sessionId: ObjectID.generate(),
      },
      expiresInSeconds: 15 * 60,
    });

    return `user-token=${token}`;
  }

  function get(path: string): Promise<{
    status: number;
    headers: http.IncomingHttpHeaders;
  }> {
    return new Promise(
      (
        resolve: (value: {
          status: number;
          headers: http.IncomingHttpHeaders;
        }) => void,
        reject: (err: Error) => void,
      ) => {
        const request: http.ClientRequest = http.request(
          {
            host: "127.0.0.1",
            port: port,
            path: path,
            method: "GET",
            headers: {
              cookie: memberSessionCookie(),
              // As the status page app sends it: no project.
              tenantid: "",
              "accept-encoding": "gzip",
            },
          },
          (response: http.IncomingMessage) => {
            response.resume();
            response.on("end", () => {
              resolve({
                status: response.statusCode || 0,
                headers: response.headers,
              });
            });
          },
        );

        request.on("error", reject);
        request.end();
      },
    );
  }

  const ABOUT_THE_MEMBER: Array<string> = [
    "global-permissions",
    "global-permissions-hash",
    "project-permissions",
    "project-permissions-hash",
  ];

  function aboutTheMember(
    headers: http.IncomingHttpHeaders,
  ): Record<string, unknown> {
    const found: Record<string, unknown> = {};

    for (const name of ABOUT_THE_MEMBER) {
      if (headers[name] !== undefined) {
        found[name] = headers[name];
      }
    }

    return found;
  }

  test.each([
    ["a page's settings, overview or list", "/kept-for-everyone"],
    ["a page's logo", "/logo"],
  ])(
    "%s, which any cache may keep, carries none of the member's projects or permissions",
    async (_name: string, path: string) => {
      const answer: { status: number; headers: http.IncomingHttpHeaders } =
        await get(path);

      expect(answer.status).toBe(200);
      expect(answer.headers["cache-control"]).toMatch(/^public, /);
      expect(aboutTheMember(answer.headers)).toEqual({});
    },
  );

  test.each([
    ["kept by nobody", "/kept-by-nobody", NO_STORE],
    ["a private page's logo", "/private-logo", "private, max-age=300"],
  ])(
    "%s: the member's own browser is still told the hash of their snapshot - the middleware did set it",
    async (_name: string, path: string, cacheControl: string) => {
      const answer: { status: number; headers: http.IncomingHttpHeaders } =
        await get(path);

      expect(answer.status).toBe(200);
      expect(answer.headers["cache-control"]).toBe(cacheControl);
      // The hash of the member's own global snapshot, which names their project.
      expect(
        JSON.stringify(JSONFunctions.serialize(MEMBERS_PERMISSION)),
      ).toContain(MEMBERS_PROJECT_ID.toString());
      expect(answer.headers["global-permissions-hash"]).toBe(
        createHash("sha256")
          .update(
            JSON.stringify(JSONFunctions.serialize(MEMBERS_PERMISSION)),
            "utf8",
          )
          .digest("hex"),
      );
      // By its hash alone (#13705): the browser fetches the snapshot itself.
      expect(answer.headers["global-permissions"]).toBeUndefined();
    },
  );
});
