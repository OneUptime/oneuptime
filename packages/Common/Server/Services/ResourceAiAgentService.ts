import AutoRemediationRuleEngineService from "./AutoRemediationRuleEngineService";
import CephClusterFeedService from "./CephClusterFeedService";
import CephClusterService from "./CephClusterService";
import CloudAccountService from "./CloudAccountService";
import DatabaseServerFeedService from "./DatabaseServerFeedService";
import DatabaseServerService from "./DatabaseServerService";
import DatabaseService from "./DatabaseService";
import DockerHostFeedService from "./DockerHostFeedService";
import DockerHostService from "./DockerHostService";
import DockerSwarmClusterFeedService from "./DockerSwarmClusterFeedService";
import DockerSwarmClusterService from "./DockerSwarmClusterService";
import HostFeedService from "./HostFeedService";
import HostService from "./HostService";
import PodmanHostFeedService from "./PodmanHostFeedService";
import PodmanHostService from "./PodmanHostService";
import OpenStackCloudFeedService from "./OpenStackCloudFeedService";
import OpenStackCloudService from "./OpenStackCloudService";
import ProxmoxClusterFeedService from "./ProxmoxClusterFeedService";
import ProxmoxClusterService from "./ProxmoxClusterService";
import TelemetryIngestionKeyService from "./TelemetryIngestionKeyService";
import UserService from "./UserService";
import VMwareVCenterFeedService from "./VMwareVCenterFeedService";
import VMwareVCenterService from "./VMwareVCenterService";
import XcpNgPoolFeedService from "./XcpNgPoolFeedService";
import XcpNgPoolService from "./XcpNgPoolService";
import { CephClusterFeedEventType } from "../../Models/DatabaseModels/CephClusterFeed";
import DatabaseBaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseServer from "../../Models/DatabaseModels/DatabaseServer";
import CloudAccount from "../../Models/DatabaseModels/CloudAccount";
import { DatabaseServerFeedEventType } from "../../Models/DatabaseModels/DatabaseServerFeed";
import { DockerHostFeedEventType } from "../../Models/DatabaseModels/DockerHostFeed";
import { DockerSwarmClusterFeedEventType } from "../../Models/DatabaseModels/DockerSwarmClusterFeed";
import { HostFeedEventType } from "../../Models/DatabaseModels/HostFeed";
import { PodmanHostFeedEventType } from "../../Models/DatabaseModels/PodmanHostFeed";
import { OpenStackCloudFeedEventType } from "../../Models/DatabaseModels/OpenStackCloudFeed";
import { ProxmoxClusterFeedEventType } from "../../Models/DatabaseModels/ProxmoxClusterFeed";
import Model from "../../Models/DatabaseModels/ResourceAiAgent";
import TelemetryIngestionKey from "../../Models/DatabaseModels/TelemetryIngestionKey";
import { VMwareVCenterFeedEventType } from "../../Models/DatabaseModels/VMwareVCenterFeed";
import { XcpNgPoolFeedEventType } from "../../Models/DatabaseModels/XcpNgPoolFeed";
import { XcpNgTelemetryUtil } from "../../Types/XcpNg/XcpNgTelemetry";
import CloudAccountFeedService from "./CloudAccountFeedService";
import { getResourceSentenceName } from "../../Types/AI/ResourceAiAccessPermissions";
import { CloudAccountFeedEventType } from "../../Models/DatabaseModels/CloudAccountFeed";
import QueryHelper from "../Types/Database/QueryHelper";
import Select from "../Types/Database/Select";
import logger from "../Utils/Logger";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import Redis, { ClientType } from "../Infrastructure/Redis";
import { OnDelete, OnUpdate } from "../Types/Database/Hooks";
import { Amber500, Blue500, Green500 } from "../../Types/BrandColors";
import Color from "../../Types/Color";
import ColumnLength from "../../Types/Database/ColumnLength";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import {
  DatabaseEndpoint,
  formatDatabaseEndpoint,
} from "../../Types/DatabaseServer/DatabaseEndpoint";
import DatabaseServerDiscoverySource from "../../Types/DatabaseServer/DatabaseServerDiscoverySource";
import {
  DATABASE_AGENT_ATTRIBUTE,
  resolveDatabaseFromResourceAttributes,
} from "../../Types/DatabaseServer/DatabaseTelemetryResolver";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import ForbiddenException from "../../Types/Exception/ForbiddenException";
import NotAuthenticatedException from "../../Types/Exception/NotAuthenticatedException";
import {
  CLOUD_AI_AGENT_INGESTION_KEY_REFUSED_MESSAGE,
  CLOUD_AI_AGENT_KEY_REFUSED_MESSAGE,
  CloudAiAgentKeyMatch,
  CloudAiAgentKeyTaken,
  CloudAiAgentKeys,
  isOwnCloudAiAgentKeyRequired,
} from "../../Types/CloudConnection/CloudAiAgentKey";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import AiAgentResetAuditLog from "../Utils/AI/ResourceAccess/AiAgentResetAuditLog";
import AiResourceType, {
  AI_RESOURCE_TYPE_INFO,
  ALL_AI_RESOURCE_TYPES,
  AiResourceTypeInfo,
  isAiResourceType,
  isCloudAiResourceType,
  doFixesNeedASecondOptIn,
  isReadOnlyAiResourceType,
  parseAiResourceType,
} from "../../Types/ResourceAiAgent/AiResourceType";
import {
  CloudCatalogProvider,
  getCloudCatalogProvider,
} from "../../Utils/AiRemediation/Resource/CloudOperationCatalog";
import { CloudProvider } from "../../Types/Cloud/CloudPlatform";
import {
  MAX_POSTURE_STRING_LENGTH,
  RESOURCE_AI_AGENT_ALIVE_WINDOW_IN_MINUTES,
  RESOURCE_AI_AGENT_RESOURCE_NAME_ENV,
  RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV,
  RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS,
  RESOURCE_AI_ALLOW_WRITES_ENV,
  ResourceAiAgentConnectionStatus,
  ResourceAiAgentPosture,
  ResourceAiAgentRegistrationRefusalReason,
  ResourceAiAgentSummary,
  ResourceAiRemediationMode,
  parseResourceAiAgentPosture,
  parseResourceAiRemediationMode,
} from "../../Types/ResourceAiAgent/ResourceAiAccess";
import {
  AGENT_AI_FIXES_LABELS,
  AI_FIXES_ENV,
  AI_INVESTIGATION_ENV,
  AgentAiSettings,
  AgentAiSettingsSource,
  getAgentAiSettingsSource,
  isAgentAiSettingsSourceAgent,
  isSameAgentAiSettings,
} from "../../Types/AI/AgentAiSettings";
import { AutoRemediationDecisionLane } from "../../Types/AutoRemediation/AutoRemediationDecision";
import crypto from "crypto";
import FeedMarkdown, {
  mdText,
  MarkdownText,
} from "../../Utils/Markdown/FeedMarkdown";

/*
 * Every column of a ResourceAiAgent row a reader may need — everything
 * except keyHash. The key hash is read only by the agent authentication
 * path (and registration), which select it explicitly; nothing that builds
 * a status, a list or a response ever loads it, so it cannot leak into one
 * by accident.
 */
export const RESOURCE_AI_AGENT_SELECT_WITHOUT_KEY: Select<Model> = {
  _id: true,
  createdAt: true,
  updatedAt: true,
  projectId: true,
  resourceType: true,
  resourceId: true,
  resourceIdentifier: true,
  agentVersion: true,
  posture: true,
  lastAliveAt: true,
  connectionStatus: true,
  lastRegisteredAt: true,
  registeredWithIngestionKeyId: true,
  lastRefusedRegistrationAt: true,
  lastRefusedRegistrationReason: true,
};

// 32 random bytes, hex: 64 characters, 256 bits.
const AGENT_KEY_BYTES: number = 32;

// What a stored key hash looks like: sha256, hex.
const SHA256_HEX_PATTERN: RegExp = /^[0-9a-f]{64}$/i;

const UUID_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/*
 * The subset of a row isOnline / getAgentSummary read. Dates may arrive as
 * Date objects (a hydrated model) or ISO strings (a JSON payload).
 */
export interface ResourceAiAgentPresenceRow {
  connectionStatus?: string | null | undefined;
  lastAliveAt?: Date | string | null | undefined;
}

/*
 * The subset of a row getUnansweredRefusalSince reads: the presence, and
 * the last registration refused this row's place.
 */
export interface ResourceAiAgentRefusalRow extends ResourceAiAgentPresenceRow {
  lastRefusedRegistrationAt?: Date | string | null | undefined;
  lastRefusedRegistrationReason?: string | null | undefined;
}

type DateLike = Date | string | null | undefined;

function toDate(value: DateLike): Date | null {
  if (!value) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);

  return Number.isNaN(date.getTime()) ? null : date;
}

function toIsoString(value: DateLike): string | null {
  const date: Date | null = toDate(value);

  return date ? OneUptimeDate.toString(date) : null;
}

/*
 * Ceiling on agent rows one project may hold, and on how many new ones may
 * be created per hour. Registration is authenticated by the project's
 * telemetry ingestion key — a credential every collector and CI job holds —
 * and every distinct resource identity creates a row that is handed
 * commands, so the rows are bounded like anything else an ingestion key can
 * create. The same numbers as the Kubernetes AI agent's: a fleet-wide
 * install that trips the hourly one is only delayed, the agent keeps
 * retrying.
 */
export const MAX_RESOURCE_AI_AGENTS_PER_PROJECT: number = 250;
export const MAX_NEW_RESOURCE_AI_AGENTS_PER_PROJECT_PER_HOUR: number = 30;

/*
 * An agent row not heard from in this long is removed when the project's
 * cap would otherwise refuse a new agent. Unlike a Kubernetes cluster, a
 * Docker, Podman or Linux host runs one agent per machine, and machines
 * come and go (an autoscaled fleet names every instance anew) while their
 * resources, and so their agent rows, stay: without this, 250 machines
 * that ever registered would lock every later one out for good. The rows
 * still never pass the cap, and a row holds only the agent's connection
 * (the resource keeps its AI settings); an agent that comes back simply
 * registers again.
 */
export const RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS: number = 7;

/*
 * How long an agent that still counts as online may leave a refused
 * registration unanswered before the next registration takes its place
 * (see RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS). The refusal tells
 * the refused agent to try again when that time is up, not sooner: until
 * then the answer cannot change.
 */
export const RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_MS: number =
  RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS * 1000;

/*
 * The longest identity registration accepts for a resource found by its
 * name or host identifier: those columns are ShortText, so a longer
 * identity could never become a resource row.
 */
export const MAX_RESOURCE_AI_AGENT_IDENTIFIER_LENGTH: number =
  ColumnLength.ShortText;

/*
 * A database registers by its endpoint ("<system>|<host>[:<port>]", a host
 * name may be 253 characters) or its id, never by a ShortText name, so its
 * limit is the posture's: the identity is stored in the posture too.
 */
export const MAX_DATABASE_AI_AGENT_IDENTIFIER_LENGTH: number =
  MAX_POSTURE_STRING_LENGTH;

/*
 * How often, per agent and per server process, a heartbeat checks that the
 * agent's resource still exists. The resource has no foreign key to the
 * agent row (ResourceAiAgent.resourceId is polymorphic), so a deleted
 * resource leaves its agent heartbeating a row nothing can reach — and a
 * collector that re-creates the resource under a new id would show "no
 * agent connected" forever. A gone resource retires the agent row, and the
 * agent's next registration attaches it to whatever row its identity
 * resolves to now.
 */
export const RESOURCE_AI_AGENT_RESOURCE_CHECK_INTERVAL_MS: number =
  5 * 60 * 1000;
const MAX_RESOURCE_CHECKS_REMEMBERED: number = 10_000;

/*
 * A 403 from POST /resource-ai-agent-ingest/register that says WHICH
 * refusal it is, so the agent can tell a wait that clears on its own (the
 * transient reason, which also carries retryAfterSeconds) from one that
 * needs an operator. The ingress sends { message, reason,
 * retryAfterSeconds? } and a Retry-After header for the transient one.
 */
export class ResourceAiAgentRegistrationRefusedException extends ForbiddenException {
  public readonly reason: ResourceAiAgentRegistrationRefusalReason;
  // Set only for a refusal that clears on its own: when to try again.
  public readonly retryAfterSeconds: number | undefined;

  public constructor(data: {
    message: string;
    reason: ResourceAiAgentRegistrationRefusalReason;
    retryAfterSeconds?: number | undefined;
  }) {
    super(data.message);
    this.reason = data.reason;
    this.retryAfterSeconds = data.retryAfterSeconds;
  }
}

/*
 * How a registration came to hold the resource's agent key.
 *
 * created:     the resource had no agent row; this registration created it.
 * continuity:  it presented the row's current key — the same agent.
 * reset:       an admin reset the agent (no key is valid), so the first
 *              registration after that takes the row.
 * signed_off:  the previous instance signed off (/disconnect), as a
 *              container does on a clean shutdown.
 * offline:     the previous instance stopped heartbeating.
 * unresponsive: the previous instance still counted as online, but it sent
 *              nothing for RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS
 *              after another registration was refused its place: a
 *              container removed with rm -f, killed or crashed.
 *
 * Only "continuity" is proof. The rest are what a restarted container looks
 * like — and also what anyone holding the ingestion key looks like, which
 * is why none of them can take a row whose agent is online and answering.
 */
export type ResourceAiAgentRegistrationAdmission =
  | "created"
  | "continuity"
  | "reset"
  | "signed_off"
  | "offline"
  | "unresponsive";

/*
 * A Cloud AI agent that registered with its cloud account's own key
 * (Types/CloudConnection/CloudAiAgentKey) rather than the project's
 * telemetry ingestion key: which account's key it was, and which of the
 * account's keys (the agent's own, or one made for a setup command that has
 * not connected yet).
 */
export interface ResourceAiAgentRegistrationKey {
  cloudAccountId: ObjectID;
  // The SHA-256 of the key presented.
  keyHash: string;
  match: CloudAiAgentKeyMatch;
}

/*
 * How a Cloud AI agent's registration came in, for what is kept of a
 * refused one: with its account's own key, or the project's ingestion key.
 */
interface CloudRegistrationContext {
  isOwnKey: boolean;
  agentVersion?: string | undefined;
}

export interface ResourceAiAgentRegistrationResult {
  agentId: ObjectID;
  // The new agent key. Returned once, here; only its hash is stored.
  agentKey: string;
  resourceType: AiResourceType;
  resourceId: ObjectID;
  // The resource's name in OneUptime (its row's name, else its identity).
  resourceName: string;
  admission: ResourceAiAgentRegistrationAdmission;
}

/*
 * What the agent's reported settings changed on its resource: where the
 * settings are set (see AgentAiSettingsSource), and each setting that
 * moved, from and to. Nothing moved when neither is set.
 */
export interface ResourceAiAgentSettingsApplied {
  source: AgentAiSettingsSource;
  investigation?: { from: boolean; to: boolean } | undefined;
  remediationMode?:
    | {
        from: ResourceAiRemediationMode;
        to: ResourceAiRemediationMode;
      }
    | undefined;
}

/*
 * What the server changed on the resource when it applied the agent's
 * first-connection defaults. Empty when nothing needed changing.
 */
export interface ResourceAiAgentDefaultsApplied {
  turnedOnInvestigation: boolean;
  remediationMode?: ResourceAiRemediationMode | undefined;
}

/*
 * The resource row an agent serves, as registration, the heartbeat and the
 * defaults read it: its identity and its AI settings, read as root from the
 * table its type names.
 */
export interface ResourceAiAgentResource {
  resourceType: AiResourceType;
  id: ObjectID;
  projectId: ObjectID;
  // The row's name, else the identity the agent registered with.
  name: string;
  isAiInvestigationEnabled?: boolean | undefined;
  aiRemediationMode?: string | undefined;
  aiAccessConfiguredAt?: Date | string | null | undefined;
}

// A feed item on the resource's own feed.
export interface ResourceAiAgentFeedItem {
  resourceId: ObjectID;
  projectId: ObjectID;
  feedInfoInMarkdown: string;
  moreInformationInMarkdown?: string | undefined;
  displayColor: Color;
  userId?: ObjectID | undefined;
}

/*
 * How the server reaches one resource type: its model's service (reads and
 * the first-connection defaults, always as root), how the collector's
 * identity finds or creates its row, and its feed. Every service is looked
 * up when used, never when this module loads: Common's services import
 * each other in cycles, and an entry read too early would be undefined.
 */
export interface ResourceAiAgentResourceBinding {
  resourceType: AiResourceType;
  getService: () => DatabaseService<DatabaseBaseModel>;
  /*
   * The row the collector's identity (a host identifier or a name) names,
   * created when OneUptime has not seen it yet. Null for DatabaseServer,
   * which is resolved by id or endpoint instead. `fresh` skips any
   * in-process memo of the answer (HostService keeps one), for a caller
   * that found the memoed row deleted.
   */
  findOrCreateByIdentity:
    | ((data: {
        projectId: ObjectID;
        identifier: string;
        fresh?: boolean | undefined;
      }) => Promise<DatabaseBaseModel>)
    | null;
  // Never throws: every resource feed service swallows its own errors.
  writeFeedItem: (item: ResourceAiAgentFeedItem) => Promise<void>;
}

// The AI columns every resource model carries, as a read row holds them.
interface ResourceAiColumns {
  _id?: string | undefined;
  projectId?: ObjectID | undefined;
  name?: string | undefined;
  isAiInvestigationEnabled?: boolean | undefined;
  aiRemediationMode?: string | undefined;
  aiAccessConfiguredAt?: Date | undefined;
}

// What registration, the heartbeat and the defaults read off a resource row.
export const RESOURCE_AI_AGENT_RESOURCE_SELECT: JSONObject = {
  _id: true,
  projectId: true,
  name: true,
  isAiInvestigationEnabled: true,
  aiRemediationMode: true,
  aiAccessConfiguredAt: true,
};

function asService<TModel extends DatabaseBaseModel>(
  service: DatabaseService<TModel>,
): DatabaseService<DatabaseBaseModel> {
  return service as unknown as DatabaseService<DatabaseBaseModel>;
}

/*
 * The binding of one resource type (see ResourceAiAgentResourceBinding).
 * Total over AiResourceType: adding a type without a binding fails to
 * compile.
 */
export function getResourceAiAgentResourceBinding(
  resourceType: AiResourceType,
): ResourceAiAgentResourceBinding {
  switch (resourceType) {
    case AiResourceType.DockerHost:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(DockerHostService);
        },
        findOrCreateByIdentity: async (data: {
          projectId: ObjectID;
          identifier: string;
        }): Promise<DatabaseBaseModel> => {
          return await DockerHostService.findOrCreateByHostIdentifier({
            projectId: data.projectId,
            hostIdentifier: data.identifier,
          });
        },
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await DockerHostFeedService.createDockerHostFeedItem({
            dockerHostId: item.resourceId,
            projectId: item.projectId,
            dockerHostFeedEventType: DockerHostFeedEventType.DockerHostUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    case AiResourceType.PodmanHost:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(PodmanHostService);
        },
        findOrCreateByIdentity: async (data: {
          projectId: ObjectID;
          identifier: string;
        }): Promise<DatabaseBaseModel> => {
          return await PodmanHostService.findOrCreateByHostIdentifier({
            projectId: data.projectId,
            hostIdentifier: data.identifier,
          });
        },
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await PodmanHostFeedService.createPodmanHostFeedItem({
            podmanHostId: item.resourceId,
            projectId: item.projectId,
            podmanHostFeedEventType: PodmanHostFeedEventType.PodmanHostUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    case AiResourceType.DockerSwarmCluster:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(DockerSwarmClusterService);
        },
        findOrCreateByIdentity: async (data: {
          projectId: ObjectID;
          identifier: string;
        }): Promise<DatabaseBaseModel> => {
          return await DockerSwarmClusterService.findOrCreateByName({
            projectId: data.projectId,
            name: data.identifier,
          });
        },
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await DockerSwarmClusterFeedService.createDockerSwarmClusterFeedItem({
            dockerSwarmClusterId: item.resourceId,
            projectId: item.projectId,
            dockerSwarmClusterFeedEventType:
              DockerSwarmClusterFeedEventType.DockerSwarmClusterUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    case AiResourceType.ProxmoxCluster:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(ProxmoxClusterService);
        },
        findOrCreateByIdentity: async (data: {
          projectId: ObjectID;
          identifier: string;
        }): Promise<DatabaseBaseModel> => {
          return await ProxmoxClusterService.findOrCreateByName({
            projectId: data.projectId,
            name: data.identifier,
          });
        },
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await ProxmoxClusterFeedService.createProxmoxClusterFeedItem({
            proxmoxClusterId: item.resourceId,
            projectId: item.projectId,
            proxmoxClusterFeedEventType:
              ProxmoxClusterFeedEventType.ProxmoxClusterUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    case AiResourceType.OpenStackCloud:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(OpenStackCloudService);
        },
        findOrCreateByIdentity: async (data: {
          projectId: ObjectID;
          identifier: string;
        }): Promise<DatabaseBaseModel> => {
          return await OpenStackCloudService.findOrCreateByName({
            projectId: data.projectId,
            name: data.identifier,
          });
        },
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await OpenStackCloudFeedService.createOpenStackCloudFeedItem({
            openStackCloudId: item.resourceId,
            projectId: item.projectId,
            openStackCloudFeedEventType:
              OpenStackCloudFeedEventType.OpenStackCloudUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    /*
     * An XCP-ng pool is matched on its XAPI UUID (poolIdentifier), the
     * identity its telemetry carries: found by it, or created as on first
     * contact.
     */
    case AiResourceType.XcpNgPool:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(XcpNgPoolService);
        },
        findOrCreateByIdentity: async (data: {
          projectId: ObjectID;
          identifier: string;
        }): Promise<DatabaseBaseModel> => {
          return await XcpNgPoolService.findOrCreateByIdentifier({
            projectId: data.projectId,
            poolIdentifier: data.identifier,
          });
        },
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await XcpNgPoolFeedService.createXcpNgPoolFeedItem({
            xcpNgPoolId: item.resourceId,
            projectId: item.projectId,
            xcpNgPoolFeedEventType: XcpNgPoolFeedEventType.XcpNgPoolUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    case AiResourceType.VMwareVCenter:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(VMwareVCenterService);
        },
        findOrCreateByIdentity: async (data: {
          projectId: ObjectID;
          identifier: string;
        }): Promise<DatabaseBaseModel> => {
          return await VMwareVCenterService.findOrCreateByName({
            projectId: data.projectId,
            name: data.identifier,
          });
        },
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await VMwareVCenterFeedService.createVMwareVCenterFeedItem({
            vmwareVCenterId: item.resourceId,
            projectId: item.projectId,
            vmwareVCenterFeedEventType:
              VMwareVCenterFeedEventType.VMwareVCenterUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    case AiResourceType.CephCluster:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(CephClusterService);
        },
        findOrCreateByIdentity: async (data: {
          projectId: ObjectID;
          identifier: string;
        }): Promise<DatabaseBaseModel> => {
          return await CephClusterService.findOrCreateByName({
            projectId: data.projectId,
            name: data.identifier,
          });
        },
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await CephClusterFeedService.createCephClusterFeedItem({
            cephClusterId: item.resourceId,
            projectId: item.projectId,
            cephClusterFeedEventType:
              CephClusterFeedEventType.CephClusterUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    case AiResourceType.DatabaseServer:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(DatabaseServerService);
        },
        findOrCreateByIdentity: null,
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await DatabaseServerFeedService.createDatabaseServerFeedItem({
            databaseServerId: item.resourceId,
            projectId: item.projectId,
            databaseServerFeedEventType:
              DatabaseServerFeedEventType.DatabaseServerUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    case AiResourceType.Host:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(HostService);
        },
        findOrCreateByIdentity: async (data: {
          projectId: ObjectID;
          identifier: string;
          fresh?: boolean | undefined;
        }): Promise<DatabaseBaseModel> => {
          return await HostService.findOrCreateByHostIdentifier({
            projectId: data.projectId,
            hostIdentifier: data.identifier,
            ...(data.fresh ? { bypassMemo: true } : {}),
          });
        },
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await HostFeedService.createHostFeedItem({
            hostId: item.resourceId,
            projectId: item.projectId,
            hostFeedEventType: HostFeedEventType.HostUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
    /*
     * A cloud account is resolved by the account its agent's cloud names
     * (resolveCloudAccount), never created: it is the cloud connection's.
     * It has no feed of its own; AI → Logs shows what AI did in it.
     */
    /*
     * A cloud account is never created by its agent (it binds to an account
     * a connection reads), and what the agent does to its standing goes on
     * the account's own feed.
     */
    case AiResourceType.AwsAccount:
    case AiResourceType.AzureSubscription:
    case AiResourceType.GoogleCloudProject:
      return {
        resourceType,
        getService: (): DatabaseService<DatabaseBaseModel> => {
          return asService(CloudAccountService);
        },
        findOrCreateByIdentity: null,
        writeFeedItem: async (item: ResourceAiAgentFeedItem): Promise<void> => {
          await CloudAccountFeedService.createCloudAccountFeedItem({
            cloudAccountId: item.resourceId,
            projectId: item.projectId,
            cloudAccountFeedEventType:
              CloudAccountFeedEventType.CloudAccountUpdated,
            feedInfoInMarkdown: item.feedInfoInMarkdown,
            moreInformationInMarkdown: item.moreInformationInMarkdown,
            displayColor: item.displayColor,
            userId: item.userId,
          });
        },
      };
  }
}

/*
 * The start of the message a cloud account keeps (aiAccessLastError) when
 * an agent set up for it could not connect, so a later successful
 * registration clears exactly that message and no command's failure.
 */
export const CLOUD_AGENT_REGISTRATION_ERROR_PREFIX: string =
  "The Cloud AI agent could not connect: ";

// The id shape of each cloud's account, as an agent reports it.
const CLOUD_ACCOUNT_ID_PATTERNS: Readonly<
  Record<CloudCatalogProvider, RegExp>
> = {
  aws: /^[0-9]{12}$/,
  azure:
    /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/,
  gcp: /^[a-z][a-z0-9-]{4,28}[a-z0-9]$/,
};

// How each cloud's account is named in sentences.
const CLOUD_ACCOUNT_NOUNS: Readonly<Record<CloudCatalogProvider, string>> = {
  aws: "AWS account",
  azure: "Azure subscription",
  gcp: "Google Cloud project",
};

/*
 * How the resource is named mid-sentence: "Docker host", "Ceph cluster",
 * but "host" and "database server" (common nouns, not product names) - the
 * AI Investigation card's words for it (getResourceSentenceName).
 */
export function describeResourceInSentence(
  resourceType: AiResourceType,
): string {
  return getResourceSentenceName(resourceType);
}

// Where a database endpoint identity came from, for DB registration.
interface DatabaseEndpointIdentity {
  system: string;
  address: string;
  port: number | null;
}

/*
 * A key hash that no key can have (its preimage is unknown), compared
 * against when the presented agent id matches no row, so an unknown id and
 * a wrong key cost the same.
 */
const UNMATCHABLE_KEY_HASH: string = "0".repeat(64);

/*
 * How long an authenticated agent is kept in Valkey, so its next requests
 * (a claim, a heartbeat every 30 seconds) skip the Postgres read (#12448),
 * as the Kubernetes AI agent's do (KubernetesAiAgentService). Every write
 * that changes what authenticate answers drops the entry: the hooks
 * (onUpdateSuccess, onDeleteSuccess) and, after a hook-free write,
 * invalidateAuthCache. A row with a refusal its agent has not answered yet
 * is never kept, so the next request still answers it.
 */
export const RESOURCE_AI_AGENT_AUTH_CACHE_TTL_SECONDS: number = 30;

// An authenticated agent as the cache keeps it: its row, and its key hash.
interface CachedResourceAiAgentAuthEntry {
  keyHash: string;
  agent: {
    _id: string;
    createdAt?: string | undefined;
    updatedAt?: string | undefined;
    projectId?: string | undefined;
    resourceType?: string | undefined;
    resourceId?: string | undefined;
    resourceIdentifier?: string | undefined;
    agentVersion?: string | undefined;
    posture?: JSONObject | undefined;
    lastAliveAt?: string | undefined;
    connectionStatus?: string | undefined;
    lastRegisteredAt?: string | undefined;
    registeredWithIngestionKeyId?: string | undefined;
    lastRefusedRegistrationAt?: string | undefined;
    lastRefusedRegistrationReason?: string | undefined;
  };
}

/*
 * The resource AI agent of one infrastructure resource (see the model): its
 * identity, and everything the server does about it.
 *
 * - Shared helpers every caller needs: key minting and hashing, the one
 *   online rule, the summary the dashboard sees, and the reads the access
 *   status and the enqueue chokepoint use (findAgentForResource,
 *   findOnlineAgentForResource, findAgentsForResources).
 * - The identity lifecycle behind /resource-ai-agent-ingest: register
 *   (with the project's telemetry ingestion key; hands out an agent key),
 *   authenticate (every later request, by agent id and key), heartbeat and
 *   sign-off — plus the admin reset on the resource's AI agent page.
 *
 * Registration never deletes or unbinds anything: the resource's settings
 * are left as they are. The only resource setting it ever writes is the
 * first-connection defaults, and only on a resource nobody configured.
 */
export class Service extends DatabaseService<Model> {
  // Agent id → when this process last checked the agent's resource (ms).
  private resourceCheckedAt: Map<string, number> = new Map<string, number>();

  public constructor() {
    super(Model);
  }

  public static getAuthCacheKey(agentId: string): string {
    return `resource-ai-agent:auth:${agentId}`;
  }

  public static async invalidateAuthCache(
    agentId: ObjectID | string,
  ): Promise<void> {
    if (!Redis.isConnected()) {
      return;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return;
    }

    try {
      await client.del(Service.getAuthCacheKey(agentId.toString()));
    } catch (err) {
      logger.debug(
        `ResourceAiAgentService auth cache invalidation skipped: ${String(err)}`,
      );
    }
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    for (const id of updatedItemIds) {
      await Service.invalidateAuthCache(id);
    }

    return await super.onUpdateSuccess(onUpdate, updatedItemIds);
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    for (const id of itemIdsBeforeDelete) {
      await Service.invalidateAuthCache(id);
    }

    return await super.onDeleteSuccess(onDelete, itemIdsBeforeDelete);
  }

  /*
   * sha256 (hex) of an agent key: what ResourceAiAgent.keyHash stores. The
   * key itself is never stored.
   */
  public static hashKey(key: string): string {
    return crypto.createHash("sha256").update(key, "utf8").digest("hex");
  }

  // A fresh agent key: 32 cryptographically random bytes, hex encoded.
  public static generateKey(): string {
    return crypto.randomBytes(AGENT_KEY_BYTES).toString("hex");
  }

  /*
   * Does this presented key match the stored hash? Timing-safe, and false —
   * never a throw — for anything that is not a non-empty key and a stored
   * sha256 hex hash (a reset row's hash is null, which nothing matches).
   */
  public static doesKeyMatchHash(key: unknown, keyHash: unknown): boolean {
    if (typeof key !== "string" || key.length === 0) {
      return false;
    }

    if (typeof keyHash !== "string" || !SHA256_HEX_PATTERN.test(keyHash)) {
      return false;
    }

    const presented: Buffer = Buffer.from(Service.hashKey(key), "hex");
    const stored: Buffer = Buffer.from(keyHash.toLowerCase(), "hex");

    return (
      presented.length === stored.length &&
      crypto.timingSafeEqual(presented, stored)
    );
  }

  // Instance forms of the static helpers, for callers holding the default export.
  public hashKey(key: string): string {
    return Service.hashKey(key);
  }

  public generateKey(): string {
    return Service.generateKey();
  }

  public doesKeyMatchHash(key: unknown, keyHash: unknown): boolean {
    return Service.doesKeyMatchHash(key, keyHash);
  }

  // The binding of a resource type (see getResourceAiAgentResourceBinding).
  public static getResourceBinding(
    resourceType: AiResourceType,
  ): ResourceAiAgentResourceBinding {
    return getResourceAiAgentResourceBinding(resourceType);
  }

  /*
   * The one "is the agent online?" rule: it says it is connected (it
   * registered or heartbeated and has not signed off or been reset) AND it
   * was heard from within RESOURCE_AI_AGENT_ALIVE_WINDOW_IN_MINUTES. A
   * heartbeat stamped slightly in the future (another server's clock) still
   * counts as recent.
   */
  public isOnline(row: ResourceAiAgentPresenceRow, now?: Date): boolean {
    if (row.connectionStatus !== "connected") {
      return false;
    }

    const lastAliveAt: Date | null = toDate(row.lastAliveAt);

    if (!lastAliveAt) {
      return false;
    }

    const nowTime: number = (now || OneUptimeDate.getCurrentDate()).getTime();

    return (
      nowTime - lastAliveAt.getTime() <=
      RESOURCE_AI_AGENT_ALIVE_WINDOW_IN_MINUTES * 60 * 1000
    );
  }

  /*
   * When another agent was refused this row's place
   * (previous_instance_online) without the row's agent having been heard
   * from since — null when there is no such refusal, or the agent has
   * answered it. Every request the agent authenticates after a refusal
   * answers it (authenticate stamps lastAliveAt), so a live agent answers
   * within seconds; one that stopped without signing off never does.
   */
  public getUnansweredRefusalSince(
    row: ResourceAiAgentRefusalRow,
  ): Date | null {
    if (
      row.lastRefusedRegistrationReason &&
      row.lastRefusedRegistrationReason !== "previous_instance_online"
    ) {
      return null;
    }

    const refusedAt: Date | null = toDate(row.lastRefusedRegistrationAt);

    if (!refusedAt) {
      return null;
    }

    const lastAliveAt: Date | null = toDate(row.lastAliveAt);

    if (lastAliveAt && lastAliveAt.getTime() >= refusedAt.getTime()) {
      return null;
    }

    return refusedAt;
  }

  /*
   * Has the row's agent left a refusal unanswered for
   * RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS? Then it stopped
   * without signing off, however recent its last heartbeat, and the next
   * registration takes its place.
   */
  public isUnresponsive(row: ResourceAiAgentRefusalRow, now?: Date): boolean {
    const refusedAt: Date | null = this.getUnansweredRefusalSince(row);

    if (!refusedAt) {
      return false;
    }

    const nowTime: number = (now || OneUptimeDate.getCurrentDate()).getTime();

    return (
      nowTime - refusedAt.getTime() >=
      RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_MS
    );
  }

  /*
   * When a registration refused as previous_instance_online should try
   * again: as soon as the row's agent has had its full time to answer the
   * refusal it has not answered yet (unansweredSince), plus a second, so
   * the retry finds the wait over. Never under a second, and never longer
   * than a whole wait, whatever another server's clock stamped.
   */
  public static getTakeoverRetryAfterSeconds(data: {
    unansweredSince: Date;
    now: Date;
  }): number {
    const remainingMs: number =
      data.unansweredSince.getTime() +
      RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_MS -
      data.now.getTime();

    return Math.min(
      Math.max(1, Math.ceil(remainingMs / 1000) + 1),
      RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS + 1,
    );
  }

  /*
   * The row as the dashboard and the access status see it. Never carries
   * the key hash; the posture is re-validated on the way out, so a stored
   * value of the wrong shape is dropped (null) rather than trusted. Values
   * that were never set are null.
   */
  public getAgentSummary(
    row: Pick<
      Model,
      | "id"
      | "agentVersion"
      | "posture"
      | "lastRegisteredAt"
      | "lastRefusedRegistrationAt"
      | "lastRefusedRegistrationReason"
    > &
      ResourceAiAgentPresenceRow,
    now?: Date,
  ): ResourceAiAgentSummary {
    const connectionStatus: ResourceAiAgentConnectionStatus =
      row.connectionStatus === "connected" ? "connected" : "disconnected";

    return {
      agentId: row.id ? row.id.toString() : "",
      connectionStatus,
      isOnline: this.isOnline(row, now),
      agentVersion: row.agentVersion || null,
      lastAliveAt: toIsoString(row.lastAliveAt),
      lastRegisteredAt: toIsoString(row.lastRegisteredAt),
      posture: parseResourceAiAgentPosture(row.posture),
      lastRefusedRegistrationAt: toIsoString(row.lastRefusedRegistrationAt),
      lastRefusedRegistrationReason: row.lastRefusedRegistrationReason || null,
    };
  }

  // The resource's agent row (as root, without the key hash), or null.
  @CaptureSpan()
  public async findAgentForResource(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    resourceId: ObjectID;
  }): Promise<Model | null> {
    if (!isAiResourceType(data.resourceType)) {
      return null;
    }

    return await this.findOneBy({
      query: {
        projectId: data.projectId,
        resourceType: data.resourceType,
        resourceId: data.resourceId,
      },
      select: RESOURCE_AI_AGENT_SELECT_WITHOUT_KEY,
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * The resource's agent row when it is online right now (isOnline), else
   * null — what the enqueue chokepoint and the access status route a
   * command to.
   */
  @CaptureSpan()
  public async findOnlineAgentForResource(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    resourceId: ObjectID;
    now?: Date | undefined;
  }): Promise<Model | null> {
    const agent: Model | null = await this.findAgentForResource(data);

    if (!agent || !this.isOnline(agent, data.now)) {
      return null;
    }

    return agent;
  }

  /*
   * The agent rows of several resources of one type in one project, in one
   * query, keyed by resource id (lowercase string). Resources without an
   * agent are simply absent.
   */
  @CaptureSpan()
  public async findAgentsForResources(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    resourceIds: Array<ObjectID>;
  }): Promise<Map<string, Model>> {
    const byResourceId: Map<string, Model> = new Map<string, Model>();

    const resourceIds: Array<string> = Array.from(
      new Set(
        data.resourceIds.map((id: ObjectID): string => {
          return id.toString().toLowerCase();
        }),
      ),
    );

    if (resourceIds.length === 0 || !isAiResourceType(data.resourceType)) {
      return byResourceId;
    }

    const rows: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
        resourceType: data.resourceType,
        resourceId: QueryHelper.any(resourceIds),
      },
      select: RESOURCE_AI_AGENT_SELECT_WITHOUT_KEY,
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const row of rows) {
      const resourceId: string | undefined = row.resourceId
        ?.toString()
        .toLowerCase();

      if (
        resourceId &&
        resourceIds.includes(resourceId) &&
        row.resourceType === data.resourceType
      ) {
        byResourceId.set(resourceId, row);
      }
    }

    return byResourceId;
  }

  /*
   * One resource row of a type, in its project, as root, with the columns
   * registration and the defaults need; null when it does not exist.
   */
  @CaptureSpan()
  public async findResource(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    resourceId: ObjectID;
  }): Promise<ResourceAiAgentResource | null> {
    if (!isAiResourceType(data.resourceType) || !data.resourceId) {
      return null;
    }

    const row: DatabaseBaseModel | null = await Service.getResourceBinding(
      data.resourceType,
    )
      .getService()
      .findOneBy({
        query: {
          _id: data.resourceId.toString(),
          projectId: data.projectId,
        },
        select: RESOURCE_AI_AGENT_RESOURCE_SELECT,
        props: { isRoot: true },
      } as never);

    if (!row || !row.id) {
      return null;
    }

    const columns: ResourceAiColumns = row as unknown as ResourceAiColumns;

    return {
      resourceType: data.resourceType,
      id: row.id,
      projectId: columns.projectId || data.projectId,
      name: columns.name?.trim() || "",
      isAiInvestigationEnabled: columns.isAiInvestigationEnabled,
      aiRemediationMode: columns.aiRemediationMode,
      aiAccessConfiguredAt: columns.aiAccessConfiguredAt,
    };
  }

  /*
   * ------------------------------------------------------------------
   * Registration
   * ------------------------------------------------------------------
   */

  /*
   * The agent registering for its resource (POST
   * /resource-ai-agent-ingest/register, authenticated by the project's
   * telemetry ingestion key). Hands out a fresh agent key; only its hash is
   * kept.
   *
   * Refused (ResourceAiAgentRegistrationRefusedException, a 403 with the
   * reason) when:
   *  - the resource type is not one OneUptime knows (resource_type_invalid);
   *  - the identity is empty or too long (resource_identifier_invalid), or
   *    a database identity names no endpoint;
   *  - the resource cannot be resolved (resource_not_found): a
   *    DATABASE_SERVER_ID that is not this project's, or a database
   *    endpoint no row owns and none may be created for;
   *  - the resource's agent is online and the request did not present its
   *    current key (previous_instance_online) — recorded on the row, which
   *    the agent then has RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS to
   *    answer, and which the AI agent page warns about once it has;
   *  - a new row would pass the project's caps (agent_cap_reached).
   *
   * An existing row is re-keyed when the request proves continuity (its
   * current key as previousAgentKey), or when the row was reset, or its
   * agent signed off, went quiet or left a refusal unanswered: what a
   * restarted, upgraded or reinstalled container looks like.
   *
   * On a resource nobody configured it applies the first-connection
   * defaults (applyFirstConnectionDefaults). It never deletes, unbinds or
   * rebinds anything, and writes ONE feed item when a resource's agent
   * first connects.
   *
   * A Cloud AI agent that came with its account's own key
   * (cloudAiAgentKey) registers that account's agent and nothing else: the
   * key's account is its pin, whatever the body says, and the agent's own
   * cloud must say it runs there. A pending key becomes the agent's key
   * once the registration is admitted, and the key it replaces stops
   * working. One that came with the project's ingestion key is refused for
   * an account whose agent connects with a key of its own
   * (agent_key_required). A refused Cloud AI agent is noted on the account
   * it was set up for (recordRefusedCloudRegistration).
   */
  @CaptureSpan()
  public async register(data: {
    projectId: ObjectID;
    resourceType: unknown;
    resourceIdentifier: unknown;
    // Set when the operator pinned the row (DATABASE_SERVER_ID).
    resourceId?: unknown;
    agentVersion?: string | undefined;
    // The key the agent currently holds, when it still has one.
    previousAgentKey?: string | undefined;
    // The posture the body reports; parsed here, never trusted as is.
    posture?: unknown;
    // The TelemetryIngestionKey the request was admitted with, when known.
    ingestionKeyId?: ObjectID | undefined;
    // A Cloud AI agent's own key, when it came with one instead.
    cloudAiAgentKey?: ResourceAiAgentRegistrationKey | undefined;
  }): Promise<ResourceAiAgentRegistrationResult> {
    const resourceType: AiResourceType = this.getValidResourceType(
      data.resourceType,
    );

    // A Cloud AI agent's key connects a Cloud AI agent, and nothing else.
    if (data.cloudAiAgentKey && !isCloudAiResourceType(resourceType)) {
      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_type_invalid",
        message: `This key was made for a cloud account's Cloud AI agent, and connects no ${describeResourceInSentence(
          resourceType,
        )}'s agent. Set ${RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV} to the cloud of the account it was made for, or give the agent the telemetry ingestion key its collector uses.`,
      });
    }

    const identifier: string = this.getValidResourceIdentifier({
      resourceType,
      raw: data.resourceIdentifier,
    });

    const agentVersion: string | undefined = Service.normalizeAgentVersion(
      data.agentVersion,
    );

    const posture: ResourceAiAgentPosture = this.buildStoredPosture({
      reported: data.posture,
      resourceType,
      resourceIdentifier: identifier,
    });

    const resource: ResourceAiAgentResource = await this.resolveResource({
      projectId: data.projectId,
      resourceType,
      identifier,
      // A Cloud AI agent's own key pins the one account it may connect.
      resourceId: data.cloudAiAgentKey
        ? data.cloudAiAgentKey.cloudAccountId.toString()
        : data.resourceId,
      posture,
      cloudRegistration: {
        isOwnKey: Boolean(data.cloudAiAgentKey),
        agentVersion,
      },
    });

    const info: AiResourceTypeInfo = AI_RESOURCE_TYPE_INFO[resourceType];
    const agentKey: string = Service.generateKey();
    const now: Date = OneUptimeDate.getCurrentDate();

    const existing: Model | null = await this.findOneBy({
      query: {
        projectId: data.projectId,
        resourceType,
        resourceId: resource.id,
      },
      select: { ...RESOURCE_AI_AGENT_SELECT_WITHOUT_KEY, keyHash: true },
      props: { isRoot: true },
    });

    let agentId: ObjectID;
    let admission: ResourceAiAgentRegistrationAdmission;
    let keyTaken: CloudAiAgentKeyTaken | null = null;
    // The ingestion key the agent connected with so far, read before it is re-keyed.
    const previousIngestionKeyId: ObjectID | null =
      (existing && existing.registeredWithIngestionKeyId) || null;

    if (existing && existing.id) {
      admission = await this.admitReRegistration({
        agent: existing,
        previousAgentKey: data.previousAgentKey,
        resourceType,
        identifier,
        projectId: data.projectId,
      });

      // Admitted: the agent's own key, checked again, or a new one taken.
      keyTaken = await this.takeCloudAiAgentKey({
        key: data.cloudAiAgentKey,
        resource,
        now,
      });

      await this.updateOneById({
        id: existing.id,
        data: {
          keyHash: Service.hashKey(agentKey),
          resourceIdentifier: identifier,
          posture: posture as unknown as JSONObject,
          lastAliveAt: now,
          connectionStatus: "connected",
          lastRegisteredAt: now,
          registeredWithIngestionKeyId: data.ingestionKeyId || null,
          ...(agentVersion ? { agentVersion } : {}),
        } as never,
        props: { isRoot: true },
      });

      agentId = existing.id;
    } else {
      await this.assertAgentMayBeCreated({
        projectId: data.projectId,
        resourceType,
        identifier,
      });

      keyTaken = await this.takeCloudAiAgentKey({
        key: data.cloudAiAgentKey,
        resource,
        now,
      });

      const row: Model = new Model();
      row.projectId = data.projectId;
      row.resourceType = resourceType;
      row.resourceId = resource.id;
      row.resourceIdentifier = identifier;
      row.keyHash = Service.hashKey(agentKey);
      row.posture = posture as unknown as JSONObject;
      row.lastAliveAt = now;
      row.connectionStatus = "connected";
      row.lastRegisteredAt = now;
      if (agentVersion) {
        row.agentVersion = agentVersion;
      }
      if (data.ingestionKeyId) {
        row.registeredWithIngestionKeyId = data.ingestionKeyId;
      }

      const created: Model = await this.createAgentRow({
        row,
        resourceType,
        identifier,
      });

      agentId = created.id!;
      admission = "created";
    }

    logger.info(
      `ResourceAiAgent: the ${info.agentDisplayName} of ${info.displayName} "${identifier}" (${resource.id.toString()}) in project ${data.projectId.toString()} registered (${admission}).`,
    );

    /*
     * The new key's hash is stored: from here on nothing may fail the
     * registration, or the agent never receives a key the row now demands
     * (see applyFirstConnectionDefaultsSafely). The feed items are safe
     * already — the resource feed services never throw.
     *
     * What AI may do: the agent's own settings when they decide here, else
     * — an agent too old to report them, a resource an operator configured
     * — the first-connection defaults, which leave a configured resource
     * alone.
     */
    const settingsApplied: ResourceAiAgentSettingsApplied | null =
      await this.applyReportedAiSettingsSafely({
        resource,
        reported: posture.aiSettings,
      });

    const defaultsApplied: ResourceAiAgentDefaultsApplied =
      settingsApplied && isAgentAiSettingsSourceAgent(settingsApplied.source)
        ? { turnedOnInvestigation: false }
        : await this.applyFirstConnectionDefaultsSafely({
            resource,
            allowWrites: posture.allowWrites === true,
          });

    if (admission === "created") {
      await this.writeConnectedFeedItem({
        resource,
        agentId,
        posture,
        agentVersion,
        defaultsApplied,
        settingsApplied,
      });
    } else if (Service.didApplyAiSettings(settingsApplied)) {
      await this.writeAiSettingsFeedItem({
        resource,
        applied: settingsApplied!,
      });
    } else if (Service.didApplyDefaults(defaultsApplied)) {
      await this.writeDefaultsFeedItem({ resource, posture, defaultsApplied });
    }

    if (keyTaken && keyTaken.isNewKey) {
      await this.writeNewKeyFeedItem({
        resource,
        keyTaken,
        previousIngestionKeyId,
        isFirstConnection: admission === "created",
      });
    }

    this.decideAgainOnceConnected({
      projectId: data.projectId,
      resourceId: resource.id,
    });

    return {
      agentId,
      agentKey,
      resourceType,
      resourceId: resource.id,
      resourceName: resource.name || identifier,
      admission,
    };
  }

  /*
   * The resource's AI agent is connected now - it registered, or it
   * reported again after it had stopped: the open incidents and alerts
   * whose fixes OneUptime AI found waiting for it are decided again
   * (AutoRemediationRuleEngineService.onAgentConnected). Fire and forget:
   * the agent's request never waits for a fix to start, and nothing here
   * can fail it.
   */
  private decideAgainOnceConnected(data: {
    projectId: ObjectID;
    resourceId: ObjectID;
  }): void {
    AutoRemediationRuleEngineService.onAgentConnected({
      projectId: data.projectId,
      target: {
        lane: AutoRemediationDecisionLane.Resource,
        id: data.resourceId.toString(),
      },
    }).catch((error: unknown) => {
      logger.error(
        `ResourceAiAgent: could not decide again about the records waiting for the AI agent of ${data.resourceId.toString()}: ${error}`,
      );
    });
  }

  /*
   * How a registration for a resource that already has an agent row is
   * admitted, or null when it must be refused (the row's agent is online,
   * answers, and the request did not prove it is that agent). A reset row
   * admits anyone: no key is valid for it, and the admin reset is exactly
   * the "let the real agent back in" action.
   */
  public getReRegistrationAdmission(data: {
    agent: {
      keyHash?: string | null | undefined;
    } & ResourceAiAgentRefusalRow;
    previousAgentKey?: string | undefined;
    now?: Date | undefined;
  }): ResourceAiAgentRegistrationAdmission | null {
    if (!data.agent.keyHash) {
      return "reset";
    }

    if (Service.doesKeyMatchHash(data.previousAgentKey, data.agent.keyHash)) {
      return "continuity";
    }

    if (data.agent.connectionStatus !== "connected") {
      return "signed_off";
    }

    if (!this.isOnline(data.agent, data.now)) {
      return "offline";
    }

    if (this.isUnresponsive(data.agent, data.now)) {
      return "unresponsive";
    }

    return null;
  }

  /*
   * The first-connection defaults, applied ONLY to a resource nobody
   * configured (aiAccessConfiguredAt is null — an operator's write of any
   * AI setting stamps it): investigating through the agent on, and, when
   * the agent allows writes (ONEUPTIME_AI_ALLOW_WRITES=true on the agent),
   * fixes "Ask for approval" instead of Off. Allowing writes on the agent is
   * the operator's consent for that; a human still approves every fix.
   * Never sets aiAccessConfiguredAt, so these stay defaults — and never
   * touches a mode an operator chose.
   *
   * Registration applies them every time; a heartbeat applies them when the
   * agent's write access appears (the agent was restarted with writes
   * allowed). The update is conditioned on the resource still being
   * unconfigured, so an operator's choice made a moment earlier is never
   * overwritten. It is a root write: the resource services neither gate nor
   * mark root writes of AI settings (they are the server's own).
   */
  @CaptureSpan()
  public async applyFirstConnectionDefaults(data: {
    resource: ResourceAiAgentResource;
    allowWrites: boolean;
  }): Promise<ResourceAiAgentDefaultsApplied> {
    const defaults: ResourceAiAgentDefaultsApplied =
      this.getFirstConnectionDefaults({
        resource: data.resource,
        /*
         * Fixes never come on by themselves on a resource AI only reads, or one
         * whose fixes need a second opt-in.
         */
        allowWrites:
          data.allowWrites &&
          !isReadOnlyAiResourceType(data.resource.resourceType) &&
          !doFixesNeedASecondOptIn(data.resource.resourceType),
      });

    if (!Service.didApplyDefaults(defaults) || !data.resource.id) {
      return { turnedOnInvestigation: false };
    }

    const updated: number = await Service.getResourceBinding(
      data.resource.resourceType,
    )
      .getService()
      .updateOneBy({
        query: {
          _id: data.resource.id.toString(),
          aiAccessConfiguredAt: QueryHelper.isNull(),
          ...(data.resource.projectId
            ? { projectId: data.resource.projectId }
            : {}),
        },
        data: {
          ...(defaults.turnedOnInvestigation
            ? { isAiInvestigationEnabled: true }
            : {}),
          ...(defaults.remediationMode
            ? { aiRemediationMode: defaults.remediationMode }
            : {}),
        },
        props: { isRoot: true },
      } as never);

    if (updated === 0) {
      return { turnedOnInvestigation: false };
    }

    logger.info(
      `ResourceAiAgent: applied the first-connection defaults to ${
        AI_RESOURCE_TYPE_INFO[data.resource.resourceType].displayName
      } ${data.resource.id.toString()} (${[
        defaults.turnedOnInvestigation ? "investigation on" : "",
        defaults.remediationMode
          ? `remediation ${defaults.remediationMode}`
          : "",
      ]
        .filter(Boolean)
        .join(", ")}).`,
    );

    return defaults;
  }

  /*
   * applyFirstConnectionDefaults for a request whose real work is already
   * written — registration stored the new key's hash and marked the row
   * connected, a heartbeat stored the liveness. A failure here must not
   * fail that request: a registration that answered 500 after storing the
   * hash would leave a row that reads online and holds a key nobody
   * received, so every retry would be refused as previous_instance_online
   * (and recorded as another agent's attempt) until the alive window
   * lapsed. Nothing is lost by skipping the defaults: the next
   * registration applies them again. Logged, and reported as "nothing
   * changed", so no feed item claims a change that did not happen.
   */
  private async applyFirstConnectionDefaultsSafely(data: {
    resource: ResourceAiAgentResource;
    allowWrites: boolean;
  }): Promise<ResourceAiAgentDefaultsApplied> {
    try {
      return await this.applyFirstConnectionDefaults(data);
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not apply the first-connection defaults to ${
          data.resource.resourceType
        } ${data.resource.id?.toString()}; the next registration tries again: ${error}`,
      );
      return { turnedOnInvestigation: false };
    }
  }

  // What applyFirstConnectionDefaults would change, without writing it.
  public getFirstConnectionDefaults(data: {
    resource: Pick<
      ResourceAiAgentResource,
      "aiAccessConfiguredAt" | "isAiInvestigationEnabled" | "aiRemediationMode"
    >;
    allowWrites: boolean;
  }): ResourceAiAgentDefaultsApplied {
    if (data.resource.aiAccessConfiguredAt) {
      return { turnedOnInvestigation: false };
    }

    const isRemediationOff: boolean =
      parseResourceAiRemediationMode(data.resource.aiRemediationMode) ===
      ResourceAiRemediationMode.Disabled;

    return {
      turnedOnInvestigation: data.resource.isAiInvestigationEnabled !== true,
      ...(data.allowWrites && isRemediationOff
        ? { remediationMode: ResourceAiRemediationMode.RequireApproval }
        : {}),
    };
  }

  public static didApplyDefaults(
    defaults: ResourceAiAgentDefaultsApplied,
  ): boolean {
    return defaults.turnedOnInvestigation || Boolean(defaults.remediationMode);
  }

  /*
   * ------------------------------------------------------------------
   * What AI may do, as the agent's configuration sets it
   * ------------------------------------------------------------------
   *
   * The agent reports aiSettings (investigation, fixes, and whether its
   * .env names them) on registration and every heartbeat. When they decide
   * (getAiSettingsSource), OneUptime writes them to the resource's
   * isAiInvestigationEnabled and aiRemediationMode — the columns every
   * enforcement point already reads — so what OneUptime allows is exactly
   * what the agent's configuration allows, never more.
   * ResourceAiAccessSettings refuses an operator's change to either column
   * while they decide.
   */

  // Where a resource's investigation and fixes are set.
  public getAiSettingsSource(data: {
    reported: AgentAiSettings | undefined;
    resource: Pick<ResourceAiAgentResource, "aiAccessConfiguredAt">;
  }): AgentAiSettingsSource {
    return getAgentAiSettingsSource({
      reported: data.reported,
      isChosenInOneUptime: Boolean(data.resource.aiAccessConfiguredAt),
      // A resource is only ever reached through its own agent.
      isAgentTheExecutor: true,
    });
  }

  // What writing `reported` to the resource would change, without writing it.
  public getAiSettingsChanges(data: {
    reported: AgentAiSettings;
    resource: Pick<
      ResourceAiAgentResource,
      "isAiInvestigationEnabled" | "aiRemediationMode"
    >;
  }): Omit<ResourceAiAgentSettingsApplied, "source"> {
    const currentInvestigation: boolean =
      data.resource.isAiInvestigationEnabled === true;
    const currentMode: ResourceAiRemediationMode =
      parseResourceAiRemediationMode(data.resource.aiRemediationMode);
    const reportedMode: ResourceAiRemediationMode =
      parseResourceAiRemediationMode(data.reported.fixes);

    return {
      ...(currentInvestigation !== data.reported.investigation
        ? {
            investigation: {
              from: currentInvestigation,
              to: data.reported.investigation,
            },
          }
        : {}),
      ...(currentMode !== reportedMode
        ? { remediationMode: { from: currentMode, to: reportedMode } }
        : {}),
    };
  }

  public static didApplyAiSettings(
    applied: ResourceAiAgentSettingsApplied | null,
  ): boolean {
    return Boolean(applied?.investigation || applied?.remediationMode);
  }

  /*
   * Write the agent's reported settings to its resource when they decide
   * there. A root write, which the resource services neither gate nor
   * mark: aiAccessConfiguredAt stays as it is, because nobody chose these
   * on the AI agent page. The agent's defaults are written only while the
   * resource is still unconfigured, in the same statement. Returns null
   * when the agent reported nothing.
   */
  @CaptureSpan()
  public async applyReportedAiSettings(data: {
    resource: ResourceAiAgentResource;
    reported: AgentAiSettings | undefined;
  }): Promise<ResourceAiAgentSettingsApplied | null> {
    const { resource } = data;

    if (!data.reported || !resource.id) {
      return null;
    }

    /*
     * On a resource AI only reads, an agent's report can never turn fixes on: its
     * own Config says Off, and this holds for one that says otherwise. Where fixes
     * need a second opt-in, an agent's defaults cannot either: only a configuration
     * that names them can.
     */
    const reported: AgentAiSettings =
      isReadOnlyAiResourceType(resource.resourceType) ||
      (doFixesNeedASecondOptIn(resource.resourceType) &&
        data.reported.isConfigured !== true)
        ? { ...data.reported, fixes: "Disabled" }
        : data.reported;

    const source: AgentAiSettingsSource = this.getAiSettingsSource({
      reported,
      resource,
    });

    if (!isAgentAiSettingsSourceAgent(source)) {
      return { source };
    }

    const changes: Omit<ResourceAiAgentSettingsApplied, "source"> =
      this.getAiSettingsChanges({ reported, resource });

    if (!changes.investigation && !changes.remediationMode) {
      return { source };
    }

    const updated: number = await Service.getResourceBinding(
      resource.resourceType,
    )
      .getService()
      .updateOneBy({
        query: {
          _id: resource.id.toString(),
          ...(resource.projectId ? { projectId: resource.projectId } : {}),
          ...(source === "agent_defaults"
            ? { aiAccessConfiguredAt: QueryHelper.isNull() }
            : {}),
        },
        data: {
          ...(changes.investigation
            ? { isAiInvestigationEnabled: changes.investigation.to }
            : {}),
          ...(changes.remediationMode
            ? { aiRemediationMode: changes.remediationMode.to }
            : {}),
        },
        props: { isRoot: true },
      } as never);

    /*
     * Nothing landed. For the defaults, the condition failed: an operator
     * chose the settings a moment ago, so they are OneUptime's now. For a
     * configuration, the resource row is gone.
     */
    if (updated === 0) {
      return { source: source === "agent_defaults" ? "oneuptime" : source };
    }

    if (changes.investigation) {
      resource.isAiInvestigationEnabled = changes.investigation.to;
    }
    if (changes.remediationMode) {
      resource.aiRemediationMode = changes.remediationMode.to;
    }

    logger.info(
      `ResourceAiAgent: applied the ${
        source === "agent_configuration" ? "configured" : "default"
      } AI settings of the ${
        AI_RESOURCE_TYPE_INFO[resource.resourceType].agentDisplayName
      } to ${AI_RESOURCE_TYPE_INFO[resource.resourceType].displayName} ${resource.id.toString()} (${[
        changes.investigation
          ? `investigation ${changes.investigation.to ? "on" : "off"}`
          : "",
        changes.remediationMode ? `fixes ${changes.remediationMode.to}` : "",
      ]
        .filter(Boolean)
        .join(", ")}).`,
    );

    return { source, ...changes };
  }

  /*
   * applyReportedAiSettings for a request whose real work is already
   * written: a failure is logged and reported as "nothing applied"; the
   * next registration, or the heartbeat's periodic check, applies them.
   */
  private async applyReportedAiSettingsSafely(data: {
    resource: ResourceAiAgentResource;
    reported: AgentAiSettings | undefined;
  }): Promise<ResourceAiAgentSettingsApplied | null> {
    try {
      return await this.applyReportedAiSettings(data);
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not apply the agent's AI settings to ${
          data.resource.resourceType
        } ${data.resource.id?.toString()}; the next registration or check tries again: ${error}`,
      );
      return null;
    }
  }

  /*
   * Where each of these resources' settings are set, for the update hook
   * that refuses an operator's change while the agent decides: one read of
   * their agent rows. Keyed by resource id (lowercase); a resource with no
   * agent row reads "oneuptime".
   */
  @CaptureSpan()
  public async getAiSettingsSourcesForResources(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    resources: Array<{
      id: ObjectID;
      aiAccessConfiguredAt?: Date | string | null | undefined;
    }>;
  }): Promise<Map<string, AgentAiSettingsSource>> {
    const agents: Map<string, Model> = await this.findAgentsForResources({
      projectId: data.projectId,
      resourceType: data.resourceType,
      resourceIds: data.resources.map(
        (resource: { id: ObjectID }): ObjectID => {
          return resource.id;
        },
      ),
    });

    const sources: Map<string, AgentAiSettingsSource> = new Map<
      string,
      AgentAiSettingsSource
    >();

    for (const resource of data.resources) {
      const resourceId: string = resource.id.toString().toLowerCase();
      const agent: Model | undefined = agents.get(resourceId);

      sources.set(
        resourceId,
        this.getAiSettingsSource({
          reported: agent
            ? parseResourceAiAgentPosture(agent.posture)?.aiSettings
            : undefined,
          resource,
        }),
      );
    }

    return sources;
  }

  /*
   * The posture a row stores: what the agent reported, validated field by
   * field (parseResourceAiAgentPosture: allowWrites only for a literal true,
   * malformed target lists force it off, strings capped), with the two
   * facts the server decides itself forced — WHICH kind of resource, and
   * WHICH identity (the one the agent registered with). A body can never
   * make the agent the executor of another resource.
   */
  public buildStoredPosture(data: {
    reported: unknown;
    resourceType: AiResourceType;
    resourceIdentifier: string;
  }): ResourceAiAgentPosture {
    const reported: Record<string, unknown> =
      data.reported &&
      typeof data.reported === "object" &&
      !Array.isArray(data.reported)
        ? (data.reported as Record<string, unknown>)
        : {};

    const parsed: ResourceAiAgentPosture | null = parseResourceAiAgentPosture({
      ...reported,
      resourceType: data.resourceType,
      resourceIdentifier: data.resourceIdentifier,
    });

    const posture: ResourceAiAgentPosture = parsed || {
      resourceType: data.resourceType,
      resourceIdentifier: data.resourceIdentifier.trim(),
      allowWrites: false,
      writeTargets: [],
      protectedTargets: [],
      reachable: false,
    };

    // A JSON column: store only what is known, never `undefined` keys.
    for (const key of Object.keys(posture) as Array<
      keyof ResourceAiAgentPosture
    >) {
      if (posture[key] === undefined) {
        delete posture[key];
      }
    }

    return posture;
  }

  /*
   * The version string the agent reports, bounded to its ShortText column
   * (an over-long value would fail the whole write); undefined when absent.
   */
  public static normalizeAgentVersion(value: unknown): string | undefined {
    if (typeof value !== "string") {
      return undefined;
    }

    const trimmed: string = value.trim();

    return trimmed ? trimmed.substring(0, ColumnLength.ShortText) : undefined;
  }

  // The longest identity registration accepts for a type.
  public static getMaxIdentifierLength(resourceType: AiResourceType): number {
    return resourceType === AiResourceType.DatabaseServer
      ? MAX_DATABASE_AI_AGENT_IDENTIFIER_LENGTH
      : MAX_RESOURCE_AI_AGENT_IDENTIFIER_LENGTH;
  }

  private getValidResourceType(raw: unknown): AiResourceType {
    const resourceType: AiResourceType | null = parseAiResourceType(raw);

    if (!resourceType) {
      const aliases: string = ALL_AI_RESOURCE_TYPES.map(
        (type: AiResourceType): string => {
          return AI_RESOURCE_TYPE_INFO[type].agentAlias;
        },
      ).join(", ");

      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_type_invalid",
        message: `The agent did not say which kind of resource it serves${
          typeof raw === "string" && raw.trim()
            ? ` ("${raw.trim().substring(0, 64)}" is not one OneUptime knows)`
            : ""
        }. Set ${RESOURCE_AI_AGENT_RESOURCE_TYPE_ENV} on the agent to one of: ${aliases}.`,
      });
    }

    return resourceType;
  }

  private getValidResourceIdentifier(data: {
    resourceType: AiResourceType;
    raw: unknown;
  }): string {
    const info: AiResourceTypeInfo = AI_RESOURCE_TYPE_INFO[data.resourceType];
    const identifier: string =
      typeof data.raw === "string" ? data.raw.trim() : "";
    const variables: string = `${info.identityEnvVars.join(" / ")} (or ${RESOURCE_AI_AGENT_RESOURCE_NAME_ENV})`;

    if (!identifier) {
      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_identifier_invalid",
        message: `The ${info.agentDisplayName} did not say which ${describeResourceInSentence(
          data.resourceType,
        )} it serves. Set ${variables} on the agent.`,
      });
    }

    const limit: number = Service.getMaxIdentifierLength(data.resourceType);

    if (identifier.length > limit) {
      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_identifier_invalid",
        message: `The ${describeResourceInSentence(
          data.resourceType,
        )} identity is ${identifier.length} characters long; the limit is ${limit}. Set a shorter ${variables} on the agent.`,
      });
    }

    /*
     * An XCP-ng pool is matched on its XAPI UUID, which its telemetry
     * carries in lower case: an identity of any other shape would make a
     * pool no telemetry ever reaches.
     */
    if (data.resourceType === AiResourceType.XcpNgPool) {
      if (!UUID_PATTERN.test(identifier)) {
        throw new ResourceAiAgentRegistrationRefusedException({
          reason: "resource_identifier_invalid",
          message: `The ${info.agentDisplayName} said it serves the pool "${identifier.substring(
            0,
            64,
          )}", which is not a pool's UUID. Set ${variables} on the agent to the XAPI UUID of the pool it serves (on the pool's Settings in OneUptime), or leave it unset when Xen Orchestra manages one pool.`,
        });
      }

      return XcpNgTelemetryUtil.normalizePoolIdentifier(identifier);
    }

    return identifier;
  }

  /*
   * The resource the agent names, created when OneUptime has not seen it
   * yet (the agent may register before the collector's first telemetry),
   * then re-read for the AI columns registration needs.
   */
  private async resolveResource(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    identifier: string;
    resourceId: unknown;
    posture: ResourceAiAgentPosture;
    cloudRegistration?: CloudRegistrationContext | undefined;
  }): Promise<ResourceAiAgentResource> {
    if (isCloudAiResourceType(data.resourceType)) {
      const cloudAccountId: ObjectID = await this.resolveCloudAccountId({
        projectId: data.projectId,
        resourceType: data.resourceType,
        identifier: data.identifier,
        resourceId: data.resourceId,
        registration: data.cloudRegistration || { isOwnKey: false },
      });

      const cloudAccount: ResourceAiAgentResource | null =
        await this.findResource({
          projectId: data.projectId,
          resourceType: data.resourceType,
          resourceId: cloudAccountId,
        });

      if (!cloudAccount) {
        throw new BadDataException(
          `The ${describeResourceInSentence(data.resourceType)} could not be resolved.`,
        );
      }

      return cloudAccount;
    }

    if (data.resourceType === AiResourceType.DatabaseServer) {
      const databaseServerId: ObjectID =
        await this.resolveDatabaseServerId(data);

      const databaseServer: ResourceAiAgentResource | null =
        await this.findResource({
          projectId: data.projectId,
          resourceType: data.resourceType,
          resourceId: databaseServerId,
        });

      if (!databaseServer) {
        throw new BadDataException(
          `The ${describeResourceInSentence(data.resourceType)} could not be resolved.`,
        );
      }

      return databaseServer;
    }

    const resourceId: ObjectID = await this.findOrCreateResourceId({
      ...data,
      fresh: false,
    });

    let resource: ResourceAiAgentResource | null = await this.findResource({
      projectId: data.projectId,
      resourceType: data.resourceType,
      resourceId,
    });

    /*
     * The id can come from an in-process memo (HostService keeps a host's
     * id for a minute, and a delete does not clear it) and name a resource
     * deleted since: an operator deleted it while its agent ran, and the
     * agent registers again within seconds. Resolve it once more past the
     * memo, which creates the resource anew, as a first registration does.
     */
    if (!resource) {
      const freshId: ObjectID = await this.findOrCreateResourceId({
        ...data,
        fresh: true,
      });

      if (freshId.toString() !== resourceId.toString()) {
        resource = await this.findResource({
          projectId: data.projectId,
          resourceType: data.resourceType,
          resourceId: freshId,
        });
      }
    }

    if (!resource) {
      throw new BadDataException(
        `The ${describeResourceInSentence(data.resourceType)} could not be resolved.`,
      );
    }

    return resource;
  }

  // The id of the row a named type's identity finds or creates.
  private async findOrCreateResourceId(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    identifier: string;
    fresh: boolean;
  }): Promise<ObjectID> {
    const binding: ResourceAiAgentResourceBinding = Service.getResourceBinding(
      data.resourceType,
    );

    const found: DatabaseBaseModel | null = binding.findOrCreateByIdentity
      ? await binding.findOrCreateByIdentity({
          projectId: data.projectId,
          identifier: data.identifier,
          ...(data.fresh ? { fresh: true } : {}),
        })
      : null;

    if (!found || !found.id) {
      throw new BadDataException(
        `The ${describeResourceInSentence(data.resourceType)} could not be resolved.`,
      );
    }

    return found.id;
  }

  /*
   * The DatabaseServer a Database AI agent serves:
   *
   *  1. a pinned id (DATABASE_SERVER_ID, sent as resourceId — or an identity
   *     that is itself a database id): that row, if it is in this project,
   *     else resource_not_found. Never a fallback to the endpoint: the
   *     operator pinned THAT database.
   *  2. otherwise the endpoint, read from "<system>|<address>[:<port>]"
   *     (the identity the agent sends), else from the posture's details
   *     (databaseSystem, serverAddress, serverPort), and canonicalized
   *     exactly as the Database Agent collector's telemetry is (engine
   *     family, default port, the same stability rules): the row that owns
   *     it, or a new one when the endpoint may create one.
   */
  private async resolveDatabaseServerId(data: {
    projectId: ObjectID;
    identifier: string;
    resourceId: unknown;
    posture: ResourceAiAgentPosture;
  }): Promise<ObjectID> {
    const pinned: string | null = Service.readPinnedDatabaseServerId({
      resourceId: data.resourceId,
      identifier: data.identifier,
    });

    if (pinned !== null) {
      const row: DatabaseServer | null = UUID_PATTERN.test(pinned)
        ? await DatabaseServerService.findByIdInProject(
            data.projectId,
            new ObjectID(pinned),
          )
        : null;

      if (!row || !row.id) {
        throw new ResourceAiAgentRegistrationRefusedException({
          reason: "resource_not_found",
          message: `DATABASE_SERVER_ID "${pinned.substring(
            0,
            64,
          )}" is not a database in this project. Copy the id from the database's page in OneUptime, or unset DATABASE_SERVER_ID to register the database by its endpoint.`,
        });
      }

      return row.id;
    }

    const endpointIdentity: DatabaseEndpointIdentity | null =
      Service.parseDatabaseEndpointIdentity(data.identifier) ||
      Service.readDatabaseEndpointFromPosture(data.posture);

    if (!endpointIdentity) {
      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_identifier_invalid",
        message: `The Database AI agent's identity "${data.identifier.substring(
          0,
          64,
        )}" names neither a database id nor an endpoint. Set DATABASE_SERVER_ID to the database's id in OneUptime, or DATABASE_SYSTEM, DATABASE_SERVER_ADDRESS and DATABASE_SERVER_PORT to its endpoint.`,
      });
    }

    const attributes: Record<string, unknown> = {
      "db.system.name": endpointIdentity.system,
      "server.address": endpointIdentity.address,
      [DATABASE_AGENT_ATTRIBUTE]: "true",
    };

    if (endpointIdentity.port !== null) {
      attributes["server.port"] = String(endpointIdentity.port);
    }

    const resolved: ReturnType<typeof resolveDatabaseFromResourceAttributes> =
      resolveDatabaseFromResourceAttributes({ attributes });

    const endpoint: DatabaseEndpoint | null = resolved?.endpoint || null;

    if (!resolved || !endpoint) {
      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_not_found",
        message: `"${endpointIdentity.address.substring(
          0,
          128,
        )}" is not an address OneUptime can identify a database server by (a loopback or unreadable address). Set DATABASE_SERVER_ADDRESS to the host name your applications use for this database, or DATABASE_SERVER_ID to its id in OneUptime.`,
      });
    }

    const row: DatabaseServer | null =
      await DatabaseServerService.findOrCreateByEndpoint({
        projectId: data.projectId,
        dbSystem: resolved.system,
        endpoint,
        discoverySource: DatabaseServerDiscoverySource.Collector,
        displayName: resolved.displayName || undefined,
        allowCreate: resolved.allowCreate,
        /*
         * An agent registering (every restart, and every refused retry of
         * a duplicate) is no sign the database is in use: it must not
         * restore a database discovery archived for going quiet, nor move
         * its endpoint's last match or weigh its engine.
         */
        isSighting: false,
      });

    if (!row || !row.id) {
      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_not_found",
        message: `No database in this project owns ${formatDatabaseEndpoint(
          endpoint,
        )}, and OneUptime could not add one for it (a private or single-label address, an engine it does not add automatically, or the project's automatic-add budget). Add the database in OneUptime (or wait for its collector to report it), then set DATABASE_SERVER_ID to its id.`,
      });
    }

    return row.id;
  }

  /*
   * The cloud account a Cloud AI agent serves: the account of this project
   * whose cloud and id are the ones the agent's own cloud reported (its
   * identity). Never created — an account is its cloud connection's — so
   * an agent in an account no connection reads is refused, and says so.
   *
   * The setup command also pins the account it was written for
   * (ONEUPTIME_AI_CLOUD_ACCOUNT_ID, sent as resourceId) - and a key of the
   * account's own names it, whatever the body says. The cloud still
   * decides: an agent whose cloud names another account is refused, and
   * the account it was meant for keeps the reason (aiAccessLastError) and
   * says so on its feed (recordRefusedCloudRegistration), so its page says
   * why its agent never connected.
   *
   * An agent that came with the project's ingestion key is refused for an
   * account whose agent connects with a key of its own (since its first
   * connection with one, or Reset agent): agent_key_required, noted on the
   * account the same way.
   */
  private async resolveCloudAccountId(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    identifier: string;
    resourceId: unknown;
    registration: CloudRegistrationContext;
  }): Promise<ObjectID> {
    const provider: CloudCatalogProvider | null = getCloudCatalogProvider(
      data.resourceType,
    );

    if (!provider) {
      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_type_invalid",
        message: "This resource type is not a cloud account.",
      });
    }

    const noun: string = CLOUD_ACCOUNT_NOUNS[provider];
    const identifier: string =
      provider === "azure"
        ? data.identifier.trim().toLowerCase()
        : data.identifier.trim();

    if (!CLOUD_ACCOUNT_ID_PATTERNS[provider].test(identifier)) {
      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_identifier_invalid",
        message: `"${identifier.substring(0, 64)}" is not an ${noun} id. The Cloud AI agent reads its account from its cloud; unset ${AI_RESOURCE_TYPE_INFO[data.resourceType].identityEnvVars.join(" / ")} and ${RESOURCE_AI_AGENT_RESOURCE_NAME_ENV} on the agent, or set one to the ${noun} id.`,
      });
    }

    const account: CloudAccount | null = await CloudAccountService.findAccount({
      projectId: data.projectId,
      provider: provider as CloudProvider,
      accountId: identifier,
    });

    const pinned: string | null =
      typeof data.resourceId === "string" &&
      UUID_PATTERN.test(data.resourceId.trim())
        ? data.resourceId.trim().toLowerCase()
        : null;

    if (pinned && (!account || account.id?.toString() !== pinned)) {
      const meantFor: CloudAccount | null = await CloudAccountService.findOneBy(
        {
          query: { _id: pinned, projectId: data.projectId },
          select: { _id: true, provider: true, accountId: true, name: true },
          props: { isRoot: true },
        },
      );

      if (!meantFor || !meantFor.id) {
        throw new ResourceAiAgentRegistrationRefusedException({
          reason: "resource_not_found",
          message: `The cloud account this Cloud AI agent was set up for is no longer in this OneUptime project. Open the ${noun}'s page under Cloud → Accounts and run the command its "Let AI fix problems" shows.`,
        });
      }

      const intended: string = `${
        CLOUD_ACCOUNT_NOUNS[
          (meantFor.provider as unknown as CloudCatalogProvider) || provider
        ] || noun
      } ${meantFor.accountId || ""}`;
      const message: string = `This Cloud AI agent runs in ${noun} ${identifier}, but its command was written for ${intended}${
        meantFor.name && meantFor.name !== meantFor.accountId
          ? ` ("${meantFor.name}")`
          : ""
      }. Deploy it in ${intended}, or run the command shown on ${noun} ${identifier}'s own page.`;

      await this.recordRefusedCloudRegistration({
        cloudAccountId: meantFor.id,
        message,
        reportedIdentity: `${noun} ${identifier}`,
        registration: data.registration,
      });

      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_not_found",
        message,
      });
    }

    if (!account || !account.id) {
      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "resource_not_found",
        message: `${noun} ${identifier} is not connected to this OneUptime project, and a Cloud AI agent never adds one. Connect it under Cloud → Connect, then restart the agent.`,
      });
    }

    /*
     * The project's ingestion key, for an account whose agent connects with
     * a key of its own: never again. Read fresh, so a key that connected a
     * moment ago, or Reset agent, holds at once.
     */
    if (!data.registration.isOwnKey) {
      const keys: CloudAiAgentKeys | null =
        (await CloudAccountService.findAccountOfAgentKey(account.id))?.keys ||
        null;

      if (isOwnCloudAiAgentKeyRequired(keys)) {
        await this.recordRefusedCloudRegistration({
          cloudAccountId: account.id,
          message: CLOUD_AI_AGENT_INGESTION_KEY_REFUSED_MESSAGE,
          reportedIdentity: `${noun} ${identifier}`,
          registration: data.registration,
        });

        throw new ResourceAiAgentRegistrationRefusedException({
          reason: "agent_key_required",
          message: CLOUD_AI_AGENT_INGESTION_KEY_REFUSED_MESSAGE,
        });
      }
    }

    await this.clearCloudAccountRegistrationError(account.id);

    return account.id;
  }

  /*
   * A Cloud AI agent was refused: the account it was set up for keeps why
   * (aiAccessLastError, which its AI agent page and card show) and says so
   * on its feed, so an admin sees an agent that keeps knocking. Once for
   * each reason: a refusal the account already shows is not written again,
   * however often the agent retries (every few minutes, for as long as it
   * runs). The words are the refusal's and what the agent reported - never
   * a key, which no refusal holds. Best-effort: recording a refusal never
   * turns it into a 500.
   */
  private async recordRefusedCloudRegistration(data: {
    cloudAccountId: ObjectID;
    message: string;
    reportedIdentity: string;
    registration: CloudRegistrationContext;
  }): Promise<void> {
    const kept: string =
      `${CLOUD_AGENT_REGISTRATION_ERROR_PREFIX}${data.message}`.substring(
        0,
        ColumnLength.LongText,
      );

    try {
      const account: CloudAccount | null = await CloudAccountService.findOneBy({
        query: { _id: data.cloudAccountId.toString() },
        select: { _id: true, projectId: true, aiAccessLastError: true },
        props: { isRoot: true },
      });

      if (
        !account ||
        !account.projectId ||
        account.aiAccessLastError === kept
      ) {
        return;
      }

      await CloudAccountService.updateOneById({
        id: data.cloudAccountId,
        data: { aiAccessLastError: kept } as never,
        props: { isRoot: true },
      });

      await CloudAccountFeedService.createCloudAccountFeedItem({
        cloudAccountId: data.cloudAccountId,
        projectId: account.projectId,
        cloudAccountFeedEventType:
          CloudAccountFeedEventType.CloudAccountUpdated,
        displayColor: Amber500,
        feedInfoInMarkdown:
          mdText`⚠️ OneUptime refused a Cloud AI agent that tried to connect as this account's agent: ${data.message}`.toString(),
        moreInformationInMarkdown: FeedMarkdown.join(
          [
            mdText`**Where it says it runs**: ${data.reportedIdentity}`,
            mdText`**Connected with**: ${
              data.registration.isOwnKey
                ? "a key made for this account's agent"
                : "the project's telemetry ingestion key"
            }`,
            mdText`**Agent version**: ${data.registration.agentVersion || "unknown"}`,
          ],
          "\n\n",
        ).toString(),
      });
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not record why a Cloud AI agent could not connect to cloud account ${data.cloudAccountId.toString()}: ${error}`,
      );
    }
  }

  /*
   * The account's key a Cloud AI agent registered with, once its
   * registration is admitted: the agent's key, read again (Reset agent may
   * have revoked it since it was checked), or a pending one, which becomes
   * the agent's key - the key it replaces stops working. A key that no
   * longer works is refused like any wrong key (401). Null for a
   * registration with the project's ingestion key.
   */
  private async takeCloudAiAgentKey(data: {
    key: ResourceAiAgentRegistrationKey | undefined;
    resource: ResourceAiAgentResource;
    now: Date;
  }): Promise<CloudAiAgentKeyTaken | null> {
    if (!data.key) {
      return null;
    }

    if (data.key.cloudAccountId.toString() !== data.resource.id.toString()) {
      throw new NotAuthenticatedException(CLOUD_AI_AGENT_KEY_REFUSED_MESSAGE);
    }

    const taken: CloudAiAgentKeyTaken = await CloudAccountService.useAiAgentKey(
      {
        cloudAccountId: data.key.cloudAccountId,
        hash: data.key.keyHash,
        now: data.now,
      },
    );

    if (!taken.isUsable) {
      throw new NotAuthenticatedException(CLOUD_AI_AGENT_KEY_REFUSED_MESSAGE);
    }

    return taken;
  }

  // Clears that reason once an agent of the account connects.
  private async clearCloudAccountRegistrationError(
    cloudAccountId: ObjectID,
  ): Promise<void> {
    try {
      await CloudAccountService.updateBy({
        query: {
          _id: cloudAccountId.toString(),
          aiAccessLastError: QueryHelper.startsWith(
            CLOUD_AGENT_REGISTRATION_ERROR_PREFIX,
          ),
        },
        data: { aiAccessLastError: null } as never,
        limit: 1,
        skip: 0,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not clear the connection error of cloud account ${cloudAccountId.toString()}: ${error}`,
      );
    }
  }

  /*
   * The database id an agent pinned: its resourceId, else an identity that
   * is itself an id (ONEUPTIME_AI_AGENT_RESOURCE_NAME set to one). Null
   * when neither pins a row; a pinned value that is not a UUID is returned
   * as is, so the caller refuses it rather than silently using the
   * endpoint.
   */
  public static readPinnedDatabaseServerId(data: {
    resourceId: unknown;
    identifier: string;
  }): string | null {
    if (typeof data.resourceId === "string" && data.resourceId.trim()) {
      return data.resourceId.trim().toLowerCase();
    }

    if (UUID_PATTERN.test(data.identifier.trim())) {
      return data.identifier.trim().toLowerCase();
    }

    return null;
  }

  /*
   * "<system>|<address>[:<port>]" (the agent's endpoint identity, the form
   * DatabaseServer.databaseIdentifier takes) as its parts; the address
   * keeps its port (parsed with the rest when it is canonicalized). Null
   * when the value has no system or no address.
   */
  public static parseDatabaseEndpointIdentity(
    identifier: string,
  ): DatabaseEndpointIdentity | null {
    const separator: number = identifier.indexOf("|");

    if (separator <= 0) {
      return null;
    }

    const system: string = identifier.substring(0, separator).trim();
    const address: string = identifier.substring(separator + 1).trim();

    if (!system || !address || address.includes("|")) {
      return null;
    }

    return { system: system.toLowerCase(), address, port: null };
  }

  // The endpoint the agent's posture details describe, or null.
  public static readDatabaseEndpointFromPosture(
    posture: ResourceAiAgentPosture | null | undefined,
  ): DatabaseEndpointIdentity | null {
    const details: Record<string, string | number | boolean | null> =
      posture?.details || {};

    const system: unknown = details["databaseSystem"];
    const address: unknown = details["serverAddress"];
    const port: unknown = details["serverPort"];

    if (
      typeof system !== "string" ||
      !system.trim() ||
      typeof address !== "string" ||
      !address.trim()
    ) {
      return null;
    }

    return {
      system: system.trim().toLowerCase(),
      address: address.trim(),
      port:
        typeof port === "number" &&
        Number.isInteger(port) &&
        port >= 1 &&
        port <= 65535
          ? port
          : null,
    };
  }

  /*
   * An existing row: admitted per getReRegistrationAdmission, or refused
   * with previous_instance_online — which is recorded on the row (when, and
   * why). The row's agent answers it with its next request; one that stays
   * silent for RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS is taken over
   * by the next registration, and one that answers is a second live agent,
   * which the AI agent page warns about. Nothing about the current key is
   * disclosed.
   */
  private async admitReRegistration(data: {
    agent: Model;
    previousAgentKey?: string | undefined;
    resourceType: AiResourceType;
    identifier: string;
    projectId: ObjectID;
  }): Promise<ResourceAiAgentRegistrationAdmission> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const displayName: string =
      AI_RESOURCE_TYPE_INFO[data.resourceType].displayName;

    const admission: ResourceAiAgentRegistrationAdmission | null =
      this.getReRegistrationAdmission({
        agent: data.agent,
        previousAgentKey: data.previousAgentKey,
        now,
      });

    if (admission === "unresponsive") {
      logger.info(
        `ResourceAiAgent: the agent (${data.agent.id?.toString()}) of ${displayName} "${data.identifier}" in project ${data.projectId.toString()} sent nothing for ${RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS} seconds after another agent was refused its place; that agent takes it now.`,
      );
    }

    if (admission) {
      return admission;
    }

    /*
     * The refusal the agent has not answered yet, if any, is when its time
     * to answer started: a later attempt while it is still unanswered leaves
     * the record alone, so retries cannot keep pushing the takeover back.
     */
    const unansweredSince: Date | null = this.getUnansweredRefusalSince(
      data.agent,
    );

    logger.warn(
      `ResourceAiAgent: refused a registration for ${displayName} "${data.identifier}" in project ${data.projectId.toString()}: its agent (${data.agent.id?.toString()}) is online and the request did not present its current key.`,
    );

    if (!unansweredSince) {
      await this.recordRefusedRegistration({
        agentId: data.agent.id!,
        reason: "previous_instance_online",
        refusedAt: now,
      });
    }

    throw this.getPreviousInstanceOnlineRefusal({
      resourceType: data.resourceType,
      identifier: data.identifier,
      retryAfterSeconds: Service.getTakeoverRetryAfterSeconds({
        unansweredSince: unansweredSince || now,
        now,
      }),
    });
  }

  private getPreviousInstanceOnlineRefusal(data: {
    resourceType: AiResourceType;
    identifier: string;
    retryAfterSeconds: number;
  }): ResourceAiAgentRegistrationRefusedException {
    const info: AiResourceTypeInfo = AI_RESOURCE_TYPE_INFO[data.resourceType];

    return new ResourceAiAgentRegistrationRefusedException({
      reason: "previous_instance_online",
      retryAfterSeconds: data.retryAfterSeconds,
      message: `Another ${info.agentDisplayName} for ${describeResourceInSentence(
        data.resourceType,
      )} "${data.identifier}" is online. If it is the one this agent replaces, this agent takes its place as soon as it signs off, or once it has sent nothing for ${RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS} seconds (a container that was removed with rm -f, killed or crashed); the agent retries on its own. If it lasts, make sure only one ${info.agentDisplayName} is installed for "${data.identifier}".`,
    });
  }

  // Best-effort: recording a refusal must never turn it into a 500.
  private async recordRefusedRegistration(data: {
    agentId: ObjectID;
    reason: ResourceAiAgentRegistrationRefusalReason;
    refusedAt: Date;
  }): Promise<void> {
    try {
      await this.updateColumnsByIdWithoutHooks({
        id: data.agentId,
        data: {
          lastRefusedRegistrationAt: data.refusedAt,
          lastRefusedRegistrationReason: data.reason,
        },
      });
      // The agent's next request must see the refusal, to answer it.
      await Service.invalidateAuthCache(data.agentId);
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not record a refused registration on agent ${data.agentId.toString()}: ${error}`,
      );
    }
  }

  /*
   * Bounds what an ingestion key can create (see the caps above). One
   * table serves every resource type, so the caps count every type's
   * agents together. At the cap, agents not heard from in
   * RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS make room first.
   */
  private async assertAgentMayBeCreated(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    identifier: string;
  }): Promise<void> {
    const displayName: string =
      AI_RESOURCE_TYPE_INFO[data.resourceType].displayName;

    let total: number = await this.countAgentsInProject(data.projectId);

    if (
      total >= MAX_RESOURCE_AI_AGENTS_PER_PROJECT &&
      (await this.reclaimLongOfflineAgents(data.projectId)) > 0
    ) {
      total = await this.countAgentsInProject(data.projectId);
    }

    if (total >= MAX_RESOURCE_AI_AGENTS_PER_PROJECT) {
      logger.warn(
        `ResourceAiAgent: refused to create an agent for ${displayName} "${data.identifier}" in project ${data.projectId.toString()}: the project already has ${total} (limit ${MAX_RESOURCE_AI_AGENTS_PER_PROJECT}).`,
      );

      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "agent_cap_reached",
        message: `This project already has ${total} resource AI agents, which is its limit (${MAX_RESOURCE_AI_AGENTS_PER_PROJECT}). An agent not heard from in ${RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS} days makes room for a new one; to make room now, delete the resources you no longer use in OneUptime. The agent connects on its next retry.`,
      });
    }

    const createdInLastHour: number = (
      await this.countBy({
        query: {
          projectId: data.projectId,
          createdAt: QueryHelper.greaterThan(OneUptimeDate.getSomeHoursAgo(1)),
        },
        props: { isRoot: true },
      })
    ).toNumber();

    if (createdInLastHour >= MAX_NEW_RESOURCE_AI_AGENTS_PER_PROJECT_PER_HOUR) {
      logger.warn(
        `ResourceAiAgent: refused to create an agent for ${displayName} "${data.identifier}" in project ${data.projectId.toString()}: ${createdInLastHour} were created in the last hour (limit ${MAX_NEW_RESOURCE_AI_AGENTS_PER_PROJECT_PER_HOUR}).`,
      );

      throw new ResourceAiAgentRegistrationRefusedException({
        reason: "agent_cap_reached",
        message: `${createdInLastHour} resource AI agents connected to this project in the last hour, which is its limit (${MAX_NEW_RESOURCE_AI_AGENTS_PER_PROJECT_PER_HOUR}). The agent connects on a later retry.`,
      });
    }
  }

  private async countAgentsInProject(projectId: ObjectID): Promise<number> {
    return (
      await this.countBy({
        query: { projectId },
        props: { isRoot: true },
      })
    ).toNumber();
  }

  /*
   * Removes the project's agent rows not heard from in
   * RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS; how many. Best-effort: a failure
   * leaves the cap to refuse as before.
   */
  private async reclaimLongOfflineAgents(projectId: ObjectID): Promise<number> {
    try {
      const reclaimed: number = await this.deleteBy({
        query: {
          projectId,
          lastAliveAt: QueryHelper.lessThanOrNull(
            OneUptimeDate.getSomeDaysAgo(RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS),
          ),
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

      if (reclaimed > 0) {
        logger.info(
          `ResourceAiAgent: removed ${reclaimed} agent(s) of project ${projectId.toString()} not heard from in ${RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS} days, to make room for a new one.`,
        );
      }

      return reclaimed;
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not remove the long-offline agents of project ${projectId.toString()}: ${error}`,
      );
      return 0;
    }
  }

  /*
   * Creates the resource's agent row. The database allows one per live
   * resource, so when two agents register for a new resource at once one
   * create loses; that agent is told the other agent is online (it is — it
   * just registered), exactly as if it had arrived a moment later.
   */
  private async createAgentRow(data: {
    row: Model;
    resourceType: AiResourceType;
    identifier: string;
  }): Promise<Model> {
    try {
      return await this.create({
        data: data.row,
        props: { isRoot: true },
      });
    } catch (error) {
      const winner: Model | null = await this.findOneBy({
        query: {
          projectId: data.row.projectId!,
          resourceType: data.resourceType,
          resourceId: data.row.resourceId!,
        },
        select: { _id: true },
        props: { isRoot: true },
      });

      if (!winner) {
        throw error;
      }

      logger.info(
        `ResourceAiAgent: two agents registered for ${
          AI_RESOURCE_TYPE_INFO[data.resourceType].displayName
        } "${data.identifier}" at once; the other one was admitted.`,
      );

      const now: Date = OneUptimeDate.getCurrentDate();

      throw this.getPreviousInstanceOnlineRefusal({
        resourceType: data.resourceType,
        identifier: data.identifier,
        retryAfterSeconds: Service.getTakeoverRetryAfterSeconds({
          unansweredSince: now,
          now,
        }),
      });
    }
  }

  /*
   * ------------------------------------------------------------------
   * The registered agent
   * ------------------------------------------------------------------
   */

  /*
   * The agent a request's id and key belong to, or null. Every request
   * after registration is authenticated here: the key's sha256 must match
   * the row's hash (timing-safe). A reset row (null hash) matches nothing,
   * and an unknown id costs the same comparison as a wrong key. The row is
   * returned without its key hash.
   *
   * A request authenticated here also answers a refusal the agent has not
   * answered yet (answerRefusedRegistration): it is running, so the agent
   * refused its place does not take it.
   */
  @CaptureSpan()
  public async authenticate(data: {
    agentId: ObjectID | string;
    agentKey: string;
  }): Promise<Model | null> {
    const agentId: string =
      typeof data.agentId === "string"
        ? data.agentId
        : data.agentId?.toString() || "";

    if (
      !agentId ||
      !ObjectID.isValidUUID(agentId) ||
      typeof data.agentKey !== "string" ||
      !data.agentKey
    ) {
      return null;
    }

    const cached: Model | null = await Service.readCachedAgent({
      agentId,
      agentKey: data.agentKey,
    });

    if (cached) {
      return cached;
    }

    const agent: Model | null = await this.findOneBy({
      query: { _id: agentId },
      select: { ...RESOURCE_AI_AGENT_SELECT_WITHOUT_KEY, keyHash: true },
      props: { isRoot: true },
    });

    const storedKeyHash: string | undefined = agent?.keyHash;
    const matches: boolean = Service.doesKeyMatchHash(
      data.agentKey,
      storedKeyHash || UNMATCHABLE_KEY_HASH,
    );

    if (!agent || !matches) {
      return null;
    }

    delete agent.keyHash;

    await this.answerRefusedRegistration(agent);

    // Not while a refusal is unanswered: the next request must answer it.
    if (storedKeyHash && !this.getUnansweredRefusalSince(agent)) {
      await Service.cacheAgent({ agentId, keyHash: storedKeyHash, agent });
    }

    return agent;
  }

  /*
   * The agent authenticate answered last for this id, when the key matches
   * the cached hash; null on a miss, another key, or a cache that cannot be
   * read (the caller then reads Postgres).
   */
  private static async readCachedAgent(data: {
    agentId: string;
    agentKey: string;
  }): Promise<Model | null> {
    if (!Redis.isConnected()) {
      return null;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return null;
    }

    try {
      const rawCached: string | null = await client.get(
        Service.getAuthCacheKey(data.agentId),
      );

      if (!rawCached) {
        return null;
      }

      const parsed: CachedResourceAiAgentAuthEntry = JSON.parse(
        rawCached,
      ) as CachedResourceAiAgentAuthEntry;

      if (
        !parsed ||
        !parsed.agent ||
        !Service.doesKeyMatchHash(data.agentKey, parsed.keyHash)
      ) {
        return null;
      }

      const cached: CachedResourceAiAgentAuthEntry["agent"] = parsed.agent;
      const agent: Model = new Model();
      agent._id = cached._id;

      if (cached.createdAt) {
        agent.createdAt = new Date(cached.createdAt);
      }
      if (cached.updatedAt) {
        agent.updatedAt = new Date(cached.updatedAt);
      }
      if (cached.projectId) {
        agent.projectId = new ObjectID(cached.projectId);
      }
      if (cached.resourceType !== undefined) {
        agent.resourceType = cached.resourceType as AiResourceType;
      }
      if (cached.resourceId) {
        agent.resourceId = new ObjectID(cached.resourceId);
      }
      if (cached.resourceIdentifier !== undefined) {
        agent.resourceIdentifier = cached.resourceIdentifier;
      }
      if (cached.agentVersion !== undefined) {
        agent.agentVersion = cached.agentVersion;
      }
      if (cached.posture !== undefined) {
        agent.posture = cached.posture;
      }
      if (cached.lastAliveAt) {
        agent.lastAliveAt = new Date(cached.lastAliveAt);
      }
      if (cached.connectionStatus !== undefined) {
        agent.connectionStatus =
          cached.connectionStatus as ResourceAiAgentConnectionStatus;
      }
      if (cached.lastRegisteredAt) {
        agent.lastRegisteredAt = new Date(cached.lastRegisteredAt);
      }
      if (cached.registeredWithIngestionKeyId) {
        agent.registeredWithIngestionKeyId = new ObjectID(
          cached.registeredWithIngestionKeyId,
        );
      }
      if (cached.lastRefusedRegistrationAt) {
        agent.lastRefusedRegistrationAt = new Date(
          cached.lastRefusedRegistrationAt,
        );
      }
      if (cached.lastRefusedRegistrationReason !== undefined) {
        agent.lastRefusedRegistrationReason =
          cached.lastRefusedRegistrationReason as ResourceAiAgentRegistrationRefusalReason;
      }

      return agent;
    } catch (err) {
      logger.debug(
        `ResourceAiAgentService auth cache read skipped: ${String(err)}`,
      );
      return null;
    }
  }

  // Keep an authenticated agent for RESOURCE_AI_AGENT_AUTH_CACHE_TTL_SECONDS.
  private static async cacheAgent(data: {
    agentId: string;
    keyHash: string;
    agent: Model;
  }): Promise<void> {
    if (!Redis.isConnected()) {
      return;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return;
    }

    const { agent } = data;

    try {
      const entry: CachedResourceAiAgentAuthEntry = {
        keyHash: data.keyHash,
        agent: {
          _id: agent._id?.toString() || data.agentId,
          createdAt: toIsoString(agent.createdAt) || undefined,
          updatedAt: toIsoString(agent.updatedAt) || undefined,
          projectId: agent.projectId?.toString(),
          resourceType: agent.resourceType,
          resourceId: agent.resourceId?.toString(),
          resourceIdentifier: agent.resourceIdentifier,
          agentVersion: agent.agentVersion,
          posture: agent.posture,
          lastAliveAt: toIsoString(agent.lastAliveAt) || undefined,
          connectionStatus: agent.connectionStatus,
          lastRegisteredAt: toIsoString(agent.lastRegisteredAt) || undefined,
          registeredWithIngestionKeyId:
            agent.registeredWithIngestionKeyId?.toString(),
          lastRefusedRegistrationAt:
            toIsoString(agent.lastRefusedRegistrationAt) || undefined,
          lastRefusedRegistrationReason: agent.lastRefusedRegistrationReason,
        },
      };

      await client.set(
        Service.getAuthCacheKey(data.agentId),
        JSON.stringify(entry),
        "EX",
        RESOURCE_AI_AGENT_AUTH_CACHE_TTL_SECONDS,
      );
    } catch (err) {
      logger.debug(
        `ResourceAiAgentService auth cache write skipped: ${String(err)}`,
      );
    }
  }

  /*
   * The agent was heard from after another agent was refused its place
   * (getUnansweredRefusalSince): lastAliveAt is stamped now, which answers
   * the refusal. One hook-free write, and only while a refusal is
   * unanswered — an ordinary request writes nothing. The stamp is never
   * earlier than the refusal it answers: the refusal was read before it,
   * so another server's clock running behind cannot leave it unanswered.
   * Best-effort: a failed write never fails the agent's request.
   */
  private async answerRefusedRegistration(agent: Model): Promise<void> {
    const refusedAt: Date | null = this.getUnansweredRefusalSince(agent);

    if (!refusedAt || !agent.id) {
      return;
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const answeredAt: Date =
      now.getTime() > refusedAt.getTime() ? now : refusedAt;

    try {
      await this.updateColumnsByIdWithoutHooks({
        id: agent.id,
        data: { lastAliveAt: answeredAt },
      });

      agent.lastAliveAt = answeredAt;
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not record that agent ${agent.id.toString()} answered a refused registration: ${error}`,
      );
    }
  }

  /*
   * A heartbeat from the authenticated agent: it is alive and connected,
   * and this is what it can do now. The posture is stored the way
   * registration stores it (validated, with the resource type and the
   * identity the agent registered with forced); a heartbeat without one
   * keeps the stored posture.
   *
   * When the agent's write access appears (it was restarted with
   * ONEUPTIME_AI_ALLOW_WRITES=true) on a resource nobody configured, the
   * first-connection defaults apply again, so fixes move from Off to "Ask
   * for approval" without anyone visiting the AI agent page.
   *
   * This runs every 30 seconds per resource, so a normal heartbeat is one
   * UPDATE without hooks and no read: the agent row holds the identity it
   * registered with. The resource row is read only every
   * RESOURCE_AI_AGENT_RESOURCE_CHECK_INTERVAL_MS (is it still there?) and
   * when write access just appeared. An agent whose resource is gone is
   * retired: its row is deleted and the heartbeat answered 401, so the
   * agent registers again and is attached to whatever row its identity
   * resolves to now.
   */
  @CaptureSpan()
  public async heartbeat(data: {
    // The row authenticate returned for this request.
    agent: Model;
    agentVersion?: string | undefined;
    posture?: unknown;
    now?: Date | undefined;
  }): Promise<void> {
    const agentId: ObjectID | null = data.agent.id;

    if (!agentId) {
      throw new BadDataException("The agent is missing its id.");
    }

    const now: Date = data.now || OneUptimeDate.getCurrentDate();

    let resource: ResourceAiAgentResource | null | undefined = undefined;

    if (this.isResourceCheckDue(agentId.toString(), now)) {
      resource = await this.findAgentResourceSafely(data.agent);

      if (resource === null) {
        await this.retireAgentOfGoneResource(data.agent);

        throw new NotAuthenticatedException(
          `This agent's ${
            isAiResourceType(data.agent.resourceType)
              ? describeResourceInSentence(data.agent.resourceType)
              : "resource"
          } no longer exists in OneUptime. Register again.`,
        );
      }
    }

    const storedPosture: ResourceAiAgentPosture | null =
      parseResourceAiAgentPosture(data.agent.posture);

    const isPostureReported: boolean = Boolean(
      data.posture &&
        typeof data.posture === "object" &&
        !Array.isArray(data.posture),
    );

    const resourceType: AiResourceType | null = isAiResourceType(
      data.agent.resourceType,
    )
      ? data.agent.resourceType
      : null;

    const identifier: string =
      data.agent.resourceIdentifier?.trim() ||
      storedPosture?.resourceIdentifier?.trim() ||
      "";

    /*
     * The identity is the registered one, never the body's; a row that
     * somehow lacks it keeps its stored posture rather than trusting one.
     */
    const posture: ResourceAiAgentPosture | undefined =
      isPostureReported && resourceType && identifier
        ? this.buildStoredPosture({
            reported: data.posture,
            resourceType,
            resourceIdentifier: identifier,
          })
        : undefined;

    const agentVersion: string | undefined = Service.normalizeAgentVersion(
      data.agentVersion,
    );

    const update: JSONObject = {
      lastAliveAt: now,
      connectionStatus: "connected",
    };

    if (posture) {
      update["posture"] = posture as unknown as JSONObject;
    }

    if (agentVersion) {
      update["agentVersion"] = agentVersion;
    }

    /*
     * Whether the agent is coming back: it had signed off, or had not
     * been heard from within the alive window, as the row read before this
     * heartbeat says.
     */
    const isComingBack: boolean = !this.isOnline(data.agent, now);

    await this.updateColumnsByIdWithoutHooks({
      id: agentId,
      data: update as never,
    });

    /*
     * The cached row (authenticate) read the agent as gone, or holds the
     * posture this heartbeat replaced: the next request reads it again.
     */
    if (isComingBack || posture) {
      await Service.invalidateAuthCache(agentId);
    }

    if (isComingBack && data.agent.projectId && data.agent.resourceId) {
      this.decideAgainOnceConnected({
        projectId: data.agent.projectId,
        resourceId: data.agent.resourceId,
      });
    }

    /*
     * What AI may do, as the agent reports it: applied when it differs from
     * what the agent reported last, and re-checked whenever the periodic
     * check above read the resource anyway (something else may have moved
     * its settings). A new .env restarts the agent, which registers again
     * and applies it at once.
     */
    const reportedSettings: AgentAiSettings | undefined = posture?.aiSettings;

    if (
      reportedSettings &&
      (resource ||
        !isSameAgentAiSettings(reportedSettings, storedPosture?.aiSettings))
    ) {
      const current: ResourceAiAgentResource | null | undefined =
        resource || (await this.findAgentResourceSafely(data.agent));

      if (current) {
        resource = current;

        const settingsApplied: ResourceAiAgentSettingsApplied | null =
          await this.applyReportedAiSettingsSafely({
            resource: current,
            reported: reportedSettings,
          });

        if (Service.didApplyAiSettings(settingsApplied)) {
          await this.writeAiSettingsFeedItem({
            resource: current,
            applied: settingsApplied!,
          });
        }

        // The agent decides; the first-connection defaults never apply.
        if (
          settingsApplied &&
          isAgentAiSettingsSourceAgent(settingsApplied.source)
        ) {
          return;
        }
      }
    }

    const writesAppeared: boolean =
      posture?.allowWrites === true && storedPosture?.allowWrites !== true;

    if (!writesAppeared || !posture) {
      return;
    }

    // The defaults read the resource's current AI settings.
    resource = resource || (await this.findAgentResource(data.agent));

    if (!resource) {
      return;
    }

    // The liveness is written; a failure here must not fail the heartbeat.
    const defaultsApplied: ResourceAiAgentDefaultsApplied =
      await this.applyFirstConnectionDefaultsSafely({
        resource,
        allowWrites: true,
      });

    if (Service.didApplyDefaults(defaultsApplied)) {
      await this.writeDefaultsFeedItem({ resource, posture, defaultsApplied });
    }
  }

  // The agent's own resource (in its project, as root), or null.
  public async findAgentResource(
    agent: Pick<Model, "resourceType" | "resourceId" | "projectId">,
  ): Promise<ResourceAiAgentResource | null> {
    if (
      !isAiResourceType(agent.resourceType) ||
      !agent.resourceId ||
      !agent.projectId
    ) {
      return null;
    }

    return await this.findResource({
      projectId: agent.projectId,
      resourceType: agent.resourceType,
      resourceId: agent.resourceId,
    });
  }

  /*
   * findAgentResource for the heartbeat's periodic check: a failed read is
   * "not known" (undefined), never "gone" — only a read that found nothing
   * retires an agent.
   */
  private async findAgentResourceSafely(
    agent: Model,
  ): Promise<ResourceAiAgentResource | null | undefined> {
    try {
      return await this.findAgentResource(agent);
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not check the resource of agent ${agent.id?.toString()}; the next check tries again: ${error}`,
      );
      return undefined;
    }
  }

  /*
   * The resource of this agent is gone: the agent row goes too (the agent
   * registers again and gets a row for whatever its identity resolves to
   * now). Jobs still targeted at the row lose their target (the foreign key
   * sets it null) and time out unclaimed. Best-effort: a failed delete is
   * logged, and the next check tries again.
   */
  private async retireAgentOfGoneResource(agent: Model): Promise<void> {
    logger.info(
      `ResourceAiAgent: agent ${agent.id?.toString()} serves ${String(
        agent.resourceType,
      )} ${agent.resourceId?.toString()}, which no longer exists; removing the agent row so the agent registers again.`,
    );

    try {
      await this.deleteOneBy({
        query: {
          _id: agent.id!.toString(),
          ...(agent.projectId ? { projectId: agent.projectId } : {}),
        },
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not remove agent ${agent.id?.toString()} of a deleted resource: ${error}`,
      );
    }
  }

  /*
   * At most one resource check per interval per agent in this process.
   * Stamped before the check runs, so heartbeats that overlap it do not
   * start a second one.
   */
  private isResourceCheckDue(agentId: string, now: Date): boolean {
    const lastCheckedAt: number | undefined =
      this.resourceCheckedAt.get(agentId);

    if (
      lastCheckedAt !== undefined &&
      now.getTime() - lastCheckedAt <
        RESOURCE_AI_AGENT_RESOURCE_CHECK_INTERVAL_MS
    ) {
      return false;
    }

    // Bounded: a long-lived process forgets old agents rather than growing.
    if (this.resourceCheckedAt.size >= MAX_RESOURCE_CHECKS_REMEMBERED) {
      this.resourceCheckedAt.clear();
    }

    this.resourceCheckedAt.set(agentId, now.getTime());

    return true;
  }

  /*
   * The agent signing off on a clean shutdown. lastAliveAt is left alone
   * (it is when the agent was last heard from); the disconnected status is
   * what lets its replacement container register at once instead of
   * waiting for the alive window to lapse, and what makes the AI agent page
   * say "Offline" straight away. Its next heartbeat or registration flips
   * it back.
   */
  @CaptureSpan()
  public async markDisconnected(data: {
    resourceAiAgentId: ObjectID;
  }): Promise<void> {
    if (!data.resourceAiAgentId) {
      throw new BadDataException("resourceAiAgentId is required");
    }

    await this.updateColumnsByIdWithoutHooks({
      id: data.resourceAiAgentId,
      data: { connectionStatus: "disconnected" },
    });
    await Service.invalidateAuthCache(data.resourceAiAgentId);
  }

  /*
   * An admin's "Reset agent" on the resource's AI agent page: the agent's
   * key stops working at once (keyHash null matches nothing) and the row
   * reads as disconnected. The real agent fails authentication on its next
   * request, registers again and — the row being reset — is admitted, so it
   * comes back by itself within a few minutes. Whoever else held the key
   * (an agent that registered with a leaked ingestion key) is locked out
   * the same way; rotating that ingestion key keeps it out. The caller
   * checks the user may do this (see the resource AI access API).
   *
   * The reset is recorded on the resource, by whoever reset it
   * (AiAgentResetAuditLog): the agent's own row is what it reports, which
   * the audit log leaves out.
   */
  @CaptureSpan()
  public async resetAgent(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    resourceId: ObjectID;
    // Who reset it: the route's props. None for OneUptime's own reset.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<void> {
    const userId: ObjectID | undefined = data.props?.userId || undefined;
    const info: AiResourceTypeInfo | undefined = isAiResourceType(
      data.resourceType,
    )
      ? AI_RESOURCE_TYPE_INFO[data.resourceType]
      : undefined;

    if (!info) {
      throw new BadDataException("This is not a resource type with AI agents.");
    }

    const agent: Model | null = await this.findAgentForResource({
      projectId: data.projectId,
      resourceType: data.resourceType,
      resourceId: data.resourceId,
    });

    if (!agent || !agent.id) {
      throw new BadDataException(
        `This ${describeResourceInSentence(data.resourceType)} has no ${
          info.agentDisplayName
        } to reset.`,
      );
    }

    await this.updateOneById({
      id: agent.id,
      data: {
        keyHash: null,
        connectionStatus: "disconnected",
      } as never,
      props: { isRoot: true },
    });

    const resetAt: Date = OneUptimeDate.getCurrentDate();

    /*
     * A Cloud AI agent comes back only with a new key of its account's:
     * every key it had stops working, and the project's ingestion key no
     * longer connects it either.
     */
    const isCloudAgent: boolean = isCloudAiResourceType(data.resourceType);

    if (isCloudAgent) {
      await CloudAccountService.revokeAiAgentKeys({
        cloudAccountId: data.resourceId,
        now: resetAt,
      });
    }

    // On the resource's own Audit Logs, by whoever reset it.
    await AiAgentResetAuditLog.record({
      service: Service.getResourceBinding(data.resourceType).getService(),
      resourceId: data.resourceId,
      resetAt: resetAt,
      props: data.props,
    });

    logger.info(
      `ResourceAiAgent: the ${info.agentDisplayName} of ${info.displayName} ${data.resourceId.toString()} in project ${data.projectId.toString()} was reset${
        userId ? ` by user ${userId.toString()}` : ""
      }.`,
    );

    const resetBy: MarkdownText = userId
      ? await this.getUserMarkdownForFeed({
          userId: userId,
          projectId: data.projectId,
        })
      : FeedMarkdown.empty();

    await Service.getResourceBinding(data.resourceType).writeFeedItem({
      resourceId: data.resourceId,
      projectId: data.projectId,
      displayColor: Blue500,
      feedInfoInMarkdown: isCloudAgent
        ? mdText`🔄 The ${info.agentDisplayName} was reset${
            !resetBy.isEmpty() ? mdText` by **${resetBy}**` : ""
          }. Its key no longer works, and it stays disconnected until its setup command runs again: Change on the ${describeResourceInSentence(
            data.resourceType,
          )}'s AI agent page shows it, with a new key.`.toString()
        : mdText`🔄 The ${info.agentDisplayName} was reset${
            !resetBy.isEmpty() ? mdText` by **${resetBy}**` : ""
          }. It reconnects on its own within a few minutes.`.toString(),
      moreInformationInMarkdown:
        mdText`**Agent**: ${info.agentDisplayName} (${agent.id.toString()})`.toString(),
      ...(userId ? { userId: userId } : {}),
    });
  }

  /*
   * The agent rows of a resource, removed — for a resource's delete path:
   * ResourceAiAgent.resourceId has no foreign key, so nothing else removes
   * them. Jobs still targeted at them lose their target (SET NULL). Returns
   * how many rows went.
   */
  @CaptureSpan()
  public async deleteAgentsForResources(data: {
    resourceType: AiResourceType;
    resourceIds: Array<ObjectID>;
    projectId?: ObjectID | undefined;
  }): Promise<number> {
    if (!isAiResourceType(data.resourceType) || data.resourceIds.length === 0) {
      return 0;
    }

    return await this.deleteBy({
      query: {
        resourceType: data.resourceType,
        resourceId: QueryHelper.any(
          data.resourceIds.map((id: ObjectID): string => {
            return id.toString();
          }),
        ),
        ...(data.projectId ? { projectId: data.projectId } : {}),
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });
  }

  /*
   * The user's name as a feed link, or nothing when it cannot be had (no such
   * user, or the lookup failed). Only ever wording: the action it describes
   * is already done, so a failed lookup must not fail it.
   */
  private async getUserMarkdownForFeed(data: {
    userId: ObjectID;
    projectId: ObjectID;
  }): Promise<MarkdownText> {
    try {
      return await UserService.getUserMarkdownString(data);
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not look up user ${data.userId.toString()} for a feed item: ${error}`,
      );
      return FeedMarkdown.empty();
    }
  }

  /*
   * ------------------------------------------------------------------
   * Feed
   * ------------------------------------------------------------------
   */

  // What the agent may change, in the feed's words.
  public static describeWriteAccess(
    posture: Pick<ResourceAiAgentPosture, "allowWrites" | "writeTargets">,
  ): string {
    if (posture.allowWrites !== true) {
      return "read-only";
    }

    return `can make changes ${Service.describeWriteScope(posture)}`;
  }

  // Which targets a writing agent may change: its globs, or any.
  public static describeWriteScope(
    posture: Pick<ResourceAiAgentPosture, "writeTargets">,
  ): string {
    const targets: Array<string> = posture.writeTargets || [];

    return targets.length > 0
      ? `to ${targets.join(", ")}`
      : "to anything but its protected targets";
  }

  /*
   * How the agent's AI settings change, at the end of a feed item that says
   * what they are now: where the agent runs (its .env) for an agent a person
   * runs, or its setup command for a Cloud AI agent - which that command
   * started in the account, with these settings, and which the account's AI
   * agent page writes again under Change.
   */
  public static describeHowAgentAiSettingsChange(data: {
    resourceType: AiResourceType;
    noun: string;
  }): string {
    if (isCloudAiResourceType(data.resourceType)) {
      return `To change it, run the agent's setup command again with other choices: Change on the ${data.noun}'s AI agent page shows it.`;
    }

    return `Change it with ${AI_INVESTIGATION_ENV} and ${AI_FIXES_ENV} where the agent runs; the ${data.noun}'s AI agent page shows how.`;
  }

  /*
   * Where the agent's configuration set what AI may do, under a feed item
   * that says what moved: the same split, in Markdown.
   */
  public static describeWhereAgentAiSettingsAreSet(data: {
    resourceType: AiResourceType;
    noun: string;
  }): string {
    if (isCloudAiResourceType(data.resourceType)) {
      return mdText`Set by the agent's setup command, with **${AI_INVESTIGATION_ENV}** and **${AI_FIXES_ENV}**. To change them, run it again with other choices: Change on the ${data.noun}'s AI agent page shows it.`.toString();
    }

    return mdText`Set with **${AI_INVESTIGATION_ENV}** and **${AI_FIXES_ENV}** where the agent runs. The ${data.noun}'s AI agent page shows them, with how to change them.`.toString();
  }

  /*
   * A Cloud AI agent connected with a key made for it since it last did -
   * its setup command ran again: the key it replaced, or the project's
   * ingestion key, no longer connects it. Nothing for an account's first
   * agent, whose connected item says it connected.
   *
   * An agent moving over from the ingestion key leaves that key behind,
   * and it still sends telemetry for the whole project: Show details names
   * it (never its secret), so whoever made it for the agent alone knows
   * which one to delete.
   */
  private async writeNewKeyFeedItem(data: {
    resource: ResourceAiAgentResource;
    keyTaken: CloudAiAgentKeyTaken;
    // The ingestion key the agent connected with before, when it did.
    previousIngestionKeyId: ObjectID | null;
    isFirstConnection: boolean;
  }): Promise<void> {
    if (
      data.isFirstConnection &&
      !data.keyTaken.replacedAgentKey &&
      !data.previousIngestionKeyId
    ) {
      return;
    }

    const info: AiResourceTypeInfo =
      AI_RESOURCE_TYPE_INFO[data.resource.resourceType];
    const madeBy: MarkdownText = data.keyTaken.madeByUserId
      ? await this.getUserMarkdownForFeed({
          userId: new ObjectID(data.keyTaken.madeByUserId),
          projectId: data.resource.projectId,
        })
      : FeedMarkdown.empty();
    const made: MarkdownText = !madeBy.isEmpty()
      ? mdText`, made by **${madeBy}**`
      : FeedMarkdown.empty();

    const leftBehind: string | undefined =
      !data.keyTaken.replacedAgentKey && data.previousIngestionKeyId
        ? await this.describeIngestionKeyLeftBehind(data.previousIngestionKeyId)
        : undefined;

    await Service.getResourceBinding(data.resource.resourceType).writeFeedItem({
      resourceId: data.resource.id,
      projectId: data.resource.projectId,
      displayColor: Blue500,
      feedInfoInMarkdown: data.keyTaken.replacedAgentKey
        ? mdText`🔑 The ${info.agentDisplayName} connected with a new key${made}. The key it connected with before no longer works.`.toString()
        : mdText`🔑 The ${info.agentDisplayName} now connects with a key of its own${made}, which connects this agent and nothing else. The project's telemetry ingestion key no longer connects it.`.toString(),
      ...(leftBehind ? { moreInformationInMarkdown: leftBehind } : {}),
    });
  }

  /*
   * The ingestion key a Cloud AI agent no longer connects with, by its name
   * (never its secret), with what to do about it: it still sends telemetry
   * for the whole project. Undefined when it is gone or cannot be read - the
   * agent connected all the same.
   */
  private async describeIngestionKeyLeftBehind(
    ingestionKeyId: ObjectID,
  ): Promise<string | undefined> {
    try {
      const key: TelemetryIngestionKey | null =
        await TelemetryIngestionKeyService.findOneById({
          id: ingestionKeyId,
          select: { _id: true, name: true },
          props: { isRoot: true },
        });
      const name: string = (key?.name || "").trim();

      if (!name) {
        return undefined;
      }

      return FeedMarkdown.join(
        [
          mdText`**Ingestion key it connected with before**: ${name}`,
          mdText`That key still sends telemetry for the whole project. If nothing else uses it, delete it under Project Settings → Telemetry & APM → Ingestion Keys.`,
        ],
        "\n\n",
      ).toString();
    } catch (error) {
      logger.error(
        `ResourceAiAgent: could not read the ingestion key ${ingestionKeyId.toString()} a Cloud AI agent connected with before: ${error}`,
      );
      return undefined;
    }
  }

  // The first successful registration of a resource's agent. Best-effort.
  private async writeConnectedFeedItem(data: {
    resource: ResourceAiAgentResource;
    agentId: ObjectID;
    posture: ResourceAiAgentPosture;
    agentVersion?: string | undefined;
    defaultsApplied: ResourceAiAgentDefaultsApplied;
    settingsApplied?: ResourceAiAgentSettingsApplied | null | undefined;
  }): Promise<void> {
    const info: AiResourceTypeInfo =
      AI_RESOURCE_TYPE_INFO[data.resource.resourceType];
    const noun: string = describeResourceInSentence(data.resource.resourceType);

    const isInvestigationOn: boolean =
      data.resource.isAiInvestigationEnabled === true ||
      data.defaultsApplied.turnedOnInvestigation;

    const sentences: Array<string> = [
      `🤖 The ${info.agentDisplayName} connected (${Service.describeWriteAccess(
        data.posture,
      )}).`,
    ];

    if (
      data.settingsApplied &&
      isAgentAiSettingsSourceAgent(data.settingsApplied.source)
    ) {
      sentences.push(
        `What AI may do here follows the agent's ${
          data.settingsApplied.source === "agent_configuration"
            ? "configuration"
            : "defaults"
        }: investigation ${isInvestigationOn ? "on" : "off"}, fixes ${
          AGENT_AI_FIXES_LABELS[
            parseResourceAiRemediationMode(data.resource.aiRemediationMode)
          ]
        }. ${Service.describeHowAgentAiSettingsChange({
          resourceType: data.resource.resourceType,
          noun,
        })}`,
      );
    } else {
      sentences.push(
        isInvestigationOn
          ? `AI can now use it to investigate this ${noun}.`
          : `Investigating through the agent is off for this ${noun}; turn it on on the ${noun}'s AI agent page.`,
      );
    }

    if (data.defaultsApplied.remediationMode) {
      sentences.push(
        `Fixes are set to "Ask for approval", because the agent allows changes (${RESOURCE_AI_ALLOW_WRITES_ENV}=true).`,
      );
    }

    const reachability: string = data.posture.reachable
      ? "yes"
      : `no${data.posture.reachError ? ` (${data.posture.reachError})` : ""}`;

    await Service.getResourceBinding(data.resource.resourceType).writeFeedItem({
      resourceId: data.resource.id,
      projectId: data.resource.projectId,
      displayColor: Green500,
      feedInfoInMarkdown: FeedMarkdown.join(sentences, " ").toString(),
      moreInformationInMarkdown: FeedMarkdown.join(
        [
          mdText`**Agent**: ${info.agentDisplayName} (${data.agentId.toString()})`,
          mdText`**Identity**: \`${data.posture.resourceIdentifier}\``,
          mdText`**Agent version**: ${data.agentVersion || "unknown"}`,
          mdText`**Version**: ${data.posture.toolVersion || "not detected"}`,
          mdText`**Reachable**: ${reachability}`,
        ],
        "\n\n",
      ).toString(),
    });
  }

  /*
   * The agent's settings changed what AI may do on the resource (a new
   * ONEUPTIME_AI_INVESTIGATION / ONEUPTIME_AI_FIXES). A setting never
   * changes silently: the item says what moved and where it is set.
   */
  private async writeAiSettingsFeedItem(data: {
    resource: ResourceAiAgentResource;
    applied: ResourceAiAgentSettingsApplied;
  }): Promise<void> {
    const info: AiResourceTypeInfo =
      AI_RESOURCE_TYPE_INFO[data.resource.resourceType];
    const noun: string = describeResourceInSentence(data.resource.resourceType);
    const changes: Array<string> = [];

    if (data.applied.investigation) {
      changes.push(
        `investigation ${data.applied.investigation.from ? "on" : "off"} → ${
          data.applied.investigation.to ? "on" : "off"
        }`,
      );
    }

    if (data.applied.remediationMode) {
      changes.push(
        `fixes ${AGENT_AI_FIXES_LABELS[data.applied.remediationMode.from]} → ${
          AGENT_AI_FIXES_LABELS[data.applied.remediationMode.to]
        }`,
      );
    }

    if (changes.length === 0) {
      return;
    }

    await Service.getResourceBinding(data.resource.resourceType).writeFeedItem({
      resourceId: data.resource.id,
      projectId: data.resource.projectId,
      displayColor: Blue500,
      feedInfoInMarkdown: mdText`🤖 The ${info.agentDisplayName}'s ${
        data.applied.source === "agent_configuration"
          ? "configuration"
          : "defaults"
      } changed what AI may do on this ${noun}: ${FeedMarkdown.join(changes, "; ")}.`.toString(),
      moreInformationInMarkdown:
        data.applied.source === "agent_configuration"
          ? Service.describeWhereAgentAiSettingsAreSet({
              resourceType: data.resource.resourceType,
              noun,
            })
          : mdText`Neither **${AI_INVESTIGATION_ENV}** nor **${AI_FIXES_ENV}** is set where the agent runs, so its defaults apply: investigation on, and fixes Ask for approval when it may change things (${RESOURCE_AI_ALLOW_WRITES_ENV}=true), else Off. Set them to choose; the ${noun}'s AI agent page shows how.`.toString(),
    });
  }

  /*
   * The first-connection defaults changed a setting after the first
   * connection (the agent re-registered with write access, or its write
   * access appeared on a heartbeat). A setting never changes silently.
   */
  private async writeDefaultsFeedItem(data: {
    resource: ResourceAiAgentResource;
    posture: ResourceAiAgentPosture;
    defaultsApplied: ResourceAiAgentDefaultsApplied;
  }): Promise<void> {
    const info: AiResourceTypeInfo =
      AI_RESOURCE_TYPE_INFO[data.resource.resourceType];
    const noun: string = describeResourceInSentence(data.resource.resourceType);
    const sentences: Array<string> = [];

    if (data.defaultsApplied.turnedOnInvestigation) {
      sentences.push(
        `AI can now use the ${info.agentDisplayName} to investigate this ${noun}.`,
      );
    }

    if (data.defaultsApplied.remediationMode) {
      sentences.push(
        `The ${info.agentDisplayName} can now make changes ${Service.describeWriteScope(
          data.posture,
        )}, so fixes are set to "Ask for approval".`,
      );
    }

    sentences.push(
      `Nobody had chosen AI settings for this ${noun} yet; change them on the ${noun}'s AI agent page.`,
    );

    await Service.getResourceBinding(data.resource.resourceType).writeFeedItem({
      resourceId: data.resource.id,
      projectId: data.resource.projectId,
      displayColor: Blue500,
      feedInfoInMarkdown:
        mdText`🤖 ${FeedMarkdown.join(sentences, " ")}`.toString(),
    });
  }
}

export default new Service();
