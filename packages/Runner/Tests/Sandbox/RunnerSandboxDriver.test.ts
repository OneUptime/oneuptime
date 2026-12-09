import { EventEmitter } from "events";
import { ChildProcess, execFileSync, spawn } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import { PassThrough } from "stream";
import {
  ContainerRunSpec,
  ContainerSandboxDriver,
  DEFAULT_GVISOR_RUNTIME,
  DEFAULT_KATA_RUNTIME,
  DEFAULT_SANDBOX_CPUS,
  DEFAULT_SANDBOX_IMAGE,
  DEFAULT_SANDBOX_MEMORY_MB,
  DEFAULT_SANDBOX_PIDS_LIMIT,
  DEFAULT_SANDBOX_TMPFS_SIZE_MB,
  DEFAULT_SANDBOX_USER,
  DEFAULT_SANDBOX_WORKSPACE_MOUNT,
  HostProcessDriver,
  ProbeCommandResult,
  RUNNER_SANDBOX_HOST_INFO_KEY,
  RunnerSandboxCapabilityReport,
  RunnerSandboxConfig,
  RunnerSandboxManager,
  SandboxExecutionRequest,
  SandboxExecutionResult,
  SandboxNetworkPolicy,
  SandboxRuntimeMode,
  SandboxVerificationResult,
  SpawnFunction,
  UNSANDBOXED_GLOBAL_RUNNER_REFUSAL_REASON,
  buildContainerCommandEnvironment,
  isBlockedSandboxEnvironmentName,
  parseEngineInfoForRuntime,
  parseRunnerSandboxConfigFromEnv,
  parseSandboxNetworkPolicy,
  parseSandboxRuntimeMode,
  validateAllowedEgressHost,
  validateContainerImage,
  validateEgressNetworkName,
  validateEgressProxyUrl,
  validateNonRootUser,
  validateOciRuntimeName,
  validateWorkspaceMountPath,
} from "../../Sandbox/RunnerSandboxDriver";
import BuildVerification, {
  CommandRunResult,
  VerificationOutcome,
} from "../../Utils/BuildVerification";
import GlobalRunnerMode from "../../Utils/GlobalRunnerMode";
import SecretRedactor from "../../Utils/SecretRedactor";
import { BashRunResult, runBash } from "../../Utils/RunBash";
import {
  getRunnerSandboxCapabilityReport,
  isVerifiedCodeFixSandboxActive,
  runsProjectAuthoredCommands,
} from "../../Config";
import { getHostInfo } from "../../Jobs/Heartbeat";
import KubernetesAgentMode from "../../Utils/KubernetesAgentMode";
import InHouseCodeAgent, {
  CodeAgentServer,
} from "../../CodeAgents/InHouseCodeAgent";
import { CodeAgentResult } from "../../CodeAgents/CodeAgentInterface";
import FixVerificationStatus from "Common/Types/AI/FixVerificationStatus";
import { JSONObject } from "Common/Types/JSON";
import { LLMToolCall } from "Common/Server/Utils/LLM/LLMService";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.setTimeout(60000);

const tempDirs: Array<string> = [];

function makeTempWorkspace(prefix: string = "runner-sandbox-test-"): string {
  const dir: string = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

function makeGitWorkspace(): string {
  const dir: string = makeTempWorkspace("runner-sandbox-git-");
  const run: (args: Array<string>) => void = (args: Array<string>): void => {
    execFileSync("git", args, { cwd: dir, stdio: "ignore" });
  };
  run(["init", "-q", "-b", "main", "."]);
  run(["config", "user.email", "tests@oneuptime.com"]);
  run(["config", "user.name", "Runner Tests"]);
  run(["config", "commit.gpgsign", "false"]);
  fs.writeFileSync(path.join(dir, "app.ts"), "export const ok = true;\n");
  run(["add", "-A"]);
  run(["commit", "-q", "-m", "baseline"]);
  return dir;
}

function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

interface MockChildHandle {
  child: ChildProcess;
  stdout: PassThrough;
  stderr: PassThrough;
  killedSignals: Array<string>;
}

function createMockChild(pid: number = 999999): MockChildHandle {
  const emitter: EventEmitter = new EventEmitter();
  const stdout: PassThrough = new PassThrough();
  const stderr: PassThrough = new PassThrough();
  const killedSignals: Array<string> = [];

  const mockChild: unknown = Object.assign(emitter, {
    pid,
    stdout,
    stderr,
    stdin: null,
    stdio: [null, stdout, stderr],
    kill: (signal: string = "SIGTERM"): boolean => {
      killedSignals.push(signal);
      stdout.end();
      stderr.end();
      emitter.emit("exit", null, signal);
      emitter.emit("close", null, signal);
      return true;
    },
  });

  return {
    child: mockChild as unknown as ChildProcess,
    stdout,
    stderr,
    killedSignals,
  };
}

function makeRequest(
  overrides: Partial<SandboxExecutionRequest> = {},
): SandboxExecutionRequest {
  return {
    command: "npm test",
    workspacePath: "/tmp/oneuptime-ai-agent/task-123",
    timeoutMs: 30_000,
    containerName: "oneuptime-sandbox-test-fixed",
    ...overrides,
  };
}

afterEach(() => {
  RunnerSandboxManager.reset();
  GlobalRunnerMode.reset();
  SecretRedactor.clearRegistered();
  jest.restoreAllMocks();
});

afterAll(() => {
  for (const dir of tempDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("ContainerSandboxDriver argv construction across runtime modes", () => {
  test("docker mode builds strict hardened argv without --runtime", () => {
    const driver: ContainerSandboxDriver = new ContainerSandboxDriver({
      mode: SandboxRuntimeMode.Docker,
    });

    const spec: ContainerRunSpec = driver.buildRunArgs(
      makeRequest({ jobId: "run-42", command: "npm test -- --runInBand" }),
    );

    expect(spec.binary).toBe("docker");
    expect(spec.containerName).toBe("oneuptime-sandbox-test-fixed");
    expect(spec.resolvedNetworkPolicy).toBe(SandboxNetworkPolicy.None);

    // Core ephemeral + security flags
    expect(spec.args.slice(0, 5)).toEqual([
      "run",
      "--rm",
      "--init",
      "--name",
      "oneuptime-sandbox-test-fixed",
    ]);
    expect(
      spec.args.some((arg: string): boolean => {
        return arg.startsWith("--runtime=");
      }),
    ).toBe(false);
    expect(spec.args).toContain("--read-only");
    expect(spec.args).toContain("--cap-drop=ALL");
    expect(spec.args).toContain("--security-opt=no-new-privileges");

    // Non-root user
    const userIdx: number = spec.args.indexOf("--user");
    expect(userIdx).toBeGreaterThan(-1);
    expect(spec.args[userIdx + 1]).toBe(DEFAULT_SANDBOX_USER);

    // Resource limits (PIDs, CPU, memory, swap disabled)
    expect(spec.args).toContain(`--pids-limit=${DEFAULT_SANDBOX_PIDS_LIMIT}`);
    expect(spec.args).toContain(`--cpus=${DEFAULT_SANDBOX_CPUS}`);
    expect(spec.args).toContain(`--memory=${DEFAULT_SANDBOX_MEMORY_MB}m`);
    expect(spec.args).toContain(`--memory-swap=${DEFAULT_SANDBOX_MEMORY_MB}m`);

    // Network isolation by default
    expect(spec.args).toContain("--network=none");

    // Ephemeral workspace bind-mount ONLY + bounded /tmp tmpfs
    const mountIndices: Array<number> = spec.args.reduce(
      (acc: Array<number>, arg: string, idx: number) => {
        if (arg === "--mount") {
          acc.push(idx);
        }
        return acc;
      },
      [],
    );
    expect(mountIndices).toHaveLength(1);
    expect(spec.args[mountIndices[0]! + 1]).toBe(
      `type=bind,source=/tmp/oneuptime-ai-agent/task-123,target=${DEFAULT_SANDBOX_WORKSPACE_MOUNT}`,
    );

    const tmpfsIdx: number = spec.args.indexOf("--tmpfs");
    expect(tmpfsIdx).toBeGreaterThan(-1);
    expect(spec.args[tmpfsIdx + 1]).toBe(
      `/tmp:rw,noexec,nosuid,nodev,size=${DEFAULT_SANDBOX_TMPFS_SIZE_MB}m`,
    );

    const workdirIdx: number = spec.args.indexOf("--workdir");
    expect(workdirIdx).toBeGreaterThan(-1);
    expect(spec.args[workdirIdx + 1]).toBe(DEFAULT_SANDBOX_WORKSPACE_MOUNT);

    // Labels for audit & orphan reaping
    expect(spec.args).toContain("oneuptime.sandbox=true");
    expect(spec.args).toContain("oneuptime.sandbox.mode=docker");
    expect(spec.args).toContain("oneuptime.sandbox.job=run-42");

    // Image + bash -c <command> at the end
    expect(spec.args.slice(-4)).toEqual([
      DEFAULT_SANDBOX_IMAGE,
      "bash",
      "-c",
      "npm test -- --runInBand",
    ]);
  });

  test("podman mode selects podman binary with all security and resource flags", () => {
    const driver: ContainerSandboxDriver = new ContainerSandboxDriver({
      mode: SandboxRuntimeMode.Podman,
      image: "ghcr.io/oneuptime/sandbox:1.2.3",
      user: "1001:1001",
      pidsLimit: 128,
      cpus: 1.5,
      memoryMb: 1024,
      tmpfsSizeMb: 256,
      tmpfsNoExec: false,
    });

    const spec: ContainerRunSpec = driver.buildRunArgs(makeRequest());

    expect(spec.binary).toBe("podman");
    expect(
      spec.args.some((arg: string): boolean => {
        return arg.startsWith("--runtime=");
      }),
    ).toBe(false);
    expect(spec.args).toContain("--read-only");
    expect(spec.args).toContain("--cap-drop=ALL");
    expect(spec.args).toContain("--security-opt=no-new-privileges");
    expect(spec.args).toContain("1001:1001");
    expect(spec.args).toContain("--pids-limit=128");
    expect(spec.args).toContain("--cpus=1.5");
    expect(spec.args).toContain("--memory=1024m");
    expect(spec.args).toContain("--memory-swap=1024m");
    expect(spec.args).toContain("--network=none");
    expect(spec.args).toContain("/tmp:rw,nosuid,nodev,size=256m");
    expect(spec.args).toContain("oneuptime.sandbox.mode=podman");
    expect(spec.args.slice(-4)).toEqual([
      "ghcr.io/oneuptime/sandbox:1.2.3",
      "bash",
      "-c",
      "npm test",
    ]);
  });

  test("gvisor mode adds --runtime=runsc alongside all hardening flags", () => {
    const driver: ContainerSandboxDriver = new ContainerSandboxDriver({
      mode: SandboxRuntimeMode.GVisor,
      seccompProfile: "/etc/oneuptime/seccomp-sandbox.json",
    });

    const spec: ContainerRunSpec = driver.buildRunArgs(makeRequest());

    expect(spec.binary).toBe("docker");
    expect(spec.args).toContain(`--runtime=${DEFAULT_GVISOR_RUNTIME}`);
    expect(spec.args).toContain("--runtime=runsc");
    expect(spec.args).toContain("--read-only");
    expect(spec.args).toContain("--cap-drop=ALL");
    expect(spec.args).toContain("--security-opt=no-new-privileges");
    expect(spec.args).toContain(
      "--security-opt=seccomp=/etc/oneuptime/seccomp-sandbox.json",
    );
    expect(spec.args).toContain("oneuptime.sandbox.mode=gvisor");
  });

  test("kata mode defaults to --runtime=kata-runtime and supports --runtime=kata", () => {
    const defaultKata: ContainerSandboxDriver = new ContainerSandboxDriver({
      mode: SandboxRuntimeMode.Kata,
    });
    const defaultSpec: ContainerRunSpec =
      defaultKata.buildRunArgs(makeRequest());

    expect(defaultSpec.binary).toBe("docker");
    expect(defaultSpec.args).toContain(`--runtime=${DEFAULT_KATA_RUNTIME}`);
    expect(defaultSpec.args).toContain("--runtime=kata-runtime");
    expect(defaultSpec.args).toContain("--read-only");
    expect(defaultSpec.args).toContain("--cap-drop=ALL");
    expect(defaultSpec.args).toContain("--security-opt=no-new-privileges");
    expect(defaultSpec.args).toContain("oneuptime.sandbox.mode=kata");

    const customKata: ContainerSandboxDriver = new ContainerSandboxDriver({
      mode: SandboxRuntimeMode.Kata,
      ociRuntime: "kata",
      engineBinary: "podman",
    });
    const customSpec: ContainerRunSpec = customKata.buildRunArgs(makeRequest());

    expect(customSpec.binary).toBe("podman");
    expect(customSpec.args).toContain("--runtime=kata");
  });
});

describe("network isolation and allowlisted egress", () => {
  test("defaults to --network=none even when AllowlistedEgress is requested without configured egress", () => {
    const driver: ContainerSandboxDriver = new ContainerSandboxDriver({
      mode: SandboxRuntimeMode.GVisor,
    });

    const spec: ContainerRunSpec = driver.buildRunArgs(
      makeRequest({ networkPolicy: SandboxNetworkPolicy.AllowlistedEgress }),
    );

    expect(spec.resolvedNetworkPolicy).toBe(SandboxNetworkPolicy.None);
    expect(spec.args).toContain("--network=none");
    expect(spec.effectiveEnv["ONEUPTIME_SANDBOX_ALLOWED_EGRESS_HOSTS"]).toBe(
      undefined,
    );
  });

  test("uses dedicated egress network and allowlist env ONLY when explicitly configured and requested", () => {
    const driver: ContainerSandboxDriver = new ContainerSandboxDriver({
      mode: SandboxRuntimeMode.GVisor,
      egressNetwork: "oneuptime-sandbox-egress",
      allowedEgressHosts: ["registry.npmjs.org", "pypi.org"],
      egressProxyUrl: "http://egress-proxy.sandbox:3128",
    });

    // Test runs stay strictly --network=none
    const testRunSpec: ContainerRunSpec = driver.buildRunArgs(
      makeRequest({ networkPolicy: SandboxNetworkPolicy.None }),
    );
    expect(testRunSpec.resolvedNetworkPolicy).toBe(SandboxNetworkPolicy.None);
    expect(testRunSpec.args).toContain("--network=none");
    expect(testRunSpec.effectiveEnv["HTTP_PROXY"]).toBeUndefined();

    // Dependency install explicitly requests allowlisted egress
    const setupSpec: ContainerRunSpec = driver.buildRunArgs(
      makeRequest({
        command: "npm ci",
        networkPolicy: SandboxNetworkPolicy.AllowlistedEgress,
      }),
    );
    expect(setupSpec.resolvedNetworkPolicy).toBe(
      SandboxNetworkPolicy.AllowlistedEgress,
    );
    expect(setupSpec.args).toContain("--network=oneuptime-sandbox-egress");
    expect(setupSpec.args).not.toContain("--network=none");
    expect(
      setupSpec.effectiveEnv["ONEUPTIME_SANDBOX_ALLOWED_EGRESS_HOSTS"],
    ).toBe("registry.npmjs.org,pypi.org");
    expect(setupSpec.effectiveEnv["HTTP_PROXY"]).toBe(
      "http://egress-proxy.sandbox:3128",
    );
    expect(setupSpec.effectiveEnv["HTTPS_PROXY"]).toBe(
      "http://egress-proxy.sandbox:3128",
    );
    expect(setupSpec.effectiveEnv["NO_PROXY"]).toContain("169.254.169.254");
  });

  test("rejects host, bridge, container:*, and private/metadata egress targets", () => {
    for (const badNetwork of [
      "host",
      "HOST",
      "bridge",
      "default",
      "none",
      "container:app",
      "ns:host",
      "slirp4netns",
      "--privileged",
    ]) {
      expect(validateEgressNetworkName(badNetwork).valid).toBe(false);
    }

    expect(validateEgressNetworkName("oneuptime-sandbox-egress").valid).toBe(
      true,
    );

    for (const badHost of [
      "",
      "*",
      "localhost",
      "sub.localhost",
      "service.local",
      "metadata.google.internal",
      "127.0.0.1",
      "169.254.169.254",
      "10.0.0.1",
      "172.16.0.5",
      "192.168.1.1",
      "8.8.8.8",
      "https://registry.npmjs.org",
      "registry.npmjs.org:443",
    ]) {
      expect(validateAllowedEgressHost(badHost).valid).toBe(false);
    }

    for (const goodHost of [
      "registry.npmjs.org",
      "pypi.org",
      "*.githubusercontent.com",
      "proxy.golang.org",
    ]) {
      expect(validateAllowedEgressHost(goodHost).valid).toBe(true);
    }

    expect(validateEgressProxyUrl("http://proxy:3128").valid).toBe(true);
    expect(validateEgressProxyUrl("https://proxy.example:8443").valid).toBe(
      true,
    );
    expect(validateEgressProxyUrl("ftp://proxy:21").valid).toBe(false);
    expect(validateEgressProxyUrl("not a url").valid).toBe(false);
  });
});

describe("input validation and fail-closed security invariants", () => {
  test("rejects root and malformed container users", () => {
    for (const badUser of [
      "",
      "0",
      "0:0",
      "0:1000",
      "1000:0",
      "root",
      "ROOT",
      "root:root",
      "root:1000",
      "1000:root",
      "--privileged",
      "1000:1000:1000",
      "1000 1000",
    ]) {
      expect(validateNonRootUser(badUser).valid).toBe(false);
    }

    expect(validateNonRootUser("65532:65532").valid).toBe(true);
    expect(validateNonRootUser("1000:1000").valid).toBe(true);
    expect(validateNonRootUser("sandbox").valid).toBe(true);
  });

  test("rejects unsafe container images, runtimes, and protected host mount paths", () => {
    expect(validateContainerImage("node:22-bookworm-slim").valid).toBe(true);
    expect(
      validateContainerImage("ghcr.io/oneuptime/runner@sha256:abcdef012345")
        .valid,
    ).toBe(true);
    expect(validateContainerImage("--privileged").valid).toBe(false);
    expect(validateContainerImage("node:22; id").valid).toBe(false);
    expect(validateContainerImage("").valid).toBe(false);

    expect(validateOciRuntimeName("runsc").valid).toBe(true);
    expect(validateOciRuntimeName("kata-runtime").valid).toBe(true);
    expect(validateOciRuntimeName("kata").valid).toBe(true);
    expect(validateOciRuntimeName("--privileged").valid).toBe(false);
    expect(validateOciRuntimeName("runsc; id").valid).toBe(false);

    for (const badPath of [
      "",
      "relative/path",
      "/",
      "/etc",
      "/etc/passwd",
      "/proc",
      "/proc/1/environ",
      "/sys/fs/cgroup",
      "/dev",
      "/root",
      "/root/.ssh",
      "/var/run",
      "/var/run/docker.sock",
      "/tmp/ws,readonly=false",
      "/tmp/ws\n--privileged",
      "/tmp/ws\0evil",
    ]) {
      expect(validateWorkspaceMountPath(badPath).valid).toBe(false);
    }

    expect(
      validateWorkspaceMountPath("/tmp/oneuptime-ai-agent/task-123").valid,
    ).toBe(true);
  });

  test("driver with root user fails posture, fails verify(), and refuses execute() without spawning", async () => {
    const spawnSpy: jest.Mock = jest.fn();
    const probeSpy: jest.Mock = jest.fn();

    const driver: ContainerSandboxDriver = new ContainerSandboxDriver(
      {
        mode: SandboxRuntimeMode.Docker,
        user: "0:0",
      },
      {
        spawnFn: spawnSpy,
        probeFn: probeSpy,
      },
    );

    expect(driver.posture.isIsolated).toBe(false);
    expect(driver.posture.nonRootUser).toBe(false);

    const verification: SandboxVerificationResult = await driver.verify();
    expect(verification.verified).toBe(false);
    expect(verification.isIsolated).toBe(false);
    expect(verification.reason).toContain("UID/GID 0");
    // Must fail before even probing docker.
    expect(probeSpy).not.toHaveBeenCalled();

    const execution: SandboxExecutionResult =
      await driver.execute(makeRequest());
    expect(execution.refused).toBe(true);
    expect(execution.refusalReason).toContain("UID/GID 0");
    expect(spawnSpy).not.toHaveBeenCalled();
  });

  test("execute() refuses mounting protected host paths without spawning", async () => {
    const spawnSpy: jest.Mock = jest.fn();
    const driver: ContainerSandboxDriver = new ContainerSandboxDriver(
      { mode: SandboxRuntimeMode.Docker },
      { spawnFn: spawnSpy },
    );

    const result: SandboxExecutionResult = await driver.execute(
      makeRequest({ workspacePath: "/var/run/docker.sock" }),
    );

    expect(result.refused).toBe(true);
    expect(result.refusalReason).toContain("protected host subtree");
    expect(spawnSpy).not.toHaveBeenCalled();
  });
});

describe("environment allowlist and credential stripping", () => {
  test("strips Runner keys, git askpass, cloud/docker/k8s credentials, loader hijacks, and non-allowlisted vars", () => {
    const env: Record<string, string> = buildContainerCommandEnvironment({
      sourceEnv: {
        ONEUPTIME_RUNNER_KEY: "runner-key-secret",
        ONEUPTIME_RUNNER_ID: "runner-id-123",
        ONEUPTIME_RUNNER_SANDBOX_MODE: "gvisor",
        ONEUPTIME_INGESTION_KEY: "ingest-key-secret",
        ONEUPTIME_SECRET: "cluster-secret",
        GIT_ASKPASS: "/tmp/askpass.sh",
        ONEUPTIME_GIT_ACCESS_TOKEN: "ghs_secret_token",
        AWS_ACCESS_KEY_ID: "AKIAIOSFODNN7EXAMPLE",
        AWS_SECRET_ACCESS_KEY: "aws-secret",
        GOOGLE_APPLICATION_CREDENTIALS: "/etc/gcp/creds.json",
        AZURE_CLIENT_SECRET: "azure-secret",
        KUBECONFIG: "/tmp/kubeconfig",
        DOCKER_HOST: "unix:///var/run/docker.sock",
        GH_TOKEN: "ghp_secret",
        NPM_TOKEN: "npm_secret",
        LD_PRELOAD: "/evil.so",
        NODE_OPTIONS: "--require /evil.js",
        BASH_ENV: "/evil.sh",
        DATABASE_PASSWORD: "db-password",
        STRIPE_API_KEY: "sk_live_secret",
        UNLISTED_HOST_VAR: "should-not-leak",
        NODE_ENV: "test",
        TZ: "UTC",
        CUSTOM_BUILD_FLAG: "enabled",
      },
      extraAllowlist: [
        "CUSTOM_BUILD_FLAG",
        // Even if an operator tries to allowlist a secret, the hard denylist blocks it.
        "ONEUPTIME_RUNNER_KEY",
        "AWS_SECRET_ACCESS_KEY",
        "STRIPE_API_KEY",
        "LD_PRELOAD",
      ],
      networkPolicy: SandboxNetworkPolicy.None,
    });

    // Safe allowlisted + pinned values survive
    expect(env["CI"]).toBe("true");
    expect(env["HOME"]).toBe("/tmp");
    expect(env["TMPDIR"]).toBe("/tmp");
    expect(env["NODE_ENV"]).toBe("test");
    expect(env["TZ"]).toBe("UTC");
    expect(env["CUSTOM_BUILD_FLAG"]).toBe("enabled");

    // Sensitive or unallowlisted values are completely absent
    for (const forbidden of [
      "ONEUPTIME_RUNNER_KEY",
      "ONEUPTIME_RUNNER_ID",
      "ONEUPTIME_RUNNER_SANDBOX_MODE",
      "ONEUPTIME_INGESTION_KEY",
      "ONEUPTIME_SECRET",
      "GIT_ASKPASS",
      "ONEUPTIME_GIT_ACCESS_TOKEN",
      "AWS_ACCESS_KEY_ID",
      "AWS_SECRET_ACCESS_KEY",
      "GOOGLE_APPLICATION_CREDENTIALS",
      "AZURE_CLIENT_SECRET",
      "KUBECONFIG",
      "DOCKER_HOST",
      "GH_TOKEN",
      "NPM_TOKEN",
      "LD_PRELOAD",
      "NODE_OPTIONS",
      "BASH_ENV",
      "DATABASE_PASSWORD",
      "STRIPE_API_KEY",
      "UNLISTED_HOST_VAR",
    ]) {
      expect(env[forbidden]).toBeUndefined();
    }
  });

  test("isBlockedSandboxEnvironmentName catches Runner prefix, secret substrings, and invalid names", () => {
    expect(isBlockedSandboxEnvironmentName("ONEUPTIME_RUNNER_KEY")).toBe(true);
    expect(isBlockedSandboxEnvironmentName("MY_CUSTOM_TOKEN")).toBe(true);
    expect(isBlockedSandboxEnvironmentName("MY_SECRET_VAL")).toBe(true);
    expect(isBlockedSandboxEnvironmentName("BAD NAME")).toBe(true);
    expect(isBlockedSandboxEnvironmentName("NODE_ENV")).toBe(false);
    expect(isBlockedSandboxEnvironmentName("GOPATH")).toBe(false);
  });

  test("ContainerSandboxDriver strips Runner own env even from the docker/podman CLI spawn env", async () => {
    const savedKey: string | undefined = process.env["ONEUPTIME_RUNNER_KEY"];
    process.env["ONEUPTIME_RUNNER_KEY"] = "cli-spawn-runner-key-secret";

    let capturedCliEnv: NodeJS.ProcessEnv | undefined = undefined;

    try {
      const driver: ContainerSandboxDriver = new ContainerSandboxDriver(
        { mode: SandboxRuntimeMode.Docker },
        {
          spawnFn: (
            _binary: string,
            _args: ReadonlyArray<string>,
            options: Parameters<SpawnFunction>[2],
          ): ChildProcess => {
            capturedCliEnv = options.env;
            const handle: MockChildHandle = createMockChild();
            setImmediate(() => {
              handle.stdout.write("ok\n");
              handle.stdout.end();
              handle.stderr.end();
              handle.child.emit("exit", 0, null);
              handle.child.emit("close", 0, null);
            });
            return handle.child;
          },
        },
      );

      const res: SandboxExecutionResult = await driver.execute(makeRequest());
      expect(res.exitCode).toBe(0);
      expect(capturedCliEnv).toBeDefined();
      expect(capturedCliEnv!["ONEUPTIME_RUNNER_KEY"]).toBeUndefined();
      expect(capturedCliEnv!["ONEUPTIME_RUNNER_ID"]).toBeUndefined();
    } finally {
      if (savedKey === undefined) {
        delete process.env["ONEUPTIME_RUNNER_KEY"];
      } else {
        process.env["ONEUPTIME_RUNNER_KEY"] = savedKey;
      }
    }
  });
});

describe("secret redaction (including split-chunk boundary)", () => {
  test("redacts registered secrets, URL credentials, token patterns, and secrets split across two pipe chunks", async () => {
    const secret: string = "ghs_SplitChunkSecretToken9876543210";
    SecretRedactor.register(secret, "repository-token");

    const streamed: Array<string> = [];

    const driver: ContainerSandboxDriver = new ContainerSandboxDriver(
      { mode: SandboxRuntimeMode.Docker },
      {
        spawnFn: () => {
          const handle: MockChildHandle = createMockChild();
          setImmediate(() => {
            // Split the secret across two chunks to test whole-output re-redaction.
            handle.stdout.write(
              "clone https://user:urlpass12345@github.com/a/b\n",
            );
            handle.stdout.write(`half1=${secret.slice(0, 14)}`);
            handle.stdout.write(`${secret.slice(14)} done\n`);
            handle.stderr.write("aws=AKIAIOSFODNN7EXAMPLE\n");
            handle.stdout.end();
            handle.stderr.end();
            handle.child.emit("exit", 0, null);
            handle.child.emit("close", 0, null);
          });
          return handle.child;
        },
      },
    );

    const result: SandboxExecutionResult = await driver.execute(
      makeRequest({
        onOutput: (chunk: string): void => {
          streamed.push(chunk);
        },
      }),
    );

    expect(result.exitCode).toBe(0);
    expect(result.output).not.toContain(secret);
    expect(result.output).not.toContain("urlpass12345");
    expect(result.output).not.toContain("AKIAIOSFODNN7EXAMPLE");
    expect(result.output).toContain("[redacted:repository-token]");
    expect(result.output).toContain("https://user:[redacted]@github.com/a/b");
    expect(result.stdout).not.toContain(secret);
    expect(result.stderr).not.toContain("AKIAIOSFODNN7EXAMPLE");
    // Streamed chunk redaction caught URL credential & AWS key immediately.
    expect(streamed.join("")).not.toContain("urlpass12345");
    expect(streamed.join("")).not.toContain("AKIAIOSFODNN7EXAMPLE");
  });

  test("preserves exact tail length across uneven pipe chunks when keepEndChars is set", async () => {
    const chunk1: string = "A".repeat(200);
    const chunk2: string = "END-MARKER";

    const driver: ContainerSandboxDriver = new ContainerSandboxDriver(
      { mode: SandboxRuntimeMode.Docker },
      {
        spawnFn: (): ChildProcess => {
          const handle: MockChildHandle = createMockChild();
          setImmediate(() => {
            handle.stdout.write(chunk1);
            handle.stdout.write(chunk2);
            handle.stdout.end();
            handle.stderr.end();
            handle.child.emit("exit", 0, null);
            handle.child.emit("close", 0, null);
          });
          return handle.child;
        },
      },
    );

    const result: SandboxExecutionResult = await driver.execute(
      makeRequest({
        keepStartChars: 0,
        keepEndChars: 50,
      }),
    );

    expect(result.exitCode).toBe(0);
    expect(result.output).toBe(`${"A".repeat(40)}${chunk2}`);
    expect(result.output.length).toBe(50);
    expect(result.leftOutChars).toBe(160);
  });
});

describe("timeout, process-group kill, abort, and container cleanup", () => {
  test("HostProcessDriver kills the entire process group (including grandchildren) on timeout", async () => {
    const workspace: string = makeTempWorkspace("host-timeout-");
    const driver: HostProcessDriver = new HostProcessDriver();

    const result: SandboxExecutionResult = await driver.execute({
      command: "sleep 30 & echo CHILD_PID=$!; wait",
      workspacePath: workspace,
      timeoutMs: 250,
    });

    expect(result.timedOut).toBe(true);
    expect(result.exitCode).toBeNull();

    const match: RegExpMatchArray | null =
      result.output.match(/CHILD_PID=(\d+)/);
    expect(match).not.toBeNull();

    const childPid: number = parseInt(match![1]!, 10);
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 100);
    });
    expect(isProcessAlive(childPid)).toBe(false);
  });

  test("ContainerSandboxDriver kills spawned process group AND runs forced container cleanup on timeout", async () => {
    const cleanedUp: Array<{ binary: string; containerName: string }> = [];

    const driver: ContainerSandboxDriver = new ContainerSandboxDriver(
      { mode: SandboxRuntimeMode.GVisor },
      {
        // Spawn a real sleep subprocess so process-group kill is genuinely exercised.
        spawnFn: (
          _binary: string,
          _args: ReadonlyArray<string>,
          options: Parameters<SpawnFunction>[2],
        ): ChildProcess => {
          return spawn("bash", ["-c", "sleep 30 & echo SUB=$!; wait"], {
            detached: options.detached,
            stdio: options.stdio,
            env: options.env,
          });
        },
        cleanupFn: async (
          binary: string,
          containerName: string,
        ): Promise<void> => {
          cleanedUp.push({ binary, containerName });
        },
      },
    );

    const result: SandboxExecutionResult = await driver.execute(
      makeRequest({
        timeoutMs: 200,
        containerName: "oneuptime-sandbox-timeout-cleanup",
      }),
    );

    expect(result.timedOut).toBe(true);
    expect(result.containerName).toBe("oneuptime-sandbox-timeout-cleanup");
    expect(cleanedUp).toEqual([
      {
        binary: "docker",
        containerName: "oneuptime-sandbox-timeout-cleanup",
      },
    ]);

    const match: RegExpMatchArray | null = result.output.match(/SUB=(\d+)/);
    if (match) {
      const subPid: number = parseInt(match[1]!, 10);
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 100);
      });
      expect(isProcessAlive(subPid)).toBe(false);
    }
  });

  test("ContainerSandboxDriver kills process group and triggers container cleanup on AbortSignal", async () => {
    const cleanedUp: Array<string> = [];
    const abortController: AbortController = new AbortController();

    const driver: ContainerSandboxDriver = new ContainerSandboxDriver(
      { mode: SandboxRuntimeMode.Podman },
      {
        spawnFn: (
          _binary: string,
          _args: ReadonlyArray<string>,
          options: Parameters<SpawnFunction>[2],
        ): ChildProcess => {
          return spawn("bash", ["-c", "sleep 30"], {
            detached: options.detached,
            stdio: options.stdio,
            env: options.env,
          });
        },
        cleanupFn: async (
          binary: string,
          containerName: string,
        ): Promise<void> => {
          cleanedUp.push(`${binary}:${containerName}`);
        },
      },
    );

    setTimeout(() => {
      abortController.abort();
    }, 100);

    const result: SandboxExecutionResult = await driver.execute(
      makeRequest({
        timeoutMs: 30_000,
        abortSignal: abortController.signal,
        containerName: "oneuptime-sandbox-abort-test",
      }),
    );

    expect(result.aborted).toBe(true);
    expect(cleanedUp).toEqual(["podman:oneuptime-sandbox-abort-test"]);
  });

  test("already-aborted AbortSignal settles immediately without spawning", async () => {
    const spawnSpy: jest.Mock = jest.fn();
    const controller: AbortController = new AbortController();
    controller.abort();

    const driver: ContainerSandboxDriver = new ContainerSandboxDriver(
      { mode: SandboxRuntimeMode.Docker },
      { spawnFn: spawnSpy },
    );

    const result: SandboxExecutionResult = await driver.execute(
      makeRequest({ abortSignal: controller.signal }),
    );

    expect(result.aborted).toBe(true);
    expect(spawnSpy).not.toHaveBeenCalled();
  });
});

describe("runtime verification and engine info parsing", () => {
  test("parseEngineInfoForRuntime handles Docker JSON, Podman JSON, and plain-text fallback", () => {
    const dockerJson: string = JSON.stringify({
      ServerVersion: "27.1.0",
      Runtimes: { runc: {}, runsc: {}, "kata-runtime": {} },
    });

    expect(parseEngineInfoForRuntime(dockerJson, null)).toEqual({
      engineVersion: "27.1.0",
      runtimeAvailable: true,
    });
    expect(parseEngineInfoForRuntime(dockerJson, "runsc")).toEqual({
      engineVersion: "27.1.0",
      runtimeAvailable: true,
    });
    expect(parseEngineInfoForRuntime(dockerJson, "kata-runtime")).toEqual({
      engineVersion: "27.1.0",
      runtimeAvailable: true,
    });
    expect(parseEngineInfoForRuntime(dockerJson, "missing-runtime")).toEqual({
      engineVersion: "27.1.0",
      runtimeAvailable: false,
    });

    const podmanJson: string = JSON.stringify({
      version: { Version: "5.2.0" },
      host: { ociRuntime: { name: "kata" } },
    });
    expect(parseEngineInfoForRuntime(podmanJson, "kata")).toEqual({
      engineVersion: "5.2.0",
      runtimeAvailable: true,
    });

    const plainText: string =
      "Client: Docker\nServer Version: 26.0.2\nRuntimes: io.containerd.runc.v2 runsc runc\n";
    expect(parseEngineInfoForRuntime(plainText, "runsc")).toEqual({
      engineVersion: "26.0.2",
      runtimeAvailable: true,
    });
    expect(parseEngineInfoForRuntime(plainText, "kata-runtime")).toEqual({
      engineVersion: "26.0.2",
      runtimeAvailable: false,
    });
  });

  test("gvisor verify() succeeds when runsc is registered and fails closed when runsc is absent", async () => {
    const availableDriver: ContainerSandboxDriver = new ContainerSandboxDriver(
      { mode: SandboxRuntimeMode.GVisor },
      {
        probeFn: async (): Promise<ProbeCommandResult> => {
          return {
            exitCode: 0,
            stdout: JSON.stringify({
              ServerVersion: "27.0.0",
              Runtimes: { runc: {}, runsc: {} },
            }),
            stderr: "",
          };
        },
      },
    );

    const ok: SandboxVerificationResult = await availableDriver.verify();
    expect(ok.verified).toBe(true);
    expect(ok.isIsolated).toBe(true);
    expect(ok.ociRuntime).toBe("runsc");
    expect(ok.engineVersion).toBe("27.0.0");

    const missingRuntimeDriver: ContainerSandboxDriver =
      new ContainerSandboxDriver(
        { mode: SandboxRuntimeMode.GVisor },
        {
          probeFn: async (): Promise<ProbeCommandResult> => {
            return {
              exitCode: 0,
              stdout: JSON.stringify({
                ServerVersion: "27.0.0",
                Runtimes: { runc: {} },
              }),
              stderr: "",
            };
          },
        },
      );

    const missing: SandboxVerificationResult =
      await missingRuntimeDriver.verify();
    expect(missing.verified).toBe(false);
    expect(missing.isIsolated).toBe(false);
    expect(missing.reason).toContain('OCI runtime "runsc"');
  });

  test("kata verify() checks kata-runtime (or kata) and fails closed if daemon is unreachable", async () => {
    const unreachable: ContainerSandboxDriver = new ContainerSandboxDriver(
      { mode: SandboxRuntimeMode.Kata, ociRuntime: "kata" },
      {
        probeFn: async (): Promise<ProbeCommandResult> => {
          return {
            exitCode: null,
            stdout: "",
            stderr: "",
            error: "spawn docker ENOENT",
          };
        },
      },
    );

    const result: SandboxVerificationResult = await unreachable.verify();
    expect(result.verified).toBe(false);
    expect(result.isIsolated).toBe(false);
    expect(result.reason).toContain("ENOENT");
  });
});

describe("Global Runner safe enablement gating (fail-closed)", () => {
  test("un-sandboxed HostProcessDriver ALWAYS refuses execution when requireIsolatedSandbox=true or on Global Runner", async () => {
    GlobalRunnerMode.setFromServer(true);
    const workspace: string = makeTempWorkspace("global-host-refusal-");

    expect(isVerifiedCodeFixSandboxActive()).toBe(false);
    expect(runsProjectAuthoredCommands()).toBe(false);

    const hostDriver: HostProcessDriver = new HostProcessDriver();
    const direct: SandboxExecutionResult = await hostDriver.execute({
      command: "echo should-never-run > LEAKED.txt",
      workspacePath: workspace,
      timeoutMs: 5_000,
      requireIsolatedSandbox: true,
    });
    expect(direct.refused).toBe(true);
    expect(direct.refusalReason).toBe(UNSANDBOXED_GLOBAL_RUNNER_REFUSAL_REASON);
    expect(fs.existsSync(path.join(workspace, "LEAKED.txt"))).toBe(false);

    const viaManager: SandboxExecutionResult =
      await RunnerSandboxManager.executeCodeFixCommand(
        {
          command: "echo should-never-run > LEAKED2.txt",
          workspacePath: workspace,
          timeoutMs: 5_000,
        },
        { isGlobalRunner: true },
      );
    expect(viaManager.refused).toBe(true);
    expect(fs.existsSync(path.join(workspace, "LEAKED2.txt"))).toBe(false);

    const viaRunBash: BashRunResult = await runBash({
      script: "echo should-never-run > LEAKED3.txt",
      timeoutInMs: 5_000,
      workspacePath: workspace,
    });
    expect(viaRunBash.success).toBe(false);
    expect(viaRunBash.errorMessage).toContain("Global Runner");
    expect(fs.existsSync(path.join(workspace, "LEAKED3.txt"))).toBe(false);
  });

  test("unverified ContainerSandboxDriver on a Global Runner stays fail-closed until verifyActiveDriver() passes", async () => {
    GlobalRunnerMode.setFromServer(true);

    const cfg: RunnerSandboxConfig = parseRunnerSandboxConfigFromEnv({
      ONEUPTIME_RUNNER_SANDBOX_MODE: "gvisor",
    });

    RunnerSandboxManager.configure(cfg, {
      probeFn: async (): Promise<ProbeCommandResult> => {
        return {
          exitCode: 0,
          stdout: JSON.stringify({
            ServerVersion: "27.1.0",
            Runtimes: { runc: {}, runsc: {} },
          }),
          stderr: "",
        };
      },
    });

    // Before verifyActiveDriver(): MUST remain disabled!
    expect(isVerifiedCodeFixSandboxActive()).toBe(false);
    expect(runsProjectAuthoredCommands()).toBe(false);
    expect(
      getRunnerSandboxCapabilityReport().canRunCodeFixCommandsOnGlobalRunner,
    ).toBe(false);

    // After verifyActiveDriver() succeeds: safely enabled!
    const verification: SandboxVerificationResult =
      await RunnerSandboxManager.verifyActiveDriver();
    expect(verification.verified).toBe(true);
    expect(isVerifiedCodeFixSandboxActive()).toBe(true);
    expect(runsProjectAuthoredCommands()).toBe(true);
    expect(
      getRunnerSandboxCapabilityReport().canRunCodeFixCommandsOnGlobalRunner,
    ).toBe(true);
  });

  test("failed verification or invalid mode on a Global Runner stays fail-closed", async () => {
    GlobalRunnerMode.setFromServer(true);

    const typoCfg: RunnerSandboxConfig = parseRunnerSandboxConfigFromEnv({
      ONEUPTIME_RUNNER_SANDBOX_MODE: "gvisro-typo",
    });
    expect(typoCfg.invalidModeValue).toBe("gvisro-typo");
    expect(typoCfg.mode).toBe(SandboxRuntimeMode.Host);

    RunnerSandboxManager.configure(typoCfg);
    const verifyTypo: SandboxVerificationResult =
      await RunnerSandboxManager.verifyActiveDriver();
    expect(verifyTypo.verified).toBe(false);
    expect(isVerifiedCodeFixSandboxActive()).toBe(false);
    expect(runsProjectAuthoredCommands()).toBe(false);

    const failedProbeCfg: RunnerSandboxConfig = parseRunnerSandboxConfigFromEnv(
      {
        ONEUPTIME_RUNNER_SANDBOX_MODE: "kata",
      },
    );
    RunnerSandboxManager.configure(failedProbeCfg, {
      probeFn: async (): Promise<ProbeCommandResult> => {
        return {
          exitCode: 1,
          stdout: "",
          stderr: "Cannot connect to the Docker daemon",
        };
      },
    });
    const verifyFailed: SandboxVerificationResult =
      await RunnerSandboxManager.verifyActiveDriver();
    expect(verifyFailed.verified).toBe(false);
    expect(isVerifiedCodeFixSandboxActive()).toBe(false);
    expect(runsProjectAuthoredCommands()).toBe(false);
  });

  test("Global Runner with verified gVisor sandbox safely enables BuildVerification and routes setup/test through hardened container argv", async () => {
    GlobalRunnerMode.setFromServer(true);
    const workspace: string = makeGitWorkspace();
    const spawnedInvocations: Array<{
      binary: string;
      args: ReadonlyArray<string>;
    }> = [];

    const cfg: RunnerSandboxConfig = parseRunnerSandboxConfigFromEnv({
      ONEUPTIME_RUNNER_SANDBOX_MODE: "gvisor",
      ONEUPTIME_RUNNER_SANDBOX_EGRESS_NETWORK: "oneuptime-egress",
      ONEUPTIME_RUNNER_SANDBOX_ALLOWED_EGRESS_HOSTS: "registry.npmjs.org",
    });

    RunnerSandboxManager.configure(cfg, {
      probeFn: async (): Promise<ProbeCommandResult> => {
        return {
          exitCode: 0,
          stdout: JSON.stringify({
            ServerVersion: "27.2.0",
            Runtimes: { runsc: {} },
          }),
          stderr: "",
        };
      },
      spawnFn: (binary: string, args: ReadonlyArray<string>): ChildProcess => {
        spawnedInvocations.push({ binary, args: [...args] });
        const handle: MockChildHandle = createMockChild();
        setImmediate(() => {
          handle.stdout.write("sandboxed command ok\n");
          handle.stdout.end();
          handle.stderr.end();
          handle.child.emit("exit", 0, null);
          handle.child.emit("close", 0, null);
        });
        return handle.child;
      },
    });

    await RunnerSandboxManager.verifyActiveDriver();
    expect(runsProjectAuthoredCommands()).toBe(true);

    const outcome: VerificationOutcome =
      await BuildVerification.verifyWithRepairs({
        repo: {
          setupCommand: "npm ci",
          buildCommand: "npm run build",
          testCommand: "npm test",
        },
        repositoryPath: workspace,
        agent: {
          name: "Stub",
          initialize: async (): Promise<void> => {},
          executeTask: async (): Promise<CodeAgentResult> => {
            throw new Error("not expected");
          },
          onProgress: (): void => {},
          isAvailable: async (): Promise<boolean> => {
            return true;
          },
          abort: async (): Promise<void> => {},
          cleanup: async (): Promise<void> => {},
        },
        originalPrompt: "Fix bug",
        log: async (): Promise<void> => {},
      });

    expect(outcome.status).toBe(FixVerificationStatus.Passed);
    expect(spawnedInvocations).toHaveLength(3);

    // 1) setupCommand gets allowlisted egress network
    expect(spawnedInvocations[0]!.binary).toBe("docker");
    expect(spawnedInvocations[0]!.args).toContain("--runtime=runsc");
    expect(spawnedInvocations[0]!.args).toContain("--read-only");
    expect(spawnedInvocations[0]!.args).toContain("--cap-drop=ALL");
    expect(spawnedInvocations[0]!.args).toContain(
      "--security-opt=no-new-privileges",
    );
    expect(spawnedInvocations[0]!.args).toContain("--network=oneuptime-egress");
    expect(spawnedInvocations[0]!.args.slice(-2)).toEqual(["-c", "npm ci"]);

    // 2) buildCommand and 3) testCommand MUST be strictly --network=none
    expect(spawnedInvocations[1]!.args).toContain("--network=none");
    expect(spawnedInvocations[1]!.args.slice(-2)).toEqual([
      "-c",
      "npm run build",
    ]);
    expect(spawnedInvocations[2]!.args).toContain("--network=none");
    expect(spawnedInvocations[2]!.args.slice(-2)).toEqual(["-c", "npm test"]);
  });

  test("Global Runner with verified Kata sandbox safely advertises and runs InHouseCodeAgent run_command inside the sandbox", async () => {
    GlobalRunnerMode.setFromServer(true);
    const workspace: string = makeGitWorkspace();
    const spawnedInvocations: Array<{
      binary: string;
      args: ReadonlyArray<string>;
    }> = [];

    const cfg: RunnerSandboxConfig = parseRunnerSandboxConfigFromEnv({
      ONEUPTIME_RUNNER_SANDBOX_MODE: "kata",
      ONEUPTIME_RUNNER_SANDBOX_RUNTIME: "kata",
    });

    RunnerSandboxManager.configure(cfg, {
      probeFn: async (): Promise<ProbeCommandResult> => {
        return {
          exitCode: 0,
          stdout: JSON.stringify({
            ServerVersion: "27.2.0",
            Runtimes: { kata: {} },
          }),
          stderr: "",
        };
      },
      spawnFn: (binary: string, args: ReadonlyArray<string>): ChildProcess => {
        spawnedInvocations.push({ binary, args: [...args] });
        const handle: MockChildHandle = createMockChild();
        setImmediate(() => {
          handle.stdout.write("all 12 tests passed\n");
          handle.stdout.end();
          handle.stderr.end();
          handle.child.emit("exit", 0, null);
          handle.child.emit("close", 0, null);
        });
        return handle.child;
      },
    });

    await RunnerSandboxManager.verifyActiveDriver();

    let advertisedTools: Array<string> = [];
    let callCount: number = 0;

    const fakeServer: CodeAgentServer = {
      llmCompletion: async (payload: {
        tools?: Array<{ name: string }> | undefined;
      }) => {
        callCount++;
        if (callCount === 1) {
          advertisedTools = (payload.tools || []).map(
            (t: { name: string }): string => {
              return t.name;
            },
          );
          return {
            content: "",
            toolCalls: [
              {
                id: "call-1",
                name: "run_command",
                arguments: { command: "npm test" },
              } as unknown as LLMToolCall,
            ],
            stopReason: "tool_use",
            budget: {
              completionCallsUsed: 1,
              maxCompletionCalls: 20,
              outputTokensUsed: 50,
              maxOutputTokens: 100_000,
            },
            limits: null,
            contextWindowTokens: null,
          };
        }
        return {
          content: "Verified with tests.",
          toolCalls: [],
          stopReason: "stop",
          budget: {
            completionCallsUsed: 2,
            maxCompletionCalls: 20,
            outputTokensUsed: 100,
            maxOutputTokens: 100_000,
          },
          limits: null,
          contextWindowTokens: null,
        };
      },
      updateTaskStatus: async (): Promise<void> => {},
      getTelemetryTools: async () => {
        return {
          tools: [],
          services: [],
          repository: "",
          reason: null,
          budget: null,
          limits: null,
        };
      },
      runTelemetryTool: async () => {
        return {
          output: "",
          citationLabel: "",
          rowCount: 0,
          isTruncated: false,
          budget: null,
          limits: null,
        };
      },
    };

    const agent: InHouseCodeAgent = new InHouseCodeAgent({
      server: fakeServer,
    });
    await agent.initialize({ taskId: "task-kata-1" });
    const result: CodeAgentResult = await agent.executeTask({
      workingDirectory: workspace,
      prompt: "Run the tests.",
      timeoutMs: 60_000,
    });
    await agent.cleanup();

    expect(result.success).toBe(true);
    expect(advertisedTools).toContain("run_command");
    expect(spawnedInvocations).toHaveLength(1);
    expect(spawnedInvocations[0]!.binary).toBe("docker");
    expect(spawnedInvocations[0]!.args).toContain("--runtime=kata");
    expect(spawnedInvocations[0]!.args).toContain("--read-only");
    expect(spawnedInvocations[0]!.args).toContain("--cap-drop=ALL");
    expect(spawnedInvocations[0]!.args).toContain(
      "--security-opt=no-new-privileges",
    );
    expect(spawnedInvocations[0]!.args).toContain("--network=none");
    expect(spawnedInvocations[0]!.args).toContain(
      "oneuptime.sandbox.job=task-kata-1",
    );
    expect(result.logs.join("\n")).toContain("all 12 tests passed");
  });

  test("passing HostProcessDriver override on a Global Runner is still refused", async () => {
    GlobalRunnerMode.setFromServer(true);
    const workspace: string = makeTempWorkspace("global-override-refuse-");

    // Even if active manager has a verified container driver, overriding with HostProcessDriver MUST fail closed.
    const verifiedContainer: ContainerSandboxDriver =
      new ContainerSandboxDriver({ mode: SandboxRuntimeMode.GVisor });
    RunnerSandboxManager.setActiveDriverForTesting({
      driver: verifiedContainer,
      verification: {
        verified: true,
        mode: SandboxRuntimeMode.GVisor,
        isIsolated: true,
        engineBinary: "docker",
        engineVersion: "27.0.0",
        ociRuntime: "runsc",
        checkedAt: new Date().toISOString(),
        reason: null,
      },
    });

    const res: CommandRunResult = await BuildVerification.runCommand({
      command: { label: "test", command: "echo leaked > LEAK.txt" },
      repositoryPath: workspace,
      sandboxDriver: new HostProcessDriver(),
    });

    expect(res.passed).toBe(false);
    expect(res.outputTail).toContain("Global Runner");
    expect(fs.existsSync(path.join(workspace, "LEAK.txt"))).toBe(false);
  });
});

describe("capability reporting, env parsing, and heartbeat advertisement", () => {
  test("parseRunnerSandboxConfigFromEnv parses and clamps all env variables deterministically", () => {
    const cfg: RunnerSandboxConfig = parseRunnerSandboxConfigFromEnv({
      ONEUPTIME_RUNNER_SANDBOX_MODE: "PODMAN",
      ONEUPTIME_RUNNER_SANDBOX_IMAGE: "custom/sandbox:v2",
      ONEUPTIME_RUNNER_SANDBOX_ENGINE_BINARY: "/usr/local/bin/podman",
      ONEUPTIME_RUNNER_SANDBOX_RUNTIME: "crun",
      ONEUPTIME_RUNNER_SANDBOX_USER: "2000:2000",
      ONEUPTIME_RUNNER_SANDBOX_PIDS_LIMIT: "999999",
      ONEUPTIME_RUNNER_SANDBOX_CPUS: "0.01",
      ONEUPTIME_RUNNER_SANDBOX_MEMORY_MB: "512",
      ONEUPTIME_RUNNER_SANDBOX_TMPFS_SIZE_MB: "10",
      ONEUPTIME_RUNNER_SANDBOX_TMPFS_NOEXEC: "false",
      ONEUPTIME_RUNNER_SANDBOX_NETWORK_POLICY: "allowlisted-egress",
      ONEUPTIME_RUNNER_SANDBOX_EGRESS_NETWORK: "sandbox-net",
      ONEUPTIME_RUNNER_SANDBOX_ALLOWED_EGRESS_HOSTS:
        "registry.npmjs.org, pypi.org, registry.npmjs.org",
      ONEUPTIME_RUNNER_SANDBOX_EGRESS_PROXY_URL: "http://proxy.internal:3128",
      ONEUPTIME_RUNNER_SANDBOX_SECCOMP_PROFILE: "/etc/seccomp.json",
      ONEUPTIME_RUNNER_SANDBOX_ENV_ALLOWLIST: "FOO_FLAG, BAR_FLAG",
    });

    expect(cfg.mode).toBe(SandboxRuntimeMode.Podman);
    expect(cfg.invalidModeValue).toBeNull();
    expect(cfg.image).toBe("custom/sandbox:v2");
    expect(cfg.engineBinary).toBe("/usr/local/bin/podman");
    expect(cfg.ociRuntime).toBe("crun");
    expect(cfg.user).toBe("2000:2000");
    // Clamped to bounds
    expect(cfg.pidsLimit).toBe(4096);
    expect(cfg.cpus).toBe(0.25);
    expect(cfg.memoryMb).toBe(512);
    expect(cfg.memorySwapMb).toBe(512);
    expect(cfg.tmpfsSizeMb).toBe(32);
    expect(cfg.tmpfsNoExec).toBe(false);
    expect(cfg.defaultNetworkPolicy).toBe(
      SandboxNetworkPolicy.AllowlistedEgress,
    );
    expect(cfg.egressNetwork).toBe("sandbox-net");
    expect(cfg.allowedEgressHosts).toEqual(["registry.npmjs.org", "pypi.org"]);
    expect(cfg.egressProxyUrl).toBe("http://proxy.internal:3128");
    expect(cfg.seccompProfile).toBe("/etc/seccomp.json");
    expect(cfg.extraEnvAllowlist).toEqual(["FOO_FLAG", "BAR_FLAG"]);

    expect(parseSandboxRuntimeMode("unknown").invalidRawValue).toBe("unknown");
    expect(parseSandboxNetworkPolicy("invalid")).toBe(
      SandboxNetworkPolicy.None,
    );
  });

  test("capability reports explicitly distinguish HostProcessDriver vs unverified vs verified ContainerSandboxDriver", async () => {
    const hostReport: RunnerSandboxCapabilityReport =
      new HostProcessDriver().getCapabilityReport();

    expect(hostReport.mode).toBe(SandboxRuntimeMode.Host);
    expect(hostReport.isIsolated).toBe(false);
    expect(hostReport.canRunCodeFixCommandsOnGlobalRunner).toBe(false);
    expect(hostReport.posture).toEqual(
      expect.objectContaining({
        isIsolated: false,
        readOnlyRootfs: false,
        ephemeralWorkspaceOnly: false,
        nonRootUser: false,
        droppedCapabilities: false,
        noNewPrivileges: false,
        pidsLimited: false,
        cpuLimited: false,
        memoryLimited: false,
        tmpfsLimited: false,
        networkIsolatedByDefault: false,
      }),
    );

    const gvisorDriver: ContainerSandboxDriver = new ContainerSandboxDriver(
      { mode: SandboxRuntimeMode.GVisor },
      {
        probeFn: async (): Promise<ProbeCommandResult> => {
          return {
            exitCode: 0,
            stdout: JSON.stringify({
              ServerVersion: "27.3.0",
              Runtimes: { runsc: {} },
            }),
            stderr: "",
          };
        },
      },
    );

    const unverifiedReport: RunnerSandboxCapabilityReport =
      gvisorDriver.getCapabilityReport(null);
    expect(unverifiedReport.isIsolated).toBe(true);
    expect(unverifiedReport.verified).toBe(false);
    expect(unverifiedReport.canRunCodeFixCommandsOnGlobalRunner).toBe(false);

    const verification: SandboxVerificationResult = await gvisorDriver.verify();
    const verifiedReport: RunnerSandboxCapabilityReport =
      gvisorDriver.getCapabilityReport(verification);

    expect(verifiedReport.isIsolated).toBe(true);
    expect(verifiedReport.verified).toBe(true);
    expect(verifiedReport.canRunCodeFixCommandsOnGlobalRunner).toBe(true);
    expect(verifiedReport.posture).toEqual(
      expect.objectContaining({
        mode: SandboxRuntimeMode.GVisor,
        isIsolated: true,
        readOnlyRootfs: true,
        ephemeralWorkspaceOnly: true,
        nonRootUser: true,
        droppedCapabilities: true,
        noNewPrivileges: true,
        pidsLimited: true,
        cpuLimited: true,
        memoryLimited: true,
        tmpfsLimited: true,
        networkIsolatedByDefault: true,
        ociRuntime: "runsc",
      }),
    );
  });

  test("Heartbeat.getHostInfo advertises codeAgentSandbox capability report on non-kubernetes-agent Runners", async () => {
    jest.spyOn(KubernetesAgentMode, "isActive").mockReturnValue(false);

    const gvisorCfg: RunnerSandboxConfig = parseRunnerSandboxConfigFromEnv({
      ONEUPTIME_RUNNER_SANDBOX_MODE: "gvisor",
    });
    RunnerSandboxManager.configure(gvisorCfg, {
      probeFn: async (): Promise<ProbeCommandResult> => {
        return {
          exitCode: 0,
          stdout: JSON.stringify({
            ServerVersion: "27.3.0",
            Runtimes: { runsc: {} },
          }),
          stderr: "",
        };
      },
    });
    await RunnerSandboxManager.verifyActiveDriver();

    const hostInfo: JSONObject = await getHostInfo();
    const report: RunnerSandboxCapabilityReport = hostInfo[
      RUNNER_SANDBOX_HOST_INFO_KEY
    ] as unknown as RunnerSandboxCapabilityReport;

    expect(report).toBeDefined();
    expect(report.mode).toBe(SandboxRuntimeMode.GVisor);
    expect(report.isIsolated).toBe(true);
    expect(report.verified).toBe(true);
    expect(report.canRunCodeFixCommandsOnGlobalRunner).toBe(true);
  });
});
