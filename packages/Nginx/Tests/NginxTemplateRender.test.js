/**
 * Renders default.conf.template the way the container actually renders it and
 * asserts on the result.
 *
 * run.sh calls envsubst-on-templates.sh, which strips a couple of optional
 * blocks with sed and then runs envsubst with a shell-format list built from
 * `env`. The consequence that matters: a variable that is NOT in the container
 * environment is left in the output as the literal text "${NAME}", which nginx
 * then reads as a reference to an nginx variable of that name. The ingest
 * access-log switch depends on exactly that behaviour, so these tests pin it
 * down with the real envsubst instead of trusting a comment.
 */

const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const { spawn, spawnSync } = require("node:child_process");

const {
  NGINX_DIRECTORY,
  ingressListenEnvironment,
  primaryHttp2Environment,
  primaryServerNameEnvironment,
  sslTlsEnvironment,
  resolverValidEnvironment,
  readTemplate,
  readNginxConf,
  withoutOtlpGrpcPort,
  withoutProxyProtocol,
  withoutTrustedEdgeOnly,
} = require("./NginxConfigParser");
const { readDemoAddresses } = require("./HomeShortAddresses");
const { defaultConfInPrefix } = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");
const {
  exampleOf,
  listPublicAddresses,
} = require("./TelemetryIngestAddresses");

const template = readTemplate();
const nginxConf = readNginxConf();

function isOnPath(binary) {
  const probe = spawnSync(binary, ["--version"], { encoding: "utf8" });

  if (probe.error) {
    return false;
  }

  // nginx prints its version to stderr and exits 0; envsubst exits 0 too.
  return probe.status === 0;
}

const hasEnvsubst = isOnPath("envsubst");

/*
 * The shipped image's nginx (Nginx/Dockerfile.tpl). `nginx -t` is only a
 * meaningful check against a binary at least this new: the config uses
 * `http2 on;`, a directive added in 1.25.1 that older builds reject outright.
 * Ubuntu runners carry 1.24, so validating there would fail on a config that
 * is correct for the version OneUptime actually runs.
 */
const MINIMUM_NGINX_VERSION = [1, 27, 4];

/** [major, minor, patch] of the nginx on PATH, or null if there is none. */
function localNginxVersion() {
  const probe = spawnSync("nginx", ["-v"], { encoding: "utf8" });

  if (probe.error) {
    return null;
  }

  // nginx writes "nginx version: nginx/1.24.0" to stderr.
  const match = /nginx\/(\d+)\.(\d+)\.(\d+)/.exec(
    `${probe.stderr || ""}${probe.stdout || ""}`,
  );

  return match ? match.slice(1, 4).map(Number) : null;
}

const nginxVersion = localNginxVersion();

/** Reason to skip the `nginx -t` check, or false to run it. */
const nginxCheckSkipReason = (() => {
  if (!nginxVersion) {
    return "nginx binary not on PATH";
  }

  // Compare lexicographically: the FIRST component that differs decides, so a
  // later component can never overturn it (2.0.0 is newer than 1.25.1).
  const decidingIndex = MINIMUM_NGINX_VERSION.findIndex((floor, index) => {
    return nginxVersion[index] !== floor;
  });

  const tooOld =
    decidingIndex !== -1 &&
    nginxVersion[decidingIndex] < MINIMUM_NGINX_VERSION[decidingIndex];

  return tooOld
    ? `nginx ${nginxVersion.join(".")} predates ${MINIMUM_NGINX_VERSION.join(".")}, which the shipped config requires`
    : false;
})();

/** Every ${NAME} placeholder the template contains. */
function templateVariables(source) {
  const names = new Set();
  const pattern = /\$\{([A-Za-z_][A-Za-z0-9_]*)\}/g;
  let match;

  while ((match = pattern.exec(source)) !== null) {
    names.add(match[1]);
  }

  return names;
}

/**
 * Reproduce envsubst-on-templates.sh: the two sed line removals, the
 * upstream-keepalive block removal, then envsubst with a shell-format list
 * built from the environment we hand it.
 */
function render(environment) {
  const env = { PATH: process.env.PATH, ...environment };
  let source = template;

  if (!env.SERVER_NAMES_HASH_BUCKET_SIZE) {
    source = source.replace(
      /^[ \t]*server_names_hash_bucket_size[ \t].*\n/gm,
      "",
    );
  }

  if (!env.SERVER_NAMES_HASH_MAX_SIZE) {
    source = source.replace(/^[ \t]*server_names_hash_max_size[ \t].*\n/gm, "");
  }

  if (env.NGINX_UPSTREAM_KEEPALIVE !== "true") {
    source = source.replace(
      /^[ \t]*# BEGIN upstream-keepalive[\s\S]*?# END upstream-keepalive\n/gm,
      "",
    );
  }

  if (env.NGINX_STATUS_PAGE_PROXY_CACHE !== "true") {
    source = source.replace(
      /^[ \t]*# BEGIN status-page-proxy-cache[\s\S]*?# END status-page-proxy-cache\n/gm,
      "",
    );
  }

  if (env.NGINX_EDGE_RATE_LIMIT !== "true") {
    source = source.replace(
      /^[ \t]*# BEGIN edge-rate-limit[\s\S]*?# END edge-rate-limit\n/gm,
      "",
    );
  }

  if (env.NGINX_OTLP_GRPC !== "true") {
    source = withoutOtlpGrpcPort(source);
  }

  if (env.NGINX_PROXY_PROTOCOL !== "true") {
    source = withoutProxyProtocol(source);
  }

  if (env.NGINX_TRUSTED_EDGE_ONLY !== "true") {
    source = withoutTrustedEdgeOnly(source);
  }

  const shellFormat = Object.keys(env)
    .map((name) => {
      return `\${${name}}`;
    })
    .join(" ");

  const result = spawnSync("envsubst", [shellFormat], {
    input: source,
    encoding: "utf8",
    env,
  });

  assert.equal(result.status, 0, result.stderr);

  return result.stdout;
}

/**
 * A full container environment minus the variables under test, so a render is
 * representative of a real deployment. The listen directives are the ones
 * envsubst-on-templates.sh exports for the NGINX_LISTEN_ADDRESS it ends up
 * with, on a kernel with IPv6, and the primary server's name the one it
 * exports for HOST; an override names them to differ. NGINX_HTTP2 is what the
 * script exports for the setting (on unless an override says off), and
 * NGINX_RESOLVER_VALID what it exports for that one (30s unless an override
 * says otherwise).
 */
function baseEnvironment(overrides = {}) {
  const environment = {};

  for (const name of templateVariables(template)) {
    environment[name] = `dummy-${name.toLowerCase()}`;
  }

  Object.assign(environment, {
    APP_PORT: "3002",
    INGEST_PORT: "3002",
    HOME_PORT: "1444",
    HOST: "oneuptime.example.com",
    BILLING_ENABLED: "false",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    BACKEND_APP_TARGET: "$backend_app",
    BACKEND_APP_REALTIME_TARGET: "$backend_app",
    BACKEND_APP_GRPC_TARGET: "$backend_app_grpc",
    BACKEND_INGEST_TARGET: "$backend_ingest",
    BACKEND_INGEST_GRPC_TARGET: "$backend_ingest_grpc",
    NGINX_UPSTREAM_SERVER_PARAMS: "",
    NGINX_RESOLVER: "127.0.0.11",
    NGINX_RESOLVER_VALID: "30s",
    PROVISION_SSL_CERTIFICATE_DIRECTIVE: "",
    PROVISION_SSL_CERTIFICATE_KEY_DIRECTIVE: "",
    SERVER_APP_HOSTNAME: "app",
    SERVER_APP_REALTIME_HOSTNAME: "app",
    SERVER_INGEST_HOSTNAME: "app",
    SERVER_HOME_HOSTNAME: "home",
  });

  delete environment.SERVER_NAMES_HASH_BUCKET_SIZE;
  delete environment.SERVER_NAMES_HASH_MAX_SIZE;
  delete environment.NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS;
  delete environment.NGINX_INGEST_ACCESS_LOG;

  const listenAddress =
    overrides.NGINX_LISTEN_ADDRESS === undefined
      ? environment.NGINX_LISTEN_ADDRESS
      : overrides.NGINX_LISTEN_ADDRESS;
  const host = overrides.HOST === undefined ? environment.HOST : overrides.HOST;

  return {
    ...environment,
    ...ingressListenEnvironment({ listenAddress }),
    ...primaryServerNameEnvironment(host),
    ...overrides,
    ...primaryHttp2Environment(overrides.NGINX_HTTP2),
    ...sslTlsEnvironment({
      protocols: overrides.NGINX_SSL_PROTOCOLS,
      ecdhCurve: overrides.NGINX_SSL_ECDH_CURVE,
    }),
    ...resolverValidEnvironment(overrides.NGINX_RESOLVER_VALID),
  };
}

test("the only template variable the container environment does not supply is the ingest switch", () => {
  // Everything else is either exported by envsubst-on-templates.sh or set on
  // the ingress service in docker-compose / the Helm chart. A new placeholder
  // that nothing supplies renders as literal "${NAME}" and takes nginx down at
  // startup, so a new one has to be a deliberate, declared-in-nginx.conf case.
  const suppliedByEnvsubstScript = new Set();
  const script = fs.readFileSync(
    path.join(NGINX_DIRECTORY, "envsubst-on-templates.sh"),
    "utf8",
  );
  const exportPattern = /export\s+([A-Z_][A-Z0-9_]*)=/g;
  let match;

  while ((match = exportPattern.exec(script)) !== null) {
    suppliedByEnvsubstScript.add(match[1]);
  }

  const suppliedByContainerEnvironment = new Set([
    // Detected from /etc/resolv.conf and exported by run.sh, not by
    // envsubst-on-templates.sh.
    "NGINX_RESOLVER",
    "APP_PORT",
    "BILLING_ENABLED",
    "HOME_PORT",
    "HOST",
    "NGINX_LISTEN_ADDRESS",
    "NGINX_LISTEN_OPTIONS",
    "SERVER_APP_HOSTNAME",
    "SERVER_HOME_HOSTNAME",
    // Removed from the template by sed when unset, so never left dangling.
    "SERVER_NAMES_HASH_BUCKET_SIZE",
    "SERVER_NAMES_HASH_MAX_SIZE",
  ]);

  const unsupplied = [...templateVariables(template)].filter((name) => {
    return (
      !suppliedByEnvsubstScript.has(name) &&
      !suppliedByContainerEnvironment.has(name)
    );
  });

  assert.deepEqual(unsupplied, ["NGINX_INGEST_ACCESS_LOG"]);

  // ...and that one is safe precisely because nginx.conf declares it.
  assert.ok(/\$NGINX_INGEST_ACCESS_LOG\s*\{/.test(nginxConf));
});

test(
  "an unset ingest switch renders to the nginx variable nginx.conf declares",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const rendered = render(baseEnvironment());

    assert.ok(
      rendered.includes(
        'map "${NGINX_INGEST_ACCESS_LOG}" $ingest_access_log {',
      ),
      "the unset case must fall through to the nginx.conf declaration",
    );

    // Nothing else may be left dangling: any other surviving ${...} would be an
    // unknown nginx variable and would refuse to start.
    const leftovers = [...templateVariables(rendered)];

    assert.deepEqual(leftovers, ["NGINX_INGEST_ACCESS_LOG"]);
  },
);

test(
  "the modelled container environment leaves no placeholder value in the render",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    /*
     * baseEnvironment gives every template variable a placeholder, then the
     * value a container has for each one that the container or
     * envsubst-on-templates.sh supplies. A variable the script starts to
     * export keeps its placeholder until NginxConfigParser models it, and the
     * render holds a value no container has: NGINX_RESOLVER_VALID (#13783)
     * rendered `valid=dummy-nginx_resolver_valid`, which nginx refuses, and
     * every test here that starts nginx failed on it (#13808). This names
     * the variable, and needs no nginx to.
     */
    const placeholders = [
      ...new Set(render(baseEnvironment()).match(/dummy-[a-z0-9_]+/g)),
    ];

    assert.deepEqual(
      placeholders,
      [],
      "model what envsubst-on-templates.sh exports for these in NginxConfigParser.js, and use it in baseEnvironment",
    );
  },
);

test(
  "an explicit off switch renders to a literal the map turns into 0",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    for (const offValue of ["off", "false", "0", "no"]) {
      const rendered = render(
        baseEnvironment({ NGINX_INGEST_ACCESS_LOG: offValue }),
      );

      assert.ok(
        rendered.includes(`map "${offValue}" $ingest_access_log {`),
        `expected map "${offValue}"`,
      );
      assert.ok(
        new RegExp(`^\\s*"${offValue}"\\s+0\\s*;`, "m").test(rendered),
        `${offValue} must still be mapped to 0 after rendering`,
      );
    }
  },
);

test(
  "an empty or affirmative ingest switch still renders a logging config",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    for (const onValue of ["", "on", "true", "1", "yes", "TRUE"]) {
      const rendered = render(
        baseEnvironment({ NGINX_INGEST_ACCESS_LOG: onValue }),
      );

      assert.ok(
        rendered.includes(`map "${onValue}" $ingest_access_log {`),
        `expected map "${onValue}"`,
      );
      assert.ok(
        !new RegExp(`^\\s*"${onValue}"\\s+0\\s*;`, "m").test(rendered),
        `${onValue} must not be mapped to 0`,
      );
    }
  },
);

test(
  "rendering leaves nginx's own runtime variables alone",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const rendered = render(baseEnvironment());

    for (const nginxVariable of [
      "$ingest_access_log",
      "$connection_upgrade",
      "$backend_app",
      "$host",
      "$remote_addr",
      "$proxy_add_x_forwarded_for",
    ]) {
      assert.ok(rendered.includes(nginxVariable), `${nginxVariable} was eaten`);
    }
  },
);

test(
  "the tuned directives survive rendering intact",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const rendered = render(baseEnvironment());

    assert.equal((rendered.match(/gzip_comp_level 5;/g) || []).length, 3);
    assert.equal((rendered.match(/gzip_vary on;/g) || []).length, 3);
    assert.equal((rendered.match(/gzip_proxied\s+any;/g) || []).length, 3);

    // One per operator-controllable ingest location: /telemetry, /otlp,
    // /opamp/, /kubernetes-cost, /security-events, /session-replay,
    // /pyroscope, /source-maps, /dsyms, ^~ /opentelemetry.proto.collector.,
    // /fluentd/logs, /syslog/v1/logs and /services/collector (Splunk HEC's root
    // paths) in the primary ingress, plus /otlp and /telemetry in each of the
    // two status-page servers (GH#3978, #12032).
    assert.equal(
      (
        rendered.match(
          /access_log \/var\/log\/nginx\/access\.log main buffer=64k flush=10s if=\$ingest_access_log;/g,
        ) || []
      ).length,
      17,
    );

    // The {8,} repetition quantifier in the immutable location's regex must not
    // be mangled by envsubst or by the sed passes, and it must still be quoted:
    // nginx's tokeniser would otherwise read that brace as the start of the
    // location block.
    assert.ok(
      rendered.includes(
        'location ~ "^/(accounts|admin|dashboard|public-dashboard|status-page)/dist/.+-[A-Z0-9]{8,}\\.(js|css|png|jpe?g|gif|svg|woff2?|eot|ttf|otf)$" {',
      ),
      "the immutable asset location did not survive rendering",
    );
    assert.ok(
      rendered.includes(
        'add_header Cache-Control "public, max-age=31536000, immutable";',
      ),
    );

    // The three directives that make that header and that upstream connection
    // actually behave: hide the upstream's own Cache-Control (add_header only
    // appends), and keep the upstream connection pooled instead of opening a new
    // one per chunk. Quotes and empty values are exactly the sort of thing a sed
    // or envsubst pass mangles, so assert on the rendered output, not the source.
    const immutableBlock = rendered.slice(
      rendered.indexOf('location ~ "^/(accounts|admin|dashboard'),
    );

    for (const directive of [
      "proxy_http_version 1.1;",
      'proxy_set_header Connection "";',
      "proxy_hide_header Cache-Control;",
    ]) {
      assert.ok(
        immutableBlock
          .slice(0, immutableBlock.indexOf("\n    }"))
          .includes(directive),
        `the immutable asset location lost "${directive}" in rendering`,
      );
    }
  },
);

test(
  "the rendered config passes nginx -t",
  { skip: nginxCheckSkipReason },
  () => {
    const prefix = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-nginx-"));

    fs.mkdirSync(path.join(prefix, "conf.d"), { recursive: true });
    fs.mkdirSync(path.join(prefix, "logs"), { recursive: true });

    // Strip the bits that depend on the container image rather than on this
    // config: the NJS module (nothing here uses js_*), the distro mime.types,
    // the nginx user, and the absolute log/pid paths.
    const mainConf = nginxConf
      .replace(/^load_module .*\n/m, "")
      .replace(/^user\s+.*\n/m, "")
      .replace(/^\s*include\s+\/etc\/nginx\/mime\.types;\n/m, "")
      .replace(/\/var\/log\/nginx\//g, `${prefix}/logs/`)
      .replace(/\/var\/run\/nginx\.pid/g, `${prefix}/logs/nginx.pid`)
      .replace(
        "include /etc/nginx/conf.d/default.conf;",
        `include ${prefix}/conf.d/default.conf;`,
      )
      // A distribution's nginx makes its temp folders where only root may.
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

    fs.writeFileSync(path.join(prefix, "nginx.conf"), mainConf);
    fs.writeFileSync(
      path.join(prefix, "conf.d", "default.conf"),
      // The template's own access_log and cache lines name the image's folders too.
      defaultConfInPrefix(render(baseEnvironment()), prefix),
    );

    const result = spawnSync(
      "nginx",
      ["-t", "-p", prefix, "-c", path.join(prefix, "nginx.conf")],
      { encoding: "utf8" },
    );

    assert.equal(result.status, 0, result.stderr);
  },
);

test(
  "the calendar feed location survives rendering in every server block",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    /*
     * The location's whole purpose is keeping a URL that carries a bearer
     * token out of nginx's logs: `access_log off` for the per-request line,
     * `error_log /dev/null crit` for the upstream-failure lines (which quote
     * the same request line, and which every polling client triggers during a
     * deploy), and `proxy_max_temp_file_size 0` for the [warn] nginx emits
     * when a large feed is spooled to a temp file. The sed passes and envsubst
     * run over the source before nginx sees it, so assert on the rendered
     * output: three copies of the location (one per server block), three of
     * each directive, and none of them anywhere else. The error log is the
     * exception: other locations whose URL is a credential silence it too
     * (KeysStayOutOfTheLogs.test.js), and rendering keeps each of those. A
     * blocklist feed's path can hold its secret too, so the location takes
     * those (#10345), as NginxConfig.test.js's CALENDAR_FEED_LOCATION_SPEC
     * says.
     */
    const rendered = render(baseEnvironment());

    const locationHeader =
      "location ~* ^/api/(on-call-calendar/(user|schedule|project)|scheduled-maintenance-calendar/project|blocklist-feed|user-notification-log-timeline/(acknowledge-page|acknowledge|pass-on-page|call/gather-input)|custom-notification-channel/page)/ {";

    assert.equal(rendered.split(locationHeader).length - 1, 3);
    assert.equal((rendered.match(/^\s*access_log off;/gm) || []).length, 3);
    for (const errorLog of [
      /^\s*error_log \/dev\/null crit;/gm,
      /^\s*error_log /gm,
    ]) {
      assert.equal(
        rendered.match(errorLog).length,
        template.match(errorLog).length,
      );
    }
    assert.equal(
      (rendered.match(/^\s*proxy_max_temp_file_size 0;/gm) || []).length,
      3,
    );
    assert.equal(
      (rendered.match(/^\s*proxy_max_temp_file_size /gm) || []).length,
      3,
    );

    // Each copy proxies to the app and keeps the pooled upstream connection.
    let searchFrom = 0;

    for (let copy = 0; copy < 3; copy++) {
      const start = rendered.indexOf(locationHeader, searchFrom);

      assert.ok(start >= 0, `copy ${copy + 1} of the location is missing`);

      const end = rendered.indexOf("\n    }", start);
      const block = rendered.slice(start, end);

      for (const directive of [
        "access_log off;",
        "error_log /dev/null crit;",
        "proxy_max_temp_file_size 0;",
        "proxy_pass $backend_app;",
        "proxy_http_version 1.1;",
        "proxy_set_header Connection $connection_upgrade;",
        "proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;",
        "resolver 127.0.0.11 valid=30s;",
      ]) {
        assert.ok(
          block.includes(directive),
          `copy ${copy + 1} of the calendar feed location lost "${directive}" in rendering`,
        );
      }

      searchFrom = end;
    }
  },
);

test(
  "the AI /api, /mqtt, and /mcp proxy timeouts survive rendering while regular /api uses 60s default",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const rendered = render(baseEnvironment());

    // AI /api regex (300s), custom-domain /api regex (300s), /realtime (300s),
    // /mqtt (300s), and /mcp (120s).
    assert.equal(
      (rendered.match(/proxy_read_timeout\s+\S+;/g) || []).length,
      5,
    );
    assert.equal(
      (rendered.match(/proxy_send_timeout\s+\S+;/g) || []).length,
      5,
    );

    const aiMarker =
      'location ~ "^/api/(ai-chat/|ai-insight/|external-mcp-server/test$|llm-provider/test$|data-observability/checks/suggest$|[^/]+/(generate-(postmortem|note)-from-ai|draft-with-ai|ai-explanation|similar-ai-check|ai-digest)(/|$)|(dashboard|monitor)/import/convert-query-with-ai$)" {';
    const aiBlockStart = rendered.indexOf(aiMarker);

    assert.ok(
      aiBlockStart >= 0,
      "the AI /api regex location did not survive rendering intact",
    );

    const aiBlock = rendered.slice(
      aiBlockStart,
      rendered.indexOf("\n    }", aiBlockStart),
    );

    assert.ok(
      aiBlock.includes("proxy_read_timeout 300s;"),
      "AI /api location lost its proxy_read_timeout in rendering",
    );
    assert.ok(
      aiBlock.includes("proxy_send_timeout 300s;"),
      "AI /api location lost its proxy_send_timeout in rendering",
    );

    const customDomainMarker =
      'location ~ "^/api/(status-page-domain|dashboard-domain|form-domain)/(verify-cname|check-dns|order-ssl|reissue-ssl)(/|$)" {';
    const customDomainBlockStart = rendered.indexOf(customDomainMarker);

    assert.ok(
      customDomainBlockStart >= 0,
      "the custom-domain verification /api regex location did not survive rendering intact",
    );

    const customDomainBlock = rendered.slice(
      customDomainBlockStart,
      rendered.indexOf("\n    }", customDomainBlockStart),
    );

    assert.ok(
      customDomainBlock.includes("proxy_read_timeout 300s;"),
      "custom-domain /api location lost its proxy_read_timeout in rendering",
    );
    assert.ok(
      customDomainBlock.includes("proxy_send_timeout 300s;"),
      "custom-domain /api location lost its proxy_send_timeout in rendering",
    );

    const apiBlockStart = rendered.indexOf("location /api {");
    assert.ok(
      apiBlockStart >= 0,
      "the /api location did not survive rendering",
    );
    const apiBlock = rendered.slice(
      apiBlockStart,
      rendered.indexOf("\n    }", apiBlockStart),
    );
    assert.ok(
      !apiBlock.includes("proxy_read_timeout"),
      "regular /api should inherit nginx's 60s default timeout",
    );

    const mcpBlockStart = rendered.indexOf("location /mcp {");
    assert.ok(
      mcpBlockStart >= 0,
      "the /mcp location did not survive rendering",
    );
    const mcpBlock = rendered.slice(
      mcpBlockStart,
      rendered.indexOf("\n    }", mcpBlockStart),
    );
    assert.ok(
      mcpBlock.includes("proxy_read_timeout 120s;"),
      "/mcp must be bounded to 120s instead of 86400s",
    );
  },
);

// ---------------------------------------------------------------------------
// OAuth discovery documents for the MCP server
// ---------------------------------------------------------------------------

const OAUTH_DISCOVERY_LOCATION_HEADER =
  "location ~ ^/\\.well-known/oauth-(authorization-server|protected-resource)(/|$) {";

const OAUTH_DISCOVERY_PATHS = [
  "/.well-known/oauth-protected-resource",
  "/.well-known/oauth-protected-resource/mcp",
  "/.well-known/oauth-authorization-server",
  "/.well-known/oauth-authorization-server/mcp",
];

test(
  "the OAuth discovery location survives rendering",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    /*
     * The location's regex ends in `(/|$)`. envsubst is only told about names
     * from the environment, so a bare `$` must come through untouched - but
     * that is exactly the kind of thing worth reading off the rendered output
     * rather than assuming: a mangled regex is a location that matches
     * nothing, and the documents silently go back to the marketing site.
     */
    const rendered = render(baseEnvironment());

    assert.equal(
      rendered.split(OAUTH_DISCOVERY_LOCATION_HEADER).length - 1,
      1,
      "the OAuth discovery location must render exactly once, unmangled",
    );

    const start = rendered.indexOf(OAUTH_DISCOVERY_LOCATION_HEADER);
    const block = rendered.slice(start, rendered.indexOf("\n    }", start));

    for (const directive of [
      "resolver 127.0.0.11 valid=30s;",
      "set $backend_app http://app:3002;",
      "proxy_set_header Host $host;",
      "proxy_set_header X-Real-IP $remote_addr;",
      "proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;",
      "proxy_set_header X-Forwarded-Proto $visitor_scheme;",
      "proxy_http_version 1.1;",
      "proxy_set_header Connection $connection_upgrade;",
      "proxy_pass $backend_app;",
    ]) {
      assert.ok(
        block.includes(directive),
        `the OAuth discovery location lost "${directive}" in rendering`,
      );
    }

    // Home is never an option for these paths, with billing on or off.
    for (const billingEnabled of ["true", "false"]) {
      const withBilling = render(
        baseEnvironment({ BILLING_ENABLED: billingEnabled }),
      );
      const blockStart = withBilling.indexOf(OAUTH_DISCOVERY_LOCATION_HEADER);
      const renderedBlock = withBilling.slice(
        blockStart,
        withBilling.indexOf("\n    }", blockStart),
      );

      assert.ok(
        !renderedBlock.includes("backend_home"),
        `BILLING_ENABLED=${billingEnabled}: the OAuth discovery location must not mention Home`,
      );
      assert.ok(renderedBlock.includes("proxy_pass $backend_app;"));
    }
  },
);

test(
  "the OAuth discovery location follows the app upstream when upstream keepalive is on",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    /*
     * With NGINX_UPSTREAM_KEEPALIVE=true the app is reached through the
     * pooled `upstream backend_app` block and BACKEND_APP_TARGET names it.
     * The location must proxy to whatever that is, like /mcp does - a
     * hard-coded $backend_app here would quietly bypass the pool.
     */
    const rendered = render(
      baseEnvironment({
        NGINX_UPSTREAM_KEEPALIVE: "true",
        NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS: "64",
        BACKEND_APP_TARGET: "http://backend_app",
      }),
    );

    const start = rendered.indexOf(OAUTH_DISCOVERY_LOCATION_HEADER);

    assert.ok(start >= 0, "the OAuth discovery location did not render");

    const block = rendered.slice(start, rendered.indexOf("\n    }", start));

    assert.ok(block.includes("proxy_pass http://backend_app;"));

    const mcpStart = rendered.indexOf("location /mcp {");
    const mcpBlock = rendered.slice(
      mcpStart,
      rendered.indexOf("\n    }", mcpStart),
    );

    assert.ok(mcpBlock.includes("proxy_pass http://backend_app;"));
  },
);

/*
 * The rest of this file asks a REAL nginx where it sends a request: the
 * rendered config is loaded into the nginx on PATH, in front of two tiny
 * upstreams standing in for the app and for Home, and requests are sent
 * through it. That is the only way to be sure of location precedence - a
 * regex location against the prefix locations around it - rather than
 * reasoning about nginx's rules from the source.
 *
 * It needs the same nginx `nginx -t` above needs, so it is skipped wherever
 * that is (a runner on Ubuntu 24.04 carries an older nginx; 26.04's is new
 * enough, and runs it as an unprivileged user, which is why the config's log
 * paths are moved into its own folder). To run it on the nginx the ingress
 * ships (the base stage of packages/Nginx/Dockerfile.tpl):
 *
 *   docker run --rm -v <repo>:/repo -w /repo/packages/Nginx \
 *     nginx:1.30.9-alpine3.24 sh -c \
 *     'rm -f /var/log/nginx/*; apk add -q nodejs openssl; node --test Tests/*.test.js'
 */

// Every nginx this file starts, so none can outlive a crashed run.
const startedNginxProcesses = new Set();

process.on("exit", () => {
  for (const child of startedNginxProcesses) {
    child.kill("SIGKILL");
  }
});

/**
 * A stand-in upstream that answers every request with who it is and what it
 * was asked, the body it was sent included (its size and SHA-256).
 */
function startUpstream(name) {
  const server = http.createServer((request, response) => {
    const chunks = [];

    request.on("data", (chunk) => {
      chunks.push(chunk);
    });
    request.on("end", () => {
      const body = Buffer.concat(chunks);

      response.writeHead(200, { "Content-Type": "application/json" });
      response.end(
        JSON.stringify({
          upstream: name,
          method: request.method,
          url: request.url,
          host: request.headers.host,
          forwardedFor: request.headers["x-forwarded-for"] || null,
          forwardedProto: request.headers["x-forwarded-proto"] || null,
          contentType: request.headers["content-type"] || null,
          oneuptimeToken: request.headers["x-oneuptime-token"] || null,
          bodyBytes: body.length,
          bodySha256: crypto.createHash("sha256").update(body).digest("hex"),
        }),
      );
    });
  });

  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      resolve({
        port: server.address().port,
        close: () => {
          return new Promise((done) => {
            server.closeAllConnections();
            server.close(() => {
              done();
            });
          });
        },
      });
    });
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

function wait(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

/** GET a path through the ingress under a given Host; resolves with the upstream's own account of it. */
function getThroughIngress(port, requestPath, host, extraHeaders = {}) {
  return sendThroughIngress(port, {
    method: "GET",
    requestPath,
    host,
    headers: extraHeaders,
  });
}

/**
 * Send a request through the ingress under a given Host, with a body if one
 * is given; resolves with the upstream's own account of it.
 */
function sendThroughIngress(
  port,
  { method, requestPath, host, headers = {}, body = null },
) {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        path: requestPath,
        method,
        headers: {
          ...headers,
          ...(body ? { "Content-Length": String(body.length) } : {}),
          Host: host,
        },
        agent: false,
      },
      (response) => {
        let text = "";

        response.setEncoding("utf8");
        response.on("data", (chunk) => {
          text += chunk;
        });
        response.on("end", () => {
          let answer = null;

          try {
            answer = JSON.parse(text);
          } catch {
            // Not one of the stand-in upstreams: leave it null.
          }

          resolve({
            status: response.statusCode,
            headers: response.headers,
            answer,
            body: text,
          });
        });
      },
    );

    request.setTimeout(10000, () => {
      request.destroy(new Error(`${method} ${requestPath} timed out`));
    });
    request.once("error", reject);
    request.end(body || undefined);
  });
}

/**
 * Run the rendered config in a real nginx, with the app and Home replaced by
 * stand-ins, and hand `callback` the port to send requests to. Everything it
 * starts is stopped again, whatever the callback does.
 */
async function withRunningIngress(billingEnabled, callback) {
  const app = await startUpstream("app");
  const home = await startUpstream("home");
  const prefix = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-nginx-run-"));

  let nginx = null;
  let nginxOutput = "";

  try {
    // The workers may run as another user than the one that made the directory.
    fs.chmodSync(prefix, 0o755);
    fs.mkdirSync(path.join(prefix, "conf.d"), { recursive: true });
    fs.mkdirSync(path.join(prefix, "logs"), { recursive: true });

    const [httpPort, tlsPort] = await reservePorts(2);

    // The same image-dependent lines the `nginx -t` test strips, plus temp
    // paths and a single worker so the run stays inside its own directory.
    const mainConf = nginxConf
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

    /*
     * Loopback only, and on ports that are free here: the listeners are
     * hard-coded to 7849/7850 in the template, so they are moved once the
     * config is rendered (as OtlpIngestBodySize.test.js does for its own live
     * runs).
     */
    const serverConf = defaultConfInPrefix(
      render(
        baseEnvironment({
          BILLING_ENABLED: billingEnabled ? "true" : "false",
          NGINX_LISTEN_ADDRESS: "127.0.0.1:",
          NGINX_RESOLVER: "127.0.0.1",
          SERVER_APP_HOSTNAME: "127.0.0.1",
          APP_PORT: String(app.port),
          SERVER_INGEST_HOSTNAME: "127.0.0.1",
          INGEST_PORT: String(app.port),
          SERVER_HOME_HOSTNAME: "127.0.0.1",
          HOME_PORT: String(home.port),
        }),
      )
        .split("127.0.0.1:7849")
        .join(`127.0.0.1:${httpPort}`)
        .split("127.0.0.1:7850")
        .join(`127.0.0.1:${tlsPort}`),
      // The template's own access_log and cache lines name the image's folders too.
      prefix,
    );

    assert.ok(
      serverConf.includes(`listen 127.0.0.1:${httpPort}`),
      "the test could not move the ingress listener to a free port",
    );
    // Directive lines only: the template's comments mention the ports too.
    assert.ok(
      !/^[^\S\n]*listen[^\S\n]+[^;\n#]*\b78(49|50)\b/m.test(serverConf),
      "a listener was left on the ingress's real port",
    );

    const mainConfPath = path.join(prefix, "nginx.conf");

    fs.writeFileSync(mainConfPath, mainConf);
    fs.writeFileSync(path.join(prefix, "conf.d", "default.conf"), serverConf);

    nginx = spawn(
      "nginx",
      [
        "-p",
        prefix,
        "-e",
        path.join(prefix, "logs", "startup-error.log"),
        "-c",
        mainConfPath,
        "-g",
        "daemon off;",
      ],
      { stdio: ["ignore", "pipe", "pipe"] },
    );

    startedNginxProcesses.add(nginx);

    nginx.stdout.on("data", (chunk) => {
      nginxOutput += chunk;
    });
    nginx.stderr.on("data", (chunk) => {
      nginxOutput += chunk;
    });

    const deadline = Date.now() + 15000;
    let listening = false;

    while (Date.now() < deadline) {
      if (nginx.exitCode !== null) {
        break;
      }

      if (await canConnect(httpPort)) {
        listening = true;
        break;
      }

      await wait(50);
    }

    assert.ok(
      listening,
      `nginx did not start listening on ${httpPort} (exit code ${nginx.exitCode}): ${nginxOutput}`,
    );

    await callback({ port: httpPort });
  } finally {
    if (nginx && nginx.exitCode === null) {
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

    if (nginx) {
      startedNginxProcesses.delete(nginx);
    }

    await app.close();
    await home.close();
    fs.rmSync(prefix, { recursive: true, force: true });
  }
}

const runningNginxSkipReason =
  nginxCheckSkipReason || (hasEnvsubst ? false : "envsubst not on PATH");

for (const billingEnabled of [true, false]) {
  test(
    `a real nginx sends the OAuth discovery documents to the app (BILLING_ENABLED=${billingEnabled})`,
    { skip: runningNginxSkipReason, timeout: 60000 },
    async () => {
      await withRunningIngress(billingEnabled, async ({ port }) => {
        // The primary ingress answers for "localhost" and for HOST.
        for (const host of ["localhost", "oneuptime.example.com"]) {
          for (const uri of [
            ...OAUTH_DISCOVERY_PATHS,
            // A query string does not change which location serves it, and
            // reaches the app with the path.
            "/.well-known/oauth-protected-resource/mcp?probe=1",
          ]) {
            const response = await getThroughIngress(port, uri, host);

            assert.equal(response.status, 200, `${host}${uri}`);
            assert.ok(
              response.answer,
              `${host}${uri}: not proxied: ${response.body}`,
            );
            assert.equal(
              response.answer.upstream,
              "app",
              `${host}${uri} must reach the app, not ${response.answer.upstream}`,
            );
            // The app registers these routes at the paths themselves.
            assert.equal(response.answer.url, uri);
            // Host is the one the browser asked for, as on /mcp.
            assert.equal(response.answer.host, host);
            assert.ok(
              response.answer.forwardedFor,
              `${host}${uri} lost X-Forwarded-For`,
            );
          }
        }

        /*
         * Everything else under /.well-known goes where it went before. With
         * billing on the catch-all is Home, which is what makes the split
         * visible; with billing off the catch-all is the app as well.
         */
        const catchAll = billingEnabled ? "home" : "app";

        for (const uri of [
          "/.well-known/mcp.json",
          "/.well-known/openid-configuration",
          "/.well-known/apple-app-site-association",
          "/.well-known/oauth-protected-resourceX",
          "/.well-known/oauth-authorization-servers",
        ]) {
          const response = await getThroughIngress(port, uri, "localhost");

          assert.equal(
            response.answer?.upstream,
            catchAll,
            `${uri} must keep going to the catch-all (${catchAll})`,
          );
          assert.equal(response.answer.url, uri);
        }

        const assetLinks = await getThroughIngress(
          port,
          "/.well-known/assetlinks.json",
          "localhost",
        );

        assert.equal(assetLinks.answer?.upstream, "home");

        const acme = await getThroughIngress(
          port,
          "/.well-known/acme-challenge/some-token",
          "localhost",
        );

        assert.equal(acme.answer?.upstream, "app");
        assert.equal(
          acme.answer.url,
          "/api/acme-challenge/.well-known/some-token",
        );

        // The copies under /mcp were always the app's, through location /mcp.
        for (const uri of [
          "/mcp/.well-known/oauth-protected-resource",
          "/mcp/.well-known/oauth-authorization-server",
          "/mcp/oauth/authorize?client_id=x",
        ]) {
          const response = await getThroughIngress(port, uri, "localhost");

          assert.equal(response.answer?.upstream, "app", uri);
          assert.equal(response.answer.url, uri);
        }
      });
    },
  );
}

test(
  "a real nginx does not serve the MCP discovery documents on a status page's domain",
  { skip: runningNginxSkipReason, timeout: 60000 },
  async () => {
    /*
     * A Host the primary ingress does not name lands in the status-page
     * server, which has no /mcp and so nothing to discover. There the path
     * is the status page's own well-known namespace, as it always was: the
     * app is handed the rewritten status-page path, not the document's.
     */
    await withRunningIngress(false, async ({ port }) => {
      for (const uri of OAUTH_DISCOVERY_PATHS) {
        const response = await getThroughIngress(
          port,
          uri,
          "status.customer.example",
        );

        assert.equal(response.answer?.upstream, "app", uri);
        assert.equal(response.answer.url, `/api/status-page${uri}`);
      }
    });
  },
);

// ---------------------------------------------------------------------------
// /workflows and /runbooks: the marketing site's short addresses
// ---------------------------------------------------------------------------

/*
 * `location /workflow` and `location /runbook` are prefixes of these two
 * paths, so they used to reach the app, which answered with a JSON 404,
 * instead of Home, which redirects them to their product pages. Each now has
 * an exact location that proxies like `location /`.
 */
const MARKETING_ALIASES = ["/workflows", "/runbooks"];

test(
  "the marketing alias locations survive rendering, pointed at Home and the app",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    for (const billingEnabled of ["true", "false"]) {
      const rendered = render(
        baseEnvironment({ BILLING_ENABLED: billingEnabled }),
      );

      // The switch the two locations read is the server block's.
      assert.ok(rendered.includes(`set $billing_enabled ${billingEnabled};`));

      for (const alias of MARKETING_ALIASES) {
        const header = `location = ${alias} {`;

        assert.equal(
          rendered.split(header).length - 1,
          1,
          `location = ${alias} must render exactly once`,
        );

        const start = rendered.indexOf(header);
        const block = rendered.slice(start, rendered.indexOf("\n    }", start));

        for (const directive of [
          "resolver 127.0.0.11 valid=30s;",
          "set $backend_app http://app:3002;",
          "set $backend_home http://home:1444;",
          "if ($billing_enabled = true) {",
          "proxy_pass $backend_home;",
          "if ($billing_enabled != true) {",
          "proxy_pass $backend_app;",
          "proxy_http_version 1.1;",
          "proxy_set_header Connection $connection_upgrade;",
        ]) {
          assert.ok(
            block.includes(directive),
            `location = ${alias} lost "${directive}" in rendering`,
          );
        }

        assert.ok(
          !/\breturn\b/.test(block),
          `location = ${alias} must not redirect`,
        );
      }
    }
  },
);

for (const billingEnabled of [true, false]) {
  test(
    `a real nginx sends /workflows and /runbooks where it sends the marketing site (BILLING_ENABLED=${billingEnabled})`,
    { skip: runningNginxSkipReason, timeout: 60000 },
    async () => {
      await withRunningIngress(billingEnabled, async ({ port }) => {
        // Home is the marketing site when billing is on; otherwise the app is.
        const marketingSite = billingEnabled ? "home" : "app";

        for (const uri of [
          "/workflows",
          "/runbooks",
          // The query a paid click carries reaches Home as it was sent.
          "/workflows?gclid=EAIaIQobChMI&utm_source=google",
          "/runbooks?utm_campaign=brand%20%2B%20competitor",
        ]) {
          const response = await getThroughIngress(port, uri, "localhost");

          assert.equal(response.status, 200, uri);
          assert.equal(
            response.answer?.upstream,
            marketingSite,
            `${uri} must reach ${marketingSite}: ${response.body}`,
          );
          assert.equal(response.answer.url, uri);
        }

        // The pages they redirect to go the same way, as every page does.
        for (const uri of [
          "/product/workflows",
          "/product/runbooks",
          "/pricing",
        ]) {
          const response = await getThroughIngress(port, uri, "localhost");

          assert.equal(response.answer?.upstream, marketingSite, uri);
        }

        /*
         * The app's own workflow and runbook paths, and anything under the
         * two aliases, still reach the app whatever billing says.
         */
        for (const uri of [
          "/workflow/manual/run/6a7b",
          "/workflow/update/6a7b",
          "/runbook/run/6a7b",
          "/runbook-agent-ingest/heartbeat",
          "/runner-ingest/heartbeat",
          "/workflows/6a7b",
          "/runbooks/",
        ]) {
          const response = await getThroughIngress(port, uri, "localhost");

          assert.equal(response.answer?.upstream, "app", uri);
          assert.equal(response.answer.url, uri);
        }
      });
    },
  );
}

// ---------------------------------------------------------------------------
// /demo: the demo page's short addresses
// ---------------------------------------------------------------------------

/*
 * Home answers oneuptime.com/demo, and the other addresses people type for
 * the demo page (Home/Utils/DemoPage.ts), with a 301 to /enterprise/demo
 * that keeps the campaign's query string. A real nginx must hand each one,
 * query and all, to wherever it sends the marketing site: Home when billing
 * is on, the app otherwise. NginxConfig.test.js holds the same addresses to
 * the location precedence without a running nginx.
 */
for (const billingEnabled of [true, false]) {
  test(
    `a real nginx sends oneuptime.com/demo and the demo page's other addresses where it sends the marketing site (BILLING_ENABLED=${billingEnabled})`,
    { skip: runningNginxSkipReason, timeout: 60000 },
    async () => {
      const { pagePath, shortPaths } = readDemoAddresses();

      await withRunningIngress(billingEnabled, async ({ port }) => {
        // Home is the marketing site when billing is on; otherwise the app is.
        const marketingSite = billingEnabled ? "home" : "app";

        for (const uri of [
          ...shortPaths,
          // With the trailing slash, and in the letter case people type.
          ...shortPaths.map((shortPath) => {
            return `${shortPath}/`;
          }),
          "/Demo",
          "/DEMO/",
          // The query a campaign carries reaches Home as it was sent.
          "/demo?utm_source=linkedin&utm_campaign=q4%20launch%20%2B%20demo&gclid=EAIaIQobChMI",
          "/enterprise/request-demo?utm_source=newsletter",
          // And so does the page they all lead to.
          pagePath,
          `${pagePath}/`,
          `${pagePath}?gclid=EAIaIQobChMI`,
        ]) {
          const response = await getThroughIngress(port, uri, "localhost");

          assert.equal(response.status, 200, uri);
          assert.equal(
            response.answer?.upstream,
            marketingSite,
            `${uri} must reach ${marketingSite}: ${response.body}`,
          );
          assert.equal(response.answer.url, uri);
        }
      });
    },
  );
}

// ---------------------------------------------------------------------------
// /install/: the agents' install scripts
// ---------------------------------------------------------------------------

/*
 * The app serves the agents' install scripts and their files
 * (packages/App/FeatureSet/Install): curl -fsSL
 * https://oneuptime.com/install/proxmox-agent -o install.sh. A real nginx
 * must hand them to the app with billing on, when "location /" is the
 * marketing Home service, as well as off, path and Host as they were sent,
 * and leave /install.sh, Home's installer of OneUptime itself, where the
 * marketing site goes. NginxConfig.test.js holds the same addresses to the
 * location precedence without a running nginx.
 */
for (const billingEnabled of [true, false]) {
  test(
    `a real nginx sends the agents' install scripts and files to the app (BILLING_ENABLED=${billingEnabled})`,
    { skip: runningNginxSkipReason, timeout: 60000 },
    async () => {
      await withRunningIngress(billingEnabled, async ({ port }) => {
        for (const host of ["localhost", "oneuptime.example.com"]) {
          for (const uri of [
            "/install/proxmox-agent",
            "/install/proxmox-agent/",
            "/install/vmware-agent/docker-compose.yml",
            "/install/database-agent/configs/postgresql.yaml",
            "/install/kubernetes-agent/troubleshoot.sh",
            "/install/no-such-agent",
          ]) {
            const response = await getThroughIngress(port, uri, host);

            assert.equal(response.status, 200, `${host}${uri}`);
            assert.equal(
              response.answer?.upstream,
              "app",
              `${host}${uri} must reach the app: ${response.body}`,
            );
            assert.equal(response.answer.url, uri);
            assert.equal(response.answer.host, host);
            assert.ok(
              response.answer.forwardedFor,
              `${host}${uri} lost X-Forwarded-For`,
            );
          }
        }

        const installer = await getThroughIngress(
          port,
          "/install.sh",
          "localhost",
        );

        assert.equal(
          installer.answer?.upstream,
          billingEnabled ? "home" : "app",
          "/install.sh must go where the marketing site goes",
        );
      });
    },
  );
}

// ---------------------------------------------------------------------------
// /files/: the old addresses of the compliance PDFs
// ---------------------------------------------------------------------------

/*
 * `location /file`, the app's file API, is a prefix of /files/, so the
 * compliance PDFs the marketing site once published (/files/soc-3.pdf and the
 * rest) reached the app as /api/files/... and got a JSON 404, instead of
 * reaching Home, which redirects them to its legal center. A `^~ /files/`
 * location now proxies them like `location /`.
 */
const LEGACY_FILES_HEADER = "location ^~ /files/ {";

test(
  "the /files/ location survives rendering, pointed at Home and the app",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    for (const billingEnabled of ["true", "false"]) {
      const rendered = render(
        baseEnvironment({ BILLING_ENABLED: billingEnabled }),
      );

      assert.equal(
        rendered.split(LEGACY_FILES_HEADER).length - 1,
        1,
        `${LEGACY_FILES_HEADER} must render exactly once`,
      );

      const start = rendered.indexOf(LEGACY_FILES_HEADER);
      const block = rendered.slice(start, rendered.indexOf("\n    }", start));

      for (const directive of [
        "resolver 127.0.0.11 valid=30s;",
        "set $backend_app http://app:3002;",
        "set $backend_home http://home:1444;",
        "if ($billing_enabled = true) {",
        "proxy_pass $backend_home;",
        "if ($billing_enabled != true) {",
        "proxy_pass $backend_app;",
        "proxy_http_version 1.1;",
        "proxy_set_header Connection $connection_upgrade;",
      ]) {
        assert.ok(
          block.includes(directive),
          `the /files/ location lost "${directive}" in rendering`,
        );
      }

      assert.ok(
        !/\b(return|rewrite)\b/.test(block),
        "the /files/ location must pass the address on as it came",
      );
    }
  },
);

for (const billingEnabled of [true, false]) {
  test(
    `a real nginx sends the old /files/ addresses where it sends the marketing site (BILLING_ENABLED=${billingEnabled})`,
    { skip: runningNginxSkipReason, timeout: 60000 },
    async () => {
      await withRunningIngress(billingEnabled, async ({ port }) => {
        // Home is the marketing site when billing is on; otherwise the app is.
        const marketingSite = billingEnabled ? "home" : "app";

        for (const uri of [
          "/files/soc-3.pdf",
          "/files/pci.pdf",
          "/files/iso-27001.pdf",
          "/files/iso-27017.pdf",
          "/files/iso-27018.pdf",
          "/files/soc-3.pdf?utm_source=security-questionnaire",
        ]) {
          const response = await getThroughIngress(port, uri, "localhost");

          assert.equal(response.status, 200, uri);
          assert.equal(
            response.answer?.upstream,
            marketingSite,
            `${uri} must reach ${marketingSite}: ${response.body}`,
          );
          assert.equal(response.answer.url, uri);
        }

        /*
         * The app's file API still reaches the app, under /api, whatever
         * billing says; so does /files with no trailing slash, which this
         * change leaves where it was.
         */
        for (const [uri, upstreamUrl] of [
          ["/file/image/6a7b", "/api/file/image/6a7b"],
          ["/file/6a7b", "/api/file/6a7b"],
          ["/files", "/api/files"],
        ]) {
          const response = await getThroughIngress(port, uri, "localhost");

          assert.equal(response.answer?.upstream, "app", uri);
          assert.equal(response.answer.url, upstreamUrl, uri);
        }
      });
    },
  );
}

/*
 * The scheme the visitor used, as the app is told it (X-Forwarded-Proto
 * $visitor_scheme). The app marks a visitor's cookies Secure when it says
 * https (Common/Server/Utils/RequestTransport.ts), so it has to be https
 * whenever the visitor really used it - TLS ended here, or at a proxy in
 * front that said so - and nothing a caller sends may turn it into http.
 */
const VISITOR_SCHEME_MAP_LINES = [
  "map $http_x_forwarded_proto $visitor_scheme {",
  "    default                   $scheme;",
  '    "~*^\\s*https\\s*(,|$)"   https;',
  "}",
];

test(
  "the visitor's scheme map survives rendering unmangled",
  { skip: hasEnvsubst ? false : "envsubst not on PATH" },
  () => {
    const rendered = render(baseEnvironment());

    assert.ok(
      rendered.includes(VISITOR_SCHEME_MAP_LINES.join("\n")),
      "the $visitor_scheme map must render exactly as written",
    );

    const forwardedProtoLines = rendered
      .split("\n")
      .filter((line) => {
        return /^\s*proxy_set_header X-Forwarded-Proto /.test(line);
      })
      .map((line) => {
        return line.trim();
      });

    assert.ok(forwardedProtoLines.length > 60);
    assert.deepEqual([...new Set(forwardedProtoLines)].sort(), [
      "proxy_set_header X-Forwarded-Proto $visitor_scheme;",
    ]);
  },
);

for (const billingEnabled of [true, false]) {
  test(
    `a real nginx tells the app the scheme the visitor used (BILLING_ENABLED=${billingEnabled})`,
    { skip: runningNginxSkipReason, timeout: 60000 },
    async () => {
      await withRunningIngress(billingEnabled, async ({ port }) => {
        const claims = [
          [undefined, "http"],
          ["http", "http"],
          ["https", "https"],
          ["HTTPS", "https"],
          ["https, http", "https"],
          ["http, https", "http"],
          ["httpsx", "http"],
        ];

        // The primary ingress, where sign-ins set the session's cookies.
        for (const uri of [
          "/identity/login",
          "/api/user/refresh",
          "/dashboard/",
          "/accounts/login",
          "/status-page-identity-api/login/x",
        ]) {
          for (const [claim, expected] of claims) {
            const response = await getThroughIngress(
              port,
              uri,
              "localhost",
              claim === undefined ? {} : { "X-Forwarded-Proto": claim },
            );

            assert.equal(
              response.answer?.forwardedProto,
              expected,
              `${uri} with X-Forwarded-Proto ${claim}: ${response.body}`,
            );
          }
        }

        // A status page's custom domain, on the status-page server. With
        // BILLING_ENABLED=true, plain-HTTP auth routes redirect to HTTPS while
        // CNAME verification stays on plain HTTP and forwards the visitor's scheme.
        const customDomainSchemeUri = billingEnabled
          ? "/status-page-api/cname-verification/x"
          : "/status-page-identity-api/login/x";

        for (const [claim, expected] of claims) {
          const response = await getThroughIngress(
            port,
            customDomainSchemeUri,
            "status.customer.com",
            claim === undefined ? {} : { "X-Forwarded-Proto": claim },
          );

          assert.equal(
            response.answer?.forwardedProto,
            expected,
            `status page with X-Forwarded-Proto ${claim}: ${response.body}`,
          );
        }

        // /notification passes on what the proxy in front said, for Twilio.
        for (const [claim, expected] of [
          [undefined, "http"],
          ["http", "http"],
          ["https", "https"],
        ]) {
          const response = await getThroughIngress(
            port,
            "/notification/call/x",
            "localhost",
            claim === undefined ? {} : { "X-Forwarded-Proto": claim },
          );

          assert.equal(response.answer?.forwardedProto, expected);
        }
      });
    },
  );
}

/*
 * The app knows its own address (HOST, oneuptime.example.com in these
 * renders) by the Host this ingress passes on: an installation with
 * HTTP_PROTOCOL=https keeps HOST's cookies Secure, and tells browsers to stay
 * on HTTPS for it, by that Host alone. So a real nginx must hand the app the
 * Host the browser asked for on every sign-in address - in nginx's own
 * spelling, lower case and without a port - and a custom domain must reach
 * the app as itself, whatever X-Forwarded-Host a caller adds.
 */
for (const billingEnabled of [true, false]) {
  test(
    `a real nginx hands the app the Host the browser asked for on the sign-in addresses (BILLING_ENABLED=${billingEnabled})`,
    { skip: runningNginxSkipReason, timeout: 60000 },
    async () => {
      await withRunningIngress(billingEnabled, async ({ port }) => {
        for (const requestedHost of [
          "oneuptime.example.com",
          "OneUptime.Example.COM",
          "oneuptime.example.com:80",
        ]) {
          for (const uri of [
            "/identity/login",
            "/identity/refresh-token",
            "/api/identity/login",
            "/accounts/login",
            "/dashboard/",
            "/status-page-api/x",
            "/status-page-identity-api/login/x",
            "/public-dashboard-api/x",
          ]) {
            const response = await getThroughIngress(port, uri, requestedHost, {
              "X-Forwarded-Host": "status.customer.com",
            });

            assert.equal(response.answer?.upstream, "app", response.body);
            assert.equal(
              response.answer?.host,
              "oneuptime.example.com",
              `${uri} under Host ${requestedHost}: ${response.body}`,
            );
          }
        }

        // A custom domain reaches the app as itself, never as HOST. When
        // BILLING_ENABLED=true, plain-HTTP custom-domain auth/API routes
        // redirect to https://<custom-domain> (keeping CNAME verification on
        // plain HTTP), never adopting X-Forwarded-Host.
        for (const uri of [
          "/status-page-identity-api/login/x",
          "/status-page-api/overview/x",
          "/public-dashboard-api/overview/x",
        ]) {
          const response = await getThroughIngress(
            port,
            uri,
            "status.customer.com",
            { "X-Forwarded-Host": "oneuptime.example.com" },
          );

          if (billingEnabled) {
            assert.equal(response.status, 301, response.body);
            assert.equal(
              response.headers.location,
              `https://status.customer.com${uri}`,
            );
          } else {
            assert.equal(response.answer?.upstream, "app", response.body);
            assert.equal(response.answer?.host, "status.customer.com");
          }
        }

        const cnameResponse = await getThroughIngress(
          port,
          "/status-page-api/cname-verification/tok",
          "status.customer.com",
          { "X-Forwarded-Host": "oneuptime.example.com" },
        );

        assert.equal(cnameResponse.answer?.upstream, "app", cnameResponse.body);
        assert.equal(cnameResponse.answer?.host, "status.customer.com");
      });
    },
  );
}

// ---------------------------------------------------------------------------
// Telemetry routes: every address OneUptime hands out reaches the app
// ---------------------------------------------------------------------------

/*
 * TelemetryIngestRouting.test.js reads location precedence from the source;
 * these ask a real nginx. Every address clients reach a telemetry route at
 * (TelemetryIngestAddresses.js) goes through it with billing on, as on
 * oneuptime.com - where a root address that no location names reaches the
 * marketing site instead, as the host collector's /opamp/v1 did - and with
 * billing off, as on a self-hosted OneUptime.
 */
for (const billingEnabled of [true, false]) {
  test(
    `a real nginx sends every telemetry address OneUptime hands out to the app (BILLING_ENABLED=${billingEnabled})`,
    { skip: runningNginxSkipReason, timeout: 120000 },
    async () => {
      await withRunningIngress(billingEnabled, async ({ port }) => {
        const addresses = listPublicAddresses();

        assert.ok(addresses.length >= 30, `only ${addresses.length} addresses`);

        for (const address of addresses) {
          const requestPath = exampleOf(address.address);
          const route = exampleOf(address.route);
          const isPost = address.method === "POST";
          const response = await sendThroughIngress(port, {
            method: address.method,
            requestPath,
            host: "oneuptime.example.com",
            headers: isPost ? { "Content-Type": "application/json" } : {},
            body: isPost ? Buffer.from('{"probe":true}') : null,
          });
          const label = `${address.method} ${requestPath}`;

          assert.equal(response.status, 200, `${label}: ${response.body}`);
          assert.equal(
            response.answer?.upstream,
            "app",
            `${label} must reach the app: ${response.body}`,
          );
          assert.equal(response.answer.method, address.method, label);
          // The route itself, under /telemetry or not, or rewritten to it.
          assert.equal(
            response.answer.url,
            requestPath === `/telemetry${route}` ? requestPath : route,
            label,
          );
          assert.equal(response.answer.host, "oneuptime.example.com", label);

          if (isPost) {
            assert.equal(
              response.answer.bodyBytes,
              14,
              `${label} lost its body`,
            );
          }
        }
      });
    },
  );
}

/*
 * The host collector's supervisor posts an OpAMP AgentToServer message,
 * protobuf, with the project's ingestion key, every 30 seconds: at
 * /telemetry/opamp/v1 from the installers of today, at /opamp/v1 from every
 * host installed before. Both must reach the app as sent, whatever billing
 * says, with the key and the addresses the app reads. A busy host's message
 * carries its effective config, so a large one is sent here too.
 */
for (const billingEnabled of [true, false]) {
  test(
    `a real nginx hands the app the host collector's OpAMP messages whole, at both addresses (BILLING_ENABLED=${billingEnabled})`,
    { skip: runningNginxSkipReason, timeout: 60000 },
    async () => {
      await withRunningIngress(billingEnabled, async ({ port }) => {
        for (const size of [64, 512 * 1024, 2 * 1024 * 1024]) {
          const message = crypto.randomBytes(size);
          const digest = crypto
            .createHash("sha256")
            .update(message)
            .digest("hex");

          for (const requestPath of ["/telemetry/opamp/v1", "/opamp/v1"]) {
            for (const host of ["oneuptime.example.com", "localhost"]) {
              const label = `${size} bytes to ${host}${requestPath}`;
              const response = await sendThroughIngress(port, {
                method: "POST",
                requestPath,
                host,
                headers: {
                  "Content-Type": "application/x-protobuf",
                  "x-oneuptime-token": "a1b2c3d4-0000-4000-8000-00000000f00d",
                  "X-Forwarded-Proto": "https",
                },
                body: message,
              });

              assert.equal(response.status, 200, `${label}: ${response.body}`);
              assert.equal(response.answer?.upstream, "app", label);
              assert.equal(response.answer.method, "POST", label);
              assert.equal(response.answer.url, requestPath, label);
              assert.equal(response.answer.host, host, label);
              assert.equal(
                response.answer.contentType,
                "application/x-protobuf",
                label,
              );
              assert.equal(
                response.answer.oneuptimeToken,
                "a1b2c3d4-0000-4000-8000-00000000f00d",
                label,
              );
              assert.equal(response.answer.forwardedProto, "https", label);
              assert.ok(
                response.answer.forwardedFor,
                `${label}: no X-Forwarded-For`,
              );
              assert.equal(response.answer.bodyBytes, size, label);
              assert.equal(response.answer.bodySha256, digest, label);
            }
          }
        }

        // Past the cap /telemetry sets, both addresses answer nginx's 413 alike.
        const tooLarge = Buffer.alloc(4 * 1024 * 1024 + 1);

        for (const requestPath of ["/telemetry/opamp/v1", "/opamp/v1"]) {
          const response = await sendThroughIngress(port, {
            method: "POST",
            requestPath,
            host: "oneuptime.example.com",
            headers: { "Content-Type": "application/x-protobuf" },
            body: tooLarge,
          });

          assert.equal(response.status, 413, requestPath);
          assert.equal(
            response.answer,
            null,
            `${requestPath} reached an upstream`,
          );
        }
      });
    },
  );
}

test(
  "a real nginx leaves every other address under /opamp where it went before",
  { skip: runningNginxSkipReason, timeout: 60000 },
  async () => {
    await withRunningIngress(true, async ({ port }) => {
      // Not under /opamp/: still the marketing site's, with billing on.
      for (const requestPath of ["/opampx", "/opamp-collector", "/opamps/v1"]) {
        const response = await getThroughIngress(
          port,
          requestPath,
          "oneuptime.example.com",
        );

        assert.equal(response.answer?.upstream, "home", requestPath);
        assert.equal(response.answer.url, requestPath);
      }

      /*
       * /opamp itself is answered by nginx with a redirect to /opamp/, as
       * it answers a location ending in a slash. Nothing was ever there.
       */
      const bare = await getThroughIngress(
        port,
        "/opamp",
        "oneuptime.example.com",
      );

      assert.equal(bare.status, 301);
      assert.match(bare.headers.location, /\/opamp\/$/);
    });
  },
);
