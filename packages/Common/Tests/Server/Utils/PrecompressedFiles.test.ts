import {
  ExpressRequest,
  ExpressResponse,
  RequestHandler,
} from "../../../Server/Utils/Express";
import PrecompressedFiles, {
  PrecompressedEncoding,
} from "../../../Server/Utils/PrecompressedFiles";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import express from "express";
import fs from "fs";
import http from "http";
import { AddressInfo } from "net";
import os from "os";
import path from "path";
import timers from "timers";
import zlib from "zlib";

/*
 * Express finishes a file it sent without a body (HEAD, 304) on
 * setImmediate, which Common's jsdom jest environment does not expose: lend
 * it Node's, as MultipartFormData.test.ts does.
 */
if (
  typeof (globalThis as unknown as { setImmediate?: unknown }).setImmediate !==
  "function"
) {
  (globalThis as unknown as { setImmediate: unknown }).setImmediate =
    timers.setImmediate;
}

/*
 * A request for a file the build compressed is answered with the brotli or
 * the gzip the build wrote beside it, whichever the browser takes, and with
 * the headers the file itself would have had (#12392). Here through a real
 * Express server, on files written by the build's own module
 * (Common/UI/esbuild-precompress.js).
 */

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

const HASHED_CACHE_CONTROL: string = "public, max-age=31536000, immutable";
const HASHED_FILE: RegExp = /-[A-Z0-9]{8,}\.(js|css)$|tailwind-[0-9.]+\.js$/;
const REVALIDATED_CACHE_CONTROL: string = "public, max-age=0, must-revalidate";

let directory: string = "";
let root: string = "";
let server: http.Server;
let port: number = 0;

// The paths setHeaders was called with.
const headersSetFor: Array<string> = [];

// Script, the way a bundle reads: long, and much of it repeated.
function script(name: string, words: number): string {
  const list: string = Array.from(
    { length: words },
    (_: unknown, index: number) => {
      return JSON.stringify(`${name}-label-${index % 97}`);
    },
  ).join(",");

  return `export const ${name} = [${list}];\n`;
}

function write(relativePath: string, contents: string | Buffer): string {
  const filePath: string = path.join(directory, relativePath);
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, contents);
  return filePath;
}

function file(relativePath: string): Buffer {
  return fs.readFileSync(path.join(root, relativePath));
}

beforeAll(async () => {
  directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-precompressed-"),
  );
  root = path.join(directory, "public");

  const compressed: Array<string> = [
    // Files a server names itself (sendFile), in a folder under a dotfolder.
    write(".named/recorder.js", script("recorder", 2000)),
    write(".named/stale.js", script("stale", 600)),
    write("public/dist/chunk-ABCDEFGH.js", script("chunk", 2000)),
    write("public/dist/Index.js", script("entry", 600)),
    write("public/dist/tailwind-0123456789AB.css", ".a{color:red}".repeat(300)),
    write("public/dist/stale.js", script("stale", 600)),
    write("public/assets/js/tailwind-3.4.5.js", script("tailwind", 900)),
    // Outside the folder, and a dotfile in it: never sent.
    write("secret.js", script("secret", 600)),
    write("public/.hidden/x.js", script("hidden", 600)),
  ];

  for (const filePath of compressed) {
    await EsbuildPrecompress.precompressFile(filePath);
  }

  write(".named/plain.js", script("plain", 600));
  write("public/dist/small.js", "export const a = 1;\n");
  write("public/assets/img/logo.png", Buffer.alloc(4096, 7));

  // Rebuilt since it was compressed (a watch build writes no encodings).
  const earlier: Date = new Date(Date.now() - 60_000);
  fs.utimesSync(path.join(root, "dist", "stale.js.br"), earlier, earlier);
  fs.utimesSync(path.join(root, "dist", "stale.js.gz"), earlier, earlier);
  fs.utimesSync(
    path.join(directory, ".named", "stale.js.br"),
    earlier,
    earlier,
  );
  fs.utimesSync(
    path.join(directory, ".named", "stale.js.gz"),
    earlier,
    earlier,
  );

  const app: express.Express = express();

  const handler: RequestHandler = PrecompressedFiles.getStaticFilesHandler({
    root: root,
    setHeaders: (res: ExpressResponse, filePath: string): void => {
      headersSetFor.push(filePath);
      res.setHeader(
        "Cache-Control",
        HASHED_FILE.test(filePath)
          ? HASHED_CACHE_CONTROL
          : REVALIDATED_CACHE_CONTROL,
      );
    },
  });

  app.use("/status-page", handler as unknown as express.RequestHandler);

  // The file each address names, whatever else the request says (sendFile).
  app.get("/named/:name", (req: express.Request, res: express.Response) => {
    const filePath: string = path.join(
      directory,
      ".named",
      path.basename(String(req.params["name"])),
    );

    void PrecompressedFiles.sendFile({
      req: req as unknown as ExpressRequest,
      res: res as unknown as ExpressResponse,
      filePath: filePath,
      setHeaders: (response: ExpressResponse): void => {
        response.setHeader("Cache-Control", "no-store");
      },
      sendAsItIs: (): void => {
        res.setHeader("X-Sent", "as-it-is");
        res.sendFile(filePath, { dotfiles: "allow" });
      },
    });
  });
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
  method: string = "GET",
): Promise<Reply> {
  return new Promise(
    (resolve: (reply: Reply) => void, reject: (error: Error) => void) => {
      const outgoing: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: port,
          path: address,
          method: method,
          headers: headers,
        },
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

function varies(reply: Reply): Array<string> {
  return String(reply.headers["vary"] || "")
    .split(",")
    .map((field: string) => {
      return field.trim().toLowerCase();
    })
    .filter((field: string) => {
      return field.length > 0;
    });
}

const CHUNK: string = "/status-page/dist/chunk-ABCDEFGH.js";

describe("the encodings a browser takes, best first", () => {
  const cases: Array<[string | undefined, Array<PrecompressedEncoding>]> = [
    // What browsers send: over https, and over plain http.
    ["gzip, deflate, br, zstd", ["br", "gzip"]],
    ["gzip, deflate", ["gzip"]],
    ["br", ["br"]],
    // None named, or only the file as it is.
    [undefined, []],
    ["", []],
    ["identity", []],
    ["deflate", []],
    // Weights: the heavier first, brotli first when they weigh the same.
    ["gzip;q=1.0, br;q=0.5", ["gzip", "br"]],
    ["br;q=0.8, gzip;q=0.8", ["br", "gzip"]],
    ["GZIP;Q=0.4, Br;q=0.9", ["br", "gzip"]],
    // A weight of 0 refuses; so does one that is no number.
    ["br;q=0, gzip", ["gzip"]],
    ["br;q=0.000, gzip;q=0", []],
    ["br;q=high, gzip", ["gzip"]],
    // "*" is any encoding not named.
    ["*", ["br", "gzip"]],
    ["gzip, *;q=0", ["gzip"]],
    ["*;q=0", []],
    ["br;q=0, *", ["gzip"]],
    // x-gzip is gzip.
    ["x-gzip", ["gzip"]],
    // The file as it is, weighed above an encoding, is preferred to it.
    ["br;q=0.5, identity", []],
    ["br, gzip;q=0.5, identity;q=0.8", ["br"]],
  ];

  test.each(cases)(
    "Accept-Encoding: %p",
    (header: string | undefined, expected: Array<PrecompressedEncoding>) => {
      expect(PrecompressedFiles.acceptedEncodings(header)).toEqual(expected);
    },
  );

  test("a header sent twice counts as one list", () => {
    expect(PrecompressedFiles.acceptedEncodings(["gzip", "br;q=0.9"])).toEqual([
      "gzip",
      "br",
    ]);
  });
});

describe("a file the build compressed", () => {
  test("a browser that takes brotli gets the build's .br, byte for byte, with the file's own headers", async () => {
    const asItIs: Reply = await request(CHUNK);
    const reply: Reply = await request(CHUNK, {
      "accept-encoding": "gzip, deflate, br, zstd",
    });
    const brotli: Buffer = file("dist/chunk-ABCDEFGH.js.br");

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("br");
    expect(reply.body.equals(brotli)).toBe(true);
    expect(Number(reply.headers["content-length"])).toBe(brotli.length);
    expect(
      zlib
        .brotliDecompressSync(reply.body)
        .equals(file("dist/chunk-ABCDEFGH.js")),
    ).toBe(true);

    // Its type and what may keep it are the file's, not a .br's.
    expect(String(reply.headers["content-type"]).toLowerCase()).toBe(
      String(asItIs.headers["content-type"]).toLowerCase(),
    );
    expect(reply.headers["content-type"]).toMatch(/^application\/javascript/);
    expect(reply.headers["cache-control"]).toBe(HASHED_CACHE_CONTROL);
    expect(varies(reply)).toContain("accept-encoding");
  });

  test("a browser that takes only gzip - any browser over plain http - gets the .gz", async () => {
    const reply: Reply = await request(CHUNK, {
      "accept-encoding": "gzip, deflate",
    });
    const gzip: Buffer = file("dist/chunk-ABCDEFGH.js.gz");

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("gzip");
    expect(reply.body.equals(gzip)).toBe(true);
    expect(Number(reply.headers["content-length"])).toBe(gzip.length);
    expect(reply.headers["cache-control"]).toBe(HASHED_CACHE_CONTROL);
    expect(varies(reply)).toContain("accept-encoding");
  });

  test("a client that takes neither gets the file as it is, told that it varies", async () => {
    for (const headers of [
      {},
      { "accept-encoding": "identity" },
      { "accept-encoding": "deflate" },
      { "accept-encoding": "br;q=0, gzip;q=0" },
    ]) {
      const reply: Reply = await request(CHUNK, headers);

      expect(reply.status).toBe(200);
      expect(reply.headers["content-encoding"]).toBeUndefined();
      expect(reply.body.equals(file("dist/chunk-ABCDEFGH.js"))).toBe(true);
      expect(reply.headers["cache-control"]).toBe(HASHED_CACHE_CONTROL);
      expect(varies(reply)).toContain("accept-encoding");
    }
  });

  test("an encoding the browser refuses is never sent", async () => {
    const gzip: Reply = await request(CHUNK, {
      "accept-encoding": "br;q=0, gzip",
    });
    const preferred: Reply = await request(CHUNK, {
      "accept-encoding": "br;q=0.5, gzip;q=0.9",
    });
    const any: Reply = await request(CHUNK, { "accept-encoding": "*" });

    expect(gzip.headers["content-encoding"]).toBe("gzip");
    expect(preferred.headers["content-encoding"]).toBe("gzip");
    expect(any.headers["content-encoding"]).toBe("br");
  });

  test("what may keep it is decided by the file's name, never by the .br or .gz sent", async () => {
    headersSetFor.length = 0;

    const entry: Reply = await request("/status-page/dist/Index.js", {
      "accept-encoding": "br",
    });
    const stylesheet: Reply = await request(
      "/status-page/dist/tailwind-0123456789AB.css",
      { "accept-encoding": "gzip" },
    );
    const runtime: Reply = await request(
      "/status-page/assets/js/tailwind-3.4.5.js",
      { "accept-encoding": "br" },
    );

    // The build's entry is not content-hashed: it is asked for again.
    expect(entry.headers["content-encoding"]).toBe("br");
    expect(entry.headers["cache-control"]).toBe(REVALIDATED_CACHE_CONTROL);

    expect(stylesheet.headers["content-encoding"]).toBe("gzip");
    expect(stylesheet.headers["content-type"]).toMatch(/^text\/css/);
    expect(stylesheet.headers["cache-control"]).toBe(HASHED_CACHE_CONTROL);

    expect(runtime.headers["content-encoding"]).toBe("br");
    expect(runtime.headers["cache-control"]).toBe(HASHED_CACHE_CONTROL);

    expect(headersSetFor).toEqual([
      path.join(root, "dist", "Index.js"),
      path.join(root, "dist", "tailwind-0123456789AB.css"),
      path.join(root, "assets", "js", "tailwind-3.4.5.js"),
    ]);
  });

  test("HEAD is answered as GET is, without the body", async () => {
    const reply: Reply = await request(
      CHUNK,
      { "accept-encoding": "br" },
      "HEAD",
    );

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("br");
    expect(Number(reply.headers["content-length"])).toBe(
      file("dist/chunk-ABCDEFGH.js.br").length,
    );
    expect(reply.headers["cache-control"]).toBe(HASHED_CACHE_CONTROL);
    expect(reply.body.length).toBe(0);
  });

  test("each encoding has its own ETag, and a browser revalidating the one it has gets a 304", async () => {
    const brotli: Reply = await request(CHUNK, { "accept-encoding": "br" });
    const gzip: Reply = await request(CHUNK, { "accept-encoding": "gzip" });
    const asItIs: Reply = await request(CHUNK);

    const etags: Array<string> = [brotli, gzip, asItIs].map((reply: Reply) => {
      return String(reply.headers["etag"]);
    });

    expect(new Set(etags).size).toBe(3);

    const notModified: Reply = await request(CHUNK, {
      "accept-encoding": "br",
      "if-none-match": etags[0],
    });

    expect(notModified.status).toBe(304);
    expect(notModified.body.length).toBe(0);
    expect(notModified.headers["cache-control"]).toBe(HASHED_CACHE_CONTROL);
    expect(varies(notModified)).toContain("accept-encoding");

    // The brotli's ETag is not the gzip's: a client that takes only gzip gets it whole.
    const other: Reply = await request(CHUNK, {
      "accept-encoding": "gzip",
      "if-none-match": etags[0],
    });

    expect(other.status).toBe(200);
    expect(other.headers["content-encoding"]).toBe("gzip");
    expect(other.body.equals(file("dist/chunk-ABCDEFGH.js.gz"))).toBe(true);
  });
});

describe("a file a server names itself (sendFile)", () => {
  const named: (name: string) => Buffer = (name: string): Buffer => {
    return fs.readFileSync(path.join(directory, ".named", name));
  };

  test("goes to a browser that takes brotli as its .br, with the file's type and the server's headers", async () => {
    const reply: Reply = await request("/named/recorder.js", {
      "accept-encoding": "gzip, deflate, br",
    });

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("br");
    expect(reply.headers["x-sent"]).toBeUndefined();
    expect(reply.body.equals(named("recorder.js.br"))).toBe(true);
    expect(
      zlib.brotliDecompressSync(reply.body).equals(named("recorder.js")),
    ).toBe(true);
    expect(reply.headers["content-type"]).toMatch(/^application\/javascript/);
    expect(reply.headers["cache-control"]).toBe("no-store");
    expect(varies(reply)).toContain("accept-encoding");
  });

  test("goes to a browser that takes only gzip as its .gz", async () => {
    const reply: Reply = await request("/named/recorder.js", {
      "accept-encoding": "gzip",
    });

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("gzip");
    expect(reply.body.equals(named("recorder.js.gz"))).toBe(true);
    expect(reply.headers["cache-control"]).toBe("no-store");
  });

  test("is left to the server to send as it is where the browser takes neither, the file has none, or its are older", async () => {
    for (const [address, headers, varying] of [
      ["/named/recorder.js", { "accept-encoding": "identity" }, true],
      ["/named/plain.js", { "accept-encoding": "br, gzip" }, false],
      ["/named/stale.js", { "accept-encoding": "br, gzip" }, false],
    ] as Array<[string, http.OutgoingHttpHeaders, boolean]>) {
      const reply: Reply = await request(address, headers);
      const name: string = path.basename(address);

      expect([address, reply.status]).toEqual([address, 200]);
      expect(reply.headers["x-sent"]).toBe("as-it-is");
      expect(reply.headers["content-encoding"]).toBeUndefined();
      expect(reply.body.equals(named(name))).toBe(true);
      expect([address, varies(reply).includes("accept-encoding")]).toEqual([
        address,
        varying,
      ]);
    }
  });

  test("is left to the server where the file is not there", async () => {
    const reply: Reply = await request("/named/missing.js", {
      "accept-encoding": "br, gzip",
    });

    expect(reply.status).toBe(404);
    expect(reply.headers["x-sent"]).toBe("as-it-is");
  });
});

describe("what is sent as it is", () => {
  test("a file rebuilt since its encodings were written: they are not its", async () => {
    const reply: Reply = await request("/status-page/dist/stale.js", {
      "accept-encoding": "br, gzip",
    });

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBeUndefined();
    expect(reply.body.equals(file("dist/stale.js"))).toBe(true);
  });

  test("a file too small to compress, and an image: as they are, with nothing said about encodings", async () => {
    for (const [address, relativePath] of [
      ["/status-page/dist/small.js", "dist/small.js"],
      ["/status-page/assets/img/logo.png", "assets/img/logo.png"],
    ] as Array<[string, string]>) {
      const reply: Reply = await request(address, {
        "accept-encoding": "br, gzip",
      });

      expect(reply.status).toBe(200);
      expect(reply.headers["content-encoding"]).toBeUndefined();
      expect(reply.body.equals(file(relativePath))).toBe(true);
      expect(varies(reply)).not.toContain("accept-encoding");
      expect(reply.headers["cache-control"]).toBe(REVALIDATED_CACHE_CONTROL);
    }
  });

  test("a file that is not there goes on to what comes next", async () => {
    const reply: Reply = await request("/status-page/dist/chunk-GONE1234.js", {
      "accept-encoding": "br, gzip",
    });

    expect(reply.status).toBe(404);
    expect(reply.body.toString()).toBe("Not found");
  });

  test("a POST is not answered with a file", async () => {
    const reply: Reply = await request(
      CHUNK,
      { "accept-encoding": "br, gzip" },
      "POST",
    );

    expect(reply.status).toBe(404);
    expect(reply.headers["content-encoding"]).toBeUndefined();
  });
});

describe("addresses that are not a file in the folder", () => {
  const secret: string = script("secret", 600);

  test.each([
    "/status-page/..%2fsecret.js",
    "/status-page/%2e%2e/secret.js",
    "/status-page/dist/..%2f..%2fsecret.js",
    "/status-page/..%5csecret.js",
  ])("%s never reaches a file outside it", async (address: string) => {
    const reply: Reply = await request(address, {
      "accept-encoding": "br, gzip",
    });

    expect(reply.headers["content-encoding"]).toBeUndefined();
    expect(reply.body.toString()).not.toContain("secret-label");
    expect(reply.body.toString()).not.toBe(secret);
  });

  test("a file in a dotfile's folder is left to the file server, as before", async () => {
    const asItIs: Reply = await request("/status-page/.hidden/x.js");
    const reply: Reply = await request("/status-page/.hidden/x.js", {
      "accept-encoding": "br, gzip",
    });

    expect(reply.headers["content-encoding"]).toBeUndefined();
    expect(reply.status).toBe(asItIs.status);
    expect(reply.body.equals(asItIs.body)).toBe(true);
  });

  test("a file's address with a slash after it is not the file", async () => {
    const reply: Reply = await request(`${CHUNK}/`, {
      "accept-encoding": "br, gzip",
    });

    expect(reply.status).toBe(404);
    expect(reply.headers["content-encoding"]).toBeUndefined();
  });

  test("getRequestedFile: the file a path names, or none", () => {
    expect(
      PrecompressedFiles.getRequestedFile("/srv/public", "/dist/chunk-A.js"),
    ).toEqual({
      filePath: path.join("/srv/public", "dist", "chunk-A.js"),
      relativePath: "dist/chunk-A.js",
    });
    expect(
      PrecompressedFiles.getRequestedFile("/srv/public", "/dist//a%20b.css"),
    ).toEqual({
      filePath: path.join("/srv/public", "dist", "a b.css"),
      relativePath: "dist/a b.css",
    });

    for (const requestPath of [
      "/dist/logo.png",
      "/dist/chunk-A.js/",
      "/../secret.js",
      "/dist/%2e%2e/%2e%2e/secret.js",
      "/.env.js",
      "/dist/%E0%A4%A.js",
      "/dist/a%00.js",
      "/",
    ]) {
      expect(
        PrecompressedFiles.getRequestedFile("/srv/public", requestPath),
      ).toBeNull();
    }
  });
});
