import ProjectMilestoneService from "./ProjectMilestoneService";
import TrialFeatureGate, {
  getHeldBackMonitorFeature,
  getHeldBackMonitorUse,
  TrialHeldBackFeature,
} from "../Utils/Billing/TrialFeatureGate";
import ActivationMilestone from "../../Types/Analytics/ActivationMilestone";
import { buildNotificationSms } from "../../Utils/Sms/NotificationSms";
import DatabaseConfig from "../DatabaseConfig";
import { InboundEmailDomain, IsBillingEnabled } from "../EnvironmentConfig";
import { Repository, UpdateResult } from "typeorm";
import { QueryDeepPartialEntity } from "typeorm/query-builder/QueryPartialEntity";
import PartialEntity from "../../Types/Database/PartialEntity";
import { ActiveMonitoringMeteredPlan } from "../Types/Billing/MeteredPlan/AllMeteredPlans";
import CreateBy from "../Types/Database/CreateBy";
import CreateLimit from "../Types/Database/CreateLimit";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import ActiveMonitorLimit from "../Utils/Billing/ActiveMonitorLimit";
import ActiveMonitorUsageReportJob from "../Utils/Billing/ActiveMonitorUsageReportJob";
import QueryHelper from "../Types/Database/QueryHelper";
import ProjectReferencesService from "./ProjectReferencesService";
import CustomFieldMappingService from "./CustomFieldMappingService";
import CustomFieldMappingSourceResource from "../../Types/CustomField/CustomFieldMappingSourceResource";
import MonitorLabelRuleEngineService from "./MonitorLabelRuleEngineService";
import MonitorOwnerRuleEngineService from "./MonitorOwnerRuleEngineService";
import MonitorOwnerTeamService from "./MonitorOwnerTeamService";
import MonitorOwnerUserService from "./MonitorOwnerUserService";
import MonitorProbeService, {
  Service as MonitorProbeServiceClass,
} from "./MonitorProbeService";
import MonitorStatusService from "./MonitorStatusService";
import ServiceLevelObjectiveMonitorRuleEngineService from "./ServiceLevelObjectiveMonitorRuleEngineService";
import StatusPageMonitorRuleEngineService from "./StatusPageMonitorRuleEngineService";
import NetworkSiteService from "./NetworkSiteService";
import NetworkDeviceService from "./NetworkDeviceService";
import NetworkDevice from "../../Models/DatabaseModels/NetworkDevice";
import MonitorStatusTimelineService, {
  MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE,
  MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
} from "./MonitorStatusTimelineService";
import MonitorStatusChangeBatch from "../Utils/Monitor/MonitorStatusChangeBatch";
import ServerException from "../../Types/Exception/ServerException";
import Sleep from "../../Types/Sleep";
import ProbeService from "./ProbeService";
import ProjectService, { CurrentPlan } from "./ProjectService";
import PayAsYouGoBillingService from "./PayAsYouGoBillingService";
import TeamMemberService from "./TeamMemberService";
import URL from "../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import LIMIT_MAX, { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import MonitorStepLimit from "../../Types/Monitor/MonitorStepLimit";
import MonitoringIntervalValidator from "../Utils/Monitor/MonitoringIntervalValidator";
import MonitorEvaluationConfigCache from "../Utils/Monitor/MonitorEvaluationConfigCache";
import TelemetryMonitorSchedule from "../Utils/Monitor/TelemetryMonitorSchedule";
import { JSONObject, JSONValue } from "../../Types/JSON";
import MonitorType, {
  MonitorTypeHelper,
} from "../../Types/Monitor/MonitorType";
import MonitorSteps from "../../Types/Monitor/MonitorSteps";
import MonitorStep from "../../Types/Monitor/MonitorStep";
import { DEFAULT_NTP_PORT } from "../../Types/Monitor/NtpMonitor/NtpMonitorUtil";
import ObjectID from "../../Types/ObjectID";

import EventFieldChange, {
  EventFieldSet,
  EventValuesBeforeUpdate,
  MONITOR_FIELDS,
} from "../Utils/EventFieldChange";
import Model from "../../Models/DatabaseModels/Monitor";
import MonitorTemplate from "../../Models/DatabaseModels/MonitorTemplate";
import MonitorOwnerTeam from "../../Models/DatabaseModels/MonitorOwnerTeam";
import MonitorOwnerUser from "../../Models/DatabaseModels/MonitorOwnerUser";
import MonitorProbe from "../../Models/DatabaseModels/MonitorProbe";
import MonitorStatus from "../../Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "../../Models/DatabaseModels/MonitorStatusTimeline";
import Probe, {
  ProbeConnectionStatus,
} from "../../Models/DatabaseModels/Probe";
import User from "../../Models/DatabaseModels/User";
import Select from "../Types/Database/Select";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import { EmailEnvelope } from "../../Types/Email/EmailMessage";
import Markdown, { MarkdownContentType } from "../Types/Markdown";
import Dictionary from "../../Types/Dictionary";
import { SMSMessage } from "../../Types/SMS/SMS";
import { CallRequestMessage } from "../../Types/Call/CallRequest";
import UserNotificationSettingService from "./UserNotificationSettingService";
import SharedReads from "../Utils/SharedReads";
import NotificationSettingEventType from "../../Types/NotificationSetting/NotificationSettingEventType";
import Query from "../Types/Database/Query";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import StatusPageResourceService from "./StatusPageResourceService";
import Label from "../../Models/DatabaseModels/Label";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";
import NotificationRuleWorkspaceChannel from "../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceNotificationRuleService, {
  MessageBlocksByWorkspaceType,
  WorkspaceChannelsCreated,
} from "./WorkspaceNotificationRuleService";
import ChannelMembersNotAddedNotice from "../Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceRuleOwnersOnCreate from "../Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import CreatedNotificationHold, {
  OwnersAddedBy,
} from "../Utils/Notification/CreatedNotificationHold";
import NotificationRuleEventType from "../../Types/Workspace/NotificationRules/EventType";
import OneUptimeDate from "../../Types/Date";
import MonitorStepsProjectValidator from "../Utils/Monitor/MonitorStepsProjectValidator";
import { UnreadableParentException } from "../Utils/Database/ProjectScopedReferenceRefusal";
import ProjectScopedReferenceValidator, {
  getWrittenRelationReferences,
  ProjectScopedReference,
  ProjectScopedRelation,
  resolveReferenceId,
  resolveReferenceIds,
} from "../Utils/Database/ProjectScopedReferenceValidator";
import MonitorWorkspaceMessages from "../Utils/Workspace/WorkspaceMessages/Monitor";
import MonitorFeedService from "./MonitorFeedService";
import { MonitorFeedEventType } from "../../Models/DatabaseModels/MonitorFeed";
import { Gray500, Green500 } from "../../Types/BrandColors";
import logger, { LogAttributes } from "../Utils/Logger";
import MonitorPauseState, {
  MONITOR_PAUSE_FLAGS_SELECT,
} from "../../Utils/Monitor/MonitorPauseState";
import IncomingRequestKnownKeyStore from "../Utils/Monitor/IncomingRequestKnownKeyStore";
import MonitorSecretKeyCache, {
  MonitorSecretKeyKind,
} from "../Utils/Monitor/MonitorSecretKeyCache";
import ProductAnalytics from "../Utils/ProductAnalytics";
import PushNotificationUtil from "../Utils/PushNotificationUtil";
import ExceptionMessages from "../../Types/Exception/ExceptionMessages";
import Project from "../../Models/DatabaseModels/Project";
import { createWhatsAppMessageFromTemplate } from "../Utils/WhatsAppTemplateUtil";
import { WhatsAppMessagePayload } from "../../Types/WhatsApp/WhatsAppMessage";
import MonitorTemplateService from "./MonitorTemplateService";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import ServerSetColumns from "../Utils/Database/ServerSetColumns";
import {
  getAffectedResourceColumns,
  getAffectedResourceRelations,
} from "../Utils/Database/AffectedResourceRelations";
import OwnerRuleAssignment, {
  OwnersAdded,
} from "../Utils/Rules/OwnerRuleAssignment";
import HostAddressUtil from "../../Utils/HostAddressUtil";
import DeviceMonitorTemplateUtil from "../../Utils/Monitor/DeviceMonitorTemplateUtil";
import MonitorTemplateChangeProvenance, {
  TemplateChangeProvenancePatch,
} from "../../Utils/Monitor/MonitorTemplateChangeProvenance";
import {
  DEVICE_HAS_HIDDEN_MONITOR_OF_TEMPLATE_REFUSAL,
  getDeviceHasMonitorOfTemplateRefusal,
} from "../../Utils/Monitor/MonitorTemplateLinkRefusal";
import MonitorDeviceLink, {
  MONITOR_MADE_FOR_DEVICE_STAYS_ITS_OWN,
} from "../Utils/NetworkDevice/MonitorDeviceLink";
import NetworkDeviceTieSource, {
  readNetworkDeviceTieSource,
} from "../../Types/NetworkDevice/NetworkDeviceTieSource";
import IncomingEmailMonitorAddress from "../../Utils/Monitor/IncomingEmailMonitorAddress";
import MonitorStepsIdentityUtil from "../../Utils/Monitor/MonitorStepsIdentityUtil";
import MetricQueryCloudAggregation from "../../Utils/Metrics/MetricQueryCloudAggregation";
import InfrastructureResourceBinding from "../Utils/Monitor/InfrastructureResourceBinding";
import OpenStackMonitorDependencies from "../Utils/OpenStack/OpenStackMonitorDependencies";
import MonitorFirstMeasured from "../Utils/Monitor/MonitorFirstMeasured";
import SyntheticMonitorStepsUtil from "../../Utils/Monitor/SyntheticMonitorStepsUtil";
import MonitorStepsValuesUtil from "../../Utils/Monitor/MonitorStepsValuesUtil";
import MonitorStepsActiveHoursDays from "../../Utils/Monitor/MonitorStepsActiveHoursDays";
import MonitorProbeSelectionUtil from "../../Utils/Monitor/MonitorProbeSelectionUtil";
import ProbeStatusMonitorEvaluator from "../Utils/Monitor/ProbeStatusMonitorEvaluator";
import MonitorTurnedOff from "../Utils/Monitor/MonitorTurnedOff";
import MonitorCriteriaReplaced, {
  WrittenMonitorTemplate,
} from "../Utils/Monitor/MonitorCriteriaReplaced";
import MonitorAutoResolveTemplates from "../../Utils/Monitor/MonitorAutoResolveTemplates";
import MonitorIncidentPause from "../Utils/Monitor/MonitorIncidentPause";
import LatestIncomingRequest, {
  ReadersCopyRewrite,
} from "../Utils/Monitor/LatestIncomingRequest";
import ProbeMonitorsNotification, {
  ProbeAffectedMonitor,
  ProbeMonitorsNotificationContent,
  ProbeMonitorsRecipient,
} from "../Utils/Monitor/ProbeMonitorsNotification";
import FeedMarkdown, {
  mdText,
  MarkdownText,
} from "../../Utils/Markdown/FeedMarkdown";
import FeedWorkspaceNotificationUtil from "../Utils/Feed/FeedWorkspaceNotification";

const MONITOR_TEMPLATE_RELATION_KEYS: Array<string> = [
  "monitorTemplateId",
  "monitorTemplate",
];

/*
 * The two names of a monitor's current status, ID column first. A write may
 * name it under either, and the two must agree (RelationIdUtil
 * .readConsistent), so the status the service acts on is the status stored.
 */
const CURRENT_MONITOR_STATUS_KEYS: Array<string> = [
  "currentMonitorStatusId",
  "currentMonitorStatus",
];

// The network device an auto-provisioned monitor comes from, by both names.
const AUTO_PROVISIONED_NETWORK_DEVICE_KEYS: Array<string> = [
  "autoProvisionedNetworkDeviceId",
  "autoProvisionedNetworkDevice",
];

// The network device a person's monitor checks (issue #9545), by both names.
const NETWORK_DEVICE_KEYS: Array<string> = ["networkDeviceId", "networkDevice"];

/*
 * The creates and updates whose Network Device OneUptime's address rule set
 * (MonitorDeviceLink): a new monitor tied to the device its probes see at
 * the address it checks, or a tie that followed the address (issue #9904).
 * Every other write of Network Device is recorded as a person's
 * (recordNetworkDeviceTieSource). Held weakly, by the write itself, from
 * the hook that decides to the one that records it.
 */
type NetworkDeviceWrite = CreateBy<Model> | UpdateBy<Model>;

const WRITES_TIED_BY_ADDRESS: WeakSet<NetworkDeviceWrite> =
  new WeakSet<NetworkDeviceWrite>();

/*
 * A global or shared probe can be attached to thousands of monitors. Work
 * that fans out per monitor (flag syncs, owner lookups) runs in batches of
 * this size instead of all at once, so it cannot exhaust the connection pool.
 */
const PROBE_FAN_OUT_CONCURRENCY: number = 50;

/*
 * How many monitors' status changes one change of many makes at once
 * (changeMonitorStatus, #12189): a maintenance event starting or ending, an
 * incident declared on them or resolved. Each is a status timeline row
 * written under its own monitor's lock - the row before it read and
 * closed, the monitor's status written, its feed item filed - so two
 * monitors never wait on each other, and an event on 1,000 monitors no
 * longer waits for each one's writes before it starts the next. Few
 * enough to leave the server's other work most of its database
 * connections (DATABASE_MAX_OPEN_CONNECTIONS, 50 by default).
 */
export const MONITOR_STATUS_CHANGES_AT_ONCE: number = 8;

/*
 * How many deleted monitors one delete of their status page resources
 * names (onBeforeDelete, #12198): one uuid[] parameter, however many.
 */
export const MONITORS_CLEANED_UP_PER_DELETE: number = 1000;

export interface MonitorDestinationInfo {
  monitorDestination: string;
  requestType: string;
  monitorType: string;
}

/*
 * What syncMonitorProbeFlags changed. A flag is present only when it flipped,
 * and then holds its NEW value; an absent flag did not change.
 */
export interface MonitorProbeFlagChanges {
  monitorId: ObjectID;
  isNoProbeEnabledOnThisMonitor?: boolean | undefined;
  isAllProbesDisconnectedFromThisMonitor?: boolean | undefined;
}

/*
 * What onBeforeUpdate hands to onUpdateSuccess: the name, the description
 * and the labels each monitor the update matches held before the write,
 * of those the update writes, keyed by monitor id
 * (recordStoredValuesBeforeUpdate), and the monitors whose monitoring the
 * update turns off - those that had it on - or back on - those that had it
 * off (findMonitorIdsSwitched).
 */
type MonitorUpdateCarryForward = {
  valuesBeforeUpdate?: Dictionary<EventValuesBeforeUpdate> | undefined;
  monitorIdsTurnedOff?: Array<string> | undefined;
  monitorIdsTurnedOn?: Array<string> | undefined;
  /*
   * A write of steps: what it wrote, and the criteria each monitor it
   * writes held before - only those with a criteria that resolves its own
   * records - for what the write takes off them (MonitorCriteriaReplaced,
   * #11453).
   */
  criteriaChange?: MonitorCriteriaChangeCarry | undefined;
  incomingRequestSecretKeyChange?:
    | MonitorIncomingRequestSecretKeyChangeCarry
    | undefined;
};

type MonitorIncomingRequestSecretKeyChangeCarry = {
  previousKeys: Array<string>;
  nextKey: string | null;
};

// What a write of steps hands onUpdateSuccess, read before the write.
type MonitorCriteriaChangeCarry = {
  stepsWritten: MonitorSteps | null;
  writtenTemplate: WrittenMonitorTemplate;
  // By monitor id: its name, its steps and its template before the write.
  before: Dictionary<{
    name: string;
    monitorSteps: MonitorSteps | null;
    monitorTemplateId: string | null;
  }>;
};

// What onBeforeCreate hands to onCreateSuccess.
type MonitorCreateCarryForward = {
  /*
   * The moment the monitor's create began, taken before it is written - so
   * before anything about it can be. Its "Monitor Created" entry is filed
   * at it, whenever the step that writes it runs: the first line of its
   * feed, ahead of its first status and its owners, which its create now
   * writes first (#11188).
   */
  feedStartsAt: Date;
};

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * The monitor template, the monitors this one depends on, the statuses
   * that hold back its alerts and the affected-resource lists are checked by
   * this service's own hooks below, with their own words. Everything else a
   * monitor names - its labels, its alert policy - is checked by
   * ProjectReferencesService.
   */
  protected override getRelationsCheckedByService(): Array<string> {
    return ["monitorTemplate"];
  }

  protected override getListsCheckedByService(): Array<string> {
    return [
      "dependsOnMonitors",
      "suppressAlertsWhenParentMonitorStatuses",
      ...getAffectedResourceColumns(this.getModel()),
    ];
  }

  private async validateMonitorTemplateReference(data: {
    monitorTemplateId: ObjectID;
    projectId: ObjectID | undefined;
    monitorType: MonitorType | undefined;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    if (!data.projectId) {
      throw new BadDataException(
        "Project ID is required when linking a monitor template.",
      );
    }

    /*
     * Pinned to the monitor's project, so another project's template reads
     * exactly like one that does not exist - for a root caller too, whose
     * read is not tenant-scoped.
     */
    const monitorTemplate: MonitorTemplate | null =
      await MonitorTemplateService.findOneBy({
        query: {
          _id: data.monitorTemplateId,
          projectId: data.projectId,
        },
        select: {
          _id: true,
          projectId: true,
          monitorType: true,
        },
        /*
         * Linking is also a read of the template. Keep the caller's tenant,
         * ownership and label scopes so a generic Monitor write cannot attach
         * a hidden template and expose its configuration through a later sync.
         * Internal callers already use root props and retain that behavior.
         */
        props: data.props,
      });

    if (!monitorTemplate) {
      throw new BadDataException("Monitor template not found.");
    }

    if (!data.monitorType || monitorTemplate.monitorType !== data.monitorType) {
      throw new BadDataException(
        "Monitor template type must match the monitor type.",
      );
    }
  }

  /*
   * A monitor made for a network device moves to a template only when the
   * device has no other monitor made for it linked to that template: Monitor's
   * unique (device, template) index would refuse the write with a database
   * error (issues #11260, #11266). The other monitor is named when the caller
   * may read it, so they can find it and keep the one they want; read as
   * OneUptime first, as the index sees every row.
   */
  private async assertDeviceHasNoMonitorOfTemplate(data: {
    projectId: ObjectID | undefined;
    networkDeviceId: ObjectID;
    monitorTemplateId: ObjectID;
    monitorId: ObjectID | null;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    const query: Query<Model> = {
      ...(data.projectId ? { projectId: data.projectId } : {}),
      autoProvisionedNetworkDeviceId: data.networkDeviceId,
      monitorTemplateId: data.monitorTemplateId,
      ...(data.monitorId
        ? { _id: QueryHelper.notEquals(data.monitorId.toString()) }
        : {}),
    } as Query<Model>;

    const other: Model | null = await this.findOneBy({
      query: query,
      select: { _id: true },
      props: { isRoot: true },
    });

    if (!other || !other.id) {
      return;
    }

    let otherName: string = "";

    try {
      const readable: Model | null = await this.findOneBy({
        query: { _id: other.id.toString() },
        select: { _id: true, name: true },
        props: data.props,
      });

      otherName = readable?.name?.trim() || "";
    } catch {
      // Not the caller's to read: refused without its name, below.
    }

    throw new BadDataException(
      otherName
        ? getDeviceHasMonitorOfTemplateRefusal(otherName)
        : DEVICE_HAS_HIDDEN_MONITOR_OF_TEMPLATE_REFUSAL,
    );
  }

  public getMonitorDestinationInfo(monitor: Model): MonitorDestinationInfo {
    let monitorDestination: string = "";
    let requestType: string = "";
    const monitorType: MonitorType | undefined = monitor.monitorType;

    if (monitor.monitorSteps) {
      const monitorSteps: MonitorSteps = monitor.monitorSteps;
      const stepsArray: Array<MonitorStep> =
        monitorSteps.data?.monitorStepsInstanceArray || [];

      if (stepsArray.length > 0) {
        const firstStep: MonitorStep | undefined = stepsArray[0];

        // Get monitor destination
        if (firstStep?.data?.monitorDestination) {
          monitorDestination =
            firstStep.data.monitorDestination.toString() || "";
        }

        // Get request type for API monitors
        if (monitorType === MonitorType.API && firstStep?.data?.requestType) {
          requestType = firstStep.data.requestType;
        }

        // For port monitors, append port to destination
        if (
          monitorType === MonitorType.Port &&
          firstStep?.data?.monitorDestinationPort
        ) {
          const port: string = firstStep.data.monitorDestinationPort.toString();
          if (monitorDestination && port) {
            /*
             * Bracketed when the host is an IPv6 literal. Plain
             * concatenation there does not merely look odd: "2001:db8::1" +
             * ":179" is "2001:db8::1:179", which is itself a valid IPv6
             * address — a DIFFERENT host from the one being monitored, named
             * in an alert somebody is about to act on.
             */
            monitorDestination = HostAddressUtil.formatHostAndPort({
              host: monitorDestination,
              port: port,
            });
          }
        }

        /*
         * For NTP monitors, the server, with its port only when it is not
         * NTP's own 123 - the field is optional and usually left empty.
         */
        if (
          monitorType === MonitorType.NTP &&
          firstStep?.data?.monitorDestinationPort
        ) {
          const port: string = firstStep.data.monitorDestinationPort.toString();

          if (monitorDestination && port && port !== String(DEFAULT_NTP_PORT)) {
            monitorDestination = HostAddressUtil.formatHostAndPort({
              host: monitorDestination,
              port: port,
            });
          }
        }

        // For SNMP monitors, use the hostname from snmpMonitor config
        if (
          monitorType === MonitorType.NetworkDevice &&
          firstStep?.data?.snmpMonitor
        ) {
          monitorDestination = firstStep.data.snmpMonitor.hostname || "";
          const port: number = firstStep.data.snmpMonitor.port || 161;
          if (monitorDestination && port) {
            monitorDestination = HostAddressUtil.formatHostAndPort({
              host: monitorDestination,
              port: port,
            });
          }
        }

        // For DNS monitors, use the queryName from dnsMonitor config
        if (monitorType === MonitorType.DNS && firstStep?.data?.dnsMonitor) {
          monitorDestination = firstStep.data.dnsMonitor.queryName || "";
          if (firstStep.data.dnsMonitor.hostname) {
            monitorDestination = `${monitorDestination} @${firstStep.data.dnsMonitor.hostname}`;
          }
        }

        // For External Status Page monitors, use the statusPageUrl
        if (
          monitorType === MonitorType.ExternalStatusPage &&
          firstStep?.data?.externalStatusPageMonitor
        ) {
          monitorDestination =
            firstStep.data.externalStatusPageMonitor.statusPageUrl || "";
        }

        // For SQL monitors, show host:port/database (never the credentials).
        if (
          monitorType === MonitorType.SQLQuery &&
          firstStep?.data?.sqlMonitor
        ) {
          const sql: {
            host: string;
            port: number;
            databaseName: string;
          } = firstStep.data.sqlMonitor;
          if (sql.host) {
            monitorDestination = `${HostAddressUtil.formatHostAndPort({
              host: sql.host,
              port: sql.port,
            })}/${sql.databaseName}`;
          }
        }

        // For Database Health monitors, show host:port/database (never the credentials).
        if (
          monitorType === MonitorType.Database &&
          firstStep?.data?.databaseMonitor
        ) {
          const database: {
            host: string;
            port: number;
            databaseName: string;
          } = firstStep.data.databaseMonitor;
          if (database.host) {
            monitorDestination = `${HostAddressUtil.formatHostAndPort({
              host: database.host,
              port: database.port,
            })}/${database.databaseName}`;
          }
        }
      }
    }

    return {
      monitorDestination,
      requestType,
      monitorType: monitorType || "",
    };
  }

  public extractMonitorStepIds(
    monitorSteps: MonitorSteps | JSONObject,
  ): Array<string> {
    const stepIds: Array<string> = [];

    let stepsArray: Array<MonitorStep | JSONObject> = [];

    if (monitorSteps instanceof MonitorSteps) {
      stepsArray = monitorSteps.data?.monitorStepsInstanceArray || [];
    } else if (monitorSteps && typeof monitorSteps === "object") {
      const value: JSONObject | undefined = (monitorSteps as JSONObject)[
        "value"
      ] as JSONObject | undefined;
      const rawArray: unknown = value
        ? value["monitorStepsInstanceArray"]
        : (monitorSteps as JSONObject)["monitorStepsInstanceArray"];

      if (Array.isArray(rawArray)) {
        stepsArray = rawArray as Array<JSONObject>;
      }
    }

    for (const step of stepsArray) {
      let stepId: string | undefined;

      if (step instanceof MonitorStep) {
        stepId = step.data?.id;
      } else if (step && typeof step === "object") {
        const wrappedValue: JSONObject | undefined = (step as JSONObject)[
          "value"
        ] as JSONObject | undefined;
        stepId = (wrappedValue?.["id"] || (step as JSONObject)["id"]) as
          | string
          | undefined;
      }

      if (stepId) {
        stepIds.push(stepId.toString());
      }
    }

    return stepIds;
  }

  public async refreshMonitorCurrentStatus(monitorId: ObjectID): Promise<void> {
    const monitor: Model | null = await this.findOneById({
      id: monitorId,
      select: {
        _id: true,
        projectId: true,
        currentMonitorStatusId: true,
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    /*
     * Exactly one open row is the healthy shape, and only then is that row
     * the monitor's current status. Two or more is the orphan case the
     * KeepCurrentStateConsistent reconciler repairs first. The unsorted
     * findOneBy this replaces took whichever open row the database happened
     * to return, so an old orphan could be written back over the real
     * current status. Two rows, newest first, is enough to tell one from
     * several.
     */
    const openRows: Array<MonitorStatusTimeline> =
      await MonitorStatusTimelineService.findBy({
        query: {
          monitorId: monitorId,
          endsAt: QueryHelper.isNull(),
        },
        select: {
          _id: true,
          monitorStatusId: true,
          projectId: true,
        },
        sort: {
          startsAt: SortOrder.Descending,
        },
        limit: 2,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    if (openRows.length !== 1) {
      return;
    }

    const lastMonitorStatus: MonitorStatusTimeline = openRows[0]!;

    if (!lastMonitorStatus.monitorStatusId) {
      return;
    }

    if (!monitor) {
      return;
    }

    if (
      monitor.currentMonitorStatusId?.toString() !==
      lastMonitorStatus.monitorStatusId.toString()
    ) {
      await this.updateOneById({
        id: monitor.id!,
        data: {
          currentMonitorStatusId: lastMonitorStatus.monitorStatusId,
        },
        props: {
          isRoot: true,
        },
      });

      /*
       * The update above is root (no tenantId), so onUpdateSuccess's
       * tenant-gated changeMonitorStatus does not run for it and nothing
       * else re-stamps the network devices bound to this monitor. Bridge
       * them here, and only when the id actually moved - an unchanged
       * status must not churn every site rollup above the device.
       */
      const projectId: ObjectID | undefined =
        monitor.projectId || lastMonitorStatus.projectId;

      if (!projectId) {
        logger.warn(
          `refreshMonitorCurrentStatus: monitor ${monitorId.toString()} has no projectId; skipping the network site rollup bridge.`,
        );
        return;
      }

      try {
        await NetworkSiteService.onMonitorStatusChanged({
          projectId: projectId,
          monitorIds: [monitorId],
          monitorStatusId: lastMonitorStatus.monitorStatusId,
        });
      } catch (err) {
        logger.error(
          `refreshMonitorCurrentStatus: failed to update network site rollups for monitor ${monitorId.toString()}: ${err}`,
          {
            projectId: projectId.toString(),
            monitorId: monitorId.toString(),
          } as LogAttributes,
        );
      }
    }
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    /*
     * The monitors the delete removes, and the delete held to them: only
     * their status page resources go and only their channels are archived.
     * Read with the channels each posts to, so the monitors with none - most
     * of them - are not read again to find that out (#12198).
     */
    const monitorsPendingDeletion: Array<Model> =
      await this.findRowsAndHoldDeleteToThem(deleteBy, {
        _id: true,
        projectId: true,
        postUpdatesToWorkspaceChannels: true,
        incomingRequestSecretKey: true,
      });

    const monitorIdsPendingDeletion: Array<ObjectID> = monitorsPendingDeletion
      .map((monitor: Model) => {
        return monitor.id;
      })
      .filter((id: ObjectID | null): id is ObjectID => {
        return Boolean(id);
      });

    // All their status page resources, in one delete (#12198).
    await this.deleteStatusPageResourcesOfMonitors(monitorIdsPendingDeletion);

    for (const monitor of monitorsPendingDeletion) {
      if (!monitor.id) {
        continue;
      }

      const projectId: ObjectID | undefined = monitor.projectId as
        | ObjectID
        | undefined;

      if (!projectId) {
        continue;
      }

      /*
       * A monitor that posts to no channel has none to archive: the archive
       * would read the monitor again for each workspace type to find that
       * out (#12198).
       */
      if ((monitor.postUpdatesToWorkspaceChannels || []).length === 0) {
        continue;
      }

      try {
        await WorkspaceNotificationRuleService.archiveWorkspaceChannels({
          projectId: projectId,
          notificationFor: {
            monitorId: monitor.id,
          },
          sendMessageBeforeArchiving: {
            _type: "WorkspacePayloadMarkdown",
            text: `🗑️ This monitor is deleted. The channel is being archived.`,
          },
        });
      } catch (error) {
        logger.error(
          `Error while archiving workspace channels for monitor ${monitor.id?.toString()}: ${error}`,
          {
            projectId: monitor.projectId?.toString(),
            monitorId: monitor.id?.toString(),
          } as LogAttributes,
        );
      }
    }

    /*
     * Network devices bound to these monitors (NetworkDevice.monitorId, the
     * monitor-backed path). The FK is ON DELETE SET NULL, so the binding
     * disappears with the monitor - but the device's stamped
     * currentMonitorStatusId / isReachable do not, and nothing else ever
     * clears them: the device would keep reporting the dead monitor's last
     * status forever. The ids have to be read BEFORE the delete, because
     * after it the column that links them is already NULL.
     *
     * A lookup failure degrades to "no re-stamp" rather than blocking the
     * delete itself: a device carrying a stale stamp is a cosmetic bug, a
     * monitor the operator cannot delete is not.
     */
    let networkDeviceIdsToRefresh: Array<ObjectID> = [];

    if (monitorIdsPendingDeletion.length > 0) {
      try {
        const boundDevices: Array<NetworkDevice> =
          await NetworkDeviceService.findBy({
            query: {
              monitorId: QueryHelper.any(monitorIdsPendingDeletion),
            },
            select: {
              _id: true,
            },
            limit: LIMIT_MAX,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

        networkDeviceIdsToRefresh = boundDevices
          .map((device: NetworkDevice) => {
            return device.id;
          })
          .filter((id: ObjectID | null): id is ObjectID => {
            return Boolean(id);
          });
      } catch (error) {
        logger.error(
          `Error while looking up network devices bound to monitors pending deletion: ${error}`,
        );
      }
    }

    return {
      deleteBy,
      carryForward: {
        monitors: monitorsPendingDeletion,
        networkDeviceIdsToRefresh: networkDeviceIdsToRefresh,
      },
    };
  }

  /*
   * Deletes the status page resources of the monitors a delete removes, as
   * StatusPageResourceService deletes them: one delete for up to
   * MONITORS_CLEANED_UP_PER_DELETE monitors, not one a monitor (#12198). A
   * delete of 1,000 monitors - a network alert policy's, a device's - made
   * 1,000 deletes, each reading its rows first. A delete that reaches
   * LIMIT_MAX rows is made again until it removes fewer, so every resource
   * goes, as each monitor's own delete took up to LIMIT_MAX.
   */
  private async deleteStatusPageResourcesOfMonitors(
    monitorIds: Array<ObjectID>,
  ): Promise<void> {
    for (
      let start: number = 0;
      start < monitorIds.length;
      start += MONITORS_CLEANED_UP_PER_DELETE
    ) {
      const chunk: Array<ObjectID> = monitorIds.slice(
        start,
        start + MONITORS_CLEANED_UP_PER_DELETE,
      );

      let deleted: number = 0;

      do {
        deleted = await StatusPageResourceService.deleteBy({
          query: {
            // One uuid[] parameter, not one parameter a monitor.
            monitorId: QueryHelper.anyOfIds(chunk),
          },
          limit: LIMIT_MAX,
          skip: 0,
          props: {
            isRoot: true,
          },
        });
      } while (deleted >= LIMIT_MAX);
    }
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: ObjectID[],
  ): Promise<OnDelete<Model>> {
    if (itemIdsBeforeDelete.length > 0) {
      await MonitorEvaluationConfigCache.invalidateMonitors(
        itemIdsBeforeDelete,
      );
    }

    const deletedMonitors: Array<Model> =
      (onDelete.carryForward as { monitors?: Array<Model> } | undefined)
        ?.monitors || [];

    for (const deletedMonitor of deletedMonitors) {
      const secretKey: string = (
        deletedMonitor.incomingRequestSecretKey?.toString() || ""
      ).trim();

      if (!secretKey) {
        continue;
      }

      await MonitorSecretKeyCache.forget({
        kind: MonitorSecretKeyKind.IncomingRequest,
        secretKey,
      });
      await IncomingRequestKnownKeyStore.forget(secretKey);
    }
    /*
     * The monitor has already been deleted from the database at this point.
     * Any failure in the post-delete side effects below (e.g. billing
     * reporting) must NOT propagate up to the caller as a 500 — otherwise the
     * client sees "500 Internal Server Error" even though the delete actually
     * succeeded. Log and swallow instead.
     *
     * Note: we intentionally do NOT delete Metric rows for this monitor here.
     * The Metric table has a ClickHouse TTL on retentionDate (set at ingest
     * from GlobalConfig.monitorMetricRetentionInDays) that auto-drops rows.
     * A synchronous ALTER TABLE … DELETE on every monitor deletion is both
     * redundant and expensive.
     */

    /*
     * Re-derive the stamp of every device that was bound to a deleted
     * monitor. The FK has nulled NetworkDevice.monitorId by now, so for a
     * monitor-backed device this resolves to "nothing bound": stamp and
     * isReachable both go to NULL (the device honestly reads Pending) and
     * its site chain is recomputed. clearWhenNotMonitorBacked is false on
     * purpose - an SNMP device's stamp comes from the Network Device monitor
     * watching its walk, not from this column, and is not ours to clear.
     * Per device and never propagating: one failed refresh must not stop the
     * rest, nor fail a delete that has already happened.
     */
    const networkDeviceIdsToRefresh: Array<ObjectID> =
      onDelete.carryForward?.networkDeviceIdsToRefresh || [];

    for (const deviceId of networkDeviceIdsToRefresh) {
      try {
        await NetworkDeviceService.refreshStampedMonitorStatus({
          deviceId: deviceId,
          clearWhenNotMonitorBacked: false,
        });
      } catch (error) {
        logger.error(
          `Error while refreshing the stamped monitor status of network device ${deviceId.toString()} after its monitor was deleted: ${error}`,
        );
      }
    }

    /*
     * Every project the deleted monitors were in is counted again: its bill
     * and Project.currentActiveMonitorsCount (ActiveMonitorLimit
     * .refreshCount), a little later and once for a burst of deletes
     * (reportActiveMonitorsOf). Taken from the monitors the delete removed
     * (onBeforeDelete) rather than from the request's project, which a
     * delete made as OneUptime - a master admin's, a job's - does not
     * name, and which left the count behind until the next day's report.
     */
    if (IsBillingEnabled) {
      for (const projectId of this.getProjectIdsOfDeletedMonitors(onDelete)) {
        try {
          await this.reportActiveMonitorsOf(projectId);
        } catch (error) {
          logger.error(
            `Error while reporting active monitor quantity to billing provider for project ${projectId.toString()}: ${error}`,
          );
        }
      }
    }

    return onDelete;
  }

  /*
   * The projects of the monitors a delete removed, each once: those
   * onBeforeDelete read, or the request's own project when it read none.
   */
  private getProjectIdsOfDeletedMonitors(
    onDelete: OnDelete<Model>,
  ): Array<ObjectID> {
    const monitors: Array<Model> | undefined = (
      onDelete.carryForward as { monitors?: Array<Model> } | undefined
    )?.monitors;

    const projectIds: Map<string, ObjectID> = new Map();

    for (const monitor of monitors || []) {
      const projectId: ObjectID | undefined = monitor.projectId as
        | ObjectID
        | undefined;

      if (projectId) {
        projectIds.set(projectId.toString(), projectId);
      }
    }

    if (projectIds.size === 0 && onDelete.deleteBy.props.tenantId) {
      projectIds.set(
        onDelete.deleteBy.props.tenantId.toString(),
        onDelete.deleteBy.props.tenantId,
      );
    }

    return Array.from(projectIds.values());
  }

  /*
   * The project's active monitors, counted and reported to the payment
   * provider after a monitor create or delete: queued to run a little
   * later, once for a burst of creates and deletes - a Terraform apply, an
   * import, an auto-import rule - with the count it ends at
   * (ActiveMonitorUsageReportJob, #12372). Reported now where Valkey, or
   * the queue, cannot take the job.
   */
  public async reportActiveMonitorsOf(projectId: ObjectID): Promise<void> {
    if (await ActiveMonitorUsageReportJob.queue({ projectId: projectId })) {
      return;
    }

    await ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider(
      projectId,
    );
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    /*
     * currentMonitorStatusId is writable by any project member and its FK is
     * ON DELETE NO ACTION, so an id from another project here leaves that
     * project undeletable — the same shape monitorSteps had. The
     * 1785240000000 migration repaired the rows that existed then; this stops
     * new ones. It stays NO ACTION on purpose: deleting a status monitors are
     * currently in should be blocked, not cascaded. By both of its names:
     * every name that holds an id is checked, and two that disagree are
     * refused.
     */
    const currentMonitorStatusReferences: Array<ProjectScopedReference> =
      getWrittenRelationReferences({
        payload: updateBy.data,
        idColumn: "currentMonitorStatusId",
        relation: "currentMonitorStatus",
        modelName: "Monitor Status",
        service: MonitorStatusService,
      });

    const updateDataKeys: Array<string> = Object.keys(updateBy.data || {});

    /*
     * Key presence, never truthiness or the stored value: renaming one of
     * the monitors that already holds a broken interval sends only {name},
     * and gating on the stored value would make those monitors un-editable
     * — punishing the customer for our validation gap.
     */
    if (updateDataKeys.includes("monitoringInterval")) {
      (updateBy.data as unknown as Record<string, unknown>)[
        "monitoringInterval"
      ] = MonitoringIntervalValidator.validateAndNormalize(
        updateBy.data.monitoringInterval as string | null | undefined,
      );
    }

    if (updateDataKeys.includes("incomingEmailCustomLocalPart")) {
      await this.validateIncomingEmailCustomLocalPartUpdate(updateBy);
    }

    const isMonitorStepsWritten: boolean =
      updateDataKeys.includes("monitorSteps");

    // Each step is a check a probe runs and reports (MonitorStepLimit).
    if (isMonitorStepsWritten) {
      MonitorStepLimit.assertWithinLimit(
        updateBy.data.monitorSteps as MonitorSteps | JSONObject | undefined,
      );
    }

    const isMonitorTypeWritten: boolean =
      updateDataKeys.includes("monitorType");
    /*
     * Turning a monitor Synthetic is judged on the steps it holds; turning it
     * into any other type needs nothing read - another type's steps run
     * without a browser - so a write of {monitorType: Manual} stays a write
     * that reads no monitor.
     */
    const isSyntheticTypeWritten: boolean =
      isMonitorTypeWritten &&
      updateBy.data.monitorType === MonitorType.SyntheticMonitor;

    // Turning a monitor into one that is held back from a trial without a card.
    const heldBackTypeWritten: TrialHeldBackFeature | null =
      isMonitorTypeWritten
        ? getHeldBackMonitorFeature(
            updateBy.data.monitorType as MonitorType | undefined,
          )
        : null;

    if (heldBackTypeWritten) {
      await TrialFeatureGate.assertMayUse({
        projectId: updateBy.props.tenantId,
        feature: heldBackTypeWritten,
        props: updateBy.props,
      });
    }
    const isMonitorTemplateWritten: boolean = RelationIdUtil.isWritten(
      updateDataKeys,
      MONITOR_TEMPLATE_RELATION_KEYS,
    );

    // A write of steps: what each monitor's criteria were before it.
    let criteriaChange: MonitorCriteriaChangeCarry | null = null;

    if (
      isMonitorStepsWritten ||
      isSyntheticTypeWritten ||
      isMonitorTemplateWritten
    ) {
      /*
       * Validated per matched monitor rather than per distinct project, because
       * the check needs that monitor's CURRENT monitorSteps: a reference id it
       * already holds is exempt from the existence check, so an update never
       * refuses a monitor that was stored broken before the guard existed. See
       * MonitorStepsProjectValidator.
       */
      const monitors: Array<Model> = await this.findRowsAndHoldUpdateToThem(
        updateBy,
        {
          projectId: true,
          name: true,
          monitorType: true,
          monitorSteps: true,
          monitorTemplateId: true,
          autoProvisionedNetworkDeviceId: true,
          networkDeviceId: true,
        },
      );

      /*
       * New steps for a monitor that is held back from a trial without a
       * card, or steps that bring a JavaScript expression to any monitor.
       */
      const heldBackStepsWritten: TrialHeldBackFeature | null =
        isMonitorStepsWritten
          ? monitors
              .map((monitor: Model) => {
                return getHeldBackMonitorUse({
                  monitorType: monitor.monitorType,
                  monitorSteps: updateBy.data.monitorSteps,
                });
              })
              .find((feature: TrialHeldBackFeature | null) => {
                return feature !== null;
              }) || null
          : null;

      if (heldBackStepsWritten) {
        await TrialFeatureGate.assertMayUse({
          projectId: updateBy.props.tenantId,
          feature: heldBackStepsWritten,
          props: updateBy.props,
        });
      }

      const writtenMonitorTemplateId: ObjectID | null =
        RelationIdUtil.readConsistent(
          updateBy.data as unknown as Record<string, unknown>,
          MONITOR_TEMPLATE_RELATION_KEYS,
          "Monitor Template",
        );

      if (isMonitorStepsWritten && updateBy.data.monitorSteps) {
        const writtenMonitorSteps: MonitorSteps =
          await this.assignWrittenMonitorStepIds({
            monitorSteps: updateBy.data.monitorSteps as
              | MonitorSteps
              | JSONObject,
            matchedMonitors: monitors,
            tenantId: updateBy.props.tenantId,
          });

        /*
         * An infrastructure step keeps its resource's id
         * (InfrastructureResourceBinding) - for a write to monitors of one
         * project and one type, which every dashboard and API write is. A
         * step the write leaves as it was keeps the resource it is bound to.
         */
        const projectIds: Set<string> = new Set<string>(
          monitors.map((monitor: Model): string => {
            return monitor.projectId?.toString() || "";
          }),
        );
        const monitorTypes: Set<string> = new Set<string>(
          monitors.map((monitor: Model): string => {
            return (updateBy.data.monitorType ||
              monitor.monitorType ||
              "") as string;
          }),
        );

        if (
          monitors.length > 0 &&
          projectIds.size === 1 &&
          monitorTypes.size === 1 &&
          monitors[0]!.projectId
        ) {
          await InfrastructureResourceBinding.bindMonitorSteps({
            projectId: monitors[0]!.projectId,
            monitorType: (updateBy.data.monitorType ||
              monitors[0]!.monitorType) as MonitorType | undefined,
            monitorSteps: writtenMonitorSteps,
            storedMonitorSteps:
              monitors.length === 1 ? monitors[0]!.monitorSteps : undefined,
          });
        }

        // As on create: a Metrics query sent without an aggregation.
        MetricQueryCloudAggregation.fillMissingAggregationsOfSteps(
          writtenMonitorSteps,
        );

        (updateBy.data as unknown as Record<string, unknown>)["monitorSteps"] =
          writtenMonitorSteps;
      }

      /*
       * What each monitor's criteria were before a write of its steps, for
       * what the write takes off it (MonitorCriteriaReplaced, #11453): the
       * incidents and alerts a criteria opened and would have resolved on
       * its own are resolved once it is gone, whoever took it off - a
       * template's sync, a link, an unlink, a person's edit, the API,
       * Terraform. Only a monitor with such a criteria is kept.
       */
      if (isMonitorStepsWritten) {
        criteriaChange = this.getCriteriaChangeCarry({
          monitors: monitors,
          stepsWritten: updateBy.data.monitorSteps as
            | MonitorSteps
            | JSONObject
            | null
            | undefined,
          writtenTemplate: {
            isWritten: isMonitorTemplateWritten,
            id: writtenMonitorTemplateId,
          },
        });
      }

      for (const monitor of monitors) {
        /*
         * A Synthetic step with no browser or no screen size would run
         * nothing: the steps this write leaves, under the type it leaves.
         * Key presence again - a write of neither (a rename) is never
         * refused for steps stored before this check existed.
         */
        if (isMonitorStepsWritten || isSyntheticTypeWritten) {
          SyntheticMonitorStepsUtil.assertRunsSomewhere({
            monitorType:
              (isMonitorTypeWritten
                ? (updateBy.data.monitorType as MonitorType | undefined)
                : undefined) || monitor.monitorType,
            monitorSteps: isMonitorStepsWritten
              ? (updateBy.data.monitorSteps as MonitorSteps | JSONObject)
              : monitor.monitorSteps,
          });
        }

        if (isMonitorStepsWritten) {
          /*
           * A value no check reads - a rolling time or a filter's condition
           * that means none - in the steps this write leaves, under the
           * type it leaves (MonitorStepsValuesUtil). Steps stored that way
           * before are refused too once they are written: their checks read
           * nothing, which no write should keep.
           */
          MonitorStepsValuesUtil.assertValuesReadable({
            monitorType:
              (isMonitorTypeWritten
                ? (updateBy.data.monitorType as MonitorType | undefined)
                : undefined) || monitor.monitorType,
            monitorSteps: updateBy.data.monitorSteps as
              | MonitorSteps
              | JSONObject
              | null
              | undefined,
          });

          /*
           * Each criteria's active hours on the days they name (#11522),
           * against the windows this monitor and its template hold.
           */
          if (updateBy.data.monitorSteps) {
            await this.holdActiveHoursToTheirDays({
              monitorSteps: updateBy.data.monitorSteps as MonitorSteps,
              storedMonitorSteps: monitor.monitorSteps,
              monitorTemplateId: isMonitorTemplateWritten
                ? writtenMonitorTemplateId
                : monitor.monitorTemplateId,
            });
          }

          if (updateBy.data.monitorSteps) {
            await MonitorStepsProjectValidator.validateMonitorStepsBelongToProject(
              {
                monitorSteps: updateBy.data.monitorSteps as
                  | MonitorSteps
                  | JSONObject,
                // The project the monitor being updated is checked in.
                projectId: Service.getProjectToCheckRowIn(
                  updateBy.props,
                  monitor.projectId,
                ),
                alreadyStoredMonitorSteps: monitor.monitorSteps,
                props: updateBy.props,
              },
            );
          }

          /*
           * A monitor made for a device stays one: a Network Device monitor
           * keeps naming that device, a Ping, IP, Port or NTP one made from a
           * template by a discovery import (issue #5145) keeps checking an
           * address in every step, and a Website, API or SSL Certificate one
           * (#9546) a URL with a host in every step.
           */
          if (monitor.autoProvisionedNetworkDeviceId) {
            DeviceMonitorTemplateUtil.assertProvenanceFits({
              monitorType: monitor.monitorType,
              monitorSteps: updateBy.data.monitorSteps as
                | MonitorSteps
                | JSONObject,
              networkDeviceId: monitor.autoProvisionedNetworkDeviceId,
            });
          }
        }

        if (isMonitorTemplateWritten) {
          /*
           * A monitor made for a network device moves to another template,
           * or off its template, as any monitor does (issues #11260,
           * #11266). It used to be refused: the import, the auto import rule
           * or the alert policy that made it knew it only by its template,
           * and would have made the old template's monitor for the device
           * again, or a policy deleted this one. It keeps the template it
           * was created from now (Monitor.createdFromMonitorTemplateId,
           * written once the write is permitted: onUpdatePermitted), which
           * every one of them reads. A device has one monitor from each
           * template, though - Monitor's unique (device, template) index -
           * so one it has already is named, rather than a database error.
           */
          if (
            monitor.autoProvisionedNetworkDeviceId &&
            writtenMonitorTemplateId &&
            !MonitorTemplateChangeProvenance.isSameTemplate(
              monitor.monitorTemplateId,
              writtenMonitorTemplateId,
            )
          ) {
            await this.assertDeviceHasNoMonitorOfTemplate({
              projectId: monitor.projectId,
              networkDeviceId: monitor.autoProvisionedNetworkDeviceId,
              monitorTemplateId: writtenMonitorTemplateId,
              monitorId: monitor.id,
              props: updateBy.props,
            });
          }

          if (writtenMonitorTemplateId) {
            await this.validateMonitorTemplateReference({
              monitorTemplateId: writtenMonitorTemplateId,
              projectId: Service.getProjectToCheckRowIn(
                updateBy.props,
                monitor.projectId,
              ),
              monitorType: monitor.monitorType,
              props: updateBy.props,
            });
          }
        }
      }

      /*
       * A monitor tied to the device at the address it checked follows the
       * address when its steps move to another (issue #9545): to the device
       * its probes see at the new address (issue #9677), or to none. A tie
       * the write names itself, or one a person made to a device at another
       * address, stays as it is (MonitorDeviceLink.followAddressChange).
       * One monitor's edit only - a form's - since each monitor would follow
       * to its own device.
       */
      const onlyMonitor: Model | undefined =
        monitors.length === 1 ? monitors[0] : undefined;

      if (
        isMonitorStepsWritten &&
        onlyMonitor?.networkDeviceId &&
        onlyMonitor.projectId &&
        !onlyMonitor.autoProvisionedNetworkDeviceId &&
        !RelationIdUtil.isWritten(updateDataKeys, NETWORK_DEVICE_KEYS)
      ) {
        const followed: ObjectID | null | undefined =
          await MonitorDeviceLink.followAddressChange({
            projectId: onlyMonitor.projectId,
            monitorType:
              (isMonitorTypeWritten
                ? (updateBy.data.monitorType as MonitorType | undefined)
                : undefined) || onlyMonitor.monitorType,
            storedSteps: onlyMonitor.monitorSteps,
            writtenSteps: updateBy.data.monitorSteps as
              | MonitorSteps
              | JSONObject
              | null
              | undefined,
            linkedDeviceId: onlyMonitor.networkDeviceId,
            getProbeIds: async (): Promise<Array<ObjectID>> => {
              return await this.getProbeIdsOfMonitor({
                projectId: onlyMonitor.projectId!,
                monitorId: onlyMonitor.id,
              });
            },
          });

        if (followed !== undefined) {
          RelationIdUtil.stamp(
            updateBy.data as unknown as Record<string, unknown>,
            NETWORK_DEVICE_KEYS,
            followed,
          );
          // The rule's, not the person's: see recordNetworkDeviceTieSource.
          WRITES_TIED_BY_ADDRESS.add(updateBy);
        }
      }
    }

    /*
     * The projects the update's references are checked in
     * (findProjectsToCheckUpdateIn), read once for every check below that
     * needs them.
     */
    let projectsToCheckIn: Array<ObjectID> | null = null;
    const getProjectsToCheckIn: () => Promise<
      Array<ObjectID>
    > = async (): Promise<Array<ObjectID>> => {
      if (!projectsToCheckIn) {
        projectsToCheckIn = await this.findProjectsToCheckUpdateIn(updateBy);
      }

      return projectsToCheckIn;
    };

    if (currentMonitorStatusReferences.length > 0) {
      const projectIds: Array<ObjectID> = await getProjectsToCheckIn();

      for (const projectId of projectIds) {
        await ProjectScopedReferenceValidator.validateReferencesBelongToProject(
          {
            projectId: projectId,
            subject: "monitor",
            references: currentMonitorStatusReferences,
          },
        );
      }
    }

    await this.validateLinkedResourcesBelongToProject({
      payload: updateBy.data,
      getProjectIds: getProjectsToCheckIn,
    });

    /*
     * A person ties a monitor only to a network device they can see (issue
     * #9545), as on create. Untying it (null) asks nothing.
     */
    if (RelationIdUtil.isWritten(updateDataKeys, NETWORK_DEVICE_KEYS)) {
      const writtenNetworkDeviceId: ObjectID | null =
        RelationIdUtil.readIntoIdColumn(
          updateBy.data as unknown as Record<string, unknown>,
          NETWORK_DEVICE_KEYS,
          "Network Device",
        );

      if (writtenNetworkDeviceId) {
        for (const projectId of await getProjectsToCheckIn()) {
          await MonitorDeviceLink.assertPersonMayReadDevice({
            networkDeviceId: writtenNetworkDeviceId,
            projectId: projectId,
            props: updateBy.props,
          });
        }

        /*
         * A monitor an import, an auto import rule or an alert policy made
         * for a device is that device's already, by its provenance.
         */
        const tiedMonitors: Array<Model> =
          await this.findRowsAndHoldUpdateToThem(updateBy, {
            autoProvisionedNetworkDeviceId: true,
          });

        if (
          tiedMonitors.some((monitor: Model): boolean => {
            return Boolean(monitor.autoProvisionedNetworkDeviceId);
          })
        ) {
          throw new BadDataException(MONITOR_MADE_FOR_DEVICE_STAYS_ITS_OWN);
        }
      }
    }

    if (
      updateBy.data.dependsOnMonitors !== undefined ||
      updateBy.data.suppressAlertsWhenParentMonitorStatuses !== undefined
    ) {
      /*
       * The matched monitors' own ids (self/cycle checks) and projects
       * (parent scoping) are needed; root/API updates do not always carry
       * a tenantId. Validation itself is hoisted: the proposed lists are
       * identical for every matched monitor, so existence/project checks
       * run once per distinct project and the cycle walk runs once for
       * all targets — not once per monitor (a bulk update could match
       * thousands).
       */
      const monitorsToValidate: Array<Model> =
        await this.findRowsAndHoldUpdateToThem(updateBy, {
          _id: true,
          projectId: true,
        });

      await this.validateDependencyConfiguration({
        targets: monitorsToValidate.map((monitor: Model) => {
          return {
            monitorId: monitor.id || null,
            projectId:
              Service.getProjectToCheckRowIn(
                updateBy.props,
                monitor.projectId,
              ) || null,
          };
        }),
        proposedParents: updateBy.data.dependsOnMonitors,
        proposedSuppressionStatuses:
          updateBy.data.suppressAlertsWhenParentMonitorStatuses,
      });
    }

    /*
     * Unarchiving puts a monitor back into service the way enabling it does,
     * so it passes the same pay-as-you-go gate. Archiving is never gated: it
     * only ever stops work.
     */
    if (
      IsBillingEnabled &&
      ((updateBy.data.monitorType &&
        updateBy.data.monitorType !== MonitorType.Manual) ||
        updateBy.data.disableActiveMonitoring === false ||
        updateBy.data.isArchived === false)
    ) {
      const monitors: Array<Model> = await this.findRowsAndHoldUpdateToThem(
        updateBy,
        { projectId: true, monitorType: true },
      );
      const checkedProjects: Set<string> = new Set<string>();

      for (const monitor of monitors) {
        const monitorType: MonitorType | undefined =
          (updateBy.data.monitorType as MonitorType | undefined) ||
          monitor.monitorType;

        if (monitorType === MonitorType.Manual) {
          continue;
        }

        if (!monitor.projectId) {
          throw new BadDataException(
            "ProjectId required to enable monitoring.",
          );
        }

        if (!checkedProjects.has(monitor.projectId.toString())) {
          await PayAsYouGoBillingService.requirePayAsYouGo(monitor.projectId);
          checkedProjects.add(monitor.projectId.toString());
        }
      }

      await this.assertRoomForMonitorsMadeActive({
        monitors: monitors,
        monitorType: updateBy.data.monitorType as MonitorType | undefined,
      });
    }

    // What onUpdateSuccess compares the update with, read before the write.
    const valuesBeforeUpdate: Dictionary<EventValuesBeforeUpdate> | null =
      await this.recordStoredValuesBeforeUpdate(updateBy);

    // Rotated Incoming Request URL keys: forget the old, remember the new.
    const incomingRequestSecretKeyChange: MonitorIncomingRequestSecretKeyChangeCarry | null =
      await this.recordIncomingRequestSecretKeyBeforeUpdate(updateBy);

    /*
     * Whose switch onUpdateSuccess marks on their status timelines, and
     * whose open incidents and alerts it resolves (those turned off).
     */
    const switched: {
      monitorIdsTurnedOff: Array<string>;
      monitorIdsTurnedOn: Array<string>;
    } = await this.findMonitorIdsSwitched(updateBy);

    if (
      !valuesBeforeUpdate &&
      !criteriaChange &&
      !incomingRequestSecretKeyChange &&
      switched.monitorIdsTurnedOff.length === 0 &&
      switched.monitorIdsTurnedOn.length === 0
    ) {
      return { updateBy, carryForward: null };
    }

    const carryForward: MonitorUpdateCarryForward = {};

    if (valuesBeforeUpdate) {
      carryForward.valuesBeforeUpdate = valuesBeforeUpdate;
    }

    if (criteriaChange) {
      carryForward.criteriaChange = criteriaChange;
    }

    if (incomingRequestSecretKeyChange) {
      carryForward.incomingRequestSecretKeyChange =
        incomingRequestSecretKeyChange;
    }

    if (switched.monitorIdsTurnedOff.length > 0) {
      carryForward.monitorIdsTurnedOff = switched.monitorIdsTurnedOff;
    }

    if (switched.monitorIdsTurnedOn.length > 0) {
      carryForward.monitorIdsTurnedOn = switched.monitorIdsTurnedOn;
    }

    return { updateBy, carryForward: carryForward };
  }

  /*
   * What a write of steps hands onUpdateSuccess (MonitorCriteriaReplaced,
   * #11453): the steps it writes, the template it writes, and - for each
   * monitor it writes that holds a criteria resolving its own incidents or
   * alerts - its name, its steps and its template before the write. Null
   * when no monitor it writes holds one: nothing it takes off could be
   * left open then, and nothing is resolved or read after the write.
   */
  private getCriteriaChangeCarry(data: {
    monitors: Array<Model>;
    stepsWritten: MonitorSteps | JSONObject | null | undefined;
    writtenTemplate: WrittenMonitorTemplate;
  }): MonitorCriteriaChangeCarry | null {
    const before: MonitorCriteriaChangeCarry["before"] = {};

    for (const monitor of data.monitors) {
      if (!monitor.id || !monitor.monitorSteps) {
        continue;
      }

      const storedSteps: MonitorSteps = MonitorSteps.fromJSON(
        monitor.monitorSteps as MonitorSteps | JSONObject,
      );

      if (
        MonitorAutoResolveTemplates.isEmpty(
          MonitorAutoResolveTemplates.fromMonitorSteps(storedSteps),
        )
      ) {
        continue;
      }

      before[monitor.id.toString()] = {
        name: monitor.name || "",
        monitorSteps: storedSteps,
        monitorTemplateId: monitor.monitorTemplateId?.toString() || null,
      };
    }

    if (Object.keys(before).length === 0) {
      return null;
    }

    return {
      stepsWritten: data.stepsWritten
        ? MonitorSteps.fromJSON(data.stepsWritten as MonitorSteps | JSONObject)
        : null,
      writtenTemplate: data.writtenTemplate,
      before: before,
    };
  }

  /*
   * Once a write of steps is written: what each monitor's old criteria
   * opened and would have resolved on their own, resolved, with why
   * (MonitorCriteriaReplaced.resolveAfterWrite) - and what the incident and
   * alert templates the write took out of a criteria it kept opened
   * (#11540). What a criteria the write keeps, by its id, still has goes on
   * resolving its own records. Each monitor on its own, and a failure never
   * fails the save. A template's name is read once.
   */
  private async resolveWhatTheWriteTookOff(data: {
    criteriaChange: MonitorCriteriaChangeCarry;
    updatedItemIds: Array<ObjectID>;
    changedByUserId: ObjectID | null | undefined;
  }): Promise<void> {
    const templateNames: Map<string, Promise<string>> = new Map<
      string,
      Promise<string>
    >();

    const readTemplateName: (templateId: ObjectID) => Promise<string> = (
      templateId: ObjectID,
    ): Promise<string> => {
      const key: string = templateId.toString();
      let name: Promise<string> | undefined = templateNames.get(key);

      if (!name) {
        name = MonitorTemplateService.findOneById({
          id: templateId,
          select: { _id: true, templateName: true },
          props: { isRoot: true },
        })
          .then((template: MonitorTemplate | null): string => {
            return template?.templateName || "";
          })
          .catch((): string => {
            return "";
          });
        templateNames.set(key, name);
      }

      return name;
    };

    for (const monitorId of data.updatedItemIds) {
      const before:
        | MonitorCriteriaChangeCarry["before"][keyof MonitorCriteriaChangeCarry["before"]]
        | undefined = data.criteriaChange.before[monitorId.toString()];

      if (!before) {
        continue;
      }

      try {
        const monitor: Model | null = await this.findOneById({
          id: monitorId,
          select: { _id: true, projectId: true },
          props: { isRoot: true },
        });

        if (!monitor?.projectId) {
          continue;
        }

        await MonitorCriteriaReplaced.resolveAfterWrite({
          monitorId: monitorId,
          projectId: monitor.projectId,
          monitorName: before.name,
          stepsBefore: before.monitorSteps,
          stepsAfter: data.criteriaChange.stepsWritten,
          templateIdBefore: before.monitorTemplateId,
          writtenTemplate: data.criteriaChange.writtenTemplate,
          changedByUserId: data.changedByUserId,
          readTemplateName: readTemplateName,
        });
      } catch (error) {
        logger.error(
          "Resolving what a monitor's removed criteria left open failed in MonitorService.onUpdateSuccess",
          {
            monitorId: monitorId.toString(),
          } as LogAttributes,
        );
        logger.error(error as Error);
      }
    }
  }

  /*
   * The monitors whose monitoring this update turns off - those it writes
   * disableActiveMonitoring: true to that do not hold it already - or back
   * on - those it writes false to that hold true. Writing the switch back as
   * it is - a form that sends every field, a bulk Disable over a selection
   * that has some off already - turns nothing, so nothing is resolved or
   * marked twice, or long after the fact.
   *
   * Read from the monitors the update writes (findRowsAndHoldUpdateToThem):
   * for a teammate, the ones they may write, with the update held to them.
   * Nothing is read for an update that leaves the switch alone.
   */
  private async findMonitorIdsSwitched(updateBy: UpdateBy<Model>): Promise<{
    monitorIdsTurnedOff: Array<string>;
    monitorIdsTurnedOn: Array<string>;
  }> {
    const switched: {
      monitorIdsTurnedOff: Array<string>;
      monitorIdsTurnedOn: Array<string>;
    } = { monitorIdsTurnedOff: [], monitorIdsTurnedOn: [] };

    const turnsOff: boolean = updateBy.data.disableActiveMonitoring === true;
    const turnsOn: boolean = updateBy.data.disableActiveMonitoring === false;

    if (!turnsOff && !turnsOn) {
      return switched;
    }

    const monitors: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        disableActiveMonitoring: true,
      },
    );

    for (const monitor of monitors) {
      if (!monitor.id) {
        continue;
      }

      const isOffNow: boolean = monitor.disableActiveMonitoring === true;

      if (turnsOff && !isOffNow) {
        switched.monitorIdsTurnedOff.push(monitor.id.toString());
      }

      if (turnsOn && isOffNow) {
        switched.monitorIdsTurnedOn.push(monitor.id.toString());
      }
    }

    return switched;
  }

  /*
   * A Manual monitor given another type becomes an active monitor, so the
   * plan's limit is asked for as many as the update makes active in each
   * project (ActiveMonitorLimit). Only OneUptime's own writes may change a
   * monitor's type. Turning a monitor on, or taking it out of the archive,
   * makes none active: it was counted all along, as it is on the bill.
   */
  private async assertRoomForMonitorsMadeActive(data: {
    monitors: Array<Model>;
    monitorType: MonitorType | undefined;
  }): Promise<void> {
    if (
      !data.monitorType ||
      !MonitorTypeHelper.isBilledAsActiveMonitor(data.monitorType)
    ) {
      return;
    }

    const madeActiveByProject: Map<
      string,
      { projectId: ObjectID; count: number }
    > = new Map();

    for (const monitor of data.monitors) {
      if (
        !monitor.projectId ||
        !monitor.monitorType ||
        !MonitorTypeHelper.isManualMonitor(monitor.monitorType)
      ) {
        continue;
      }

      const key: string = monitor.projectId.toString();
      const entry: { projectId: ObjectID; count: number } =
        madeActiveByProject.get(key) || {
          projectId: monitor.projectId,
          count: 0,
        };

      entry.count += 1;
      madeActiveByProject.set(key, entry);
    }

    for (const entry of madeActiveByProject.values()) {
      await ActiveMonitorLimit.assertRoomFor({
        projectId: entry.projectId,
        adding: entry.count,
      });
    }
  }

  /*
   * What onUpdateSuccess compares an update with: the name, the description
   * and the labels of each monitor it matches, as they are stored, read
   * here, before the write - one read, of the ones the update writes and no
   * others, and only when it writes any. The monitor's "updated" feed item,
   * posted to the project's Slack and Microsoft Teams channels as well,
   * records each one that really changed (EventFieldChange): its Details
   * card sends all three with every save, and an API client, Terraform or a
   * workflow may write the whole monitor back, so their being there is no
   * news.
   *
   * Read as root - the answer only decides what the feed says - from the
   * monitors the update writes (findRowsAndHoldUpdateToThem): for a
   * teammate, the ones they may write, with the update held to them. Keyed
   * by monitor id; null, with nothing read, when the update writes none of
   * the three.
   */
  private async recordStoredValuesBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<Dictionary<EventValuesBeforeUpdate> | null> {
    const fieldsWritten: EventFieldSet = EventFieldChange.getFieldsWritten(
      updateBy.data as unknown as Record<string, unknown>,
      MONITOR_FIELDS,
    );

    if (!EventFieldChange.isAnySet(fieldsWritten)) {
      return null;
    }

    const monitors: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        ...(EventFieldChange.getSelect(fieldsWritten) as Select<Model>),
      },
    );

    const valuesBeforeUpdate: Dictionary<EventValuesBeforeUpdate> = {};

    for (const monitor of monitors) {
      if (!monitor.id) {
        continue;
      }

      valuesBeforeUpdate[monitor.id.toString()] =
        EventFieldChange.getValuesBeforeUpdate({
          record: monitor,
          fields: fieldsWritten,
        });
    }

    return valuesBeforeUpdate;
  }

  /*
   * When an update rotates or clears incomingRequestSecretKey, read the
   * previous keys before the write so onUpdateSuccess forgets them and
   * registers the new key for immediate edge secret enforcement. Zero queries
   * for any update that does not touch incomingRequestSecretKey.
   */
  private async recordIncomingRequestSecretKeyBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<MonitorIncomingRequestSecretKeyChangeCarry | null> {
    if (
      !Object.keys(updateBy.data || {}).includes("incomingRequestSecretKey")
    ) {
      return null;
    }

    const monitors: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        incomingRequestSecretKey: true,
      },
    );

    const previousKeys: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const monitor of monitors) {
      const key: string = (
        monitor.incomingRequestSecretKey?.toString() || ""
      ).trim();

      if (key && !seen.has(key.toLowerCase())) {
        seen.add(key.toLowerCase());
        previousKeys.push(key);
      }
    }

    const rawNextKey: unknown = updateBy.data.incomingRequestSecretKey;
    const nextKey: string | null =
      typeof rawNextKey === "string" || rawNextKey instanceof ObjectID
        ? rawNextKey.toString().trim() || null
        : null;

    return {
      previousKeys,
      nextKey,
    };
  }

  /*
   * Guards for the alert-dependency configuration. `undefined` means "not
   * part of this write" and validates nothing; null or an empty array
   * (clearing the config) is always valid. The proposed lists arrive in
   * whatever shape the API produced — relation objects, ObjectIDs, or
   * bare uuid strings (which DatabaseService.sanitizeCreateOrUpdate only
   * converts to entities AFTER this hook has run) — so extraction goes
   * through resolveReferenceId, and every id comparison is normalized to
   * lower case because Postgres matches uuids case-insensitively while
   * ObjectID preserves the caller's casing.
   */
  public async validateDependencyConfiguration(input: {
    /**
     * The monitors this write applies to. monitorId is null on create —
     * a new monitor cannot be part of a cycle yet.
     */
    targets: Array<{
      monitorId: ObjectID | null;
      projectId: ObjectID | null;
    }>;
    proposedParents: unknown;
    proposedSuppressionStatuses: unknown;
  }): Promise<void> {
    const distinctProjectIds: Array<ObjectID> = [];
    const seenProjectIds: Set<string> = new Set<string>();

    for (const target of input.targets) {
      const key: string | undefined = target.projectId
        ?.toString()
        .trim()
        .toLowerCase();

      if (key && !seenProjectIds.has(key)) {
        seenProjectIds.add(key);
        distinctProjectIds.push(target.projectId!);
      }
    }

    if (input.proposedParents !== undefined) {
      const parentIds: Array<ObjectID> = this.extractRelationIds(
        input.proposedParents,
      );

      if (parentIds.length > 0) {
        const parentIdSet: Set<string> = new Set<string>(
          parentIds.map((id: ObjectID) => {
            return id.toString();
          }),
        );

        for (const target of input.targets) {
          const targetKey: string | undefined = target.monitorId
            ?.toString()
            .trim()
            .toLowerCase();

          if (targetKey && parentIdSet.has(targetKey)) {
            throw new BadDataException("A monitor cannot depend on itself.");
          }
        }

        /*
         * Existence + same-project via the house validator (which owns
         * the case normalization and message wording). Once per distinct
         * project: parents must belong to every matched monitor's
         * project, so a cross-project bulk update correctly fails.
         */
        for (const projectId of distinctProjectIds) {
          await ProjectScopedReferenceValidator.validateReferencesBelongToProject(
            {
              projectId: projectId,
              subject: "monitor",
              references: parentIds.map((parentId: ObjectID) => {
                return {
                  modelName: "Monitor",
                  id: parentId,
                  service: this,
                };
              }),
            },
          );
        }

        const targetMonitorIds: Array<ObjectID> = input.targets
          .map((target: { monitorId: ObjectID | null }) => {
            return target.monitorId;
          })
          .filter((monitorId: ObjectID | null): monitorId is ObjectID => {
            return Boolean(monitorId);
          });

        if (targetMonitorIds.length > 0) {
          await this.throwIfDependencyCycle({
            targetMonitorIds,
            proposedParentIds: parentIds,
          });
        }
      }
    }

    if (input.proposedSuppressionStatuses !== undefined) {
      const statusIds: Array<ObjectID> = this.extractRelationIds(
        input.proposedSuppressionStatuses,
      );

      if (statusIds.length > 0) {
        for (const projectId of distinctProjectIds) {
          await ProjectScopedReferenceValidator.validateReferencesBelongToProject(
            {
              projectId: projectId,
              subject: "monitor",
              references: statusIds.map((statusId: ObjectID) => {
                return {
                  modelName: "Monitor Status",
                  id: statusId,
                  service: MonitorStatusService,
                };
              }),
            },
          );
        }
      }
    }
  }

  /*
   * Walk the dependency graph upward from the proposed parents; reaching
   * any monitor being updated means the write would close a cycle, which
   * would make suppression self-referential (A suppressed because of B,
   * B suppressed because of A) and must be rejected. One BFS covers every
   * target of a bulk update. The visited set bounds the walk even if a
   * cycle already exists among ancestors, and the depth cap keeps the
   * check cheap on degenerate graphs.
   *
   * This validates committed state, so two updates racing each other can
   * still jointly commit a cycle this walk could not see; the runtime
   * mutual-cycle guard in MonitorDependencySuppression fails open (pages
   * instead of suppressing) if that ever happens.
   */
  private async throwIfDependencyCycle(input: {
    targetMonitorIds: Array<ObjectID>;
    proposedParentIds: Array<ObjectID>;
  }): Promise<void> {
    const maxDepth: number = 32;

    const targetIdSet: Set<string> = new Set<string>(
      input.targetMonitorIds.map((monitorId: ObjectID) => {
        return monitorId.toString().trim().toLowerCase();
      }),
    );

    const visited: Set<string> = new Set<string>();
    let frontier: Array<ObjectID> = [...input.proposedParentIds];

    for (let depth: number = 0; depth < maxDepth; depth++) {
      if (frontier.length === 0) {
        return;
      }

      if (
        frontier.some((id: ObjectID) => {
          return targetIdSet.has(id.toString().trim().toLowerCase());
        })
      ) {
        throw new BadDataException(
          "This dependency would create a cycle: one of the selected monitors (or a monitor it depends on) already depends on this monitor.",
        );
      }

      for (const id of frontier) {
        visited.add(id.toString().trim().toLowerCase());
      }

      const rows: Array<Model> = await this.findBy({
        query: {
          _id: QueryHelper.any(frontier),
        },
        select: {
          _id: true,
          dependsOnMonitors: {
            _id: true,
          },
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      /*
       * Fail CLOSED on truncation: a frontier level wider than the query
       * limit means ancestors were dropped and a real cycle routed
       * through the remainder would be admitted. Refuse instead — the
       * sibling existence check fails closed the same way.
       */
      if (rows.length >= LIMIT_PER_PROJECT) {
        throw new BadDataException(
          "This dependency graph is too large to verify for cycles. Please reduce the number of monitors sharing one dependency level.",
        );
      }

      const next: Array<ObjectID> = [];

      for (const row of rows) {
        for (const grandParentId of this.extractRelationIds(
          row.dependsOnMonitors || [],
        )) {
          if (!visited.has(grandParentId.toString())) {
            next.push(grandParentId);
            visited.add(grandParentId.toString());
          }
        }
      }

      frontier = next;
    }

    if (frontier.length > 0) {
      throw new BadDataException(
        `Monitor dependency chains deeper than ${maxDepth} levels are not supported.`,
      );
    }
  }

  /*
   * Ids arrive as relation objects ({_id}), ObjectIDs, or bare uuid
   * strings depending on which API path produced the payload —
   * resolveReferenceId handles all three (reading only ._id/.id here
   * silently missed the bare-string shape, which DatabaseService
   * persists). Returned ids are normalized to lower case so every
   * comparison downstream matches the way Postgres matches uuids. null /
   * non-array input (explicit null is TypeORM's clear-all for relation
   * columns) yields an empty list: nothing to validate.
   */
  private extractRelationIds(relationArray: unknown): Array<ObjectID> {
    if (!Array.isArray(relationArray)) {
      return [];
    }

    const ids: Array<ObjectID> = [];
    const seen: Set<string> = new Set<string>();

    for (const item of relationArray) {
      const rawId: string | undefined = resolveReferenceId(item)
        ?.toString()
        .trim()
        .toLowerCase();

      if (rawId && !seen.has(rawId)) {
        seen.add(rawId);
        ids.push(new ObjectID(rawId));
      }
    }

    return ids;
  }

  /*
   * Guards a write to incomingEmailCustomLocalPart, the custom name of an
   * Incoming Email monitor's inbound address (see IncomingEmailMonitorAddress).
   *
   * Normalizes the value in place -- the stored name is always the bare,
   * lowercased local part, whatever the caller typed -- and refuses a name
   * that is malformed, reserved, or already another monitor's address. Every
   * project shares the one inbound domain, so "taken" is checked across ALL
   * monitors, not just this project's. The column's unique index is the
   * backstop for two writes racing past this check; this is what gives the
   * person a readable message in the common case.
   *
   * null or "" clears the custom name, which puts the generated
   * monitor-{secretKey} address back in service.
   */
  private async validateIncomingEmailCustomLocalPartUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const data: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;

    const rawValue: unknown = data["incomingEmailCustomLocalPart"];

    if (rawValue === null || rawValue === undefined || rawValue === "") {
      data["incomingEmailCustomLocalPart"] = null;
      return;
    }

    if (typeof rawValue !== "string") {
      throw new BadDataException(
        "Incoming email custom address must be a string.",
      );
    }

    const localPart: string =
      IncomingEmailMonitorAddress.normalizeCustomLocalPart({
        value: rawValue,
        inboundDomain: InboundEmailDomain,
      });

    data["incomingEmailCustomLocalPart"] = localPart;

    /*
     * The monitor the update writes. More than one is itself the error - one
     * address cannot route to two monitors - and the update is refused
     * before it writes any of them; two monitors read are enough to tell.
     */
    const written: { row: Model | null; writesMore: boolean } =
      await this.findOneRowAndHoldUpdateToIt(updateBy, {
        _id: true,
        monitorType: true,
      });

    if (written.writesMore) {
      throw new BadDataException(
        "A custom email address can only be set on one monitor at a time.",
      );
    }

    const target: Model | null = written.row;

    // Nothing matched: the update writes nothing, so there is nothing to guard.
    if (!target) {
      return;
    }

    if (target.monitorType !== MonitorType.IncomingEmail) {
      throw new BadDataException(
        "Custom email addresses can only be set on Incoming Email monitors.",
      );
    }

    const holders: Array<Model> = await this.findBy({
      query: {
        incomingEmailCustomLocalPart: localPart,
      },
      select: {
        _id: true,
      },
      limit: 2,
      skip: 0,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    const isTakenByAnotherMonitor: boolean = holders.some((holder: Model) => {
      return holder.id?.toString() !== target.id?.toString();
    });

    if (isTakenByAnotherMonitor) {
      const address: string =
        IncomingEmailMonitorAddress.getAddress({
          customLocalPart: localPart,
          inboundDomain: InboundEmailDomain,
        }) || localPart;

      throw new BadDataException(
        `The email address ${address} is already used by another monitor. Please choose a different name.`,
      );
    }
  }

  /*
   * The resources a monitor watches (hosts, clusters, databases, services
   * and the rest of an incident's affected-resource lists) must belong to
   * the monitor's project. Each one is copied onto every incident and alert
   * the monitor opens, where it puts the record on that resource's pages and
   * hands OneUptime AI a cluster or host to investigate and fix - so another
   * project's id here would let this project reach that project's
   * infrastructure. An empty list only removes links and needs no check.
   */
  private async validateLinkedResourcesBelongToProject(data: {
    payload: unknown;
    getProjectIds: () => Promise<Array<ObjectID>>;
  }): Promise<void> {
    const relations: Array<ProjectScopedRelation> =
      getAffectedResourceRelations(this.getModel()).filter(
        (relation: ProjectScopedRelation): boolean => {
          return (
            resolveReferenceIds(
              (data.payload as Dictionary<unknown>)?.[relation.column],
            ).length > 0
          );
        },
      );

    if (relations.length === 0) {
      return;
    }

    for (const projectId of await data.getProjectIds()) {
      await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
        projectId: projectId,
        subject: "monitor",
        references: ProjectScopedReferenceValidator.getRelationReferences({
          payload: data.payload,
          relations: relations,
        }),
      });
    }
  }

  /*
   * WHO SET NETWORK DEVICE, RECORDED WITH EVERY WRITE OF IT (issue #9904):
   * Automatic when OneUptime's address rule set it (WRITES_TIED_BY_ADDRESS)
   * or its own code says so (a root write naming the source itself: a tie
   * that follows its monitor's probes, the backfill), and Person for any
   * other write - a tie picked in the form, on the Details card or a
   * device's Monitors card, or one taken off. OneUptime changes only its
   * own ties when a monitor's probes change, so a person's choice stays as
   * they made it.
   *
   * Written once the caller has passed every permission check: the column
   * is OneUptime's alone, and set any earlier it would be held against the
   * caller's column permissions (DatabaseService.onUpdatePermitted).
   */
  public static getNetworkDeviceTieSourceOfWrite(data: {
    write: NetworkDeviceWrite;
    payload: Record<string, unknown>;
    props: DatabaseCommonInteractionProps;
  }): NetworkDeviceTieSource {
    if (WRITES_TIED_BY_ADDRESS.has(data.write)) {
      return NetworkDeviceTieSource.Automatic;
    }

    const named: NetworkDeviceTieSource | null = readNetworkDeviceTieSource(
      data.payload["networkDeviceTieSource"],
    );

    if (named && data.props.isRoot) {
      return named;
    }

    return NetworkDeviceTieSource.Person;
  }

  @CaptureSpan()
  protected override async onCreatePermitted(
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    await super.onCreatePermitted(onCreate);

    const data: Model = onCreate.createBy.data;

    /*
     * The template a monitor is created from, kept when a person moves it to
     * another or unlinks it (Monitor.createdFromMonitorTemplateId, issues
     * #11260, #11266): what every import, auto import rule and alert policy
     * that makes a device's monitor from a template reads. Under either of
     * its names: onBeforeCreate refused two that disagree. A value only
     * OneUptime's own create can have given is kept (a person's was taken
     * out of the create before its hooks: ColumnsOnlyOneUptimeWrites).
     */
    const monitorTemplateId: ObjectID | null = RelationIdUtil.readConsistent(
      data as unknown as Record<string, unknown>,
      MONITOR_TEMPLATE_RELATION_KEYS,
      "Monitor Template",
    );

    if (monitorTemplateId && !data.createdFromMonitorTemplateId) {
      data.createdFromMonitorTemplateId = new ObjectID(
        monitorTemplateId.toString(),
      );
    }

    // Under either of its names: onBeforeCreate refused two that disagree.
    if (
      !RelationIdUtil.readConsistent(
        data as unknown as Record<string, unknown>,
        NETWORK_DEVICE_KEYS,
        "Network Device",
      )
    ) {
      return;
    }

    data.networkDeviceTieSource = Service.getNetworkDeviceTieSourceOfWrite({
      write: onCreate.createBy,
      payload: data as unknown as Record<string, unknown>,
      props: onCreate.createBy.props,
    });
  }

  @CaptureSpan()
  protected override async onUpdatePermitted(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await super.onUpdatePermitted(updateBy);

    const updateDataKeys: Array<string> = Object.keys(updateBy.data || {});

    if (
      RelationIdUtil.isWritten(updateDataKeys, MONITOR_TEMPLATE_RELATION_KEYS)
    ) {
      await this.keepWhatTheTemplateChangeLeaves(updateBy);
    }

    if (!RelationIdUtil.isWritten(updateDataKeys, NETWORK_DEVICE_KEYS)) {
      return;
    }

    const payload: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;

    payload["networkDeviceTieSource"] =
      Service.getNetworkDeviceTieSourceOfWrite({
        write: updateBy,
        payload: payload,
        props: updateBy.props,
      });
  }

  /*
   * A write that moves monitors to another template, or off their template,
   * keeps what an import, an auto import rule and an alert policy read of
   * them (MonitorTemplateChangeProvenance, issues #11260, #11266): the
   * template each was created from, and - for a person's write - each lets
   * go of its alert policy. Written once every check has passed, so a write
   * that is refused keeps nothing, and in the same statement as the move
   * when every monitor it writes keeps the same: that is every write of one
   * monitor (the dashboard's, the API's, a bulk change's). A write of several
   * monitors that keep different things has each kept by itself first, one
   * statement per monitor, so no monitor is ever on its new template without
   * them.
   */
  private async keepWhatTheTemplateChangeLeaves(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const writtenMonitorTemplateId: ObjectID | null =
      RelationIdUtil.readConsistent(
        updateBy.data as unknown as Record<string, unknown>,
        MONITOR_TEMPLATE_RELATION_KEYS,
        "Monitor Template",
      );

    const monitors: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        monitorTemplateId: true,
        createdFromMonitorTemplateId: true,
        networkAlertPolicyId: true,
      },
    );

    const patches: Array<{
      monitorId: ObjectID;
      patch: TemplateChangeProvenancePatch;
    }> = monitors.flatMap(
      (
        monitor: Model,
      ): Array<{
        monitorId: ObjectID;
        patch: TemplateChangeProvenancePatch;
      }> => {
        if (!monitor.id) {
          return [];
        }

        return [
          {
            monitorId: monitor.id,
            patch: MonitorTemplateChangeProvenance.getPatch({
              stored: monitor,
              writtenMonitorTemplateId: writtenMonitorTemplateId,
              isOneUptimesOwnWrite: Boolean(updateBy.props.isRoot),
            }),
          },
        ];
      },
    );

    if (
      patches.every(
        (entry: { patch: TemplateChangeProvenancePatch }): boolean => {
          return MonitorTemplateChangeProvenance.isEmpty(entry.patch);
        },
      )
    ) {
      return;
    }

    const firstPatch: TemplateChangeProvenancePatch = patches[0]!.patch;

    if (
      patches.every(
        (entry: { patch: TemplateChangeProvenancePatch }): boolean => {
          return MonitorTemplateChangeProvenance.areEqual(
            entry.patch,
            firstPatch,
          );
        },
      )
    ) {
      Object.assign(
        updateBy.data as unknown as Record<string, unknown>,
        firstPatch,
      );
      return;
    }

    for (const entry of patches) {
      if (MonitorTemplateChangeProvenance.isEmpty(entry.patch)) {
        continue;
      }

      await this.updateColumnsByIdWithoutHooks({
        id: entry.monitorId,
        data: entry.patch as PartialEntity<Model>,
      });
    }
  }

  /*
   * Moves a telemetry monitor's next evaluation to its interval's next run,
   * at its own moment of the interval (TelemetryMonitorSchedule): the time
   * the telemetry scheduler would stamp had it queued the monitor just now.
   * Returns that time, or null when nothing was moved:
   *
   *   - a monitor never scheduled stays due now, so a monitor whose
   *     interval is set as it is made is still evaluated at once;
   *   - one the scheduler stamped since `nextMonitorAt` was read keeps the
   *     scheduler's stamp (compare-and-set on the time read).
   *
   * Scheduler bookkeeping, like the scheduler's own stamp: one statement,
   * no hooks.
   */
  @CaptureSpan()
  public async rescheduleTelemetryMonitor(data: {
    monitorId: ObjectID;
    monitoringInterval: string | null | undefined;
    nextMonitorAt: Date | null | undefined;
    now?: Date | undefined;
  }): Promise<Date | null> {
    if (!data.nextMonitorAt) {
      return null;
    }

    const nextMonitorAt: Date = TelemetryMonitorSchedule.getNextRunAt({
      monitorId: data.monitorId,
      monitoringInterval: data.monitoringInterval,
      after: data.now || OneUptimeDate.getCurrentDate(),
    });

    await this.updateColumnsByIdWithoutHooks({
      id: data.monitorId,
      data: {
        telemetryMonitorNextMonitorAt: nextMonitorAt,
      } as PartialEntity<Model>,
      expectedData: {
        telemetryMonitorNextMonitorAt: data.nextMonitorAt,
      } as PartialEntity<Model>,
      skipUpdateDateColumn: true,
    });

    return nextMonitorAt;
  }

  @CaptureSpan()
  public override async updateColumnsByIdWithoutHooks(input: {
    id: ObjectID;
    data: PartialEntity<Model>;
    expectedData?: PartialEntity<Model>;
    skipUpdateDateColumn?: boolean;
    moveVersionOn?: boolean;
  }): Promise<void> {
    await super.updateColumnsByIdWithoutHooks(input);

    if (
      input.data &&
      MonitorEvaluationConfigCache.touchesCachedColumn(
        input.data as unknown as Record<string, unknown>,
      )
    ) {
      await MonitorEvaluationConfigCache.invalidateMonitor(input.id);
    }
  }

  @CaptureSpan()
  public override async compareAndSetColumnsByIdWithoutHooks(input: {
    id: ObjectID;
    data: PartialEntity<Model>;
    expectedData: PartialEntity<Model>;
    skipUpdateDateColumn?: boolean;
  }): Promise<boolean> {
    const updated: boolean = await super.compareAndSetColumnsByIdWithoutHooks(
      input,
    );

    if (
      updated &&
      input.data &&
      MonitorEvaluationConfigCache.touchesCachedColumn(
        input.data as unknown as Record<string, unknown>,
      )
    ) {
      await MonitorEvaluationConfigCache.invalidateMonitor(input.id);
    }

    return updated;
  }

  @CaptureSpan()
  public override async updateColumnsByIdIfUnlockedWithoutHooks(input: {
    id: ObjectID;
    data: PartialEntity<Model>;
    expectedData?: PartialEntity<Model>;
    skipUpdateDateColumn?: boolean;
  }): Promise<boolean> {
    const updated: boolean =
      await super.updateColumnsByIdIfUnlockedWithoutHooks(input);

    if (
      updated &&
      input.data &&
      MonitorEvaluationConfigCache.touchesCachedColumn(
        input.data as unknown as Record<string, unknown>,
      )
    ) {
      await MonitorEvaluationConfigCache.invalidateMonitor(input.id);
    }

    return updated;
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: ObjectID[],
  ): Promise<OnUpdate<Model>> {
    if (updatedItemIds.length > 0) {
      await MonitorEvaluationConfigCache.invalidateMonitors(updatedItemIds);
    }

    const incomingRequestSecretKeyChange:
      | MonitorIncomingRequestSecretKeyChangeCarry
      | undefined = (
      onUpdate.carryForward as MonitorUpdateCarryForward | undefined
    )?.incomingRequestSecretKeyChange;

    if (incomingRequestSecretKeyChange && updatedItemIds.length > 0) {
      const nextNormalized: string = (
        incomingRequestSecretKeyChange.nextKey || ""
      ).toLowerCase();

      for (const previousKey of incomingRequestSecretKeyChange.previousKeys) {
        if (previousKey.toLowerCase() === nextNormalized) {
          continue;
        }

        await MonitorSecretKeyCache.forget({
          kind: MonitorSecretKeyKind.IncomingRequest,
          secretKey: previousKey,
        });
        await IncomingRequestKnownKeyStore.forget(previousKey);
      }

      if (incomingRequestSecretKeyChange.nextKey) {
        await IncomingRequestKnownKeyStore.remember(
          incomingRequestSecretKeyChange.nextKey,
        );
      }
    }
    /*
     * The status the update wrote, under either of its names: onBeforeUpdate
     * refused two that disagree, so this reads one value.
     */
    const updatedMonitorStatusId: ObjectID | null =
      RelationIdUtil.readConsistent(
        onUpdate.updateBy.data as unknown as Record<string, unknown>,
        CURRENT_MONITOR_STATUS_KEYS,
        "Monitor Status",
      );

    if (updatedMonitorStatusId && onUpdate.updateBy.props.tenantId) {
      await this.changeMonitorStatus(
        onUpdate.updateBy.props.tenantId as ObjectID,
        updatedItemIds as Array<ObjectID>,
        updatedMonitorStatusId,
        true, // notifyOwners = true
        "This status was changed when the monitor was updated.",
        undefined,
        {
          isRoot: true,
        },
      );
    }

    /*
     * A pause lifted - switched back on, unarchived, its maintenance window
     * over, its manual incident resolved: its probes are due now. While it
     * could not be probed the claim set them aside for up to a quarter of
     * an hour (MonitorProbeService.setAsideUnprobeable), and turning a
     * monitor back on must not wait for that. Its own try, the house rule
     * for this hook: the monitor is saved already.
     */
    if (
      updatedItemIds.length > 0 &&
      Service.liftsAPause(onUpdate.updateBy.data)
    ) {
      try {
        await MonitorProbeService.makeDueNowForMonitors({
          monitorIds: updatedItemIds,
        });
      } catch (error) {
        logger.error(
          "MonitorService.onUpdateSuccess: could not make the probes of monitors whose pause was lifted due now; the claim picks them up within a quarter of an hour.",
        );
        logger.error(error as Error);
      }
    }

    if (updatedItemIds.length > 0) {
      /*
       * Batch-load all updated monitors in one query when updating multiple
       * monitors instead of N+1 sequential findOneById() calls. Keep
       * findOneById for the single-monitor path.
       */
      const monitorsById: Map<string, Model> = new Map<string, Model>();

      if (updatedItemIds.length === 1) {
        const singleMonitor: Model | null = await this.findOneById({
          id: updatedItemIds[0]!,
          select: {
            projectId: true,
            name: true,
            monitorType: true,
            monitoringInterval: true,
            telemetryMonitorNextMonitorAt: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (singleMonitor) {
          monitorsById.set(
            updatedItemIds[0]!.toString().toLowerCase(),
            singleMonitor,
          );
        }
      } else {
        for (
          let start: number = 0;
          start < updatedItemIds.length;
          start += LIMIT_MAX
        ) {
          const idChunk: Array<ObjectID> = updatedItemIds.slice(
            start,
            start + LIMIT_MAX,
          );
          const batchMonitors: Array<Model> = await this.findBy({
            query: {
              _id: QueryHelper.any(idChunk),
            },
            select: {
              _id: true,
              projectId: true,
              name: true,
              monitorType: true,
              monitoringInterval: true,
              telemetryMonitorNextMonitorAt: true,
            },
            limit: idChunk.length,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

          for (const batchMonitor of batchMonitors) {
            if (batchMonitor._id) {
              monitorsById.set(
                batchMonitor._id.toString().toLowerCase(),
                batchMonitor,
              );
            }
          }
        }
      }

      for (const monitorId of updatedItemIds) {
        const monitor: Model | null =
          monitorsById.get(monitorId.toString().toLowerCase()) || null;

        const projectId: ObjectID = monitor!.projectId!;
        // The monitor's name, inside its link's own text.
        const monitorName: string = monitor!.name!;

        let shouldAddMonitorFeed: boolean = false;
        const createdByUserId: ObjectID | undefined | null =
          onUpdate.updateBy.props.userId;

        const monitorLink: string = (
          await this.getMonitorLinkInDashboard(projectId!, monitorId!)
        ).toString();

        /*
         * Written to follow the name of whoever made the change, which its
         * message opens with: "Valeria Mustafaeva updated Monitor API
         * Health." Read after a name, "Monitor API Health was updated."
         * became "Valeria Mustafaeva Monitor API Health was updated." A
         * change nobody made by hand still reads "Monitor API Health was
         * updated."
         */
        let feedInfoInMarkdown: string = (
          FeedWorkspaceNotificationUtil.hasAuthor({ userId: createdByUserId })
            ? mdText`✏️ Updated Monitor **[${monitorName}](${monitorLink})**.`
            : mdText`Monitor **[${monitorName}](${monitorLink}) was updated.**`
        ).toString();

        if (onUpdate.updateBy.data.monitoringInterval) {
          await MonitorProbeService.updateNextPingAtForMonitor({
            monitorId: monitorId,
          });
        }

        /*
         * A telemetry monitor given a new interval - or none, which is every
         * minute - runs on it from now: its next evaluation is the new
         * schedule's next run, at its own moment of the interval
         * (TelemetryMonitorSchedule), not the one its old interval had it
         * due at, which could be a day away. No evaluation is added: the
         * next is moved. Its own try, the house rule for this hook: the
         * monitor is saved already.
         */
        if (
          Object.prototype.hasOwnProperty.call(
            onUpdate.updateBy.data,
            "monitoringInterval",
          ) &&
          monitor?.monitorType &&
          MonitorTypeHelper.isTelemetryMonitor(monitor.monitorType)
        ) {
          try {
            await this.rescheduleTelemetryMonitor({
              monitorId: monitorId,
              monitoringInterval: monitor.monitoringInterval,
              nextMonitorAt: monitor.telemetryMonitorNextMonitorAt,
            });
          } catch (error) {
            logger.error(
              "MonitorService.onUpdateSuccess: could not move a telemetry monitor to its new interval; it is evaluated at the time its old interval had it due, and on the new one from then.",
              {
                projectId: projectId?.toString(),
                monitorId: monitorId?.toString(),
              } as LogAttributes,
            );
            logger.error(error as Error);
          }
        }

        /*
         * The "stays in sync" half of custom field value mapping
         * (OneUptime/oneuptime#3549): alerts, incidents and maintenance events
         * attached to this monitor whose custom fields are configured to
         * inherit from it are brought back in line.
         *
         * `!== undefined` rather than truthiness: clearing the bag arrives as
         * `{}` or null, and is exactly the edit worth reacting to. In its own
         * try/catch because a propagation failure must never fail the
         * operator's save — the house rule for every side effect in this hook.
         */
        if (onUpdate.updateBy.data.customFields !== undefined) {
          try {
            await CustomFieldMappingService.propagateFromSourceRecord({
              resource: CustomFieldMappingSourceResource.Monitor,
              sourceId: monitorId,
              projectId: projectId,
            });
          } catch (error) {
            logger.error(
              "Custom field value mapping: propagating monitor custom fields failed in MonitorService.onUpdateSuccess",
              {
                projectId: projectId?.toString(),
                monitorId: monitorId?.toString(),
              } as LogAttributes,
            );
            logger.error(error as Error);
          }
        }

        if (onUpdate.updateBy.data.monitorSteps) {
          const validMonitorStepIds: Array<string> = this.extractMonitorStepIds(
            onUpdate.updateBy.data.monitorSteps as MonitorSteps | JSONObject,
          );

          await MonitorProbeService.pruneStaleLastMonitoringLogEntries({
            monitorId: monitorId,
            validMonitorStepIds: validMonitorStepIds,
          });

          /*
           * Probes picked or dropped on a Probe Status monitor: judge it on
           * them now, in the background so the save returns at once.
           */
          if (monitor?.monitorType === MonitorType.ProbeStatus) {
            ProbeStatusMonitorEvaluator.evaluateMonitorById(monitorId).catch(
              (error: Error) => {
                logger.error(
                  "Probe Status evaluation after an update failed in MonitorService.onUpdateSuccess",
                  {
                    projectId: projectId?.toString(),
                    monitorId: monitorId?.toString(),
                  } as LogAttributes,
                );
                logger.error(error);
              },
            );
          }
        }

        /*
         * A line for each of the name, the description and the labels the
         * update really changed, against what the monitor held before the
         * write (recordStoredValuesBeforeUpdate): writing back what it holds
         * - every save of its Details card sends all three - adds none. One
         * the read did not see counts as changed.
         */
        const fieldChanges: EventFieldSet = EventFieldChange.getChanges({
          written: onUpdate.updateBy.data as unknown as Record<string, unknown>,
          valuesBeforeUpdate: (
            onUpdate.carryForward as
              | MonitorUpdateCarryForward
              | null
              | undefined
          )?.valuesBeforeUpdate?.[monitorId.toString()],
          kind: MONITOR_FIELDS,
        });

        const fieldsMarkdown: MarkdownText =
          await EventFieldChange.getFeedMarkdown({
            written: onUpdate.updateBy.data as unknown as Record<
              string,
              unknown
            >,
            changes: fieldChanges,
            projectId: projectId,
            recordName: "Monitor",
            kind: MONITOR_FIELDS,
          });

        if (!fieldsMarkdown.isEmpty()) {
          feedInfoInMarkdown += fieldsMarkdown.toString();
          shouldAddMonitorFeed = true;
        }

        if (shouldAddMonitorFeed) {
          await MonitorFeedService.createMonitorFeedItem({
            monitorId: monitorId,
            projectId: onUpdate.updateBy.props.tenantId as ObjectID,
            monitorFeedEventType: MonitorFeedEventType.MonitorUpdated,
            displayColor: Gray500,
            feedInfoInMarkdown: feedInfoInMarkdown,
            userId: createdByUserId || undefined,
            workspaceNotification: {
              sendWorkspaceNotification: true,
              // Who changed it - the name, the labels - as the feed names them.
              leadWithAuthor: true,
            },
          });
        }
      }
    }

    const monitorIdsTurnedOff: Set<string> = new Set<string>(
      (onUpdate.carryForward as MonitorUpdateCarryForward | null | undefined)
        ?.monitorIdsTurnedOff || [],
    );
    const monitorIdsTurnedOn: Set<string> = new Set<string>(
      (onUpdate.carryForward as MonitorUpdateCarryForward | null | undefined)
        ?.monitorIdsTurnedOn || [],
    );

    /*
     * Monitoring turned off or back on: marked on each monitor's status
     * timeline (MonitorStatusTimelineService.recordMonitoringSwitch, issue
     * #6480), so uptime, status pages and SLOs leave out the time it is off
     * instead of counting it as the status it was left at. First, so the
     * status changes turning it off leads to - below - fall in the time it
     * is off. Each monitor in a try/catch of its own, as a side effect never
     * fails the save.
     */
    for (const monitorId of updatedItemIds) {
      const isTurnedOff: boolean = monitorIdsTurnedOff.has(
        monitorId.toString(),
      );

      if (!isTurnedOff && !monitorIdsTurnedOn.has(monitorId.toString())) {
        continue;
      }

      try {
        await MonitorStatusTimelineService.recordMonitoringSwitch({
          monitorId: monitorId,
          isMonitoringOff: isTurnedOff,
          switchedByUserId: onUpdate.updateBy.props.userId,
        });
      } catch (error) {
        logger.error(
          "Marking a monitor's monitoring turned off or on on its status timeline failed in MonitorService.onUpdateSuccess",
          {
            monitorId: monitorId?.toString(),
          } as LogAttributes,
        );
        logger.error(error as Error);
      }
    }

    /*
     * Criteria taken off a monitor: nothing can resolve what they opened
     * once they are gone, so what they would have resolved on their own is
     * resolved now, with why (MonitorCriteriaReplaced, #11453) - for every
     * write of steps, a template's sync, a link or an unlink, a person's
     * edit, the API and Terraform alike. Awaited, so the sync's summary
     * counts them and a page that reloads after the save shows them
     * resolved; before MonitorTurnedOff, which resolves what the criteria
     * the write kept would have, when it turns monitoring off too.
     */
    const criteriaChange: MonitorCriteriaChangeCarry | undefined = (
      onUpdate.carryForward as MonitorUpdateCarryForward | null | undefined
    )?.criteriaChange;

    if (criteriaChange && updatedItemIds.length > 0) {
      await this.resolveWhatTheWriteTookOff({
        criteriaChange: criteriaChange,
        updatedItemIds: updatedItemIds,
        changedByUserId: onUpdate.updateBy.props.userId,
      });
    }

    /*
     * Monitoring turned off: nothing checks these monitors any more, so the
     * open incidents and alerts each would have resolved itself on recovery
     * are resolved now (MonitorTurnedOff, issue #6400). Awaited, so a page
     * that reloads after the switch shows them resolved; each monitor in a
     * try/catch of its own, as a side effect never fails the save.
     */
    for (const monitorId of updatedItemIds) {
      if (!monitorIdsTurnedOff.has(monitorId.toString())) {
        continue;
      }

      try {
        await MonitorTurnedOff.resolveWhatItWouldHaveResolved({
          monitorId: monitorId,
          turnedOffByUserId: onUpdate.updateBy.props.userId,
        });
      } catch (error) {
        logger.error(
          "Resolving what a monitor would have resolved after its monitoring was turned off failed in MonitorService.onUpdateSuccess",
          {
            monitorId: monitorId?.toString(),
          } as LogAttributes,
        );
        logger.error(error as Error);
      }
    }

    /*
     * The network devices these monitors back are stamped again when the
     * update turns monitoring off or on, or archives or unarchives them
     * (issue #6965): a device takes no status from a monitor that is not
     * checked, so its site's roll-up, the Network Map and the site's alerts
     * stop counting the status the monitor was left at, and follow it again
     * once it is checked. After MonitorTurnedOff, so what the devices end up
     * with is the monitor as the save left it. Archiving reads no "before",
     * so every monitor an archive write touched is re-stamped: a device that
     * already agrees is not written again. Never fails the save.
     */
    const isArchiveWrite: boolean =
      onUpdate.updateBy.data.isArchived !== undefined;

    const monitorIdsWhoseDevicesToRestamp: Array<ObjectID> =
      updatedItemIds.filter((monitorId: ObjectID): boolean => {
        return (
          isArchiveWrite ||
          monitorIdsTurnedOff.has(monitorId.toString()) ||
          monitorIdsTurnedOn.has(monitorId.toString())
        );
      });

    if (monitorIdsWhoseDevicesToRestamp.length > 0) {
      try {
        await NetworkDeviceService.refreshStampsOfDevicesBoundToMonitors({
          monitorIds: monitorIdsWhoseDevicesToRestamp,
        });
      } catch (error) {
        logger.error(
          "Stamping the network devices of monitors turned off, on, archived or unarchived again failed in MonitorService.onUpdateSuccess",
          {
            monitorIds: monitorIdsWhoseDevicesToRestamp
              .map((monitorId: ObjectID): string => {
                return monitorId.toString();
              })
              .join(","),
          } as LogAttributes,
        );
        logger.error(error as Error);
      }
    }

    /*
     * Keep monitoring during incidents switched (issue #11141): the monitor
     * is paused or resumed at once, as the open incidents declared by hand
     * on it now say - turned on while one pauses it, its checks start again
     * now, not once the incident is resolved. And monitoring turned back on:
     * while such an incident pauses it with no status of its own, its time
     * is still left out of uptime from here (MonitorIncidentPause). Either
     * way it is put in the most severe status of what pauses it then, when
     * it is not in it (#11432): turned on, an incident's status gives way to
     * that of maintenance still holding the monitor. Each monitor on its
     * own; a side effect never fails the save.
     */
    if (
      onUpdate.updateBy.data.keepMonitoringDuringIncidents !== undefined ||
      monitorIdsTurnedOn.size > 0
    ) {
      for (const monitorId of updatedItemIds) {
        if (
          onUpdate.updateBy.data.keepMonitoringDuringIncidents === undefined &&
          !monitorIdsTurnedOn.has(monitorId.toString())
        ) {
          continue;
        }

        try {
          const projectId: ObjectID | undefined =
            (onUpdate.updateBy.props.tenantId as ObjectID | undefined) ||
            (
              await this.findOneById({
                id: monitorId,
                select: {
                  projectId: true,
                },
                props: {
                  isRoot: true,
                },
              })
            )?.projectId;

          if (!projectId) {
            continue;
          }

          await MonitorIncidentPause.syncMonitors({
            projectId: projectId,
            monitorIds: [monitorId],
            putInHeldStatus: true,
          });
        } catch (error) {
          logger.error(
            "Pausing or resuming a monitor for its incidents after Keep monitoring during incidents changed failed in MonitorService.onUpdateSuccess",
            {
              monitorId: monitorId?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
        }
      }
    }

    /*
     * Keep request content changed: an Incoming Request monitor's latest
     * request, as people read it, is written again from the request as it
     * came, so the switch covers it now and not from the next request on.
     * Each monitor in a try/catch of its own, as a side effect never fails
     * the save.
     */
    if (onUpdate.updateBy.data.keepResponseContent !== undefined) {
      for (const monitorId of updatedItemIds) {
        try {
          await this.rewriteLatestIncomingRequestForReaders(monitorId);
        } catch (error) {
          logger.error(
            "Writing the latest incoming request again after Keep request content changed failed in MonitorService.onUpdateSuccess",
            {
              monitorId: monitorId?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
        }
      }
    }

    /*
     * SLO monitor rules match on labels, type, name and description, so an edit to
     * any of those fields can pull this monitor into an SLO's error budget or
     * push it out of one. Keyed on `!== undefined` rather than on a non-empty
     * value: clearing every label arrives as `[]`, and that is precisely the
     * edit that should detach the monitor from every rule-driven SLO.
     */
    if (
      (onUpdate.updateBy.data.labels !== undefined ||
        onUpdate.updateBy.data.monitorType !== undefined ||
        onUpdate.updateBy.data.name !== undefined ||
        onUpdate.updateBy.data.description !== undefined) &&
      updatedItemIds.length > 0
    ) {
      for (const monitorId of updatedItemIds) {
        try {
          await ServiceLevelObjectiveMonitorRuleEngineService.syncSlosForMonitor(
            {
              monitorId: monitorId,
              projectId: onUpdate.updateBy.props.tenantId as ObjectID,
            },
          );
        } catch (error) {
          logger.error(
            "Syncing SLO monitor rules failed in MonitorService.onUpdateSuccess",
            {
              monitorId: monitorId?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
        }
      }
    }

    /*
     * Status page monitor rules match on labels, name and description, so an
     * edit to any of the three can pull this monitor onto a status page or
     * push it off one. Keyed on `!== undefined` for the same reason as the SLO
     * block above: clearing every label arrives as `[]`, and that is exactly
     * the edit that should detach the monitor from every label-driven rule.
     */
    if (
      (onUpdate.updateBy.data.labels !== undefined ||
        onUpdate.updateBy.data.name !== undefined ||
        onUpdate.updateBy.data.description !== undefined) &&
      updatedItemIds.length > 0
    ) {
      for (const monitorId of updatedItemIds) {
        try {
          await StatusPageMonitorRuleEngineService.syncRulesForMonitor({
            monitorId: monitorId,
            projectId: onUpdate.updateBy.props.tenantId as ObjectID,
          });
        } catch (error) {
          logger.error(
            "Syncing status page monitor rules failed in MonitorService.onUpdateSuccess",
            {
              monitorId: monitorId?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
        }
      }
    }

    return onUpdate;
  }

  /*
   * An Incoming Request monitor's latest request, as people read it
   * (Monitor.incomingMonitorRequest), written again from the request as it
   * came by the monitor's switch as it stands now (LatestIncomingRequest):
   * after the switch changed, and once for each monitor whose request was
   * kept once only, before the two copies were split. One statement, and
   * only while the monitor still holds what was read - a request that came
   * in meanwhile wrote both copies itself. True when it wrote.
   */
  public async rewriteLatestIncomingRequestForReaders(
    monitorId: ObjectID,
  ): Promise<boolean> {
    const monitor: Model | null = await this.findOneById({
      id: monitorId,
      select: {
        keepResponseContent: true,
        incomingMonitorRequest: true,
        incomingMonitorRequestAsReceived: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!monitor) {
      return false;
    }

    const rewrite: ReadersCopyRewrite | null =
      LatestIncomingRequest.getReadersCopyRewrite(monitor);

    if (!rewrite) {
      return false;
    }

    return await this.compareAndSetColumnsByIdWithoutHooks({
      id: monitorId,
      // JSON columns: their deep partial type is too deep to check here.
      data: rewrite.data as unknown as PartialEntity<Model>,
      expectedData: rewrite.expectedData as unknown as PartialEntity<Model>,
      /*
       * A copy the server keeps, not an edit: the save that changed the
       * switch moved updatedAt already.
       */
      skipUpdateDateColumn: true,
    });
  }

  /*
   * Whether an update writes any of the four pause flags
   * (MONITOR_PAUSE_FLAGS_SELECT) to false - switched back on, unarchived,
   * out of maintenance, its manual incident resolved - so the monitor may
   * be probed again, unless another flag still holds it. Writing a flag
   * back as false where it already was counts too: its probes are then
   * made due a little early, which costs one check.
   */
  public static liftsAPause(data: unknown): boolean {
    if (!data || typeof data !== "object") {
      return false;
    }

    const written: Record<string, unknown> = data as Record<string, unknown>;

    return Object.keys(MONITOR_PAUSE_FLAGS_SELECT).some(
      (flag: string): boolean => {
        return written[flag] === false;
      },
    );
  }

  /*
   * The monitors that are checked: none of the four pause flags set (see
   * MonitorPauseState, which is the same rule for a monitor already read).
   * An archived monitor is out of service whatever its other flags say, so
   * every worker, probe and ingest path that finds monitors through this
   * query leaves it alone.
   */
  public getEnabledMonitorQuery(): Query<Model> {
    return {
      isArchived: false,
      disableActiveMonitoring: false, // do not fetch if disabled is true.
      disableActiveMonitoringBecauseOfManualIncident: false,
      disableActiveMonitoringBecauseOfScheduledMaintenanceEvent: false,
    };
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    /*
     * When the monitor's feed starts (MonitorCreateCarryForward): now,
     * before the monitor is written and so before any entry about it can be.
     */
    const feedStartsAt: Date = OneUptimeDate.getCurrentDate();

    // The owners picked in the form are asked about now, before anything is saved.
    await OwnerRuleAssignment.checkOwnersPickedOnCreate({
      ownerUserService: MonitorOwnerUserService,
      ownerTeamService: MonitorOwnerTeamService,
      resourceIdColumn: "monitorId",
      resourceModelType: Model,
      resource: createBy.data,
      miscDataProps: createBy.miscDataProps,
      props: createBy.props,
    });

    if (!createBy.data.monitorType) {
      throw new BadDataException("Monitor type required to create monitor.");
    }

    // Each step is a check a probe runs and reports (MonitorStepLimit).
    MonitorStepLimit.assertWithinLimit(createBy.data.monitorSteps);

    if (!Object.values(MonitorType).includes(createBy.data.monitorType)) {
      throw new BadDataException(
        `Invalid monitor type "${
          createBy.data.monitorType
        }". Valid monitor types are ${Object.values(MonitorType).join(", ")}.`,
      );
    }

    if (!createBy.props.tenantId) {
      throw new BadDataException("ProjectId required to create monitor.");
    }

    /*
     * A monitor that runs the project's own code, connects to a database it
     * names, or checks a JavaScript expression is held back from a trial
     * without a card (Utils/Billing/TrialFeatureGate).
     */
    const heldBackFeature: TrialHeldBackFeature | null = getHeldBackMonitorUse({
      monitorType: createBy.data.monitorType,
      monitorSteps: createBy.data.monitorSteps,
    });

    if (heldBackFeature) {
      await TrialFeatureGate.assertMayUse({
        projectId: createBy.props.tenantId,
        feature: heldBackFeature,
        props: createBy.props,
      });
    }

    // A Synthetic step with no browser or no screen size would run nothing.
    SyntheticMonitorStepsUtil.assertRunsSomewhere({
      monitorType: createBy.data.monitorType,
      monitorSteps: createBy.data.monitorSteps,
    });

    /*
     * Nor a value no check reads: a rolling time that means none reads a
     * window of no length, and a filter condition that means none never
     * matches (MonitorStepsValuesUtil).
     */
    MonitorStepsValuesUtil.assertValuesReadable({
      monitorType: createBy.data.monitorType,
      monitorSteps: createBy.data.monitorSteps,
    });

    /*
     * Canonicalize the monitoring interval before anything is persisted.
     *
     * Gated on key presence, not truthiness: createBy.data is a model
     * INSTANCE whose columns are all declared `= undefined`, and null is a
     * meaningful value here ("no schedule"), so a truthiness test would skip
     * exactly the writes that need checking.
     */
    if (createBy.data.monitoringInterval !== undefined) {
      (createBy.data as unknown as Record<string, unknown>)[
        "monitoringInterval"
      ] = MonitoringIntervalValidator.validateAndNormalize(
        createBy.data.monitoringInterval,
      );
    }

    /*
     * Validate the request's shape before consulting billing. A conflicting
     * Monitor Template reference, or one hidden by the caller's read scope, is
     * a bad request regardless of the project's plan - and resolving it here,
     * ahead of the plan lookup, keeps the checks reachable without a database
     * (the billing lookup queries the DB) and mirrors onBeforeUpdate, which
     * validates the template before any other work.
     */
    const monitorTemplateId: ObjectID | null = RelationIdUtil.readConsistent(
      createBy.data as unknown as Record<string, unknown>,
      MONITOR_TEMPLATE_RELATION_KEYS,
      "Monitor Template",
    );

    if (monitorTemplateId) {
      await this.validateMonitorTemplateReference({
        monitorTemplateId: monitorTemplateId,
        projectId: createBy.props.tenantId,
        monitorType: createBy.data.monitorType,
        props: createBy.props,
      });
    }

    if (IsBillingEnabled && createBy.props.tenantId) {
      if (createBy.data.monitorType !== MonitorType.Manual) {
        await PayAsYouGoBillingService.requirePayAsYouGo(
          createBy.props.tenantId,
        );
      }

      const currentPlan: CurrentPlan = await ProjectService.getCurrentPlan(
        createBy.props.tenantId,
      );

      if (
        currentPlan.isSubscriptionUnpaid &&
        createBy.data.monitorType !== MonitorType.Manual
      ) {
        throw new BadDataException(
          "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more monitors.",
        );
      }

      /*
       * The plan's limit on active monitors - the Free plan's, or the
       * project's own when it bought its plan from a reseller - asked
       * before anything else is prepared. The INSERT asks again, under the
       * limit's lock, so two creates at the limit cannot both pass
       * (getCreateLimit). See ActiveMonitorLimit.
       */
      if (
        MonitorTypeHelper.isBilledAsActiveMonitor(createBy.data.monitorType)
      ) {
        await ActiveMonitorLimit.assertRoomFor({
          projectId: createBy.props.tenantId,
          currentPlan: currentPlan,
        });
      }
    }

    if (createBy.data.monitorType === MonitorType.Server) {
      createBy.data.serverMonitorSecretKey = ObjectID.generate();
    }

    if (createBy.data.monitorType === MonitorType.IncomingRequest) {
      createBy.data.incomingRequestSecretKey = ObjectID.generate();
    }

    if (createBy.data.monitorType === MonitorType.IncomingEmail) {
      createBy.data.incomingEmailSecretKey = ObjectID.generate();
    }

    const autoProvisionedNetworkDeviceId: ObjectID | null =
      RelationIdUtil.readIntoIdColumn(
        createBy.data as unknown as Record<string, unknown>,
        AUTO_PROVISIONED_NETWORK_DEVICE_KEYS,
        "Auto-Provisioned Network Device",
      );

    if (autoProvisionedNetworkDeviceId) {
      if (!monitorTemplateId) {
        throw new BadDataException(
          "An auto-provisioned Network Device monitor must be linked to a monitor template.",
        );
      }

      /*
       * A Network Device monitor whose steps name the device, or - since a
       * discovery import may give each device a monitor from a Ping, IP,
       * Port or NTP template (issue #5145) - one that checks the device's
       * address.
       */
      DeviceMonitorTemplateUtil.assertProvenanceFits({
        monitorType: createBy.data.monitorType,
        monitorSteps: createBy.data.monitorSteps,
        networkDeviceId: autoProvisionedNetworkDeviceId,
      });
    }

    /*
     * The network device a person's monitor is of (issue #9545): the one
     * the write names, which the person must be able to see - or, for a
     * Ping, IP, Port, NTP, Website, API or SSL Certificate monitor, the
     * device at the address it checks that its probes see: two sites can
     * each have a 10.0.0.5 (issue #9677, MonitorDeviceLink). A monitor made
     * for a device carries provenance instead, and is that device's
     * already. The project check above has already held a named device to
     * this project (ProjectReferencesService).
     */
    const networkDeviceId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      createBy.data as unknown as Record<string, unknown>,
      NETWORK_DEVICE_KEYS,
      "Network Device",
    );

    if (networkDeviceId) {
      if (autoProvisionedNetworkDeviceId) {
        throw new BadDataException(MONITOR_MADE_FOR_DEVICE_STAYS_ITS_OWN);
      }

      await MonitorDeviceLink.assertPersonMayReadDevice({
        networkDeviceId: networkDeviceId,
        projectId: createBy.props.tenantId,
        props: createBy.props,
      });
    } else if (!autoProvisionedNetworkDeviceId) {
      const projectId: ObjectID = createBy.props.tenantId;
      const deviceAtAddress: ObjectID | null =
        await MonitorDeviceLink.findDeviceOfNewMonitor({
          projectId: projectId,
          monitorType: createBy.data.monitorType,
          monitorSteps: createBy.data.monitorSteps,
          // The probes onCreateSuccess attaches, read only when it matters.
          getProbeIds: async (): Promise<Array<ObjectID>> => {
            return await this.getProbeIdsOfNewMonitor({
              projectId: projectId,
              miscDataProps: createBy.miscDataProps,
            });
          },
        });

      if (deviceAtAddress) {
        RelationIdUtil.stamp(
          createBy.data as unknown as Record<string, unknown>,
          NETWORK_DEVICE_KEYS,
          deviceAtAddress,
        );
        // The rule's, not the person's: see recordNetworkDeviceTieSource.
        WRITES_TIED_BY_ADDRESS.add(createBy);
      }
    }

    await MonitorStepsProjectValidator.validateMonitorStepsBelongToProject({
      monitorSteps: createBy.data.monitorSteps,
      projectId: createBy.props.tenantId,
      props: createBy.props,
    });

    await this.validateLinkedResourcesBelongToProject({
      payload: createBy.data,
      getProjectIds: async (): Promise<Array<ObjectID>> => {
        const projectId: ObjectID | undefined =
          createBy.props.tenantId || createBy.data.projectId;
        return projectId ? [projectId] : [];
      },
    });

    await this.validateDependencyConfiguration({
      // A new monitor cannot be part of a cycle yet, hence monitorId null.
      targets: [
        {
          monitorId: null,
          projectId: createBy.props.tenantId,
        },
      ],
      proposedParents: createBy.data.dependsOnMonitors,
      proposedSuppressionStatuses:
        createBy.data.suppressAlertsWhenParentMonitorStatuses,
    });

    /*
     * A new monitor starts in the project's operational status. A project can
     * hold MORE than one operational state (a user - or an E2E fixture - can
     * add another `isOperationalState: true` status), so this lookup MUST be
     * deterministic. Without an explicit sort, findOneBy falls back to
     * `createdAt DESC` and hands back whichever operational status was created
     * most recently - so a monitor created right after a caller adds a custom
     * operational status silently adopts THAT status as its currentMonitorStatusId
     * instead of the project's default. When the custom status is later deleted
     * while the monitor still points at it, the currentMonitorStatusId foreign
     * key (ON DELETE NO ACTION) blocks the delete forever - the intermittent
     * "Monitor records still reference it" failure in the Terraform E2E suite,
     * where the monitors quietly latched onto the fixture's freshly-created
     * "TF Operational" instead of the seeded default.
     *
     * Order by priority ascending (the seeded default operational status is
     * priority 0 - the primary/highest-precedence operational state) and break
     * ties by the oldest row, so the choice is stable and always resolves to the
     * project's canonical operational status.
     */
    const monitorStatus: MonitorStatus | null =
      await MonitorStatusService.findOneBy({
        query: {
          projectId: createBy.props.tenantId,
          isOperationalState: true,
        },
        select: {
          _id: true,
        },
        sort: {
          priority: SortOrder.Ascending,
          createdAt: SortOrder.Ascending,
        },
        props: {
          isRoot: true,
        },
      });

    if (!monitorStatus || !monitorStatus.id) {
      throw new BadDataException(
        "This project has no monitor status marked as operational, so a new monitor has no status to start in. Add one under Monitors > Settings > Monitor Status, then create the monitor again.",
      );
    }

    /*
     * Whatever status the write named under either name: stamp leaves no
     * other name of it to be stored instead.
     */
    RelationIdUtil.stamp(
      createBy.data as unknown as Record<string, unknown>,
      CURRENT_MONITOR_STATUS_KEYS,
      monitorStatus.id,
    );

    /*
     * The ids inside monitorSteps are the server's to give (an API client such
     * as the Terraform provider sends none), and steps with no default status
     * fall back to this one, as the dashboard preselects it.
     */
    if (createBy.data.monitorSteps) {
      createBy.data.monitorSteps = MonitorStepsIdentityUtil.assignIds({
        monitorSteps: MonitorSteps.fromJSON(
          createBy.data.monitorSteps as MonitorSteps | JSONObject,
        ),
        defaultMonitorStatusId: monitorStatus.id,
      });

      // An infrastructure step keeps its resource's id (InfrastructureResourceBinding).
      const createProjectId: ObjectID | undefined =
        createBy.data.projectId || createBy.props.tenantId;

      if (createProjectId) {
        await InfrastructureResourceBinding.bindMonitorSteps({
          projectId: createProjectId,
          monitorType: createBy.data.monitorType,
          monitorSteps: createBy.data.monitorSteps as MonitorSteps,
        });
      }

      /*
       * A Metrics query sent without an aggregation (the API, Terraform)
       * reads with the catalog's where its cloud resource adds the metric
       * up: a namespace's messages, the total of its queues.
       */
      MetricQueryCloudAggregation.fillMissingAggregationsOfSteps(
        createBy.data.monitorSteps as MonitorSteps,
      );

      // Each criteria's active hours on the days they name (#11522).
      await this.holdActiveHoursToTheirDays({
        monitorSteps: createBy.data.monitorSteps as MonitorSteps,
        storedMonitorSteps: undefined,
        monitorTemplateId: monitorTemplateId,
      });
    }

    const carryForward: MonitorCreateCarryForward = {
      feedStartsAt: feedStartsAt,
    };

    return { createBy, carryForward: carryForward };
  }

  // When the monitor's feed starts, as onBeforeCreate handed it over.
  private getFeedStartsAt(onCreate: OnCreate<Model>): Date | undefined {
    const carryForward: Partial<MonitorCreateCarryForward> | null =
      (onCreate.carryForward as Partial<MonitorCreateCarryForward> | null) ||
      null;

    return carryForward?.feedStartsAt instanceof Date
      ? carryForward.feedStartsAt
      : undefined;
  }

  /*
   * A create: its creator is made an owner of the monitor as it returns
   * (autoOwnerOnCreate), which its notification rules wait for a moment
   * before they are matched (WorkspaceRuleOwnersOnCreate) - also when the
   * create fails, which leaves nothing to wait for.
   */
  @CaptureSpan()
  public override async create(createBy: CreateBy<Model>): Promise<Model> {
    CreatedNotificationHold.willAddOwners(createBy, OwnersAddedBy.Create);

    try {
      return await super.create(createBy);
    } finally {
      await CreatedNotificationHold.ownersAreIn(createBy, OwnersAddedBy.Create);
    }
  }

  /*
   * The plan's limit on active monitors, decided together with the INSERT
   * in one transaction holding the limit's lock in the project, so two
   * creates at the limit cannot both pass - whichever path made them. None
   * for a Manual monitor, or in a project whose plan sets no limit. See
   * ActiveMonitorLimit.
   */
  protected override async getCreateLimit(
    createBy: CreateBy<Model>,
  ): Promise<CreateLimit | null> {
    return await ActiveMonitorLimit.getCreateLimit({
      projectId: createBy.data.projectId || createBy.props.tenantId,
      monitorType: createBy.data.monitorType,
    });
  }

  /*
   * A CRITERIA'S ACTIVE HOURS ARE ON THE DAYS THEY NAME (#11522): in the
   * steps a write leaves, each weekly window is held to its days in its
   * criteria's zone (MonitorStepsActiveHoursDays) - refused with a 400 that
   * names the criteria and the window when a time falls on another day, a
   * day left out filled in. A window this monitor holds already, or the
   * template it is made from or linked to - a save that leaves the hours as
   * they are, a template's sync, a monitor made from a template - is not
   * judged again: the template is read only for a window refused as sent.
   */
  private async holdActiveHoursToTheirDays(data: {
    monitorSteps: MonitorSteps;
    storedMonitorSteps: MonitorSteps | JSONObject | null | undefined;
    monitorTemplateId: ObjectID | null | undefined;
  }): Promise<void> {
    const heldBefore: Array<MonitorSteps | JSONObject | null | undefined> = [
      data.storedMonitorSteps,
    ];

    if (
      data.monitorTemplateId &&
      !MonitorStepsActiveHoursDays.isHeldAsSent(data.monitorSteps)
    ) {
      const template: MonitorTemplate | null =
        await MonitorTemplateService.findOneById({
          id: data.monitorTemplateId,
          select: { monitorSteps: true },
          props: { isRoot: true },
        });

      heldBefore.push(template?.monitorSteps);
    }

    MonitorStepsActiveHoursDays.holdToTheirDays({
      monitorSteps: data.monitorSteps,
      heldBefore: heldBefore,
    });
  }

  /*
   * The written monitorSteps with their ids filled in, keeping the stored ids
   * wherever the caller sent none - so a `terraform apply` that resends the
   * steps keeps the criteria ids its open incidents point at (see
   * MonitorStepsIdentityUtil). Only a write to a single monitor has stored
   * steps to keep ids from; a bulk write gives every matched monitor the same
   * steps, so it only fills in what is missing.
   */
  private async assignWrittenMonitorStepIds(data: {
    monitorSteps: MonitorSteps | JSONObject;
    matchedMonitors: Array<Model>;
    tenantId?: ObjectID | undefined;
  }): Promise<MonitorSteps> {
    const monitorSteps: MonitorSteps = MonitorSteps.fromJSON(data.monitorSteps);
    const storedMonitorSteps: MonitorSteps | undefined =
      data.matchedMonitors.length === 1
        ? data.matchedMonitors[0]!.monitorSteps
        : undefined;

    let defaultMonitorStatusId: ObjectID | null = null;

    if (
      !monitorSteps.data?.defaultMonitorStatusId &&
      !storedMonitorSteps?.data?.defaultMonitorStatusId
    ) {
      const projectIds: Set<string> = new Set<string>(
        data.matchedMonitors
          .map((monitor: Model) => {
            return monitor.projectId?.toString() || "";
          })
          .filter(Boolean),
      );
      /*
       * The default status of the monitors' own project. Monitors of more
       * than one project - a write of OneUptime's or a master admin's -
       * share none, so none is filled in.
       */
      const projectId: string | undefined =
        projectIds.size === 1
          ? Array.from(projectIds)[0]
          : projectIds.size === 0
            ? data.tenantId?.toString()
            : undefined;

      if (projectId) {
        defaultMonitorStatusId =
          await MonitorStatusService.findDefaultOperationalStatusIdOrNull(
            new ObjectID(projectId),
          );
      }
    }

    return MonitorStepsIdentityUtil.assignIds({
      monitorSteps,
      storedMonitorSteps,
      defaultMonitorStatusId,
    });
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    if (!createdItem.projectId) {
      throw new BadDataException("The monitor has no project.");
    }

    if (!createdItem.id) {
      throw new BadDataException("The new monitor has no ID.");
    }

    if (!createdItem.currentMonitorStatusId) {
      throw new BadDataException("The new monitor has no status to start in.");
    }

    /*
     * Activation event for marketing funnels. Only fires for human-created
     * monitors (captureForUser skips when there is no user).
     */
    ProductAnalytics.captureForUser({
      userId: onCreate.createBy.props.userId || createdItem.createdByUserId,
      event: "server/monitor_created",
      properties: {
        project_id: createdItem.projectId.toString(),
        monitor_type: createdItem.monitorType?.toString() || "",
      },
    });

    // The project's first monitor, whoever made it (issue #6830).
    ProjectMilestoneService.reachInBackground({
      projectId: createdItem.projectId,
      milestone: ActivationMilestone.FirstMonitorCreated,
    });

    const createdByUserId: ObjectID | undefined | null =
      createdItem.createdByUserId || createdItem.createdByUser?.id;

    /*
     * Probes are attached inline rather than on the detached chain below: the
     * create form redirects straight to the monitor, and a monitor that shows
     * no probes for a second or two reads as "the probe was never assigned".
     * Failures are logged, never thrown - a probe problem must not fail the
     * monitor create.
     */
    if (
      createdItem.monitorType &&
      MonitorTypeHelper.isProbableMonitor(createdItem.monitorType)
    ) {
      try {
        await this.addProbesToMonitor({
          projectId: createdItem.projectId,
          monitorId: createdItem.id,
          selectedProbeIds: this.getSelectedProbeIdsFromMiscDataProps(
            onCreate.createBy.miscDataProps,
          ),
        });
      } catch (error) {
        logger.error("Add probes failed in MonitorService.onCreateSuccess", {
          projectId: createdItem.projectId?.toString(),
          monitorId: createdItem.id?.toString(),
        } as LogAttributes);
        logger.error(error as Error);
      }
    }

    /*
     * Register a new Incoming Request monitor's URL key inline before the
     * create returns so its very first request can be placed at the ingest
     * edge and refused with 401 when the project requires an incoming request
     * secret (instead of returning 200 and dropping in the worker). Best
     * effort — Redis must never fail monitor creation.
     */
    if (
      createdItem.monitorType === MonitorType.IncomingRequest &&
      createdItem.incomingRequestSecretKey
    ) {
      const secretKey: string = createdItem.incomingRequestSecretKey.toString();

      await IncomingRequestKnownKeyStore.remember(secretKey);

      if (!MonitorPauseState.isPaused(createdItem)) {
        await MonitorSecretKeyCache.setMonitor({
          kind: MonitorSecretKeyKind.IncomingRequest,
          secretKey,
          monitor: {
            monitorId: createdItem.id,
            projectId: createdItem.projectId,
          },
        });
      }
    }

    /*
     * A monitor made from one of OpenStack's templates waits for what its cloud stands on,
     * and what stands on it waits for it. Zero queries for any other monitor.
     */
    await OpenStackMonitorDependencies.linkMonitor({
      monitorId: createdItem.id,
      projectId: createdItem.projectId,
      monitorType: createdItem.monitorType,
      monitor: createdItem,
    });

    /*
     * A manual monitor is measured from the start: nothing checks it, and
     * its status is the one a person sets (Monitor.firstMeasuredAt). Every
     * other monitor waits for its first result, which stamps it then. Never
     * thrown: the monitor is created either way.
     */
    await MonitorFirstMeasured.stampManualMonitorOnCreate({
      monitorId: createdItem.id,
      monitorType: createdItem.monitorType,
      createdAt: createdItem.createdAt,
    });

    /*
     * When the monitor's feed starts (MonitorCreateCarryForward): its
     * "Monitor Created" entry is filed at it, whenever the step below writes
     * it.
     */
    const feedStartsAt: Date | undefined = this.getFeedStartsAt(onCreate);

    /*
     * The monitor's Slack, Microsoft Teams and Mattermost messages. Its rules
     * are matched - its channels opened, its "Monitor Created" posted - once
     * its owners and labels are in, so a rule that asks who owns it or how
     * it is labelled matches it (#11188): the owners picked on its create
     * form, its label rules' labels and its owner rules' owners, and its
     * creator, made its owner as the create returns. Every other message
     * about it - its first status, "Added team Platform to the Monitor as
     * the owner", its first probe result - waits for "Monitor Created" until
     * then, on every App server, and follows it in the order it was made
     * (WorkspaceCreatedMessageFirst): its channels hear of the monitor first,
     * then of what happened to it. Held since the monitor was written
     * (DatabaseService.create, before even a creator whose role creates only
     * what they own is made its owner, #11352): this chain takes the hold
     * over here, and lets it go below.
     */
    await WorkspaceCreatedMessageFirst.hold({ monitorId: createdItem.id });

    // Execute operations sequentially with error handling (owners and labels first)
    Promise.resolve()
      .then(async () => {
        try {
          /*
           * Its first status, which its feed lists right under "Monitor
           * Created", ahead of its owners; posted right after it.
           *
           * The monitor's first status row is part of creating it, as an
           * incident's first state is: OneUptime writes it, for the person
           * who created the monitor (still its creator). Written as them, it
           * would be held to their read of the monitor, which a creator
           * whose read reaches only what they own gets once the create
           * returns (DatabaseService.autoOwnerOnCreate).
           */
          return await this.changeMonitorStatus(
            createdItem.projectId!,
            [createdItem.id!],
            createdItem.currentMonitorStatusId!,
            false, // notifyOwners = false
            "This status was created when the monitor was created.",
            undefined,
            {
              isRoot: true,
              userId: onCreate.createBy.props.userId,
            },
          );
        } catch (error) {
          logger.error(
            "Change monitor status failed in MonitorService.onCreateSuccess",
            {
              projectId: createdItem.projectId?.toString(),
              monitorId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
          return Promise.resolve();
        }
      })
      .then(async () => {
        try {
          if (IsBillingEnabled) {
            return await this.reportActiveMonitorsOf(createdItem.projectId!);
          }
          return Promise.resolve();
        } catch (error) {
          logger.error(
            "Billing operations failed in MonitorService.onCreateSuccess",
            {
              projectId: createdItem.projectId?.toString(),
              monitorId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
          return Promise.resolve();
        }
      })
      .then(async () => {
        /*
         * The owners picked on its create form, before its channels are
         * opened and "Monitor Created" is posted: its rules match on them,
         * and the channels' setup invites them. Their "owner added" messages
         * wait for "Monitor Created".
         */
        try {
          if (
            onCreate.createBy.miscDataProps &&
            (onCreate.createBy.miscDataProps["ownerTeams"] ||
              onCreate.createBy.miscDataProps["ownerUsers"])
          ) {
            return await this.addOwners(
              createdItem.projectId!,
              createdItem.id!,
              (onCreate.createBy.miscDataProps[
                "ownerUsers"
              ] as Array<ObjectID>) || [],
              (onCreate.createBy.miscDataProps[
                "ownerTeams"
              ] as Array<ObjectID>) || [],
              false,
              onCreate.createBy.props,
              true,
            );
          }
          return Promise.resolve();
        } catch (error) {
          logger.error("Add owners failed in MonitorService.onCreateSuccess", {
            projectId: createdItem.projectId?.toString(),
            monitorId: createdItem.id?.toString(),
          } as LogAttributes);
          logger.error(error as Error);
          return Promise.resolve();
        }
      })
      .then(async () => {
        /*
         * Apply label rules first so rule-added labels are persisted before
         * owner rules run. Owner rules re-fetch labels from the DB, so this
         * lets owner rules key on rule-added labels - and before its
         * channels are opened, so its notification rules match on them, and
         * "Monitor Created" lists them.
         */
        try {
          await MonitorLabelRuleEngineService.applyRulesToMonitor(createdItem);
        } catch (error) {
          logger.error(
            "Apply monitor label rules failed in MonitorService.onCreateSuccess",
            {
              projectId: createdItem.projectId?.toString(),
              monitorId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
          return Promise.resolve();
        }
        return Promise.resolve();
      })
      .then(async () => {
        try {
          await MonitorOwnerRuleEngineService.applyRulesToMonitor(createdItem);
        } catch (error) {
          logger.error(
            "Apply monitor owner rules failed in MonitorService.onCreateSuccess",
            {
              projectId: createdItem.projectId?.toString(),
              monitorId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
          return Promise.resolve();
        }
        return Promise.resolve();
      })
      .then(async () => {
        /*
         * Its rules are matched from here on, on what it ends up with: the
         * owners and labels this chain adds are in. Its creator, made its
         * owner as the create returns, and the owners the code that made it
         * adds are waited for a moment, in a project with a rule that asks
         * who owns a monitor (WorkspaceRuleOwnersOnCreate). Never throws.
         */
        await WorkspaceRuleOwnersOnCreate.waitForOwnersOfCreate({
          createBy: onCreate.createBy,
          projectId: createdItem.projectId!,
          eventType: NotificationRuleEventType.Monitor,
          recordId: createdItem.id!,
        });
      })
      .then(async () => {
        /*
         * Its channels, "Monitor Created" - filed when its feed starts, and
         * naming the labels its label rules attached - and who could not be
         * added to the channels.
         */
        try {
          return await this.handleWorkspaceOperationsAsync({
            projectId: createdItem.projectId!,
            monitorId: createdItem.id!,
            monitorName: createdItem.name!,
            feedInfoInMarkdown:
              await this.getMonitorCreatedMarkdown(createdItem),
            createdByUserId,
            postedAt: feedStartsAt,
          });
        } catch (error) {
          logger.error(
            "Workspace operations failed in MonitorService.onCreateSuccess",
            {
              projectId: createdItem.projectId?.toString(),
              monitorId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
          return Promise.resolve();
        }
      })
      .then(async () => {
        /*
         * Then what waited for "Monitor Created", in the order it was made:
         * its first status, the owners added above, and anything else
         * posted about the monitor meanwhile, on any App server - its first
         * probe result, say. Never throws.
         */
        await WorkspaceCreatedMessageFirst.postHeld({
          monitorId: createdItem.id!,
        });
      })
      .then(async () => {
        /*
         * Runs after the label rules above so a monitor created with no labels
         * of its own, but given some by a MonitorLabelRule, still lands in the
         * SLOs whose monitor rules those labels satisfy.
         */
        try {
          await ServiceLevelObjectiveMonitorRuleEngineService.syncSlosForMonitor(
            {
              monitorId: createdItem.id!,
              projectId: createdItem.projectId!,
            },
          );
        } catch (error) {
          logger.error(
            "Syncing SLO monitor rules failed in MonitorService.onCreateSuccess",
            {
              projectId: createdItem.projectId?.toString(),
              monitorId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
        }
        return Promise.resolve();
      })
      .then(async () => {
        /*
         * Also runs after the label rules above, so a monitor that only earns
         * its labels from a MonitorLabelRule still lands on the status pages
         * those labels imply.
         */
        try {
          await StatusPageMonitorRuleEngineService.syncRulesForMonitor({
            monitorId: createdItem.id!,
            projectId: createdItem.projectId!,
          });
        } catch (error) {
          logger.error(
            "Syncing status page monitor rules failed in MonitorService.onCreateSuccess",
            {
              projectId: createdItem.projectId?.toString(),
              monitorId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
        }
        return Promise.resolve();
      })
      .then(async () => {
        try {
          return await this.refreshMonitorProbeStatus(createdItem.id!);
        } catch (error) {
          logger.error(
            "Refresh probe status failed in MonitorService.onCreateSuccess",
            {
              projectId: createdItem.projectId?.toString(),
              monitorId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
          return Promise.resolve();
        }
      })
      .then(async () => {
        /*
         * A Probe Status monitor is judged as soon as it exists, after its
         * first status row above, so the page it opens on already says
         * whether its probes are connected rather than waiting for the
         * next minute's sweep.
         */
        if (createdItem.monitorType !== MonitorType.ProbeStatus) {
          return Promise.resolve();
        }

        try {
          await ProbeStatusMonitorEvaluator.evaluateMonitorById(
            createdItem.id!,
          );
        } catch (error) {
          logger.error(
            "First Probe Status evaluation failed in MonitorService.onCreateSuccess",
            {
              projectId: createdItem.projectId?.toString(),
              monitorId: createdItem.id?.toString(),
            } as LogAttributes,
          );
          logger.error(error as Error);
        }
        return Promise.resolve();
      })
      .catch((error: Error) => {
        logger.error(
          `Critical error in MonitorService sequential operations: ${error}`,
          {
            projectId: createdItem.projectId?.toString(),
            monitorId: createdItem.id?.toString(),
          } as LogAttributes,
        );

        /*
         * Maybe of "Monitor Created" too: what waited for it goes out now,
         * rather than once its hold runs out. Never throws.
         */
        void WorkspaceCreatedMessageFirst.postHeld({
          monitorId: createdItem.id!,
        });
      });

    return createdItem;
  }

  /*
   * What "Monitor Created" says: the monitor's name and description, and
   * its status, type and labels as they are now - read once its label rules
   * have attached theirs, so it names those too.
   */
  @CaptureSpan()
  private async getMonitorCreatedMarkdown(createdItem: Model): Promise<string> {
    const monitor: Model | null = await this.findOneById({
      id: createdItem.id!,
      select: {
        projectId: true,
        name: true,
        description: true,
        monitorType: true,
        currentMonitorStatus: {
          name: true,
        },
        labels: {
          name: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    let feedInfoInMarkdown: string = mdText`#### 🌎 Monitor Created: 
          
**${createdItem.name?.trim() || "No name provided."}**:

${FeedMarkdown.asMarkdown(createdItem.description?.trim() || "No description provided.")}
    
`.toString();

    if (monitor?.currentMonitorStatus?.name) {
      feedInfoInMarkdown += mdText`➡️ **Monitor Status**: ${monitor.currentMonitorStatus.name} \n\n`;
    }

    if (monitor?.monitorType) {
      feedInfoInMarkdown += mdText`⚙️ **Monitor Type**: ${monitor.monitorType} \n\n`;
    }

    if (monitor?.labels && monitor.labels.length > 0) {
      feedInfoInMarkdown += `🏷️ **Labels**:\n`;

      for (const label of monitor.labels) {
        feedInfoInMarkdown += mdText`- ${label.name}\n`;
      }

      feedInfoInMarkdown += `\n\n`;
    }

    return feedInfoInMarkdown;
  }

  /*
   * The monitor's channels, its "Monitor Created" entry - posted to them as
   * the message that announces it, ahead of the messages its create held
   * back until it (WorkspaceCreatedMessageFirst), and filed at `postedAt`
   * when given, when its feed starts - and the note under it of who could
   * not be added to them.
   */
  @CaptureSpan()
  private async handleWorkspaceOperationsAsync(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    monitorName: string;
    feedInfoInMarkdown: string;
    createdByUserId: ObjectID | undefined | null;
    postedAt?: Date | undefined;
  }): Promise<void> {
    // send message to workspaces - slack, teams, etc.
    const workspaceResult: WorkspaceChannelsCreated | null =
      await MonitorWorkspaceMessages.createChannelsAndInviteUsersToChannels({
        projectId: data.projectId,
        monitorId: data.monitorId,
        monitorName: data.monitorName,
      });

    /*
     * The new channels are on the monitor already: the rule service stores
     * them before it invites anybody, so whoever joins the monitor while
     * they are set up is invited too (WorkspaceNotificationRuleService
     * .createChannelsAndInviteUsersToChannelsBasedOnRules).
     */

    const monitorCreateMessageBlocks: Array<MessageBlocksByWorkspaceType> =
      await MonitorWorkspaceMessages.getMonitorCreateMessageBlocks({
        monitorId: data.monitorId,
        projectId: data.projectId,
      });

    await MonitorFeedService.createMonitorFeedItem({
      monitorId: data.monitorId,
      projectId: data.projectId,
      monitorFeedEventType: MonitorFeedEventType.MonitorCreated,
      displayColor: Green500,
      feedInfoInMarkdown: data.feedInfoInMarkdown,
      userId: data.createdByUserId || undefined,
      ...(data.postedAt ? { postedAt: data.postedAt } : {}),
      workspaceNotification: {
        appendMessageBlocks: monitorCreateMessageBlocks,
        sendWorkspaceNotification: true,
        announcesRecord: true,
      },
    });

    // Under "Monitor Created": who could not be added to the new channels.
    await ChannelMembersNotAddedNotice.noteAll({
      projectId: data.projectId,
      membersNotAdded: workspaceResult?.membersNotAdded,
    });
  }

  @CaptureSpan()
  public async getMonitorLinkInDashboard(
    projectId: ObjectID,
    monitorId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/monitors/${monitorId.toString()}`,
    );
  }

  @CaptureSpan()
  public async findOwners(monitorId: ObjectID): Promise<Array<User>> {
    if (!monitorId) {
      throw new BadDataException("No monitor was named.");
    }

    const ownerUsers: Array<MonitorOwnerUser> =
      await MonitorOwnerUserService.findBy({
        query: {
          monitorId: monitorId,
        },
        select: {
          _id: true,
          projectId: true,
          user: {
            _id: true,
            email: true,
            name: true,
            timezone: true,
            clockFormat: true,
          } as Select<User>,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    const ownerTeams: Array<MonitorOwnerTeam> =
      await MonitorOwnerTeamService.findBy({
        query: {
          monitorId: monitorId,
        },
        select: {
          _id: true,
          projectId: true,
          teamId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const users: Array<User> =
      ownerUsers.map((ownerUser: MonitorOwnerUser) => {
        return ownerUser.user!;
      }) || [];

    if (ownerTeams.length > 0) {
      const teamIds: Array<ObjectID> =
        ownerTeams.map((ownerTeam: MonitorOwnerTeam) => {
          return ownerTeam.teamId!;
        }) || [];

      const teamUsers: Array<User> =
        await TeamMemberService.getUsersInTeams(teamIds);

      for (const teamUser of teamUsers) {
        //check if the user is already added.
        const isUserAlreadyAdded: User | undefined = users.find(
          (user: User) => {
            return user.id!.toString() === teamUser.id!.toString();
          },
        );

        if (!isUserAlreadyAdded) {
          users.push(teamUser);
        }
      }
    }

    const projectId: ObjectID | undefined =
      ownerUsers[0]?.projectId || ownerTeams[0]?.projectId;

    if (!projectId) {
      return [];
    }

    // Owners who left the project are not notified, nor listed as notified.
    return await TeamMemberService.filterUsersToProjectMembers({
      projectId: projectId,
      users: users,
    });
  }

  @CaptureSpan()
  public async addOwners(
    projectId: ObjectID,
    monitorId: ObjectID,
    userIds: Array<ObjectID>,
    teamIds: Array<ObjectID>,
    notifyOwners: boolean,
    props: DatabaseCommonInteractionProps,
    /*
     * True for the owners picked in the form that created the resource:
     * written for its creator when their own permissions do not reach the
     * new resource (OwnerRuleAssignment.createOwner).
     */
    onCreatorsBehalf: boolean = false,
  ): Promise<OwnersAdded> {
    /*
     * Owners already on the monitor are skipped, not added a second time.
     * Resolves to the owners added, and the ones skipped and why (#9933).
     */
    return await OwnerRuleAssignment.addOwners({
      ownerUserService: MonitorOwnerUserService,
      ownerTeamService: MonitorOwnerTeamService,
      resourceIdColumn: "monitorId",
      resourceId: monitorId,
      projectId: projectId,
      userIds: userIds,
      teamIds: teamIds,
      isOwnerNotified: !notifyOwners,
      props: props,
      onCreatorsBehalf: onCreatorsBehalf,
    });
  }

  /*
   * The monitor create form sends the probes the user picked through
   * miscDataProps (the same side channel the owner fields use). They arrive as
   * plain strings because miscDataProps is not run through the model
   * serializer, so normalise before anything else touches them.
   */
  public getSelectedProbeIdsFromMiscDataProps(
    miscDataProps: JSONObject | undefined,
  ): Array<ObjectID> | undefined {
    const rawProbeIds: JSONValue | undefined = miscDataProps?.["probes"];

    if (!Array.isArray(rawProbeIds)) {
      // Nothing was sent (API clients, templates) - fall back to the defaults.
      return undefined;
    }

    const probeIds: Array<ObjectID> = [];
    const seen: Set<string> = new Set<string>();

    for (const rawProbeId of rawProbeIds) {
      if (!rawProbeId) {
        continue;
      }

      const probeId: string =
        rawProbeId instanceof ObjectID
          ? rawProbeId.toString()
          : String(rawProbeId);

      if (!probeId || seen.has(probeId)) {
        continue;
      }

      seen.add(probeId);
      probeIds.push(new ObjectID(probeId));
    }

    return probeIds;
  }

  /*
   * Attaches the probes the user explicitly selected at create time, or the
   * project's auto-enable defaults when no selection was made. An explicit but
   * empty selection means "no probes" and is honoured as such.
   */
  @CaptureSpan()
  public async addProbesToMonitor(data: {
    projectId: ObjectID | undefined;
    monitorId: ObjectID | undefined | null;
    selectedProbeIds: Array<ObjectID> | undefined;
  }): Promise<void> {
    if (!data.projectId) {
      throw new BadDataException("The monitor has no project.");
    }

    if (!data.monitorId) {
      throw new BadDataException("No monitor was named.");
    }

    if (data.selectedProbeIds === undefined) {
      return await this.addDefaultProbesToMonitor(
        data.projectId,
        data.monitorId,
      );
    }

    return await this.addSelectedProbesToMonitor(
      data.projectId,
      data.monitorId,
      data.selectedProbeIds,
    );
  }

  /*
   * Only global probes and probes belonging to this project may be attached -
   * the id list comes from the browser, so it cannot be trusted to stay inside
   * the tenant. ProbeService.getProbesAttachableToProject owns that rule and
   * MonitorProbeService enforces the same one on the CRUD path.
   */
  @CaptureSpan()
  public async addSelectedProbesToMonitor(
    projectId: ObjectID,
    monitorId: ObjectID,
    probeIds: Array<ObjectID>,
  ): Promise<void> {
    const probes: Array<Probe> =
      await ProbeService.getProbesAttachableToProject({
        probeIds: probeIds,
        projectId: projectId,
      });

    await this.createMonitorProbes({
      projectId: projectId,
      monitorId: monitorId,
      probes: probes,
    });
  }

  /*
   * The probes a monitor being created will run on, as onCreateSuccess
   * attaches them (addProbesToMonitor): the ones the person picked that the
   * project may use, else the project's defaults. Read before the monitor
   * exists, for the device it checks (issue #9677: which of two sites'
   * 10.0.0.5 a monitor checks depends on where its probes are).
   */
  @CaptureSpan()
  public async getProbeIdsOfNewMonitor(data: {
    projectId: ObjectID;
    miscDataProps: JSONObject | undefined;
  }): Promise<Array<ObjectID>> {
    const selectedProbeIds: Array<ObjectID> | undefined =
      this.getSelectedProbeIdsFromMiscDataProps(data.miscDataProps);

    const probes: Array<Probe> =
      selectedProbeIds === undefined
        ? await this.getDefaultProbesForNewMonitor(data.projectId)
        : await ProbeService.getProbesAttachableToProject({
            probeIds: selectedProbeIds,
            projectId: data.projectId,
          });

    return probes
      .map((probe: Probe): ObjectID | null => {
        return probe.id;
      })
      .filter((probeId: ObjectID | null): probeId is ObjectID => {
        return Boolean(probeId);
      });
  }

  // The probes a monitor runs on now, enabled or not: where its checks look.
  @CaptureSpan()
  public async getProbeIdsOfMonitor(data: {
    projectId: ObjectID;
    monitorId: ObjectID | null | undefined;
  }): Promise<Array<ObjectID>> {
    if (!data.monitorId) {
      return [];
    }

    const monitorProbes: Array<MonitorProbe> = await MonitorProbeService.findBy(
      {
        query: {
          projectId: data.projectId,
          monitorId: data.monitorId,
        },
        select: { probeId: true },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: { isRoot: true },
      },
    );

    return monitorProbes
      .map((monitorProbe: MonitorProbe): ObjectID | undefined => {
        return monitorProbe.probeId;
      })
      .filter((probeId: ObjectID | undefined): probeId is ObjectID => {
        return Boolean(probeId);
      });
  }

  /*
   * The probes a new monitor gets when nobody picked any: the global probes
   * that switch themselves on for new monitors (unless the project opted
   * out of them) but for one gone for more than a day
   * (MonitorProbeSelectionUtil.isGoneGlobalProbe, #12952), and the
   * project's own that do.
   */
  @CaptureSpan()
  public async getDefaultProbesForNewMonitor(
    projectId: ObjectID,
  ): Promise<Array<Probe>> {
    // Fetch project to see if global probes should be added automatically.
    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        _id: true,
        doNotAddGlobalProbesByDefaultOnNewMonitors: true,
      },
      props: {
        isRoot: true,
      },
    });

    const shouldSkipGlobalProbes: boolean =
      project?.doNotAddGlobalProbesByDefaultOnNewMonitors === true;

    let globalProbes: Array<Probe> = [];

    if (!shouldSkipGlobalProbes) {
      const now: Date = OneUptimeDate.getCurrentDate();

      globalProbes = (
        await ProbeService.findBy({
          query: {
            isGlobalProbe: true,
            shouldAutoEnableProbeOnNewMonitors: true,
          },
          select: {
            _id: true,
            connectionStatus: true,
            lastAlive: true,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        })
      ).filter((probe: Probe): boolean => {
        return !MonitorProbeSelectionUtil.isGoneGlobalProbe(
          {
            id: probe.id?.toString() || "",
            isGlobalProbe: true,
            shouldAutoEnableProbeOnNewMonitors: true,
            connectionStatus: probe.connectionStatus,
            lastAlive: probe.lastAlive,
          },
          now,
        );
      });
    }

    const projectProbes: Array<Probe> = await ProbeService.findBy({
      query: {
        isGlobalProbe: false,
        shouldAutoEnableProbeOnNewMonitors: true,
        projectId: projectId,
      },
      select: {
        _id: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: {
        isRoot: true,
      },
    });

    return [...globalProbes, ...projectProbes];
  }

  @CaptureSpan()
  public async addDefaultProbesToMonitor(
    projectId: ObjectID,
    monitorId: ObjectID,
  ): Promise<void> {
    await this.createMonitorProbes({
      projectId: projectId,
      monitorId: monitorId,
      probes: await this.getDefaultProbesForNewMonitor(projectId),
    });
  }

  /*
   * The probes a NEW monitor is created with (addProbesToMonitor): its tie
   * to a network device was worked out from them already, so their creates
   * do not work it out again. Probes added to a monitor that exists go
   * through MonitorProbeService.create, which does.
   */
  @CaptureSpan()
  public async createMonitorProbes(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    probes: Array<Probe>;
  }): Promise<void> {
    if (data.probes.length === 0) {
      return;
    }

    // Create all monitor probes in parallel for better performance
    const createPromises: Array<Promise<MonitorProbe>> = [];

    for (const probe of data.probes) {
      const monitorProbe: MonitorProbe = new MonitorProbe();
      monitorProbe.monitorId = data.monitorId;
      monitorProbe.probeId = probe.id!;
      monitorProbe.projectId = data.projectId;
      monitorProbe.isEnabled = true;

      createPromises.push(
        MonitorProbeService.create({
          data: monitorProbe,
          /*
           * Its monitor's tie was worked out from all of these probes
           * (getProbeIdsOfNewMonitor): none asks again (issue #9904).
           */
          miscDataProps: {
            [MonitorProbeServiceClass.CREATED_WITH_ITS_MONITOR]: true,
          },
          props: {
            isRoot: true,
          },
        }),
      );
    }

    // Execute all creates in parallel
    await Promise.all(createPromises);
  }

  /*
   * Re-derives a monitor's two probe flags and announces what changed, one
   * notification per monitor. This is the path for changes that concern one
   * monitor: a probe attached, enabled, disabled or removed, or a monitor
   * created. A probe connecting or disconnecting goes through
   * refreshProbeStatus instead, which announces all of that probe's monitors
   * in one message per person.
   */
  @CaptureSpan()
  public async refreshMonitorProbeStatus(monitorId: ObjectID): Promise<void> {
    const changes: MonitorProbeFlagChanges | null =
      await this.syncMonitorProbeFlags(monitorId);

    if (!changes) {
      return;
    }

    if (changes.isNoProbeEnabledOnThisMonitor !== undefined) {
      await this.notifyOwnersWhenNoProbeIsEnabled({
        monitorId: monitorId,
        isNoProbesEnabled: changes.isNoProbeEnabledOnThisMonitor,
      });
    }

    if (changes.isAllProbesDisconnectedFromThisMonitor !== undefined) {
      await this.notifyOwnersProbesDisconnected({
        monitorId: monitorId,
        isProbeDisconnected: changes.isAllProbesDisconnectedFromThisMonitor,
      });
    }
  }

  /*
   * Re-derives isNoProbeEnabledOnThisMonitor and
   * isAllProbesDisconnectedFromThisMonitor from the monitor's MonitorProbe
   * rows, writes the flags that changed, and reports them. Sends nothing:
   * the caller decides how to announce the changes. Returns null when the
   * monitor is gone or is not checked by probes.
   */
  @CaptureSpan()
  public async syncMonitorProbeFlags(
    monitorId: ObjectID,
  ): Promise<MonitorProbeFlagChanges | null> {
    const monitor: Model | null = await this.findOneById({
      id: monitorId,
      select: {
        _id: true,
        monitorType: true,
        isAllProbesDisconnectedFromThisMonitor: true,
        isNoProbeEnabledOnThisMonitor: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!monitor) {
      return null;
    }

    if (!monitor.id) {
      return null;
    }

    const monitorType: MonitorType | undefined = monitor?.monitorType;

    if (!monitorType) {
      return null;
    }

    const isProbeableMonitor: boolean =
      MonitorTypeHelper.isProbableMonitor(monitorType);

    if (!isProbeableMonitor) {
      return null;
    }

    const changes: MonitorProbeFlagChanges = {
      monitorId: monitorId,
    };

    // get all the probes for this monitor.

    const probesForMonitor: Array<MonitorProbe> =
      await MonitorProbeService.findBy({
        query: {
          monitorId: monitorId,
        },
        select: {
          _id: true,
          isEnabled: true,
          projectId: true,
          monitorId: true,
          probeId: true,
          probe: {
            connectionStatus: true,
            isGlobalProbe: true,
          },
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const enabledProbes: Array<MonitorProbe> = probesForMonitor.filter(
      (probe: MonitorProbe) => {
        return probe.isEnabled;
      },
    );

    if (probesForMonitor.length === 0 || enabledProbes.length === 0) {
      if (!monitor.isNoProbeEnabledOnThisMonitor) {
        // no probes for this monitor.
        await this.updateOneById({
          id: monitorId,
          data: {
            isNoProbeEnabledOnThisMonitor: true,
          },
          props: {
            isRoot: true,
          },
        });

        changes.isNoProbeEnabledOnThisMonitor = true;
      }
    } else if (monitor.isNoProbeEnabledOnThisMonitor) {
      await this.updateOneById({
        id: monitorId,
        data: {
          isNoProbeEnabledOnThisMonitor: false,
        },
        props: {
          isRoot: true,
        },
      });

      changes.isNoProbeEnabledOnThisMonitor = false;
    }

    /*
     * With no enabled probe left there is nothing to be connected or
     * disconnected. Clear a stale "all disconnected" flag quietly: the "no
     * probes enabled" notice above already tells the owners this monitor is
     * not being checked, and announcing "Probes ... are Connected" here
     * would say the opposite.
     */
    if (enabledProbes.length === 0) {
      if (monitor.isAllProbesDisconnectedFromThisMonitor) {
        await this.updateOneById({
          id: monitorId,
          data: {
            isAllProbesDisconnectedFromThisMonitor: false,
          },
          props: {
            isRoot: true,
          },
        });
      }

      return changes;
    }

    const disconnectedProbes: Array<MonitorProbe> = probesForMonitor.filter(
      (monitorProbe: MonitorProbe) => {
        return (
          monitorProbe.probe?.connectionStatus ===
            ProbeConnectionStatus.Disconnected && monitorProbe.isEnabled
        );
      },
    );

    if (IsBillingEnabled) {
      // check if these probes are global probes.
      const anyGlobalProbe: boolean = enabledProbes.some(
        (monitorProbe: MonitorProbe) => {
          return monitorProbe.probe?.isGlobalProbe === true;
        },
      );

      if (anyGlobalProbe) {
        // do not notify if any global probe is disconnected.
        return changes;
      }
    }

    if (disconnectedProbes.length === enabledProbes.length) {
      if (!monitor.isAllProbesDisconnectedFromThisMonitor) {
        // all probes are disconnected.
        await this.updateOneById({
          id: monitorId,
          data: {
            isAllProbesDisconnectedFromThisMonitor: true,
          },
          props: {
            isRoot: true,
          },
        });

        changes.isAllProbesDisconnectedFromThisMonitor = true;
      }
    } else if (monitor.isAllProbesDisconnectedFromThisMonitor) {
      await this.updateOneById({
        id: monitorId,
        data: {
          isAllProbesDisconnectedFromThisMonitor: false,
        },
        props: {
          isRoot: true,
        },
      });

      changes.isAllProbesDisconnectedFromThisMonitor = false;
    }

    return changes;
  }

  @CaptureSpan()
  public async getLabelsForMonitors(data: {
    monitorIds: Array<ObjectID>;
  }): Promise<Array<Label>> {
    if (data.monitorIds.length === 0) {
      return [];
    }

    const monitors: Array<Model> = await this.findBy({
      query: {
        _id: QueryHelper.any(data.monitorIds),
      },
      select: {
        _id: true,
        name: true,
        labels: true,
      },
      props: {
        isRoot: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
    });

    const labels: Array<Label> = [];

    for (const monitor of monitors) {
      if (monitor.labels) {
        for (const label of monitor.labels) {
          const isLabelAlreadyAdded: boolean = labels.some((l: Label) => {
            return l.id!.toString() === label.id!.toString();
          });

          if (!isLabelAlreadyAdded) {
            labels.push(label);
          }
        }
      }
    }

    return labels;
  }

  @CaptureSpan()
  public async notifyOwnersWhenNoProbeIsEnabled(data: {
    monitorId: ObjectID;
    isNoProbesEnabled: boolean;
  }): Promise<void> {
    const monitor: Model | null = await this.findOneById({
      id: data.monitorId,
      select: {
        _id: true,
        projectId: true,
        name: true,
        project: {
          name: true,
        },
        description: true,
        monitorType: true,
        monitorSteps: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!monitor) {
      return;
    }

    if (!monitor.id) {
      return;
    }

    let doesResourceHasOwners: boolean = true;

    let owners: Array<User> = await this.findOwners(monitor.id!);

    if (owners.length === 0) {
      doesResourceHasOwners = false;

      // find project owners.
      owners = await ProjectService.getOwners(monitor.projectId!);
    }

    if (owners.length === 0) {
      return;
    }

    const title: string = data.isNoProbesEnabled
      ? "No Probes Enabled. This monitor is not being monitored"
      : "Probes Enabled. This monitor is now being monitored.";

    const enabledStatus: string = data.isNoProbesEnabled
      ? "Disabled"
      : "Enabled";

    // Get monitor destination info using the helper function
    const destinationInfo: MonitorDestinationInfo =
      this.getMonitorDestinationInfo(monitor);

    const vars: Dictionary<string> = {
      title: title,
      monitorName: monitor.name!,
      currentStatus: enabledStatus,
      projectName: monitor.project!.name!,
      monitorDescription: await Markdown.convertToHTML(
        monitor.description! || "",
        MarkdownContentType.Email,
      ),
      monitorViewLink: (
        await this.getMonitorLinkInDashboard(monitor.projectId!, monitor.id!)
      ).toString(),
      monitorDestination: destinationInfo.monitorDestination,
      requestType: destinationInfo.requestType,
      monitorType: destinationInfo.monitorType,
    };

    if (doesResourceHasOwners === true) {
      vars["isOwner"] = "true";
    }

    /*
     * One pass that names everybody told here: what their notifications
     * read of each of them - their setting for the event, their verified
     * emails and numbers, their chat accounts - is read once for all of
     * them (SharedReads, #12603), each handed what a read of their own
     * finds.
     */
    await SharedReads.newPass({
      people: owners.map((owner: User): ObjectID | null => {
        return owner.id;
      }),
    }).run(async (): Promise<void> => {
      for (const owner of owners) {
        // send email to the owner.

        const emailMessage: EmailEnvelope = {
          templateType: EmailTemplateType.MonitorProbesStatus,
          vars: vars,
          subject: `[${enabledStatus} Monitor Probes] ${monitor.name!}`,
          isSubjectLiteral: true,
        };

        const sms: SMSMessage = {
          message: buildNotificationSms(
            `Probes for monitor ${monitor.name} is ${enabledStatus}.`,
          ),
        };

        const callMessage: CallRequestMessage = {
          data: [
            {
              sayMessage: `This is a message from OneUptime. Probes for monitor ${monitor.name} is ${enabledStatus}. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.`,
            },
          ],
        };

        const eventType: NotificationSettingEventType =
          NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_NO_PROBES_ARE_MONITORING_THE_MONITOR;

        const whatsAppMessage: WhatsAppMessagePayload =
          createWhatsAppMessageFromTemplate({
            eventType,
            templateVariables: {
              monitor_name: monitor.name!,
              probe_status: enabledStatus,
              monitor_link: vars["monitorViewLink"] || "",
            },
          });

        await UserNotificationSettingService.sendUserNotification({
          userId: owner.id!,
          projectId: monitor.projectId!,
          emailEnvelope: emailMessage,
          smsMessage: sms,
          callRequestMessage: callMessage,
          pushNotificationMessage:
            PushNotificationUtil.createMonitorProbeStatusNotification({
              title: "OneUptime: Monitor Probe Status",
              body: `Probes for monitor ${monitor.name} is ${enabledStatus}`,
              tag: "monitor-probe-status",
              monitorId: monitor.id!.toString(),
              monitorName: monitor.name!,
            }),
          whatsAppMessage,
          eventType,
          monitorId: monitor.id!,
        });
      }
    });
  }

  @CaptureSpan()
  public async notifyOwnersProbesDisconnected(data: {
    monitorId: ObjectID;
    isProbeDisconnected: boolean;
  }): Promise<void> {
    const monitor: Model | null = await this.findOneById({
      id: data.monitorId,
      select: {
        _id: true,
        projectId: true,
        name: true,
        project: {
          name: true,
        },
        description: true,
        monitorType: true,
        monitorSteps: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!monitor) {
      return;
    }

    if (!monitor.id) {
      return;
    }

    let doesResourceHasOwners: boolean = true;

    let owners: Array<User> = await this.findOwners(monitor.id!);

    if (owners.length === 0) {
      doesResourceHasOwners = false;

      // find project owners.
      owners = await ProjectService.getOwners(monitor.projectId!);
    }

    if (owners.length === 0) {
      return;
    }

    const status: string = data.isProbeDisconnected
      ? "Disconnected"
      : "Connected";

    // Get monitor destination info using the helper function
    const destinationInfo: MonitorDestinationInfo =
      this.getMonitorDestinationInfo(monitor);

    const vars: Dictionary<string> = {
      title: `Probes for monitor ${monitor.name} is ${status}.`,
      monitorName: monitor.name!,
      currentStatus: status,
      projectName: monitor.project!.name!,
      monitorDescription: await Markdown.convertToHTML(
        monitor.description! || "",
        MarkdownContentType.Email,
      ),
      monitorViewLink: (
        await this.getMonitorLinkInDashboard(monitor.projectId!, monitor.id!)
      ).toString(),
      monitorDestination: destinationInfo.monitorDestination,
      requestType: destinationInfo.requestType,
      monitorType: destinationInfo.monitorType,
    };

    if (doesResourceHasOwners === true) {
      vars["isOwner"] = "true";
    }

    /*
     * One pass that names everybody told here: what their notifications
     * read of each of them - their setting for the event, their verified
     * emails and numbers, their chat accounts - is read once for all of
     * them (SharedReads, #12603), each handed what a read of their own
     * finds.
     */
    await SharedReads.newPass({
      people: owners.map((owner: User): ObjectID | null => {
        return owner.id;
      }),
    }).run(async (): Promise<void> => {
      for (const owner of owners) {
        // send email to the owner.

        const emailMessage: EmailEnvelope = {
          templateType: EmailTemplateType.MonitorProbesStatus,
          vars: vars,
          subject: `[${status} Monitor Probes] ${monitor.name!}`,
          isSubjectLiteral: true,
        };

        const sms: SMSMessage = {
          message: buildNotificationSms(
            `Probes for monitor ${monitor.name} are ${status}.`,
          ),
        };

        const callMessage: CallRequestMessage = {
          data: [
            {
              sayMessage: `This is a message from OneUptime. Probes for monitor ${monitor.name} are ${status}. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.`,
            },
          ],
        };

        const eventType: NotificationSettingEventType =
          NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_PORBE_STATUS_CHANGES;

        const whatsAppMessage: WhatsAppMessagePayload =
          createWhatsAppMessageFromTemplate({
            eventType,
            templateVariables: {
              monitor_name: monitor.name!,
              probe_status: status,
              monitor_link: vars["monitorViewLink"] || "",
            },
          });

        await UserNotificationSettingService.sendUserNotification({
          userId: owner.id!,
          projectId: monitor.projectId!,
          emailEnvelope: emailMessage,
          smsMessage: sms,
          callRequestMessage: callMessage,
          pushNotificationMessage:
            PushNotificationUtil.createMonitorProbeStatusNotification({
              title: "OneUptime: Monitor Probe Status",
              body: `Probes for monitor ${monitor.name} are ${status}`,
              tag: "monitor-probe-status",
              monitorId: monitor.id!.toString(),
              monitorName: monitor.name!,
            }),
          whatsAppMessage,
          eventType,
          monitorId: monitor.id!,
        });
      }
    });
  }

  /*
   * Chunk size for keyset-paginated set-based refreshProbeStatus batches
   * (#11746). Keeps each UPDATE "Monitor" statement bounded while paginating
   * cleanly past LIMIT_PER_PROJECT (10,000) to 1M+ monitors attached to a
   * probe.
   */
  public static readonly REFRESH_PROBE_STATUS_BATCH_SIZE: number = 5000;

  private getRawQueryRunner():
    | ((sql: string, params?: Array<unknown>) => Promise<unknown>)
    | null {
    try {
      const repo: Repository<Model> = this.getRepository();
      if (repo?.manager && typeof repo.manager.query === "function") {
        return repo.manager.query.bind(repo.manager);
      }
    } catch {
      // Database not connected (e.g., unit tests stubbing MonitorProbeService.findBy).
    }

    return null;
  }

  /*
   * Set-based SQL implementation of refreshProbeStatus (#11746):
   *   1. Keyset-paginates ALL distinct monitorIds attached to `probeId` from
   *      "MonitorProbe" in chunks of REFRESH_PROBE_STATUS_BATCH_SIZE (5,000),
   *      eliminating the old LIMIT_PER_PROJECT (10,000) truncation bug.
   *   2. For each chunk, executes ONE set-based UPDATE "Monitor" statement
   *      re-deriving `isNoProbeEnabledOnThisMonitor` and
   *      `isAllProbesDisconnectedFromThisMonitor` via EXISTS subqueries and
   *      RETURNING only the rows whose boolean actually changed.
   *   3. Invalidates MonitorEvaluationConfigCache for changed monitors.
   *
   * Matches syncMonitorProbeFlags semantics 1:1 (including probeable monitor
   * types, quiet clear of isAllProbesDisconnectedFromThisMonitor when no
   * enabled probes remain, and IsBillingEnabled ignoring global probes).
   */
  private async syncProbeMonitorsSetBased(data: {
    probeId: ObjectID;
    queryRunner: (sql: string, params?: Array<unknown>) => Promise<unknown>;
  }): Promise<{
    hasAnyMonitor: boolean;
    monitorIdsUsingProbe: Set<string>;
    allChanges: Array<MonitorProbeFlagChanges>;
  }> {
    const probableMonitorTypes: Array<string> = Object.values(
      MonitorType,
    ).filter((monitorType: MonitorType): boolean => {
      return MonitorTypeHelper.isProbableMonitor(monitorType);
    });

    const monitorIdsUsingProbe: Set<string> = new Set<string>();
    const allChanges: Array<MonitorProbeFlagChanges> = [];
    let hasAnyMonitor: boolean = false;
    let cursorMonitorId: string | null = null;
    const batchSize: number = Service.REFRESH_PROBE_STATUS_BATCH_SIZE;

    for (;;) {
      const attachedRows: Array<{
        monitorId: string;
        isEnabled: boolean;
      }> = (await data.queryRunner(
        `SELECT mp."monitorId" AS "monitorId",
                bool_or(COALESCE(mp."isEnabled", false)) AS "isEnabled"
         FROM "MonitorProbe" mp
         WHERE mp."probeId" = $1::uuid
           AND mp."deletedAt" IS NULL
           AND mp."monitorId" IS NOT NULL
           AND ($2::uuid IS NULL OR mp."monitorId" > $2::uuid)
         GROUP BY mp."monitorId"
         ORDER BY mp."monitorId" ASC
         LIMIT $3`,
        [data.probeId.toString(), cursorMonitorId, batchSize],
      )) as Array<{ monitorId: string; isEnabled: boolean }>;

      if (!attachedRows || attachedRows.length === 0) {
        break;
      }

      hasAnyMonitor = true;

      const batchMonitorIds: Array<string> = [];
      for (const row of attachedRows) {
        if (!row.monitorId) {
          continue;
        }
        batchMonitorIds.push(row.monitorId);
        if (row.isEnabled) {
          monitorIdsUsingProbe.add(row.monitorId);
        }
      }

      cursorMonitorId = attachedRows[attachedRows.length - 1]!.monitorId;

      if (batchMonitorIds.length > 0 && probableMonitorTypes.length > 0) {
        const updatedRows: Array<{
          monitorId: string;
          oldNoProbe: boolean;
          newNoProbe: boolean;
          oldAllDisconnected: boolean;
          newAllDisconnected: boolean;
          hasEnabled: boolean;
          skipGlobalDisconnected: boolean;
        }> = (await data.queryRunner(
          `WITH target AS (
             SELECT m."_id" AS "monitorId",
                    COALESCE(m."isNoProbeEnabledOnThisMonitor", false) AS "oldNoProbe",
                    COALESCE(m."isAllProbesDisconnectedFromThisMonitor", false) AS "oldAllDisconnected",
                    EXISTS (
                      SELECT 1
                      FROM "MonitorProbe" mp
                      WHERE mp."monitorId" = m."_id"
                        AND mp."deletedAt" IS NULL
                        AND mp."isEnabled" = true
                    ) AS "hasEnabled",
                    EXISTS (
                      SELECT 1
                      FROM "MonitorProbe" mp
                      INNER JOIN "Probe" p
                        ON p."_id" = mp."probeId"
                       AND p."deletedAt" IS NULL
                      WHERE mp."monitorId" = m."_id"
                        AND mp."deletedAt" IS NULL
                        AND mp."isEnabled" = true
                        AND p."isGlobalProbe" = true
                    ) AS "hasGlobalEnabled",
                    EXISTS (
                      SELECT 1
                      FROM "MonitorProbe" mp
                      LEFT JOIN "Probe" p
                        ON p."_id" = mp."probeId"
                       AND p."deletedAt" IS NULL
                      WHERE mp."monitorId" = m."_id"
                        AND mp."deletedAt" IS NULL
                        AND mp."isEnabled" = true
                        AND COALESCE(p."connectionStatus", '') <> $4
                    ) AS "hasNonDisconnectedEnabled"
             FROM "Monitor" m
             WHERE m."_id" = ANY($1::uuid[])
               AND m."deletedAt" IS NULL
               AND m."monitorType" = ANY($2::text[])
           ),
           calc AS (
             SELECT "monitorId",
                    "oldNoProbe",
                    NOT "hasEnabled" AS "newNoProbe",
                    "oldAllDisconnected",
                    "hasEnabled",
                    ($3::boolean AND "hasGlobalEnabled") AS "skipGlobalDisconnected",
                    CASE
                      WHEN NOT "hasEnabled" THEN false
                      WHEN $3::boolean AND "hasGlobalEnabled" THEN "oldAllDisconnected"
                      ELSE NOT "hasNonDisconnectedEnabled"
                    END AS "newAllDisconnected"
             FROM target
           )
           UPDATE "Monitor" AS m
           SET "isNoProbeEnabledOnThisMonitor" = calc."newNoProbe",
               "isAllProbesDisconnectedFromThisMonitor" = calc."newAllDisconnected",
               "updatedAt" = CURRENT_TIMESTAMP
           FROM calc
           WHERE m."_id" = calc."monitorId"
             AND (
               calc."oldNoProbe" IS DISTINCT FROM calc."newNoProbe"
               OR calc."oldAllDisconnected" IS DISTINCT FROM calc."newAllDisconnected"
             )
           RETURNING m."_id" AS "monitorId",
                     calc."oldNoProbe" AS "oldNoProbe",
                     calc."newNoProbe" AS "newNoProbe",
                     calc."oldAllDisconnected" AS "oldAllDisconnected",
                     calc."newAllDisconnected" AS "newAllDisconnected",
                     calc."hasEnabled" AS "hasEnabled",
                     calc."skipGlobalDisconnected" AS "skipGlobalDisconnected"`,
          [
            batchMonitorIds,
            probableMonitorTypes,
            Boolean(IsBillingEnabled),
            ProbeConnectionStatus.Disconnected,
          ],
        )) as Array<{
          monitorId: string;
          oldNoProbe: boolean;
          newNoProbe: boolean;
          oldAllDisconnected: boolean;
          newAllDisconnected: boolean;
          hasEnabled: boolean;
          skipGlobalDisconnected: boolean;
        }>;

        const changedMonitorIds: Array<ObjectID> = [];

        for (const row of updatedRows || []) {
          const monitorId: ObjectID = new ObjectID(row.monitorId);
          changedMonitorIds.push(monitorId);

          const changes: MonitorProbeFlagChanges = {
            monitorId: monitorId,
          };

          if (Boolean(row.oldNoProbe) !== Boolean(row.newNoProbe)) {
            changes.isNoProbeEnabledOnThisMonitor = Boolean(row.newNoProbe);
          }

          if (
            Boolean(row.hasEnabled) &&
            !row.skipGlobalDisconnected &&
            Boolean(row.oldAllDisconnected) !== Boolean(row.newAllDisconnected)
          ) {
            changes.isAllProbesDisconnectedFromThisMonitor = Boolean(
              row.newAllDisconnected,
            );
          }

          if (
            changes.isNoProbeEnabledOnThisMonitor !== undefined ||
            changes.isAllProbesDisconnectedFromThisMonitor !== undefined
          ) {
            allChanges.push(changes);
          }
        }

        if (changedMonitorIds.length > 0) {
          await MonitorEvaluationConfigCache.invalidateMonitors(
            changedMonitorIds,
          );
        }
      }

      if (attachedRows.length < batchSize) {
        break;
      }
    }

    return {
      hasAnyMonitor: hasAnyMonitor,
      monitorIdsUsingProbe: monitorIdsUsingProbe,
      allChanges: allChanges,
    };
  }

  /*
   * A probe connected or disconnected: re-derive the flags of every monitor
   * it checks, then announce the monitors it took down (or brought back) in
   * ONE message per person per project, instead of one message per monitor.
   *
   * Only monitors that use this probe (their row for it is enabled) and whose
   * flag moved the same way as the probe are grouped under its name. Any
   * other flag change seen during this refresh (a stale flag being corrected,
   * on a monitor that moved the other way or does not use this probe) did not
   * happen BECAUSE of this probe, so it keeps the per-monitor message, which
   * does not name a probe.
   */
  @CaptureSpan()
  public async refreshProbeStatus(probeId: ObjectID): Promise<void> {
    const queryRunner:
      | ((sql: string, params?: Array<unknown>) => Promise<unknown>)
      | null = this.getRawQueryRunner();

    let monitorIdsUsingProbe: Set<string>;
    let allChanges: Array<MonitorProbeFlagChanges>;
    let probe: Probe | null = null;

    if (queryRunner) {
      const setBasedResult: {
        hasAnyMonitor: boolean;
        monitorIdsUsingProbe: Set<string>;
        allChanges: Array<MonitorProbeFlagChanges>;
      } = await this.syncProbeMonitorsSetBased({
        probeId: probeId,
        queryRunner: queryRunner,
      });

      if (!setBasedResult.hasAnyMonitor) {
        return;
      }

      monitorIdsUsingProbe = setBasedResult.monitorIdsUsingProbe;
      allChanges = setBasedResult.allChanges;

      if (allChanges.length === 0) {
        return;
      }

      probe = await ProbeService.findOneById({
        id: probeId,
        select: {
          _id: true,
          name: true,
          connectionStatus: true,
        },
        props: {
          isRoot: true,
        },
      });
    } else {
      // Fallback when DB repository is unavailable (unit tests stubbing MonitorProbeService.findBy).
      const monitorProbes: Array<MonitorProbe> =
        await MonitorProbeService.findBy({
          query: {
            probeId: probeId,
          },
          select: {
            _id: true,
            monitorId: true,
            isEnabled: true,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        });

      if (monitorProbes.length === 0) {
        return;
      }

      probe = await ProbeService.findOneById({
        id: probeId,
        select: {
          _id: true,
          name: true,
          connectionStatus: true,
        },
        props: {
          isRoot: true,
        },
      });

      const monitorIds: Array<ObjectID> = [];
      const seenMonitorIds: Set<string> = new Set();
      monitorIdsUsingProbe = new Set();

      for (const monitorProbe of monitorProbes) {
        if (!monitorProbe.monitorId) {
          continue;
        }

        const key: string = monitorProbe.monitorId.toString();

        if (monitorProbe.isEnabled) {
          monitorIdsUsingProbe.add(key);
        }

        if (seenMonitorIds.has(key)) {
          continue;
        }

        seenMonitorIds.add(key);
        monitorIds.push(monitorProbe.monitorId);
      }

      allChanges = [];

      for (
        let i: number = 0;
        i < monitorIds.length;
        i += PROBE_FAN_OUT_CONCURRENCY
      ) {
        const batch: Array<ObjectID> = monitorIds.slice(
          i,
          i + PROBE_FAN_OUT_CONCURRENCY,
        );

        const batchChanges: Array<MonitorProbeFlagChanges | null> =
          await Promise.all(
            batch.map(
              async (
                monitorId: ObjectID,
              ): Promise<MonitorProbeFlagChanges | null> => {
                try {
                  return await this.syncMonitorProbeFlags(monitorId);
                } catch (err) {
                  logger.error(
                    `Error refreshing probe flags of monitor ${monitorId.toString()} after probe ${probeId.toString()} changed status`,
                  );
                  logger.error(err);
                  return null;
                }
              },
            ),
          );

        for (const changes of batchChanges) {
          if (changes) {
            allChanges.push(changes);
          }
        }
      }
    }

    /*
     * The direction this probe moved. Without a probe row or a status (the
     * probe was deleted mid-refresh) nothing can be attributed to it, and
     * every change falls back to the per-monitor message.
     */
    let isProbeDisconnected: boolean | null = null;

    if (probe?.connectionStatus === ProbeConnectionStatus.Disconnected) {
      isProbeDisconnected = true;
    } else if (probe?.connectionStatus === ProbeConnectionStatus.Connected) {
      isProbeDisconnected = false;
    }

    const groupedMonitorIds: Array<ObjectID> = [];

    for (const changes of allChanges) {
      if (changes.isNoProbeEnabledOnThisMonitor !== undefined) {
        await this.notifySafely(
          `no-probe-enabled notification for monitor ${changes.monitorId.toString()}`,
          () => {
            return this.notifyOwnersWhenNoProbeIsEnabled({
              monitorId: changes.monitorId,
              isNoProbesEnabled: changes.isNoProbeEnabledOnThisMonitor!,
            });
          },
        );
      }

      if (changes.isAllProbesDisconnectedFromThisMonitor === undefined) {
        continue;
      }

      if (
        probe &&
        isProbeDisconnected !== null &&
        monitorIdsUsingProbe.has(changes.monitorId.toString()) &&
        changes.isAllProbesDisconnectedFromThisMonitor === isProbeDisconnected
      ) {
        groupedMonitorIds.push(changes.monitorId);
        continue;
      }

      await this.notifySafely(
        `probe status notification for monitor ${changes.monitorId.toString()}`,
        () => {
          return this.notifyOwnersProbesDisconnected({
            monitorId: changes.monitorId,
            isProbeDisconnected:
              changes.isAllProbesDisconnectedFromThisMonitor!,
          });
        },
      );
    }

    if (probe && isProbeDisconnected !== null && groupedMonitorIds.length > 0) {
      await this.notifyOwnersOfMonitorsAffectedByProbeStatusChange({
        probeId: probeId,
        probeName: probe.name || "Probe",
        isProbeDisconnected: isProbeDisconnected,
        monitorIds: groupedMonitorIds,
      });
    }
  }

  // Runs one notification, logging instead of throwing if it fails.
  private async notifySafely(
    description: string,
    notify: () => Promise<void>,
  ): Promise<void> {
    try {
      await notify();
    } catch (err) {
      logger.error(`Error sending ${description}`);
      logger.error(err);
    }
  }

  /*
   * One message per person per project for all the monitors a probe took
   * down (isProbeDisconnected) or brought back. Recipients are exactly the
   * people the per-monitor message would have reached: each monitor's
   * owners, or the project owners for a monitor that has no owners.
   */
  @CaptureSpan()
  public async notifyOwnersOfMonitorsAffectedByProbeStatusChange(data: {
    probeId: ObjectID;
    probeName: string;
    isProbeDisconnected: boolean;
    monitorIds: Array<ObjectID>;
  }): Promise<void> {
    if (data.monitorIds.length === 0) {
      return;
    }

    const monitors: Array<Model> = await this.findBy({
      query: {
        _id: QueryHelper.any(data.monitorIds),
      },
      select: {
        _id: true,
        name: true,
        projectId: true,
        project: {
          name: true,
        },
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: {
        isRoot: true,
      },
    });

    // A shared probe can serve monitors in many projects: one pass each.
    const monitorsByProjectId: Map<string, Array<Model>> = new Map();

    for (const monitor of monitors) {
      if (!monitor.id || !monitor.projectId) {
        continue;
      }

      const projectKey: string = monitor.projectId.toString();
      const projectMonitors: Array<Model> =
        monitorsByProjectId.get(projectKey) || [];

      projectMonitors.push(monitor);
      monitorsByProjectId.set(projectKey, projectMonitors);
    }

    for (const projectMonitors of monitorsByProjectId.values()) {
      await this.notifySafely(
        `grouped probe status notification for project ${projectMonitors[0]!.projectId!.toString()}`,
        () => {
          return this.notifyProjectOfMonitorsAffectedByProbeStatusChange({
            probeId: data.probeId,
            probeName: data.probeName,
            isProbeDisconnected: data.isProbeDisconnected,
            monitors: projectMonitors,
          });
        },
      );
    }
  }

  private async notifyProjectOfMonitorsAffectedByProbeStatusChange(data: {
    probeId: ObjectID;
    probeName: string;
    isProbeDisconnected: boolean;
    // Non-empty, all in one project.
    monitors: Array<Model>;
  }): Promise<void> {
    const projectId: ObjectID = data.monitors[0]!.projectId!;
    const projectName: string = data.monitors[0]!.project?.name || "Project";

    const affectedMonitors: Array<ProbeAffectedMonitor> = [];
    const ownersByMonitorId: Dictionary<Array<User>> = {};

    for (
      let i: number = 0;
      i < data.monitors.length;
      i += PROBE_FAN_OUT_CONCURRENCY
    ) {
      const batch: Array<Model> = data.monitors.slice(
        i,
        i + PROBE_FAN_OUT_CONCURRENCY,
      );

      await Promise.all(
        batch.map(async (monitor: Model): Promise<void> => {
          try {
            const owners: Array<User> = await this.findOwners(monitor.id!);

            affectedMonitors.push({
              monitorId: monitor.id!,
              monitorName: monitor.name || "Monitor",
              monitorViewLink: (
                await this.getMonitorLinkInDashboard(projectId, monitor.id!)
              ).toString(),
            });

            ownersByMonitorId[monitor.id!.toString()] = owners;
          } catch (err) {
            /*
             * Without its owners there is no telling who should hear about
             * this monitor. Leave it out rather than mail it to the wrong
             * people.
             */
            logger.error(
              `Error resolving owners of monitor ${monitor.id!.toString()} for a grouped probe status notification`,
            );
            logger.error(err);
          }
        }),
      );
    }

    if (affectedMonitors.length === 0) {
      return;
    }

    const needsProjectOwners: boolean = affectedMonitors.some(
      (monitor: ProbeAffectedMonitor): boolean => {
        return (
          (ownersByMonitorId[monitor.monitorId.toString()] || []).length === 0
        );
      },
    );

    const projectOwners: Array<User> = needsProjectOwners
      ? await ProjectService.getOwners(projectId)
      : [];

    const recipients: Array<ProbeMonitorsRecipient> =
      ProbeMonitorsNotification.groupMonitorsByRecipient({
        // Owners resolve concurrently; sort so recipients come out stable.
        monitors: ProbeMonitorsNotification.sortMonitors(affectedMonitors),
        ownersByMonitorId: ownersByMonitorId,
        projectOwners: projectOwners,
      });

    if (recipients.length === 0) {
      return;
    }

    /*
     * The probe id rides along as a query parameter the page ignores. It
     * keeps the link unique per probe, and the email rollup folds deferred
     * emails that share a link into one row: without it, two probes going
     * down in one project would collapse into a single digest row naming
     * only the last one.
     */
    const viewMonitorsLink: string = (
      data.isProbeDisconnected
        ? await this.getMonitorsWithDisconnectedProbesLinkInDashboard(projectId)
        : await this.getMonitorsLinkInDashboard(projectId)
    )
      .addQueryParam("probeId", data.probeId.toString())
      .toString();

    /*
     * One pass that names everybody told here: what their notifications
     * read of each of them - their setting for the event, their verified
     * emails and numbers, their chat accounts - is read once for all of
     * them (SharedReads, #12603), each handed what a read of their own
     * finds.
     */
    await SharedReads.newPass({
      people: recipients.map(
        (recipient: ProbeMonitorsRecipient): ObjectID | null => {
          return recipient.user.id;
        },
      ),
    }).run(async (): Promise<void> => {
      for (const recipient of recipients) {
        await this.notifySafely(
          `grouped probe status notification to user ${recipient.user.id?.toString()}`,
          async () => {
            const content: ProbeMonitorsNotificationContent =
              ProbeMonitorsNotification.buildContent({
                probeName: data.probeName,
                projectName: projectName,
                isProbeDisconnected: data.isProbeDisconnected,
                recipient: recipient,
                viewMonitorsLink: viewMonitorsLink,
              });

            await UserNotificationSettingService.sendUserNotification({
              userId: recipient.user.id!,
              projectId: projectId,
              emailEnvelope: content.emailEnvelope,
              smsMessage: content.smsMessage,
              callRequestMessage: content.callRequestMessage,
              pushNotificationMessage: content.pushNotificationMessage,
              whatsAppMessage: content.whatsAppMessage,
              eventType: ProbeMonitorsNotification.EVENT_TYPE,
              /*
               * The notification logs can point at one monitor only. Tag the
               * message when it is about exactly one, so it still shows in
               * that monitor's Notification Logs.
               */
              ...(recipient.monitors.length === 1
                ? { monitorId: recipient.monitors[0]!.monitorId }
                : {}),
            });
          },
        );
      }
    });
  }

  @CaptureSpan()
  public async getMonitorsLinkInDashboard(projectId: ObjectID): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/monitors`,
    );
  }

  // The "Probe Disconnected" list: every monitor whose probes are all down.
  @CaptureSpan()
  public async getMonitorsWithDisconnectedProbesLinkInDashboard(
    projectId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/monitors/probe-disconnected`,
    );
  }

  @CaptureSpan()
  public async changeMonitorStatus(
    projectId: ObjectID,
    monitorIds: Array<ObjectID>,
    monitorStatusId: ObjectID,
    notifyOwners: boolean,
    rootCause: string | undefined,
    statusChangeLog: JSONObject | undefined,
    props: DatabaseCommonInteractionProps,
    startsAt?: Date | undefined,
  ): Promise<void> {
    const changeEachMonitorStatus: () => Promise<void> = (): Promise<void> => {
      return this.changeEachMonitorStatus(
        projectId,
        monitorIds,
        monitorStatusId,
        notifyOwners,
        rootCause,
        statusChangeLog,
        props,
        startsAt,
      );
    };

    /*
     * Many monitors at once - a maintenance event starting, an incident
     * declared on them or edited - are followed up together: each status
     * change files its feed item as it is made, then the network devices
     * of all of them are stamped at once, and each Slack and Microsoft Teams
     * channel is told once of the monitors it would have heard of
     * (MonitorStatusTimelineService.followUpTogether, #12330). One monitor's
     * status change is followed up as it is made, as always.
     */
    if (monitorIds.length > 1) {
      return await this.followUpStatusChangesTogether(changeEachMonitorStatus);
    }

    return await changeEachMonitorStatus();
  }

  /*
   * Runs `work` - a loop that changes the status of many monitors, one at
   * a time - and follows their status changes up together once it is done
   * (MonitorStatusTimelineService.followUpTogether, #12330).
   */
  public async followUpStatusChangesTogether<T>(
    work: () => Promise<T>,
  ): Promise<T> {
    return await MonitorStatusTimelineService.followUpTogether(work);
  }

  /*
   * Each monitor's status changed (changeMonitorStatus), a few at a time
   * (MONITOR_STATUS_CHANGES_AT_ONCE, #12189):
   *
   *   - The status each monitor is in is read for all of them at once, not
   *     one read a monitor (MonitorStatusTimelineService
   *     .getCurrentStatusIdsOfMonitors). One already in this status is left
   *     as it is, as before: its lock is not taken, nor its timeline read
   *     again.
   *   - The others' status changes are made at most
   *     MONITOR_STATUS_CHANGES_AT_ONCE at once, in the order given. Each is
   *     made under its own monitor's lock, so none waits on another's, and
   *     one whose lock is busy waits for it without holding up the rest.
   *   - What follows them is as it was one at a time: in a change of many
   *     (MonitorStatusChangeBatch), they are followed up together, in the
   *     order given (forEachInOrder).
   *   - An error a status change does not absorb (createStatusTimelineWithRetry)
   *     stops the monitors not yet started, waits for those started, and is
   *     passed on.
   *
   * A monitor listed twice is changed once.
   */
  private async changeEachMonitorStatus(
    projectId: ObjectID,
    monitorIds: Array<ObjectID>,
    monitorStatusId: ObjectID,
    notifyOwners: boolean,
    rootCause: string | undefined,
    statusChangeLog: JSONObject | undefined,
    props: DatabaseCommonInteractionProps,
    startsAt?: Date | undefined,
  ): Promise<void> {
    const uniqueMonitorIds: Array<ObjectID> = [];
    const listed: Set<string> = new Set<string>();

    for (const monitorId of monitorIds) {
      const key: string = monitorId.toString().toLowerCase();

      if (!listed.has(key)) {
        listed.add(key);
        uniqueMonitorIds.push(monitorId);
      }
    }

    const currentStatusIds: Map<string, string> =
      await MonitorStatusTimelineService.getCurrentStatusIdsOfMonitors({
        projectId: projectId,
        monitorIds: uniqueMonitorIds,
      });

    const statusId: string = monitorStatusId.toString().toLowerCase();

    // A monitor already in this status gets no new status timeline row.
    const monitorsToChange: Array<ObjectID> = uniqueMonitorIds.filter(
      (monitorId: ObjectID): boolean => {
        return (
          currentStatusIds.get(monitorId.toString().toLowerCase()) !== statusId
        );
      },
    );

    await MonitorStatusChangeBatch.forEachInOrder({
      items: monitorsToChange,
      concurrency: MONITOR_STATUS_CHANGES_AT_ONCE,
      work: (monitorId: ObjectID): Promise<void> => {
        return this.changeOneMonitorStatus({
          projectId: projectId,
          monitorId: monitorId,
          monitorStatusId: monitorStatusId,
          notifyOwners: notifyOwners,
          rootCause: rootCause,
          statusChangeLog: statusChangeLog,
          props: props,
          startsAt: startsAt,
        });
      },
    });
  }

  // One monitor's status changed, as one of many (changeEachMonitorStatus).
  private async changeOneMonitorStatus(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    monitorStatusId: ObjectID;
    notifyOwners: boolean;
    rootCause: string | undefined;
    statusChangeLog: JSONObject | undefined;
    props: DatabaseCommonInteractionProps;
    startsAt?: Date | undefined;
  }): Promise<void> {
    const statusTimeline: MonitorStatusTimeline = new MonitorStatusTimeline();

    statusTimeline.monitorId = data.monitorId;
    statusTimeline.monitorStatusId = data.monitorStatusId;
    statusTimeline.projectId = data.projectId;

    /*
     * Whether the owners are told, and the evidence of the change, are
     * OneUptime's to give, also when the row is written as the person
     * whose incident changed the status (createStatusTimelineWithRetry):
     * nobody may create either column, so the values are marked as
     * OneUptime's on the row (ServerSetColumns).
     */
    ServerSetColumns.set(statusTimeline, {
      isOwnerNotified: !data.notifyOwners,
      statusChangeLog: data.statusChangeLog || undefined,
    });

    if (data.rootCause) {
      statusTimeline.rootCause = data.rootCause;
    }

    if (data.startsAt) {
      statusTimeline.startsAt = data.startsAt;
    }

    /*
     * The network-site rollup bridge (stamping the NetworkDevices these
     * monitors report on and refreshing their sites) is NOT called from
     * here. It runs inside MonitorStatusTimelineService.onCreateSuccess,
     * which this create reaches, so calling it here as well stamped every
     * device twice - and that hook is the only place the PROBE path
     * (which never comes through changeMonitorStatus) passes through.
     */
    await this.createStatusTimelineWithRetry({
      statusTimeline: statusTimeline,
      props: data.props,
      projectId: data.projectId,
      monitorId: data.monitorId,
    });
  }

  /*
   * Creates one status timeline row, absorbing the error classes that are
   * decided per monitor so one monitor cannot abort a caller's loop over
   * many (incident resolve, scheduled maintenance end, incident create with
   * changeMonitorStatusTo):
   *
   *   - "same as previous" from onBeforeCreate's dedupe check: a concurrent
   *     writer (or an earlier backfilled row at this startsAt) already put the
   *     monitor in this status, so the desired state holds. Idempotent no-op.
   *
   *   - the fail-closed lock error from MonitorStatusTimelineService.create():
   *     retried a few times with a short delay, because the common causes (a
   *     transient Redis blip, or a concurrent writer holding the per-monitor
   *     mutex) clear quickly. This retry is also what protects the INITIAL
   *     status row written from MonitorService.onCreateSuccess - without it a
   *     lock failure at monitor-create time leaves a Manual monitor with no
   *     timeline forever, since Manual monitors are never probed and so never
   *     self-heal. If all attempts fail, log and continue: for probed monitors
   *     the next probe result recreates the transition, and failing the caller
   *     outright would strand its remaining monitors instead.
   *
   *   - a monitor the caller may not read: a person's change - an incident
   *     they declare or edit - writes as them, and a monitor outside what
   *     their read of monitors reaches takes no row from them
   *     (CreatePermission.checkParentPermission refuses it with
   *     UnreadableParentException). That monitor keeps its status; the
   *     others are still changed.
   *
   * Every other error still propagates - a caller who may write no status
   * row at all is refused, as before.
   */
  private async createStatusTimelineWithRetry(data: {
    statusTimeline: MonitorStatusTimeline;
    props: DatabaseCommonInteractionProps;
    projectId: ObjectID;
    monitorId: ObjectID;
  }): Promise<void> {
    const maxAttempts: number = 3;
    const retryDelayInMs: number = 2000;

    const logAttributes: LogAttributes = {
      projectId: data.projectId.toString(),
      monitorId: data.monitorId.toString(),
    } as LogAttributes;

    for (let attempt: number = 1; attempt <= maxAttempts; attempt++) {
      try {
        await MonitorStatusTimelineService.create({
          data: data.statusTimeline,
          props: data.props,
        });
        return;
      } catch (err) {
        if (
          err instanceof BadDataException &&
          err.message === MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE
        ) {
          logger.debug(
            `changeMonitorStatus: monitor ${data.monitorId.toString()} is already in the requested status; skipping duplicate status timeline.`,
          );
          return;
        }

        const isLockError: boolean =
          err instanceof ServerException &&
          err.message === MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE;

        if (isLockError && attempt < maxAttempts) {
          logger.warn(
            `changeMonitorStatus: could not acquire the status timeline lock for monitor ${data.monitorId.toString()} (attempt ${attempt} of ${maxAttempts}); retrying.`,
            logAttributes,
          );
          await Sleep.sleep(retryDelayInMs);
          continue;
        }

        if (isLockError) {
          logger.error(
            `changeMonitorStatus: could not acquire the status timeline lock for monitor ${data.monitorId.toString()} after ${maxAttempts} attempt(s); skipping this status change. The monitor keeps its current status.`,
            logAttributes,
          );
          return;
        }

        // A monitor the caller may not read. See the comment above.
        if (err instanceof UnreadableParentException) {
          logger.warn(
            `changeMonitorStatus: monitor ${data.monitorId.toString()} keeps its status: the caller of this change may not read it.`,
            logAttributes,
          );
          return;
        }

        throw err;
      }
    }
  }

  @CaptureSpan()
  public async getWorkspaceChannelForMonitor(data: {
    monitorId: ObjectID;
    workspaceType?: WorkspaceType | null;
  }): Promise<Array<NotificationRuleWorkspaceChannel>> {
    const monitor: Model | null = await this.findOneById({
      id: data.monitorId,
      select: {
        postUpdatesToWorkspaceChannels: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!monitor) {
      throw new BadDataException(ExceptionMessages.MonitorNotFound);
    }

    return (monitor.postUpdatesToWorkspaceChannels || []).filter(
      (channel: NotificationRuleWorkspaceChannel) => {
        if (!data.workspaceType) {
          return true;
        }

        return channel.workspaceType === data.workspaceType;
      },
    );
  }

  // get monitor name
  @CaptureSpan()
  public async getMonitorName(data: { monitorId: ObjectID }): Promise<string> {
    const { monitorId } = data;

    const monitor: Model | null = await this.findOneById({
      id: monitorId,
      select: {
        name: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!monitor) {
      throw new BadDataException(ExceptionMessages.MonitorNotFound);
    }

    return monitor.name || "";
  }

  /**
   * Repoints the currentMonitorStatusId of ALREADY SOFT-DELETED monitor rows
   * away from monitor statuses that are about to be hard-deleted.
   *
   * A soft-deleted monitor keeps its physical row - and therefore its
   * currentMonitorStatusId foreign key, which is ON DELETE NO ACTION - so a
   * status that a since-deleted monitor last pointed at cannot be removed
   * until that dangling reference is cleared. This surfaced as an intermittent
   * "Monitor records still reference it" failure when Terraform destroyed a
   * fixture that deleted its monitors and then the custom statuses those
   * monitors had adopted.
   *
   * Only soft-deleted rows are touched: deleting a status that a LIVE monitor
   * is currently in still surfaces the referential-integrity guard, so a user
   * is never silently robbed of a monitor's visible status. Returns the number
   * of dead rows repointed.
   */
  @CaptureSpan()
  public async repointDeletedMonitorsAwayFromStatuses(data: {
    fromMonitorStatusIds: Array<ObjectID>;
    toMonitorStatusId: ObjectID;
    projectId: ObjectID;
  }): Promise<number> {
    if (data.fromMonitorStatusIds.length === 0) {
      return 0;
    }

    const result: UpdateResult = await this.getRepository()
      .createQueryBuilder()
      .update(Model)
      .set({
        currentMonitorStatusId: data.toMonitorStatusId.toString(),
      } as unknown as QueryDeepPartialEntity<Model>)
      .where('"projectId" = :projectId', {
        projectId: data.projectId.toString(),
      })
      .andWhere('"deletedAt" IS NOT NULL')
      .andWhere('"currentMonitorStatusId" IN (:...fromIds)', {
        fromIds: data.fromMonitorStatusIds.map((id: ObjectID) => {
          return id.toString();
        }),
      })
      .execute();

    return result.affected || 0;
  }
}
export default new Service();
