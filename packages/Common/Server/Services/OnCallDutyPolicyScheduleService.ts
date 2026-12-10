import { buildNotificationSms } from "../../Utils/Sms/NotificationSms";
import ProjectReferencesService from "./ProjectReferencesService";
import OnCallDutyPolicyScheduleLayerService from "./OnCallDutyPolicyScheduleLayerService";
import OnCallDutyPolicyScheduleLayerUserService from "./OnCallDutyPolicyScheduleLayerUserService";
import WorkspaceUserGroupService from "./WorkspaceUserGroupService";
import OnCallDutyPolicyUserOverrideService from "./OnCallDutyPolicyUserOverrideService";
import HolidayService from "./HolidayService";
import { HolidayDates } from "../../Types/OnCallDutyPolicy/HolidayCalendar";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import CalendarEvent from "../../Types/Calendar/CalendarEvent";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import OneUptimeDate from "../../Types/Date";
import ObjectID from "../../Types/ObjectID";
import {
  ExpandedLayer,
  ExpandedLayers,
  LayerProps,
} from "../../Types/OnCallDutyPolicy/Layer";
import ScheduleResolution, {
  NextInRotation,
} from "../../Types/OnCallDutyPolicy/ScheduleResolution";
import RestrictionTimes, {
  RestrictionType,
} from "../../Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays from "../../Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "../../Types/OnCallDutyPolicy/WorkingHours";
import ScheduleOnCallHours, {
  OffHoursAt,
} from "../../Types/OnCallDutyPolicy/ScheduleOnCallHours";
import TimezoneAlias from "../../Types/TimezoneAlias";
import ScheduleRoster, {
  ScheduleRosterState,
} from "../../Types/OnCallDutyPolicy/ScheduleRoster";
import Recurring from "../../Types/Events/Recurring";
import EventInterval from "../../Types/Events/EventInterval";
import { JSONObject } from "../../Types/JSON";
import UserOverrideUtil, {
  OverrideEventMeta,
  UserOverrideRecord,
} from "../../Types/OnCallDutyPolicy/UserOverrideUtil";
import OnCallDutyPolicyUserOverride from "../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import QueryHelper from "../Types/Database/QueryHelper";
import OnCallDutyPolicyScheduleLayer from "../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "../../Models/DatabaseModels/User";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import OnCallDutyPolicySchedule from "../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyEscalationRuleSchedule from "../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyEscalationRuleScheduleService from "./OnCallDutyPolicyEscalationRuleScheduleService";
import Dictionary from "../../Types/Dictionary";
import { EmailEnvelope } from "../../Types/Email/EmailMessage";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import UserService, { UserTimeReader } from "./UserService";
import OnCallDutyPolicyService from "./OnCallDutyPolicyService";
import { SMSMessage } from "../../Types/SMS/SMS";
import { CallRequestMessage } from "../../Types/Call/CallRequest";
import UserNotificationSettingService from "./UserNotificationSettingService";
import NotificationSettingEventType from "../../Types/NotificationSetting/NotificationSettingEventType";
import BadDataException from "../../Types/Exception/BadDataException";
import Timezone from "../../Types/Timezone";
import logger, { LogAttributes } from "../Utils/Logger";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import OnCallDutyPolicyTimeLogService from "./OnCallDutyPolicyTimeLogService";
import OnCallDutyPolicyScheduleLabelRuleEngineService from "./OnCallDutyPolicyScheduleLabelRuleEngineService";
import OnCallDutyPolicyScheduleOwnerRuleEngineService from "./OnCallDutyPolicyScheduleOwnerRuleEngineService";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import PushNotificationMessage from "../../Types/PushNotification/PushNotificationMessage";
import PushNotificationUtil from "../Utils/PushNotificationUtil";
import { createWhatsAppMessageFromTemplate } from "../Utils/WhatsAppTemplateUtil";
import { WhatsAppMessagePayload } from "../../Types/WhatsApp/WhatsAppMessage";
import { MaterializedShiftPolicy } from "../../Types/OnCallDutyPolicy/MaterializedShift";
import OnCallCalendarFeedUtil from "../../Types/OnCallDutyPolicy/OnCallCalendarFeedUtil";
import URL from "../../Types/API/URL";
import DatabaseConfig from "../DatabaseConfig";
import OnCallCalendarFeedCache from "../Infrastructure/OnCallCalendarFeedCache";
import OnCallShiftChangeListeners, {
  OnCallShiftChangeEvent,
  OnCallShiftChangeReason,
} from "../Utils/OnCall/OnCallShiftChangeListeners";
import OnCallHandoffPosts, {
  OnCallHandoff,
} from "../Utils/OnCall/OnCallHandoffPosts";
import OnCallHandoffPolicies, {
  OnCallHandoffPolicy,
  OnCallHandoffRuleVars,
} from "../Utils/OnCall/OnCallHandoffPolicies";
import EscalationRuleReach, {
  HandoffReach,
} from "../Utils/OnCall/EscalationRuleReach";
import { EventLoopBudget } from "../Utils/EventLoop";
import CreateBy from "../Types/Database/CreateBy";
import UpdateBy from "../Types/Database/UpdateBy";
import UniqueNameInProject, {
  UniqueNameRules,
} from "../Utils/Database/UniqueNameInProject";
import {
  ON_CALL_SCHEDULE_NAME_TAKEN_REFUSAL,
  ON_CALL_SCHEDULES_RENAMED_TOGETHER_REFUSAL,
} from "../../Types/Database/UniqueName";
import CreatePermission from "../Types/Database/Permissions/CreatePermission";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import TeamMember from "../../Models/DatabaseModels/TeamMember";
import TeamMemberService from "./TeamMemberService";
import {
  readScheduleFirstLayer,
  ScheduleFirstLayer,
} from "../../Types/OnCallDutyPolicy/ScheduleFirstLayer";
import {
  buildNewScheduleLayer,
  getLayerName,
} from "../../Types/OnCallDutyPolicy/ScheduleLayerDefaults";
import WorkspaceUserGroupSync from "../Utils/Workspace/UserGroups/WorkspaceUserGroupSync";
import ScheduleLayersSnapshot, {
  ScheduleLayersSnapshotEntry,
} from "../Utils/OnCall/ScheduleLayersSnapshot";

/*
 * A schedule's layers and the people in them, as who is on call is worked
 * out from them (getScheduleLayerProps): read in one snapshot.
 */
export interface ScheduleLayerProps {
  // Highest priority first, each with its people in turn order.
  layerProps: Array<LayerProps>;
  projectId: ObjectID | null;
  // Everybody in a layer, once each, in layer order.
  scheduleUserIds: Array<ObjectID>;
  /*
   * Whether the schedule is meant to have somebody on call only in its
   * layers' active hours (#12654), read with them. Absent or false: around
   * the clock.
   */
  coversOnlyActiveHours?: boolean | undefined;
}

/*
 * The reads of schedules' layers that calls working out who is paged at one
 * go share, by schedule id (lower case): each schedule's layers are read
 * once, and every call handed the same reads works from that one read. A
 * level of a run paging a schedule's on-call person and the next in its
 * rotation, or a roster refresh working out who is on call and since when,
 * then never works out one from the layers as they were and the other from
 * the layers as a save left them (#9316). Made new for each go: a read is
 * kept as long as the map is.
 */
export type ScheduleLayerReads = Map<string, Promise<ScheduleLayerProps>>;

/*
 * Who is on call in a schedule now and next, since and until when, as its
 * roster stores and states them (getCurrrentUserIdAndHandoffTimeInSchedule,
 * ScheduleRoster): from the shifts the schedule timeline shows.
 */
export interface ScheduleRosterInformation {
  currentUserId: ObjectID | null;
  // When the shift on call began, and when it ends.
  rosterStartAt: Date | null;
  handOffTimeAt: Date | null;
  nextUserId: ObjectID | null;
  nextRosterStartAt: Date | null;
  nextHandOffTimeAt: Date | null;
  /*
   * The rotation turn of the shift on call, and of the next one
   * (ScheduleRoster.RosterShift.turnKey): how a turn of active hours is
   * told once (#11270). Left out, as by callers from before them: none.
   */
  currentTurnKey?: string | null | undefined;
  nextTurnKey?: string | null | undefined;
  /*
   * When the turn of the shift on call, and of the next, ends, when more of
   * its windows follow that shift; null when that shift is its last.
   */
  currentTurnEndsAt?: Date | null | undefined;
  nextTurnEndsAt?: Date | null | undefined;
  /*
   * Nobody on call because the schedule is in its off hours (#12654): when
   * its on-call hours begin. Null when somebody is on call, when it covers
   * around the clock, and when nobody is on call inside its hours - a gap.
   */
  offHoursUntil?: Date | null | undefined;
}

/*
 * What a roster refresh knows of the turn of active hours it moved in
 * (ScheduleRoster, #11270), for the hand-off it tells:
 *
 *   - isResuming: the person on call now is resuming the turn they were on
 *     call for before its last window closed, nobody on call since - they
 *     are not told "You are now on-call" again;
 *   - isPausing: whoever was on call is only between two windows of their
 *     turn, the next shift theirs again - they are not told "You are no
 *     longer on-call";
 *   - when the turn of the shift on call, and of the next, ends, when more
 *     of its windows follow that shift: the emails say so.
 *
 * Their on-call time logs start and end with every window all the same.
 */
export interface OnCallHandoffTurn {
  isResuming: boolean;
  isPausing: boolean;
  currentTurnEndsAt: Date | null;
  nextTurnEndsAt: Date | null;
}

/*
 * Who is on call in a schedule at a moment (getCurrentOnCallInSchedule).
 */
export interface CurrentOnCallInSchedule {
  // Who a page goes to, with any override applied.
  userId: ObjectID;
  /*
   * While an override is in force, the layer user it covers - whom the
   * rotation names. Null when nobody is covered.
   */
  coveredUserId: ObjectID | null;
  /*
   * True when the person covering has the turn because the layer user is
   * skipped (away with nobody named to cover) and the rotation picked the
   * next person who is not away. False for a named cover, or nobody covered.
   */
  isSkip?: boolean;
  // While somebody is covered: when the time away of the person covered ends.
  coveredUntil?: Date | null;
}

/*
 * Who is on call in a schedule, and who is next in their rotation
 * (getNextInRotationInSchedule): what an escalation rule's "Next in
 * rotation" of the schedule pages.
 */
export interface NextInRotationInSchedule {
  // Who is on call now: the person the next one comes after.
  onCallUserId: ObjectID;
  // The next person in the same rotation who is not away; null for nobody.
  nextUserId: ObjectID | null;
  // The rotation (layer) they were found in, by its name, when it has one.
  layerName: string | null;
}

/*
 * ---------------------------------------------------------------------------
 * Resolver contracts (on-call calendar feeds / reminders / my-shifts)
 * ---------------------------------------------------------------------------
 */

// The schedule columns a resolved window carries along for its consumers.
export interface ResolvedScheduleInfo {
  id: string;
  name: string;
  // IANA zone; absent for legacy schedules (engine ran in the server's zone).
  timezone?: string;
  projectId: string;
  shiftConfigVersion: number;
  /*
   * Whether the schedule covers only its layers' active hours (#12654):
   * nobody on call outside them is off hours, not a coverage gap. Absent:
   * around the clock.
   */
  coversOnlyActiveHours?: boolean;
}

/*
 * Resolution of the same base events in ONE escalation policy's context.
 * Only produced when the schedule is attached to two or more distinct policies
 * and a policy-scoped override for a schedule member overlaps the window — the
 * situation in which paging (which always resolves with the escalating policy)
 * and the policy-agnostic roster can name different people.
 */
export interface ResolvedPolicyVariant {
  policyId: string;
  policyName: string;
  segments: Array<CalendarEvent>;
}

export interface ResolvedShiftSegments {
  schedule: ResolvedScheduleInfo;
  /*
   * Resolved coverage segments (CalendarEvent.title = user id) that OVERLAP
   * [windowStart, windowEnd). Deliberately unclipped: a segment that started
   * before the window keeps its true start, because that start is the
   * calendar event's identity.
   */
  segments: Array<CalendarEvent>;
  policyVariants: Array<ResolvedPolicyVariant>;
  // Distinct (policy, rule) attachments, ordered by policy then rule order.
  attachedPolicies: Array<MaterializedShiftPolicy>;
  // The layers as fed to the engine (for the coverage envelope).
  layerProps: Array<LayerProps>;
  // Distinct user ids across all layers, in layer order.
  scheduleUserIds: Array<string>;
  /*
   * Every override that took part in the resolution (global ones plus, in a
   * policy context, that policy's), so a consumer can map a segment's
   * override meta back to its policy scope.
   */
  overrides: Array<UserOverrideRecord>;
  /*
   * max(updatedAt) over layers, layer users, participating overrides and
   * policy attachments. The schedule row is EXCLUDED on purpose: its
   * updatedAt moves on every roster refresh, which would make every feed
   * fetch look like a change.
   */
  lastModifiedAt: Date;
  // True when the engine hit its iteration cap; segments may be incomplete.
  truncated: boolean;
}

export interface ResolveShiftSegmentsOptions {
  scheduleId: ObjectID;
  windowStart: Date;
  windowEnd: Date;
  maxSimulationIterations?: number | undefined;
}

export interface ResolveShiftSegmentsForSchedulesOptions {
  scheduleIds: Array<ObjectID>;
  windowStart: Date;
  windowEnd: Date;
  maxSimulationIterations?: number | undefined;
}

/*
 * What a CRUD hook reports when an edit may have changed who is on call and
 * when. See propagateShiftConfigChange.
 */
export interface ShiftConfigChange {
  scheduleIds: Array<ObjectID>;
  projectId?: ObjectID | null | undefined;
  // Users named directly by the change (added/removed/overridden/substitute).
  userIds?: Array<ObjectID> | undefined;
  reason: OnCallShiftChangeReason;
  // The schedule rows are gone (delete) — nothing to bump.
  skipVersionBump?: boolean | undefined;
}

// Rows loaded once for a batch of schedules, grouped per schedule.
interface ScheduleResolutionInputs {
  schedule: OnCallDutyPolicySchedule;
  layers: Array<OnCallDutyPolicyScheduleLayer>;
  layerUsers: Array<OnCallDutyPolicyScheduleLayerUser>;
  attachments: Array<OnCallDutyPolicyEscalationRuleSchedule>;
  // The holidays of the calendars its layers are off on, by calendar id (#12639).
  holidays: Map<string, Array<HolidayDates>>;
}

// A schedule moved from one time zone to another (onBeforeUpdate).
export interface ScheduleTimezoneMove {
  scheduleId: ObjectID;
  projectId: ObjectID | null;
  fromTimezone: string;
  toTimezone: string;
}

export class Service extends ProjectReferencesService<OnCallDutyPolicySchedule> {
  public constructor() {
    super(OnCallDutyPolicySchedule);
  }

  /*
   * WHO TAKES TURNS.
   *
   * A schedule created with people in its misc data (the create form's "Who
   * takes turns?", or an API caller) gets its first layer straight away:
   * "Layer 1", on call from now, handing off once per rotation (a week
   * unless the form picked another), around the clock, with those people
   * taking turns in the order they were picked - what pressing Add Layer and
   * adding them one by one on the Layers page would have made. With nobody
   * picked, nothing changes: the schedule is created without layers, as it
   * always was.
   *
   * The layer and its people are created as the caller, with the same
   * checks, roster refresh and notifications as adding them by hand, once
   * the schedule exists.
   *
   * What can be checked before anything is saved is checked first: the
   * picks' shape, whether the caller may add layers and people to them, and
   * whether every person is a member of this project. A refused pick refuses
   * the create, so nobody gets a schedule that covers nobody when they asked
   * for people to take turns. What fails after the schedule is saved is
   * logged, and the schedule is kept: its Layers page shows what is missing.
   */
  @CaptureSpan()
  public override async create(
    createBy: CreateBy<OnCallDutyPolicySchedule>,
  ): Promise<OnCallDutyPolicySchedule> {
    const firstLayer: ScheduleFirstLayer | null = createBy.props.ignoreHooks
      ? null
      : readScheduleFirstLayer(createBy.miscDataProps);

    if (firstLayer) {
      await this.checkFirstLayerCanBeAdded({
        firstLayer: firstLayer,
        projectId: createBy.props.tenantId || createBy.data.projectId,
        props: createBy.props,
      });
    }

    const createdSchedule: OnCallDutyPolicySchedule = await super.create(
      createBy,
    );

    if (firstLayer) {
      await this.addFirstLayer({
        schedule: createdSchedule,
        firstLayer: firstLayer,
        props: createBy.props,
      });
    }

    return createdSchedule;
  }

  /*
   * Refuses a first layer that could not be added, before the schedule is
   * saved. Throws; returns nothing.
   */
  @CaptureSpan()
  public async checkFirstLayerCanBeAdded(data: {
    firstLayer: ScheduleFirstLayer;
    projectId: ObjectID | undefined | null;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    if (!data.projectId) {
      throw new BadDataException(
        "A project is required to add people to a new on-call schedule.",
      );
    }

    const projectId: ObjectID = new ObjectID(data.projectId.toString());

    /*
     * The caller adds the layer and its people themselves, so they need the
     * permissions adding them by hand needs - checked now, on rows written
     * as they will be, so a refusal saves nothing. Root and master admin
     * callers pass through the check itself. Any schedule id checks the same
     * column permissions; the real one is not known yet.
     */
    const placeholderId: ObjectID = ObjectID.getZeroObjectID();

    const layer: OnCallDutyPolicyScheduleLayer = buildNewScheduleLayer({
      onCallDutyPolicyScheduleId: placeholderId,
      projectId: projectId,
      name: getLayerName(1),
      order: 1,
      rotation: data.firstLayer.rotation,
    });

    CreatePermission.checkCreatePermissions(
      OnCallDutyPolicyScheduleLayer,
      layer,
      data.props,
    );

    const layerUser: OnCallDutyPolicyScheduleLayerUser =
      new OnCallDutyPolicyScheduleLayerUser();
    layerUser.projectId = projectId;
    layerUser.onCallDutyPolicyScheduleId = placeholderId;
    layerUser.onCallDutyPolicyScheduleLayerId = placeholderId;
    layerUser.userId = placeholderId;
    layerUser.order = 1;

    CreatePermission.checkCreatePermissions(
      OnCallDutyPolicyScheduleLayerUser,
      layerUser,
      data.props,
    );

    await this.checkFirstLayerUsersAreMembers({
      userIds: data.firstLayer.userIds,
      projectId: projectId,
    });
  }

  /*
   * People who are members of this project (a TeamMember row of it, the
   * list the people picker offers). Anyone else - a stranger, someone of
   * another project - refuses the create rather than be put on call here.
   */
  private async checkFirstLayerUsersAreMembers(data: {
    userIds: Array<string>;
    projectId: ObjectID;
  }): Promise<void> {
    const memberships: Array<TeamMember> = await TeamMemberService.findBy({
      query: {
        userId: QueryHelper.any(data.userIds),
        projectId: data.projectId,
      },
      select: {
        userId: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const members: Set<string> = new Set<string>(
      memberships
        .map((membership: TeamMember): string => {
          return membership.userId?.toString().toLowerCase() || "";
        })
        .filter(Boolean),
    );

    const strangers: Array<string> = data.userIds.filter(
      (userId: string): boolean => {
        return !members.has(userId);
      },
    );

    if (strangers.length > 0) {
      throw new BadDataException(
        "Some of the people picked to take turns are not members of this project.",
      );
    }
  }

  /*
   * Adds the first layer of a schedule just created, with the people who
   * take turns in it, in order. Never throws: the schedule is saved already.
   * A person who cannot be added is logged and skipped, so the others still
   * take their turns.
   */
  @CaptureSpan()
  public async addFirstLayer(data: {
    schedule: OnCallDutyPolicySchedule;
    firstLayer: ScheduleFirstLayer;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    const scheduleId: ObjectID | null | undefined = data.schedule.id;
    const projectId: ObjectID | undefined = data.schedule.projectId;

    const logAttributes: LogAttributes = {
      projectId: projectId?.toString(),
      onCallDutyPolicyScheduleId: scheduleId?.toString(),
    } as LogAttributes;

    let layerId: ObjectID;

    try {
      if (!scheduleId || !projectId) {
        throw new BadDataException(
          "The new on-call schedule has no id or project.",
        );
      }

      /*
       * No order: the layer service puts it first, as the schedule has no
       * layers yet.
       */
      const createdLayer: OnCallDutyPolicyScheduleLayer =
        await OnCallDutyPolicyScheduleLayerService.create({
          data: buildNewScheduleLayer({
            onCallDutyPolicyScheduleId: new ObjectID(scheduleId.toString()),
            projectId: new ObjectID(projectId.toString()),
            name: getLayerName(1),
            rotation: data.firstLayer.rotation,
            timezone: data.schedule.timezone?.toString() || undefined,
          }),
          props: data.props,
        });

      if (!createdLayer.id) {
        throw new BadDataException("The new layer has no id.");
      }

      layerId = new ObjectID(createdLayer.id.toString());
    } catch (error) {
      logger.error(
        `Error adding the first layer of a new on-call schedule in OnCallDutyPolicyScheduleService.addFirstLayer: ${error}`,
        logAttributes,
      );
      return;
    }

    /*
     * One at a time, in the order they take turns: with no order given, the
     * layer user service puts each one last, so the order of these creates
     * is the order of the rotation.
     */
    for (const userId of data.firstLayer.userIds) {
      try {
        const layerUser: OnCallDutyPolicyScheduleLayerUser =
          new OnCallDutyPolicyScheduleLayerUser();
        layerUser.projectId = new ObjectID(projectId.toString());
        layerUser.onCallDutyPolicyScheduleId = new ObjectID(
          scheduleId.toString(),
        );
        layerUser.onCallDutyPolicyScheduleLayerId = layerId;
        layerUser.userId = new ObjectID(userId);

        await OnCallDutyPolicyScheduleLayerUserService.create({
          data: layerUser,
          props: data.props,
        });
      } catch (error) {
        logger.error(
          `Error adding a person to the first layer of a new on-call schedule in OnCallDutyPolicyScheduleService.addFirstLayer: ${error}`,
          {
            ...logAttributes,
            onCallDutyPolicyScheduleLayerId: layerId.toString(),
            userId: userId,
          } as LogAttributes,
        );
      }
    }
  }

  /*
   * A SCHEDULE'S NAME IS ONE SCHEDULE'S IN ITS PROJECT (#9742), as a team's
   * is (#9674): a schedule is picked by its name alone - an escalation
   * rule's schedules, Readiness, the Schedule Timeline, the Slack and
   * Microsoft Teams commands - so two schedules called "Primary" could not
   * be told apart in any of them. Compared as it reads, whatever its case or
   * spacing (Types/Database/UniqueName).
   *
   * Asked of a person's or an API key's create and rename - the Dashboard,
   * Duplicate, the API, Terraform, a workflow, an import - once they may
   * make it (UniqueNameInProject). OneUptime's own writes are trusted.
   * Schedules that already share a name keep it, can still be edited, and
   * are marked on the list so they can be renamed apart.
   */
  private getUniqueNameRules(): UniqueNameRules<OnCallDutyPolicySchedule> {
    return {
      service: this,
      takenRefusal: ON_CALL_SCHEDULE_NAME_TAKEN_REFUSAL,
      renamedTogetherRefusal: ON_CALL_SCHEDULES_RENAMED_TOGETHER_REFUSAL,
    };
  }

  @CaptureSpan()
  protected override async onBeforeCreateUniqueCheck(
    createBy: CreateBy<OnCallDutyPolicySchedule>,
  ): Promise<void> {
    await UniqueNameInProject.refuseCreateClash({
      rules: this.getUniqueNameRules(),
      createBy: createBy,
    });
  }

  @CaptureSpan()
  protected override async onBeforeUpdateUniqueCheck(
    updateBy: UpdateBy<OnCallDutyPolicySchedule>,
  ): Promise<void> {
    await UniqueNameInProject.refuseRenameClash({
      rules: this.getUniqueNameRules(),
      updateBy: updateBy,
    });
  }

  /*
   * A NEW TIME ZONE KEEPS EVERY TIME ON THE CLOCK (#11455).
   *
   * A layer's times are moments: its rotation start, its first hand-off,
   * and the windows of its active hours. The engine reads each one on the
   * clock of the schedule's time zone, so a new zone read them as other
   * hours - a 09:00 hand-off in Europe/Warsaw became a 03:00 one in
   * America/New_York - and a window near midnight as another day than it
   * names: a Monday 01:00 window became a Sunday 19:00 one, while the
   * Dashboard still showed it under Monday. The Dashboard says the opposite
   * ("Changing it keeps each time as it reads, in the new timezone: a 09:00
   * hand-off stays at 09:00"), and an on-call rule's working hours already
   * do so when their zone changes (WorkingHours.moveToTimezone).
   *
   * So a schedule moved from one zone to another has every time of its
   * layers moved with it, once the move is saved: each reads the same date,
   * day of the week and time of day in the new zone as it did in the old
   * one (WeeklyWindowDays.moveMomentToTimezone, moveWindowsToTimezone), and
   * a window keeps the days it names. A schedule given a zone for the first
   * time, or none any more, keeps its moments: they were set in the zone of
   * whoever set them, and read in the server's, so no one zone held them.
   *
   * The schedules the update moves are read here, as the rows it writes,
   * with the zone each is in now.
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<OnCallDutyPolicySchedule>,
  ): Promise<OnUpdate<OnCallDutyPolicySchedule>> {
    // The project's reference checks first, as every service's update runs them.
    await super.onBeforeUpdate(updateBy);

    const onUpdate: OnUpdate<OnCallDutyPolicySchedule> = {
      updateBy: updateBy,
      carryForward: null,
    };

    const written: unknown = (
      onUpdate.updateBy.data as unknown as Record<string, unknown>
    )["timezone"];

    if (written === undefined) {
      return onUpdate;
    }

    const toTimezone: string | null =
      typeof written === "string" && written.trim() ? written.trim() : null;

    if (!toTimezone || !WorkingHours.isKnownTimezone(toTimezone)) {
      return onUpdate;
    }

    const schedules: Array<OnCallDutyPolicySchedule> =
      await this.findRowsAndHoldUpdateToThem(onUpdate.updateBy, {
        _id: true,
        projectId: true,
        timezone: true,
      });

    const moves: Array<ScheduleTimezoneMove> = [];

    for (const schedule of schedules) {
      const fromTimezone: string | null =
        schedule.timezone?.toString().trim() || null;

      if (
        !schedule.id ||
        !fromTimezone ||
        !WorkingHours.isKnownTimezone(fromTimezone) ||
        TimezoneAlias.getCanonicalTimezone(fromTimezone) ===
          TimezoneAlias.getCanonicalTimezone(toTimezone)
      ) {
        continue;
      }

      moves.push({
        scheduleId: schedule.id,
        projectId: schedule.projectId || null,
        fromTimezone: fromTimezone,
        toTimezone: toTimezone,
      });
    }

    return {
      updateBy: onUpdate.updateBy,
      carryForward: {
        ...(onUpdate.carryForward || {}),
        timezoneMoves: moves,
      },
    };
  }

  /*
   * Every layer of a schedule moved to its new zone's clock
   * (onBeforeUpdate). Written as OneUptime, hook-free: the move is the
   * schedule's change, made once its zone is saved, and who is on call is
   * worked out for the whole schedule after it (onUpdateSuccess).
   */
  public async moveLayersToTimezone(move: ScheduleTimezoneMove): Promise<void> {
    const layers: Array<OnCallDutyPolicyScheduleLayer> =
      await OnCallDutyPolicyScheduleLayerService.findBy({
        query: {
          onCallDutyPolicyScheduleId: move.scheduleId,
        },
        select: {
          _id: true,
          startsAt: true,
          handOffTime: true,
          restrictionTimes: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const layer of layers) {
      if (!layer.id) {
        continue;
      }

      const data: Record<string, unknown> = {};

      if (layer.startsAt) {
        data["startsAt"] = WeeklyWindowDays.moveMomentToTimezone(
          OneUptimeDate.fromString(layer.startsAt),
          move.fromTimezone,
          move.toTimezone,
        );
      }

      if (layer.handOffTime) {
        data["handOffTime"] = WeeklyWindowDays.moveMomentToTimezone(
          OneUptimeDate.fromString(layer.handOffTime),
          move.fromTimezone,
          move.toTimezone,
        );
      }

      if (layer.restrictionTimes) {
        try {
          data["restrictionTimes"] = WeeklyWindowDays.moveWindowsToTimezone(
            RestrictionTimes.fromJSON(
              layer.restrictionTimes as RestrictionTimes | JSONObject,
            ),
            move.fromTimezone,
            move.toTimezone,
          );
        } catch (err) {
          // A restriction nothing reads: kept as it is.
          logger.error(err);
        }
      }

      if (Object.keys(data).length === 0) {
        continue;
      }

      await OnCallDutyPolicyScheduleLayerService.updateOneById({
        id: layer.id,
        data: data as never,
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });
    }
  }

  /*
   * The schedules an update moved to another zone (onBeforeUpdate), once it
   * is saved: their layers moved to the new zone's clock, and who is on
   * call worked out again, as after a layer edit. Best effort, each schedule
   * on its own: the zone is saved already, and a schedule whose layers
   * could not be moved now reads them as moments, as before this.
   */
  private async keepLayersOnTheClock(data: {
    moves: Array<ScheduleTimezoneMove>;
    updatedItemIds: Array<ObjectID>;
  }): Promise<void> {
    const updated: Set<string> = new Set<string>(
      data.updatedItemIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    for (const move of data.moves) {
      if (!updated.has(move.scheduleId.toString())) {
        continue;
      }

      try {
        await this.moveLayersToTimezone(move);
      } catch (err) {
        logger.error(
          `Could not move the layers of schedule ${move.scheduleId.toString()} from ${move.fromTimezone} to ${move.toTimezone}.`,
          {
            projectId: move.projectId?.toString(),
            onCallDutyPolicyScheduleId: move.scheduleId.toString(),
          } as LogAttributes,
        );
        logger.error(err);
        continue;
      }

      try {
        await this.refreshCurrentUserIdAndHandoffTimeInSchedule(
          move.scheduleId,
        );
      } catch (err) {
        logger.error(
          "Error refreshing the schedule roster after a timezone change (best-effort).",
        );
        logger.error(err);
      }
    }
  }

  protected override async onCreateSuccess(
    _onCreate: OnCreate<OnCallDutyPolicySchedule>,
    createdItem: OnCallDutyPolicySchedule,
  ): Promise<OnCallDutyPolicySchedule> {
    if (createdItem.projectId && createdItem.id) {
      Promise.resolve()
        .then(async () => {
          await OnCallDutyPolicyScheduleLabelRuleEngineService.applyRulesToSchedule(
            createdItem,
          );
        })
        .then(async () => {
          await OnCallDutyPolicyScheduleOwnerRuleEngineService.applyRulesToSchedule(
            createdItem,
          );
        })
        .catch((error: Error) => {
          logger.error(
            `Error applying on-call schedule rules in OnCallDutyPolicyScheduleService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              onCallDutyPolicyScheduleId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        });
    }
    return createdItem;
  }

  protected override async onBeforeDelete(
    deleteBy: DeleteBy<OnCallDutyPolicySchedule>,
  ): Promise<OnDelete<OnCallDutyPolicySchedule>> {
    // The schedules the delete removes, and the delete held to them.
    const callSchedules: Array<OnCallDutyPolicySchedule> =
      await this.findRowsAndHoldDeleteToThem(deleteBy, {
        _id: true,
        projectId: true,
      });

    for (const schedule of callSchedules) {
      OnCallDutyPolicyTimeLogService.endTimeForSchedule({
        projectId: schedule.projectId!,
        onCallDutyPolicyScheduleId: schedule.id!,
        endsAt: OneUptimeDate.getCurrentDate(),
      }).catch((err: Error) => {
        logger.error(err, {
          projectId: schedule.projectId?.toString(),
        } as LogAttributes);
      });
    }

    /*
     * Capture the members of each schedule being deleted. Their layer-user
     * rows cascade away at the database level (no hooks run), so this is the
     * last moment the ids are available; onDeleteSuccess uses them to purge
     * those users' calendar-feed bodies and to tell the shift-change
     * listeners whose shift lists just changed. Best-effort.
     */
    const deletedSchedules: Array<{
      scheduleId: ObjectID;
      projectId: ObjectID | null;
      userIds: Array<ObjectID>;
    }> = [];

    try {
      const scheduleIds: Array<ObjectID> = callSchedules
        .map((schedule: OnCallDutyPolicySchedule) => {
          return schedule.id;
        })
        .filter((id: ObjectID | null | undefined): id is ObjectID => {
          return Boolean(id);
        });

      const layerUsers: Array<OnCallDutyPolicyScheduleLayerUser> =
        scheduleIds.length > 0
          ? await OnCallDutyPolicyScheduleLayerUserService.findBy({
              query: {
                onCallDutyPolicyScheduleId: QueryHelper.any(scheduleIds),
              },
              select: {
                userId: true,
                onCallDutyPolicyScheduleId: true,
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              props: {
                isRoot: true,
              },
            })
          : [];

      for (const schedule of callSchedules) {
        if (!schedule.id) {
          continue;
        }

        const scheduleIdString: string = schedule.id.toString();

        deletedSchedules.push({
          scheduleId: schedule.id,
          projectId: schedule.projectId || null,
          userIds: OnCallShiftChangeListeners.dedupe(
            layerUsers
              .filter((layerUser: OnCallDutyPolicyScheduleLayerUser) => {
                return (
                  layerUser.onCallDutyPolicyScheduleId?.toString() ===
                  scheduleIdString
                );
              })
              .map((layerUser: OnCallDutyPolicyScheduleLayerUser) => {
                return layerUser.userId;
              })
              .filter((id: ObjectID | undefined): id is ObjectID => {
                return Boolean(id);
              }),
          ),
        });
      }
    } catch (err) {
      logger.error(
        "Error capturing schedule members before delete (best-effort).",
      );
      logger.error(err);
    }

    /*
     * The on-call user groups that follow a schedule being deleted. Their
     * links to it cascade away, so they are found now and looked at once it
     * is gone: each keeps the people of the schedules it still follows, and
     * one that followed only these stops being kept in step. Best-effort.
     */
    let workspaceUserGroupIds: Array<ObjectID> = [];

    try {
      workspaceUserGroupIds =
        await WorkspaceUserGroupService.findIdsFollowingSchedules(
          deletedSchedules.map(
            (deleted: { scheduleId: ObjectID }): ObjectID => {
              return deleted.scheduleId;
            },
          ),
        );
    } catch (err) {
      logger.error(
        "Error finding the on-call user groups of deleted schedules (best-effort).",
      );
      logger.error(err);
    }

    return {
      deleteBy: deleteBy,
      carryForward: { deletedSchedules, workspaceUserGroupIds },
    };
  }

  /*
   * A deleted schedule takes its shared feed with it (FK cascade) and drops
   * out of its members' personal feeds; purge what was rendered from it and
   * let the shift-change listeners (reminders) re-plan for those users. No
   * version bump — the row is gone.
   */
  protected override async onDeleteSuccess(
    onDelete: OnDelete<OnCallDutyPolicySchedule>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<OnCallDutyPolicySchedule>> {
    const deletedSchedules: Array<{
      scheduleId: ObjectID;
      projectId: ObjectID | null;
      userIds: Array<ObjectID>;
    }> = onDelete.carryForward?.deletedSchedules || [];

    for (const deleted of deletedSchedules) {
      await this.propagateShiftConfigChange({
        scheduleIds: [deleted.scheduleId],
        projectId: deleted.projectId,
        userIds: deleted.userIds,
        reason: OnCallShiftChangeReason.ScheduleDeleted,
        skipVersionBump: true,
      });
    }

    const workspaceUserGroupIds: Array<ObjectID> =
      onDelete.carryForward?.workspaceUserGroupIds || [];

    if (workspaceUserGroupIds.length > 0) {
      // In the background: the delete does not wait for Slack or Teams.
      WorkspaceUserGroupSync.requestSync(workspaceUserGroupIds).catch(
        (err: unknown) => {
          logger.error(err);
        },
      );
    }

    return onDelete;
  }

  /*
   * A rename or a timezone change alters every calendar event of the
   * schedule (its title, and for a timezone change the instants themselves),
   * so it must bump the schedule's shiftConfigVersion like any other
   * configuration edit. The roster refresh writes through updateOneById with
   * ignoreHooks, and the version bump itself is a raw statement, so neither
   * re-enters this hook.
   */
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<OnCallDutyPolicySchedule>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<OnCallDutyPolicySchedule>> {
    const data: Record<string, unknown> = (onUpdate.updateBy?.data ||
      {}) as unknown as Record<string, unknown>;

    /*
     * Set to cover only its layers' active hours, or around the clock again
     * (#12654): whether nobody on call now is off hours or a gap is read
     * again with it.
     */
    if (
      data["coversOnlyActiveHours"] !== undefined &&
      updatedItemIds.length > 0
    ) {
      await this.refreshRostersAfterOnCallHoursChange(updatedItemIds);
    }

    const touchesShiftConfiguration: boolean =
      data["name"] !== undefined || data["timezone"] !== undefined;

    if (!touchesShiftConfiguration || updatedItemIds.length === 0) {
      return onUpdate;
    }

    await this.keepLayersOnTheClock({
      moves: (onUpdate.carryForward?.timezoneMoves ||
        []) as Array<ScheduleTimezoneMove>,
      updatedItemIds: updatedItemIds,
    });

    try {
      const schedules: Array<OnCallDutyPolicySchedule> = await this.findBy({
        query: {
          _id: QueryHelper.any(updatedItemIds),
        },
        select: {
          _id: true,
          projectId: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      const byProject: Map<string, Array<ObjectID>> = new Map<
        string,
        Array<ObjectID>
      >();

      for (const schedule of schedules) {
        if (!schedule.id) {
          continue;
        }
        const projectKey: string = schedule.projectId?.toString() || "";
        const list: Array<ObjectID> = byProject.get(projectKey) || [];
        list.push(schedule.id);
        byProject.set(projectKey, list);
      }

      for (const [projectKey, scheduleIds] of byProject) {
        await this.propagateShiftConfigChange({
          scheduleIds,
          projectId: projectKey ? new ObjectID(projectKey) : null,
          reason: OnCallShiftChangeReason.ScheduleChanged,
        });
      }
    } catch (err) {
      logger.error(
        "Error propagating a schedule rename / timezone change to the calendar feeds (best-effort).",
      );
      logger.error(err);
    }

    return onUpdate;
  }

  /*
   * The rosters of schedules whose on-call hours setting changed (#12654),
   * worked out again: whether nobody on call now is off hours, until when,
   * or a gap. Best effort, each on its own - the refresh cron reads them
   * again at their next hand-off.
   */
  private async refreshRostersAfterOnCallHoursChange(
    scheduleIds: Array<ObjectID>,
  ): Promise<void> {
    for (const scheduleId of scheduleIds) {
      try {
        await this.refreshCurrentUserIdAndHandoffTimeInSchedule(scheduleId);
      } catch (err) {
        logger.error(
          `Could not refresh the roster of schedule ${scheduleId.toString()} after its on-call hours setting changed (best-effort).`,
          {
            onCallDutyPolicyScheduleId: scheduleId.toString(),
          } as LogAttributes,
        );
        logger.error(err);
      }
    }
  }

  /*
   * The schedules whose roster has the user on call now, in any of the
   * projects: one read however many projects (OnCallDutyPolicyService's
   * on-duty answer, #8124).
   */
  public async getOnCallSchedulesWhereUserIsOnCallDuty(data: {
    projectIds: Array<ObjectID>;
    userId: ObjectID;
  }): Promise<Array<OnCallDutyPolicySchedule>> {
    if (data.projectIds.length === 0) {
      return [];
    }

    const schedules: Array<OnCallDutyPolicySchedule> = await this.findBy({
      query: {
        projectId: QueryHelper.any(data.projectIds),
        currentUserIdOnRoster: data.userId,
      },
      select: {
        _id: true,
        name: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return schedules;
  }

  private async sendNotificationToUserOnScheduleHandoff(data: {
    scheduleId: ObjectID;
    previousInformation: {
      currentUserIdOnRoster: ObjectID | null;
      rosterHandoffAt: Date | null;
      nextUserIdOnRoster: ObjectID | null;
      nextHandOffTimeAt: Date | null;
      rosterStartAt: Date | null;
      nextRosterStartAt: Date | null;
    };
    newInformation: {
      currentUserIdOnRoster: ObjectID | null;
      rosterHandoffAt: Date | null;
      nextUserIdOnRoster: ObjectID | null;
      nextHandOffTimeAt: Date | null;
      rosterStartAt: Date | null;
      nextRosterStartAt: Date | null;
      // Nobody on call in the schedule's off hours, until then (#12654).
      offHoursUntil?: Date | null | undefined;
    };
    // The turn of active hours the roster moved in (#11270). Left out: none.
    turn?: OnCallHandoffTurn | undefined;
  }): Promise<void> {
    const turn: OnCallHandoffTurn = data.turn || {
      isResuming: false,
      isPausing: false,
      currentTurnEndsAt: null,
      nextTurnEndsAt: null,
    };

    // Before we send any notification, we need to check if this schedule is attached to any on-call policy.

    const escalationRulesAttachedToSchedule: Array<OnCallDutyPolicyEscalationRuleSchedule> =
      await OnCallDutyPolicyEscalationRuleScheduleService.findBy({
        query: {
          onCallDutyPolicyScheduleId: data.scheduleId,
        },
        select: {
          projectId: true,
          _id: true,
          pageNextInRotation: true,
          onCallDutyPolicy: {
            name: true,
            _id: true,
          },
          onCallDutyPolicyEscalationRule: {
            name: true,
            _id: true,
            order: true,
          },
          onCallDutyPolicySchedule: {
            name: true,
            _id: true,
            timezone: true,
          },
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    if (escalationRulesAttachedToSchedule.length === 0) {
      // do nothing.
      return;
    }

    /*
     * Each policy that pages the schedule hears of the change once, however
     * many of its escalation rules page it (issue #7549): one entry in its
     * feed and one line in each of its channels (OnCallHandoffPosts), posted
     * once every person has been told. It was up to three long messages for
     * every rule.
     *
     * So does each person (issue #7969): whoever is no longer on call, on
     * call now or next is told once for each policy that pages the schedule
     * (OnCallHandoffPolicies) - one email, which names every rule of the
     * policy that pages it, one text, one call, one push - however many of
     * its rules page it. They were told once for each rule: twice over when
     * Level 1 and Level 3 both page the schedule. Each rule still keeps its
     * own on-call time logs.
     *
     * Somebody on call, then nobody, has no person to tell: the policy's
     * feed and channels hear of it (Nobody on call), where whoever owns the
     * policy sees it - a schedule running off the end of its rotation, or
     * into restricted hours with no fallback layer, must not open a gap in
     * silence. So does a turn of somebody nothing pages - only invited to
     * the project, or no longer in it (#10586): the schedule pages nobody
     * until it ends, and the feed and channels say so, and why.
     */
    const handoffsByPolicy: Map<string, OnCallHandoff> = new Map<
      string,
      OnCallHandoff
    >();

    const { previousInformation, newInformation } = data;

    /*
     * A rule that pages the next person in this schedule's rotation does
     * not page whoever is on call in it: a hand-off does not put them on
     * call, or take them off call, for that rule - no message, no on-call
     * time log, no feed entry. OnCallHandoffPolicies leaves it out.
     */
    const policies: Array<OnCallHandoffPolicy> = OnCallHandoffPolicies.group(
      escalationRulesAttachedToSchedule,
    );

    // Only rules that page the next person: nobody to tell, nothing to post.
    if (policies.length === 0) {
      return;
    }

    const isOnCallUserChanged: boolean =
      previousInformation.currentUserIdOnRoster?.toString() !==
      newInformation.currentUserIdOnRoster?.toString();

    /*
     * Each person is told, and logged, for the policy as a whole (#10556):
     * someone only invited - or who has left - is told nothing and logged
     * nowhere, and whoever's shift ended hears "no longer on-call" for a
     * policy only when nothing on it pages them any more - not while one of
     * its rules names them, one of its teams has them, or another of its
     * schedules has them on call (EscalationRuleReach.readHandoff).
     */
    const handoffReach: HandoffReach = await EscalationRuleReach.readHandoff({
      // A schedule's rules are all of its project.
      projectId: policies[0]!.projectId,
      policyIds: policies.map((policy: OnCallHandoffPolicy): ObjectID => {
        return policy.policyId;
      }),
      endedUserId: isOnCallUserChanged
        ? previousInformation.currentUserIdOnRoster
        : null,
      userIds: [
        previousInformation.currentUserIdOnRoster,
        newInformation.currentUserIdOnRoster,
        newInformation.nextUserIdOnRoster,
      ],
    });

    for (const policy of policies) {
      const projectId: ObjectID = policy.projectId;
      const onCallPolicyId: ObjectID = policy.policyId;
      const onCallPolicyName: string = policy.policyName;
      const onCallScheduleName: string = policy.scheduleName;

      /*
       * The rule a person's messages are logged against: the policy's first
       * that pages the schedule. The emails name every one of them.
       */
      const firstRuleId: ObjectID =
        OnCallHandoffPolicies.getFirstRule(policy).id;
      const ruleVars: OnCallHandoffRuleVars = OnCallHandoffPolicies.getRuleVars(
        policy.rules,
      );

      handoffsByPolicy.set(onCallPolicyId.toString(), {
        projectId: projectId,
        onCallDutyPolicyId: onCallPolicyId,
        onCallDutyPolicyName: onCallPolicyName,
        scheduleId: data.scheduleId,
        scheduleName: onCallScheduleName,
        scheduleTimezone: policy.scheduleTimezone,
        previousUserId: previousInformation.currentUserIdOnRoster,
        previousNextUserId: previousInformation.nextUserIdOnRoster,
        currentUserId: newInformation.currentUserIdOnRoster,
        handoffAt: newInformation.rosterHandoffAt,
        nextUserId: newInformation.nextUserIdOnRoster,
        nextStartsAt:
          newInformation.nextRosterStartAt || newInformation.rosterHandoffAt,
        /*
         * Nothing pages someone only invited, or who has left (#10586): the
         * policy's feed and channels hear their turn as the gap it is, not
         * as somebody on call. Unread, everyone is a member, as before.
         */
        currentUserIsMember: newInformation.currentUserIdOnRoster
          ? handoffReach.isMember(newInformation.currentUserIdOnRoster)
          : true,
        nextUserIsMember: newInformation.nextUserIdOnRoster
          ? handoffReach.isMember(newInformation.nextUserIdOnRoster)
          : true,
        // Nobody on call in its off hours is no gap (#12654).
        offHoursUntil: newInformation.offHoursUntil || null,
      });

      /*
       * if there's a change, witht he current user, send notification to the new current user.
       * Send notificiation to the new current user.
       */
      if (
        previousInformation.currentUserIdOnRoster?.toString() !==
          newInformation.currentUserIdOnRoster?.toString() ||
        previousInformation.rosterHandoffAt?.toString() !==
          newInformation.rosterHandoffAt?.toString()
      ) {
        if (
          previousInformation.currentUserIdOnRoster?.toString() !==
            newInformation.currentUserIdOnRoster?.toString() &&
          previousInformation.currentUserIdOnRoster?.toString()
        ) {
          // the user has changed. Send notifiction to old user that he has been removed.

          const sendEmailToUserId: ObjectID =
            previousInformation.currentUserIdOnRoster;

          /*
           * "No longer on-call" for the policy only when nothing on it
           * pages them any more (#10556): while one of its rules names
           * them, one of its teams has them, or another of its schedules
           * has them on call, the policy still pages them, and their shift
           * ending here is no news of the policy. Someone only invited, or
           * who has left, is told nothing either. Their shift's time log
           * ends all the same, below.
           *
           * Nor while their turn is only between two windows of its active
           * hours, the next shift theirs again in the same turn (#11270):
           * they hear it when the turn ends, not every morning of it.
           */
          const isToldNoLongerOnCall: boolean =
            handoffReach.isMember(sendEmailToUserId) &&
            !handoffReach.isStillPagedBy(onCallPolicyId) &&
            !turn.isPausing;

          if (isToldNoLongerOnCall) {
            // Their zone and their clock (#10304), read together.
            const reader: UserTimeReader | null =
              await UserService.getTimeReaderForUser(sendEmailToUserId);
            const userTimezone: Timezone | null = reader?.timezone || null;

            const vars: Dictionary<string> = {
              onCallPolicyName: onCallPolicyName || "No name provided",
              ...ruleVars,
              reason:
                "Your on-call roster on schedule " +
                onCallScheduleName +
                " just ended.",
              rosterStartsAt:
                OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
                  date: previousInformation.rosterStartAt!,
                  timezones: userTimezone ? [userTimezone] : [Timezone.GMT],
                  use12HourFormat:
                    OneUptimeDate.getPrefers12HourFormatFor(reader),
                }),
              rosterEndsAt:
                OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
                  date: OneUptimeDate.isInTheFuture(
                    previousInformation.rosterHandoffAt!,
                  )
                    ? OneUptimeDate.getCurrentDate()
                    : previousInformation.rosterHandoffAt!,
                  timezones: userTimezone ? [userTimezone] : [Timezone.GMT],
                  use12HourFormat:
                    OneUptimeDate.getPrefers12HourFormatFor(reader),
                }),
              onCallPolicyViewLink: (
                await OnCallDutyPolicyService.getOnCallDutyPolicyLinkInDashboard(
                  projectId,
                  onCallPolicyId,
                )
              ).toString(),
            };

            // current user changed, send alert the new current user.
            const emailMessage: EmailEnvelope = {
              templateType: EmailTemplateType.UserNoLongerActiveOnOnCallRoster,
              vars: vars,
              subject: "You are no longer on-call for " + onCallPolicyName,
              isSubjectLiteral: true,
            };

            const sms: SMSMessage = {
              message: buildNotificationSms(
                `You are no longer on-call for ${onCallPolicyName} because your on-call roster on schedule ${onCallScheduleName} just ended.`,
              ),
            };

            const callMessage: CallRequestMessage = {
              data: [
                {
                  sayMessage: `This is a message from OneUptime. You are no longer on-call for ${onCallPolicyName} because your on-call roster on schedule ${onCallScheduleName} just ended. To unsubscribe from this notification go to User Settings in OneUptime Dashboard.  Good bye.`,
                },
              ],
            };

            const pushMessage: PushNotificationMessage =
              PushNotificationUtil.createGenericNotification({
                title: "On-Call Shift Ended",
                body: `You are no longer on-call for ${onCallPolicyName} as your roster on schedule ${onCallScheduleName} has ended.`,
                tag: "on-call-duty-ended",
                requireInteraction: false,
              });

            const eventType: NotificationSettingEventType =
              NotificationSettingEventType.SEND_WHEN_USER_IS_NO_LONGER_ACTIVE_ON_ON_CALL_ROSTER;

            const whatsAppMessage: WhatsAppMessagePayload =
              createWhatsAppMessageFromTemplate({
                eventType,
                templateVariables: {
                  on_call_policy_name: onCallPolicyName,
                  schedule_name: onCallScheduleName,
                  schedule_link: vars["onCallPolicyViewLink"] || "",
                },
              });

            await UserNotificationSettingService.sendUserNotification({
              userId: sendEmailToUserId,
              projectId: projectId,
              emailEnvelope: emailMessage,
              smsMessage: sms,
              callRequestMessage: callMessage,
              pushNotificationMessage: pushMessage,
              whatsAppMessage,
              eventType,
              onCallPolicyId: onCallPolicyId,
              onCallPolicyEscalationRuleId: firstRuleId,
              onCallScheduleId: data.scheduleId,
            });
          }

          // add end log for user, for each rule.
          this.endTimeLogsForUserOnHandoff({
            userId: sendEmailToUserId,
            scheduleId: data.scheduleId,
            policy: policy,
          });
        }

        /*
         * Only notify "you are now on-call" when the current user ACTUALLY
         * changed — not merely when the handoff time changed. The enclosing
         * guard also fires on a rosterHandoffAt change, which happens every
         * rotation period; without this user-changed check a continuing (e.g.
         * single-user) roster was re-sent the full email + SMS + phone call +
         * push + WhatsApp bundle every period. Mirrors the removal branch above.
         *
         * Only a member of the project is told, and logged as on call
         * (#10556): nothing pages someone only invited, so nothing tells
         * them they are on call, and no time log says so - joining logs the
         * rest of their shift (EscalationRuleReach.openTimeLogsOfMember).
         */
        if (
          previousInformation.currentUserIdOnRoster?.toString() !==
            newInformation.currentUserIdOnRoster?.toString() &&
          newInformation.currentUserIdOnRoster?.toString() &&
          handoffReach.isMember(newInformation.currentUserIdOnRoster)
        ) {
          // send email to the new current user.
          const sendEmailToUserId: ObjectID =
            newInformation.currentUserIdOnRoster;

          /*
           * Not again while they resume their own turn after its active
           * hours closed, nobody else on call since (#11270): they were
           * told when the turn started, with when it ends. Their time log
           * starts all the same, below: it is the record of when they were
           * on call.
           */
          if (!turn.isResuming) {
            // Their zone and their clock (#10304), read together.
            const reader: UserTimeReader | null =
              await UserService.getTimeReaderForUser(sendEmailToUserId);
            const userTimezone: Timezone | null = reader?.timezone || null;

            const vars: Dictionary<string> = {
              onCallPolicyName: onCallPolicyName || "No name provided",
              ...ruleVars,
              reason:
                "You are now on-call for the policy " +
                onCallPolicyName +
                " because your on-call roster on schedule " +
                onCallScheduleName,
              rosterStartsAt:
                OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
                  date: newInformation.rosterStartAt!,
                  timezones: userTimezone ? [userTimezone] : [Timezone.GMT],
                  use12HourFormat:
                    OneUptimeDate.getPrefers12HourFormatFor(reader),
                }),
              rosterEndsAt:
                OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
                  date: newInformation.rosterHandoffAt!,
                  timezones: userTimezone ? [userTimezone] : [Timezone.GMT],
                  use12HourFormat:
                    OneUptimeDate.getPrefers12HourFormatFor(reader),
                }),
              ...(turn.currentTurnEndsAt
                ? {
                    rosterTurnEndsAt:
                      OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
                        date: turn.currentTurnEndsAt,
                        timezones: userTimezone
                          ? [userTimezone]
                          : [Timezone.GMT],
                        use12HourFormat:
                          OneUptimeDate.getPrefers12HourFormatFor(reader),
                      }),
                  }
                : {}),
              onCallPolicyViewLink: (
                await OnCallDutyPolicyService.getOnCallDutyPolicyLinkInDashboard(
                  projectId,
                  onCallPolicyId,
                )
              ).toString(),
            };

            const emailMessage: EmailEnvelope = {
              templateType: EmailTemplateType.UserCurrentlyOnOnCallRoster,
              vars: vars,
              subject: "You are now on-call for " + onCallPolicyName,
              isSubjectLiteral: true,
            };

            const sms: SMSMessage = {
              message: buildNotificationSms(
                `You are now on-call for ${onCallPolicyName} because you are now on the roster for schedule ${onCallScheduleName}.`,
              ),
            };

            const callMessage: CallRequestMessage = {
              data: [
                {
                  sayMessage: `This is a message from OneUptime. You are now on-call for ${onCallPolicyName} because you are now on the roster for schedule ${onCallScheduleName}. To unsubscribe from this notification go to User Settings in OneUptime Dashboard.  Good bye.`,
                },
              ],
            };

            const pushMessage: PushNotificationMessage =
              PushNotificationUtil.createGenericNotification({
                title: "On-Call Shift Started",
                body: `You are now on-call for ${onCallPolicyName} on schedule ${onCallScheduleName}.`,
                tag: "on-call-duty-started",
                requireInteraction: true,
              });

            const eventType: NotificationSettingEventType =
              NotificationSettingEventType.SEND_WHEN_USER_IS_ON_CALL_ROSTER;

            const whatsAppMessage: WhatsAppMessagePayload =
              createWhatsAppMessageFromTemplate({
                eventType,
                templateVariables: {
                  on_call_policy_name: onCallPolicyName,
                  schedule_name: onCallScheduleName,
                  schedule_link: vars["onCallPolicyViewLink"] || "",
                },
              });

            await UserNotificationSettingService.sendUserNotification({
              userId: sendEmailToUserId,
              projectId: projectId,
              emailEnvelope: emailMessage,
              smsMessage: sms,
              callRequestMessage: callMessage,
              pushNotificationMessage: pushMessage,
              whatsAppMessage,
              eventType,
              onCallPolicyId: onCallPolicyId,
              onCallPolicyEscalationRuleId: firstRuleId,
              onCallScheduleId: data.scheduleId,
            });
          }

          // add start log for user, for each rule.
          this.startTimeLogsForUserOnHandoff({
            userId: sendEmailToUserId,
            scheduleId: data.scheduleId,
            policy: policy,
          });
        }
      }

      // send an email to the next user.
      if (
        previousInformation.nextUserIdOnRoster?.toString() !==
          newInformation.nextUserIdOnRoster?.toString() ||
        previousInformation.nextHandOffTimeAt?.toString() !==
          newInformation.nextHandOffTimeAt?.toString() ||
        previousInformation.nextRosterStartAt?.toString() !==
          newInformation.nextRosterStartAt?.toString()
      ) {
        /*
         * Only notify "you are next on-call" when the next user ACTUALLY
         * changed — not merely when the next handoff/start time advanced. The
         * enclosing guard also fires when nextHandOffTimeAt / nextRosterStartAt
         * change, which happens every rotation period; without this
         * user-changed check a continuing (e.g. single-user) roster re-sent the
         * full email + SMS + phone call + push + WhatsApp bundle every period.
         * Mirrors the current-user "now on-call" branch above - a member of
         * the project only (#10556).
         */
        if (
          previousInformation.nextUserIdOnRoster?.toString() !==
            newInformation.nextUserIdOnRoster?.toString() &&
          newInformation.nextUserIdOnRoster?.toString() &&
          handoffReach.isMember(newInformation.nextUserIdOnRoster)
        ) {
          // send email to the next user.
          const sendEmailToUserId: ObjectID = newInformation.nextUserIdOnRoster;
          // Their zone and their clock (#10304), read together.
          const reader: UserTimeReader | null =
            await UserService.getTimeReaderForUser(sendEmailToUserId);
          const userTimezone: Timezone | null = reader?.timezone || null;

          const getCoverLink: string = await this.getCoverShiftLinkInDashboard({
            projectId: projectId,
            startsAt: newInformation.nextRosterStartAt,
            endsAt: turn.nextTurnEndsAt || newInformation.nextHandOffTimeAt,
          });

          const vars: Dictionary<string> = {
            onCallPolicyName: onCallPolicyName || "No name provided",
            ...ruleVars,
            reason:
              "You are next on-call for the policy " +
              onCallPolicyName +
              " because your on-call roster on schedule " +
              onCallScheduleName +
              " will start when the next handoff happens.",
            rosterStartsAt:
              OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
                date: newInformation.nextRosterStartAt!,
                timezones: userTimezone ? [userTimezone] : [Timezone.GMT],
                use12HourFormat:
                  OneUptimeDate.getPrefers12HourFormatFor(reader),
              }),
            rosterEndsAt:
              OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
                date: newInformation.nextHandOffTimeAt!,
                timezones: userTimezone ? [userTimezone] : [Timezone.GMT],
                use12HourFormat:
                  OneUptimeDate.getPrefers12HourFormatFor(reader),
              }),
            // When their turn ends, when more windows of it follow that shift (#11270).
            ...(turn.nextTurnEndsAt
              ? {
                  rosterTurnEndsAt:
                    OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
                      date: turn.nextTurnEndsAt,
                      timezones: userTimezone ? [userTimezone] : [Timezone.GMT],
                      use12HourFormat:
                        OneUptimeDate.getPrefers12HourFormatFor(reader),
                    }),
                }
              : {}),
            onCallPolicyViewLink: (
              await OnCallDutyPolicyService.getOnCallDutyPolicyLinkInDashboard(
                projectId,
                onCallPolicyId,
              )
            ).toString(),
            ...(getCoverLink ? { getCoverLink } : {}),
          };

          const emailMessage: EmailEnvelope = {
            templateType: EmailTemplateType.UserNextOnOnCallRoster,
            vars: vars,
            subject: "You are next on-call for " + onCallPolicyName,
            isSubjectLiteral: true,
          };

          const sms: SMSMessage = {
            message: buildNotificationSms(
              `You are next on-call for ${onCallPolicyName} because your on-call roster on schedule ${onCallScheduleName} will start when the next handoff happens.`,
            ),
          };

          const callMessage: CallRequestMessage = {
            data: [
              {
                sayMessage: `This is a message from OneUptime. You are next on-call for ${onCallPolicyName} because your on-call roster on schedule ${onCallScheduleName} will start when the next handoff happens. To unsubscribe from this notification go to User Settings in OneUptime Dashboard.  Good bye.`,
              },
            ],
          };

          const pushMessage: PushNotificationMessage =
            PushNotificationUtil.createGenericNotification({
              title: "Next On-Call Shift",
              body: `You are next on-call for ${onCallPolicyName} on schedule ${onCallScheduleName}.`,
              tag: "next-on-call-duty",
              requireInteraction: false,
            });

          const eventType: NotificationSettingEventType =
            NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER;

          const whatsAppMessage: WhatsAppMessagePayload =
            createWhatsAppMessageFromTemplate({
              eventType,
              templateVariables: {
                on_call_policy_name: onCallPolicyName,
                schedule_name: onCallScheduleName,
                schedule_link: vars["onCallPolicyViewLink"] || "",
              },
            });

          await UserNotificationSettingService.sendUserNotification({
            userId: sendEmailToUserId,
            projectId: projectId,
            emailEnvelope: emailMessage,
            smsMessage: sms,
            callRequestMessage: callMessage,
            pushNotificationMessage: pushMessage,
            whatsAppMessage,
            eventType,
            onCallPolicyId: onCallPolicyId,
            onCallPolicyEscalationRuleId: firstRuleId,
            onCallScheduleId: data.scheduleId,
          });
        }
      }
    }

    // Each policy's feed and channels, once (OnCallHandoffPosts never throws).
    for (const handoff of handoffsByPolicy.values()) {
      await OnCallHandoffPosts.post(handoff);
    }
  }

  private async getCoverShiftLinkInDashboard(data: {
    projectId: ObjectID;
    startsAt?: Date | null | undefined;
    endsAt?: Date | null | undefined;
  }): Promise<string> {
    if (
      !data.startsAt ||
      !data.endsAt ||
      data.endsAt.getTime() <= data.startsAt.getTime()
    ) {
      return "";
    }

    try {
      const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();
      return OnCallCalendarFeedUtil.getCoverShiftUrl({
        dashboardUrl: dashboardUrl.toString(),
        projectId: data.projectId.toString(),
        startsAt: data.startsAt,
        endsAt: data.endsAt,
      });
    } catch {
      return "";
    }
  }

  /*
   * A person who is no longer on call in the schedule is off call for each
   * rule of the policy that pages it: each rule's on-call time log for them
   * ends (the timesheets read them by rule). Not awaited, as it never was:
   * a time log that cannot be written is logged, and tells nobody anything.
   */
  private endTimeLogsForUserOnHandoff(data: {
    userId: ObjectID;
    scheduleId: ObjectID;
    policy: OnCallHandoffPolicy;
  }): void {
    for (const rule of data.policy.rules) {
      OnCallDutyPolicyTimeLogService.endTimeLogForUser({
        userId: data.userId,
        onCallDutyPolicyScheduleId: data.scheduleId,
        onCallDutyPolicyEscalationRuleId: rule.id,
        onCallDutyPolicyId: data.policy.policyId,
        projectId: data.policy.projectId,
        endsAt: OneUptimeDate.getCurrentDate(),
      }).catch((err: Error) => {
        logger.error(
          "Error ending time log for user: " +
            data.userId.toString() +
            " for schedule: " +
            data.scheduleId.toString(),
          {
            projectId: data.policy.projectId?.toString(),
            userId: data.userId?.toString(),
          } as LogAttributes,
        );
        logger.error(err, {
          projectId: data.policy.projectId?.toString(),
          userId: data.userId?.toString(),
        } as LogAttributes);
      });
    }
  }

  // The person now on call starts an on-call time log for each rule, as above.
  private startTimeLogsForUserOnHandoff(data: {
    userId: ObjectID;
    scheduleId: ObjectID;
    policy: OnCallHandoffPolicy;
  }): void {
    for (const rule of data.policy.rules) {
      OnCallDutyPolicyTimeLogService.startTimeLogForUser({
        userId: data.userId,
        onCallDutyPolicyScheduleId: data.scheduleId,
        onCallDutyPolicyEscalationRuleId: rule.id,
        onCallDutyPolicyId: data.policy.policyId,
        projectId: data.policy.projectId,
        startsAt: OneUptimeDate.getCurrentDate(),
      }).catch((err: Error) => {
        logger.error(
          "Error starting time log for user: " +
            data.userId.toString() +
            " for schedule: " +
            data.scheduleId.toString(),
          {
            projectId: data.policy.projectId?.toString(),
            userId: data.userId?.toString(),
          } as LogAttributes,
        );
        logger.error(err, {
          projectId: data.policy.projectId?.toString(),
          userId: data.userId?.toString(),
        } as LogAttributes);
      });
    }
  }

  public async refreshCurrentUserIdAndHandoffTimeInSchedule(
    scheduleId: ObjectID,
  ): Promise<{
    currentUserId: ObjectID | null;
    handOffTimeAt: Date | null;
    nextUserId: ObjectID | null;
    nextHandOffTimeAt: Date | null;
    rosterStartAt: Date | null;
    nextRosterStartAt: Date | null;
  }> {
    /*
     * Serialize per-schedule refreshes across processes (audit L2). This method
     * reads the persisted roster, diffs it, SENDS the handoff notification
     * bundle + feed items, and only THEN persists — notifying before persisting
     * is deliberate (audit F11). Without a lock the override-triggered refresh
     * (API process) and the EVERY_MINUTE RefreshHandoffTime cron (Workers
     * process) can both read the same stale roster and both send the full page
     * before either persists, double-paging the incoming user. A blocking
     * per-schedule mutex makes the second caller wait, then read the
     * already-persisted new roster and diff to "no change" -> no duplicate page.
     * Best-effort: if the lock cannot be acquired (Redis unavailable, or the
     * acquire window is exceeded) we proceed unlocked — no worse than before.
     */
    let mutex: SemaphoreMutex | null = null;
    try {
      mutex = await Semaphore.lock({
        key: scheduleId.toString(),
        namespace: "OnCallDutyPolicyScheduleService.refreshRoster",
        lockTimeout: 60000,
        acquireTimeout: 15000,
        retryInterval: 200,
        acquireAttemptsLimit: 100,
      });
    } catch (err) {
      logger.debug(
        "Proceeding with roster refresh without a per-schedule lock (could not acquire) for scheduleId: " +
          scheduleId.toString(),
      );
      logger.debug(err);
    }

    try {
      return await this.refreshCurrentUserIdAndHandoffTimeInScheduleInternal(
        scheduleId,
      );
    } finally {
      if (mutex) {
        try {
          await Semaphore.release(mutex);
        } catch (err) {
          logger.error(err);
        }
      }
    }
  }

  private async refreshCurrentUserIdAndHandoffTimeInScheduleInternal(
    scheduleId: ObjectID,
  ): Promise<{
    currentUserId: ObjectID | null;
    handOffTimeAt: Date | null;
    nextUserId: ObjectID | null;
    nextHandOffTimeAt: Date | null;
    rosterStartAt: Date | null;
    nextRosterStartAt: Date | null;
  }> {
    logger.debug(
      "refreshCurrentUserIdAndHandoffTimeInSchedule called with scheduleId: " +
        scheduleId.toString(),
      { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
    );

    // get previoius result.
    logger.debug(
      "Fetching previous schedule information for scheduleId: " +
        scheduleId.toString(),
      { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
    );
    const onCallSchedule: OnCallDutyPolicySchedule | null =
      await this.findOneById({
        id: scheduleId,
        select: {
          currentUserIdOnRoster: true,
          rosterHandoffAt: true,
          nextUserIdOnRoster: true,
          rosterNextHandoffAt: true,
          rosterStartAt: true,
          rosterNextStartAt: true,
          rosterTurnKey: true,
          rosterOffHoursUntil: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!onCallSchedule) {
      logger.debug(
        "Schedule not found for scheduleId: " + scheduleId.toString(),
        { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
      );
      throw new BadDataException(
        "This on-call schedule no longer exists. It may have been deleted.",
      );
    }

    logger.debug(
      "Previous schedule information fetched for scheduleId: " +
        scheduleId.toString(),
      { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
    );

    const previousInformation: {
      currentUserIdOnRoster: ObjectID | null;
      rosterHandoffAt: Date | null;
      nextUserIdOnRoster: ObjectID | null;
      nextHandOffTimeAt: Date | null;
      rosterStartAt: Date | null;
      nextRosterStartAt: Date | null;
      rosterTurnKey: string | null;
      rosterOffHoursUntil: Date | null;
    } = {
      currentUserIdOnRoster: onCallSchedule.currentUserIdOnRoster || null,
      rosterHandoffAt: onCallSchedule.rosterHandoffAt || null,
      nextUserIdOnRoster: onCallSchedule.nextUserIdOnRoster || null,
      nextHandOffTimeAt: onCallSchedule.rosterNextHandoffAt || null,
      rosterStartAt: onCallSchedule.rosterStartAt || null,
      nextRosterStartAt: onCallSchedule.rosterNextStartAt || null,
      rosterTurnKey: onCallSchedule.rosterTurnKey || null,
      rosterOffHoursUntil: onCallSchedule.rosterOffHoursUntil || null,
    };

    logger.debug(previousInformation, {
      onCallDutyPolicyScheduleId: scheduleId.toString(),
    } as LogAttributes);

    logger.debug(
      "Fetching new schedule information for scheduleId: " +
        scheduleId.toString(),
      { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
    );

    /*
     * When this schedule is attached to exactly one on-call policy, resolve the
     * roster in that policy's context so its policy-scoped overrides are
     * reflected in the persisted roster, handoff notifications and time logs —
     * matching the live paging path, which already passes the policy id (audit
     * F10). Attached to zero or multiple policies, the roster stays
     * policy-agnostic (global overrides only), because a single schedule-level
     * roster cannot represent divergent per-policy overrides.
     */
    const singleAttachedPolicyId: ObjectID | undefined =
      await this.getSingleAttachedPolicyId(scheduleId);

    const newInformation: ScheduleRosterInformation =
      await this.getCurrrentUserIdAndHandoffTimeInSchedule(scheduleId, {
        onCallDutyPolicyId: singleAttachedPolicyId,
      });

    logger.debug(newInformation, {
      onCallDutyPolicyScheduleId: scheduleId.toString(),
    } as LogAttributes);

    /*
     * The turn the roster is in, kept through the hours between a turn's
     * windows of active hours (ScheduleRoster.getRosterTurnKey): whether the
     * person on call now is resuming it, and whether whoever was on call is
     * only between two of its windows (#11270).
     */
    // Somebody on call with no turn said is on call all the same: no turn of theirs is kept.
    const currentShiftTurn: { turnKey: string } | null =
      newInformation.currentUserId
        ? { turnKey: newInformation.currentTurnKey || "" }
        : null;
    const nextShiftTurn: { turnKey: string } | null = newInformation.nextUserId
      ? { turnKey: newInformation.nextTurnKey || "" }
      : null;

    const rosterTurnKey: string | null = ScheduleRoster.getRosterTurnKey({
      previousTurnKey: previousInformation.rosterTurnKey,
      current: currentShiftTurn,
      next: nextShiftTurn,
    });

    const turn: OnCallHandoffTurn = {
      isResuming: ScheduleRoster.isTurnResuming({
        previousUserId: previousInformation.currentUserIdOnRoster?.toString(),
        previousTurnKey: previousInformation.rosterTurnKey,
        current: currentShiftTurn,
      }),
      isPausing: ScheduleRoster.isTurnPausing({
        previousUserId: previousInformation.currentUserIdOnRoster?.toString(),
        previousTurnKey: previousInformation.rosterTurnKey,
        current: currentShiftTurn,
        next: nextShiftTurn,
      }),
      currentTurnEndsAt: newInformation.currentTurnEndsAt || null,
      nextTurnEndsAt: newInformation.nextTurnEndsAt || null,
    };

    logger.debug(
      "Updating schedule with new information for scheduleId: " +
        scheduleId.toString(),
      { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
    );

    /*
     * Nothing changed - the same people, the same times: nobody to tell and
     * nothing to write. The refresh cron reaches every schedule with no
     * roster every minute (RefreshHandoffTime), and each used to read who to
     * tell and write the same NULLs back, a dead row every minute per
     * schedule.
     */
    if (
      Service.isSameRoster(previousInformation, {
        currentUserIdOnRoster: newInformation.currentUserId,
        rosterHandoffAt: newInformation.handOffTimeAt,
        nextUserIdOnRoster: newInformation.nextUserId,
        nextHandOffTimeAt: newInformation.nextHandOffTimeAt,
        rosterStartAt: newInformation.rosterStartAt,
        nextRosterStartAt: newInformation.nextRosterStartAt,
        rosterTurnKey: rosterTurnKey,
        rosterOffHoursUntil: newInformation.offHoursUntil || null,
      })
    ) {
      logger.debug(
        "Roster unchanged for scheduleId: " +
          scheduleId.toString() +
          "; nothing to notify or write.",
        { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
      );

      return newInformation;
    }

    logger.debug(
      "Sending notifications for schedule handoff for scheduleId: " +
        scheduleId.toString(),
      { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
    );

    /*
     * Send the handoff notification BEFORE persisting the new roster. The
     * decision to notify is a diff of the persisted-previous vs new roster; if
     * we persisted first and the notification then threw (a transient DB error
     * in the notification-settings / timezone lookup, or a partial send), the
     * row would already show the new user, so the next tick's diff would show
     * "no change" and the newly-on-call user would NEVER be told they are on
     * call — the handoff page would be silently and permanently lost (audit
     * F11). By notifying first, a failed send leaves the roster un-advanced, so
     * the schedule is re-selected next tick and the notification is retried
     * (at worst a duplicate send, which is far better than a missed page for an
     * on-call system).
     */
    await this.sendNotificationToUserOnScheduleHandoff({
      scheduleId: scheduleId,
      previousInformation: previousInformation,
      newInformation: {
        currentUserIdOnRoster: newInformation.currentUserId,
        rosterHandoffAt: newInformation.handOffTimeAt,
        nextUserIdOnRoster: newInformation.nextUserId,
        nextHandOffTimeAt: newInformation.nextHandOffTimeAt,
        rosterStartAt: newInformation.rosterStartAt,
        nextRosterStartAt: newInformation.nextRosterStartAt,
        offHoursUntil: newInformation.offHoursUntil || null,
      },
      turn: turn,
    });

    logger.debug(
      "Updating schedule with new information for scheduleId: " +
        scheduleId.toString(),
      { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
    );

    await this.updateOneById({
      id: scheduleId!,
      data: {
        currentUserIdOnRoster: newInformation.currentUserId,
        rosterHandoffAt: newInformation.handOffTimeAt,
        nextUserIdOnRoster: newInformation.nextUserId,
        rosterNextHandoffAt: newInformation.nextHandOffTimeAt,
        rosterStartAt: newInformation.rosterStartAt,
        rosterNextStartAt: newInformation.nextRosterStartAt,
        rosterTurnKey: rosterTurnKey,
        rosterOffHoursUntil: newInformation.offHoursUntil || null,
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    /*
     * Somebody else is on call now - a hand-off, an override or a skip
     * starting or ending, a layer edited: the Slack user groups and
     * Microsoft Teams tags that follow this schedule take them. In the
     * background, so neither this refresh nor its lock waits for Slack.
     */
    if (
      Service.isSameUser(
        previousInformation.currentUserIdOnRoster,
        newInformation.currentUserId,
      ) === false
    ) {
      WorkspaceUserGroupSync.requestSyncForSchedules([scheduleId]).catch(
        (err: unknown) => {
          logger.error(err);
        },
      );
    }

    logger.debug(
      "Returning new schedule information for scheduleId: " +
        scheduleId.toString(),
      { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
    );

    return newInformation;
  }

  /*
   * WHO IS ON CALL IN THE SCHEDULE NOW AND NEXT, SINCE AND UNTIL WHEN - AS
   * ITS ROSTER STORES AND STATES THEM (#11268).
   *
   * Read from the shifts the schedule timeline shows (ScheduleRoster): the
   * engine's segments of one person, layer and rotation turn folded into the
   * shift they are, so a window of active hours from 17:00 to 07:00 ends at
   * 07:00 the next morning, not at the midnight the engine splits it at, in
   * the schedule's zone and across daylight saving time. The window resolved
   * starts two rotation periods back, so the shift on call is read from its
   * true start (the engine cuts a segment at the window's start), and ends
   * where the next shift is held (computeResolutionWindowEnd).
   *
   * Each shift says the rotation turn it is part of, and when the turn's
   * last window ends when more of them follow it: what the hand-off tells a
   * person about a turn of active hours, once (#11270).
   *
   * Who is on call and next, and since when, come from one read of the
   * layers: a save of them landing between two reads would otherwise give
   * the roster a person from the layers as they were and a start from the
   * layers as saved (#9316).
   */
  public async getCurrrentUserIdAndHandoffTimeInSchedule(
    scheduleId: ObjectID,
    options?: { onCallDutyPolicyId?: ObjectID | undefined } | undefined,
  ): Promise<ScheduleRosterInformation> {
    logger.debug(
      "getCurrrentUserIdAndHandoffTimeInSchedule called with scheduleId: " +
        scheduleId.toString(),
      { onCallDutyPolicyScheduleId: scheduleId.toString() } as LogAttributes,
    );

    const resultReturn: ScheduleRosterInformation = {
      currentUserId: null,
      handOffTimeAt: null,
      nextUserId: null,
      nextHandOffTimeAt: null,
      rosterStartAt: null,
      nextRosterStartAt: null,
      currentTurnKey: null,
      nextTurnKey: null,
      currentTurnEndsAt: null,
      nextTurnEndsAt: null,
      offHoursUntil: null,
    };

    const { layerProps, projectId, scheduleUserIds, coversOnlyActiveHours } =
      await this.readScheduleLayerProps(scheduleId);

    if (layerProps.length === 0) {
      logger.debug("No layers found for scheduleId: " + scheduleId.toString(), {
        onCallDutyPolicyScheduleId: scheduleId.toString(),
      } as LogAttributes);
      return resultReturn;
    }

    const now: Date = OneUptimeDate.getCurrentDate();

    const windowStart: Date = this.computeResolutionWindowStart(
      layerProps,
      now,
      2,
    );
    const windowEnd: Date = this.computeResolutionWindowEnd(layerProps, now, 2);

    const segments: Array<CalendarEvent> = await this.resolveSchedule({
      layerProps,
      projectId,
      scheduleUserIds,
      windowStart,
      windowEnd,
      onCallDutyPolicyId: options?.onCallDutyPolicyId,
    });

    const roster: ScheduleRosterState = ScheduleRoster.getRoster({
      segments: segments,
      now: now,
      windowEnd: windowEnd,
    });

    if (roster.current) {
      resultReturn.currentUserId = new ObjectID(roster.current.userId);
      resultReturn.rosterStartAt = roster.current.start;
      resultReturn.handOffTimeAt = roster.current.end;
      resultReturn.currentTurnKey = roster.current.turnKey;
      resultReturn.currentTurnEndsAt = roster.current.turnEndsAt;
    }

    if (roster.next) {
      resultReturn.nextUserId = new ObjectID(roster.next.userId);
      resultReturn.nextRosterStartAt = roster.next.start;
      resultReturn.nextHandOffTimeAt = roster.next.end;
      resultReturn.nextTurnKey = roster.next.turnKey;
      resultReturn.nextTurnEndsAt = roster.next.turnEndsAt;
    }

    /*
     * Nobody on call in a schedule that covers only its layers' active
     * hours, outside them: off hours until they begin (#12654), so what
     * reads the roster tells them from a gap. From the same read of the
     * layers as who is on call.
     */
    if (!roster.current) {
      const offHours: OffHoursAt = ScheduleOnCallHours.getOffHoursAt({
        coversOnlyActiveHours: coversOnlyActiveHours,
        layers: layerProps,
        at: now,
      });

      resultReturn.offHoursUntil = offHours.isOffHours
        ? offHours.onCallHoursBeginAt
        : null;
    }

    logger.debug("Returning result: " + JSON.stringify(resultReturn), {
      onCallDutyPolicyScheduleId: scheduleId.toString(),
    } as LogAttributes);

    return resultReturn;
  }

  /*
   * Returns the on-call policy this schedule is attached to IFF it is attached
   * to exactly one; otherwise undefined (audit F10). A lazy require avoids a
   * circular import — OnCallDutyPolicyEscalationRuleScheduleService imports this
   * service.
   *
   * Only the rules that page whoever is on call count: the roster is who is
   * on call, and a rule that pages the next person in the rotation does not
   * page them - adding one in another policy must not change whose overrides
   * the roster, its hand-off messages and its time logs follow.
   */
  private async getSingleAttachedPolicyId(
    scheduleId: ObjectID,
  ): Promise<ObjectID | undefined> {
    try {
      const escalationRuleScheduleService: {
        findBy: (args: unknown) => Promise<
          Array<{
            onCallDutyPolicyId?: ObjectID | undefined;
            pageNextInRotation?: boolean | undefined;
          }>
        >;
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
      } = require("./OnCallDutyPolicyEscalationRuleScheduleService").default;

      const links: Array<{
        onCallDutyPolicyId?: ObjectID | undefined;
        pageNextInRotation?: boolean | undefined;
      }> = await escalationRuleScheduleService.findBy({
        query: { onCallDutyPolicyScheduleId: scheduleId },
        select: { onCallDutyPolicyId: true, pageNextInRotation: true },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: { isRoot: true },
      });

      const distinctPolicyIds: Set<string> = new Set<string>();
      for (const link of links) {
        if (link.pageNextInRotation) {
          continue;
        }

        const policyId: string | undefined =
          link.onCallDutyPolicyId?.toString();
        if (policyId) {
          distinctPolicyIds.add(policyId);
        }
      }

      if (distinctPolicyIds.size === 1) {
        return new ObjectID(Array.from(distinctPolicyIds)[0]!);
      }
    } catch (err) {
      logger.error(err);
    }

    return undefined;
  }

  /**
   * Re-resolve and persist the roster for every schedule in the project whose
   * layers include `userId`. Called when a user override is created / updated /
   * deleted so the persisted roster, handoff notifications and on-call time logs
   * reflect the override mid-period instead of waiting for the next natural
   * handoff or the per-minute cron (which does not re-select an established
   * roster) — audit F4. Best-effort and idempotent: refreshing an unaffected
   * schedule simply recomputes the same roster; per-schedule errors are logged
   * and never abort the rest.
   */
  public async refreshRostersForUserInProject(data: {
    projectId: ObjectID;
    userId: ObjectID;
  }): Promise<void> {
    const layerUsers: Array<OnCallDutyPolicyScheduleLayerUser> =
      await OnCallDutyPolicyScheduleLayerUserService.findBy({
        query: {
          projectId: data.projectId,
          userId: data.userId,
        },
        select: {
          onCallDutyPolicyScheduleId: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const scheduleIds: Set<string> = new Set<string>();
    for (const layerUser of layerUsers) {
      const scheduleId: string | undefined =
        layerUser.onCallDutyPolicyScheduleId?.toString();
      if (scheduleId) {
        scheduleIds.add(scheduleId);
      }
    }

    for (const scheduleId of scheduleIds) {
      try {
        await this.refreshCurrentUserIdAndHandoffTimeInSchedule(
          new ObjectID(scheduleId),
        );
      } catch (err) {
        logger.error(
          `Error refreshing roster for schedule ${scheduleId} after a user override change.`,
        );
        logger.error(err);
      }
    }
  }

  /*
   * The layers of each schedule and the people in them, with the schedule,
   * read in one statement per batch of schedules (ScheduleLayersSnapshot):
   * every row as of one moment, so a save of a schedule's layers is seen
   * whole or not at all - never its layers without its people, or in a new
   * order with the people they had (#9316). No lock is taken, and nothing
   * waits for a save under way. By schedule id (lower case); a schedule that
   * does not exist is not in it. Root read.
   */
  @CaptureSpan()
  public async readLayersOfSchedules(
    scheduleIds: Array<ObjectID>,
  ): Promise<Map<string, ScheduleLayersSnapshotEntry>> {
    return await ScheduleLayersSnapshot.read({
      scheduleIds: scheduleIds,
      query: async (
        sql: string,
        parameters: Array<unknown>,
      ): Promise<unknown> => {
        return await this.getRepository().manager.query(sql, parameters);
      },
    });
  }

  /*
   * A schedule's layers and their people, as who is on call is worked out
   * from them: read in one snapshot (readLayersOfSchedules), in one round
   * trip. No layers for a schedule that does not exist.
   *
   * The schedule's timezone (if set) is applied to every layer so
   * restriction wall-clock times resolve in that zone. When null (existing
   * schedules), the layer engine falls back to server-local time - unchanged
   * legacy behavior.
   */
  public async getScheduleLayerProps(data: {
    scheduleId: ObjectID;
  }): Promise<ScheduleLayerProps> {
    const read: Map<string, ScheduleLayersSnapshotEntry> =
      await this.readLayersOfSchedules([data.scheduleId]);

    const entry: ScheduleLayersSnapshotEntry | undefined = read.get(
      data.scheduleId.toString().toLowerCase(),
    );

    if (!entry) {
      return { layerProps: [], projectId: null, scheduleUserIds: [] };
    }

    const { layerProps, scheduleUserIds } = this.buildLayerPropsFromRows({
      layers: entry.layers,
      layerUsers: entry.layerUsers,
      scheduleTimezone: entry.schedule.timezone?.toString() || undefined,
      holidays: await this.readHolidaysOfLayers(entry.layers),
    });

    const projectId: ObjectID | null = entry.layers[0]?.projectId || null;

    return {
      layerProps,
      projectId,
      scheduleUserIds,
      coversOnlyActiveHours: entry.schedule.coversOnlyActiveHours === true,
    };
  }

  /*
   * A schedule's layer props, from `layerReads` when the call is one of
   * several working out who is paged at one go (ScheduleLayerReads): read
   * once for all of them, by the first that asks.
   */
  private async readScheduleLayerProps(
    scheduleId: ObjectID,
    layerReads?: ScheduleLayerReads | undefined,
  ): Promise<ScheduleLayerProps> {
    if (!layerReads) {
      return await this.getScheduleLayerProps({ scheduleId: scheduleId });
    }

    const key: string = scheduleId.toString().toLowerCase();
    let read: Promise<ScheduleLayerProps> | undefined = layerReads.get(key);

    if (!read) {
      read = this.getScheduleLayerProps({ scheduleId: scheduleId });
      layerReads.set(key, read);
    }

    return await read;
  }

  /*
   * THE HOLIDAYS THE LAYERS ARE OFF ON (#12639): the holidays of every
   * calendar one of them names, by calendar id, read once. Nothing is read
   * when none names one - most schedules. A read that fails reads as no
   * holidays: who is on call is then worked out as it was before the layer
   * was off on any, rather than not at all.
   */
  private async readHolidaysOfLayers(
    layers: Array<OnCallDutyPolicyScheduleLayer>,
  ): Promise<Map<string, Array<HolidayDates>>> {
    const calendarIds: Array<ObjectID> = layers
      .map((layer: OnCallDutyPolicyScheduleLayer): ObjectID | undefined => {
        return layer.holidayCalendarId;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return Boolean(id);
      });

    if (calendarIds.length === 0) {
      return new Map<string, Array<HolidayDates>>();
    }

    try {
      return await HolidayService.getHolidaysOfCalendars(calendarIds);
    } catch (err) {
      logger.error(
        "Error reading the holidays of the calendars a schedule's layers are off on.",
      );
      logger.error(err);
      return new Map<string, Array<HolidayDates>>();
    }
  }

  // The schedules with a layer off on one of these holiday calendars (#12639).
  @CaptureSpan()
  public async getScheduleIdsOffOnHolidayCalendars(
    holidayCalendarIds: Array<ObjectID>,
  ): Promise<Array<ObjectID>> {
    if (holidayCalendarIds.length === 0) {
      return [];
    }

    const layers: Array<OnCallDutyPolicyScheduleLayer> =
      await OnCallDutyPolicyScheduleLayerService.findBy({
        query: {
          holidayCalendarId: QueryHelper.any(holidayCalendarIds),
        },
        select: {
          _id: true,
          onCallDutyPolicyScheduleId: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    return OnCallShiftChangeListeners.dedupe(
      layers
        .map((layer: OnCallDutyPolicyScheduleLayer) => {
          return layer.onCallDutyPolicyScheduleId;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        }),
    );
  }

  /*
   * HOLIDAYS CHANGED (#12639): a holiday was added, changed or deleted, a
   * calendar's link gave other holidays, or a calendar was deleted. Who is
   * on call in each schedule off on it is worked out again - which tells
   * the people it reaches, as a layer change does - and its calendar feeds
   * and reminders hear of it once. Best-effort, as every hook after a
   * write is: never throws.
   */
  @CaptureSpan()
  public async tellHolidaysChanged(data: {
    scheduleIds: Array<ObjectID>;
    projectId: ObjectID | null;
  }): Promise<void> {
    const scheduleIds: Array<ObjectID> = OnCallShiftChangeListeners.dedupe(
      data.scheduleIds,
    );

    if (scheduleIds.length === 0) {
      return;
    }

    for (const scheduleId of scheduleIds) {
      try {
        await this.refreshCurrentUserIdAndHandoffTimeInSchedule(scheduleId);
      } catch (err) {
        logger.error(
          `Error refreshing the roster of schedule ${scheduleId.toString()} after its holidays changed.`,
        );
        logger.error(err);
      }
    }

    await this.propagateShiftConfigChange({
      scheduleIds: scheduleIds,
      projectId: data.projectId,
      reason: OnCallShiftChangeReason.HolidaysChanged,
    });
  }

  /*
   * Compose LayerProps from persisted layer + layer-user rows. Shared by the
   * single-schedule loader the paging/roster path uses and the batched loader
   * the calendar feeds use, so both feed the engine byte-identical input.
   * Layers must already be sorted by order; layer users by order.
   *
   * Each LayerProps is stamped with the layer's id and name (informational;
   * the engine copies them onto its events) so consumers can tell which
   * layer a merged segment came from.
   */
  private buildLayerPropsFromRows(data: {
    layers: Array<OnCallDutyPolicyScheduleLayer>;
    layerUsers: Array<OnCallDutyPolicyScheduleLayerUser>;
    scheduleTimezone: string | undefined;
    // The holidays of the layers' calendars, by calendar id (readHolidaysOfLayers).
    holidays: Map<string, Array<HolidayDates>>;
  }): { layerProps: Array<LayerProps>; scheduleUserIds: Array<ObjectID> } {
    const layerProps: Array<LayerProps> = [];
    const scheduleUserIds: Array<ObjectID> = [];
    const seenUserIds: Set<string> = new Set<string>();

    for (const layer of data.layers) {
      const usersForLayer: Array<User> = data.layerUsers
        .filter((layerUser: OnCallDutyPolicyScheduleLayerUser) => {
          return (
            layerUser.onCallDutyPolicyScheduleLayerId?.toString() ===
            layer.id?.toString()
          );
        })
        .map((layerUser: OnCallDutyPolicyScheduleLayerUser) => {
          return layerUser.user!;
        })
        .filter((user: User) => {
          return Boolean(user);
        });

      for (const user of usersForLayer) {
        const idStr: string = user.id?.toString() || "";
        if (idStr && !seenUserIds.has(idStr)) {
          seenUserIds.add(idStr);
          scheduleUserIds.push(user.id!);
        }
      }

      const props: LayerProps = {
        users: usersForLayer,
        startDateTimeOfLayer: layer.startsAt!,
        restrictionTimes: layer.restrictionTimes!,
        rotation: layer.rotation!,
        handOffTime: layer.handOffTime!,
        timezone: data.scheduleTimezone,
      };

      const layerId: string | undefined = layer.id?.toString();
      if (layerId) {
        props.layerId = layerId;
      }

      if (typeof layer.name === "string" && layer.name) {
        props.layerName = layer.name;
      }

      // Off on the holidays of its calendar: nobody in it is on call on them (#12639).
      const holidayCalendarId: string | undefined = layer.holidayCalendarId
        ?.toString()
        .toLowerCase();
      if (holidayCalendarId) {
        props.holidays = data.holidays.get(holidayCalendarId) || [];
      }

      layerProps.push(props);
    }

    return { layerProps, scheduleUserIds };
  }

  /*
   * ---------------------------------------------------------------------------
   * Shift resolver — the source of truth for the calendar feeds, /my-shifts
   * and the shift reminders.
   * ---------------------------------------------------------------------------
   */

  /**
   * Resolve every on-call segment of ONE schedule that overlaps
   * [windowStart, windowEnd), in the exact order the paging and roster paths
   * use: layers -> engine -> overrides. Returns null when the schedule does
   * not exist. See getResolvedShiftSegmentsForSchedules for the rules.
   */
  @CaptureSpan()
  public async getResolvedShiftSegments(
    options: ResolveShiftSegmentsOptions,
  ): Promise<ResolvedShiftSegments | null> {
    const resolved: Array<ResolvedShiftSegments> =
      await this.getResolvedShiftSegmentsForSchedules({
        scheduleIds: [options.scheduleId],
        windowStart: options.windowStart,
        windowEnd: options.windowEnd,
        maxSimulationIterations: options.maxSimulationIterations,
      });

    return resolved[0] || null;
  }

  /**
   * Batched resolver: loads the layers, layer users, policy attachments and
   * overrides of every schedule with a handful of IN queries, then resolves
   * each schedule in memory.
   *
   * Per schedule:
   *   1. LayerProps exactly as the roster path builds them (plus layer ids).
   *   2. Expansion window = 2 rotation periods before windowStart .. 2 after
   *      windowEnd, so the segments overlapping the window carry their TRUE
   *      start and end rather than the engine's clamp to the window edge.
   *   3. ONE multi-layer engine expansion, bounded by maxSimulationIterations
   *      (default: the engine's own caps); `truncated` reports a cap hit.
   *   4. Overrides in the roster's policy context: the single attached
   *      policy's scoped overrides plus globals when exactly one policy is
   *      attached, globals only otherwise — the same rule as
   *      refreshCurrentUserIdAndHandoffTimeInSchedule (getSingleAttachedPolicyId).
   *   5. With two or more distinct attached policies AND a policy-scoped
   *      override for a member overlapping the window, the same base events
   *      are re-resolved once per such policy -> policyVariants. The
   *      expensive expansion runs once; the override pass is cheap.
   *   6. lastModifiedAt = max(updatedAt) over layers, layer users,
   *      participating overrides and attachments — never the schedule row.
   *
   * Schedules that no longer exist are skipped; the result is in the order
   * of the input ids.
   */
  @CaptureSpan()
  public async getResolvedShiftSegmentsForSchedules(
    options: ResolveShiftSegmentsForSchedulesOptions,
  ): Promise<Array<ResolvedShiftSegments>> {
    const scheduleIds: Array<ObjectID> = OnCallShiftChangeListeners.dedupe(
      options.scheduleIds,
    );

    if (scheduleIds.length === 0) {
      return [];
    }

    if (
      !OneUptimeDate.isBefore(options.windowStart, options.windowEnd) &&
      options.windowStart.getTime() !== options.windowEnd.getTime()
    ) {
      throw new BadDataException(
        "The start of the time window must be before its end.",
      );
    }

    const inputsById: Map<string, ScheduleResolutionInputs> =
      await this.loadResolutionInputsForSchedules(scheduleIds);

    /*
     * Build the layer props and the per-schedule expansion window first so
     * the override query below can cover every schedule in one statement
     * (overrides are project-scoped, not schedule-scoped).
     */
    interface PreparedSchedule {
      inputs: ScheduleResolutionInputs;
      layerProps: Array<LayerProps>;
      scheduleUserIds: Array<ObjectID>;
      expansionStart: Date;
      expansionEnd: Date;
    }

    const prepared: Array<PreparedSchedule> = [];
    const projectIds: Set<string> = new Set<string>();
    let earliestStart: Date | null = null;
    let latestEnd: Date | null = null;

    for (const scheduleId of scheduleIds) {
      const inputs: ScheduleResolutionInputs | undefined = inputsById.get(
        scheduleId.toString().toLowerCase(),
      );

      if (!inputs) {
        continue;
      }

      const { layerProps, scheduleUserIds } = this.buildLayerPropsFromRows({
        layers: inputs.layers,
        layerUsers: inputs.layerUsers,
        scheduleTimezone: inputs.schedule.timezone?.toString() || undefined,
        holidays: inputs.holidays,
      });

      const expansionStart: Date =
        layerProps.length > 0
          ? this.computeResolutionWindowStart(
              layerProps,
              options.windowStart,
              2,
            )
          : options.windowStart;

      const expansionEnd: Date =
        layerProps.length > 0
          ? this.computeResolutionWindowEndByPeriods(
              layerProps,
              options.windowEnd,
              2,
            )
          : options.windowEnd;

      if (inputs.schedule.projectId) {
        projectIds.add(inputs.schedule.projectId.toString());
      }

      if (
        !earliestStart ||
        OneUptimeDate.isBefore(expansionStart, earliestStart)
      ) {
        earliestStart = expansionStart;
      }

      if (!latestEnd || OneUptimeDate.isAfter(expansionEnd, latestEnd)) {
        latestEnd = expansionEnd;
      }

      prepared.push({
        inputs,
        layerProps,
        scheduleUserIds,
        expansionStart,
        expansionEnd,
      });
    }

    if (prepared.length === 0) {
      return [];
    }

    const allOverrides: Array<OnCallDutyPolicyUserOverride> =
      projectIds.size > 0 && earliestStart && latestEnd
        ? await this.loadOverridesForProjects({
            projectIds: Array.from(projectIds).map((id: string) => {
              return new ObjectID(id);
            }),
            windowStart: earliestStart,
            windowEnd: latestEnd,
          })
        : [];

    const results: Array<ResolvedShiftSegments> = [];

    /*
     * A schedule's expansion is synchronous work, on the one thread the API
     * and the ingest share. Between two schedules the event loop is handed
     * back once the work since it last was has taken the budget, so a batch
     * holds it for no longer than the budget and one schedule (#13532).
     */
    const budget: EventLoopBudget = new EventLoopBudget();

    for (const item of prepared) {
      if (budget.isSpent()) {
        await budget.handBack();
      }

      results.push(
        this.resolveScheduleInMemory({
          schedule: item.inputs.schedule,
          layers: item.inputs.layers,
          layerUsers: item.inputs.layerUsers,
          attachments: item.inputs.attachments,
          layerProps: item.layerProps,
          scheduleUserIds: item.scheduleUserIds,
          overrides: allOverrides,
          expansionStart: item.expansionStart,
          expansionEnd: item.expansionEnd,
          windowStart: options.windowStart,
          windowEnd: options.windowEnd,
          maxSimulationIterations: options.maxSimulationIterations,
        }),
      );
    }

    return results;
  }

  /*
   * Everything the resolver needs for a batch of schedules: each schedule
   * with its layers and their people in one snapshot (readLayersOfSchedules)
   * - so a feed, a reminder or the timeline never resolves half of a save
   * of a schedule's layers (#9316) - and, alongside it, the policies the
   * schedules are attached to. Schedules that do not exist simply have no
   * entry.
   */
  private async loadResolutionInputsForSchedules(
    scheduleIds: Array<ObjectID>,
  ): Promise<Map<string, ScheduleResolutionInputs>> {
    const [snapshot, attachments]: [
      Map<string, ScheduleLayersSnapshotEntry>,
      Array<OnCallDutyPolicyEscalationRuleSchedule>,
    ] = await Promise.all([
      this.readLayersOfSchedules(scheduleIds),
      OnCallDutyPolicyEscalationRuleScheduleService.findBy({
        query: {
          onCallDutyPolicyScheduleId: QueryHelper.any(scheduleIds),
        },
        select: {
          _id: true,
          onCallDutyPolicyScheduleId: true,
          onCallDutyPolicyId: true,
          onCallDutyPolicyEscalationRuleId: true,
          pageNextInRotation: true,
          updatedAt: true,
          onCallDutyPolicy: {
            name: true,
            _id: true,
          },
          onCallDutyPolicyEscalationRule: {
            name: true,
            _id: true,
            order: true,
          },
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      }),
    ]);

    const byId: Map<string, ScheduleResolutionInputs> = new Map<
      string,
      ScheduleResolutionInputs
    >();

    // The holidays of every calendar a layer of these schedules is off on, read once.
    const holidays: Map<
      string,
      Array<HolidayDates>
    > = await this.readHolidaysOfLayers(
      Array.from(snapshot.values()).flatMap(
        (
          entry: ScheduleLayersSnapshotEntry,
        ): Array<OnCallDutyPolicyScheduleLayer> => {
          return entry.layers;
        },
      ),
    );

    for (const [scheduleId, entry] of snapshot) {
      byId.set(scheduleId, {
        schedule: entry.schedule,
        layers: entry.layers,
        layerUsers: entry.layerUsers,
        attachments: [],
        holidays: holidays,
      });
    }

    for (const attachment of attachments) {
      /*
       * A rule that pages the next person in the schedule's rotation does
       * not page whoever is on call in it: their shifts are not on call for
       * that rule, and it gives the schedule no policy context of its own.
       */
      if (attachment.pageNextInRotation) {
        continue;
      }

      const entry: ScheduleResolutionInputs | undefined = byId.get(
        attachment.onCallDutyPolicyScheduleId?.toString().toLowerCase() || "",
      );
      if (entry) {
        entry.attachments.push(attachment);
      }
    }

    return byId;
  }

  /*
   * Every override (global AND policy-scoped) of the given projects that
   * overlaps [windowStart, windowEnd]. The per-schedule policy scoping and
   * member filtering happen in memory (see selectOverridesForSchedule), which
   * mirrors fetchOverridesForSchedule's query exactly but for many schedules
   * at once.
   */
  private async loadOverridesForProjects(data: {
    projectIds: Array<ObjectID>;
    windowStart: Date;
    windowEnd: Date;
  }): Promise<Array<OnCallDutyPolicyUserOverride>> {
    if (data.projectIds.length === 0) {
      return [];
    }

    return await OnCallDutyPolicyUserOverrideService.findBy({
      query: {
        projectId: QueryHelper.any(data.projectIds),
        startsAt: QueryHelper.lessThanEqualTo(data.windowEnd),
        endsAt: QueryHelper.greaterThanEqualTo(data.windowStart),
      },
      select: {
        _id: true,
        projectId: true,
        startsAt: true,
        endsAt: true,
        overrideUserId: true,
        routeAlertsToUserId: true,
        onCallDutyPolicyId: true,
        updatedAt: true,
      },
      /*
       * In the order overrides are used where they overlap - saved before
       * overlaps were refused (issue #7630): the one that starts first,
       * then the one added first (UserOverrideOverlap.compareUse), as
       * paging picks.
       */
      sort: {
        startsAt: SortOrder.Ascending,
        createdAt: SortOrder.Ascending,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * The in-memory twin of fetchOverridesForSchedule: the overrides of this
   * schedule's project that overlap the window, whose overridden user is a
   * schedule member, scoped to `policyId` (that policy's plus globals) or to
   * globals only when no policy context is given.
   */
  private selectOverridesForSchedule(data: {
    overrides: Array<OnCallDutyPolicyUserOverride>;
    projectId: string;
    scheduleUserIds: Set<string>;
    windowStart: Date;
    windowEnd: Date;
    policyId: string | undefined;
  }): Array<OnCallDutyPolicyUserOverride> {
    return data.overrides.filter((override: OnCallDutyPolicyUserOverride) => {
      if (override.projectId?.toString() !== data.projectId) {
        return false;
      }

      if (!override.startsAt || !override.endsAt) {
        return false;
      }

      if (
        OneUptimeDate.isAfter(override.startsAt, data.windowEnd) ||
        OneUptimeDate.isBefore(override.endsAt, data.windowStart)
      ) {
        return false;
      }

      if (
        !data.scheduleUserIds.has(override.overrideUserId?.toString() || "")
      ) {
        return false;
      }

      const overridePolicyId: string | undefined =
        override.onCallDutyPolicyId?.toString() || undefined;

      if (!overridePolicyId) {
        return true; // global
      }

      return Boolean(data.policyId) && overridePolicyId === data.policyId;
    });
  }

  /*
   * An override row as the resolution reads it: who is away, who covers -
   * null for a skip (UserOverrideUtil.isSkip) - when, and for which policy.
   */
  private toUserOverrideRecord(
    override: OnCallDutyPolicyUserOverride,
  ): UserOverrideRecord {
    return {
      overrideUserId: override.overrideUserId?.toString() || "",
      routeAlertsToUserId: override.routeAlertsToUserId?.toString() || null,
      startsAt: override.startsAt!,
      endsAt: override.endsAt!,
      onCallDutyPolicyId: override.onCallDutyPolicyId?.toString() || null,
    };
  }

  /*
   * The pure part of the resolver: given everything already loaded, expand
   * once and resolve the base context plus any policy variants.
   */
  private resolveScheduleInMemory(data: {
    schedule: OnCallDutyPolicySchedule;
    layers: Array<OnCallDutyPolicyScheduleLayer>;
    layerUsers: Array<OnCallDutyPolicyScheduleLayerUser>;
    attachments: Array<OnCallDutyPolicyEscalationRuleSchedule>;
    layerProps: Array<LayerProps>;
    scheduleUserIds: Array<ObjectID>;
    overrides: Array<OnCallDutyPolicyUserOverride>;
    expansionStart: Date;
    expansionEnd: Date;
    windowStart: Date;
    windowEnd: Date;
    maxSimulationIterations?: number | undefined;
  }): ResolvedShiftSegments {
    const scheduleId: string = data.schedule.id!.toString();
    const projectId: string = data.schedule.projectId?.toString() || "";

    // Distinct (policy, rule) attachments, stable order.
    const attachedPolicies: Array<MaterializedShiftPolicy> =
      this.toAttachedPolicies(data.attachments);

    const distinctPolicyIds: Array<string> = [];
    for (const policy of attachedPolicies) {
      if (!distinctPolicyIds.includes(policy.policyId)) {
        distinctPolicyIds.push(policy.policyId);
      }
    }

    // The roster rule: exactly one attached policy => resolve in its context.
    const baseContextPolicyId: string | undefined =
      distinctPolicyIds.length === 1 ? distinctPolicyIds[0] : undefined;

    /*
     * 1 + 2 + 3: one engine expansion over the widened window, resolved
     * below once per policy context (ScheduleResolution): the skips of each
     * context act on each layer before the merge, its covers after it.
     */
    let expansion: ExpandedLayers = { layers: [], truncated: false };

    if (data.layerProps.length > 0) {
      expansion = ScheduleResolution.expand(
        {
          layers: data.layerProps,
          calendarStartDate: data.expansionStart,
          calendarEndDate: data.expansionEnd,
        },
        data.maxSimulationIterations !== undefined
          ? { maxSimulationIterations: data.maxSimulationIterations }
          : undefined,
      );
    }

    const truncated: boolean = expansion.truncated;

    const hasEvents: boolean = expansion.layers.some((layer: ExpandedLayer) => {
      return layer.events.length > 0;
    });

    const scheduleUserIdSet: Set<string> = new Set<string>(
      data.scheduleUserIds.map((id: ObjectID) => {
        return id.toString();
      }),
    );

    // 4: overrides in the base (roster) context.
    const baseOverrideRows: Array<OnCallDutyPolicyUserOverride> =
      this.selectOverridesForSchedule({
        overrides: data.overrides,
        projectId,
        scheduleUserIds: scheduleUserIdSet,
        windowStart: data.expansionStart,
        windowEnd: data.expansionEnd,
        policyId: baseContextPolicyId,
      });

    const baseOverrides: Array<UserOverrideRecord> = baseOverrideRows.map(
      (override: OnCallDutyPolicyUserOverride) => {
        return this.toUserOverrideRecord(override);
      },
    );

    const participatingOverrideRows: Array<OnCallDutyPolicyUserOverride> = [
      ...baseOverrideRows,
    ];
    const participatingOverrides: Array<UserOverrideRecord> = [
      ...baseOverrides,
    ];

    const segments: Array<CalendarEvent> = this.filterEventsOverlappingWindow(
      ScheduleResolution.resolveExpanded(expansion, {
        overrides: baseOverrides,
        currentOnCallDutyPolicyId: baseContextPolicyId,
      }),
      data.windowStart,
      data.windowEnd,
    );

    // 5: policy variants.
    const policyVariants: Array<ResolvedPolicyVariant> = [];

    if (distinctPolicyIds.length >= 2 && hasEvents) {
      for (const policyId of distinctPolicyIds) {
        const scopedRows: Array<OnCallDutyPolicyUserOverride> =
          this.selectOverridesForSchedule({
            overrides: data.overrides,
            projectId,
            scheduleUserIds: scheduleUserIdSet,
            windowStart: data.expansionStart,
            windowEnd: data.expansionEnd,
            policyId,
          }).filter((override: OnCallDutyPolicyUserOverride) => {
            // Only the policy-scoped ones make this context differ.
            return Boolean(override.onCallDutyPolicyId);
          });

        if (scopedRows.length === 0) {
          continue;
        }

        const variantOverrideRows: Array<OnCallDutyPolicyUserOverride> = [
          ...scopedRows,
          ...baseOverrideRows,
        ];

        const variantOverrides: Array<UserOverrideRecord> =
          variantOverrideRows.map((override: OnCallDutyPolicyUserOverride) => {
            return this.toUserOverrideRecord(override);
          });

        for (const row of scopedRows) {
          participatingOverrideRows.push(row);
        }
        for (const record of variantOverrides.slice(0, scopedRows.length)) {
          participatingOverrides.push(record);
        }

        const variantSegments: Array<CalendarEvent> =
          this.filterEventsOverlappingWindow(
            ScheduleResolution.resolveExpanded(expansion, {
              overrides: variantOverrides,
              currentOnCallDutyPolicyId: policyId,
            }),
            data.windowStart,
            data.windowEnd,
          );

        const policyName: string =
          attachedPolicies.find((policy: MaterializedShiftPolicy) => {
            return policy.policyId === policyId;
          })?.policyName || "";

        policyVariants.push({
          policyId,
          policyName,
          segments: variantSegments,
        });
      }
    }

    // 6: lastModifiedAt — schedule row excluded.
    const lastModifiedAt: Date = this.computeLastModifiedAt({
      schedule: data.schedule,
      layers: data.layers,
      layerUsers: data.layerUsers,
      attachments: data.attachments,
      overrides: participatingOverrideRows,
    });

    const scheduleInfo: ResolvedScheduleInfo = {
      id: scheduleId,
      name: data.schedule.name || "",
      projectId,
      shiftConfigVersion: Service.toVersionNumber(
        data.schedule.shiftConfigVersion,
      ),
    };

    const timezone: string | undefined =
      data.schedule.timezone?.toString() || undefined;
    if (timezone) {
      scheduleInfo.timezone = timezone;
    }

    if (data.schedule.coversOnlyActiveHours === true) {
      scheduleInfo.coversOnlyActiveHours = true;
    }

    return {
      schedule: scheduleInfo,
      segments,
      policyVariants,
      attachedPolicies,
      layerProps: data.layerProps,
      scheduleUserIds: Array.from(scheduleUserIdSet),
      overrides: participatingOverrides,
      lastModifiedAt,
      truncated,
    };
  }

  private toAttachedPolicies(
    attachments: Array<OnCallDutyPolicyEscalationRuleSchedule>,
  ): Array<MaterializedShiftPolicy> {
    const seen: Set<string> = new Set<string>();
    const policies: Array<MaterializedShiftPolicy> = [];

    for (const attachment of attachments) {
      const policyId: string =
        attachment.onCallDutyPolicyId?.toString() ||
        attachment.onCallDutyPolicy?.id?.toString() ||
        "";
      const ruleId: string =
        attachment.onCallDutyPolicyEscalationRuleId?.toString() ||
        attachment.onCallDutyPolicyEscalationRule?.id?.toString() ||
        "";

      if (!policyId) {
        continue;
      }

      const key: string = `${policyId}:${ruleId}`;
      if (seen.has(key)) {
        continue;
      }
      seen.add(key);

      policies.push({
        policyId,
        policyName: attachment.onCallDutyPolicy?.name || "",
        ruleId,
        ruleName: attachment.onCallDutyPolicyEscalationRule?.name || "",
        ruleOrder: Service.toVersionNumber(
          attachment.onCallDutyPolicyEscalationRule?.order,
        ),
      });
    }

    policies.sort((a: MaterializedShiftPolicy, b: MaterializedShiftPolicy) => {
      if (a.policyName !== b.policyName) {
        return a.policyName < b.policyName ? -1 : 1;
      }
      if (a.policyId !== b.policyId) {
        return a.policyId < b.policyId ? -1 : 1;
      }
      if (a.ruleOrder !== b.ruleOrder) {
        return a.ruleOrder - b.ruleOrder;
      }
      return a.ruleId < b.ruleId ? -1 : a.ruleId > b.ruleId ? 1 : 0;
    });

    return policies;
  }

  private computeLastModifiedAt(data: {
    schedule: OnCallDutyPolicySchedule;
    layers: Array<{ updatedAt?: Date | undefined }>;
    layerUsers: Array<{ updatedAt?: Date | undefined }>;
    attachments: Array<{ updatedAt?: Date | undefined }>;
    overrides: Array<{ updatedAt?: Date | undefined }>;
  }): Date {
    let latest: Date | null = null;

    const consider: (value: Date | undefined) => void = (
      value: Date | undefined,
    ): void => {
      if (!value) {
        return;
      }
      const asDate: Date = value instanceof Date ? value : new Date(value);
      if (Number.isNaN(asDate.getTime())) {
        return;
      }
      if (!latest || asDate.getTime() > latest.getTime()) {
        latest = asDate;
      }
    };

    for (const rows of [
      data.layers,
      data.layerUsers,
      data.attachments,
      data.overrides,
    ]) {
      for (const row of rows) {
        consider(row.updatedAt);
      }
    }

    if (latest) {
      return latest;
    }

    /*
     * Nothing configured yet (no layers, no attachments): fall back to when
     * the schedule was CREATED — stable, unlike its updatedAt — and finally
     * to the epoch so the value is always a valid instant.
     */
    if (data.schedule.createdAt) {
      const created: Date = new Date(data.schedule.createdAt);
      if (!Number.isNaN(created.getTime())) {
        return created;
      }
    }

    return new Date(0);
  }

  private filterEventsOverlappingWindow(
    events: Array<CalendarEvent>,
    windowStart: Date,
    windowEnd: Date,
  ): Array<CalendarEvent> {
    return events.filter((event: CalendarEvent) => {
      if (!event || !event.start || !event.end) {
        return false;
      }
      return (
        event.start.getTime() < windowEnd.getTime() &&
        event.end.getTime() > windowStart.getTime()
      );
    });
  }

  /*
   * Whether two rosters are the same: the same people on call and next, at
   * the same times, in the same turn (rosterTurnKey, #11270). Nobody and
   * nobody are the same; so are no time and no time, and no turn and no
   * turn - a turn left out is none.
   */
  public static isSameRoster(
    a: {
      currentUserIdOnRoster: ObjectID | null;
      rosterHandoffAt: Date | null;
      nextUserIdOnRoster: ObjectID | null;
      nextHandOffTimeAt: Date | null;
      rosterStartAt: Date | null;
      nextRosterStartAt: Date | null;
      rosterTurnKey?: string | null | undefined;
      rosterOffHoursUntil?: Date | null | undefined;
    },
    b: {
      currentUserIdOnRoster: ObjectID | null;
      rosterHandoffAt: Date | null;
      nextUserIdOnRoster: ObjectID | null;
      nextHandOffTimeAt: Date | null;
      rosterStartAt: Date | null;
      nextRosterStartAt: Date | null;
      rosterTurnKey?: string | null | undefined;
      rosterOffHoursUntil?: Date | null | undefined;
    },
  ): boolean {
    return (
      Service.isSameUser(a.currentUserIdOnRoster, b.currentUserIdOnRoster) &&
      Service.isSameUser(a.nextUserIdOnRoster, b.nextUserIdOnRoster) &&
      Service.isSameRosterTime(a.rosterHandoffAt, b.rosterHandoffAt) &&
      Service.isSameRosterTime(a.nextHandOffTimeAt, b.nextHandOffTimeAt) &&
      Service.isSameRosterTime(a.rosterStartAt, b.rosterStartAt) &&
      Service.isSameRosterTime(a.nextRosterStartAt, b.nextRosterStartAt) &&
      (a.rosterTurnKey || null) === (b.rosterTurnKey || null) &&
      // Off hours until a moment, or a gap (#12654).
      Service.isSameRosterTime(a.rosterOffHoursUntil, b.rosterOffHoursUntil)
    );
  }

  // Whether two roster times are the same moment (none and none are).
  public static isSameRosterTime(
    a: Date | string | null | undefined,
    b: Date | string | null | undefined,
  ): boolean {
    if (!a || !b) {
      return !a && !b;
    }

    const aTime: number = OneUptimeDate.fromString(a).getTime();
    const bTime: number = OneUptimeDate.fromString(b).getTime();

    return aTime === bTime || (isNaN(aTime) && isNaN(bTime));
  }

  // Whether two roster users are the same person (nobody and nobody are).
  public static isSameUser(
    a: ObjectID | null | undefined,
    b: ObjectID | null | undefined,
  ): boolean {
    return (
      (a?.toString() || "").toLowerCase() ===
      (b?.toString() || "").toLowerCase()
    );
  }

  private static toVersionNumber(value: unknown): number {
    const parsed: number =
      typeof value === "number" ? value : parseInt(String(value ?? ""), 10);
    return Number.isFinite(parsed) && parsed >= 0 ? parsed : 0;
  }

  /*
   * ---------------------------------------------------------------------------
   * Change propagation — shiftConfigVersion, feed caches, listeners.
   * ---------------------------------------------------------------------------
   */

  /**
   * Atomically add one to shiftConfigVersion of each schedule, in a single
   * UPDATE per schedule (`SET col = COALESCE(col, 0) + 1`, no hooks, no
   * optimistic-lock bump — see atomicAddToColumnsByIdWithoutHooks). Best
   * effort: a failure is logged and never thrown, because this runs inside
   * the CRUD hooks of the user's edit and must not fail it.
   *
   * NEVER call this from refreshCurrentUserIdAndHandoffTimeInSchedule: the
   * roster refresh runs every handoff and touches no configuration, and the
   * version is what calendar clients see as SEQUENCE — bumping it there would
   * make every feed look edited every rotation period.
   */
  @CaptureSpan()
  public async bumpShiftConfigVersion(
    scheduleIds: Array<ObjectID>,
  ): Promise<void> {
    for (const scheduleId of OnCallShiftChangeListeners.dedupe(scheduleIds)) {
      try {
        await this.atomicAddToColumnsByIdWithoutHooks({
          id: scheduleId,
          add: { shiftConfigVersion: 1 },
        });
      } catch (err) {
        logger.error(
          `Error bumping shiftConfigVersion for schedule ${scheduleId.toString()} (best-effort).`,
        );
        logger.error(err);
      }
    }
  }

  /**
   * The schedules in `projectId` whose layers include any of `userIds` —
   * the query refreshRostersForUserInProject uses, batched. Root read.
   */
  @CaptureSpan()
  public async getScheduleIdsForUsersInProject(data: {
    projectId: ObjectID;
    userIds: Array<ObjectID>;
  }): Promise<Array<ObjectID>> {
    const userIds: Array<ObjectID> = OnCallShiftChangeListeners.dedupe(
      data.userIds,
    );

    if (userIds.length === 0) {
      return [];
    }

    const layerUsers: Array<OnCallDutyPolicyScheduleLayerUser> =
      await OnCallDutyPolicyScheduleLayerUserService.findBy({
        query: {
          projectId: data.projectId,
          userId: QueryHelper.any(userIds),
        },
        select: {
          onCallDutyPolicyScheduleId: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    return OnCallShiftChangeListeners.dedupe(
      layerUsers
        .map((layerUser: OnCallDutyPolicyScheduleLayerUser) => {
          return layerUser.onCallDutyPolicyScheduleId;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        }),
    );
  }

  /**
   * What every configuration hook calls after the roster refresh:
   *   1. bump shiftConfigVersion of the affected schedules (SEQUENCE / cache key),
   *   2. purge the calendar-feed caches of those schedules and of the users
   *      the change names directly,
   *   3. tell the shift-change listeners (the reminder change pass) which
   *      schedules and users to look at again — delivered in the background,
   *      never awaited, never allowed to fail the edit.
   * Never throws.
   */
  @CaptureSpan()
  public async propagateShiftConfigChange(
    change: ShiftConfigChange,
  ): Promise<void> {
    try {
      const scheduleIds: Array<ObjectID> = OnCallShiftChangeListeners.dedupe(
        change.scheduleIds,
      );
      const explicitUserIds: Array<ObjectID> =
        OnCallShiftChangeListeners.dedupe(change.userIds || []);

      if (scheduleIds.length > 0 && !change.skipVersionBump) {
        await this.bumpShiftConfigVersion(scheduleIds);
      }

      for (const scheduleId of scheduleIds) {
        try {
          await OnCallCalendarFeedCache.purgeForSchedule(scheduleId.toString());
        } catch (err) {
          logger.error(err);
        }
      }

      if (change.projectId) {
        for (const userId of explicitUserIds) {
          try {
            await OnCallCalendarFeedCache.purgeForUser(
              change.projectId.toString(),
              userId.toString(),
            );
          } catch (err) {
            logger.error(err);
          }
        }
      }

      let userIds: Array<ObjectID> = explicitUserIds;

      if (scheduleIds.length > 0) {
        try {
          const members: Array<OnCallDutyPolicyScheduleLayerUser> =
            await OnCallDutyPolicyScheduleLayerUserService.findBy({
              query: {
                onCallDutyPolicyScheduleId: QueryHelper.any(scheduleIds),
              },
              select: {
                userId: true,
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              props: {
                isRoot: true,
              },
            });

          userIds = OnCallShiftChangeListeners.dedupe([
            ...explicitUserIds,
            ...members
              .map((member: OnCallDutyPolicyScheduleLayerUser) => {
                return member.userId;
              })
              .filter((id: ObjectID | undefined): id is ObjectID => {
                return Boolean(id);
              }),
          ]);
        } catch (err) {
          logger.error(
            "Error loading schedule members for the shift-change event (best-effort).",
          );
          logger.error(err);
        }
      }

      const event: OnCallShiftChangeEvent =
        OnCallShiftChangeListeners.buildEvent({
          projectId: change.projectId,
          scheduleIds,
          userIds,
          reason: change.reason,
        });

      // Background delivery; notify never rejects, the catch is belt-and-braces.
      OnCallShiftChangeListeners.notify(event).catch((err: Error) => {
        logger.error(err);
      });
    } catch (err) {
      logger.error(
        "Error propagating an on-call configuration change (best-effort).",
      );
      logger.error(err);
    }
  }

  private async fetchOverridesForSchedule(data: {
    projectId: ObjectID;
    scheduleUserIds: Array<ObjectID>;
    windowStart: Date;
    windowEnd: Date;
    currentOnCallDutyPolicyId?: ObjectID | undefined;
  }): Promise<Array<UserOverrideRecord>> {
    if (data.scheduleUserIds.length === 0) {
      return [];
    }

    /*
     * When a policy context is provided, include overrides scoped to that
     * policy plus global overrides. Without a policy context (e.g. schedule
     * roster refresh, dashboard preview, incoming-call routing), only global
     * overrides apply — a policy-specific override from one policy must not
     * affect schedule resolution for a different policy.
     */
    const overrides: Array<OnCallDutyPolicyUserOverride> =
      await OnCallDutyPolicyUserOverrideService.findBy({
        query: {
          projectId: data.projectId,
          startsAt: QueryHelper.lessThanEqualTo(data.windowEnd),
          endsAt: QueryHelper.greaterThanEqualTo(data.windowStart),
          onCallDutyPolicyId: data.currentOnCallDutyPolicyId
            ? QueryHelper.equalToOrNull(data.currentOnCallDutyPolicyId)
            : QueryHelper.isNull(),
        },
        select: {
          startsAt: true,
          endsAt: true,
          overrideUserId: true,
          routeAlertsToUserId: true,
          onCallDutyPolicyId: true,
        },
        // As loadOverridesForProjects orders them.
        sort: {
          startsAt: SortOrder.Ascending,
          createdAt: SortOrder.Ascending,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const scheduleUserIdSet: Set<string> = new Set<string>(
      data.scheduleUserIds.map((id: ObjectID) => {
        return id.toString();
      }),
    );

    return overrides
      .filter((o: OnCallDutyPolicyUserOverride) => {
        const overrideUserId: string = o.overrideUserId?.toString() || "";
        return scheduleUserIdSet.has(overrideUserId);
      })
      .map((o: OnCallDutyPolicyUserOverride): UserOverrideRecord => {
        return this.toUserOverrideRecord(o);
      });
  }

  /*
   * Compute how far out to resolve calendar events. Returns at least 1 year
   * from `from`, but extends far enough to contain (getNumberOfEvents + 1)
   * rotation periods for the slowest layer, so multi-year rotations still yield
   * a current and next event.
   */
  private computeResolutionWindowEnd(
    layerProps: Array<LayerProps>,
    from: Date,
    getNumberOfEvents: number,
  ): Date {
    const periodsNeeded: number = Math.max(2, getNumberOfEvents + 1);

    let windowEnd: Date = from;
    let anyLayerRestricted: boolean = false;

    for (const layer of layerProps) {
      if (this.isLayerRestricted(layer)) {
        anyLayerRestricted = true;
      }

      const recurring: Recurring | null = this.readSteppableRotation(layer);

      if (!recurring) {
        continue;
      }

      let candidate: Date = from;
      for (let i: number = 0; i < periodsNeeded; i++) {
        candidate = Recurring.getNextDateInterval(candidate, recurring);
      }

      if (OneUptimeDate.isAfter(candidate, windowEnd)) {
        windowEnd = candidate;
      }
    }

    /*
     * Floor the window. Restricted layers can have long coverage gaps (a
     * weekend-only or business-hours restriction), so the next COVERED event may
     * be far past the naive (getNumberOfEvents + 1)-period horizon — keep a
     * generous 1-year floor for them so a current/next user is still found.
     * UNRESTRICTED layers produce exactly one event per rotation period, so the
     * per-layer candidate above already spans the events we need; flooring those
     * at a full year forced a fast (hourly/daily) rotation to materialize
     * thousands of events on every resolution, and getMultiLayerEvents then ran
     * an O(n^2) overlap merge over them — a real worker stall (audit H2). For
     * unrestricted layers a small 1-day floor is ample margin.
     */
    /*
     * Margins, not calendar days: a year on UTC's calendar and a day of 24
     * hours, the same on every server (issue #8473).
     */
    const floor: Date = anyLayerRestricted
      ? OneUptimeDate.addRemoveYears(from, 1, "UTC")
      : OneUptimeDate.addRemoveDurationInDays(from, 1);

    if (OneUptimeDate.isBefore(windowEnd, floor)) {
      windowEnd = floor;
    }

    return windowEnd;
  }

  /*
   * True when the layer carries an active (non-None) restriction. Handles both a
   * hydrated RestrictionTimes instance and the raw serialized JSON form
   * ({ _type, value: { restrictionType } }), read as the engine reads it -
   * either spelling of the key (#11269) - so it is safe regardless of where
   * the LayerProps came from.
   */
  private isLayerRestricted(layer: LayerProps): boolean {
    const rt: unknown = layer.restrictionTimes;
    if (!rt) {
      return false;
    }

    try {
      return (
        RestrictionTimes.fromJSON(rt as JSONObject | RestrictionTimes)
          .restrictionType !== RestrictionType.None
      );
    } catch {
      return false;
    }
  }

  /*
   * A layer's rotation as the window sizing steps it: as the engine steps
   * it, which reads an interval type it does not know as days. Stepped
   * through Recurring.getNextDateInterval, such a type threw, and the
   * roster refresh failed every minute for the schedule - nobody told who
   * was on call - while pages went out (#11269). Null for no rotation, or
   * one that cannot be read.
   */
  private readSteppableRotation(layer: LayerProps): Recurring | null {
    if (!layer.rotation) {
      return null;
    }

    let recurring: Recurring;

    try {
      recurring =
        layer.rotation instanceof Recurring
          ? layer.rotation
          : Recurring.fromJSON(layer.rotation as any);
    } catch {
      return null;
    }

    if (Recurring.isIntervalType(recurring.intervalType)) {
      return recurring;
    }

    const asDays: Recurring = new Recurring();
    asDays.intervalType = EventInterval.Day;
    asDays.intervalCount = recurring.intervalCount;
    return asDays;
  }

  /*
   * Mirror of computeResolutionWindowEnd, stepping BACKWARDS: the earliest of
   * `from` minus `periodsBack` rotation periods across the layers (at least a
   * day). Used to recover the true, un-clamped start of the current coverage
   * window for rosterStartAt (audit F12).
   */
  private computeResolutionWindowStart(
    layerProps: Array<LayerProps>,
    from: Date,
    periodsBack: number,
  ): Date {
    let windowStart: Date = OneUptimeDate.addRemoveDurationInDays(from, -1);

    for (const layer of layerProps) {
      const recurring: Recurring | null = this.readSteppableRotation(layer);

      if (!recurring) {
        continue;
      }

      let candidate: Date = from;
      for (let i: number = 0; i < periodsBack; i++) {
        candidate = Recurring.getNextDateInterval(candidate, recurring, true);
      }

      if (OneUptimeDate.isBefore(candidate, windowStart)) {
        windowStart = candidate;
      }
    }

    return windowStart;
  }

  /*
   * Mirror of computeResolutionWindowStart, stepping FORWARDS: the latest of
   * `from` plus `periodsForward` rotation periods across the layers (at least
   * a day). The calendar-feed resolver widens its expansion this far past the
   * requested window so the last overlapping segment carries its true end
   * instead of the engine's clamp to the window edge.
   */
  private computeResolutionWindowEndByPeriods(
    layerProps: Array<LayerProps>,
    from: Date,
    periodsForward: number,
  ): Date {
    let windowEnd: Date = OneUptimeDate.addRemoveDurationInDays(from, 1);

    for (const layer of layerProps) {
      const recurring: Recurring | null = this.readSteppableRotation(layer);

      if (!recurring) {
        continue;
      }

      let candidate: Date = from;
      for (let i: number = 0; i < periodsForward; i++) {
        candidate = Recurring.getNextDateInterval(candidate, recurring);
      }

      if (OneUptimeDate.isAfter(candidate, windowEnd)) {
        windowEnd = candidate;
      }
    }

    return windowEnd;
  }

  public async getEventByIndexInSchedule(data: {
    scheduleId: ObjectID;
    getNumberOfEvents: number; // which event would you like to get. First event, second event, etc.
    onCallDutyPolicyId?: ObjectID | undefined;
    // Shared with the other calls of one go (ScheduleLayerReads).
    layerReads?: ScheduleLayerReads | undefined;
  }): Promise<Array<CalendarEvent>> {
    logger.debug(
      "getEventByIndexInSchedule called with data: " +
        JSON.stringify({
          scheduleId: data.scheduleId,
          getNumberOfEvents: data.getNumberOfEvents,
          onCallDutyPolicyId: data.onCallDutyPolicyId,
        }),
      {
        onCallDutyPolicyScheduleId: data.scheduleId.toString(),
      } as LogAttributes,
    );

    const { layerProps, projectId, scheduleUserIds } =
      await this.readScheduleLayerProps(data.scheduleId, data.layerReads);

    logger.debug("Layer properties fetched: " + JSON.stringify(layerProps), {
      onCallDutyPolicyScheduleId: data.scheduleId.toString(),
    } as LogAttributes);

    if (layerProps.length === 0) {
      logger.debug(
        "No layers found for scheduleId: " + data.scheduleId.toString(),
        {
          onCallDutyPolicyScheduleId: data.scheduleId.toString(),
        } as LogAttributes,
      );
      return [];
    }

    const currentStartTime: Date = OneUptimeDate.getCurrentDate();
    logger.debug("Current start time: " + currentStartTime.toISOString(), {
      onCallDutyPolicyScheduleId: data.scheduleId.toString(),
    } as LogAttributes);

    /*
     * Size the resolution window from the layers' rotations rather than a fixed
     * 1 year. A rotation period longer than a year (e.g. a 3-year rotation)
     * would otherwise clamp the current event's end to now+1yr and report a
     * bogus handoff time with no "next" user. The window is at least 1 year and
     * large enough to contain the requested number of events for the slowest
     * layer.
     */
    const currentEndTime: Date = this.computeResolutionWindowEnd(
      layerProps,
      currentStartTime,
      data.getNumberOfEvents,
    );
    logger.debug("Current end time: " + currentEndTime.toISOString(), {
      onCallDutyPolicyScheduleId: data.scheduleId.toString(),
    } as LogAttributes);

    const numberOfEventsToGet: number = data.getNumberOfEvents;
    logger.debug("Number of events to get: " + numberOfEventsToGet, {
      onCallDutyPolicyScheduleId: data.scheduleId.toString(),
    } as LogAttributes);

    const events: Array<CalendarEvent> = await this.resolveSchedule({
      layerProps,
      projectId,
      scheduleUserIds,
      windowStart: currentStartTime,
      windowEnd: currentEndTime,
      onCallDutyPolicyId: data.onCallDutyPolicyId,
      getNumberOfEvents: numberOfEventsToGet,
    });

    logger.debug("Events fetched: " + JSON.stringify(events), {
      onCallDutyPolicyScheduleId: data.scheduleId.toString(),
    } as LogAttributes);

    return events;
  }

  /*
   * Who is on call in the schedule right now - the person a page goes to,
   * with any override applied once (UserOverrideUtil).
   */
  @CaptureSpan()
  public async getCurrentUserIdInSchedule(
    scheduleId: ObjectID,
    options?: { onCallDutyPolicyId?: ObjectID | undefined } | undefined,
  ): Promise<ObjectID | null> {
    const onCall: CurrentOnCallInSchedule | null =
      await this.getCurrentOnCallInSchedule(scheduleId, options);

    return onCall ? onCall.userId : null;
  }

  /*
   * WHO IS ON CALL IN A SCHEDULE - THE CALL TO MAKE.
   *
   * Who is on call in the schedule right now (or at `at`), the way a page
   * is routed: layers, people who are away skipped in their rotations,
   * layer priority, then named covers (ScheduleResolution). Null when
   * nobody is - no layers, off-hours with nothing below, or everybody who
   * could be is away.
   *
   * While an override puts somebody else in a layer user's place, it also
   * says whom they cover: a page goes to `userId`; `coveredUserId` is who
   * the rotation names, for the escalation and the incoming call routing to
   * fall back to when the substitute is no longer a member of the project,
   * as they do for an override of a user named on a rule. `isSkip` says the
   * rotation picked the substitute, and `coveredUntil` when the person
   * covered is back.
   *
   * Pass `onCallDutyPolicyId` to apply that policy's own overrides as well
   * as the global ones, as paging through that policy does; without it,
   * only global overrides apply.
   *
   * The layers and their people are read in one snapshot: a save of them
   * landing meanwhile is seen whole or not at all (#9316). Pass
   * `layerReads` to share that read with the other calls of one go
   * (ScheduleLayerReads).
   */
  @CaptureSpan()
  public async getCurrentOnCallInSchedule(
    scheduleId: ObjectID,
    options?:
      | {
          onCallDutyPolicyId?: ObjectID | undefined;
          // The moment to answer for; now when left out.
          at?: Date | undefined;
          layerReads?: ScheduleLayerReads | undefined;
        }
      | undefined,
  ): Promise<CurrentOnCallInSchedule | null> {
    const { layerProps, projectId, scheduleUserIds } =
      await this.readScheduleLayerProps(scheduleId, options?.layerReads);

    if (layerProps.length === 0) {
      return null;
    }

    const currentStartTime: Date =
      options?.at || OneUptimeDate.getCurrentDate();
    const currentEndTime: Date = OneUptimeDate.addRemoveSeconds(
      currentStartTime,
      1,
    );

    const events: Array<CalendarEvent> = await this.resolveSchedule({
      layerProps,
      projectId,
      scheduleUserIds,
      windowStart: currentStartTime,
      windowEnd: currentEndTime,
      onCallDutyPolicyId: options?.onCallDutyPolicyId,
      getNumberOfEvents: 1,
    });

    const currentEvent: CalendarEvent | null = events[0] || null;

    if (!currentEvent) {
      return null;
    }

    const userId: string | undefined = currentEvent?.title; // this is user id in string.

    if (!userId) {
      return null;
    }

    const override: OverrideEventMeta | null =
      UserOverrideUtil.getOverrideMeta(currentEvent);

    const coveredUserId: string | null =
      override?.originalUserId && override.originalUserId !== userId
        ? override.originalUserId
        : null;

    return {
      userId: new ObjectID(userId),
      coveredUserId: coveredUserId ? new ObjectID(coveredUserId) : null,
      isSkip: Boolean(coveredUserId && UserOverrideUtil.isSkipMeta(override)),
      coveredUntil:
        coveredUserId && override?.overrideEndsAt
          ? OneUptimeDate.fromString(override.overrideEndsAt)
          : null,
    };
  }

  /*
   * WHETHER A SCHEDULE IS IN ITS OFF HOURS NOW (or at `at`), AND WHEN ITS
   * ON-CALL HOURS BEGIN (#12654): what a page that found nobody on call in
   * it asks. Only a schedule that covers only its layers' active hours
   * (coversOnlyActiveHours) has off hours: outside its on-call hours nobody
   * is meant to be on call, and a page waits for them to begin rather than
   * ending having notified nobody (OnCallEscalationAdvance). Never off hours
   * for one that covers around the clock, nor for one with no layers.
   *
   * Pass `layerReads` to work it out from the same read of the layers as
   * the other calls of one go (ScheduleLayerReads).
   */
  @CaptureSpan()
  public async getOffHoursInSchedule(
    scheduleId: ObjectID,
    options?:
      | {
          at?: Date | undefined;
          layerReads?: ScheduleLayerReads | undefined;
        }
      | undefined,
  ): Promise<OffHoursAt> {
    const { layerProps, coversOnlyActiveHours } =
      await this.readScheduleLayerProps(scheduleId, options?.layerReads);

    return ScheduleOnCallHours.getOffHoursAt({
      coversOnlyActiveHours: coversOnlyActiveHours,
      layers: layerProps,
      at: options?.at || OneUptimeDate.getCurrentDate(),
    });
  }

  /*
   * WHO IS NEXT IN THE SCHEDULE'S ROTATION - THE CALL TO MAKE.
   *
   * What an escalation rule's "Next in rotation" of a schedule pages: the
   * person after whoever is on call right now (or at `at`), in the same
   * rotation, passing over anyone who is away and whoever is on call
   * already (ScheduleResolution.resolveNextInRotation). Null when nobody is
   * on call at all - a gap, as for a page to the schedule itself; a result
   * with no nextUserId when somebody is on call but nobody is next: the
   * rotation has nobody else in it, or everybody else in it is away.
   *
   * Pass `onCallDutyPolicyId` to apply that policy's own overrides as well
   * as the global ones, as paging through that policy does. Pass
   * `layerReads` to work it out from the same read of the layers as the
   * other calls of one go - a level paging the schedule's on-call person
   * too (ScheduleLayerReads).
   */
  @CaptureSpan()
  public async getNextInRotationInSchedule(
    scheduleId: ObjectID,
    options?:
      | {
          onCallDutyPolicyId?: ObjectID | undefined;
          // The moment to answer for; now when left out.
          at?: Date | undefined;
          layerReads?: ScheduleLayerReads | undefined;
        }
      | undefined,
  ): Promise<NextInRotationInSchedule | null> {
    const { layerProps, projectId, scheduleUserIds } =
      await this.readScheduleLayerProps(scheduleId, options?.layerReads);

    if (layerProps.length === 0) {
      return null;
    }

    const at: Date = options?.at || OneUptimeDate.getCurrentDate();

    const expansion: ExpandedLayers = ScheduleResolution.expand({
      layers: layerProps,
      calendarStartDate: at,
      calendarEndDate: OneUptimeDate.addRemoveSeconds(at, 1),
    });

    const hasEvents: boolean = expansion.layers.some((layer: ExpandedLayer) => {
      return layer.events.length > 0;
    });

    if (!hasEvents) {
      return null;
    }

    // Everybody's time away: who is skipped, covered, or passed over as next.
    const overrides: Array<UserOverrideRecord> = projectId
      ? await this.fetchOverridesForSchedule({
          projectId: projectId,
          scheduleUserIds: scheduleUserIds,
          windowStart: at,
          windowEnd: OneUptimeDate.addRemoveSeconds(at, 1),
          currentOnCallDutyPolicyId: options?.onCallDutyPolicyId,
        })
      : [];

    const next: NextInRotation | null =
      ScheduleResolution.resolveNextInRotationExpanded(expansion, {
        at: at,
        overrides: overrides,
        currentOnCallDutyPolicyId: options?.onCallDutyPolicyId?.toString(),
      });

    if (!next) {
      return null;
    }

    return {
      onCallUserId: new ObjectID(next.onCallUserId),
      nextUserId: next.nextUserId ? new ObjectID(next.nextUserId) : null,
      layerName: next.layerName?.trim() || null,
    };
  }

  /*
   * Who is on call in a schedule over [windowStart, windowEnd], from its
   * layer props: the layers expanded, then - when anybody is on call at all
   * - the overrides of its people read and applied in the policy's context
   * (ScheduleResolution). The overrides are read only when there is
   * somebody to override, as they always were.
   */
  private async resolveSchedule(data: {
    layerProps: Array<LayerProps>;
    projectId: ObjectID | null;
    scheduleUserIds: Array<ObjectID>;
    windowStart: Date;
    windowEnd: Date;
    onCallDutyPolicyId?: ObjectID | undefined;
    getNumberOfEvents?: number | undefined;
  }): Promise<Array<CalendarEvent>> {
    const expansion: ExpandedLayers = ScheduleResolution.expand({
      layers: data.layerProps,
      calendarStartDate: data.windowStart,
      calendarEndDate: data.windowEnd,
    });

    const hasEvents: boolean = expansion.layers.some((layer: ExpandedLayer) => {
      return layer.events.length > 0;
    });

    const overrides: Array<UserOverrideRecord> =
      data.projectId && hasEvents
        ? await this.fetchOverridesForSchedule({
            projectId: data.projectId,
            scheduleUserIds: data.scheduleUserIds,
            windowStart: data.windowStart,
            windowEnd: data.windowEnd,
            currentOnCallDutyPolicyId: data.onCallDutyPolicyId,
          })
        : [];

    return ScheduleResolution.resolveExpanded(expansion, {
      overrides,
      currentOnCallDutyPolicyId: data.onCallDutyPolicyId?.toString(),
      getNumberOfEvents: data.getNumberOfEvents,
    });
  }
}

export default new Service();
