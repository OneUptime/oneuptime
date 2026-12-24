"use strict";

/**
 * An outbound proxy set in config.env reaches the app, the worker, the
 * telemetry writer and the global Runner on Docker Compose, and NO_PROXY
 * names OneUptime's own services (#12973).
 *
 * Compose hands a container only the names a compose file lists, and none
 * listed a proxy for the app: HTTPS_PROXY in config.env did nothing, and a
 * server that reaches the internet only through a proxy sent no email, SMS
 * or webhook. docker-compose.base.yml now hands the app and the global
 * Runner HTTPS_PROXY, HTTP_PROXY and NO_PROXY - the scale overlay's worker
 * and telemetry writer extend the app - with OneUptime's own service names
 * after whatever NO_PROXY config.env sets.
 */

const {
  configExampleSettings,
  hasDockerCompose,
  readCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const {
  NOT_PASSED,
  notPassedKindOf,
} = require("../../Scripts/Install/ConfigSettings");

const PROXY = "http://ops:p%40ss@proxy.corp.example:3128";

// What NO_PROXY ends with: this machine, and every service OneUptime's containers call.
const OWN_NO_PROXY = [
  "localhost",
  "127.0.0.1",
  "::1",
  "app",
  "home",
  "ingress",
  "worker",
  "critical-worker",
  "telemetry-writer",
  "postgres",
  "pgbouncer",
  "clickhouse",
  "valkey",
  "redis",
  "clamav",
  "sip-voice-gateway",
];

// Services nothing of OneUptime's server sends a request to.
const NEVER_CALLED = [
  "probe-1",
  "probe-2",
  "browser-runner",
  "global-runner",
  "fluentd",
  "fluent-bit",
  "e2e",
  "test-server",
];

const COMPOSE_FILES = [
  "docker-compose.base.yml",
  "docker-compose.yml",
  "docker-compose.scale.yml",
  "docker-compose.low-ram.yml",
];

describe("docker-compose.base.yml", () => {
  test.each(["app", "global-runner"])(
    "hands %s config.env's HTTPS_PROXY, HTTP_PROXY and NO_PROXY, in its own section",
    (service) => {
      const environment = readCompose("docker-compose.base.yml").services[
        service
      ].environment;

      expect(environment.HTTPS_PROXY).toBe("${HTTPS_PROXY:-}");
      expect(environment.HTTP_PROXY).toBe("${HTTP_PROXY:-}");
      expect(environment.NO_PROXY).toBe(
        `\${NO_PROXY:-}\${NO_PROXY:+,}${OWN_NO_PROXY.join(",")}`,
      );
    },
  );

  test("NO_PROXY names every service, and every alias, OneUptime's containers send requests to", () => {
    const names = new Set();

    for (const file of COMPOSE_FILES) {
      const compose = readCompose(file);

      for (const [name, service] of Object.entries(compose.services || {})) {
        names.add(name);

        for (const network of Object.values(service.networks || {})) {
          for (const alias of (network && network.aliases) || []) {
            names.add(alias);
          }
        }
      }
    }

    const missing = Array.from(names)
      .filter((name) => {
        return !NEVER_CALLED.includes(name) && !OWN_NO_PROXY.includes(name);
      })
      .sort();

    expect(missing).toEqual([]);
  });

  test("no other service is handed a proxy: the probes take their own settings", () => {
    const services = readCompose("docker-compose.base.yml").services;

    for (const [name, service] of Object.entries(services)) {
      if (name === "app" || name === "global-runner") {
        continue;
      }

      expect({ name, proxy: (service.environment || {}).HTTPS_PROXY }).toEqual({
        name,
        proxy: undefined,
      });
    }

    expect(services["probe-1"].environment.HTTPS_PROXY_URL).toContain(
      "GLOBAL_PROBE_1_HTTPS_PROXY_URL",
    );
  });

  test("probe-1's proxy reaches its synthetic monitors' browsers, which run in browser-runner (#16934)", () => {
    const { services } = readCompose("docker-compose.base.yml");

    for (const name of ["HTTP_PROXY_URL", "HTTPS_PROXY_URL", "NO_PROXY"]) {
      expect(services["browser-runner"].environment[name]).toBe(
        services["probe-1"].environment[name],
      );
    }
  });
});

describe("config.example.env", () => {
  test("ships the three empty, so a proxy in the shell npm start runs in stays out of the containers", () => {
    const settings = configExampleSettings();

    expect(settings.get("HTTPS_PROXY")).toBe("");
    expect(settings.get("HTTP_PROXY")).toBe("");
    expect(settings.get("NO_PROXY")).toBe("");
  });

  test("npm start no longer says config.env's HTTPS_PROXY does not reach OneUptime; the other spellings still do not", () => {
    for (const name of ["HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY"]) {
      expect({ name, kind: notPassedKindOf(name) }).toEqual({
        name,
        kind: null,
      });
    }

    for (const name of ["https_proxy", "http_proxy", "no_proxy", "ALL_PROXY"]) {
      expect(NOT_PASSED.platform).toContain(name);
    }
  });
});

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

describeWithCompose("what docker compose hands the containers", () => {
  test("with HTTPS_PROXY and NO_PROXY in config.env, the app, the workers, the telemetry writer and the global Runner have them", () => {
    const services = renderCompose(
      ["docker-compose.yml", "docker-compose.scale.yml"],
      {
        HTTPS_PROXY: PROXY,
        HTTP_PROXY: PROXY,
        NO_PROXY: ".corp.example,10.0.0.0/8",
        COMPOSE_PROFILES: "worker,critical-worker,telemetry-writer",
      },
    ).services;

    for (const name of [
      "app",
      "worker",
      "critical-worker",
      "telemetry-writer",
      "global-runner",
    ]) {
      const environment = services[name].environment;

      expect({ name, https: environment.HTTPS_PROXY }).toEqual({
        name,
        https: PROXY,
      });
      expect(environment.HTTP_PROXY).toBe(PROXY);
      expect(environment.NO_PROXY.split(",")).toEqual([
        ".corp.example",
        "10.0.0.0/8",
        ...OWN_NO_PROXY,
      ]);
    }
  });

  test("as config.example.env ships it: no proxy, and NO_PROXY names OneUptime's own services alone", () => {
    const environment = renderCompose(["docker-compose.yml"]).services.app
      .environment;

    expect(environment.HTTPS_PROXY).toBe("");
    expect(environment.HTTP_PROXY).toBe("");
    expect(environment.NO_PROXY).toBe(OWN_NO_PROXY.join(","));
  });

  // The overlay holds the global Runner back to the full-stack profile.
  test("the low-RAM overlay keeps them, the global Runner's when its profile brings it back", () => {
    const services = renderCompose(
      ["docker-compose.yml", "docker-compose.low-ram.yml"],
      { HTTPS_PROXY: PROXY, COMPOSE_PROFILES: "full-stack" },
    ).services;

    expect(services.app.environment.HTTPS_PROXY).toBe(PROXY);
    expect(services["global-runner"].environment.HTTPS_PROXY).toBe(PROXY);
  });
});
