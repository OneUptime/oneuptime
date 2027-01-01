"use strict";

/**
 * Install/Probe/install.sh, run for real in a scratch folder with `docker` and
 * `curl` replaced by stubs (#16934).
 *
 * Up to 18.7 the probe's own image had Chromium and Firefox. Since 18.8 they
 * run in the oneuptime/browser-runner image, so the script starts one beside
 * the probe. Someone who installed a probe before 18.8 gets it by running the
 * script again with the probe's ID and key, so that must not turn the probe's
 * other settings back to their defaults: a probe that may no longer reach
 * private addresses says every internal site is down.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");
const { hasDockerCompose } = require("./Utils/ComposePorts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const INSTALL = path.join(REPO_ROOT, "Install", "Probe", "install.sh");

const GIVEN = {
  ONEUPTIME_URL: "https://oneuptime.example.com",
  PROBE_ID: "00000000-0000-0000-0000-000000000001",
  PROBE_KEY: "a-key",
};

const scratchFolders = [];

afterAll(() => {
  for (const folder of scratchFolders) {
    fs.rmSync(folder, { recursive: true, force: true });
  }
});

function writeStub(folder, name, text) {
  const file = path.join(folder, name);
  fs.writeFileSync(file, text);
  fs.chmodSync(file, 0o755);
}

/*
 * A folder with stubs: `docker` succeeds and records how it was called, and
 * `curl` answers /api/version as a OneUptime of 18.8.0 does.
 */
function machine() {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "probe-install-"));
  const bin = path.join(folder, "bin");
  const calls = path.join(folder, "docker-calls");

  scratchFolders.push(folder);
  fs.mkdirSync(bin);
  writeStub(bin, "docker", `#!/bin/sh\necho "$*" >> "${calls}"\n`);
  writeStub(bin, "curl", `#!/bin/sh\necho '{"version":"18.8.0"}'\n`);

  return {
    probe: path.join(folder, "oneuptime-probe"),
    dockerCalls: () => {
      return fs.readFileSync(calls, "utf8").trim().split("\n");
    },
    install: (extra = {}) => {
      const result = spawnSync("bash", [INSTALL], {
        cwd: folder,
        encoding: "utf8",
        env: {
          HOME: folder,
          PATH: `${bin}:/usr/local/bin:/usr/bin:/bin`,
          ...GIVEN,
          ...extra,
        },
      });

      expect({ status: result.status, stderr: result.stderr }).toEqual({
        status: 0,
        stderr: "",
      });
    },
  };
}

function settingsOf(probe) {
  return Object.fromEntries(
    fs
      .readFileSync(path.join(probe, ".env"), "utf8")
      .split("\n")
      .filter((line) => {
        return line.includes("=");
      })
      .map((line) => {
        return [
          line.slice(0, line.indexOf("=")),
          line.slice(line.indexOf("=") + 1),
        ];
      }),
  );
}

function composeOf(probe) {
  return yaml.load(
    fs.readFileSync(path.join(probe, "docker-compose.yml"), "utf8"),
  );
}

describe("the custom probe's install script", () => {
  test("starts a browser runner of the probe's release beside it, with the key the probe reads", () => {
    const { probe, install, dockerCalls } = machine();

    install();

    const { services, volumes } = composeOf(probe);
    const runner = services["browser-runner"];
    const custom = services["oneuptime-probe"];
    const [keyVolume, keyFolder] = runner.volumes[0].split(":");

    expect(settingsOf(probe)).toEqual({
      ...GIVEN,
      PROBE_IMAGE_TAG: "18.8.0",
      PROBE_ALLOW_PRIVATE_NETWORK_MONITORS: "false",
      PROBE_SYSLOG_RECEIVER_ENABLED: "false",
      PROBE_NETFLOW_RECEIVER_ENABLED: "false",
      PROBE_BROWSER_RUNNER_PORT: "4100",
    });
    expect(runner.image).toBe(
      custom.image.replace("oneuptime/probe:", "oneuptime/browser-runner:"),
    );
    expect(custom.environment.PROBE_BROWSER_RUNNER_URL).toBe(
      `http://127.0.0.1:${runner.environment.PORT}`,
    );
    expect(volumes).toHaveProperty(keyVolume);
    expect(custom.volumes).toEqual([`${keyVolume}:${keyFolder}:ro`]);
    expect(custom.environment.PROBE_BROWSER_RUNNER_KEY_FILE).toBe(
      `${keyFolder}/key`,
    );
    // The key is a 0600 file, and the probe's image runs as this user.
    expect(runner.user).toBe("65532:65532");
    expect(dockerCalls().slice(-2)).toEqual(["compose pull", "compose up -d"]);
  });

  test("the probe keeps the two capabilities that its pings and receivers use, on Docker before 26 too", () => {
    const { probe, install } = machine();

    install();

    const { services } = composeOf(probe);
    const custom = services["oneuptime-probe"];

    expect(custom.cap_drop).toEqual(["ALL"]);
    expect(custom.cap_add).toEqual(["NET_RAW", "NET_BIND_SERVICE"]);
    // Docker before 26 gives a user other than root neither of them with
    // no-new-privileges, and the probe cannot ping (rust/Dockerfile.probe).
    expect(custom.security_opt ?? []).not.toContain("no-new-privileges:true");
    expect(custom.security_opt ?? []).not.toContain("no-new-privileges=true");
    // The browser runner uses no capability.
    expect(services["browser-runner"].security_opt).toContain(
      "no-new-privileges=true",
    );
  });

  test("the browser runner is given the probe's proxy and not its key", () => {
    const { probe, install } = machine();

    install();

    const { environment, env_file: envFile } =
      composeOf(probe).services["browser-runner"];

    expect(envFile).toBeUndefined();
    expect(environment).toEqual({
      PORT: "${PROBE_BROWSER_RUNNER_PORT:-4100}",
      // Whether its browsers may open private addresses, as the probe may.
      PROBE_ALLOW_PRIVATE_NETWORK_MONITORS:
        "${PROBE_ALLOW_PRIVATE_NETWORK_MONITORS:-false}",
      HTTP_PROXY_URL: "${HTTP_PROXY_URL:-}",
      HTTPS_PROXY_URL: "${HTTPS_PROXY_URL:-}",
      NO_PROXY: "${NO_PROXY:-}",
    });
  });

  test("run again with the ID and key alone, it adds the browser runner to a probe of 18.7 and keeps the probe's settings", () => {
    const { probe, install } = machine();

    fs.mkdirSync(probe);
    fs.writeFileSync(
      path.join(probe, ".env"),
      [
        "ONEUPTIME_URL=https://old.example.com",
        `PROBE_ID=${GIVEN.PROBE_ID}`,
        "PROBE_KEY=an-older-key",
        "PROBE_IMAGE_TAG=18.7.6",
        "PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true",
        "PROBE_SYSLOG_RECEIVER_ENABLED=true",
        "PROBE_NETFLOW_RECEIVER_ENABLED=false",
        "# The way out of our network.",
        "HTTPS_PROXY_URL=http://proxy.example.com:3128",
        "",
      ].join("\n"),
    );

    install({ PROBE_BROWSER_RUNNER_PORT: "4101" });
    // And a third time, as a later release's instructions may ask for.
    install();

    expect(composeOf(probe).services).toHaveProperty("browser-runner");
    expect(settingsOf(probe)).toEqual({
      ...GIVEN,
      PROBE_IMAGE_TAG: "18.8.0",
      PROBE_ALLOW_PRIVATE_NETWORK_MONITORS: "true",
      PROBE_SYSLOG_RECEIVER_ENABLED: "true",
      PROBE_NETFLOW_RECEIVER_ENABLED: "false",
      PROBE_BROWSER_RUNNER_PORT: "4101",
      HTTPS_PROXY_URL: "http://proxy.example.com:3128",
    });

    const lines = fs.readFileSync(path.join(probe, ".env"), "utf8").split("\n");

    expect(
      lines.filter((line) => {
        return line.startsWith("HTTPS_PROXY_URL=") || line.startsWith("#");
      }),
    ).toHaveLength(2);
  });

  (hasDockerCompose() ? test : test.skip)(
    "Docker Compose reads what it wrote, with the port and the proxy of .env",
    () => {
      const { probe, install } = machine();

      install({ PROBE_BROWSER_RUNNER_PORT: "4101" });
      fs.appendFileSync(
        path.join(probe, ".env"),
        "HTTPS_PROXY_URL=http://proxy.example.com:3128\n",
      );

      const result = spawnSync(
        "docker",
        ["compose", "config", "--format", "json"],
        {
          cwd: probe,
          encoding: "utf8",
          env: { HOME: process.env.HOME, PATH: process.env.PATH },
        },
      );

      expect({ status: result.status, stderr: result.stderr }).toEqual({
        status: 0,
        stderr: "",
      });

      const { services } = JSON.parse(result.stdout);
      const runner = services["browser-runner"].environment;

      expect(runner.PORT).toBe("4101");
      expect(runner.HTTPS_PROXY_URL).toBe("http://proxy.example.com:3128");
      expect(runner).not.toHaveProperty("PROBE_KEY");
      expect(
        services["oneuptime-probe"].environment.PROBE_BROWSER_RUNNER_URL,
      ).toBe("http://127.0.0.1:4101");
    },
  );
});
