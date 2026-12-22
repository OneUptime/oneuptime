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
  KUBERNETES_DOCS_REF,
  SETTING,
  TRACE_EXPORT_PATH,
  askOtlpGrpc,
  kubernetesOtlpGrpcEnvOf,
  kubernetesOtlpGrpcFindings,
  kubernetesOtlpGrpcFromHereFindings,
  kubernetesOtlpGrpcServiceOf,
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

describe("on Kubernetes (#13104)", () => {
  const serviceOf = (ports, extra) => {
    return Object.assign(
      {
        spec: { ports: ports },
        status: {},
      },
      extra || {},
    );
  };

  describe("reading the gateway Service (kubernetesOtlpGrpcServiceOf)", () => {
    test("finds the otlp-grpc port and any external IP, hostname or externalIP", () => {
      expect(
        kubernetesOtlpGrpcServiceOf(
          serviceOf(
            [
              { name: "oneuptime-http", port: 80 },
              { name: "otlp-grpc", port: 4317 },
            ],
            {
              status: { loadBalancer: { ingress: [{ ip: "203.0.113.7" }] } },
            },
          ),
        ),
      ).toEqual({ port: 4317, externalAddress: "203.0.113.7" });

      expect(
        kubernetesOtlpGrpcServiceOf(
          serviceOf([{ name: "otlp-grpc", port: 14317 }], {
            status: {
              loadBalancer: {
                ingress: [{ hostname: "a1b2c3.elb.us-east-1.amazonaws.com" }],
              },
            },
          }),
        ),
      ).toEqual({
        port: 14317,
        externalAddress: "a1b2c3.elb.us-east-1.amazonaws.com",
      });

      expect(
        kubernetesOtlpGrpcServiceOf(
          serviceOf([{ name: "otlp-grpc", port: 4317 }], {
            spec: {
              ports: [{ name: "otlp-grpc", port: 4317 }],
              externalIPs: ["198.51.100.4"],
            },
          }),
        ),
      ).toEqual({ port: 4317, externalAddress: "198.51.100.4" });

      expect(
        kubernetesOtlpGrpcServiceOf(
          serviceOf([{ name: "otlp-grpc", port: 4317 }]),
        ),
      ).toEqual({ port: 4317, externalAddress: null });
    });

    test("returns null when the otlp-grpc port is closed or invalid", () => {
      expect(kubernetesOtlpGrpcServiceOf(null)).toBeNull();
      expect(
        kubernetesOtlpGrpcServiceOf(
          serviceOf([
            { name: "oneuptime-http", port: 80 },
            { name: "statuspage-ssl", port: 443 },
          ]),
        ),
      ).toBeNull();
      expect(
        kubernetesOtlpGrpcServiceOf(
          serviceOf([{ name: "otlp-grpc", port: 0 }]),
        ),
      ).toBeNull();
      expect(
        kubernetesOtlpGrpcServiceOf(
          serviceOf([{ name: "otlp-grpc", port: 70000 }]),
        ),
      ).toBeNull();
    });
  });

  describe("reading the gateway env (kubernetesOtlpGrpcEnvOf)", () => {
    test("reads NGINX_PROXY_PROTOCOL and NGINX_HTTP2 from a Pod or Deployment, last entry winning", () => {
      const pod = {
        spec: {
          containers: [
            {
              name: "oneuptime-nginx",
              env: [
                { name: "NGINX_HTTP2", value: "on" },
                { name: "NGINX_PROXY_PROTOCOL", value: "false" },
                { name: "NGINX_PROXY_PROTOCOL", value: "true" },
                { name: "NGINX_HTTP2", value: " OFF " },
              ],
            },
          ],
        },
      };

      expect(kubernetesOtlpGrpcEnvOf(pod)).toEqual({
        proxyProtocol: true,
        http2Off: true,
      });

      const deployment = {
        spec: {
          template: {
            spec: {
              containers: [
                {
                  name: "oneuptime-nginx",
                  env: [
                    { name: "NGINX_HTTP2", value: "on" },
                    { name: "NGINX_PROXY_PROTOCOL", value: "TRUE" },
                  ],
                },
              ],
            },
          },
        },
      };

      // Matches nginx's own envsubst rule: only literal "true" enables PROXY protocol.
      expect(kubernetesOtlpGrpcEnvOf(deployment)).toEqual({
        proxyProtocol: false,
        http2Off: false,
      });

      expect(kubernetesOtlpGrpcEnvOf(null)).toEqual({
        proxyProtocol: false,
        http2Off: false,
      });
    });
  });

  describe("in-cluster findings (kubernetesOtlpGrpcFindings)", () => {
    const base = {
      service: "ou-nginx",
      address: "ou-nginx",
      port: 4317,
      namespace: "prod",
      release: "ou",
      kubectl: "kubectl --context prod-ctx",
      http2Off: false,
      proxyProtocol: false,
    };

    test("returns nothing when no valid port is given", () => {
      expect(
        kubernetesOtlpGrpcFindings(null, { error: "ECONNREFUSED" }),
      ).toEqual([]);
      expect(
        kubernetesOtlpGrpcFindings(Object.assign({}, base, { port: null }), {
          error: "ECONNREFUSED",
        }),
      ).toEqual([]);
    });

    test("any grpc-status is otlp-grpc-answers, ok", () => {
      expect(
        kubernetesOtlpGrpcFindings(base, { httpStatus: 200, grpcStatus: "16" }),
      ).toEqual([
        {
          id: "otlp-grpc-answers",
          component: "nginx",
          level: "ok",
          message:
            "OneUptime takes OTLP over gRPC without TLS at ou-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.",
          fix: null,
          details: [],
        },
      ]);
    });

    test("nginx.http2: false gives otlp-grpc-http2-off when no grpc-status came back", () => {
      const [found] = kubernetesOtlpGrpcFindings(
        Object.assign({}, base, { http2Off: true }),
        { error: "ERR_HTTP2_ERROR" },
      );

      expect(found.id).toBe("otlp-grpc-http2-off");
      expect(found.component).toBe("nginx");
      expect(found.level).toBe("warn");
      expect(found.message).toContain("nginx.http2: false (NGINX_HTTP2=off)");
      expect(found.fix).toContain("Remove nginx.http2: false");
      expect(found.fix).toContain(KUBERNETES_DOCS_REF);
    });

    test("HTTP 502/503/504 without grpc-status is otlp-grpc-ingest-down", () => {
      const [found] = kubernetesOtlpGrpcFindings(base, {
        httpStatus: 503,
        grpcStatus: null,
      });

      expect(found.id).toBe("otlp-grpc-ingest-down");
      expect(found.component).toBe("nginx");
      expect(found.level).toBe("warn");
      expect(found.message).toContain("HTTP 503");
      expect(found.fix).toContain(
        "kubectl --context prod-ctx -n prod logs deploy/ou-app --tail=200",
      );
    });

    test("other HTTP status without grpc-status is otlp-grpc-port-taken", () => {
      const [found] = kubernetesOtlpGrpcFindings(base, {
        httpStatus: 404,
        grpcStatus: null,
      });

      expect(found.id).toBe("otlp-grpc-port-taken");
      expect(found.component).toBe("nginx");
      expect(found.level).toBe("warn");
      expect(found.message).toContain("HTTP 404 and no grpc-status");
      expect(found.fix).toContain(
        "kubectl --context prod-ctx -n prod get pods -l app=ou-nginx",
      );
      expect(found.fix).toContain("older gateway image");
    });

    test("unreachable names the error, pods/logs commands, and PROXY protocol hint when enabled", () => {
      const [plain] = kubernetesOtlpGrpcFindings(base, {
        error: "ECONNREFUSED",
      });

      expect(plain.id).toBe("otlp-grpc-unreachable");
      expect(plain.component).toBe("nginx");
      expect(plain.level).toBe("warn");
      expect(plain.message).toContain("ou-nginx:4317");
      expect(plain.message).toContain("(ECONNREFUSED)");
      expect(plain.fix).not.toContain("PROXY protocol");
      expect(plain.fix).toContain("nginx.ports.otlpGrpc: null");

      const [withProxy] = kubernetesOtlpGrpcFindings(
        Object.assign({}, base, { proxyProtocol: true }),
        { error: "ECONNRESET" },
      );

      expect(withProxy.id).toBe("otlp-grpc-unreachable");
      expect(withProxy.fix).toContain("nginx.proxyProtocol.enabled");
      expect(withProxy.fix).toContain("restart deploy/ou-nginx");
    });
  });

  describe("from-this-computer findings (kubernetesOtlpGrpcFromHereFindings)", () => {
    const base = {
      service: "oneuptime-nginx",
      address: "203.0.113.7",
      port: 4317,
      namespace: "oneuptime",
      release: "oneuptime",
      kubectl: "kubectl",
      proxyProtocol: false,
    };

    test("returns nothing without address or valid port", () => {
      expect(
        kubernetesOtlpGrpcFromHereFindings(
          Object.assign({}, base, { address: "" }),
          { error: "ETIMEDOUT" },
        ),
      ).toEqual([]);
    });

    test("grpc-status answers with otlp-grpc-answers-from-here (brackets IPv6)", () => {
      expect(
        kubernetesOtlpGrpcFromHereFindings(
          Object.assign({}, base, { address: "2001:db8::1" }),
          { httpStatus: 200, grpcStatus: "16" },
        ),
      ).toEqual([
        {
          id: "otlp-grpc-answers-from-here",
          component: "nginx",
          level: "ok",
          message:
            "From this computer, OTLP over gRPC without TLS answers at [2001:db8::1]:4317 (oneuptime-nginx): grpc-status 16 UNAUTHENTICATED.",
          fix: null,
          details: [],
        },
      ]);
    });

    test("502/503/504 gives otlp-grpc-ingest-down-from-here; other HTTP gives otlp-grpc-port-taken-from-here", () => {
      const [down] = kubernetesOtlpGrpcFromHereFindings(base, {
        httpStatus: 502,
        grpcStatus: null,
      });

      expect(down.id).toBe("otlp-grpc-ingest-down-from-here");
      expect(down.level).toBe("warn");

      const [taken] = kubernetesOtlpGrpcFromHereFindings(base, {
        httpStatus: 400,
        grpcStatus: null,
      });

      expect(taken.id).toBe("otlp-grpc-port-taken-from-here");
      expect(taken.level).toBe("warn");
      expect(taken.fix).toContain("HTTP/2 (h2c)");
    });

    test("unreachable gives otlp-grpc-unreachable-from-here and mentions PROXY protocol when enabled", () => {
      const [plain] = kubernetesOtlpGrpcFromHereFindings(base, {
        error: "ETIMEDOUT",
      });

      expect(plain.id).toBe("otlp-grpc-unreachable-from-here");
      expect(plain.level).toBe("warn");
      expect(plain.message).toContain("203.0.113.7:4317");
      expect(plain.fix).not.toContain("PROXY protocol");

      const [withProxy] = kubernetesOtlpGrpcFromHereFindings(
        Object.assign({}, base, { proxyProtocol: true }),
        { error: "ECONNRESET" },
      );

      expect(withProxy.id).toBe("otlp-grpc-unreachable-from-here");
      expect(withProxy.fix).toContain("nginx.proxyProtocol.enabled");
      expect(withProxy.fix).toContain("sends the PROXY protocol on port 4317");
    });
  });
});
