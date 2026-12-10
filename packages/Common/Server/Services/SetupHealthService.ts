import {
  AppVersion,
  IsBillingEnabled,
  issuesFreeCustomDomainCertificates,
} from "../EnvironmentConfig";
import InMemoryTTLCache from "../Infrastructure/InMemoryTTLCache";
import QueryHelper from "../Types/Database/QueryHelper";
import CertificateOrder, {
  CustomDomainCertificateState,
} from "../Utils/Greenlock/CertificateOrder";
import logger from "../Utils/Logger";
import { ProjectUsage } from "../Utils/ProjectProducts/ProjectUsageCache";
import ServerProducts from "../Utils/ServerProducts/ServerProducts";
import ServerSendingStatus from "../Utils/ServerSending/ServerSendingStatus";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import AlertEpisodeOnCallRuleService from "./AlertEpisodeOnCallRuleService";
import AlertGroupingRuleService from "./AlertGroupingRuleService";
import AlertOnCallRuleService from "./AlertOnCallRuleService";
import AlertOwnerRuleService from "./AlertOwnerRuleService";
import CloudConnectionService from "./CloudConnectionService";
import DashboardDomainService from "./DashboardDomainService";
import DashboardService from "./DashboardService";
import DataBiConnectionService from "./DataBiConnectionService";
import DockerHostService from "./DockerHostService";
import FormDomainService from "./FormDomainService";
import FormService from "./FormService";
import HostService from "./HostService";
import IncidentEpisodeOnCallRuleService from "./IncidentEpisodeOnCallRuleService";
import IncidentGroupingRuleService from "./IncidentGroupingRuleService";
import IncidentOnCallRuleService from "./IncidentOnCallRuleService";
import IncidentOwnerRuleService from "./IncidentOwnerRuleService";
import KubernetesClusterService from "./KubernetesClusterService";
import MonitorService from "./MonitorService";
import OnCallDutyPolicyEscalationRuleScheduleService from "./OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyScheduleService, {
  ResolvedShiftSegments,
} from "./OnCallDutyPolicyScheduleService";
import OnCallDutyPolicyService from "./OnCallDutyPolicyService";
import OnCallReadinessService, {
  INVITATION_NOT_ACCEPTED_READINESS_REASONS,
  NOT_A_PROJECT_MEMBER_READINESS_REASONS,
  ReadinessStatus,
  ReadinessSummary,
  UserReadiness,
} from "./OnCallReadinessService";
import ProbeService from "./ProbeService";
import ProjectCallSMSConfigService from "./ProjectCallSMSConfigService";
import ProjectMilestoneService from "./ProjectMilestoneService";
import ProjectProductsService from "./ProjectProductsService";
import ProjectService from "./ProjectService";
import ProjectSmtpConfigService from "./ProjectSmtpConfigService";
import RecommendationDismissalService from "./RecommendationDismissalService";
import RunnerService from "./RunnerService";
import SecurityEventConnectionService from "./SecurityEventConnectionService";
import StatusPageDomainService from "./StatusPageDomainService";
import StatusPageResourceService from "./StatusPageResourceService";
import StatusPageService from "./StatusPageService";
import TeamMemberService from "./TeamMemberService";
import TeamService from "./TeamService";
import TelemetryIngestionKeyService from "./TelemetryIngestionKeyService";
import WhoIsToldService, {
  WHO_IS_TOLD_MONITOR_SELECT,
  canServerSendBy,
} from "./WhoIsToldService";
import WorkspaceNotificationRuleService from "./WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "./WorkspaceProjectAuthTokenService";
import AlertEpisodeOnCallRule from "../../Models/DatabaseModels/AlertEpisodeOnCallRule";
import AlertGroupingRule from "../../Models/DatabaseModels/AlertGroupingRule";
import AlertOnCallRule from "../../Models/DatabaseModels/AlertOnCallRule";
import AlertOwnerRule from "../../Models/DatabaseModels/AlertOwnerRule";
import CloudConnection from "../../Models/DatabaseModels/CloudConnection";
import Dashboard from "../../Models/DatabaseModels/Dashboard";
import DashboardDomain from "../../Models/DatabaseModels/DashboardDomain";
import DataBiConnection from "../../Models/DatabaseModels/DataBiConnection";
import DockerHost from "../../Models/DatabaseModels/DockerHost";
import Form from "../../Models/DatabaseModels/Form";
import FormDomain from "../../Models/DatabaseModels/FormDomain";
import Host from "../../Models/DatabaseModels/Host";
import IncidentEpisodeOnCallRule from "../../Models/DatabaseModels/IncidentEpisodeOnCallRule";
import IncidentGroupingRule from "../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentOnCallRule from "../../Models/DatabaseModels/IncidentOnCallRule";
import IncidentOwnerRule from "../../Models/DatabaseModels/IncidentOwnerRule";
import KubernetesCluster from "../../Models/DatabaseModels/KubernetesCluster";
import Monitor from "../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRuleSchedule from "../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicySchedule from "../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import Probe, {
  ProbeConnectionStatus,
} from "../../Models/DatabaseModels/Probe";
import Project from "../../Models/DatabaseModels/Project";
import ProjectCallSMSConfig from "../../Models/DatabaseModels/ProjectCallSMSConfig";
import ProjectSmtpConfig from "../../Models/DatabaseModels/ProjectSmtpConfig";
import RecommendationDismissal from "../../Models/DatabaseModels/RecommendationDismissal";
import Runner, {
  RunnerConnectionStatus,
} from "../../Models/DatabaseModels/Runner";
import SecurityEventConnection from "../../Models/DatabaseModels/SecurityEventConnection";
import StatusPage from "../../Models/DatabaseModels/StatusPage";
import StatusPageDomain from "../../Models/DatabaseModels/StatusPageDomain";
import StatusPageResource from "../../Models/DatabaseModels/StatusPageResource";
import Team from "../../Models/DatabaseModels/Team";
import TeamMember from "../../Models/DatabaseModels/TeamMember";
import TelemetryIngestionKey from "../../Models/DatabaseModels/TelemetryIngestionKey";
import User from "../../Models/DatabaseModels/User";
import WorkspaceNotificationRule from "../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceProjectAuthToken from "../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import ActivationMilestone from "../../Types/Analytics/ActivationMilestone";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import OneUptimeDate from "../../Types/Date";
import { HOST_COLLECTOR_PINNED_VERSION } from "../../Types/HostCollector/HostCollector";
import { WhoIsToldEvent, WhoIsToldResult } from "../../Types/Monitor/WhoIsTold";
import { INFRA_FLEET_STEP_META } from "../../Types/Monitor/FleetMonitorScope";
import MonitorType, {
  MonitorTypeHelper,
} from "../../Types/Monitor/MonitorType";
import ObjectID from "../../Types/ObjectID";
import { ON_CALL_METHODS_UNDELIVERED_READINESS_REASON } from "../../Types/OnCallDutyPolicy/OnCallMethodDelivery";
import ScheduleOnCallHours, {
  ON_CALL_HOURS_LOOKAHEAD_DAYS,
} from "../../Types/OnCallDutyPolicy/ScheduleOnCallHours";
import ScheduleShiftUtil, {
  OnCallShift,
  ScheduleCoverageState,
  ScheduleCoverageStatus,
} from "../../Types/OnCallDutyPolicy/ScheduleShiftUtil";
import ProductKey from "../../Types/Product/ProductKey";
import ProjectSendingHealthUtil, {
  ProjectSenderStatus,
  ProjectSendingHealth,
  ProjectTwilioFailing,
  SMTP_CONFIG_SENDING_PARTS,
  TWILIO_CONFIG_SENDING_PARTS,
} from "../../Types/ProjectSending/ProjectSendingHealth";
import {
  getHiddenProducts,
  parseProjectProductSettings,
} from "../../Types/Product/ProjectProducts";
import RecommendationType from "../../Types/Recommendation/RecommendationType";
import {
  ServerChannelStatus,
  ServerSendingChannel,
} from "../../Types/ServerSending/ServerSendingStatus";
import {
  SCHEDULE_GAP_LOOKAHEAD_IN_DAYS,
  SETUP_HEALTH_CACHE_TTL_IN_MS,
  SetupHealthAnswer,
  SetupHealthBalanceFact,
  SetupHealthCollectorRecordKind,
  SetupHealthCollectorResourceFact,
  SetupHealthConnectionFact,
  SetupHealthDashboardDomainFact,
  SetupHealthDismissal,
  SetupHealthCertificateEndingReason,
  SetupHealthDomainCertificateFact,
  SetupHealthDomainCertificateNoticeFact,
  SetupHealthDomainFact,
  SetupHealthFacts,
  SetupHealthFinding,
  SetupHealthFleetFacts,
  SetupHealthFormDomainFact,
  SetupHealthIngestionKeyFact,
  SetupHealthMonitorFact,
  SetupHealthMonitorWatch,
  SetupHealthOwnersFact,
  SetupHealthProbeFact,
  SetupHealthProjectSenderFact,
  SetupHealthReadable,
  SetupHealthRecord,
  SetupHealthRecordAnswer,
  SetupHealthRecordKind,
  SetupHealthResponderFact,
  SetupHealthResponderReason,
  SetupHealthRunnerFact,
  SetupHealthScheduleFact,
  SetupHealthScheduleReason,
  SetupHealthStatusPageFact,
  SetupHealthSummary,
  SetupHealthWorkspaceFact,
  SetupHealthWorkspaceRuleFact,
  applySetupHealthDismissals,
  getSetupHealthCounts,
  getSetupHealthFactsForReader,
  getSetupHealthFindings,
  getSetupHealthFindingsForRecord,
  getSetupHealthRecordIds,
  hasSetupHealthPrivateEvent,
  redactSetupHealthFindings,
} from "../../Types/SetupHealth/SetupHealth";
import WorkspaceType, {
  getWorkspaceTypeDisplayName,
} from "../../Types/Workspace/WorkspaceType";
import CustomDomainCertificateNoticeUtil, {
  CustomDomainCertificateNotice,
  CustomDomainCertificateNoticeState,
} from "../../Types/CustomDomain/CustomDomainCertificateNotice";

/*
 * SETUP HEALTH (Types/SetupHealth/SetupHealth, #6812): the facts, read once
 * per project, and each person's view of the findings.
 *
 * What it reads does not grow with the number of monitors. The monitors
 * are read in pages; their chains come from WhoIsToldService.resolveProject,
 * which reads the rules, the channels and each policy and person once; the
 * responders come from one Readiness summary; and every other check is one
 * read of its kind for the whole project - the policies, the rules that run
 * them, the schedules they page (resolved in one batch), the status pages,
 * their resources and domains (and where the verified domains' free
 * certificates stand, in one batch: the certificate table and Redis), the
 * owners and members, the chat workspaces and their rules, the activation
 * milestones, the ingestion keys. A project of a thousand monitors costs
 * what a project of ten does, plus a read of the monitors per thousand
 * (SetupHealthService.test measures it).
 *
 * The findings are kept a minute per project, as Readiness and "When this
 * goes down" keep theirs, and two asks at once share one computation. Each
 * person is then handed the findings about records they may read, with the
 * project's dismissals (RecommendationDismissal, RecommendationType.
 * SetupHealth) applied - read on every ask, so a dismissal or a Restore
 * shows at once, for everyone.
 *
 * A PRIVATE RECORD THAT IS NOT THEIRS TO SEE (#9370): an incident or alert a
 * monitor would open, private, that the person could not read once it
 * exists says only that it opens on that monitor's card - nothing of whom
 * it tells, and none of the breaks it would raise (#7213). So it raises no
 * finding of theirs here either: their findings are worked out again from
 * the facts, kept for that, with such records' breaks left out, and none
 * of their owners no Created email reaches (#9371) - the card names none
 * of its owners (getSetupHealthFactsForReader). Somebody who may read every
 * private record, or one in a project with none, is handed the project's
 * findings. A team or an owner rule such an owner finding is about is
 * shown to whoever may read it (readReadable), as a monitor or a policy is.
 */

// What is kept a minute per project.
interface ProjectFindings {
  findings: Array<SetupHealthFinding>;
  monitorCount: number;
  checkedAt: string;
  /*
   * The facts the findings were worked out from, kept only when a monitor
   * would open a private record: a person who may not read it is told
   * them again without it (getFindingsForCaller).
   */
  facts?: SetupHealthFacts | undefined;
}

// How many monitors one read takes.
export const SETUP_HEALTH_MONITOR_PAGE_SIZE: number = 1000;

// The activation milestones that say telemetry arrives (#6830).
export const TELEMETRY_MILESTONES: ReadonlyArray<ActivationMilestone> = [
  ActivationMilestone.FirstLogsReceived,
  ActivationMilestone.FirstTracesReceived,
  ActivationMilestone.FirstMetricsReceived,
  ActivationMilestone.FirstExceptionsReceived,
  ActivationMilestone.FirstProfilesReceived,
];

// An id held as an ObjectID or as text, as text; "" for an empty one.
function idText(id: ObjectID | string | null | undefined): string {
  return id ? id.toString().trim() : "";
}

/*
 * What the daily run found about to stop a domain's free certificate
 * working (#12983, CustomDomainCertificateNotice), as Setup health says it.
 * An uploaded certificate's is said from its expiry instead
 * (uploadedCertificateExpiresAt).
 */
function certificateNoticeOf(
  value: unknown,
): SetupHealthDomainCertificateNoticeFact | null {
  const notice: CustomDomainCertificateNotice | null =
    CustomDomainCertificateNoticeUtil.parse(value);

  const reason: SetupHealthCertificateEndingReason | null =
    notice?.state === CustomDomainCertificateNoticeState.RenewalFailing
      ? SetupHealthCertificateEndingReason.RenewalFailing
      : notice?.state === CustomDomainCertificateNoticeState.CnameRemoved
        ? SetupHealthCertificateEndingReason.CnameRemoved
        : null;

  return notice && reason
    ? {
        reason: reason,
        why: notice.reason,
        stopsWorkingAt: notice.stopsWorkingAt,
      }
    : null;
}

function isoOf(date: Date | string | null | undefined): string | null {
  if (!date) {
    return null;
  }

  const value: Date = date instanceof Date ? date : new Date(date);

  return Number.isNaN(value.getTime()) ? null : value.toISOString();
}

/*
 * Why nobody is on call in a schedule, from its coverage
 * (ScheduleShiftUtil.getCoverageState) over the days ahead, or null when
 * somebody always is. A gap is said only when the engine read every shift
 * of the window: a truncated expansion would show gaps that are not there.
 * A schedule that covers only its layers' active hours is read against
 * them (#12654): in its off hours nobody is meant to be on call, so only a
 * gap inside the hours is said.
 */
export function getScheduleReason(data: {
  coverage: ScheduleCoverageState;
  isTruncated: boolean;
}): { reason: SetupHealthScheduleReason | null; gapStartsAt: string | null } {
  switch (data.coverage.status) {
    case ScheduleCoverageStatus.NoLayers:
      return {
        reason: SetupHealthScheduleReason.NoRotations,
        gapStartsAt: null,
      };
    case ScheduleCoverageStatus.NoUsers:
      return {
        reason: SetupHealthScheduleReason.NobodyInRotations,
        gapStartsAt: null,
      };
    case ScheduleCoverageStatus.UncoveredNow:
      return { reason: SetupHealthScheduleReason.NobodyNow, gapStartsAt: null };
    case ScheduleCoverageStatus.OffHours:
    case ScheduleCoverageStatus.Covered: {
      const gap: { start: Date } | undefined = data.coverage.gaps[0];

      if (!gap || data.isTruncated) {
        return { reason: null, gapStartsAt: null };
      }

      return {
        reason: SetupHealthScheduleReason.GapAhead,
        gapStartsAt: isoOf(gap.start),
      };
    }
  }
}

// The kind of resource each infrastructure monitor watches (#12553).
const WATCHED_KINDS: Readonly<
  Partial<Record<MonitorType, SetupHealthCollectorRecordKind>>
> = {
  [MonitorType.Host]: SetupHealthRecordKind.Host,
  [MonitorType.Kubernetes]: SetupHealthRecordKind.KubernetesCluster,
  [MonitorType.Docker]: SetupHealthRecordKind.DockerHost,
};

/*
 * WHAT A HOST, KUBERNETES OR DOCKER MONITOR WATCHES, a step at a time
 * (#12553): each step's resource, by the id its write bound it to
 * (InfrastructureResourceBinding) and by the value it names it with. A
 * step that names neither watches every resource of its kind, as a fleet
 * monitor does (#11672). Nothing for any other monitor.
 */
export function getMonitorWatches(
  monitor: Pick<Monitor, "monitorType" | "monitorSteps">,
): Array<SetupHealthMonitorWatch> {
  const kind: SetupHealthCollectorRecordKind | undefined = monitor.monitorType
    ? WATCHED_KINDS[monitor.monitorType]
    : undefined;
  const meta: { stepKey: string; identifierField: string } | undefined =
    monitor.monitorType
      ? INFRA_FLEET_STEP_META[monitor.monitorType]
      : undefined;

  if (!kind || !meta) {
    return [];
  }

  const watches: Array<SetupHealthMonitorWatch> = [];

  for (const step of monitor.monitorSteps?.data?.monitorStepsInstanceArray ||
    []) {
    const config: unknown = (
      step?.data as unknown as Record<string, unknown> | undefined
    )?.[meta.stepKey];

    if (!config || typeof config !== "object") {
      continue;
    }

    const identifier: unknown = (config as Record<string, unknown>)[
      meta.identifierField
    ];
    const resourceId: unknown = (config as Record<string, unknown>)[
      "resourceId"
    ];

    watches.push({
      kind: kind,
      resourceId: typeof resourceId === "string" ? resourceId.trim() : "",
      identifier: typeof identifier === "string" ? identifier : "",
    });
  }

  return watches;
}

// A responder as Readiness sees them, as a fact.
export function toResponderFact(user: UserReadiness): SetupHealthResponderFact {
  const firstReason: string = user.reasons[0] || "";

  let reason: SetupHealthResponderReason =
    SetupHealthResponderReason.NoVerifiedMethod;

  if (firstReason === NOT_A_PROJECT_MEMBER_READINESS_REASONS[0]) {
    reason = SetupHealthResponderReason.NotAMember;
  } else if (firstReason === INVITATION_NOT_ACCEPTED_READINESS_REASONS[0]) {
    reason = SetupHealthResponderReason.InvitationNotAccepted;
  } else if (firstReason === ON_CALL_METHODS_UNDELIVERED_READINESS_REASON) {
    // Their methods are verified; the last pages sent to them were not delivered (#12946).
    reason = SetupHealthResponderReason.PagesNotDelivered;
  }

  const fact: SetupHealthResponderFact = {
    userId: idText(user.userId),
    name: user.userName || user.userEmail || "",
    isNotReachable: user.status === ReadinessStatus.NotReachable,
    reason: reason,
  };

  // Readiness's own answer, never worked out again here (#7449).
  if (user.isMissingPhoneMethod === true) {
    fact.isMissingPhoneMethod = true;
  }

  return fact;
}

export default class SetupHealthService {
  private static cache: InMemoryTTLCache<ProjectFindings> =
    new InMemoryTTLCache<ProjectFindings>(10_000);

  // The computations under way, so two asks at once share one.
  private static inFlight: Map<string, Promise<ProjectFindings>> = new Map<
    string,
    Promise<ProjectFindings>
  >();

  public static clearCache(): void {
    this.cache.clear();
    this.inFlight.clear();
  }

  /*
   * THE ANSWER FOR ONE PERSON: the findings about records they may read,
   * with the dismissed ones set apart.
   */
  @CaptureSpan()
  public static async getForCaller(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    // Work it out again now, rather than hand the minute-old answer.
    refresh?: boolean | undefined;
  }): Promise<SetupHealthAnswer> {
    const computed: ProjectFindings = await this.getProjectFindings({
      projectId: data.projectId,
      refresh: data.refresh,
    });

    const findings: Array<SetupHealthFinding> = await this.getFindingsForCaller(
      {
        computed: computed,
        props: data.props,
      },
    );

    const readable: SetupHealthReadable = await this.readReadable({
      projectId: data.projectId,
      props: data.props,
      findings: findings,
    });

    const visible: Array<SetupHealthFinding> = redactSetupHealthFindings(
      findings,
      readable,
    );

    const split: ReturnType<typeof applySetupHealthDismissals> =
      applySetupHealthDismissals(
        visible,
        await this.readDismissals(data.projectId),
      );

    return {
      findings: split.findings,
      dismissed: split.dismissed,
      counts: getSetupHealthCounts(split.findings),
      monitorCount: computed.monitorCount,
      checkedAt: computed.checkedAt,
    };
  }

  // What Home asks for: the counts, as the person's answer has them.
  @CaptureSpan()
  public static async getSummaryForCaller(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<SetupHealthSummary> {
    const answer: SetupHealthAnswer = await this.getForCaller({
      projectId: data.projectId,
      props: data.props,
    });

    return { counts: answer.counts, checkedAt: answer.checkedAt };
  }

  /*
   * ONE RECORD'S OPEN FINDINGS, for the line at the top of its page (#7297):
   * from the same minute-old project findings as the page, cut to the ones
   * about the record (getSetupHealthFindingsForRecord), redacted the same
   * way - only the kinds those findings name are read for what the person
   * may see - and without the dismissed ones.
   */
  @CaptureSpan()
  public static async getForRecord(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    record: Pick<SetupHealthRecord, "kind" | "id">;
    // Work it out again now: after a fix made from the record's page.
    refresh?: boolean | undefined;
  }): Promise<SetupHealthRecordAnswer> {
    const computed: ProjectFindings = await this.getProjectFindings({
      projectId: data.projectId,
      refresh: data.refresh,
    });

    const about: Array<SetupHealthFinding> = getSetupHealthFindingsForRecord(
      await this.getFindingsForCaller({
        computed: computed,
        props: data.props,
      }),
      data.record,
    );

    if (about.length === 0) {
      return { findings: [], checkedAt: computed.checkedAt };
    }

    const readable: SetupHealthReadable = await this.readReadable({
      projectId: data.projectId,
      props: data.props,
      findings: about,
    });

    const visible: Array<SetupHealthFinding> = redactSetupHealthFindings(
      about,
      readable,
    );

    if (visible.length === 0) {
      return { findings: [], checkedAt: computed.checkedAt };
    }

    return {
      findings: applySetupHealthDismissals(
        visible,
        await this.readDismissals(data.projectId),
      ).findings,
      checkedAt: computed.checkedAt,
    };
  }

  /*
   * THE PROJECT'S FINDINGS, as OneUptime reads them, kept a minute.
   * `refresh` works them out again now.
   */
  @CaptureSpan()
  public static async getProjectFindings(data: {
    projectId: ObjectID;
    refresh?: boolean | undefined;
  }): Promise<ProjectFindings> {
    const key: string = data.projectId.toString();

    if (!data.refresh) {
      const cached: ProjectFindings | undefined = this.cache.get(key);

      if (cached) {
        return cached;
      }

      const running: Promise<ProjectFindings> | undefined =
        this.inFlight.get(key);

      if (running) {
        return await running;
      }
    }

    const computing: Promise<ProjectFindings> = this.compute(data.projectId);

    this.inFlight.set(key, computing);

    try {
      const computed: ProjectFindings = await computing;

      this.cache.set(key, computed, SETUP_HEALTH_CACHE_TTL_IN_MS);

      return computed;
    } finally {
      if (this.inFlight.get(key) === computing) {
        this.inFlight.delete(key);
      }
    }
  }

  private static async compute(projectId: ObjectID): Promise<ProjectFindings> {
    const facts: SetupHealthFacts = await this.readFacts(projectId);

    const computed: ProjectFindings = {
      findings: getSetupHealthFindings(facts),
      monitorCount: facts.chains.length,
      checkedAt: facts.now,
    };

    if (hasSetupHealthPrivateEvent(facts)) {
      computed.facts = facts;
    }

    return computed;
  }

  /*
   * THE PROJECT'S FINDINGS AS THIS PERSON'S CARDS SAY THEM (#9370): without
   * what a private record they may not read would raise - read as each
   * monitor's card reads it for them (WhoIsToldService.readHiddenFromCaller)
   * - or the project's own, when nothing is hidden from them.
   */
  private static async getFindingsForCaller(data: {
    computed: ProjectFindings;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<SetupHealthFinding>> {
    const facts: SetupHealthFacts | undefined = data.computed.facts;

    if (!facts) {
      return data.computed.findings;
    }

    const isHidden: (event: WhoIsToldEvent) => boolean =
      await WhoIsToldService.readHiddenFromCaller({
        props: data.props,
        results: facts.chains,
      });

    const told: SetupHealthFacts = getSetupHealthFactsForReader(
      facts,
      isHidden,
    );

    return told === facts
      ? data.computed.findings
      : getSetupHealthFindings(told);
  }

  /*
   * EVERYTHING THE RULES READ, once. A part that cannot be read is left
   * empty and logged: one failing read takes its own checks away, never
   * the whole list.
   */
  @CaptureSpan()
  public static async readFacts(
    projectId: ObjectID,
  ): Promise<SetupHealthFacts> {
    const now: Date = OneUptimeDate.getCurrentDate();

    const monitors: Array<Monitor> = await this.readMonitors(projectId);
    const policies: Array<OnCallDutyPolicy> =
      await this.readPolicies(projectId);

    const readiness: ReadinessSummary | null = await this.attempt(
      "on-call readiness",
      async (): Promise<ReadinessSummary> => {
        return await OnCallReadinessService.getReadinessForProject(projectId);
      },
      null,
    );

    const chainMonitors: Array<Monitor> = monitors.filter(
      (monitor: Monitor): boolean => {
        return (
          !monitor.disableActiveMonitoring &&
          (!monitor.monitorType ||
            MonitorTypeHelper.doesMonitorTypeHaveCriteria(monitor.monitorType))
        );
      },
    );

    const chains: Array<WhoIsToldResult> = await this.attempt(
      "the monitors' chains",
      async (): Promise<Array<WhoIsToldResult>> => {
        return await WhoIsToldService.resolveProject({
          projectId: projectId,
          monitors: chainMonitors,
          readiness: readiness?.users,
        });
      },
      [],
    );

    const project: Project | null = await this.attempt(
      "the project",
      async (): Promise<Project | null> => {
        return await ProjectService.findOneById({
          id: projectId,
          select: {
            smsOrCallCurrentBalanceInUSDCents: true,
            enableAutoRechargeSmsOrCallBalance: true,
            autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD: true,
            productSettings: true,
          },
          props: { isRoot: true },
        });
      },
      null,
    );

    const isActiveProduct: ((product: ProductKey) => boolean) | null =
      await this.readActiveProductChecker(projectId, project);

    const rawStatusPageDomains: Array<SetupHealthDomainFact> =
      await this.attempt(
        "the status page domains",
        async (): Promise<Array<SetupHealthDomainFact>> => {
          return await this.readStatusPageDomainsRaw(projectId);
        },
        [],
      );

    const rawDashboardDomains: Array<SetupHealthDashboardDomainFact> =
      isActiveProduct?.(ProductKey.Dashboards)
        ? await this.attempt(
            "the dashboard domains",
            async (): Promise<Array<SetupHealthDashboardDomainFact>> => {
              return await this.readDashboardDomainsRaw(projectId);
            },
            [],
          )
        : [];

    const rawFormDomains: Array<SetupHealthFormDomainFact> = isActiveProduct?.(
      ProductKey.Forms,
    )
      ? await this.attempt(
          "the form domains",
          async (): Promise<Array<SetupHealthFormDomainFact>> => {
            return await this.readFormDomainsRaw(projectId);
          },
          [],
        )
      : [];

    const {
      statusPageDomains,
      dashboardDomains,
      formDomains,
    }: {
      statusPageDomains: Array<SetupHealthDomainFact>;
      dashboardDomains: Array<SetupHealthDashboardDomainFact>;
      formDomains: Array<SetupHealthFormDomainFact>;
    } = await this.attachCustomDomainCertificates({
      statusPageDomains: rawStatusPageDomains,
      dashboardDomains: rawDashboardDomains,
      formDomains: rawFormDomains,
    });

    return {
      projectId: projectId.toString(),
      now: now.toISOString(),
      chains: chains,
      channels: chains[0]?.channels || null,
      policies: policies.map(
        (policy: OnCallDutyPolicy): { id: string; name: string } => {
          return {
            id: idText(policy.id),
            name: policy.name?.toString() || "",
          };
        },
      ),
      policyIdsRunByRules: await this.attempt(
        "the on-call rules",
        async (): Promise<Array<string>> => {
          return await this.readPolicyIdsRunByRules(projectId);
        },
        // Unknown: no policy is said to be run by nothing.
        policies.map((policy: OnCallDutyPolicy): string => {
          return idText(policy.id);
        }),
      ),
      responders: (readiness?.users || []).map(toResponderFact),
      schedules: await this.attempt(
        "the on-call schedules",
        async (): Promise<Array<SetupHealthScheduleFact>> => {
          return await this.readSchedules({
            projectId: projectId,
            policyIds: policies.map((policy: OnCallDutyPolicy): string => {
              return idText(policy.id);
            }),
            now: now,
          });
        },
        [],
      ),
      balance: this.toBalanceFact(project),
      serverCanSendEmail: await this.readServerCanSendEmail(),
      projectSenders: await this.attempt(
        "the project's own Twilio configs and mail servers",
        async (): Promise<Array<SetupHealthProjectSenderFact>> => {
          return await this.readProjectSenders(projectId);
        },
        [],
      ),
      monitors: monitors.map((monitor: Monitor): SetupHealthMonitorFact => {
        return this.toMonitorFact(monitor);
      }),
      statusPages: await this.attempt(
        "the status pages",
        async (): Promise<Array<SetupHealthStatusPageFact>> => {
          return await this.readStatusPages(projectId);
        },
        [],
      ),
      statusPageDomains: statusPageDomains,
      dashboardDomains: dashboardDomains,
      formDomains: formDomains,
      owners: await this.attempt(
        "the owners",
        async (): Promise<SetupHealthOwnersFact> => {
          return await this.readOwners(projectId);
        },
        null,
      ),
      workspaces: await this.attempt(
        "the chat workspaces",
        async (): Promise<Array<SetupHealthWorkspaceFact>> => {
          return await this.readWorkspaces(projectId);
        },
        [],
      ),
      brokenWorkspaceRules: await this.attempt(
        "the notification rules whose channel refused their posts",
        async (): Promise<Array<SetupHealthWorkspaceRuleFact>> => {
          return await this.readBrokenWorkspaceRules(projectId);
        },
        [],
      ),
      telemetry: await this.attempt(
        "the activation milestones",
        async (): Promise<{ receivesTelemetry: boolean }> => {
          const reached: Array<{ milestone: ActivationMilestone }> =
            await ProjectMilestoneService.getReachedMilestones(projectId);

          return {
            receivesTelemetry: reached.some(
              (item: { milestone: ActivationMilestone }): boolean => {
                return TELEMETRY_MILESTONES.includes(item.milestone);
              },
            ),
          };
        },
        null,
      ),
      ingestionKeys: await this.attempt(
        "the ingestion keys",
        async (): Promise<Array<SetupHealthIngestionKeyFact>> => {
          return await this.readIngestionKeys(projectId);
        },
        [],
      ),
      fleet: await this.readFleet(projectId, isActiveProduct),
    };
  }

  // A read of one part of the facts, which a failure empties, never ends.
  private static async attempt<T>(
    what: string,
    read: () => Promise<T>,
    fallback: T,
  ): Promise<T> {
    try {
      return await read();
    } catch (err) {
      logger.error(
        `Setup health could not read ${what}: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return fallback;
    }
  }

  // Every monitor of the project that is not archived, a page at a time.
  private static async readMonitors(
    projectId: ObjectID,
  ): Promise<Array<Monitor>> {
    const monitors: Array<Monitor> = [];

    for (let skip: number = 0; ; skip += SETUP_HEALTH_MONITOR_PAGE_SIZE) {
      const page: Array<Monitor> = await MonitorService.findBy({
        query: { projectId: projectId },
        select: {
          ...WHO_IS_TOLD_MONITOR_SELECT,
          monitorType: true,
          disableActiveMonitoring: true,
          isArchived: true,
          updatedAt: true,
          isNoProbeEnabledOnThisMonitor: true,
          isAllProbesDisconnectedFromThisMonitor: true,
        },
        sort: { createdAt: SortOrder.Ascending },
        skip: skip,
        limit: SETUP_HEALTH_MONITOR_PAGE_SIZE,
        props: { isRoot: true },
      });

      for (const monitor of page) {
        if (!monitor.isArchived) {
          monitors.push(monitor);
        }
      }

      if (page.length < SETUP_HEALTH_MONITOR_PAGE_SIZE) {
        return monitors;
      }
    }
  }

  private static toMonitorFact(monitor: Monitor): SetupHealthMonitorFact {
    return {
      id: idText(monitor.id),
      name: monitor.name?.toString() || "",
      isCheckedByProbes: monitor.monitorType
        ? MonitorTypeHelper.isProbableMonitor(monitor.monitorType)
        : false,
      isTurnedOff: Boolean(monitor.disableActiveMonitoring),
      updatedAt: isoOf(monitor.updatedAt),
      hasNoProbeOn: Boolean(monitor.isNoProbeEnabledOnThisMonitor),
      areAllProbesDisconnected: Boolean(
        monitor.isAllProbesDisconnectedFromThisMonitor,
      ),
      isTelemetryMonitor: monitor.monitorType
        ? MonitorTypeHelper.isTelemetryMonitor(monitor.monitorType)
        : false,
      watches: getMonitorWatches(monitor),
    };
  }

  // The project's on-call policies that are not archived.
  private static async readPolicies(
    projectId: ObjectID,
  ): Promise<Array<OnCallDutyPolicy>> {
    const policies: Array<OnCallDutyPolicy> =
      await OnCallDutyPolicyService.findBy({
        query: { projectId: projectId },
        select: { _id: true, name: true, isArchived: true },
        sort: { name: SortOrder.Ascending },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    return policies.filter((policy: OnCallDutyPolicy): boolean => {
      return !policy.isArchived && Boolean(idText(policy.id));
    });
  }

  /*
   * The policies an enabled on-call rule of any kind runs: incidents',
   * alerts', and their episodes' - and those an enabled grouping rule runs
   * for each episode it opens (#12124).
   */
  public static async readPolicyIdsRunByRules(
    projectId: ObjectID,
  ): Promise<Array<string>> {
    const query: { projectId: ObjectID; isEnabled: boolean } = {
      projectId: projectId,
      isEnabled: true,
    };
    const select: { _id: true; onCallDutyPolicies: { _id: true } } = {
      _id: true,
      onCallDutyPolicies: { _id: true },
    };

    const [
      incidentRules,
      alertRules,
      incidentEpisodeRules,
      alertEpisodeRules,
      incidentGroupingRules,
      alertGroupingRules,
    ]: [
      Array<IncidentOnCallRule>,
      Array<AlertOnCallRule>,
      Array<IncidentEpisodeOnCallRule>,
      Array<AlertEpisodeOnCallRule>,
      Array<IncidentGroupingRule>,
      Array<AlertGroupingRule>,
    ] = await Promise.all([
      IncidentOnCallRuleService.findBy({
        query: query,
        select: select,
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
      AlertOnCallRuleService.findBy({
        query: query,
        select: select,
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
      IncidentEpisodeOnCallRuleService.findBy({
        query: query,
        select: select,
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
      AlertEpisodeOnCallRuleService.findBy({
        query: query,
        select: select,
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
      IncidentGroupingRuleService.findBy({
        query: query,
        select: select,
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
      AlertGroupingRuleService.findBy({
        query: query,
        select: select,
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
    ]);

    const policyIds: Set<string> = new Set<string>();

    for (const rule of [
      ...incidentRules,
      ...alertRules,
      ...incidentEpisodeRules,
      ...alertEpisodeRules,
      ...incidentGroupingRules,
      ...alertGroupingRules,
    ] as Array<{ onCallDutyPolicies?: Array<OnCallDutyPolicy> }>) {
      for (const policy of rule.onCallDutyPolicies || []) {
        const id: string = idText(policy?.id);

        if (id) {
          policyIds.add(id);
        }
      }
    }

    return Array.from(policyIds);
  }

  /*
   * The schedules the policies' escalation rules page, and who is on call
   * in each over the days ahead - resolved in one batch, as the calendar
   * feeds and the shift reminders resolve them.
   */
  private static async readSchedules(data: {
    projectId: ObjectID;
    policyIds: Array<string>;
    now: Date;
  }): Promise<Array<SetupHealthScheduleFact>> {
    const rows: Array<OnCallDutyPolicyEscalationRuleSchedule> =
      await OnCallDutyPolicyEscalationRuleScheduleService.findBy({
        query: { projectId: data.projectId },
        select: {
          onCallDutyPolicyId: true,
          onCallDutyPolicyScheduleId: true,
          onCallDutyPolicySchedule: { name: true },
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    const policyIds: Set<string> = new Set<string>(data.policyIds);
    const names: Map<string, string> = new Map<string, string>();

    for (const row of rows) {
      const scheduleId: string = idText(row.onCallDutyPolicyScheduleId);

      // A schedule only an archived policy pages pages nobody.
      if (!scheduleId || !policyIds.has(idText(row.onCallDutyPolicyId))) {
        continue;
      }

      names.set(
        scheduleId,
        row.onCallDutyPolicySchedule?.name?.toString() || "",
      );
    }

    if (names.size === 0) {
      return [];
    }

    const windowEnd: Date = OneUptimeDate.addRemoveDurationInDays(
      data.now,
      SCHEDULE_GAP_LOOKAHEAD_IN_DAYS,
    );

    const resolved: Array<ResolvedShiftSegments> =
      await OnCallDutyPolicyScheduleService.getResolvedShiftSegmentsForSchedules(
        {
          scheduleIds: Array.from(names.keys()).map((id: string): ObjectID => {
            return new ObjectID(id);
          }),
          windowStart: data.now,
          windowEnd: windowEnd,
        },
      );

    return resolved.map(
      (schedule: ResolvedShiftSegments): SetupHealthScheduleFact => {
        const shifts: Array<OnCallShift> =
          ScheduleShiftUtil.groupEventsIntoShifts(schedule.segments);

        const coverage: ScheduleCoverageState =
          ScheduleShiftUtil.getCoverageState({
            layerCount: schedule.layerProps.length,
            assignedUserCount: schedule.scheduleUserIds.length,
            shifts: shifts,
            now: data.now,
            windowEnd: windowEnd,
            // Its on-call hours, when it covers only those (#12654).
            onCallHours: ScheduleOnCallHours.getWindowsOfSchedule({
              coversOnlyActiveHours: schedule.schedule.coversOnlyActiveHours,
              layers: schedule.layerProps,
              from: data.now,
              until: OneUptimeDate.addRemoveDurationInDays(
                data.now,
                ON_CALL_HOURS_LOOKAHEAD_DAYS,
              ),
            }),
          });

        const why: {
          reason: SetupHealthScheduleReason | null;
          gapStartsAt: string | null;
        } = getScheduleReason({
          coverage: coverage,
          isTruncated: schedule.truncated,
        });

        return {
          id: schedule.schedule.id,
          name: names.get(schedule.schedule.id) || schedule.schedule.name,
          reason: why.reason,
          gapStartsAt: why.gapStartsAt,
        };
      },
    );
  }

  /*
   * OneUptime Cloud: the balance SMS and calls are paid from, and the
   * project's own threshold for a low one (its auto-recharge threshold,
   * $10 unless changed).
   */
  private static toBalanceFact(
    project: Project | null,
  ): SetupHealthBalanceFact | null {
    if (!IsBillingEnabled || !project) {
      return null;
    }

    return {
      balanceInUSDCents: project.smsOrCallCurrentBalanceInUSDCents || 0,
      isAutoRechargeOn: Boolean(project.enableAutoRechargeSmsOrCallBalance),
      lowBalanceInUSDCents:
        (project.autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD || 10) * 100,
    };
  }

  // Self-hosted: whether the server can send email (ServerSendingStatus).
  private static async readServerCanSendEmail(): Promise<boolean | null> {
    if (IsBillingEnabled) {
      return null;
    }

    try {
      const statuses: Array<ServerChannelStatus> =
        await ServerSendingStatus.getStatuses();

      return canServerSendBy(statuses, ServerSendingChannel.Email);
    } catch (err) {
      logger.debug(
        `Setup health could not read what the server can send: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return null;
    }
  }

  // The status pages that are not archived, and how much each shows.
  private static async readStatusPages(
    projectId: ObjectID,
  ): Promise<Array<SetupHealthStatusPageFact>> {
    const pages: Array<StatusPage> = await StatusPageService.findBy({
      query: { projectId: projectId },
      select: { _id: true, name: true, isArchived: true },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    const live: Array<StatusPage> = pages.filter(
      (page: StatusPage): boolean => {
        return !page.isArchived && Boolean(idText(page.id));
      },
    );

    if (live.length === 0) {
      return [];
    }

    const resources: Array<StatusPageResource> =
      await StatusPageResourceService.findBy({
        query: { projectId: projectId },
        select: { statusPageId: true },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    const counts: Map<string, number> = new Map<string, number>();

    for (const resource of resources) {
      const id: string = idText(resource.statusPageId);
      counts.set(id, (counts.get(id) || 0) + 1);
    }

    return live.map((page: StatusPage): SetupHealthStatusPageFact => {
      return {
        id: idText(page.id),
        name: page.name?.toString() || "",
        resourceCount: counts.get(idText(page.id)) || 0,
      };
    });
  }

  private static async readStatusPageDomainsRaw(
    projectId: ObjectID,
  ): Promise<Array<SetupHealthDomainFact>> {
    const domains: Array<StatusPageDomain> =
      await StatusPageDomainService.findBy({
        query: { projectId: projectId },
        select: {
          _id: true,
          fullDomain: true,
          statusPageId: true,
          statusPage: { name: true },
          isCnameVerified: true,
          isCustomCertificate: true,
          customCertificateExpiresAt: true,
          certificateNotice: true,
          createdAt: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    return domains
      .filter((domain: StatusPageDomain): boolean => {
        return (
          Boolean(idText(domain.id)) && Boolean(idText(domain.statusPageId))
        );
      })
      .map((domain: StatusPageDomain): SetupHealthDomainFact => {
        return {
          id: idText(domain.id),
          fullDomain: domain.fullDomain?.toString() || "",
          statusPageId: idText(domain.statusPageId),
          statusPageName: domain.statusPage?.name?.toString() || "",
          isCnameVerified: Boolean(domain.isCnameVerified),
          createdAt: isoOf(domain.createdAt),
          isCustomCertificate: Boolean(domain.isCustomCertificate),
          uploadedCertificateExpiresAt: isoOf(
            domain.customCertificateExpiresAt,
          ),
          certificateNotice: certificateNoticeOf(domain.certificateNotice),
          certificate: null,
        };
      });
  }

  private static async readDashboardDomainsRaw(
    projectId: ObjectID,
  ): Promise<Array<SetupHealthDashboardDomainFact>> {
    const domains: Array<DashboardDomain> = await DashboardDomainService.findBy(
      {
        query: { projectId: projectId },
        select: {
          _id: true,
          fullDomain: true,
          dashboardId: true,
          dashboard: { name: true },
          isCnameVerified: true,
          isCustomCertificate: true,
          customCertificateExpiresAt: true,
          createdAt: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      },
    );

    return domains
      .filter((domain: DashboardDomain): boolean => {
        return (
          Boolean(idText(domain.id)) && Boolean(idText(domain.dashboardId))
        );
      })
      .map((domain: DashboardDomain): SetupHealthDashboardDomainFact => {
        return {
          id: idText(domain.id),
          fullDomain: domain.fullDomain?.toString() || "",
          dashboardId: idText(domain.dashboardId),
          dashboardName: domain.dashboard?.name?.toString() || "",
          isCnameVerified: Boolean(domain.isCnameVerified),
          createdAt: isoOf(domain.createdAt),
          isCustomCertificate: Boolean(domain.isCustomCertificate),
          uploadedCertificateExpiresAt: isoOf(
            domain.customCertificateExpiresAt,
          ),
          certificate: null,
        };
      });
  }

  private static async readFormDomainsRaw(
    projectId: ObjectID,
  ): Promise<Array<SetupHealthFormDomainFact>> {
    const domains: Array<FormDomain> = await FormDomainService.findBy({
      query: { projectId: projectId },
      select: {
        _id: true,
        fullDomain: true,
        formId: true,
        form: { name: true },
        isCnameVerified: true,
        isCustomCertificate: true,
        customCertificateExpiresAt: true,
        createdAt: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    return domains
      .filter((domain: FormDomain): boolean => {
        return Boolean(idText(domain.id)) && Boolean(idText(domain.formId));
      })
      .map((domain: FormDomain): SetupHealthFormDomainFact => {
        return {
          id: idText(domain.id),
          fullDomain: domain.fullDomain?.toString() || "",
          formId: idText(domain.formId),
          formName: domain.form?.name?.toString() || "",
          isCnameVerified: Boolean(domain.isCnameVerified),
          createdAt: isoOf(domain.createdAt),
          isCustomCertificate: Boolean(domain.isCustomCertificate),
          uploadedCertificateExpiresAt: isoOf(
            domain.customCertificateExpiresAt,
          ),
          certificate: null,
        };
      });
  }

  /*
   * Where the free certificates of every verified custom domain (status pages,
   * dashboards, and forms) stand, as the Custom Domains page's Status column
   * reads them: one batch for every domain (CertificateOrder.getCertificateStates).
   * Not read on an installation that issues no free certificates - its proxy, or
   * an uploaded certificate, serves HTTPS - nor for a domain still waiting for
   * its CNAME record, or served with an uploaded certificate. A read that fails
   * leaves every certificate unread, so no domain is said to have one that failed.
   */
  private static async attachCustomDomainCertificates(data: {
    statusPageDomains: Array<SetupHealthDomainFact>;
    dashboardDomains: Array<SetupHealthDashboardDomainFact>;
    formDomains: Array<SetupHealthFormDomainFact>;
  }): Promise<{
    statusPageDomains: Array<SetupHealthDomainFact>;
    dashboardDomains: Array<SetupHealthDashboardDomainFact>;
    formDomains: Array<SetupHealthFormDomainFact>;
  }> {
    type DomainWithCert = {
      fullDomain: string;
      isCnameVerified: boolean;
      isCustomCertificate?: boolean | undefined;
      certificate?: SetupHealthDomainCertificateFact | null | undefined;
    };

    const needsLookup: (domain: DomainWithCert) => boolean = (
      domain: DomainWithCert,
    ): boolean => {
      return (
        domain.isCnameVerified &&
        !domain.isCustomCertificate &&
        Boolean(domain.fullDomain)
      );
    };

    const allDomains: Array<DomainWithCert> = [
      ...data.statusPageDomains,
      ...data.dashboardDomains,
      ...data.formDomains,
    ];
    const askedDomains: Array<string> = allDomains
      .filter(needsLookup)
      .map((domain: DomainWithCert): string => {
        return domain.fullDomain;
      });

    if (askedDomains.length === 0 || !issuesFreeCustomDomainCertificates()) {
      return data;
    }

    const states: Map<string, CustomDomainCertificateState> | null =
      await this.attempt(
        "the custom domains' certificates",
        async (): Promise<Map<string, CustomDomainCertificateState>> => {
          return await CertificateOrder.getCertificateStates(askedDomains);
        },
        null,
      );

    if (!states) {
      return data;
    }

    const applyStates: <T extends DomainWithCert>(
      domains: Array<T>,
    ) => Array<T> = <T extends DomainWithCert>(domains: Array<T>): Array<T> => {
      return domains.map((domain: T): T => {
        if (!needsLookup(domain)) {
          return domain;
        }

        const state: CustomDomainCertificateState | undefined = states.get(
          CertificateOrder.normalizeDomain(domain.fullDomain),
        );

        const certificate: SetupHealthDomainCertificateFact = {
          expiresAt: isoOf(state?.certificateExpiresAt),
          hasOrderFailed: Boolean(state?.lastOrderError),
        };

        return { ...domain, certificate: certificate };
      });
    };

    return {
      statusPageDomains: applyStates(data.statusPageDomains),
      dashboardDomains: applyStates(data.dashboardDomains),
      formDomains: applyStates(data.formDomains),
    };
  }

  /*
   * The project's ingestion keys: when each was made and last used, and
   * whether it can be used at all. Never its secret.
   */
  private static async readIngestionKeys(
    projectId: ObjectID,
  ): Promise<Array<SetupHealthIngestionKeyFact>> {
    const keys: Array<TelemetryIngestionKey> =
      await TelemetryIngestionKeyService.findBy({
        query: { projectId: projectId },
        select: {
          _id: true,
          name: true,
          createdAt: true,
          lastUsedAt: true,
          isEnabled: true,
          expiresAt: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    return keys
      .filter((key: TelemetryIngestionKey): boolean => {
        return Boolean(idText(key.id));
      })
      .map((key: TelemetryIngestionKey): SetupHealthIngestionKeyFact => {
        return {
          id: idText(key.id),
          name: key.name?.toString() || "",
          createdAt: isoOf(key.createdAt),
          lastUsedAt: isoOf(key.lastUsedAt),
          // A key made before the switch existed reads it empty: it is on.
          isDisabled: key.isEnabled === false,
          expiresAt: isoOf(key.expiresAt),
        };
      });
  }

  /*
   * Which products are enabled on the server, visible in the project, and
   * actually in use, so projects that do not use a product incur zero queries
   * and zero noise.
   */
  private static async readActiveProductChecker(
    projectId: ObjectID,
    project: Project | null,
  ): Promise<((product: ProductKey) => boolean) | null> {
    const usage: ProjectUsage | null = await this.attempt(
      "the project's active products",
      async (): Promise<ProjectUsage> => {
        return await ProjectProductsService.getProjectUsage(projectId);
      },
      null,
    );

    if (!usage) {
      return null;
    }

    const offProducts: Array<ProductKey> = await this.attempt(
      "the server's disabled products",
      async (): Promise<Array<ProductKey>> => {
        return await ServerProducts.getOffProducts();
      },
      [],
    );

    const hiddenProducts: Array<ProductKey> = getHiddenProducts(
      parseProjectProductSettings(project?.productSettings),
    );

    return (product: ProductKey): boolean => {
      return (
        usage[product] === true &&
        !offProducts.includes(product) &&
        !hiddenProducts.includes(product)
      );
    };
  }

  /*
   * Fleet runtimes and connections (#11670): only queried for products that
   * are enabled on the server, visible in the project, and actually in use,
   * so projects that do not use a product incur zero queries and zero noise.
   */
  private static async readFleet(
    projectId: ObjectID,
    isActive: ((product: ProductKey) => boolean) | null,
  ): Promise<SetupHealthFleetFacts> {
    const empty: SetupHealthFleetFacts = {
      serverVersion: AppVersion || null,
      hostCollectorLatestVersion: HOST_COLLECTOR_PINNED_VERSION,
      probes: [],
      runners: [],
      resources: [],
      connections: [],
    };

    if (!isActive) {
      return empty;
    }

    const [
      probes,
      runners,
      hosts,
      kubernetesClusters,
      dockerHosts,
      cloudConnections,
      securityConnections,
      dataBiConnections,
    ]: [
      Array<SetupHealthProbeFact>,
      Array<SetupHealthRunnerFact>,
      Array<SetupHealthCollectorResourceFact>,
      Array<SetupHealthCollectorResourceFact>,
      Array<SetupHealthCollectorResourceFact>,
      Array<SetupHealthConnectionFact>,
      Array<SetupHealthConnectionFact>,
      Array<SetupHealthConnectionFact>,
    ] = await Promise.all([
      isActive(ProductKey.Monitors) || isActive(ProductKey.Network)
        ? this.attempt(
            "the custom probes",
            async (): Promise<Array<SetupHealthProbeFact>> => {
              const rows: Array<Probe> = await ProbeService.findBy({
                query: { projectId: projectId, isGlobalProbe: false },
                select: {
                  _id: true,
                  name: true,
                  connectionStatus: true,
                  reportedVersion: true,
                  lastAlive: true,
                },
                skip: 0,
                limit: LIMIT_PER_PROJECT,
                props: { isRoot: true },
              });

              return rows
                .filter((row: Probe): boolean => {
                  return Boolean(idText(row.id));
                })
                .map((row: Probe): SetupHealthProbeFact => {
                  return {
                    id: idText(row.id),
                    name: row.name?.toString() || "",
                    isDisconnected:
                      row.connectionStatus ===
                      ProbeConnectionStatus.Disconnected,
                    reportedVersion: row.reportedVersion || null,
                    lastAlive: isoOf(row.lastAlive),
                  };
                });
            },
            [],
          )
        : Promise.resolve([]),
      isActive(ProductKey.Runbooks) ||
      isActive(ProductKey.Kubernetes) ||
      isActive(ProductKey.Code)
        ? this.attempt(
            "the project runners",
            async (): Promise<Array<SetupHealthRunnerFact>> => {
              const rows: Array<Runner> = await RunnerService.findBy({
                query: { projectId: projectId, isGlobalRunner: false },
                select: {
                  _id: true,
                  name: true,
                  connectionStatus: true,
                  agentVersion: true,
                },
                skip: 0,
                limit: LIMIT_PER_PROJECT,
                props: { isRoot: true },
              });

              return rows
                .filter((row: Runner): boolean => {
                  return Boolean(idText(row.id));
                })
                .map((row: Runner): SetupHealthRunnerFact => {
                  return {
                    id: idText(row.id),
                    name: row.name?.toString() || "",
                    isDisconnected:
                      row.connectionStatus ===
                      RunnerConnectionStatus.Disconnected,
                    agentVersion: row.agentVersion?.toString() || null,
                  };
                });
            },
            [],
          )
        : Promise.resolve([]),
      isActive(ProductKey.Hosts)
        ? this.attempt(
            "the hosts",
            async (): Promise<Array<SetupHealthCollectorResourceFact>> => {
              const rows: Array<Host> = await HostService.findBy({
                query: { projectId: projectId },
                select: {
                  _id: true,
                  name: true,
                  hostIdentifier: true,
                  otelCollectorStatus: true,
                  agentVersion: true,
                  isArchived: true,
                },
                skip: 0,
                limit: LIMIT_PER_PROJECT,
                props: { isRoot: true },
              });

              return rows
                .filter((row: Host): boolean => {
                  return !row.isArchived && Boolean(idText(row.id));
                })
                .map((row: Host): SetupHealthCollectorResourceFact => {
                  return {
                    id: idText(row.id),
                    name: row.name?.toString() || "",
                    kind: SetupHealthRecordKind.Host,
                    isDisconnected: row.otelCollectorStatus === "disconnected",
                    agentVersion: row.agentVersion || null,
                    identifier: row.hostIdentifier || null,
                  };
                });
            },
            [],
          )
        : Promise.resolve([]),
      isActive(ProductKey.Kubernetes)
        ? this.attempt(
            "the Kubernetes clusters",
            async (): Promise<Array<SetupHealthCollectorResourceFact>> => {
              const rows: Array<KubernetesCluster> =
                await KubernetesClusterService.findBy({
                  query: { projectId: projectId },
                  select: {
                    _id: true,
                    name: true,
                    clusterIdentifier: true,
                    otelCollectorStatus: true,
                    agentVersion: true,
                    isArchived: true,
                  },
                  skip: 0,
                  limit: LIMIT_PER_PROJECT,
                  props: { isRoot: true },
                });

              return rows
                .filter((row: KubernetesCluster): boolean => {
                  return !row.isArchived && Boolean(idText(row.id));
                })
                .map(
                  (
                    row: KubernetesCluster,
                  ): SetupHealthCollectorResourceFact => {
                    return {
                      id: idText(row.id),
                      name: row.name?.toString() || "",
                      kind: SetupHealthRecordKind.KubernetesCluster,
                      isDisconnected:
                        row.otelCollectorStatus === "disconnected",
                      agentVersion: row.agentVersion || null,
                      identifier: row.clusterIdentifier || null,
                    };
                  },
                );
            },
            [],
          )
        : Promise.resolve([]),
      isActive(ProductKey.Docker)
        ? this.attempt(
            "the Docker hosts",
            async (): Promise<Array<SetupHealthCollectorResourceFact>> => {
              const rows: Array<DockerHost> = await DockerHostService.findBy({
                query: { projectId: projectId },
                select: {
                  _id: true,
                  name: true,
                  hostIdentifier: true,
                  otelCollectorStatus: true,
                  agentVersion: true,
                  isArchived: true,
                },
                skip: 0,
                limit: LIMIT_PER_PROJECT,
                props: { isRoot: true },
              });

              return rows
                .filter((row: DockerHost): boolean => {
                  return !row.isArchived && Boolean(idText(row.id));
                })
                .map((row: DockerHost): SetupHealthCollectorResourceFact => {
                  return {
                    id: idText(row.id),
                    name: row.name?.toString() || "",
                    kind: SetupHealthRecordKind.DockerHost,
                    isDisconnected: row.otelCollectorStatus === "disconnected",
                    agentVersion: row.agentVersion || null,
                    identifier: row.hostIdentifier || null,
                  };
                });
            },
            [],
          )
        : Promise.resolve([]),
      isActive(ProductKey.Cloud)
        ? this.attempt(
            "the cloud connections",
            async (): Promise<Array<SetupHealthConnectionFact>> => {
              const rows: Array<CloudConnection> =
                await CloudConnectionService.findBy({
                  query: { projectId: projectId },
                  select: {
                    _id: true,
                    name: true,
                    isEnabled: true,
                    lastError: true,
                  },
                  skip: 0,
                  limit: LIMIT_PER_PROJECT,
                  props: { isRoot: true },
                });

              return rows
                .filter((row: CloudConnection): boolean => {
                  return Boolean(idText(row.id));
                })
                .map((row: CloudConnection): SetupHealthConnectionFact => {
                  return {
                    id: idText(row.id),
                    name: row.name?.toString() || "",
                    kind: SetupHealthRecordKind.CloudConnection,
                    isEnabled: row.isEnabled !== false,
                    lastError: row.lastError?.trim() || null,
                  };
                });
            },
            [],
          )
        : Promise.resolve([]),
      isActive(ProductKey.SecurityEvents)
        ? this.attempt(
            "the security event connections",
            async (): Promise<Array<SetupHealthConnectionFact>> => {
              const rows: Array<SecurityEventConnection> =
                await SecurityEventConnectionService.findBy({
                  query: { projectId: projectId },
                  select: {
                    _id: true,
                    name: true,
                    isEnabled: true,
                    lastError: true,
                  },
                  skip: 0,
                  limit: LIMIT_PER_PROJECT,
                  props: { isRoot: true },
                });

              return rows
                .filter((row: SecurityEventConnection): boolean => {
                  return Boolean(idText(row.id));
                })
                .map(
                  (row: SecurityEventConnection): SetupHealthConnectionFact => {
                    return {
                      id: idText(row.id),
                      name: row.name?.toString() || "",
                      kind: SetupHealthRecordKind.SecurityEventConnection,
                      isEnabled: row.isEnabled !== false,
                      lastError: row.lastError?.trim() || null,
                    };
                  },
                );
            },
            [],
          )
        : Promise.resolve([]),
      isActive(ProductKey.DataObservability)
        ? this.attempt(
            "the data BI connections",
            async (): Promise<Array<SetupHealthConnectionFact>> => {
              const rows: Array<DataBiConnection> =
                await DataBiConnectionService.findBy({
                  query: { projectId: projectId },
                  select: {
                    _id: true,
                    name: true,
                    isEnabled: true,
                    lastSyncError: true,
                  },
                  skip: 0,
                  limit: LIMIT_PER_PROJECT,
                  props: { isRoot: true },
                });

              return rows
                .filter((row: DataBiConnection): boolean => {
                  return Boolean(idText(row.id));
                })
                .map((row: DataBiConnection): SetupHealthConnectionFact => {
                  return {
                    id: idText(row.id),
                    name: row.name?.toString() || "",
                    kind: SetupHealthRecordKind.DataBiConnection,
                    isEnabled: row.isEnabled !== false,
                    lastError: row.lastSyncError?.trim() || null,
                  };
                });
            },
            [],
          )
        : Promise.resolve([]),
    ]);

    return {
      serverVersion: AppVersion || null,
      hostCollectorLatestVersion: HOST_COLLECTOR_PINNED_VERSION,
      probes: probes,
      runners: runners,
      resources: [...hosts, ...kubernetesClusters, ...dockerHosts],
      connections: [
        ...cloudConnections,
        ...securityConnections,
        ...dataBiConnections,
      ],
    };
  }

  /*
   * The project's own Twilio configs and mail servers whose sends fail, as
   * their sending health says (#12937): only those. What the provider said
   * is read with them, and kept to the readers who may read it
   * (readReadable's detailIds).
   */
  private static async readProjectSenders(
    projectId: ObjectID,
  ): Promise<Array<SetupHealthProjectSenderFact>> {
    const senders: Array<SetupHealthProjectSenderFact> = [];

    const twilioConfigs: Array<ProjectCallSMSConfig> =
      await ProjectCallSMSConfigService.findBy({
        query: { projectId: projectId },
        select: { _id: true, name: true, usedFor: true, sendingHealth: true },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    for (const config of twilioConfigs) {
      const health: ProjectSendingHealth = ProjectSendingHealthUtil.readHealth(
        config.sendingHealth,
      );

      const failing: ProjectTwilioFailing | null =
        ProjectSendingHealthUtil.getTwilioFailing(health, config.usedFor);

      const status: ProjectSenderStatus = ProjectSendingHealthUtil.getStatus(
        health,
        TWILIO_CONFIG_SENDING_PARTS,
      );

      if (!failing || !status.failingSince) {
        continue;
      }

      senders.push({
        id: idText(config.id),
        name: config.name?.toString() || "",
        kind: SetupHealthRecordKind.ProjectCallSMSConfig,
        failing: failing,
        failingSince: status.failingSince,
        lastFailure: status.lastFailure,
        errorCode: status.errorCode,
      });
    }

    const smtpConfigs: Array<ProjectSmtpConfig> =
      await ProjectSmtpConfigService.findBy({
        query: { projectId: projectId },
        select: { _id: true, name: true, sendingHealth: true },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    for (const config of smtpConfigs) {
      const status: ProjectSenderStatus = ProjectSendingHealthUtil.getStatus(
        ProjectSendingHealthUtil.readHealth(config.sendingHealth),
        SMTP_CONFIG_SENDING_PARTS,
      );

      if (!status.failingSince) {
        continue;
      }

      senders.push({
        id: idText(config.id),
        name: config.name?.toString() || "",
        kind: SetupHealthRecordKind.ProjectSmtpConfig,
        failing: "",
        failingSince: status.failingSince,
        lastFailure: status.lastFailure,
        errorCode: status.errorCode,
      });
    }

    return senders;
  }

  // How many owners the project has, and how many members who accepted.
  private static async readOwners(
    projectId: ObjectID,
  ): Promise<SetupHealthOwnersFact> {
    const owners: Array<User> = await ProjectService.getOwners(projectId);

    const memberships: Array<TeamMember> = await TeamMemberService.findBy({
      query: { projectId: projectId, hasAcceptedInvitation: true },
      select: { userId: true },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    const members: Set<string> = new Set<string>();

    for (const membership of memberships) {
      const id: string = idText(membership.userId);

      if (id) {
        members.add(id);
      }
    }

    return {
      ownerCount: owners.length,
      memberCount: members.size,
    };
  }

  /*
   * The chat workspaces the project connected, the rules that post to
   * each, and whether its connection stopped taking posts (#12939).
   */
  private static async readWorkspaces(
    projectId: ObjectID,
  ): Promise<Array<SetupHealthWorkspaceFact>> {
    const tokens: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: { projectId: projectId },
        select: {
          _id: true,
          workspaceType: true,
          brokenSince: true,
          brokenReason: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    const connected: Array<WorkspaceType> = [];

    for (const token of tokens) {
      if (token.workspaceType && !connected.includes(token.workspaceType)) {
        connected.push(token.workspaceType);
      }
    }

    if (connected.length === 0) {
      return [];
    }

    const rules: Array<WorkspaceNotificationRule> =
      await WorkspaceNotificationRuleService.findBy({
        query: { projectId: projectId },
        select: { workspaceType: true },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    return connected.map(
      (workspaceType: WorkspaceType): SetupHealthWorkspaceFact => {
        const connections: Array<WorkspaceProjectAuthToken> = tokens.filter(
          (token: WorkspaceProjectAuthToken): boolean => {
            return token.workspaceType === workspaceType;
          },
        );

        // The connection that stopped taking posts, if one did.
        const broken: WorkspaceProjectAuthToken | undefined = connections.find(
          (token: WorkspaceProjectAuthToken): boolean => {
            return Boolean(token.brokenSince);
          },
        );

        const connection: WorkspaceProjectAuthToken | undefined =
          broken || connections[0];

        return {
          workspaceType: workspaceType,
          workspaceName: getWorkspaceTypeDisplayName(workspaceType),
          ruleCount: rules.filter(
            (rule: WorkspaceNotificationRule): boolean => {
              return rule.workspaceType === workspaceType;
            },
          ).length,
          connectionId: idText(connection?.id) || undefined,
          brokenSince: broken?.brokenSince
            ? OneUptimeDate.toString(broken.brokenSince)
            : null,
          brokenReason: broken?.brokenReason || null,
        };
      },
    );
  }

  /*
   * The notification rules whose channel refused their posts (#12939), as
   * the posts wrote them (WorkspaceBrokenState): only those.
   */
  private static async readBrokenWorkspaceRules(
    projectId: ObjectID,
  ): Promise<Array<SetupHealthWorkspaceRuleFact>> {
    const rules: Array<WorkspaceNotificationRule> =
      await WorkspaceNotificationRuleService.findBy({
        query: {
          projectId: projectId,
          brokenSince: QueryHelper.notNull(),
        },
        select: {
          _id: true,
          name: true,
          workspaceType: true,
          brokenSince: true,
          brokenReason: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    const facts: Array<SetupHealthWorkspaceRuleFact> = [];

    for (const rule of rules) {
      if (!rule.id || !rule.brokenSince || !rule.workspaceType) {
        continue;
      }

      facts.push({
        id: idText(rule.id),
        name: rule.name?.toString() || "",
        workspaceType: rule.workspaceType,
        brokenSince: OneUptimeDate.toString(rule.brokenSince),
        brokenReason: rule.brokenReason || null,
      });
    }

    return facts;
  }

  // The project's dismissals of setup health findings.
  public static async readDismissals(
    projectId: ObjectID,
  ): Promise<Array<SetupHealthDismissal>> {
    const rows: Array<RecommendationDismissal> =
      await RecommendationDismissalService.findBy({
        query: {
          projectId: projectId,
          recommendationType: RecommendationType.SetupHealth,
        },
        select: {
          _id: true,
          recommendationId: true,
          resourceType: true,
          resourceId: true,
          dismissalReason: true,
          createdAt: true,
          createdByUser: { name: true, email: true },
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    return rows.map((row: RecommendationDismissal): SetupHealthDismissal => {
      const by: User | undefined = row.createdByUser;

      return {
        id: idText(row.id),
        recommendationId: row.recommendationId || "",
        resourceType: row.resourceType || "",
        resourceId: idText(row.resourceId),
        reason: row.dismissalReason || "",
        dismissedByName: by?.name?.toString() || by?.email?.toString() || "",
        dismissedAt: isoOf(row.createdAt),
      };
    });
  }

  /*
   * WHAT ONE PERSON MAY READ of the records the findings name, asked as
   * they would list them. Somebody who may read none of a kind is refused
   * by the read: that is none readable.
   */
  private static async readReadable(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    findings: Array<SetupHealthFinding>;
  }): Promise<SetupHealthReadable> {
    const readIds: (
      kind: SetupHealthRecordKind,
      read: (ids: Array<ObjectID>) => Promise<Array<{ id?: ObjectID | null }>>,
    ) => Promise<Set<string>> = async (
      kind: SetupHealthRecordKind,
      read: (ids: Array<ObjectID>) => Promise<Array<{ id?: ObjectID | null }>>,
    ): Promise<Set<string>> => {
      const ids: Array<string> = getSetupHealthRecordIds(data.findings, kind);

      if (ids.length === 0) {
        return new Set<string>();
      }

      try {
        const rows: Array<{ id?: ObjectID | null }> = await read(
          ids.map((id: string): ObjectID => {
            return new ObjectID(id);
          }),
        );

        return new Set<string>(
          rows
            .map((row: { id?: ObjectID | null }): string => {
              return idText(row.id);
            })
            .filter((id: string): boolean => {
              return Boolean(id);
            }),
        );
      } catch (err) {
        logger.debug(
          `Setup health: the caller may not read some ${kind} records: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
        return new Set<string>();
      }
    };

    const idsQuery: (ids: Array<ObjectID>) => {
      _id: ReturnType<typeof QueryHelper.any>;
      projectId: ObjectID;
    } = (
      ids: Array<ObjectID>,
    ): { _id: ReturnType<typeof QueryHelper.any>; projectId: ObjectID } => {
      return { _id: QueryHelper.any(ids), projectId: data.projectId };
    };

    return {
      monitorIds: await readIds(
        SetupHealthRecordKind.Monitor,
        async (ids: Array<ObjectID>): Promise<Array<Monitor>> => {
          return await MonitorService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      policyIds: await readIds(
        SetupHealthRecordKind.OnCallDutyPolicy,
        async (ids: Array<ObjectID>): Promise<Array<OnCallDutyPolicy>> => {
          return await OnCallDutyPolicyService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      scheduleIds: await readIds(
        SetupHealthRecordKind.OnCallDutyPolicySchedule,
        async (
          ids: Array<ObjectID>,
        ): Promise<Array<OnCallDutyPolicySchedule>> => {
          return await OnCallDutyPolicyScheduleService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      statusPageIds: await readIds(
        SetupHealthRecordKind.StatusPage,
        async (ids: Array<ObjectID>): Promise<Array<StatusPage>> => {
          return await StatusPageService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      dashboardIds: await readIds(
        SetupHealthRecordKind.Dashboard,
        async (ids: Array<ObjectID>): Promise<Array<Dashboard>> => {
          return await DashboardService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      formIds: await readIds(
        SetupHealthRecordKind.Form,
        async (ids: Array<ObjectID>): Promise<Array<Form>> => {
          return await FormService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      ingestionKeyIds: await readIds(
        SetupHealthRecordKind.TelemetryIngestionKey,
        async (ids: Array<ObjectID>): Promise<Array<TelemetryIngestionKey>> => {
          return await TelemetryIngestionKeyService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      canReadResponders: await this.canReadResponders(data),
      // What an owner no Created email reaches is about (#9371).
      teamIds: await readIds(
        SetupHealthRecordKind.Team,
        async (ids: Array<ObjectID>): Promise<Array<Team>> => {
          return await TeamService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      incidentOwnerRuleIds: await readIds(
        SetupHealthRecordKind.IncidentOwnerRule,
        async (ids: Array<ObjectID>): Promise<Array<IncidentOwnerRule>> => {
          return await IncidentOwnerRuleService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      alertOwnerRuleIds: await readIds(
        SetupHealthRecordKind.AlertOwnerRule,
        async (ids: Array<ObjectID>): Promise<Array<AlertOwnerRule>> => {
          return await AlertOwnerRuleService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      // A project's own Twilio configs and mail servers (#12937).
      projectCallSmsConfigIds: await readIds(
        SetupHealthRecordKind.ProjectCallSMSConfig,
        async (ids: Array<ObjectID>): Promise<Array<ProjectCallSMSConfig>> => {
          return await ProjectCallSMSConfigService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      projectSmtpConfigIds: await readIds(
        SetupHealthRecordKind.ProjectSmtpConfig,
        async (ids: Array<ObjectID>): Promise<Array<ProjectSmtpConfig>> => {
          return await ProjectSmtpConfigService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      // The project's Slack and Microsoft Teams connections and rules (#12939).
      workspaceConnectionIds: await readIds(
        SetupHealthRecordKind.WorkspaceProjectAuthToken,
        async (
          ids: Array<ObjectID>,
        ): Promise<Array<WorkspaceProjectAuthToken>> => {
          return await WorkspaceProjectAuthTokenService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      workspaceNotificationRuleIds: await readIds(
        SetupHealthRecordKind.WorkspaceNotificationRule,
        async (
          ids: Array<ObjectID>,
        ): Promise<Array<WorkspaceNotificationRule>> => {
          return await WorkspaceNotificationRuleService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      /*
       * What Twilio or a mail server said, for whoever may read a config's
       * sending health - its owners and admins: asked for it, anybody else
       * is refused, and reads none. What Slack or Microsoft Teams said of a
       * connection or a rule's channel, for whoever may read why it broke
       * (#12939).
       */
      detailIds: new Set<string>([
        ...(await readIds(
          SetupHealthRecordKind.ProjectCallSMSConfig,
          async (
            ids: Array<ObjectID>,
          ): Promise<Array<ProjectCallSMSConfig>> => {
            return await ProjectCallSMSConfigService.findBy({
              query: idsQuery(ids),
              select: { _id: true, sendingHealth: true },
              skip: 0,
              limit: LIMIT_PER_PROJECT,
              props: data.props,
            });
          },
        )),
        ...(await readIds(
          SetupHealthRecordKind.ProjectSmtpConfig,
          async (ids: Array<ObjectID>): Promise<Array<ProjectSmtpConfig>> => {
            return await ProjectSmtpConfigService.findBy({
              query: idsQuery(ids),
              select: { _id: true, sendingHealth: true },
              skip: 0,
              limit: LIMIT_PER_PROJECT,
              props: data.props,
            });
          },
        )),
        ...(await readIds(
          SetupHealthRecordKind.WorkspaceProjectAuthToken,
          async (
            ids: Array<ObjectID>,
          ): Promise<Array<WorkspaceProjectAuthToken>> => {
            return await WorkspaceProjectAuthTokenService.findBy({
              query: idsQuery(ids),
              select: { _id: true, brokenReason: true },
              skip: 0,
              limit: LIMIT_PER_PROJECT,
              props: data.props,
            });
          },
        )),
        ...(await readIds(
          SetupHealthRecordKind.WorkspaceNotificationRule,
          async (
            ids: Array<ObjectID>,
          ): Promise<Array<WorkspaceNotificationRule>> => {
            return await WorkspaceNotificationRuleService.findBy({
              query: idsQuery(ids),
              select: { _id: true, brokenReason: true },
              skip: 0,
              limit: LIMIT_PER_PROJECT,
              props: data.props,
            });
          },
        )),
      ]),
      probeIds: await readIds(
        SetupHealthRecordKind.Probe,
        async (ids: Array<ObjectID>): Promise<Array<Probe>> => {
          return await ProbeService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      runnerIds: await readIds(
        SetupHealthRecordKind.Runner,
        async (ids: Array<ObjectID>): Promise<Array<Runner>> => {
          return await RunnerService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      hostIds: await readIds(
        SetupHealthRecordKind.Host,
        async (ids: Array<ObjectID>): Promise<Array<Host>> => {
          return await HostService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      kubernetesClusterIds: await readIds(
        SetupHealthRecordKind.KubernetesCluster,
        async (ids: Array<ObjectID>): Promise<Array<KubernetesCluster>> => {
          return await KubernetesClusterService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      dockerHostIds: await readIds(
        SetupHealthRecordKind.DockerHost,
        async (ids: Array<ObjectID>): Promise<Array<DockerHost>> => {
          return await DockerHostService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      cloudConnectionIds: await readIds(
        SetupHealthRecordKind.CloudConnection,
        async (ids: Array<ObjectID>): Promise<Array<CloudConnection>> => {
          return await CloudConnectionService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      securityEventConnectionIds: await readIds(
        SetupHealthRecordKind.SecurityEventConnection,
        async (
          ids: Array<ObjectID>,
        ): Promise<Array<SecurityEventConnection>> => {
          return await SecurityEventConnectionService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
      dataBiConnectionIds: await readIds(
        SetupHealthRecordKind.DataBiConnection,
        async (ids: Array<ObjectID>): Promise<Array<DataBiConnection>> => {
          return await DataBiConnectionService.findBy({
            query: idsQuery(ids),
            select: { _id: true },
            skip: 0,
            limit: LIMIT_PER_PROJECT,
            props: data.props,
          });
        },
      ),
    };
  }

  /*
   * Whether the caller may read the project's on-call policies, as the
   * Readiness page asks: who a policy pages is told only to them. Not asked
   * when no finding names a person.
   */
  private static async canReadResponders(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    findings: Array<SetupHealthFinding>;
  }): Promise<boolean> {
    if (
      getSetupHealthRecordIds(data.findings, SetupHealthRecordKind.User)
        .length === 0
    ) {
      return false;
    }

    try {
      await OnCallDutyPolicyService.findBy({
        query: { projectId: data.projectId },
        select: { _id: true },
        skip: 0,
        limit: 1,
        props: data.props,
      });

      return true;
    } catch {
      return false;
    }
  }
}
