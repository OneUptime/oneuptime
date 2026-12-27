"use strict";

/*
 * Somebody on the internet, for ProxyRecipes.test.js: opens OneUptime through
 * the proxy under test as browsers, uploads and exporters do, and prints what
 * became of each, as JSON. app.js answers them.
 *
 *   node visitor.js NAME FAMILY HOPS WHAT...
 *
 * NAME is what is opened, over IPv4 or IPv6 (FAMILY 4 or 6). HOPS is
 * TRUSTED_PROXY_HOPS: the address OneUptime counts a visitor by stands so far
 * from the end of X-Forwarded-For. WHAT names the functions below to run.
 */

const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const http2 = require("http2");
const https = require("https");

const [name, family, hops, ...what] = process.argv.slice(2);

// A path with a name in it that has a slash, as the Dashboard's have.
const PAGE = "/dashboard/proxmox/node/qemu%2F100?x=1";
const FORGED_ADDRESS = "198.51.100.66";
const UPLOAD_BYTES = 20 * 1024 * 1024;
const EXPORT_PATH =
  "/opentelemetry.proto.collector.trace.v1.TraceService/Export";

/*
 * One request on a connection of its own: its answer, with the text of each
 * piece and when it came, or the error it ended with.
 */
function ask(options, body) {
  return new Promise((resolve, reject) => {
    const { protocol, ...rest } = {
      host: name,
      family: Number(family),
      agent: false,
      ...options,
    };
    const request = (protocol === "http:" ? http : https).request(rest);

    request.on("response", (answer) => {
      const pieces = [];

      answer.on("data", (piece) => {
        pieces.push({ at: Date.now(), text: piece.toString() });
      });
      answer.on("error", reject);
      answer.on("end", () => {
        resolve({
          status: answer.statusCode,
          headers: answer.headers,
          pieces,
          text: pieces
            .map((piece) => {
              return piece.text;
            })
            .join(""),
        });
      });
    });
    request.on("upgrade", (answer, socket) => {
      resolve({ status: answer.statusCode, socket });
    });
    request.on("error", reject);
    request.end(body);
  });
}

// How the App says that a request arrived.
async function arrived(options, body) {
  const answer = await ask(options, body);

  if (answer.status !== 200) {
    return `HTTP ${answer.status}`;
  }

  const { addresses, ...seen } = JSON.parse(answer.text);
  // OneUptime reads an IPv4 address written as IPv6 as the one it is.
  const visitor = addresses.at(-Number(hops))?.replace("::ffff:", "");

  return { ...seen, visitor };
}

const VISITS = {
  // Where plain HTTP is sent on to.
  async http() {
    const answer = await ask({ protocol: "http:", path: "/?x=1" });

    return answer.headers.location || `HTTP ${answer.status}`;
  },

  // How plain HTTP arrives, where it is not sent on: Let's Encrypt's checks.
  challenge(tls) {
    return arrived({
      ...tls,
      protocol: "http:",
      path: "/.well-known/acme-challenge/token",
    });
  },

  // A visitor who names another address as theirs.
  page(tls) {
    return arrived({
      ...tls,
      path: PAGE,
      headers: { "X-Forwarded-For": FORGED_ADDRESS },
    });
  },

  statusPage(tls) {
    return arrived({ ...tls, path: "/?x=1" });
  },

  async upload(tls) {
    const body = Buffer.alloc(UPLOAD_BYTES);
    const seen = await arrived(
      { ...tls, path: "/api/file", method: "POST" },
      body,
    );

    return seen.received === UPLOAD_BYTES || seen;
  },

  async liveUpdates(tls) {
    const { status, socket } = await ask({
      ...tls,
      path: "/realtime/socket/?EIO=4&transport=websocket",
      headers: {
        Connection: "Upgrade",
        Upgrade: "websocket",
        "Sec-WebSocket-Key": crypto.randomBytes(16).toString("base64"),
        "Sec-WebSocket-Version": "13",
      },
    });

    if (!socket) {
      return `HTTP ${status}`;
    }

    // "ping" in one frame, masked with zeros.
    socket.write(Buffer.from([0x81, 0x84, 0, 0, 0, 0, ...Buffer.from("ping")]));

    let heard = Buffer.alloc(0);

    // The App says "ping" back, in one frame, and closes the connection.
    for await (const piece of socket) {
      heard = Buffer.concat([heard, piece]);
    }

    return heard.subarray(2).toString();
  },

  // Whether the first line of a stream comes before the last one is written.
  async stream(tls) {
    const { pieces, text } = await ask({ ...tls, path: "/mcp/events" });
    const isWhole = text === "data: first\n\ndata: last\n\n";

    return isWhole && pieces.at(-1).at - pieces[0].at > 250;
  },

  async telemetry(tls) {
    return {
      withKey: await exportOverGrpc(tls, { "x-oneuptime-token": "key" }),
      withoutKey: await exportOverGrpc(tls, {}),
    };
  },
};

/*
 * The status of one OTLP call, read as gRPC's clients read it: from the
 * trailers, or from the headers where nothing follows them. An answer with
 * neither has failed for them, whatever its headers say.
 */
function exportOverGrpc(tls, headers) {
  return new Promise((resolve, reject) => {
    const session = http2.connect(`https://${name}`, {
      ...tls,
      family: Number(family),
    });

    session.on("error", reject);

    const call = session.request({
      ":method": "POST",
      ":path": EXPORT_PATH,
      "content-type": "application/grpc",
      te: "trailers",
      ...headers,
    });
    let status = "no status";

    call.on("response", (answer, flags) => {
      if (flags & http2.constants.NGHTTP2_FLAG_END_STREAM) {
        status = answer["grpc-status"];
      }
    });
    call.on("trailers", (trailers) => {
      status = trailers["grpc-status"];
    });
    call.on("error", reject);
    call.on("close", () => {
      session.close();
      resolve(status);
    });
    call.resume();
    call.end(Buffer.alloc(5));
  });
}

(async () => {
  // Pebble makes its root certificate as it starts.
  const root = await ask({
    host: "pebble",
    port: 15000,
    path: "/roots/0",
    rejectUnauthorized: false,
  });
  const tls = {
    servername: name,
    ca: [root.text].concat(
      fs
        .readdirSync("/certificates")
        .filter((file) => {
          return file.endsWith(".crt");
        })
        .map((file) => {
          return fs.readFileSync(`/certificates/${file}`, "utf8");
        }),
    ),
  };
  const seen = {};

  for (const visit of what) {
    try {
      seen[visit] = await VISITS[visit](tls);
    } catch (error) {
      seen[visit] = error.code || String(error);
    }
  }

  process.stdout.write(JSON.stringify(seen));
})();
