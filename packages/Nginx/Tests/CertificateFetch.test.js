/**
 * The ingress's TLS certificates, from the app (#12140).
 *
 * CertificateFetch.js asks the app for the certificates nginx serves, with
 * the installation's ONEUPTIME_SECRET, and writes them where the database
 * sidecar (Index.ts) writes them. run.sh starts the database sidecar instead
 * when it exits with FALL_BACK_EXIT_STATUS. These run it against a stand-in
 * for the app's route, in a folder of their own, with small scripts in
 * place of nginx and of the script that renders its configuration.
 *
 * Common's IngressCertificatesFromTheApp test runs it against the app's real
 * route, and holds what it writes to what the database sidecar writes from
 * the same rows.
 */

const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { after, before, test } = require("node:test");

const { NGINX_DIRECTORY } = require("./NginxConfigParser");

const SCRIPT_PATH = path.join(NGINX_DIRECTORY, "CertificateFetch.js");
const ROUTE = "/api/ingress/certificates";

// An operator's key, with characters a URL would read otherwise.
const KEY = "Ab+c/d=e@f&g%h-3b9f1c7e5a2d";

/*
 * The app: each request is recorded, and answered as `app.answer` says,
 * which the tests set.
 */
const app = {
  server: null,
  port: 0,
  requests: [],
  answer: null,
};

function certificateOf(domain, version = 1) {
  return `-----BEGIN CERTIFICATE-----\n${domain} ${version}\n-----END CERTIFICATE-----\n`;
}

function keyOf(domain, version = 1) {
  return `-----BEGIN PRIVATE KEY-----\n${domain} ${version}\n-----END PRIVATE KEY-----\n`;
}

function lineOf(domain, version = 1) {
  return `${JSON.stringify({
    domain,
    certificate: certificateOf(domain, version),
    key: keyOf(domain, version),
  })}\n`;
}

function endLine(etag, unchanged = false, count = 0) {
  return `${JSON.stringify({ end: true, etag, unchanged, count })}\n`;
}

// An answer of certificate lines and the last line, as the app's route answers.
function certificatesAnswer(lines, etag) {
  return (request, response) => {
    response.writeHead(200, {
      "Content-Type": "application/x-ndjson; charset=utf-8",
      "Cache-Control": "no-store",
    });
    response.end(`${lines.join("")}${endLine(etag, false, lines.length)}`);
  };
}

function unchangedAnswer(etag) {
  return (request, response) => {
    response.writeHead(200, {
      "Content-Type": "application/x-ndjson; charset=utf-8",
    });
    response.end(endLine(etag, true, 0));
  };
}

function jsonAnswer(status, body) {
  return (request, response) => {
    response.writeHead(status, { "Content-Type": "application/json" });
    response.end(JSON.stringify(body));
  };
}

let CertificateFetch;

before(async () => {
  app.server = http.createServer((request, response) => {
    let body = "";
    request.setEncoding("utf8");
    request.on("data", (chunk) => {
      body += chunk;
    });
    request.on("end", () => {
      app.requests.push({
        method: request.method,
        url: request.url,
        headers: request.headers,
        body,
      });
      if (!app.answer) {
        jsonAnswer(500, { message: "no answer set" })(request, response);
        return;
      }
      app.answer(request, response, body);
    });
  });
  await new Promise((resolve) => {
    app.server.listen(0, "127.0.0.1", resolve);
  });
  app.port = app.server.address().port;

  // As run.sh starts it: the app's address and the key, from the environment.
  process.env.SERVER_APP_HOSTNAME = "127.0.0.1";
  process.env.APP_PORT = String(app.port);
  process.env.ONEUPTIME_SECRET = KEY;
  CertificateFetch = require(SCRIPT_PATH);
});

after(async () => {
  await new Promise((resolve) => {
    app.server.close(resolve);
  });
});

// A folder of certificates, nginx's configuration and stand-ins of its own.
function makeIngress(options = {}) {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "certificate-fetch-"),
  );
  const bin = path.join(directory, "bin");
  fs.mkdirSync(bin);

  const calls = path.join(directory, "calls");
  const defaultConf = path.join(directory, "default.conf");
  fs.writeFileSync(defaultConf, "server { listen 7849; }\n");

  /*
   * nginx: records its arguments, and what its stdout and stderr are, and
   * fails while nginx-broken exists.
   */
  const nginx = path.join(bin, "nginx");
  const nginxStdio = path.join(directory, "nginx-stdio");
  const nginxBroken = path.join(directory, "nginx-broken");
  fs.writeFileSync(
    nginx,
    `#!/bin/sh\necho "nginx $*" >> '${calls}'\necho "$(readlink /proc/$$/fd/1) $(readlink /proc/$$/fd/2)" >> '${nginxStdio}'\nif [ -e '${nginxBroken}' ]; then exit 1; fi\n`,
    { mode: 0o755 },
  );

  // envsubst-on-templates.sh: renders default.conf for PRIMARY_DOMAIN.
  const envsubst = path.join(bin, "envsubst-on-templates.sh");
  fs.writeFileSync(
    envsubst,
    `#!/bin/sh\necho "envsubst $PRIMARY_DOMAIN" >> '${calls}'\nprintf 'server {\\n  ssl_certificate ${path.join(directory, "certs")}/ServerCerts/%s.crt;\\n}\\n' "$PRIMARY_DOMAIN" > '${defaultConf}'\n`,
    { mode: 0o755 },
  );

  const pidFile = path.join(directory, "nginx.pid");
  fs.writeFileSync(pidFile, `${process.pid}\n`);

  let now = 1_000_000;
  const sleeps = [];
  const logs = [];
  const errors = [];

  const state = CertificateFetch.createState({
    log: (message) => {
      logs.push(message);
    },
    logError: (message) => {
      errors.push(message);
    },
    certificatesDirectory: path.join(directory, "certs"),
    defaultConfPath: defaultConf,
    envsubstScript: envsubst,
    logDirectory: path.join(directory, "log"),
    nginx,
    nginxConfPath: path.join(directory, "nginx.conf"),
    pidFile,
    provisionSsl: options.provisionSsl === true,
    now: () => {
      return now;
    },
    sleep: async (milliseconds) => {
      sleeps.push(milliseconds);
      if (options.onSleep) {
        options.onSleep(sleeps.length, milliseconds);
      }
      now += milliseconds;
    },
    // Your own certificate for HOST, when a test gives it (#12971); never this process's.
    ownCertificate: false,
    ...(options.state || {}),
  });

  return {
    directory,
    state,
    sleeps,
    logs,
    errors,
    advance: (milliseconds) => {
      now += milliseconds;
    },
    calls: () => {
      try {
        return fs.readFileSync(calls, "utf8").split("\n").filter(Boolean);
      } catch {
        return [];
      }
    },
    file: (...parts) => {
      return path.join(directory, "certs", ...parts);
    },
    // What each nginx run's stdout and stderr were, as /proc names them.
    nginxStdio: () => {
      try {
        return fs.readFileSync(nginxStdio, "utf8").split("\n").filter(Boolean);
      } catch {
        return [];
      }
    },
    breakNginx: (broken) => {
      if (broken) {
        fs.writeFileSync(nginxBroken, "");
      } else {
        fs.rmSync(nginxBroken, { force: true });
      }
    },
    cleanUp: () => {
      fs.rmSync(directory, { recursive: true, force: true });
    },
  };
}

function modeOf(filePath) {
  return fs.statSync(filePath).mode & 0o777;
}

function freshRequests() {
  app.requests.length = 0;
}

test("copies the custom domains' certificates where nginx serves them, a key readable by its owner alone, asking the app with the key in its header", async () => {
  const ingress = makeIngress();
  freshRequests();
  app.answer = certificatesAnswer(
    [lineOf("status.acme.com"), lineOf("dash.acme.com")],
    "etag-1",
  );
  try {
    const copied = await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.CUSTOM_DOMAINS,
    );

    assert.deepEqual(copied, {
      certificates: 2,
      filesWritten: 4,
      unchanged: false,
    });
    for (const domain of ["status.acme.com", "dash.acme.com"]) {
      const certificate = ingress.file("StatusPageCerts", `${domain}.crt`);
      const key = ingress.file("StatusPageCerts", `${domain}.key`);
      assert.equal(fs.readFileSync(certificate, "utf8"), certificateOf(domain));
      assert.equal(fs.readFileSync(key, "utf8"), keyOf(domain));
      assert.equal(modeOf(certificate), 0o644);
      assert.equal(modeOf(key), 0o600);
    }
    // Nothing but the four files: no temporary file left behind.
    assert.deepEqual(fs.readdirSync(ingress.file("StatusPageCerts")).sort(), [
      "dash.acme.com.crt",
      "dash.acme.com.key",
      "status.acme.com.crt",
      "status.acme.com.key",
    ]);

    assert.equal(app.requests.length, 1);
    const request = app.requests[0];
    assert.equal(request.method, "POST");
    assert.equal(request.url, ROUTE);
    assert.equal(request.headers.clusterkey, encodeURIComponent(KEY));
    assert.match(request.headers["content-type"], /^application\/json/);
    assert.deepEqual(JSON.parse(request.body), {
      set: "custom-domains",
      etag: "",
    });
    assert.equal(
      ingress.state.etags.get(CertificateFetch.CUSTOM_DOMAINS),
      "etag-1",
    );
  } finally {
    ingress.cleanUp();
  }
});

test("asks with the set's last ETag, and writes nothing when the app answers that nothing changed", async () => {
  const ingress = makeIngress();
  freshRequests();
  try {
    app.answer = certificatesAnswer([lineOf("status.acme.com")], "etag-1");
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.CUSTOM_DOMAINS,
    );
    const before = fs.statSync(
      ingress.file("StatusPageCerts", "status.acme.com.key"),
    );

    app.answer = unchangedAnswer("etag-1");
    const copied = await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.CUSTOM_DOMAINS,
    );

    assert.deepEqual(JSON.parse(app.requests[1].body), {
      set: "custom-domains",
      etag: "etag-1",
    });
    assert.deepEqual(copied, {
      certificates: 0,
      filesWritten: 0,
      unchanged: true,
    });
    const afterCopy = fs.statSync(
      ingress.file("StatusPageCerts", "status.acme.com.key"),
    );
    assert.equal(afterCopy.ino, before.ino);
    assert.equal(afterCopy.mtimeMs, before.mtimeMs);
  } finally {
    ingress.cleanUp();
  }
});

test("writes only the files whose bytes changed, each whole: a new file renamed over the old", async () => {
  const ingress = makeIngress();
  freshRequests();
  try {
    app.answer = certificatesAnswer(
      [lineOf("a.acme.com"), lineOf("b.acme.com")],
      "etag-1",
    );
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.CUSTOM_DOMAINS,
    );
    const inodes = (domain) => {
      return ["crt", "key"].map((extension) => {
        return fs.statSync(
          ingress.file("StatusPageCerts", `${domain}.${extension}`),
        ).ino;
      });
    };
    const aBefore = inodes("a.acme.com");
    const bBefore = inodes("b.acme.com");

    // b's certificate renewed: its key and a's files are the same bytes.
    app.answer = certificatesAnswer(
      [
        lineOf("a.acme.com"),
        `${JSON.stringify({
          domain: "b.acme.com",
          certificate: certificateOf("b.acme.com", 2),
          key: keyOf("b.acme.com"),
        })}\n`,
      ],
      "etag-2",
    );
    const copied = await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.CUSTOM_DOMAINS,
    );

    assert.equal(copied.filesWritten, 1);
    assert.deepEqual(inodes("a.acme.com"), aBefore);
    const bAfter = inodes("b.acme.com");
    assert.notEqual(bAfter[0], bBefore[0]);
    assert.equal(bAfter[1], bBefore[1]);
    assert.equal(
      fs.readFileSync(
        ingress.file("StatusPageCerts", "b.acme.com.crt"),
        "utf8",
      ),
      certificateOf("b.acme.com", 2),
    );
  } finally {
    ingress.cleanUp();
  }
});

test("an answer that ends before its last line counts for nothing: the set's ETag is kept", async () => {
  const ingress = makeIngress();
  freshRequests();
  try {
    app.answer = certificatesAnswer([lineOf("a.acme.com")], "etag-1");
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.CUSTOM_DOMAINS,
    );

    // The app's read failed after its first line: the connection ends.
    app.answer = (request, response) => {
      response.writeHead(200, {
        "Content-Type": "application/x-ndjson; charset=utf-8",
      });
      response.write(lineOf("a.acme.com", 2));
      setTimeout(() => {
        response.destroy();
      }, 20);
    };
    await assert.rejects(
      CertificateFetch.copySet(ingress.state, CertificateFetch.CUSTOM_DOMAINS),
    );
    assert.equal(
      ingress.state.etags.get(CertificateFetch.CUSTOM_DOMAINS),
      "etag-1",
    );

    // Or it ends cleanly, without the last line.
    app.answer = (request, response) => {
      response.writeHead(200, {
        "Content-Type": "application/x-ndjson; charset=utf-8",
      });
      response.end(lineOf("a.acme.com", 3));
    };
    await assert.rejects(
      CertificateFetch.copySet(ingress.state, CertificateFetch.CUSTOM_DOMAINS),
      /ended before its last line/,
    );
    assert.equal(
      ingress.state.etags.get(CertificateFetch.CUSTOM_DOMAINS),
      "etag-1",
    );
  } finally {
    ingress.cleanUp();
  }
});

test("writes no file for a domain that cannot name one, and still writes the others", async () => {
  const ingress = makeIngress();
  freshRequests();
  try {
    const unnamable = [
      "../escape.acme.com",
      "a/b.acme.com",
      ".hidden",
      "Upper.Acme.com",
      "",
      `${"a".repeat(250)}.com`,
    ];
    app.answer = certificatesAnswer(
      [
        ...unnamable.map((domain) => {
          return lineOf(domain);
        }),
        `${JSON.stringify({ domain: "nokey.acme.com", certificate: certificateOf("nokey.acme.com") })}\n`,
        lineOf("good.acme.com"),
      ],
      "etag-1",
    );

    const copied = await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.CUSTOM_DOMAINS,
    );

    assert.equal(copied.filesWritten, 2);
    assert.deepEqual(fs.readdirSync(ingress.file("StatusPageCerts")).sort(), [
      "good.acme.com.crt",
      "good.acme.com.key",
    ]);
    assert.equal(ingress.errors.length, unnamable.length + 1);
    assert.match(
      ingress.errors[0],
      /^Not writing a certificate the app sent for "\.\.\/escape\.acme\.com": its domain cannot name a file, or its certificate or key is missing\.$/,
    );
    assert.ok(
      !fs.existsSync(path.join(ingress.directory, "escape.acme.com.crt")),
    );
  } finally {
    ingress.cleanUp();
  }
});

test("the primary host's certificate: written to ServerCerts, nginx configured for it and reloaded, and reloaded again only when it changes", async () => {
  const ingress = makeIngress({ provisionSsl: true });
  freshRequests();
  try {
    app.answer = certificatesAnswer([lineOf("oneuptime.acme.com")], "etag-1");
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.PRIMARY_HOST,
    );

    assert.equal(
      fs.readFileSync(
        ingress.file("ServerCerts", "oneuptime.acme.com.crt"),
        "utf8",
      ),
      certificateOf("oneuptime.acme.com"),
    );
    assert.equal(
      modeOf(ingress.file("ServerCerts", "oneuptime.acme.com.key")),
      0o600,
    );
    assert.deepEqual(JSON.parse(app.requests[0].body), {
      set: "primary-host",
      etag: "",
    });
    const conf = ingress.state.nginxConfPath;
    assert.deepEqual(ingress.calls(), [
      "envsubst oneuptime.acme.com",
      `nginx -t -c ${conf}`,
      `nginx -c ${conf} -s reload`,
    ]);

    // Unchanged: nginx is left alone.
    app.answer = unchangedAnswer("etag-1");
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.PRIMARY_HOST,
    );
    assert.equal(ingress.calls().length, 3);

    // Renewed: checked and reloaded, its configuration already naming it.
    app.answer = certificatesAnswer(
      [lineOf("oneuptime.acme.com", 2)],
      "etag-2",
    );
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.PRIMARY_HOST,
    );
    assert.deepEqual(ingress.calls().slice(3), [
      `nginx -t -c ${conf}`,
      `nginx -c ${conf} -s reload`,
    ]);
    assert.deepEqual(ingress.logs, [
      "Reloaded nginx for the certificate of oneuptime.acme.com.",
      "Reloaded nginx for the certificate of oneuptime.acme.com.",
    ]);
  } finally {
    ingress.cleanUp();
  }
});

test("nginx runs with this process's own stdout and stderr, so it can open the error log nginx.conf names: /dev/stderr", async () => {
  const ingress = makeIngress({ provisionSsl: true });
  freshRequests();
  try {
    app.answer = certificatesAnswer([lineOf("oneuptime.acme.com")], "etag-1");
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.PRIMARY_HOST,
    );

    /*
     * The nginx image links /var/log/nginx/error.log to /dev/stderr, and
     * nginx cannot open that on the socket execFile would hand it: `nginx
     * -t` failed so in the image. Under run.sh, this process's own are the
     * container's.
     */
    const own = `${fs.readlinkSync("/proc/self/fd/1")} ${fs.readlinkSync("/proc/self/fd/2")}`;
    assert.deepEqual(ingress.nginxStdio(), [own, own]);
    assert.deepEqual(ingress.errors, []);
  } finally {
    ingress.cleanUp();
  }
});

test("an nginx that fails its check: not reloaded, said so, and checked again at each copy until it passes, though the certificate has not changed", async () => {
  const ingress = makeIngress({ provisionSsl: true });
  freshRequests();
  try {
    const conf = ingress.state.nginxConfPath;
    ingress.breakNginx(true);
    app.answer = certificatesAnswer([lineOf("oneuptime.acme.com")], "etag-1");
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.PRIMARY_HOST,
    );

    assert.deepEqual(ingress.calls(), [
      "envsubst oneuptime.acme.com",
      `nginx -t -c ${conf}`,
    ]);
    assert.deepEqual(ingress.errors, [
      `Could not configure nginx for the certificate of oneuptime.acme.com: nginx -t -c ${conf} failed: it exited with status 1, and said why above. Trying again at the next copy.`,
    ]);

    // Still failing: checked again, the certificate unchanged.
    app.answer = unchangedAnswer("etag-1");
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.PRIMARY_HOST,
    );
    assert.deepEqual(ingress.calls().slice(2), [`nginx -t -c ${conf}`]);
    assert.equal(ingress.errors.length, 2);

    // Passing: checked and reloaded once, and then left alone.
    ingress.breakNginx(false);
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.PRIMARY_HOST,
    );
    await CertificateFetch.copySet(
      ingress.state,
      CertificateFetch.PRIMARY_HOST,
    );
    assert.deepEqual(ingress.calls().slice(3), [
      `nginx -t -c ${conf}`,
      `nginx -c ${conf} -s reload`,
    ]);
    assert.deepEqual(ingress.logs, [
      "Reloaded nginx for the certificate of oneuptime.acme.com.",
    ]);
    assert.equal(ingress.errors.length, 2);
  } finally {
    ingress.cleanUp();
  }
});

test("PROVISION_SSL not true: the primary host's set is not asked for, and counts as copied", async () => {
  const ingress = makeIngress({ provisionSsl: false });
  freshRequests();
  try {
    await CertificateFetch.keepCopying(
      ingress.state,
      CertificateFetch.PRIMARY_HOST,
    );

    assert.equal(app.requests.length, 0);
    assert.ok(ingress.state.copied.has(CertificateFetch.PRIMARY_HOST));
  } finally {
    ingress.cleanUp();
  }
});

// Stops keepCopying from inside its wait.
class StopCopying extends Error {}

test("a first copy that fails is tried again 15 seconds later; once copied, the set is copied again every 15 minutes", async () => {
  let attempts = 0;
  const ingress = makeIngress({
    onSleep: (count) => {
      if (count === 5) {
        throw new StopCopying();
      }
    },
  });
  freshRequests();
  app.answer = (request, response) => {
    attempts++;
    if (attempts <= 2) {
      jsonAnswer(503, { message: "Starting up" })(request, response);
      return;
    }
    certificatesAnswer([lineOf("a.acme.com")], "etag-1")(request, response);
  };
  try {
    await assert.rejects(
      CertificateFetch.keepCopying(
        ingress.state,
        CertificateFetch.CUSTOM_DOMAINS,
      ),
      StopCopying,
    );

    assert.deepEqual(ingress.sleeps, [
      CertificateFetch.FIRST_COPY_RETRY_MS,
      CertificateFetch.FIRST_COPY_RETRY_MS,
      CertificateFetch.INTERVALS_MS[CertificateFetch.CUSTOM_DOMAINS],
      CertificateFetch.INTERVALS_MS[CertificateFetch.CUSTOM_DOMAINS],
      CertificateFetch.INTERVALS_MS[CertificateFetch.CUSTOM_DOMAINS],
    ]);
    assert.equal(CertificateFetch.FIRST_COPY_RETRY_MS, 15 * 1000);
    assert.equal(
      CertificateFetch.INTERVALS_MS[CertificateFetch.CUSTOM_DOMAINS],
      15 * 60 * 1000,
    );
    assert.equal(
      CertificateFetch.INTERVALS_MS[CertificateFetch.PRIMARY_HOST],
      60 * 1000,
    );
    assert.ok(ingress.state.copied.has(CertificateFetch.CUSTOM_DOMAINS));

    // Each failure, and the copy once: not every copy that changed nothing.
    assert.deepEqual(ingress.errors, [
      "Could not copy the custom domains' certificates from the app to disk: the app answered HTTP 503: Starting up. Trying again in 15 seconds.",
      "Could not copy the custom domains' certificates from the app to disk: the app answered HTTP 503: Starting up. Trying again in 15 seconds.",
    ]);
    assert.deepEqual(ingress.logs, [
      "Copied the custom domains' certificates from the app: 1 certificate, 2 files written.",
    ]);
  } finally {
    ingress.cleanUp();
  }
});

test("an error answer says why, whether the app's check or its error handler wrote it", async () => {
  const ingress = makeIngress();
  try {
    for (const answer of [
      // Response.sendErrorResponse, as the cluster key's check answers.
      {
        body: { message: "Starting up" },
        says: "the app answered HTTP 503: Starting up",
      },
      // StartServer's expressErrorHandler, for an error a route hands on.
      {
        body: { error: "Could not read the certificates." },
        says: "the app answered HTTP 503: Could not read the certificates.",
      },
      { body: { message: "", error: "" }, says: "the app answered HTTP 503" },
    ]) {
      freshRequests();
      app.answer = jsonAnswer(503, answer.body);
      await assert.rejects(
        CertificateFetch.copySet(
          ingress.state,
          CertificateFetch.CUSTOM_DOMAINS,
        ),
        (error) => {
          assert.equal(error.message, answer.says);
          return true;
        },
      );
    }
  } finally {
    ingress.cleanUp();
  }
});

for (const refusal of [
  {
    name: "an app without the route, being older than the ingress",
    answer: jsonAnswer(404, {
      message: "Page not found - /api/ingress/certificates",
    }),
    says: /has no route for the ingress's certificates/,
  },
  {
    name: "an app that refuses the key",
    answer: jsonAnswer(400, { message: "Invalid cluster key provided" }),
    says: /refused this ingress's ONEUPTIME_SECRET \(Invalid cluster key provided\)/,
  },
  {
    name: "a server that answers with something else",
    answer: (request, response) => {
      response.writeHead(200, { "Content-Type": "text/html" });
      response.end("<html></html>");
    },
    says: /answered with text\/html, not with the ingress's certificates/,
  },
]) {
  test(`${refusal.name}: asked again every 15 seconds, not ready meanwhile, and the database sidecar's work after 5 minutes`, async () => {
    const ingress = makeIngress();
    freshRequests();
    app.answer = refusal.answer;
    try {
      const copying = CertificateFetch.keepCopying(
        ingress.state,
        CertificateFetch.CUSTOM_DOMAINS,
      );
      const error = await copying.then(
        () => {
          return null;
        },
        (thrown) => {
          return thrown;
        },
      );

      assert.ok(error instanceof CertificateFetch.FallBack, String(error));
      assert.match(error.message, refusal.says);
      // At 0, 15, ..., 300 seconds.
      assert.equal(app.requests.length, 21);
      assert.ok(
        ingress.sleeps.every((milliseconds) => {
          return milliseconds === CertificateFetch.FIRST_COPY_RETRY_MS;
        }),
      );
      // Past the grace, still not ready: the database sidecar takes over.
      assert.match(
        await CertificateFetch.readinessProblem(ingress.state),
        new RegExp(`^Not ready: .*${refusal.says.source}`),
      );
    } finally {
      ingress.cleanUp();
    }
  });
}

test("once the app has answered, a refusal is retried as any failure, and the ingress never falls back", async () => {
  let attempts = 0;
  const ingress = makeIngress({
    onSleep: (count) => {
      if (count === 40) {
        throw new StopCopying();
      }
    },
  });
  freshRequests();
  app.answer = (request, response) => {
    attempts++;
    if (attempts === 1) {
      certificatesAnswer([lineOf("a.acme.com")], "etag-1")(request, response);
      return;
    }
    jsonAnswer(404, { message: "Page not found" })(request, response);
  };
  try {
    await assert.rejects(
      CertificateFetch.keepCopying(
        ingress.state,
        CertificateFetch.CUSTOM_DOMAINS,
      ),
      StopCopying,
    );

    assert.equal(attempts, 40);
    assert.equal(await CertificateFetch.readinessProblem(ingress.state), null);
  } finally {
    ingress.cleanUp();
  }
});

test("ready once nginx runs and each set has been copied, or 5 minutes after the first copy began; live throughout", async () => {
  const ingress = makeIngress({ provisionSsl: true });
  freshRequests();
  const server = CertificateFetch.startStatusServer(ingress.state, 0);
  await new Promise((resolve) => {
    server.once("listening", resolve);
  });
  const port = server.address().port;
  const ask = async (route, method = "GET") => {
    const response = await fetch(`http://127.0.0.1:${port}${route}`, {
      method,
    });
    return { status: response.status, body: await response.json() };
  };
  try {
    assert.deepEqual(await ask("/status/live"), {
      status: 200,
      body: { status: "ok" },
    });
    assert.deepEqual(await ask("/status"), {
      status: 200,
      body: { status: "ok" },
    });

    ingress.state.firstCopyStartedAt = ingress.state.now();
    assert.deepEqual(await ask("/status/ready"), {
      status: 503,
      body: {
        message:
          "Not ready: copying the primary host's certificate and the custom domains' certificates from the app to disk.",
      },
    });

    ingress.state.copied.add(CertificateFetch.PRIMARY_HOST);
    assert.equal(
      (await ask("/status/ready")).body.message,
      "Not ready: copying the custom domains' certificates from the app to disk.",
    );

    ingress.state.copied.add(CertificateFetch.CUSTOM_DOMAINS);
    assert.deepEqual(await ask("/status/ready"), {
      status: 200,
      body: { status: "ok" },
    });

    // nginx has stopped: not ready, and still live.
    fs.writeFileSync(ingress.state.pidFile, "999999999\n");
    assert.deepEqual(await ask("/status/ready"), {
      status: 503,
      body: { message: "Nginx master process (PID 999999999) is not running." },
    });
    assert.equal((await ask("/status/live")).status, 200);
    fs.writeFileSync(ingress.state.pidFile, `${process.pid}\n`);

    // The grace: ready without a set that could not be copied in 5 minutes.
    ingress.state.copied.delete(CertificateFetch.CUSTOM_DOMAINS);
    ingress.advance(CertificateFetch.FIRST_COPY_GRACE_MS);
    assert.deepEqual(await ask("/status/ready"), {
      status: 200,
      body: { status: "ok" },
    });

    assert.equal((await ask("/status/ready", "POST")).status, 405);
    assert.equal((await ask("/elsewhere")).status, 404);
    assert.equal(CertificateFetch.FIRST_COPY_GRACE_MS, 5 * 60 * 1000);
  } finally {
    server.close();
    ingress.cleanUp();
  }
});

// Starts the script as run.sh does, with this environment besides PATH.
function startScript(args, environment) {
  const child = spawn(process.execPath, [SCRIPT_PATH, ...args], {
    env: { PATH: process.env.PATH, ...environment },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const output = { stdout: "", stderr: "" };
  child.stdout.setEncoding("utf8");
  child.stderr.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    output.stdout += chunk;
  });
  child.stderr.on("data", (chunk) => {
    output.stderr += chunk;
  });
  const done = new Promise((resolve) => {
    child.on("exit", (code, signal) => {
      resolve({ code, signal, ...output });
    });
  });
  return { child, done };
}

// Runs it to its end, within 20 seconds.
async function runScript(args, environment) {
  const started = startScript(args, environment);
  const timer = setTimeout(() => {
    started.child.kill("SIGKILL");
  }, 20000);
  try {
    return await started.done;
  } finally {
    clearTimeout(timer);
  }
}

for (const shipped of [
  undefined,
  "",
  "  ",
  "secret",
  "please-change-this-to-random-value",
]) {
  test(`exits with the fall-back status at once, asking the app nothing, when ONEUPTIME_SECRET is ${JSON.stringify(shipped)}`, async () => {
    freshRequests();
    app.answer = unchangedAnswer("etag-1");
    const environment = {
      SERVER_APP_HOSTNAME: "127.0.0.1",
      APP_PORT: String(app.port),
      PORT: "0",
    };
    if (shipped !== undefined) {
      environment.ONEUPTIME_SECRET = shipped;
    }

    const run = await runScript([], environment);

    assert.equal(run.code, CertificateFetch.FALL_BACK_EXIT_STATUS);
    assert.equal(CertificateFetch.FALL_BACK_EXIT_STATUS, 78);
    assert.match(
      run.stderr,
      /Cannot ask the app for the certificates: ONEUPTIME_SECRET is unset or still a value this repository ships, which the app refuses from every caller\. The ingress copies them from the database instead\./,
    );
    assert.equal(app.requests.length, 0);
  });
}

test("--once copies each set once and exits 0, or 78 when the app has no route for them", async () => {
  freshRequests();
  app.answer = certificatesAnswer([], "etag-1");
  const environment = {
    SERVER_APP_HOSTNAME: "127.0.0.1",
    APP_PORT: String(app.port),
    ONEUPTIME_SECRET: KEY,
  };

  const copied = await runScript(["--once"], environment);
  assert.equal(copied.code, 0, copied.stderr);
  assert.match(
    copied.stdout,
    /Not copying the primary host's certificate: PROVISION_SSL is not true\./,
  );
  assert.match(
    copied.stdout,
    /Copied the custom domains' certificates from the app: 0 certificates, 0 files written\./,
  );
  assert.equal(app.requests.length, 1);
  assert.equal(app.requests[0].headers.clusterkey, encodeURIComponent(KEY));

  app.answer = jsonAnswer(404, { message: "Page not found" });
  const refused = await runScript(["--once"], environment);
  assert.equal(refused.code, 78);
  assert.match(refused.stderr, /has no route for the ingress's certificates/);
});

/*
 * The key from a file, as Docker secrets or a CSI volume mount it (#12881):
 * ONEUPTIME_SECRET_FILE wins over ONEUPTIME_SECRET, as in the app.
 */
test("asks with the key in the file ONEUPTIME_SECRET_FILE names, over ONEUPTIME_SECRET", async () => {
  freshRequests();
  app.answer = certificatesAnswer([], "etag-1");
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "certificate-fetch-secret-"),
  );
  const file = path.join(directory, "oneuptime_secret");
  fs.writeFileSync(file, `${KEY}\n`, { mode: 0o600 });

  try {
    const copied = await runScript(["--once"], {
      SERVER_APP_HOSTNAME: "127.0.0.1",
      APP_PORT: String(app.port),
      ONEUPTIME_SECRET: "please-change-this-to-random-value",
      ONEUPTIME_SECRET_FILE: file,
    });

    assert.equal(copied.code, 0, copied.stderr);
    assert.equal(app.requests.length, 1);
    assert.equal(app.requests[0].headers.clusterkey, encodeURIComponent(KEY));
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

test("a file ONEUPTIME_SECRET_FILE names that cannot be read: said, the app not asked, and the database sidecar's work", async () => {
  freshRequests();
  app.answer = unchangedAnswer("etag-1");
  const missing = path.join(os.tmpdir(), "certificate-fetch-no-such-secret");

  const run = await runScript([], {
    SERVER_APP_HOSTNAME: "127.0.0.1",
    APP_PORT: String(app.port),
    PORT: "0",
    ONEUPTIME_SECRET: KEY,
    ONEUPTIME_SECRET_FILE: missing,
  });

  assert.equal(run.code, CertificateFetch.FALL_BACK_EXIT_STATUS);
  assert.ok(
    run.stderr.includes(
      `[ingress] Cannot read ONEUPTIME_SECRET_FILE, ${missing}: ENOENT`,
    ),
    run.stderr,
  );
  assert.equal(app.requests.length, 0);
});

test("readKey: the file's key, without the spaces and line breaks around it", () => {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "certificate-fetch-secret-"),
  );
  const file = path.join(directory, "oneuptime_secret");
  fs.writeFileSync(file, `  ${KEY}\n`, { mode: 0o600 });

  try {
    assert.equal(CertificateFetch.readKey(file), KEY);
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

test("an ONEUPTIME_SECRET_FILE of spaces names no file: asks with ONEUPTIME_SECRET", async () => {
  freshRequests();
  app.answer = certificatesAnswer([], "etag-1");

  const copied = await runScript(["--once"], {
    SERVER_APP_HOSTNAME: "127.0.0.1",
    APP_PORT: String(app.port),
    ONEUPTIME_SECRET: KEY,
    ONEUPTIME_SECRET_FILE: "  ",
  });

  assert.equal(copied.code, 0, copied.stderr);
  assert.equal(app.requests.length, 1);
  assert.equal(app.requests[0].headers.clusterkey, encodeURIComponent(KEY));
});

async function freePort() {
  const probe = http.createServer();
  await new Promise((resolve) => {
    probe.listen(0, "127.0.0.1", resolve);
  });
  const port = probe.address().port;
  await new Promise((resolve) => {
    probe.close(resolve);
  });
  return port;
}

async function statusOf(port, route) {
  try {
    const response = await fetch(`http://127.0.0.1:${port}${route}`);
    return { status: response.status, body: await response.json() };
  } catch {
    return null;
  }
}

test("as run.sh starts it: live at once, ready once its copies are done, and exits 0 on SIGTERM", async () => {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "certificate-fetch-run-"),
  );
  const pidFile = path.join(directory, "nginx.pid");
  fs.writeFileSync(pidFile, `${process.pid}\n`);
  freshRequests();
  app.answer = certificatesAnswer([], "etag-1");
  const port = await freePort();

  const running = startScript([], {
    SERVER_APP_HOSTNAME: "127.0.0.1",
    APP_PORT: String(app.port),
    ONEUPTIME_SECRET: KEY,
    PORT: String(port),
    NGINX_PID_FILE: pidFile,
  });
  try {
    let live = null;
    let ready = null;
    const deadline = Date.now() + 10000;
    while (Date.now() < deadline) {
      live = live || (await statusOf(port, "/status/live"));
      ready = await statusOf(port, "/status/ready");
      if (ready && ready.status === 200) {
        break;
      }
      await new Promise((resolve) => {
        setTimeout(resolve, 50);
      });
    }
    assert.deepEqual(live, { status: 200, body: { status: "ok" } });
    assert.deepEqual(ready, { status: 200, body: { status: "ok" } });
    assert.equal(app.requests.length, 1);
    assert.equal(running.child.exitCode, null);

    running.child.kill("SIGTERM");
    const exit = await running.done;
    assert.equal(exit.code, 0, exit.stderr);
    assert.match(
      exit.stdout,
      /Copied the custom domains' certificates from the app: 0 certificates, 0 files written\./,
    );
    assert.match(
      exit.stdout,
      /Every TLS certificate has been copied from the app to disk\./,
    );
  } finally {
    if (running.child.exitCode === null && running.child.signalCode === null) {
      running.child.kill("SIGKILL");
    }
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

/*
 * Your own certificate for HOST (#12971): SSL_CERTIFICATE_FILE and
 * SSL_CERTIFICATE_KEY_FILE name it, and the primary host's set is copied
 * from those files every minute in place of the app's Let's Encrypt one,
 * which is never asked for. Certificates made with openssl
 * (TestCertificates.js).
 */
const HostCertificate = require("../HostCertificate");
const { hasOpenssl, makeTestCertificates } = require("./TestCertificates");

const ownCertificateSkip = hasOpenssl ? false : "openssl not on PATH";

// An ingress whose own certificate is the pair of files `files` names.
function ingressWithOwnCertificate(files, options = {}) {
  const env = {
    SSL_CERTIFICATE_FILE: files.certificate,
    SSL_CERTIFICATE_KEY_FILE: files.key,
    HOST: "oneuptime.acme.com",
  };

  return makeIngress({
    ...options,
    state: {
      ownCertificate: true,
      env,
      // Checked against today, not the ingress's stand-in clock of 1970.
      readOwnCertificate: () => {
        return HostCertificate.readInIngress({ env });
      },
    },
  });
}

test(
  "your own certificate for HOST is copied from its files where nginx serves HOST, nginx is configured and reloaded, and the app is never asked",
  { skip: ownCertificateSkip },
  async () => {
    const made = makeTestCertificates();
    const files = {
      certificate: made.path("host.crt"),
      key: made.path("host.key"),
    };
    fs.copyFileSync(made.good.certificate, files.certificate);
    fs.copyFileSync(made.good.key, files.key);
    const ingress = ingressWithOwnCertificate(files);
    const conf = path.join(ingress.directory, "nginx.conf");
    freshRequests();
    try {
      assert.deepEqual(
        await CertificateFetch.copyOwnCertificate(ingress.state),
        { certificates: 1, filesWritten: 2 },
      );
      const served = ingress.file("ServerCerts", "oneuptime.acme.com.crt");
      const servedKey = ingress.file("ServerCerts", "oneuptime.acme.com.key");
      assert.equal(
        fs.readFileSync(served, "utf8"),
        made.read(made.good.certificate),
      );
      assert.equal(
        fs.readFileSync(servedKey, "utf8"),
        made.read(made.good.key),
      );
      assert.equal(modeOf(servedKey), 0o600);
      assert.deepEqual(ingress.calls(), [
        "envsubst oneuptime.acme.com",
        `nginx -t -c ${conf}`,
        `nginx -c ${conf} -s reload`,
      ]);
      assert.equal(ingress.logs.length, 2);
      assert.match(
        ingress.logs[0],
        /^HOST \(oneuptime\.acme\.com\) is served with the certificate in .*host\.crt, issued by Acme Corp for oneuptime\.acme\.com; it expires on \d{4}-\d{2}-\d{2}\.$/,
      );
      assert.equal(
        ingress.logs[1],
        "Reloaded nginx for the certificate of oneuptime.acme.com.",
      );
      assert.deepEqual(ingress.errors, []);
      assert.equal(app.requests.length, 0);

      // Unchanged: nothing written, and nginx left alone.
      assert.deepEqual(
        await CertificateFetch.copyOwnCertificate(ingress.state),
        { certificates: 1, filesWritten: 0 },
      );
      assert.equal(ingress.calls().length, 3);

      // Renewed over the same files: served within the minute, with a reload.
      fs.copyFileSync(made.other.certificate, files.certificate);
      fs.copyFileSync(made.other.key, files.key);
      assert.deepEqual(
        await CertificateFetch.copyOwnCertificate(ingress.state),
        { certificates: 1, filesWritten: 2 },
      );
      assert.equal(
        fs.readFileSync(servedKey, "utf8"),
        made.read(made.other.key),
      );
      assert.deepEqual(ingress.calls().slice(3), [
        `nginx -t -c ${conf}`,
        `nginx -c ${conf} -s reload`,
      ]);
      assert.equal(app.requests.length, 0);
    } finally {
      ingress.cleanUp();
      made.cleanUp();
    }
  },
);

test(
  "a pair that cannot be served is not copied, and is said once until what is wrong changes: nginx keeps what it has",
  { skip: ownCertificateSkip },
  async () => {
    const made = makeTestCertificates();
    const files = {
      certificate: made.path("host.crt"),
      key: made.path("host.key"),
    };
    fs.copyFileSync(made.good.certificate, files.certificate);
    fs.copyFileSync(made.good.key, files.key);
    const ingress = ingressWithOwnCertificate(files);
    try {
      await CertificateFetch.copyOwnCertificate(ingress.state);
      const served = ingress.file("ServerCerts", "oneuptime.acme.com.crt");
      const callsBefore = ingress.calls().length;

      // A renewed certificate with the old key.
      fs.copyFileSync(made.other.certificate, files.certificate);
      for (let minute = 0; minute < 3; minute++) {
        assert.deepEqual(
          await CertificateFetch.copyOwnCertificate(ingress.state),
          { certificates: 0, filesWritten: 0 },
        );
      }
      assert.deepEqual(ingress.errors, [
        `Not serving your own certificate for HOST: The private key in ${files.key} is not the key of the certificate in ${files.certificate}, so nginx cannot serve them. Put the key the certificate was issued with in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key. Until it can be served, HOST keeps the certificate it has, and the files are read again every minute.`,
      ]);
      assert.equal(
        fs.readFileSync(served, "utf8"),
        made.read(made.good.certificate),
      );
      assert.equal(ingress.calls().length, callsBefore);

      // Something else wrong: said again.
      fs.rmSync(files.certificate);
      await CertificateFetch.copyOwnCertificate(ingress.state);
      assert.equal(ingress.errors.length, 2);
      assert.match(
        ingress.errors[1],
        /SSL_CERTIFICATE_FILE names .*host\.crt, which does not exist\./,
      );

      // Fixed: served, and the next problem is said again.
      fs.copyFileSync(made.other.certificate, files.certificate);
      fs.copyFileSync(made.other.key, files.key);
      assert.deepEqual(
        await CertificateFetch.copyOwnCertificate(ingress.state),
        { certificates: 1, filesWritten: 2 },
      );
      assert.equal(ingress.state.ownCertificateProblem, null);
      assert.equal(
        fs.readFileSync(served, "utf8"),
        made.read(made.other.certificate),
      );
    } finally {
      ingress.cleanUp();
      made.cleanUp();
    }
  },
);

test(
  "with your own certificate the primary host's set is read every minute, ready from the first read, and the app is never asked for it",
  { skip: ownCertificateSkip },
  async () => {
    const made = makeTestCertificates();
    const ingress = ingressWithOwnCertificate(
      { certificate: made.path("missing.crt"), key: made.good.key },
      {
        onSleep: (count) => {
          if (count === 3) {
            throw new StopCopying();
          }
        },
      },
    );
    freshRequests();
    try {
      await assert.rejects(
        CertificateFetch.keepCopying(
          ingress.state,
          CertificateFetch.PRIMARY_HOST,
        ),
        StopCopying,
      );
      assert.deepEqual(ingress.sleeps, [60 * 1000, 60 * 1000, 60 * 1000]);
      assert.ok(ingress.state.copied.has(CertificateFetch.PRIMARY_HOST));
      assert.equal(app.requests.length, 0);
      assert.equal(ingress.errors.length, 1);
    } finally {
      ingress.cleanUp();
      made.cleanUp();
    }
  },
);

test(
  "--once's copy fails while your own certificate cannot be served, and passes once it is",
  { skip: ownCertificateSkip },
  async () => {
    const made = makeTestCertificates();
    const files = {
      certificate: made.path("host.crt"),
      key: made.path("host.key"),
    };
    fs.copyFileSync(made.elsewhere.certificate, files.certificate);
    fs.copyFileSync(made.elsewhere.key, files.key);
    const ingress = ingressWithOwnCertificate(files);
    freshRequests();
    app.answer = certificatesAnswer([], "etag-1");
    try {
      assert.equal(await CertificateFetch.copyOnce(ingress.state), 1);

      fs.copyFileSync(made.good.certificate, files.certificate);
      fs.copyFileSync(made.good.key, files.key);
      assert.equal(await CertificateFetch.copyOnce(ingress.state), 0);
      // The custom domains' certificates are still the app's.
      assert.equal(app.requests.length, 2);
      assert.deepEqual(
        app.requests.map((request) => {
          return JSON.parse(request.body).set;
        }),
        [CertificateFetch.CUSTOM_DOMAINS, CertificateFetch.CUSTOM_DOMAINS],
      );
    } finally {
      ingress.cleanUp();
      made.cleanUp();
    }
  },
);
