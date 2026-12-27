/**
 * The ingress's connections to the app on a Docker Compose install (#12139).
 *
 * envsubst-on-templates.sh keeps the template's upstream{} pools only when
 * NGINX_UPSTREAM_KEEPALIVE is "true". The Helm chart has set it since #11750;
 * neither compose file did. So on a compose install nginx opened a connection
 * to the app for every request it proxied and closed it after the answer: a
 * TCP handshake and a new socket on both sides every time, and a socket left
 * in TIME_WAIT in the ingress for a minute, about 11,000 of them at 300
 * requests a second. The compose file widened the ingress's port range and
 * let it reuse those sockets, so it would not run out of ports.
 *
 * Compose kept off the pools because nginx used to resolve a pooled server's
 * name once, as it started, and the app's container can come back from a
 * recreate at a new address. Since 1.27.3 nginx looks a server marked
 * `resolve` up again at its resolver's `valid` interval, 30 seconds here, and
 * starts while the name does not resolve. The script marks every pooled
 * server so.
 *
 * Now both compose files turn the pools on, with 16 idle connections per
 * worker, unless config.env says false. These hold the defaults to that,
 * render the config a compose install gets, and run it in a real nginx, with
 * a DNS server of their own standing in for Docker's: many requests over one
 * connection to the app, nginx up while the app's name does not resolve, the
 * app followed to a new address, and the files of both releases found while an
 * update has the two of them answer (#20787).
 */

const assert = require("node:assert/strict");
const dgram = require("node:dgram");
const fs = require("node:fs");
const http = require("node:http");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  NGINX_DIRECTORY,
  resolverValidEnvironment,
} = require("./NginxConfigParser");
const {
  nginxSkipReason,
  renderTemplate,
  renderTemplateWithOutput,
  scriptSkipReason,
  startNginx,
  wait,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const REPOSITORY_ROOT = path.resolve(NGINX_DIRECTORY, "..", "..");

const KEEPALIVE = "NGINX_UPSTREAM_KEEPALIVE";
const CONNECTIONS = "NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS";
const RESOLVER_VALID = "NGINX_RESOLVER_VALID";

const COMPOSE_FILES = ["docker-compose.base.yml", "compose.quickstart.yml"];

const ONEUPTIME_HOST = "oneuptime.example.com";
const CUSTOM_DOMAIN = "status.example.org";

// What the app says of a file that is named for its content.
const IMMUTABLE = "public, max-age=31536000, immutable";

// The app's name, which the DNS server below answers as Docker's does a service's.
const APP_NAME = "app.compose.test";

function readRepositoryFile(relativePath) {
  return fs.readFileSync(path.join(REPOSITORY_ROOT, relativePath), "utf8");
}

/**
 * The lines of a YAML block whose key sits at `indent` spaces, up to the next
 * key at that indent or shallower (as EdgeProtectionDefaults.test.js reads
 * them, without a YAML parser).
 */
function yamlBlock(source, keyPattern, indent) {
  const lines = source.split("\n");
  const start = lines.findIndex((line) => {
    return new RegExp(`^ {${indent}}${keyPattern}:`).test(line);
  });

  assert.notEqual(start, -1, `could not find a "${keyPattern}:" block`);

  const body = [];

  for (const line of lines.slice(start + 1)) {
    if (line.trim() === "" || /^\s*#/.test(line)) {
      body.push(line);
      continue;
    }

    if (!new RegExp(`^ {${indent + 1},}\\S`).test(line)) {
      break;
    }

    body.push(line);
  }

  return body.join("\n");
}

// The lines of the top-level block that defines the YAML anchor `name`.
function anchorBlock(source, name) {
  const lines = source.split("\n");
  const start = lines.findIndex((line) => {
    return new RegExp(`^[\\w-]+:\\s*&${name}\\s*$`).test(line);
  });

  assert.notEqual(start, -1, `could not find the anchor &${name}`);

  const body = [];

  for (const line of lines.slice(start + 1)) {
    if (line.trim() === "" || /^\s*#/.test(line)) {
      body.push(line);
      continue;
    }

    if (!/^ +\S/.test(line)) {
      break;
    }

    body.push(line);
  }

  return body.join("\n");
}

/**
 * The trimmed lines of a mapping, with those of each anchor it merges
 * (`<<: *name`) after its own, which win over them: compose.quickstart.yml's
 * ingress takes its settings from x-ingress-env, written by
 * Scripts/Install/GenerateQuickstart.js (#12838).
 */
function mappingLines(source, block) {
  const own = [];
  const merged = [];

  for (const line of block.split("\n")) {
    const merge = line.trim().match(/^<<:\s*\*([\w-]+)$/);

    if (merge) {
      merged.push(...mappingLines(source, anchorBlock(source, merge[1])));
    } else {
      own.push(line.trim());
    }
  }

  return own.concat(merged);
}

// What the ingress service of a compose file sets `variable` to when config.env does not.
function composeDefault(composeFile, variable) {
  const source = readRepositoryFile(composeFile);
  const ingressService = yamlBlock(source, "ingress", 2);
  const declaration = mappingLines(
    source,
    yamlBlock(ingressService, "environment", 4),
  ).find((line) => {
    return line.startsWith(`${variable}:`);
  });

  assert.ok(
    declaration,
    `${composeFile}: the ingress service does not pass ${variable}, so nginx opens a connection to the app for every request`,
  );

  /*
   * "${VAR:-default}", not a bare "${VAR}": a config.env from before the
   * setting has no such line, and must get the default, not an empty value.
   * Written plain or in double quotes.
   */
  const match = declaration.match(
    new RegExp(`^${variable}:\\s*("?)\\$\\{${variable}:-([^}]*)\\}\\1$`),
  );

  assert.ok(match, `${composeFile}: unexpected declaration: ${declaration}`);

  return match[2];
}

// The literal value `composeFile` gives the ingress's `variable`.
function composeLiteral(composeFile, variable) {
  const source = readRepositoryFile(composeFile);
  const ingress = yamlBlock(source, "ingress", 2);
  const environment = yamlBlock(ingress, "environment", 4);
  const lines = mappingLines(source, environment);
  const declaration = lines.find((line) => {
    return line.startsWith(`${variable}:`);
  });

  assert.ok(
    declaration,
    `${composeFile}: ingress.environment does not set ${variable}`,
  );

  const match = declaration.match(new RegExp(`^${variable}:\\s*"?([^"]+)"?$`));

  assert.ok(match, `${composeFile}: unexpected declaration: ${declaration}`);

  return match[1];
}

// A stock compose install's ingress environment, IPv4 only.
function installEnvironment(composeFile, overrides = {}) {
  return {
    APP_PORT: "3002",
    HOME_PORT: "1444",
    HOST: ONEUPTIME_HOST,
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "127.0.0.11",
    SERVER_APP_HOSTNAME: "app",
    SERVER_HOME_HOSTNAME: "home",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
    [KEEPALIVE]: composeDefault(composeFile, KEEPALIVE),
    [CONNECTIONS]: composeDefault(composeFile, CONNECTIONS),
    [RESOLVER_VALID]: composeLiteral(composeFile, RESOLVER_VALID),
    ...overrides,
  };
}

// Each upstream{} block of a rendered config: its directives, comments left out.
function upstreamBlocks(rendered) {
  const blocks = {};

  for (const match of rendered.matchAll(
    /^upstream (\S+) \{\n([\s\S]*?)^\}/gm,
  )) {
    blocks[match[1]] = match[2]
      .split("\n")
      .map((line) => {
        return line.trim();
      })
      .filter((line) => {
        return line !== "" && !line.startsWith("#");
      });
  }

  return blocks;
}

/*
 * The proxy_pass and grpc_pass lines that send to the app, each once:
 * /realtime's included, which picks a pool by the request (#12595).
 */
function appTargets(rendered) {
  const lines = rendered.match(
    /^\s*(proxy_pass|grpc_pass) (\$backend_(app|ingest)(_grpc)?|https?:\/\/(backend_\S+|\$realtime_backend)|grpcs?:\/\/backend_\S+);$/gm,
  );

  return [
    ...new Set(
      (lines || []).map((line) => {
        return line.trim();
      }),
    ),
  ].sort();
}

for (const composeFile of COMPOSE_FILES) {
  test(`${composeFile}: the ingress keeps its connections to the app, 16 idle ones per nginx worker, and re-resolves app every 5s`, () => {
    assert.equal(composeDefault(composeFile, KEEPALIVE), "true");
    assert.equal(composeDefault(composeFile, CONNECTIONS), "16");
    assert.equal(composeLiteral(composeFile, RESOLVER_VALID), "5s");
  });
}

test("config.example.env names both, at the defaults compose gives them", () => {
  const example = readRepositoryFile("config.example.env");

  assert.match(example, new RegExp(`^${KEEPALIVE}=true$`, "m"));
  assert.match(example, new RegExp(`^${CONNECTIONS}=16$`, "m"));
});

for (const composeFile of COMPOSE_FILES) {
  test(
    `${composeFile}: a stock install's ingress sends to the app through the four pools, each looking the app's name up again every 5 seconds`,
    { skip: scriptSkipReason },
    () => {
      const rendered = renderTemplate(installEnvironment(composeFile));
      const blocks = upstreamBlocks(rendered);

      assert.deepEqual(Object.keys(blocks).sort(), [
        "backend_app",
        "backend_app_realtime",
        "backend_ingest",
        "backend_ingest_grpc",
      ]);

      /*
       * backend_app_realtime, a long-polling page's (#12595), is the app's
       * own address too: compose names no headless Service, and runs one app.
       * Its zone has room for every pod of a chart's app.
       */
      for (const [name, port, zone] of [
        ["backend_app", 3002, "64k"],
        ["backend_app_realtime", 3002, "1m"],
        ["backend_ingest", 3002, "64k"],
        ["backend_ingest_grpc", 4317, "64k"],
      ]) {
        for (const directive of [
          `zone ${name} ${zone};`,
          "resolver 127.0.0.11 valid=5s;",
          `server app:${port} resolve;`,
          "keepalive 16;",
        ]) {
          assert.ok(
            blocks[name].includes(directive),
            `${name} has no "${directive}": ${blocks[name].join(" ")}`,
          );
        }
      }

      // Every location that proxies to the app goes through a pool.
      assert.deepEqual(appTargets(rendered), [
        "grpc_pass grpc://backend_ingest_grpc;",
        "proxy_pass http://$realtime_backend;",
        "proxy_pass http://backend_app;",
        "proxy_pass http://backend_ingest;",
      ]);
    },
  );
}

test(
  "NGINX_RESOLVER_VALID defaults to 30s when unset, accepts valid durations, and rejects malformed values",
  { skip: scriptSkipReason },
  () => {
    const defaultRendered = renderTemplate(
      installEnvironment("docker-compose.base.yml", { [RESOLVER_VALID]: "" }),
    );
    assert.ok(defaultRendered.includes("resolver 127.0.0.11 valid=30s;"));
    assert.ok(!defaultRendered.includes("valid=5s;"));

    const customRendered = renderTemplate(
      installEnvironment("docker-compose.base.yml", { [RESOLVER_VALID]: "2m" }),
    );
    assert.ok(customRendered.includes("resolver 127.0.0.11 valid=2m;"));

    for (const invalid of ["0s", "5x", "5s; return 200", "-5s"]) {
      const invalidRendered = renderTemplate(
        installEnvironment("docker-compose.base.yml", {
          [RESOLVER_VALID]: invalid,
        }),
      );
      assert.ok(
        invalidRendered.includes("resolver 127.0.0.11 valid=30s;"),
        `expected invalid NGINX_RESOLVER_VALID="${invalid}" to fall back to 30s`,
      );
    }
  },
);

/*
 * What every resolver line's `valid=` renders as for a setting of
 * NGINX_RESOLVER_VALID, and whether envsubst-on-templates.sh warns of it:
 * [the setting (undefined: unset, as the Helm chart leaves it), the
 * rendered value, a warning]. The suites that render the template without
 * the script (NginxTemplateRender, OtlpIngestBodySize, PrimaryServerHttp2,
 * PrimaryServerName, NginxTlsPqc) take the value from NginxConfigParser's
 * resolverValidEnvironment, which is held to the script here: #13783 gave
 * them no model, and their renders read `valid=dummy-nginx_resolver_valid`
 * or `valid=${NGINX_RESOLVER_VALID}`, which nginx refuses (#13808).
 */
const RESOLVER_VALID_SETTINGS = [
  [undefined, "30s", false],
  ["", "30s", false],
  [" \t", "30s", false],
  ["5s", "5s", false],
  [" 5s\n", "5s", false],
  ["5 s", "5s", false],
  ["05s", "5s", false],
  ["0000001s", "1s", false],
  ["2m", "2m", false],
  ["1h", "1h", false],
  ["1d", "1d", false],
  ["999999s", "999999s", false],
  ["30", "30s", true],
  ["0s", "30s", true],
  ["000s", "30s", true],
  ["1000000s", "30s", true],
  ["5x", "30s", true],
  ["5S", "30s", true],
  ["5ms", "30s", true],
  ["1h30m", "30s", true],
  ["-5s", "30s", true],
  ["5s; return 200", "30s", true],
  ["s", "30s", true],
];

test(
  "every resolver line renders the valid= NginxConfigParser models for NGINX_RESOLVER_VALID, set or not, and the script warns of each value it does not take",
  { skip: scriptSkipReason },
  () => {
    for (const [setting, expected, warns] of RESOLVER_VALID_SETTINGS) {
      const label =
        setting === undefined
          ? `${RESOLVER_VALID} unset`
          : `${RESOLVER_VALID}=${JSON.stringify(setting)}`;
      const environment = installEnvironment("docker-compose.base.yml", {
        [RESOLVER_VALID]: setting,
      });

      if (setting === undefined) {
        delete environment[RESOLVER_VALID];
      }

      const { rendered, stderr } = renderTemplateWithOutput(environment);
      const resolverLines = rendered.split("\n").filter((line) => {
        return /^\s*resolver\s/.test(line);
      });
      const values = resolverLines.map((line) => {
        const match = /^\s*resolver 127\.0\.0\.11 valid=([^;\s]*);$/.exec(line);

        assert.ok(match, `${label}: unexpected resolver line: ${line}`);

        return match[1];
      });

      assert.ok(values.length > 0, `${label}: no resolver line rendered`);
      assert.deepEqual([...new Set(values)], [expected], label);
      assert.equal(
        /WARNING: NGINX_RESOLVER_VALID is /.test(stderr),
        warns,
        `${label}: ${stderr}`,
      );
      assert.deepEqual(
        resolverValidEnvironment(setting),
        { [RESOLVER_VALID]: expected },
        `${label}: NginxConfigParser's model`,
      );
    }
  },
);

test(
  "false in config.env renders no pool, and every location opens a connection of its own, as compose did before",
  { skip: scriptSkipReason },
  () => {
    const rendered = renderTemplate(
      installEnvironment("docker-compose.base.yml", { [KEEPALIVE]: "false" }),
    );

    assert.deepEqual(upstreamBlocks(rendered), {});
    assert.deepEqual(appTargets(rendered), [
      "grpc_pass $backend_ingest_grpc;",
      "proxy_pass $backend_app;",
      "proxy_pass $backend_ingest;",
    ]);
  },
);

/*
 * A DNS server on a loopback port, standing in for Docker's: it answers the
 * app's name with `dns.address` (IPv4 only, as Docker's network here), a list
 * of them while two containers have the name, and with NXDOMAIN while that is
 * null, as before the app's container exists.
 */
async function startDns(address) {
  const socket = dgram.createSocket("udp4");
  const dns = { address, port: 0 };

  socket.on("message", (query, remote) => {
    const answer = dnsAnswer(query, dns.address);

    if (answer) {
      socket.send(answer, remote.port, remote.address);
    }
  });

  await new Promise((resolve) => {
    socket.bind(0, "127.0.0.1", resolve);
  });

  dns.port = socket.address().port;
  dns.close = () => {
    return new Promise((resolve) => {
      socket.close(resolve);
    });
  };

  return dns;
}

// The answer to one query (RFC 1035 4.1), or null for one it cannot read.
function dnsAnswer(query, address) {
  if (query.length < 12) {
    return null;
  }

  const labels = [];
  let offset = 12;

  while (offset < query.length && query[offset] !== 0) {
    labels.push(
      query.subarray(offset + 1, offset + 1 + query[offset]).toString("ascii"),
    );
    offset += 1 + query[offset];
  }

  // The name's closing zero, then QTYPE and QCLASS.
  const questionEnd = offset + 5;

  if (questionEnd > query.length) {
    return null;
  }

  const type = query.readUInt16BE(offset + 1);
  const known = labels.join(".").toLowerCase() === APP_NAME && address !== null;
  const answers = known && type === 1 ? [address].flat() : [];
  const header = Buffer.alloc(12);

  query.copy(header, 0, 0, 2);
  // A response to a standard query, recursion as asked and available.
  header[2] = 0x80 | (query[2] & 0x01);
  // NOERROR, or NXDOMAIN for a name it has no address for.
  header[3] = 0x80 | (known ? 0 : 3);
  header.writeUInt16BE(1, 4);
  header.writeUInt16BE(answers.length, 6);

  const parts = [header, query.subarray(12, questionEnd)];

  for (const answer of answers) {
    const record = Buffer.alloc(16);

    // The question's name, by a pointer to it; A, IN.
    record.writeUInt16BE(0xc00c, 0);
    record.writeUInt16BE(1, 2);
    record.writeUInt16BE(1, 4);
    // Docker's DNS answers with a TTL of 600; nginx's `valid` overrides it.
    record.writeUInt32BE(600, 6);
    record.writeUInt16BE(4, 10);
    answer.split(".").forEach((octet, index) => {
      record[12 + index] = Number(octet);
    });
    parts.push(record);
  }

  return Buffer.concat(parts);
}

/*
 * The app on `address`, answering every request with its name, but for the
 * files it does not have, and counting the connections it was sent them on.
 * It keeps an idle connection as long as the app's own server does
 * (Common/Server/Utils/Express.ts).
 */
async function startApp(address, port, name, lacks = /^$/) {
  const app = { connections: 0, requests: 0 };
  const server = http.createServer((request, response) => {
    request.resume();
    request.on("end", () => {
      app.requests++;
      const found = !lacks.test(request.url);
      response.writeHead(found ? 200 : 404, {
        "Content-Type": "text/plain",
        "Cache-Control": found ? IMMUTABLE : "no-store",
      });
      response.end(found ? name : "Not Found");
    });
  });

  server.keepAliveTimeout = 75 * 1000;
  server.headersTimeout = 76 * 1000;
  server.on("connection", () => {
    app.connections++;
  });

  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, address, resolve);
  });

  app.close = () => {
    return new Promise((resolve) => {
      server.close(resolve);
      server.closeAllConnections();
    });
  };

  return app;
}

// Whether this machine lets a server listen on `address` (127.0.0.2 is on Linux's loopback, not macOS's).
function canListenOn(address) {
  return new Promise((resolve) => {
    const server = net.createServer();

    server.once("error", () => {
      resolve(false);
    });
    server.listen(0, address, () => {
      server.close(() => {
        resolve(true);
      });
    });
  });
}

// The ingress's environment for a real nginx in front of the app on `appPort`, the app's name asked of `dns`.
function nginxEnvironment(dns, appPort, overrides = {}) {
  return installEnvironment("docker-compose.base.yml", {
    APP_PORT: String(appPort),
    NGINX_RESOLVER: `127.0.0.1:${dns.port}`,
    SERVER_APP_HOSTNAME: APP_NAME,
    SERVER_HOME_HOSTNAME: "127.0.0.1",
    ...overrides,
  });
}

/*
 * One request through the ingress, on a connection of its own, as from a
 * visitor or collector of its own: a GET of the API or of a file, or a POST
 * of a telemetry batch.
 */
function send(port, method, address, host = ONEUPTIME_HOST) {
  const body = method === "POST" ? JSON.stringify({ resourceLogs: [] }) : "";

  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        method,
        path: address,
        agent: false,
        headers: {
          Host: host,
          ...(body
            ? {
                "Content-Type": "application/json",
                "Content-Length": Buffer.byteLength(body),
              }
            : {}),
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
            body: Buffer.concat(chunks).toString("utf8"),
          });
        });
      },
    );

    request.on("error", reject);
    request.end(body);
  });
}

// Asks every 100 ms until an answer is `expected`'s body, for up to `withinMs`: the last answer.
async function askUntil(port, expected, withinMs) {
  const deadline = Date.now() + withinMs;

  for (;;) {
    const answer = await send(port, "GET", "/api/status");

    if (answer.body === expected || Date.now() > deadline) {
      return answer;
    }

    await wait(100);
  }
}

/*
 * How many connections the ingress opened to the app for a hundred API
 * requests and then a hundred telemetry batches, after the request that
 * found the app; `overrides` on a stock compose install's environment.
 */
async function connectionsForTwoHundredRequests(overrides) {
  const dns = await startDns("127.0.0.1");
  const [appPort] = await reservePorts(1);
  const app = await startApp("127.0.0.1", appPort, "app");
  let nginx = null;

  try {
    nginx = await startNginx(nginxEnvironment(dns, appPort, overrides));

    // nginx looks the app's name up as it starts; the answer may come just after.
    assert.equal((await askUntil(nginx.port, "app", 5000)).body, "app");

    const before = { connections: app.connections, requests: app.requests };

    for (let index = 0; index < 100; index++) {
      assert.equal((await send(nginx.port, "GET", "/api/status")).status, 200);
    }

    const afterApi = app.connections - before.connections;

    for (let index = 0; index < 100; index++) {
      assert.equal(
        (await send(nginx.port, "POST", "/otlp/v1/logs")).status,
        200,
      );
    }

    assert.equal(app.requests - before.requests, 200);

    return {
      api: afterApi,
      telemetry: app.connections - before.connections - afterApi,
    };
  } finally {
    if (nginx) {
      await nginx.stop();
    }

    await app.close();
    await dns.close();
  }
}

test(
  "a stock compose install's ingress sends a hundred API requests over the connection to the app it already has, and a hundred telemetry batches over one more",
  { skip: nginxSkipReason },
  async () => {
    assert.deepEqual(await connectionsForTwoHundredRequests({}), {
      api: 0,
      telemetry: 1,
    });
  },
);

test(
  "with false in config.env, it opens a connection for each of them, as every compose install did before",
  { skip: nginxSkipReason },
  async () => {
    assert.deepEqual(
      await connectionsForTwoHundredRequests({ [KEEPALIVE]: "false" }),
      { api: 100, telemetry: 100 },
    );
  },
);

test(
  "nginx starts while the app's name does not resolve, and follows the app to each new address the name resolves to",
  { skip: nginxSkipReason },
  async (context) => {
    if (!(await canListenOn("127.0.0.2"))) {
      context.skip("127.0.0.2 is not a loopback address on this machine");
      return;
    }

    // NXDOMAIN, as before Docker has started the app's container.
    const dns = await startDns(null);
    const [appPort] = await reservePorts(1);
    const apps = [];
    let nginx = null;

    try {
      nginx = await startNginx(nginxEnvironment(dns, appPort), {
        /*
         * Every 2 seconds instead of the shipped 30 (which the render above
         * holds them to), so this waits for 2.
         */
        editRendered: (config) => {
          const edited = config.replace(/ valid=\d+s;/g, " valid=2s;");

          assert.notEqual(edited, config);

          return edited;
        },
      });

      // Up, and answering 502 while there is no app to send to.
      assert.equal((await send(nginx.port, "GET", "/api/status")).status, 502);

      // The app's container starts, and its name resolves.
      apps.push(await startApp("127.0.0.1", appPort, "first"));
      dns.address = "127.0.0.1";

      assert.equal((await askUntil(nginx.port, "first", 10000)).body, "first");

      /*
       * Recreated: the old container goes, with the connection nginx kept
       * to it, and the new one comes up at another address.
       */
      await apps[0].close();
      apps.push(await startApp("127.0.0.2", appPort, "second"));
      dns.address = "127.0.0.2";

      assert.equal(
        (await askUntil(nginx.port, "second", 10000)).body,
        "second",
      );

      // And stays there, over one connection.
      const connections = apps[1].connections;

      for (let index = 0; index < 20; index++) {
        assert.equal(
          (await send(nginx.port, "GET", "/api/status")).body,
          "second",
        );
      }

      assert.equal(apps[1].connections, connections);
    } finally {
      if (nginx) {
        await nginx.stop();
      }

      for (const app of apps) {
        await app.close();
      }

      await dns.close();
    }
  },
);

/*
 * Each release names its files for their content, so the page of one asks for
 * files that the other does not have, whichever of the two nginx asks first.
 */
test(
  "while an update's two releases answer together, a page of either finds its files, and one that neither has is still a 404",
  { skip: nginxSkipReason },
  async (context) => {
    if (!(await canListenOn("127.0.0.2"))) {
      context.skip("127.0.0.2 is not a loopback address on this machine");
      return;
    }

    const files = (hash, version) => {
      return [1, 2, 3, 4].flatMap((index) => {
        return [
          `/status-page/dist/part${index}-${hash}.js`,
          `/status-page/assets/js/tailwind-${version}.${index}.js`,
        ];
      });
    };
    const dns = await startDns(["127.0.0.1", "127.0.0.2"]);
    const [appPort] = await reservePorts(1);
    const apps = [
      await startApp(
        "127.0.0.1",
        appPort,
        "old",
        /-(NEW00001|2\.\d|GONE0001)\.js$/,
      ),
      await startApp(
        "127.0.0.2",
        appPort,
        "new",
        /-(OLD00001|1\.\d|GONE0001)\.js$/,
      ),
    ];
    let nginx = null;

    try {
      nginx = await startNginx(nginxEnvironment(dns, appPort));
      assert.equal((await askUntil(nginx.port, "old", 5000)).body, "old");
      assert.equal((await askUntil(nginx.port, "new", 5000)).body, "new");

      for (const host of [ONEUPTIME_HOST, CUSTOM_DOMAIN]) {
        for (const [release, paths] of [
          ["old", files("OLD00001", "1")],
          ["new", files("NEW00001", "2")],
        ]) {
          for (const file of paths) {
            assert.deepEqual(
              await send(nginx.port, "GET", file, host),
              { status: 200, body: release },
              `${file} on ${host}`,
            );
          }
        }

        assert.equal(
          (
            await send(
              nginx.port,
              "GET",
              "/status-page/dist/part1-GONE0001.js",
              host,
            )
          ).status,
          404,
        );
      }
    } finally {
      if (nginx) {
        await nginx.stop();
      }

      for (const app of apps) {
        await app.close();
      }

      await dns.close();
    }
  },
);

test("every place that serves a file for all time asks the next app for one that the first does not have", () => {
  const template = readRepositoryFile("packages/Nginx/default.conf.template");
  const places = template.split(/^ {4}location /m).filter((location) => {
    return location.includes('proxy_cache_key "$host$uri";');
  });

  // The files named for their content and the versioned ones, in each of the three servers.
  assert.equal(places.length, 6);
  for (const place of places) {
    assert.match(place, /^ {8}proxy_next_upstream error timeout http_404;$/m);
  }
});
