"use strict";

/*
 * THE INGRESS'S GRACEFUL STOP ENDS 10 SECONDS IN (#12926).
 *
 * On SIGTERM run.sh asks nginx for its graceful stop, SIGQUIT: nginx stops
 * listening at once, and its workers finish the requests they are
 * answering. Nothing bounded that: a connection that stays open - the
 * dashboard's realtime WebSocket while a tab is open, a long poll, a
 * collector's gRPC stream - kept the old workers until Docker killed the
 * ingress at the end of its 30 s stop_grace_period, refusing every new
 * connection all that time. worker_shutdown_timeout, in nginx.conf's main
 * context, closes what is still open 10 s into the stop, and those clients
 * connect again, to the new ingress. A request that takes less than that
 * still gets its answer.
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
  readNginxConf,
  stripComments,
} = require("./NginxConfigParser");
const { nginxSkipReason, startNginx, wait } = require("./RealNginx");

const ONEUPTIME_HOST = "oneuptime.example.com";

// How long the app takes to answer the request in flight as the stop begins: under 5 s.
const SLOW_ANSWER_MS = 4000;

// When nginx closes what is still open, and the most a stop may take with it.
const SHUTDOWN_TIMEOUT_MS = 10000;
const STOP_TAKES_AT_MOST_MS = 12000;

// The directives of nginx.conf's main context: outside every {...} block.
function mainContextDirectives(source) {
  const directives = [];
  let depth = 0;
  let statement = "";

  for (const character of stripComments(source)) {
    if (character === "{") {
      depth++;
      statement = "";
    } else if (character === "}") {
      depth--;
      statement = "";
    } else if (depth > 0) {
      continue;
    } else if (character === ";") {
      directives.push(statement.trim().split(/\s+/));
      statement = "";
    } else {
      statement += character;
    }
  }

  return directives;
}

test("nginx.conf ends a graceful stop 10 s after it began, in its main context", () => {
  const bounds = mainContextDirectives(readNginxConf()).filter((directive) => {
    return directive[0] === "worker_shutdown_timeout";
  });

  assert.deepEqual(bounds, [["worker_shutdown_timeout", "10s"]]);
});

test("run.sh still stops nginx gracefully: SIGQUIT, never the fast SIGTERM", () => {
  const runScript = fs.readFileSync(
    path.join(NGINX_DIRECTORY, "run.sh"),
    "utf8",
  );
  const handler = runScript.slice(runScript.indexOf("term_handler() {"));
  const body = handler.slice(0, handler.indexOf("\n}\n"));

  assert.match(body, /kill -QUIT "\$NGINX_PID"/);
  assert.doesNotMatch(body, /kill (-TERM |-15 )?"\$NGINX_PID"/);
});

// The ingress's environment, in front of an app on loopback.
function ingressEnvironment(appPort) {
  return {
    APP_PORT: String(appPort),
    HOME_PORT: "1444",
    HOST: ONEUPTIME_HOST,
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
  };
}

/*
 * The app, on loopback: /api/slow answers after SLOW_ANSWER_MS, and a
 * WebSocket opened on /realtime is switched to and then left open, as the
 * dashboard's is while its tab is open.
 */
async function startApp() {
  const sockets = new Set();
  let slowRequests = 0;

  const server = http.createServer((request, response) => {
    if (request.url.startsWith("/api/slow")) {
      slowRequests++;
      setTimeout(() => {
        response.writeHead(200, { "Content-Type": "application/json" });
        response.end(JSON.stringify({ answered: true }));
      }, SLOW_ANSWER_MS);
      return;
    }

    response.writeHead(404);
    response.end();
  });

  server.on("connection", (socket) => {
    sockets.add(socket);
    socket.on("close", () => {
      sockets.delete(socket);
    });
  });

  server.on("upgrade", (_request, socket) => {
    socket.on("error", () => {});
    socket.write(
      "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
    );
  });

  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    port: server.address().port,
    slowRequests: () => {
      return slowRequests;
    },
    close: async () => {
      for (const socket of sockets) {
        socket.destroy();
      }

      await new Promise((resolve) => {
        server.close(resolve);
      });
    },
  };
}

// A WebSocket opened through the ingress, once it is switched to: when it closes.
function openWebSocket(port) {
  return new Promise((resolve, reject) => {
    const socket = net.connect({ host: "127.0.0.1", port });
    let answer = "";

    socket.on("error", () => {});
    socket.once("connect", () => {
      socket.write(
        [
          "GET /realtime/socket/?EIO=4&transport=websocket HTTP/1.1",
          `Host: ${ONEUPTIME_HOST}`,
          "Upgrade: websocket",
          "Connection: Upgrade",
          "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
          "Sec-WebSocket-Version: 13",
          "",
          "",
        ].join("\r\n"),
      );
    });

    const onData = (chunk) => {
      answer += chunk.toString("latin1");

      if (!answer.includes("\r\n\r\n")) {
        return;
      }

      socket.off("data", onData);

      if (!answer.startsWith("HTTP/1.1 101")) {
        socket.destroy();
        reject(new Error(`The WebSocket was not switched to: ${answer}`));
        return;
      }

      resolve({
        closed: new Promise((resolveClosed) => {
          socket.once("close", () => {
            resolveClosed(Date.now());
          });
        }),
        destroy: () => {
          socket.destroy();
        },
      });
    };

    socket.on("data", onData);
  });
}

// A request through the ingress: its status and body, or the error it ended with.
function get(port, address) {
  return new Promise((resolve) => {
    const request = http.get(
      {
        host: "127.0.0.1",
        port,
        path: address,
        headers: { Host: ONEUPTIME_HOST },
        agent: false,
      },
      (response) => {
        let body = "";
        response.setEncoding("utf8");
        response.on("data", (chunk) => {
          body += chunk;
        });
        response.on("end", () => {
          resolve({ status: response.statusCode, body });
        });
        response.on("error", (error) => {
          resolve({ error: error.message });
        });
      },
    );

    request.on("error", (error) => {
      resolve({ error: error.message });
    });
  });
}

async function waitUntil(isDone, timeoutMs, what) {
  const deadline = Date.now() + timeoutMs;

  while (!isDone()) {
    assert.ok(Date.now() < deadline, `Timed out waiting for ${what}.`);
    await wait(20);
  }
}

// What `promise` resolves to, or null if `timeoutMs` pass first.
async function within(promise, timeoutMs) {
  let timer = null;

  try {
    return await Promise.race([
      promise,
      new Promise((resolve) => {
        timer = setTimeout(() => {
          resolve(null);
        }, timeoutMs);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

test(
  "a real nginx with a WebSocket open stops within 12 s of SIGQUIT, and the request it was answering as the stop began still gets its answer",
  { skip: nginxSkipReason, timeout: 60000 },
  async () => {
    const app = await startApp();
    let nginx = null;
    let webSocket = null;

    try {
      nginx = await startNginx(ingressEnvironment(app.port));
      webSocket = await openWebSocket(nginx.port);

      // On its way to the app as the stop begins.
      const answer = get(nginx.port, "/api/slow");
      await waitUntil(
        () => {
          return app.slowRequests() === 1;
        },
        10000,
        "the request to reach the app",
      );

      const exited = new Promise((resolve) => {
        nginx.process.once("exit", () => {
          resolve(Date.now());
        });
      });
      const stopAskedAt = Date.now();

      nginx.process.kill("SIGQUIT");

      assert.deepEqual(await answer, {
        status: 200,
        body: JSON.stringify({ answered: true }),
      });

      // The stop ends, though the WebSocket's client never closes it.
      const exitedAt = await within(exited, STOP_TAKES_AT_MOST_MS + 5000);

      assert.ok(
        exitedAt !== null,
        `nginx still ran ${STOP_TAKES_AT_MOST_MS + 5000} ms into the stop, held by the open WebSocket.`,
      );
      assert.ok(
        exitedAt - stopAskedAt <= STOP_TAKES_AT_MOST_MS,
        `nginx exited ${exitedAt - stopAskedAt} ms into the stop.`,
      );

      // Graceful: the WebSocket stayed open until the bound closed it.
      const closedAt = await within(webSocket.closed, 5000);

      assert.ok(closedAt !== null, "nginx exited with the WebSocket open.");
      assert.ok(
        closedAt - stopAskedAt >= SHUTDOWN_TIMEOUT_MS - 1000,
        `The WebSocket closed ${closedAt - stopAskedAt} ms into the stop.`,
      );
    } finally {
      if (webSocket) {
        webSocket.destroy();
      }

      if (nginx) {
        await nginx.stop();
      }

      await app.close();
    }
  },
);
