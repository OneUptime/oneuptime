import { afterAll, beforeAll, describe, expect, it } from "@jest/globals";
import express from "express";
import fs from "fs";
import http from "http";
import { AddressInfo } from "net";
import path from "path";
import {
  PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL,
  PUBLIC_STATUS_PAGE_CACHE_CONTROL,
} from "../../../Server/API/StatusPageAPI";
import NoStoreByDefault, {
  NO_STORE_BY_DEFAULT_HEADERS,
} from "../../../Server/Middleware/NoStoreByDefault";
import CorsMiddleware from "../../../Server/Utils/CorsMiddleware";
import PublicCacheHeaders from "../../../Server/Utils/PublicCacheHeaders";
import Response, {
  PreEncodedJsonPayload,
} from "../../../Server/Utils/Response";
import { setDefaultHeaders } from "../../../Server/Utils/StartServer";
import StatusPageAccessRulesUtil, {
  StatusPageAccessRules,
} from "../../../Server/Utils/StatusPage/StatusPageAccessRules";
import BadDataException from "../../../Types/Exception/BadDataException";
import PositiveNumber from "../../../Types/PositiveNumber";

/*
 * AN API ANSWER THAT SAYS NOTHING ABOUT CACHING IS KEPT BY NOTHING (#12732).
 *
 * Two apps answer the same routes, as StartServer starts every service: one
 * with NoStoreByDefault on /api, as StartServer mounts it, one without, as
 * before. A member's answers - a list, an item, a count, an error - said
 * nothing about caching, and now say no-store. Every answer that says what
 * may be kept, through the very helpers its route uses - a status page's
 * answer for everyone and its 304, an image, the badge, a calendar feed, a
 * header named in writeHead - is sent exactly as before, header for header.
 */

const NO_STORE: Record<string, string> = Object.fromEntries(
  NO_STORE_BY_DEFAULT_HEADERS.map(([name, value]: [string, string]) => {
    return [name.toLowerCase(), value];
  }),
);

// The caching headers an answer is compared by.
const CACHING_HEADERS: Array<string> = [
  "cache-control",
  "pragma",
  "expires",
  "etag",
  "vary",
];

const OPEN_PAGE: StatusPageAccessRules = {
  isArchived: false,
  isPublicStatusPage: true,
  ipWhitelist: "",
  enableMasterPassword: false,
  hasMasterPassword: false,
  requireSsoForLogin: false,
  privateUserSessionLengthInHours: undefined,
};

const PRIVATE_PAGE: StatusPageAccessRules = {
  ...OPEN_PAGE,
  isPublicStatusPage: false,
};

const PAYLOAD: PreEncodedJsonPayload = Response.encodeJsonPayload({
  status: "operational",
});

const IMAGE: {
  bytes: Buffer;
  fileType: string;
  name: string;
  etag: string;
} = {
  bytes: Buffer.from("not really a png"),
  fileType: "image/png",
  name: "logo.png",
  etag: '"an-image"',
};

type Handler = (req: express.Request, res: express.Response) => void;

// A member's answers: their routes say nothing about caching.
const MEMBER_ANSWERS: Record<string, Handler> = {
  "/api/monitor/get-list": (req: express.Request, res: express.Response) => {
    Response.sendJsonArrayResponse(
      req as never,
      res as never,
      [{ _id: "a-monitor", name: "Website" }],
      new PositiveNumber(1),
    );
  },
  "/api/monitor/get-item": (req: express.Request, res: express.Response) => {
    Response.sendJsonObjectResponse(req as never, res as never, {
      _id: "a-monitor",
      name: "Website",
    });
  },
  "/api/monitor/count": (req: express.Request, res: express.Response) => {
    Response.sendJsonObjectResponse(req as never, res as never, { count: 3 });
  },
  "/api/monitor/refused": (req: express.Request, res: express.Response) => {
    Response.sendErrorResponse(
      req as never,
      res as never,
      new BadDataException("Not this one."),
    );
  },
  "/api/monitor/as-text": (_req: express.Request, res: express.Response) => {
    res.status(200).send("a member's text");
  },
};

// Answers that say what may be kept, through the helpers their routes use.
const ANSWERS_THAT_SAY: Record<string, Handler> = {
  // A status page's overview, lists and settings, for a page open to everyone.
  "/api/status-page/open": (req: express.Request, res: express.Response) => {
    Response.sendCachedJsonResponse(req as never, res as never, PAYLOAD, {
      cacheControl: PUBLIC_STATUS_PAGE_CACHE_CONTROL,
    });
  },
  // ...and for any other page.
  "/api/status-page/restricted": (
    req: express.Request,
    res: express.Response,
  ) => {
    Response.sendCachedJsonResponse(req as never, res as never, PAYLOAD, {
      setNoCache: true,
    });
  },
  // A status page's or a public dashboard's image (serveStatusPageImage, DashboardAPI).
  "/api/status-page/logo-open": (
    req: express.Request,
    res: express.Response,
  ) => {
    Response.sendCachedFileResponse(
      req as never,
      res as never,
      IMAGE,
      StatusPageAccessRulesUtil.getImageCacheControl(OPEN_PAGE),
    );
  },
  "/api/status-page/logo-private": (
    req: express.Request,
    res: express.Response,
  ) => {
    Response.sendCachedFileResponse(
      req as never,
      res as never,
      IMAGE,
      StatusPageAccessRulesUtil.getImageCacheControl(PRIVATE_PAGE),
    );
  },
  // The embedded status badge, as StatusPageAPI sends it.
  "/api/status-page/badge": (_req: express.Request, res: express.Response) => {
    PublicCacheHeaders.setCacheControl(
      res as never,
      PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL,
    );
    res.setHeader("ETag", '"a-badge"');
    res.setHeader("Content-Type", "image/svg+xml");
    res.send("<svg></svg>");
  },
  // An on-call or maintenance calendar feed.
  "/api/on-call-calendar/user/a-token": (
    req: express.Request,
    res: express.Response,
  ) => {
    Response.sendCalendarResponse(req as never, res as never, {
      body: "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n",
      etag: "a-feed",
      lastModified: new Date("2026-12-01T00:00:00Z"),
    });
  },
  // A Cache-Control named in writeHead's own headers, as an object and as a list.
  "/api/writes-head": (_req: express.Request, res: express.Response) => {
    res.writeHead(200, {
      "Cache-Control": "public, max-age=60",
      "Content-Type": "text/plain",
    });
    res.end("kept a minute");
  },
  "/api/writes-head-list": (_req: express.Request, res: express.Response) => {
    res.writeHead(200, [
      "cache-control",
      "private, max-age=5",
      "content-type",
      "text/plain",
    ]);
    res.end("kept by one browser");
  },
};

// An answer outside /api: none of this one's.
const OUTSIDE_API: Record<string, Handler> = {
  "/docs/page": (_req: express.Request, res: express.Response) => {
    res.status(200).send("<p>a page</p>");
  },
};

interface Answer {
  status: number;
  headers: Record<string, string | undefined>;
}

const start: (
  withDefault: boolean,
) => Promise<{ server: http.Server; origin: string }> = async (
  withDefault: boolean,
): Promise<{ server: http.Server; origin: string }> => {
  const app: express.Express = express();

  app.use(CorsMiddleware);
  app.use(setDefaultHeaders);

  if (withDefault) {
    app.use("/api", NoStoreByDefault.middleware as never);
  }

  for (const [route, handler] of Object.entries({
    ...MEMBER_ANSWERS,
    ...ANSWERS_THAT_SAY,
    ...OUTSIDE_API,
  })) {
    app.get(route, handler);
  }

  const server: http.Server = http.createServer(app);

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    server,
    origin: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
  };
};

const ask: (
  origin: string,
  route: string,
  headers?: Record<string, string>,
) => Promise<Answer> = async (
  origin: string,
  route: string,
  headers: Record<string, string> = {},
): Promise<Answer> => {
  return await new Promise<Answer>(
    (resolve: (answer: Answer) => void, reject: (error: Error) => void) => {
      http
        .get(
          `${origin}${route}`,
          { headers, agent: false },
          (response: http.IncomingMessage) => {
            response.resume();
            response.on("end", () => {
              resolve({
                status: response.statusCode || 0,
                headers: Object.fromEntries(
                  CACHING_HEADERS.map((name: string) => {
                    const value: string | Array<string> | undefined =
                      response.headers[name];

                    return [
                      name,
                      Array.isArray(value) ? value.join(", ") : value,
                    ];
                  }),
                ),
              });
            });
          },
        )
        .on("error", reject);
    },
  );
};

let withDefault: { server: http.Server; origin: string };
let without: { server: http.Server; origin: string };

beforeAll(async () => {
  withDefault = await start(true);
  without = await start(false);
});

afterAll(async () => {
  for (const { server } of [withDefault, without]) {
    server.closeAllConnections();
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  }
});

describe("an API answer that says nothing about caching", () => {
  it.each(Object.keys(MEMBER_ANSWERS))(
    "%s: said nothing before, and says no-store now",
    async (route: string) => {
      const before: Answer = await ask(without.origin, route);
      const now: Answer = await ask(withDefault.origin, route);

      expect(before.headers["cache-control"]).toBeUndefined();
      expect(now.status).toBe(before.status);
      expect(now.headers).toMatchObject(NO_STORE);
    },
  );

  it("is sent as Response.setNoCacheHeaders sends an answer kept by nothing", () => {
    const headers: Record<string, string> = {};

    Response.setNoCacheHeaders({
      setHeader: (name: string, value: string): void => {
        headers[name.toLowerCase()] = value;
      },
    } as never);

    expect(headers).toEqual(NO_STORE);
  });
});

describe("an answer that says what may be kept", () => {
  it.each(Object.keys(ANSWERS_THAT_SAY))(
    "%s: sent exactly as before, header for header",
    async (route: string) => {
      const before: Answer = await ask(without.origin, route);
      const now: Answer = await ask(withDefault.origin, route);

      expect(before.headers["cache-control"]).toBeDefined();
      expect(now).toEqual(before);
    },
  );

  it("an open page's answer is public, with its ETag, and its 304 says the same", async () => {
    const open: Answer = await ask(withDefault.origin, "/api/status-page/open");
    const notModified: Answer = await ask(
      withDefault.origin,
      "/api/status-page/open",
      { "If-None-Match": PAYLOAD.etag },
    );

    expect(open.headers["cache-control"]).toBe(
      PUBLIC_STATUS_PAGE_CACHE_CONTROL,
    );
    expect(open.headers["etag"]).toBe(PAYLOAD.etag);
    expect(open.headers["pragma"]).toBeUndefined();
    expect(open.headers["expires"]).toBeUndefined();
    expect(notModified.status).toBe(304);
    expect(notModified).toEqual(
      await ask(without.origin, "/api/status-page/open", {
        "If-None-Match": PAYLOAD.etag,
      }),
    );
  });

  it("the badge and an open page's image stay public; a private page's image and a calendar feed stay private", async () => {
    expect(
      (await ask(withDefault.origin, "/api/status-page/badge")).headers[
        "cache-control"
      ],
    ).toBe(PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL);
    expect(
      (await ask(withDefault.origin, "/api/status-page/logo-open")).headers[
        "cache-control"
      ],
    ).toMatch(/^public, max-age=\d+$/);
    expect(
      (await ask(withDefault.origin, "/api/status-page/logo-private")).headers[
        "cache-control"
      ],
    ).toMatch(/^private, max-age=\d+$/);
    expect(
      (await ask(withDefault.origin, "/api/on-call-calendar/user/a-token"))
        .headers["cache-control"],
    ).toMatch(/^private, max-age=\d+$/);
  });
});

describe("outside /api", () => {
  it("an answer is left as its route sends it", async () => {
    expect(await ask(withDefault.origin, "/docs/page")).toEqual(
      await ask(without.origin, "/docs/page"),
    );
    expect(
      (await ask(withDefault.origin, "/docs/page")).headers["cache-control"],
    ).toBeUndefined();
  });
});

describe("every service", () => {
  it("StartServer mounts it on /api right after the default headers, ahead of every route", () => {
    const source: string = fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "..",
        "Server",
        "Utils",
        "StartServer.ts",
      ),
      "utf-8",
    );
    const defaults: number = source.indexOf("app.use(setDefaultHeaders);");
    const mount: number = source.indexOf(
      'app.use("/api", NoStoreByDefault.middleware);',
    );

    expect(defaults).toBeGreaterThan(0);
    expect(mount).toBeGreaterThan(defaults);
    // Nothing registered between the two.
    expect(
      source.slice(defaults, mount).match(/app\.(use|get|post)\(/g),
    ).toEqual(["app.use("]);
  });
});
