import { ChildProcess, spawn } from "child_process";
import { randomBytes } from "crypto";
import path from "path";
import {
  CODE_FIX_PIPELINE_ENVIRONMENT_NAMES,
  getCodeFixCommandEnvironment,
  isRunnerOwnEnvironmentName,
  withoutRunnerOwnEnvironment,
} from "../Utils/RunnerOwnEnvironment";
import SecretRedactor from "../Utils/SecretRedactor";

/*
 * PLUGGABLE SANDBOX DRIVER FOR RUNNER CODE-AGENT & VERIFICATION EXECUTION.
 *
 * `CodeAgentWorkspaceGuard` is a guard against accidental model mistakes, NOT a
 * sandbox: executing `bash -c` directly on the Runner host exposes the host's
 * filesystem, network, processes and other tenants' runs. Because of that,
 * Global Runners previously disabled `run_command` and `BuildVerification`
 * completely.
 *
 * This module introduces a pluggable `RunnerSandboxDriver` abstraction with:
 *
 *   - `ContainerSandboxDriver`: per-job container/microVM isolation across
 *     `docker`, `podman`, `gvisor` (`--runtime=runsc`), and `kata`
 *     (`--runtime=kata-runtime` / `kata`), enforcing:
 *       * read-only rootfs (`--read-only`)
 *       * ephemeral workspace bind-mount ONLY (no host root, no docker socket)
 *       * bounded `/tmp` tmpfs (`--tmpfs /tmp:rw,noexec,nosuid,nodev,size=<N>m`)
 *       * non-root UID/GID (`--user <uid:gid>`, root/0 always refused)
 *       * dropped capabilities (`--cap-drop=ALL`)
 *       * no privilege escalation (`--security-opt=no-new-privileges`)
 *       * resource caps (`--pids-limit`, `--cpus`, `--memory`, `--memory-swap`)
 *       * network isolation (`--network=none` default; optional allowlisted
 *         egress only when explicitly configured with a dedicated non-host
 *         network and validated public host allowlist)
 *       * strict environment allowlist + hard credential denylist
 *       * output secret redaction (per-chunk and final assembled output)
 *       * process-group timeout kill + forced container cleanup (`rm -f`)
 *       * explicit runtime verification (`verify()`) and capability reporting
 *
 *   - `HostProcessDriver`: explicit fallback for self-hosted Project Runners
 *     without a container runtime. Declares every isolation posture flag as
 *     `false` and REFUSES to execute when `requireIsolatedSandbox` is set
 *     (fail-closed on Global Runners).
 */

export const RUNNER_SANDBOX_HOST_INFO_KEY: string = "codeAgentSandbox";

export enum SandboxRuntimeMode {
  Host = "host",
  Docker = "docker",
  Podman = "podman",
  GVisor = "gvisor",
  Kata = "kata",
}

export enum SandboxNetworkPolicy {
  None = "none",
  AllowlistedEgress = "allowlisted-egress",
}

export type ContainerSandboxMode =
  | SandboxRuntimeMode.Docker
  | SandboxRuntimeMode.Podman
  | SandboxRuntimeMode.GVisor
  | SandboxRuntimeMode.Kata;

export const DEFAULT_SANDBOX_IMAGE: string = "node:22-bookworm-slim";
export const DEFAULT_SANDBOX_WORKSPACE_MOUNT: string = "/workspace";
export const DEFAULT_SANDBOX_USER: string = "65532:65532";

export const DEFAULT_SANDBOX_PIDS_LIMIT: number = 256;
export const MIN_SANDBOX_PIDS_LIMIT: number = 16;
export const MAX_SANDBOX_PIDS_LIMIT: number = 4096;

export const DEFAULT_SANDBOX_CPUS: number = 2;
export const MIN_SANDBOX_CPUS: number = 0.25;
export const MAX_SANDBOX_CPUS: number = 16;

export const DEFAULT_SANDBOX_MEMORY_MB: number = 2048;
export const MIN_SANDBOX_MEMORY_MB: number = 128;
export const MAX_SANDBOX_MEMORY_MB: number = 32768;

export const DEFAULT_SANDBOX_TMPFS_SIZE_MB: number = 512;
export const MIN_SANDBOX_TMPFS_SIZE_MB: number = 32;
export const MAX_SANDBOX_TMPFS_SIZE_MB: number = 8192;

export const DEFAULT_GVISOR_RUNTIME: string = "runsc";
export const DEFAULT_KATA_RUNTIME: string = "kata-runtime";

export const CONTAINER_REMOVE_TIMEOUT_MS: number = 5_000;
export const SANDBOX_VERIFY_TIMEOUT_MS: number = 10_000;

export const UNSANDBOXED_GLOBAL_RUNNER_REFUSAL_REASON: string =
  "Refused: un-sandboxed host command execution is not permitted on a Global Runner. Configure and verify a container or microVM sandbox driver (docker, podman, gvisor, or kata) to enable command execution.";

/*
 * Safe non-secret environment variables that may be forwarded from a caller
 * into an isolated container sandbox. Sensitive credentials are additionally
 * rejected by `isBlockedSandboxEnvironmentName`, even if added via
 * `ONEUPTIME_RUNNER_SANDBOX_ENV_ALLOWLIST`.
 */
export const DEFAULT_CONTAINER_ENV_ALLOWLIST: ReadonlyArray<string> = [
  "NODE_ENV",
  "TZ",
  "LANG",
  "LC_ALL",
  "TERM",
  "FORCE_COLOR",
  "NO_COLOR",
  "NPM_CONFIG_CACHE",
  "PIP_CACHE_DIR",
  "GOPATH",
  "GOCACHE",
  "CARGO_HOME",
  "RUSTUP_HOME",
  "PYTHONPATH",
  "PYTHONDONTWRITEBYTECODE",
  "RUST_BACKTRACE",
  "GOFLAGS",
];

// Explicit variable names that must NEVER enter a sandbox container.
const BLOCKED_SANDBOX_ENV_EXACT_NAMES: ReadonlySet<string> = new Set<string>([
  ...CODE_FIX_PIPELINE_ENVIRONMENT_NAMES.map((name: string): string => {
    return name.toUpperCase();
  }),
  "GOOGLE_APPLICATION_CREDENTIALS",
  "KUBECONFIG",
  "CONTAINER_HOST",
  "LD_PRELOAD",
  "LD_LIBRARY_PATH",
  "DYLD_INSERT_LIBRARIES",
  "DYLD_LIBRARY_PATH",
  "NODE_OPTIONS",
  "BASH_ENV",
  "ENV",
  "PROMPT_COMMAND",
  "IFS",
]);

const BLOCKED_SANDBOX_ENV_PREFIXES: ReadonlyArray<string> = [
  "AWS_",
  "AZURE_",
  "GCP_",
  "GOOGLE_CLOUD_",
  "DOCKER_",
  "PODMAN_",
  "KUBERNETES_",
  "GH_",
  "GITHUB_",
  "GITLAB_",
  "GL_",
  "NPM_TOKEN",
  "ONEUPTIME_",
];

const BLOCKED_SANDBOX_ENV_SUBSTRINGS: ReadonlyArray<string> = [
  "SECRET",
  "PASSWORD",
  "PASSWD",
  "TOKEN",
  "PRIVATE_KEY",
  "API_KEY",
  "ACCESS_KEY",
  "CREDENTIAL",
  "AUTH",
  "COOKIE",
];

// Host directories that must NEVER be bind-mounted as a job workspace.
const FORBIDDEN_WORKSPACE_ROOTS: ReadonlyArray<string> = [
  "/",
  "/bin",
  "/boot",
  "/dev",
  "/etc",
  "/lib",
  "/lib64",
  "/proc",
  "/root",
  "/run",
  "/sbin",
  "/sys",
  "/usr",
  "/var/run",
];

// Sensitive subtrees whose descendants must also never be mounted.
const FORBIDDEN_WORKSPACE_PREFIXES: ReadonlyArray<string> = [
  "/proc/",
  "/sys/",
  "/dev/",
  "/etc/",
  "/root/",
  "/var/run/",
  "/run/secrets/",
];

const FORBIDDEN_EGRESS_NETWORKS: ReadonlySet<string> = new Set<string>([
  "host",
  "none",
  "default",
  "bridge",
  "slirp4netns",
  "pasta",
]);

const VALID_IMAGE_PATTERN: RegExp = /^[A-Za-z0-9][A-Za-z0-9._/:@-]{0,255}$/;
const VALID_RUNTIME_PATTERN: RegExp = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const VALID_NETWORK_PATTERN: RegExp = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const VALID_USER_SEGMENT_PATTERN: RegExp = /^[A-Za-z0-9_.-]{1,64}$/;
const VALID_ENV_NAME_PATTERN: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;
const VALID_HOSTNAME_PATTERN: RegExp =
  /^(?:\*\.)?[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$/i;
const DIGITS_ONLY_PATTERN: RegExp = /^\d+$/;
const WHITESPACE_PATTERN: RegExp = /\s/;
const IPV4_LITERAL_PATTERN: RegExp = /^\d{1,3}(?:\.\d{1,3}){3}$/;

export interface ValidationOutcome {
  valid: boolean;
  reason: string | null;
}

export interface RunnerSandboxConfig {
  mode: SandboxRuntimeMode;
  // Non-null when ONEUPTIME_RUNNER_SANDBOX_MODE held an unrecognized value.
  invalidModeValue: string | null;
  engineBinary: string | null;
  ociRuntime: string | null;
  image: string;
  workspaceMountPath: string;
  user: string;
  pidsLimit: number;
  cpus: number;
  memoryMb: number;
  memorySwapMb: number;
  tmpfsSizeMb: number;
  tmpfsNoExec: boolean;
  defaultNetworkPolicy: SandboxNetworkPolicy;
  egressNetwork: string | null;
  allowedEgressHosts: Array<string>;
  egressProxyUrl: string | null;
  seccompProfile: string | null;
  extraEnvAllowlist: Array<string>;
}

export interface ContainerSandboxConfig {
  mode: ContainerSandboxMode;
  engineBinary?: string | null | undefined;
  ociRuntime?: string | null | undefined;
  image?: string | undefined;
  workspaceMountPath?: string | undefined;
  user?: string | undefined;
  pidsLimit?: number | undefined;
  cpus?: number | undefined;
  memoryMb?: number | undefined;
  memorySwapMb?: number | undefined;
  tmpfsSizeMb?: number | undefined;
  tmpfsNoExec?: boolean | undefined;
  defaultNetworkPolicy?: SandboxNetworkPolicy | undefined;
  egressNetwork?: string | null | undefined;
  allowedEgressHosts?: Array<string> | undefined;
  egressProxyUrl?: string | null | undefined;
  seccompProfile?: string | null | undefined;
  extraEnvAllowlist?: Array<string> | undefined;
}

export interface SandboxPosture {
  readonly mode: SandboxRuntimeMode;
  readonly isIsolated: boolean;
  readonly readOnlyRootfs: boolean;
  readonly ephemeralWorkspaceOnly: boolean;
  readonly nonRootUser: boolean;
  readonly droppedCapabilities: boolean;
  readonly noNewPrivileges: boolean;
  readonly pidsLimited: boolean;
  readonly cpuLimited: boolean;
  readonly memoryLimited: boolean;
  readonly tmpfsLimited: boolean;
  readonly networkIsolatedByDefault: boolean;
  readonly allowlistedEgressConfigured: boolean;
  readonly ociRuntime: string | null;
  readonly image: string | null;
  readonly user: string | null;
}

export interface SandboxVerificationResult {
  readonly verified: boolean;
  readonly mode: SandboxRuntimeMode;
  readonly isIsolated: boolean;
  readonly engineBinary: string | null;
  readonly engineVersion: string | null;
  readonly ociRuntime: string | null;
  readonly checkedAt: string;
  readonly reason: string | null;
}

export interface RunnerSandboxCapabilityReport {
  readonly mode: SandboxRuntimeMode;
  readonly isIsolated: boolean;
  readonly verified: boolean;
  readonly canRunCodeFixCommandsOnGlobalRunner: boolean;
  readonly posture: SandboxPosture;
  readonly verification: SandboxVerificationResult | null;
}

export interface SandboxExecutionRequest {
  command: string;
  workspacePath: string;
  timeoutMs: number;
  env?: NodeJS.ProcessEnv | undefined;
  networkPolicy?: SandboxNetworkPolicy | undefined;
  requireIsolatedSandbox?: boolean | undefined;
  /*
   * Whether to scrub output through SecretRedactor at capture and once more
   * as a whole. Defaults to true. RunBash sets false because RunbookExecutor
   * applies its own runbook-secret + Runner-credential redaction without
   * masking operator-provided environment values.
   */
  redactSecrets?: boolean | undefined;
  /*
   * When set, wait at most this many milliseconds after "exit" for stdio
   * pipes to close before settling anyway (prevents lingering background
   * grandchildren from hanging verification or code-agent commands).
   * When omitted, wait for stream "close".
   */
  stdioDrainGraceMs?: number | undefined;
  /*
   * When true, reap any surviving descendants in the spawned process group
   * when stdio closes (matches RunBash's cleanup contract).
   */
  reapProcessGroupOnClose?: boolean | undefined;
  /*
   * Combined output bounds. When both keepStartChars and keepEndChars are
   * omitted, combined output is kept whole (subject to maxStdoutBytes /
   * maxStderrBytes if provided).
   */
  keepStartChars?: number | undefined;
  keepEndChars?: number | undefined;
  maxStdoutBytes?: number | undefined;
  maxStderrBytes?: number | undefined;
  onOutput?: ((chunk: string) => void) | undefined;
  onStdout?: ((chunk: string) => void) | undefined;
  onStderr?: ((chunk: string) => void) | undefined;
  abortSignal?: AbortSignal | undefined;
  jobId?: string | undefined;
  // Deterministic container name override for unit tests.
  containerName?: string | undefined;
  /*
   * HostProcessDriver only: when true (default for code-fix commands), use
   * getCodeFixCommandEnvironment (sets CI=true, strips git askpass + Runner
   * own env). When false (RunBash), use withoutRunnerOwnEnvironment so
   * runbook inputs and KUBECONFIG survive untouched.
   */
  applyCodeFixEnvironment?: boolean | undefined;
}

export interface SandboxExecutionResult {
  exitCode: number | null;
  signal: NodeJS.Signals | null;
  output: string;
  stdout: string;
  stderr: string;
  timedOut: boolean;
  aborted: boolean;
  refused: boolean;
  refusalReason: string | null;
  spawnError: string | null;
  leftOutChars: number;
  driverMode: SandboxRuntimeMode;
  isIsolated: boolean;
  resolvedNetworkPolicy: SandboxNetworkPolicy;
  containerName: string | null;
}

export interface ContainerRunSpec {
  binary: string;
  args: Array<string>;
  containerName: string;
  resolvedWorkspacePath: string;
  resolvedNetworkPolicy: SandboxNetworkPolicy;
  effectiveEnv: Record<string, string>;
}

export interface ProbeCommandResult {
  exitCode: number | null;
  stdout: string;
  stderr: string;
  error?: string | undefined;
}

export type SpawnFunction = (
  command: string,
  args: ReadonlyArray<string>,
  options: {
    cwd?: string | undefined;
    detached?: boolean | undefined;
    stdio: ["ignore", "pipe", "pipe"];
    env?: NodeJS.ProcessEnv | undefined;
  },
) => ChildProcess;

export type ProbeFunction = (
  binary: string,
  args: ReadonlyArray<string>,
  timeoutMs: number,
) => Promise<ProbeCommandResult>;

export type ContainerCleanupFunction = (
  binary: string,
  containerName: string,
) => Promise<void>;

export interface RunnerSandboxDriver {
  readonly name: string;
  readonly mode: SandboxRuntimeMode;
  readonly posture: SandboxPosture;
  verify(): Promise<SandboxVerificationResult>;
  execute(request: SandboxExecutionRequest): Promise<SandboxExecutionResult>;
  getCapabilityReport(
    verification?: SandboxVerificationResult | null,
  ): RunnerSandboxCapabilityReport;
}

export function isIsolatedSandboxMode(
  mode: SandboxRuntimeMode,
): mode is ContainerSandboxMode {
  return (
    mode === SandboxRuntimeMode.Docker ||
    mode === SandboxRuntimeMode.Podman ||
    mode === SandboxRuntimeMode.GVisor ||
    mode === SandboxRuntimeMode.Kata
  );
}

export function parseSandboxRuntimeMode(value: string | null | undefined): {
  mode: SandboxRuntimeMode;
  invalidRawValue: string | null;
} {
  if (value === undefined || value === null || value.trim() === "") {
    return { mode: SandboxRuntimeMode.Host, invalidRawValue: null };
  }

  const normalized: string = value.trim().toLowerCase();

  switch (normalized) {
    case SandboxRuntimeMode.Host:
      return { mode: SandboxRuntimeMode.Host, invalidRawValue: null };
    case SandboxRuntimeMode.Docker:
      return { mode: SandboxRuntimeMode.Docker, invalidRawValue: null };
    case SandboxRuntimeMode.Podman:
      return { mode: SandboxRuntimeMode.Podman, invalidRawValue: null };
    case SandboxRuntimeMode.GVisor:
      return { mode: SandboxRuntimeMode.GVisor, invalidRawValue: null };
    case SandboxRuntimeMode.Kata:
      return { mode: SandboxRuntimeMode.Kata, invalidRawValue: null };
    default:
      return {
        mode: SandboxRuntimeMode.Host,
        invalidRawValue: value.trim(),
      };
  }
}

export function parseSandboxNetworkPolicy(
  value: string | null | undefined,
): SandboxNetworkPolicy {
  const normalized: string = (value || "").trim().toLowerCase();

  if (normalized === SandboxNetworkPolicy.AllowlistedEgress) {
    return SandboxNetworkPolicy.AllowlistedEgress;
  }

  return SandboxNetworkPolicy.None;
}

export function parseCommaSeparatedList(
  value: string | null | undefined,
): Array<string> {
  if (!value) {
    return [];
  }

  const items: Array<string> = [];

  for (const part of value.split(",")) {
    const trimmed: string = part.trim();

    if (trimmed && !items.includes(trimmed)) {
      items.push(trimmed);
    }
  }

  return items;
}

function parseBoundedNumber(data: {
  raw: string | undefined;
  defaultValue: number;
  min: number;
  max: number;
  integer?: boolean | undefined;
}): number {
  if (data.raw === undefined || data.raw.trim() === "") {
    return data.defaultValue;
  }

  const parsed: number = Number(data.raw.trim());

  if (!Number.isFinite(parsed)) {
    return data.defaultValue;
  }

  const clamped: number = Math.min(data.max, Math.max(data.min, parsed));

  return data.integer ? Math.floor(clamped) : clamped;
}

function parseBooleanWithDefault(
  raw: string | undefined,
  defaultValue: boolean,
): boolean {
  if (raw === undefined || raw.trim() === "") {
    return defaultValue;
  }

  const normalized: string = raw.trim().toLowerCase();

  if (["true", "1", "yes", "on"].includes(normalized)) {
    return true;
  }

  if (["false", "0", "no", "off"].includes(normalized)) {
    return false;
  }

  return defaultValue;
}

export function parseRunnerSandboxConfigFromEnv(
  env: NodeJS.ProcessEnv = process.env,
): RunnerSandboxConfig {
  const parsedMode: {
    mode: SandboxRuntimeMode;
    invalidRawValue: string | null;
  } = parseSandboxRuntimeMode(env["ONEUPTIME_RUNNER_SANDBOX_MODE"]);

  const memoryMb: number = parseBoundedNumber({
    raw: env["ONEUPTIME_RUNNER_SANDBOX_MEMORY_MB"],
    defaultValue: DEFAULT_SANDBOX_MEMORY_MB,
    min: MIN_SANDBOX_MEMORY_MB,
    max: MAX_SANDBOX_MEMORY_MB,
    integer: true,
  });

  const engineBinaryRaw: string = (
    env["ONEUPTIME_RUNNER_SANDBOX_ENGINE_BINARY"] || ""
  ).trim();
  const ociRuntimeRaw: string = (
    env["ONEUPTIME_RUNNER_SANDBOX_RUNTIME"] || ""
  ).trim();
  const imageRaw: string = (env["ONEUPTIME_RUNNER_SANDBOX_IMAGE"] || "").trim();
  const userRaw: string = (env["ONEUPTIME_RUNNER_SANDBOX_USER"] || "").trim();
  const egressNetworkRaw: string = (
    env["ONEUPTIME_RUNNER_SANDBOX_EGRESS_NETWORK"] || ""
  ).trim();
  const egressProxyRaw: string = (
    env["ONEUPTIME_RUNNER_SANDBOX_EGRESS_PROXY_URL"] || ""
  ).trim();
  const seccompRaw: string = (
    env["ONEUPTIME_RUNNER_SANDBOX_SECCOMP_PROFILE"] || ""
  ).trim();

  return {
    mode: parsedMode.mode,
    invalidModeValue: parsedMode.invalidRawValue,
    engineBinary: engineBinaryRaw || null,
    ociRuntime: ociRuntimeRaw || null,
    image: imageRaw || DEFAULT_SANDBOX_IMAGE,
    workspaceMountPath: DEFAULT_SANDBOX_WORKSPACE_MOUNT,
    user: userRaw || DEFAULT_SANDBOX_USER,
    pidsLimit: parseBoundedNumber({
      raw: env["ONEUPTIME_RUNNER_SANDBOX_PIDS_LIMIT"],
      defaultValue: DEFAULT_SANDBOX_PIDS_LIMIT,
      min: MIN_SANDBOX_PIDS_LIMIT,
      max: MAX_SANDBOX_PIDS_LIMIT,
      integer: true,
    }),
    cpus: parseBoundedNumber({
      raw: env["ONEUPTIME_RUNNER_SANDBOX_CPUS"],
      defaultValue: DEFAULT_SANDBOX_CPUS,
      min: MIN_SANDBOX_CPUS,
      max: MAX_SANDBOX_CPUS,
      integer: false,
    }),
    memoryMb,
    // Match memoryMb so swap is disabled and cannot bypass the memory cap.
    memorySwapMb: memoryMb,
    tmpfsSizeMb: parseBoundedNumber({
      raw: env["ONEUPTIME_RUNNER_SANDBOX_TMPFS_SIZE_MB"],
      defaultValue: DEFAULT_SANDBOX_TMPFS_SIZE_MB,
      min: MIN_SANDBOX_TMPFS_SIZE_MB,
      max: MAX_SANDBOX_TMPFS_SIZE_MB,
      integer: true,
    }),
    tmpfsNoExec: parseBooleanWithDefault(
      env["ONEUPTIME_RUNNER_SANDBOX_TMPFS_NOEXEC"],
      true,
    ),
    defaultNetworkPolicy: parseSandboxNetworkPolicy(
      env["ONEUPTIME_RUNNER_SANDBOX_NETWORK_POLICY"],
    ),
    egressNetwork: egressNetworkRaw || null,
    allowedEgressHosts: parseCommaSeparatedList(
      env["ONEUPTIME_RUNNER_SANDBOX_ALLOWED_EGRESS_HOSTS"],
    ),
    egressProxyUrl: egressProxyRaw || null,
    seccompProfile: seccompRaw || null,
    extraEnvAllowlist: parseCommaSeparatedList(
      env["ONEUPTIME_RUNNER_SANDBOX_ENV_ALLOWLIST"],
    ),
  };
}

export function validateNonRootUser(user: string): ValidationOutcome {
  const trimmed: string = (user || "").trim();

  if (!trimmed) {
    return { valid: false, reason: "Sandbox container user must be set." };
  }

  if (trimmed.startsWith("-")) {
    return {
      valid: false,
      reason: `Sandbox container user "${trimmed}" must not start with "-".`,
    };
  }

  const parts: Array<string> = trimmed.split(":");

  if (parts.length > 2) {
    return {
      valid: false,
      reason: `Sandbox container user "${trimmed}" must be <uid> or <uid>:<gid>.`,
    };
  }

  for (const segment of parts) {
    if (!segment || !VALID_USER_SEGMENT_PATTERN.test(segment)) {
      return {
        valid: false,
        reason: `Sandbox container user "${trimmed}" contains invalid characters.`,
      };
    }

    if (segment.toLowerCase() === "root") {
      return {
        valid: false,
        reason: `Sandbox container user "${trimmed}" must not run as root.`,
      };
    }

    if (DIGITS_ONLY_PATTERN.test(segment) && parseInt(segment, 10) === 0) {
      return {
        valid: false,
        reason: `Sandbox container user "${trimmed}" must not use UID/GID 0.`,
      };
    }
  }

  return { valid: true, reason: null };
}

export function validateContainerImage(image: string): ValidationOutcome {
  const trimmed: string = (image || "").trim();

  if (!trimmed) {
    return { valid: false, reason: "Sandbox container image must be set." };
  }

  if (trimmed.startsWith("-") || !VALID_IMAGE_PATTERN.test(trimmed)) {
    return {
      valid: false,
      reason: `Sandbox container image "${trimmed}" is not a valid OCI image reference.`,
    };
  }

  return { valid: true, reason: null };
}

export function validateOciRuntimeName(runtime: string): ValidationOutcome {
  const trimmed: string = (runtime || "").trim();

  if (!trimmed || !VALID_RUNTIME_PATTERN.test(trimmed)) {
    return {
      valid: false,
      reason: `Sandbox OCI runtime "${trimmed}" is not a valid runtime identifier.`,
    };
  }

  return { valid: true, reason: null };
}

export function validateWorkspaceMountPath(
  workspacePath: string,
): ValidationOutcome {
  if (!workspacePath || typeof workspacePath !== "string") {
    return { valid: false, reason: "Workspace path is required." };
  }

  if (
    workspacePath.includes("\0") ||
    workspacePath.includes("\n") ||
    workspacePath.includes("\r") ||
    workspacePath.includes(",")
  ) {
    return {
      valid: false,
      reason:
        "Workspace path contains disallowed control or mount-delimiter characters.",
    };
  }

  if (!path.isAbsolute(workspacePath)) {
    return {
      valid: false,
      reason: `Workspace path "${workspacePath}" must be an absolute path.`,
    };
  }

  const resolved: string = path.resolve(workspacePath);

  if (FORBIDDEN_WORKSPACE_ROOTS.includes(resolved)) {
    return {
      valid: false,
      reason: `Workspace path "${resolved}" is a protected host directory and cannot be mounted into a sandbox.`,
    };
  }

  for (const prefix of FORBIDDEN_WORKSPACE_PREFIXES) {
    if (resolved.startsWith(prefix)) {
      return {
        valid: false,
        reason: `Workspace path "${resolved}" is inside a protected host subtree and cannot be mounted into a sandbox.`,
      };
    }
  }

  return { valid: true, reason: null };
}

export function validateEgressNetworkName(network: string): ValidationOutcome {
  const trimmed: string = (network || "").trim();

  if (!trimmed) {
    return { valid: false, reason: "Egress network name must be non-empty." };
  }

  const lower: string = trimmed.toLowerCase();

  if (
    FORBIDDEN_EGRESS_NETWORKS.has(lower) ||
    lower.startsWith("container:") ||
    lower.startsWith("ns:")
  ) {
    return {
      valid: false,
      reason: `Egress network "${trimmed}" is forbidden: sandbox containers must never attach to host, default bridge, or another container's network namespace.`,
    };
  }

  if (!VALID_NETWORK_PATTERN.test(trimmed)) {
    return {
      valid: false,
      reason: `Egress network "${trimmed}" is not a valid container network name.`,
    };
  }

  return { valid: true, reason: null };
}

function isPrivateOrReservedIpv4(host: string): boolean {
  const match: RegExpMatchArray | null = host.match(
    /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/,
  );

  if (!match) {
    return false;
  }

  const octets: Array<number> = [
    Number(match[1]),
    Number(match[2]),
    Number(match[3]),
    Number(match[4]),
  ];

  if (
    octets.some((octet: number): boolean => {
      return !Number.isInteger(octet) || octet < 0 || octet > 255;
    })
  ) {
    return true;
  }

  const a: number = octets[0]!;
  const b: number = octets[1]!;

  // 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.168.0.0/16
  return (
    a === 0 ||
    a === 10 ||
    a === 127 ||
    (a === 100 && b >= 64 && b <= 127) ||
    (a === 169 && b === 254) ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168)
  );
}

export function validateAllowedEgressHost(host: string): ValidationOutcome {
  const trimmed: string = (host || "").trim().toLowerCase();

  if (!trimmed) {
    return { valid: false, reason: "Egress host must not be empty." };
  }

  if (
    trimmed === "*" ||
    trimmed === "localhost" ||
    trimmed.endsWith(".localhost") ||
    trimmed.endsWith(".local") ||
    trimmed.endsWith(".internal") ||
    trimmed.includes(":") ||
    trimmed.includes("/") ||
    WHITESPACE_PATTERN.test(trimmed)
  ) {
    return {
      valid: false,
      reason: `Egress host "${host}" is not an allowed public hostname.`,
    };
  }

  // Reject raw IPv4 literals altogether (and specifically private/metadata IPs).
  if (IPV4_LITERAL_PATTERN.test(trimmed)) {
    return {
      valid: false,
      reason: isPrivateOrReservedIpv4(trimmed)
        ? `Egress host "${host}" is a private, loopback, or link-local IP address.`
        : `Egress host "${host}" must be a public hostname rather than a raw IP literal.`,
    };
  }

  if (!VALID_HOSTNAME_PATTERN.test(trimmed)) {
    return {
      valid: false,
      reason: `Egress host "${host}" is not a valid hostname or subdomain pattern.`,
    };
  }

  return { valid: true, reason: null };
}

export function validateEgressProxyUrl(proxyUrl: string): ValidationOutcome {
  const trimmed: string = (proxyUrl || "").trim();

  if (!trimmed || WHITESPACE_PATTERN.test(trimmed)) {
    return {
      valid: false,
      reason: "Egress proxy URL must be a valid http(s) URL without spaces.",
    };
  }

  try {
    const parsed: URL = new URL(trimmed);

    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return {
        valid: false,
        reason: `Egress proxy URL protocol "${parsed.protocol}" is not supported (expected http: or https:).`,
      };
    }

    if (!parsed.hostname) {
      return {
        valid: false,
        reason: "Egress proxy URL must include a hostname.",
      };
    }

    return { valid: true, reason: null };
  } catch {
    return {
      valid: false,
      reason: `Egress proxy URL "${trimmed}" is not a valid URL.`,
    };
  }
}

export function isBlockedSandboxEnvironmentName(name: string): boolean {
  if (!name || !VALID_ENV_NAME_PATTERN.test(name)) {
    return true;
  }

  if (isRunnerOwnEnvironmentName(name)) {
    return true;
  }

  const upper: string = name.toUpperCase();

  if (BLOCKED_SANDBOX_ENV_EXACT_NAMES.has(upper)) {
    return true;
  }

  for (const prefix of BLOCKED_SANDBOX_ENV_PREFIXES) {
    if (upper.startsWith(prefix)) {
      return true;
    }
  }

  for (const fragment of BLOCKED_SANDBOX_ENV_SUBSTRINGS) {
    if (upper.includes(fragment)) {
      return true;
    }
  }

  return false;
}

/*
 * Build the minimal, strictly allowlisted environment passed INTO a sandbox
 * container. Nothing from the host leaks by default, and credentials /
 * Runner settings / loader hijacks are blocked even if named in an operator
 * allowlist.
 */
export function buildContainerCommandEnvironment(data: {
  sourceEnv?: NodeJS.ProcessEnv | undefined;
  extraAllowlist?: ReadonlyArray<string> | undefined;
  networkPolicy: SandboxNetworkPolicy;
  allowedEgressHosts?: ReadonlyArray<string> | undefined;
  egressProxyUrl?: string | null | undefined;
}): Record<string, string> {
  const env: Record<string, string> = {
    CI: "true",
    HOME: "/tmp",
    TMPDIR: "/tmp",
    LANG: "C.UTF-8",
    LC_ALL: "C.UTF-8",
    TERM: "dumb",
  };

  const allowlist: Set<string> = new Set<string>(
    DEFAULT_CONTAINER_ENV_ALLOWLIST.map((name: string): string => {
      return name.toUpperCase();
    }),
  );

  for (const extra of data.extraAllowlist || []) {
    const trimmed: string = extra.trim();

    if (trimmed && !isBlockedSandboxEnvironmentName(trimmed)) {
      allowlist.add(trimmed.toUpperCase());
    }
  }

  if (data.sourceEnv) {
    for (const [key, value] of Object.entries(data.sourceEnv)) {
      if (
        typeof value !== "string" ||
        value.includes("\0") ||
        isBlockedSandboxEnvironmentName(key)
      ) {
        continue;
      }

      if (allowlist.has(key.toUpperCase())) {
        env[key] = value;
      }
    }
  }

  // Always pin non-interactive CI and writable tmpfs HOME/TMPDIR.
  env["CI"] = "true";
  env["HOME"] = "/tmp";
  env["TMPDIR"] = "/tmp";

  if (data.networkPolicy === SandboxNetworkPolicy.AllowlistedEgress) {
    if (data.allowedEgressHosts && data.allowedEgressHosts.length > 0) {
      env["ONEUPTIME_SANDBOX_ALLOWED_EGRESS_HOSTS"] =
        data.allowedEgressHosts.join(",");
    }

    if (data.egressProxyUrl) {
      env["HTTP_PROXY"] = data.egressProxyUrl;
      env["HTTPS_PROXY"] = data.egressProxyUrl;
      env["http_proxy"] = data.egressProxyUrl;
      env["https_proxy"] = data.egressProxyUrl;
      env["NO_PROXY"] = "localhost,127.0.0.1,::1,169.254.169.254";
      env["no_proxy"] = "localhost,127.0.0.1,::1,169.254.169.254";
    }
  }

  return env;
}

export function buildHostCommandEnvironment(data: {
  sourceEnv?: NodeJS.ProcessEnv | undefined;
  applyCodeFixEnvironment: boolean;
}): NodeJS.ProcessEnv {
  const base: NodeJS.ProcessEnv = data.sourceEnv ?? process.env;

  if (data.applyCodeFixEnvironment) {
    return getCodeFixCommandEnvironment(base);
  }

  return withoutRunnerOwnEnvironment(base);
}

export function sanitizeContainerName(
  prefix: string,
  jobId?: string | undefined,
): string {
  const safePrefix: string =
    prefix
      .toLowerCase()
      .replace(/[^a-z0-9-]/g, "-")
      .replace(/-+/g, "-")
      .replace(/^-|-$/g, "") || "oneuptime-sandbox";
  const safeJob: string = jobId
    ? jobId
        .toLowerCase()
        .replace(/[^a-z0-9]/g, "")
        .slice(0, 16)
    : "";
  const suffix: string = randomBytes(6).toString("hex");
  const joined: string = safeJob
    ? `${safePrefix}-${safeJob}-${suffix}`
    : `${safePrefix}-${suffix}`;

  return joined.slice(0, 63);
}

function sanitizeLabelValue(value: string): string {
  return (
    value
      .replace(/[^A-Za-z0-9._-]/g, "-")
      .replace(/-+/g, "-")
      .slice(0, 63) || "unknown"
  );
}

/*
 * Parse `<engine> info --format '{{json .}}'` (or plain text fallback) to
 * extract the engine version and confirm whether a requested OCI runtime
 * (such as `runsc` for gVisor or `kata-runtime` / `kata` for Kata) is
 * actually registered with the daemon.
 */
export function parseEngineInfoForRuntime(
  infoOutput: string,
  expectedRuntime: string | null,
): {
  engineVersion: string | null;
  runtimeAvailable: boolean;
} {
  const trimmed: string = (infoOutput || "").trim();

  if (!trimmed) {
    return {
      engineVersion: null,
      runtimeAvailable: expectedRuntime === null,
    };
  }

  try {
    const parsed: Record<string, unknown> = JSON.parse(trimmed) as Record<
      string,
      unknown
    >;

    const versionObj: Record<string, unknown> | null =
      parsed["version"] && typeof parsed["version"] === "object"
        ? (parsed["version"] as Record<string, unknown>)
        : null;
    const hostObj: Record<string, unknown> | null =
      parsed["host"] && typeof parsed["host"] === "object"
        ? (parsed["host"] as Record<string, unknown>)
        : null;

    const engineVersion: string | null =
      typeof parsed["ServerVersion"] === "string"
        ? parsed["ServerVersion"]
        : typeof versionObj?.["Version"] === "string"
          ? versionObj["Version"]
          : null;

    if (expectedRuntime === null) {
      return { engineVersion, runtimeAvailable: true };
    }

    const expectedLower: string = expectedRuntime.toLowerCase();

    // Docker JSON: { "Runtimes": { "runsc": {...}, "runc": {...} } }
    const dockerRuntimes: unknown = parsed["Runtimes"];
    if (
      dockerRuntimes &&
      typeof dockerRuntimes === "object" &&
      !Array.isArray(dockerRuntimes)
    ) {
      const runtimeKeys: Array<string> = Object.keys(
        dockerRuntimes as Record<string, unknown>,
      ).map((key: string): string => {
        return key.toLowerCase();
      });

      if (runtimeKeys.includes(expectedLower)) {
        return { engineVersion, runtimeAvailable: true };
      }
    }

    // Podman JSON: { "host": { "ociRuntime": { "name": "..." } } }
    const podmanRuntime: unknown = hostObj?.["ociRuntime"];
    if (
      podmanRuntime &&
      typeof podmanRuntime === "object" &&
      !Array.isArray(podmanRuntime)
    ) {
      const runtimeName: unknown = (podmanRuntime as Record<string, unknown>)[
        "name"
      ];
      if (
        typeof runtimeName === "string" &&
        runtimeName.toLowerCase() === expectedLower
      ) {
        return { engineVersion, runtimeAvailable: true };
      }
    }

    return { engineVersion, runtimeAvailable: false };
  } catch {
    // Plain-text fallback (`docker info` without JSON format).
    const versionMatch: RegExpMatchArray | null = trimmed.match(
      /Server Version:\s*([^\s]+)/i,
    );
    const engineVersion: string | null = versionMatch?.[1] ?? null;

    if (expectedRuntime === null) {
      return { engineVersion, runtimeAvailable: true };
    }

    const runtimesLineMatch: RegExpMatchArray | null =
      trimmed.match(/Runtimes:\s*([^\n]+)/i);
    const runtimesTokens: Array<string> = runtimesLineMatch?.[1]
      ? runtimesLineMatch[1]
          .trim()
          .split(/\s+/)
          .map((token: string): string => {
            return token.toLowerCase();
          })
      : [];

    return {
      engineVersion,
      runtimeAvailable: runtimesTokens.includes(expectedRuntime.toLowerCase()),
    };
  }
}

const defaultSpawn: SpawnFunction = (
  command: string,
  args: ReadonlyArray<string>,
  options: {
    cwd?: string | undefined;
    detached?: boolean | undefined;
    stdio: ["ignore", "pipe", "pipe"];
    env?: NodeJS.ProcessEnv | undefined;
  },
): ChildProcess => {
  return spawn(command, args, options);
};

const defaultProbe: ProbeFunction = (
  binary: string,
  args: ReadonlyArray<string>,
  timeoutMs: number,
): Promise<ProbeCommandResult> => {
  return new Promise<ProbeCommandResult>(
    (resolve: (result: ProbeCommandResult) => void) => {
      let stdout: string = "";
      let stderr: string = "";
      let settled: boolean = false;
      const useProcessGroup: boolean = process.platform !== "win32";

      const child: ChildProcess = spawn(binary, args, {
        detached: useProcessGroup,
        stdio: ["ignore", "pipe", "pipe"],
        env: withoutRunnerOwnEnvironment(process.env),
      });

      const killGroup: () => void = (): void => {
        if (child.pid === undefined) {
          return;
        }
        try {
          if (useProcessGroup) {
            process.kill(-child.pid, "SIGKILL");
          } else {
            child.kill("SIGKILL");
          }
        } catch {
          try {
            child.kill("SIGKILL");
          } catch {
            // Already exited.
          }
        }
      };

      const finish: (result: ProbeCommandResult) => void = (
        result: ProbeCommandResult,
      ): void => {
        if (settled) {
          return;
        }
        settled = true;
        clearTimeout(timer);
        resolve(result);
      };

      const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
        killGroup();
        finish({
          exitCode: null,
          stdout,
          stderr,
          error: `Probe command "${binary} ${args.join(" ")}" timed out after ${timeoutMs}ms.`,
        });
      }, timeoutMs);

      child.stdout?.on("data", (chunk: Buffer) => {
        if (stdout.length < 256 * 1024) {
          stdout += chunk.toString("utf8");
        }
      });

      child.stderr?.on("data", (chunk: Buffer) => {
        if (stderr.length < 64 * 1024) {
          stderr += chunk.toString("utf8");
        }
      });

      child.on("error", (err: Error) => {
        finish({
          exitCode: null,
          stdout,
          stderr,
          error: err.message,
        });
      });

      child.on("close", (code: number | null) => {
        finish({
          exitCode: code,
          stdout,
          stderr,
        });
      });
    },
  );
};

const defaultContainerCleanup: ContainerCleanupFunction = async (
  binary: string,
  containerName: string,
): Promise<void> => {
  await defaultProbe(
    binary,
    ["rm", "-f", containerName],
    CONTAINER_REMOVE_TIMEOUT_MS,
  ).catch(() => {
    // Best-effort cleanup: container may have already exited with --rm.
  });
};

/*
 * Shared process execution engine with process-group isolation, timeout kill,
 * abort handling, bounded head/tail or stream capture, stdio drain grace, and
 * secret redaction (per-chunk and whole-output).
 */
function executeSpawnedCommand(data: {
  binary: string;
  args: ReadonlyArray<string>;
  cwd?: string | undefined;
  env: NodeJS.ProcessEnv;
  request: SandboxExecutionRequest;
  driverMode: SandboxRuntimeMode;
  isIsolated: boolean;
  resolvedNetworkPolicy: SandboxNetworkPolicy;
  containerName: string | null;
  spawnFn: SpawnFunction;
  onCleanup?: (() => void) | undefined;
}): Promise<SandboxExecutionResult> {
  const shouldRedact: boolean = data.request.redactSecrets !== false;
  const redact: (text: string) => string = (text: string): string => {
    return shouldRedact ? SecretRedactor.redact(text) : text;
  };

  if (data.request.abortSignal?.aborted) {
    return Promise.resolve({
      exitCode: null,
      signal: null,
      output: "",
      stdout: "",
      stderr: "",
      timedOut: false,
      aborted: true,
      refused: false,
      refusalReason: null,
      spawnError: null,
      leftOutChars: 0,
      driverMode: data.driverMode,
      isIsolated: data.isIsolated,
      resolvedNetworkPolicy: data.resolvedNetworkPolicy,
      containerName: data.containerName,
    });
  }

  return new Promise<SandboxExecutionResult>(
    (resolve: (result: SandboxExecutionResult) => void) => {
      const useProcessGroup: boolean = process.platform !== "win32";
      const keepStart: number | undefined = data.request.keepStartChars;
      const keepEnd: number | undefined = data.request.keepEndChars;
      const boundedCombined: boolean =
        keepStart !== undefined || keepEnd !== undefined;
      const effectiveKeepStart: number = keepStart ?? 0;
      const effectiveKeepEnd: number = keepEnd ?? 0;

      let startBuffer: string = "";
      const endChunks: Array<string> = [];
      let endChars: number = 0;
      let leftOutChars: number = 0;
      let unboundedCombined: string = "";

      let stdout: string = "";
      let stderr: string = "";
      let stdoutBytes: number = 0;
      let stderrBytes: number = 0;

      let settled: boolean = false;
      let timedOut: boolean = false;
      let aborted: boolean = false;
      let cleanupTriggered: boolean = false;

      let child: ChildProcess;

      try {
        child = data.spawnFn(data.binary, data.args, {
          ...(data.cwd ? { cwd: data.cwd } : {}),
          detached: useProcessGroup,
          stdio: ["ignore", "pipe", "pipe"],
          env: data.env,
        });
      } catch (err: unknown) {
        resolve({
          exitCode: null,
          signal: null,
          output: "",
          stdout: "",
          stderr: "",
          timedOut: false,
          aborted: false,
          refused: false,
          refusalReason: null,
          spawnError: err instanceof Error ? err.message : String(err),
          leftOutChars: 0,
          driverMode: data.driverMode,
          isIsolated: data.isIsolated,
          resolvedNetworkPolicy: data.resolvedNetworkPolicy,
          containerName: data.containerName,
        });
        return;
      }

      const killProcessGroup: () => void = (): void => {
        if (child.pid === undefined) {
          return;
        }

        try {
          if (useProcessGroup) {
            process.kill(-child.pid, "SIGKILL");
          } else {
            child.kill("SIGKILL");
          }
        } catch {
          try {
            child.kill("SIGKILL");
          } catch {
            // Already exited.
          }
        }
      };

      const triggerCleanup: () => void = (): void => {
        if (cleanupTriggered) {
          return;
        }
        cleanupTriggered = true;
        data.onCleanup?.();
      };

      const appendCombined: (text: string) => void = (text: string): void => {
        if (!boundedCombined) {
          unboundedCombined += text;
          return;
        }

        let remaining: string = text;

        if (effectiveKeepStart > 0 && startBuffer.length < effectiveKeepStart) {
          const room: number = effectiveKeepStart - startBuffer.length;
          startBuffer += remaining.substring(0, room);
          remaining = remaining.substring(room);
        }

        if (!remaining) {
          return;
        }

        if (effectiveKeepEnd <= 0) {
          leftOutChars += remaining.length;
          return;
        }

        endChunks.push(remaining);
        endChars += remaining.length;

        while (endChars > effectiveKeepEnd && endChunks.length > 0) {
          const excess: number = endChars - effectiveKeepEnd;
          const first: string = endChunks[0] as string;

          if (first.length <= excess) {
            endChunks.shift();
            endChars -= first.length;
            leftOutChars += first.length;
          } else {
            endChunks[0] = first.substring(excess);
            endChars -= excess;
            leftOutChars += excess;
          }
        }
      };

      const handleChunk: (
        stream: "stdout" | "stderr",
        raw: Buffer | string,
      ) => void = (stream: "stdout" | "stderr", raw: Buffer | string): void => {
        if (settled) {
          return;
        }

        const rawText: string = Buffer.isBuffer(raw)
          ? raw.toString("utf8")
          : String(raw);
        const text: string = redact(rawText);
        const byteLength: number = Buffer.byteLength(text, "utf8");

        if (stream === "stdout") {
          const maxBytes: number | undefined = data.request.maxStdoutBytes;
          if (maxBytes === undefined || stdoutBytes < maxBytes) {
            stdoutBytes += byteLength;
            stdout += text;
          }
          data.request.onStdout?.(text);
        } else {
          const maxBytes: number | undefined = data.request.maxStderrBytes;
          if (maxBytes === undefined || stderrBytes < maxBytes) {
            stderrBytes += byteLength;
            stderr += text;
          }
          data.request.onStderr?.(text);
        }

        data.request.onOutput?.(text);
        appendCombined(text);
      };

      const timeoutTimer: ReturnType<typeof setTimeout> | null =
        data.request.timeoutMs > 0
          ? setTimeout(() => {
              timedOut = true;
              killProcessGroup();
              triggerCleanup();
            }, data.request.timeoutMs)
          : null;

      let drainTimer: ReturnType<typeof setTimeout> | undefined = undefined;

      const onAbort: () => void = (): void => {
        aborted = true;
        killProcessGroup();
        triggerCleanup();
      };

      data.request.abortSignal?.addEventListener("abort", onAbort, {
        once: true,
      });

      const assembleCombinedOutput: () => string = (): string => {
        if (!boundedCombined) {
          return redact(unboundedCombined);
        }

        const assembled: string =
          effectiveKeepStart > 0 && leftOutChars > 0
            ? `${startBuffer}\n... [${leftOutChars.toLocaleString(
                "en-US",
              )} characters of output left out here: the command printed more than is kept] ...\n${endChunks.join("")}`
            : `${startBuffer}${endChunks.join("")}`;

        // Redact once more as a whole to catch secrets split across two chunks.
        return redact(assembled);
      };

      const settle: (outcome: {
        exitCode: number | null;
        signal: NodeJS.Signals | null;
        spawnError: string | null;
      }) => void = (outcome: {
        exitCode: number | null;
        signal: NodeJS.Signals | null;
        spawnError: string | null;
      }): void => {
        if (settled) {
          return;
        }
        settled = true;

        if (timeoutTimer) {
          clearTimeout(timeoutTimer);
        }
        if (drainTimer) {
          clearTimeout(drainTimer);
        }
        data.request.abortSignal?.removeEventListener("abort", onAbort);

        resolve({
          exitCode: outcome.exitCode,
          signal: outcome.signal,
          output: assembleCombinedOutput(),
          stdout: redact(stdout),
          stderr: redact(stderr),
          timedOut,
          aborted,
          refused: false,
          refusalReason: null,
          spawnError: outcome.spawnError,
          leftOutChars,
          driverMode: data.driverMode,
          isIsolated: data.isIsolated,
          resolvedNetworkPolicy: data.resolvedNetworkPolicy,
          containerName: data.containerName,
        });
      };

      child.stdout?.on("data", (chunk: Buffer | string) => {
        handleChunk("stdout", chunk);
      });
      child.stderr?.on("data", (chunk: Buffer | string) => {
        handleChunk("stderr", chunk);
      });

      child.on("error", (error: Error) => {
        settle({
          exitCode: null,
          signal: null,
          spawnError: error.message,
        });
      });

      const drainGraceMs: number | undefined = data.request.stdioDrainGraceMs;

      if (drainGraceMs !== undefined) {
        let exitOutcome: {
          code: number | null;
          signal: NodeJS.Signals | null;
        } | null = null;
        let stdioClosed: boolean = false;

        const settleFromExit: () => void = (): void => {
          if (!exitOutcome) {
            return;
          }

          if (data.request.reapProcessGroupOnClose && useProcessGroup) {
            killProcessGroup();
          }

          settle({
            exitCode: exitOutcome.code,
            signal: exitOutcome.signal,
            spawnError: null,
          });
        };

        child.on("close", () => {
          stdioClosed = true;
          settleFromExit();
        });

        child.on(
          "exit",
          (code: number | null, signal: NodeJS.Signals | null) => {
            exitOutcome = { code, signal };

            if (stdioClosed) {
              settleFromExit();
              return;
            }

            drainTimer = setTimeout(settleFromExit, drainGraceMs);
          },
        );
      } else {
        child.on(
          "close",
          (code: number | null, signal: NodeJS.Signals | null) => {
            if (data.request.reapProcessGroupOnClose && useProcessGroup) {
              killProcessGroup();
            }
            settle({
              exitCode: code,
              signal,
              spawnError: null,
            });
          },
        );
      }
    },
  );
}

function refusedResult(data: {
  reason: string;
  driverMode: SandboxRuntimeMode;
  isIsolated: boolean;
}): SandboxExecutionResult {
  return {
    exitCode: null,
    signal: null,
    output: "",
    stdout: "",
    stderr: "",
    timedOut: false,
    aborted: false,
    refused: true,
    refusalReason: data.reason,
    spawnError: null,
    leftOutChars: 0,
    driverMode: data.driverMode,
    isIsolated: data.isIsolated,
    resolvedNetworkPolicy: SandboxNetworkPolicy.None,
    containerName: null,
  };
}

/*
 * Explicit un-sandboxed host process fallback driver for self-hosted Project
 * Runners. Every isolation posture flag is explicitly `false`, and any request
 * requiring sandbox isolation (all Global Runner code-agent / verification
 * commands) is refused before spawning.
 */
export class HostProcessDriver implements RunnerSandboxDriver {
  public readonly name: string = "HostProcessDriver";
  public readonly mode: SandboxRuntimeMode = SandboxRuntimeMode.Host;
  public readonly posture: SandboxPosture = {
    mode: SandboxRuntimeMode.Host,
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
    allowlistedEgressConfigured: false,
    ociRuntime: null,
    image: null,
    user: null,
  };

  private readonly spawnFn: SpawnFunction;

  public constructor(options?: { spawnFn?: SpawnFunction | undefined }) {
    this.spawnFn = options?.spawnFn ?? defaultSpawn;
  }

  public async verify(): Promise<SandboxVerificationResult> {
    return {
      verified: true,
      mode: SandboxRuntimeMode.Host,
      isIsolated: false,
      engineBinary: null,
      engineVersion: null,
      ociRuntime: null,
      checkedAt: new Date().toISOString(),
      reason:
        "Host process execution is not a container or microVM sandbox and cannot run project-authored commands on a Global Runner.",
    };
  }

  public async execute(
    request: SandboxExecutionRequest,
  ): Promise<SandboxExecutionResult> {
    if (request.requireIsolatedSandbox) {
      return refusedResult({
        reason: UNSANDBOXED_GLOBAL_RUNNER_REFUSAL_REASON,
        driverMode: this.mode,
        isIsolated: false,
      });
    }

    const env: NodeJS.ProcessEnv = buildHostCommandEnvironment({
      sourceEnv: request.env,
      applyCodeFixEnvironment: request.applyCodeFixEnvironment !== false,
    });

    return executeSpawnedCommand({
      binary: "bash",
      args: ["-c", request.command],
      cwd: request.workspacePath,
      env,
      request,
      driverMode: this.mode,
      isIsolated: false,
      resolvedNetworkPolicy: SandboxNetworkPolicy.None,
      containerName: null,
      spawnFn: this.spawnFn,
    });
  }

  public getCapabilityReport(
    verification: SandboxVerificationResult | null = null,
  ): RunnerSandboxCapabilityReport {
    return {
      mode: this.mode,
      isIsolated: false,
      verified: verification?.verified ?? false,
      canRunCodeFixCommandsOnGlobalRunner: false,
      posture: this.posture,
      verification,
    };
  }
}

interface ResolvedContainerConfig {
  mode: ContainerSandboxMode;
  engineBinary: string;
  ociRuntime: string | null;
  image: string;
  workspaceMountPath: string;
  user: string;
  pidsLimit: number;
  cpus: number;
  memoryMb: number;
  memorySwapMb: number;
  tmpfsSizeMb: number;
  tmpfsNoExec: boolean;
  defaultNetworkPolicy: SandboxNetworkPolicy;
  egressNetwork: string | null;
  allowedEgressHosts: Array<string>;
  egressProxyUrl: string | null;
  seccompProfile: string | null;
  extraEnvAllowlist: Array<string>;
}

function resolveContainerConfig(
  config: ContainerSandboxConfig,
): ResolvedContainerConfig {
  const defaultBinary: string =
    config.mode === SandboxRuntimeMode.Podman ? "podman" : "docker";
  const defaultRuntime: string | null =
    config.mode === SandboxRuntimeMode.GVisor
      ? DEFAULT_GVISOR_RUNTIME
      : config.mode === SandboxRuntimeMode.Kata
        ? DEFAULT_KATA_RUNTIME
        : null;

  const memoryMb: number = config.memoryMb ?? DEFAULT_SANDBOX_MEMORY_MB;

  return {
    mode: config.mode,
    engineBinary: (config.engineBinary || "").trim() || defaultBinary,
    ociRuntime: (config.ociRuntime || "").trim() || defaultRuntime,
    image: (config.image ?? DEFAULT_SANDBOX_IMAGE).trim(),
    workspaceMountPath:
      (config.workspaceMountPath ?? DEFAULT_SANDBOX_WORKSPACE_MOUNT).trim() ||
      DEFAULT_SANDBOX_WORKSPACE_MOUNT,
    user: (config.user ?? DEFAULT_SANDBOX_USER).trim(),
    pidsLimit: config.pidsLimit ?? DEFAULT_SANDBOX_PIDS_LIMIT,
    cpus: config.cpus ?? DEFAULT_SANDBOX_CPUS,
    memoryMb,
    memorySwapMb: config.memorySwapMb ?? memoryMb,
    tmpfsSizeMb: config.tmpfsSizeMb ?? DEFAULT_SANDBOX_TMPFS_SIZE_MB,
    tmpfsNoExec: config.tmpfsNoExec ?? true,
    defaultNetworkPolicy:
      config.defaultNetworkPolicy ?? SandboxNetworkPolicy.None,
    egressNetwork: (config.egressNetwork || "").trim() || null,
    allowedEgressHosts: [...(config.allowedEgressHosts ?? [])],
    egressProxyUrl: (config.egressProxyUrl || "").trim() || null,
    seccompProfile: (config.seccompProfile || "").trim() || null,
    extraEnvAllowlist: [...(config.extraEnvAllowlist ?? [])],
  };
}

/*
 * Strict per-job container / microVM sandbox driver supporting `docker`,
 * `podman`, `gvisor` (`--runtime=runsc`), and `kata`
 * (`--runtime=kata-runtime` / `kata`).
 */
export class ContainerSandboxDriver implements RunnerSandboxDriver {
  public readonly name: string;
  public readonly mode: ContainerSandboxMode;
  public readonly posture: SandboxPosture;

  private readonly config: ResolvedContainerConfig;
  private readonly spawnFn: SpawnFunction;
  private readonly probeFn: ProbeFunction;
  private readonly cleanupFn: ContainerCleanupFunction;

  public constructor(
    config: ContainerSandboxConfig,
    options?: {
      spawnFn?: SpawnFunction | undefined;
      probeFn?: ProbeFunction | undefined;
      cleanupFn?: ContainerCleanupFunction | undefined;
    },
  ) {
    this.config = resolveContainerConfig(config);
    this.mode = this.config.mode;
    this.name = `ContainerSandboxDriver(${this.mode})`;
    this.spawnFn = options?.spawnFn ?? defaultSpawn;
    this.probeFn = options?.probeFn ?? defaultProbe;
    this.cleanupFn = options?.cleanupFn ?? defaultContainerCleanup;

    const validation: { valid: boolean; errors: Array<string> } =
      this.validateConfiguration();
    const allowlistedEgressConfigured: boolean =
      this.hasValidAllowlistedEgressConfig();

    this.posture = {
      mode: this.mode,
      isIsolated: validation.valid,
      readOnlyRootfs: validation.valid,
      ephemeralWorkspaceOnly: validation.valid,
      nonRootUser: validateNonRootUser(this.config.user).valid,
      droppedCapabilities: validation.valid,
      noNewPrivileges: validation.valid,
      pidsLimited:
        Number.isInteger(this.config.pidsLimit) &&
        this.config.pidsLimit >= MIN_SANDBOX_PIDS_LIMIT &&
        this.config.pidsLimit <= MAX_SANDBOX_PIDS_LIMIT,
      cpuLimited:
        Number.isFinite(this.config.cpus) &&
        this.config.cpus >= MIN_SANDBOX_CPUS &&
        this.config.cpus <= MAX_SANDBOX_CPUS,
      memoryLimited:
        Number.isInteger(this.config.memoryMb) &&
        this.config.memoryMb >= MIN_SANDBOX_MEMORY_MB &&
        this.config.memoryMb <= MAX_SANDBOX_MEMORY_MB,
      tmpfsLimited:
        Number.isInteger(this.config.tmpfsSizeMb) &&
        this.config.tmpfsSizeMb >= MIN_SANDBOX_TMPFS_SIZE_MB &&
        this.config.tmpfsSizeMb <= MAX_SANDBOX_TMPFS_SIZE_MB,
      networkIsolatedByDefault:
        this.config.defaultNetworkPolicy === SandboxNetworkPolicy.None ||
        !allowlistedEgressConfigured,
      allowlistedEgressConfigured,
      ociRuntime: this.config.ociRuntime,
      image: this.config.image || null,
      user: this.config.user || null,
    };
  }

  public getConfig(): Readonly<ResolvedContainerConfig> {
    return this.config;
  }

  public hasValidAllowlistedEgressConfig(): boolean {
    if (
      !this.config.egressNetwork ||
      this.config.allowedEgressHosts.length === 0
    ) {
      return false;
    }

    if (!validateEgressNetworkName(this.config.egressNetwork).valid) {
      return false;
    }

    for (const host of this.config.allowedEgressHosts) {
      if (!validateAllowedEgressHost(host).valid) {
        return false;
      }
    }

    if (
      this.config.egressProxyUrl &&
      !validateEgressProxyUrl(this.config.egressProxyUrl).valid
    ) {
      return false;
    }

    return true;
  }

  public validateConfiguration(): { valid: boolean; errors: Array<string> } {
    const errors: Array<string> = [];

    const userCheck: ValidationOutcome = validateNonRootUser(this.config.user);
    if (!userCheck.valid && userCheck.reason) {
      errors.push(userCheck.reason);
    }

    const imageCheck: ValidationOutcome = validateContainerImage(
      this.config.image,
    );
    if (!imageCheck.valid && imageCheck.reason) {
      errors.push(imageCheck.reason);
    }

    if (this.config.ociRuntime !== null) {
      const runtimeCheck: ValidationOutcome = validateOciRuntimeName(
        this.config.ociRuntime,
      );
      if (!runtimeCheck.valid && runtimeCheck.reason) {
        errors.push(runtimeCheck.reason);
      }
    }

    if (
      !Number.isInteger(this.config.pidsLimit) ||
      this.config.pidsLimit < MIN_SANDBOX_PIDS_LIMIT ||
      this.config.pidsLimit > MAX_SANDBOX_PIDS_LIMIT
    ) {
      errors.push(
        `Sandbox PIDs limit (${this.config.pidsLimit}) must be between ${MIN_SANDBOX_PIDS_LIMIT} and ${MAX_SANDBOX_PIDS_LIMIT}.`,
      );
    }

    if (
      !Number.isFinite(this.config.cpus) ||
      this.config.cpus < MIN_SANDBOX_CPUS ||
      this.config.cpus > MAX_SANDBOX_CPUS
    ) {
      errors.push(
        `Sandbox CPU limit (${this.config.cpus}) must be between ${MIN_SANDBOX_CPUS} and ${MAX_SANDBOX_CPUS}.`,
      );
    }

    if (
      !Number.isInteger(this.config.memoryMb) ||
      this.config.memoryMb < MIN_SANDBOX_MEMORY_MB ||
      this.config.memoryMb > MAX_SANDBOX_MEMORY_MB
    ) {
      errors.push(
        `Sandbox memory limit (${this.config.memoryMb} MiB) must be between ${MIN_SANDBOX_MEMORY_MB} and ${MAX_SANDBOX_MEMORY_MB} MiB.`,
      );
    }

    if (
      !Number.isInteger(this.config.tmpfsSizeMb) ||
      this.config.tmpfsSizeMb < MIN_SANDBOX_TMPFS_SIZE_MB ||
      this.config.tmpfsSizeMb > MAX_SANDBOX_TMPFS_SIZE_MB
    ) {
      errors.push(
        `Sandbox /tmp tmpfs limit (${this.config.tmpfsSizeMb} MiB) must be between ${MIN_SANDBOX_TMPFS_SIZE_MB} and ${MAX_SANDBOX_TMPFS_SIZE_MB} MiB.`,
      );
    }

    if (this.config.egressNetwork) {
      const netCheck: ValidationOutcome = validateEgressNetworkName(
        this.config.egressNetwork,
      );
      if (!netCheck.valid && netCheck.reason) {
        errors.push(netCheck.reason);
      }
    }

    for (const host of this.config.allowedEgressHosts) {
      const hostCheck: ValidationOutcome = validateAllowedEgressHost(host);
      if (!hostCheck.valid && hostCheck.reason) {
        errors.push(hostCheck.reason);
      }
    }

    if (this.config.egressProxyUrl) {
      const proxyCheck: ValidationOutcome = validateEgressProxyUrl(
        this.config.egressProxyUrl,
      );
      if (!proxyCheck.valid && proxyCheck.reason) {
        errors.push(proxyCheck.reason);
      }
    }

    if (
      this.config.seccompProfile &&
      (WHITESPACE_PATTERN.test(this.config.seccompProfile) ||
        this.config.seccompProfile.includes(","))
    ) {
      errors.push(
        `Sandbox seccomp profile "${this.config.seccompProfile}" must not contain whitespace or commas.`,
      );
    }

    return { valid: errors.length === 0, errors };
  }

  /*
   * Build the exact container runtime invocation (`binary` + `args`) for a
   * job command. Pure and deterministic when `request.containerName` is given.
   */
  public buildRunArgs(request: SandboxExecutionRequest): ContainerRunSpec {
    const configCheck: { valid: boolean; errors: Array<string> } =
      this.validateConfiguration();

    if (!configCheck.valid) {
      throw new Error(
        `Invalid sandbox configuration: ${configCheck.errors.join("; ")}`,
      );
    }

    const mountCheck: ValidationOutcome = validateWorkspaceMountPath(
      request.workspacePath,
    );

    if (!mountCheck.valid) {
      throw new Error(mountCheck.reason || "Invalid workspace mount path.");
    }

    const resolvedWorkspacePath: string = path.resolve(request.workspacePath);
    const containerName: string =
      request.containerName ||
      sanitizeContainerName("oneuptime-sandbox", request.jobId);

    const requestedNetworkPolicy: SandboxNetworkPolicy =
      request.networkPolicy ?? this.config.defaultNetworkPolicy;

    /*
     * Network isolation fails closed: allowlisted egress is granted ONLY when
     * explicitly requested AND backed by a validated non-host egress network
     * plus a non-empty allowlist of public hostnames.
     */
    const resolvedNetworkPolicy: SandboxNetworkPolicy =
      requestedNetworkPolicy === SandboxNetworkPolicy.AllowlistedEgress &&
      this.hasValidAllowlistedEgressConfig()
        ? SandboxNetworkPolicy.AllowlistedEgress
        : SandboxNetworkPolicy.None;

    const effectiveEnv: Record<string, string> =
      buildContainerCommandEnvironment({
        sourceEnv: request.env,
        extraAllowlist: this.config.extraEnvAllowlist,
        networkPolicy: resolvedNetworkPolicy,
        allowedEgressHosts: this.config.allowedEgressHosts,
        egressProxyUrl: this.config.egressProxyUrl,
      });

    const args: Array<string> = [
      "run",
      "--rm",
      "--init",
      "--name",
      containerName,
    ];

    if (this.config.ociRuntime) {
      args.push(`--runtime=${this.config.ociRuntime}`);
    }

    // Core container hardening flags.
    args.push(
      "--read-only",
      "--cap-drop=ALL",
      "--security-opt=no-new-privileges",
      "--user",
      this.config.user,
    );

    if (this.config.seccompProfile) {
      args.push(`--security-opt=seccomp=${this.config.seccompProfile}`);
    }

    // Resource limits (PIDs, CPU, memory, swap disabled).
    args.push(
      `--pids-limit=${this.config.pidsLimit}`,
      `--cpus=${this.config.cpus}`,
      `--memory=${this.config.memoryMb}m`,
      `--memory-swap=${this.config.memorySwapMb}m`,
    );

    // Network isolation policy.
    if (
      resolvedNetworkPolicy === SandboxNetworkPolicy.AllowlistedEgress &&
      this.config.egressNetwork
    ) {
      args.push(`--network=${this.config.egressNetwork}`);
    } else {
      args.push("--network=none");
    }

    // Ephemeral workspace bind-mount ONLY + bounded /tmp tmpfs.
    const tmpfsFlags: string = this.config.tmpfsNoExec
      ? `rw,noexec,nosuid,nodev,size=${this.config.tmpfsSizeMb}m`
      : `rw,nosuid,nodev,size=${this.config.tmpfsSizeMb}m`;

    args.push(
      "--mount",
      `type=bind,source=${resolvedWorkspacePath},target=${this.config.workspaceMountPath}`,
      "--tmpfs",
      `/tmp:${tmpfsFlags}`,
      "--workdir",
      this.config.workspaceMountPath,
    );

    // Labels for observability & orphaned container cleanup.
    args.push(
      "--label",
      "oneuptime.sandbox=true",
      "--label",
      `oneuptime.sandbox.mode=${this.mode}`,
    );

    if (request.jobId) {
      args.push(
        "--label",
        `oneuptime.sandbox.job=${sanitizeLabelValue(request.jobId)}`,
      );
    }

    // Explicitly scrubbed allowlisted environment variables (sorted for determinism).
    for (const key of Object.keys(effectiveEnv).sort()) {
      args.push("--env", `${key}=${effectiveEnv[key]!}`);
    }

    args.push(this.config.image, "bash", "-c", request.command);

    return {
      binary: this.config.engineBinary,
      args,
      containerName,
      resolvedWorkspacePath,
      resolvedNetworkPolicy,
      effectiveEnv,
    };
  }

  public async verify(): Promise<SandboxVerificationResult> {
    const checkedAt: string = new Date().toISOString();
    const configCheck: { valid: boolean; errors: Array<string> } =
      this.validateConfiguration();

    if (!configCheck.valid) {
      return {
        verified: false,
        mode: this.mode,
        isIsolated: false,
        engineBinary: this.config.engineBinary,
        engineVersion: null,
        ociRuntime: this.config.ociRuntime,
        checkedAt,
        reason: `Sandbox configuration invalid: ${configCheck.errors.join("; ")}`,
      };
    }

    const probe: ProbeCommandResult = await this.probeFn(
      this.config.engineBinary,
      ["info", "--format", "{{json .}}"],
      SANDBOX_VERIFY_TIMEOUT_MS,
    );

    if (probe.error || probe.exitCode !== 0) {
      const detail: string =
        probe.error ||
        probe.stderr.trim() ||
        `exited with code ${String(probe.exitCode)}`;

      return {
        verified: false,
        mode: this.mode,
        isIsolated: false,
        engineBinary: this.config.engineBinary,
        engineVersion: null,
        ociRuntime: this.config.ociRuntime,
        checkedAt,
        reason: `Container engine "${this.config.engineBinary}" is unavailable: ${detail}`,
      };
    }

    const info: { engineVersion: string | null; runtimeAvailable: boolean } =
      parseEngineInfoForRuntime(probe.stdout, this.config.ociRuntime);

    if (this.config.ociRuntime && !info.runtimeAvailable) {
      return {
        verified: false,
        mode: this.mode,
        isIsolated: false,
        engineBinary: this.config.engineBinary,
        engineVersion: info.engineVersion,
        ociRuntime: this.config.ociRuntime,
        checkedAt,
        reason: `OCI runtime "${this.config.ociRuntime}" required for mode "${this.mode}" is not registered with ${this.config.engineBinary}.`,
      };
    }

    return {
      verified: true,
      mode: this.mode,
      isIsolated: true,
      engineBinary: this.config.engineBinary,
      engineVersion: info.engineVersion,
      ociRuntime: this.config.ociRuntime,
      checkedAt,
      reason: null,
    };
  }

  public async execute(
    request: SandboxExecutionRequest,
  ): Promise<SandboxExecutionResult> {
    let spec: ContainerRunSpec;

    try {
      spec = this.buildRunArgs(request);
    } catch (err: unknown) {
      return refusedResult({
        reason: err instanceof Error ? err.message : String(err),
        driverMode: this.mode,
        isIsolated: false,
      });
    }

    return executeSpawnedCommand({
      binary: spec.binary,
      args: spec.args,
      env: withoutRunnerOwnEnvironment(process.env),
      request,
      driverMode: this.mode,
      isIsolated: true,
      resolvedNetworkPolicy: spec.resolvedNetworkPolicy,
      containerName: spec.containerName,
      spawnFn: this.spawnFn,
      onCleanup: (): void => {
        void this.cleanupFn(spec.binary, spec.containerName);
      },
    });
  }

  public getCapabilityReport(
    verification: SandboxVerificationResult | null = null,
  ): RunnerSandboxCapabilityReport {
    const isVerifiedIsolated: boolean =
      this.posture.isIsolated &&
      verification !== null &&
      verification.verified &&
      verification.isIsolated;

    return {
      mode: this.mode,
      isIsolated: this.posture.isIsolated,
      verified: verification?.verified ?? false,
      canRunCodeFixCommandsOnGlobalRunner: isVerifiedIsolated,
      posture: this.posture,
      verification,
    };
  }
}

export function createSandboxDriverFromConfig(
  config: RunnerSandboxConfig,
  options?: {
    spawnFn?: SpawnFunction | undefined;
    probeFn?: ProbeFunction | undefined;
    cleanupFn?: ContainerCleanupFunction | undefined;
  },
): RunnerSandboxDriver {
  if (config.invalidModeValue !== null || !isIsolatedSandboxMode(config.mode)) {
    return new HostProcessDriver({ spawnFn: options?.spawnFn });
  }

  return new ContainerSandboxDriver(
    {
      mode: config.mode,
      engineBinary: config.engineBinary,
      ociRuntime: config.ociRuntime,
      image: config.image,
      workspaceMountPath: config.workspaceMountPath,
      user: config.user,
      pidsLimit: config.pidsLimit,
      cpus: config.cpus,
      memoryMb: config.memoryMb,
      memorySwapMb: config.memorySwapMb,
      tmpfsSizeMb: config.tmpfsSizeMb,
      tmpfsNoExec: config.tmpfsNoExec,
      defaultNetworkPolicy: config.defaultNetworkPolicy,
      egressNetwork: config.egressNetwork,
      allowedEgressHosts: config.allowedEgressHosts,
      egressProxyUrl: config.egressProxyUrl,
      seccompProfile: config.seccompProfile,
      extraEnvAllowlist: config.extraEnvAllowlist,
    },
    options,
  );
}

/*
 * Process-wide coordinator for the Runner's active sandbox driver and its
 * verification state.
 *
 * Fail-closed invariant: a Global Runner may ONLY run code-fix commands
 * (`BuildVerification` and `InHouseCodeAgent`'s `run_command`) when:
 *   1. No invalid sandbox mode was supplied in configuration;
 *   2. The active driver is an isolated container/microVM driver
 *      (`posture.isIsolated === true`); AND
 *   3. `verifyActiveDriver()` succeeded (`verification.verified === true` and
 *      `verification.isIsolated === true`).
 */
export class RunnerSandboxManager {
  private static config: RunnerSandboxConfig = parseRunnerSandboxConfigFromEnv(
    {},
  );
  private static driver: RunnerSandboxDriver = new HostProcessDriver();
  private static verification: SandboxVerificationResult | null = null;

  public static configure(
    config: RunnerSandboxConfig,
    options?: {
      spawnFn?: SpawnFunction | undefined;
      probeFn?: ProbeFunction | undefined;
      cleanupFn?: ContainerCleanupFunction | undefined;
    },
  ): RunnerSandboxDriver {
    RunnerSandboxManager.config = config;
    RunnerSandboxManager.driver = createSandboxDriverFromConfig(
      config,
      options,
    );
    // Verification MUST run after configuration; never assume a container runtime works.
    RunnerSandboxManager.verification = null;
    return RunnerSandboxManager.driver;
  }

  public static getConfig(): RunnerSandboxConfig {
    return RunnerSandboxManager.config;
  }

  public static getActiveDriver(): RunnerSandboxDriver {
    return RunnerSandboxManager.driver;
  }

  public static getLastVerification(): SandboxVerificationResult | null {
    return RunnerSandboxManager.verification;
  }

  public static async verifyActiveDriver(): Promise<SandboxVerificationResult> {
    if (RunnerSandboxManager.config.invalidModeValue !== null) {
      const result: SandboxVerificationResult = {
        verified: false,
        mode: SandboxRuntimeMode.Host,
        isIsolated: false,
        engineBinary: null,
        engineVersion: null,
        ociRuntime: null,
        checkedAt: new Date().toISOString(),
        reason: `Unrecognized sandbox mode "${RunnerSandboxManager.config.invalidModeValue}"; refusing isolated sandbox activation.`,
      };
      RunnerSandboxManager.verification = result;
      return result;
    }

    const result: SandboxVerificationResult =
      await RunnerSandboxManager.driver.verify();
    RunnerSandboxManager.verification = result;
    return result;
  }

  public static isVerifiedIsolatedSandboxActive(): boolean {
    return (
      RunnerSandboxManager.config.invalidModeValue === null &&
      RunnerSandboxManager.driver.posture.isIsolated === true &&
      RunnerSandboxManager.verification !== null &&
      RunnerSandboxManager.verification.verified === true &&
      RunnerSandboxManager.verification.isIsolated === true
    );
  }

  public static canRunCodeFixCommands(isGlobalRunner: boolean): boolean {
    if (!isGlobalRunner) {
      return true;
    }

    return RunnerSandboxManager.isVerifiedIsolatedSandboxActive();
  }

  public static getCapabilityReport(): RunnerSandboxCapabilityReport {
    return RunnerSandboxManager.driver.getCapabilityReport(
      RunnerSandboxManager.verification,
    );
  }

  /*
   * Central execution entry point for code-fix commands (`BuildVerification`
   * and `InHouseCodeAgent`). Enforces the Global Runner isolation boundary
   * even if a caller bypassed `runsProjectAuthoredCommands()`.
   */
  public static async executeCodeFixCommand(
    request: SandboxExecutionRequest,
    options?: {
      isGlobalRunner?: boolean | undefined;
      driverOverride?: RunnerSandboxDriver | undefined;
    },
  ): Promise<SandboxExecutionResult> {
    const isGlobalRunner: boolean = options?.isGlobalRunner === true;
    const driver: RunnerSandboxDriver =
      options?.driverOverride ?? RunnerSandboxManager.driver;

    if (isGlobalRunner) {
      if (options?.driverOverride) {
        if (!driver.posture.isIsolated) {
          return refusedResult({
            reason: UNSANDBOXED_GLOBAL_RUNNER_REFUSAL_REASON,
            driverMode: driver.mode,
            isIsolated: false,
          });
        }
      } else if (!RunnerSandboxManager.isVerifiedIsolatedSandboxActive()) {
        return refusedResult({
          reason: UNSANDBOXED_GLOBAL_RUNNER_REFUSAL_REASON,
          driverMode: driver.mode,
          isIsolated: false,
        });
      }
    }

    return driver.execute({
      ...request,
      requireIsolatedSandbox:
        request.requireIsolatedSandbox === true || isGlobalRunner,
    });
  }

  // Test seam: swap in a mock/custom driver and explicit verification state.
  public static setActiveDriverForTesting(data: {
    driver: RunnerSandboxDriver;
    verification?: SandboxVerificationResult | null | undefined;
    config?: RunnerSandboxConfig | undefined;
  }): void {
    if (data.config) {
      RunnerSandboxManager.config = data.config;
    } else {
      RunnerSandboxManager.config = {
        ...parseRunnerSandboxConfigFromEnv({}),
        mode: data.driver.mode,
        invalidModeValue: null,
      };
    }
    RunnerSandboxManager.driver = data.driver;
    RunnerSandboxManager.verification = data.verification ?? null;
  }

  public static reset(): void {
    RunnerSandboxManager.config = parseRunnerSandboxConfigFromEnv({});
    RunnerSandboxManager.driver = new HostProcessDriver();
    RunnerSandboxManager.verification = null;
  }
}

export default RunnerSandboxDriver;
