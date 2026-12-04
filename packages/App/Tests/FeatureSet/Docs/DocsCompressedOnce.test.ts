import DocsFeatureSet from "../../../FeatureSet/Docs/Index";
import {
  DOCS_STATIC_DEFAULT_CACHE_CONTROL,
  DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
  DOCS_STATIC_PICTURE_CACHE_CONTROL,
} from "../../../FeatureSet/Docs/Utils/DocsStaticAssets";
import {
  TailwindStylesheet,
  findTailwindStylesheet,
  getTailwindStylesheetFileName,
  serveTailwindStylesheet,
} from "../../../Utils/TailwindStylesheet";
import Express, {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
} from "Common/Server/Utils/Express";
import { afterAll, beforeAll, describe, expect, it, jest } from "@jest/globals";
import crypto from "crypto";
import fs from "fs";
import { AddressInfo } from "net";
import http from "http";
import os from "os";
import path from "path";
import zlib from "zlib";

/*
 * THE DOCS' FILES AND THE SITES' TAILWIND STYLESHEETS GO AS THE IMAGE
 * COMPRESSED THEM (#12519), through the docs' real routes.
 *
 * The App image writes, beside each script, stylesheet and drawing of the
 * docs' Static/ and beside the docs' and the API reference's Tailwind
 * stylesheets, its brotli and its gzip (Common/UI/esbuild-precompress.js
 * --write). A browser that takes one is sent it, with the headers the file
 * has always had. Before, each went as it is and the ingress gzipped it at
 * level 5 for every first visit: a docs page's style.css, page script and
 * stylesheet were 52 KB that way, and are 43 KB as brotli.
 *
 * Static/ is a temporary copy here, so no test writes encodings into the
 * repository's.
 */

jest.mock("../../../FeatureSet/Docs/Utils/Config", () => {
  const nodePath: typeof path = jest.requireActual("path") as typeof path;
  const nodeOs: typeof os = jest.requireActual("os") as typeof os;
  const root: string = nodePath.resolve(__dirname, "../../../FeatureSet/Docs");

  return {
    ContentPath: nodePath.join(root, "Content"),
    StaticPath: nodePath.join(
      nodeOs.tmpdir(),
      `oneuptime-docs-static-${process.pid}`,
    ),
    ViewsPath: nodePath.join(root, "Views"),
  };
});

interface EsbuildPrecompressModule {
  precompressFile: (filePath: string) => Promise<unknown>;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const EsbuildPrecompress: EsbuildPrecompressModule = require(
  path.resolve(__dirname, "../../../../Common/UI/esbuild-precompress.js"),
) as EsbuildPrecompressModule;

const DOCS_STATIC: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Static",
);

const STATIC_COPY: string = path.join(
  os.tmpdir(),
  `oneuptime-docs-static-${process.pid}`,
);

// The files a docs page loads from Static/ that the image compresses.
const COMPRESSED: Array<string> = [
  "css/style.css",
  "js/docs.js",
  "images/logo-light.svg",
];

// The stylesheet each site's pages link, as the image builds it.
const STYLESHEET_CSS: string = `.flex{display:flex}${".docs-a{color:red}".repeat(400)}`;

let server: http.Server;
let origin: string = "";
let stylesheetDirectory: string = "";
let stylesheet: TailwindStylesheet | null = null;

beforeAll(async () => {
  for (const folder of ["css", "js", "fonts", "scripts"]) {
    fs.cpSync(path.join(DOCS_STATIC, folder), path.join(STATIC_COPY, folder), {
      recursive: true,
    });
  }

  fs.mkdirSync(path.join(STATIC_COPY, "images"), { recursive: true });
  fs.copyFileSync(
    path.join(DOCS_STATIC, "images", "logo-light.svg"),
    path.join(STATIC_COPY, "images", "logo-light.svg"),
  );

  for (const file of COMPRESSED) {
    await EsbuildPrecompress.precompressFile(path.join(STATIC_COPY, file));
  }

  stylesheetDirectory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-docs-tailwind-"),
  );

  const stylesheetPath: string = path.join(
    stylesheetDirectory,
    getTailwindStylesheetFileName(STYLESHEET_CSS),
  );

  fs.writeFileSync(stylesheetPath, STYLESHEET_CSS);
  await EsbuildPrecompress.precompressFile(stylesheetPath);
  stylesheet = findTailwindStylesheet({
    directory: stylesheetDirectory,
    hrefPrefix: "/docs/tailwind/",
  });

  const app: ExpressApplication = Express.getExpressApp();
  app.set("view engine", "ejs");
  app.use(
    serveTailwindStylesheet({ stylesheet, hrefPrefix: "/docs/tailwind/" }),
  );
  await DocsFeatureSet.init();
  app.use((_req: ExpressRequest, res: ExpressResponse) => {
    res.status(404).send("Not found");
  });

  server = http.createServer(app);
  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterAll(async () => {
  if (server) {
    server.closeAllConnections();
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  }

  fs.rmSync(STATIC_COPY, { recursive: true, force: true });

  if (stylesheetDirectory) {
    fs.rmSync(stylesheetDirectory, { recursive: true, force: true });
  }
});

interface Reply {
  status: number;
  headers: http.IncomingHttpHeaders;
  body: Buffer;
}

const fetchRaw: (address: string, acceptEncoding?: string) => Promise<Reply> = (
  address: string,
  acceptEncoding?: string,
): Promise<Reply> => {
  // node's http, which leaves the body as it was sent.
  return new Promise(
    (resolve: (reply: Reply) => void, reject: (error: Error) => void) => {
      const outgoing: http.ClientRequest = http.get(
        `${origin}${address}`,
        {
          headers: acceptEncoding ? { "accept-encoding": acceptEncoding } : {},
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
    },
  );
};

const copied: (file: string) => Buffer = (file: string): Buffer => {
  return fs.readFileSync(path.join(STATIC_COPY, file));
};

// The address a page links a file by: its content's (Utils/DocsStaticAssets.ts).
const versioned: (file: string) => string = (file: string): string => {
  const version: string = crypto
    .createHash("sha256")
    .update(copied(file))
    .digest("hex")
    .slice(0, 12);

  return `/docs/static/${file}?v=${version}`;
};

const varies: (reply: Reply) => boolean = (reply: Reply): boolean => {
  return String(reply.headers["vary"] || "")
    .toLowerCase()
    .includes("accept-encoding");
};

describe("the docs' own files", () => {
  it("go to a browser that takes brotli as the image compressed them, kept a year at the address a page names", async () => {
    for (const file of ["css/style.css", "js/docs.js"]) {
      const reply: Reply = await fetchRaw(versioned(file), "gzip, deflate, br");

      expect([file, reply.status]).toEqual([file, 200]);
      expect([file, reply.headers["content-encoding"]]).toEqual([file, "br"]);
      expect(reply.body.equals(copied(`${file}.br`))).toBe(true);
      expect(zlib.brotliDecompressSync(reply.body).equals(copied(file))).toBe(
        true,
      );
      expect(reply.headers["cache-control"]).toBe(
        DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
      );
      expect(varies(reply)).toBe(true);
    }

    expect(
      (await fetchRaw(versioned("css/style.css"), "br")).headers[
        "content-type"
      ],
    ).toMatch(/^text\/css/);
    expect(
      (await fetchRaw(versioned("js/docs.js"), "br")).headers["content-type"],
    ).toMatch(/javascript/);
  });

  it("go as their gzip to a browser that takes only gzip, with what serve-static always said where no page names them", async () => {
    const reply: Reply = await fetchRaw("/docs/static/js/docs.js", "gzip");

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("gzip");
    expect(zlib.gunzipSync(reply.body).equals(copied("js/docs.js"))).toBe(true);
    expect(reply.headers["cache-control"]).toBe(
      DOCS_STATIC_DEFAULT_CACHE_CONTROL,
    );
  });

  it("a drawing too, kept the day a picture is", async () => {
    const reply: Reply = await fetchRaw(
      "/docs/static/images/logo-light.svg",
      "br",
    );

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("br");
    expect(reply.headers["content-type"]).toMatch(/^image\/svg\+xml/);
    expect(reply.headers["cache-control"]).toBe(
      DOCS_STATIC_PICTURE_CACHE_CONTROL,
    );
  });

  it("go as they are, with the same headers, to a client that takes neither", async () => {
    const asItIs: Reply = await fetchRaw(versioned("css/style.css"));
    const unversioned: Reply = await fetchRaw("/docs/static/js/docs.js");

    expect(asItIs.status).toBe(200);
    expect(asItIs.headers["content-encoding"]).toBeUndefined();
    expect(asItIs.body.equals(copied("css/style.css"))).toBe(true);
    expect(asItIs.headers["cache-control"]).toBe(
      DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
    );
    expect(varies(asItIs)).toBe(true);
    expect(unversioned.headers["cache-control"]).toBe(
      DOCS_STATIC_DEFAULT_CACHE_CONTROL,
    );
  });

  it("an installer still goes as it is, as text", async () => {
    for (const installer of [
      "host-collector/install.sh",
      "host-collector/install.ps1",
    ]) {
      const reply: Reply = await fetchRaw(
        `/docs/static/scripts/${installer}`,
        "br, gzip",
      );

      expect([installer, reply.status]).toEqual([installer, 200]);
      expect(reply.headers["content-encoding"]).toBeUndefined();
      expect(reply.headers["content-type"]).toBe("text/plain; charset=utf-8");
      expect(reply.body.equals(copied(`scripts/${installer}`))).toBe(true);
    }
  });
});

describe("a site's Tailwind stylesheet", () => {
  it("goes to a browser that takes brotli as the image compressed it, kept a year at its own address", async () => {
    expect(stylesheet).not.toBeNull();

    const reply: Reply = await fetchRaw(stylesheet!.href, "gzip, br");

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("br");
    expect(zlib.brotliDecompressSync(reply.body).toString()).toBe(
      STYLESHEET_CSS,
    );
    expect(reply.headers["content-type"]).toMatch(/^text\/css/);
    expect(reply.headers["cache-control"]).toBe(
      "public, max-age=31536000, immutable",
    );
    expect(varies(reply)).toBe(true);
  });

  it("goes compressed, and no-store, to a page another build drew", async () => {
    const reply: Reply = await fetchRaw(
      "/docs/tailwind/tailwind.0123456789ab.css",
      "gzip",
    );

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBe("gzip");
    expect(zlib.gunzipSync(reply.body).toString()).toBe(STYLESHEET_CSS);
    expect(reply.headers["cache-control"]).toBe("no-store");
  });

  it("goes as it is, with the same headers, to a client that takes neither", async () => {
    const reply: Reply = await fetchRaw(stylesheet!.href);

    expect(reply.status).toBe(200);
    expect(reply.headers["content-encoding"]).toBeUndefined();
    expect(reply.body.toString()).toBe(STYLESHEET_CSS);
    expect(reply.headers["cache-control"]).toBe(
      "public, max-age=31536000, immutable",
    );
  });
});
