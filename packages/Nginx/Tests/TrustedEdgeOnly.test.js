/**
 * HOST only through a trusted edge (NGINX_TRUSTED_EDGE_ONLY).
 *
 * A CDN such as Cloudflare in front of HOST guards it only while nobody can
 * go around it. The ingress's own address takes every connection - status
 * pages and dashboards on custom domains point there directly, and nginx
 * ends their TLS itself - so a client that connected to it and named HOST
 * skipped the CDN. With NGINX_TRUSTED_EDGE_ONLY "true", the primary server
 * (HOST, localhost and ingress) answers 403 to a connection from anywhere but
 * NGINX_TRUSTED_EDGE_ADDRESSES and the private networks of this host and the
 * cluster, while the servers of custom domains (#14866) and the OTLP over
 * gRPC port take every connection as before.
 *
 * It decides by the address the connection reached the ingress from
 * ($realip_remote_addr), never by one a client writes in a header, which
 * real_ip_header can make $remote_addr. Behind a load balancer that sends the
 * PROXY protocol (#12980), every connection is the load balancer's, so it
 * decides by the address the load balancer accepted the connection from, as
 * the protocol names it to nginx.
 *
 * These read the template, render it with the real envsubst-on-templates.sh,
 * and, where nginx is on the PATH (the ingress image's own test job), send a
 * real nginx connections from the edge, from elsewhere and from the cluster.
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  NGINX_DIRECTORY,
  getDirectives,
  getServerBlocks,
  readTemplate,
  stripComments,
  withoutOtlpGrpcPort,
  withoutTrustedEdgeOnly,
} = require("./NginxConfigParser");
const {
  nginxSkipReason,
  renderTemplateWithOutput,
  scriptSkipReason,
  startNginx,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const { describe } = test;

const HOST = "oneuptime.example.com";
const CUSTOM_DOMAIN = "status.customer.test";
// Two of Cloudflare's published ranges, the chart's default edge.
const EDGE_ADDRESSES = "173.245.48.0/20, 2400:cb00::/32";
const EDGE_IPV4 = "173.245.48.10";
const EDGE_IPV6 = "2400:cb00::10";
// Documentation addresses (RFC 5737, RFC 3849): anywhere but the edge.
const ELSEWHERE_IPV4 = "198.51.100.42";
const ELSEWHERE_IPV6 = "2001:db8::42";

const CHART_VALUES = path.resolve(
  NGINX_DIRECTORY,
  "..",
  "..",
  "HelmChart",
  "Public",
  "oneuptime",
  "values.yaml",
);

// What the container's own environment would hold, on a kernel without IPv6.
function containerEnvironment(overrides = {}) {
  return {
    APP_PORT: "3002",
    HOME_PORT: "1444",
    HOST,
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "127.0.0.11",
    NGINX_UPSTREAM_KEEPALIVE: "false",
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

// The text of each trusted-edge-only block, markers left out.
function trustedEdgeBlocks(source) {
  return [
    ...source.matchAll(
      /^[ \t]*# BEGIN trusted-edge-only\n([\s\S]*?)^[ \t]*# END trusted-edge-only\n/gm,
    ),
  ].map((match) => {
    return match[1];
  });
}

/*
 * A geo block's body, comments left out: from its header to the "}" that
 * closes it, alone on its line (the template's placeholder for the edge's
 * lines has braces of its own).
 */
function geoBody(source, header) {
  const clean = stripComments(source);
  const start = clean.indexOf(header);

  assert.ok(start !== -1, `missing ${header}`);

  const open = clean.indexOf("{", start + header.length - 1);
  const close = clean.indexOf("\n}", open);

  assert.ok(open !== -1 && close !== -1, `unterminated ${header}`);

  return clean.slice(open + 1, close);
}

// Each "network value;" line of a geo body, and its default.
function geoEntries(body) {
  const entries = [];
  let defaultValue = null;

  for (const rawLine of body.split("\n")) {
    const line = rawLine.trim();

    if (!line) {
      continue;
    }

    const entry = /^(\S+)\s+(\S+);$/.exec(line);

    if (entry && entry[1] === "default") {
      defaultValue = entry[2];
    } else if (entry) {
      entries.push({ network: entry[1], value: entry[2] });
    } else {
      entries.push({ line });
    }
  }

  return { defaultValue, entries };
}

// The edge's networks in a render's geo: the lines after the private ones.
const PEER_GEO_HEADER = "geo $oneuptime_peer_address $oneuptime_peer_trusted {";
const INTERNAL_GEO_HEADER = "geo $remote_addr $oneuptime_is_internal_client {";

function readServers(source) {
  const serverBlocks = getServerBlocks(withoutOtlpGrpcPort(source));
  const primary = serverBlocks.find((block) => {
    return getDirectives(block.body, "server_name").some((directive) => {
      return directive.startsWith("server_name localhost ingress");
    });
  });

  assert.ok(primary, "expected the primary server block");

  const defaults = serverBlocks.filter((block) => {
    return block !== primary;
  });

  assert.equal(defaults.length, 2, "expected two custom-domain servers");

  return { primary, defaults };
}

const REFUSAL =
  /if\s*\(\$oneuptime_peer_trusted\s*=\s*0\)\s*\{\s*return\s+403;\s*\}/;

/*
 * nginx.trustedEdge.addresses in the chart's values.yaml: the chart's
 * default edge. Read line by line, as the Nginx tests install no YAML
 * parser.
 */
function chartEdgeAddresses() {
  const lines = fs.readFileSync(CHART_VALUES, "utf8").split("\n");
  const start = lines.indexOf("  trustedEdge:");

  assert.ok(start !== -1, "values.yaml has no nginx.trustedEdge");

  const addresses = [];
  let inList = false;

  for (const line of lines.slice(start + 1)) {
    // Past nginx.trustedEdge: a key of nginx's own, or one above it.
    if (/^ {0,3}\S/.test(line)) {
      break;
    }

    if (line === "    addresses:") {
      inList = true;
      continue;
    }

    if (!inList) {
      continue;
    }

    const item = /^ {6}- "?([^"\s#]+)"?\s*(#.*)?$/.exec(line);

    if (item) {
      addresses.push(item[1]);
    } else if (!/^\s*(#.*)?$/.test(line)) {
      break;
    }
  }

  return addresses;
}

function startStubUpstream() {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      const body = JSON.stringify({
        upstream: "app",
        method: req.method,
        url: req.url,
        host: req.headers.host,
        realIp: req.headers["x-real-ip"] || null,
      });

      // A length of its own, so nginx passes the body on whole, not chunked.
      res.writeHead(200, {
        "Content-Type": "application/json",
        "Content-Length": Buffer.byteLength(body),
      });
      res.end(body);
    });

    server.listen(0, "127.0.0.1", () => {
      resolve({
        port: server.address().port,
        stop: () => {
          return new Promise((done) => {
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
 * One request over a connection of its own, from `localAddress` when given,
 * opening with `proxyHeader` (a PROXY protocol line) when given. The request
 * line names `target`, or `path`.
 */
function send({
  port,
  method = "GET",
  path: requestPath = "/",
  target,
  host,
  headers = {},
  proxyHeader,
  localAddress,
}) {
  return new Promise((resolve, reject) => {
    const socket = net.connect(
      { host: "127.0.0.1", port, localAddress },
      () => {
        const lines = [];

        if (proxyHeader) {
          lines.push(proxyHeader);
        }

        lines.push(`${method} ${target || requestPath} HTTP/1.1`);
        lines.push(`Host: ${host}`);

        for (const [name, value] of Object.entries(headers)) {
          lines.push(`${name}: ${value}`);
        }

        lines.push("Connection: close", "Content-Length: 0", "", "");
        socket.write(lines.join("\r\n"));
      },
    );
    let raw = "";

    socket.setEncoding("utf8");
    socket.setTimeout(10000, () => {
      socket.destroy(new Error(`${method} ${requestPath} timed out`));
    });
    socket.on("data", (chunk) => {
      raw += chunk;
    });
    socket.on("error", reject);
    socket.on("end", () => {
      const status = /^HTTP\/1\.[01] (\d{3})/.exec(raw);

      resolve({
        status: status ? Number(status[1]) : 0,
        body: raw.slice(raw.indexOf("\r\n\r\n") + 4),
        raw,
      });
    });
  });
}

function proxyLine(address) {
  return address.includes(":")
    ? `PROXY TCP6 ${address} ::1 54321 80`
    : `PROXY TCP4 ${address} 10.0.0.1 54321 80`;
}

function assertServed(response, what) {
  assert.equal(response.status, 200, `${what}: ${response.raw}`);
  assert.match(response.body, /"upstream":"app"/, `${what} reaches the app`);
}

function assertRefused(response, what) {
  assert.equal(response.status, 403, `${what}: ${response.raw}`);
  assert.doesNotMatch(
    response.body,
    /"upstream"/,
    `${what} never reaches the app`,
  );
}

// Whether this host can open a connection from `localAddress` (Linux can, from all of 127.0.0.0/8).
function canConnectFrom(localAddress) {
  return new Promise((resolve) => {
    const server = net.createServer((socket) => {
      socket.destroy();
    });

    server.listen(0, "127.0.0.1", () => {
      const socket = net.connect({
        host: "127.0.0.1",
        port: server.address().port,
        localAddress,
      });

      socket.once("connect", () => {
        socket.destroy();
        server.close();
        resolve(true);
      });
      socket.once("error", () => {
        server.close();
        resolve(false);
      });
    });
  });
}

/*
 * The rendered config with loopback left out of the trusted networks, so a
 * test's connections from 127.0.0.0/8 stand in for the edge and for the rest
 * of the Internet. The internal-host geo keeps its own.
 */
function withoutLoopbackTrusted(config) {
  const edited = config.replace(
    /(geo \$oneuptime_peer_address \$oneuptime_peer_trusted \{[^}]*?)\n[ \t]*127\.0\.0\.0\/8[ \t]+1;/,
    "$1",
  );

  assert.notEqual(edited, config, "expected loopback in the trusted geo");

  return edited;
}

describe("HOST only through a trusted edge (NGINX_TRUSTED_EDGE_ONLY)", () => {
  test("the template decides by the address the connection came from, never by a header", () => {
    const template = readTemplate();
    const blocks = trustedEdgeBlocks(template);

    assert.equal(
      blocks.length,
      2,
      "expected the http{} block and the primary server's",
    );

    const httpBlock = stripComments(blocks[0]);

    /*
     * $realip_remote_addr is the connection's own address, which
     * real_ip_header never rewrites. Over the PROXY protocol
     * ($proxy_protocol_addr set), the load balancer's connection is the
     * one nginx accepted, and $remote_addr the address it names, which
     * nginx takes only from NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES.
     */
    assert.match(
      httpBlock,
      /map\s+\$proxy_protocol_addr\s+\$oneuptime_peer_address\s*\{\s*""\s+\$realip_remote_addr;\s*default\s+\$remote_addr;\s*\}/,
    );

    const peerGeo = geoEntries(geoBody(httpBlock, PEER_GEO_HEADER));

    assert.equal(peerGeo.defaultValue, "0", "everyone else is refused");
    // geo's proxy directives read X-Forwarded-For, which a client writes.
    assert.ok(
      !peerGeo.entries.some((entry) => {
        return /^proxy/.test(entry.network || entry.line);
      }),
      "the geo must not take addresses from X-Forwarded-For",
    );
    assert.doesNotMatch(httpBlock, /\$http_/, "no header decides");

    // The private networks are the ones the internal-host guard trusts.
    const internal = geoEntries(geoBody(template, INTERNAL_GEO_HEADER));
    const privateNetworks = peerGeo.entries.filter((entry) => {
      return entry.network;
    });

    assert.deepEqual(privateNetworks, internal.entries);
    assert.deepEqual(peerGeo.entries.at(-1), {
      line: "${NGINX_TRUSTED_EDGE_GEO_ENTRIES}",
    });

    // The primary server refuses before any location; it alone does.
    const { primary, defaults } = readServers(template);

    assert.match(primary.body, REFUSAL);
    assert.ok(
      primary.body.search(REFUSAL) < primary.body.search(/^\s*location\b/m),
      "the refusal comes before the primary server's locations",
    );
    assert.match(stripComments(blocks[1]), REFUSAL);

    for (const server of defaults) {
      assert.doesNotMatch(server.body, /oneuptime_peer/);
    }

    const otlpGrpc = /# BEGIN otlp-grpc\n([\s\S]*?)# END otlp-grpc\n/.exec(
      template,
    );

    assert.ok(otlpGrpc, "expected the OTLP over gRPC server");
    assert.doesNotMatch(otlpGrpc[1], /oneuptime_peer/);

    // Stripped, nothing of it is left.
    assert.doesNotMatch(
      withoutTrustedEdgeOnly(template),
      /oneuptime_peer|realip_remote_addr|NGINX_TRUSTED_EDGE/,
    );
  });

  test(
    "off unless exactly true: the render holds nothing of it, addresses or not",
    { skip: scriptSkipReason },
    () => {
      const baseline = renderTemplateWithOutput(containerEnvironment());

      assert.doesNotMatch(
        baseline.rendered,
        /oneuptime_peer|realip_remote_addr|trusted-edge|NGINX_TRUSTED_EDGE/,
      );

      for (const setting of [undefined, "", "false", "TRUE", "1", "yes"]) {
        const environment = containerEnvironment({
          NGINX_TRUSTED_EDGE_ADDRESSES: EDGE_ADDRESSES,
        });

        if (setting !== undefined) {
          environment.NGINX_TRUSTED_EDGE_ONLY = setting;
        }

        const { rendered, stdout, stderr } =
          renderTemplateWithOutput(environment);

        assert.equal(
          rendered,
          baseline.rendered,
          `NGINX_TRUSTED_EDGE_ONLY=${setting} changes nothing`,
        );
        assert.doesNotMatch(`${stdout}${stderr}`, /TRUSTED_EDGE/);
      }
    },
  );

  test(
    "on: the geo lists each address once, leaves out what is none, and only the primary server refuses",
    { skip: scriptSkipReason },
    () => {
      const { rendered, stdout, stderr } = renderTemplateWithOutput(
        containerEnvironment({
          NGINX_TRUSTED_EDGE_ONLY: "true",
          NGINX_TRUSTED_EDGE_ADDRESSES:
            "173.245.48.0/20, 2400:cb00::/32,edge.example.com,173.245.48.0/20  2a06:98c0::/29,192.0.2.10:443,10.0.0.0/33",
        }),
      );
      const peerGeo = geoEntries(geoBody(rendered, PEER_GEO_HEADER));
      const internal = geoEntries(geoBody(rendered, INTERNAL_GEO_HEADER));

      assert.deepEqual(
        peerGeo.entries.slice(internal.entries.length),
        [
          { network: "173.245.48.0/20", value: "1" },
          { network: "2400:cb00::/32", value: "1" },
          { network: "2a06:98c0::/29", value: "1" },
        ],
        "each address once, in the order given",
      );

      for (const left of [
        "edge.example.com",
        "192.0.2.10:443",
        "10.0.0.0/33",
      ]) {
        assert.match(
          stderr,
          new RegExp(
            `WARNING: NGINX_TRUSTED_EDGE_ADDRESSES names "${left.replace(/[.]/g, "\\.")}", which is no IP address or CIDR range, so it is left out\\.`,
          ),
        );
      }

      assert.match(
        stdout,
        /oneuptime\.example\.com answers 403 to a connection from anywhere but the 3 addresses and ranges of NGINX_TRUSTED_EDGE_ADDRESSES/,
      );
      assert.doesNotMatch(
        rendered,
        /\$\{NGINX_TRUSTED_EDGE[A-Z_]*\}/,
        "nothing of the setting left dangling",
      );

      const { primary, defaults } = readServers(rendered);

      assert.match(primary.body, REFUSAL);

      for (const server of defaults) {
        assert.doesNotMatch(server.body, /oneuptime_peer/);
      }
    },
  );

  test(
    "takes no nginx syntax from the setting: only addresses reach the config",
    { skip: scriptSkipReason },
    () => {
      const { rendered, stderr } = renderTemplateWithOutput(
        containerEnvironment({
          NGINX_TRUSTED_EDGE_ONLY: "true",
          NGINX_TRUSTED_EDGE_ADDRESSES:
            "173.245.48.0/20 1; } server { listen 9999; } geo $x $y { *",
        }),
      );
      const peerGeo = geoEntries(geoBody(rendered, PEER_GEO_HEADER));
      const internal = geoEntries(geoBody(rendered, INTERNAL_GEO_HEADER));

      assert.deepEqual(peerGeo.entries.slice(internal.entries.length), [
        { network: "173.245.48.0/20", value: "1" },
      ]);
      assert.doesNotMatch(rendered, /listen 9999/);
      assert.match(stderr, /names "1;", which is no IP address/);
      assert.match(stderr, /names "\*", which is no IP address/);
    },
  );

  test(
    "with no address, HOST answers only this host and the cluster, and the script says so",
    { skip: scriptSkipReason },
    () => {
      for (const addresses of [undefined, "", " , ", "not-an-address"]) {
        const environment = containerEnvironment({
          NGINX_TRUSTED_EDGE_ONLY: "true",
        });

        if (addresses !== undefined) {
          environment.NGINX_TRUSTED_EDGE_ADDRESSES = addresses;
        }

        const { rendered, stderr } = renderTemplateWithOutput(environment);
        const peerGeo = geoEntries(geoBody(rendered, PEER_GEO_HEADER));
        const internal = geoEntries(geoBody(rendered, INTERNAL_GEO_HEADER));

        assert.deepEqual(
          peerGeo.entries.filter((entry) => {
            return entry.network;
          }),
          internal.entries,
          `${addresses}: the private networks alone`,
        );
        assert.match(readServers(rendered).primary.body, REFUSAL);
        assert.match(
          stderr,
          /WARNING: NGINX_TRUSTED_EDGE_ONLY is true, but NGINX_TRUSTED_EDGE_ADDRESSES names no address or range, so oneuptime\.example\.com answers only this host, the cluster and its private networks: everyone else gets 403\./,
        );
      }
    },
  );

  test(
    "warns where it guards nothing: the PROXY protocol with no address to trust, and HOST localhost",
    { skip: scriptSkipReason },
    () => {
      const proxyWarning =
        /WARNING: NGINX_TRUSTED_EDGE_ONLY is true and the PROXY protocol is on, but NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES names no address/;
      const hostWarning =
        /WARNING: NGINX_TRUSTED_EDGE_ONLY is true, but HOST is "localhost", which no CDN proxies, so it guards nothing\./;

      const untrusted = renderTemplateWithOutput(
        containerEnvironment({
          NGINX_TRUSTED_EDGE_ONLY: "true",
          NGINX_TRUSTED_EDGE_ADDRESSES: EDGE_ADDRESSES,
          NGINX_PROXY_PROTOCOL: "true",
        }),
      );

      assert.match(untrusted.stderr, proxyWarning);

      const trusted = renderTemplateWithOutput(
        containerEnvironment({
          NGINX_TRUSTED_EDGE_ONLY: "true",
          NGINX_TRUSTED_EDGE_ADDRESSES: EDGE_ADDRESSES,
          NGINX_PROXY_PROTOCOL: "true",
          NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: "10.0.0.0/8",
        }),
      );

      assert.doesNotMatch(trusted.stderr, proxyWarning);
      assert.doesNotMatch(trusted.stderr, hostWarning);

      const local = renderTemplateWithOutput(
        containerEnvironment({
          HOST: "localhost",
          NGINX_TRUSTED_EDGE_ONLY: "true",
          NGINX_TRUSTED_EDGE_ADDRESSES: EDGE_ADDRESSES,
        }),
      );

      assert.match(local.stderr, hostWarning);
    },
  );

  test(
    "the chart's default edge, Cloudflare's published ranges, reaches the geo whole",
    { skip: scriptSkipReason },
    () => {
      const addresses = chartEdgeAddresses();

      assert.ok(
        addresses.some((address) => {
          return !address.includes(":");
        }) &&
          addresses.some((address) => {
            return address.includes(":");
          }),
        `expected IPv4 and IPv6 ranges: ${addresses.join(", ")}`,
      );

      const { rendered, stderr } = renderTemplateWithOutput(
        containerEnvironment({
          NGINX_TRUSTED_EDGE_ONLY: "true",
          // As the chart hands them over: joined by commas.
          NGINX_TRUSTED_EDGE_ADDRESSES: addresses.join(","),
        }),
      );
      const peerGeo = geoEntries(geoBody(rendered, PEER_GEO_HEADER));
      const internal = geoEntries(geoBody(rendered, INTERNAL_GEO_HEADER));

      assert.deepEqual(
        peerGeo.entries.slice(internal.entries.length).map((entry) => {
          return entry.network;
        }),
        addresses,
      );
      assert.doesNotMatch(stderr, /WARNING/);
    },
  );

  test(
    "live nginx, behind the PROXY protocol: HOST serves the edge and the cluster and refuses the rest, and custom domains serve everyone",
    { skip: nginxSkipReason },
    async () => {
      const upstream = await startStubUpstream();
      let instance;

      try {
        const [localPort] = await reservePorts(1);

        instance = await startNginx(
          containerEnvironment({
            APP_PORT: String(upstream.port),
            HOME_PORT: String(upstream.port),
            NGINX_PROXY_PROTOCOL: "true",
            NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: "127.0.0.1",
            NGINX_TRUSTED_EDGE_ONLY: "true",
            NGINX_TRUSTED_EDGE_ADDRESSES: EDGE_ADDRESSES,
          }),
          {
            editRendered: (config) => {
              return config.replace(
                /^(\s*listen\s+)7848\b/gm,
                `$1127.0.0.1:${localPort}`,
              );
            },
          },
        );

        const ask = (address, request) => {
          return send({
            port: instance.port,
            host: HOST,
            proxyHeader: proxyLine(address),
            ...request,
          });
        };

        // The edge, over IPv4 and IPv6: HOST's pages and APIs.
        for (const address of [EDGE_IPV4, EDGE_IPV6]) {
          for (const [method, requestPath] of [
            ["GET", "/"],
            ["POST", "/identity/login"],
            ["GET", "/api/version"],
          ]) {
            assertServed(
              await ask(address, { method, path: requestPath }),
              `the edge (${address}) ${method} ${requestPath}`,
            );
          }
        }

        // Anywhere else: refused, whatever it names HOST by or claims to be.
        for (const address of [ELSEWHERE_IPV4, ELSEWHERE_IPV6]) {
          for (const [method, requestPath] of [
            ["GET", "/"],
            ["GET", "/dashboard/"],
            ["POST", "/identity/login"],
            ["GET", "/api/version"],
          ]) {
            assertRefused(
              await ask(address, { method, path: requestPath }),
              `${address} ${method} ${requestPath}`,
            );
          }

          for (const host of [
            "OneUptime.Example.Com",
            "oneuptime.example.com:80",
            "oneuptime.example.com.",
            "localhost",
            "ingress",
          ]) {
            assertRefused(
              await ask(address, { host }),
              `${address} naming ${host}`,
            );
          }

          assertRefused(
            await ask(address, {
              target: `http://${HOST}/identity/login`,
              method: "POST",
              host: CUSTOM_DOMAIN,
            }),
            `${address} naming HOST in the request line`,
          );
          assertRefused(
            await ask(address, {
              headers: {
                "X-Forwarded-For": EDGE_IPV4,
                "X-Real-IP": EDGE_IPV4,
                "CF-Connecting-IP": EDGE_IPV4,
              },
            }),
            `${address} claiming the edge's address in headers`,
          );

          // Status pages and dashboards on custom domains: as before.
          for (const [method, requestPath] of [
            ["GET", "/"],
            [
              "GET",
              "/status-page-api/overview/00000000-0000-4000-8000-000000000001",
            ],
            ["POST", "/status-page-identity-api/login"],
            ["POST", "/otlp/v1/traces"],
          ]) {
            assertServed(
              await ask(address, {
                method,
                path: requestPath,
                host: CUSTOM_DOMAIN,
              }),
              `${address} ${method} ${requestPath} on a custom domain`,
            );
          }
        }

        // The cluster and its private networks.
        for (const address of [
          "10.1.2.3",
          "172.18.0.5",
          "192.168.1.20",
          "100.64.0.9",
          "fd00::5",
        ]) {
          assertServed(
            await ask(address, { method: "POST", path: "/identity/login" }),
            `the cluster (${address})`,
          );
        }

        // This server's own requests, on 7848 without the protocol.
        assertServed(
          await send({ port: localPort, host: HOST, path: "/api/version" }),
          "this server's own request on 7848",
        );
      } finally {
        if (instance) {
          await instance.stop();
        }

        await upstream.stop();
      }
    },
  );

  test(
    "live nginx, without the PROXY protocol: it decides by the connection's own address, whatever a header says",
    { skip: nginxSkipReason },
    async (t) => {
      if (
        !(await canConnectFrom("127.0.0.2")) ||
        !(await canConnectFrom("127.0.0.3"))
      ) {
        t.skip(
          "this host cannot open connections from 127.0.0.2 and 127.0.0.3",
        );
        return;
      }

      const upstream = await startStubUpstream();
      let instance;

      try {
        // 127.0.0.2 stands in for the edge, 127.0.0.3 for everyone else.
        instance = await startNginx(
          containerEnvironment({
            APP_PORT: String(upstream.port),
            HOME_PORT: String(upstream.port),
            NGINX_TRUSTED_EDGE_ONLY: "true",
            NGINX_TRUSTED_EDGE_ADDRESSES: "127.0.0.2",
          }),
          { editRendered: withoutLoopbackTrusted },
        );

        const edge = { port: instance.port, localAddress: "127.0.0.2" };
        const elsewhere = { port: instance.port, localAddress: "127.0.0.3" };

        assertServed(
          await send({ ...edge, host: HOST, path: "/identity/login" }),
          "the edge's connection",
        );
        assertRefused(
          await send({ ...elsewhere, host: HOST, path: "/identity/login" }),
          "a connection from elsewhere",
        );
        assertRefused(
          await send({
            ...elsewhere,
            host: HOST,
            headers: {
              "X-Forwarded-For": "127.0.0.2",
              "X-Real-IP": "127.0.0.2",
              "CF-Connecting-IP": "127.0.0.2",
            },
          }),
          "a connection from elsewhere that claims the edge's address",
        );
        assertServed(
          await send({ ...elsewhere, host: CUSTOM_DOMAIN }),
          "a custom domain from elsewhere",
        );
      } finally {
        if (instance) {
          await instance.stop();
        }

        await upstream.stop();
      }
    },
  );

  test(
    "live nginx: a real_ip_header that rewrites the client's address from a header moves the decision nowhere",
    { skip: nginxSkipReason },
    async (t) => {
      if (
        !(await canConnectFrom("127.0.0.2")) ||
        !(await canConnectFrom("127.0.0.3"))
      ) {
        t.skip(
          "this host cannot open connections from 127.0.0.2 and 127.0.0.3",
        );
        return;
      }

      const upstream = await startStubUpstream();
      let instance;

      try {
        /*
         * As a deployment that takes the visitor's address from a header its
         * CDN writes would: $remote_addr becomes what X-Forwarded-For says,
         * which may be the edge's own range, or a visitor's anywhere.
         */
        instance = await startNginx(
          containerEnvironment({
            APP_PORT: String(upstream.port),
            HOME_PORT: String(upstream.port),
            NGINX_TRUSTED_EDGE_ONLY: "true",
            NGINX_TRUSTED_EDGE_ADDRESSES: `127.0.0.2,${EDGE_ADDRESSES}`,
          }),
          {
            editRendered: (config) => {
              return `set_real_ip_from 127.0.0.0/8;\nreal_ip_header X-Forwarded-For;\n${withoutLoopbackTrusted(config)}`;
            },
          },
        );

        // From elsewhere, naming an address of the edge's: still refused.
        assertRefused(
          await send({
            port: instance.port,
            localAddress: "127.0.0.3",
            host: HOST,
            headers: { "X-Forwarded-For": EDGE_IPV4 },
          }),
          "a connection from elsewhere whose header names the edge",
        );

        // From the edge, naming a visitor anywhere: served, as that visitor.
        const visitor = await send({
          port: instance.port,
          localAddress: "127.0.0.2",
          host: HOST,
          headers: { "X-Forwarded-For": ELSEWHERE_IPV4 },
        });

        assertServed(visitor, "the edge's connection for a visitor anywhere");
        assert.equal(
          JSON.parse(visitor.body).realIp,
          ELSEWHERE_IPV4,
          "real_ip_header did make the visitor $remote_addr",
        );
      } finally {
        if (instance) {
          await instance.stop();
        }

        await upstream.stop();
      }
    },
  );

  test(
    "live nginx, off as shipped: HOST serves every address, as before",
    { skip: nginxSkipReason },
    async () => {
      const upstream = await startStubUpstream();
      let instance;

      try {
        const [localPort] = await reservePorts(1);

        instance = await startNginx(
          containerEnvironment({
            APP_PORT: String(upstream.port),
            HOME_PORT: String(upstream.port),
            NGINX_PROXY_PROTOCOL: "true",
            NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: "127.0.0.1",
            NGINX_TRUSTED_EDGE_ADDRESSES: EDGE_ADDRESSES,
          }),
          {
            editRendered: (config) => {
              return config.replace(
                /^(\s*listen\s+)7848\b/gm,
                `$1127.0.0.1:${localPort}`,
              );
            },
          },
        );

        assert.doesNotMatch(instance.rendered, /oneuptime_peer/);

        for (const address of [ELSEWHERE_IPV4, ELSEWHERE_IPV6]) {
          assertServed(
            await send({
              port: instance.port,
              host: HOST,
              path: "/identity/login",
              proxyHeader: proxyLine(address),
            }),
            `${address} with the setting off`,
          );
        }
      } finally {
        if (instance) {
          await instance.stop();
        }

        await upstream.stop();
      }
    },
  );
});
