"use strict";

/**
 * The worker and telemetry writer tiers start their own App role, in Docker
 * Compose's scale overlay and in the Helm chart alike (#12135).
 *
 * Every tier runs the App image, and APP_ROLE says which feature sets a
 * process starts (packages/App/Utils/AppRole.ts). Neither tier set one, so
 * each started all twelve: the API's routes, MCP's tools for every model,
 * the frontends, the docs, and the telemetry routes with their gRPC and
 * MQTT listeners - none of which anything reaches on them. Measured on
 * release 18.3.0, a worker started that way took 21 to 23 s to be ready and
 * used 574 MiB at rest; with the worker's three feature sets alone, 14 to
 * 17 s and 542 MiB. A telemetry writer took 17 to 19 s and used 528 MiB;
 * with its role, 13 to 14 s and 507 MiB.
 *
 * So the overlay's worker and telemetry-writer services set APP_ROLE to
 * worker and telemetry-writer, unless config.env's WORKER_APP_ROLE and
 * TELEMETRY_WRITER_APP_ROLE say otherwise ("all" starts everything again),
 * and the chart's worker and telemetry writer pods do the same, unless
 * worker.role and telemetryWriter.role say otherwise. Both name only roles
 * the App knows: one it does not know starts every feature set, as if
 * there were no role at all.
 *
 * Read from `docker compose config` where the Docker CLI is installed (the
 * Ops Config Test workflow has it), and from the files themselves elsewhere.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  REPO_ROOT,
  configExampleSettings,
  hasDockerCompose,
  readCompose,
} = require("./Utils/ComposePorts");

const SCALE = "docker-compose.scale.yml";
const SCALE_STACK = ["docker-compose.yml", SCALE];
const PROFILES = ["worker", "critical-worker", "telemetry-writer"];
const TIERS = [
  {
    service: "worker",
    variable: "WORKER_APP_ROLE",
    role: "worker",
    values: "worker",
    template: "worker.yaml",
  },
  {
    service: "telemetry-writer",
    variable: "TELEMETRY_WRITER_APP_ROLE",
    role: "telemetry-writer",
    values: "telemetryWriter",
    template: "telemetry-writer.yaml",
  },
];
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const DOCS_ROOT = path.join(
  REPO_ROOT,
  "packages",
  "App",
  "FeatureSet",
  "Docs",
  "Content",
);

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

function readText(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

// The specialized App roles rust/crates/ou-config/src/lib.rs defines in AppRole::as_str
// (excluding "all" and standalone Rust binary roles "api", "home", "probe").
const NON_SCALE_TIER_ROLES = new Set(["all", "api", "home", "probe"]);
function appRoles() {
  const source = readText("rust/crates/ou-config/src/lib.rs");
  const start = source.indexOf("pub fn as_str(self) -> &'static str");
  expect(start).toBeGreaterThanOrEqual(0);
  const body = source.slice(
    source.indexOf("match self {", start),
    source.indexOf("\n    }", start),
  );
  return Array.from(body.matchAll(/Self::\w+\s*=>\s*"([a-z-]+)"/g))
    .map((match) => {
      return match[1];
    })
    .filter((role) => {
      return !NON_SCALE_TIER_ROLES.has(role);
    });
}

// `docker compose config` of the scale stack with these profiles on.
function renderScaleStack(extraEnv) {
  const env = Object.assign(
    { PATH: process.env.PATH, HOME: process.env.HOME || "" },
    Object.fromEntries(configExampleSettings()),
    extraEnv || {},
  );
  const args = ["compose", "--project-directory", REPO_ROOT];

  for (const file of SCALE_STACK) {
    args.push("-f", path.join(REPO_ROOT, file));
  }
  for (const profile of PROFILES) {
    args.push("--profile", profile);
  }
  args.push("config", "--format", "json");

  const result = spawnSync("docker", args, {
    cwd: REPO_ROOT,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });

  if (result.status !== 0) {
    throw new Error(
      `docker compose config failed (${result.status}): ${result.stderr}`,
    );
  }

  return JSON.parse(result.stdout);
}

describe("the App roles the tiers start", () => {
  test("the App knows the worker and telemetry-writer roles", () => {
    expect(appRoles().sort()).toEqual([
      // The critical queues' own workers (#12914).
      "critical-worker",
      "ingest",
      "status-page",
      "telemetry-writer",
      "worker",
    ]);
  });
});

describe("docker-compose.scale.yml", () => {
  const scale = readCompose(SCALE);
  const header = readText(SCALE).split("\nservices:")[0];

  test.each(TIERS)(
    "$service starts the $role role, unless $variable says otherwise",
    ({ service, variable, role }) => {
      expect(scale.services[service].environment.APP_ROLE).toBe(
        `\${${variable}:-${role}}`,
      );
      expect(scale.services[service].environment.ENABLED_FEATURES).toBe(
        undefined,
      );
      expect(appRoles()).toContain(role);
    },
  );

  test("critical-worker starts the critical-worker role, on the critical queues alone (#12914)", () => {
    const environment = scale.services["critical-worker"].environment;

    expect(environment.APP_ROLE).toBe("critical-worker");
    expect(environment.WORKER_QUEUES).toBe("critical");
    expect(environment.ENABLED_FEATURES).toBe(undefined);
    expect(appRoles()).toContain("critical-worker");
    expect(header).toContain("APP_ROLE=critical-worker");
  });

  test("its header says what each tier starts, and how to start everything", () => {
    for (const { variable, role } of TIERS) {
      expect(header).toContain(`APP_ROLE=${role}`);
      expect(header).toContain(`${variable}=all`);
    }
  });

  test("the App container keeps starting every feature set", () => {
    for (const file of ["docker-compose.yml", "docker-compose.base.yml"]) {
      const compose = readCompose(file);
      const environment = (compose.services.app || {}).environment || {};

      expect({ file, role: environment.APP_ROLE }).toEqual({
        file,
        role: undefined,
      });
    }
    expect(readText("config.example.env")).not.toMatch(/^APP_ROLE=/m);
  });
});

describeWithCompose("docker compose config of the scale stack", () => {
  test("starts each tier's role, and none on the App container", () => {
    const rendered = renderScaleStack();

    expect(rendered.services.worker.environment.APP_ROLE).toBe("worker");
    expect(rendered.services["critical-worker"].environment.APP_ROLE).toBe(
      "critical-worker",
    );
    expect(rendered.services["telemetry-writer"].environment.APP_ROLE).toBe(
      "telemetry-writer",
    );
    expect(rendered.services.app.environment.APP_ROLE).toBe(undefined);
  });

  test.each(TIERS)(
    "$variable=all starts every feature set on $service again",
    ({ service, variable }) => {
      const rendered = renderScaleStack({ [variable]: "all" });

      expect(rendered.services[service].environment.APP_ROLE).toBe("all");
    },
  );

  test.each(TIERS)(
    "an empty $variable, as a config.env could have it, starts the $role role",
    ({ service, variable, role }) => {
      const rendered = renderScaleStack({ [variable]: "" });

      expect(rendered.services[service].environment.APP_ROLE).toBe(role);
    },
  );
});

describe("the Helm chart", () => {
  const values = readCompose("HelmChart/Public/oneuptime/values.yaml");
  const schema = JSON.parse(
    fs.readFileSync(path.join(CHART, "values.schema.json"), "utf8"),
  );

  test.each(TIERS)(
    "$values.role is $role, and the template falls back to it",
    ({ values: key, role, template }) => {
      expect(values[key].role).toBe(role);
      expect(values[key].enabledFeatures).toBe("");

      const source = fs.readFileSync(
        path.join(CHART, "templates", template),
        "utf8",
      );

      expect(source).toContain(
        `- name: APP_ROLE\n              value: {{ $.Values.${key}.role | default "${role}" | quote }}`,
      );
      expect(source).toContain(`{{- if $.Values.${key}.enabledFeatures }}`);
    },
  );

  test("the critical worker pods start the critical-worker role, on the critical queues alone (#12914)", () => {
    const source = fs.readFileSync(
      path.join(CHART, "templates", "critical-worker.yaml"),
      "utf8",
    );

    expect(source).toContain(
      '- name: APP_ROLE\n              value: "critical-worker"',
    );
    expect(source).toContain(
      '- name: WORKER_QUEUES\n              value: "critical"',
    );
    expect(appRoles()).toContain("critical-worker");
  });

  test("its schema takes every role the App knows, and no other", () => {
    const expected = ["", "all", ...appRoles(), null].map(String).sort();

    for (const key of ["app", "ingest", "worker", "telemetryWriter"]) {
      const role = schema.properties[key].properties.role;

      expect({ key, roles: role.enum.map(String).sort() }).toEqual({
        key,
        roles: expected,
      });
      expect(schema.properties[key].properties.enabledFeatures).toEqual({
        type: ["string", "null"],
      });
    }
  });
});

describe("the Docker Compose guide", () => {
  test("says in every language what the tiers start, and how to start everything", () => {
    for (const language of fs.readdirSync(DOCS_ROOT).sort()) {
      const page = fs.readFileSync(
        path.join(DOCS_ROOT, language, "installation", "docker-compose.md"),
        "utf8",
      );

      for (const text of [
        "`APP_ROLE=worker`",
        "`APP_ROLE=telemetry-writer`",
        "`WORKER_APP_ROLE=all`",
        "`TELEMETRY_WRITER_APP_ROLE=all`",
        "`config.env`",
      ]) {
        expect({ language, text, found: page.includes(text) }).toEqual({
          language,
          text,
          found: true,
        });
      }
    }
  });
});
