import { Datastore } from "../Datastore/SupportedVersions";
import { ServerSetupCheckId } from "../ServerSetup/ServerSetupChecklist";
import InstallationHealthUtil, {
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "./InstallationHealth";

/*
 * THE PARTS OF ONEUPTIME, AND WHICH FINDINGS ARE ABOUT EACH (#13561).
 *
 * The Health landing page draws a tile for each part an admin looks after,
 * on every edition, under what needs attention: its name, the page it
 * opens, and how it is doing. Which part a finding is about is decided
 * here, by the finding's id, so a new kind of finding lands on its tile
 * with no change in the Admin Dashboard: every kind of the catalogue, every
 * step of the server setup checklist and every check is placed, or says it
 * is about no part (an update, two-factor authentication, a license).
 *
 * A part is Needs fixing or To watch by its worst finding, Not checked
 * while one of its checks could not run and nothing is found about it, and
 * Healthy otherwise. What is only worth knowing (Info) colours no tile: red
 * is for what broke, amber for what to watch.
 *
 * Pure, with no Node or browser APIs.
 */

export enum InstallationHealthComponent {
  Processes = "processes",
  Postgres = "postgres",
  Clickhouse = "clickhouse",
  Valkey = "valkey",
  BackgroundQueues = "background-queues",
  GlobalProbes = "global-probes",
  Network = "network",
  Delivery = "delivery",
}

// The parts, in the order the landing page draws them.
export const INSTALLATION_HEALTH_COMPONENTS: ReadonlyArray<InstallationHealthComponent> =
  [
    InstallationHealthComponent.Processes,
    InstallationHealthComponent.Postgres,
    InstallationHealthComponent.Clickhouse,
    InstallationHealthComponent.Valkey,
    InstallationHealthComponent.BackgroundQueues,
    InstallationHealthComponent.GlobalProbes,
    InstallationHealthComponent.Network,
    InstallationHealthComponent.Delivery,
  ];

/*
 * The part each kind of finding is about, by what its words say; null for
 * one about no part, which is still listed and colours no tile. The
 * datastore versions are each datastore's (getComponentOfFinding), and a
 * check that could not run is its check's part, as Not checked.
 */
export const INSTALLATION_HEALTH_FINDING_COMPONENTS: Readonly<
  Record<InstallationHealthFindingId, InstallationHealthComponent | null>
> = {
  [InstallationHealthFindingId.Postgres]: InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.Clickhouse]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.Valkey]: InstallationHealthComponent.Valkey,
  // The Valkey the queues run on: "Queue Valkey does not answer".
  [InstallationHealthFindingId.QueueValkey]: InstallationHealthComponent.Valkey,
  // Each datastore's own: by the datastore it names.
  [InstallationHealthFindingId.DatastoreVersionUnsupported]: null,
  [InstallationHealthFindingId.DatastoreVersionEndOfLife]: null,
  [InstallationHealthFindingId.DatastoreVersionUntested]: null,
  [InstallationHealthFindingId.ValkeyEvictionPolicy]:
    InstallationHealthComponent.Valkey,
  [InstallationHealthFindingId.ValkeyMemory]:
    InstallationHealthComponent.Valkey,
  [InstallationHealthFindingId.ValkeyEvictions]:
    InstallationHealthComponent.Valkey,
  [InstallationHealthFindingId.ValkeyRejectedConnections]:
    InstallationHealthComponent.Valkey,
  [InstallationHealthFindingId.ValkeyPersistenceFailed]:
    InstallationHealthComponent.Valkey,
  [InstallationHealthFindingId.ValkeyRestarted]:
    InstallationHealthComponent.Valkey,
  [InstallationHealthFindingId.PostgresConnections]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.PostgresBlockedQueries]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.PostgresLongTransaction]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.PostgresTableBloat]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.PostgresPoolExhausted]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.PostgresWraparound]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.PostgresDisk]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.PostgresSlotRetainingWal]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.PostgresReadReplica]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.PostgresStartupParamsStripped]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthFindingId.ClickhouseInsertBackpressure]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.ClickhouseFailedMutations]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.ClickhouseTooManyParts]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.ClickhouseReplicasReadOnly]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.ClickhouseKeeperUnreachable]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.ClickhouseDistributionQueue]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.ClickhouseInsertsRefused]:
    InstallationHealthComponent.Clickhouse,
  // "ClickHouse still keeps ... telemetry it should have deleted".
  [InstallationHealthFindingId.RetentionNotApplied]:
    InstallationHealthComponent.Clickhouse,
  /*
   * The migrations and the upgrade run as OneUptime starts, in its own
   * processes: whether this server runs the version it should.
   */
  [InstallationHealthFindingId.MigrationFailed]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.MigrationsPending]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.UpgradeStuck]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.UpgradeInProgress]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ClickhouseSchemaDrift]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.StartupMigrationFailed]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.DatabaseNewerThanApp]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ClickhouseDisk]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.ClickhouseDiskForecast]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.QueueBacklog]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthFindingId.BackgroundJobsFailing]:
    InstallationHealthComponent.BackgroundQueues,
  // "could not be stored in ClickHouse", retried once ClickHouse accepts them.
  [InstallationHealthFindingId.AuditLogEntriesNotStored]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.NoQueueWorkers]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthFindingId.ScheduledJobsOverdue]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthFindingId.ScheduledJobNotRunning]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthFindingId.ScheduledJobFailing]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthFindingId.ScheduledJobSkipped]:
    InstallationHealthComponent.BackgroundQueues,
  // OneUptime's own checks "run as background jobs", its fix says.
  [InstallationHealthFindingId.OwnChecksNotRunning]:
    InstallationHealthComponent.BackgroundQueues,
  // The heartbeat this server sends whoever watches it from outside.
  [InstallationHealthFindingId.SelfHeartbeatNotTaken]:
    InstallationHealthComponent.Processes,
  // What the doctor saw from the host and from the cluster.
  [InstallationHealthFindingId.HostCheck]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ClusterCheck]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.HostChecksOverdue]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ClusterChecksOverdue]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ProcessRestarting]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ProcessHeapPressure]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ProcessEventLoopBlocked]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ProcessRoleMissing]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ProcessMixedVersions]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ProcessSettingsDiffer]:
    InstallationHealthComponent.Processes,
  // Telemetry no process took in, or lost before it was stored.
  [InstallationHealthFindingId.TelemetryLost]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.NotReceiving]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ReceivingUnchecked]:
    InstallationHealthComponent.Processes,
  // Every project refused: the queue's Valkey is out of memory.
  [InstallationHealthFindingId.TelemetryRefusedAll]:
    InstallationHealthComponent.Valkey,
  // A project with too much waiting in the telemetry queue.
  [InstallationHealthFindingId.TelemetryRefusedProject]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthFindingId.TelemetryRefusedMoreProjects]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthFindingId.TelemetryRefusedUnchecked]:
    InstallationHealthComponent.BackgroundQueues,
  // The processes' own telemetry buffer on disk, and the projects filling it.
  [InstallationHealthFindingId.TelemetryRefusedBuffer]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.TelemetryRefusedBufferProject]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.TelemetryRefusedBufferMoreProjects]:
    InstallationHealthComponent.Processes,
  // Every project refused while ClickHouse refuses inserts.
  [InstallationHealthFindingId.TelemetryRefusedClickhouse]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthFindingId.ClockSkew]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ClockSkewUnchecked]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.GlobalProbeBehind]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.GlobalProbeDevicesBehind]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.GlobalProbeDisconnected]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.GlobalRunnerSilent]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.GlobalProbeRelease]:
    InstallationHealthComponent.GlobalProbes,
  // The probes' requests for work answered busy: their monitors wait.
  [InstallationHealthFindingId.ProbeWorkRefused]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.ProbeInvertedBatching]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.ProbeIcmpUnavailable]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.ProbePlaywrightUnavailable]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.ProbeReplicaDegraded]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.ProbeClockSkew]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.ProbeEgressLost]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.ProbeDisagreement]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.SharedVisitorAddresses]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.AddressMismatch]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.LiveUpdatesWebSocketBlocked]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.LiveUpdatesCutOff]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.LiveUpdatesUnreachable]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.RealtimeConnectionErrors]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.LiveUpdatesLongPollingOnly]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.ProxyRewritesHost]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.ProxyDropsForwardedProto]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.ProxyBlocksWebSocket]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.ProxyLimitsRequestSize]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.ProxyBlocksGrpc]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.NetworkDnsFailed]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.NetworkUnreachable]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.NetworkTlsFailed]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.NetworkProxyFailed]:
    InstallationHealthComponent.Network,
  // Every outbound HTTPS connection, certificates unchecked.
  [InstallationHealthFindingId.InsecureTlsBypass]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.TrustedCaCertificatesUnreadable]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.TrustedCaCertificateExpiry]:
    InstallationHealthComponent.Network,
  // "PostgreSQL TLS certificate": the database's connection.
  [InstallationHealthFindingId.DatabaseTlsUnverified]:
    InstallationHealthComponent.Postgres,
  // A secret shipped in the repository: this server's, no part's.
  [InstallationHealthFindingId.ShippedEncryptionSecret]: null,
  // No probe can register as a global probe.
  [InstallationHealthFindingId.ShippedProbeKey]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthFindingId.ShippedClusterKey]: null,
  [InstallationHealthFindingId.ShippedDatastorePassword]: null,
  [InstallationHealthFindingId.MasterAdminWithoutTwoFactor]: null,
  [InstallationHealthFindingId.InboundEmailSecretMissing]:
    InstallationHealthComponent.Delivery,
  // Acknowledged before ClickHouse stored it.
  [InstallationHealthFindingId.TelemetryFireAndForget]:
    InstallationHealthComponent.Clickhouse,
  // The setting every process encrypts and reads with.
  [InstallationHealthFindingId.EncryptionSecretMismatch]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.EncryptionSecretUnchecked]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.InvalidEnvironmentConfig]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.ChartConfiguration]:
    InstallationHealthComponent.Processes,
  [InstallationHealthFindingId.TlsCertificateExpiry]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.TlsServedCertificate]:
    InstallationHealthComponent.Network,
  [InstallationHealthFindingId.EnterpriseLicenseExpiring]: null,
  [InstallationHealthFindingId.ExtendedSendingChannelFailing]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.TwilioCallbacksRefused]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.TwilioCallbacksNotReaching]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.CustomChannelFailing]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.OnCallPagesFailing]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.OnCallPolicyRunsNotStarted]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.EmailComplaintRateHigh]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.EmailBounceRateHigh]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.WorkspaceAppFailing]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.OutageNotificationsReachNobody]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthFindingId.UpdateAvailable]: null,
  // A check that could not run: its check's part, as Not checked.
  [InstallationHealthFindingId.Unchecked]: null,
};

// The datastore a datastore-version finding names, as its part.
const DATASTORE_COMPONENTS: Readonly<
  Record<Datastore, InstallationHealthComponent>
> = {
  [Datastore.PostgreSQL]: InstallationHealthComponent.Postgres,
  [Datastore.ClickHouse]: InstallationHealthComponent.Clickhouse,
  [Datastore.Valkey]: InstallationHealthComponent.Valkey,
};

const DATASTORE_VERSION_FINDINGS: ReadonlyArray<InstallationHealthFindingId> = [
  InstallationHealthFindingId.DatastoreVersionUnsupported,
  InstallationHealthFindingId.DatastoreVersionEndOfLife,
  InstallationHealthFindingId.DatastoreVersionUntested,
];

/*
 * The part each step of the server setup checklist is about, for its
 * finding ("setup-<step>"); null for a choice about no part.
 */
export const INSTALLATION_HEALTH_SETUP_STEP_COMPONENTS: Readonly<
  Record<ServerSetupCheckId, InstallationHealthComponent | null>
> = {
  [ServerSetupCheckId.Email]: InstallationHealthComponent.Delivery,
  [ServerSetupCheckId.Https]: InstallationHealthComponent.Network,
  [ServerSetupCheckId.Signups]: null,
  [ServerSetupCheckId.MasterAdminTwoFactor]: null,
  [ServerSetupCheckId.SmsAndCalls]: InstallationHealthComponent.Delivery,
  [ServerSetupCheckId.Probes]: InstallationHealthComponent.GlobalProbes,
  [ServerSetupCheckId.GlobalRunners]: InstallationHealthComponent.GlobalProbes,
  [ServerSetupCheckId.Backups]: null,
  [ServerSetupCheckId.UpdateChecks]: null,
  [ServerSetupCheckId.OutageNotifications]:
    InstallationHealthComponent.Delivery,
  [ServerSetupCheckId.BrowserPush]: InstallationHealthComponent.Delivery,
  [ServerSetupCheckId.SlackAndMicrosoftTeams]:
    InstallationHealthComponent.Delivery,
  [ServerSetupCheckId.AiProvider]: null,
  [ServerSetupCheckId.SingleSignOn]: null,
};

const SETUP_STEP_FINDING_PREFIX: string = "setup-";

/*
 * The part each check looks at: while it could not run, the part is Not
 * checked, unless something is found about it.
 */
export const INSTALLATION_HEALTH_CHECK_COMPONENTS: Readonly<
  Record<InstallationHealthCheck, InstallationHealthComponent | null>
> = {
  [InstallationHealthCheck.Postgres]: InstallationHealthComponent.Postgres,
  [InstallationHealthCheck.Clickhouse]: InstallationHealthComponent.Clickhouse,
  [InstallationHealthCheck.Valkey]: InstallationHealthComponent.Valkey,
  [InstallationHealthCheck.QueueValkey]: InstallationHealthComponent.Valkey,
  [InstallationHealthCheck.ValkeyHealth]: InstallationHealthComponent.Valkey,
  [InstallationHealthCheck.PostgresHealth]:
    InstallationHealthComponent.Postgres,
  [InstallationHealthCheck.ClickhouseHealth]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthCheck.Migrations]: InstallationHealthComponent.Processes,
  [InstallationHealthCheck.ClickhouseDisk]:
    InstallationHealthComponent.Clickhouse,
  [InstallationHealthCheck.Queues]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthCheck.QueueWorkers]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthCheck.ScheduledJobs]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthCheck.QueueJobFailures]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthCheck.OwnChecks]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthCheck.Processes]: InstallationHealthComponent.Processes,
  [InstallationHealthCheck.SelfHeartbeat]:
    InstallationHealthComponent.Processes,
  [InstallationHealthCheck.HostChecks]: InstallationHealthComponent.Processes,
  [InstallationHealthCheck.RealtimeConnections]:
    InstallationHealthComponent.Network,
  [InstallationHealthCheck.Receiving]: InstallationHealthComponent.Processes,
  [InstallationHealthCheck.TelemetryRefusals]:
    InstallationHealthComponent.BackgroundQueues,
  [InstallationHealthCheck.Clocks]: InstallationHealthComponent.Processes,
  [InstallationHealthCheck.GlobalProbes]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthCheck.ProbeFleet]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthCheck.SharedVisitorAddresses]:
    InstallationHealthComponent.Network,
  [InstallationHealthCheck.GlobalRunners]:
    InstallationHealthComponent.GlobalProbes,
  [InstallationHealthCheck.RuntimeConfig]:
    InstallationHealthComponent.Processes,
  [InstallationHealthCheck.TlsCertificates]:
    InstallationHealthComponent.Network,
  [InstallationHealthCheck.EnterpriseLicense]: null,
  [InstallationHealthCheck.ExtendedSendingChannels]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthCheck.TwilioCallbacks]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthCheck.CustomChannels]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthCheck.NotificationDelivery]:
    InstallationHealthComponent.Delivery,
  [InstallationHealthCheck.Version]: null,
  // The checklist's steps are about several parts, each its own.
  [InstallationHealthCheck.WorkspaceApps]: null,
  [InstallationHealthCheck.ServerSetup]: null,
};

const UNCHECKED_FINDING_PREFIX: string = `${InstallationHealthFindingId.Unchecked}-`;

export enum InstallationHealthComponentStatus {
  NeedsFixing = "needs-fixing",
  ToWatch = "to-watch",
  NotChecked = "not-checked",
  Healthy = "healthy",
}

// How one part is doing, and how many findings are about it.
export interface InstallationHealthComponentState {
  component: InstallationHealthComponent;
  status: InstallationHealthComponentStatus;
  // Its findings that need fixing, and those to watch.
  fixCount: number;
  warnCount: number;
}

export default class InstallationHealthComponentsUtil {
  /*
   * The check a finding says could not run ("unchecked-<check>"), or null
   * for every other finding.
   */
  public static getUncheckedCheck(
    finding: Pick<InstallationHealthFinding, "id">,
  ): InstallationHealthCheck | null {
    if (!finding.id.startsWith(UNCHECKED_FINDING_PREFIX)) {
      return null;
    }

    const check: string = finding.id.slice(UNCHECKED_FINDING_PREFIX.length);

    return (Object.values(InstallationHealthCheck) as Array<string>).includes(
      check,
    )
      ? (check as InstallationHealthCheck)
      : null;
  }

  /*
   * The part a finding is about, by its id: its kind's ("valkey-memory-queue"
   * is a "valkey-memory"), a setup step's, a datastore version's datastore,
   * or the part of a check that could not run. Null for one about no part.
   */
  public static getComponentOfFinding(
    finding: Pick<InstallationHealthFinding, "id" | "values">,
  ): InstallationHealthComponent | null {
    const uncheckedCheck: InstallationHealthCheck | null =
      InstallationHealthComponentsUtil.getUncheckedCheck(finding);

    if (uncheckedCheck) {
      return INSTALLATION_HEALTH_CHECK_COMPONENTS[uncheckedCheck];
    }

    if (finding.id.startsWith(SETUP_STEP_FINDING_PREFIX)) {
      const step: string = finding.id.slice(SETUP_STEP_FINDING_PREFIX.length);

      return (
        INSTALLATION_HEALTH_SETUP_STEP_COMPONENTS[step as ServerSetupCheckId] ||
        null
      );
    }

    const kind: InstallationHealthFindingId | null =
      InstallationHealthUtil.getCatalogueId(finding.id);

    if (!kind) {
      return null;
    }

    if (DATASTORE_VERSION_FINDINGS.includes(kind)) {
      return InstallationHealthComponentsUtil.getDatastoreComponent({
        named: (finding.values || {})["datastore"],
        idSuffix: finding.id.slice(kind.length + 1),
      });
    }

    return INSTALLATION_HEALTH_FINDING_COMPONENTS[kind];
  }

  /*
   * How each part is doing, in the landing page's order: by its worst
   * finding, then Not checked while one of its checks could not run - a
   * finding that says so, or one of `unchecked`, the answer's list.
   */
  public static getStates(data: {
    findings: Array<InstallationHealthFinding>;
    unchecked?: Array<InstallationHealthCheck> | undefined;
  }): Array<InstallationHealthComponentState> {
    const fixCounts: Map<InstallationHealthComponent, number> = new Map();
    const warnCounts: Map<InstallationHealthComponent, number> = new Map();
    const notChecked: Set<InstallationHealthComponent> = new Set();

    for (const check of data.unchecked || []) {
      const component: InstallationHealthComponent | null =
        INSTALLATION_HEALTH_CHECK_COMPONENTS[check] || null;

      if (component) {
        notChecked.add(component);
      }
    }

    for (const finding of data.findings) {
      const component: InstallationHealthComponent | null =
        InstallationHealthComponentsUtil.getComponentOfFinding(finding);

      if (!component || !InstallationHealthUtil.needsAttention(finding)) {
        continue;
      }

      if (InstallationHealthComponentsUtil.getUncheckedCheck(finding)) {
        notChecked.add(component);
        continue;
      }

      const counts: Map<InstallationHealthComponent, number> =
        finding.level === InstallationHealthLevel.Fix ? fixCounts : warnCounts;

      counts.set(component, (counts.get(component) || 0) + 1);
    }

    return INSTALLATION_HEALTH_COMPONENTS.map(
      (
        component: InstallationHealthComponent,
      ): InstallationHealthComponentState => {
        const fixCount: number = fixCounts.get(component) || 0;
        const warnCount: number = warnCounts.get(component) || 0;
        let status: InstallationHealthComponentStatus =
          InstallationHealthComponentStatus.Healthy;

        if (fixCount > 0) {
          status = InstallationHealthComponentStatus.NeedsFixing;
        } else if (warnCount > 0) {
          status = InstallationHealthComponentStatus.ToWatch;
        } else if (notChecked.has(component)) {
          status = InstallationHealthComponentStatus.NotChecked;
        }

        return {
          component: component,
          status: status,
          fixCount: fixCount,
          warnCount: warnCount,
        };
      },
    );
  }

  /*
   * The datastore a version finding names: its `datastore` value
   * ("PostgreSQL"), or the end of its id ("-postgresql").
   */
  private static getDatastoreComponent(data: {
    named: string | undefined;
    idSuffix: string;
  }): InstallationHealthComponent | null {
    for (const datastore of Object.values(Datastore)) {
      if (
        data.named === datastore ||
        data.idSuffix === datastore.toLowerCase()
      ) {
        return DATASTORE_COMPONENTS[datastore];
      }
    }

    return null;
  }
}
