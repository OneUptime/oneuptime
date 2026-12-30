/**
 * A real nginx on the shipped config, for the tests that need one to answer:
 * the template rendered by the real envsubst-on-templates.sh, nginx.conf with
 * what depends on the image moved into a temporary prefix, the ingress's 7849
 * and 7850 on loopback ports of their own.
 *
 * Where there is no nginx, or one older than the config needs, the tests skip
 * (nginxSkipReason): the Nginx Test workflow's image job runs them in the
 * ingress image, and the runner's job, without nginx, skips them.
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const { spawn, spawnSync } = require("node:child_process");

const {
  NGINX_DIRECTORY,
  readNginxConf,
  readTemplate,
} = require("./NginxConfigParser");
const { reservePorts } = require("./ReservePorts");
const { scriptPath } = require("./StubNginx");

const SCRIPT_PATH = path.join(NGINX_DIRECTORY, "envsubst-on-templates.sh");

function isOnPath(binary, args = ["--version"]) {
  const probe = spawnSync(binary, args, { encoding: "utf8" });

  return !probe.error && probe.status === 0;
}

const scriptSkipReason =
  isOnPath("sh", ["-c", "exit 0"]) && isOnPath("envsubst")
    ? false
    : "sh or envsubst not on PATH";

/*
 * The config uses `http2 on;`, which nginx before 1.25.1 refuses, and with
 * the upstream pools `sticky` (/realtime's, #12595), which open-source nginx
 * has since 1.29.6.
 */
const MINIMUM_NGINX_VERSION = [1, 29, 6];

const nginxSkipReason = (() => {
  if (scriptSkipReason) {
    return scriptSkipReason;
  }

  const probe = spawnSync("nginx", ["-v"], { encoding: "utf8" });
  const match = probe.error
    ? null
    : /nginx\/(\d+)\.(\d+)\.(\d+)/.exec(
        `${probe.stderr || ""}${probe.stdout || ""}`,
      );

  if (!match) {
    return "nginx binary not on PATH";
  }

  const version = match.slice(1, 4).map(Number);
  const decidingIndex = MINIMUM_NGINX_VERSION.findIndex((floor, index) => {
    return version[index] !== floor;
  });

  return decidingIndex !== -1 &&
    version[decidingIndex] < MINIMUM_NGINX_VERSION[decidingIndex]
    ? `nginx ${version.join(".")} predates ${MINIMUM_NGINX_VERSION.join(".")}, which the shipped config requires`
    : false;
})();

// The real envsubst-on-templates.sh over the template, as the container runs it.
function renderTemplate(environment) {
  return renderTemplateWithOutput(environment).rendered;
}

// The same, with what the script said on its way: its warnings go to stderr.
function renderTemplateWithOutput(environment) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-nginx-"));

  try {
    const templateDirectory = path.join(directory, "templates");
    const outputDirectory = path.join(directory, "out");

    fs.mkdirSync(templateDirectory);
    fs.mkdirSync(outputDirectory);
    fs.writeFileSync(
      path.join(templateDirectory, "default.conf.template"),
      readTemplate(),
    );

    const result = spawnSync("sh", [SCRIPT_PATH], {
      encoding: "utf8",
      env: {
        PATH: scriptPath(),
        NGINX_ENVSUBST_TEMPLATE_DIR: templateDirectory,
        NGINX_ENVSUBST_OUTPUT_DIR: outputDirectory,
        ...environment,
      },
    });

    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);

    return {
      rendered: fs.readFileSync(
        path.join(outputDirectory, "default.conf"),
        "utf8",
      ),
      stdout: result.stdout,
      stderr: result.stderr,
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

/*
 * The folders the rendered default.conf's caches move to in a prefix. The
 * two the template has keep the names their suites look for
 * (StatusPageMicroCache, StaticAssetCache); any other is "<folder>-cache".
 */
const CACHE_FOLDERS_IN_PREFIX = {
  "status-page": "status-page-cache",
  static: "static-asset-cache",
};

/*
 * The rendered default.conf with what depends on the image moved into
 * `prefix`: the log folder its own access_log lines write to, and the folder
 * of each of its caches - the status page micro-cache's and the frontends'
 * files' (#12395). nginx makes a cache's folder when it starts, but not the
 * folders above it, and a runner's nginx has no /var/cache/nginx: a cache
 * left there stopped every nginx a test started on the runner ("mkdir()
 * /var/cache/nginx/static failed", the 18.4.0 release branch). Every test
 * that runs nginx, or nginx -t, on the rendered template writes it through
 * this.
 */
function defaultConfInPrefix(defaultConf, prefix) {
  return defaultConf
    .replace(/\/var\/log\/nginx\//g, `${prefix}/logs/`)
    .replace(
      /(proxy_cache_path\s+)\/var\/cache\/nginx\/([^\s;]+)/g,
      (_match, directive, folder) => {
        const moved = CACHE_FOLDERS_IN_PREFIX[folder] || `${folder}-cache`;

        return `${directive}${prefix}/${moved}`;
      },
    );
}

// nginx.conf with what depends on the image moved into `prefix`.
function mainConfIn(prefix) {
  return readNginxConf()
    .replace(/^load_module .*\n/m, "")
    .replace(/^user\s+.*\n/m, "")
    .replace(/^worker_processes\s+.*\n/m, "worker_processes 1;\n")
    .replace(/^\s*include\s+\/etc\/nginx\/mime\.types;\n/m, "")
    .replace(/\/var\/log\/nginx\//g, `${prefix}/logs/`)
    .replace(/\/var\/run\/nginx\.pid/g, `${prefix}/logs/nginx.pid`)
    .replace(
      "include /etc/nginx/conf.d/default.conf;",
      `include ${prefix}/conf.d/default.conf;`,
    )
    .replace(/^http\s*\{/m, (match) => {
      return [
        match,
        `    client_body_temp_path ${prefix}/client_temp;`,
        `    proxy_temp_path ${prefix}/proxy_temp;`,
        `    fastcgi_temp_path ${prefix}/fastcgi_temp;`,
        `    uwsgi_temp_path ${prefix}/uwsgi_temp;`,
        `    scgi_temp_path ${prefix}/scgi_temp;`,
      ].join("\n");
    });
}

function wait(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

function canConnect(port) {
  return new Promise((resolve) => {
    const socket = net.connect({ host: "127.0.0.1", port });

    socket.once("connect", () => {
      socket.destroy();
      resolve(true);
    });
    socket.once("error", () => {
      resolve(false);
    });
  });
}

/*
 * A real nginx on the template rendered for `environment`, in a temporary
 * prefix: its 7849 and 7850 on loopback, its logs and the folders of its
 * caches - the status page micro-cache's and the frontends' files' (#12395)
 * - in the prefix. `checkRendered` sees the rendered config, and the
 * prefix, before nginx starts on it. `editRendered`, when given, returns the
 * config nginx starts on instead, for a test that needs a timer shorter than
 * the shipped one.
 */
async function startNginx(environment, options = {}) {
  const prefix = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-nginx-"));
  // The workers may run as another user than the one that made it.
  fs.chmodSync(prefix, 0o755);
  fs.mkdirSync(path.join(prefix, "conf.d"));
  fs.mkdirSync(path.join(prefix, "logs"));
  fs.writeFileSync(path.join(prefix, "nginx.conf"), mainConfIn(prefix));

  const [httpPort, tlsPort] = await reservePorts(2);

  const edit =
    options.editRendered ||
    ((config) => {
      return config;
    });
  const rendered = defaultConfInPrefix(
    edit(renderTemplate(environment))
      .replace(/^(\s*listen\s+)7849\b/gm, `$1127.0.0.1:${httpPort}`)
      .replace(/^(\s*listen\s+)7850\b/gm, `$1127.0.0.1:${tlsPort}`),
    prefix,
  );

  if (options.checkRendered) {
    options.checkRendered(rendered, prefix);
  }

  fs.writeFileSync(path.join(prefix, "conf.d", "default.conf"), rendered);

  const nginx = spawn(
    "nginx",
    [
      "-p",
      prefix,
      "-e",
      path.join(prefix, "logs", "startup-error.log"),
      "-c",
      path.join(prefix, "nginx.conf"),
      "-g",
      "daemon off;",
    ],
    { stdio: ["ignore", "pipe", "pipe"] },
  );
  let output = "";
  nginx.stdout.on("data", (chunk) => {
    output += chunk;
  });
  nginx.stderr.on("data", (chunk) => {
    output += chunk;
  });

  const deadline = Date.now() + 15000;
  let listening = false;

  while (Date.now() < deadline && nginx.exitCode === null) {
    if (await canConnect(httpPort)) {
      listening = true;
      break;
    }

    await wait(50);
  }

  assert.ok(listening, `nginx did not start: ${output}`);

  return {
    port: httpPort,
    tlsPort,
    prefix,
    rendered,
    process: nginx,
    stop: async () => {
      if (nginx.exitCode === null) {
        const exited = new Promise((resolve) => {
          nginx.once("exit", resolve);
        });

        nginx.kill("SIGTERM");

        const stopped = await Promise.race([
          exited.then(() => {
            return true;
          }),
          wait(5000).then(() => {
            return false;
          }),
        ]);

        if (!stopped) {
          nginx.kill("SIGKILL");
          await exited;
        }
      }

      fs.rmSync(prefix, { recursive: true, force: true });
    },
  };
}

// The logs nginx.conf names, in the prefix startNginx gives nginx.
function accessLogOf(nginx) {
  return path.join(nginx.prefix, "logs", "access.log");
}

function errorLogOf(nginx) {
  return path.join(nginx.prefix, "logs", "error.log");
}

function readLog(file) {
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
}

/*
 * The log in `file` once `holds` is true of it, within 10 seconds. The
 * access log is buffered (buffer=64k flush=10s in nginx.conf), so nginx is
 * asked to reopen its logs each time, which writes out what it holds.
 */
async function logOnceItHolds(nginx, file, holds, description) {
  const deadline = Date.now() + 10000;

  while (Date.now() < deadline) {
    nginx.process.kill("SIGUSR1");
    await wait(200);

    const log = readLog(file);

    if (holds(log)) {
      return log;
    }
  }

  assert.fail(`${description}: ${readLog(file)}`);
}

/*
 * A stock install's container environment, IPv4 only, in front of the app
 * on `appPort`, for HOST `host`. Docker Compose, its quickstart and the Helm
 * chart always give the ingress NGINX_LISTEN_ADDRESS and NGINX_LISTEN_OPTIONS
 * (empty unless set), and run.sh exports NGINX_RESOLVER: without them the
 * script leaves ${NGINX_LISTEN_ADDRESS} in every listen, and nginx does not
 * start (#13808).
 */
function containerEnvironment(appPort, host = "oneuptime.example.com") {
  return {
    HOST: host,
    SERVER_APP_HOSTNAME: "127.0.0.1",
    APP_PORT: String(appPort),
    SERVER_INGEST_HOSTNAME: "127.0.0.1",
    INGEST_PORT: String(appPort),
    SERVER_HOME_HOSTNAME: "127.0.0.1",
    HOME_PORT: String(appPort),
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "127.0.0.1",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    // No IPv6 twin on [::]:7849, which every nginx started here would share.
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
    NGINX_UPSTREAM_KEEPALIVE: "false",
    NGINX_STATUS_PAGE_PROXY_CACHE: "false",
  };
}

module.exports = {
  scriptSkipReason,
  nginxSkipReason,
  MINIMUM_NGINX_VERSION,
  renderTemplate,
  renderTemplateWithOutput,
  defaultConfInPrefix,
  mainConfIn,
  startNginx,
  accessLogOf,
  errorLogOf,
  logOnceItHolds,
  containerEnvironment,
  wait,
  canConnect,
};
