/**
 * What a proxy of one's own in front of this ingress needs from it: Caddy,
 * Traefik, HAProxy, Apache or another Nginx that ends TLS, as the Docker
 * Compose guide sets them up.
 *
 * Such a proxy passes OTLP over gRPC on over HTTP/1.1 unless told otherwise.
 * A call's status is a trailer, which nginx writes to an HTTP/1.1 answer of a
 * known length only where add_trailer says there may be some.
 *
 * Another Nginx passes a stream of the App's on piece by piece only when it
 * sees the App's mark, X-Accel-Buffering: no.
 *
 * With nginx on the PATH (the ingress image's own test job).
 */
const assert = require("node:assert/strict");
const http = require("node:http");
const http2 = require("node:http2");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  canConnect,
  nginxSkipReason,
  startNginx,
  wait,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const { after, before, describe } = test;

const HOST = "oneuptime.example.com";
const EXPORT_PATH =
  "/opentelemetry.proto.collector.trace.v1.TraceService/Export";
// One gRPC message of no bytes: not compressed, length 0.
const EMPTY_GRPC_MESSAGE = Buffer.from([0, 0, 0, 0, 0]);
const KEY_HEADER = "x-oneuptime-token";
const REFUSAL = "Missing ingestion token.";

function listening(server) {
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve(server.address().port);
    });
  });
}

function closed(server) {
  return new Promise((resolve) => {
    server.close(resolve);
  });
}

/*
 * The app's OTLP gRPC server: with a key it takes the batch, answers with the
 * length of its message and says the status in the trailers; without one its
 * headers are the whole answer, as gRPC has it for a call refused before
 * anything was read; and the key "breaks" makes it fail after its headers are
 * out.
 */
function startGrpcIngest() {
  const server = http2.createServer();

  server.on("stream", (stream, headers) => {
    stream.resume();
    stream.on("end", () => {
      const key = headers[KEY_HEADER];

      if (!key) {
        stream.respond(
          {
            ":status": 200,
            "content-type": "application/grpc",
            "grpc-status": "16",
            "grpc-message": REFUSAL,
            "content-length": "0",
          },
          { endStream: true },
        );
        return;
      }

      const breaks = key === "breaks";

      stream.respond(
        {
          ":status": 200,
          "content-type": "application/grpc",
          ...(breaks ? {} : { "content-length": EMPTY_GRPC_MESSAGE.length }),
        },
        { waitForTrailers: true },
      );
      stream.on("wantTrailers", () => {
        stream.sendTrailers(
          breaks
            ? { "grpc-status": "14", "grpc-message": "Try again." }
            : { "grpc-status": "0" },
        );
      });
      stream.end(breaks ? undefined : EMPTY_GRPC_MESSAGE);
    });
  });

  return server;
}

// The names and values of a rawHeaders or rawTrailers array that gRPC reads.
function grpcFields(raw) {
  const fields = [];

  for (let index = 0; index < raw.length; index += 2) {
    if (raw[index].toLowerCase().startsWith("grpc-")) {
      fields.push([raw[index].toLowerCase(), raw[index + 1]]);
    }
  }

  return fields;
}

// A call as such a proxy passes it on: HTTP/1.1, with the exporter's headers.
function callOverHttp1(port, headers) {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        method: "POST",
        path: EXPORT_PATH,
        agent: false,
        headers: {
          host: HOST,
          "content-type": "application/grpc",
          te: "trailers",
          ...headers,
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
            message: Buffer.concat(chunks),
            inHeaders: grpcFields(response.rawHeaders),
            inTrailers: grpcFields(response.rawTrailers),
          });
        });
      },
    );

    request.on("error", reject);
    request.end(EMPTY_GRPC_MESSAGE);
  });
}

// The same call over HTTP/2, with whether the headers ended the answer.
function callOverHttp2(port, headers) {
  return new Promise((resolve, reject) => {
    const session = http2.connect(`http://127.0.0.1:${port}`);
    const answer = { inTrailers: null };

    session.on("error", reject);

    const stream = session.request({
      ":method": "POST",
      ":path": EXPORT_PATH,
      ":authority": HOST,
      "content-type": "application/grpc",
      te: "trailers",
      ...headers,
    });

    stream.on("response", (fields, flags) => {
      answer.inHeaders = fields["grpc-status"] ?? null;
      answer.headersEndTheAnswer = Boolean(
        flags & http2.constants.NGHTTP2_FLAG_END_STREAM,
      );
    });
    stream.on("trailers", (fields) => {
      answer.inTrailers = fields["grpc-status"];
    });
    stream.on("error", reject);
    stream.on("close", () => {
      session.close();
      resolve(answer);
    });
    stream.resume();
    stream.end(EMPTY_GRPC_MESSAGE);
  });
}

function environment(overrides) {
  return {
    APP_PORT: "3002",
    HOME_PORT: "1444",
    HOST,
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "127.0.0.1",
    SERVER_APP_HOSTNAME: "127.0.0.1",
    SERVER_INGEST_HOSTNAME: "127.0.0.1",
    SERVER_HOME_HOSTNAME: "127.0.0.1",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
    ...overrides,
  };
}

for (const pools of ["true", "false"]) {
  describe(
    `OTLP over gRPC, passed on over HTTP/1.1, with NGINX_UPSTREAM_KEEPALIVE=${pools}`,
    { skip: nginxSkipReason },
    () => {
      const ingest = startGrpcIngest();
      let nginx;
      let ports;

      before(async () => {
        const ingestPort = await listening(ingest);
        const [grpcPort] = await reservePorts(1);

        nginx = await startNginx(
          environment({
            NGINX_OTLP_GRPC: "true",
            NGINX_UPSTREAM_KEEPALIVE: pools,
          }),
          {
            editRendered: (config) => {
              return config
                .replace(/^(\s*listen\s+)4317\b/m, `$1127.0.0.1:${grpcPort}`)
                .replace(/127\.0\.0\.1:4317\b/g, `127.0.0.1:${ingestPort}`);
            },
          },
        );
        ports = { "HOST's own port": nginx.port, "the gRPC port": grpcPort };
      });

      after(async () => {
        await nginx?.stop();
        await closed(ingest);
      });

      for (const port of ["HOST's own port", "the gRPC port"]) {
        test(`${port}: a batch that OneUptime took is answered with its status`, async () => {
          assert.deepEqual(
            await callOverHttp1(ports[port], { [KEY_HEADER]: "key" }),
            {
              status: 200,
              message: EMPTY_GRPC_MESSAGE,
              inHeaders: [],
              inTrailers: [["grpc-status", "0"]],
            },
          );
        });

        test(`${port}: a refusal says its status and reason after the headers too`, async () => {
          const refusal = [
            ["grpc-status", "16"],
            ["grpc-message", REFUSAL],
          ];

          assert.deepEqual(await callOverHttp1(ports[port], {}), {
            status: 200,
            message: Buffer.alloc(0),
            inHeaders: refusal,
            inTrailers: refusal,
          });
        });

        test(`${port}: a status that came as a trailer is passed on once`, async () => {
          const answer = await callOverHttp1(ports[port], {
            [KEY_HEADER]: "breaks",
          });

          assert.deepEqual(answer.inHeaders, []);
          assert.deepEqual(answer.inTrailers, [
            ["grpc-status", "14"],
            ["grpc-message", "Try again."],
          ]);
        });
      }

      test("over HTTP/2 a refusal's headers still end the answer, as gRPC clients require", async () => {
        assert.deepEqual(await callOverHttp2(ports["the gRPC port"], {}), {
          inHeaders: "16",
          headersEndTheAnswer: true,
          inTrailers: null,
        });
        assert.deepEqual(
          await callOverHttp2(ports["the gRPC port"], { [KEY_HEADER]: "key" }),
          { inHeaders: null, headersEndTheAnswer: false, inTrailers: "0" },
        );
      });
    },
  );
}

describe("the App's mark of a stream", { skip: nginxSkipReason }, () => {
  const STREAMS = ["/mcp/events", "/api/telemetry-exception/ai-explanation/1"];
  const app = http.createServer((request, response) => {
    response.writeHead(
      200,
      STREAMS.includes(request.url) ? { "X-Accel-Buffering": "no" } : {},
    );
    response.end();
  });
  let nginx;

  before(async () => {
    nginx = await startNginx(
      environment({ APP_PORT: String(await listening(app)) }),
    );
  });

  after(async () => {
    await nginx?.stop();
    await closed(app);
  });

  for (const [url, mark] of [
    ...STREAMS.map((stream) => {
      return [stream, "no"];
    }),
    ["/api/status", undefined],
  ]) {
    test(`${url} is passed on ${mark ? "with it" : "without one, as the App sent it"}`, async () => {
      const response = await new Promise((resolve, reject) => {
        http
          .get(
            {
              host: "127.0.0.1",
              port: nginx.port,
              path: url,
              agent: false,
              headers: { host: HOST },
            },
            resolve,
          )
          .on("error", reject);
      });

      response.resume();
      assert.equal(response.statusCode, 200);
      assert.equal(response.headers["x-accel-buffering"], mark);
    });
  }
});
