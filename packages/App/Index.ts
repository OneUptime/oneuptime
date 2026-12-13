/*
 * FIRST, before any other import: sizes libuv's threadpool for this pod's
 * CPUs. libuv reads the size once, when something first uses the pool (a
 * zlib stream, scrypt, a file read, a DNS lookup), and any module below
 * may. Common's Tests/Server/Utils/LibuvThreadpool.test.ts keeps it first.
 */
import ThreadpoolSizing from "Common/Server/Utils/SizeLibuvThreadpool";
/*
 * No feature set is imported here: each is imported where init() starts it,
 * so a process loads only the feature sets its role starts (#12136).
 */
import DocsSiteLinks from "Common/Server/Utils/HelpAndSupport/DocsSiteLinks";
import DocsSiteLinksStore from "Common/Server/Utils/HelpAndSupport/DocsSiteLinksStore";
import ProductFeedbackService from "Common/Server/Services/ProductFeedbackService";
import AIDocsLibrary from "Common/Server/Utils/AI/Docs/AIDocsLibrary";
import AppRole, { AppRoleSettings } from "./Utils/AppRole";
import AppMetricsAPI from "./API/Metrics";
import AdminHealthAPI from "./API/AdminHealth";
import StatusHealthAPI from "./API/StatusHealth";
import AdminLogLevelAPI from "./API/AdminLogLevel";
// Settings > Configuration: every setting and the value it runs with (#12880).
import AdminConfigurationAPI from "./API/AdminConfiguration";
import RaisedLogLevelStore, {
  raisedLogLevelServicesOf,
} from "Common/Server/Utils/RaisedLogLevelStore";
import FleetLogStream from "Common/Server/Utils/Fleet/FleetLogStream";
import FleetProcessRegistry from "Common/Server/Utils/Fleet/FleetProcessRegistry";
import { fleetRoleOfAppRole } from "Common/Types/Fleet/FleetRole";
import os from "os";
import AdminSelfMonitoringAPI from "./API/AdminSelfMonitoring";
import SelfMonitoringWatcher from "Common/Server/Utils/SelfMonitoring/SelfMonitoringWatcher";
import IngressCertificatesAPI from "./API/IngressCertificates";
// Whether a name is a verified custom domain, for a proxy's on-demand certificates (#12981).
import CustomDomainAllowedAPI from "./API/CustomDomainAllowed";
import EnterpriseLoader from "./Utils/EnterpriseLoader";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import RelaxedScimTeamLocksReport from "Common/Server/Utils/RelaxedScimTeamLocksReport";
import Express, {
  ExpressApplication,
  ExpressRequest,
  ExpressRouter,
} from "Common/Server/Utils/Express";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import {
  ClickhouseAppInstance,
  ClickhouseIngestInstance,
  ClickhouseMigrationInstance,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import ClickhouseReconnect from "Common/Server/Infrastructure/ClickhouseReconnect";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import { Datastore } from "Common/Server/Infrastructure/DatastoreWait";
import InstanceEncryptionKeyCheckService from "Common/Server/Services/InstanceEncryptionKeyCheckService";
import InstanceTokenSigningKeyService from "Common/Server/Services/InstanceTokenSigningKeyService";
import InstanceVapidKeyService from "Common/Server/Services/InstanceVapidKeyService";
import Queue from "Common/Server/Infrastructure/Queue";
import QueueHandover from "Common/Server/Infrastructure/QueueHandover";
import Redis from "Common/Server/Infrastructure/Redis";
import ProcessRegistry from "Common/Server/Utils/InstanceHealth/ProcessRegistry";
import { QUEUE_JOB_DATA_KEY_PREFIXES } from "./Utils/QueueJobDataKeyPrefixes";
import InfrastructureStatus from "Common/Server/Infrastructure/Status";
import logger from "Common/Server/Utils/Logger";
import { describeThreadpoolSizing } from "Common/Server/Utils/LibuvThreadpool";
import {
  getServerTwilioCallVoice,
  getServerTwilioEnvironment,
  getServerTwilioProjectCallVoices,
} from "Common/Server/Utils/ServerTwilioConfig";
import ServerTwilioEnvironment, {
  ServerTwilioCallVoiceReading,
  ServerTwilioEnvironmentReading,
  ServerTwilioProjectCallVoicesReading,
} from "Common/Types/CallAndSMS/ServerTwilioEnvironment";
import { getServerEmailEnvironment } from "Common/Server/Utils/ServerEmailSettings";
import ServerEmailEnvironment, {
  ServerEmailEnvironmentReading,
} from "Common/Types/Email/ServerEmailEnvironment";
import Realtime from "Common/Server/Utils/Realtime";
import App from "Common/Server/Utils/StartServer";
import BootStatus from "Common/Server/Utils/BootStatus";
import Telemetry from "Common/Server/Utils/Telemetry";
import Profiling from "Common/Server/Utils/Profiling";
import StartupGate from "Common/Server/Utils/StartupGate";
import InstanceChangeRecorder from "Common/Server/Utils/InstanceHealth/InstanceChangeRecorder";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import WorkerQueues from "Common/Server/Infrastructure/WorkerQueues";
import InstanceReceivingHeartbeat from "Common/Server/Utils/Telemetry/InstanceReceivingHeartbeat";
import WorkspaceCreatedMessageFirst from "Common/Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceNotificationRuleService from "Common/Server/Services/WorkspaceNotificationRuleService";
import { JSONObject } from "Common/Types/JSON";
import {
  AppVersion,
  ClusterKeyWarning,
  DatastorePasswordWarning,
  DisableQueueWorkers,
  GitSha,
  InboundEmailWebhookSecretWarning,
  ReceivesIngressTraffic,
  RegisterProbeKeyWarning,
} from "Common/Server/EnvironmentConfig";
import "ejs";
import OpenAPIUtil from "Common/Server/Utils/OpenAPI";
/*
 * Registers the on-call shift-reminder change pass with
 * OnCallShiftChangeListeners. The on-call configuration hooks that publish
 * those events run in whichever process serves the CRUD request, so the
 * listener must be present in the api role too, not only in the worker.
 */
import "Common/Server/Utils/OnCall/OnCallShiftReminderListener";
import TelemetryFanInWriter from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  createTelemetryWriterTransport,
  isTelemetryWriterForwardingEnabled,
} from "Common/Server/Utils/Telemetry/TelemetryWriterClient";

const APP_NAME: string = "api";

/*
 * Where TELEMETRY_WRITER_URL is set, every ClickHouse insert of telemetry
 * goes to the telemetry writer tier (TelemetryFanInWriter). Installed as
 * this module loads, before init() connects anything, so no insert of any
 * role - a queue consumer's, a job's, a route's - can go to ClickHouse
 * first. The Telemetry feature set installed it as it loaded, when every
 * process loaded every feature set; a worker no longer loads that one,
 * though its telemetry consumers insert (#12136).
 */
if (isTelemetryWriterForwardingEnabled()) {
  TelemetryFanInWriter.setInsertTransport(createTelemetryWriterTransport());
}

/*
 * Which feature sets this process starts: its APP_ROLE (all, ingest,
 * telemetry-writer, status-page, worker or critical-worker), or the ones
 * ENABLED_FEATURES names. Utils/AppRole.ts says what each role starts.
 */
const APP_ROLE_SETTINGS: AppRoleSettings = AppRole.read(process.env);
const APP_ROLE: string = APP_ROLE_SETTINGS.role;

const isFeatureSetEnabled: (feature: string) => boolean = (
  feature: string,
): boolean => {
  return AppRole.isFeatureSetEnabled(APP_ROLE_SETTINGS, feature);
};

const isClickhouseConnectNonFatal: boolean =
  AppRole.isClickhouseConnectNonFatal(APP_ROLE_SETTINGS, process.env);

const init: PromiseVoidFunction = async (): Promise<void> => {
  try {
    /*
     * Initialize telemetry. Every App process may send its own to the
     * project that watches this OneUptime, once a master admin turns that
     * on (Admin Dashboard > Settings > Monitor This OneUptime, #12833).
     */
    Telemetry.init({
      serviceName: APP_NAME,
      selfMonitoring: true,
    });

    // Initialize profiling (opt-in via ENABLE_PROFILING env var)
    Profiling.init({
      serviceName: APP_NAME,
    });

    logger.info(describeThreadpoolSizing(ThreadpoolSizing));

    const readyCheck: PromiseVoidFunction = async (): Promise<void> => {
      /*
       * Not ready until every route is mounted (StartupGate), so an
       * orchestrator does not route traffic here that would only get
       * "starting" back.
       */
      StartupGate.assertOpen();

      /*
       * Ready while Postgres and Valkey are reachable: almost every request
       * needs them. Not ClickHouse. Only some routes read it (the telemetry
       * explorers and charts, the monitors that judge a window from it), and
       * every pod shares it, so when it restarts it is away for all of them
       * at once. A readiness that waited for it took every app, worker and
       * telemetry-writer pod out of its Service together, with no pod left
       * to send traffic to: on 2026-11-28 each of six ClickHouse restarts in
       * an hour took the whole product down with it. While it is away those
       * routes fail on their own and its client reconnects, and everything
       * else keeps being served. A pod that cannot reach it still never
       * starts: it waits for it below (BootStatus), not ready, so a release
       * that cannot reach ClickHouse still never becomes ready.
       * GET /status/analytics-database reports it.
       */
      return await InfrastructureStatus.checkStatusWithRetry({
        checkClickhouseStatus: false,
        checkPostgresStatus: true,
        checkRedisStatus: true,
        retryCount: 3,
      });
    };

    const globalCacheCheck: PromiseVoidFunction = async (): Promise<void> => {
      // Check the status of cache
      return await InfrastructureStatus.checkStatusWithRetry({
        checkClickhouseStatus: false,
        checkPostgresStatus: false,
        checkRedisStatus: true,
        retryCount: 3,
      });
    };

    const analyticsDatabaseCheck: PromiseVoidFunction =
      async (): Promise<void> => {
        // Check the status of analytics database
        return await InfrastructureStatus.checkStatusWithRetry({
          checkClickhouseStatus: true,
          checkPostgresStatus: false,
          checkRedisStatus: false,
          retryCount: 3,
        });
      };

    const databaseCheck: PromiseVoidFunction = async (): Promise<void> => {
      // Check the status of database
      return await InfrastructureStatus.checkStatusWithRetry({
        checkClickhouseStatus: false,
        checkPostgresStatus: true,
        checkRedisStatus: false,
        retryCount: 3,
      });
    };

    /*
     * Listen now, and answer the status routes while the datastores are
     * connected below: /status/live answers 200, and /status/ready 503 with
     * the datastore it waits for and why (BootStatus). Each is waited for
     * until it answers, with a line in the log each round that says why it
     * did not and what to check, instead of exiting after about 15 seconds
     * into a crash loop (#12920). ClickHouse is not waited for where this
     * role starts without it (CLICKHOUSE_CONNECT_NON_FATAL).
     */
    await BootStatus.start({
      appName: APP_NAME,
      waitFor: isClickhouseConnectNonFatal
        ? [Datastore.Postgres, Datastore.Valkey]
        : [Datastore.Postgres, Datastore.Valkey, Datastore.ClickHouse],
    });

    // Connect to Postgres database
    await PostgresAppInstance.connect();

    /*
     * Before anything reads or writes a stored credential: whether
     * ENCRYPTION_SECRET is the key this database was encrypted with (#12874,
     * EncryptionKeyCheck) - one query and one decrypt. When the database's
     * key check says it is not, the boot stops here with a line naming
     * ENCRYPTION_SECRET, unless ALLOW_ENCRYPTION_SECRET_MISMATCH=true, so
     * nothing is written with the wrong key.
     */
    await InstanceEncryptionKeyCheckService.checkAtBoot();

    /*
     * Before anything pushes to a browser or serves env.js: an installation
     * whose environment sets neither VAPID key pushes to browsers with a key
     * pair of its own, kept in Postgres and shared by every app and worker
     * process (VapidKeys, #12843). Never stops the boot: without a pair,
     * browser push is off and the setup checklist says so.
     */
    await InstanceVapidKeyService.loadVapidKeys();

    /*
     * Before anything signs or checks a token: an installation whose
     * ENCRYPTION_SECRET is unset or a placeholder the repository ships signs
     * with a key of its own, kept in Postgres and shared by every app and
     * worker process (TokenSigningKey). It never signs with the public value,
     * and it refuses a token signed with it.
     */
    await InstanceTokenSigningKeyService.loadTokenSigningKey();

    /*
     * An installation whose ONEUPTIME_SECRET is unset or a value the
     * repository ships has its services call each other with a cluster key
     * derived from the key just loaded (ClusterKeyAuthorization), and refuses
     * the public value from any caller. Said once, with what the in-cluster
     * Runner needs.
     */
    if (ClusterKeyWarning) {
      logger.warn(ClusterKeyWarning);
    }

    /*
     * The other secrets an installation may still hold at a value the
     * repository ships, said once each: REGISTER_PROBE_KEY, without which
     * every global probe's registration is refused, and the datastore
     * passwords, which the app cannot change for a datastore.
     */
    if (RegisterProbeKeyWarning) {
      logger.warn(RegisterProbeKeyWarning);
    }

    if (DatastorePasswordWarning) {
      logger.warn(DatastorePasswordWarning);
    }

    /*
     * Incoming email turned on (INBOUND_EMAIL_DOMAIN) with no webhook secret
     * of the installation's own: every email the provider delivers is
     * refused until there is one, and the provider tells no one. Said once,
     * with what to set.
     */
    if (InboundEmailWebhookSecretWarning) {
      logger.warn(InboundEmailWebhookSecretWarning);
    }

    /*
     * The server's Twilio account set by the GLOBAL_TWILIO_ environment
     * variables (#7515), said once: that they set it, so nobody looks for it
     * in the Admin Dashboard, and what is wrong with them - or which are set
     * without GLOBAL_TWILIO_ACCOUNT_SID, and so read by nothing.
     */
    const twilioEnvironment: ServerTwilioEnvironmentReading =
      getServerTwilioEnvironment();
    const twilioEnvironmentNotice: string | null =
      ServerTwilioEnvironment.getStartupNotice(twilioEnvironment);
    const twilioEnvironmentWarning: string | null =
      ServerTwilioEnvironment.getStartupWarning(twilioEnvironment);

    if (twilioEnvironmentNotice) {
      logger.info(twilioEnvironmentNotice);
    }

    if (twilioEnvironmentWarning) {
      logger.warn(twilioEnvironmentWarning);
    }

    /*
     * The voice GLOBAL_TWILIO_CALL_VOICE sets for the server's calls
     * (#11064), said once, and a voice OneUptime does not offer, by the
     * variable's name: calls speak with the account's default voice until
     * it names one.
     */
    const twilioCallVoice: ServerTwilioCallVoiceReading =
      getServerTwilioCallVoice();
    const twilioCallVoiceNotice: string | null =
      ServerTwilioEnvironment.getCallVoiceStartupNotice(twilioCallVoice);
    const twilioCallVoiceWarning: string | null =
      ServerTwilioEnvironment.getCallVoiceStartupWarning(twilioCallVoice);

    if (twilioCallVoiceNotice) {
      logger.info(twilioCallVoiceNotice);
    }

    if (twilioCallVoiceWarning) {
      logger.warn(twilioCallVoiceWarning);
    }

    /*
     * Whether projects choose their call voice, as GLOBAL_TWILIO_LET_
     * PROJECTS_CHOOSE_CALL_VOICE sets it (#11462), said once - and, by the
     * variable's name, a value that is neither true nor false (projects
     * speak with the server's voice until it is fixed), or one set on
     * OneUptime Cloud, where it is ignored.
     */
    const twilioProjectCallVoices: ServerTwilioProjectCallVoicesReading =
      getServerTwilioProjectCallVoices();
    const twilioProjectCallVoicesNotice: string | null =
      ServerTwilioEnvironment.getLetProjectsChooseCallVoiceStartupNotice(
        twilioProjectCallVoices,
      );
    const twilioProjectCallVoicesWarning: string | null =
      ServerTwilioEnvironment.getLetProjectsChooseCallVoiceStartupWarning(
        twilioProjectCallVoices,
      );

    if (twilioProjectCallVoicesNotice) {
      logger.info(twilioProjectCallVoicesNotice);
    }

    if (twilioProjectCallVoicesWarning) {
      logger.warn(twilioProjectCallVoicesWarning);
    }

    /*
     * The server's email settings set by the GLOBAL_EMAIL_ environment
     * variables (#7738), said once: that they set them, so nobody looks for
     * them in the Admin Dashboard, and what is wrong with them - or which
     * are set without GLOBAL_EMAIL_SERVER_TYPE, or not read by the settings
     * they describe, and so change nothing.
     */
    const emailEnvironment: ServerEmailEnvironmentReading =
      getServerEmailEnvironment();
    const emailEnvironmentNotice: string | null =
      ServerEmailEnvironment.getStartupNotice(emailEnvironment);
    const emailEnvironmentWarning: string | null =
      ServerEmailEnvironment.getStartupWarning(emailEnvironment);

    if (emailEnvironmentNotice) {
      logger.info(emailEnvironmentNotice);
    }

    if (emailEnvironmentWarning) {
      logger.warn(emailEnvironmentWarning);
    }

    // Connect to Redis
    await Redis.connect();

    /*
     * This process's version, memory and event loop, and how each of its
     * boots ended, for OneUptime Health > Processes and its restart
     * findings (#12763): written to Valkey every 10 seconds, in the
     * background, never holding the boot up.
     */
    ProcessRegistry.start({ role: APP_ROLE_SETTINGS.role });

    /*
     * Reset stale completed/failed job counts left over from prior runs. Run
     * on worker-enabled pods so API and TelemetryWriter pods do not eagerly
     * open every BullMQ queue on startup.
     */
    if (!DisableQueueWorkers) {
      Queue.cleanAllQueuesOnStartup().catch((err: unknown) => {
        logger.error("Failed to clean queues on startup");
        logger.error(err);
      });

      /*
       * With the queues on a Valkey of their own (VALKEY_QUEUE_HOST and
       * friends), the jobs left in the cache Valkey, and the data they read,
       * are moved over once no old pod's worker takes jobs from it any more:
       * those queued before the split, and those the old pods queued while
       * the rollout ran. Does nothing while the queues share the cache
       * Valkey.
       */
      QueueHandover.start({
        jobDataKeyPrefixes: QUEUE_JOB_DATA_KEY_PREFIXES,
      });

      /*
       * The queues this process takes jobs from, when WORKER_QUEUES or its
       * role leaves some to other processes - the critical workers, or the
       * workers beside them (#12914) - and what WORKER_QUEUES names that is
       * no queue.
       */
      const workerQueuesWords: {
        info: string | null;
        warning: string | null;
      } = WorkerQueues.getStartupWords();

      if (workerQueuesWords.info) {
        logger.info(workerQueuesWords.info);
      }

      if (workerQueuesWords.warning) {
        logger.warn(workerQueuesWords.warning);
      }
    }

    /*
     * The log level a master admin raised for a while for this kind of
     * service, in OneUptime Health > Diagnostic Logs (#12835): read now and
     * every 10 seconds, so it takes effect without a restart and goes back
     * by itself.
     */
    RaisedLogLevelStore.start(
      raisedLogLevelServicesOf({
        appRole: APP_ROLE_SETTINGS.role,
        runsQueueWorkers: !DisableQueueWorkers,
      }),
    );

    /*
     * This process's warnings and errors, from its start on, kept in Valkey
     * for a day with its role and hostname: OneUptime Health > Diagnostic
     * Logs and the support bundle show every process's, and they outlive
     * the process (#12827).
     */
    FleetLogStream.start({
      role: fleetRoleOfAppRole(APP_ROLE_SETTINGS.role),
      replica: os.hostname(),
    });

    /*
     * That this process runs, with its role, its hostname and its release,
     * said every minute in Valkey: OneUptime Health > Support Bundle and
     * the support bundle list every running process, and say when they do
     * not all run one release (#12796).
     */
    FleetProcessRegistry.start({
      role: fleetRoleOfAppRole(APP_ROLE_SETTINGS.role),
      hostname: os.hostname(),
      version: AppVersion,
      gitSha: GitSha,
    });

    /*
     * Whether this OneUptime monitors itself (Admin Dashboard > Settings >
     * Monitor This OneUptime, #12833): read now and every minute, so this
     * process starts or stops sending its own telemetry without a restart,
     * and answers the global probes' /alive with the key to send theirs
     * with.
     */
    SelfMonitoringWatcher.start();

    /*
     * Connect to Clickhouse database.
     * Non-analytics roles (such as dedicated OTLP/probe ingest or status-page
     * pods, or pods with CLICKHOUSE_CONNECT_NON_FATAL=true) log a warning and
     * continue booting when ClickHouse is unavailable so ingestion keeps
     * buffering into Valkey and status pages stay online during ClickHouse
     * restarts or maintenance. They connect it in the background as soon as
     * it answers (ClickhouseReconnect, #12925).
     */
    try {
      await ClickhouseAppInstance.connect(
        ClickhouseAppInstance.getDatasourceOptions(),
      );
      await ClickhouseIngestInstance.connect(
        ClickhouseIngestInstance.getDatasourceOptions(),
      );
      /*
       * Migration / maintenance pool (higher socket-idle timeout, bounded
       * max_open_connections: 2, lazy HTTP client with zero background load
       * until a query runs). Always connect alongside ClickhouseAppInstance
       * and ClickhouseIngestInstance — even when
       * RUN_DATABASE_MIGRATIONS_ON_BOOT=false (default Helm deployments with a
       * dedicated migrate Job) — because runtime compliance erasure,
       * retention, session pinning, and emergency disk pruning jobs execute
       * through ClickhouseMigrationInstance / MigrationExecuteOptions.
       * ClickhouseDatabase.connect() registers its own GracefulShutdown
       * handler so this pool is cleanly closed on shutdown.
       */
      await ClickhouseMigrationInstance.connect(
        ClickhouseMigrationInstance.getDatasourceOptions(),
      );
    } catch (clickhouseErr) {
      if (isClickhouseConnectNonFatal) {
        /*
         * Says once why, and what answers 503 until it connects, then tries
         * the pools that did not connect every 10 seconds (#12925).
         */
        ClickhouseReconnect.start({
          pools: [
            ClickhouseAppInstance,
            ClickhouseIngestInstance,
            ClickhouseMigrationInstance,
          ],
          error: clickhouseErr,
          role: APP_ROLE,
        });
      } else {
        throw clickhouseErr;
      }
    }

    // Initialize the app with service name and status checks
    await App.init({
      appName: APP_NAME,
      /*
       * The routes below take a while to mount. Until they all are, they
       * answer 503 with Retry-After - which collectors and probes retry -
       * instead of a 404 that a collector drops its data on (issue #2825).
       */
      useStartupGate: true,
      statusOptions: {
        // Liveness must not depend on a datastore: see StatusAPIOptions.
        liveCheck: async () => {},
        readyCheck: readyCheck,
        globalCacheCheck: globalCacheCheck,
        analyticsDatabaseCheck: analyticsDatabaseCheck,
        databaseCheck: databaseCheck,
      },
    });

    /*
     * Load the OneUptime Enterprise Edition module from ee/ when it is present
     * (the Enterprise image); without it this process is the Community
     * Edition. It runs before any router below is mounted, because the
     * feature sets ask EnterpriseEdition which enterprise routers to mount and
     * permission checks read the license snapshot this loads. It also applies
     * the boot guards: billing without ee, and IS_ENTERPRISE_EDITION=true
     * without ee (unless ONEUPTIME_EDITION=community), stop the boot.
     * Tests/Utils/EnterpriseBootWiring.test.ts pins this order.
     */
    await EnterpriseLoader.load();

    /*
     * Community Edition: log once which SCIM Push Groups team locks left over
     * from an Enterprise install are not enforced (the SCIM endpoints are part
     * of ee/). Enterprise Edition: start watching the license, and log the
     * same list whenever SCIM stops because the license lapsed.
     * Fire-and-forget.
     */
    void RelaxedScimTeamLocksReport.logRelaxedEnforcementOnce();

    // Initialize real-time functionalities
    await Realtime.init();

    // Expose app-level combined metrics endpoint for KEDA
    const expressApp: ExpressApplication = Express.getExpressApp();
    expressApp.use("/", AppMetricsAPI);

    /*
     * The enterprise admin-health routes (the live Health dashboards and the
     * query console) are mounted ahead of core's router, which answers the
     * same paths with 402 on the Community Edition and serves everything else.
     */
    const enterpriseAdminHealthRouter: ExpressRouter | null =
      EnterpriseEdition.getModule()?.getAdminHealthRouter() || null;

    if (enterpriseAdminHealthRouter) {
      expressApp.use("/api/admin/health", enterpriseAdminHealthRouter);
    }

    /*
     * Admin OneUptime Health overview: master-admin routes, and the doctor's
     * POST, which takes the cluster key (App/API/AdminHealth.ts).
     */
    expressApp.use("/api/admin/health", AdminHealthAPI);

    /*
     * GET /status/health: 200 while OneUptime Health has nothing to fix, 503
     * while it has, for a monitor outside OneUptime (#12784). It takes no
     * token and says nothing more (App/API/StatusHealth.ts).
     */
    expressApp.use("/", StatusHealthAPI);

    /*
     * Raise one kind of service's log level for a while: master admins, in
     * OneUptime Health > Diagnostic Logs (App/API/AdminLogLevel.ts, #12835).
     */
    expressApp.use("/api/admin/log-level", AdminLogLevelAPI);

    /*
     * Every setting and the value it runs with, where it comes from and the
     * line that changes it: master admins, in Settings > Configuration
     * (App/API/AdminConfiguration.ts, #12880).
     */
    expressApp.use("/api/admin/configuration", AdminConfigurationAPI);

    /*
     * Monitor This OneUptime: master admins turn on, in Admin Dashboard >
     * Settings, a project that watches this OneUptime
     * (App/API/AdminSelfMonitoring.ts, #12833).
     */
    expressApp.use("/api/admin/self-monitoring", AdminSelfMonitoringAPI);

    /*
     * The TLS certificates nginx serves, for the ingress's certificate
     * sidecar (rust/crates/ou-ingress/src/from_app.rs), which presents the
     * cluster key (App/API/IngressCertificates.ts, #12140).
     */
    expressApp.use("/api/ingress", IngressCertificatesAPI);

    /*
     * GET /status-page-api/custom-domain-allowed: 200 for a verified status
     * page's, dashboard's or form's domain, 404 for any other name, so a
     * proxy of your own orders certificates for them alone (Caddy's
     * on_demand_tls ask). It takes no token (App/API/CustomDomainAllowed.ts,
     * #12981).
     */
    expressApp.use("/api/status-page", CustomDomainAllowedAPI);

    /*
     * Start the feature sets this process's role starts (APP_ROLE /
     * ENABLED_FEATURES), each imported only here, as it starts (#12136).
     * They were imported with the rest of this file, so every process
     * loaded all twelve before it read its role: an ingest pod loaded the
     * API, the docs, MCP's tools and every worker job too. Each import is
     * written out, so the image's prune walk and Tests/Ops'
     * AppRoleModuleGraph follow it.
     */
    if (isFeatureSetEnabled("identity")) {
      const { default: IdentityRoutes } = await import(
        "./FeatureSet/Identity/Index"
      );
      await IdentityRoutes.init();
    }
    if (isFeatureSetEnabled("notification")) {
      const { default: NotificationRoutes } = await import(
        "./FeatureSet/Notification/Index"
      );
      await NotificationRoutes.init();
    } else if (AppRole.needsNotificationHooks(APP_ROLE_SETTINGS)) {
      /*
       * A worker without the Notification feature set: its jobs send push
       * notifications in this process, and how they went is recorded only
       * through these hooks, which that feature set's init would start
       * (Notification/ProcessHooks.ts).
       */
      const { default: NotificationProcessHooks } = await import(
        "./FeatureSet/Notification/ProcessHooks"
      );
      NotificationProcessHooks.start();
    }
    if (isFeatureSetEnabled("base-api")) {
      const { default: BaseAPIRoutes } = await import(
        "./FeatureSet/BaseAPI/Index"
      );
      await BaseAPIRoutes.init();
    }
    if (isFeatureSetEnabled("mcp")) {
      const { default: MCPRoutes } = await import("./FeatureSet/MCP/Index");
      await MCPRoutes.init();
    }
    if (isFeatureSetEnabled("frontend")) {
      const { default: FrontendRoutes } = await import(
        "./FeatureSet/Frontend/Index"
      );
      await FrontendRoutes.init();
    }
    if (isFeatureSetEnabled("docs")) {
      const { default: DocsRoutes } = await import("./FeatureSet/Docs/Index");
      const { default: DocsFeedbackStore } = await import(
        "./FeatureSet/Docs/Utils/DocsFeedbackStore"
      );
      /*
       * "Was this page helpful?" kept for this server's admins, once a master
       * admin switches that on (#7209): the docs keep answers through this,
       * and keep nothing without it.
       */
      DocsFeedbackStore.useKeeper(ProductFeedbackService);
      /*
       * The docs and the API reference link to this server's own help, or
       * leave OneUptime's GitHub and Slack out, as Admin Dashboard > Settings
       * > Help and Support says (#10940): they read it through this, and link
       * to what they always did without it.
       */
      DocsSiteLinksStore.useReader((req: ExpressRequest) => {
        return DocsSiteLinks.getLinks(req);
      });
      await DocsRoutes.init();
    } else if (AppRole.needsDocsReader(APP_ROLE_SETTINGS)) {
      /*
       * A worker without the Docs feature set: an AI investigation runs
       * as one of its jobs, and its docs tools read this installation's
       * docs through this reader, which the Docs feature set's init would
       * give it.
       */
      const { default: DocsAIReader } = await import(
        "./FeatureSet/Docs/Utils/AIDocsReader"
      );
      AIDocsLibrary.setReader(new DocsAIReader());
    }
    if (isFeatureSetEnabled("install")) {
      // The agents' install scripts, at /install/<agent>.
      const { default: InstallRoutes } = await import(
        "./FeatureSet/Install/Index"
      );
      await InstallRoutes.init();
    }
    if (isFeatureSetEnabled("api-reference")) {
      const { default: APIReferenceRoutes } = await import(
        "./FeatureSet/APIReference/Index"
      );
      await APIReferenceRoutes.init();
    }
    if (isFeatureSetEnabled("workers")) {
      const { default: WorkersRoutes } = await import(
        "./FeatureSet/Workers/Index"
      );
      await WorkersRoutes.init();
    }
    if (isFeatureSetEnabled("telemetry")) {
      const { default: TelemetryRoutes } = await import(
        "./FeatureSet/Telemetry/Index"
      );
      await TelemetryRoutes.init();
    }
    if (DisableQueueWorkers) {
      logger.info(
        "DISABLE_QUEUE_WORKERS=true — telemetry queue consumers not registered (api role).",
      );
    } else {
      /*
       * The telemetry queues' consumers (telemetry, monitor ingest, telemetry
       * monitor evaluation, session replay) run wherever queue workers do,
       * whichever feature sets this process starts: a worker consumes them
       * without the Telemetry feature set's routes. Like every consumer, they
       * take jobs from QueueWorker.startProcessingJobs() below.
       */
      await import(
        "./FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry"
      );
    }
    if (isFeatureSetEnabled("workflow")) {
      const { default: WorkflowRoutes } = await import(
        "./FeatureSet/Workflow/Index"
      );
      await WorkflowRoutes.init();
    }
    if (isFeatureSetEnabled("runbook")) {
      const { default: RunbookRoutes } = await import(
        "./FeatureSet/Runbook/Index"
      );
      await RunbookRoutes.init();
    } else if (AppRole.needsRunbookHooks(APP_ROLE_SETTINGS)) {
      /*
       * A critical worker, without the Runbook feature set (#12914): its
       * jobs create incidents and alerts, which start the runbooks their
       * rules name, and those runs are queued only through these hooks,
       * which that feature set's init would install
       * (Runbook/ProcessHooks.ts).
       */
      const { default: RunbookProcessHooks } = await import(
        "./FeatureSet/Runbook/ProcessHooks"
      );
      RunbookProcessHooks.start();
    }

    // Add default routes to the app
    await App.addDefaultRoutes();

    // Every route is mounted: serve requests, and say so to readiness.
    StartupGate.open();

    /*
     * That this process started, with its role, host and version, and that
     * the version changed when it runs another than the last one recorded:
     * OneUptime Health shows them beside what needed attention (#12800).
     * Never throws, and nothing waits for it.
     */
    void InstanceChangeRecorder.recordProcessStarted({ role: APP_ROLE });

    /*
     * Connected to every datastore, with the schema this code needs, and
     * started: the queue workers take jobs from now on. Not before - a
     * worker that took jobs while this process still waited for the
     * migrate Job failed every one of them, and they were dropped
     * (QueueWorker).
     */
    QueueWorker.startProcessingJobs();

    /*
     * A new record's other messages wait in Valkey for its Created message,
     * with what they say (WorkspaceCreatedMessageFirst). From now on this
     * server also posts those of another App server that was killed before
     * posting them - an OOM kill, a lost node - each in its turn and once
     * (#11235).
     */
    WorkspaceCreatedMessageFirst.takeOverForStoppedServers(
      (stored: JSONObject): Promise<void> => {
        return WorkspaceNotificationRuleService.postStoredWorkspaceMarkdownNotification(
          stored,
        );
      },
    );

    /*
     * Record, from now on, that OneUptime is receiving: the time between the
     * last such record and this one is time it was not, and no host or
     * monitor is marked down for it (issue #2825).
     */
    InstanceReceivingHeartbeat.start();

    /*
     * Pre-warm the gzipped OpenAPI spec GET /api/openapi/spec serves, AFTER
     * StartupGate.open(), so pods that boot for ingress, and emergency HPA
     * scale-outs, become ready at once.
     *
     * In an image, this reads the spec the image built and puts in this
     * deployment's server URL: about 0.2 s, nearly all of it in Node's
     * thread pool (OpenAPISpecPrebuilt, #12497). From the sources, the
     * spec is built instead, in a thread of its own (OpenAPISpecThread,
     * #12168): seconds of CPU, while the event loop goes on serving.
     *
     * Only on ingress-serving pods that mount the base API. If
     * /api/openapi/spec is hit before the timer fires, it waits for the same
     * read or build.
     */
    if (ReceivesIngressTraffic && isFeatureSetEnabled("base-api")) {
      const openApiPrewarmTimer: ReturnType<typeof setTimeout> = setTimeout(
        () => {
          OpenAPIUtil.getOpenAPISpecResponse().catch((openApiErr: unknown) => {
            logger.error("Failed to pre-warm OpenAPI spec response:", {
              service: "api",
            });
            logger.error(openApiErr, { service: "api" });
          });
        },
        5000,
      );
      openApiPrewarmTimer.unref();
    }
  } catch (err) {
    logger.error("App Init Failed:", { service: "api" });
    logger.error(err, { service: "api" });
    throw err;
  }
};

// Call the initialization function and handle errors
init().catch(async (err: Error) => {
  logger.error(err, { service: "api" });

  /*
   * The failed boot, with its error's first line, for OneUptime Health
   * (#12763): once the cause is fixed, the Processes page still shows why
   * the boots before failed. At most two seconds; it never throws.
   */
  await ProcessRegistry.recordFailedStart({
    role: APP_ROLE_SETTINGS.role,
    error: err,
  });

  logger.error("Exiting node process", { service: "api" });
  process.exit(1);
});
