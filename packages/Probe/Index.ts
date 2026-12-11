/*
 * FIRST, before any other import: sizes libuv's threadpool for this probe's
 * CPUs (#12536). A dns.lookup - a Port or SSL Certificate check's, an HTTP
 * check's when c-ares finds no address, the probe's own to OneUptime -
 * holds a pool thread until the resolver answers, and lookups may take at
 * most half of the pool: on Node's four threads, two slow lookups held up
 * every other one. libuv reads the size once, when something first uses
 * the pool, and any module below may. Common's
 * Tests/Server/Utils/LibuvThreadpool.test.ts keeps it first.
 */
import ThreadpoolSizing from "Common/Server/Utils/SizeLibuvThreadpool";
import {
  PORT,
  PROBE_INGRESS_PORT,
  PROBE_MONITORING_WORKERS,
  PROBE_MONITOR_FETCH_LIMIT,
  PROBE_NETWORK_DEVICE_POLL_CONCURRENCY,
  PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED,
  PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
  PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
  PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES,
  PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
  PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK,
  PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET,
  PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS,
  PROBE_MONITOR_RETRY_LIMIT,
  PROBE_PRIVATE_NETWORK_MONITOR_POLICY,
  PROBE_PACKET_CAPTURE_SETTINGS,
  PROBE_HOLD_RESULTS_WHEN_OFFLINE,
  getInvertedMonitorBatchingWarning,
} from "./Config";
import AliveJob from "./Jobs/Alive";
import PendingWorkRefresh from "./Jobs/PendingWorkRefresh";
import FetchMonitorList from "./Jobs/Monitor/FetchList";
import FetchMonitorTestList from "./Jobs/Monitor/FetchMonitorTest";
import FetchDiscoveryScans from "./Jobs/Discovery/FetchScans";
import FetchNetworkDeviceList from "./Jobs/NetworkDevice/FetchList";
import FetchNetworkDeviceDiagnostics from "./Jobs/NetworkDevice/FetchDiagnostics";
import FetchPacketCaptures from "./Jobs/PacketCapture/FetchPacketCaptures";
import ReportPacketCaptureCapability from "./Jobs/PacketCapture/ReportCapability";
import SyncSnmpTrapReceiver from "./Jobs/SnmpTrap/SyncSnmpTrapReceiver";
import FetchVMwareWork from "./Jobs/VMware/FetchVMwareWork";
import FetchXcpNgWork from "./Jobs/XcpNg/FetchXcpNgWork";
import FetchHostWork from "./Jobs/Host/FetchHostWork";
import FetchStorageArrayWork from "./Jobs/StorageArray/FetchStorageArrayWork";
import FetchOpenStackWork from "./Jobs/OpenStack/FetchOpenStackWork";
import FetchOpenStackChecks from "./Jobs/OpenStack/FetchOpenStackChecks";
import ScanDataSecurityDatabases from "./Jobs/DataSecurity/ScanDatabases";
import CollectDataObservabilityTableHealth from "./Jobs/DataObservability/CollectTableHealth";
import { describePacketCaptureSettings } from "./Utils/PacketCapture/PacketCaptureSettings";
import Register from "./Services/Register";
import NetFlowReceiver from "./Services/NetFlowReceiver";
import SnmpTrapReceiver from "./Services/SnmpTrapReceiver";
import SyslogReceiver from "./Services/SyslogReceiver";
import MetricsAPI from "./API/Metrics";
import { createIngressApp } from "./API/IncomingRequestIngress";
import ProbeApiDiagnostics from "./Utils/ProbeApiDiagnostics";
import ProbeCapabilityCheck from "./Utils/ProbeCapabilityCheck";
import OnlineCheck from "./Utils/OnlineCheck";
import ProbeEgress from "./Utils/ProbeEgress";
import ProbeReadiness from "./Utils/ProbeReadiness";
import ProxyConfig from "./Utils/ProxyConfig";
import PrivateNetworkMonitorPolicy from "./Utils/PrivateNetworkMonitorPolicy";
import ProcessTreeMemory from "./Utils/Monitors/SyntheticRuntime/ProcessTreeMemory";
import SyntheticBrowserTrust, {
  SyntheticBrowserTrustResult,
} from "./Utils/Monitors/SyntheticRuntime/SyntheticBrowserTrust";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import logger from "Common/Server/Utils/Logger";
import { describeThreadpoolSizing } from "Common/Server/Utils/LibuvThreadpool";
import { ProbeStartupMessages } from "Common/Types/Probe/ProbeConnectionRefusals";
import App from "Common/Server/Utils/StartServer";
import Telemetry from "Common/Server/Utils/Telemetry";
import Profiling from "Common/Server/Utils/Profiling";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import "ejs";

const APP_NAME: string = "probe";

const init: PromiseVoidFunction = async (): Promise<void> => {
  try {
    // Initialize proxy configuration first, before any HTTP requests
    ProxyConfig.configure();

    // Log proxy status
    if (ProxyConfig.isProxyConfigured()) {
      logger.info("Proxy configuration:");

      const httpProxy: string | null = ProxyConfig.getHttpProxyUrl();
      const httpsProxy: string | null = ProxyConfig.getHttpsProxyUrl();

      if (httpProxy) {
        logger.info(`  HTTP proxy: ${httpProxy}`);
      }

      if (httpsProxy) {
        logger.info(`  HTTPS proxy: ${httpsProxy}`);
      }
    }

    /*
     * Initialize telemetry. A global probe may send its own to the project
     * that watches OneUptime, while a master admin has that on: its /alive
     * answer says so (Utils/ProbeSelfMonitoring, #12833).
     */
    Telemetry.init({
      serviceName: APP_NAME,
      selfMonitoring: true,
    });

    // Initialize profiling (opt-in via ENABLE_PROFILING env var)
    Profiling.init({
      serviceName: APP_NAME,
    });

    // The pool's size, and who chose it (the CPUs, or UV_THREADPOOL_SIZE).
    logger.info(describeThreadpoolSizing(ThreadpoolSizing));

    logger.info(
      `Probe Service - Monitoring workers: ${PROBE_MONITORING_WORKERS}, Monitor fetch limit: ${PROBE_MONITOR_FETCH_LIMIT}, Network device poll concurrency: ${PROBE_NETWORK_DEVICE_POLL_CONCURRENCY}, Synthetic concurrency: ${PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY}, Synthetic process-tree memory limit: ${PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES} bytes, Synthetic per-run disk limit: ${PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES} bytes, Synthetic screenshots per check: ${PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK} bytes, Script timeout: ${PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS}ms / ${PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS}ms, Retry limit: ${PROBE_MONITOR_RETRY_LIMIT}`,
    );
    const invertedBatchingWarning: string | null =
      getInvertedMonitorBatchingWarning({
        monitoringWorkers: PROBE_MONITORING_WORKERS,
        monitorFetchLimit: PROBE_MONITOR_FETCH_LIMIT,
      });
    if (invertedBatchingWarning) {
      logger.warn(invertedBatchingWarning);
    }
    if (!PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED) {
      logger.warn(
        "Synthetic Chromium OS sandbox is disabled. Install a Playwright-compatible seccomp profile and set PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED=true for defense in depth.",
      );
    }
    const syntheticMemoryWarning: string | null =
      ProcessTreeMemory.getStartupWarning();
    if (syntheticMemoryWarning) {
      logger.warn(syntheticMemoryWarning);
    }
    // How the two synthetic values above fit this probe's memory limit.
    if (PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.note) {
      if (PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.noteIsWarning) {
        logger.warn(PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.note);
      } else {
        logger.info(PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.note);
      }
    }

    /*
     * Say which private-network policy this probe is running under, every
     * time. A monitor refusing an internal target is otherwise the first sign
     * of it, and for a hostname target that refusal deliberately does not say
     * why (OneUptime issue #3879).
     */
    PrivateNetworkMonitorPolicy.logStartupMessage(
      PROBE_PRIVATE_NETWORK_MONITOR_POLICY,
    );

    /*
     * Whether this probe may capture packets is its operator's call, so say
     * which it is at every start, with any setting it could not use.
     */
    logger.info(describePacketCaptureSettings(PROBE_PACKET_CAPTURE_SETTINGS));

    for (const warning of PROBE_PACKET_CAPTURE_SETTINGS.warnings) {
      logger.warn(warning);
    }

    /*
     * The certificate authorities of your own in NODE_EXTRA_CA_CERTS, for
     * the synthetic monitors' browsers too, before any check runs (#12974).
     */
    const browserTrust: SyntheticBrowserTrustResult =
      SyntheticBrowserTrust.install();
    const browserTrustLine: string | null =
      SyntheticBrowserTrust.describe(browserTrust);

    if (browserTrustLine) {
      logger.info(browserTrustLine);
    }

    for (const problem of browserTrust.problems) {
      logger.warn(problem);
    }

    /*
     * Print the whole connectivity-relevant environment once, and start
     * watching for event-loop stalls — a probe that cannot talk to the
     * server is nearly always explained by one of the two, and asking a
     * customer for this after the fact costs a support round trip each time.
     */
    ProbeApiDiagnostics.logStartupEnvironment();
    ProbeApiDiagnostics.startProcessMonitor();

    // init the app
    await App.init({
      appName: APP_NAME,
      port: PORT, // some random port to start the server. Since this is the probe, it doesn't need to be exposed.
      isFrontendApp: false,
      /*
       * The Probe never holds ENCRYPTION_SECRET (no Probe deployment gives it
       * one), so the boot warning about it is not this process's to say.
       */
      usesEncryptionSecret: false,
      statusOptions: {
        liveCheck: async () => {},
        readyCheck: async (): Promise<void> => {
          ProbeReadiness.checkReady();
        },
      },
    });

    // Add metrics API routes
    const app: ExpressApplication = Express.getExpressApp();
    app.use("/metrics", MetricsAPI);

    // add default routes
    await App.addDefaultRoutes();

    /*
     * Optional ingress listener for IncomingRequest (heartbeat) monitors.
     * Runs on a dedicated port so it can be exposed to a private network
     * without also exposing the probe's status/metrics endpoints.
     */
    if (PROBE_INGRESS_PORT !== null && PROBE_INGRESS_PORT.toNumber() > 0) {
      const ingressPortNumber: number = PROBE_INGRESS_PORT.toNumber();
      const ingressApp: ExpressApplication = createIngressApp();

      ingressApp.listen(ingressPortNumber, () => {
        logger.info(
          `Probe ingress listener started on port ${ingressPortNumber} (heartbeat / incoming-request endpoints)`,
        );
      });
    }

    try {
      // Register this probe.
      await Register.registerProbe();

      logger.debug("Probe registered");

      AliveJob();
      /*
       * The pending-work hints between heartbeats, so work created from
       * the dashboard is picked up in seconds (#12300).
       */
      PendingWorkRefresh();
      FetchMonitorList();
      FetchMonitorTestList();
      FetchDiscoveryScans();
      // Device-owned polling: walk this probe's assigned NetworkDevices.
      FetchNetworkDeviceList();
      // On-demand ping / traceroute the dashboard asked this probe to run.
      FetchNetworkDeviceDiagnostics();

      /*
       * Packet captures: what this probe can capture on, reported whether
       * or not captures are on, and - only when PROBE_PACKET_CAPTURE_ENABLED
       * is true - the captures the dashboard asks for.
       */
      ReportPacketCaptureCapability();
      FetchPacketCaptures();

      /*
       * vCenters this probe collects with the read-only account saved in
       * OneUptime - VMware monitoring without an agent - and the connection
       * tests people start from the dashboard.
       */
      FetchVMwareWork();

      // Storage arrays read from their management server (#11004).
      FetchStorageArrayWork();

      /*
       * XCP-ng pools this probe reads with the secrets saved in OneUptime -
       * through a Xen Orchestra, or a pool's own XAPI - with no agent to
       * run, and the connection tests people start from the dashboard.
       */
      FetchXcpNgWork();

      /*
       * Agentless hosts this probe collects over SSH, WinRM/WMI, SNMP, or
       * Redfish without installing an agent, and dashboard connection tests.
       */
      FetchHostWork();

      /*
       * OpenStack clouds this probe collects with the credential saved in OneUptime:
       * OpenStack monitoring without an agent, and its connection tests.
       */
      FetchOpenStackWork();

      /*
       * What a user would meet at those clouds, from outside: the API checks, and for a cloud that
       * opted in, a server made, waited for and deleted in a project of its own.
       */
      FetchOpenStackChecks();

      /*
       * Databases Data Security scans from inside this network, each with
       * the connection string in the environment variable its store names.
       */
      ScanDataSecurityDatabases();

      /*
       * The table health of databases Data Observability collects from
       * inside this network: catalogs only, with the same variables.
       */
      CollectDataObservabilityTableHealth();

      // Optional SNMP trap receiver (PROBE_SNMP_TRAP_RECEIVER_ENABLED).
      SnmpTrapReceiver.start();

      /*
       * Every thirty seconds: the receiver reported to OneUptime - on or
       * off, its SNMPv3 engine ID and the SNMPv3 traps it refused - and the
       * SNMPv3 users of this probe's devices handed back to it.
       */
      SyncSnmpTrapReceiver();

      /*
       * Syslog receiver: UDP and TCP 5140. On unless
       * PROBE_SYSLOG_RECEIVER_ENABLED=false.
       */
      SyslogReceiver.start();

      /*
       * Flow collector: NetFlow v5/v9, IPFIX and sFlow on UDP 2055, 4739
       * and 6343. On unless PROBE_NETFLOW_RECEIVER_ENABLED=false.
       */
      NetFlowReceiver.start();

      await ProbeCapabilityCheck.checkPlaywrightReadiness();
      await Register.reportIfOffline();
      ProbeCapabilityCheck.startPeriodicRecheck();

      /*
       * Whether this probe reaches the internet: asked now and every ten
       * minutes, so one that loses the access it had says so and holds
       * the failed checks of public addresses (#12957, Utils/ProbeEgress).
       */
      ProbeEgress.start({
        checkReferenceSites: OnlineCheck.checkWebsiteReferences,
        holdsResults: PROBE_HOLD_RESULTS_WHEN_OFFLINE,
      });
    } catch (err) {
      logger.error(ProbeStartupMessages.couldNotConnect);
      logger.error(err);
      throw err;
    }
  } catch (err) {
    logger.error("App Init Failed:");
    logger.error(err);
    throw err;
  }
};

init().catch((err: Error) => {
  logger.error(err);
  logger.error("Exiting node process");
  process.exit(1);
});
