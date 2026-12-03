import DocsFeatureSet from "../../../FeatureSet/Docs/Index";
import DocsFeedback, {
  DocsFeedbackMode,
} from "../../../FeatureSet/Docs/Utils/DocsFeedback";
import DocsPageCache, {
  DOCS_PAGE_PER_READER_CACHE_CONTROL,
  DOCS_PAGE_SHARED_CACHE_CONTROL,
} from "../../../FeatureSet/Docs/Utils/DocsPageCache";
import DocsRender from "../../../FeatureSet/Docs/Utils/Render";
import DocsSearchReport from "../../../FeatureSet/Docs/Utils/DocsSearchReport";
import { RawAnswer, rawRequest, textOf } from "../../Utils/RawHttp";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import DocsSiteLinksStore from "Common/Server/Utils/HelpAndSupport/DocsSiteLinksStore";
import LocalFile from "Common/Server/Utils/LocalFile";
import {
  ChatKind,
  DocsSiteLinks,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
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
import type { SpyInstance } from "jest-mock";
import { AddressInfo } from "net";
import { createServer, Server } from "http";
import path from "path";

/*
 * A DOCS PAGE IS RENDERED ONCE (#12397), through the docs' real routes,
 * views and pages.
 *
 * Every view of a docs page read its Markdown from disk again, parsed it
 * and rendered the layout with the whole localized nav, and was sent with
 * nothing that let a browser or a CDN keep it. Each process now keeps the
 * page it rendered, for what it was drawn with besides its address (the
 * Help and Support links, where feedback goes, whether a search that finds
 * nothing is reported), and sends it with an ETag.
 */

jest.mock("../../../FeatureSet/Docs/Utils/Config", () => {
  const nodePath: typeof path = jest.requireActual("path") as typeof path;
  const root: string = nodePath.resolve(__dirname, "../../../FeatureSet/Docs");

  return {
    ContentPath: nodePath.join(root, "Content"),
    StaticPath: nodePath.join(root, "Static"),
    ViewsPath: nodePath.join(root, "Views"),
  };
});

const PAGE: string = "/docs/en/introduction/getting-started";

let server: Server;
let origin: string;

beforeAll(async () => {
  const app: ExpressApplication = Express.getExpressApp();
  app.set("view engine", "ejs");
  // As the App's server sets it (StartServer.ts): no weak ETag of Express's own.
  app.set("etag", false);
  await DocsFeatureSet.init();
  server = createServer(app);
  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterAll(async () => {
  if (!server) {
    return;
  }

  // fetch keeps its connections open for reuse; close them with the server.
  server.closeAllConnections();
  await new Promise<void>(
    (resolve: () => void, reject: (error: Error) => void) => {
      server.close((error?: Error) => {
        return error ? reject(error) : resolve();
      });
    },
  );
});

interface Spies {
  read: SpyInstance<typeof LocalFile.read>;
  exists: SpyInstance<typeof LocalFile.doesFileExist>;
  render: SpyInstance<typeof DocsRender.render>;
}

let spies: Spies;

beforeEach(() => {
  DocsPageCache.clear();
  DocsSiteLinksStore.useReader(null);
  spies = {
    read: jest.spyOn(LocalFile, "read"),
    exists: jest.spyOn(LocalFile, "doesFileExist"),
    render: jest.spyOn(DocsRender, "render"),
  };
});

afterEach(() => {
  jest.restoreAllMocks();
  DocsSiteLinksStore.useReader(null);
});

// How many times the page's file was read and its Markdown rendered.
const work: () => { reads: number; probes: number; renders: number } = (): {
  reads: number;
  probes: number;
  renders: number;
} => {
  return {
    reads: spies.read.mock.calls.length,
    probes: spies.exists.mock.calls.length,
    renders: spies.render.mock.calls.length,
  };
};

const forgetWork: () => void = (): void => {
  spies.read.mockClear();
  spies.exists.mockClear();
  spies.render.mockClear();
};

interface Answer {
  status: number;
  body: string;
  etag: string | null;
  cacheControl: string | null;
}

const view: (
  address: string,
  headers?: Record<string, string>,
) => Promise<Answer> = async (
  address: string,
  headers: Record<string, string> = {},
): Promise<Answer> => {
  const response: globalThis.Response = await fetch(`${origin}${address}`, {
    headers: headers,
  });

  return {
    status: response.status,
    body: await response.text(),
    etag: response.headers.get("etag"),
    cacheControl: response.headers.get("cache-control"),
  };
};

const linksWith: (links: Partial<DocsSiteLinks>) => void = (
  links: Partial<DocsSiteLinks>,
): void => {
  DocsSiteLinksStore.useReader(async (): Promise<DocsSiteLinks> => {
    return {
      isGitHubShown: true,
      chat: null,
      supportUrl: null,
      ...links,
    };
  });
};

describe("a docs page viewed again", () => {
  it("reads no file and renders nothing, and is the same page with the same ETag", async () => {
    const first: Answer = await view(PAGE);

    expect(first.status).toBe(200);
    // fetch takes gzip, and the page is sent gzipped, as it was kept.
    expect(first.etag).toMatch(/^"[A-Za-z0-9_-]{32}-gzip"$/);
    expect(work().reads).toBeGreaterThan(0);
    expect(work().renders).toBe(1);

    forgetWork();

    const second: Answer = await view(PAGE);

    expect(second.status).toBe(200);
    expect(second.body).toBe(first.body);
    expect(second.etag).toBe(first.etag);
    expect(work()).toEqual({ reads: 0, probes: 0, renders: 0 });
  });

  it("anyone may keep it five minutes, and a day stale while a fresh copy is fetched", async () => {
    expect((await view(PAGE)).cacheControl).toBe(
      DOCS_PAGE_SHARED_CACHE_CONTROL,
    );
    expect((await view(PAGE)).cacheControl).toBe(
      DOCS_PAGE_SHARED_CACHE_CONTROL,
    );
  });

  it("is answered 304, with nothing in its body, to a browser whose copy it is", async () => {
    const first: Answer = await view(PAGE);

    for (const ifNoneMatch of [
      first.etag as string,
      `W/${first.etag as string}`,
      `"another", ${first.etag as string}`,
    ]) {
      /*
       * As a browser asks when its copy is five minutes old. fetch would
       * otherwise add `Cache-Control: no-cache` to a conditional request,
       * which asks for the page anew (below).
       */
      const again: Answer = await view(PAGE, {
        "If-None-Match": ifNoneMatch,
        "Cache-Control": "max-age=0",
      });

      expect({ ifNoneMatch, ...again }).toEqual({
        ifNoneMatch,
        status: 304,
        body: "",
        etag: first.etag,
        cacheControl: DOCS_PAGE_SHARED_CACHE_CONTROL,
      });
    }

    const changed: Answer = await view(PAGE, {
      "If-None-Match": '"another"',
      "Cache-Control": "max-age=0",
    });

    expect(changed.status).toBe(200);
    expect(changed.body).toBe(first.body);

    // A hard reload asks for the page anew, and gets it whole.
    const reloaded: Answer = await view(PAGE, {
      "If-None-Match": first.etag as string,
      "Cache-Control": "no-cache",
    });

    expect(reloaded.status).toBe(200);
    expect(reloaded.body).toBe(first.body);
  });

  it("is the same page in any case and with any query, kept once, naming its own address", async () => {
    const first: Answer = await view(PAGE);

    forgetWork();

    const other: Answer = await view(
      "/docs/en/Introduction/Getting-Started?from=page-cache-check",
    );

    expect(other.status).toBe(200);
    expect(other.etag).toBe(first.etag);
    expect(work()).toEqual({ reads: 0, probes: 0, renders: 0 });
    expect(other.body).toContain(`data-current-path="${PAGE}"`);
    expect(other.body).not.toContain("page-cache-check");
    expect(other.body).not.toContain(
      'data-current-path="/docs/en/Introduction',
    );
  });

  it("is a page of its own in each language", async () => {
    const english: Answer = await view(PAGE);

    forgetWork();

    const german: Answer = await view("/docs/de/introduction/getting-started");

    expect(german.status).toBe(200);
    expect(german.etag).not.toBe(english.etag);
    expect(work().renders).toBe(1);
  });

  it("is kept gzipped: sent as it was gzipped to a reader that takes gzip, and as its HTML to one that does not", async () => {
    const gzipped: RawAnswer = await rawRequest(origin, PAGE, {
      headers: { "accept-encoding": "gzip, deflate, br, zstd" },
    });
    const asHtml: RawAnswer = await rawRequest(origin, PAGE);

    expect(gzipped.status).toBe(200);
    expect(gzipped.headers["content-encoding"]).toBe("gzip");
    expect(asHtml.status).toBe(200);
    expect(asHtml.headers["content-encoding"]).toBeUndefined();
    expect(textOf(gzipped)).toBe(textOf(asHtml));
    expect(asHtml.headers["etag"]).toBe(
      String(gzipped.headers["etag"]).replace(/-gzip"$/, '"'),
    );

    for (const answer of [gzipped, asHtml]) {
      expect(String(answer.headers["vary"]).toLowerCase()).toContain(
        "accept-encoding",
      );
    }

    // Rendered once, and what is kept is the gzip: a fraction of the page.
    expect(work().renders).toBe(1);
    expect(DocsPageCache.size()).toEqual({
      entries: 1,
      bytes: gzipped.bytes.length + 32 * 2,
    });
    expect(gzipped.bytes.length).toBeLessThan(asHtml.bytes.length / 3);
  });
});

describe("what a page is drawn with besides its address", () => {
  it("a change to the server's Help and Support links shows on the next view", async () => {
    linksWith({ supportUrl: "https://help.acme.example/first" });

    const first: Answer = await view(PAGE);

    expect(first.body).toContain("https://help.acme.example/first");

    linksWith({ supportUrl: "https://help.acme.example/second" });
    forgetWork();

    const second: Answer = await view(PAGE);

    expect(second.body).toContain("https://help.acme.example/second");
    expect(second.body).not.toContain("https://help.acme.example/first");
    expect(second.etag).not.toBe(first.etag);
    expect(work().renders).toBe(1);
  });

  it("a change to where 'Was this page helpful?' answers go shows on the next view", async () => {
    jest
      .spyOn(DocsFeedback, "getMode")
      .mockResolvedValue(DocsFeedbackMode.Keep);

    const kept: Answer = await view(PAGE);

    jest
      .spyOn(DocsFeedback, "getMode")
      .mockResolvedValue(DocsFeedbackMode.Local);
    forgetWork();

    const local: Answer = await view(PAGE);

    expect(local.etag).not.toBe(kept.etag);
    expect(work().renders).toBe(1);
  });

  it("whether a search that finds nothing is reported shows on the next view", async () => {
    jest.spyOn(DocsSearchReport, "isReported").mockReturnValue(false);

    const off: Answer = await view(PAGE);

    expect(off.body).toContain('data-search-report="off"');

    jest.spyOn(DocsSearchReport, "isReported").mockReturnValue(true);
    forgetWork();

    const sent: Answer = await view(PAGE);

    expect(sent.body).toContain('data-search-report="send"');
    expect(work().renders).toBe(1);
  });

  it("a page drawn for a reader who gets the server's own chat link is kept only by that reader's browser", async () => {
    linksWith({
      chat: {
        url: "https://chat.acme.example/support",
        kind: ChatKind.Other,
        isOneUptime: false,
      },
    });

    expect((await view(PAGE)).cacheControl).toBe(
      DOCS_PAGE_PER_READER_CACHE_CONTROL,
    );
    // Kept, and still only for that reader's browser.
    expect((await view(PAGE)).cacheControl).toBe(
      DOCS_PAGE_PER_READER_CACHE_CONTROL,
    );

    // OneUptime's own chat, which every reader gets, may be kept by anyone.
    linksWith({
      chat: {
        url: "https://oneuptime.com/chat",
        kind: ChatKind.Other,
        isOneUptime: true,
      },
    });

    expect((await view(PAGE)).cacheControl).toBe(
      DOCS_PAGE_SHARED_CACHE_CONTROL,
    );
  });
});

describe("a page the docs do not have", () => {
  it("is looked for on each view, and kept by nobody", async () => {
    const address: string = "/docs/en/introduction/no-such-page";

    expect((await view(address)).status).toBe(404);

    forgetWork();

    const again: Answer = await view(address);

    expect(again.status).toBe(404);
    expect(again.etag).toBeNull();
    expect(again.cacheControl).toBeNull();
    expect(work().probes).toBeGreaterThan(0);
  });
});
