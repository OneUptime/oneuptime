"use strict";

const fs = require("node:fs");
const http = require("node:http");
const { BrowserRunner } = require("./Runner");

const MAX_REQUEST_BYTES = 2 * 1024 * 1024;

/*
 * A whole-number setting of the sidecar's own, read as parseNumberEnvVar
 * reads the server's (packages/Common/Server/Utils/EnvParse.ts), which this
 * process cannot load: unset or blank gives the default, and a value it
 * cannot read, or one out of range, gives the default too and says so on
 * stderr. Number() alone read MAX_RUNS_BEFORE_RECYCLE=fifty as NaN, and the
 * runner then never recycled, without a word
 * (Tests/Ops/ServerSettingsReadByParsers.test.js).
 */
function wholeNumberSetting(name, defaultValue, range = {}) {
  const written = process.env[name];

  if (written === undefined || written.trim() === "") {
    return defaultValue;
  }

  const value = Number(written.trim());
  const min = range.min === undefined ? 1 : range.min;
  const max = range.max;
  let reason = null;

  if (!Number.isSafeInteger(value)) {
    reason = "expected a whole number";
  } else if (value < min) {
    reason = `must be at least ${min}`;
  } else if (max !== undefined && value > max) {
    reason = `must be at most ${max}`;
  }

  if (reason === null) {
    return value;
  }

  console.error(
    `${name}=${written} is not a value the browser runner reads (${reason}), so it uses ${defaultValue} instead.`,
  );

  return defaultValue;
}

function readJsonBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    req.on("data", (chunk) => {
      total += chunk.length;
      if (total > MAX_REQUEST_BYTES) {
        reject(
          Object.assign(new Error("Request body too large"), {
            statusCode: 413,
          }),
        );
        req.destroy();
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => {
      try {
        const text = Buffer.concat(chunks).toString("utf8");
        resolve(text ? JSON.parse(text) : {});
      } catch {
        reject(
          Object.assign(new Error("Invalid JSON body"), { statusCode: 400 }),
        );
      }
    });
    req.on("error", reject);
  });
}

function sendJson(res, statusCode, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(statusCode, {
    "Content-Type": "application/json",
    "Cache-Control": "no-store",
    "Content-Length": Buffer.byteLength(body),
  });
  res.end(body);
}

function createServer(runner) {
  return http.createServer(async (req, res) => {
    if (req.method === "GET" && req.url === "/healthz") {
      const health = runner.getHealth();
      return sendJson(res, health.recycling ? 503 : 200, health);
    }
    if (req.method === "POST" && req.url === "/run") {
      try {
        const job = await readJsonBody(req);
        const result = await runner.runJob(job);
        return sendJson(res, 200, result);
      } catch (err) {
        const code = err && err.statusCode ? err.statusCode : 500;
        return sendJson(res, code, {
          scriptError: err instanceof Error ? err.message : String(err),
        });
      }
    }
    return sendJson(res, 404, { error: "Not Found" });
  });
}

async function startServer(options = {}) {
  const runner = options.runner || new BrowserRunner(options);
  const server = createServer(runner);
  const socketPath = options.socketPath || process.env.SOCKET_PATH || "";

  await new Promise((resolve, reject) => {
    server.once("error", reject);
    if (socketPath) {
      if (fs.existsSync(socketPath)) {
        fs.unlinkSync(socketPath);
      }
      server.listen(socketPath, resolve);
    } else {
      const host = options.host || process.env.BIND_HOST || "127.0.0.1";
      const port =
        options.port !== undefined
          ? Number(options.port)
          : wholeNumberSetting("PORT", 4100, { min: 0, max: 65535 });
      server.listen(port, host, resolve);
    }
  });

  const stop = async () => {
    await new Promise((resolve) => server.close(() => resolve()));
    await runner.closeAll();
    if (socketPath && fs.existsSync(socketPath)) {
      fs.unlinkSync(socketPath);
    }
  };

  return { server, runner, address: server.address(), stop };
}

if (require.main === module) {
  let handle = null;
  const runner = new BrowserRunner({
    maxRuns: wholeNumberSetting("MAX_RUNS_BEFORE_RECYCLE", 50),
    maxRssBytes: wholeNumberSetting("MAX_RSS_BYTES", 1024 * 1024 * 1024),
    onRecycle: () => {
      if (handle) {
        handle.stop().finally(() => process.exit(0));
      }
    },
  });
  startServer({ runner })
    .then((h) => {
      handle = h;
      const shutdown = () => h.stop().finally(() => process.exit(0));
      process.on("SIGTERM", shutdown);
      process.on("SIGINT", shutdown);
    })
    .catch((err) => {
      console.error(err);
      process.exit(1);
    });
}

module.exports = { createServer, startServer, wholeNumberSetting };
