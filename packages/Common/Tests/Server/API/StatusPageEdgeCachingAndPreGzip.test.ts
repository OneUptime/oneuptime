import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import express from "express";
import http from "http";
import { AddressInfo } from "net";
import zlib from "zlib";
import StatusPageAPI, {
  PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL,
  PUBLIC_STATUS_PAGE_CACHE_CONTROL,
} from "../../../Server/API/StatusPageAPI";
import StatusPageOverviewCache, {
  StatusPageOverviewBase,
} from "../../../Server/Utils/StatusPage/StatusPageOverviewCache";
import Response, {
  PreEncodedJsonPayload,
} from "../../../Server/Utils/Response";
import CorsMiddleware from "../../../Server/Utils/CorsMiddleware";
import { setDefaultHeaders } from "../../../Server/Utils/StartServer";
import ObjectID from "../../../Types/ObjectID";

interface WireResult {
  status: number;
  headers: http.IncomingHttpHeaders;
  body: Buffer;
}

function httpRequest(
  baseUrl: string,
  path: string,
  headers: Record<string, string> = {},
  method: string = "GET",
): Promise<WireResult> {
  return new Promise<WireResult>(
    (
      resolve: (value: WireResult) => void,
      reject: (reason?: unknown) => void,
    ) => {
      const req: http.ClientRequest = http.request(
        `${baseUrl}${path}`,
        { method, headers },
        (res: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];
          res.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });
          res.on("end", () => {
            resolve({
              status: res.statusCode || 0,
              headers: res.headers,
              body: Buffer.concat(chunks),
            });
          });
          res.on("error", reject);
        },
      );
      req.on("error", reject);
      req.end();
    },
  );
}

describe("Pre-gzipped cached JSON responses & CORS header deduplication", () => {
  let server: http.Server;
  let baseUrl: string;
  const payload: PreEncodedJsonPayload = Response.encodeJsonPayload({
    status: "operational",
    resources: [{ name: "API", uptime: 99.99 }],
  });

  beforeAll(async () => {
    const app: express.Express = express();
    app.use(CorsMiddleware);
    app.use(setDefaultHeaders);

    app.get(
      "/public-json",
      (req: express.Request, res: express.Response): void => {
        Response.sendCachedJsonResponse(req as never, res as never, payload, {
          cacheControl: PUBLIC_STATUS_PAGE_CACHE_CONTROL,
        });
      },
    );

    app.get(
      "/private-json",
      (req: express.Request, res: express.Response): void => {
        Response.sendCachedJsonResponse(req as never, res as never, payload, {
          setNoCache: true,
        });
      },
    );

    server = http.createServer(app);
    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  });

  it("serves pre-gzipped bytes with public Cache-Control, Vary, strong ETag, and 304 Not Modified", async () => {
    const gzipped: WireResult = await httpRequest(baseUrl, "/public-json", {
      "Accept-Encoding": "gzip",
    });

    expect(gzipped.status).toBe(200);
    expect(gzipped.headers["content-encoding"]).toBe("gzip");
    expect(gzipped.headers["cache-control"]).toBe(
      PUBLIC_STATUS_PAGE_CACHE_CONTROL,
    );
    expect(gzipped.headers["etag"]).toBe(payload.etag);
    expect(String(gzipped.headers["vary"] || "").toLowerCase()).toContain(
      "accept-encoding",
    );
    expect(gzipped.body.equals(payload.gzip)).toBe(true);
    expect(JSON.parse(zlib.gunzipSync(gzipped.body).toString("utf8"))).toEqual({
      status: "operational",
      resources: [{ name: "API", uptime: 99.99 }],
    });

    // Non-gzip client receives pre-serialized raw buffer directly.
    const plain: WireResult = await httpRequest(baseUrl, "/public-json", {
      "Accept-Encoding": "identity",
    });
    expect(plain.status).toBe(200);
    expect(plain.headers["content-encoding"]).toBeUndefined();
    expect(plain.body.equals(payload.raw)).toBe(true);

    // Conditional request with matching ETag returns 304 Not Modified.
    const notModified: WireResult = await httpRequest(baseUrl, "/public-json", {
      "Accept-Encoding": "gzip",
      "If-None-Match": payload.etag,
    });
    expect(notModified.status).toBe(304);
    expect(notModified.body.length).toBe(0);
  });

  it("enforces no-store and omits ETag for private/restricted payloads", async () => {
    const res: WireResult = await httpRequest(baseUrl, "/private-json", {
      "Accept-Encoding": "gzip",
      "If-None-Match": payload.etag,
    });

    expect(res.status).toBe(200);
    expect(String(res.headers["cache-control"] || "")).toContain("no-store");
    expect(res.headers["etag"]).toBeUndefined();
  });

  it("deduplicates redundant preflight CORS headers when CorsMiddleware already handled CORS", async () => {
    const res: WireResult = await httpRequest(baseUrl, "/public-json", {
      Origin: "https://customer.example.com",
    });

    expect(res.headers["access-control-allow-origin"]).toBe("*");
    /*
     * Never beside a wildcard origin, which browsers refuse to pair it with:
     * sent with every response, it would make any origin reflected later a
     * credentialed cross-origin read (#13821).
     */
    expect(res.headers["access-control-allow-credentials"]).toBeUndefined();
    expect(res.headers["access-control-expose-headers"]).toBeDefined();
    expect(res.headers["x-content-type-options"]).toBe("nosniff");
    // Preflight-only headers are not redundantly emitted on normal GET responses.
    expect(res.headers["access-control-allow-methods"]).toBeUndefined();
    expect(res.headers["access-control-allow-headers"]).toBeUndefined();
    expect(res.headers["access-control-max-age"]).toBeUndefined();

    // OPTIONS preflight is still answered by CorsMiddleware with full preflight headers.
    const preflight: WireResult = await httpRequest(
      baseUrl,
      "/public-json",
      {
        Origin: "https://customer.example.com",
        "Access-Control-Request-Method": "POST",
        "Access-Control-Request-Headers": "content-type, x-oneuptime-token",
      },
      "OPTIONS",
    );
    expect(preflight.status).toBe(204);
    expect(preflight.headers["access-control-max-age"]).toBe("86400");
    expect(
      preflight.headers["access-control-allow-credentials"],
    ).toBeUndefined();
    expect(preflight.headers["access-control-allow-headers"]).toContain(
      "x-oneuptime-token",
    );
  });
});

describe("StatusPageOverviewCache stale-while-revalidate & pre-encoded payloads", () => {
  beforeEach(() => {
    StatusPageOverviewCache.clear();
  });

  afterEach(() => {
    StatusPageOverviewCache.clear();
    jest.restoreAllMocks();
  });

  it("serves stale pre-encoded overview immediately during soft-TTL window while refreshing once in background", async () => {
    const pageId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = ObjectID.generate();
    let now: number = 1_700_000_000_000;
    jest.spyOn(Date, "now").mockImplementation(() => {
      return now;
    });

    let buildCount: number = 0;
    let releaseBackgroundBuild: (() => void) | null = null;
    const buildOverviewBase: () => Promise<{
      response: Record<string, unknown>;
      uptimeHistory: {
        monitorIds: Array<ObjectID>;
        monitorGroups: Array<{
          monitorGroupId: ObjectID;
          monitorIds: Array<ObjectID>;
        }>;
        rankedMonitorStatusIds: Array<string>;
        startDate: Date;
        endDate: Date;
      };
    }> = async () => {
      buildCount++;
      const version: number = buildCount;
      if (version === 2) {
        await new Promise<void>((resolve: () => void) => {
          releaseBackgroundBuild = resolve;
        });
      }
      return {
        response: {
          statusPageName: `Acme v${version}`,
          overallStatus: { name: "Operational" },
          statusPageResources: [],
          resourceGroups: [],
          activeIncidents: [],
          activeEpisodes: [],
          activeAnnouncements: [],
          upcomingMaintenances: [],
        },
        uptimeHistory: {
          monitorIds: [],
          monitorGroups: [],
          rankedMonitorStatusIds: [],
          startDate: new Date(now - 86_400_000),
          endDate: new Date(now),
        },
      };
    };

    const readProjectId: () => Promise<ObjectID | null> = async () => {
      return projectId;
    };

    const fetchEncoded: () => Promise<PreEncodedJsonPayload> =
      async (): Promise<PreEncodedJsonPayload> => {
        const overview: StatusPageOverviewBase =
          await StatusPageOverviewCache.getOrBuild<StatusPageOverviewBase>({
            statusPageId: pageId,
            readProjectId,
            build:
              buildOverviewBase as unknown as () => Promise<StatusPageOverviewBase>,
          });

        return await StatusPageOverviewCache.getOrBuildEncodedOverviewInZone({
          overview,
          timezone: "UTC",
          build: async () => {
            return { json: {}, cutIn: "UTC" };
          },
        });
      };

    // Cold build (t = 0)
    const first: PreEncodedJsonPayload = await fetchEncoded();
    expect(first.jsonObject["statusPageName"]).toBe("Acme v1");
    expect(first.gzip.length).toBeGreaterThan(0);
    expect(first.etag).toMatch(/^"[0-9a-f]{32}"$/);
    expect(buildCount).toBe(1);

    // Advance into soft-TTL SWR window (13s into 15s TTL).
    now += 13_000;

    // Concurrent hits in SWR window return v1 immediately and trigger ONLY ONE background refresh.
    const [staleA, staleB]: [PreEncodedJsonPayload, PreEncodedJsonPayload] =
      await Promise.all([fetchEncoded(), fetchEncoded()]);

    expect(staleA.jsonObject["statusPageName"]).toBe("Acme v1");
    expect(staleB.jsonObject["statusPageName"]).toBe("Acme v1");
    expect(staleA.gzip).toBe(first.gzip);
    expect(buildCount).toBe(2);
    expect(releaseBackgroundBuild).not.toBeNull();

    // Complete background refresh.
    releaseBackgroundBuild!();
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });

    // Next request receives freshly refreshed v2 with a different ETag.
    const refreshed: PreEncodedJsonPayload = await fetchEncoded();
    expect(refreshed.jsonObject["statusPageName"]).toBe("Acme v2");
    expect(refreshed.etag).not.toBe(first.etag);
    expect(buildCount).toBe(2);
  });

  it("exposes expected public Cache-Control constants for status pages and badges", () => {
    expect(PUBLIC_STATUS_PAGE_CACHE_CONTROL).toBe(
      "public, max-age=10, s-maxage=15, stale-while-revalidate=15",
    );
    expect(PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL).toBe(
      "public, max-age=30, s-maxage=60, stale-while-revalidate=120",
    );
    expect(typeof StatusPageAPI.getSeoByIdOrDomain).toBe("function");
    expect(typeof StatusPageAPI.getRssShownLists).toBe("function");
    expect(typeof StatusPageAPI.getCachedPublicRssXml).toBe("function");
  });
});
