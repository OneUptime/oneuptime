import { MAX_REVERSE_DNS_TOTAL_BUDGET_OVERRIDE_IN_MS } from "./Utils/Discovery/ReverseDnsResolver";
import { MAX_NETBIOS_MAX_HOSTS_OVERRIDE } from "./Utils/Discovery/NetbiosNameResolver";
import URL from "Common/Types/API/URL";
import ObjectID from "Common/Types/ObjectID";
import logger from "Common/Server/Utils/Logger";
import { ProbeStartupMessages } from "Common/Types/Probe/ProbeConnectionRefusals";
import Port from "Common/Types/Port";
import NumberUtil from "Common/Utils/Number";
import {
  HasRegisterProbeKey,
  IsBillingEnabled,
} from "Common/Server/EnvironmentConfig";
import { parseBooleanEnvVar } from "Common/Server/Utils/EnvParse";
import PrivateNetworkMonitorPolicy, {
  ResolvedPrivateNetworkMonitorPolicy,
} from "./Utils/PrivateNetworkMonitorPolicy";
import {
  MAX_NODE_TIMER_DELAY_IN_MS,
  MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK,
  MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
  SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
} from "./Utils/Monitors/SyntheticRuntime/Limits";
import SyntheticMemoryBudgetFitter, {
  SyntheticMemoryBudget,
} from "./Utils/Monitors/SyntheticRuntime/SyntheticMemoryBudget";
import MemoryUtil from "Common/Server/Utils/Memory";
import {
  PacketCaptureSettings,
  readPacketCaptureSettings,
} from "./Utils/PacketCapture/PacketCaptureSettings";
import {
  DEFAULT_IPFIX_COLLECTOR_PORT,
  DEFAULT_NETFLOW_COLLECTOR_PORT,
  DEFAULT_SFLOW_COLLECTOR_PORT,
} from "Common/Types/NetFlow/NetworkFlowCollectorPorts";
import {
  DEFAULT_SYSLOG_RATE_LIMIT_PER_MINUTE,
  DEFAULT_SYSLOG_RECEIVER_PORT,
} from "Common/Types/Syslog/SyslogReceiverDefaults";
import {
  DEFAULT_FLOW_NAME_LOOKUPS_PER_MINUTE,
  ParsedFlowNameDnsServers,
  isPrivateFlowNameLookupAllowed,
  parseFlowNameDnsServers,
} from "./Utils/NetFlow/FlowAddressNamer";
import ProbeInterfaceAddressesUtil, {
  ProbeHostAddressesSetting,
} from "Common/Types/Probe/ProbeInterfaceAddresses";
import {
  isInvertedMonitorBatching,
  readProbeConfigEnvPrefix,
} from "Common/Types/Probe/ProbeReplicaDiagnostics";
import {
  ProbeHelmDeployment,
  readProbeHelmDeploymentFromEnvironment,
} from "Common/Types/Probe/ProbeDeployment";

if (!process.env["PROBE_INGEST_URL"] && !process.env["ONEUPTIME_URL"]) {
  logger.error(ProbeStartupMessages.noServerAddress);
  process.exit(1);
}

export const ONEUPTIME_BASE_URL: URL = URL.fromString(
  process.env["ONEUPTIME_URL"] ||
    process.env["PROBE_INGEST_URL"] ||
    "https://oneuptime.com",
);

export let PROBE_INGEST_URL: URL = URL.fromString(
  ONEUPTIME_BASE_URL.toString(),
);

// If probe api does not have the path. Add it.
if (
  !PROBE_INGEST_URL.toString().endsWith("probe-ingest") &&
  !PROBE_INGEST_URL.toString().endsWith("probe-ingest/")
) {
  PROBE_INGEST_URL = URL.fromString(
    PROBE_INGEST_URL.addRoute("/probe-ingest").toString(),
  );
}

export const PROBE_NAME: string | null = process.env["PROBE_NAME"] || null;

export const PROBE_DESCRIPTION: string | null =
  process.env["PROBE_DESCRIPTION"] || null;

/*
 * Whose settings in config.env this probe is set by, when Docker Compose
 * runs it: GLOBAL_PROBE_1 for probe-1, GLOBAL_PROBE_2 for probe-2
 * (docker-compose.base.yml). It says so on /alive, so OneUptime Health's
 * fix names this probe's own setting when it is behind (#11880). Anything
 * but that shape is not reported.
 */
export const PROBE_CONFIG_ENV_PREFIX: string | null = readProbeConfigEnvPrefix(
  process.env["PROBE_CONFIG_ENV_PREFIX"],
);

/*
 * How the Helm chart runs this probe (templates/probe.yaml): its values,
 * probes.<name>, and the autoscaler that runs its replicas, with its
 * maximum. It says so on /alive, so OneUptime Health's advice names this
 * probe's own values, and the autoscaler's maximum rather than replicaCount
 * (#12962). Null on a probe the chart does not run.
 */
export const PROBE_HELM_DEPLOYMENT: ProbeHelmDeployment | null =
  readProbeHelmDeploymentFromEnvironment(process.env);

export const PROBE_ID: ObjectID | null = process.env["PROBE_ID"]
  ? new ObjectID(process.env["PROBE_ID"])
  : null;

if (!process.env["PROBE_KEY"]) {
  logger.error(ProbeStartupMessages.noProbeKey);
  process.exit(1);
}

export const PROBE_KEY: string = process.env["PROBE_KEY"];

export const PROBE_MONITORING_WORKERS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_MONITORING_WORKERS"],
    defaultValue: 10,
    min: 1,
  });

export const PROBE_MONITOR_FETCH_LIMIT: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_MONITOR_FETCH_LIMIT"],
    defaultValue: 50,
    min: 1,
  });

export { isInvertedMonitorBatching };

/*
 * Actionable startup warning when classic-monitor batching is inverted
 * (#11924): many concurrent workers each claiming a handful of monitors
 * amplify HTTP /monitor/list calls and Postgres claim queries for the same
 * total concurrency. Returns null when the configuration is balanced.
 */
export function getInvertedMonitorBatchingWarning(data: {
  monitoringWorkers: number;
  monitorFetchLimit: number;
}): string | null {
  if (!isInvertedMonitorBatching(data)) {
    return null;
  }

  const totalConcurrency: number =
    data.monitoringWorkers * data.monitorFetchLimit;
  const recommendedFetchLimit: number = Math.max(50, data.monitorFetchLimit);
  const recommendedWorkers: number = Math.max(
    1,
    Math.min(10, Math.ceil(totalConcurrency / recommendedFetchLimit)),
  );

  return `Inverted monitor batching detected: PROBE_MONITORING_WORKERS=${data.monitoringWorkers} (> 10) with PROBE_MONITOR_FETCH_LIMIT=${data.monitorFetchLimit} (< 10). Many workers claiming tiny batches amplify HTTP /monitor/list requests and Postgres monitor claim queries/lock contention without adding throughput. Increase PROBE_MONITOR_FETCH_LIMIT (for example ${recommendedFetchLimit}) and reduce PROBE_MONITORING_WORKERS (for example ${recommendedWorkers}) to keep the same ~${totalConcurrency}-check concurrency with far fewer server round trips.`;
}

/*
 * Client-side batching for periodic monitor results reported to
 * POST /probe/response/ingest-batch (#11744). Coalesces up to
 * PROBE_INGEST_BATCH_SIZE completed check results (or flushes after
 * PROBE_INGEST_FLUSH_INTERVAL_MS, whichever comes first) into one HTTP
 * request, cutting App ingress overhead and Redis round trips while
 * automatically falling back to /probe/response/ingest against an older
 * server during rolling upgrades.
 */
export const PROBE_INGEST_BATCH_SIZE: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_INGEST_BATCH_SIZE"],
    defaultValue: 50,
    min: 1,
    max: 200,
  });

export const PROBE_INGEST_FLUSH_INTERVAL_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_INGEST_FLUSH_INTERVAL_MS"],
    defaultValue: 300,
    min: 0,
    max: 10000,
  });

export const PROBE_INGEST_MAX_QUEUE_SIZE: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_INGEST_MAX_QUEUE_SIZE"],
    defaultValue: 2000,
    min: 1,
    max: 50000,
  });

/*
 * How many network devices this probe polls at once: each poll pings the
 * device and, with credentials, walks it over SNMP.
 *
 * This sets how fast the probe gets through its fleet. It asks the server
 * for as many due devices as it has room to poll, and asks again as soon as
 * it has room while its batch comes back full (#9499); the server's
 * NETWORK_DEVICE_POLL_FETCH_LIMIT caps only one ask. A device's next poll is
 * counted from its claim, so a probe that cannot keep up polls its devices
 * late - each less often than set - and its page says it is Behind, how
 * far, and what to set this to on how many copies (#11880). Copies of a
 * probe with the same PROBE_ID and PROBE_KEY share its devices, and each
 * polls this many at once.
 *
 * The old value was 5, which put a hard ~5-walks-per-round-trip ceiling on a
 * probe and left large fleets minutes behind their configured intervals.
 * SNMP walks are UDP round trips that spend nearly all their time waiting,
 * so a much wider fan-out costs little.
 */
export const PROBE_NETWORK_DEVICE_POLL_CONCURRENCY: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_NETWORK_DEVICE_POLL_CONCURRENCY"],
    defaultValue: 25,
    min: 1,
  });

/*
 * Client-side batching for network device poll results reported to
 * POST /probe/network-device/response/ingest-batch (#11922). Coalesces up to
 * PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE completed device polls (or flushes
 * after PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS or once the estimated
 * payload reaches the batch byte cap, whichever comes first) into one HTTP
 * request, cutting App ingress overhead and Redis round trips while
 * automatically falling back to /probe/network-device/response/ingest against
 * an older server during rolling upgrades.
 */
export const PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE"],
    defaultValue: 25,
    min: 1,
    max: 100,
  });

export const PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS"],
    defaultValue: 500,
    min: 0,
    max: 10000,
  });

export const PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE"],
    defaultValue: 1000,
    min: 1,
    max: 20000,
  });

export const HOSTNAME: string = process.env["HOSTNAME"] || "localhost";

export const PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS"],
    defaultValue: 60000,
    min: 1,
    max: MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
  });

/*
 * How many synthetic checks run at once, and the most memory each may hold
 * (PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES, below): as set, and
 * where one is not set and the probe has a memory limit, fitted to the
 * limit (#12132). Without a limit, 4 and 1.5 GiB. See SyntheticMemoryBudget.
 */
export const PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET: SyntheticMemoryBudget =
  SyntheticMemoryBudgetFitter.fit({
    memoryLimitBytes: MemoryUtil.getContainerMemoryLimitInBytes(),
    concurrency: process.env["PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY"],
    perCheckBytes:
      process.env["PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES"],
  });

export const PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY: number =
  PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.concurrency;

/*
 * Bounded synthetic monitor waiter queue cap (#12027). Prevents a probe from
 * claiming unlimited synthetic monitors onto an unbounded waiter array and
 * OOMing when Playwright executions fall behind.
 */
export const PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE"],
    defaultValue: Math.max(4, PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY * 4),
    min: 1,
  });

/*
 * Maximum concurrent traceroute child processes forked on failed network
 * monitor checks (#12027). Prevents egress outages from spawning hundreds of
 * 20-second traceroute processes simultaneously.
 */
export const PROBE_MAX_CONCURRENT_TRACEROUTES: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_MAX_CONCURRENT_TRACEROUTES"],
    defaultValue: 8,
    min: 1,
    max: 64,
  });

export const PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: number =
  PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.perCheckBytes;

export const PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES"],
    defaultValue: 256 * 1024 * 1024,
    min: 64 * 1024 * 1024,
  });

/*
 * The most screenshot bytes one synthetic check keeps, over every browser
 * and screen size it runs (#12310). Each run gets an equal share of what the
 * runs before it left, and keeps its latest screenshots that fit; its log
 * names the ones it left out. The screenshots travel inline in the check's
 * result, through the probe's memory and OneUptime's ingest and queue: a
 * check of two browsers and three screen sizes could carry 400 MB of them,
 * and OneUptime refused the result once it passed 50 MiB. 0 keeps none; at
 * most MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK.
 */
export const PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK: number =
  NumberUtil.parseNumberWithDefault({
    value:
      process.env["PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK"],
    defaultValue: 8 * 1024 * 1024,
    min: 0,
    max: MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK,
  });

export const PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED: boolean =
  parseBooleanEnvVar("PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED", false);

export const PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS"],
    defaultValue: 60000,
    min: 1,
  });

/*
 * Whether HTTP-capable monitors on THIS probe may reach private network
 * addresses. API and Website monitors enforce this policy at their socket
 * boundary; Custom JavaScript Code monitors enforce it in the sandbox bridge;
 * Synthetic monitors enforce it in the egress proxy every request of their
 * browser and their script's axios goes through (SyntheticEgressProxy, which
 * the worker builds from this decision: the worker cannot read this file).
 *
 * Probes are monitoring agents deliberately placed inside the networks they
 * watch, so a self-managed probe often needs to check http://10.0.0.5/health.
 * The permission is therefore owned by the probe operator, never by a monitor
 * step or project member.
 *
 * Read from THIS PROCESS's environment, which is the right control surface:
 * whoever deploys a probe controls its env, and that is the party who knows
 * which network the probe can see. It is not inherited from the OneUptime
 * instance - a custom probe is usually a different machine, often run by a
 * different person, and never reads the API server's configuration.
 *
 * Off by default on every probe. Honored on the auto-registered global probes
 * the Helm chart and Docker Compose bundle, too (OneUptime issue #3879): their
 * operator is the instance's operator, and ignoring the setting there left no
 * way to monitor an internal target from them. The exception is a global probe
 * on an instance with BILLING_ENABLED=true, which every sign-up shares; it
 * stays public-only and says so at startup. Utils/PrivateNetworkMonitorPolicy.ts
 * holds the full decision and its reasoning. Turning this on still does NOT
 * open loopback, link-local or the cloud metadata endpoint: those stay
 * forbidden in every deployment.
 */
export const PROBE_PRIVATE_NETWORK_MONITOR_POLICY: ResolvedPrivateNetworkMonitorPolicy =
  PrivateNetworkMonitorPolicy.resolve({
    configuredValue: process.env["PROBE_ALLOW_PRIVATE_NETWORK_MONITORS"],
    isAutoRegisteredGlobalProbe: HasRegisterProbeKey,
    isBillingEnabled: IsBillingEnabled,
  });

export const PROBE_ALLOW_PRIVATE_NETWORK_MONITORS: boolean =
  PROBE_PRIVATE_NETWORK_MONITOR_POLICY.allowed;

/*
 * Appended to a private-tier refusal from an API, Website, External Status
 * Page or Custom Code monitor. The guards' default sentence names the API
 * server's webhook settings, which are neither read by this process nor
 * usually editable by whoever runs this probe.
 */
export const PROBE_PRIVATE_NETWORK_HINT: string =
  PROBE_PRIVATE_NETWORK_MONITOR_POLICY.refusalHint;

/*
 * Whether SSL Certificate, Website and API monitors ask a certificate's
 * issuer if it has revoked the certificate (OCSP, then the CRL), the way a
 * browser does. Node's TLS validation never asks, so without this a revoked
 * certificate reads as valid while browsers refuse it.
 *
 * On by default. An issuer that cannot be reached is never taken as a
 * revocation, so a probe with no internet access still works - it waits for
 * each unreachable responder once in a while. Set
 * PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED=false to stop asking at all.
 */
export const PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED: boolean =
  parseBooleanEnvVar("PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED", true);

/*
 * The memory, in megabytes, the certificate revocation check keeps CRLs in
 * (#12306). Each is kept until its issuer's next update, an hour at most,
 * and is then downloaded again only if it has changed. A CRL takes about 34
 * bytes for each certificate it lists: Let's Encrypt CRLs of 3,343 and 7,527
 * certificates (150 and 310 KB downloaded) take 115 and 257 KB, so the
 * default keeps 260 to 580 of their sizes. A probe whose monitors use more downloads
 * some of them before they are due, and logs a warning at most once an hour.
 */
export const PROBE_CRL_CACHE_MAX_MB: number = NumberUtil.parseNumberWithDefault(
  {
    value: process.env["PROBE_CRL_CACHE_MAX_MB"],
    defaultValue: 64,
    min: 1,
  },
);

/*
 * Whether this process is a GLOBAL probe — one registered with the
 * server-issued REGISTER_PROBE_KEY rather than deployed by a customer inside
 * their own network.
 *
 * Re-exported so other probe code can apply global-probe rules without
 * reaching past this file into Common's environment config. Discovery uses it
 * to refuse NetBIOS name lookups outright on a global probe (OneUptime issue
 * #3677), whatever the scan row asks for.
 */
export { HasRegisterProbeKey };

export const PROBE_MONITOR_RETRY_LIMIT: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_MONITOR_RETRY_LIMIT"],
    defaultValue: 3,
    min: 0,
  });

/*
 * Hard deadline for every control-plane request the probe sends to the
 * OneUptime server (alive heartbeat, monitor/discovery/network-device list
 * fetches, result ingest, registration). Axios's default timeout is 0 —
 * infinite — so without this a server that accepts the TCP connection but
 * never responds wedges the request forever, and because these calls run
 * from cron ticks with no overlap guard, a new hung request piles on every
 * minute while the probe's lastAlive quietly goes stale and the dashboard
 * flags a perfectly healthy probe as Disconnected. A bounded failure is
 * loud (logged, and retried on the next tick); an unbounded hang is silent.
 */
export const PROBE_API_REQUEST_TIMEOUT_IN_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_API_REQUEST_TIMEOUT_IN_MS"],
    defaultValue: 45000,
    min: 1000,
  });

/*
 * A control-plane request that is merely SLOW is the leading indicator of
 * the one that eventually crosses the deadline above and gets this probe
 * flagged Disconnected. Anything over this threshold is logged with its
 * elapsed time so the trend is visible before the cliff.
 */
export const PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS"],
    defaultValue: 10000,
    min: 100,
  });

/*
 * Whether the probe sends, with its check-ins, the warnings and errors it
 * logged, when it could not reach OneUptime and where its requests stalled,
 * and the settings it started with (#12964, Utils/ProbeRecentProblems), for
 * its page to show its project's owners and admins. Set to "false" to keep
 * them in the probe's own log: nothing of them is sent.
 */
export const PROBE_SEND_RECENT_LOGS: boolean = parseBooleanEnvVar(
  "PROBE_SEND_RECENT_LOGS",
  true,
);

/*
 * Whether a probe that reached the internet and then lost it holds the
 * results of failed checks of public addresses until it is back, as
 * OneUptime Cloud's probes do (#12957, Utils/ProbeEgress), so their
 * monitors keep their status instead of all reading down at once. Checks
 * of private addresses are reported either way, and a probe that never
 * reached the internet (air-gapped) reports every check. Set to "false" to
 * report every failed check.
 */
export const PROBE_HOLD_RESULTS_WHEN_OFFLINE: boolean = parseBooleanEnvVar(
  "PROBE_HOLD_RESULTS_WHEN_OFFLINE",
  true,
);

/*
 * The host's addresses, for a probe without host networking (#10633): a
 * Kubernetes pod, or a container on a Docker bridge network, whose polls
 * leave the host source-NATed to the host's address. Listed beside the
 * probe's own interfaces' addresses each time it checks in (Jobs/Alive), so
 * Security Events knows its polls, discovery sweeps and monitor checks in
 * the project's flows for its own work. Comma- or space-separated; in
 * Kubernetes, set from the Downward API's status.hostIPs. An entry that is
 * no address is left out, with a warning (Types/Probe/ProbeInterfaceAddresses).
 */
const hostAddressesSetting: ProbeHostAddressesSetting =
  ProbeInterfaceAddressesUtil.readHostAddressesSetting(
    process.env["PROBE_HOST_IP_ADDRESSES"],
  );

if (hostAddressesSetting.invalid.length > 0) {
  logger.warn(
    `PROBE_HOST_IP_ADDRESSES: not an address OneUptime keeps, left out: ${hostAddressesSetting.invalid.join(", ")}. Write each as the host's IPv4 or IPv6 address, separated by commas (10.0.0.4, fd00::4). Loopback and link-local addresses are never kept.`,
  );
}

export const PROBE_HOST_IP_ADDRESSES: Array<string> =
  hostAddressesSetting.addresses;

/*
 * Hard ceiling on ONE monitor's full check inside the probing loop — every
 * step, every retry, and the ingest POST that reports each step's result.
 *
 * The probe fires all of a batch's checks into a Promise.allSettled and
 * waits. A monitor implementation that never settles therefore never
 * releases the worker probing it: no ingest POST, no monitor log, nothing
 * to grep for — and the server already advanced nextPingAt when it claimed
 * the monitor, so the row keeps looking correctly scheduled while the check
 * silently never happens again. The SSL monitor shipping without a timeout
 * of any kind was one such implementation (OneUptime issue #3225); this
 * deadline is the layer that makes the next one survivable.
 *
 * Deliberately generous. Every monitor type enforces its own, far tighter
 * timeout (a step is capped at 60s and retried at most 3 times), so a check
 * that crosses this line means the implementation is wedged rather than the
 * target being slow. Crossing it costs that monitor exactly one cycle —
 * the worker logs it and moves on.
 */
const MONITOR_CHECK_TIMEOUT_BASELINE_IN_MS: number = 15 * 60 * 1000;

/*
 * ...but never tighter than a synthetic script is allowed to legitimately
 * run for. An operator who raises the synthetic timeout must not silently
 * get their synthetic monitors abandoned mid-script by this deadline, so
 * the floor tracks that setting plus the worker startup allowance and the
 * ingest POST that follows the script. Clamped to the largest delay a Node
 * timer can represent: above that setTimeout overflows and fires ~immediately,
 * which would abandon every check on its first tick.
 */
export const PROBE_MONITOR_CHECK_TIMEOUT_IN_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_MONITOR_CHECK_TIMEOUT_IN_MS"],
    defaultValue: Math.min(
      MAX_NODE_TIMER_DELAY_IN_MS,
      Math.max(
        MONITOR_CHECK_TIMEOUT_BASELINE_IN_MS,
        PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS +
          SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS +
          PROBE_API_REQUEST_TIMEOUT_IN_MS,
      ),
    ),
    min: 1000,
    max: MAX_NODE_TIMER_DELAY_IN_MS,
  });

/*
 * Hard ceiling on ONE network discovery sweep. Every HTTP call already has
 * PROBE_API_REQUEST_TIMEOUT_IN_MS, but the sweep also needs a deadline so a
 * wedged ICMP or SNMP operation cannot occupy a scheduler slot forever.
 *
 * The number is a wall-clock budget with two sides to fit between.
 *
 * The floor is the slowest sweep that is still legitimately working. At
 * MAX_SCAN_HOSTS (32,768) SubnetScanner sizes its worker pool to the target
 * (getSweepConcurrency), so the documented worst case is a full 1s-per-host
 * ICMP pass at 128 workers (~4.5 min) followed by a full 2s-per-host SNMP
 * pass over every address at 256 (~4.5 min) when the ICMP-filtered fallback
 * triggers — under 10 minutes, before SNMP v3's extra engine-discovery round
 * trip and before a multi-credential scan multiplies the SNMP half. The
 * budget stays generous rather than being tightened to match: several
 * credential sets, a slow link and v3 can each stretch that figure, and the
 * cost of a deadline that is too tight is a working sweep thrown away.
 *
 * The ceiling is the server: it declares an In Progress scan abandoned after
 * 2 hours (Workers/Jobs/NetworkDeviceDiscovery/RequeueRecurringScans.ts). The
 * probe has to give up FIRST, or a wedged sweep is reaped server-side while
 * the probe is still occupying its slot.
 *
 * 90 minutes sits between the two: comfortably above any sweep that is
 * genuinely making progress, and comfortably below the server's window, so
 * a scan that crosses this line is reported by the probe itself, with its
 * own reason, and the next tick fetches again.
 */
export const PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS"],
    defaultValue: 90 * 60 * 1000,
    min: 1000,
    max: MAX_NODE_TIMER_DELAY_IN_MS,
  });

/*
 * Independent discovery scans allowed to run on this probe at once (#3597).
 * The probe still claims one scan per minute, whenever capacity is available.
 * This is separate from PROBE_DISCOVERY_SCAN_CONCURRENCY, which limits host
 * probes WITHIN each sweep. Their resource costs multiply; small containers
 * can lower either limit, and 1 restores sequential scan execution.
 */
export const PROBE_DISCOVERY_MAX_CONCURRENT_SCANS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_DISCOVERY_MAX_CONCURRENT_SCANS"],
    defaultValue: 4,
    min: 1,
    max: 16,
  });

/*
 * How often, at most, a running sweep uploads what it has found so far.
 *
 * A sweep used to be atomic: its hosts existed only in the probe's memory
 * until the whole range was covered, so a 15,360-address scan showed
 * "0 of 15360" for as long as it ran, an abandoned sweep lost every host it
 * had confirmed, and auto-import — which only reads finished scans — could
 * not touch a single one of them (OneUptime issues #3598 and #3599). The
 * probe now posts a cumulative partial result as it goes.
 *
 * The interval is a trade between how fresh the Discovery page and the
 * auto-import worker are, and how much the same host list is re-sent. Each
 * upload carries every host found so far, so on a sweep that finds hundreds
 * of devices it is a few hundred kilobytes; 30 seconds keeps that to a couple
 * of megabytes an hour while still being faster than the every-minute
 * auto-import sweep that consumes it.
 *
 * The floor is 5 seconds so a mis-set value cannot turn the sweep into an
 * upload loop.
 */
export const PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS"],
    defaultValue: 30 * 1000,
    min: 5000,
    max: MAX_NODE_TIMER_DELAY_IN_MS,
  });

/*
 * Fixed number of concurrent probes per sweep pass, overriding the size-derived
 * value SubnetScanner works out for itself.
 *
 * Unset (or 0) means "work it out", which is what a probe should normally do:
 * the scanner scales the pool with the target's size, capped lower for the
 * ICMP pass (which forks a `ping` child process per worker) than for the SNMP
 * one (a UDP socket per worker).
 *
 * The knob exists for the two ends this cannot know about: a probe on a tiny
 * container that cannot afford 128 concurrent child processes, and a probe on
 * a big host sweeping a large range that could comfortably run more. Raising
 * it raises the peak process count and open file descriptors in step, so
 * raise the container's limits with it.
 */
export const PROBE_DISCOVERY_SCAN_CONCURRENCY: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_DISCOVERY_SCAN_CONCURRENCY"],
    // 0 disables the override entirely; the scanner then sizes itself.
    defaultValue: 0,
    min: 0,
    max: 1024,
  });

/*
 * Fixed wall-clock budget for the reverse-DNS pass that names a finished
 * sweep's hosts, overriding the size-derived budget the resolver works out for
 * itself (ReverseDnsResolver.getReverseDnsTotalBudgetInMs).
 *
 * Unset (or 0) means "work it out": sixty seconds for a sweep of up to ~860
 * hosts, growing with the host count to at most ten minutes. The pass asks
 * addresses in ascending order and stops when the budget runs out, so the
 * hosts it did not reach get no reverse DNS name — and the scan's status
 * message now says so, naming this variable. Raise it for a large estate
 * behind a slow resolver; lower it to make scans finish sooner at the cost of
 * names.
 *
 * The ceiling is twenty minutes, and it is a ceiling for the SERVER's sake.
 * The probe uploads nothing while it names hosts, and the server fails a scan
 * that has been In Progress and silent for two hours
 * (App/FeatureSet/Workers/Jobs/NetworkDeviceDiscovery/RequeueRecurringScans.ts);
 * an older server fails it two hours after it started, silent or not. Twenty
 * minutes of naming after a sweep that used its whole 90-minute deadline, plus
 * the NetBIOS lookup and the upload, still lands inside that window, so a
 * sweep that has already succeeded is never reaped for its enrichment.
 * Values outside 1 second to 20 minutes fall back to automatic sizing
 * (ReverseDnsResolver.MAX_REVERSE_DNS_TOTAL_BUDGET_OVERRIDE_IN_MS).
 * Tests/ConfigDiscoveryNamingBudget.test.ts pins the arithmetic.
 */
export const PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS"],
    // 0 means automatic: the resolver sizes the budget to the host count.
    defaultValue: 0,
    min: 1000,
    max: MAX_REVERSE_DNS_TOTAL_BUDGET_OVERRIDE_IN_MS,
  });

/*
 * How many still-unnamed hosts one scan's NetBIOS lookup may ask, overriding
 * the resolver's built-in cap of 2,000.
 *
 * Unset (or 0) keeps that cap. It exists because the cap is the commonest way
 * the lookup stops short on a large estate - a /16 of Windows hosts with no
 * reverse DNS leaves far more than 2,000 unnamed - and the scan's status
 * message now reports it, so the operator needs something to do about it.
 *
 * The lookup's wall-clock budget is sized from this number
 * (NetbiosNameResolver.getNetbiosTotalBudgetInMs), so raising the cap lengthens
 * the lookup too: 4,000 hosts is about 104 seconds of paced queries and
 * retries. That is why the ceiling is 4,000 rather than "as many as you like" -
 * beyond it the lookup would be truncated by its clock instead of by its cap,
 * which is the silent failure this change exists to remove.
 *
 * Raising it also puts more NBSTAT datagrams on the network, which is exactly
 * what intrusion detection rules watch for; the per-scan opt-in still applies.
 */
export const PROBE_DISCOVERY_NETBIOS_MAX_HOSTS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_DISCOVERY_NETBIOS_MAX_HOSTS"],
    // 0 means "use the resolver's own cap".
    defaultValue: 0,
    min: 1,
    max: MAX_NETBIOS_MAX_HOSTS_OVERRIDE,
  });

export const PORT: Port = new Port(
  NumberUtil.parseNumberWithDefault({
    value: process.env["PORT"],
    defaultValue: 3874,
    min: 1,
  }),
);

/*
 * Optional inbound ingress for IncomingRequest (heartbeat) monitors.
 * If set, the probe binds an HTTP listener on this port that accepts
 * /heartbeat/:secretkey and /incoming-request/:secretkey requests and
 * forwards them to the OneUptime instance. Lets services in private
 * networks send heartbeats to a local probe instead of the public URL.
 * Unset (or 0) disables the listener.
 */
export const PROBE_INGRESS_PORT: Port | null = process.env["PROBE_INGRESS_PORT"]
  ? new Port(
      NumberUtil.parseNumberWithDefault({
        value: process.env["PROBE_INGRESS_PORT"],
        defaultValue: 0,
        min: 0,
      }),
    )
  : null;

/*
 * SNMP trap receiver. The probe listens for SNMP traps and informs (v1,
 * v2c and v3) on the configured UDP port and forwards them to the
 * OneUptime instance, where they are matched against SNMP monitors by
 * source IP and evaluated against trap criteria — link-down incidents in
 * seconds instead of waiting for the next poll. Point your devices' trap
 * destination at this probe. SNMPv3 traps are accepted from the SNMPv3
 * users of the devices assigned to this probe, which OneUptime hands it
 * (Jobs/SnmpTrap/SyncSnmpTrapReceiver).
 *
 * On by default: inside a container the port is unreachable until the
 * operator publishes it, and a failed bind (port in use, or no privilege
 * for ports < 1024 outside Docker) logs an error and leaves polling
 * untouched. Set PROBE_SNMP_TRAP_RECEIVER_ENABLED=false to opt out.
 */
export const PROBE_SNMP_TRAP_RECEIVER_ENABLED: boolean = parseBooleanEnvVar(
  "PROBE_SNMP_TRAP_RECEIVER_ENABLED",
  true,
);

export const PROBE_SNMP_TRAP_RECEIVER_PORT: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_SNMP_TRAP_RECEIVER_PORT"],
    defaultValue: 162,
    min: 1,
  });

/*
 * The probe's SNMPv3 engine ID, which a device sending SNMPv3 informs
 * authenticates them with (Utils/Snmp/V3/SnmpEngine). Unset, it is derived
 * from the probe's ID: the same across restarts, upgrades and replicas.
 * Set it (hex, 5 to 32 octets) to keep the engine ID of a receiver this
 * probe replaces. A value that is not an engine ID is reported and the
 * derived one is used.
 */
export const PROBE_SNMP_ENGINE_ID: string | null =
  process.env["PROBE_SNMP_ENGINE_ID"]?.trim() || null;

// Safety valve: max traps forwarded per minute before dropping (per probe).
export const PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE"],
    defaultValue: 300,
    min: 1,
  });

/*
 * Syslog receiver. The probe listens for syslog messages (RFC 3164, RFC
 * 5424, CEF and vendor formats) on one port, over UDP and over TCP, batches
 * them, and forwards them to the OneUptime instance, where they are matched
 * to Network Devices, read by the vendor parsers and written into the
 * telemetry Logs pipeline. Point your devices' syslog destination at this
 * probe.
 *
 * On by default, like the trap receiver and the flow collector: the port is
 * above 1024 (no privileges needed), inside a container it is unreachable
 * until the operator publishes it, and a failed bind (port in use) is
 * logged once and leaves polling untouched. Set
 * PROBE_SYSLOG_RECEIVER_ENABLED=false to turn the receiver off. The
 * default port is 5140 rather than the standard 514 because ports < 1024
 * need privileges outside Docker.
 */
export const PROBE_SYSLOG_RECEIVER_ENABLED: boolean = parseBooleanEnvVar(
  "PROBE_SYSLOG_RECEIVER_ENABLED",
  true,
);

export const PROBE_SYSLOG_RECEIVER_PORT: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_SYSLOG_RECEIVER_PORT"],
    defaultValue: DEFAULT_SYSLOG_RECEIVER_PORT,
    min: 1,
    max: 65535,
  });

/*
 * Safety valve: max syslog messages forwarded per minute before dropping
 * (per probe). Past it, the probe still forwards what it recognises as a
 * network event - up to the same number again - so a flood of routine
 * lines cannot crowd out the one that says a link went down.
 */
export const PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE"],
    defaultValue: DEFAULT_SYSLOG_RATE_LIMIT_PER_MINUTE,
    min: 1,
  });

/*
 * Flow collector. The probe listens for flow records - NetFlow v5, NetFlow
 * v9, IPFIX and sFlow - on UDP 2055 (NetFlow), 4739 (IPFIX) and 6343
 * (sFlow), decodes them into one shape, sums the records of a conversation
 * that arrive together, and forwards them to the OneUptime instance, where
 * they are matched to Network Devices by the exporter's address and written
 * into the ClickHouse network-flow table. Each port reads every format (by
 * its first bytes), so a device pointed at the "wrong" one still works.
 *
 * On by default, like the trap receiver: the ports are above 1024 (no
 * privileges needed), inside a container they are unreachable until the
 * operator publishes them, and a failed bind (port in use) is logged once
 * and leaves polling untouched. Set PROBE_NETFLOW_RECEIVER_ENABLED=false to
 * turn the collector off, or a port to 0 to close just that one.
 */
export const PROBE_NETFLOW_RECEIVER_ENABLED: boolean = parseBooleanEnvVar(
  "PROBE_NETFLOW_RECEIVER_ENABLED",
  true,
);

/*
 * Packet captures started from the dashboard (Utils/PacketCapture). Off
 * until whoever runs this probe sets PROBE_PACKET_CAPTURE_ENABLED=true, and
 * then held to PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS and
 * PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB when they are set lower than the
 * hard maximums. Seeing real interfaces and mirrored ports takes host
 * networking and the NET_RAW capability: see the packet capture docs.
 */
export const PROBE_PACKET_CAPTURE_SETTINGS: PacketCaptureSettings =
  readPacketCaptureSettings(process.env);

export const PROBE_NETFLOW_RECEIVER_PORT: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_NETFLOW_RECEIVER_PORT"],
    defaultValue: DEFAULT_NETFLOW_COLLECTOR_PORT,
    min: 0,
    max: 65535,
  });

export const PROBE_IPFIX_RECEIVER_PORT: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_IPFIX_RECEIVER_PORT"],
    defaultValue: DEFAULT_IPFIX_COLLECTOR_PORT,
    min: 0,
    max: 65535,
  });

export const PROBE_SFLOW_RECEIVER_PORT: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_SFLOW_RECEIVER_PORT"],
    defaultValue: DEFAULT_SFLOW_COLLECTOR_PORT,
    min: 0,
    max: 65535,
  });

/*
 * Safety valve: flow DATAGRAMS accepted per minute before the collector
 * drops the rest (per probe, across every exporter and port). A datagram
 * carries up to ~30 flow records (a few sFlow samples), so the default -
 * 100 a second - is a few thousand flows a second, which a busy router's
 * export fits in. Dropped datagrams are traffic the Traffic pages will not
 * show; the probe logs how many every minute it happens.
 */
export const PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE"],
    defaultValue: 6000,
    min: 1,
  });

/*
 * Names for the addresses in flow records (issue #5340): the collector looks
 * up the busiest addresses of the flows it forwards in DNS, on this host's
 * own resolver - inside the network, where private addresses have names -
 * and sends each forward-confirmed name with the flows, so the Traffic pages
 * show "fileserver-01" over 10.18.167.35. On by default;
 * PROBE_FLOW_NAME_LOOKUP_ENABLED=false turns the lookups off (the pages then
 * name addresses from the project's inventory and Address Names only).
 *
 * PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE caps the addresses looked up a minute
 * (each is one PTR query and a forward confirmation or two); 0 turns them
 * off. PROBE_FLOW_NAME_DNS_SERVERS asks these servers instead of the host's
 * (comma-separated: 10.0.0.53, 10.0.0.54:5353, [fd00::53]:53) - for a probe
 * whose own resolver does not hold the network's reverse zones.
 *
 * A global probe of a hosted instance (BILLING_ENABLED, shared by every
 * sign-up) looks up public addresses only: its resolver is the one
 * OneUptime's own network uses (FlowAddressNamer says why).
 */
export const PROBE_FLOW_NAME_LOOKUP_ENABLED: boolean = parseBooleanEnvVar(
  "PROBE_FLOW_NAME_LOOKUP_ENABLED",
  true,
);

export const PROBE_FLOW_NAME_LOOKUP_PRIVATE_ADDRESSES: boolean =
  isPrivateFlowNameLookupAllowed({
    isAutoRegisteredGlobalProbe: HasRegisterProbeKey,
    isBillingEnabled: IsBillingEnabled,
  });

export const PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE"],
    defaultValue: DEFAULT_FLOW_NAME_LOOKUPS_PER_MINUTE,
    min: 0,
    max: 6000,
  });

const flowNameDnsServers: ParsedFlowNameDnsServers = parseFlowNameDnsServers(
  process.env["PROBE_FLOW_NAME_DNS_SERVERS"],
);

if (flowNameDnsServers.invalid.length > 0) {
  logger.warn(
    `PROBE_FLOW_NAME_DNS_SERVERS: not a DNS server address, left out: ${flowNameDnsServers.invalid.join(", ")}. Write each as an IP address, with a port if it is not 53 (10.0.0.53:5353, [fd00::53]:53).`,
  );
}

export const PROBE_FLOW_NAME_DNS_SERVERS: Array<string> =
  flowNameDnsServers.servers;

export const PROBE_INGRESS_FORWARD_TIMEOUT_MS: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_INGRESS_FORWARD_TIMEOUT_MS"],
    defaultValue: 10000,
    min: 1000,
  });

export const PROBE_INGRESS_FORWARD_RETRY_LIMIT: number =
  NumberUtil.parseNumberWithDefault({
    value: process.env["PROBE_INGRESS_FORWARD_RETRY_LIMIT"],
    defaultValue: 3,
    min: 0,
  });

/*
 * Proxy configuration for all HTTP/HTTPS requests made by the probe
 * HTTP_PROXY_URL: Proxy for HTTP requests
 * Format: http://[username:password@]proxy.example.com:port
 * Example: http://proxy.example.com:8080
 * Example with auth: http://user:pass@proxy.example.com:8080
 */
export const HTTP_PROXY_URL: string | null =
  process.env["HTTP_PROXY_URL"] ||
  process.env["http_proxy"] ||
  process.env["HTTP_PROXY"] ||
  null;

/*
 * HTTPS_PROXY_URL: Proxy for HTTPS requests
 * Format: http://[username:password@]proxy.example.com:port
 * Example: http://proxy.example.com:8080
 * Example with auth: http://user:pass@proxy.example.com:8080
 */
export const HTTPS_PROXY_URL: string | null =
  process.env["HTTPS_PROXY_URL"] ||
  process.env["https_proxy"] ||
  process.env["HTTPS_PROXY"] ||
  null;

/*
 * NO_PROXY: Comma-separated list of hosts that should bypass the configured proxy.
 * Hosts can include optional ports (example.com:8080) or leading dots for subdomains (.example.com).
 */
const rawNoProxy: string | undefined =
  process.env["NO_PROXY"] || process.env["no_proxy"] || undefined;

export const NO_PROXY: Array<string> = rawNoProxy
  ? rawNoProxy
      .split(",")
      .map((value: string) => {
        return value.trim();
      })
      .reduce<Array<string>>((accumulator: Array<string>, current: string) => {
        if (!current) {
          return accumulator;
        }

        const parts: Array<string> = current
          .split(/\s+/)
          .map((item: string) => {
            return item.trim();
          })
          .filter((item: string) => {
            return item.length > 0;
          });

        return accumulator.concat(parts);
      }, [])
  : [];
