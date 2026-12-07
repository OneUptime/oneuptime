// Set required env vars before importing anything that pulls Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";

import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

import RevocationHttpClient, {
  RevocationDownload,
  RevocationFetchOptions,
  RevocationValidators,
} from "../../../../Utils/Monitors/CertificateRevocation/RevocationHttpClient";
import DataSourceEgressGuard from "Common/Server/Utils/DataSource/EgressGuard";
import http, { IncomingMessage, ServerResponse } from "http";
import { AddressInfo } from "net";

/*
 * A CRL asked for again only if it has changed (#12306): with the ETag and
 * Last-Modified its server sent, the probe asks If-None-Match and
 * If-Modified-Since, and a server that answers 304 Not Modified sends no
 * body - Let's Encrypt's does, for a list of about 300 KB. Against a real
 * HTTP server on the loopback.
 */

interface Published {
  body: Buffer;
  etag: string;
  lastModified: string;
}

let server: http.Server;
let baseUrl: string;
let published: Published;
// Whether the server honours validators, or sends the list whatever it is asked.
let honoursValidators: boolean;
const requests: Array<{ path: string; headers: http.IncomingHttpHeaders }> = [];

function publish(text: string, at: Date): void {
  published = {
    body: Buffer.from(text),
    etag: `"${Buffer.from(text).toString("hex").slice(0, 16)}"`,
    lastModified: at.toUTCString(),
  };
}

function optionsFor(path: string): RevocationFetchOptions {
  return {
    url: `${baseUrl}${path}`,
    method: "GET",
    headers: { Accept: "application/pkix-crl" },
    timeoutInMs: 5000,
    maxResponseBytes: 1024 * 1024,
    maxRedirects: 3,
  };
}

beforeAll(async () => {
  server = http.createServer(
    (request: IncomingMessage, response: ServerResponse) => {
      requests.push({ path: request.url || "", headers: request.headers });

      if (request.url === "/moved.crl") {
        response.writeHead(302, { Location: "/list.crl" });
        response.end();
        return;
      }

      if (request.url === "/missing.crl") {
        response.writeHead(404);
        response.end("Not Found");
        return;
      }

      if (request.url === "/always-304.crl") {
        response.writeHead(304);
        response.end();
        return;
      }

      const isUnchanged: boolean =
        honoursValidators &&
        (request.headers["if-none-match"] === published.etag ||
          (request.headers["if-none-match"] === undefined &&
            request.headers["if-modified-since"] === published.lastModified));

      if (isUnchanged) {
        response.writeHead(304, { ETag: published.etag });
        response.end();
        return;
      }

      response.writeHead(200, {
        "Content-Type": "application/pkix-crl",
        ETag: published.etag,
        "Last-Modified": published.lastModified,
      });
      response.end(published.body);
    },
  );

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  baseUrl = `http://crl.revocation-test.example:${(server.address() as AddressInfo).port}`;
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
});

beforeEach(() => {
  requests.length = 0;
  honoursValidators = true;
  publish("the first list", new Date(Date.UTC(2026, 11, 3, 17, 43, 19)));

  // The CRL's address resolves to the loopback test server.
  jest
    .spyOn(DataSourceEgressGuard, "assertUrlAllowed")
    .mockImplementation(async (rawUrl: string) => {
      return {
        url: new globalThis.URL(rawUrl),
        addresses: [{ address: "127.0.0.1", family: 4 }],
      };
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("RevocationHttpClient.download", () => {
  test("without validators: the list, and what its server names it by", async () => {
    const answer: RevocationDownload = await RevocationHttpClient.download(
      optionsFor("/list.crl"),
    );

    expect(answer).toEqual({
      isUnchanged: false,
      body: published.body,
      validators: {
        etag: published.etag,
        lastModified: published.lastModified,
      },
    });
    expect(requests[0]!.headers["if-none-match"]).toBeUndefined();
    expect(requests[0]!.headers["if-modified-since"]).toBeUndefined();
  });

  test("with them, an unchanged list is answered 304 and nothing is downloaded", async () => {
    const first: RevocationDownload = await RevocationHttpClient.download(
      optionsFor("/list.crl"),
    );
    const validators: RevocationValidators = first.isUnchanged
      ? {}
      : first.validators;

    const second: RevocationDownload = await RevocationHttpClient.download(
      optionsFor("/list.crl"),
      validators,
    );

    expect(second).toEqual({ isUnchanged: true });
    expect(requests[1]!.headers["if-none-match"]).toBe(published.etag);
    expect(requests[1]!.headers["if-modified-since"]).toBe(
      published.lastModified,
    );
  });

  test("a list that has changed is downloaded, with its new validators", async () => {
    const first: RevocationDownload = await RevocationHttpClient.download(
      optionsFor("/list.crl"),
    );

    publish("the second list", new Date(Date.UTC(2026, 11, 3, 18, 43, 19)));

    const second: RevocationDownload = await RevocationHttpClient.download(
      optionsFor("/list.crl"),
      first.isUnchanged ? undefined : first.validators,
    );

    expect(second).toEqual({
      isUnchanged: false,
      body: Buffer.from("the second list"),
      validators: {
        etag: published.etag,
        lastModified: published.lastModified,
      },
    });
  });

  test("Last-Modified alone is enough to ask with", async () => {
    const answer: RevocationDownload = await RevocationHttpClient.download(
      optionsFor("/list.crl"),
      { lastModified: published.lastModified },
    );

    expect(answer).toEqual({ isUnchanged: true });
    expect(requests[0]!.headers["if-none-match"]).toBeUndefined();
  });

  test("a server that does not honour them sends the list, as before", async () => {
    honoursValidators = false;

    const answer: RevocationDownload = await RevocationHttpClient.download(
      optionsFor("/list.crl"),
      { etag: published.etag, lastModified: published.lastModified },
    );

    expect(answer.isUnchanged).toBe(false);
    expect(answer.isUnchanged ? undefined : answer.body).toEqual(
      published.body,
    );
  });

  test("the validators are sent again after a redirect, and its 304 is an unchanged list", async () => {
    const answer: RevocationDownload = await RevocationHttpClient.download(
      optionsFor("/moved.crl"),
      { etag: published.etag },
    );

    expect(answer).toEqual({ isUnchanged: true });
    expect(
      requests.map((request: { path: string }): string => {
        return request.path;
      }),
    ).toEqual(["/moved.crl", "/list.crl"]);
    expect(requests[1]!.headers["if-none-match"]).toBe(published.etag);
  });

  test("a 304 to a request that asked nothing is a failure, as any answer but 200 was", async () => {
    await expect(
      RevocationHttpClient.download(optionsFor("/always-304.crl")),
    ).rejects.toThrow("answered HTTP 304");
    await expect(
      RevocationHttpClient.download(optionsFor("/always-304.crl"), {}),
    ).rejects.toThrow("answered HTTP 304");
  });

  test("an error answer is a failure, worded as fetch words it", async () => {
    let failure: unknown = undefined;

    try {
      await RevocationHttpClient.download(optionsFor("/missing.crl"), {
        etag: published.etag,
      });
    } catch (error) {
      failure = error;
    }

    expect(RevocationHttpClient.describeFailure(failure)).toBe(
      "answered HTTP 404",
    );
  });

  test("fetch still answers the body alone, and refuses a 304", async () => {
    expect(await RevocationHttpClient.fetch(optionsFor("/list.crl"))).toEqual(
      published.body,
    );
    await expect(
      RevocationHttpClient.fetch(optionsFor("/always-304.crl")),
    ).rejects.toThrow("answered HTTP 304");
  });
});
