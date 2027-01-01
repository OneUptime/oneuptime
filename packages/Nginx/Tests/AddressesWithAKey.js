/**
 * The addresses of OneUptime that hold a key, for the ingress tests that keep
 * the key out of nginx's logs (#22224).
 *
 * Whoever has such an address may do what it stands for: report as somebody's
 * server, start a workflow, end a subscription, set a password. nginx writes
 * the address of every request to its access log, and to its error log when a
 * service does not answer, so each of these is left out of both:
 *
 *   - nginx.conf's rules write [REDACTED] in place of the key, in the request
 *     and in the Referer;
 *   - the location in default.conf.template that serves it keeps no error log.
 *
 * The lists below are held to the code. The routes the Rust services register
 * are read from their source, and one with a parameter that is neither an id
 * nor known here fails the tests until somebody says whether it is a key. The
 * pages that take a token from their address are read from the partial that
 * takes it out of the address bar (SensitiveUrlToken.ejs), and from the
 * frontends' own routes. The names of the keys in a page's query are read from
 * that partial too, which keeps them from the tags on the page.
 *
 * In an address, {KEY} stands for the key, {CLAIM} for a signed claim (a JWT)
 * and {ID} for an id, which a log may hold.
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const { NGINX_DIRECTORY } = require("./NginxConfigParser");

const REPOSITORY_ROOT = path.resolve(NGINX_DIRECTORY, "..", "..");

const SAMPLES = {
  KEY: "a-key-no-log-may-hold",
  CLAIM: "eyJhbGciOiJIUzI1NiJ9.eyJub3QiOiJmb3IgYSBsb2cifQ.c2lnbmF0dXJl",
  ID: "7e98eb9a-c886-445b-bd95-1fd85bbf9125",
};

// A route's parameters that are the key in it.
const KEY_PARAMETER = /\{(token|secret|secretkey|secretKey|ingestionKey)\}/g;

/*
 * `routes` as the services register them, each with the addresses it is
 * reached at: under every one of `mounts`, {KEY} in place of its key and {ID}
 * in place of the rest.
 */
function reachedUnder(mounts, routes) {
  return routes.map((route) => {
    const address = route
      .replace(KEY_PARAMETER, "{KEY}")
      .replace(/\{(?!KEY\})\w+\}/g, "{ID}");

    return {
      route,
      addresses: mounts.map((mount) => {
        return `${mount}${address}`;
      }),
    };
  });
}

/*
 * Every route with a key in its path. The addresses are those nginx sees: the
 * ingress renames some on their way to a service (/heartbeat, /notification,
 * /file, /status-page-api, /l), and each works under the service's own name
 * too where the ingress lets it through.
 */
const ROUTES_WITH_A_KEY = [
  // What reports to a monitor, with the monitor's key.
  ...reachedUnder(
    ["", "/server-monitor-ingest"],
    [
      "/server-monitor/secret-key/verify/{secretkey}",
      "/server-monitor/response/ingest/{secretkey}",
    ],
  ),
  {
    route: "/incoming-request/{secretkey}",
    addresses: [
      "/heartbeat/{KEY}",
      "/incoming-request/{KEY}",
      "/incoming-request-ingest/incoming-request/{KEY}",
    ],
  },
  // A probe's own listener, which takes heartbeats inside a network.
  { route: "/heartbeat/{secretkey}", addresses: ["/heartbeat/{KEY}"] },
  // The secret of the whole installation's incoming email.
  ...reachedUnder(["", "/probe-ingest"], ["/incoming-email/sendgrid/{secret}"]),

  // What starts a workflow or a runbook.
  ...reachedUnder(
    [""],
    [
      "/workflow/trigger/{secretkey}",
      "/workflow/huntress/{secretkey}",
      "/api/huntress/webhook/{secretkey}",
    ],
  ),
  ...reachedUnder(["/runbook"], ["/webhook/{runbookId}/{secretKey}"]),

  // Airbyte can send no header: its webhook's address holds the ingestion key.
  ...reachedUnder(["", "/telemetry"], ["/airbyte/v1/webhook/{ingestionKey}"]),

  // The queue dashboard, which its address alone opens where it is switched on.
  ...reachedUnder(
    [""],
    [
      "/worker/inspect/queue/{secret}",
      "/worker/inspect/queue/{secret}/",
      "/worker/inspect/queue/{secret}/api/queues",
      "/worker/inspect/queue/{secret}/api/queues/{queue}/jobs",
      "/worker/inspect/queue/{secret}/api/queues/{queue}/jobs/{id}/promote",
      "/worker/inspect/queue/{secret}/api/queues/{queue}/dead-letters/{id}/retry",
      "/worker/inspect/queue/{secret}/api/queues/{queue}/dead-letters/{id}/discard",
    ],
  ),

  // What a phone company reports of a message or a call.
  ...reachedUnder(
    ["/notification", "/api/notification"],
    [
      "/sms/aws-status-callback/{token}",
      "/sms/azure-acs-events/{token}",
      "/sms/plivo-status-callback/{sms_log_id}/{token}",
      "/sms/sinch-status-callback/{sms_log_id}/{token}",
      "/sms/status-callback/{sms_log_id}/{token}",
      "/sms/telnyx-status-callback/{sms_log_id}/{token}",
      "/sms/vonage-status-callback/{sms_log_id}/{token}",
      "/call/amd-callback/{call_log_id}/{token}",
      "/call/azure-acs-events/{call_log_id}/{token}",
      "/call/plivo-answer/{call_log_id}/{token}",
      "/call/plivo-status-callback/{call_log_id}/{token}",
      "/call/pressed-key/{call_log_id}/{token}",
      "/call/sip-status-callback/{call_log_id}/{token}",
      "/call/status-callback/{call_log_id}/{token}",
      "/call/telnyx-status-callback/{call_log_id}/{token}",
      "/call/vonage-status-callback/{call_log_id}/{token}",
      "/call-and-sms-gateway/status-callback/{channel}/{log_id}/{token}",
    ],
  ),

  // What a status page asks for one of its subscribers.
  ...[
    "get-subscription",
    "resources",
    "unsubscribe",
    "update-subscription",
  ].map((what) => {
    return {
      route: `/status-page/${what}/{statusPageId}/{subscriberId}/{token}`,
      addresses: [
        `/status-page-api/${what}/{ID}/{ID}/{KEY}`,
        `/api/status-page/${what}/{ID}/{ID}/{KEY}`,
      ],
    };
  }),

  // An uploaded picture, by the address a page shows it with.
  ...reachedUnder(["", "/api"], ["/file/image/access-token/{token}"]),

  // A short link: its id is all it takes to be sent on to an on-call page's
  // own link, with that one's token.
  {
    route: "/short-link/redirect-to-shortlink/{id}",
    addresses: ["/l/{KEY}", "/api/short-link/redirect-to-shortlink/{KEY}"],
  },

  // A calendar somebody subscribed to, and the list a firewall reads.
  ...["user", "schedule", "project"].map((whose) => {
    return {
      route: `/on-call-calendar/${whose}/{*rest}`,
      addresses: [`/api/on-call-calendar/${whose}/{KEY}/shifts.ics`],
    };
  }),
  {
    route: "/scheduled-maintenance-calendar/project/{*rest}",
    addresses: [
      "/api/scheduled-maintenance-calendar/project/{KEY}/maintenance.ics",
    ],
  },
  {
    route: "/blocklist-feed/{*rest}",
    addresses: ["/api/blocklist-feed/{ID}/{KEY}/blocklist.txt"],
  },
];

/*
 * Routes whose parameter reads like a key, or takes any path, and holds none.
 */
const ROUTES_WITHOUT_A_KEY = [
  {
    why: "a form's link, made to be handed round; who may use it is the form's own setting",
    routes: /^\/form\/public\/\{shareKey\}(\/|$)/,
  },
  {
    why: "an answer that a certificate authority or OneUptime itself reads from a domain that is not set up yet; it is public there",
    routes:
      /^\/(acme-challenge\/\.well-known|status-page\/\.well-known\/acme-challenge|status-page\/cname-verification|form\/custom-domain\/cname-verification)\/\{token\}$/,
  },
  {
    why: "a proof that OneUptime sends to a domain to see whether it answers there; it says nothing but that",
    routes: /^\/status-page\/custom-domain-readiness\/\{proof\}$/,
  },
  {
    why: "the documentation's, the reference's and the installers' own files",
    routes:
      /^\/(docs(\/as-markdown|\/static)?|reference\/(assets|fonts|static|\{lang\}\/\{page\})|install\/\{name\})\/\{\*\w+\}$/,
  },
  {
    why: "files that every page loads",
    routes: /^…\/\{\*path\}$/,
    file: "rust/crates/ou-app/src/assets.rs",
  },
  {
    why: "an address that is no more, answered 410 whatever follows",
    routes: /^…\/\{\*rest\}$/,
    file: "rust/crates/ou-ai/src/api.rs",
  },
];

// What a route calls a kind, a name or a language: words, never a key.
const PARAMETERS_THAT_ARE_NO_KEY = [
  "action",
  "channel",
  "dashboardIdOrDomain",
  "engine",
  "eventType",
  "filename",
  "kind",
  "labelName",
  "lang",
  "lang_file",
  "methodType",
  "name",
  "ownerKind",
  "page",
  "product_slug",
  "provider",
  "queue",
  "queue_name",
  "recordKind",
  "recordType",
  "relation",
  "resourceType",
  "ruleType",
  "seg",
  "setup",
  "statusPageIdOrDomain",
  "tableName",
  "topic",
  "workspaceType",
];

/*
 * The addresses that hold a key in their query. A rule in nginx.conf reads the
 * names, so a new one by a name like these needs nothing; these are what it is
 * tried on.
 *
 *   errorLineMayHoldIt - why the error log may hold this one: its key is worth
 *                        nothing by the time somebody reads it there, and the
 *                        line says why a sign-in or the live connection failed.
 *   onlyOnACustomDomain - nothing is at this address on OneUptime's own.
 */
const ADDRESSES_WITH_A_KEY_IN_THE_QUERY = [
  // An invitation, the first administrator's sign-up, and the confirmation of
  // a project's single sign-on.
  { address: "/accounts/register?email=ada%40example.com&token={KEY}" },
  { address: "/accounts/register?setup={KEY}" },
  { address: "/accounts/sso/{ID}?invitation={KEY}&signature={KEY}" },
  {
    address:
      "/identity/sso-sign-in-confirmation/saml/{ID}/{ID}?token={KEY}&signature={KEY}",
  },
  {
    address:
      "/identity/sso-sign-in-confirmation/saml/{ID}/{ID}?account={CLAIM}",
  },
  // A subscriber's confirmation.
  {
    address:
      "/status-page/{ID}/confirm-subscription/{ID}?verification-token={KEY}",
  },
  { address: "/confirm-subscription/{ID}?verification-token={KEY}" },
  {
    address:
      "/status-page-api/confirm-subscription/{ID}?verification-token={KEY}",
  },
  // What somebody asked on a form: with the emailed link alone it is read and
  // answered in their name. On a status page, and on the form's own page,
  // where a password is set with a link like it.
  { address: "/status-page/{ID}/requests?formId={ID}&followUp={KEY}" },
  { address: "/requests?formId={ID}&followUp={KEY}" },
  { address: "/accounts/form/{ID}?followUp={KEY}" },
  { address: "/accounts/form/{ID}?resetPasswordToken={KEY}" },
  // The same form on a domain of its own, which is at the root of it.
  ...["followUp", "resetPasswordToken"].map((name) => {
    return { address: `/?${name}={KEY}`, onlyOnACustomDomain: true };
  }),
  // An on-call page's links, and the keys pressed on its call.
  ...["acknowledge-page", "acknowledge", "pass-on-page"].map((what) => {
    return {
      address: `/api/user-notification-log-timeline/${what}/{ID}?pageToken={CLAIM}`,
    };
  }),
  {
    address:
      "/api/user-notification-log-timeline/call/gather-input/{ID}?token={CLAIM}",
  },
  {
    address:
      "/api/custom-notification-channel/page/{ID}/acknowledge?token={CLAIM}",
  },
  // A telemetry ingestion key, from senders that put it in the address.
  { address: "/telemetry/datadog/api/v1/validate?api_key={KEY}" },
  {
    address:
      "/telemetry/sentry/api/1/envelope/?sentry_version=7&sentry_key={KEY}",
  },
  // What a Matrix homeserver and Meta prove themselves with.
  {
    address:
      "/api/matrix/appservice/{ID}/_matrix/app/v1/transactions/1?access_token={KEY}",
  },
  {
    address:
      "/notification/whatsapp/webhook?hub.mode=subscribe&hub.verify_token={KEY}",
  },
  // An address carried in another's query.
  {
    address: "/accounts/login?redirectUrl=%2Fdashboard%3Fcode%3D{KEY}",
    errorLineMayHoldIt: "a sign-in's code, as below",
  },
  // Sign-in and connecting a workspace.
  {
    address: "/identity/oidc-callback/{ID}?state={KEY}&code={KEY}",
    errorLineMayHoldIt:
      "the code works once, for minutes, and only with the secret that the installation shares with the provider",
  },
  {
    address: "/api/slack/auth?code={KEY}&state={KEY}",
    errorLineMayHoldIt: "as for a sign-in",
  },
  // A page's live connection while it asks instead of holding a WebSocket.
  {
    address: "/realtime?EIO=4&transport=polling&sid={KEY}",
    errorLineMayHoldIt:
      "the session ends with the connection to the App, which is what an error line tells of",
  },
];

// Addresses that hold no key, which both logs keep as they are.
const ORDINARY_ADDRESSES = [
  "/",
  "/?request={ID}",
  "/?utm_source=newsletter",
  "/accounts/login",
  "/accounts/reset-password",
  "/api/blocklist-feed",
  "/api/identity/reset-password",
  "/api/incident/get-list?limit=10&skip=0",
  "/api/notification/sms/test",
  "/api/on-call-calendar/feed/current",
  "/api/scheduled-maintenance-calendar/project-feed/rotate",
  "/api/security-blocklist-feed/{ID}/rotate-secret",
  "/api/status-page/resources/{ID}",
  "/api/user-notification-log-timeline/get-list",
  "/dashboard/{ID}/monitors?tab=overview&page=2",
  "/dashboard/logs?query=pageTokenName",
  "/docs/monitor/incoming-request-monitor",
  "/file",
  "/identity/oidc/{ID}/{ID}",
  "/legal/privacy",
  "/notification/call/test",
  "/otlp/v1/traces",
  "/probe-ingest/alive",
  "/public-dashboard/{ID}",
  "/status-page-api/overview/{ID}",
  "/status-page-api/resources/{ID}",
  "/status-page/{ID}/incidents/{ID}",
  "/telemetry/fivetran/v1/webhook/{ID}",
  "/telemetry/session-replay/v1/config",
  "/worker/metrics/queue-size",
  "/workflow/manual/run/{ID}",
];

// An address with the samples in place of {KEY}, {CLAIM} and {ID}.
function sampleOf(address) {
  return address.replace(/\{(KEY|CLAIM|ID)\}/g, (_match, name) => {
    return SAMPLES[name];
  });
}

// Whether a log holds one of the samples a log may not hold.
function holdsAKey(text) {
  return text.includes(SAMPLES.KEY) || text.includes(SAMPLES.CLAIM);
}

function readRepositoryFile(relativePath) {
  return fs.readFileSync(path.join(REPOSITORY_ROOT, relativePath), "utf8");
}

// The files under `directory` whose name `accepts`, in folders that ship.
function listShippedFiles(directory, accepts) {
  const NOT_SHIPPED = new Set(["Tests", "node_modules", "target", "tests"]);
  const files = [];

  const walk = (relative) => {
    for (const entry of fs.readdirSync(path.join(REPOSITORY_ROOT, relative), {
      withFileTypes: true,
    })) {
      const child = `${relative}/${entry.name}`;

      if (entry.isDirectory()) {
        if (!NOT_SHIPPED.has(entry.name)) {
          walk(child);
        }
      } else if (accepts(entry.name)) {
        files.push(child);
      }
    }
  };

  walk(directory);

  return files;
}

// A Rust source without its inline test modules.
function withoutRustTests(source) {
  const testModule =
    /#\[cfg\((?:test|(?:any|all)\(test\b[^\]]*)\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([a-z]+\))?\s+)?mod\s+\w+\s*\{/g;
  let kept = "";
  let at = 0;
  let match;

  while ((match = testModule.exec(source)) !== null) {
    kept += source.slice(at, match.index);

    // rustfmt closes a module where its attribute stands.
    const indent = /[^\n]*$/.exec(source.slice(0, match.index))[0];
    const end = source.indexOf(`\n${indent}}`, testModule.lastIndex);

    if (end === -1) {
      return kept;
    }

    at = end + indent.length + 2;
    testModule.lastIndex = at;
  }

  return kept + source.slice(at);
}

/*
 * The addresses with a parameter that the services serve, each as { address,
 * file }: those a router is given as text or in a format!, where what is
 * filled in reads "…", and any other text that is an address with a parameter
 * that reads like a key, for a router that is given it by name. A text in
 * another format! is no route: that is how a link is built.
 */
function readServiceAddresses() {
  const TEST_SUPPORT =
    /(^|_)(tests?|fixtures|test_support|test_helpers|testkit)\.rs$/;
  const REGISTRATION =
    /\.(?:route|route_service|nest|nest_service)\(\s*(&\s*format!\(\s*)?"([^"]*)"/g;
  const LIKE_A_KEY =
    /"(?<![a-z]!\(\s*")(\/[^"\s]*\{\*?\w*(?:key|token|secret|passw|signature|proof|credential|hash|nonce|jwt)\w*\}[^"\s]*)"/gi;
  const files = ["rust/crates", "rust/bins", "ee/Rust"].flatMap((directory) => {
    return listShippedFiles(directory, (name) => {
      return name.endsWith(".rs") && !TEST_SUPPORT.test(name);
    }).filter((file) => {
      return file.includes("/src/") && !file.includes("/ou-testkit/");
    });
  });
  const found = new Map();

  for (const file of files) {
    const text = readRepositoryFile(file);

    if (text.search(REGISTRATION) === -1 && text.search(LIKE_A_KEY) === -1) {
      continue;
    }

    const source = withoutRustTests(text);
    const addresses = [
      ...[...source.matchAll(REGISTRATION)].map(([, isFormat, address]) => {
        return isFormat
          ? address
              .replace(/\{\{/g, "<")
              .replace(/\}\}/g, ">")
              .replace(/\{[^{}]*\}/g, "…")
              .replace(/</g, "{")
              .replace(/>/g, "}")
          : address;
      }),
      ...[...source.matchAll(LIKE_A_KEY)].map(([, address]) => {
        return address;
      }),
    ];

    for (const address of addresses) {
      if (address.includes("{")) {
        found.set(`${file} ${address}`, { address, file });
      }
    }
  }

  assert.ok(
    found.size > 500,
    `read only ${found.size} addresses in ${files.length} files of the services`,
  );

  return [...found.values()];
}

/*
 * The addresses of the services that nobody has said anything about yet: one
 * with a parameter that is no id, and is in none of the lists above.
 */
function listUnknownServiceAddresses(addresses) {
  const withAKey = new Set(
    ROUTES_WITH_A_KEY.map(({ route }) => {
      return route;
    }),
  );

  return addresses.filter(({ address, file }) => {
    if (
      withAKey.has(address) ||
      ROUTES_WITHOUT_A_KEY.some((known) => {
        return (
          known.routes.test(address) && (!known.file || known.file === file)
        );
      })
    ) {
      return false;
    }

    return [...address.matchAll(/\{(\*?)(\w+)\}/g)].some(
      ([, anyPath, name]) => {
        return (
          anyPath !== "" ||
          !(
            /(^i|_i|I)d$/.test(name) ||
            /[a-z]id$/.test(name) ||
            PARAMETERS_THAT_ARE_NO_KEY.includes(name)
          )
        );
      },
    );
  });
}

// The pages whose next path segment is a token (SensitiveUrlToken.ejs).
function readTokenPages() {
  const partial = readRepositoryFile(
    "packages/Common/Views/Partials/SensitiveUrlToken.ejs",
  );
  const list = /var TOKEN_ROUTES = \[([^\]]*)\];/.exec(partial);

  assert.ok(list, "SensitiveUrlToken.ejs has no TOKEN_ROUTES");

  const pages = [...list[1].matchAll(/"([^"]+)"/g)].map(([, page]) => {
    return page;
  });

  assert.ok(pages.includes("reset-password"), `read only ${pages.join(", ")}`);

  return pages;
}

/*
 * The query parameters whose value the browser keeps from the tags on a page
 * (SensitiveUrlToken.ejs), in lower case: a page that takes a new key from its
 * query is added there.
 */
function readSensitiveQueryParameters() {
  const partial = readRepositoryFile(
    "packages/Common/Views/Partials/SensitiveUrlToken.ejs",
  );
  const list = /var SENSITIVE_QUERY_PARAMETERS = \[([^\]]*)\];/.exec(partial);

  assert.ok(list, "SensitiveUrlToken.ejs has no SENSITIVE_QUERY_PARAMETERS");

  const names = [...list[1].matchAll(/"([^"]+)"/g)].map(([, name]) => {
    return name;
  });

  assert.ok(names.includes("token"), `read only ${names.join(", ")}`);

  return names;
}

// Those of them a log may hold, each with why.
const QUERY_PARAMETERS_THAT_ARE_NO_KEY = {
  connect:
    "a button somebody pressed in a chat, which is done once, for the account there that pressed it and for no other",
  email: "who is asked to sign in or sign up, which opens nothing",
  request:
    "the id of a request on a form, which opens it for whoever is signed in there and follows it",
};

// The segment a constant stands for, where a page's route is built with one.
const PAGES_NAMED_BY_A_CONSTANT = {
  ENTERPRISE_LICENSE_PAGE_PATH: "enterprise-license",
  PUBLIC_DASHBOARD_RESET_PASSWORD_PATH: "reset-password",
};

/*
 * The pages that take something other than an id from their address, each as
 * { page, parameter, file }: `page` is the segment before it.
 */
function readPagesWithAParameter() {
  const FRONTENDS = "packages/App/FeatureSet";
  const found = [];

  for (const frontend of fs.readdirSync(
    path.join(REPOSITORY_ROOT, FRONTENDS),
  )) {
    const sources = `${FRONTENDS}/${frontend}/src`;

    if (!fs.existsSync(path.join(REPOSITORY_ROOT, sources))) {
      continue;
    }

    for (const file of listShippedFiles(sources, (name) => {
      return name === "App.tsx" || name.endsWith("RouteMap.ts");
    })) {
      for (const [, segment, constant, parameter] of readRepositoryFile(
        file,
      ).matchAll(/(?:\/([\w-]+)|\$\{(\w+)\})\/:(\w+)(?=["`/])/g)) {
        if (!/(^i|I)d$/.test(parameter)) {
          found.push({
            page: segment || PAGES_NAMED_BY_A_CONSTANT[constant] || constant,
            parameter,
            file,
          });
        }
      }
    }
  }

  assert.ok(found.length >= 10, `read only ${found.length} pages`);

  return found;
}

/*
 * Every address the logs are tried on, as { address, errorLineMayHoldIt,
 * onlyOnACustomDomain }: the routes', the pages' wherever a page can stand -
 * OneUptime's own, a status page's or a dashboard's preview, and the root of a
 * domain of its own - and those with a key in the query.
 */
function listAddressesWithAKey() {
  const ofRoutes = ROUTES_WITH_A_KEY.flatMap(({ addresses }) => {
    return addresses;
  });
  const ofPages = readTokenPages().flatMap((page) => {
    return ["/accounts", "/status-page/{ID}", "/public-dashboard/{ID}", ""].map(
      (place) => {
        return `${place}/${page}/{KEY}`;
      },
    );
  });

  return [
    ...[...new Set([...ofRoutes, ...ofPages])].map((address) => {
      return { address };
    }),
    ...ADDRESSES_WITH_A_KEY_IN_THE_QUERY,
  ];
}

module.exports = {
  ORDINARY_ADDRESSES,
  QUERY_PARAMETERS_THAT_ARE_NO_KEY,
  ROUTES_WITHOUT_A_KEY,
  ROUTES_WITH_A_KEY,
  SAMPLES,
  holdsAKey,
  listAddressesWithAKey,
  listUnknownServiceAddresses,
  readPagesWithAParameter,
  readSensitiveQueryParameters,
  readServiceAddresses,
  readTokenPages,
  sampleOf,
  withoutRustTests,
};
