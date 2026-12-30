"use strict";

/** People and programs that use a OneUptime server from outside, through its ingress. */

const http = require("http");

// How long a second of waiting is, in milliseconds: less in the tests.
const SECOND = Number(process.env.UPDATE_CHECK_SECOND || 1000);

const sleep = (milliseconds) => {
  return new Promise((done) => {
    setTimeout(done, milliseconds);
  });
};

// The value of { _type, value }, as OneUptime writes an id, a date or an address, and of the plain one.
const plain = (value) => {
  return value && typeof value === "object" && "value" in value
    ? value.value
    : value;
};

class Server {
  // `host`: what a browser would have in its address bar, where `url` is not that.
  constructor({ url, host }) {
    this.url = url;
    this.host = host;
  }

  /*
   * One request on a connection of its own, as a new visitor makes it. It
   * always ends: with `status` 0 and an `error` when nobody answered.
   */
  request(path, { method = "GET", headers = {}, body, timeout = 30000 } = {}) {
    return new Promise((resolve) => {
      const began = Date.now();
      const target = new URL(path, this.url);
      const sent = body === undefined ? "" : JSON.stringify(body);
      const end = (answer) => {
        resolve(
          Object.assign(
            { status: 0, headers: {}, text: "", took: Date.now() - began },
            answer,
          ),
        );
      };
      const call = http.request(
        target,
        {
          method,
          timeout,
          agent: false,
          headers: Object.assign(
            {},
            this.host ? { host: this.host } : {},
            sent
              ? {
                  "content-type": "application/json",
                  "content-length": Buffer.byteLength(sent),
                }
              : {},
            headers,
          ),
        },
        (answer) => {
          const parts = [];
          answer.on("data", (part) => {
            parts.push(part);
          });
          answer.on("error", ({ code, message }) => {
            end({ error: code || message });
          });
          answer.on("end", () => {
            end({
              status: answer.statusCode,
              headers: answer.headers,
              text: Buffer.concat(parts).toString("utf8"),
            });
          });
        },
      );
      call.on("timeout", () => {
        call.destroy(new Error(`no answer in ${timeout} ms`));
      });
      call.on("error", ({ code, message }) => {
        end({ error: code || message });
      });
      call.end(sent);
    });
  }
}

// What an answer says, for a message about one that was not expected.
const described = ({ status, error, text }) => {
  return `${status || error} ${text.slice(0, 300)}`.trim();
};

/** Somebody with a browser, or a program with an API key, in a project. */
class Person {
  constructor(server, { cookies = {}, projectId = "", apiKey = "" } = {}) {
    Object.assign(this, { server, cookies, projectId, apiKey });
  }

  async ask(method, path, body) {
    const headers = this.projectId
      ? { tenantid: this.projectId, projectid: this.projectId }
      : {};
    if (this.apiKey) {
      headers.apikey = this.apiKey;
    } else {
      headers.cookie = Object.entries(this.cookies)
        .map(([name, value]) => {
          return `${name}=${value}`;
        })
        .join("; ");
    }
    const answer = await this.server.request(path, { method, headers, body });
    for (const line of answer.headers["set-cookie"] || []) {
      const [, name, value] = /^([^=]+)=([^;]*)/.exec(line);
      this.cookies[name] = value;
    }

    return answer;
  }

  // As a page of the dashboard calls the API: a session whose token ran out is renewed first.
  async call(method, path, body) {
    let answer = await this.ask(method, path, body);
    if (answer.status === 401 && !this.apiKey) {
      await this.ask("POST", "/api/identity/refresh-token", {});
      answer = await this.ask(method, path, body);
    }
    if (answer.status !== 200) {
      throw new Error(`${method} ${path}: ${described(answer)}`);
    }

    return JSON.parse(answer.text);
  }

  // Makes a record of the project, and answers with its id.
  async create(path, data) {
    const made = await this.call("POST", path, {
      data: Object.assign({ projectId: this.projectId }, data),
    });

    return plain((made.data || made)._id);
  }

  async list(path, columns, query = {}) {
    const { data } = await this.call(
      "POST",
      `${path}/get-list?skip=0&limit=100`,
      {
        query,
        select: Object.fromEntries(
          columns.map((column) => {
            return [column, true];
          }),
        ),
        sort: {},
      },
    );

    return data;
  }

  // With the token of the sign-up link, for the first person of a server.
  signUp({ name, email, password }, setupToken) {
    return this.ask("POST", "/api/identity/signup", {
      data: {
        name: { _type: "Name", value: name },
        email: { _type: "Email", value: email },
        password: { _type: "HashedString", value: password },
      },
      miscDataProps: setupToken ? { setupToken } : {},
    });
  }

  signIn({ email, password }) {
    return this.ask("POST", "/api/identity/login", {
      data: {
        email: { _type: "Email", value: email },
        password: { _type: "HashedString", value: password },
      },
    });
  }

  // Confirms who they are, as a change to the whole server asks of its admin.
  confirm({ password }) {
    return this.call("POST", "/api/user/reauthentication", { password });
  }
}

// Asks `look` every two seconds until it finds something, for `seconds` at most.
const until = async (what, seconds, look) => {
  const end = Date.now() + seconds * SECOND;
  let last = "";
  while (Date.now() < end) {
    try {
      const found = await look();
      if (found) {
        return found;
      }
    } catch (error) {
      last = `: ${error.message}`;
    }
    await sleep(2 * SECOND);
  }
  throw new Error(`waited ${seconds} s for ${what}${last}`);
};

module.exports = { Person, Server, described, plain, sleep, until };
