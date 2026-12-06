/**
 * The PROXY protocol, from a load balancer in front (#12980).
 *
 * A load balancer that ends each connection itself - DigitalOcean's,
 * Hetzner's, Linode's, an AWS Classic Load Balancer, HAProxy - hands the
 * ingress every visitor from its own address, so OneUptime counted them all
 * as one: one visitor's failed sign-ins locked the others out, and IP
 * allowlists saw the load balancer. With NGINX_PROXY_PROTOCOL "true" the
 * ports people reach the ingress on take only connections that open with
 * the PROXY protocol, and for a connection from
 * NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES the visitor it names is the
 * visitor. This server's own requests come in on 7848, which takes none.
 *
 * These render the template with the real envsubst-on-templates.sh, and,
 * where nginx is on the PATH (the ingress image's own test job), send it
 * connections as a load balancer sends them, with an app behind that says
 * which address it was handed.
 */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const http2 = require("node:http2");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  getDirectives,
  getServerBlocks,
  readTemplate,
  stripComments,
  withoutProxyProtocol,
} = require("./NginxConfigParser");
const {
  nginxSkipReason,
  renderTemplateWithOutput,
  scriptSkipReason,
  startNginx,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const { after, before, describe } = test;

const HOST = "oneuptime.example.com";
const TRUSTED = "10.0.0.0/8, 192.0.2.10 2001:db8::/32";
const TRACE_EXPORT_PATH =
  "/opentelemetry.proto.collector.trace.v1.TraceService/Export";
// One gRPC message of no bytes: not compressed, length 0.
const EMPTY_GRPC_MESSAGE = Buffer.from([0, 0, 0, 0, 0]);

// What the container's own environment would hold, on a kernel without IPv6.
function containerEnvironment(overrides = {}) {
  return {
    APP_PORT: "3002",
    HOME_PORT: "1444",
    HOST,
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

function on(overrides = {}) {
  return {
    NGINX_PROXY_PROTOCOL: "true",
    NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: TRUSTED,
    ...overrides,
  };
}

// Each listen, as nginx reads it: NGINX_LISTEN_OPTIONS, empty, leaves a space.
function listensOf(serverBlock) {
  return getDirectives(serverBlock.body, "listen").map((listen) => {
    return listen.replace(/\s+;$/, ";");
  });
}

function serverWith(rendered, matches) {
  const servers = getServerBlocks(stripComments(rendered)).filter(matches);

  assert.equal(servers.length, 1, String(matches));

  return servers[0];
}

// The servers of a render: the two status-page default servers, the primary and 4317's.
function serversOf(rendered) {
  const listensMatch = (pattern) => {
    return (serverBlock) => {
      return listensOf(serverBlock).some((listen) => {
        return pattern.test(listen);
      });
    };
  };

  return {
    plain: serverWith(
      rendered,
      listensMatch(/^listen (\S*:)?7849 default_server/),
    ),
    tls: serverWith(
      rendered,
      listensMatch(/^listen (\S*:)?7850 ssl default_server/),
    ),
    primary: serverWith(rendered, (serverBlock) => {
      return /server_name\s+localhost\s+ingress/.test(serverBlock.body);
    }),
    otlpGrpc: rendered.includes("# BEGIN otlp-grpc")
      ? serverWith(rendered, listensMatch(/^listen (\S*:)?4317 /))
      : null,
  };
}

// The http{} level of a render: what comes before its first server block.
function httpLevelOf(rendered) {
  const text = stripComments(rendered);

  return text.slice(0, text.search(/^server\s*\{/m));
}

describe("the PROXY protocol, rendered", { skip: scriptSkipReason }, () => {
  for (const setting of [undefined, "", "false", "TRUE", "yes", "1"]) {
    test(`changes nothing while NGINX_PROXY_PROTOCOL is ${JSON.stringify(setting)}`, () => {
      const without = renderTemplateWithOutput(
        withIpv6({ NGINX_OTLP_GRPC: "true" }),
      ).rendered;
      const environment = withIpv6({
        NGINX_OTLP_GRPC: "true",
        NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: TRUSTED,
      });

      if (setting !== undefined) {
        environment.NGINX_PROXY_PROTOCOL = setting;
      }

      const { rendered, stderr } = renderTemplateWithOutput(environment);

      assert.equal(rendered, without);
      assert.ok(!rendered.includes("proxy_protocol"));
      assert.ok(!rendered.includes("7848"));
      assert.ok(!rendered.includes("proxy-protocol"), "no marker is left");
      assert.ok(!rendered.includes("real_ip"));
      assert.doesNotMatch(stderr, /PROXY|proxy_protocol|TRUSTED_ADDRESSES/);
    });
  }

  test("every listen people reach takes it, the IPv6 twins too; the primary's own listens share their sockets", () => {
    const servers = serversOf(
      renderTemplateWithOutput(withIpv6(on({ NGINX_OTLP_GRPC: "true" })))
        .rendered,
    );

    assert.deepEqual(listensOf(servers.plain), [
      "listen 7849 default_server proxy_protocol;",
      "listen [::]:7849 default_server proxy_protocol;",
    ]);
    assert.deepEqual(listensOf(servers.tls), [
      "listen 7850 ssl default_server proxy_protocol;",
      "listen [::]:7850 ssl default_server proxy_protocol;",
    ]);
    assert.deepEqual(listensOf(servers.otlpGrpc), [
      "listen 4317 default_server proxy_protocol;",
      "listen [::]:4317 default_server proxy_protocol;",
    ]);
    // nginx reads proxy_protocol for the whole address and port, from its
    // default_server listen; 7848 is the primary's alone, without it.
    assert.deepEqual(listensOf(servers.primary), [
      "listen 7849;",
      "listen [::]:7849;",
      "listen 7848;",
    ]);
  });

  test("on a kernel without IPv6, the IPv4 listens alone", () => {
    const servers = serversOf(
      renderTemplateWithOutput(containerEnvironment(on())).rendered,
    );

    assert.deepEqual(listensOf(servers.plain), [
      "listen 7849 default_server proxy_protocol;",
    ]);
    assert.deepEqual(listensOf(servers.primary), [
      "listen 7849;",
      "listen 7848;",
    ]);
  });

  test("rides along with NGINX_LISTEN_OPTIONS, on NGINX_LISTEN_ADDRESS", () => {
    const servers = serversOf(
      renderTemplateWithOutput(
        withIpv6(
          on({
            NGINX_LISTEN_ADDRESS: "10.0.0.5:",
            NGINX_LISTEN_OPTIONS: "backlog=4096",
          }),
        ),
      ).rendered,
    );

    assert.deepEqual(listensOf(servers.plain), [
      "listen 10.0.0.5:7849 default_server backlog=4096 proxy_protocol;",
    ]);
    assert.deepEqual(listensOf(servers.tls), [
      "listen 10.0.0.5:7850 ssl default_server backlog=4096 proxy_protocol;",
    ]);
    assert.deepEqual(listensOf(servers.primary), [
      "listen 10.0.0.5:7849;",
      "listen 10.0.0.5:7848;",
    ]);
  });

  test("takes the visitor's address from the protocol for the addresses named, and those alone", () => {
    const { rendered, stderr } = renderTemplateWithOutput(
      containerEnvironment(on()),
    );
    const httpLevel = httpLevelOf(rendered);

    assert.ok(
      httpLevel.includes(
        "\nset_real_ip_from 10.0.0.0/8; set_real_ip_from 192.0.2.10; set_real_ip_from 2001:db8::/32;\n",
      ),
      httpLevel,
    );
    assert.deepEqual(getDirectives(httpLevel, "real_ip_header"), [
      "real_ip_header proxy_protocol;",
    ]);
    assert.equal(
      stripComments(rendered).match(/set_real_ip_from|real_ip_header/g).length,
      4,
      "nowhere else",
    );
    assert.doesNotMatch(stderr, /PROXY_PROTOCOL/);
  });

  // As npm start reads them (Scripts/Install/ProxyProtocolCheck.js).
  const VALID_ENTRIES = [
    "192.0.2.10/32",
    "0.0.0.0/0",
    "2001:db8:0:0:0:0:0:1",
    "1::2:3:4:5:6:7",
    "1:2:3:4:5:6:7::",
    "::2:3:4:5:6:7:8",
    "::1",
    "::/0",
    "fd00::/8",
  ];
  const INVALID_ENTRIES = [
    "lb.example.com",
    "10.0.0.0/33",
    "300.1.1.1",
    "10.0.0",
    "10.0.0.0/8/8",
    "/8",
    "10.0.0.0/",
    ":::",
    "1::2::3",
    ":1::",
    "::1:",
    "12345::",
    "2001:db8:0:0:0:0:0",
    "1:2:3:4:5:6:7:8::",
    "::2:3:4:5:6:7:8:9",
    "*",
    "2001:db8::/129",
  ];

  test("reads every IP address and CIDR range as one, as npm start does", () => {
    const { rendered, stderr } = renderTemplateWithOutput(
      containerEnvironment(
        on({ NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: VALID_ENTRIES.join(",") }),
      ),
    );

    assert.ok(
      httpLevelOf(rendered).includes(
        `\n${VALID_ENTRIES.map((entry) => {
          return `set_real_ip_from ${entry};`;
        }).join(" ")}\n`,
      ),
      httpLevelOf(rendered),
    );
    assert.doesNotMatch(stderr, /PROXY_PROTOCOL/);
  });

  test("leaves out an entry that is no address, and says so", () => {
    const { rendered, stderr } = renderTemplateWithOutput(
      containerEnvironment(
        on({
          NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: `10.0.0.0/8,${INVALID_ENTRIES.join(" ")}`,
        }),
      ),
    );

    assert.ok(
      httpLevelOf(rendered).includes("\nset_real_ip_from 10.0.0.0/8;\n"),
    );

    for (const entry of INVALID_ENTRIES) {
      assert.ok(
        stderr.includes(
          `WARNING: NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES names "${entry}", which is no IP address or CIDR range, so it is left out.`,
        ),
        `${entry}: ${stderr}`,
      );
    }
  });

  test("without an address to trust, it still takes the protocol, keeps every visitor's address as it came, and says so", () => {
    const { rendered, stderr } = renderTemplateWithOutput(
      containerEnvironment(on({ NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: "" })),
    );
    const servers = serversOf(rendered);

    assert.ok(!rendered.includes("real_ip"));
    assert.ok(!rendered.includes("proxy-protocol-realip"));
    assert.deepEqual(listensOf(servers.plain), [
      "listen 7849 default_server proxy_protocol;",
    ]);
    assert.deepEqual(listensOf(servers.primary), [
      "listen 7849;",
      "listen 7848;",
    ]);
    assert.match(
      stderr,
      /WARNING: NGINX_PROXY_PROTOCOL is true, but NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES names no address to take visitors' addresses from, so every visitor keeps the load balancer's\./,
    );
  });

  test("every line it adds to the template is in a block the script strips while it is off", () => {
    const template = readTemplate();
    const stripped = withoutProxyProtocol(template);

    assert.notEqual(stripped, template);
    assert.ok(!stripped.includes("proxy-protocol"));
    assert.ok(!stripped.includes("NGINX_PROXY_PROTOCOL"));
    assert.ok(!stripComments(stripped).includes("real_ip"));
    assert.ok(!stripComments(stripped).includes("7848"));
  });
});

/** A stand-in app that answers with the addresses the ingress handed it. */
function startApp() {
  const server = http.createServer((request, response) => {
    response.writeHead(200, { "Content-Type": "application/json" });
    response.end(
      JSON.stringify({
        forwardedFor: request.headers["x-forwarded-for"] || null,
        realIp: request.headers["x-real-ip"] || null,
      }),
    );
  });

  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      resolve({
        port: server.address().port,
        close: () => {
          return new Promise((done) => {
            server.closeAllConnections();
            server.close(() => {
              done();
            });
          });
        },
      });
    });
  });
}

/*
 * A gRPC ingest on loopback, without TLS, as the app's OTLP gRPC server is:
 * it answers every call with grpc-status 0.
 */
async function startGrpcIngest() {
  const server = http2.createServer();

  server.on("stream", (stream) => {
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
    stop: () => {
      return new Promise((resolve) => {
        server.close(resolve);
      });
    },
  };
}

/*
 * A connection to `port` on loopback that opens with `header`, as a load
 * balancer's does, or with nothing when it is null.
 */
function connectionOpening(port, header) {
  return () => {
    const socket = net.connect({ host: "127.0.0.1", port });

    if (header !== null) {
      socket.write(header);
    }

    return socket;
  };
}

/*
 * GET /api/status of HOST through the ingress on `port`, over a connection
 * that opens with `header`: the addresses the app was handed, or the error
 * the connection ended with.
 */
function getThrough(port, header, headers = {}) {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        path: "/api/status",
        method: "GET",
        headers: { Host: HOST, ...headers },
        // No agent: an agent, even agent: false, opens a connection of its own, without the header.
        createConnection: connectionOpening(port, header),
      },
      (response) => {
        let body = "";

        response.setEncoding("utf8");
        response.on("data", (chunk) => {
          body += chunk;
        });
        response.on("end", () => {
          if (response.statusCode !== 200) {
            reject(new Error(`HTTP ${response.statusCode}: ${body}`));
            return;
          }

          resolve(JSON.parse(body));
        });
      },
    );

    request.setTimeout(10000, () => {
      request.destroy(new Error("request timed out"));
    });
    request.once("error", reject);
    request.end();
  });
}

/*
 * One unary call to the OTLP over gRPC port, as an exporter with insecure:
 * true makes it, over a connection that opens with `header`: its
 * grpc-status, or the error it ended with.
 */
function callGrpc(port, header) {
  return new Promise((resolve, reject) => {
    const session = http2.connect(`http://127.0.0.1:${port}`, {
      createConnection: connectionOpening(port, header),
    });
    let answered = false;
    let grpcStatus = null;

    session.on("error", reject);

    const stream = session.request({
      ":method": "POST",
      ":path": TRACE_EXPORT_PATH,
      "content-type": "application/grpc",
      te: "trailers",
    });

    stream.setTimeout(10000, () => {
      stream.close(http2.constants.NGHTTP2_CANCEL);
      session.destroy(new Error("call timed out"));
    });
    stream.on("response", (headers) => {
      answered = true;
      grpcStatus = headers["grpc-status"] || null;
    });
    stream.on("trailers", (trailers) => {
      grpcStatus = trailers["grpc-status"] || grpcStatus;
    });
    stream.on("data", () => {});
    stream.on("end", () => {
      session.close();

      // A connection nginx drops can end the call too, with no answer.
      if (!answered) {
        reject(new Error("the call ended without an answer"));
        return;
      }

      resolve(grpcStatus);
    });
    stream.on("error", (error) => {
      session.destroy();
      reject(error);
    });
    // A connection nginx drops cancels the call without an error.
    stream.on("close", () => {
      session.destroy();
      reject(new Error(`the call ended without an answer (${stream.rstCode})`));
    });
    stream.end(EMPTY_GRPC_MESSAGE);
  });
}

// What nginx logged while it read its configuration.
function startupLogOf(nginx) {
  const file = path.join(nginx.prefix, "logs", "startup-error.log");

  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
}

/*
 * A real nginx with the PROXY protocol on, behind which loopback is the load
 * balancer (`trusted`), its 7848 and 4317 moved onto free loopback ports.
 */
async function startIngress(trusted, app, ingest) {
  const [localPort, grpcPort] = await reservePorts(2);
  const nginx = await startNginx(
    containerEnvironment({
      APP_PORT: String(app.port),
      SERVER_INGEST_HOSTNAME: "127.0.0.1",
      NGINX_OTLP_GRPC: "true",
      NGINX_PROXY_PROTOCOL: "true",
      NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: trusted,
    }),
    {
      editRendered: (config) => {
        return config
          .replace(/^(\s*listen\s+)7848\b/m, `$1127.0.0.1:${localPort}`)
          .replace(/^(\s*listen\s+)4317\b/m, `$1127.0.0.1:${grpcPort}`)
          .replace(
            /grpc:\/\/127\.0\.0\.1:4317;/g,
            `grpc://127.0.0.1:${ingest.port};`,
          );
      },
    },
  );

  return { nginx, localPort, grpcPort };
}

describe(
  "the PROXY protocol, served by nginx from a load balancer it trusts",
  { skip: nginxSkipReason },
  () => {
    let app;
    let ingest;
    let ingress;

    before(async () => {
      app = await startApp();
      ingest = await startGrpcIngest();
      ingress = await startIngress("127.0.0.1", app, ingest);
    });

    after(async () => {
      if (ingress) {
        await ingress.nginx.stop();
      }

      if (ingest) {
        await ingest.stop();
      }

      if (app) {
        await app.close();
      }
    });

    test("starts without a warning: proxy_protocol on one listen of an address and port is not a redefinition", () => {
      assert.doesNotMatch(startupLogOf(ingress.nginx), /\[(warn|emerg)\]/);
    });

    test("hands the app the visitor the load balancer names, over IPv4 and over IPv6", async () => {
      assert.deepEqual(
        await getThrough(
          ingress.nginx.port,
          "PROXY TCP4 203.0.113.7 10.0.0.2 51234 80\r\n",
        ),
        { forwardedFor: "203.0.113.7", realIp: "203.0.113.7" },
      );
      assert.deepEqual(
        await getThrough(
          ingress.nginx.port,
          "PROXY TCP6 2001:db8::7 2001:db8::2 51234 80\r\n",
        ),
        { forwardedFor: "2001:db8::7", realIp: "2001:db8::7" },
      );
    });

    test("puts the visitor after whatever the visitor wrote in X-Forwarded-For, where TRUSTED_PROXY_HOPS=1 reads it", async () => {
      assert.deepEqual(
        await getThrough(
          ingress.nginx.port,
          "PROXY TCP4 203.0.113.7 10.0.0.2 51234 80\r\n",
          { "X-Forwarded-For": "198.51.100.1" },
        ),
        { forwardedFor: "198.51.100.1, 203.0.113.7", realIp: "203.0.113.7" },
      );
    });

    test("keeps the connection's own address when the load balancer names none", async () => {
      assert.deepEqual(
        await getThrough(ingress.nginx.port, "PROXY UNKNOWN\r\n"),
        { forwardedFor: "127.0.0.1", realIp: "127.0.0.1" },
      );
    });

    test("drops a connection that does not open with it", async () => {
      await assert.rejects(getThrough(ingress.nginx.port, null));
    });

    test("takes this server's own requests on 7848 without it, at the primary, with their own address", async () => {
      assert.deepEqual(await getThrough(ingress.localPort, null), {
        forwardedFor: "127.0.0.1",
        realIp: "127.0.0.1",
      });
      // A connection there that opens with it is no HTTP request.
      await assert.rejects(
        getThrough(
          ingress.localPort,
          "PROXY TCP4 203.0.113.7 10.0.0.2 51234 80\r\n",
        ),
      );
    });

    test("takes OTLP over gRPC on 4317 that opens with it, as npm run doctor sends it, and drops what does not", async () => {
      assert.equal(await callGrpc(ingress.grpcPort, "PROXY UNKNOWN\r\n"), "0");
      await assert.rejects(callGrpc(ingress.grpcPort, null));
    });
  },
);

describe(
  "the PROXY protocol, served by nginx from an address it does not trust",
  { skip: nginxSkipReason },
  () => {
    let app;
    let ingest;
    let ingress;

    before(async () => {
      app = await startApp();
      ingest = await startGrpcIngest();
      ingress = await startIngress("10.0.0.0/8", app, ingest);
    });

    after(async () => {
      if (ingress) {
        await ingress.nginx.stop();
      }

      if (ingest) {
        await ingest.stop();
      }

      if (app) {
        await app.close();
      }
    });

    test("keeps the connection's own address, whatever the protocol names", async () => {
      assert.deepEqual(
        await getThrough(
          ingress.nginx.port,
          "PROXY TCP4 203.0.113.7 10.0.0.2 51234 80\r\n",
        ),
        { forwardedFor: "127.0.0.1", realIp: "127.0.0.1" },
      );
    });
  },
);
