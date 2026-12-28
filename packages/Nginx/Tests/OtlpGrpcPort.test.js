/**
 * OTLP over gRPC without TLS, on a port of its own (#12977).
 *
 * gRPC runs over HTTP/2 only, and on 7849 nginx refuses a cleartext (h2c)
 * preface with a 400: the status-page default server there leaves HTTP/2
 * off. So an exporter set to insecure, and every proxy that ends TLS and
 * passes gRPC on without it (Caddy's h2c transport, nginx's grpc_pass
 * grpc://, Traefik's h2c, ingress-nginx's backend-protocol GRPC), reached
 * OneUptime nowhere. The ingress now has a server of its own on 4317, kept
 * only while NGINX_OTLP_GRPC is "true": HTTP/2 with prior knowledge, the OTLP
 * gRPC services passed on to the ingest as the primary server passes them
 * over TLS, and a 404 for everything else.
 *
 * These render the template with the real envsubst-on-templates.sh, and,
 * where nginx is on the PATH (the ingress image's own test job), send it an
 * exporter's request as a gRPC client sends one, with a gRPC ingest behind.
 */
const assert = require("node:assert/strict");
const http = require("node:http");
const http2 = require("node:http2");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  getDirectives,
  getLocationBlocks,
  getServerBlocks,
  readTemplate,
  stripComments,
} = require("./NginxConfigParser");
const {
  nginxSkipReason,
  renderTemplateWithOutput,
  scriptSkipReason,
  startNginx,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const { after, before, describe } = test;

const OTLP_GRPC_PORT = 4317;
const GRPC_LOCATION = "^~ /opentelemetry.proto.collector.";
const TRACE_EXPORT_PATH =
  "/opentelemetry.proto.collector.trace.v1.TraceService/Export";
// One gRPC message of no bytes: not compressed, length 0.
const EMPTY_GRPC_MESSAGE = Buffer.from([0, 0, 0, 0, 0]);

// What the container's own environment would hold, on a kernel without IPv6.
function containerEnvironment(overrides = {}) {
  return {
    APP_PORT: "3002",
    HOME_PORT: "1444",
    HOST: "oneuptime.example.com",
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
    ...overrides,
  };
}

// The same, on a kernel with IPv6: the script's own file says it has it.
function withIpv6(overrides = {}) {
  return containerEnvironment({
    NGINX_IPV6_SUPPORT_FILE: path.join(
      path.dirname(require.resolve("./NginxConfigParser")),
      "NginxConfigParser.js",
    ),
    ...overrides,
  });
}

function render(environment) {
  return renderTemplateWithOutput(environment);
}

// Each listen, as nginx reads it: NGINX_LISTEN_OPTIONS, empty, leaves a space.
function listensOf(serverBlock) {
  return getDirectives(serverBlock.body, "listen").map((listen) => {
    return listen.replace(/\s+;$/, ";");
  });
}

function otlpGrpcServers(rendered) {
  return getServerBlocks(stripComments(rendered)).filter((serverBlock) => {
    return listensOf(serverBlock).some((listen) => {
      return new RegExp(`(^|[:\\s])${OTLP_GRPC_PORT}(\\s|;|$)`).test(listen);
    });
  });
}

function onlyOtlpGrpcServer(rendered) {
  const servers = otlpGrpcServers(rendered);

  assert.equal(servers.length, 1, "one server listens on 4317");

  return servers[0];
}

function locationBody(serverBlock, spec) {
  const matches = getLocationBlocks(serverBlock.body).filter((location) => {
    return location.spec === spec;
  });

  assert.equal(matches.length, 1, `one location ${spec}`);

  return matches[0].body;
}

// A location's directives, one a line, without comments and blank lines.
function directiveLines(body) {
  return stripComments(body)
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean);
}

function primaryServer(rendered) {
  const servers = getServerBlocks(stripComments(rendered)).filter(
    (serverBlock) => {
      return /server_name\s+localhost\s+ingress/.test(serverBlock.body);
    },
  );

  assert.equal(servers.length, 1, "one primary server");

  return servers[0];
}

describe(
  "the OTLP over gRPC port, rendered",
  { skip: scriptSkipReason },
  () => {
    for (const setting of [undefined, "", "false", "0", "TRUE", "yes"]) {
      test(`is not there while NGINX_OTLP_GRPC is ${JSON.stringify(setting)}`, () => {
        const environment =
          setting === undefined
            ? withIpv6()
            : withIpv6({ NGINX_OTLP_GRPC: setting });
        const { rendered } = render(environment);

        assert.deepEqual(otlpGrpcServers(rendered), []);
        assert.ok(!rendered.includes("otlp-grpc"), "no marker is left behind");
        assert.ok(
          !rendered.includes("NGINX_IPV6_LISTEN_OTLP_GRPC_DIRECTIVE"),
          "no placeholder is left behind",
        );
      });
    }

    test("leaves the rest of the config byte for byte as it was without it", () => {
      const off = render(withIpv6()).rendered;
      const on = render(withIpv6({ NGINX_OTLP_GRPC: "true" })).rendered;
      const begin = on.indexOf("# BEGIN otlp-grpc");

      assert.notEqual(begin, -1);
      assert.equal(on.slice(0, begin), off);
      assert.ok(on.endsWith("# END otlp-grpc\n"));
      assert.ok(off.endsWith("}\n"), "the file still ends on its last server");
    });

    test("listens on 4317 and its IPv6 twin, as the only default server there", () => {
      const server = onlyOtlpGrpcServer(
        render(withIpv6({ NGINX_OTLP_GRPC: "true" })).rendered,
      );

      assert.deepEqual(listensOf(server), [
        "listen 4317 default_server;",
        "listen [::]:4317 default_server;",
      ]);
    });

    test("takes NGINX_LISTEN_OPTIONS, as the other ports' default servers do", () => {
      const server = onlyOtlpGrpcServer(
        render(
          containerEnvironment({
            NGINX_OTLP_GRPC: "true",
            NGINX_LISTEN_OPTIONS: "backlog=4096",
          }),
        ).rendered,
      );

      assert.deepEqual(listensOf(server), [
        "listen 4317 default_server backlog=4096;",
      ]);
    });

    test("listens on NGINX_LISTEN_ADDRESS alone when it names one", () => {
      const server = onlyOtlpGrpcServer(
        render(
          withIpv6({
            NGINX_OTLP_GRPC: "true",
            NGINX_LISTEN_ADDRESS: "10.0.0.5:",
          }),
        ).rendered,
      );

      assert.deepEqual(listensOf(server), [
        "listen 10.0.0.5:4317 default_server;",
      ]);
    });

    test("has no IPv6 twin on a kernel without IPv6", () => {
      const server = onlyOtlpGrpcServer(
        render(containerEnvironment({ NGINX_OTLP_GRPC: "true" })).rendered,
      );

      assert.deepEqual(listensOf(server), ["listen 4317 default_server;"]);
    });

    test("speaks HTTP/2 under NGINX_HTTP2, and says so when it is off", () => {
      const on = render(containerEnvironment({ NGINX_OTLP_GRPC: "true" }));
      const off = render(
        containerEnvironment({ NGINX_OTLP_GRPC: "true", NGINX_HTTP2: "off" }),
      );

      assert.deepEqual(
        getDirectives(onlyOtlpGrpcServer(on.rendered).body, "http2"),
        ["http2 on;"],
      );
      assert.deepEqual(
        getDirectives(onlyOtlpGrpcServer(off.rendered).body, "http2"),
        ["http2 off;"],
      );
      assert.match(
        off.stdout,
        /HTTP\/2 is off on the OTLP over gRPC port too \(NGINX_HTTP2=off\): OTLP over gRPC without TLS stops there/,
      );
      // HTTP/2 off now changes something, so the script no longer says it does not.
      assert.doesNotMatch(off.stdout, /which changes nothing here/);
      assert.doesNotMatch(on.stdout, /HTTP\/2 is off/);
    });

    test("still says HTTP/2 off changes nothing where there is neither HTTPS nor the port", () => {
      const { stdout } = render(containerEnvironment({ NGINX_HTTP2: "off" }));

      assert.match(stdout, /NGINX_HTTP2 is off, which changes nothing here/);
      assert.doesNotMatch(stdout, /OTLP over gRPC port too/);
    });

    test("passes the OTLP gRPC services on exactly as the primary server does over TLS", () => {
      const rendered = render(
        containerEnvironment({ NGINX_OTLP_GRPC: "true" }),
      ).rendered;

      assert.deepEqual(
        directiveLines(
          locationBody(onlyOtlpGrpcServer(rendered), GRPC_LOCATION),
        ),
        directiveLines(locationBody(primaryServer(rendered), GRPC_LOCATION)),
      );
    });

    test("answers every other path with a 404", () => {
      const server = onlyOtlpGrpcServer(
        render(containerEnvironment({ NGINX_OTLP_GRPC: "true" })).rendered,
      );
      const locations = getLocationBlocks(server.body).map((location) => {
        return location.spec;
      });

      assert.deepEqual(locations, [GRPC_LOCATION, "/"]);
      assert.deepEqual(directiveLines(locationBody(server, "/")), [
        "return 404;",
      ]);
    });

    test("names the port on the primary server's gRPC location, where gRPC without TLS was refused", () => {
      const template = readTemplate();
      const grpcLocation = template.indexOf(`location ${GRPC_LOCATION}`);

      assert.ok(
        template
          .slice(grpcLocation, template.indexOf("grpc_pass", grpcLocation))
          .includes("Without TLS, OTLP/gRPC has a port of its own: 4317"),
      );
    });
  },
);

/*
 * A gRPC ingest on loopback, without TLS, as the app's OTLP gRPC server is:
 * it answers every call with grpc-status 0 and notes the paths it was asked.
 */
async function startGrpcIngest() {
  const paths = [];
  const server = http2.createServer();

  server.on("stream", (stream, headers) => {
    paths.push(headers[":path"]);
    stream.on("data", () => {});
    stream.on("end", () => {
      stream.respond(
        { ":status": 200, "content-type": "application/grpc" },
        { waitForTrailers: true },
      );
      stream.on("wantTrailers", () => {
        stream.sendTrailers({ "grpc-status": "0" });
      });
      stream.end(EMPTY_GRPC_MESSAGE);
    });
  });

  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    port: server.address().port,
    paths,
    stop: () => {
      return new Promise((resolve) => {
        server.close(resolve);
      });
    },
  };
}

/*
 * One unary call, as an OpenTelemetry exporter with insecure: true makes
 * it: HTTP/2 with prior knowledge, a POST of one gRPC message.
 */
function callGrpc(port, requestPath) {
  return new Promise((resolve, reject) => {
    const session = http2.connect(`http://127.0.0.1:${port}`);
    const answer = { status: null, grpcStatus: null };

    session.on("error", reject);

    const stream = session.request({
      ":method": "POST",
      ":path": requestPath,
      "content-type": "application/grpc",
      te: "trailers",
    });

    stream.on("response", (headers) => {
      answer.status = headers[":status"];
      answer.grpcStatus = headers["grpc-status"] || null;
    });
    stream.on("trailers", (trailers) => {
      answer.grpcStatus = trailers["grpc-status"] || answer.grpcStatus;
    });
    stream.on("data", () => {});
    stream.on("end", () => {
      session.close();
      resolve(answer);
    });
    stream.on("error", (error) => {
      session.close();
      reject(error);
    });
    stream.end(EMPTY_GRPC_MESSAGE);
  });
}

function getOverHttp1(port, requestPath) {
  return new Promise((resolve, reject) => {
    http
      .get({ host: "127.0.0.1", port, path: requestPath }, (response) => {
        response.resume();
        response.on("end", () => {
          resolve(response.statusCode);
        });
      })
      .on("error", reject);
  });
}

describe(
  "the OTLP over gRPC port, served by nginx",
  { skip: nginxSkipReason },
  () => {
    let ingest;
    let nginx;
    let grpcPort;

    before(async () => {
      ingest = await startGrpcIngest();
      [grpcPort] = await reservePorts(1);
      nginx = await startNginx(
        containerEnvironment({
          NGINX_OTLP_GRPC: "true",
          SERVER_INGEST_HOSTNAME: "127.0.0.1",
        }),
        {
          editRendered: (config) => {
            return config
              .replace(/^(\s*listen\s+)4317\b/m, `$1127.0.0.1:${grpcPort}`)
              .replace(
                /grpc:\/\/127\.0\.0\.1:4317;/g,
                `grpc://127.0.0.1:${ingest.port};`,
              );
          },
        },
      );
    });

    after(async () => {
      if (nginx) {
        await nginx.stop();
      }

      if (ingest) {
        await ingest.stop();
      }
    });

    test("passes an exporter's cleartext call to the ingest, and its grpc-status back", async () => {
      const answer = await callGrpc(grpcPort, TRACE_EXPORT_PATH);

      assert.equal(answer.status, 200);
      assert.equal(answer.grpcStatus, "0");
      assert.deepEqual(ingest.paths, [TRACE_EXPORT_PATH]);
    });

    test("answers 404 to another path, over HTTP/2 and over HTTP/1.1", async () => {
      const before = ingest.paths.length;
      const overHttp2 = await callGrpc(grpcPort, "/api/status");

      assert.equal(overHttp2.status, 404);
      assert.equal(await getOverHttp1(grpcPort, "/"), 404);
      assert.equal(await getOverHttp1(grpcPort, "/api/status"), 404);
      assert.equal(
        ingest.paths.length,
        before,
        "nothing else reaches the ingest",
      );
    });

    test("leaves 7849 as it was: a cleartext gRPC call there is still refused", async () => {
      const answer = await callGrpc(nginx.port, TRACE_EXPORT_PATH).catch(
        (error) => {
          return { error };
        },
      );

      assert.ok(
        answer.error || answer.status !== 200,
        "7849 does not take OTLP over gRPC without TLS",
      );
    });
  },
);
