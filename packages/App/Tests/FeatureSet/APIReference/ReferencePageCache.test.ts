import APIReferenceFeatureSet from "../../../FeatureSet/APIReference/Index";
import DataTypeDetailServiceHandler from "../../../FeatureSet/APIReference/Service/DataTypeDetail";
import IntroductionServiceHandler from "../../../FeatureSet/APIReference/Service/Introduction";
import ModelServiceHandler from "../../../FeatureSet/APIReference/Service/Model";
import PageNotFoundServiceHandler from "../../../FeatureSet/APIReference/Service/PageNotFound";
import CodeExampleGenerator from "../../../FeatureSet/APIReference/Utils/CodeExampleGenerator";
import { getExampleObjectId } from "../../../FeatureSet/APIReference/Utils/ExampleObjectIds";
import ReferencePageCache from "../../../FeatureSet/APIReference/Utils/ReferencePageCache";
import {
  DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL,
  DOCS_SITE_PAGE_SHARED_CACHE_CONTROL,
} from "../../../Utils/DocsSitePageCache";
import { RawAnswer, rawRequest, textOf } from "../../Utils/RawHttp";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import DocsSiteLinksStore from "Common/Server/Utils/HelpAndSupport/DocsSiteLinksStore";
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
import type * as Path from "path";

/*
 * AN API REFERENCE PAGE IS RENDERED ONCE (#12397), through the reference's
 * real routes, services and views - only where the views live is replaced,
 * since the shipped config points into the container.
 *
 * Every view of a reference page built it again - a resource's columns by
 * reflection, its code examples for every operation in eleven languages,
 * and 1-2 MB of HTML - with example ids drawn at random, so no two views
 * were the same bytes, and nothing it was sent with let a browser or a CDN
 * keep it. Each process now keeps a page, gzipped, for its language, its
 * address and the Help and Support links it is drawn with, and sends it
 * with an ETag.
 */

jest.mock("../../../FeatureSet/APIReference/Utils/Config", () => {
  const path: typeof Path = jest.requireActual("path") as typeof Path;
  const root: string = path.resolve(
    __dirname,
    "../../../FeatureSet/APIReference",
  );
  return {
    ViewsPath: path.join(root, "views"),
    StaticPath: path.join(root, "Static"),
    CodeExamplesPath: path.join(root, "CodeExamples"),
  };
});

const RESOURCE: string = "/reference/en/monitor";
const GUIDE: string = "/reference/en/introduction";
const DATA_TYPE: string = "/reference/en/monitor-steps";

let server: Server;
let origin: string;

beforeAll(async () => {
  const app: ExpressApplication = Express.getExpressApp();
  app.set("view engine", "ejs");
  // As the App's server sets it (StartServer.ts): no weak ETag of Express's own.
  app.set("etag", false);
  await APIReferenceFeatureSet.init();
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
  model: SpyInstance<typeof ModelServiceHandler.executeResponse>;
  guide: SpyInstance<typeof IntroductionServiceHandler.executeResponse>;
  dataType: SpyInstance<typeof DataTypeDetailServiceHandler.executeResponse>;
  notFound: SpyInstance<typeof PageNotFoundServiceHandler.executeResponse>;
  codeExamples: SpyInstance<typeof CodeExampleGenerator.generate>;
}

let spies: Spies;

beforeEach(() => {
  ReferencePageCache.clear();
  DocsSiteLinksStore.useReader(null);
  spies = {
    model: jest.spyOn(ModelServiceHandler, "executeResponse"),
    guide: jest.spyOn(IntroductionServiceHandler, "executeResponse"),
    dataType: jest.spyOn(DataTypeDetailServiceHandler, "executeResponse"),
    notFound: jest.spyOn(PageNotFoundServiceHandler, "executeResponse"),
    codeExamples: jest.spyOn(CodeExampleGenerator, "generate"),
  };
});

afterEach(() => {
  jest.restoreAllMocks();
  DocsSiteLinksStore.useReader(null);
});

// What the services did: how many pages they built, and code examples.
const work: () => {
  services: number;
  codeExamples: number;
  notFound: number;
} = (): { services: number; codeExamples: number; notFound: number } => {
  return {
    services:
      spies.model.mock.calls.length +
      spies.guide.mock.calls.length +
      spies.dataType.mock.calls.length,
    codeExamples: spies.codeExamples.mock.calls.length,
    notFound: spies.notFound.mock.calls.length,
  };
};

const forgetWork: () => void = (): void => {
  spies.model.mockClear();
  spies.guide.mockClear();
  spies.dataType.mockClear();
  spies.notFound.mockClear();
  spies.codeExamples.mockClear();
};

interface Answer {
  status: number;
  body: string;
  etag: string | null;
  cacheControl: string | null;
}

// A view as a browser asks for it: fetch takes gzip, and undoes it.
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

describe("a reference page viewed again", () => {
  it.each([
    ["a resource's page", RESOURCE],
    ["a guide", GUIDE],
    ["a data type's page", DATA_TYPE],
  ])(
    "%s builds nothing: no service, no code example, nothing rendered - the same page with the same ETag",
    async (_name: string, address: string) => {
      const first: Answer = await view(address);

      expect(first.status).toBe(200);
      expect(first.etag).toMatch(/^"[A-Za-z0-9_-]{32}-gzip"$/);
      expect(work().services).toBe(1);

      forgetWork();

      const second: Answer = await view(address);

      expect(second.status).toBe(200);
      expect(second.body).toBe(first.body);
      expect(second.etag).toBe(first.etag);
      expect(work()).toEqual({ services: 0, codeExamples: 0, notFound: 0 });
    },
  );

  it("a resource's page generated its code examples on the first view only", async () => {
    await view(RESOURCE);

    expect(work().codeExamples).toBeGreaterThan(0);

    forgetWork();
    await view(RESOURCE);
    await view(RESOURCE);

    expect(work().codeExamples).toBe(0);
  });

  it("anyone may keep it five minutes, and a day stale while a fresh copy is fetched", async () => {
    for (const address of [RESOURCE, RESOURCE, GUIDE, DATA_TYPE]) {
      expect((await view(address)).cacheControl).toBe(
        DOCS_SITE_PAGE_SHARED_CACHE_CONTROL,
      );
    }
  });

  it("is answered 304, with nothing in its body, to a browser whose copy it is", async () => {
    const first: Answer = await view(RESOURCE);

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
      const again: Answer = await view(RESOURCE, {
        "If-None-Match": ifNoneMatch,
        "Cache-Control": "max-age=0",
      });

      expect({ ifNoneMatch, ...again }).toEqual({
        ifNoneMatch,
        status: 304,
        body: "",
        etag: first.etag,
        cacheControl: DOCS_SITE_PAGE_SHARED_CACHE_CONTROL,
      });
    }

    const changed: Answer = await view(RESOURCE, {
      "If-None-Match": '"another"',
      "Cache-Control": "max-age=0",
    });

    expect(changed.status).toBe(200);
    expect(changed.body).toBe(first.body);

    // A hard reload asks for the page anew, and gets it whole.
    const reloaded: Answer = await view(RESOURCE, {
      "If-None-Match": first.etag as string,
      "Cache-Control": "no-cache",
    });

    expect(reloaded.status).toBe(200);
    expect(reloaded.body).toBe(first.body);
  });

  it("is the same page with any query, kept once, naming its own address", async () => {
    const first: Answer = await view(RESOURCE);

    forgetWork();

    const other: Answer = await view(`${RESOURCE}?from=page-cache-check`);

    expect(other.status).toBe(200);
    expect(other.etag).toBe(first.etag);
    expect(work()).toEqual({ services: 0, codeExamples: 0, notFound: 0 });
    expect(other.body).toContain(`data-current-path="${RESOURCE}"`);
    expect(other.body).not.toContain("page-cache-check");
  });

  it("is a page of its own in each language", async () => {
    const english: Answer = await view(RESOURCE);

    forgetWork();

    const german: Answer = await view("/reference/de/monitor");

    expect(german.status).toBe(200);
    expect(german.etag).not.toBe(english.etag);
    expect(work().services).toBe(1);
    expect(german.body).toContain('lang="de"');
  });
});

describe("a reference page is the same bytes whenever it is rendered", () => {
  it("a resource's page rendered again, by this process or another, is the same page with the same ETag", async () => {
    const first: Answer = await view(RESOURCE);

    // As a process that never kept it - another pod, or this one an hour on.
    ReferencePageCache.clear();
    forgetWork();

    const again: Answer = await view(RESOURCE);

    expect(work().services).toBe(1);
    expect(again.body).toBe(first.body);
    expect(again.etag).toBe(first.etag);
  });

  it("shows the resource's own example ids, made from its address", async () => {
    const body: string = (await view(RESOURCE)).body;
    const exampleId: string = getExampleObjectId("monitor");

    expect(body).toContain(`/api/monitor/${exampleId}/get-item`);
    expect(body).toContain(getExampleObjectId(exampleId, 1));
    expect(body).toContain(getExampleObjectId(exampleId, 2));
  });
});

describe("sent as it was kept, gzipped", () => {
  it("to a reader that takes gzip: the gzip as it is; to one that does not: the page's HTML", async () => {
    const gzipped: RawAnswer = await rawRequest(origin, RESOURCE, {
      headers: { "accept-encoding": "gzip, deflate, br, zstd" },
    });
    const asHtml: RawAnswer = await rawRequest(origin, RESOURCE);

    expect(gzipped.status).toBe(200);
    expect(gzipped.headers["content-encoding"]).toBe("gzip");
    expect(asHtml.status).toBe(200);
    expect(asHtml.headers["content-encoding"]).toBeUndefined();

    for (const answer of [gzipped, asHtml]) {
      expect(answer.headers["content-type"]).toBe("text/html; charset=utf-8");
      expect(String(answer.headers["vary"]).toLowerCase()).toContain(
        "accept-encoding",
      );
      expect(Number(answer.headers["content-length"])).toBe(
        answer.bytes.length,
      );
    }

    expect(textOf(gzipped)).toBe(textOf(asHtml));
    expect(asHtml.headers["etag"]).toBe(
      String(gzipped.headers["etag"]).replace(/-gzip"$/, '"'),
    );

    // A resource's page is megabytes of HTML, and is kept as a fraction of that.
    expect(asHtml.bytes.length).toBeGreaterThan(1024 * 1024);
    expect(gzipped.bytes.length).toBeLessThan(asHtml.bytes.length / 5);
    expect(ReferencePageCache.size()).toEqual({
      entries: 1,
      bytes: gzipped.bytes.length + 32 * 2,
    });
  });
});

describe("what a page is drawn with besides its address", () => {
  it("a change to the server's Help and Support links shows on the next view", async () => {
    linksWith({ supportUrl: "https://help.acme.example/first" });

    const first: Answer = await view(RESOURCE);

    expect(first.body).toContain("https://help.acme.example/first");

    linksWith({ supportUrl: "https://help.acme.example/second" });
    forgetWork();

    const second: Answer = await view(RESOURCE);

    expect(second.body).toContain("https://help.acme.example/second");
    expect(second.body).not.toContain("https://help.acme.example/first");
    expect(second.etag).not.toBe(first.etag);
    expect(work().services).toBe(1);

    // And each is kept: the first links again, the first page again.
    linksWith({ supportUrl: "https://help.acme.example/first" });
    forgetWork();

    const firstAgain: Answer = await view(RESOURCE);

    expect(firstAgain.etag).toBe(first.etag);
    expect(work().services).toBe(0);
  });

  it("a page drawn for a reader who gets the server's own chat link is kept only by that reader's browser", async () => {
    linksWith({
      chat: {
        url: "https://chat.acme.example/support",
        kind: ChatKind.Other,
        isOneUptime: false,
      },
    });

    const first: Answer = await view(RESOURCE);

    expect(first.body).toContain("https://chat.acme.example/support");
    expect(first.cacheControl).toBe(DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL);

    forgetWork();

    // Kept, and still only for that reader's browser.
    expect((await view(RESOURCE)).cacheControl).toBe(
      DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL,
    );
    expect(work().services).toBe(0);

    // OneUptime's own chat, which every reader gets, may be kept by anyone.
    linksWith({
      chat: {
        url: "https://oneuptime.com/chat",
        kind: ChatKind.Other,
        isOneUptime: true,
      },
    });

    expect((await view(RESOURCE)).cacheControl).toBe(
      DOCS_SITE_PAGE_SHARED_CACHE_CONTROL,
    );
  });
});

describe("a page the reference does not have", () => {
  it.each([
    ["a page in a language", "/reference/en/no-such-page"],
    ["a page outside the languages", "/reference/en/no-such-page/deeper"],
  ])(
    "%s is looked for on each view, and kept by nobody",
    async (_name: string, address: string) => {
      expect((await view(address)).status).toBe(404);

      forgetWork();

      const again: Answer = await view(address);

      expect(again.status).toBe(404);
      expect(again.etag).toBeNull();
      expect(again.cacheControl).toBeNull();
      expect(work().notFound).toBe(1);
      expect(ReferencePageCache.size().entries).toBe(0);
    },
  );
});
