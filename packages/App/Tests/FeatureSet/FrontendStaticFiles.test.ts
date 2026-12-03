import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import http from "http";
import os from "os";
import path from "path";
import {
  FRONTEND_STATIC_FOLDERS,
  getFrontendStaticFileRoutes,
  isFrontendStaticFilePath,
} from "../../FeatureSet/Frontend/RouteReservations";
import {
  getFrontendStaticFilesHandler,
  IMMUTABLE_CACHE_CONTROL,
  IMMUTABLE_DIST_CHUNK_PATTERN,
  REVALIDATED_CACHE_CONTROL,
} from "../../FeatureSet/Frontend/FrontendStaticFiles";
import { APP_DIR, REPO_ROOT, readSource } from "./RouteReservationSource";

/*
 * A frontend's built files - the bundle under dist/, the assets under
 * assets/ - that are not on disk answer 404, never the frontend's page.
 *
 * A tab opened before a deploy asks for the content-hashed chunks of the
 * build it runs, which the new build no longer has. Answered with the page
 * at HTTP 200 (which nginx then marks cacheable for a year, as it does every
 * chunk), the browser got HTML for a script; answered 404, it is a file that
 * is gone - which the page's ChunkLoadRecovery moves onto the new version.
 * build.json, which says which build the server serves, is one of the
 * bundle's files and is served like them.
 *
 * A file the build compressed goes as its brotli or its gzip, whichever the
 * browser takes, kept as long as the file itself would be (#12392).
 *
 * Frontend/Index.ts cannot be imported (it boots half the server), so this
 * rebuilds registerFrontendApp's order with the real route helpers and the
 * same express the server resolves (Common's, as SpaFallbackBehaviour does),
 * and the last block pins the real source it stands in for.
 */

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const express: any = require(
  path.join(REPO_ROOT, "Common", "node_modules", "express"),
);

// What the frontends' builds write beside their files (Common/UI/esbuild-precompress.js).
const EsbuildPrecompress: {
  precompressFile: (filePath: string) => Promise<unknown>;
} = require(path.join(REPO_ROOT, "Common", "UI", "esbuild-precompress.js"));
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

interface Reply {
  status: number;
  contentType: string;
  cacheControl: string;
  contentEncoding: string;
  vary: string;
  etag: string;
  body: string;
  bytes: Buffer;
}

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

let publicDirectory: string = "";

beforeAll(async () => {
  publicDirectory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-frontend-static-"),
  );
  fs.mkdirSync(path.join(publicDirectory, "dist"), { recursive: true });
  fs.mkdirSync(path.join(publicDirectory, "assets", "img"), {
    recursive: true,
  });
  fs.mkdirSync(path.join(publicDirectory, "assets", "js"), {
    recursive: true,
  });
  fs.writeFileSync(
    path.join(publicDirectory, "dist", "Index.js"),
    `import './chunk-NEWHASH1.js';\n${script("entry", 400)}`,
  );
  fs.writeFileSync(
    path.join(publicDirectory, "dist", "StatusPageRoutes-NEWHASH2.js"),
    script("routes", 2000),
  );
  // A production build's entry, named for its content (#12411).
  fs.writeFileSync(
    path.join(publicDirectory, "dist", "Index-NEWHASH3.js"),
    `import './chunk-NEWHASH1.js';\n${script("hashedEntry", 400)}`,
  );
  fs.writeFileSync(
    path.join(publicDirectory, "assets", "js", "tailwind-3.4.5.js"),
    script("tailwind", 900),
  );
  /*
   * An image a production build wrote as a file of its own, named for its
   * content (Common/UI/esbuild-config.js, #12421): the wordmark, an SVG,
   * which the build compresses, and a picture, which it leaves as it is.
   */
  fs.mkdirSync(path.join(publicDirectory, "dist", "assets"), {
    recursive: true,
  });
  fs.writeFileSync(
    path.join(publicDirectory, "dist", "assets", "3-transparent-YLAUWJCE.svg"),
    `<svg xmlns="http://www.w3.org/2000/svg">${'<path fill="#121212" d="M0 0h10v10H0z"/>'.repeat(80)}</svg>`,
  );
  fs.writeFileSync(
    path.join(publicDirectory, "dist", "assets", "photo-PHOTO123.png"),
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]),
  );

  for (const compressed of [
    path.join(publicDirectory, "dist", "Index.js"),
    path.join(publicDirectory, "dist", "StatusPageRoutes-NEWHASH2.js"),
    path.join(publicDirectory, "dist", "Index-NEWHASH3.js"),
    path.join(publicDirectory, "assets", "js", "tailwind-3.4.5.js"),
    path.join(publicDirectory, "dist", "assets", "3-transparent-YLAUWJCE.svg"),
  ]) {
    await EsbuildPrecompress.precompressFile(compressed);
  }

  fs.writeFileSync(
    path.join(publicDirectory, "dist", "chunk-NEWHASH1.js"),
    "export const x = 1;\n",
  );
  fs.writeFileSync(
    path.join(publicDirectory, "dist", "build.json"),
    JSON.stringify({ buildId: "14.0.90-b-0002" }),
  );
  fs.writeFileSync(
    path.join(publicDirectory, "assets", "img", "logo.svg"),
    "<svg xmlns='http://www.w3.org/2000/svg'/>",
  );
});

afterAll(() => {
  fs.rmSync(publicDirectory, { recursive: true, force: true });
});

// registerFrontendApp, in its order: static files, env.js, 404 for built files, the page.
function buildApp(routePrefix: string): any {
  const app: any = express();

  app.use(routePrefix, getFrontendStaticFilesHandler(publicDirectory));

  app.get(`${routePrefix}/env.js`, (_req: any, res: any): void => {
    res.type("application/javascript").send("window.process = {};");
  });

  app.get(getFrontendStaticFileRoutes(routePrefix), (_req: any, res: any) => {
    res.setHeader("Cache-Control", "no-store");
    res.status(404).type("text/plain").send("Not found");
  });

  app.get([routePrefix, `${routePrefix}/*`], (_req: any, res: any): void => {
    res
      .status(200)
      .type("html")
      .send("<!doctype html><title>Dashboard</title><div id=root></div>");
  });

  return app;
}

function request(
  app: any,
  requestPath: string,
  headers: http.OutgoingHttpHeaders = {},
): Promise<Reply> {
  return new Promise((resolve: (reply: Reply) => void): void => {
    const server: http.Server = app.listen(0, (): void => {
      const address: any = server.address();

      http
        .request(
          {
            port: address.port,
            path: requestPath,
            method: "GET",
            headers: headers,
          },
          (res: http.IncomingMessage): void => {
            const chunks: Array<Buffer> = [];
            res.on("data", (chunk: Buffer): void => {
              chunks.push(chunk);
            });
            res.on("end", (): void => {
              server.close();
              const bytes: Buffer = Buffer.concat(chunks);
              resolve({
                status: res.statusCode || 0,
                contentType: String(res.headers["content-type"] || ""),
                cacheControl: String(res.headers["cache-control"] || ""),
                contentEncoding: String(res.headers["content-encoding"] || ""),
                vary: String(res.headers["vary"] || ""),
                etag: String(res.headers["etag"] || ""),
                body: bytes.toString(),
                bytes: bytes,
              });
            });
          },
        )
        .end();
    });
  });
}

describe("the route helpers", () => {
  test("cover the bundle and the assets of a frontend", () => {
    expect(FRONTEND_STATIC_FOLDERS).toEqual(["dist", "assets"]);
    expect(getFrontendStaticFileRoutes("/dashboard")).toEqual([
      "/dashboard/dist/*",
      "/dashboard/assets/*",
    ]);
    expect(getFrontendStaticFileRoutes("/status-page")).toEqual([
      "/status-page/dist/*",
      "/status-page/assets/*",
    ]);
  });

  test.each<[string, boolean]>([
    ["/dashboard/dist/MonitorsRoutes-ABCDEFGH.js", true],
    ["/dashboard/dist/build.json", true],
    ["/dashboard/assets/img/logo.svg", true],
    ["/dashboard/monitors", false],
    ["/dashboard/distribution-lists", false],
    ["/dashboard/dist", false],
    ["/admin/dist/Index.js", false],
  ])(
    "%s is a /dashboard built file: %p",
    (requestPath: string, expected: boolean) => {
      expect(isFrontendStaticFilePath("/dashboard", requestPath)).toBe(
        expected,
      );
    },
  );
});

describe("a frontend's built files, served", () => {
  const app: () => any = (): any => {
    return buildApp("/dashboard");
  };

  test("a chunk a deploy removed is a 404, never the page", async () => {
    const reply: Reply = await request(
      app(),
      "/dashboard/dist/MonitorsRoutes-OLDHASH1.js",
    );

    expect(reply.status).toBe(404);
    expect(reply.contentType).not.toContain("text/html");
    expect(reply.body).not.toContain("<div id=root>");
  });

  test("the 404 is never stored: on a rolling deploy the next server may have it", async () => {
    const reply: Reply = await request(
      app(),
      "/dashboard/dist/MonitorsRoutes-OLDHASH1.js",
    );

    expect(reply.cacheControl).toBe("no-store");
  });

  test("a missing asset is a 404 too", async () => {
    const reply: Reply = await request(app(), "/dashboard/assets/img/gone.png");

    expect(reply.status).toBe(404);
  });

  test("the files that are there are served as before", async () => {
    const entry: Reply = await request(app(), "/dashboard/dist/Index.js");
    const chunk: Reply = await request(
      app(),
      "/dashboard/dist/chunk-NEWHASH1.js",
    );
    const asset: Reply = await request(app(), "/dashboard/assets/img/logo.svg");

    expect([entry.status, chunk.status, asset.status]).toEqual([200, 200, 200]);
    expect(entry.contentType).toContain("javascript");
  });

  test("build.json is served from the bundle, as JSON naming the build", async () => {
    const reply: Reply = await request(app(), "/dashboard/dist/build.json");

    expect(reply.status).toBe(200);
    expect(reply.contentType).toContain("application/json");
    expect(JSON.parse(reply.body)).toEqual({ buildId: "14.0.90-b-0002" });
  });

  test("the frontend's pages are still the page, a path that only starts like a folder included", async () => {
    for (const pagePath of [
      "/dashboard/project/monitors",
      "/dashboard/distribution-lists",
    ]) {
      const reply: Reply = await request(app(), pagePath);

      expect([pagePath, reply.status, reply.body]).toEqual([
        pagePath,
        200,
        expect.stringContaining("<div id=root>"),
      ]);
    }
  });

  test("env.js is unaffected", async () => {
    const reply: Reply = await request(app(), "/dashboard/env.js");

    expect(reply.status).toBe(200);
    expect(reply.contentType).toContain("javascript");
  });

  /*
   * What the ingress reads to leave a file's Cache-Control alone under
   * /accounts, /dashboard and /admin ($spa_cache_control in
   * Nginx/default.conf.template, #12400): public, and not a page. Asked
   * again with its ETag, the file is a 304 that says the same, with no
   * Content-Type, so the ingress leaves that alone too and the browser keeps
   * its copy. Sent as it is, and as the build compressed it.
   */
  test("a file not named for its content goes public with an ETag, and asked with it is a 304 that says the same, with no Content-Type", async () => {
    for (const [filePath, headers] of [
      ["/dashboard/dist/build.json", {}],
      ["/dashboard/assets/img/logo.svg", {}],
      ["/dashboard/dist/Index.js", {}],
      ["/dashboard/dist/Index.js", { "accept-encoding": "br" }],
    ] as Array<[string, http.OutgoingHttpHeaders]>) {
      const first: Reply = await request(app(), filePath, headers);

      expect([filePath, first.status, first.cacheControl]).toEqual([
        filePath,
        200,
        REVALIDATED_CACHE_CONTROL,
      ]);
      expect(first.etag).not.toBe("");

      const again: Reply = await request(app(), filePath, {
        ...headers,
        "if-none-match": first.etag,
      });

      expect({
        filePath,
        status: again.status,
        cacheControl: again.cacheControl,
        contentType: again.contentType,
        body: again.body,
      }).toEqual({
        filePath,
        status: 304,
        cacheControl: REVALIDATED_CACHE_CONTROL,
        contentType: "",
        body: "",
      });
    }
  });
});

describe("a frontend's built files, as its build compressed them", () => {
  const app: () => any = (): any => {
    return buildApp("/status-page");
  };

  const built: (relativePath: string) => Buffer = (
    relativePath: string,
  ): Buffer => {
    return fs.readFileSync(path.join(publicDirectory, relativePath));
  };

  test("a hashed chunk goes to a browser that takes brotli as the build's .br, kept a year", async () => {
    const reply: Reply = await request(
      app(),
      "/status-page/dist/StatusPageRoutes-NEWHASH2.js",
      { "accept-encoding": "gzip, deflate, br, zstd" },
    );

    expect(reply.status).toBe(200);
    expect(reply.contentEncoding).toBe("br");
    expect(
      reply.bytes.equals(built("dist/StatusPageRoutes-NEWHASH2.js.br")),
    ).toBe(true);
    expect(reply.contentType).toContain("javascript");
    expect(reply.cacheControl).toBe(IMMUTABLE_CACHE_CONTROL);
    expect(reply.vary.toLowerCase()).toContain("accept-encoding");
  });

  test("to a browser that takes only gzip - over plain http - as the .gz, kept a year", async () => {
    const reply: Reply = await request(
      app(),
      "/status-page/dist/StatusPageRoutes-NEWHASH2.js",
      { "accept-encoding": "gzip, deflate" },
    );

    expect(reply.contentEncoding).toBe("gzip");
    expect(
      reply.bytes.equals(built("dist/StatusPageRoutes-NEWHASH2.js.gz")),
    ).toBe(true);
    expect(reply.cacheControl).toBe(IMMUTABLE_CACHE_CONTROL);
  });

  test("to a client that takes neither as it is, kept a year", async () => {
    const reply: Reply = await request(
      app(),
      "/status-page/dist/StatusPageRoutes-NEWHASH2.js",
    );

    expect(reply.contentEncoding).toBe("");
    expect(reply.bytes.equals(built("dist/StatusPageRoutes-NEWHASH2.js"))).toBe(
      true,
    );
    expect(reply.cacheControl).toBe(IMMUTABLE_CACHE_CONTROL);
    expect(reply.vary.toLowerCase()).toContain("accept-encoding");
  });

  test("a development build's entry, Index.js, compressed, is still asked for again", async () => {
    const reply: Reply = await request(app(), "/status-page/dist/Index.js", {
      "accept-encoding": "br",
    });

    expect(reply.contentEncoding).toBe("br");
    expect(reply.bytes.equals(built("dist/Index.js.br"))).toBe(true);
    expect(reply.cacheControl).toBe(REVALIDATED_CACHE_CONTROL);
  });

  test("a production build's entry, named for its content, goes as its .br and is kept a year, as every chunk is (#12411)", async () => {
    const reply: Reply = await request(
      app(),
      "/status-page/dist/Index-NEWHASH3.js",
      { "accept-encoding": "gzip, deflate, br, zstd" },
    );

    expect(reply.status).toBe(200);
    expect(reply.contentEncoding).toBe("br");
    expect(reply.bytes.equals(built("dist/Index-NEWHASH3.js.br"))).toBe(true);
    expect(reply.contentType).toContain("javascript");
    expect(reply.cacheControl).toBe(IMMUTABLE_CACHE_CONTROL);
  });

  test("the entry a deploy removed is a 404 that is never kept, so the page reloads into the server's", async () => {
    const reply: Reply = await request(
      app(),
      "/status-page/dist/Index-OLDHASH9.js",
    );

    expect(reply.status).toBe(404);
    expect(reply.cacheControl).toBe("no-store");
  });

  test("Tailwind's runtime, compressed, is kept a year", async () => {
    const reply: Reply = await request(
      app(),
      "/status-page/assets/js/tailwind-3.4.5.js",
      { "accept-encoding": "br, gzip" },
    );

    expect(reply.contentEncoding).toBe("br");
    expect(reply.bytes.equals(built("assets/js/tailwind-3.4.5.js.br"))).toBe(
      true,
    );
    expect(reply.cacheControl).toBe(IMMUTABLE_CACHE_CONTROL);
  });

  test("a file the build left as it is goes as it is", async () => {
    const chunk: Reply = await request(
      app(),
      "/status-page/dist/chunk-NEWHASH1.js",
      { "accept-encoding": "br, gzip" },
    );

    expect(chunk.contentEncoding).toBe("");
    expect(chunk.body).toBe("export const x = 1;\n");
    expect(chunk.cacheControl).toBe(IMMUTABLE_CACHE_CONTROL);
  });

  test("an image the build wrote as a file named for its content goes as its .br, as an SVG, and is kept a year (#12421)", async () => {
    const reply: Reply = await request(
      app(),
      "/status-page/dist/assets/3-transparent-YLAUWJCE.svg",
      { "accept-encoding": "gzip, deflate, br, zstd" },
    );

    expect(reply.status).toBe(200);
    expect(reply.contentEncoding).toBe("br");
    expect(
      reply.bytes.equals(built("dist/assets/3-transparent-YLAUWJCE.svg.br")),
    ).toBe(true);
    expect(reply.contentType).toContain("image/svg+xml");
    expect(reply.cacheControl).toBe(IMMUTABLE_CACHE_CONTROL);
  });

  test("a picture so named goes as it is, as a picture, and is kept a year", async () => {
    const reply: Reply = await request(
      app(),
      "/status-page/dist/assets/photo-PHOTO123.png",
      { "accept-encoding": "br, gzip" },
    );

    expect(reply.status).toBe(200);
    expect(reply.contentEncoding).toBe("");
    expect(reply.bytes.equals(built("dist/assets/photo-PHOTO123.png"))).toBe(
      true,
    );
    expect(reply.contentType).toContain("image/png");
    expect(reply.cacheControl).toBe(IMMUTABLE_CACHE_CONTROL);
  });

  test("an image a build removed is a 404 that is never kept", async () => {
    const reply: Reply = await request(
      app(),
      "/status-page/dist/assets/3-transparent-OLDHASH9.svg",
    );

    expect(reply.status).toBe(404);
    expect(reply.cacheControl).toBe("no-store");
  });
});

/*
 * A production build writes an image or a font of 1 KiB or more as a file
 * named for its content (Common/UI/esbuild-config.js, #12421). Three places
 * decide that such a name may be kept a year: the App, here; the ingress,
 * whose hashed-file locations also keep it in nginx's cache; and the
 * Dashboard's service worker, which answers it from its own cache. A kind
 * of file the build writes that one of them leaves out is asked for again
 * on every load there, so each is held to every kind the build writes.
 */
describe("a file a production build names for its content", () => {
  const ESBUILD_CONFIG: string = path.join(
    REPO_ROOT,
    "Common",
    "UI",
    "esbuild-config.js",
  );

  // The build's own list, read where the build reads it.
  const extensions: Array<string> = JSON.parse(
    childProcess.execFileSync(
      process.execPath,
      [
        "-e",
        `console.log(JSON.stringify(require(${JSON.stringify(ESBUILD_CONFIG)}).ASSET_EXTENSIONS))`,
      ],
      { encoding: "utf8" },
    ),
  ) as Array<string>;

  const nginx: string = readSource(REPO_ROOT, "Nginx", "default.conf.template");
  const serviceWorker: string = readSource(
    APP_DIR,
    "FeatureSet",
    "Dashboard",
    "sw.js.template",
  );

  // Each hashed-file location's pattern: two for custom domains, one for the host.
  const nginxPatterns: Array<RegExp> = [
    ...nginx.matchAll(/location ~ "(\^[^"]*\/dist\/[^"]*)" \{/g),
  ].map((match: RegExpMatchArray): RegExp => {
    return new RegExp(match[1]!);
  });

  const serviceWorkerPattern: RegExp = ((): RegExp => {
    const match: RegExpMatchArray | null = serviceWorker.match(
      /const CONTENT_HASHED_BUNDLE_FILE = \/(.+)\/;/,
    );

    expect(match).not.toBeNull();

    return new RegExp(match![1]!);
  })();

  const hashed: (extension: string) => string = (extension: string): string => {
    return `/status-page/dist/assets/3-transparent-YLAUWJCE.${extension}`;
  };

  test("the build writes images and fonts so named", () => {
    expect(extensions).toEqual(
      expect.arrayContaining(["svg", "png", "jpg", "woff2"]),
    );
    expect(nginxPatterns).toHaveLength(3);
  });

  test("the App keeps every kind of it a year", () => {
    for (const extension of ["js", "css", ...extensions]) {
      expect([
        extension,
        IMMUTABLE_DIST_CHUNK_PATTERN.test(
          path.join(
            publicDirectory,
            "dist",
            "assets",
            `logo-ABCDEFGH.${extension}`,
          ),
        ),
      ]).toEqual([extension, true]);
    }
  });

  test("the ingress keeps every kind of it a year, at each of its hashed-file locations", () => {
    for (const pattern of nginxPatterns) {
      for (const extension of ["js", "css", ...extensions]) {
        expect([
          pattern.source,
          extension,
          pattern.test(hashed(extension)),
        ]).toEqual([pattern.source, extension, true]);
      }
    }
  });

  test("the Dashboard's service worker answers every kind of it from its cache", () => {
    for (const extension of ["js", "css", ...extensions]) {
      expect([extension, serviceWorkerPattern.test(hashed(extension))]).toEqual(
        [extension, true],
      );
    }
  });

  test("none of them keeps a file whose name does not change with its content", () => {
    for (const file of [
      "/status-page/dist/Index.js",
      "/status-page/dist/build.json",
      "/status-page/dist/assets/logo.svg",
      "/status-page/assets/img/logo.svg",
    ]) {
      expect([
        file,
        IMMUTABLE_DIST_CHUNK_PATTERN.test(file),
        serviceWorkerPattern.test(file),
        ...nginxPatterns.map((pattern: RegExp): boolean => {
          return pattern.test(file);
        }),
      ]).toEqual([file, false, false, false, false, false]);
    }
  });
});

describe("the real registerFrontendApp", () => {
  const source: string = readSource(
    APP_DIR,
    "FeatureSet",
    "Frontend",
    "Index.ts",
  );

  const start: number = source.indexOf(
    "const registerFrontendApp: (frontendConfig: FrontendConfig) => void",
  );
  const end: number = source.indexOf("const isDashboardDomain", start);
  const body: string = source.slice(start, end);

  test("is where the replica above says it is", () => {
    expect(start).toBeGreaterThan(-1);
    expect(end).toBeGreaterThan(start);
  });

  test("sends its files with the handler the replica runs, as the build compressed them", () => {
    expect(body).toContain(
      "getFrontendStaticFilesHandler(\n    frontendConfig.publicPath,\n  )",
    );
    expect(body).not.toContain("ExpressStatic(");
  });

  test("answers missing built files 404, after env.js and before the page", () => {
    const envAt: number = body.indexOf("/env.js`");
    const notFoundAt: number = body.indexOf(
      "getFrontendStaticFileRoutes(frontendConfig.routePrefix)",
    );
    const pageAt: number = body.indexOf(
      "[frontendConfig.routePrefix, `${frontendConfig.routePrefix}/*`]",
    );

    expect(envAt).toBeGreaterThan(-1);
    expect(notFoundAt).toBeGreaterThan(envAt);
    expect(pageAt).toBeGreaterThan(notFoundAt);

    const handler: string = body.slice(notFoundAt, pageAt);

    expect(handler).toContain('res.setHeader("Cache-Control", "no-store")');
    expect(handler).toContain('res.status(404).type("text/plain")');
    /*
     * Only for the hosts the frontend serves its files to, like its static
     * files and its env.js: its own hosts, or every host for one whose page
     * is served on custom domains too (the sign-in app's form page).
     */
    expect(handler).toContain("if (!servesFilesTo(req))");
  });

  test("serves a frontend's files to its own hosts, or to every host when it serves them everywhere", () => {
    const rule: string = body.slice(
      body.indexOf("const servesFilesTo"),
      body.indexOf("app.use("),
    );

    expect(rule).toContain("!frontendConfig.primaryHostOnly");
    expect(rule).toContain("Boolean(frontendConfig.staticFilesOnEveryHost)");
    expect(rule).toContain("isPrimaryHostRequest(req)");

    // The static files and env.js ask the same rule.
    expect(body.split("if (!servesFilesTo(req))").length - 1).toBe(3);
    // The pages never do: they stay on the frontend's own hosts.
    expect(
      body.slice(
        body.indexOf(
          "[frontendConfig.routePrefix, `${frontendConfig.routePrefix}/*`]",
        ),
      ),
    ).toContain("frontendConfig.primaryHostOnly && !isPrimaryHostRequest(req)");
  });

  test("the standalone frontend servers answer the same way", () => {
    const standalone: string = readSource(
      REPO_ROOT,
      "Common",
      "Server",
      "Utils",
      "StartServer.ts",
    );

    expect(standalone).toContain(
      "[`/${appName}/dist/*`, `/${appName}/assets/*`]",
    );
    expect(standalone).toContain('res.status(404).send("Not found")');
  });
});
