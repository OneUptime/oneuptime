"use strict";

/**
 * OneUptime Cloud's settings, and those for developing and testing
 * OneUptime, are not a self-hoster's (#12851): billing, plans, watched table
 * prices, analytics, the cloud marketplaces, the end-to-end tests' accounts
 * and the migration scripts' database. config.example.env, which npm start
 * copies to config.env, leaves them out; config.cloud.example.env holds
 * them, made from the list of settings (the groups it marks Cloud,
 * packages/Common/Server/Config/Settings.ts) by npm run generate-settings.
 *
 * Docker Compose gives each one the value a new install ran with when
 * config.example.env still held it, so a new config.env renders without a
 * warning and runs as before; a config.env made from an older template
 * still holds them and renders the same containers. Cloud's tooling and CI
 * add the file to config.env (Tests/Scripts/enable-billing-env-var.sh)
 * before turning billing on.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { hasDockerCompose } = require("./Utils/ComposePorts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const TEMPLATE = "config.example.env";
const CLOUD_TEMPLATE = "config.cloud.example.env";
const FIXTURE = "Tests/Ops/Fixtures/config.env.14.0.108";
const COMPOSE_FILES = [
  "docker-compose.base.yml",
  "docker-compose.yml",
  "docker-compose.scale.yml",
  "docker-compose.low-ram.yml",
];
// What a self-hoster's config.env never needs: Cloud's billing, plans and marketplaces, and the tests'.
const CLOUD_NAME =
  /^(SUBSCRIPTION_PLAN_|BILLING_|WATCHED_TABLE|E2E_)|MARKETPLACE/;

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

const REGISTRY = JSON.parse(read("Scripts/Install/SettingRegistry.json"));
const CLOUD_SETTINGS = REGISTRY.settings.filter((setting) => {
  return setting.template === "cloud";
});

/*
 * What Compose gives a setting config.env does not set: its value when
 * config.example.env still held it, so a new install runs as it did. A
 * plan's placeholder is one of them: it means something only with billing
 * on, and compose.quickstart.yml has always given it.
 */
function composeDefaultOf(setting) {
  return setting.templateValue;
}

describe("config.example.env leaves OneUptime Cloud's settings and the tests' out", () => {
  test("the list marks the Cloud groups' settings for config.cloud.example.env", () => {
    const names = CLOUD_SETTINGS.map((setting) => {
      return setting.name;
    });

    expect(names).toEqual(
      expect.arrayContaining([
        "BILLING_ENABLED",
        "SUBSCRIPTION_PLAN_BASIC",
        "WATCHED_TABLE_STRIPE_PRICE_ID",
        "AWS_MARKETPLACE_ACCESS_KEY_ID",
        "E2E_TEST_IS_USER_REGISTERED",
      ]),
    );
  });

  test("a config.env made from config.example.env holds no billing, plan, watched table, marketplace or test setting", () => {
    const names = [...readSettings(read(TEMPLATE)).keys()];

    expect(
      names.filter((name) => {
        return CLOUD_NAME.test(name);
      }),
    ).toEqual([]);

    for (const setting of CLOUD_SETTINGS) {
      expect({
        name: setting.name,
        inTemplate: names.includes(setting.name),
      }).toEqual({ name: setting.name, inTemplate: false });
    }
  });

  test("config.cloud.example.env holds each, as config.example.env shipped it", () => {
    const cloud = readSettings(read(CLOUD_TEMPLATE));

    for (const setting of CLOUD_SETTINGS) {
      expect({ name: setting.name, value: cloud.get(setting.name) }).toEqual({
        name: setting.name,
        value: readSettings(`${setting.name}=${setting.templateValue}\n`).get(
          setting.name,
        ),
      });
    }

    expect(cloud.get("BILLING_ENABLED")).toBe("false");
    expect(cloud.get("SUBSCRIPTION_PLAN_BASIC")).toBe(
      "Basic,priceMonthlyId,priceYearlyId,0,0,1,0",
    );
    expect(cloud.get("WATCHED_TABLE_PRICE_IN_USD")).toBe("1");
  });

  test("each one Docker Compose reads has a default there: the value a new install ran with", () => {
    const compose = COMPOSE_FILES.map(read).join("\n");
    const wrong = [];

    for (const setting of CLOUD_SETTINGS) {
      const reads = [
        ...compose.matchAll(
          new RegExp(`\\$\\{${setting.name}((?::?-)[^}]*)?\\}`, "g"),
        ),
      ];

      for (const match of reads) {
        const expected = `\${${setting.name}:-${composeDefaultOf(setting)}}`;

        if (match[0] !== expected) {
          wrong.push(`${match[0]} (expected ${expected})`);
        }
      }
    }

    expect(wrong).toEqual([]);
    expect(compose).toContain("BILLING_ENABLED: ${BILLING_ENABLED:-false}");
    expect(compose).toContain(
      "SUBSCRIPTION_PLAN_BASIC: ${SUBSCRIPTION_PLAN_BASIC:-Basic,priceMonthlyId,priceYearlyId,0,0,1,0}",
    );
  });
});

describe("Cloud's tooling adds them before turning billing on", () => {
  function runEnableBilling(configEnv) {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-enable-billing-"),
    );

    try {
      fs.writeFileSync(path.join(directory, "config.env"), configEnv);
      fs.copyFileSync(
        path.join(REPO_ROOT, CLOUD_TEMPLATE),
        path.join(directory, CLOUD_TEMPLATE),
      );

      const result = spawnSync(
        "bash",
        [path.join(REPO_ROOT, "Tests", "Scripts", "enable-billing-env-var.sh")],
        { cwd: directory, encoding: "utf8" },
      );

      expect({ status: result.status, stderr: result.stderr }).toEqual({
        status: 0,
        stderr: "",
      });

      return fs.readFileSync(path.join(directory, "config.env"), "utf8");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  }

  test("a config.env from config.example.env gets every Cloud setting, with billing on and Google Tag Manager off", () => {
    const merged = runEnableBilling(read(TEMPLATE));
    const settings = readSettings(merged);

    for (const setting of CLOUD_SETTINGS) {
      expect({ name: setting.name, added: settings.has(setting.name) }).toEqual(
        { name: setting.name, added: true },
      );
    }

    expect(settings.get("BILLING_ENABLED")).toBe("true");
    expect(settings.get("GOOGLE_TAG_MANAGER_ENABLED")).toBe("false");
    // What config.env had stays as it was, first.
    expect(merged.startsWith(read(TEMPLATE))).toBe(true);
  });

  test("a setting config.env already has keeps its value, and is not added twice", () => {
    const merged = runEnableBilling(
      `HOST=oneuptime.acme.org\nBILLING_ENABLED=false\nBILLING_PUBLIC_KEY=pk_test_kept\n`,
    );
    const lines = merged.split("\n");

    expect(
      lines.filter((line) => {
        return line.startsWith("BILLING_PUBLIC_KEY=");
      }),
    ).toEqual(["BILLING_PUBLIC_KEY=pk_test_kept"]);
    expect(
      lines.filter((line) => {
        return line.startsWith("BILLING_ENABLED=");
      }),
    ).toEqual(["BILLING_ENABLED=true"]);
    expect(readSettings(merged).get("SUBSCRIPTION_PLAN_GROWTH")).toBe(
      "Growth,priceMonthlyId,priceYearlyId,0,0,2,14",
    );
  });
});

const REQUIRE_DOCKER = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeWithCompose =
  REQUIRE_DOCKER || hasDockerCompose() ? describe : describe.skip;

describeWithCompose("as Compose renders them", () => {
  // `docker compose config` of the default stack, with a config.env as the whole environment.
  function render(configEnv) {
    const env = Object.assign(
      { PATH: process.env.PATH, HOME: process.env.HOME || "" },
      Object.fromEntries(readSettings(configEnv)),
    );
    const result = spawnSync(
      "docker",
      [
        "compose",
        "--project-directory",
        REPO_ROOT,
        "-f",
        path.join(REPO_ROOT, "docker-compose.yml"),
        "config",
        "--format",
        "json",
      ],
      { cwd: REPO_ROOT, env, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );

    return {
      status: result.status,
      stderr: result.stderr || "",
      config: result.status === 0 ? JSON.parse(result.stdout) : null,
    };
  }

  // Each container, with the names of its environment and its image's name.
  function containersOf(config) {
    return Object.keys(config.services)
      .sort()
      .map((name) => {
        const service = config.services[name];

        return {
          name: name,
          image: String(service.image || "").split(":")[0],
          environment: Object.keys(service.environment || {}).sort(),
        };
      });
  }

  test("a config.env made from config.example.env renders without a warning", () => {
    const rendered = render(read(TEMPLATE));

    expect({ status: rendered.status, stderr: rendered.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    // Billing is off, and the App still gets each setting.
    expect(rendered.config.services.app.environment.BILLING_ENABLED).toBe(
      "false",
    );
  });

  test("the config.env 14.0.108 shipped renders the same containers", () => {
    const now = render(read(TEMPLATE));
    const then = render(read(FIXTURE));

    expect(then.status).toBe(0);
    expect(containersOf(then.config)).toEqual(containersOf(now.config));
  });
});
