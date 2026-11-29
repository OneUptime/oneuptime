"use strict";

/**
 * Standardize every collector and AI agent on ONEUPTIME_INGESTION_KEY while
 * keeping legacy variable names working silently as backwards-compatible
 * fallbacks (#11671).
 */

const fs = require("fs");
const path = require("path");
const childProcess = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

function readRepo(...parts) {
  return fs.readFileSync(path.join(REPO_ROOT, ...parts), "utf8");
}

const LEGACY_SERVICE_TOKEN_AGENTS = [
  "DockerAgent",
  "PodmanAgent",
  "DockerSwarmAgent",
];

const LEGACY_TELEMETRY_KEY_AGENTS = [
  "CephAgent",
  "DatabaseAgent",
  "OpenStackAgent",
  "ProxmoxAgent",
  "StorageArrayAgent",
  "VMwareAgent",
  "XcpNgAgent",
];

const ALL_COMPOSE_AGENTS = [
  ...LEGACY_SERVICE_TOKEN_AGENTS,
  ...LEGACY_TELEMETRY_KEY_AGENTS,
  "HostAIAgent",
];

const TROUBLESHOOT_AGENTS = [
  { agent: "DockerSwarmAgent", legacy: "ONEUPTIME_SERVICE_TOKEN" },
  { agent: "CephAgent", legacy: "ONEUPTIME_TELEMETRY_INGESTION_KEY" },
  { agent: "DatabaseAgent", legacy: "ONEUPTIME_TELEMETRY_INGESTION_KEY" },
  { agent: "OpenStackAgent", legacy: "ONEUPTIME_TELEMETRY_INGESTION_KEY" },
  { agent: "ProxmoxAgent", legacy: "ONEUPTIME_TELEMETRY_INGESTION_KEY" },
  { agent: "StorageArrayAgent", legacy: "ONEUPTIME_TELEMETRY_INGESTION_KEY" },
  { agent: "VMwareAgent", legacy: "ONEUPTIME_TELEMETRY_INGESTION_KEY" },
  { agent: "XcpNgAgent", legacy: "ONEUPTIME_TELEMETRY_INGESTION_KEY" },
];

describe("collector and AI agents standardize on ONEUPTIME_INGESTION_KEY with legacy fallbacks (#11671)", () => {
  test.each(LEGACY_SERVICE_TOKEN_AGENTS)(
    "agents/%s/docker-compose.yml maps ONEUPTIME_INGESTION_KEY with ONEUPTIME_SERVICE_TOKEN fallback",
    (agent) => {
      const compose = readRepo("agents", agent, "docker-compose.yml");
      expect(compose).toContain(
        "ONEUPTIME_INGESTION_KEY=${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_SERVICE_TOKEN:-}}",
      );
    },
  );

  test.each(LEGACY_TELEMETRY_KEY_AGENTS)(
    "agents/%s/docker-compose.yml maps ONEUPTIME_INGESTION_KEY with ONEUPTIME_TELEMETRY_INGESTION_KEY fallback",
    (agent) => {
      const compose = readRepo("agents", agent, "docker-compose.yml");
      expect(compose).toContain(
        "ONEUPTIME_INGESTION_KEY=${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}}",
      );
    },
  );

  test("agents/HostAIAgent/docker-compose.yml accepts ONEUPTIME_INGESTION_KEY plus legacy aliases", () => {
    const compose = readRepo("agents", "HostAIAgent", "docker-compose.yml");
    expect(compose).toContain(
      "ONEUPTIME_INGESTION_KEY=${ONEUPTIME_INGESTION_KEY:-${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}}",
    );
    expect(compose).toContain("ONEUPTIME_API_KEY=${ONEUPTIME_API_KEY:-}");
    expect(compose).toContain(
      "ONEUPTIME_TELEMETRY_INGESTION_KEY=${ONEUPTIME_TELEMETRY_INGESTION_KEY:-}",
    );
  });

  test.each(["DockerAgent", "PodmanAgent"])(
    "agents/%s/otel-collector-config.yaml sends x-oneuptime-token from ONEUPTIME_INGESTION_KEY and keeps x-oneuptime-service-token fallback for raw container runs",
    (agent) => {
      const config = readRepo("agents", agent, "otel-collector-config.yaml");
      expect(config).toContain(
        'x-oneuptime-token: "${env:ONEUPTIME_INGESTION_KEY}"',
      );
      expect(config).toContain(
        'x-oneuptime-service-token: "${env:ONEUPTIME_SERVICE_TOKEN}"',
      );
    },
  );

  test.each(["VMwareAgent", "OpenStackAgent"])(
    "agents/%s/otel-collector-config.yaml sends x-oneuptime-token from ONEUPTIME_INGESTION_KEY and keeps x-oneuptime-ingestion-key fallback for native systemd runs",
    (agent) => {
      const config = readRepo("agents", agent, "otel-collector-config.yaml");
      expect(config).toMatch(
        /x-oneuptime-token: "?\$\{env:ONEUPTIME_INGESTION_KEY\}"?/,
      );
      expect(config).toMatch(
        /x-oneuptime-ingestion-key: "?\$\{env:ONEUPTIME_TELEMETRY_INGESTION_KEY\}"?/,
      );
    },
  );

  test.each(TROUBLESHOOT_AGENTS)(
    "agents/$agent/troubleshoot.sh checks ONEUPTIME_INGESTION_KEY first and falls back to $legacy",
    ({ agent, legacy }) => {
      const script = readRepo("agents", agent, "troubleshoot.sh");
      expect(script).toContain("TOKEN=$(agent_env ONEUPTIME_INGESTION_KEY)");
      expect(script).toContain(`TOKEN=$(agent_env ${legacy})`);
      expect(script.indexOf("ONEUPTIME_INGESTION_KEY")).toBeLessThan(
        script.indexOf(legacy),
      );
    },
  );

  test.each(ALL_COMPOSE_AGENTS)(
    "agents/%s/install.sh parses cleanly with valid shell syntax and accepts ONEUPTIME_INGESTION_KEY",
    (agent) => {
      const scriptPath = path.join(REPO_ROOT, "agents", agent, "install.sh");
      const content = fs.readFileSync(scriptPath, "utf8");
      const shell = content.startsWith("#!/bin/sh") ? "sh" : "bash";
      childProcess.execFileSync(shell, ["-n", scriptPath]);
      expect(content).toContain("ONEUPTIME_INGESTION_KEY");
    },
  );

  test.each(["install-logs.sh", "install-traces.sh"])(
    "agents/OpenStackAgent/%s parses cleanly and accepts ONEUPTIME_INGESTION_KEY with legacy fallback",
    (file) => {
      const scriptPath = path.join(REPO_ROOT, "agents", "OpenStackAgent", file);
      const content = fs.readFileSync(scriptPath, "utf8");
      childProcess.execFileSync("bash", ["-n", scriptPath]);
      expect(content).toContain("ONEUPTIME_INGESTION_KEY");
      expect(content).toContain("ONEUPTIME_TELEMETRY_INGESTION_KEY");
    },
  );

  test.each(["DockerAgent", "PodmanAgent"])(
    "agents/%s/README.md no longer mislabels the ingestion key as Settings → API Keys",
    (agent) => {
      const readme = readRepo("agents", agent, "README.md");
      expect(readme).not.toContain("Settings → API Keys");
      expect(readme).toContain("ONEUPTIME_INGESTION_KEY");
    },
  );
});
