/**
 * A page's live updates over HTTP long-polling, with several app pods (#12595).
 *
 * A page opens its live updates as one WebSocket (#12173), and falls back to
 * HTTP long-polling on a network that blocks WebSockets. Long-polling is a
 * stream of requests - the handshake, then one poll and one send after
 * another - and engine.io answers each only on the app pod that holds the
 * page's session: on any other, "Session ID unknown". The ingress sent each
 * to any pod, so with more than one app replica such a page kept being
 * refused and reconnecting.
 *
 * Now, with the upstream pools, /realtime sends a WebSocket that opens a
 * connection to backend_app, any pod, as before, and every other request to
 * backend_app_realtime: the app's pods, each a server of its own, and of them
 * the one the oneuptime_realtime_route cookie names. These hold the render to
 * that, and run it in a real nginx in front of three app pods on loopback
 * addresses, with a DNS server of their own answering the app's names with
 * them, as the Helm chart's two Services answer: pages on long-polling stay
 * on their pod, WebSockets still go to any, and a page whose pod goes away is
 * bound to another.
 */

const assert = require("node:assert/strict");
const dgram = require("node:dgram");
const http = require("node:http");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  nginxSkipReason,
  renderTemplate,
  scriptSkipReason,
  startNginx,
  wait,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const ONEUPTIME_HOST = "oneuptime.example.com";

// The app's Service, one name for all its pods, and its headless Service, each pod by its own address.
const APP_SERVICE = "oneuptime-app.oneuptime.svc.cluster.local";
const APP_PODS = "oneuptime-app-headless.oneuptime.svc.cluster.local";

const POD_ADDRESSES = ["127.0.0.2", "127.0.0.3", "127.0.0.4"];

const COOKIE = "oneuptime_realtime_route";

// The address engine.io answers at, as Common's RealtimeRoute and the Dashboard's client ask it.
const REALTIME_PATH = "/realtime/socket/";

// The ingress's environment on Kubernetes, with the chart's pools, IPv4 only; `overrides` on top.
function chartEnvironment(overrides = {}) {
  return {
    APP_PORT: "3002",
    HOME_PORT: "1444",
    HOST: ONEUPTIME_HOST,
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "10.96.0.10",
    SERVER_APP_HOSTNAME: APP_SERVICE,
    SERVER_APP_REALTIME_HOSTNAME: APP_PODS,
    SERVER_HOME_HOSTNAME: "oneuptime-home.oneuptime.svc.cluster.local",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
    NGINX_UPSTREAM_KEEPALIVE: "true",
    NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS: "64",
    ...overrides,
  };
}

// Each upstream{} block of a rendered config: its directives, comments left out.
function upstreamBlocks(rendered) {
  const blocks = {};

  for (const match of rendered.matchAll(
    /^upstream (\S+) \{\n([\s\S]*?)^\}/gm,
  )) {
    blocks[match[1]] = directivesOf(match[2]);
  }

  return blocks;
}

// The directives of a block's body, one a line, comments and blank lines left out.
function directivesOf(body) {
  return body
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter((line) => {
      return line !== "" && !line.startsWith("#");
    });
}

// The map{} that sets `variable`, by its lines, or undefined.
function mapSetting(rendered, variable) {
  const match = new RegExp(
    `^map (.+) \\${variable} \\{\\n([\\s\\S]*?)^\\}`,
    "m",
  ).exec(rendered);

  return match ? [`map ${match[1]}`, ...directivesOf(match[2])] : undefined;
}

// The proxy_pass of the primary server's /realtime.
function realtimeProxyPass(rendered) {
  const match = /^ {4}location \/realtime \{\n([\s\S]*?)^ {4}\}/m.exec(
    rendered,
  );

  assert.ok(match, "the rendered config has no location /realtime");

  return directivesOf(match[1]).filter((line) => {
    return line.startsWith("proxy_pass ");
  });
}

test(
  "with the chart's pools, /realtime sends a WebSocket that opens a connection to any app pod, and the rest to the pod the cookie names",
  { skip: scriptSkipReason },
  () => {
    const rendered = renderTemplate(chartEnvironment());

    assert.deepEqual(upstreamBlocks(rendered).backend_app_realtime, [
      "zone backend_app_realtime 1m;",
      "resolver 10.96.0.10 valid=30s;",
      `server ${APP_PODS}:3002 resolve;`,
      `sticky cookie ${COOKIE} path=/realtime httponly samesite=lax;`,
      "keepalive 64;",
      "keepalive_timeout 60s;",
      "keepalive_requests 1000;",
      "keepalive_time 30s;",
    ]);

    // backend_app, which a WebSocket that opens a connection still goes to, is the app's Service.
    assert.ok(
      upstreamBlocks(rendered).backend_app.includes(
        `server ${APP_SERVICE}:3002 resolve;`,
      ),
    );

    assert.deepEqual(mapSetting(rendered, "$realtime_backend"), [
      'map "$arg_transport:$arg_sid"',
      '"websocket:" backend_app;',
      "default      backend_app_realtime;",
    ]);
    assert.deepEqual(realtimeProxyPass(rendered), [
      "proxy_pass http://$realtime_backend;",
    ]);
  },
);

test(
  "on Docker Compose, which names no headless Service, the realtime pool is the app's own address",
  { skip: scriptSkipReason },
  () => {
    const rendered = renderTemplate(
      chartEnvironment({ SERVER_APP_REALTIME_HOSTNAME: undefined }),
    );

    assert.ok(
      upstreamBlocks(rendered).backend_app_realtime.includes(
        `server ${APP_SERVICE}:3002 resolve;`,
      ),
    );
  },
);

test(
  "with NGINX_UPSTREAM_RESOLVE=false, which looks each name up once, the realtime pool is the app's own address, as nginx then cannot follow the pods",
  { skip: scriptSkipReason },
  () => {
    const rendered = renderTemplate(
      chartEnvironment({ NGINX_UPSTREAM_RESOLVE: "false" }),
    );

    assert.ok(
      upstreamBlocks(rendered).backend_app_realtime.includes(
        `server ${APP_SERVICE}:3002 ;`,
      ),
    );
    assert.ok(!rendered.includes(APP_PODS));
  },
);

test(
  "with the pools off, /realtime sends every request as every other location does, and sets no cookie",
  { skip: scriptSkipReason },
  () => {
    const rendered = renderTemplate(
      chartEnvironment({ NGINX_UPSTREAM_KEEPALIVE: "false" }),
    );

    assert.deepEqual(upstreamBlocks(rendered), {});
    assert.equal(mapSetting(rendered, "$realtime_backend"), undefined);
    assert.deepEqual(realtimeProxyPass(rendered), ["proxy_pass $backend_app;"]);
    assert.ok(!rendered.includes("sticky"));
  },
);

/*
 * A DNS server on a loopback port, standing in for the cluster's: it answers
 * each name of `dns.names` with its addresses (IPv4 only), and any other
 * name with NXDOMAIN.
 */
async function startDns(names) {
  const socket = dgram.createSocket("udp4");
  const dns = { names, port: 0 };

  socket.on("message", (query, remote) => {
    const answer = dnsAnswer(query, dns.names);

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
function dnsAnswer(query, names) {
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
  const addresses = names[labels.join(".").toLowerCase()] || [];
  const known = addresses.length > 0;
  const answers = known && type === 1 ? addresses : [];
  const header = Buffer.alloc(12);

  query.copy(header, 0, 0, 2);
  // A response to a standard query, recursion as asked and available.
  header[2] = 0x80 | (query[2] & 0x01);
  // NOERROR, or NXDOMAIN for a name it has no address for.
  header[3] = 0x80 | (known ? 0 : 3);
  header.writeUInt16BE(1, 4);
  header.writeUInt16BE(answers.length, 6);

  const parts = [header, query.subarray(12, questionEnd)];

  for (const address of answers) {
    const record = Buffer.alloc(16);

    // The question's name, by a pointer to it; A, IN, a TTL of 5 seconds, as CoreDNS gives.
    record.writeUInt16BE(0xc00c, 0);
    record.writeUInt16BE(1, 2);
    record.writeUInt16BE(1, 4);
    record.writeUInt32BE(5, 6);
    record.writeUInt16BE(4, 10);
    address.split(".").forEach((octet, index) => {
      record[12 + index] = Number(octet);
    });
    parts.push(record);
  }

  return Buffer.concat(parts);
}

/*
 * An app pod on `address`, standing in for its engine.io: a long-polling
 * handshake (transport=polling, no sid) opens a session on it; a request
 * with a session id is answered only by the pod that holds that session,
 * and on any other "Session ID unknown", as engine.io answers it (400, code
 * 1); a WebSocket that opens a connection (transport=websocket, no sid) any
 * pod takes. Each answer names the pod.
 */
async function startPod(address, port, name) {
  const pod = { name, sessions: new Set(), refused: 0 };
  const server = http.createServer((request, response) => {
    request.resume();
    request.on("end", () => {
      const query = new URL(request.url, "http://pod").searchParams;
      const sid = query.get("sid");
      let status = 200;
      let answer = { pod: name };

      if (!sid && query.get("transport") === "polling") {
        answer.sid = `${name}-${pod.sessions.size + 1}`;
        pod.sessions.add(answer.sid);
      } else if (sid && !pod.sessions.has(sid)) {
        pod.refused++;
        status = 400;
        answer = { code: 1, message: "Session ID unknown", pod: name };
      }

      response.writeHead(status, { "Content-Type": "application/json" });
      response.end(JSON.stringify(answer));
    });
  });

  // As the app's own server keeps an idle connection (Common/Server/Utils/Express.ts).
  server.keepAliveTimeout = 75 * 1000;
  server.headersTimeout = 76 * 1000;

  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, address, resolve);
  });

  pod.close = () => {
    return new Promise((resolve) => {
      server.close(resolve);
      server.closeAllConnections();
    });
  };

  return pod;
}

/*
 * A page in a browser, through the ingress at `port`: it keeps the cookies
 * the ingress sets and sends them back, as a browser does for a page on the
 * same site. `ask` sends one request to engine.io's address with `query`,
 * and resolves to its status, the answer, and the cookie the ingress set.
 */
function openPage(port) {
  const page = { cookies: new Map() };

  page.ask = (method, query) => {
    const cookie = [...page.cookies]
      .map(([name, value]) => {
        return `${name}=${value}`;
      })
      .join("; ");

    return new Promise((resolve, reject) => {
      const request = http.request(
        {
          host: "127.0.0.1",
          port,
          method,
          path: `${REALTIME_PATH}?${new URLSearchParams({ EIO: "4", ...query })}`,
          agent: false,
          headers: {
            Host: ONEUPTIME_HOST,
            ...(cookie ? { Cookie: cookie } : {}),
            ...(method === "POST"
              ? { "Content-Type": "text/plain;charset=UTF-8" }
              : {}),
          },
        },
        (response) => {
          const chunks = [];
          const setCookie = response.headers["set-cookie"] || [];

          for (const line of setCookie) {
            const [name, value] = line.split(";")[0].split("=");
            page.cookies.set(name.trim(), value.trim());
          }

          response.on("data", (chunk) => {
            chunks.push(chunk);
          });
          response.on("end", () => {
            const body = Buffer.concat(chunks).toString("utf8");
            let answer = null;

            try {
              answer = JSON.parse(body);
            } catch {
              answer = { body };
            }

            resolve({ status: response.statusCode, answer, setCookie });
          });
        },
      );

      request.on("error", reject);
      request.end(method === "POST" ? "40" : "");
    });
  };

  return page;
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

/*
 * The ingress in a real nginx, in front of three app pods; `run` gets it,
 * the pods and the DNS server, and everything stops after it. nginx looks
 * the app's names up as it starts, and the answers may come just after: it
 * starts once both Services answer through it.
 */
async function withIngressAndThreePods(context, run) {
  for (const address of POD_ADDRESSES) {
    if (!(await canListenOn(address))) {
      context.skip(`${address} is not a loopback address on this machine`);
      return;
    }
  }

  const dns = await startDns({
    [APP_SERVICE]: POD_ADDRESSES,
    [APP_PODS]: POD_ADDRESSES,
  });
  const [appPort] = await reservePorts(1);
  const pods = [];
  let nginx = null;

  try {
    for (const [index, address] of POD_ADDRESSES.entries()) {
      pods.push(await startPod(address, appPort, `app-${index + 1}`));
    }

    nginx = await startNginx(
      chartEnvironment({
        APP_PORT: String(appPort),
        NGINX_RESOLVER: `127.0.0.1:${dns.port}`,
      }),
    );

    const deadline = Date.now() + 10000;

    for (const query of [
      { transport: "polling" },
      { transport: "websocket" },
    ]) {
      for (;;) {
        const { status } = await openPage(nginx.port).ask("GET", query);

        if (status === 200) {
          break;
        }

        assert.ok(Date.now() < deadline, `nginx answers ${status}`);
        await wait(100);
      }
    }

    for (const pod of pods) {
      pod.sessions.clear();
    }

    await run({ nginx, pods, dns });
  } finally {
    if (nginx) {
      await nginx.stop();
    }

    for (const pod of pods) {
      await pod.close();
    }

    await dns.close();
  }
}

// How many of `names` each pod's name is, for every pod.
function countByPod(pods, names) {
  return Object.fromEntries(
    pods.map((pod) => {
      return [
        pod.name,
        names.filter((name) => {
          return name === pod.name;
        }).length,
      ];
    }),
  );
}

test(
  "thirty pages on long-polling across three app pods: each page's every poll and send reaches the pod that holds its session, and the pages spread over the pods",
  { skip: nginxSkipReason },
  async (context) => {
    await withIngressAndThreePods(context, async ({ nginx, pods }) => {
      const handshakePods = [];

      for (let index = 0; index < 30; index++) {
        const page = openPage(nginx.port);
        const handshake = await page.ask("GET", { transport: "polling" });

        assert.equal(handshake.status, 200);
        assert.match(
          handshake.setCookie.join("\n"),
          new RegExp(
            `^${COOKIE}=[0-9a-f]{32}; httponly; samesite=lax; path=/realtime$`,
            "i",
          ),
        );
        handshakePods.push(handshake.answer.pod);

        for (let round = 0; round < 5; round++) {
          for (const method of ["GET", "POST"]) {
            const { status, answer } = await page.ask(method, {
              transport: "polling",
              sid: handshake.answer.sid,
            });

            assert.deepEqual(
              { round, method, status, pod: answer.pod },
              { round, method, status: 200, pod: handshake.answer.pod },
            );
          }
        }
      }

      assert.deepEqual(countByPod(pods, handshakePods), {
        "app-1": 10,
        "app-2": 10,
        "app-3": 10,
      });

      for (const pod of pods) {
        assert.equal(pod.refused, 0, `${pod.name} refused a session`);
      }
    });
  },
);

test(
  "a WebSocket that opens a connection goes to any app pod, whichever pod the page's cookie names, and gets no cookie",
  { skip: nginxSkipReason },
  async (context) => {
    await withIngressAndThreePods(context, async ({ nginx, pods }) => {
      const page = openPage(nginx.port);
      const handshake = await page.ask("GET", { transport: "polling" });

      assert.equal(handshake.status, 200);

      const opened = [];

      for (let index = 0; index < 30; index++) {
        const { status, answer, setCookie } = await page.ask("GET", {
          transport: "websocket",
        });

        assert.equal(status, 200);
        assert.deepEqual(setCookie, []);
        opened.push(answer.pod);
      }

      assert.deepEqual(countByPod(pods, opened), {
        "app-1": 10,
        "app-2": 10,
        "app-3": 10,
      });
    });
  },
);

test(
  "the WebSocket that upgrades a long-polling session reaches the pod that holds it",
  { skip: nginxSkipReason },
  async (context) => {
    await withIngressAndThreePods(context, async ({ nginx }) => {
      for (let index = 0; index < 6; index++) {
        const page = openPage(nginx.port);
        const handshake = await page.ask("GET", { transport: "polling" });
        const upgrade = await page.ask("GET", {
          transport: "websocket",
          sid: handshake.answer.sid,
        });

        assert.deepEqual(
          { status: upgrade.status, pod: upgrade.answer.pod },
          { status: 200, pod: handshake.answer.pod },
        );
      }
    });
  },
);

test(
  "when a page's pod goes away, its next request goes to another pod, whose name the cookie then carries, and the page's new session stays there",
  { skip: nginxSkipReason },
  async (context) => {
    await withIngressAndThreePods(context, async ({ nginx, pods }) => {
      const page = openPage(nginx.port);
      const first = await page.ask("GET", { transport: "polling" });
      const firstCookie = page.cookies.get(COOKIE);
      const gone = pods.find((pod) => {
        return pod.name === first.answer.pod;
      });

      await gone.close();

      // The session went with its pod: engine.io's client opens a new one on this answer.
      const refused = await page.ask("GET", {
        transport: "polling",
        sid: first.answer.sid,
      });

      assert.equal(refused.status, 400);
      assert.notEqual(refused.answer.pod, gone.name);
      assert.notEqual(page.cookies.get(COOKIE), firstCookie);

      const second = await page.ask("GET", { transport: "polling" });

      assert.equal(second.answer.pod, refused.answer.pod);

      for (let index = 0; index < 6; index++) {
        const { status, answer } = await page.ask("GET", {
          transport: "polling",
          sid: second.answer.sid,
        });

        assert.deepEqual(
          { status, pod: answer.pod },
          { status: 200, pod: second.answer.pod },
        );
      }
    });
  },
);
