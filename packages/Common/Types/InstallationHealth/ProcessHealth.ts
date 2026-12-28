import VersionUtil from "../../Utils/VersionUtil";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";
import {
  InstallKindWords,
  getInstallKindWords,
  readServerInstallKind,
} from "./InstallKindWords";

/*
 * EVERY ONEUPTIME SERVER PROCESS, AS ONEUPTIME HEALTH SEES IT (#12763).
 *
 * OneUptime Health used to know one process: the app process that answered
 * the request. An app, worker, ingest or telemetry-writer process that ran
 * out of memory, was killed, crashed at boot or stalled its event loop left
 * nothing behind it: kubectl, diagnose.sh and the Docker Compose logs saw it,
 * to someone who looked, and the next restart scrolled the reason away.
 *
 * So every server process keeps two things in Valkey
 * (Server/Utils/InstanceHealth/ProcessRegistry):
 *
 *   - its view, rewritten every PROCESS_REPORT_EVERY_MS: who it is (its host,
 *     which is its pod or container, and its APP_ROLE), its version, when it
 *     started, its memory against its limits, and its last few reports'
 *     heap use and longest event-loop stall (ProcessView);
 *   - a day of boots: each start, with what its predecessor on the same host
 *     last reported, and how each boot ended when it could say - asked to
 *     stop, crashed, or failed to start with its first error line
 *     (ProcessBootRecord). A boot that says nothing and is followed by
 *     another on the same host ended without a clean shutdown: killed, out
 *     of memory, or its node lost.
 *
 * This reads them (getFleet) for the Processes page and the findings:
 *
 *   - process-restarting: a host restarted after an unclean end at least
 *     PROCESS_RESTARTS_WARN_COUNT times in the last hour (Fix from
 *     PROCESS_RESTARTS_FIX_COUNT). Restarts are counted per host, never
 *     starts per role: a restarted container keeps its container and a
 *     restarted pod its name, while a rollout or a scale-out starts new
 *     ones. A host's first start, a start that comes with a new version and
 *     a restart after a clean stop are no restart here, so a rolling upgrade
 *     or `docker compose restart` says nothing;
 *   - process-heap-pressure: a process that used more than
 *     PROCESS_MEMORY_PRESSURE_PERCENT of its container's memory limit - or,
 *     run by Node.js as the releases before 18.8.0 are, of its heap's - in
 *     each of its last PROCESS_SAMPLES_KEPT reports;
 *   - process-event-loop-blocked: one whose event loop was blocked
 *     PROCESS_EVENT_LOOP_BLOCKED_MS or more in each of its last
 *     PROCESS_SAMPLES_KEPT reports;
 *   - process-role-missing: a role seen in the last hour that no process
 *     reports any more, whose last processes did not stop cleanly. A role
 *     scaled to zero stops cleanly, and says nothing.
 *
 * And, since each process also says its build and what it reads of its own
 * settings (ProcessConfig, #12772), what one process alone would never see:
 *
 *   - process-mixed-versions: processes on different versions side by side
 *     for PROCESS_MIXED_AFTER_MS - a rollout that stopped half-way, a worker
 *     pinned to an old tag, a container that was not recreated - naming the
 *     roles and hosts on each. A rollout takes minutes, and says nothing;
 *   - process-settings-differ: a setting every process must share, such as
 *     ENCRYPTION_SECRET, with different values in different processes for as
 *     long. Compared by keyed fingerprints, so neither a value nor an
 *     unkeyed hash of a secret ever leaves its process;
 *   - and the processes each runtime check applies to (TLS verification
 *     turned off, a shipped ENCRYPTION_SECRET, an invalid setting), for
 *     InstallationHealth's own findings of them.
 *
 * Each fix is said for the install: Docker Compose's settings in config.env,
 * the Helm chart's values, or both when the server cannot tell. The
 * standalone quickstart (compose.quickstart.yml, #13059) has neither: its
 * one app container runs every role, its settings go in the .env beside
 * compose.quickstart.yml, and docker compose -f compose.quickstart.yml
 * applies them.
 *
 * With Valkey away nothing is read, and nothing is said.
 *
 * Pure, with no Node or browser APIs.
 */

// How often each process rewrites its view.
export const PROCESS_REPORT_EVERY_MS: number = 10 * 1000;

/*
 * A view this recent is a running process: a few reports, and room for a
 * blocked event loop or a slow Valkey to delay one.
 */
export const PROCESS_FRESH_FOR_MS: number = 45 * 1000;

// A view not rewritten for this long is forgotten.
export const PROCESS_VIEW_KEPT_FOR_MS: number = 60 * 60 * 1000;

// Boots are kept and shown for a day.
export const PROCESS_BOOTS_KEPT_FOR_MS: number = 24 * 60 * 60 * 1000;

// Restarts are counted over the last hour.
export const PROCESS_RESTARTS_WINDOW_MS: number = 60 * 60 * 1000;
export const PROCESS_RESTARTS_WARN_COUNT: number = 3;
export const PROCESS_RESTARTS_FIX_COUNT: number = 10;

// The share of a limit a process is too near.
export const PROCESS_MEMORY_PRESSURE_PERCENT: number = 90;

// How long a blocked event loop counts, in every one of the last reports.
export const PROCESS_EVENT_LOOP_BLOCKED_MS: number = 1000;

// The reports kept in a view, and read in a row.
export const PROCESS_SAMPLES_KEPT: number = 3;

// The longest first line of an error that is kept.
export const PROCESS_ERROR_MAX_LENGTH: number = 300;

/*
 * How long two versions, or two values of a setting, run side by side
 * before that is a finding: a rollout replaces its pods in minutes.
 */
export const PROCESS_MIXED_AFTER_MS: number = 10 * 60 * 1000;

// The most hosts a finding names for one role.
const HOSTS_NAMED_AT_MOST: number = 5;

// The most invalid settings a process's view keeps.
const INVALID_ENV_VARS_KEPT: number = 50;
// The most settings, and the longest value, read of what a process runs with (#12880).
const PROCESS_SETTINGS_READ_AT_MOST: number = 400;
const PROCESS_SETTING_LENGTH_READ_AT_MOST: number = 300;

// A fingerprint as ProcessRegistry makes one: 64 bits of an HMAC, in hex.
const FINGERPRINT_PATTERN: RegExp = /^[0-9a-f]{16}$/;

// An environment variable's name.
const ENV_VAR_NAME_PATTERN: RegExp = /^[A-Za-z_][A-Za-z0-9_]{0,99}$/;

/*
 * The settings every server process must share, compared by their
 * fingerprints (ProcessRegistry.getSettingsFingerprints): each with the
 * roles that read it, or null for every role. The two secrets first: what
 * one process encrypts with its ENCRYPTION_SECRET, or signs with its
 * ONEUPTIME_SECRET, another with a different one cannot read. The session
 * replay limit is enforced where uploads arrive and measured by the worker
 * (docs: telemetry/session-replay), so only those compare it.
 */
export const PROCESS_COMPARED_SETTINGS: Readonly<
  Record<string, ReadonlyArray<string> | null>
> = {
  ENCRYPTION_SECRET: null,
  ONEUPTIME_SECRET: null,
  DATABASE_NAME: null,
  CLICKHOUSE_DATABASE: null,
  HOST: null,
  HTTP_PROTOCOL: null,
  SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: ["all", "ingest", "worker"],
};

// Clocks differ a little between hosts: a time this far ahead is still now.
const CLOCK_SKEW_MS: number = 60 * 1000;

const MAX_TEXT_LENGTH: number = 200;

// How a boot ended.
export enum ProcessEnd {
  // Asked to stop: a rollout, `docker compose restart`, a scale-down.
  Stopped = "stopped",
  // Ended by an error it threw.
  Crashed = "crashed",
  // Stopped before it had started.
  FailedToStart = "failed-to-start",
  // Said nothing and was followed by another boot: killed, out of memory, its node lost.
  Unclean = "unclean",
}

// One report's samples.
export interface ProcessSample {
  // Heap used, as a percent of its limit; null when it could not be read.
  heapPercent: number | null;
  /*
   * The memory it held, as a percent of its container's limit: null where
   * the container has none, absent from a process of a release before 18.8.0.
   */
  memoryPercent?: number | null | undefined;
  // The longest the event loop was blocked since the report before, in ms.
  longestStallMs: number;
}

/*
 * What a process reads of its own settings (#12772): the runtime checks
 * OneUptime Health once made of the one process that answered, and a keyed
 * fingerprint of each setting every process must share - never a value,
 * nor an unkeyed hash of a secret.
 */
export interface ProcessConfig {
  // NODE_TLS_REJECT_UNAUTHORIZED=0: no TLS certificate is checked.
  isTlsVerifyDisabled: boolean;
  // ENCRYPTION_SECRET unset, or a value this repository ships.
  isEncryptionSecretShipped: boolean;
  isDevelopment: boolean;
  // The settings whose value was invalid, so their default was used instead.
  invalidEnvVars: Array<string>;
  // By setting name (PROCESS_COMPARED_SETTINGS).
  fingerprints: Record<string, string>;
  /*
   * The settings of OneUptime's own it runs with at another value than
   * their default, by name, never a secret (EffectiveSettings'
   * getProcessSettings): Settings > Configuration shows a setting whose
   * value differs between roles or pods (#12880). Absent from a process
   * from before.
   */
  settings?: Record<string, string> | undefined;
}

// What a process says of itself, every PROCESS_REPORT_EVERY_MS.
export interface ProcessView {
  // Random, one per start of a process.
  bootId: string;
  // Its pod's name on Kubernetes, its container's id on Docker Compose.
  hostname: string;
  // APP_ROLE: all, ingest, telemetry-writer, status-page or worker.
  role: string;
  version: string;
  startedAt: string;
  reportedAt: string;
  heapUsedBytes: number | null;
  heapLimitBytes: number | null;
  rssBytes: number | null;
  // Its container's memory limit; null when it has none.
  memoryLimitBytes: number | null;
  // The longest garbage collection pause since the report before, in ms.
  longestGcPauseMs: number | null;
  // Its last reports, oldest first: at most PROCESS_SAMPLES_KEPT.
  samples: Array<ProcessSample>;
  // GIT_SHA, the commit its image was built from; null when unknown.
  build?: string | null | undefined;
  // What it reads of its settings; null from a process from before #12772.
  config?: ProcessConfig | null | undefined;
}

// What the boot before a start, on the same host, last reported.
export interface ProcessPreviousBoot {
  bootId: string;
  version: string;
  startedAt: string;
  reportedAt: string;
  // Its memory use as a percent of the nearer limit, heap or container; null when unknown.
  memoryPercent: number | null;
}

export type ProcessBootEvent =
  | "started"
  | ProcessEnd.Stopped
  | ProcessEnd.Crashed
  | ProcessEnd.FailedToStart;

// One entry of the boots kept for a day.
export interface ProcessBootRecord {
  bootId: string;
  hostname: string;
  role: string;
  version: string;
  startedAt: string;
  // When it was written.
  at: string;
  event: ProcessBootEvent;
  // The error's first line: when it crashed or failed to start.
  error: string | null;
  // On a start: the boot before it on this host, as it last reported.
  previous: ProcessPreviousBoot | null;
}

// A process that reports now.
export interface ProcessRunning extends ProcessView {
  // How often its host restarted after an unclean end in the last hour.
  uncleanRestartsLastHour: number;
}

// A boot that ended in the last day.
export interface ProcessEndedBoot {
  bootId: string;
  hostname: string;
  role: string;
  version: string;
  startedAt: string;
  // When it ended, as near as can be told.
  endedAt: string;
  end: ProcessEnd;
  // The error's first line: crashed or failed to start.
  error: string | null;
  // Its last report's memory use, as a percent of the nearer limit: for an unclean end.
  memoryPercent: number | null;
  // Another boot of the same version followed on the same host.
  isRestarted: boolean;
}

// A role no process reports any more, though one did in the last hour.
export interface ProcessMissingRole {
  role: string;
  lastReportedAt: string;
  hostnames: Array<string>;
}

// Every process, as OneUptime Health reads them.
export interface ProcessFleet {
  checkedAt: string;
  /*
   * ServerInstallKind: docker-compose, docker-compose-quickstart, kubernetes
   * or unknown.
   */
  installKind: string;
  running: Array<ProcessRunning>;
  // The boots that ended in the last day, newest first.
  ended: Array<ProcessEndedBoot>;
  missingRoles: Array<ProcessMissingRole>;
}

// A count in a finding's words: "3 times".
export interface ProcessPlural {
  count: number;
  one: string;
  other: string;
}

export enum ProcessFindingKind {
  Restarting = "restarting",
  HeapPressure = "heap-pressure",
  EventLoopBlocked = "event-loop-blocked",
  RoleMissing = "role-missing",
  MixedVersions = "mixed-versions",
  SettingsDiffer = "settings-differ",
}

// A finding about the processes, for InstallationHealth to make one of.
export interface ProcessFindingSpec {
  kind: ProcessFindingKind;
  // Unique among the findings.
  id: string;
  isFix: boolean;
  words: string;
  fix: string;
  values: Record<string, string>;
  plurals?: Record<string, ProcessPlural> | undefined;
  times?: Record<string, string> | undefined;
}

// The findings' ids, beside InstallationHealthFindingId's.
export const PROCESS_FINDING_IDS: Readonly<Record<ProcessFindingKind, string>> =
  {
    [ProcessFindingKind.Restarting]: "process-restarting",
    [ProcessFindingKind.HeapPressure]: "process-heap-pressure",
    [ProcessFindingKind.EventLoopBlocked]: "process-event-loop-blocked",
    [ProcessFindingKind.RoleMissing]: "process-role-missing",
    [ProcessFindingKind.MixedVersions]: "process-mixed-versions",
    [ProcessFindingKind.SettingsDiffer]: "process-settings-differ",
  };

/*
 * What a host's restarts say, by how its last unclean boot ended. Each
 * names the role and the host; {{restarts}} is PROCESS_RESTART_TIMES in the
 * reader's plural.
 */
export const PROCESS_RESTARTING_WORDS: Readonly<{
  unclean: string;
  outOfMemory: string;
  crashed: string;
  failedToStart: string;
}> = {
  unclean: translationKey(
    "The {{role}} process on {{host}} restarted {{restarts}} in the last hour. Its last run ended without a clean shutdown.",
  ),
  outOfMemory: translationKey(
    "The {{role}} process on {{host}} restarted {{restarts}} in the last hour. Its last run ended without a clean shutdown, probably out of memory: it last used {{percent}}% of its memory.",
  ),
  crashed: translationKey(
    "The {{role}} process on {{host}} restarted {{restarts}} in the last hour. Its last run crashed: {{error}}",
  ),
  failedToStart: translationKey(
    "The {{role}} process on {{host}} restarted {{restarts}} in the last hour. It failed to start: {{error}}",
  ),
};

export const PROCESS_RESTART_TIMES: Readonly<{ one: string; other: string }> = {
  one: translationKey("{{count}} time"),
  other: translationKey("{{count}} times"),
};

export const PROCESS_MEMORY_PRESSURE_WORDS: string = translationKey(
  "The {{role}} process on {{host}} used more than 90% of its container's memory limit ({{used}} of {{limit}}) in each of its last three reports. At the limit, the system ends the process, and it starts again.",
);

// The same of a process of a release before 18.8.0, which has a heap of its own.
export const PROCESS_HEAP_PRESSURE_WORDS: string = translationKey(
  "The {{role}} process on {{host}} used more than 90% of its heap ({{used}} of {{limit}}) in each of its last three reports. When the heap runs out, the process crashes and restarts.",
);

export const PROCESS_EVENT_LOOP_BLOCKED_WORDS: string = translationKey(
  "The {{role}} process on {{host}} was blocked for {{stall}} at a time in each of its last three reports, so its requests and jobs waited.",
);

export const PROCESS_EVENT_LOOP_BLOCKED_FIX: string = translationKey(
  "Read its log around those times for the request or job that held it. If it is busy all the time, run more replicas of it or give it more CPU.",
);

export const PROCESS_ROLE_MISSING_WORDS: string = translationKey(
  "No {{role}} process has reported since {{time}}, and the last ones did not stop cleanly: {{hosts}}.",
);

export const PROCESS_ROLE_MISSING_FIX: string = translationKey(
  "Check that its containers or pods are running (docker compose ps on Docker Compose, kubectl get pods on Kubernetes), and read their log for why they stopped.",
);

/*
 * The standalone quickstart's own (#13059): every role runs in its app
 * container, whose log docker compose -f compose.quickstart.yml shows.
 * Docker Compose, Kubernetes and a server that cannot tell read the words
 * for both.
 */
export const PROCESS_ROLE_MISSING_FIX_ON: InstallKindWords = {
  [ServerInstallKind.DockerComposeQuickstart]: translationKey(
    "Check that its containers are running (docker compose -f compose.quickstart.yml ps), and read their log for why they stopped: docker compose -f compose.quickstart.yml logs app.",
  ),
};

// The catalogue's fixes, when nothing more can be said.
export const PROCESS_RESTARTING_FIX: string = translationKey(
  "Read what the process logged before it stopped, in its container's or its pod's log.",
);

export const PROCESS_MEMORY_FIX: string = translationKey(
  "Give the process more memory: raise its container's memory limit.",
);

// Where to read why a process stopped, by install.
export const PROCESS_LOG_FIXES: Readonly<{
  dockerCompose: string;
  kubernetes: string;
  unknown: string;
  quickstart: string;
}> = {
  dockerCompose: translationKey(
    "Read what it logged before it stopped: docker compose logs {{service}}.",
  ),
  kubernetes: translationKey(
    "Read what it logged before it stopped: kubectl logs --previous {{host}}.",
  ),
  unknown: translationKey(
    "Read what it logged before it stopped: docker compose logs {{service}} on Docker Compose, or kubectl logs --previous {{host}} on Kubernetes.",
  ),
  // The standalone quickstart's (#13059): {{service}} is its app.
  quickstart: translationKey(
    "Read what it logged before it stopped: docker compose -f compose.quickstart.yml logs {{service}}.",
  ),
};

/*
 * How to give a process more memory, by install. OneUptime's services run
 * no Node.js any more, so no setting holds them to a heap (#14756): a
 * container's memory limit does, where it has one, and else the server's
 * memory. On Docker Compose only the low-RAM profile, or a limit somebody
 * set, gives it one.
 */
export const PROCESS_MEMORY_FIXES: Readonly<{
  dockerCompose: string;
  kubernetes: string;
  unknown: string;
  quickstart: string;
}> = {
  // npm start reads docker-compose.override.yml after the low-RAM profile (WithConfig.sh).
  dockerCompose: translationKey(
    "Give it more memory: if its container has a memory limit, as with the low-RAM profile, raise mem_limit of {{service}} in docker-compose.override.yml and run npm start. If it has none, give the server more memory.",
  ),
  kubernetes: translationKey(
    "Give it more memory: raise {{component}}.resources.limits.memory in your Helm values, and run helm upgrade.",
  ),
  unknown: translationKey(
    "Give it more memory: on Docker Compose, raise its container's memory limit if it has one, or give the server more memory; on Kubernetes, raise {{component}}.resources.limits.memory in your Helm values.",
  ),
  /*
   * The standalone quickstart's (#13059). It has no low-RAM profile, and
   * its app no memory limit but one somebody wrote into its file.
   */
  quickstart: translationKey(
    "Give it more memory: if you set mem_limit of {{service}} in compose.quickstart.yml, raise it there. If you did not, give the server more memory. Then run docker compose -f compose.quickstart.yml up -d.",
  ),
};

/*
 * Processes on different versions: {{versions}} is each version with the
 * roles and hosts on it, "18.3.2: worker (oneuptime-worker-1); 18.4.0: app
 * (oneuptime-app-1)".
 */
export const PROCESS_MIXED_VERSIONS_WORDS: string = translationKey(
  "Since {{time}}, OneUptime's server processes have run different versions side by side: {{versions}}.",
);

// The first release whose server is Rust: the ones before it are Node.js.
const FIRST_RUST_RELEASE: string = "18.8.0";

/*
 * The same while Node.js servers run beside Rust ones: these leave the
 * scheduled jobs to those until they stop, and not for longer than 15 minutes
 * (#17073, LEFT_TO_NODE_AT_MOST in bullmq_cutover.rs).
 */
export const PROCESS_MIXED_VERSIONS_BESIDE_NODE_WORDS: string = translationKey(
  "Since {{time}}, OneUptime's server processes have run different versions side by side: {{versions}}. Those from before 18.8.0 run the scheduled jobs until they stop. After 15 minutes the newer ones run them as well, and each scheduled workflow runs twice.",
);

// How to bring every process to one release, by install.
export const PROCESS_MIXED_VERSIONS_FIXES: Readonly<{
  dockerCompose: string;
  kubernetes: string;
  unknown: string;
  quickstart: string;
}> = {
  dockerCompose: translationKey(
    "Run npm start, so every container is recreated on the release config.env names (APP_TAG). docker compose ps shows the image each container runs.",
  ),
  kubernetes: translationKey(
    "Find why the new pods do not replace the old ones: kubectl rollout status deployment and kubectl describe pod show an image that cannot be pulled or a pod that cannot be scheduled. Then run helm upgrade again.",
  ),
  unknown: translationKey(
    "On Docker Compose, run npm start, so every container is recreated on the release config.env names. On Kubernetes, find why the new pods do not replace the old ones (kubectl rollout status deployment, kubectl describe pod), then run helm upgrade again.",
  ),
  /*
   * The standalone quickstart's (#13059): its update pulls every image
   * again, on the release compose.quickstart.yml names (APP_TAG, release
   * unless its .env sets it).
   */
  quickstart: translationKey(
    "Run the update: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d, so every container is recreated on the release compose.quickstart.yml names (APP_TAG). docker compose -f compose.quickstart.yml ps shows the image each container runs.",
  ),
};

/*
 * Settings that differ: {{settings}} is each setting with the processes on
 * each of its values - "ENCRYPTION_SECRET: app (oneuptime-app-1) ≠ worker
 * (oneuptime-worker-1)" - and never a value.
 */
export const PROCESS_SETTINGS_DIFFER_WORDS: string = translationKey(
  "Since {{time}}, these settings have differed between OneUptime's server processes: {{settings}}. Each process acts on its own value: what one encrypts with its ENCRYPTION_SECRET, another cannot read.",
);

// How to give every process the same value, by install.
export const PROCESS_SETTINGS_DIFFER_FIXES: Readonly<{
  dockerCompose: string;
  kubernetes: string;
  unknown: string;
  quickstart: string;
}> = {
  dockerCompose: translationKey(
    "Set each of them once, in config.env, take it out of any docker-compose.override.yml that sets it for one service, and run npm start so every container is recreated with it.",
  ),
  kubernetes: translationKey(
    "Set each of them once for every component in your Helm values, not in one component's extraEnv, and run helm upgrade. Pods that kept an old value of a Secret you changed take the new one on a restart: kubectl rollout restart deployment.",
  ),
  unknown: translationKey(
    "Give each of them the same value in every process: once in config.env on Docker Compose, then npm start; once for every component in your Helm values on Kubernetes, then helm upgrade.",
  ),
  /*
   * The standalone quickstart's (#13059): one service sets a setting of its
   * own only in a compose.quickstart.yml that was changed, or in a compose
   * file added with -f. Its secrets reach the app from the server-secrets
   * volume, which init-secrets writes from .env, as the app starts: up -d
   * alone does not recreate a container whose own settings did not change,
   * so --force-recreate recreates them all.
   */
  quickstart: translationKey(
    "Set each of them once, in .env beside compose.quickstart.yml, take it out of compose.quickstart.yml or any compose file you add with -f where one service sets it, and run docker compose -f compose.quickstart.yml up -d --force-recreate so every container is recreated with it.",
  ),
};

// Docker Compose's service for each role.
const COMPOSE_SERVICES: Readonly<Record<string, string>> = {
  all: "app",
  worker: "worker",
  "telemetry-writer": "telemetry-writer",
};

// The Helm chart's component for each role.
const HELM_COMPONENTS: Readonly<Record<string, string>> = {
  all: "app",
  worker: "worker",
  "telemetry-writer": "telemetryWriter",
  ingest: "ingest",
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

// A text as kept: trimmed, without control characters, bounded; null when empty.
const readText: (value: unknown, limit?: number) => string | null = (
  value: unknown,
  limit: number = MAX_TEXT_LENGTH,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = Array.from(value)
    .filter((character: string): boolean => {
      return character >= " " && character !== "\u007f";
    })
    .join("")
    .trim();

  return text ? text.slice(0, limit) : null;
};

// A time as kept: one a date can be read from.
const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  const text: string | null = readText(value, 64);

  return text && !Number.isNaN(Date.parse(text)) ? text : null;
};

const readCount: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : null;
};

const readPercent: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  const count: number | null = readCount(value);

  return count === null ? null : Math.min(count, 1000);
};

const timeOf: (value: string) => number = (value: string): number => {
  return Date.parse(value);
};

const isEnd: (value: unknown) => value is ProcessEnd = (
  value: unknown,
): value is ProcessEnd => {
  return Object.values(ProcessEnd).includes(value as ProcessEnd);
};

// Running processes that hold the same version, or the same value of a setting.
interface ProcessGroup {
  key: string;
  processes: Array<ProcessRunning>;
  // The earliest start among them.
  sinceMs: number;
}

interface Boot {
  bootId: string;
  hostname: string;
  role: string;
  version: string;
  startedAt: string;
  // How it said it ended, and when.
  event: ProcessEnd | null;
  eventAt: string | null;
  error: string | null;
  // What the boot that followed it saw of it.
  lastReportedAt: string | null;
  memoryPercent: number | null;
}

export default class ProcessHealthUtil {
  // A role as people call it: the App's "all" is the app.
  public static getRoleName(role: string): string {
    return role === "all" ? "app" : role;
  }

  // The error's first line, as a boot keeps it.
  public static getFirstLine(error: unknown): string | null {
    let text: string = "";

    if (error instanceof Error) {
      text = error.message || error.name || "";
    } else if (typeof error === "string") {
      text = error;
    } else if (isObject(error) && typeof error["message"] === "string") {
      text = error["message"];
    }

    const line: string | undefined = text
      .split(/\r?\n/)
      .map((part: string): string => {
        return part.trim();
      })
      .find((part: string): boolean => {
        return part.length > 0;
      });

    return line ? readText(line, PROCESS_ERROR_MAX_LENGTH) : null;
  }

  /*
   * A memory use as a percent of the nearer limit: the heap's, or the
   * container's. Null when neither can be read.
   */
  public static getMemoryPercent(view: {
    heapUsedBytes: number | null;
    heapLimitBytes: number | null;
    rssBytes: number | null;
    memoryLimitBytes: number | null;
  }): number | null {
    const percents: Array<number> = [];

    if (view.heapUsedBytes !== null && view.heapLimitBytes) {
      percents.push((view.heapUsedBytes / view.heapLimitBytes) * 100);
    }

    if (view.rssBytes !== null && view.memoryLimitBytes) {
      percents.push((view.rssBytes / view.memoryLimitBytes) * 100);
    }

    return percents.length > 0 ? Math.round(Math.max(...percents)) : null;
  }

  // A view as kept in Valkey, read strictly: null when it is not one.
  public static readView(value: unknown): ProcessView | null {
    if (!isObject(value)) {
      return null;
    }

    const bootId: string | null = readText(value["bootId"], 64);
    const hostname: string | null = readText(value["hostname"]);
    const role: string | null = readText(value["role"], 64);
    const version: string | null = readText(value["version"], 100);
    const startedAt: string | null = readTime(value["startedAt"]);
    const reportedAt: string | null = readTime(value["reportedAt"]);

    if (
      !bootId ||
      !hostname ||
      !role ||
      !version ||
      !startedAt ||
      !reportedAt
    ) {
      return null;
    }

    const samples: Array<ProcessSample> = Array.isArray(value["samples"])
      ? (value["samples"] as Array<unknown>)
          .filter(isObject)
          .map((sample: Record<string, unknown>): ProcessSample => {
            return {
              heapPercent: readPercent(sample["heapPercent"]),
              memoryPercent: readPercent(sample["memoryPercent"]),
              longestStallMs: readCount(sample["longestStallMs"]) || 0,
            };
          })
          .slice(-PROCESS_SAMPLES_KEPT)
      : [];

    return {
      bootId,
      hostname,
      role,
      version,
      startedAt,
      reportedAt,
      heapUsedBytes: readCount(value["heapUsedBytes"]),
      heapLimitBytes: readCount(value["heapLimitBytes"]),
      rssBytes: readCount(value["rssBytes"]),
      memoryLimitBytes: readCount(value["memoryLimitBytes"]),
      longestGcPauseMs: readCount(value["longestGcPauseMs"]),
      samples,
      build: readText(value["build"], 100),
      config: ProcessHealthUtil.readConfig(value["config"]),
    };
  }

  /*
   * What a process says of its settings, read strictly: null when it is not
   * that. Only the settings OneUptime compares, each with a fingerprint as
   * ProcessRegistry makes one, and only names of environment variables.
   */
  public static readConfig(value: unknown): ProcessConfig | null {
    if (!isObject(value)) {
      return null;
    }

    const fingerprints: Record<string, string> = {};
    const stored: unknown = value["fingerprints"];

    if (isObject(stored)) {
      for (const name of Object.keys(PROCESS_COMPARED_SETTINGS)) {
        const fingerprint: unknown = stored[name];

        if (
          typeof fingerprint === "string" &&
          FINGERPRINT_PATTERN.test(fingerprint)
        ) {
          fingerprints[name] = fingerprint;
        }
      }
    }

    const invalidEnvVars: Array<string> = [];

    for (const name of Array.isArray(value["invalidEnvVars"])
      ? (value["invalidEnvVars"] as Array<unknown>)
      : []) {
      if (
        typeof name === "string" &&
        ENV_VAR_NAME_PATTERN.test(name) &&
        !invalidEnvVars.includes(name) &&
        invalidEnvVars.length < INVALID_ENV_VARS_KEPT
      ) {
        invalidEnvVars.push(name);
      }
    }

    // What it runs with (#12880): names of environment variables and short texts only.
    const settings: Record<string, string> = {};
    const storedSettings: unknown = value["settings"];

    if (isObject(storedSettings)) {
      for (const name of Object.keys(storedSettings).slice(
        0,
        PROCESS_SETTINGS_READ_AT_MOST,
      )) {
        const setting: unknown = storedSettings[name];

        if (
          ENV_VAR_NAME_PATTERN.test(name) &&
          typeof setting === "string" &&
          setting.length <= PROCESS_SETTING_LENGTH_READ_AT_MOST
        ) {
          settings[name] = setting;
        }
      }
    }

    return {
      isTlsVerifyDisabled: value["isTlsVerifyDisabled"] === true,
      isEncryptionSecretShipped: value["isEncryptionSecretShipped"] === true,
      isDevelopment: value["isDevelopment"] === true,
      invalidEnvVars: invalidEnvVars,
      fingerprints: fingerprints,
      settings: isObject(storedSettings) ? settings : undefined,
    };
  }

  // A boot's record as kept in Valkey, read strictly: null when it is not one.
  public static readBootRecord(value: unknown): ProcessBootRecord | null {
    if (!isObject(value)) {
      return null;
    }

    const bootId: string | null = readText(value["bootId"], 64);
    const hostname: string | null = readText(value["hostname"]);
    const role: string | null = readText(value["role"], 64);
    const version: string | null = readText(value["version"], 100);
    const startedAt: string | null = readTime(value["startedAt"]);
    const at: string | null = readTime(value["at"]);
    const event: unknown = value["event"];

    if (
      !bootId ||
      !hostname ||
      !role ||
      !version ||
      !startedAt ||
      !at ||
      !(
        event === "started" ||
        event === ProcessEnd.Stopped ||
        event === ProcessEnd.Crashed ||
        event === ProcessEnd.FailedToStart
      )
    ) {
      return null;
    }

    let previous: ProcessPreviousBoot | null = null;

    if (isObject(value["previous"])) {
      const before: Record<string, unknown> = value["previous"];
      const previousBootId: string | null = readText(before["bootId"], 64);
      const previousVersion: string | null = readText(before["version"], 100);
      const previousStartedAt: string | null = readTime(before["startedAt"]);
      const previousReportedAt: string | null = readTime(before["reportedAt"]);

      if (
        previousBootId &&
        previousVersion &&
        previousStartedAt &&
        previousReportedAt &&
        previousBootId !== bootId
      ) {
        previous = {
          bootId: previousBootId,
          version: previousVersion,
          startedAt: previousStartedAt,
          reportedAt: previousReportedAt,
          memoryPercent: readPercent(before["memoryPercent"]),
        };
      }
    }

    return {
      bootId,
      hostname,
      role,
      version,
      startedAt,
      at,
      event: event as ProcessBootEvent,
      error:
        event === ProcessEnd.Crashed || event === ProcessEnd.FailedToStart
          ? readText(value["error"], PROCESS_ERROR_MAX_LENGTH)
          : null,
      previous,
    };
  }

  /*
   * Every process, from the views and the boots kept in Valkey, at nowMs:
   * the processes that report now, the boots that ended in the last day,
   * and the roles no process reports any more.
   */
  public static getFleet(data: {
    views: Array<ProcessView>;
    records: Array<ProcessBootRecord>;
    nowMs: number;
    installKind: string;
  }): ProcessFleet {
    const nowMs: number = data.nowMs;
    const isRecent: (time: string, withinMs: number) => boolean = (
      time: string,
      withinMs: number,
    ): boolean => {
      const at: number = timeOf(time);

      return at >= nowMs - withinMs && at <= nowMs + CLOCK_SKEW_MS;
    };

    const views: Array<ProcessView> = data.views.filter(
      (view: ProcessView): boolean => {
        return isRecent(view.reportedAt, PROCESS_VIEW_KEPT_FOR_MS);
      },
    );
    const freshViews: Array<ProcessView> = views.filter(
      (view: ProcessView): boolean => {
        return isRecent(view.reportedAt, PROCESS_FRESH_FOR_MS);
      },
    );
    const records: Array<ProcessBootRecord> = data.records.filter(
      (record: ProcessBootRecord): boolean => {
        return isRecent(record.at, PROCESS_BOOTS_KEPT_FOR_MS);
      },
    );

    // Every boot the records and the views name, by its id.
    const boots: Map<string, Boot> = new Map<string, Boot>();
    const bootOf: (data: {
      bootId: string;
      hostname: string;
      role: string;
      version: string;
      startedAt: string;
    }) => Boot = (identity: {
      bootId: string;
      hostname: string;
      role: string;
      version: string;
      startedAt: string;
    }): Boot => {
      let boot: Boot | undefined = boots.get(identity.bootId);

      if (!boot) {
        boot = {
          bootId: identity.bootId,
          hostname: identity.hostname,
          role: identity.role,
          version: identity.version,
          startedAt: identity.startedAt,
          event: null,
          eventAt: null,
          error: null,
          lastReportedAt: null,
          memoryPercent: null,
        };
        boots.set(identity.bootId, boot);
      }

      return boot;
    };

    for (const record of records) {
      const boot: Boot = bootOf(record);

      if (record.event !== "started" && isEnd(record.event)) {
        // The first end it said is how it ended.
        if (!boot.event || timeOf(record.at) < timeOf(boot.eventAt || "")) {
          boot.event = record.event;
          boot.eventAt = record.at;
          boot.error = record.error;
        }
      }

      if (record.event === "started" && record.previous) {
        const previous: Boot = bootOf({
          bootId: record.previous.bootId,
          hostname: record.hostname,
          role: record.role,
          version: record.previous.version,
          startedAt: record.previous.startedAt,
        });

        previous.lastReportedAt = record.previous.reportedAt;
        previous.memoryPercent = record.previous.memoryPercent;
      }
    }

    for (const view of views) {
      const boot: Boot = bootOf(view);

      if (
        !boot.lastReportedAt ||
        timeOf(view.reportedAt) > timeOf(boot.lastReportedAt)
      ) {
        boot.lastReportedAt = view.reportedAt;
        boot.memoryPercent = ProcessHealthUtil.getMemoryPercent(view);
      }
    }

    // Each host's boots, oldest first: a host is its name and its role.
    const byHost: Map<string, Array<Boot>> = new Map<string, Array<Boot>>();

    for (const boot of boots.values()) {
      const host: string = `${boot.hostname}\u0000${boot.role}`;
      const hostBoots: Array<Boot> = byHost.get(host) || [];

      hostBoots.push(boot);
      byHost.set(host, hostBoots);
    }

    const ended: Array<ProcessEndedBoot> = [];
    const uncleanRestartsLastHour: Map<string, number> = new Map<
      string,
      number
    >();
    // A boot that reports now has not ended, whatever started after it.
    const runningBootIds: Set<string> = new Set<string>(
      freshViews.map((view: ProcessView): string => {
        return view.bootId;
      }),
    );

    for (const [host, hostBoots] of byHost.entries()) {
      hostBoots.sort((a: Boot, b: Boot): number => {
        return timeOf(a.startedAt) - timeOf(b.startedAt);
      });

      let restarts: number = 0;

      hostBoots.forEach((boot: Boot, index: number): void => {
        const next: Boot | undefined = hostBoots[index + 1];
        let end: ProcessEnd | null = boot.event;
        let endedAt: string | null = boot.eventAt;

        // Followed by another boot without a word: it ended uncleanly.
        if (!end && next && !runningBootIds.has(boot.bootId)) {
          end = ProcessEnd.Unclean;
          endedAt = boot.lastReportedAt || next.startedAt;
        }

        if (!end || !endedAt) {
          return;
        }

        const isRestarted: boolean = Boolean(
          next && next.version === boot.version,
        );

        if (
          isRestarted &&
          end !== ProcessEnd.Stopped &&
          isRecent(endedAt, PROCESS_RESTARTS_WINDOW_MS)
        ) {
          restarts++;
        }

        if (isRecent(endedAt, PROCESS_BOOTS_KEPT_FOR_MS)) {
          ended.push({
            bootId: boot.bootId,
            hostname: boot.hostname,
            role: boot.role,
            version: boot.version,
            startedAt: boot.startedAt,
            endedAt: endedAt,
            end: end,
            error: boot.error,
            memoryPercent:
              end === ProcessEnd.Unclean ? boot.memoryPercent : null,
            isRestarted: isRestarted,
          });
        }
      });

      uncleanRestartsLastHour.set(host, restarts);
    }

    ended.sort((a: ProcessEndedBoot, b: ProcessEndedBoot): number => {
      return timeOf(b.endedAt) - timeOf(a.endedAt);
    });

    // The newest fresh view of each host.
    const runningByHost: Map<string, ProcessView> = new Map<
      string,
      ProcessView
    >();

    for (const view of freshViews) {
      const host: string = `${view.hostname}\u0000${view.role}`;
      const known: ProcessView | undefined = runningByHost.get(host);

      if (!known || timeOf(view.reportedAt) > timeOf(known.reportedAt)) {
        runningByHost.set(host, view);
      }
    }

    const running: Array<ProcessRunning> = Array.from(runningByHost.entries())
      .map(([host, view]: [string, ProcessView]): ProcessRunning => {
        return {
          ...view,
          uncleanRestartsLastHour: uncleanRestartsLastHour.get(host) || 0,
        };
      })
      .sort((a: ProcessRunning, b: ProcessRunning): number => {
        return (
          ProcessHealthUtil.getRoleName(a.role).localeCompare(
            ProcessHealthUtil.getRoleName(b.role),
          ) || a.hostname.localeCompare(b.hostname)
        );
      });

    // The roles seen in the last hour that no process reports now.
    const runningRoles: Set<string> = new Set<string>(
      running.map((view: ProcessRunning): string => {
        return view.role;
      }),
    );
    const missing: Map<string, ProcessMissingRole> = new Map<
      string,
      ProcessMissingRole
    >();

    for (const view of views) {
      if (runningRoles.has(view.role)) {
        continue;
      }

      const boot: Boot | undefined = boots.get(view.bootId);

      // Stopped on purpose: scaled to zero, or stopped with its install.
      if (boot && boot.event === ProcessEnd.Stopped) {
        continue;
      }

      const entry: ProcessMissingRole = missing.get(view.role) || {
        role: view.role,
        lastReportedAt: view.reportedAt,
        hostnames: [],
      };

      if (timeOf(view.reportedAt) > timeOf(entry.lastReportedAt)) {
        entry.lastReportedAt = view.reportedAt;
      }

      if (!entry.hostnames.includes(view.hostname)) {
        entry.hostnames.push(view.hostname);
      }

      missing.set(view.role, entry);
    }

    return {
      checkedAt: new Date(nowMs).toISOString(),
      installKind: data.installKind,
      running: running,
      ended: ended,
      missingRoles: Array.from(missing.values())
        .map((entry: ProcessMissingRole): ProcessMissingRole => {
          return { ...entry, hostnames: [...entry.hostnames].sort() };
        })
        .sort((a: ProcessMissingRole, b: ProcessMissingRole): number => {
          return a.role.localeCompare(b.role);
        }),
    };
  }

  // Whether a share was above PROCESS_MEMORY_PRESSURE_PERCENT in each of the last reports.
  private static isUnderPressure(
    view: ProcessView,
    shareOf: (sample: ProcessSample) => number | null | undefined,
  ): boolean {
    return (
      view.samples.length >= PROCESS_SAMPLES_KEPT &&
      view.samples
        .slice(-PROCESS_SAMPLES_KEPT)
        .every((sample: ProcessSample): boolean => {
          return (shareOf(sample) ?? 0) > PROCESS_MEMORY_PRESSURE_PERCENT;
        })
    );
  }

  // Whether a process used more than its share of its heap in each of its last reports.
  public static isUnderHeapPressure(view: ProcessView): boolean {
    return ProcessHealthUtil.isUnderPressure(
      view,
      (sample: ProcessSample): number | null => {
        return sample.heapPercent;
      },
    );
  }

  // The same of its container's memory limit.
  public static isUnderMemoryPressure(view: ProcessView): boolean {
    return ProcessHealthUtil.isUnderPressure(
      view,
      (sample: ProcessSample): number | null | undefined => {
        return sample.memoryPercent;
      },
    );
  }

  // Whether a process's event loop was blocked in each of its last reports.
  public static isEventLoopBlocked(view: ProcessView): boolean {
    return (
      view.samples.length >= PROCESS_SAMPLES_KEPT &&
      view.samples
        .slice(-PROCESS_SAMPLES_KEPT)
        .every((sample: ProcessSample): boolean => {
          return sample.longestStallMs >= PROCESS_EVENT_LOOP_BLOCKED_MS;
        })
    );
  }

  /*
   * Bytes as the findings write them: "412 MB", "2.1 GB", the figure held
   * to its unit by a no-break space (#8457).
   */
  public static formatBytes(bytes: number): string {
    const gigabyte: number = 1000 * 1000 * 1000;

    if (!Number.isFinite(bytes) || bytes < 0) {
      return "0\u00A0MB";
    }

    if (bytes < gigabyte) {
      return `${Math.round(bytes / (1000 * 1000))}\u00A0MB`;
    }

    return `${Math.round((bytes / gigabyte) * 10) / 10}\u00A0GB`;
  }

  // A stall as the findings write it: "2.1 s".
  public static formatStall(ms: number): string {
    return `${Math.round(ms / 100) / 10}\u00A0s`;
  }

  /*
   * The values every process fix may name, for a role on a host. On the
   * standalone quickstart (#13059) every role runs in its app service.
   */
  public static getFixValues(
    role: string,
    hostname: string,
    installKind?: string | undefined,
  ): Record<string, string> {
    const isQuickstart: boolean =
      installKind === ServerInstallKind.DockerComposeQuickstart;

    return {
      component: HELM_COMPONENTS[role] || "app",
      service: isQuickstart ? "app" : COMPOSE_SERVICES[role] || "app",
      host: hostname,
    };
  }

  // How to give a process more memory, on this install.
  public static getMemoryFix(installKind: string): string {
    if (installKind === "docker-compose") {
      return PROCESS_MEMORY_FIXES.dockerCompose;
    }

    if (installKind === ServerInstallKind.DockerComposeQuickstart) {
      return PROCESS_MEMORY_FIXES.quickstart;
    }

    if (installKind === "kubernetes") {
      return PROCESS_MEMORY_FIXES.kubernetes;
    }

    return PROCESS_MEMORY_FIXES.unknown;
  }

  // Where to read why a process stopped, on this install.
  public static getLogFix(installKind: string): string {
    if (installKind === "docker-compose") {
      return PROCESS_LOG_FIXES.dockerCompose;
    }

    if (installKind === ServerInstallKind.DockerComposeQuickstart) {
      return PROCESS_LOG_FIXES.quickstart;
    }

    if (installKind === "kubernetes") {
      return PROCESS_LOG_FIXES.kubernetes;
    }

    return PROCESS_LOG_FIXES.unknown;
  }

  // How to bring every process to one release, on this install.
  public static getMixedVersionsFix(installKind: string): string {
    if (installKind === "docker-compose") {
      return PROCESS_MIXED_VERSIONS_FIXES.dockerCompose;
    }

    if (installKind === ServerInstallKind.DockerComposeQuickstart) {
      return PROCESS_MIXED_VERSIONS_FIXES.quickstart;
    }

    if (installKind === "kubernetes") {
      return PROCESS_MIXED_VERSIONS_FIXES.kubernetes;
    }

    return PROCESS_MIXED_VERSIONS_FIXES.unknown;
  }

  // How to give every process the same value of a setting, on this install.
  public static getSettingsDifferFix(installKind: string): string {
    if (installKind === "docker-compose") {
      return PROCESS_SETTINGS_DIFFER_FIXES.dockerCompose;
    }

    if (installKind === ServerInstallKind.DockerComposeQuickstart) {
      return PROCESS_SETTINGS_DIFFER_FIXES.quickstart;
    }

    if (installKind === "kubernetes") {
      return PROCESS_SETTINGS_DIFFER_FIXES.kubernetes;
    }

    return PROCESS_SETTINGS_DIFFER_FIXES.unknown;
  }

  // Where to look when a role's processes stopped reporting, on this install.
  public static getRoleMissingFix(installKind: string): string {
    return getInstallKindWords({
      installKind: readServerInstallKind(installKind),
      both: PROCESS_ROLE_MISSING_FIX,
      byInstallKind: PROCESS_ROLE_MISSING_FIX_ON,
    });
  }

  /*
   * Processes as a finding names them, by role, each role's hosts at most
   * HOSTS_NAMED_AT_MOST: "app (oneuptime-app-1, oneuptime-app-2), worker
   * (oneuptime-worker-1)".
   */
  public static describeProcesses(
    processes: ReadonlyArray<{ role: string; hostname: string }>,
  ): string {
    const byRole: Map<string, Array<string>> = new Map<string, Array<string>>();

    for (const entry of processes) {
      const role: string = ProcessHealthUtil.getRoleName(entry.role);
      const hosts: Array<string> = byRole.get(role) || [];

      if (!hosts.includes(entry.hostname)) {
        hosts.push(entry.hostname);
      }

      byRole.set(role, hosts);
    }

    return Array.from(byRole.entries())
      .sort(
        (a: [string, Array<string>], b: [string, Array<string>]): number => {
          return a[0].localeCompare(b[0]);
        },
      )
      .map(([role, hosts]: [string, Array<string>]): string => {
        const sorted: Array<string> = [...hosts].sort();
        const named: Array<string> = sorted.slice(0, HOSTS_NAMED_AT_MOST);

        if (sorted.length > HOSTS_NAMED_AT_MOST) {
          named.push(`+${sorted.length - HOSTS_NAMED_AT_MOST}`);
        }

        return `${role} (${named.join(", ")})`;
      })
      .join(", ");
  }

  /*
   * The running processes whose settings say so, of those that say them:
   * a process from before #12772 says nothing, and is in none.
   */
  public static getProcessesWhere(
    fleet: ProcessFleet | null | undefined,
    isSo: (config: ProcessConfig) => boolean,
  ): Array<ProcessRunning> {
    return (fleet?.running || []).filter((view: ProcessRunning): boolean => {
      return Boolean(view.config) && isSo(view.config as ProcessConfig);
    });
  }

  /*
   * Each setting a running process found invalid, and so used its default
   * for, with the roles of the processes that did, by name.
   */
  public static getInvalidEnvVars(
    fleet: ProcessFleet | null | undefined,
  ): Array<{ name: string; roles: Array<string> }> {
    const rolesOf: Map<string, Array<string>> = new Map<
      string,
      Array<string>
    >();

    for (const view of fleet?.running || []) {
      for (const name of view.config?.invalidEnvVars || []) {
        const roles: Array<string> = rolesOf.get(name) || [];
        const role: string = ProcessHealthUtil.getRoleName(view.role);

        if (!roles.includes(role)) {
          roles.push(role);
        }

        rolesOf.set(name, roles);
      }
    }

    return Array.from(rolesOf.entries())
      .map(
        ([name, roles]: [string, Array<string>]): {
          name: string;
          roles: Array<string>;
        } => {
          return { name: name, roles: [...roles].sort() };
        },
      )
      .sort(
        (
          a: { name: string; roles: Array<string> },
          b: { name: string; roles: Array<string> },
        ): number => {
          return a.name.localeCompare(b.name);
        },
      );
  }

  /*
   * The running processes by what they hold - a version, a setting's
   * fingerprint - each group with the earliest start among its processes.
   * A process that holds nothing to compare is in none.
   */
  public static groupRunning(
    running: ReadonlyArray<ProcessRunning>,
    keyOf: (view: ProcessRunning) => string | null,
  ): Array<ProcessGroup> {
    const groups: Map<string, ProcessGroup> = new Map<string, ProcessGroup>();

    for (const view of running) {
      const key: string | null = keyOf(view);
      const startedAtMs: number = timeOf(view.startedAt);

      if (!key || !Number.isFinite(startedAtMs)) {
        continue;
      }

      const group: ProcessGroup = groups.get(key) || {
        key: key,
        processes: [],
        sinceMs: startedAtMs,
      };

      group.processes.push(view);
      group.sinceMs = Math.min(group.sinceMs, startedAtMs);
      groups.set(key, group);
    }

    return Array.from(groups.values());
  }

  /*
   * Since when two or more groups have run side by side - the latest of
   * their earliest starts - once that is PROCESS_MIXED_AFTER_MS ago; null
   * otherwise, as while a rollout replaces its pods.
   */
  public static getMixedSince(
    groups: ReadonlyArray<ProcessGroup>,
    nowMs: number,
  ): number | null {
    if (groups.length < 2) {
      return null;
    }

    const sinceMs: number = Math.max(
      ...groups.map((group: ProcessGroup): number => {
        return group.sinceMs;
      }),
    );

    return sinceMs <= nowMs - PROCESS_MIXED_AFTER_MS ? sinceMs : null;
  }

  // What the fleet says is wrong, worst kind first.
  public static getFindingSpecs(
    fleet: ProcessFleet | null | undefined,
  ): Array<ProcessFindingSpec> {
    if (!fleet) {
      return [];
    }

    const specs: Array<ProcessFindingSpec> = [
      ...ProcessHealthUtil.getMixedVersionsSpecs(fleet),
      ...ProcessHealthUtil.getSettingsDifferSpecs(fleet),
    ];

    // Restarts, by host: the hosts that restarted most first.
    const restarting: Map<string, Array<ProcessEndedBoot>> = new Map<
      string,
      Array<ProcessEndedBoot>
    >();
    const nowMs: number = timeOf(fleet.checkedAt);

    for (const boot of fleet.ended) {
      if (
        boot.end === ProcessEnd.Stopped ||
        !boot.isRestarted ||
        timeOf(boot.endedAt) < nowMs - PROCESS_RESTARTS_WINDOW_MS
      ) {
        continue;
      }

      const host: string = `${boot.hostname}\u0000${boot.role}`;
      const hostBoots: Array<ProcessEndedBoot> = restarting.get(host) || [];

      hostBoots.push(boot);
      restarting.set(host, hostBoots);
    }

    const restartingHosts: Array<Array<ProcessEndedBoot>> = Array.from(
      restarting.values(),
    )
      .filter((hostBoots: Array<ProcessEndedBoot>): boolean => {
        return hostBoots.length >= PROCESS_RESTARTS_WARN_COUNT;
      })
      .sort(
        (a: Array<ProcessEndedBoot>, b: Array<ProcessEndedBoot>): number => {
          return b.length - a.length;
        },
      );

    for (const hostBoots of restartingHosts) {
      // fleet.ended is newest first: the first is the last run.
      const last: ProcessEndedBoot = hostBoots[0]!;
      const isOutOfMemory: boolean =
        last.end === ProcessEnd.Unclean &&
        last.memoryPercent !== null &&
        last.memoryPercent >= PROCESS_MEMORY_PRESSURE_PERCENT;
      let words: string = PROCESS_RESTARTING_WORDS.unclean;

      if (last.end === ProcessEnd.Crashed && last.error) {
        words = PROCESS_RESTARTING_WORDS.crashed;
      } else if (last.end === ProcessEnd.FailedToStart && last.error) {
        words = PROCESS_RESTARTING_WORDS.failedToStart;
      } else if (isOutOfMemory) {
        words = PROCESS_RESTARTING_WORDS.outOfMemory;
      }

      specs.push({
        kind: ProcessFindingKind.Restarting,
        id: `${PROCESS_FINDING_IDS[ProcessFindingKind.Restarting]}-${last.role}-${last.hostname}`,
        isFix: hostBoots.length >= PROCESS_RESTARTS_FIX_COUNT,
        words: words,
        fix: isOutOfMemory
          ? ProcessHealthUtil.getMemoryFix(fleet.installKind)
          : ProcessHealthUtil.getLogFix(fleet.installKind),
        values: {
          ...ProcessHealthUtil.getFixValues(
            last.role,
            last.hostname,
            fleet.installKind,
          ),
          role: ProcessHealthUtil.getRoleName(last.role),
          error: last.error || "",
          percent: String(last.memoryPercent ?? ""),
        },
        plurals: {
          restarts: { count: hostBoots.length, ...PROCESS_RESTART_TIMES },
        },
      });
    }

    for (const view of fleet.running) {
      const isItsHeap: boolean = ProcessHealthUtil.isUnderHeapPressure(view);

      if (isItsHeap || ProcessHealthUtil.isUnderMemoryPressure(view)) {
        specs.push({
          kind: ProcessFindingKind.HeapPressure,
          id: `${PROCESS_FINDING_IDS[ProcessFindingKind.HeapPressure]}-${view.role}-${view.hostname}`,
          isFix: false,
          words: isItsHeap
            ? PROCESS_HEAP_PRESSURE_WORDS
            : PROCESS_MEMORY_PRESSURE_WORDS,
          fix: ProcessHealthUtil.getMemoryFix(fleet.installKind),
          values: {
            ...ProcessHealthUtil.getFixValues(
              view.role,
              view.hostname,
              fleet.installKind,
            ),
            role: ProcessHealthUtil.getRoleName(view.role),
            used: ProcessHealthUtil.formatBytes(
              (isItsHeap ? view.heapUsedBytes : view.rssBytes) || 0,
            ),
            limit: ProcessHealthUtil.formatBytes(
              (isItsHeap ? view.heapLimitBytes : view.memoryLimitBytes) || 0,
            ),
          },
        });
      }
    }

    for (const view of fleet.running) {
      if (ProcessHealthUtil.isEventLoopBlocked(view)) {
        specs.push({
          kind: ProcessFindingKind.EventLoopBlocked,
          id: `${PROCESS_FINDING_IDS[ProcessFindingKind.EventLoopBlocked]}-${view.role}-${view.hostname}`,
          isFix: false,
          words: PROCESS_EVENT_LOOP_BLOCKED_WORDS,
          fix: PROCESS_EVENT_LOOP_BLOCKED_FIX,
          values: {
            role: ProcessHealthUtil.getRoleName(view.role),
            host: view.hostname,
            stall: ProcessHealthUtil.formatStall(
              Math.min(
                ...view.samples
                  .slice(-PROCESS_SAMPLES_KEPT)
                  .map((sample: ProcessSample): number => {
                    return sample.longestStallMs;
                  }),
              ),
            ),
          },
        });
      }
    }

    for (const missing of fleet.missingRoles) {
      specs.push({
        kind: ProcessFindingKind.RoleMissing,
        id: `${PROCESS_FINDING_IDS[ProcessFindingKind.RoleMissing]}-${missing.role}`,
        isFix: false,
        words: PROCESS_ROLE_MISSING_WORDS,
        fix: ProcessHealthUtil.getRoleMissingFix(fleet.installKind),
        values: {
          role: ProcessHealthUtil.getRoleName(missing.role),
          hosts: missing.hostnames.join(", "),
        },
        times: { time: missing.lastReportedAt },
      });
    }

    return specs;
  }

  /*
   * Processes on different versions side by side for PROCESS_MIXED_AFTER_MS,
   * each version with the roles and hosts on it, the oldest first. A
   * process that knows no version of its own ("unknown") is left out.
   */
  public static getMixedVersionsSpecs(
    fleet: ProcessFleet,
  ): Array<ProcessFindingSpec> {
    const groups: Array<ProcessGroup> = ProcessHealthUtil.groupRunning(
      fleet.running,
      (view: ProcessRunning): string | null => {
        return view.version && view.version !== "unknown" ? view.version : null;
      },
    );
    const sinceMs: number | null = ProcessHealthUtil.getMixedSince(
      groups,
      timeOf(fleet.checkedAt),
    );

    if (sinceMs === null) {
      return [];
    }

    const ofNode: number = groups.filter((group: ProcessGroup): boolean => {
      return (VersionUtil.compare(group.key, FIRST_RUST_RELEASE) ?? 0) < 0;
    }).length;
    const versions: string = groups
      .sort((a: ProcessGroup, b: ProcessGroup): number => {
        return VersionUtil.compare(a.key, b.key) || a.key.localeCompare(b.key);
      })
      .map((group: ProcessGroup): string => {
        return `${group.key}: ${ProcessHealthUtil.describeProcesses(group.processes)}`;
      })
      .join("; ");

    return [
      {
        kind: ProcessFindingKind.MixedVersions,
        id: PROCESS_FINDING_IDS[ProcessFindingKind.MixedVersions],
        isFix: true,
        words:
          ofNode > 0 && ofNode < groups.length
            ? PROCESS_MIXED_VERSIONS_BESIDE_NODE_WORDS
            : PROCESS_MIXED_VERSIONS_WORDS,
        fix: ProcessHealthUtil.getMixedVersionsFix(fleet.installKind),
        values: { versions: versions },
        times: { time: new Date(sinceMs).toISOString() },
      },
    ];
  }

  /*
   * The settings every process must share (PROCESS_COMPARED_SETTINGS) that
   * have had different fingerprints in different processes for
   * PROCESS_MIXED_AFTER_MS, each with the processes on each value - never a
   * value. Only the roles that read a setting compare it, and only the
   * processes that say their settings.
   */
  public static getSettingsDifferSpecs(
    fleet: ProcessFleet,
  ): Array<ProcessFindingSpec> {
    const nowMs: number = timeOf(fleet.checkedAt);
    const settings: Array<string> = [];
    let earliestMs: number | null = null;

    for (const [name, roles] of Object.entries(PROCESS_COMPARED_SETTINGS)) {
      const groups: Array<ProcessGroup> = ProcessHealthUtil.groupRunning(
        fleet.running.filter((view: ProcessRunning): boolean => {
          return !roles || roles.includes(view.role);
        }),
        (view: ProcessRunning): string | null => {
          return view.config?.fingerprints[name] || null;
        },
      );
      const sinceMs: number | null = ProcessHealthUtil.getMixedSince(
        groups,
        nowMs,
      );

      if (sinceMs === null) {
        continue;
      }

      const sides: Array<string> = groups
        .map((group: ProcessGroup): string => {
          return ProcessHealthUtil.describeProcesses(group.processes);
        })
        .sort();

      settings.push(`${name}: ${sides.join(" \u2260 ")}`);
      earliestMs =
        earliestMs === null ? sinceMs : Math.min(earliestMs, sinceMs);
    }

    if (settings.length === 0 || earliestMs === null) {
      return [];
    }

    return [
      {
        kind: ProcessFindingKind.SettingsDiffer,
        id: PROCESS_FINDING_IDS[ProcessFindingKind.SettingsDiffer],
        isFix: true,
        words: PROCESS_SETTINGS_DIFFER_WORDS,
        fix: ProcessHealthUtil.getSettingsDifferFix(fleet.installKind),
        values: { settings: settings.join("; ") },
        times: { time: new Date(earliestMs).toISOString() },
      },
    ];
  }

  /*
   * The fleet as it may leave the server - to a browser, in a support
   * bundle: the settings' fingerprints are compared on the server, and
   * never sent (#12772).
   */
  public static withoutFingerprints(fleet: ProcessFleet): ProcessFleet {
    return {
      ...fleet,
      running: fleet.running.map((view: ProcessRunning): ProcessRunning => {
        return view.config
          ? { ...view, config: { ...view.config, fingerprints: {} } }
          : view;
      }),
    };
  }

  // The fleet as a browser reads it back, or null when it is not one.
  public static readFleet(value: unknown): ProcessFleet | null {
    if (!isObject(value) || !Array.isArray(value["running"])) {
      return null;
    }

    const checkedAt: string | null = readTime(value["checkedAt"]);

    if (!checkedAt) {
      return null;
    }

    const running: Array<ProcessRunning> = [];

    for (const entry of value["running"] as Array<unknown>) {
      const view: ProcessView | null = ProcessHealthUtil.readView(entry);

      if (view && isObject(entry)) {
        running.push({
          ...view,
          uncleanRestartsLastHour:
            readCount(entry["uncleanRestartsLastHour"]) || 0,
        });
      }
    }

    const ended: Array<ProcessEndedBoot> = [];

    for (const entry of Array.isArray(value["ended"])
      ? (value["ended"] as Array<unknown>)
      : []) {
      if (!isObject(entry)) {
        continue;
      }

      const bootId: string | null = readText(entry["bootId"], 64);
      const hostname: string | null = readText(entry["hostname"]);
      const role: string | null = readText(entry["role"], 64);
      const version: string | null = readText(entry["version"], 100);
      const startedAt: string | null = readTime(entry["startedAt"]);
      const endedAt: string | null = readTime(entry["endedAt"]);
      const end: unknown = entry["end"];

      if (
        bootId &&
        hostname &&
        role &&
        version &&
        startedAt &&
        endedAt &&
        isEnd(end)
      ) {
        ended.push({
          bootId,
          hostname,
          role,
          version,
          startedAt,
          endedAt,
          end,
          error: readText(entry["error"], PROCESS_ERROR_MAX_LENGTH),
          memoryPercent: readPercent(entry["memoryPercent"]),
          isRestarted: entry["isRestarted"] === true,
        });
      }
    }

    const missingRoles: Array<ProcessMissingRole> = [];

    for (const entry of Array.isArray(value["missingRoles"])
      ? (value["missingRoles"] as Array<unknown>)
      : []) {
      if (!isObject(entry)) {
        continue;
      }

      const role: string | null = readText(entry["role"], 64);
      const lastReportedAt: string | null = readTime(entry["lastReportedAt"]);

      if (role && lastReportedAt) {
        missingRoles.push({
          role,
          lastReportedAt,
          hostnames: Array.isArray(entry["hostnames"])
            ? (entry["hostnames"] as Array<unknown>)
                .map((hostname: unknown): string | null => {
                  return readText(hostname);
                })
                .filter((hostname: string | null): hostname is string => {
                  return Boolean(hostname);
                })
            : [],
        });
      }
    }

    return {
      checkedAt,
      installKind: readText(value["installKind"], 32) || "unknown",
      running,
      ended,
      missingRoles,
    };
  }
}
