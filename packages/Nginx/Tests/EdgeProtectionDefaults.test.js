/**
 * The status page micro-cache and the edge rate limit, as an install gets
 * them (#12394).
 *
 * envsubst-on-templates.sh keeps each in the rendered config only when its
 * variable is the literal "true": NGINX_STATUS_PAGE_PROXY_CACHE for the
 * micro-cache that answers a crowd on a public status page and keeps the
 * page up while the app restarts or fails (StatusPageMicroCache.test.js),
 * NGINX_EDGE_RATE_LIMIT for the per-address rate limit on the public status
 * page and dashboard APIs. The ingress container's environment is written
 * outside this directory - the `ingress` service of docker-compose.base.yml
 * and of compose.quickstart.yml, and the Helm chart's nginx Deployment from
 * values.yaml - and none of them set either, so no install ran them short of
 * a variable nobody had documented.
 *
 * Now every install runs the micro-cache unless it says false, and runs the
 * rate limit only when it says true, at the rate and burst it names: nginx
 * limits by the address the connection came from, and behind a load balancer
 * or proxy that hides the visitor's, every visitor would share one limit.
 * These walk that path end to end, and render the config each install gets.
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const { NGINX_DIRECTORY } = require("./NginxConfigParser");
const {
  nginxSkipReason,
  renderTemplate,
  renderTemplateWithOutput,
  scriptSkipReason,
  startNginx,
} = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");

const REPOSITORY_ROOT = path.resolve(NGINX_DIRECTORY, "..", "..");

const MICRO_CACHE = "NGINX_STATUS_PAGE_PROXY_CACHE";
const RATE_LIMIT = "NGINX_EDGE_RATE_LIMIT";
const REQUESTS_PER_SECOND = "NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND";
const BURST = "NGINX_EDGE_RATE_LIMIT_BURST";

// What every install gets when it names none of them.
const DEFAULTS = {
  [MICRO_CACHE]: "true",
  [RATE_LIMIT]: "false",
  [REQUESTS_PER_SECOND]: "60",
  [BURST]: "120",
};

const COMPOSE_FILES = ["docker-compose.base.yml", "compose.quickstart.yml"];

function readRepositoryFile(relativePath) {
  return fs.readFileSync(path.join(REPOSITORY_ROOT, relativePath), "utf8");
}

const helmNginxTemplate = readRepositoryFile(
  "HelmChart/Public/oneuptime/templates/nginx.yaml",
);
const helmValues = readRepositoryFile("HelmChart/Public/oneuptime/values.yaml");
const helmValuesSchema = JSON.parse(
  readRepositoryFile("HelmChart/Public/oneuptime/values.schema.json"),
);
const exampleEnvironment = readRepositoryFile("config.example.env");

/**
 * The lines of a YAML block whose key sits at `indent` spaces, up to the next
 * key at that indent or shallower (as IngestAccessLogPlumbing.test.js reads
 * them, without a YAML parser).
 */
function yamlBlock(source, keyPattern, indent) {
  const lines = source.split("\n");
  const start = lines.findIndex((line) => {
    return new RegExp(`^ {${indent}}${keyPattern}:`).test(line);
  });

  assert.notEqual(start, -1, `could not find a "${keyPattern}:" block`);

  const body = [];

  for (const line of lines.slice(start + 1)) {
    if (line.trim() === "" || /^\s*#/.test(line)) {
      body.push(line);
      continue;
    }

    if (!new RegExp(`^ {${indent + 1},}\\S`).test(line)) {
      break;
    }

    body.push(line);
  }

  return body.join("\n");
}

// The lines of the top-level block that defines the YAML anchor `name`.
function anchorBlock(source, name) {
  const lines = source.split("\n");
  const start = lines.findIndex((line) => {
    return new RegExp(`^[\\w-]+:\\s*&${name}\\s*$`).test(line);
  });

  assert.notEqual(start, -1, `could not find the anchor &${name}`);

  const body = [];

  for (const line of lines.slice(start + 1)) {
    if (line.trim() === "" || /^\s*#/.test(line)) {
      body.push(line);
      continue;
    }

    if (!/^ +\S/.test(line)) {
      break;
    }

    body.push(line);
  }

  return body.join("\n");
}

/**
 * The trimmed lines of a mapping, with those of each anchor it merges
 * (`<<: *name`) after its own, which win over them: compose.quickstart.yml's
 * ingress takes its settings from x-ingress-env, written by
 * Scripts/Install/GenerateQuickstart.js (#12838).
 */
function mappingLines(source, block) {
  const own = [];
  const merged = [];

  for (const line of block.split("\n")) {
    const merge = line.trim().match(/^<<:\s*\*([\w-]+)$/);

    if (merge) {
      merged.push(...mappingLines(source, anchorBlock(source, merge[1])));
    } else {
      own.push(line.trim());
    }
  }

  return own.concat(merged);
}

// What the ingress service of a compose file sets `variable` to when config.env does not.
function composeDefault(composeFile, variable) {
  const source = readRepositoryFile(composeFile);
  const ingressService = yamlBlock(source, "ingress", 2);
  const environment = yamlBlock(ingressService, "environment", 4);

  const declaration = mappingLines(source, environment).find((line) => {
    return line.startsWith(`${variable}:`);
  });

  assert.ok(
    declaration,
    `${composeFile}: the ingress service does not pass ${variable}, so config.env cannot reach nginx`,
  );

  /*
   * "${VAR:-default}", not a bare "${VAR}": a config.env from before the
   * setting has no such line, and must get the default, not an empty value.
   * Written plain or in double quotes.
   */
  const match = declaration.match(
    new RegExp(`^${variable}:\\s*("?)\\$\\{${variable}:-([^}]*)\\}\\1$`),
  );

  assert.ok(match, `${composeFile}: unexpected declaration: ${declaration}`);

  return match[2];
}

// A value under nginx: in the chart's values.yaml, as written there.
function helmValue(block, key) {
  const nginxValues = yamlBlock(helmValues, "nginx", 0);
  const match = yamlBlock(nginxValues, block, 2).match(
    new RegExp(`^ {4}${key}: (.*)$`, "m"),
  );

  assert.ok(match, `values.yaml has no nginx.${block}.${key}`);

  return match[1];
}

for (const composeFile of COMPOSE_FILES) {
  test(`${composeFile}: the ingress runs the micro-cache unless config.env says false, and the rate limit only when it says true`, () => {
    for (const [variable, value] of Object.entries(DEFAULTS)) {
      assert.equal(composeDefault(composeFile, variable), value, variable);
    }
  });
}

test("config.example.env names each, at the default compose gives it", () => {
  for (const [variable, value] of Object.entries(DEFAULTS)) {
    assert.match(
      exampleEnvironment,
      new RegExp(`^${variable}=${value}$`, "m"),
      variable,
    );
  }
});

test("values.yaml ships the same: the micro-cache on, the rate limit off at 60 requests a second in bursts of 120", () => {
  assert.equal(helmValue("statusPageProxyCache", "enabled"), "true");
  assert.equal(helmValue("edgeRateLimit", "enabled"), "false");
  assert.equal(
    helmValue("edgeRateLimit", "requestsPerSecond"),
    DEFAULTS[REQUESTS_PER_SECOND],
  );
  assert.equal(helmValue("edgeRateLimit", "burst"), DEFAULTS[BURST]);
});

test("the Helm nginx container gets each from values.yaml, quoted", () => {
  for (const variable of Object.keys(DEFAULTS)) {
    const envEntry = helmNginxTemplate.match(
      new RegExp(`- name: ${variable}\\n\\s*value: (.*)\\n`),
    );

    assert.ok(
      envEntry,
      `the nginx Deployment does not set ${variable}, so the chart's value would never reach the container`,
    );
    assert.ok(
      envEntry[1].includes("| quote"),
      `${variable} must be quoted, or it would render as a bare boolean or number: ${envEntry[1]}`,
    );
  }

  assert.ok(helmNginxTemplate.includes("$.Values.nginx.statusPageProxyCache"));
  assert.ok(helmNginxTemplate.includes("$.Values.nginx.edgeRateLimit"));
});

test("values.schema.json declares them, or Helm would refuse values.yaml", () => {
  const nginxSchema = helmValuesSchema.properties.nginx;

  // The nginx block is closed: an undeclared key fails `helm install`.
  assert.equal(nginxSchema.additionalProperties, false);

  assert.deepEqual(nginxSchema.properties.statusPageProxyCache, {
    type: "object",
    properties: {
      enabled: { type: "boolean" },
    },
    additionalProperties: false,
  });
  // The bounds the script takes (below), so Helm refuses what it would not.
  assert.deepEqual(nginxSchema.properties.edgeRateLimit, {
    type: "object",
    properties: {
      enabled: { type: "boolean" },
      requestsPerSecond: { type: "integer", minimum: 1, maximum: 999999 },
      burst: { type: "integer", minimum: 0, maximum: 999999 },
    },
    additionalProperties: false,
  });
});

/*
 * A stock compose install's ingress environment: the defaults its compose
 * file gives the four, the rest as StatusPageMicroCache.test.js starts
 * nginx with.
 */
function installEnvironment(composeFile, overrides = {}) {
  const environment = {
    APP_PORT: "3002",
    HOME_PORT: "1444",
    HOST: "oneuptime.example.com",
    BILLING_ENABLED: "false",
    NGINX_RESOLVER: "127.0.0.11",
    SERVER_APP_HOSTNAME: "app",
    SERVER_HOME_HOSTNAME: "home",
    NGINX_LISTEN_ADDRESS: "",
    NGINX_LISTEN_OPTIONS: "",
    NGINX_IPV6_SUPPORT_FILE: path.join(
      os.tmpdir(),
      `oneuptime-no-ipv6-${process.pid}-absent`,
    ),
  };

  for (const variable of Object.keys(DEFAULTS)) {
    environment[variable] = composeDefault(composeFile, variable);
  }

  return { ...environment, ...overrides };
}

/*
 * The status page API, its cached reads, what is sent to its forms and the
 * public dashboard API, on each of the three servers (12), plus the two
 * plain-HTTP custom-domain CNAME/readiness exception locations on 7849 (2).
 */
const RATE_LIMITED_LOCATIONS = 14;

// The rate and every burst of a rendered config's rate limit.
function rateLimitOf(rendered) {
  const zones = [
    ...rendered.matchAll(
      /^\s*limit_req_zone \$binary_remote_addr zone=edge_public_limit:20m rate=(\S+);$/gm,
    ),
  ];
  const limits = rendered.match(/^\s*limit_req\s.*$/gm) || [];
  const bursts = limits.map((line) => {
    const match = line.match(
      /^\s*limit_req zone=edge_public_limit burst=(\d+) nodelay;$/,
    );

    assert.ok(match, `unexpected limit_req: ${line}`);

    return match[1];
  });

  return {
    rates: zones.map((zone) => {
      return zone[1];
    }),
    bursts: [...new Set(bursts)],
    locations: bursts.length,
  };
}

for (const composeFile of COMPOSE_FILES) {
  test(
    `${composeFile}: a stock install's ingress renders the micro-cache, and no rate limit`,
    { skip: scriptSkipReason },
    () => {
      const rendered = renderTemplate(installEnvironment(composeFile));

      assert.ok(
        rendered.includes("proxy_cache_path /var/cache/nginx/status-page "),
        "the micro-cache's zone is rendered",
      );
      assert.ok(
        rendered.includes("proxy_cache status_page_cache;"),
        "the status page locations use it",
      );
      assert.deepEqual(rateLimitOf(rendered), {
        rates: [],
        bursts: [],
        locations: 0,
      });
    },
  );
}

test(
  "false renders no micro-cache; true renders the rate limit, at 60 requests a second in bursts of 120 in every location it covers",
  { skip: scriptSkipReason },
  () => {
    const off = renderTemplate(
      installEnvironment("docker-compose.base.yml", { [MICRO_CACHE]: "false" }),
    );

    assert.doesNotMatch(
      off,
      /^\s*proxy_cache_path\s+\/var\/cache\/nginx\/status-page\s/m,
    );
    assert.ok(!off.includes("status_page_cache"), "no location uses the zone");
    // The pages' own files keep their disk either way (#12395).
    assert.match(off, /^proxy_cache_path \/var\/cache\/nginx\/static /m);

    const limited = rateLimitOf(
      renderTemplate(
        installEnvironment("docker-compose.base.yml", { [RATE_LIMIT]: "true" }),
      ),
    );

    assert.deepEqual(limited.rates, ["60r/s"]);
    assert.deepEqual(limited.bursts, ["120"]);
    assert.equal(limited.locations, RATE_LIMITED_LOCATIONS);
  },
);

test(
  "the rate limit's rate and burst are the ones an install names",
  { skip: scriptSkipReason },
  () => {
    for (const [requestsPerSecond, burst, rate, renderedBurst] of [
      ["250", "1000", "250r/s", "1000"],
      // As nginx reads a number: leading zeros dropped.
      ["0250", "001", "250r/s", "1"],
      [" 5 ", "1", "5r/s", "1"],
      ["999999", "999999", "999999r/s", "999999"],
    ]) {
      const { rendered, stderr } = renderTemplateWithOutput(
        installEnvironment("docker-compose.base.yml", {
          [RATE_LIMIT]: "true",
          [REQUESTS_PER_SECOND]: requestsPerSecond,
          [BURST]: burst,
        }),
      );

      assert.deepEqual(
        rateLimitOf(rendered),
        {
          rates: [rate],
          bursts: [renderedBurst],
          locations: RATE_LIMITED_LOCATIONS,
        },
        `${requestsPerSecond} / ${burst}`,
      );
      assert.doesNotMatch(stderr, /WARNING/);
    }
  },
);

test(
  "a rate or burst nginx could not run keeps 60 and 120, and the ingress's log says so, rather than stop the ingress from starting",
  { skip: scriptSkipReason },
  () => {
    for (const [requestsPerSecond, burst] of [
      ["0", "-1"],
      ["60r/s", "1.5"],
      ["fast", "lots"],
      ["1000000", "1000000"],
    ]) {
      const { rendered, stderr } = renderTemplateWithOutput(
        installEnvironment("docker-compose.base.yml", {
          [RATE_LIMIT]: "true",
          [REQUESTS_PER_SECOND]: requestsPerSecond,
          [BURST]: burst,
        }),
      );

      assert.deepEqual(rateLimitOf(rendered), {
        rates: ["60r/s"],
        bursts: ["120"],
        locations: RATE_LIMITED_LOCATIONS,
      });
      assert.ok(
        stderr.includes(
          `WARNING: ${REQUESTS_PER_SECOND} is "${requestsPerSecond}", which is not a whole number from 1 to 999999, so it stays 60.`,
        ),
        stderr,
      );
      assert.ok(
        stderr.includes(
          `WARNING: ${BURST} is "${burst}", which is not a whole number from 1 to 999999, so it stays 120.`,
        ),
        stderr,
      );
    }
  },
);

test(
  "a burst of 0, which nginx refuses, keeps 120 and the ingress's log names the setting, rather than stop the ingress from starting",
  { skip: scriptSkipReason },
  () => {
    for (const burst of ["0", "000"]) {
      const { rendered, stderr } = renderTemplateWithOutput(
        installEnvironment("docker-compose.base.yml", {
          [RATE_LIMIT]: "true",
          [BURST]: burst,
        }),
      );

      assert.deepEqual(rateLimitOf(rendered), {
        rates: ["60r/s"],
        bursts: ["120"],
        locations: RATE_LIMITED_LOCATIONS,
      });
      assert.ok(
        stderr.includes(
          `WARNING: ${BURST} is "${burst}", which is not a whole number from 1 to 999999, so it stays 120.`,
        ),
        stderr,
      );
      assert.doesNotMatch(stderr, new RegExp(`WARNING: ${REQUESTS_PER_SECOND}`));
    }
  },
);

test(
  "unset or empty, as a deployment of its own may leave them, they are 60 and 120 without a warning",
  { skip: scriptSkipReason },
  () => {
    for (const value of [undefined, ""]) {
      const environment = installEnvironment("docker-compose.base.yml", {
        [RATE_LIMIT]: "true",
        [REQUESTS_PER_SECOND]: value,
        [BURST]: value,
      });

      if (value === undefined) {
        delete environment[REQUESTS_PER_SECOND];
        delete environment[BURST];
      }

      const { rendered, stderr } = renderTemplateWithOutput(environment);

      assert.deepEqual(rateLimitOf(rendered), {
        rates: ["60r/s"],
        bursts: ["120"],
        locations: RATE_LIMITED_LOCATIONS,
      });
      assert.doesNotMatch(stderr, /WARNING/);
    }
  },
);

// A visitor's GET of `address` on a status page's own domain: the status nginx answered with.
function statusOf(port, address) {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        path: address,
        headers: { Host: "status.acme.example" },
      },
      (response) => {
        response.resume();
        response.on("end", () => {
          resolve(response.statusCode);
        });
      },
    );

    request.on("error", reject);
    request.end();
  });
}

test(
  "a real nginx holds a visitor to the rate and burst an install names, and answers 429 past them",
  { skip: nginxSkipReason, timeout: 30000 },
  async () => {
    // Nothing listens on the app's port: what nginx lets through is its 502.
    const [closedPort] = await reservePorts(1);
    const nginx = await startNginx(
      installEnvironment("docker-compose.base.yml", {
        APP_PORT: String(closedPort),
        NGINX_RESOLVER: "127.0.0.1",
        SERVER_APP_HOSTNAME: "127.0.0.1",
        SERVER_HOME_HOSTNAME: "127.0.0.1",
        [RATE_LIMIT]: "true",
        [REQUESTS_PER_SECOND]: "1",
        [BURST]: "2",
      }),
    );

    try {
      const statuses = [];

      // One request a second, and two more at once: the fourth at once is one too many.
      for (let visit = 0; visit < 4; visit++) {
        statuses.push(
          await statusOf(nginx.port, "/status-page-api/master-page/limited"),
        );
      }

      assert.deepEqual(statuses, [502, 502, 502, 429]);

      // The public dashboard API is held to the same limit, per address.
      assert.equal(
        await statusOf(nginx.port, "/public-dashboard-api/overview/limited"),
        429,
      );
    } finally {
      await nginx.stop();
    }
  },
);
