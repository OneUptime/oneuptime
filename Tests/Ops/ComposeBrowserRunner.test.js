"use strict";

/**
 * The browsers of synthetic monitors start with the stack (#16934).
 *
 * Up to 18.7 the probe's own image had Chromium and Firefox, so a synthetic
 * monitor worked on every Docker Compose install. The Rust probe has none: it
 * hands each check to browser-runner, which Compose started only with
 * COMPOSE_PROFILES=browser-synthetics. No update turned that on, so after
 * `npm run update` nothing ran the checks, and the monitors kept their last
 * status: green. These hold the runner to the stack npm start and the
 * quickstart run, for a config.env of the last Node release too, and hold
 * what it is given to what the probe's browsers had.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  REPO_ROOT,
  hasDockerCompose,
  readCompose,
  renderCompose,
  trackedComposeFiles,
} = require("./Utils/ComposePorts");
const { servicesToStart } = require("../../Scripts/Install/Preflight");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { mergeConfig } = require("../../Scripts/Install/Update");

const RUNNER = "browser-runner";
const FULL_INSTALL = "docker-compose.yml";
const QUICKSTART = "compose.quickstart.yml";
// The profile that started the runner in the first releases of the Rust probe.
const OLD_PROFILE = "browser-synthetics";

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

/*
 * The settings of a config.env that `release` shipped, once `npm run update`
 * merged this release's config.example.env into it.
 */
function updatedFrom(release) {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "browser-runner-"));
  const configPath = path.join(cwd, "config.env");

  try {
    fs.copyFileSync(
      path.join(REPO_ROOT, "Tests/Ops/Fixtures", `config.env.${release}`),
      configPath,
    );
    fs.copyFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      path.join(cwd, "config.example.env"),
    );
    mergeConfig({ cwd, release: "18.8.0", log: () => {} });

    return Object.fromEntries(
      readSettings(fs.readFileSync(configPath, "utf8")),
    );
  } finally {
    fs.rmSync(cwd, { recursive: true, force: true });
  }
}

describe("the browser runner of the bundled probe", () => {
  test.each([FULL_INSTALL, QUICKSTART])(
    "%s starts it with no profile",
    (file) => {
      const { services } = readCompose(file);

      expect(services[RUNNER].profiles).toBeUndefined();
      // The release's image, as the probe's beside it.
      expect(services[RUNNER].image).toBe(
        services["probe-1"].image.replace(
          "oneuptime/probe:",
          `oneuptime/${RUNNER}:`,
        ),
      );
    },
  );

  test("no compose file keeps the profile that used to start it", () => {
    const withProfile = trackedComposeFiles().filter((file) => {
      return fs
        .readFileSync(path.join(REPO_ROOT, file), "utf8")
        .includes(OLD_PROFILE);
    });

    expect(withProfile).toEqual([]);
  });

  /*
   * In the probe's network namespace, a restart of the probe - a crash, or
   * `docker compose restart probe-1` - left the runner in the old one, where
   * nothing reaches it, until someone restarted it too.
   */
  test("the quickstart's has a network of its own, on which the probe reaches it by name, and publishes no port", () => {
    const { services } = readCompose(QUICKSTART);
    const probe = services["probe-1"];
    const runner = services[RUNNER];

    expect(runner.network_mode).toBeUndefined();
    expect(runner.networks).toEqual(probe.networks);
    expect(runner.ports).toBeUndefined();
    expect(probe.environment.PROBE_BROWSER_RUNNER_URL).toBe(
      `http://${RUNNER}:${runner.environment.PORT}`,
    );
  });

  test("the full install's listens on 127.0.0.1 alone, where the probe asks it", () => {
    const { services } = readCompose("docker-compose.base.yml");
    const runner = services[RUNNER];

    expect(runner.network_mode).toBe(services["probe-1"].network_mode);
    expect(runner.environment.BIND_HOST).toBe("127.0.0.1");
    expect(services["probe-1"].environment.PROBE_BROWSER_RUNNER_URL).toBe(
      `http://127.0.0.1:${runner.environment.PORT}`,
    );
  });
});

describeWithCompose("rendered by Docker Compose", () => {
  // [what the stack is, its files, the settings on top of the updated config.env].
  const STACKS = [
    ["the stock stack", [FULL_INSTALL], {}],
    [
      "the low-RAM overlay",
      [FULL_INSTALL, "docker-compose.low-ram.yml"],
      { ONEUPTIME_COMPOSE_OVERLAY: "low-ram" },
    ],
    [
      "the scale overlay",
      [FULL_INSTALL, "docker-compose.scale.yml"],
      { COMPOSE_PROFILES: "worker" },
    ],
    [
      "a config.env that still names the old profile",
      [FULL_INSTALL],
      { COMPOSE_PROFILES: OLD_PROFILE },
    ],
  ];

  test.each(STACKS)(
    "npm run update from 18.7.6 starts it with %s",
    (_name, files, extra) => {
      const settings = Object.assign(updatedFrom("18.7.6"), extra);
      const config = renderCompose(files, settings);

      expect(servicesToStart(config, "")).toEqual(
        expect.arrayContaining(["probe-1", RUNNER]),
      );
      // The key the runner writes is where the probe reads it.
      expect(
        config.services[RUNNER].environment.PROBE_BROWSER_RUNNER_KEY_FILE,
      ).toBe(
        config.services["probe-1"].environment.PROBE_BROWSER_RUNNER_KEY_FILE,
      );
    },
  );

  test("the quickstart starts it with an empty .env", () => {
    const config = renderCompose([QUICKSTART], {});

    expect(servicesToStart(config, "")).toEqual(
      expect.arrayContaining(["probe-1", RUNNER]),
    );
  });

  test("GLOBAL_PROBE_1_BROWSER_RUNNER_PORT moves the runner and the address the probe asks it at", () => {
    const { services } = renderCompose([FULL_INSTALL], {
      GLOBAL_PROBE_1_BROWSER_RUNNER_PORT: "4110",
    });

    expect(services[RUNNER].environment.PORT).toBe("4110");
    expect(services["probe-1"].environment.PROBE_BROWSER_RUNNER_URL).toBe(
      "http://127.0.0.1:4110",
    );
  });
});
