"use strict";

/*
 * A stand-in for OneUptime's App behind the ingress, for
 * ProxyRecipes.test.js: it says of each request how it arrived, which is what
 * a proxy in front of OneUptime can spoil. visitor.js is its other half.
 */

const crypto = require("crypto");
const http = require("http");
const http2 = require("http2");

const [HTTP_PORT, VERIFIED_DOMAIN] = process.argv.slice(2);
const GRPC_PORT = 4317;
const KEY_HEADER = "x-oneuptime-token";
const REFUSAL = "Missing ingestion token.";

const app = http.createServer((request, response) => {
  const url = new URL(request.url, "http://app");

  // What Caddy asks before it orders a certificate for a name.
  if (url.pathname === "/api/status-page/custom-domain-allowed") {
    const isVerified = url.searchParams.get("domain") === VERIFIED_DOMAIN;

    response.writeHead(isVerified ? 200 : 404);
    response.end();
    return;
  }

  // An MCP client's stream: a line now, and one half a second later.
  if (url.pathname === "/mcp/events") {
    response.writeHead(200, {
      "Content-Type": "text/event-stream",
      "X-Accel-Buffering": "no",
    });
    response.write("data: first\n\n");
    setTimeout(() => {
      response.end("data: last\n\n");
    }, 500);
    return;
  }

  let received = 0;

  request.on("data", (chunk) => {
    received += chunk.length;
  });
  request.on("end", () => {
    response.writeHead(200, { "Content-Type": "application/json" });
    response.end(
      JSON.stringify({
        url: request.url,
        host: request.headers.host,
        scheme: request.headers["x-forwarded-proto"],
        addresses: String(request.headers["x-forwarded-for"] || "").split(", "),
        received,
      }),
    );
  });
});

// Live updates: says over the WebSocket what it hears.
app.on("upgrade", (request, socket) => {
  const accept = crypto
    .createHash("sha1")
    .update(
      `${request.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`,
    )
    .digest("base64");

  socket.write(
    [
      "HTTP/1.1 101 Switching Protocols",
      "Upgrade: websocket",
      "Connection: Upgrade",
      `Sec-WebSocket-Accept: ${accept}`,
      "",
      "",
    ].join("\r\n"),
  );
  // One short text frame, masked, as a browser sends it.
  socket.on("data", (frame) => {
    const mask = frame.subarray(2, 6);
    const text = frame.subarray(6).map((byte, index) => {
      return byte ^ mask[index % 4];
    });

    socket.end(Buffer.concat([Buffer.from([0x81, text.length]), text]));
  });
  socket.on("error", () => {});
});

// OTLP over gRPC, as the App answers it: refused with the headers alone, taken
// with the length of its message and the status in the trailers.
const grpc = http2.createServer();

grpc.on("stream", (stream, headers) => {
  stream.on("error", () => {});
  stream.resume();
  stream.on("end", () => {
    const answer = { ":status": 200, "content-type": "application/grpc" };

    if (!headers[KEY_HEADER]) {
      stream.respond(
        { ...answer, "grpc-status": "16", "grpc-message": REFUSAL },
        { endStream: true },
      );
      return;
    }

    stream.respond(
      { ...answer, "content-length": "5" },
      { waitForTrailers: true },
    );
    stream.on("wantTrailers", () => {
      stream.sendTrailers({ "grpc-status": "0" });
    });
    stream.end(Buffer.alloc(5));
  });
});

app.listen(Number(HTTP_PORT));
grpc.listen(GRPC_PORT);
