"use strict";

/**
 * OneUptime as Scripts/Release/UpdateCheck.js meets it: its API for people,
 * keys, records, logs and heartbeats, its public status page, its probe and
 * its mail, all in memory. A second of its monitors is `second` milliseconds.
 *
 * A test changes what it keeps as an update that loses something would.
 */

const crypto = require("crypto");
const http = require("http");
const net = require("net");

const plain = (value) => {
  return value && typeof value === "object" && "value" in value
    ? value.value
    : value;
};

// The made-up defaults of every project.
const DEFAULTS = {
  "monitor-status": [
    { name: "Operational", priority: 1, isOperationalState: true },
    { name: "Offline", priority: 3, isOfflineState: true },
  ],
  "incident-state": [
    { name: "Identified", order: 1 },
    { name: "Acknowledged", order: 2, isAcknowledgedState: true },
  ],
  "incident-severity": [{ name: "Critical Incident", order: 1 }],
};

// Sends one letter, as OneUptime does over SMTP. Nobody hears of one that is not taken.
const post = ({ host, port, username, password }, to, subject) => {
  const socket = net.connect(port, host);
  const words = Buffer.from(`\0${username}\0${password}`).toString("base64");
  const lines = [
    "EHLO oneuptime",
    `AUTH PLAIN ${words}`,
    "MAIL FROM:<oneuptime@example.com>",
    `RCPT TO:<${to}>`,
    "DATA",
    `Subject: ${subject}\r\n\r\nSee the dashboard.\r\n.`,
    "QUIT",
  ];
  socket.setEncoding("utf8");
  socket.on("error", () => {});
  socket.on("data", (answer) => {
    if (/^5/.test(answer)) {
      socket.end();
    } else if (/^\d+ /m.test(answer) && lines.length > 0) {
      socket.write(`${lines.shift()}\r\n`);
    }
  });
};

class FakeOneUptime {
  constructor({ second = 20 } = {}) {
    Object.assign(this, {
      second,
      // Whose sign-up link makes the first account.
      setupToken: "the-setup-token",
      people: [],
      // Who confirmed with a password who they are.
      confirmed: null,
      sessions: new Map(),
      records: {},
      logs: [],
      mail: null,
      // What an update may take away.
      takesLogs: true,
      // The part of a path of the status page that is not found any more.
      statusPageLacks: null,
      probes: true,
      pages: true,
    });
    this.server = http.createServer((request, answer) => {
      const parts = [];
      request.on("data", (part) => {
        parts.push(part);
      });
      request.on("end", () => {
        const text = Buffer.concat(parts).toString("utf8");
        const {
          status = 200,
          headers = {},
          body = {},
        } = this.answer({
          method: request.method,
          path: request.url.split("?")[0],
          headers: request.headers,
          body: text ? JSON.parse(text) : {},
        });
        answer.writeHead(status, headers);
        answer.end(typeof body === "string" ? body : JSON.stringify(body));
      });
    });
  }

  async open(port = 0) {
    await new Promise((resolve) => {
      this.server.listen(port, "127.0.0.1", resolve);
    });
    this.port = this.server.address().port;
    this.minutes = setInterval(() => {
      this.lookAtMonitors();
    }, 30 * this.second);
  }

  close() {
    clearInterval(this.minutes);
    this.server.closeAllConnections();
    return new Promise((resolve) => {
      this.server.close(resolve);
    });
  }

  rows(kind) {
    this.records[kind] = this.records[kind] || [];
    return this.records[kind];
  }

  add(kind, row) {
    const made = Object.assign(
      {
        _id: { _type: "ObjectID", value: crypto.randomUUID() },
        createdAt: { _type: "DateTime", value: new Date().toISOString() },
      },
      row,
    );
    this.rows(kind).push(made);

    return made;
  }

  signedIn(person) {
    const token = crypto.randomUUID();
    this.sessions.set(token, person);

    return {
      headers: {
        "set-cookie": [
          `user-id=${person.id}; Path=/`,
          `user-token=${token}; Path=/; HttpOnly`,
        ],
      },
    };
  }

  // Whose request this is: a person, or true for a program with an API key.
  whose({ cookie = "", apikey }) {
    if (apikey) {
      return this.rows("api-key").some(({ apiKey }) => {
        return apiKey.value === apikey;
      });
    }
    return this.sessions.get((/user-token=([^;]+)/.exec(cookie) || [])[1]);
  }

  answer({ method, path, headers, body }) {
    const [, first, ...rest] = path.split("/");
    switch (first) {
      case "status-page":
      case "status-page-api":
        return this.statusPage(path);
      case "heartbeat":
        return this.heartbeat(rest[0]);
      case "otlp":
        return this.takeLogs(headers["x-oneuptime-token"], body);
      default:
    }
    if (rest[0] === "identity") {
      return this.identity(rest[1], body);
    }

    const person = this.whose(headers);
    if (!person) {
      return { status: 401, body: { message: "Sign in first." } };
    }
    return this.api({ method, kind: rest[0], what: rest[1], body, person });
  }

  identity(what, { data = {}, miscDataProps = {} } = {}) {
    const email = plain(data.email);
    const password = plain(data.password);
    if (what === "signup") {
      if (
        this.people.length === 0 &&
        miscDataProps.setupToken !== this.setupToken
      ) {
        return { status: 400, body: { message: "Open the sign-up link." } };
      }
      const person = { id: crypto.randomUUID(), email, password };
      this.people.push(person);
      return this.signedIn(person);
    }
    const person = this.people.find((one) => {
      return one.email === email && one.password === password;
    });
    return what === "login" && person
      ? this.signedIn(person)
      : { status: 400, body: { message: "Wrong email or password." } };
  }

  api({ method, kind, what, body, person }) {
    if (kind === "user" && what === "reauthentication") {
      this.confirmed = body.password === person.password ? person : null;
      return this.confirmed ? {} : { status: 400 };
    }
    if (kind === "global-config") {
      if (person !== this.confirmed || person !== this.people[0]) {
        return { status: 400, body: { message: "Confirm it's you." } };
      }
      const { smtpHost, smtpPort, smtpUsername, smtpPassword } = body.data;
      this.mail = {
        host: plain(smtpHost),
        port: plain(smtpPort),
        username: smtpUsername,
        password: smtpPassword,
      };
      return {};
    }
    if (kind === "logs") {
      return { body: { data: this.logs } };
    }
    if (what === "get-list") {
      const data = this.rows(kind).filter((row) => {
        return Object.entries(body.query).every(([column, value]) => {
          return plain(row[column]) === value;
        });
      });
      return { body: { data } };
    }
    if (method === "PUT") {
      const row = this.rows(kind).find(({ _id }) => {
        return _id.value === what;
      });
      Object.assign(row, body.data);
      return {};
    }

    const row = this.add(kind, Object.assign({}, body.data));
    this.comesWith(kind, row, person, body.miscDataProps);
    return { body: { data: row } };
  }

  // What OneUptime makes by itself with a new record of this kind.
  comesWith(kind, row, person, { email } = {}) {
    if (kind === "project") {
      row._id = row._id.value;
      for (const [made, rows] of Object.entries(DEFAULTS)) {
        for (const one of rows) {
          this.add(made, Object.assign({}, one));
        }
      }
      const userEmail = this.add("user-email", { email: person.email });
      this.add("user-notification-rule", { userEmailId: userEmail._id });
    }
    if (kind === "monitor") {
      row.incomingRequestSecretKey = crypto.randomUUID();
      row.currentMonitorStatusId = this.statusId("isOperationalState");
    }
    if (kind === "api-key" || kind === "telemetry-ingestion-key") {
      row[kind === "api-key" ? "apiKey" : "secretKey"] = {
        _type: "ObjectID",
        value: crypto.randomUUID(),
      };
    }
    if (kind === "incident") {
      row.incidentNumber = this.rows("incident").length;
    }
    if (email) {
      this.send(email, "You have been invited to Shop");
    }
  }

  send(to, subject) {
    if (this.mail) {
      post(this.mail, to, subject);
    }
  }

  statusId(column) {
    return this.rows("monitor-status").find((status) => {
      return status[column];
    })._id;
  }

  statusPage(path) {
    if (this.statusPageLacks !== null && path.includes(this.statusPageLacks)) {
      return { status: 502, body: "Bad Gateway" };
    }
    if (/\.(js|css)$/.test(path)) {
      return { body: "" };
    }
    return {
      body: path.startsWith("/status-page-api/")
        ? { title: "Shop status", resources: ["Checkout", "Search"] }
        : '<link href="/status-page/dist/Index-AAAAAAAA.css" /><script src="/status-page/dist/Index-AAAAAAAA.js"></script>',
    };
  }

  heartbeat(key) {
    const monitor = this.rows("monitor").find((row) => {
      return row.incomingRequestSecretKey === key;
    });
    if (monitor) {
      monitor.incomingMonitorRequest = {
        incomingRequestReceivedAt: new Date().toISOString(),
      };
      monitor.currentMonitorStatusId = this.statusId("isOperationalState");
    }
    return {};
  }

  takeLogs(key, { resourceLogs }) {
    const isKnown = this.rows("telemetry-ingestion-key").some((row) => {
      return row.secretKey.value === key;
    });
    if (!isKnown) {
      return { status: 401, body: { message: "No such key." } };
    }
    if (this.takesLogs) {
      const [{ scopeLogs }] = resourceLogs;
      for (const { body } of scopeLogs[0].logRecords) {
        this.logs.push({ body: body.stringValue });
      }
    }
    return {};
  }

  // Each minute: the probe reads the websites, and what was silent for a minute is offline.
  lookAtMonitors() {
    for (const monitor of this.rows("monitor")) {
      const { monitorType, monitorSteps, incomingMonitorRequest } = monitor;
      const [step] = monitorSteps
        ? monitorSteps.value.monitorStepsInstanceArray
        : [];
      if (monitorType === "API" && this.probes) {
        const [{ secretValue }] = this.rows("monitor-secret");
        http
          .get(step.value.monitorDestination.value, {
            headers: {
              "x-shop-key": step.value.requestHeaders["x-shop-key"].replace(
                "{{monitorSecrets.ShopKey}}",
                secretValue,
              ),
            },
          })
          .on("error", () => {});
      }
      if (monitorType === "Incoming Request" && incomingMonitorRequest) {
        this.lookAtHeartbeat(monitor, step);
      }
    }
  }

  lookAtHeartbeat(monitor, step) {
    const silentFor =
      Date.now() -
      Date.parse(monitor.incomingMonitorRequest.incomingRequestReceivedAt);
    const offline = this.statusId("isOfflineState");
    if (
      silentFor < 60 * this.second ||
      monitor.currentMonitorStatusId === offline
    ) {
      return;
    }
    monitor.currentMonitorStatusId = offline;
    const [{ value }] =
      step.value.monitorCriteria.value.monitorCriteriaInstanceArray;
    for (const { title, onCallPolicyIds } of value.incidents) {
      const incident = this.add("incident", { title });
      incident.incidentNumber = this.rows("incident").length;
      if (this.pages && onCallPolicyIds.length > 0) {
        this.send(
          this.people[0].email,
          `ACTION REQUIRED: Incident INC-${incident.incidentNumber} created - ${title}`,
        );
      }
    }
  }
}

module.exports = { FakeOneUptime };
