"use strict";

/**
 * What the agent's pod reaches, for AgentImageRuntime.test.js: the cluster's
 * name server, its Kubernetes API, and OneUptime.
 *
 * Runs in a container of its own, whose network the agent's containers share,
 * so all of it is on 127.0.0.1:
 *
 *   - port 53, UDP and TCP: knows OneUptime's two names. Any other name does
 *     not exist, and one below BROKEN_DOMAIN gets SERVFAIL, as from a name
 *     server that cannot reach the one it asks. Over UDP each answer comes cut
 *     short, so the agent has to ask again over TCP;
 *   - port 6443, TLS: one pod, whose log grows by a line a second, and the
 *     server's version, which `kubectl version` asks for;
 *   - port 443, TLS: takes in logs, and gives the AI agent one job.
 *
 * What OneUptime is sent, it prints, a line of JSON for each.
 *
 *   node AgentPodWorld.js <directory with server.crt and server.key>
 */

const dgram = require("dgram");
const fs = require("fs");
const https = require("https");
const net = require("net");
const path = require("path");
const zlib = require("zlib");

const IN_CLUSTER = "oneuptime.default.svc.cluster.local";
const PUBLIC = "oneuptime.example.com";
const BROKEN_DOMAIN = "broken.example";
const SERVER_VERSION = "v1.38.0-stand-in";
const LOG_LINE = "a line of the pod's log";

const A_RECORD = 1;
const NO_SUCH_NAME = 3;
const SERVER_FAILED = 2;
const CUT_SHORT = 0x0200;

function say(what, details) {
  process.stdout.write(`${JSON.stringify({ what, ...details })}\n`);
}

/** The answer to one DNS question, as its bytes. */
function answer(question, isCut) {
  const labels = [];
  let at = 12;
  while (question[at] !== 0) {
    labels.push(question.toString("latin1", at + 1, at + 1 + question[at]));
    at += question[at] + 1;
  }
  const name = labels.join(".").toLowerCase();
  const isKnown = [IN_CLUSTER, PUBLIC].includes(name);
  const hasAddress =
    isKnown && !isCut && question.readUInt16BE(at + 1) === A_RECORD;
  let status = isKnown ? 0 : NO_SUCH_NAME;
  if (name.endsWith(`.${BROKEN_DOMAIN}`)) {
    status = SERVER_FAILED;
  }

  const header = Buffer.from(question.subarray(0, 12));
  header.writeUInt16BE(0x8180 | (isKnown && isCut ? CUT_SHORT : 0) | status, 2);
  [1, hasAddress ? 1 : 0, 0, 0].forEach((count, index) => {
    header.writeUInt16BE(count, 4 + 2 * index);
  });
  const address = Buffer.from([
    0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 5, 0, 4, 127, 0, 0, 1,
  ]);
  return Buffer.concat([
    header,
    question.subarray(12, at + 5),
    hasAddress ? address : Buffer.alloc(0),
  ]);
}

function serveNames() {
  const udp = dgram.createSocket("udp4");
  udp.on("message", (question, from) => {
    udp.send(answer(question, true), from.port, from.address);
  });
  udp.bind(53, "127.0.0.1");

  net
    .createServer((socket) => {
      let held = Buffer.alloc(0);
      socket.on("error", () => {
        // The agent hung up: it has its answer.
      });
      socket.on("data", (chunk) => {
        held = Buffer.concat([held, chunk]);
        while (held.length >= 2 && held.length >= 2 + held.readUInt16BE(0)) {
          const end = 2 + held.readUInt16BE(0);
          const reply = answer(held.subarray(2, end), false);
          const length = Buffer.alloc(2);
          length.writeUInt16BE(reply.length);
          socket.write(Buffer.concat([length, reply]));
          held = held.subarray(end);
        }
      });
    })
    .listen(53, "127.0.0.1");
}

const POD = {
  metadata: { name: "web-0", namespace: "shop", uid: "0b7c2f3e" },
  spec: { nodeName: "node-1", containers: [{ name: "app" }] },
  status: {
    phase: "Running",
    containerStatuses: [
      {
        name: "app",
        restartCount: 0,
        containerID: "containerd://1",
        state: { running: { startedAt: "2026-12-01T00:00:00Z" } },
      },
    ],
  },
};

function sendJson(response, body) {
  response.setHeader("content-type", "application/json");
  response.end(JSON.stringify(body));
}

function serveKubernetes(certificate) {
  https
    .createServer(certificate, (request, response) => {
      const url = new URL(request.url, "https://cluster");
      if (url.pathname === "/version") {
        sendJson(response, {
          major: "1",
          minor: "38",
          gitVersion: SERVER_VERSION,
        });
      } else if (url.pathname.endsWith("/log")) {
        setInterval(() => {
          response.write(`${new Date().toISOString()} ${LOG_LINE}\n`);
        }, 1000);
      } else if (url.searchParams.has("watch")) {
        response.flushHeaders();
      } else {
        sendJson(response, {
          metadata: { resourceVersion: "1" },
          items: [POD],
        });
      }
    })
    .listen(6443, "127.0.0.1");
}

function serveOneUptime(certificate) {
  let job = {
    jobId: "job-1",
    origin: "AiInvestigation",
    stepType: "Kubectl",
    payload: { args: ["version"], clusterIdentifier: "shop-cluster" },
  };
  const replies = {
    register: () => {
      return { agentId: "agent-1", agentKey: "its-own-key" };
    },
    "claim-next-job": () => {
      const next = job;
      job = null;
      return { job: next };
    },
  };

  https
    .createServer(certificate, async (request, response) => {
      const chunks = await request.toArray();
      const raw = Buffer.concat(chunks);
      const isGzip = request.headers["content-encoding"] === "gzip";
      const body = (isGzip ? zlib.gunzipSync(raw) : raw).toString();
      const action = request.url.split("/").pop();
      say(action, { host: request.headers.host, body });
      sendJson(response, replies[action] ? replies[action]() : {});
    })
    .listen(443, "127.0.0.1", () => {
      say("ready");
    });
}

if (require.main === module) {
  const directory = process.argv[2];
  const certificate = {
    cert: fs.readFileSync(path.join(directory, "server.crt")),
    key: fs.readFileSync(path.join(directory, "server.key")),
  };
  serveNames();
  serveKubernetes(certificate);
  serveOneUptime(certificate);
}

module.exports = {
  BROKEN_DOMAIN,
  IN_CLUSTER,
  LOG_LINE,
  PUBLIC,
  SERVER_VERSION,
};
