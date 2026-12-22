"use strict";

/**
 * Every resource AI agent's compose file and install script pins the AI agent
 * image to the release the OneUptime server runs (#13276), defaulting to
 * `release` only when no release version is passed or reported by
 * `${ONEUPTIME_URL}/api/version`.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { agentFilesCurlStub } = require("./Utils/AgentFilesCurlStub");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const AGENTS_DIR = path.join(REPO_ROOT, "agents");

const RESOURCE_AI_AGENTS = [
  { directory: "CephAgent", installName: "ceph-agent" },
  { directory: "DatabaseAgent", installName: "database-agent" },
  { directory: "DockerAgent", installName: "docker-agent" },
  { directory: "DockerSwarmAgent", installName: "docker-swarm-agent" },
  { directory: "HostAIAgent", installName: "host-ai-agent" },
  { directory: "OpenStackAgent", installName: "openstack-agent" },
  { directory: "PodmanAgent", installName: "podman-agent" },
  { directory: "ProxmoxAgent", installName: "proxmox-agent" },
  { directory: "VMwareAgent", installName: "vmware-agent" },
  { directory: "XcpNgAgent", installName: "xcp-ng-agent" },
];

const EXPECTED_COMPOSE_IMAGE =
  "oneuptime/resource-ai-agent:${ONEUPTIME_AI_AGENT_IMAGE_TAG:-release}";

const URL = "https://oneuptime.example.com";
const KEY = "a1b2c3d4-e5f6-7890-abcd-ef1234567890";

function writeExecutable(filePath, content) {
  fs.writeFileSync(filePath, content, { mode: 0o755 });
}

function readEnvValue(envText, name) {
  const match = envText.match(new RegExp(`^${name}=(.*)$`, "m"));
  if (!match) {
    return null;
  }
  const raw = match[1].trim();
  if (
    (raw.startsWith("'") && raw.endsWith("'")) ||
    (raw.startsWith('"') && raw.endsWith('"'))
  ) {
    return raw.slice(1, -1);
  }
  return raw;
}

function makeFakeDockerBin(binDir, logFile) {
  writeExecutable(
    path.join(binDir, "docker"),
    `#!/usr/bin/env bash
printf '%s\\n' "$*" >> "${logFile}"
case "$1" in
  info)
    for arg in "$@"; do
      case "$arg" in
        *Swarm.LocalNodeState*) echo "active"; exit 0 ;;
        *Swarm.ControlAvailable*) echo "true"; exit 0 ;;
        *.Name*) echo "manager-1"; exit 0 ;;
      esac
    done
    exit 0
    ;;
  compose)
    exit 0
    ;;
  ps)
    exit 0
    ;;
  *)
    exit 0
    ;;
esac
`,
  );
  writeExecutable(
    path.join(binDir, "podman"),
    `#!/usr/bin/env bash
printf '%s\\n' "$*" >> "${logFile}"
case "$1" in
  info)
    for arg in "$@"; do
      case "$arg" in
        *Rootless*) echo "false"; exit 0 ;;
        *RemoteSocket.Path*) echo "/run/podman/podman.sock"; exit 0 ;;
        *GraphRoot*) echo "/var/lib/containers/storage"; exit 0 ;;
        *RemoteSocket.Exists*) echo "true"; exit 0 ;;
      esac
    done
    exit 0
    ;;
  ps) exit 0 ;;
  *) exit 0 ;;
esac
`,
  );
}

describe("all ten resource AI agents' docker-compose.yml files", () => {
  test.each(RESOURCE_AI_AGENTS)(
    "agents/$directory/docker-compose.yml parameterizes the resource AI agent tag via ONEUPTIME_AI_AGENT_IMAGE_TAG",
    ({ directory }) => {
      const composePath = path.join(
        AGENTS_DIR,
        directory,
        "docker-compose.yml",
      );
      const raw = fs.readFileSync(composePath, "utf8");
      const parsed = yaml.load(raw);
      const aiServices = Object.values(parsed.services || {}).filter((svc) => {
        return String(svc.image || "").includes("oneuptime/resource-ai-agent");
      });

      expect(aiServices).toHaveLength(1);
      expect(aiServices[0].image).toBe(EXPECTED_COMPOSE_IMAGE);
      expect(raw).not.toContain("oneuptime/resource-ai-agent:release");
    },
  );
});

describe("DockerAgent and PodmanAgent install.sh resolve the AI agent tag from the server release", () => {
  const tmpRoots = [];

  afterAll(() => {
    for (const dir of tmpRoots) {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  function runContainerInstaller(kind, { versionAnswer, env = {} }) {
    const root = fs.mkdtempSync(
      path.join(os.tmpdir(), `resource-ai-tag-${kind}-`),
    );
    tmpRoots.push(root);
    const binDir = path.join(root, "bin");
    const logFile = path.join(root, `${kind}.log`);
    fs.mkdirSync(binDir);
    makeFakeDockerBin(binDir, logFile);

    const fakeSocket = path.join(root, `${kind}.sock`);
    fs.writeFileSync(fakeSocket, "");

    writeExecutable(
      path.join(binDir, "curl"),
      `#!/usr/bin/env bash
if [ -f "${root}/version.answer" ]; then
  cat "${root}/version.answer"
  exit 0
fi
exit 6
`,
    );

    if (versionAnswer !== undefined) {
      fs.writeFileSync(
        path.join(root, "version.answer"),
        JSON.stringify({ version: versionAnswer, commit: "abc123" }),
      );
    }

    const scriptPath = path.join(
      AGENTS_DIR,
      kind === "docker" ? "DockerAgent" : "PodmanAgent",
      "install.sh",
    );

    const result = spawnSync("bash", [scriptPath], {
      encoding: "utf8",
      input: "",
      timeout: 15000,
      env: {
        PATH: `${binDir}:/usr/bin:/bin`,
        ONEUPTIME_URL: URL,
        ONEUPTIME_INGESTION_KEY: KEY,
        ...(kind === "docker"
          ? { DOCKER_HOST_NAME: "host-1" }
          : { PODMAN_HOST_NAME: "host-1", PODMAN_SOCKET: fakeSocket }),
        ...env,
      },
    });

    const log = fs.existsSync(logFile) ? fs.readFileSync(logFile, "utf8") : "";
    return {
      status: result.status,
      output: result.stdout + result.stderr,
      log,
    };
  }

  test.each(["docker", "podman"])(
    "%s: pulls and runs the server's release from /api/version",
    (kind) => {
      const run = runContainerInstaller(kind, { versionAnswer: "v18.6.0" });
      expect(run.status).toBe(0);
      expect(run.log).toContain("pull oneuptime/resource-ai-agent:18.6.0");
      expect(run.log).toMatch(
        /run -d [\s\S]*oneuptime\/resource-ai-agent:18\.6\.0/,
      );
      expect(run.log).not.toContain("oneuptime/resource-ai-agent:release");
    },
  );

  test.each(["docker", "podman"])(
    "%s: honors an explicit ONEUPTIME_AI_AGENT_IMAGE_TAG override",
    (kind) => {
      const run = runContainerInstaller(kind, {
        versionAnswer: "18.6.0",
        env: { ONEUPTIME_AI_AGENT_IMAGE_TAG: "18.5.2" },
      });
      expect(run.status).toBe(0);
      expect(run.log).toContain("pull oneuptime/resource-ai-agent:18.5.2");
      expect(run.log).not.toContain("oneuptime/resource-ai-agent:18.6.0");
    },
  );

  test.each(["docker", "podman"])(
    "%s: honors an explicit ONEUPTIME_AI_AGENT_IMAGE full image override",
    (kind) => {
      const customImage =
        "registry.example.com/oneuptime/resource-ai-agent:18.4.1";
      const run = runContainerInstaller(kind, {
        versionAnswer: "18.6.0",
        env: { ONEUPTIME_AI_AGENT_IMAGE: customImage },
      });
      expect(run.status).toBe(0);
      expect(run.log).toContain(`pull ${customImage}`);
    },
  );

  test.each([
    ["docker", "1.0.0"],
    ["docker", "18.7.0-rc.1"],
    ["docker", undefined],
    ["podman", "1.0.0"],
    ["podman", "18.7.0-rc.1"],
    ["podman", undefined],
  ])(
    "%s: falls back to :release when /api/version is %p",
    (kind, versionAnswer) => {
      const run = runContainerInstaller(kind, { versionAnswer });
      expect(run.status).toBe(0);
      expect(run.log).toContain("pull oneuptime/resource-ai-agent:release");
    },
  );
});

describe("compose-based installers write ONEUPTIME_AI_AGENT_IMAGE_TAG from /api/version", () => {
  const tmpRoots = [];

  afterAll(() => {
    for (const dir of tmpRoots) {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  function setupStubbedEnv({ directory, installName, versionAnswer }) {
    const root = fs.mkdtempSync(
      path.join(os.tmpdir(), `resource-ai-compose-${installName}-`),
    );
    tmpRoots.push(root);
    const binDir = path.join(root, "bin");
    const installDir = path.join(root, "agent");
    const logFile = path.join(root, "docker.log");
    fs.mkdirSync(binDir);
    makeFakeDockerBin(binDir, logFile);

    writeExecutable(
      path.join(binDir, "curl"),
      agentFilesCurlStub({
        installName,
        agentDirectory: directory,
        servedDir: path.join(AGENTS_DIR, directory),
      }),
    );

    if (versionAnswer !== undefined) {
      fs.writeFileSync(
        path.join(root, "version.answer"),
        JSON.stringify({ version: versionAnswer, commit: "abc123" }),
      );
    }

    return { root, binDir, installDir };
  }

  test("CephAgent: pins the server release, updates it on upgrade re-run, and honors an explicit override", () => {
    const { root, binDir, installDir } = setupStubbedEnv({
      directory: "CephAgent",
      installName: "ceph-agent",
      versionAnswer: "18.6.0",
    });

    const baseEnv = {
      PATH: `${binDir}:/usr/bin:/bin`,
      STUB_DIR: root,
      INSTALL_DIR: installDir,
      ONEUPTIME_URL: URL,
      ONEUPTIME_INGESTION_KEY: KEY,
      CEPH_CLUSTER_NAME: "ceph-prod",
      CEPH_MGR_ENDPOINTS: "[mon1:9283]",
    };
    const script = path.join(AGENTS_DIR, "CephAgent", "install.sh");

    const first = spawnSync("bash", [script], {
      encoding: "utf8",
      input: "n\n",
      timeout: 15000,
      env: baseEnv,
    });
    expect(first.status).toBe(0);
    expect(
      readEnvValue(
        fs.readFileSync(path.join(installDir, ".env"), "utf8"),
        "ONEUPTIME_AI_AGENT_IMAGE_TAG",
      ),
    ).toBe("18.6.0");

    // Re-run after OneUptime upgrades to 18.7.0: tag moves automatically.
    fs.writeFileSync(
      path.join(root, "version.answer"),
      JSON.stringify({ version: "v18.7.0", commit: "def456" }),
    );
    const upgrade = spawnSync("bash", [script], {
      encoding: "utf8",
      input: "",
      timeout: 15000,
      env: {
        PATH: `${binDir}:/usr/bin:/bin`,
        STUB_DIR: root,
        INSTALL_DIR: installDir,
      },
    });
    expect(upgrade.status).toBe(0);
    expect(
      readEnvValue(
        fs.readFileSync(path.join(installDir, ".env"), "utf8"),
        "ONEUPTIME_AI_AGENT_IMAGE_TAG",
      ),
    ).toBe("18.7.0");

    // Explicit env override wins over /api/version.
    const override = spawnSync("bash", [script], {
      encoding: "utf8",
      input: "",
      timeout: 15000,
      env: {
        PATH: `${binDir}:/usr/bin:/bin`,
        STUB_DIR: root,
        INSTALL_DIR: installDir,
        ONEUPTIME_AI_AGENT_IMAGE_TAG: "18.6.5",
      },
    });
    expect(override.status).toBe(0);
    expect(
      readEnvValue(
        fs.readFileSync(path.join(installDir, ".env"), "utf8"),
        "ONEUPTIME_AI_AGENT_IMAGE_TAG",
      ),
    ).toBe("18.6.5");
  });

  test("HostAIAgent: pins the server release from /api/version and honors ONEUPTIME_AI_AGENT_IMAGE_TAG", () => {
    const { root, binDir, installDir } = setupStubbedEnv({
      directory: "HostAIAgent",
      installName: "host-ai-agent",
      versionAnswer: "18.6.0",
    });

    // HostAIAgent requires root (id -u == 0).
    writeExecutable(path.join(binDir, "id"), "#!/usr/bin/env bash\necho 0\n");

    const script = path.join(AGENTS_DIR, "HostAIAgent", "install.sh");
    const first = spawnSync("bash", [script], {
      encoding: "utf8",
      input: "",
      timeout: 15000,
      env: {
        PATH: `${binDir}:/usr/bin:/bin`,
        STUB_DIR: root,
        INSTALL_DIR: installDir,
        ONEUPTIME_URL: URL,
        ONEUPTIME_INGESTION_KEY: KEY,
        HOST_NAME: "web-01",
      },
    });
    expect(first.status).toBe(0);
    expect(
      readEnvValue(
        fs.readFileSync(path.join(installDir, ".env"), "utf8"),
        "ONEUPTIME_AI_AGENT_IMAGE_TAG",
      ),
    ).toBe("18.6.0");

    const explicit = spawnSync("bash", [script], {
      encoding: "utf8",
      input: "",
      timeout: 15000,
      env: {
        PATH: `${binDir}:/usr/bin:/bin`,
        STUB_DIR: root,
        INSTALL_DIR: installDir,
        ONEUPTIME_URL: URL,
        ONEUPTIME_INGESTION_KEY: KEY,
        HOST_NAME: "web-01",
        ONEUPTIME_AI_AGENT_IMAGE_TAG: "18.5.9",
      },
    });
    expect(explicit.status).toBe(0);
    expect(
      readEnvValue(
        fs.readFileSync(path.join(installDir, ".env"), "utf8"),
        "ONEUPTIME_AI_AGENT_IMAGE_TAG",
      ),
    ).toBe("18.5.9");
  });

  test("DockerSwarmAgent (POSIX sh): pins the server release from /api/version", () => {
    const { root, binDir, installDir } = setupStubbedEnv({
      directory: "DockerSwarmAgent",
      installName: "docker-swarm-agent",
      versionAnswer: "18.6.0",
    });

    const script = path.join(AGENTS_DIR, "DockerSwarmAgent", "install.sh");
    const run = spawnSync("sh", [script], {
      encoding: "utf8",
      input: `${URL}\n${KEY}\nprod-swarm\n`,
      timeout: 15000,
      env: {
        PATH: `${binDir}:/usr/bin:/bin`,
        STUB_DIR: root,
        INSTALL_DIR: installDir,
      },
    });
    expect(run.status).toBe(0);
    expect(
      readEnvValue(
        fs.readFileSync(path.join(installDir, ".env"), "utf8"),
        "ONEUPTIME_AI_AGENT_IMAGE_TAG",
      ),
    ).toBe("18.6.0");
  });

  test("DatabaseAgent: pins the server release from /api/version", () => {
    const { root, binDir, installDir } = setupStubbedEnv({
      directory: "DatabaseAgent",
      installName: "database-agent",
      versionAnswer: "18.6.0",
    });

    const script = path.join(AGENTS_DIR, "DatabaseAgent", "install.sh");
    const run = spawnSync("bash", [script], {
      encoding: "utf8",
      input: "",
      timeout: 15000,
      env: {
        PATH: `${binDir}:/usr/bin:/bin`,
        HOME: root,
        STUB_DIR: root,
        INSTALL_DIR: installDir,
        ONEUPTIME_URL: URL,
        ONEUPTIME_TELEMETRY_INGESTION_KEY: KEY,
        DATABASE_SYSTEM: "postgresql",
        DATABASE_SERVER_ADDRESS: "db.example.com",
        DATABASE_ENDPOINT: "db.example.com:5432",
        DATABASE_USERNAME: "oneuptime_monitor",
        DATABASE_PASSWORD: "secret",
        DATABASE_TLS_INSECURE: "true",
        DATABASE_QUERY_EVENTS: "false",
      },
    });
    expect(run.status).toBe(0);
    expect(
      readEnvValue(
        fs.readFileSync(path.join(installDir, ".env"), "utf8"),
        "ONEUPTIME_AI_AGENT_IMAGE_TAG",
      ),
    ).toBe("18.6.0");
  });

  test("all ten install.sh scripts resolve /api/version and respect ONEUPTIME_AI_AGENT_IMAGE_TAG", () => {
    for (const { directory } of RESOURCE_AI_AGENTS) {
      const script = fs.readFileSync(
        path.join(AGENTS_DIR, directory, "install.sh"),
        "utf8",
      );
      expect(script).toContain("ONEUPTIME_AI_AGENT_IMAGE_TAG");
      expect(script).toContain("/api/version");
      expect(script).toContain("resolve_oneuptime_release_version");
    }
  });
});
