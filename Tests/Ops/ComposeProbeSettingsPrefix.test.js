"use strict";

/**
 * Each probe Docker Compose runs says whose settings in config.env it is set
 * by (follow-up to #12675, OneUptime issue #11880).
 *
 * docker-compose.base.yml runs two global probes, probe-1 and probe-2, each
 * set by its own settings: GLOBAL_PROBE_1_... and GLOBAL_PROBE_2_....
 * OneUptime Health's fix for a probe that is behind named probe-1's,
 * whichever probe it was, so the master admin of a server whose probe-2 was
 * behind changed probe-1. Each probe is now handed the prefix of its own
 * settings as PROBE_CONFIG_ENV_PREFIX and says it on /alive, and the fix
 * names that probe's own setting. So the prefix a probe is handed must be
 * the one its settings come from, and the settings OneUptime Health names -
 * its monitoring workers and its network device poll concurrency - must
 * reach it, and be in config.example.env for an admin to find.
 */

const fs = require("fs");
const path = require("path");
const { configExampleSettings, readCompose } = require("./Utils/ComposePorts");

// The compose files that run OneUptime's own probes, and the probes in each.
const PROBES = [
  ["docker-compose.base.yml", "probe-1", "GLOBAL_PROBE_1"],
  ["docker-compose.base.yml", "probe-2", "GLOBAL_PROBE_2"],
  ["compose.quickstart.yml", "probe-1", "GLOBAL_PROBE_1"],
];

// The settings OneUptime Health and Doctor name for a bundled probe.
const NAMED_SETTINGS = [
  ["PROBE_MONITORING_WORKERS", "MONITORING_WORKERS"],
  ["PROBE_NETWORK_DEVICE_POLL_CONCURRENCY", "NETWORK_DEVICE_POLL_CONCURRENCY"],
  ["PROBE_SYSLOG_RECEIVER_ENABLED", "SYSLOG_RECEIVER_ENABLED"],
  ["PROBE_SYSLOG_RECEIVER_PORT", "SYSLOG_RECEIVER_PORT"],
  ["PROBE_NETFLOW_RECEIVER_ENABLED", "NETFLOW_RECEIVER_ENABLED"],
  ["PROBE_NETFLOW_RECEIVER_PORT", "NETFLOW_RECEIVER_PORT"],
  ["PROBE_IPFIX_RECEIVER_PORT", "IPFIX_RECEIVER_PORT"],
  ["PROBE_SFLOW_RECEIVER_PORT", "SFLOW_RECEIVER_PORT"],
  ["PROBE_SNMP_TRAP_RECEIVER_ENABLED", "SNMP_TRAP_RECEIVER_ENABLED"],
  ["PROBE_SNMP_TRAP_RECEIVER_PORT", "SNMP_TRAP_RECEIVER_PORT"],
];

function environmentOf(file, service) {
  const compose = readCompose(file);
  const environment = compose.services[service].environment;

  expect(environment).toBeTruthy();
  expect(Array.isArray(environment)).toBe(false);
  return environment;
}

describe("the probes Docker Compose runs say whose settings they are set by", () => {
  test.each(PROBES)(
    "%s's %s is handed %s",
    (file, service, prefix) => {
      expect(environmentOf(file, service)["PROBE_CONFIG_ENV_PREFIX"]).toBe(
        prefix,
      );
    },
  );

  test.each(PROBES)(
    "%s's %s is set by %s's settings, and by no other probe's",
    (file, service, prefix) => {
      const environment = environmentOf(file, service);
      const otherProbes = new Set();

      expect(String(environment["PROBE_NAME"])).toContain(`\${${prefix}_NAME`);

      for (const value of Object.values(environment)) {
        for (const match of String(value).matchAll(/GLOBAL_PROBE_\d+/g)) {
          if (match[0] !== prefix) {
            otherProbes.add(match[0]);
          }
        }
      }

      expect([...otherProbes]).toEqual([]);
    },
  );

  test.each(PROBES)(
    "%s's %s reads each setting OneUptime Health names for it",
    (file, service, prefix) => {
      const environment = environmentOf(file, service);

      for (const [variable, suffix] of NAMED_SETTINGS) {
        expect(String(environment[variable])).toMatch(
          new RegExp(`^\\$\\{${prefix}_${suffix}(?::-[^}]*)?\\}$`),
        );
      }
    },
  );
});

describe("config.example.env", () => {
  test.each(["GLOBAL_PROBE_1", "GLOBAL_PROBE_2"])(
    "lists each setting OneUptime Health names for %s",
    (prefix) => {
      const settings = configExampleSettings();

      for (const [, suffix] of NAMED_SETTINGS) {
        expect(settings.has(`${prefix}_${suffix}`)).toBe(true);
      }
    },
  );
});

describe("passive probe receivers in Docker Compose (#12979)", () => {
  test("probe-2 defaults passive receivers off so it does not collide with probe-1 on the host network", () => {
    const env = environmentOf("docker-compose.base.yml", "probe-2");
    expect(env["PROBE_SYSLOG_RECEIVER_ENABLED"]).toBe(
      "${GLOBAL_PROBE_2_SYSLOG_RECEIVER_ENABLED:-false}",
    );
    expect(env["PROBE_NETFLOW_RECEIVER_ENABLED"]).toBe(
      "${GLOBAL_PROBE_2_NETFLOW_RECEIVER_ENABLED:-false}",
    );
    expect(env["PROBE_SNMP_TRAP_RECEIVER_ENABLED"]).toBe(
      "${GLOBAL_PROBE_2_SNMP_TRAP_RECEIVER_ENABLED:-false}",
    );
  });

  test("docker-compose.low-ram.yml keeps probe-1 syslog and netflow receivers disabled", () => {
    const env = environmentOf("docker-compose.low-ram.yml", "probe-1");
    expect(env["PROBE_SYSLOG_RECEIVER_ENABLED"]).toBe("false");
    expect(env["PROBE_NETFLOW_RECEIVER_ENABLED"]).toBe("false");
  });

  test("Docker Compose installation guide port table documents probe-1 passive receiver ports", () => {
    const guide = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
      ),
      "utf8",
    );
    for (const port of ["5140", "2055", "4739", "6343", "162"]) {
      expect(guide).toContain(`| ${port} `);
    }
  });
});
