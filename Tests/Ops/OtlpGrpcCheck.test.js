"use strict";

/**
 * npm run doctor's check of OTLP over gRPC without TLS (#12977): where it
 * asks (the port ONEUPTIME_OTLP_GRPC_PORT publishes), what it says of each
 * answer, and the call itself, made to real servers on loopback: one that
 * speaks gRPC as the telemetry ingest does, one that speaks HTTP/1.1 only, as
 * the ingress's other ports do, one that never answers, and none.
 */

const http = require("http");
const http2 = require("http2");
const net = require("net");
const {
  DOCS_URL,
  SETTING,
  TRACE_EXPORT_PATH,
  askOtlpGrpc,
  otlpGrpcFindings,
  otlpGrpcTargetOf,
} = require("../../Scripts/Install/OtlpGrpcCheck");

const settingsOf = (entries) => {
  return new Map(Object.entries(entries));
};

describe("where it asks", () => {
  test.each([
    ["4317", { address: "127.0.0.1", port: 4317 }],
    ["14317", { address: "127.0.0.1", port: 14317 }],
    [" 4317 ", { address: "127.0.0.1", port: 4317 }],
    ["127.0.0.1:4317", { address: "127.0.0.1", port: 4317 }],
    ["0.0.0.0:4317", { address: "127.0.0.1", port: 4317 }],
    ["10.0.0.5:4317", { address: "10.0.0.5", port: 4317 }],
    ["[::1]:4317", { address: "::1", port: 4317 }],
    ["[::]:4317", { address: "127.0.0.1", port: 4317 }],
  ])("%s is asked at %o", (value, where) => {
    const target = otlpGrpcTargetOf(settingsOf({ [SETTING]: value }));

    expect({ address: target.address, port: target.port }).toEqual(where);
  });

  // Closed, or a form npm start stops on (Preflight.js says the line to write).
  test.each([[""], ["   "], ["127.0.0.1:"], ["0"], [":"], ["four"], ["70000"]])(
    "%p is not asked",
    (value) => {
      expect(otlpGrpcTargetOf(settingsOf({ [SETTING]: value }))).toBeNull();
    },
  );

  test("a config.env without the setting, from before it, is not asked", () => {
    expect(otlpGrpcTargetOf(settingsOf({}))).toBeNull();
  });
});

describe("what it says", () => {
  const open = settingsOf({ [SETTING]: "4317" });

  test("nothing while the port is closed, whatever came back", () => {
    expect(
      otlpGrpcFindings(settingsOf({ [SETTING]: "" }), {
        error: "ECONNREFUSED",
      }),
    ).toEqual([]);
  });

  test("any grpc-status means the ingress and the ingest answered: UNAUTHENTICATED, for the missing key", () => {
    expect(
      otlpGrpcFindings(open, { httpStatus: 200, grpcStatus: "16" }),
    ).toEqual([
      {
        // The id npm run doctor --json names it by (#12821).
        id: "otlp-grpc-answers",
        level: "ok",
        message:
          "OneUptime takes OTLP over gRPC without TLS at 127.0.0.1:4317 (ONEUPTIME_OTLP_GRPC_PORT): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.",
        fix: null,
        details: [],
      },
    ]);
    expect(
      otlpGrpcFindings(open, { httpStatus: 200, grpcStatus: "0" })[0].message,
    ).toContain("grpc-status 0 OK");
    expect(
      otlpGrpcFindings(open, { httpStatus: 200, grpcStatus: "99" })[0].message,
    ).toContain("grpc-status 99.");
  });

  test("an address of the setting's own is named as it is asked", () => {
    expect(
      otlpGrpcFindings(settingsOf({ [SETTING]: "[::1]:4317" }), {
        httpStatus: 200,
        grpcStatus: "16",
      })[0].message,
    ).toContain("at [::1]:4317 (ONEUPTIME_OTLP_GRPC_PORT)");
  });

  test("nothing answering is a warning, with how to publish the port or close it", () => {
    expect(otlpGrpcFindings(open, { error: "ECONNREFUSED" })).toEqual([
      {
        id: "otlp-grpc-unreachable",
        level: "warn",
        message:
          "Nothing answers OTLP over gRPC at 127.0.0.1:4317, which ONEUPTIME_OTLP_GRPC_PORT publishes (ECONNREFUSED): exporters that send OTLP over gRPC get nothing through.",
        fix: `Run npm start, which publishes the port, then check that the ingress is running: docker compose ps ingress. To close the port instead, leave ONEUPTIME_OTLP_GRPC_PORT empty in config.env. See ${DOCS_URL}`,
        details: [],
      },
    ]);
  });

  test("with NGINX_HTTP2=off, which turns gRPC off on the port too, that is the reason given", () => {
    const [found] = otlpGrpcFindings(
      settingsOf({ [SETTING]: "4317", NGINX_HTTP2: " OFF " }),
      { error: "ERR_HTTP2_ERROR" },
    );

    expect(found.id).toBe("otlp-grpc-http2-off");
    expect(found.level).toBe("warn");
    expect(found.message).toBe(
      "ONEUPTIME_OTLP_GRPC_PORT publishes OTLP over gRPC at 127.0.0.1:4317, but NGINX_HTTP2=off in config.env turns HTTP/2 off there, and gRPC runs over HTTP/2 only: exporters that send OTLP over gRPC get nothing through.",
    );
    expect(found.fix).toContain("Remove NGINX_HTTP2=off from config.env");
  });

  test("the ingress answering for an ingest that does not is said as such", () => {
    const [found] = otlpGrpcFindings(open, {
      httpStatus: 502,
      grpcStatus: null,
    });

    expect(found.id).toBe("otlp-grpc-ingest-down");
    expect(found.level).toBe("warn");
    expect(found.message).toBe(
      "The ingress answers OTLP over gRPC at 127.0.0.1:4317 (ONEUPTIME_OTLP_GRPC_PORT), but the telemetry ingest behind it does not (HTTP 502): telemetry sent over gRPC is lost.",
    );
    expect(found.fix).toContain("docker compose logs app");
  });

  test("an answer without a grpc-status is something else on the port", () => {
    const [found] = otlpGrpcFindings(open, {
      httpStatus: 404,
      grpcStatus: null,
    });

    expect(found.id).toBe("otlp-grpc-port-taken");
    expect(found.level).toBe("warn");
    expect(found.message).toContain(
      "Something answers at 127.0.0.1:4317 (ONEUPTIME_OTLP_GRPC_PORT) with HTTP 404 and no grpc-status",
    );
  });
});

describe("the call, made to real servers", () => {
  const listen = (server) => {
    return new Promise((resolve) => {
      server.listen(0, "127.0.0.1", () => {
        resolve({ address: "127.0.0.1", port: server.address().port });
      });
    });
  };
  const close = (server) => {
    return new Promise((resolve) => {
      server.close(() => {
        resolve();
      });
    });
  };

  test("a gRPC server without TLS, as the ingress passes it the ingest's answer: the grpc-status in its trailers", async () => {
    const asked = [];
    const server = http2.createServer();

    server.on("stream", (stream, headers) => {
      asked.push({
        method: headers[":method"],
        path: headers[":path"],
        contentType: headers["content-type"],
        te: headers.te,
        key: headers["x-oneuptime-token"],
      });
      stream.on("data", () => {});
      stream.on("end", () => {
        stream.respond(
          { ":status": 200, "content-type": "application/grpc" },
          { waitForTrailers: true },
        );
        stream.on("wantTrailers", () => {
          stream.sendTrailers({ "grpc-status": "16" });
        });
        stream.end();
      });
    });

    const target = await listen(server);

    try {
      expect(await askOtlpGrpc(target)).toEqual({
        httpStatus: 200,
        grpcStatus: "16",
      });
      // An exporter's unary call, with no key and no data.
      expect(asked).toEqual([
        {
          method: "POST",
          path: TRACE_EXPORT_PATH,
          contentType: "application/grpc",
          te: "trailers",
          key: undefined,
        },
      ]);
    } finally {
      await close(server);
    }
  });

  test("a grpc-status in the headers alone (a trailers-only answer) counts too", async () => {
    const server = http2.createServer();

    server.on("stream", (stream) => {
      stream.respond(
        {
          ":status": 200,
          "content-type": "application/grpc",
          "grpc-status": "12",
        },
        { endStream: true },
      );
    });

    const target = await listen(server);

    try {
      expect(await askOtlpGrpc(target)).toEqual({
        httpStatus: 200,
        grpcStatus: "12",
      });
    } finally {
      await close(server);
    }
  });

  test("a server that speaks HTTP/1.1 only, as port 80 does, is no answer", async () => {
    const server = http.createServer((request, response) => {
      response.writeHead(400);
      response.end();
    });
    const target = await listen(server);

    try {
      const answer = await askOtlpGrpc(target, { timeoutMs: 3000 });

      expect(answer.grpcStatus).toBeUndefined();
      expect(typeof answer.error).toBe("string");
    } finally {
      await close(server);
    }
  });

  /*
   * While the ingress takes the PROXY protocol (#12980), the doctor's
   * connection opens with a header that names no address, and the call goes
   * on after it: here a server that reads the header off, then hands the
   * connection to a gRPC server, as nginx does.
   */
  test("with the PROXY protocol, the connection opens with PROXY UNKNOWN, and the call goes on after it", async () => {
    const headers = [];
    const grpc = http2.createServer();

    grpc.on("stream", (stream) => {
      stream.on("data", () => {});
      stream.on("end", () => {
        stream.respond(
          { ":status": 200, "content-type": "application/grpc" },
          { waitForTrailers: true },
        );
        stream.on("wantTrailers", () => {
          stream.sendTrailers({ "grpc-status": "16" });
        });
        stream.end();
      });
    });

    const server = net.createServer((socket) => {
      let buffered = Buffer.alloc(0);
      const onData = (chunk) => {
        buffered = Buffer.concat([buffered, chunk]);

        const end = buffered.indexOf("\r\n");

        if (end === -1) {
          return;
        }

        socket.removeListener("data", onData);
        socket.pause();
        headers.push(buffered.subarray(0, end + 2).toString());
        socket.unshift(buffered.subarray(end + 2));
        grpc.emit("connection", socket);
      };

      socket.on("data", onData);
    });
    const target = await listen(server);

    try {
      expect(await askOtlpGrpc(target, { proxyProtocol: true })).toEqual({
        httpStatus: 200,
        grpcStatus: "16",
      });
      expect(headers).toEqual(["PROXY UNKNOWN\r\n"]);
    } finally {
      grpc.close();
      await close(server);
    }
  });

  test("without it, the connection opens with HTTP/2's own preface", async () => {
    const received = [];
    const server = net.createServer((socket) => {
      socket.once("data", (chunk) => {
        received.push(chunk.toString("latin1"));
        socket.destroy();
      });
    });
    const target = await listen(server);

    try {
      await askOtlpGrpc(target, { timeoutMs: 1000 });
      expect(received).toHaveLength(1);
      expect(received[0].startsWith("PRI * HTTP/2.0\r\n")).toBe(true);
    } finally {
      await close(server);
    }
  });

  test("a closed port is ECONNREFUSED", async () => {
    const server = net.createServer();
    const target = await listen(server);

    await close(server);

    expect(await askOtlpGrpc(target)).toEqual({ error: "ECONNREFUSED" });
    // With the PROXY protocol too.
    expect(await askOtlpGrpc(target, { proxyProtocol: true })).toEqual({
      error: "ECONNREFUSED",
    });
  });

  test("a server that never answers is ETIMEDOUT, after the time given", async () => {
    const sockets = [];
    const server = net.createServer((socket) => {
      sockets.push(socket);
    });
    const target = await listen(server);

    try {
      expect(await askOtlpGrpc(target, { timeoutMs: 200 })).toEqual({
        error: "ETIMEDOUT",
      });
    } finally {
      for (const socket of sockets) {
        socket.destroy();
      }

      await close(server);
    }
  });
});
