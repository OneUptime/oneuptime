import {
  ExpressApplication,
  ExpressResponse,
  RequestHandler,
} from "../../../Server/Utils/Express";
import PrecompressedFiles, {
  PrecompressedFilesOptions,
} from "../../../Server/Utils/PrecompressedFiles";
import mountVendorAssets, {
  BrandAssetsPath,
  IMMUTABLE_CACHE_CONTROL,
  REVALIDATE_CACHE_CONTROL,
  VENDOR_ASSET_CACHE_CONTROL,
  VendorAssetsPath,
  createMermaidAssetsHandler,
  setVendorAssetHeaders,
} from "../../../Server/Utils/VendorAssets";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import express from "express";
import fs from "fs";
import http from "http";
import { AddressInfo } from "net";
import os from "os";
import path from "path";
import timers from "timers";
import zlib from "zlib";

/*
 * THE SHARED VENDOR ASSETS, THE BRAND IMAGES AND MERMAID'S BUILD GO AS THE
 * IMAGE COMPRESSED THEM (#12519).
 *
 * The App and Home images write each one's brotli and gzip beside it
 * (Common/UI/esbuild-precompress.js --write), and a browser that takes one
 * is sent it, with the Cache-Control the file has always had. Before, every
 * one of them went as it is and the ingress gzipped it again on every first
 * visit: highlight.js's 127 KB for each docs page with code, mermaid's
 * 835 KB for each page with a diagram.
 */

// Express finishes a file it sent without a body on setImmediate (PrecompressedFiles.test.ts).
if (
  typeof (globalThis as unknown as { setImmediate?: unknown }).setImmediate !==
  "function"
) {
  (globalThis as unknown as { setImmediate: unknown }).setImmediate =
    timers.setImmediate;
}

interface EsbuildPrecompressModule {
  precompressFile: (filePath: string) => Promise<unknown>;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const EsbuildPrecompress: EsbuildPrecompressModule = require(
  path.resolve(__dirname, "..", "..", "..", "UI", "esbuild-precompress.js"),
) as EsbuildPrecompressModule;

interface Reply {
  status: number;
  headers: http.IncomingHttpHeaders;
  body: Buffer;
}

const ENTRY: string = "mermaid.mjs";
const CHUNK: string = "chunks/flowDiagram-ABCDEFGH-IJKLMNOP.mjs";

let directory: string = "";
let server: http.Server;
let port: number = 0;

// A module, the way mermaid's read: long, and much of it repeated.
function module(name: string, words: number): string {
  const list: string = Array.from(
    { length: words },
    (_: unknown, index: number) => {
      return JSON.stringify(`${name}-label-${index % 89}`);
    },
  ).join(",");

  return `export const ${name} = [${list}];\n`;
}

function built(relativePath: string): Buffer {
  return fs.readFileSync(path.join(directory, relativePath));
}

beforeAll(async () => {
  directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-mermaid-"));

  for (const [relativePath, words] of [
    [ENTRY, 700],
    [CHUNK, 1500],
  ] as Array<[string, number]>) {
    const filePath: string = path.join(directory, relativePath);

    fs.mkdirSync(path.dirname(filePath), { recursive: true });
    fs.writeFileSync(filePath, module("diagram", words));
    await EsbuildPrecompress.precompressFile(filePath);
  }

  const app: express.Express = express();

  app.use(
    "/oneuptime-assets/mermaid",
    createMermaidAssetsHandler(directory) as unknown as express.RequestHandler,
  );
  app.use((_req: express.Request, res: express.Response) => {
    res.status(404).type("text/plain").send("Not found");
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

  fs.rmSync(directory, { recursive: true, force: true });
});

function request(
  address: string,
  headers: http.OutgoingHttpHeaders = {},
): Promise<Reply> {
  return new Promise(
    (resolve: (reply: Reply) => void, reject: (error: Error) => void) => {
      const outgoing: http.ClientRequest = http.request(
        { host: "127.0.0.1", port: port, path: address, headers: headers },
        (response: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];

          response.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });
          response.on("end", () => {
            resolve({
              status: response.statusCode || 0,
              headers: response.headers,
              body: Buffer.concat(chunks),
            });
          });
        },
      );

      outgoing.on("error", reject);
      outgoing.end();
    },
  );
}

describe("mermaid's build", () => {
  test("its entry goes to a browser that takes brotli as the image compressed it, still asked for again after an hour", async () => {
    const reply: Reply = await request(`/oneuptime-assets/mermaid/${ENTRY}`, {
      "accept-encoding": "gzip, deflate, br",
    });

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("br");
    expect(reply.body.equals(built(`${ENTRY}.br`))).toBe(true);
    expect(zlib.brotliDecompressSync(reply.body).equals(built(ENTRY))).toBe(
      true,
    );
    expect(reply.headers["content-type"]).toMatch(/^application\/javascript/);
    expect(reply.headers["cache-control"]).toBe(REVALIDATE_CACHE_CONTROL);
    expect(String(reply.headers["vary"]).toLowerCase()).toContain(
      "accept-encoding",
    );
  });

  test("a chunk goes as its gzip to a browser that takes only gzip, kept a year as it always was", async () => {
    const reply: Reply = await request(`/oneuptime-assets/mermaid/${CHUNK}`, {
      "accept-encoding": "gzip",
    });

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("gzip");
    expect(zlib.gunzipSync(reply.body).equals(built(CHUNK))).toBe(true);
    expect(reply.headers["cache-control"]).toBe(VENDOR_ASSET_CACHE_CONTROL);
  });

  test("goes as it is to a client that takes neither, with the same Cache-Control", async () => {
    for (const [relativePath, cacheControl] of [
      [ENTRY, REVALIDATE_CACHE_CONTROL],
      [CHUNK, VENDOR_ASSET_CACHE_CONTROL],
    ] as Array<[string, string]>) {
      const reply: Reply = await request(
        `/oneuptime-assets/mermaid/${relativePath}`,
      );

      expect([relativePath, reply.status]).toEqual([relativePath, 200]);
      expect(reply.headers["content-encoding"]).toBeUndefined();
      expect(reply.body.equals(built(relativePath))).toBe(true);
      expect(reply.headers["cache-control"]).toBe(cacheControl);
    }
  });

  test("never answers for an encoding's own address", async () => {
    for (const relativePath of [`${ENTRY}.br`, `${CHUNK}.gz`]) {
      const reply: Reply = await request(
        `/oneuptime-assets/mermaid/${relativePath}`,
        { "accept-encoding": "br, gzip" },
      );

      expect([relativePath, reply.status]).toEqual([relativePath, 404]);
    }
  });
});

describe("the vendor and brand folders", () => {
  test("say each file's Cache-Control themselves: an answer the image compressed has no maxAge to take it from", () => {
    const cacheControlOf: (filePath: string) => string | undefined = (
      filePath: string,
    ): string | undefined => {
      const headers: Map<string, string> = new Map<string, string>();

      setVendorAssetHeaders(
        {
          setHeader: (name: string, value: string): void => {
            headers.set(name, value);
          },
        } as unknown as ExpressResponse,
        filePath,
      );

      return headers.get("Cache-Control");
    };

    expect(
      cacheControlOf(
        path.join(VendorAssetsPath, "highlight", "highlight.min.js"),
      ),
    ).toBe("public, max-age=31536000");
    expect(
      cacheControlOf(
        path.join(VendorAssetsPath, "tailwind", "tailwind-3.4.5.js"),
      ),
    ).toBe(VENDOR_ASSET_CACHE_CONTROL);
    expect(
      cacheControlOf(
        path.join(
          VendorAssetsPath,
          "fonts",
          "inter",
          "inter-latin.ef869de818.woff2",
        ),
      ),
    ).toBe(IMMUTABLE_CACHE_CONTROL);
  });

  test("send a file as the image compressed it ahead of the file as it is, with the same headers", () => {
    const mounted: Array<{ route: string; handler: unknown }> = [];
    const precompressed: Map<unknown, PrecompressedFilesOptions> = new Map<
      unknown,
      PrecompressedFilesOptions
    >();
    const getHandler: SpyInstance<typeof PrecompressedFiles.getHandler> = jest
      .spyOn(PrecompressedFiles, "getHandler")
      .mockImplementation(
        (options: PrecompressedFilesOptions): RequestHandler => {
          const handler: RequestHandler = (): void => {};

          precompressed.set(handler, options);

          return handler;
        },
      );

    try {
      mountVendorAssets({
        use: (route: string, handler: unknown): void => {
          mounted.push({ route, handler });
        },
      } as unknown as ExpressApplication);
    } finally {
      getHandler.mockRestore();
    }

    const firstFor: (route: string) => number = (route: string): number => {
      return mounted.findIndex((entry: { route: string }): boolean => {
        return entry.route === route;
      });
    };

    for (const [route, root] of [
      ["/oneuptime-assets", VendorAssetsPath],
      ["/oneuptime-assets/brand", BrandAssetsPath],
    ] as Array<[string, string]>) {
      const first: { route: string; handler: unknown } | undefined =
        mounted[firstFor(route)];
      const options: PrecompressedFilesOptions | undefined = first
        ? precompressed.get(first.handler)
        : undefined;

      // The first handler at each folder's route is the image's compressed copies'.
      expect([route, options?.root]).toEqual([route, root]);
      // Then the files as they are, at the same route.
      expect(mounted[firstFor(route) + 1]?.route).toBe(route);
    }

    const brandHeaders: Map<string, string> = new Map<string, string>();

    precompressed
      .get(mounted[firstFor("/oneuptime-assets/brand")]?.handler)
      ?.setHeaders(
        {
          setHeader: (name: string, value: string): void => {
            brandHeaders.set(name, value);
          },
        } as unknown as ExpressResponse,
        path.join(BrandAssetsPath, "oneuptime-logo.svg"),
      );

    expect(
      precompressed.get(mounted[firstFor("/oneuptime-assets")]?.handler)
        ?.setHeaders,
    ).toBe(setVendorAssetHeaders);
    expect(brandHeaders.get("Cache-Control")).toBe("public, max-age=3600");
  });
});
