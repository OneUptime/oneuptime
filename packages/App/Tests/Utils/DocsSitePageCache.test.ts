import DocsSitePageCache, {
  DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL,
  DOCS_SITE_PAGE_SHARED_CACHE_CONTROL,
  KeptPage,
  etagOf,
  isDrawnForItsReader,
} from "../../Utils/DocsSitePageCache";
import { RawAnswer, rawRequest, textOf } from "./RawHttp";
import {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  createExpressApp,
} from "Common/Server/Utils/Express";
import {
  ChatKind,
  DocsSiteLinks,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "@jest/globals";
import crypto from "crypto";
import { AddressInfo } from "net";
import { createServer, Server } from "http";
import zlib from "zlib";

/*
 * A PAGE OF THE DOCS SITE IS KEPT GZIPPED (#12397): rendered once, gzipped
 * once, sent as those bytes to a reader that takes gzip and as its HTML to
 * one that does not, with an ETag for each, and 304 for a browser whose
 * copy it is.
 */

const MAX_PAGE_BYTES: number = 64 * 1024;

const cache: DocsSitePageCache = new DocsSitePageCache({
  maxBytes: 1024 * 1024,
  maxPageBytes: MAX_PAGE_BYTES,
});

// A page as the docs draw one: long, and much the same from line to line.
const pageFor: (name: string) => string = (name: string): string => {
  return `<!doctype html><html lang="en"><body><nav>${'<a href="/docs/en/a">A page of the docs</a>'.repeat(2000)}</nav><main>${name}</main></body></html>`;
};

// A page no gzip makes small: bigger, gzipped, than the largest page kept.
const UNCOMPRESSIBLE: string = `<!doctype html><p>${crypto.randomBytes(96 * 1024).toString("hex")}</p>`;

let renders: number = 0;
let helpLinks: DocsSiteLinks | null = null;

// A route as the docs' and the reference's: the kept page, or one rendered and kept.
const buildApp: () => ExpressApplication = (): ExpressApplication => {
  const app: ExpressApplication = createExpressApp();
  // As the App's server sets it (StartServer.ts): no weak ETag of Express's own.
  app.set("etag", false);

  app.get(
    "/page/:name",
    async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      try {
        const name: string = req.params["name"] || "";
        const kept: KeptPage | undefined = cache.get(name);

        if (kept) {
          return await cache.send(req, res, kept);
        }

        renders++;

        return await cache.send(
          req,
          res,
          await cache.keep({
            key: name,
            html: name === "uncompressible" ? UNCOMPRESSIBLE : pageFor(name),
            helpLinks: helpLinks,
          }),
        );
      } catch (error) {
        return next(error);
      }
    },
  );

  return app;
};

let server: Server;
let origin: string;

beforeAll(async () => {
  server = createServer(buildApp());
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
  cache.clear();
  renders = 0;
  helpLinks = null;
});

const GZIP_READER: Record<string, string> = {
  "accept-encoding": "gzip, deflate, br, zstd",
};

const view: (
  address: string,
  headers?: Record<string, string>,
  method?: string,
) => Promise<RawAnswer> = (
  address: string,
  headers: Record<string, string> = {},
  method: string = "GET",
): Promise<RawAnswer> => {
  return rawRequest(origin, address, { headers: headers, method: method });
};

const varyOf: (answer: RawAnswer) => string = (answer: RawAnswer): string => {
  return String(answer.headers["vary"] || "").toLowerCase();
};

describe("a reader that takes gzip", () => {
  it("is sent the page as it was gzipped once, saying so, with the gzipped page's ETag", async () => {
    const answer: RawAnswer = await view("/page/monitor", GZIP_READER);

    expect(answer.status).toBe(200);
    expect(answer.headers["content-encoding"]).toBe("gzip");
    expect(answer.headers["content-type"]).toBe("text/html; charset=utf-8");
    expect(Number(answer.headers["content-length"])).toBe(answer.bytes.length);
    expect(zlib.gunzipSync(answer.bytes).toString("utf8")).toBe(
      pageFor("monitor"),
    );
    expect(answer.headers["etag"]).toMatch(/^"[A-Za-z0-9_-]{32}-gzip"$/);
    expect(varyOf(answer)).toContain("accept-encoding");
  });

  it.each([
    ["gzip"],
    ["x-gzip"],
    ["*"],
    ["br;q=1, gzip;q=0.5"],
    ["identity;q=0.5, gzip"],
  ])("as one that says %s", async (acceptEncoding: string) => {
    const answer: RawAnswer = await view("/page/monitor", {
      "accept-encoding": acceptEncoding,
    });

    expect(answer.headers["content-encoding"]).toBe("gzip");
    expect(textOf(answer)).toBe(pageFor("monitor"));
  });
});

describe("a reader that takes no gzip", () => {
  it.each([
    ["names no encoding", {}],
    ["takes the page as it is", { "accept-encoding": "identity" }],
    ["refuses gzip", { "accept-encoding": "gzip;q=0, deflate" }],
    ["takes brotli alone", { "accept-encoding": "br" }],
    [
      "weighs the page as it is above gzip",
      { "accept-encoding": "identity, gzip;q=0.5" },
    ],
  ])(
    "one that %s gets the page's HTML, with the HTML's ETag",
    async (_name: string, headers: Record<string, string>) => {
      const gzipped: RawAnswer = await view("/page/monitor", GZIP_READER);
      const answer: RawAnswer = await view("/page/monitor", headers);

      expect(answer.status).toBe(200);
      expect(answer.headers["content-encoding"]).toBeUndefined();
      expect(answer.bytes.toString("utf8")).toBe(pageFor("monitor"));
      expect(Number(answer.headers["content-length"])).toBe(
        Buffer.byteLength(pageFor("monitor")),
      );
      expect(answer.headers["etag"]).toBe(
        String(gzipped.headers["etag"]).replace(/-gzip"$/, '"'),
      );
      expect(varyOf(answer)).toContain("accept-encoding");
    },
  );
});

describe("a page viewed again", () => {
  it("is rendered once and kept, gzipped", async () => {
    const first: RawAnswer = await view("/page/monitor", GZIP_READER);
    const second: RawAnswer = await view("/page/monitor", GZIP_READER);
    const asHtml: RawAnswer = await view("/page/monitor");

    expect(renders).toBe(1);
    expect(second.bytes.equals(first.bytes)).toBe(true);
    expect(second.headers["etag"]).toBe(first.headers["etag"]);
    expect(textOf(asHtml)).toBe(pageFor("monitor"));

    // What is kept is the gzip, a fraction of the page.
    const kept: { entries: number; bytes: number } = cache.size();

    expect(kept.entries).toBe(1);
    expect(kept.bytes).toBe(first.bytes.length + 32 * 2);
    expect(kept.bytes).toBeLessThan(Buffer.byteLength(pageFor("monitor")) / 10);
  });

  it("is a page of its own for each key", async () => {
    const monitor: RawAnswer = await view("/page/monitor", GZIP_READER);
    const incident: RawAnswer = await view("/page/incident", GZIP_READER);

    expect(renders).toBe(2);
    expect(incident.headers["etag"]).not.toBe(monitor.headers["etag"]);
    expect(textOf(incident)).toBe(pageFor("incident"));
  });

  it("has the same ETag when the same HTML is kept again", async () => {
    const first: RawAnswer = await view("/page/monitor", GZIP_READER);

    cache.clear();

    const again: RawAnswer = await view("/page/monitor", GZIP_READER);

    expect(renders).toBe(2);
    expect(again.headers["etag"]).toBe(first.headers["etag"]);
  });

  it("is sent, and not kept, when it is bigger gzipped than the largest page kept", async () => {
    const first: RawAnswer = await view("/page/uncompressible", GZIP_READER);

    expect(first.status).toBe(200);
    expect(first.bytes.length).toBeGreaterThan(MAX_PAGE_BYTES);
    expect(textOf(first)).toBe(UNCOMPRESSIBLE);

    await view("/page/uncompressible", GZIP_READER);

    expect(renders).toBe(2);
    expect(cache.size().entries).toBe(0);
  });

  it("asked for with HEAD, has its headers and no body", async () => {
    const page: RawAnswer = await view("/page/monitor", GZIP_READER);
    const head: RawAnswer = await view("/page/monitor", GZIP_READER, "HEAD");

    expect(head.status).toBe(200);
    expect(head.bytes.length).toBe(0);
    expect(head.headers["content-encoding"]).toBe("gzip");
    expect(head.headers["etag"]).toBe(page.headers["etag"]);
    expect(Number(head.headers["content-length"])).toBe(page.bytes.length);
  });
});

describe("a browser whose copy it is", () => {
  it("gets 304, with nothing in its body, for the ETag of what it would be sent", async () => {
    const gzipped: RawAnswer = await view("/page/monitor", GZIP_READER);
    const asHtml: RawAnswer = await view("/page/monitor");
    const gzipEtag: string = String(gzipped.headers["etag"]);
    const htmlEtag: string = String(asHtml.headers["etag"]);

    for (const [headers, etag] of [
      [{ ...GZIP_READER, "if-none-match": gzipEtag }, gzipEtag],
      [{ ...GZIP_READER, "if-none-match": `W/${gzipEtag}` }, gzipEtag],
      [{ ...GZIP_READER, "if-none-match": `"another", ${gzipEtag}` }, gzipEtag],
      [{ "if-none-match": htmlEtag }, htmlEtag],
    ] as Array<[Record<string, string>, string]>) {
      const again: RawAnswer = await view("/page/monitor", headers);

      expect({ headers, status: again.status }).toEqual({
        headers,
        status: 304,
      });
      expect(again.bytes.length).toBe(0);
      expect(again.headers["etag"]).toBe(etag);
      expect(again.headers["cache-control"]).toBe(
        DOCS_SITE_PAGE_SHARED_CACHE_CONTROL,
      );
      expect(varyOf(again)).toContain("accept-encoding");
    }
  });

  it("gets the page whole for another ETag, for the other encoding's, and on a hard reload", async () => {
    const gzipped: RawAnswer = await view("/page/monitor", GZIP_READER);
    const asHtml: RawAnswer = await view("/page/monitor");

    for (const headers of [
      { ...GZIP_READER, "if-none-match": '"another"' },
      // The HTML's ETag names other bytes than the gzip it would be sent.
      { ...GZIP_READER, "if-none-match": String(asHtml.headers["etag"]) },
      { "if-none-match": String(gzipped.headers["etag"]) },
      {
        ...GZIP_READER,
        "if-none-match": String(gzipped.headers["etag"]),
        "cache-control": "no-cache",
      },
    ]) {
      const again: RawAnswer = await view("/page/monitor", headers);

      expect({ headers, status: again.status }).toEqual({
        headers,
        status: 200,
      });
      expect(textOf(again)).toBe(pageFor("monitor"));
    }
  });
});

describe("who may keep it", () => {
  const ownChat: DocsSiteLinks = {
    isGitHubShown: true,
    chat: {
      url: "https://chat.acme.example/support",
      kind: ChatKind.Other,
      isOneUptime: false,
    },
    supportUrl: null,
  };

  it("anyone, for five minutes, then a day stale while a fresh copy is fetched", async () => {
    expect(
      (await view("/page/monitor", GZIP_READER)).headers["cache-control"],
    ).toBe(DOCS_SITE_PAGE_SHARED_CACHE_CONTROL);
    expect(DOCS_SITE_PAGE_SHARED_CACHE_CONTROL).toBe(
      "public, max-age=300, stale-while-revalidate=86400",
    );
  });

  it("only its reader's browser, asking each time, when it shows the server's own chat", async () => {
    helpLinks = ownChat;

    const first: RawAnswer = await view("/page/monitor", GZIP_READER);
    const kept: RawAnswer = await view("/page/monitor");

    expect(first.headers["cache-control"]).toBe(
      DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL,
    );
    expect(kept.headers["cache-control"]).toBe(
      DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL,
    );
    expect(DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL).toBe("private, no-cache");
  });

  it.each([
    ["no links", null, false],
    ["no chat", { isGitHubShown: true, chat: null, supportUrl: null }, false],
    [
      "OneUptime's chat",
      {
        isGitHubShown: true,
        chat: {
          url: "https://oneuptime.com/chat",
          kind: ChatKind.Slack,
          isOneUptime: true,
        },
        supportUrl: null,
      },
      false,
    ],
    ["the server's own chat", ownChat, true],
  ])(
    "a page drawn with %s is drawn for its reader: %s",
    (_name: string, links: DocsSiteLinks | null, expected: boolean) => {
      expect(isDrawnForItsReader(links)).toBe(expected);
    },
  );
});

describe("the ETag", () => {
  it("is the HTML's hash, and the gzipped page's says it is gzipped", () => {
    const page: KeptPage = {
      gzip: Buffer.from(""),
      hash: "abc",
      isShared: true,
    };

    expect(etagOf(page, false)).toBe('"abc"');
    expect(etagOf(page, true)).toBe('"abc-gzip"');
  });
});
