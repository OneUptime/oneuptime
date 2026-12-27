import ObjectID from "../../ObjectID";
import Dictionary from "../../Dictionary";
// A type only: the catalog stays free of the health rules' code.
import type { CloudResourceReadings } from "../../Cloud/CloudResourceHealth";
import type { RdsConnectionLimitReading } from "../../Cloud/RdsConnectionLimits";
import RecommendationType from "../../Recommendation/RecommendationType";
import { ServiceLanguage } from "../../Service/ServiceLanguage";
import type { RumClientKind } from "../../Rum/RumClientKind";
import type { MessageQueueIdentity } from "../../MessageQueue/MessageQueueIdentity";
import MonitorStep from "../MonitorStep";
import MonitorType from "../MonitorType";

/*
 * The resource types that ship a curated alert-template library. There is
 * exactly one member per `<X>AlertTemplates.ts` module in
 * `Common/Types/Monitor` — adding another template module means adding a
 * member here and an adapter in `MonitorRecommendationCatalog.ts`, and the
 * catalog's own tests fail until both exist.
 *
 * These values are NOT persisted directly, but they ARE written into
 * `RecommendationDismissal.resourceType` (a free-text column) and into every
 * `recommendationId` via `buildRecommendationId`. Renaming a member orphans
 * the dismissals recorded under the old value, exactly as renaming a
 * `RecommendationType` member does.
 *
 * They are free to differ from `MonitorType`, and they do: `DockerSwarm` here
 * vs `"Docker Swarm"` there.
 */
export enum MonitorRecommendationResourceType {
  Kubernetes = "Kubernetes",
  Host = "Host",
  Docker = "Docker",
  DockerSwarm = "DockerSwarm",
  Podman = "Podman",
  Proxmox = "Proxmox",
  OpenStack = "OpenStack",
  VMware = "VMware",
  // An XCP-ng pool (the XcpNgPool model), scoped by its XAPI UUID.
  XcpNg = "XcpNg",
  Ceph = "Ceph",
  /*
   * A storage array (the StorageArray model). Its recommendation set depends
   * on its platform — FlashArray and FlashBlade templates read different
   * metrics — see `MonitorRecommendationContext`.
   */
  StorageArray = "StorageArray",
  IoTDevice = "IoTDevice",
  /*
   * A RUM (browser) application. Its recommendation set gains the session
   * replay storage budget alerts once it records replays — see
   * `MonitorRecommendationContext`.
   */
  RumApplication = "RumApplication",
  /*
   * An APM telemetry service — a backend process reporting OTel traces,
   * metrics and exceptions under a `service.name`. Its recommendation set is
   * not a constant: see `MonitorRecommendationContext`.
   */
  Service = "Service",
  /*
   * A database server (the DatabaseServer model). Its recommendation set
   * depends on its engine and on whether engine metrics have ever arrived —
   * see `MonitorRecommendationContext`. Distinct from `MonitorType.Database`,
   * the probe-based Database Health monitor: these recommendations create
   * ordinary Metrics monitors over the engine's collector-receiver metrics.
   */
  DatabaseServer = "DatabaseServer",
  /*
   * A data store whose tables Data Observability watches (the DataStore
   * model). Its recommendations are Metrics monitors over the store's
   * oneuptime.data.table.* metrics, one monitor per store alerting once per
   * table; the set is a constant.
   */
  DataStore = "DataStore",
  /*
   * A data pipeline (the DataPipeline model): a job that sends OpenLineage
   * events. Its recommendations are Metrics monitors over its runs'
   * oneuptime.data.pipeline.* metrics; the set is a constant.
   */
  DataPipeline = "DataPipeline",
  /*
   * One resource of a connected cloud account (a CloudResource row of kind
   * resource): an EC2 instance, an RDS database, a load balancer, a Lambda
   * function, an Azure VM, a Cloud SQL instance. Its recommendations are
   * Metrics monitors over the key metrics its connection reads
   * (CloudAlertTemplates), and depend on its cloud, its type and the
   * attributes its metrics are stored with - see
   * MonitorRecommendationContext.
   */
  CloudResource = "CloudResource",
  /*
   * One App Platforms app (a CloudApp row): an ECS service, a Cloud Run
   * service, a Container App. Its recommendations watch its own requests -
   * failing, slowing, stopping - read from its spans and its HTTP duration
   * histogram, scoped by its environment's and its own attributes as its
   * Traces tab is (CloudAppAlertTemplates); see MonitorRecommendationContext.
   */
  CloudApp = "CloudApp",
  /*
   * A serverless function (a ServerlessFunction row): a Lambda, a Cloud
   * Function, an Azure Function. Its recommendations count its own failing
   * invocations, read from the spans its faas.name selects
   * (ServerlessAlertTemplates); see MonitorRecommendationContext.
   */
  ServerlessFunction = "ServerlessFunction",
  /*
   * A message queue (a MessageQueue row): a Kafka topic, a RabbitMQ queue,
   * an SQS queue. Its recommendations are Metrics monitors over its
   * broker's health metrics - backlog, consumer lag, oldest message age,
   * dead letters, errors, throttling (MessageQueueAlertTemplates) - offered
   * only for the metrics its broker reports; see MonitorRecommendationContext.
   */
  MessageQueue = "MessageQueue",
  /*
   * A device management connection (a DeviceManagementConnection row: an
   * Esper tenant, #9835). Its recommendations are Metrics monitors over the
   * check-in readings each read of it writes for its devices
   * (ManagedDeviceAlertTemplates), one monitor per connection alerting once
   * per device, by its service; see MonitorRecommendationContext.
   */
  DeviceManagementConnection = "DeviceManagementConnection",
}

/*
 * What is known about ONE resource, for resource types whose recommendation
 * set depends on it.
 *
 * Most resource types answer "what should I monitor here?" from the
 * resource type alone — every Kubernetes cluster gets the same eighteen
 * recommendations. Services do not: the runtime signals worth alerting on for
 * a Java service (heap pressure, GC pause time, thread exhaustion) do not
 * exist on a Go service, and recommending them there produces monitors that
 * silently never fire, which is worse than recommending nothing. Databases
 * are the same by engine: PostgreSQL's receiver and Redis's share no metric
 * name. And a RUM application is only offered its session replay budget
 * alerts once it records replays, because only then are those metrics
 * written for it.
 *
 * Optional everywhere, and every field inside it is optional too, so a caller
 * that knows nothing still gets the subset that is true of every resource of
 * the type — the language-agnostic recommendations for a service, none for a
 * database, and no budget alerts for a RUM application — rather than a guess.
 */
export interface MonitorRecommendationContext {
  /*
   * A device management connection's service (its `provider`: "esper"...),
   * which picks its templates (getManagedDeviceAlertTemplatesFor): each
   * service's devices check in on a schedule of their own, so each is told
   * of after a silence of its own (#9837). `null` / `undefined` is Esper,
   * as every connection was before.
   */
  deviceManagementProvider?: string | null | undefined;
  /*
   * How often the connection is read, in minutes (its config's
   * readIntervalInMinutes): Connection Stopped Reading waits three of them
   * (#10006). `null` / `undefined` is the default interval. A monitor made
   * before the interval changed keeps the wait it was made with, and is
   * still the recommendation (getEquivalentMonitorSteps).
   */
  deviceManagementReadIntervalInMinutes?: number | null | undefined;
  /*
   * The services a cloud has reported, by what Keystone's catalog calls them. A template about a
   * service a cloud may not run is offered only to a cloud reporting it. Not known is the same as
   * not reporting it: an alert that could never fire is worse than one a moment late.
   */
  openStackServices?: ReadonlyArray<string> | null | undefined;
  /*
   * The service's detected runtime. `null` and `undefined` mean the same
   * thing here — nothing identified the runtime — and both are accepted
   * because `detectServiceLanguage` returns `null` while an absent field is
   * `undefined`, and forcing every call site to normalize one into the other
   * is how a `null` ends up narrowing to some default language by accident.
   */
  serviceLanguage?: ServiceLanguage | null | undefined;
  /*
   * A database's engine — its `dbSystem`, a semconv `db.system.name` value
   * such as "postgresql" or "redis". It selects the templates of the
   * collector receivers that monitor that engine (so MariaDB gets MySQL's,
   * see `getDatabaseAlertTemplates`). Every database template reads one
   * receiver's metric names, so without an engine nothing applies — unlike a
   * service, a database has no engine-agnostic subset.
   */
  databaseEngine?: string | null | undefined;
  /*
   * Whether the database's engine metrics (a collector database receiver or
   * the Database Agent) have ever arrived. `false` withholds every database
   * recommendation: on a database seen only through its clients' spans or
   * as a container, each would be a monitor over metrics nobody sends — and
   * the "engine metrics stopped" one would fire the moment it was created.
   * `null` / `undefined` mean "not known" and withhold nothing.
   */
  databaseEngineMetricsReported?: boolean | null | undefined;
  /*
   * A RUM application's `isSessionReplayEnabled`: the first of the three
   * facts that decide whether it is offered its session replay storage budget
   * alerts (see `getRumAlertTemplates`). The budget sweep only writes those
   * metrics for an application that has session replay on AND has recorded,
   * and the monthly ones only while it has a monthly budget; a monitor over a
   * series nobody writes never fires.
   *
   * Unlike `databaseEngineMetricsReported`, `null` / `undefined` in all three
   * mean "not known" and WITHHOLD: these alerts are an addition to a set that
   * is complete without them, so a page that knows nothing shows exactly what
   * it showed before they existed.
   */
  sessionReplayEnabled?: boolean | null | undefined;
  /*
   * Whether a replay was ever accepted for the application (its
   * `sessionReplayLastChunkReceivedAt` is set). The switch alone says
   * nothing: it is on by default, on every RUM application.
   */
  sessionReplayHasRecorded?: boolean | null | undefined;
  /*
   * Its `sessionReplayMonthlyBudgetInGB` (GiB, like every replay "GB"). Only
   * a finite number above 0 is a budget; 0, blank and anything else is none.
   */
  sessionReplayMonthlyBudgetInGB?: number | null | undefined;
  /*
   * A RUM application's kind, browser or mobile, as ingest records it in
   * `clientType` (Rum/RumClientKind). It decides between the Web Vitals and
   * the mobile app templates (crashes, ANRs, cold starts, frozen frames, an
   * app gone quiet): a monitor over a signal its SDK never sends would never
   * fire (#9589). `null` / `undefined` (nothing has arrived yet) is offered
   * the browser set, as every application was before mobile apps had one.
   */
  rumClientKind?: RumClientKind | null | undefined;
  /*
   * Its own signals that are switched on, from its
   * `sessionReplayFrustrationSignals` (issue #6518): each is offered as an
   * alert of its own once the application records (see
   * `getRumAlertTemplates`). Absent, none are.
   */
  customSignals?:
    | ReadonlyArray<{ id: string; name: string }>
    | null
    | undefined;
  /*
   * A storage array's platform — its `storageSystem`, a StorageSystem value
   * such as "purestorage.flasharray". It selects the templates whose metrics
   * that platform exports (`getStorageArrayAlertTemplatesForSystem`): a
   * FlashBlade never sends a FlashArray's series, so a FlashArray template
   * on it would never fire. Like a database's engine there is no platform-agnostic
   * subset, so `null` / `undefined` (not reported yet) and a platform
   * OneUptime ships no templates for are offered nothing.
   */
  storageSystem?: string | null | undefined;
  /*
   * A Kubernetes cluster's platform: its `provider`, which ingest reads off
   * the cluster's telemetry ("OpenShift", "EKS", ...). Every cluster is
   * offered the Kubernetes recommendations; an OpenShift cluster is offered
   * the OpenShift ones too (OpenShiftAlertTemplates), which read records only
   * the agent's openshift preset sends. `null` / `undefined` (not reported
   * yet) and any other platform withhold them: on those, each would be a
   * monitor over logs nobody sends.
   */
  kubernetesProvider?: string | null | undefined;
  /*
   * Whether some node of a Kubernetes cluster keeps its container images on
   * a disk of its own, as ingest stores it on the node's row (a reading of
   * its image filesystem, latestImageFsCapacityBytes, only when one scrape
   * shows it is not the root filesystem). Only then is Node Image Disk Almost
   * Full recommended (#10056): on a node that keeps its images on its root
   * filesystem, as most nodes do, it reads that root filesystem, which High
   * Node Disk Usage already watches, so a cluster of such nodes would get two
   * alerts for one full disk. Anything but true leaves it out of the
   * recommendations; the template picker offers it to every cluster.
   */
  kubernetesHasSeparateImageDisk?: boolean | null | undefined;
  /*
   * A host's OS type as the Host keeps it (HostOperatingSystem): `android`
   * for a device the Android agent reports. An Android device is offered
   * the templates only a device has (unplugged, low battery, overheating,
   * restart loop, storage nearly full) and the server ones it answers, and
   * not those reading what it never sends (swap, inodes, load, processes,
   * systemd units), which would never fire (#9802). A server is offered
   * those its system answers: a stopped service on `windows`, a failed unit
   * on `linux` (#14350). Without a value a host is offered every server one.
   */
  hostOsType?: string | null | undefined;
  /*
   * Whether the host has reported CPU use (its `latestCpuPercent`). Most
   * Android devices cannot (Android 8 and later keep it from apps), so an
   * Android device is offered a CPU template only once it has reported one.
   */
  hostReportsCpu?: boolean | null | undefined;
  /*
   * Whether the host is a bare-metal server collected out-of-band via
   * Redfish BMC (`collectionProtocol === HostCollectionProtocol.Redfish`).
   * Offered hardware BMC alerts (PSU, drive, thermal, power state) instead of
   * OS-level server alerts it never emits.
   */
  hostIsBareMetalBmc?: boolean | null | undefined;
  /*
   * Whether a probe collects this cloud. Some series only a native read of an API sends, and on an
   * agent's cloud a template over one would never fire. Anything but true withholds them.
   */
  openStackIsCollectedByProbe?: boolean | null | undefined;
  /*
   * Whether this cloud's checks from outside are on. What they report is sent by nothing else, so
   * an alert on one would never fire with it off. Anything but true withholds them.
   */
  openStackIsApiCheckOn?: boolean | null | undefined;
  openStackIsLifecycleCheckOn?: boolean | null | undefined;
  /*
   * A cloud resource's cloud and type (CloudResource.cloudProvider and
   * cloudResourceType: "aws", "AWS::RDS::DBInstance"). They pick its
   * templates (getCloudAlertTemplatesFor); without them nothing applies -
   * like a database without an engine, a cloud resource has no
   * type-agnostic subset.
   */
  cloudProvider?: string | null | undefined;
  cloudResourceType?: string | null | undefined;
  /*
   * The stored attributes that select its metrics
   * (CloudResource.telemetryAttributes), which every query is filtered on.
   * Recorded with its first metric: until then nothing is offered, since a
   * monitor filtered on nothing would read every resource's metric.
   */
  cloudTelemetryAttributes?: Dictionary<string> | null | undefined;
  /*
   * Its readings (CloudResource.cloudReadings): the names its Azure metrics
   * are stored under, which end with an aggregation only the read knows.
   */
  cloudReadings?: CloudResourceReadings | null | undefined;
  /*
   * Whether a cloud connection reads it (CloudResource.cloudConnectionId):
   * its Azure templates then wait for readings that name their metrics
   * (getCloudAlertTemplatesFor).
   */
  cloudReadByConnection?: boolean | null | undefined;
  /*
   * An RDS instance's allocated storage in GiB, from its inventory
   * (cloudProperties.AllocatedStorage): its free-storage template is a
   * share of it, and waits for it.
   */
  cloudAllocatedStorageGiB?: number | null | undefined;
  /*
   * An RDS instance's connection limit, from its inventory's class, engine
   * and parameter group (readRdsConnectionLimit) - or why it is not known.
   * Its connections template is a share of it, and waits for it; the
   * resource's page says why it waits, and that a parameter group of the
   * team's own may set another. Absent for every other resource.
   */
  cloudConnectionLimit?: RdsConnectionLimitReading | null | undefined;
  /*
   * Its name (CloudResource.name): what a first command names it by where
   * its attributes do not - a Compute Engine VM's, which gcloud takes,
   * where its metrics name it by its numeric id (CloudAlertTemplateArgs.
   * resourceName).
   */
  cloudResourceName?: string | null | undefined;
  /*
   * How often its connection reads it, and the metrics of it its account's
   * stream writes instead (CloudAlertTemplates.getCloudAlertStreamedMetrics):
   * each monitor's window follows them (getCloudAlertWindow, #10028). Not
   * known: the windows its cloud's default interval reads.
   */
  cloudReadIntervalInMinutes?: number | null | undefined;
  cloudStreamedMetrics?: Array<string> | null | undefined;
  /*
   * An App Platforms app's telemetry filter: its environment's
   * resource.cloud.* attributes and its own resource.* attributes, as its
   * Traces tab reads its spans. Without its own attributes nothing is
   * offered: a monitor of the environment alone would read every app in it.
   */
  cloudAppTelemetryFilters?: Dictionary<string> | null | undefined;
  /*
   * The CloudResource row of the app's environment: what each monitor made
   * for the app is linked to, so its incidents and alerts list there.
   */
  cloudAppEnvironmentId?: string | null | undefined;
  /*
   * A serverless function's telemetry filter: its faas.name, as its Traces
   * tab reads its spans (getServerlessFunctionTelemetryFilters). Without
   * it nothing is offered: a monitor filtered on nothing would read every
   * function.
   */
  serverlessFunctionTelemetryFilters?: Dictionary<string> | null | undefined;
  /*
   * A queue's broker metrics as they arrived: for each catalog entry's id
   * (getMessageQueueMetricId), the stored attributes of every series of it
   * under the queue's key. A template is offered only when its metric has a
   * series that resolves to the queue (getMessageQueueAlertTemplatesFor),
   * and its monitor filters on exactly those series' values. Not known is
   * the same as none: an alert over a metric nobody sends never fires.
   */
  messageQueueObservedSeries?:
    | Readonly<Record<string, ReadonlyArray<Readonly<Record<string, unknown>>>>>
    | null
    | undefined;
  // The queue its series must resolve to (its parsed queueIdentifier).
  messageQueueIdentity?: MessageQueueIdentity | null | undefined;
}

/*
 * Every template module declares its own
 * `<X>AlertTemplateSeverity = "Critical" | "Warning"` union. They are
 * identical, so the registry uses one shared type rather than a union of
 * ten structurally-equal unions.
 */
export type MonitorRecommendationSeverity = "Critical" | "Warning";

/*
 * The `<X>AlertTemplateArgs` interfaces are field-for-field identical
 * except for the name of the resource-identifier field:
 *
 *   clusterIdentifier -> Kubernetes, DockerSwarm, Proxmox, Ceph
 *   cloudIdentifier   -> OpenStack
 *   vcenterIdentifier -> VMware
 *   poolIdentifier    -> XCP-ng
 *   hostIdentifier    -> Host, Docker, Podman
 *   fleetIdentifier   -> IoTDevice
 *   arrayIdentifier   -> Storage array
 *   rumApplicationId  -> RUM application
 *   serviceId         -> APM service
 *   databaseServerId  -> Database server
 *   cloudResourceId   -> Cloud resource
 *   cloudAppId        -> App Platforms app
 *
 * The registry normalizes that single difference into `resourceIdentifier`
 * and each catalog adapter renames it back on the way into the module's own
 * `getMonitorStep`. Nothing else about the args differs, which is why this
 * one interface can drive all ten.
 */
export interface MonitorRecommendationArgs {
  resourceIdentifier: string;
  onlineMonitorStatusId: ObjectID;
  offlineMonitorStatusId: ObjectID;
  defaultIncidentSeverityId: ObjectID;
  defaultAlertSeverityId: ObjectID;
  monitorName: string;
}

/*
 * A single recommendable monitor, normalized across all template
 * modules.
 *
 * `templateId` is the id the owning module uses (e.g. `k8s-hpa-at-max-replicas`)
 * and is only unique WITHIN that module. `recommendationId` is the
 * registry-wide key — see `buildRecommendationId` — and is what UI selection
 * state and the created-monitor diff are keyed on.
 */
export interface MonitorRecommendation {
  recommendationId: string;
  /*
   * Always `RecommendationType.Monitor` for everything in this catalog. It is
   * carried on the record rather than hardcoded at the call sites so that the
   * dismissal write, the count query and the page shell — all of which are
   * kind-agnostic — read it off the recommendation instead of assuming.
   */
  recommendationType: RecommendationType;
  resourceType: MonitorRecommendationResourceType;
  monitorType: MonitorType;
  templateId: string;
  name: string;
  /*
   * One plain sentence: when the monitor fires, without metric names. The
   * card shows it in place of `description`, which stays one press away.
   * Infrastructure catalogs write one for every template; the others do not
   * yet, and their cards show the description as before.
   */
  summary?: string | undefined;
  description: string;
  category: string;
  severity: MonitorRecommendationSeverity;
  getMonitorStep: (args: MonitorRecommendationArgs) => MonitorStep;
  /*
   * The other steps a monitor made from it may have and still be it, which
   * count as created as its own step does: a cloud template's at each
   * window its connection's read interval may have given it, for a monitor
   * made before the interval changed (CloudAlertTemplates, #10028). Absent:
   * its own step alone.
   */
  getEquivalentMonitorSteps?:
    | ((args: MonitorRecommendationArgs) => Array<MonitorStep>)
    | undefined;
  /*
   * How often the created monitor is evaluated, as a 5-field cron
   * (Monitor.monitoringInterval), when the template says: a cloud resource's
   * every five minutes, as often as its points can change
   * (CloudAlertTemplates). Absent: the monitor's default, every minute.
   */
  monitoringInterval?: string | undefined;
}

/*
 * Registry-wide unique id for a recommendation.
 *
 * Every template module happens to self-prefix its ids today (`host-high-cpu`,
 * `docker-high-cpu`, `podman-high-cpu`), so every shipped template id is in
 * fact globally unique right now. That is a convention across ten
 * independently maintained files, not a contract — each module only guarantees uniqueness
 * WITHIN itself. Prefixing here makes the registry correct regardless: without
 * it, the day two modules pick the same id, selecting one card in the UI would
 * silently also select the other. `MonitorRecommendationCatalog.test.ts` keeps
 * a canary on the current global uniqueness so the drift is at least visible.
 */
export function buildRecommendationId(
  resourceType: MonitorRecommendationResourceType,
  templateId: string,
): string {
  return `${resourceType}:${templateId}`;
}

/*
 * What a created monitor should open when its condition is met.
 *
 * Every shipped template sets BOTH `createIncidents: true` and
 * `createAlerts: true` on its unhealthy criteria, so today one threshold
 * breach opens an incident AND an alert describing the same thing — two
 * records, two notification fan-outs, two things to resolve. That is almost
 * never what anyone wants, and there is no way to say so from the
 * recommendations page. This is that choice.
 *
 * The distinction the product draws (see the monitor criteria form's own
 * tooltips): an alert notifies the team; an incident notifies the team AND
 * shows on the status page.
 */
export enum MonitorRecommendationNotificationMode {
  Alert = "Alert",
  Incident = "Incident",
  Both = "Both",
}

/*
 * A project severity to use for each recommendation severity.
 *
 * Recommendation severities are a fixed two-member vocabulary the templates
 * declare (`Critical` / `Warning`); project incident and alert severities are
 * user-defined rows with an `order`. This maps one onto the other, and it is
 * the fix for a real mis-signal: `MonitorRecommendationArgs` carries a single
 * `defaultIncidentSeverityId`, which the UI fills with the project's
 * FIRST severity, so a Warning-severity recommendation like "Deployment
 * Replica Mismatch" opened a Critical Incident exactly like "Node Not Ready"
 * did. Everything paged at the same level and the severity column stopped
 * meaning anything.
 *
 * Both members are optional so a partially-configured project (one severity
 * only) still produces a usable mapping — see
 * `MonitorRecommendationSeverityMapper.getDefaultSeverityMapping`.
 */
export type MonitorRecommendationSeverityMap = {
  [key in MonitorRecommendationSeverity]?: ObjectID | undefined;
};

/*
 * What the user chose in the create form, applied to every criteria instance
 * of every monitor being created.
 *
 * `onCallPolicyIds` is the field that fixes the long-standing gap where every
 * shipped template hardcodes `onCallPolicyIds: []` — a template-created
 * monitor could fire an incident that paged nobody. See
 * `MonitorRecommendationUtil.applyNotificationSettingsToMonitorStep`.
 */
export interface MonitorRecommendationNotificationSettings {
  /*
   * Undefined means "leave the templates alone", which is both-incident-and-
   * alert. Kept as a distinct state from an explicit `Both` so that callers
   * that never learned about this field (older tests, any future programmatic
   * caller) keep their previous behaviour rather than silently acquiring a
   * default someone else picked.
   */
  notificationMode?: MonitorRecommendationNotificationMode | undefined;
  onCallPolicyIds?: Array<ObjectID> | undefined;
  ownerTeamIds?: Array<ObjectID> | undefined;
  ownerUserIds?: Array<ObjectID> | undefined;
  labelIds?: Array<ObjectID> | undefined;
  /*
   * Severity per recommendation severity. Takes precedence over the template's
   * own choice. A missing entry for a given severity leaves that
   * recommendation on whatever the template picked.
   */
  incidentSeverityIdBySeverity?: MonitorRecommendationSeverityMap | undefined;
  alertSeverityIdBySeverity?: MonitorRecommendationSeverityMap | undefined;
}
