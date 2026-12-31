/**
 * Custom-domain control-plane isolation and primary internal-host alias guard
 * (#14866).
 *
 * Customer custom domains (status pages, public dashboards, custom-domain forms)
 * land in the two `server_name _;` default servers (7849 HTTP and 7850 TLS).
 * Without explicit isolation, catch-all `location /` forwards every path and
 * method to the App backend, allowing control-plane APIs (/api/project,
 * /api/call-sms-config, /api/data-source, /api/identity/*, /api/reseller/*) and
 * root-mounted Identity endpoints (POST /signup, POST /login, POST /verify-email,
 * POST /forgot-password, POST /reseller/auth/*, POST /status-page/login) to be
 * reached through any customer custom domain — bypassing primary-host CDN/WAF
 * controls.
 *
 * Likewise, the primary server lists `localhost` and `ingress` ahead of HOST so
 * in-cluster callers and local health checks reach it. When HOST names a real
 * domain or address (HOST_SERVER_NAME non-empty), external public clients
 * spoofing `Host: localhost` or `Host: ingress` must be refused, while internal
 * loopback/RFC1918/ULA callers and stock self-hosted installs with
 * HOST=localhost keep working unchanged.
 *
 * Verified both structurally (evaluating the map rules from the template and
 * rendered configs across HOST and BILLING_ENABLED modes) and live through a
 * real nginx process when nginx is on PATH (CI's `image` job).
 */

const assert = require("node:assert/strict");
const http = require("node:http");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  getDirectives,
  getServerBlocks,
  readTemplate,
  stripComments,
  withoutOtlpGrpcPort,
} = require("./NginxConfigParser");
const {
  nginxSkipReason,
  renderTemplate,
  scriptSkipReason,
  startNginx,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const { describe } = test;

function baseEnvironment(overrides = {}) {
  return {
    APP_PORT: "3002",
    HOME_PORT: "1444",
    HOST: "oneuptime.example.com",
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "127.0.0.11",
    NGINX_UPSTREAM_KEEPALIVE: "false",
    SERVER_APP_HOSTNAME: "127.0.0.1",
    SERVER_HOME_HOSTNAME: "127.0.0.1",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
    ...overrides,
  };
}

function readServers(source) {
  const serverBlocks = getServerBlocks(withoutOtlpGrpcPort(source));
  const primary = serverBlocks.find((block) => {
    return getDirectives(block.body, "server_name").some((directive) => {
      return directive.startsWith("server_name localhost ingress");
    });
  });

  assert.ok(primary, "expected primary server block");

  const defaults = serverBlocks.filter((block) => {
    return block !== primary;
  });

  assert.equal(
    defaults.length,
    2,
    "expected two custom-domain default servers",
  );

  const tls = defaults.find((block) => {
    return getDirectives(block.body, "listen").some((directive) => {
      return /7850 ssl/.test(directive);
    });
  });
  const plain = defaults.find((block) => {
    return block !== tls;
  });

  assert.ok(tls, "expected TLS custom-domain server");
  assert.ok(plain, "expected plaintext custom-domain server");

  return { primary, plain, tls };
}

/**
 * Parse nginx's `map "$request_method:$uri" $oneuptime_custom_domain_blocked`
 * block and evaluate it using nginx's first-match regex semantics.
 */
function parseCustomDomainMap(source) {
  const clean = stripComments(source);
  const match =
    /map\s+"\$request_method:\$uri"\s+\$oneuptime_custom_domain_blocked\s*\{([\s\S]*?)\n\}/.exec(
      clean,
    );

  assert.ok(match, "missing $oneuptime_custom_domain_blocked map");

  let defaultValue = "";
  const rules = [];

  for (const rawLine of match[1].split("\n")) {
    const line = rawLine.trim();

    if (!line) {
      continue;
    }

    const defaultMatch = /^default\s+(\S+);$/.exec(line);

    if (defaultMatch) {
      defaultValue = defaultMatch[1];
      continue;
    }

    const regexMatch = /^"(~\*?)(.+)"\s+(\S+);$/.exec(line);

    assert.ok(regexMatch, `unexpected map line: ${line}`);

    const flags = regexMatch[1] === "~*" ? "i" : "";

    rules.push({
      pattern: new RegExp(regexMatch[2], flags),
      value: regexMatch[3],
    });
  }

  return function evaluate(method, uri) {
    const input = `${method}:${uri}`;

    for (const rule of rules) {
      if (rule.pattern.test(input)) {
        return rule.value;
      }
    }

    return defaultValue;
  };
}

const BLOCKED_CUSTOM_DOMAIN_REQUESTS = [
  // Control-plane CRUD & identity APIs
  ["POST", "/api/project"],
  ["POST", "/api/project/get-list"],
  ["POST", "/api/call-sms-config"],
  ["PUT", "/api/call-sms-config/00000000-0000-4000-8000-000000000001"],
  ["POST", "/api/data-source"],
  ["POST", "/api/data-source/test"],
  ["POST", "/api/identity/forgot-password"],
  ["POST", "/api/identity/signup"],
  ["POST", "/api/identity/login"],
  ["POST", "/api/reseller/get-list"],
  ["POST", "/api/reseller/count"],
  ["POST", "/api/user/get-list"],
  ["POST", "/api/team-member/get-list"],
  ["POST", "/api/api-key"],
  ["GET", "/api/version"],
  ["GET", "/api/probe/global-probes"],
  ["GET", "/api/file"],
  ["GET", "/api/status-page/logo/00000000-0000-4000-8000-000000000001"],
  ["GET", "/api/branding/settings"],
  ["PUT", "/api/branding/settings"],
  ["POST", "/api/branding/logo"],
  ["GET", "/api"],
  // Control-plane BaseAPI CRUD and admin routes mounted under /api/status-page
  // and /api/dashboard must not be reachable through /status-page-api/ or
  // /public-dashboard-api/ on custom domains.
  ["POST", "/status-page-api/"],
  ["POST", "/status-page-api/get-list"],
  ["POST", "/status-page-api/count"],
  ["POST", "/status-page-api/get-item/00000000-0000-4000-8000-000000000001"],
  ["PUT", "/status-page-api/00000000-0000-4000-8000-000000000001"],
  ["DELETE", "/status-page-api/00000000-0000-4000-8000-000000000001"],
  ["POST", "/status-page-api/listing-monitors"],
  ["POST", "/status-page-api/test-email-report"],
  [
    "GET",
    "/status-page-api/undelivered-report/00000000-0000-4000-8000-000000000001",
  ],
  ["POST", "/public-dashboard-api/"],
  ["POST", "/public-dashboard-api/get-list"],
  ["POST", "/public-dashboard-api/count"],
  [
    "POST",
    "/public-dashboard-api/get-item/00000000-0000-4000-8000-000000000001",
  ],
  ["PUT", "/public-dashboard-api/00000000-0000-4000-8000-000000000001"],
  ["DELETE", "/public-dashboard-api/00000000-0000-4000-8000-000000000001"],
  ["POST", "/public-dashboard-api/home-overview"],
  ["POST", "/public-dashboard-api/header-counts"],
  ["POST", "/public-dashboard-api/import/convert-query-with-ai"],
  // Root-mounted Identity & control-plane mutations
  ["POST", "/signup"],
  ["POST", "/login"],
  ["POST", "/verify-email"],
  ["POST", "/resend-verification-email"],
  ["POST", "/forgot-password"],
  ["POST", "/reset-password"],
  ["POST", "/logout"],
  ["POST", "/refresh-token"],
  ["POST", "/first-account"],
  ["POST", "/mobile-sso-exchange"],
  ["POST", "/sessions/revoke-others"],
  ["POST", "/reseller/auth/appsumo"],
  ["POST", "/status-page/login"],
  ["POST", "/status-page/forgot-password"],
  ["POST", "/runner-ingest/claim-next-job"],
  ["POST", "/runbook-agent-ingest/claim-next-job"],
  ["DELETE", "/api/project/00000000-0000-4000-8000-000000000001"],
  // Control-plane GET/HEAD endpoints
  ["GET", "/sign-in-methods"],
  ["GET", "/project-sign-in-methods/00000000-0000-4000-8000-000000000001"],
  ["GET", "/sessions"],
  ["GET", "/google/sign-in"],
  ["GET", "/microsoft/sign-in"],
  ["GET", "/service-provider-login"],
  ["GET", "/service-provider-login-oidc"],
  ["GET", "/sso-sign-in-confirmation/project/p1/s1"],
  ["GET", "/sso/project-id/sso-id"],
  ["GET", "/scim/v2/scim-id/Users"],
  ["GET", "/status-page-scim/v2/scim-id/Users"],
  ["GET", "/status-page-oidc/sp-id/oidc-id"],
  ["GET", "/identity/login"],
  ["GET", "/accounts/login"],
  ["GET", "/accounts/register"],
  ["GET", "/accounts/form/share-key"],
  ["GET", "/dashboard"],
  ["GET", "/dashboard/proj-id"],
  ["GET", "/admin"],
  ["GET", "/worker"],
  ["GET", "/workers"],
  ["GET", "/metrics/probe-scheduling"],
  ["GET", "/metrics/queue-size"],
  ["GET", "/status/health"],
  ["GET", "/status/database"],
  ["GET", "/status/live/x"],
  ["POST", "/status/live"],
  ["GET", "/mqtt"],
  ["GET", "/analytics-api"],
  ["GET", "/runbook/webhook/id/secret"],
  ["GET", "/install/probe"],
  ["GET", "/reseller"],
  ["GET", "/docs"],
  ["GET", "/reference"],
  ["GET", "/mcp"],
];

const ALLOWED_CUSTOM_DOMAIN_REQUESTS = [
  // A load balancer's health check, which asks by the server's address
  // (installation/docker-compose.md, the chart's configuration.md)
  ["GET", "/status"],
  ["HEAD", "/status"],
  ["GET", "/status/live"],
  ["HEAD", "/status/live"],
  ["GET", "/status/ready"],
  ["HEAD", "/status/ready"],
  // An ingress controller asks by the Service's name before it orders a
  // certificate (the chart's docs/custom-domains.md)
  ["GET", "/status-page-api/custom-domain-allowed"],
  // Links with their key in them, which a cron job may call by the server's address
  ["GET", "/heartbeat/secret"],
  ["GET", "/incoming-request/secret"],
  ["GET", "/l/abc123"],
  // Status page & public dashboard browser SPA pages
  ["GET", "/"],
  ["HEAD", "/"],
  ["GET", "/incidents"],
  ["GET", "/incidents/00000000-0000-4000-8000-000000000001"],
  ["GET", "/announcements"],
  ["GET", "/scheduled-events"],
  ["GET", "/requests"],
  ["GET", "/rss"],
  ["GET", "/maintenance.ics"],
  ["GET", "/llms.txt"],
  ["GET", "/robots.txt"],
  ["GET", "/subscribe/email"],
  ["GET", "/unsubscribe/token"],
  ["GET", "/update-subscription/token"],
  ["GET", "/confirm-subscription/id"],
  ["GET", "/login"],
  ["GET", "/forgot-password"],
  ["GET", "/reset-password/some-token"],
  ["GET", "/sso"],
  ["GET", "/magic-link"],
  ["GET", "/magic-link-login/some-token"],
  ["GET", "/logout"],
  ["GET", "/master-password"],
  ["GET", "/sign-in"],
  ["GET", "/forbidden"],
  // Custom-domain static assets (including FormDomainPage's /accounts/ assets)
  ["GET", "/status-page/dist/Index-ABCD1234.js"],
  ["GET", "/status-page/env.js"],
  ["GET", "/public-dashboard/dist/Index-ABCD1234.js"],
  ["GET", "/accounts/dist/Index-ABCD1234.js"],
  ["GET", "/accounts/dist/Index.js"],
  ["GET", "/accounts/assets/js/tailwind-3.4.5.js"],
  ["GET", "/accounts/assets/img/favicons/favicon.ico"],
  ["GET", "/accounts/env.js"],
  ["GET", "/accounts/build.json"],
  ["GET", "/accounts/rtl.js"],
  ["GET", "/oneuptime-assets/fonts/inter/inter-latin.0123456789.woff2"],
  // Explicit custom-domain APIs
  ["GET", "/status-page-api/overview/00000000-0000-4000-8000-000000000001"],
  ["POST", "/status-page-api/subscribe/email"],
  [
    "POST",
    "/status-page-api/master-password/00000000-0000-4000-8000-000000000001",
  ],
  ["GET", "/status-page-api/cname-verification/tok"],
  ["GET", "/status-page-api/custom-domain-readiness/proof"],
  ["POST", "/status-page-api/forms/sp-id/form-id/submit"],
  ["POST", "/status-page-identity-api/login"],
  ["POST", "/status-page-identity-api/forgot-password"],
  ["POST", "/status-page-identity-api/reset-password"],
  ["GET", "/status-page-sso-api/sp-id/sso-id"],
  ["POST", "/status-page-sso-api/idp-login/sp-id/sso-id"],
  ["GET", "/status-page-oidc-api/sp-id/oidc-id"],
  ["POST", "/public-dashboard-api/private-user/login/dash-id"],
  ["GET", "/public-dashboard-api/overview/dash-id"],
  ["POST", "/public-dashboard-api/promql-query/dash-id"],
  ["POST", "/public-dashboard-api/resource-list/dash-id/incidents"],
  // Custom-domain Form APIs
  ["GET", "/api/form/custom-domain"],
  ["GET", "/api/form/custom-domain/sign-in-state"],
  ["POST", "/api/form/custom-domain/submit"],
  ["POST", "/api/form/custom-domain/follow-up/reply"],
  ["GET", "/api/form/custom-domain/cname-verification/tok"],
  ["POST", "/api/form/private-user/login/00000000-0000-4000-8000-000000000001"],
  [
    "POST",
    "/api/form/private-user/refresh-token/00000000-0000-4000-8000-000000000001",
  ],
  // The installation's own tab icon and logos
  ["GET", "/api/branding/favicon"],
  ["HEAD", "/api/branding/logo"],
  ["GET", "/api/branding/dark-logo"],
  // Any-host ingest, ACME, and credential-bearing URLs
  ["POST", "/otlp/v1/traces"],
  ["POST", "/telemetry/v1/logs"],
  ["POST", "/probe-ingest/probe/response/ingest"],
  ["POST", "/ingestor/probe/response/ingest"],
  ["POST", "/incoming-request-ingest/incoming-request/0123456789abcdef"],
  ["GET", "/.well-known/acme-challenge/token"],
  ["GET", "/api/on-call-calendar/user/secret-token/calendar.ics"],
  ["GET", "/api/scheduled-maintenance-calendar/project/secret-token/cal.ics"],
  ["GET", "/api/blocklist-feed/feed-id/secret-hex/blocklist.txt"],
  ["POST", "/api/user-notification-log-timeline/call/gather-input/id"],
  ["GET", "/api/custom-notification-channel/page/id/ack"],
];

function startStubUpstream() {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(
        JSON.stringify({
          method: req.method,
          url: req.url,
          host: req.headers.host,
        }),
      );
    });

    server.listen(0, "127.0.0.1", () => {
      resolve({
        port: server.address().port,
        stop: () => {
          return new Promise((done) => {
            server.close(() => {
              done();
            });
          });
        },
      });
    });
  });
}

function sendRawHttp({ port, method, path: reqPath, host, proxyHeader }) {
  return new Promise((resolve, reject) => {
    const socket = net.connect({ host: "127.0.0.1", port }, () => {
      const prefix = proxyHeader ? `${proxyHeader}\r\n` : "";
      const request =
        `${prefix}${method} ${reqPath} HTTP/1.1\r\n` +
        `Host: ${host}\r\n` +
        `Connection: close\r\n` +
        `Content-Length: 0\r\n\r\n`;
      socket.write(request);
    });
    let raw = "";
    socket.on("data", (chunk) => {
      raw += chunk.toString("utf8");
    });
    socket.on("error", reject);
    socket.on("end", () => {
      const statusMatch = /^HTTP\/1\.[01]\s+(\d{3})/.exec(raw);
      resolve({
        status: statusMatch ? Number(statusMatch[1]) : 0,
        raw,
      });
    });
  });
}

describe("custom-domain isolation and primary internal-host alias guard (#14866)", () => {
  test("the custom-domain map blocks every control-plane route and allows every custom-domain surface", () => {
    const evaluate = parseCustomDomainMap(readTemplate());

    for (const [method, uri] of BLOCKED_CUSTOM_DOMAIN_REQUESTS) {
      assert.equal(
        evaluate(method, uri),
        "1",
        `expected ${method} ${uri} to be blocked on custom domains`,
      );
    }

    for (const [method, uri] of ALLOWED_CUSTOM_DOMAIN_REQUESTS) {
      assert.equal(
        evaluate(method, uri),
        "0",
        `expected ${method} ${uri} to remain allowed on custom domains`,
      );
    }
  });

  test(
    "rendered config activates both guards when HOST is a real domain, and strips HTTP/primary guards when HOST is localhost or ingress",
    { skip: scriptSkipReason },
    () => {
      for (const host of [
        "oneuptime.com",
        "oneuptime.example.com:8080",
        "10.0.0.5",
      ]) {
        const rendered = renderTemplate(baseEnvironment({ HOST: host }));
        const { primary, plain, tls } = readServers(rendered);

        assert.match(
          rendered,
          /geo\s+\$remote_addr\s+\$oneuptime_is_internal_client/,
          `${host}: expected internal client geo block`,
        );
        assert.match(
          primary.body,
          /if\s*\(\$oneuptime_reject_internal_host_alias\s*=\s*1\)/,
          `${host}: expected primary localhost/ingress guard`,
        );
        assert.match(
          plain.body,
          /if\s*\(\$oneuptime_custom_domain_blocked\s*=\s*1\)/,
          `${host}: expected HTTP custom-domain guard`,
        );
        /*
         * With BILLING_ENABLED=true the plain-HTTP server sends a blocked
         * request to https (as its "location /" always did), where the TLS
         * server's guard refuses it - never to the app.
         */
        assert.match(
          plain.body,
          /if\s*\(\$oneuptime_custom_domain_http_redirect\s*=\s*1\)\s*\{\s*return\s+301\s+https:\/\/\$host\$request_uri;\s*\}/,
          `${host}: expected the billing-mode https redirect for blocked requests`,
        );
        assert.match(
          tls.body,
          /if\s*\(\$oneuptime_custom_domain_blocked\s*=\s*1\)/,
          `${host}: expected TLS custom-domain guard`,
        );
      }

      for (const host of ["localhost", "localhost:3000", "ingress", ""]) {
        const rendered = renderTemplate(baseEnvironment({ HOST: host }));
        const { primary, plain, tls } = readServers(rendered);

        assert.doesNotMatch(
          rendered,
          /\$oneuptime_reject_internal_host_alias/,
          `${host}: primary internal-host alias guard must be stripped`,
        );
        assert.doesNotMatch(
          primary.body,
          /\$oneuptime_reject_internal_host_alias/,
          `${host}: primary server must not reject localhost/ingress`,
        );
        assert.doesNotMatch(
          plain.body,
          /\$oneuptime_custom_domain_blocked/,
          `${host}: HTTP default server guard must be stripped for LAN-IP self-hosted quickstarts`,
        );
        // HTTPS custom domains (7850, StatusPageCerts) always enforce isolation.
        assert.match(
          tls.body,
          /if\s*\(\$oneuptime_custom_domain_blocked\s*=\s*1\)/,
          `${host}: TLS custom-domain guard stays active`,
        );
      }
    },
  );

  test(
    "live nginx: blocks control-plane requests on custom domains while allowing status-page, dashboard, and form routes",
    { skip: nginxSkipReason },
    async () => {
      const upstream = await startStubUpstream();
      let instance;

      try {
        instance = await startNginx(
          baseEnvironment({
            APP_PORT: String(upstream.port),
            HOME_PORT: String(upstream.port),
            HOST: "oneuptime.example.com",
            BILLING_ENABLED: "false",
          }),
        );

        // Control-plane requests sent to a custom domain return 404.
        for (const [method, reqPath] of [
          ["POST", "/signup"],
          ["POST", "/login"],
          ["POST", "/verify-email"],
          ["POST", "/forgot-password"],
          ["POST", "/status-page/login"],
          ["POST", "/reseller/auth/appsumo"],
          ["POST", "/api/project"],
          ["POST", "/api/call-sms-config"],
          ["POST", "/api/data-source"],
          ["POST", "/api/identity/forgot-password"],
          ["POST", "/api/reseller/get-list"],
          ["GET", "/api/version"],
          ["GET", "/sign-in-methods"],
          ["GET", "/google/sign-in"],
          ["GET", "/accounts/login"],
          ["GET", "/dashboard"],
          ["GET", "/admin"],
          ["GET", "/sso/proj-1/sso-1"],
          ["POST", "/status-page-api/get-list"],
          ["POST", "/status-page-api/listing-monitors"],
          ["POST", "/public-dashboard-api/get-list"],
          ["POST", "/public-dashboard-api/home-overview"],
          ["POST", "/public-dashboard-api/import/convert-query-with-ai"],
        ]) {
          const response = await sendRawHttp({
            port: instance.port,
            method,
            path: reqPath,
            host: "status.customer.test",
          });

          assert.equal(
            response.status,
            404,
            `custom domain ${method} ${reqPath} must return 404`,
          );
        }

        // Legitimate custom-domain pages and APIs still reach the upstream (200).
        for (const [method, reqPath] of [
          ["GET", "/"],
          ["GET", "/login"],
          ["GET", "/forgot-password"],
          ["GET", "/sso"],
          ["GET", "/accounts/dist/Index.js"],
          ["GET", "/accounts/env.js"],
          ["GET", "/api/form/custom-domain"],
          ["POST", "/api/form/custom-domain/submit"],
          [
            "POST",
            "/api/form/private-user/login/00000000-0000-4000-8000-000000000001",
          ],
          ["POST", "/status-page-identity-api/login"],
          [
            "GET",
            "/status-page-api/summary/00000000-0000-4000-8000-000000000001",
          ],
          ["POST", "/public-dashboard-api/private-user/login/dash-1"],
          ["POST", "/otlp/v1/traces"],
          ["POST", "/probe-ingest/alive"],
        ]) {
          const response = await sendRawHttp({
            port: instance.port,
            method,
            path: reqPath,
            host: "status.customer.test",
          });

          assert.equal(
            response.status,
            200,
            `custom domain ${method} ${reqPath} must remain 200`,
          );
        }

        // The primary HOST still serves control-plane APIs and identity routes.
        for (const [method, reqPath] of [
          ["POST", "/api/project"],
          ["POST", "/identity/signup"],
          ["GET", "/dashboard"],
        ]) {
          const response = await sendRawHttp({
            port: instance.port,
            method,
            path: reqPath,
            host: "oneuptime.example.com",
          });

          assert.equal(
            response.status,
            200,
            `primary HOST ${method} ${reqPath} must remain 200`,
          );
        }
      } finally {
        if (instance) {
          await instance.stop();
        }
        await upstream.stop();
      }
    },
  );

  test(
    "live nginx: rejects external public clients spoofing Host: localhost or ingress while keeping internal callers working",
    { skip: nginxSkipReason },
    async () => {
      const upstream = await startStubUpstream();
      let instance;

      try {
        const [localPort] = await reservePorts(1);
        instance = await startNginx(
          baseEnvironment({
            APP_PORT: String(upstream.port),
            HOME_PORT: String(upstream.port),
            HOST: "oneuptime.example.com",
            BILLING_ENABLED: "false",
            NGINX_PROXY_PROTOCOL: "true",
            NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES: "127.0.0.1",
          }),
          {
            editRendered: (config) => {
              return config.replace(
                /^(\s*listen\s+)7848\b/gm,
                `$1127.0.0.1:${localPort}`,
              );
            },
          },
        );

        // External public IP sending Host: localhost or ingress gets 404.
        for (const spoofedHost of ["localhost", "LOCALHOST:80", "ingress"]) {
          const response = await sendRawHttp({
            port: instance.port,
            method: "POST",
            path: "/identity/forgot-password",
            host: spoofedHost,
            proxyHeader: "PROXY TCP4 198.51.100.42 10.0.0.1 54321 80",
          });

          assert.equal(
            response.status,
            404,
            `external public client with Host: ${spoofedHost} must get 404`,
          );
        }

        // External public IP sending the real primary HOST succeeds (200).
        const primaryResponse = await sendRawHttp({
          port: instance.port,
          method: "POST",
          path: "/identity/forgot-password",
          host: "oneuptime.example.com",
          proxyHeader: "PROXY TCP4 198.51.100.42 10.0.0.1 54321 80",
        });

        assert.equal(primaryResponse.status, 200);

        // Internal cluster/private client sending Host: localhost or ingress succeeds (200).
        for (const internalIp of [
          "127.0.0.1",
          "10.123.1.226",
          "172.18.0.5",
          "192.168.1.20",
        ]) {
          for (const aliasHost of ["localhost", "ingress"]) {
            const response = await sendRawHttp({
              port: instance.port,
              method: "GET",
              path: "/api/version",
              host: aliasHost,
              proxyHeader: `PROXY TCP4 ${internalIp} 10.0.0.1 54321 80`,
            });

            assert.equal(
              response.status,
              200,
              `internal client ${internalIp} with Host: ${aliasHost} must remain 200`,
            );
          }
        }
      } finally {
        if (instance) {
          await instance.stop();
        }
        await upstream.stop();
      }
    },
  );

  test(
    "live nginx: self-hosted HOST=localhost allows LAN-IP access without blocking",
    { skip: nginxSkipReason },
    async () => {
      const upstream = await startStubUpstream();
      let instance;

      try {
        instance = await startNginx(
          baseEnvironment({
            APP_PORT: String(upstream.port),
            HOME_PORT: String(upstream.port),
            HOST: "localhost",
            BILLING_ENABLED: "false",
          }),
        );

        const lanResponse = await sendRawHttp({
          port: instance.port,
          method: "POST",
          path: "/api/project",
          host: "192.168.1.50",
        });

        assert.equal(
          lanResponse.status,
          200,
          "HOST=localhost must keep allowing LAN-IP requests over HTTP",
        );
      } finally {
        if (instance) {
          await instance.stop();
        }
        await upstream.stop();
      }
    },
  );

  test(
    "live nginx: BILLING_ENABLED=true redirects plain-HTTP custom-domain auth and API routes to HTTPS while keeping CNAME and readiness checks on HTTP",
    { skip: nginxSkipReason },
    async () => {
      const upstream = await startStubUpstream();
      let instance;

      try {
        instance = await startNginx(
          baseEnvironment({
            APP_PORT: String(upstream.port),
            HOME_PORT: String(upstream.port),
            HOST: "oneuptime.example.com",
            BILLING_ENABLED: "true",
          }),
        );

        for (const [method, reqPath] of [
          ["POST", "/status-page-identity-api/login"],
          ["GET", "/status-page-sso-api/sp-id/sso-id"],
          ["GET", "/status-page-oidc-api/sp-id/oidc-id"],
          ["POST", "/status-page-api/master-password/sp-id"],
          ["POST", "/status-page-api/forms/sp-id/form-id/submit"],
          ["POST", "/public-dashboard-api/private-user/login/dash-id"],
          ["GET", "/public-dashboard/dash-id"],
        ]) {
          const response = await sendRawHttp({
            port: instance.port,
            method,
            path: reqPath,
            host: "status.customer.test",
          });

          assert.equal(
            response.status,
            301,
            `BILLING_ENABLED=true must redirect ${method} ${reqPath} to HTTPS`,
          );
          assert.ok(
            response.raw
              .toLowerCase()
              .includes(`location: https://status.customer.test${reqPath}\r\n`),
            `expected HTTPS Location redirect for ${reqPath}, got:\n${response.raw}`,
          );
        }

        for (const [method, reqPath] of [
          ["GET", "/status-page-api/cname-verification/tok-123"],
          ["GET", "/status-page-api/custom-domain-readiness/proof-123"],
          ["GET", "/api/form/custom-domain/cname-verification/tok-123"],
          ["GET", "/.well-known/acme-challenge/tok-123"],
        ]) {
          const response = await sendRawHttp({
            port: instance.port,
            method,
            path: reqPath,
            host: "status.customer.test",
          });

          assert.equal(
            response.status,
            200,
            `BILLING_ENABLED=true must keep ${method} ${reqPath} reachable over HTTP`,
          );
        }
      } finally {
        if (instance) {
          await instance.stop();
        }
        await upstream.stop();
      }
    },
  );

  test("restricts custom-domain TLS SNI certificate lookup via $oneuptime_custom_domain_sni map", () => {
    const source = readTemplate();
    const clean = stripComments(source);
    const mapMatch =
      /map\s+\$ssl_server_name\s+\$oneuptime_custom_domain_sni\s*\{([\s\S]*?)\n\}/.exec(
        clean,
      );

    assert.ok(
      mapMatch,
      "missing $oneuptime_custom_domain_sni SNI allowlist map",
    );

    const { tls } = readServers(source);
    const certDirectives = getDirectives(tls.body, "ssl_certificate");
    const keyDirectives = getDirectives(tls.body, "ssl_certificate_key");

    assert.ok(
      certDirectives.some((d) => {
        return d.includes(
          "/etc/nginx/certs/StatusPageCerts/$oneuptime_custom_domain_sni.crt",
        );
      }),
      `expected TLS custom-domain server to load cert via $oneuptime_custom_domain_sni, got: ${certDirectives.join(", ")}`,
    );
    assert.ok(
      keyDirectives.some((d) => {
        return d.includes(
          "/etc/nginx/certs/StatusPageCerts/$oneuptime_custom_domain_sni.key",
        );
      }),
      `expected TLS custom-domain server to load key via $oneuptime_custom_domain_sni, got: ${keyDirectives.join(", ")}`,
    );
    assert.ok(
      !clean.includes("/etc/nginx/certs/StatusPageCerts/$ssl_server_name"),
      "raw $ssl_server_name must not be interpolated directly into StatusPageCerts paths",
    );

    const ruleMatch = /"~\*([^"]+)"\s+\$ssl_server_name;/.exec(mapMatch[1]);
    assert.ok(ruleMatch, "missing DNS-label allowlist regex in SNI map");
    const allowRegex = new RegExp(ruleMatch[1], "i");

    for (const valid of [
      "status.acme.com",
      "a-b_1.example.co.uk",
      "xn--bcher-kva.example",
    ]) {
      assert.equal(
        allowRegex.test(valid),
        true,
        `expected valid SNI ${valid} to match allowlist`,
      );
    }

    for (const traversal of [
      "../ServerCerts/oneuptime.example.com",
      "..\\ServerCerts\\oneuptime.example.com",
      "status.acme.com/../../etc/passwd",
      ".hidden",
      "trailing.",
      "double..dot",
      "",
      "bad host",
    ]) {
      assert.equal(
        allowRegex.test(traversal),
        false,
        `expected unsafe SNI ${traversal} to be rejected by allowlist`,
      );
    }
  });
});
