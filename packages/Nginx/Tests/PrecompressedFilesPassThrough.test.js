/**
 * A frontend's files, compressed when they were built, go through the
 * ingress as the App sends them (#12392).
 *
 * The App answers a request for a script or a stylesheet its build compressed
 * with the brotli or the gzip the build wrote beside it, whichever the
 * browser's Accept-Encoding takes, and says which in Content-Encoding
 * (Common/Server/Utils/PrecompressedFiles.ts). nginx's gzip filter leaves an
 * answer that already has a Content-Encoding alone: the ingress, which
 * gzipped each of these files at level 5 for every visitor, now passes the
 * build's bytes on as they are, at their length. What the App sends as it is
 * - an API's JSON, a file too small to compress - the ingress still gzips.
 *
 * Through a real nginx on the shipped config (RealNginx.js), on OneUptime's
 * own host and on a status page's custom domain, in front of a stand-in for
 * the App that answers as it does, with files the build's own module
 * compressed (Common/UI/esbuild-precompress.js).
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const zlib = require("node:zlib");

const { NGINX_DIRECTORY } = require("./NginxConfigParser");
const { nginxSkipReason, startNginx } = require("./RealNginx");

const PACKAGES = path.resolve(NGINX_DIRECTORY, "..");

const EsbuildPrecompress = require(
  path.join(PACKAGES, "Common", "UI", "esbuild-precompress.js"),
);

// A real file a frontend's pages load, as large as a status page's largest chunks.
const TAILWIND_RUNTIME = path.join(
  PACKAGES,
  "Common",
  "Server",
  "Static",
  "Vendor",
  "tailwind",
  "tailwind-3.4.5.js",
);

const ONEUPTIME_HOST = "oneuptime.example.com";
const CUSTOM_DOMAIN = "status.acme.example";

// What a browser sends over https, and over plain http.
const BROWSER_OVER_HTTPS = "gzip, deflate, br, zstd";
const BROWSER_OVER_HTTP = "gzip, deflate";

const IMMUTABLE = "public, max-age=31536000, immutable";

// A stock install's container environment, IPv4 only.
function containerEnvironment(appPort) {
  return {
    APP_PORT: String(appPort),
    HOME_PORT: "1444",
    HOST: ONEUPTIME_HOST,
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "127.0.0.1",
    SERVER_APP_HOSTNAME: "127.0.0.1",
    SERVER_HOME_HOSTNAME: "127.0.0.1",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
  };
}

/*
 * The App, on loopback: a file the build compressed goes as its brotli or
 * its gzip, whichever the request takes, any other as it is. Every request
 * that reaches it is kept, with the Accept-Encoding it came with.
 */
async function startApp(files) {
  const reached = [];

  const server = http.createServer((request, response) => {
    reached.push({
      url: request.url,
      acceptEncoding: request.headers["accept-encoding"],
    });

    const file = files.get(path.basename(request.url || ""));

    if (!file) {
      response.writeHead(404, { "Content-Type": "text/plain" });
      response.end("Not found");
      return;
    }

    const accepted = String(request.headers["accept-encoding"] || "");
    const encoding =
      file.br && /\bbr\b/.test(accepted)
        ? "br"
        : file.gzip && /\bgzip\b/.test(accepted)
          ? "gzip"
          : null;
    const body = encoding ? file[encoding] : file.identity;

    response.writeHead(200, {
      "Content-Type": "application/javascript; charset=utf-8",
      "Content-Length": body.length,
      "Cache-Control": file.cacheControl,
      ...(file.br || file.gzip ? { Vary: "Accept-Encoding" } : {}),
      ...(encoding ? { "Content-Encoding": encoding } : {}),
    });
    response.end(body);
  });

  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    port: server.address().port,
    reached,
    close: () => {
      return new Promise((resolve) => {
        server.close(resolve);
      });
    },
  };
}

// A visitor's GET for `address` on `host`: the bytes as the ingress sent them.
function read(port, host, address, acceptEncoding) {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        method: "GET",
        path: address,
        agent: false,
        headers: {
          Host: host,
          ...(acceptEncoding === undefined
            ? {}
            : { "Accept-Encoding": acceptEncoding }),
        },
      },
      (response) => {
        const chunks = [];
        response.on("data", (chunk) => {
          chunks.push(chunk);
        });
        response.on("end", () => {
          resolve({
            status: response.statusCode,
            headers: response.headers,
            body: Buffer.concat(chunks),
          });
        });
      },
    );

    request.on("error", reject);
    request.end();
  });
}

function varies(reply) {
  return String(reply.headers.vary || "")
    .toLowerCase()
    .split(",")
    .map((field) => {
      return field.trim();
    });
}

let directory = null;
let compressed = null;
let app = null;
let nginx = null;

test.before(async () => {
  if (nginxSkipReason) {
    return;
  }

  // The build's own compression, of a copy of the file.
  directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-precompressed-"),
  );
  const copy = path.join(directory, "chunk-ABCDEFGH.js");
  fs.copyFileSync(TAILWIND_RUNTIME, copy);
  await EsbuildPrecompress.precompressFile(copy);

  compressed = {
    identity: fs.readFileSync(copy),
    br: fs.readFileSync(`${copy}.br`),
    gzip: fs.readFileSync(`${copy}.gz`),
    cacheControl: IMMUTABLE,
  };

  const files = new Map([
    ["chunk-ABCDEFGH.js", compressed],
    ["Index.js", { ...compressed, cacheControl: "public, max-age=0" }],
    ["tailwind-3.4.5.js", compressed],
    // A file the build did not compress: the App sends it as it is.
    [
      "Plain-ABCDEFGH.js",
      { identity: compressed.identity, cacheControl: IMMUTABLE },
    ],
  ]);

  app = await startApp(files);
  nginx = await startNginx(containerEnvironment(app.port));
});

test.after(async () => {
  if (nginx) {
    await nginx.stop();
  }

  if (app) {
    await app.close();
  }

  if (directory) {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

// What a frontend's pages load, on each host they are read on.
const ADDRESSES = [
  // A content-hashed chunk, and the build's entry, which is not.
  [ONEUPTIME_HOST, "/status-page/dist/chunk-ABCDEFGH.js"],
  [ONEUPTIME_HOST, "/dashboard/dist/chunk-ABCDEFGH.js"],
  [ONEUPTIME_HOST, "/dashboard/dist/Index.js"],
  [ONEUPTIME_HOST, "/accounts/assets/js/tailwind-3.4.5.js"],
  // A status page on its own domain.
  [CUSTOM_DOMAIN, "/status-page/dist/chunk-ABCDEFGH.js"],
  [CUSTOM_DOMAIN, "/status-page/dist/Index.js"],
  [CUSTOM_DOMAIN, "/status-page/assets/js/tailwind-3.4.5.js"],
];

test(
  "a browser that takes brotli gets the build's .br as the App sent it, at its length",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const [host, address] of ADDRESSES) {
      const before = app.reached.length;
      const reply = await read(nginx.port, host, address, BROWSER_OVER_HTTPS);

      assert.equal(reply.status, 200, `${host}${address}`);
      assert.equal(
        reply.headers["content-encoding"],
        "br",
        `${host}${address}`,
      );
      assert.ok(
        reply.body.equals(compressed.br),
        `${host}${address}: the build's brotli, not compressed again`,
      );
      assert.equal(
        Number(reply.headers["content-length"]),
        compressed.br.length,
        `${host}${address}`,
      );
      assert.ok(varies(reply).includes("accept-encoding"), `${host}${address}`);

      // The App was asked with the browser's Accept-Encoding, as it was sent.
      assert.deepEqual(app.reached.slice(before), [
        { url: address, acceptEncoding: BROWSER_OVER_HTTPS },
      ]);
    }
  },
);

test(
  "a browser that takes only gzip - any browser over plain http - gets the build's .gz, not gzipped twice",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const [host, address] of ADDRESSES) {
      const reply = await read(nginx.port, host, address, BROWSER_OVER_HTTP);

      assert.equal(reply.status, 200, `${host}${address}`);
      assert.equal(
        reply.headers["content-encoding"],
        "gzip",
        `${host}${address}`,
      );
      assert.ok(reply.body.equals(compressed.gzip), `${host}${address}`);
      assert.equal(
        Number(reply.headers["content-length"]),
        compressed.gzip.length,
        `${host}${address}`,
      );
      assert.ok(
        zlib.gunzipSync(reply.body).equals(compressed.identity),
        `${host}${address}`,
      );
    }
  },
);

test(
  "a client that takes neither gets the file as it is",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const [host, address] of ADDRESSES) {
      const reply = await read(nginx.port, host, address, undefined);

      assert.equal(reply.status, 200, `${host}${address}`);
      assert.equal(reply.headers["content-encoding"], undefined);
      assert.ok(reply.body.equals(compressed.identity), `${host}${address}`);
    }
  },
);

test(
  "a content-hashed chunk sent compressed is still kept a year",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const host of [ONEUPTIME_HOST, CUSTOM_DOMAIN]) {
      for (const acceptEncoding of [BROWSER_OVER_HTTPS, BROWSER_OVER_HTTP]) {
        const reply = await read(
          nginx.port,
          host,
          "/status-page/dist/chunk-ABCDEFGH.js",
          acceptEncoding,
        );

        assert.equal(reply.headers["cache-control"], IMMUTABLE);
      }
    }
  },
);

test(
  "what the App sends as it is, the ingress still gzips for a browser that takes gzip",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    for (const host of [ONEUPTIME_HOST, CUSTOM_DOMAIN]) {
      const reply = await read(
        nginx.port,
        host,
        "/status-page/dist/Plain-ABCDEFGH.js",
        BROWSER_OVER_HTTPS,
      );

      // nginx has no brotli: gzip, at its level 5, every time.
      assert.equal(reply.headers["content-encoding"], "gzip", host);
      assert.ok(!reply.body.equals(compressed.identity), host);
      assert.ok(zlib.gunzipSync(reply.body).equals(compressed.identity), host);
      assert.ok(varies(reply).includes("accept-encoding"), host);

      // Larger than the build's gzip, at level 9, and its brotli.
      assert.ok(reply.body.length > compressed.gzip.length, host);
      assert.ok(reply.body.length > compressed.br.length, host);
    }
  },
);
