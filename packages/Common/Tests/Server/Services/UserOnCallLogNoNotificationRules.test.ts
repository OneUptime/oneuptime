import UserOnCallLogService, {
  NOT_A_PROJECT_MEMBER_STATUS_MESSAGE,
  isImmediateRule,
  isSamePagingRuleCell,
} from "../../../Server/Services/UserOnCallLogService";
import ProjectMembership from "../../../Server/Utils/TeamMember/ProjectMembership";
import logger from "../../../Server/Utils/Logger";
import UserNotificationRuleService, {
  FallbackNotificationOutcome,
} from "../../../Server/Services/UserNotificationRuleService";
import OnCallDutyPolicyExecutionLogTimelineService from "../../../Server/Services/OnCallDutyPolicyExecutionLogTimelineService";
import IncidentService from "../../../Server/Services/IncidentService";
import AlertService from "../../../Server/Services/AlertService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import Project from "../../../Models/DatabaseModels/Project";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import Model from "../../../Models/DatabaseModels/UserOnCallLog";
import UserNotificationRule from "../../../Models/DatabaseModels/UserNotificationRule";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import OnCallDutyExecutionLogTimelineStatus from "../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";
import UserNotificationExecutionStatus from "../../../Types/UserNotification/UserNotificationExecutionStatus";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import { expectUserIdWhileMember } from "../TestingUtils/MembershipCondition";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * UserOnCallLogService.onCreateSuccess is the moment a page is actually routed
 * to a human. A UserOnCallLog row is written by the escalation machinery, and
 * this hook decides whether the responder's phone rings.
 *
 * The branch these tests are mostly about USED to be a dead-end. When the
 * responder had ZERO UserNotificationRule rows matching (ruleType x severity),
 * the hook wrote `Error` plus a status message onto the log and onto the on-call
 * timeline, and RETURNED. Nothing was sent. Nobody was emailed. The escalation
 * timer kept running as if the person had simply chosen not to acknowledge. That
 * is Gap C in Docs/Internal/Roadmap/OnCallNotificationReadiness.md.
 *
 * GAP C CLOSED IN PHASE 1. The zero-rule branch now asks three questions in
 * order, and section (A) below pins all three:
 *
 *   1. Is there an isOptOut row for this exact (ruleType x severity)? Then the
 *      silence was asked for: status Completed, timeline Skipped, nothing sent.
 *   2. Has the project set disableOnCallNotificationFallback? Then it wants the
 *      old behaviour, and it gets it verbatim - the same Error, the same
 *      sentence. That path is the reason the exact
 *      "No notification rules found for this user..." string is still pinned
 *      here, character for character.
 *   3. Otherwise: the verified-method fallback. Delivered => status Executing
 *      plus "notified via fallback (<channels>)" and a Notification Sent
 *      timeline row. Nothing verified to deliver on => a loud, terminal Error
 *      that names the responder and says where to fix it.
 *
 * The rest of the file pins the surrounding machinery the fallback has to keep
 * working: which severity id is threaded into the rule count for each of the
 * four trigger kinds, the exact option bag handed to
 * executeNotificationRuleItem, the event-type -> rule-type mapping, the
 * execution-status -> timeline-status translation in onUpdateSuccess, and the
 * unconditional `status = Scheduled` stamp in onBeforeCreate.
 *
 * No database is touched: every persistence call is a jest.spyOn stub, and the
 * protected hooks are invoked directly through a cast, exactly as the
 * neighbouring UserOnCallLog / TeamMember characterisation tests do.
 */

const LOG_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const USER_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const TIMELINE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const EXECUTION_LOG_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const POLICY_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const ESCALATION_RULE_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const TEAM_ID: ObjectID = new ObjectID("88888888-8888-4888-8888-888888888888");
const SCHEDULE_ID: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);

const INCIDENT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const ALERT_ID: ObjectID = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
const ALERT_EPISODE_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const INCIDENT_EPISODE_ID: ObjectID = new ObjectID(
  "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
);

const INCIDENT_SEVERITY_ID: ObjectID = new ObjectID(
  "e1e1e1e1-e1e1-4e1e-8e1e-e1e1e1e1e1e1",
);
const ALERT_SEVERITY_ID: ObjectID = new ObjectID(
  "e2e2e2e2-e2e2-4e2e-8e2e-e2e2e2e2e2e2",
);
const EPISODE_ALERT_SEVERITY_ID: ObjectID = new ObjectID(
  "e3e3e3e3-e3e3-4e3e-8e3e-e3e3e3e3e3e3",
);
const EPISODE_INCIDENT_SEVERITY_ID: ObjectID = new ObjectID(
  "e4e4e4e4-e4e4-4e4e-8e4e-e4e4e4e4e4e4",
);

const RULE_A_ID: ObjectID = new ObjectID(
  "f1f1f1f1-f1f1-4f1f-8f1f-f1f1f1f1f1f1",
);
const RULE_B_ID: ObjectID = new ObjectID(
  "f2f2f2f2-f2f2-4f2f-8f2f-f2f2f2f2f2f2",
);

/*
 * The literal the pre-fallback dead-end wrote, and still the literal written on
 * the ONE path that asks for the old behaviour:
 * project.disableOnCallNotificationFallback. Copied character-for-character from
 * UserOnCallLogService's NO_NOTIFICATION_RULES_STATUS_MESSAGE - it is written to
 * both the log and the timeline, and both copies must agree or they tell the
 * operator different stories.
 */
const NO_RULES_MESSAGE: string =
  "No notification rules found for this user. User should add the rules in User Settings > How to Reach Me.";

/* The channel the stubbed fallback claims to have delivered on. */
const FALLBACK_CHANNEL: string = "Email";

/*
 * A project row shaped the way the no-rule path reads it. `undefined` means the
 * fallback is enabled, which is the product default.
 */
function makeProject(disableOnCallNotificationFallback?: boolean): Project {
  return {
    _id: PROJECT_ID.toString(),
    disableOnCallNotificationFallback: disableOnCallNotificationFallback,
  } as unknown as Project;
}

interface StatusUpdateCall {
  id: ObjectID;
  data: {
    status?: UserNotificationExecutionStatus | undefined;
    statusMessage?: string | undefined;
  };
  props: { isRoot: boolean };
}

interface TimelineUpdateCall {
  id: ObjectID;
  data: {
    status?: OnCallDutyExecutionLogTimelineStatus | undefined;
    statusMessage?: string | undefined;
  };
  props: { isRoot: boolean };
}

interface RuleQueryCall {
  query: {
    // The membership condition (ProjectMembership.userIdWhileMember).
    userId: unknown;
    projectId: ObjectID;
    ruleType: NotificationRuleType;
    notifyAfterMinutes?: number | undefined;
    incidentSeverityId?: ObjectID | undefined;
    alertSeverityId?: ObjectID | undefined;
  };
  skip: number;
  limit: number;
  props: { isRoot: boolean };
}

interface ExecuteOptions {
  projectId: ObjectID;
  userNotificationLogId: ObjectID;
  userNotificationEventType: UserNotificationEventType;
  triggeredByIncidentId?: ObjectID | undefined;
  triggeredByAlertId?: ObjectID | undefined;
  triggeredByAlertEpisodeId?: ObjectID | undefined;
  triggeredByIncidentEpisodeId?: ObjectID | undefined;
  onCallPolicyExecutionLogId?: ObjectID | undefined;
  onCallPolicyId?: ObjectID | undefined;
  onCallPolicyEscalationRuleId?: ObjectID | undefined;
  userBelongsToTeamId?: ObjectID | undefined;
  onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
  onCallScheduleId?: ObjectID | undefined;
}

// A persisted UserOnCallLog row as onCreateSuccess receives it.
function makeCreatedLog(overrides: Record<string, unknown> = {}): Model {
  return {
    id: LOG_ID,
    _id: LOG_ID.toString(),
    projectId: PROJECT_ID,
    userId: USER_ID,
    userNotificationEventType: UserNotificationEventType.IncidentCreated,
    onCallDutyPolicyExecutionLogTimelineId: TIMELINE_ID,
    onCallDutyPolicyExecutionLogId: EXECUTION_LOG_ID,
    onCallDutyPolicyId: POLICY_ID,
    onCallDutyPolicyEscalationRuleId: ESCALATION_RULE_ID,
    userBelongsToTeamId: TEAM_ID,
    onCallDutyScheduleId: SCHEDULE_ID,
    ...overrides,
  } as unknown as Model;
}

// A rule of the person's, read with how long it waits: by default, nothing.
function makeRule(
  id: ObjectID,
  notifyAfterMinutes: number = 0,
): UserNotificationRule {
  return {
    id: id,
    _id: id.toString(),
    notifyAfterMinutes: notifyAfterMinutes,
  } as unknown as UserNotificationRule;
}

/*
 * The four shapes of on-call log the escalation machinery can produce, each
 * paired with the event type the caller sets and the severity id the hook is
 * supposed to thread into the rule count.
 */
const INCIDENT_LOG: Record<string, unknown> = {
  triggeredByIncidentId: INCIDENT_ID,
  userNotificationEventType: UserNotificationEventType.IncidentCreated,
};
const ALERT_LOG: Record<string, unknown> = {
  triggeredByAlertId: ALERT_ID,
  userNotificationEventType: UserNotificationEventType.AlertCreated,
};
const ALERT_EPISODE_LOG: Record<string, unknown> = {
  triggeredByAlertEpisodeId: ALERT_EPISODE_ID,
  userNotificationEventType: UserNotificationEventType.AlertEpisodeCreated,
};
const INCIDENT_EPISODE_LOG: Record<string, unknown> = {
  triggeredByIncidentEpisodeId: INCIDENT_EPISODE_ID,
  userNotificationEventType: UserNotificationEventType.IncidentEpisodeCreated,
};

// Call the protected hooks without widening the service's public surface.
function callOnCreateSuccess(createdItem: Model): Promise<Model> {
  const onCreate: OnCreate<Model> = {
    createBy: {
      data: createdItem,
      props: { isRoot: true },
    } as unknown as CreateBy<Model>,
    carryForward: null,
  };

  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  return (UserOnCallLogService as any).onCreateSuccess(onCreate, createdItem);
}

function callOnUpdateSuccess(
  data: Record<string, unknown>,
): Promise<OnUpdate<Model>> {
  const onUpdate: OnUpdate<Model> = {
    updateBy: {
      query: { _id: LOG_ID.toString() },
      data: data,
      props: { isRoot: true },
      limit: 1,
      skip: 0,
    } as unknown as UpdateBy<Model>,
    carryForward: null,
  };

  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  return (UserOnCallLogService as any).onUpdateSuccess(onUpdate, [LOG_ID]);
}

function callOnBeforeCreate(
  createBy: CreateBy<Model>,
): Promise<OnCreate<Model>> {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  return (UserOnCallLogService as any).onBeforeCreate(createBy);
}

let logUpdateSpy: jest.SpyInstance;
let timelineUpdateSpy: jest.SpyInstance;
let countBySpy: jest.SpyInstance;
let ruleFindBySpy: jest.SpyInstance;
let ruleFindOneBySpy: jest.SpyInstance;
let executeRuleSpy: jest.SpyInstance;
let fallbackSpy: jest.SpyInstance;
let projectFindOneByIdSpy: jest.SpyInstance;
let userFindOneByIdSpy: jest.SpyInstance;
let membershipSpy: jest.SpyInstance;

function statusUpdates(): Array<StatusUpdateCall> {
  return logUpdateSpy.mock.calls.map(
    (call: Array<unknown>): StatusUpdateCall => {
      return call[0] as StatusUpdateCall;
    },
  );
}

function timelineUpdates(): Array<TimelineUpdateCall> {
  return timelineUpdateSpy.mock.calls.map(
    (call: Array<unknown>): TimelineUpdateCall => {
      return call[0] as TimelineUpdateCall;
    },
  );
}

beforeEach(() => {
  logUpdateSpy = jest
    .spyOn(UserOnCallLogService, "updateOneById")
    .mockResolvedValue(undefined as never);

  timelineUpdateSpy = jest
    .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "updateOneById")
    .mockResolvedValue(undefined as never);

  // The responder is a member of the project unless a test says otherwise.
  membershipSpy = jest
    .spyOn(ProjectMembership, "isMember")
    .mockResolvedValue(true as never);

  /*
   * Zero rules is the default for this file - it is the branch under test.
   * The person's rules are read once (#12333): whether there are any, and
   * which send now. They are never counted apart any more.
   */
  countBySpy = jest
    .spyOn(UserNotificationRuleService, "countBy")
    .mockResolvedValue(new PositiveNumber(0) as never);

  ruleFindBySpy = jest
    .spyOn(UserNotificationRuleService, "findBy")
    .mockResolvedValue([] as never);

  /*
   * The opt-out lookup. "No opt-out row" is the default for this file: the
   * interesting default is the one where a page SHOULD go out.
   */
  ruleFindOneBySpy = jest
    .spyOn(UserNotificationRuleService, "findOneBy")
    .mockResolvedValue(null as never);

  executeRuleSpy = jest
    .spyOn(UserNotificationRuleService, "executeNotificationRuleItem")
    .mockResolvedValue(undefined as never);

  // Fallback enabled (the product default), and it reaches somebody.
  projectFindOneByIdSpy = jest
    .spyOn(ProjectService, "findOneById")
    .mockResolvedValue(makeProject() as never);

  fallbackSpy = jest
    .spyOn(UserNotificationRuleService, "executeFallbackNotification")
    .mockResolvedValue({
      notified: true,
      channelsUsed: [FALLBACK_CHANNEL],
    } as never);

  /*
   * Only ever read to put a name in a failure message, so a null user is a
   * perfectly good default - the message degrades to "This responder".
   */
  userFindOneByIdSpy = jest
    .spyOn(UserService, "findOneById")
    .mockResolvedValue(null as never);

  jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
    incidentSeverityId: INCIDENT_SEVERITY_ID,
  } as never);
  jest.spyOn(AlertService, "findOneById").mockResolvedValue({
    alertSeverityId: ALERT_SEVERITY_ID,
  } as never);
  jest.spyOn(AlertEpisodeService, "findOneById").mockResolvedValue({
    alertSeverityId: EPISODE_ALERT_SEVERITY_ID,
  } as never);
  jest.spyOn(IncidentEpisodeService, "findOneById").mockResolvedValue({
    incidentSeverityId: EPISODE_INCIDENT_SEVERITY_ID,
  } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

/*
 * ------------------------------------------------------------------------- *
 * (A) onCreateSuccess - the "no rules" branch, and the three answers it now
 *     has for it.
 * -------------------------------------------------------------------------
 */

describe("UserOnCallLogService.onCreateSuccess - somebody who is not a member of the project", () => {
  /*
   * The rules that choose what a page goes through are read only while the
   * person is a member of the project (ProjectMembership.userIdWhileMember),
   * so a non-member reads as having none. That is not "no rule configured":
   * nothing is sent, and no fallback reaches for their methods.
   */
  beforeEach(() => {
    membershipSpy.mockResolvedValue(false as never);
  });

  test("nothing is sent, no fallback runs, and the log is Completed and says why", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    expect(fallbackSpy).not.toHaveBeenCalled();
    expect(executeRuleSpy).not.toHaveBeenCalled();
    expect(ruleFindOneBySpy).not.toHaveBeenCalled();

    const updates: Array<StatusUpdateCall> = statusUpdates();
    const last: StatusUpdateCall = updates[updates.length - 1]!;

    expect(last.data.status).toBe(UserNotificationExecutionStatus.Completed);
    expect(last.data.statusMessage).toBe(NOT_A_PROJECT_MEMBER_STATUS_MESSAGE);
  });

  test("the on-call timeline says Skipped, with the same message", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const timeline: Array<TimelineUpdateCall> = timelineUpdates();

    expect(timeline).toHaveLength(1);
    expect(timeline[0]!.id.toString()).toBe(TIMELINE_ID.toString());
    expect(timeline[0]!.data.status).toBe(
      OnCallDutyExecutionLogTimelineStatus.Skipped,
    );
    expect(timeline[0]!.data.statusMessage).toBe(
      NOT_A_PROJECT_MEMBER_STATUS_MESSAGE,
    );
  });

  test("membership is read for the log's own person and project", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    expect(membershipSpy).toHaveBeenCalledTimes(1);
    expect(membershipSpy.mock.calls[0]![0]).toEqual({
      projectId: PROJECT_ID,
      userId: USER_ID,
    });
  });

  test("a membership read that fails takes the no-rule path, whose fallback asks again", async () => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
    membershipSpy.mockRejectedValue(new Error("database unavailable") as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    expect(fallbackSpy).toHaveBeenCalledTimes(1);
    expect(logger.error).toHaveBeenCalled();
  });

  test("somebody with rules is not asked about: the rule reads carry the condition themselves", async () => {
    ruleFindBySpy.mockResolvedValue([makeRule(RULE_A_ID)] as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    expect(membershipSpy).not.toHaveBeenCalled();

    const query: Record<string, unknown> = (
      ruleFindBySpy.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;

    // The rules are this person's, and only while they are a member.
    expectUserIdWhileMember(query["userId"], {
      userId: USER_ID,
      projectId: PROJECT_ID,
    });
  });
});

describe("UserOnCallLogService.onCreateSuccess - zero matching notification rules", () => {
  /*
   * GAP C CLOSED - these assertions are the inverted ones.
   *
   * Every test in this describe block used to assert that a responder with no
   * matching rule was silently dropped: log Error, timeline Error, nothing sent.
   * They now assert the opposite - that the fallback carries the page and both
   * records say so.
   */

  test("the log ends at Executing, not at a terminal Error", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const updates: Array<StatusUpdateCall> = statusUpdates();

    /*
     * Still exactly two writes, in order: the hook flips the freshly-created row
     * to Started, then - having reached somebody through the fallback - to
     * Executing, which is where the normal path leaves it too. The worker's next
     * tick finds no outstanding rules and closes it out as Completed.
     */
    expect(updates).toHaveLength(2);
    expect(updates[0]!.data.status).toBe(
      UserNotificationExecutionStatus.Started,
    );
    expect(updates[1]!.data.status).toBe(
      UserNotificationExecutionStatus.Executing,
    );
    expect(updates[1]!.id.toString()).toBe(LOG_ID.toString());
    expect(updates[1]!.props.isRoot).toBe(true);
  });

  test("the log's statusMessage names the fallback and the channel it used", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const updates: Array<StatusUpdateCall> = statusUpdates();

    expect(updates[1]!.data.statusMessage).toContain(
      "No notification rule configured for",
    );
    expect(updates[1]!.data.statusMessage).toContain("notified via fallback");
    expect(updates[1]!.data.statusMessage).toContain(FALLBACK_CHANNEL);
    // The old dead-end sentence is not written on this path at all.
    expect(updates[1]!.data.statusMessage).not.toBe(NO_RULES_MESSAGE);
  });

  test("the on-call timeline says Notification Sent with the SAME message", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const timeline: Array<TimelineUpdateCall> = timelineUpdates();
    const updates: Array<StatusUpdateCall> = statusUpdates();

    expect(timeline).toHaveLength(1);
    expect(timeline[0]!.id.toString()).toBe(TIMELINE_ID.toString());
    expect(timeline[0]!.data.status).toBe(
      OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    );
    /*
     * The log and the timeline must keep telling the operator the same story -
     * that was true of the dead-end's two copies and it stays true here.
     */
    expect(timeline[0]!.data.statusMessage).toBe(
      updates[1]!.data.statusMessage,
    );
    expect(timeline[0]!.props.isRoot).toBe(true);
  });

  test("the opt-out lookup asks for exactly the cell the count came up empty for", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    expect(ruleFindOneBySpy).toHaveBeenCalledTimes(1);
    const query: Record<string, unknown> = (
      ruleFindOneBySpy.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;

    expect((query["userId"] as ObjectID).toString()).toBe(USER_ID.toString());
    expect((query["projectId"] as ObjectID).toString()).toBe(
      PROJECT_ID.toString(),
    );
    expect(query["ruleType"]).toBe(
      NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
    );
    expect((query["incidentSeverityId"] as ObjectID).toString()).toBe(
      INCIDENT_SEVERITY_ID.toString(),
    );
    expect(query["isOptOut"]).toBe(true);
  });

  test("an opt-out row means intentional silence: Completed, Skipped, nothing sent", async () => {
    ruleFindOneBySpy.mockResolvedValue(makeRule(RULE_A_ID) as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const updates: Array<StatusUpdateCall> = statusUpdates();
    const timeline: Array<TimelineUpdateCall> = timelineUpdates();

    expect(updates[1]!.data.status).toBe(
      UserNotificationExecutionStatus.Completed,
    );
    expect(updates[1]!.data.statusMessage).toContain("opted out");
    expect(timeline[0]!.data.status).toBe(
      OnCallDutyExecutionLogTimelineStatus.Skipped,
    );

    /*
     * The point of the opt-out row: it is checked BEFORE the project setting and
     * before any delivery, so nothing is dispatched and no project read is even
     * needed.
     */
    expect(fallbackSpy).not.toHaveBeenCalled();
    expect(projectFindOneByIdSpy).not.toHaveBeenCalled();
    expect(executeRuleSpy).not.toHaveBeenCalled();
  });

  test("disableOnCallNotificationFallback restores the old dead-end, word for word", async () => {
    projectFindOneByIdSpy.mockResolvedValue(makeProject(true) as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const updates: Array<StatusUpdateCall> = statusUpdates();
    const timeline: Array<TimelineUpdateCall> = timelineUpdates();

    expect(updates).toHaveLength(2);
    expect(updates[1]!.data.status).toBe(UserNotificationExecutionStatus.Error);
    expect(updates[1]!.data.statusMessage).toBe(NO_RULES_MESSAGE);
    expect(updates[1]!.data.statusMessage).toContain(
      "User Settings > How to Reach Me",
    );

    expect(timeline).toHaveLength(1);
    expect(timeline[0]!.data.status).toBe(
      OnCallDutyExecutionLogTimelineStatus.Error,
    );
    expect(timeline[0]!.data.statusMessage).toBe(NO_RULES_MESSAGE);

    // A project that opted out of the fallback is never billed for one either.
    expect(fallbackSpy).not.toHaveBeenCalled();
  });

  test("a responder with nothing verified ends as an Error that says what to do", async () => {
    /*
     * The outcome is what separates the two Error endings, so it has to be set
     * here. notified:false alone means only "nothing went out"; it is
     * NoUsableNotificationMethod that says the responder is unreachable rather
     * than that a send blew up, and the two get different messages because they
     * need different actions from whoever reads the log.
     */
    fallbackSpy.mockResolvedValue({
      notified: false,
      outcome: FallbackNotificationOutcome.NoUsableNotificationMethod,
      channelsUsed: [],
    } as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const updates: Array<StatusUpdateCall> = statusUpdates();
    const timeline: Array<TimelineUpdateCall> = timelineUpdates();

    expect(updates[1]!.data.status).toBe(UserNotificationExecutionStatus.Error);
    expect(updates[1]!.data.statusMessage).toContain(
      "has no verified notification method",
    );
    expect(updates[1]!.data.statusMessage).toContain(
      "User Settings > Notification Methods",
    );
    expect(timeline[0]!.data.status).toBe(
      OnCallDutyExecutionLogTimelineStatus.Error,
    );

    /*
     * The responder is read TWICE on this path, and both reads are wanted.
     * This function reads them for their name, to put a person rather than a
     * uuid in the status message. OnCallNotificationAlertingService then reads
     * them again for their email, because it emails the responder directly -
     * and it has to do its own read regardless, since the
     * disableOnCallNotificationFallback branch reaches it without ever
     * computing a label. Threading the row through to save one query would
     * couple a fire-and-forget notifier to the paging path it must never be
     * able to slow down or break.
     */
    expect(userFindOneByIdSpy).toHaveBeenCalledTimes(2);
  });

  test("a fallback that throws is contained: the escalation is not taken down with it", async () => {
    /*
     * The caller is part-way through paging a whole escalation level. If this
     * hook threw, every responder queued behind this one would be skipped.
     */
    fallbackSpy.mockRejectedValue(new Error("smtp exploded") as never);

    const created: Model = makeCreatedLog(INCIDENT_LOG);

    await expect(callOnCreateSuccess(created)).resolves.toBe(created);

    const updates: Array<StatusUpdateCall> = statusUpdates();

    /*
     * Error, and deliberately so. The tempting alternative - leave the log
     * Executing so "the next tick retries" - buys no retry at all: nothing
     * re-enters this hook. What it would actually buy is
     * ExecutePendingExecutions picking the log up, finding no due rules (there
     * were none, which is why the fallback ran), and closing it out as
     * Completed - which onUpdateSuccess renders on the escalation timeline as
     * "Alert Sent" for a page nobody received.
     */
    expect(updates[1]!.data.status).toBe(UserNotificationExecutionStatus.Error);
    expect(updates[1]!.data.statusMessage).toContain(
      "the fallback delivery attempt failed",
    );
    expect(updates[1]!.data.statusMessage).toContain("was not delivered");
  });

  test("executeNotificationRuleItem is NEVER called - there is no rule to execute", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    /*
     * Unchanged, and it is not a contradiction of the fallback: the fallback
     * builds its own unsaved rules and delivers them itself, precisely because
     * there is no persisted rule to hand to executeNotificationRuleItem.
     */
    expect(executeRuleSpy).not.toHaveBeenCalled();
  });

  test("the rules are read once, and nothing more is read of them (early return)", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    /*
     * One read of the person's rules - every one of them, whenever it sends
     * - came back empty, so the hook returns before anything else reads
     * them (#12333: a count and a second read of the immediate ones were
     * two). The fallback reaches for the opt-out row with findOneBy rather
     * than widening this read.
     */
    expect(countBySpy).not.toHaveBeenCalled();
    expect(ruleFindBySpy).toHaveBeenCalledTimes(1);

    const call: RuleQueryCall = ruleFindBySpy.mock
      .calls[0]![0] as RuleQueryCall;
    expect(call.query).not.toHaveProperty("notifyAfterMinutes");
  });

  test("the hook returns the created item unchanged", async () => {
    const created: Model = makeCreatedLog(INCIDENT_LOG);

    const returned: Model = await callOnCreateSuccess(created);

    expect(returned).toBe(created);
  });

  test("the timeline never says 'Alert Sent' - the fallback message is more specific", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const sawAlertSent: boolean = timelineUpdates().some(
      (update: TimelineUpdateCall): boolean => {
        return update.data.statusMessage === "Alert Sent";
      },
    );

    /*
     * The normal path's timeline message is the generic "Alert Sent". The
     * fallback deliberately writes something an operator can act on instead, so
     * a fallback delivery is never mistaken for a configured one.
     */
    expect(sawAlertSent).toBe(false);
  });
});

describe("UserOnCallLogService.onCreateSuccess - severity threading per trigger kind", () => {
  /*
   * Each trigger kind loads its own parent entity and threads THAT entity's
   * severity id into the rule count. Getting the wrong key here would count
   * rules for a severity the incident does not have, which reads as "no rules" -
   * and now sends the responder down the fallback path for a cell they are in
   * fact configured for, which is a subtler bug than the old dead-end, not a
   * milder one.
   */

  test.each<
    [
      string,
      Record<string, unknown>,
      NotificationRuleType,
      "incidentSeverityId" | "alertSeverityId",
      ObjectID,
    ]
  >([
    [
      "incident",
      INCIDENT_LOG,
      NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
      "incidentSeverityId",
      INCIDENT_SEVERITY_ID,
    ],
    [
      "alert",
      ALERT_LOG,
      NotificationRuleType.ON_CALL_EXECUTED_ALERT,
      "alertSeverityId",
      ALERT_SEVERITY_ID,
    ],
    [
      "alert episode",
      ALERT_EPISODE_LOG,
      NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
      "alertSeverityId",
      EPISODE_ALERT_SEVERITY_ID,
    ],
    [
      "incident episode",
      INCIDENT_EPISODE_LOG,
      NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
      "incidentSeverityId",
      EPISODE_INCIDENT_SEVERITY_ID,
    ],
  ])(
    "a %s-triggered log counts rules by its own severity, then falls back on zero",
    async (
      _label: string,
      overrides: Record<string, unknown>,
      expectedRuleType: NotificationRuleType,
      severityKey: "incidentSeverityId" | "alertSeverityId",
      expectedSeverityId: ObjectID,
    ): Promise<void> => {
      await callOnCreateSuccess(makeCreatedLog(overrides));

      expect(countBySpy).not.toHaveBeenCalled();
      expect(ruleFindBySpy).toHaveBeenCalledTimes(1);
      const call: RuleQueryCall = ruleFindBySpy.mock
        .calls[0]![0] as RuleQueryCall;

      // This person's rules, and only while they are a member of the project.
      expectUserIdWhileMember(call.query.userId, {
        userId: USER_ID,
        projectId: PROJECT_ID,
      });
      expect(call.query.projectId.toString()).toBe(PROJECT_ID.toString());
      expect(call.query.ruleType).toBe(expectedRuleType);
      expect(call.query[severityKey]!.toString()).toBe(
        expectedSeverityId.toString(),
      );
      expect(call.skip).toBe(0);
      expect(call.limit).toBe(LIMIT_PER_PROJECT);
      expect(call.props.isRoot).toBe(true);

      /*
       * GAP C CLOSED - all four trigger kinds now reach the fallback, and each
       * hands it ITS OWN rule type so the fallback reasons about the right cell.
       */
      const fallbackOptions: Record<string, unknown> = fallbackSpy.mock
        .calls[0]![0] as Record<string, unknown>;
      expect(fallbackOptions["ruleType"]).toBe(expectedRuleType);

      const updates: Array<StatusUpdateCall> = statusUpdates();
      expect(updates[updates.length - 1]!.data.status).toBe(
        UserNotificationExecutionStatus.Executing,
      );
      expect(updates[updates.length - 1]!.data.statusMessage).toContain(
        "notified via fallback",
      );
      expect(executeRuleSpy).not.toHaveBeenCalled();
    },
  );

  test("the rules read carries only the severity key for its own trigger kind", async () => {
    await callOnCreateSuccess(makeCreatedLog(ALERT_LOG));

    const call: RuleQueryCall = ruleFindBySpy.mock
      .calls[0]![0] as RuleQueryCall;

    /*
     * An alert-triggered log queries alertSeverityId ONLY - incidentSeverityId
     * is not part of the object at all, so the count is not accidentally
     * narrowed by an incident severity.
     *
     * isOptOut is the fifth key and is load-bearing: without it an opt-out row
     * counts as a matching rule, the zero-rule branch is never entered, and the
     * immediate-rule lookup then executes the opt-out as though it were a real
     * rule - sending nothing while the escalation timeline records
     * "Alert Sent". Removing it from this list would let that regression back
     * in silently.
     */
    expect(Object.keys(call.query).sort()).toEqual([
      "alertSeverityId",
      "isOptOut",
      "projectId",
      "ruleType",
      "userId",
    ]);
  });

  test("a missing parent entity still counts with an undefined severity in the query", async () => {
    /*
     * findOneById returning null (deleted incident, or a read that raced the
     * write) makes `incident?.incidentSeverityId` undefined. That is still
     * passed straight through as the query value rather than being treated as an
     * error - unchanged - so the count comes back zero.
     *
     * GAP C CLOSED - what changed is the consequence. The responder used to land
     * in the silent dead-end; they now go to the fallback, which is the right
     * answer for a race: somebody is on call for something, and losing the
     * parent row is no reason to lose the page too.
     */
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(null as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const call: RuleQueryCall = ruleFindBySpy.mock
      .calls[0]![0] as RuleQueryCall;
    expect(call.query.incidentSeverityId).toBeUndefined();

    const updates: Array<StatusUpdateCall> = statusUpdates();
    expect(updates[updates.length - 1]!.data.status).toBe(
      UserNotificationExecutionStatus.Executing,
    );
    expect(fallbackSpy).toHaveBeenCalledTimes(1);
  });

  test("a log with no trigger id at all counts nothing and falls back", async () => {
    /*
     * ruleCount starts at PositiveNumber(0) and none of the four `if` blocks
     * run, so countBy is never called and the hook falls straight into the
     * zero-rule branch.
     *
     * GAP C CLOSED - and out the other side into the fallback rather than an
     * Error.
     */
    await callOnCreateSuccess(makeCreatedLog());

    expect(countBySpy).not.toHaveBeenCalled();
    expect(ruleFindBySpy).not.toHaveBeenCalled();
    const updates: Array<StatusUpdateCall> = statusUpdates();
    expect(updates[updates.length - 1]!.data.status).toBe(
      UserNotificationExecutionStatus.Executing,
    );
    expect(executeRuleSpy).not.toHaveBeenCalled();
    expect(fallbackSpy).toHaveBeenCalledTimes(1);
  });
});

describe("UserOnCallLogService.onCreateSuccess - at least one matching rule", () => {
  beforeEach(() => {
    ruleFindBySpy.mockResolvedValue([makeRule(RULE_A_ID)] as never);
  });

  test("executeNotificationRuleItem is called once per immediate rule", async () => {
    ruleFindBySpy.mockResolvedValue([
      makeRule(RULE_A_ID),
      makeRule(RULE_B_ID),
    ] as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    expect(executeRuleSpy).toHaveBeenCalledTimes(2);
    expect((executeRuleSpy.mock.calls[0]![0] as ObjectID).toString()).toBe(
      RULE_A_ID.toString(),
    );
    expect((executeRuleSpy.mock.calls[1]![0] as ObjectID).toString()).toBe(
      RULE_B_ID.toString(),
    );
  });

  test("the log ends at Executing (with no statusMessage)", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const updates: Array<StatusUpdateCall> = statusUpdates();

    expect(updates).toHaveLength(2);
    expect(updates[0]!.data.status).toBe(
      UserNotificationExecutionStatus.Started,
    );
    expect(updates[1]!.data.status).toBe(
      UserNotificationExecutionStatus.Executing,
    );
    expect(updates[1]!.data.statusMessage).toBeUndefined();
  });

  test("the timeline is set to NotificationSent / 'Alert Sent'", async () => {
    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    const timeline: Array<TimelineUpdateCall> = timelineUpdates();

    expect(timeline).toHaveLength(1);
    expect(timeline[0]!.id.toString()).toBe(TIMELINE_ID.toString());
    expect(timeline[0]!.data.status).toBe(
      OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    );
    expect(timeline[0]!.data.statusMessage).toBe("Alert Sent");
  });

  test("every field of the executeNotificationRuleItem option bag is forwarded", async () => {
    const created: Model = makeCreatedLog({
      ...INCIDENT_LOG,
      triggeredByAlertId: ALERT_ID,
      triggeredByAlertEpisodeId: ALERT_EPISODE_ID,
      triggeredByIncidentEpisodeId: INCIDENT_EPISODE_ID,
    });

    await callOnCreateSuccess(created);

    expect(executeRuleSpy).toHaveBeenCalledTimes(1);
    const options: ExecuteOptions = executeRuleSpy.mock
      .calls[0]![1] as ExecuteOptions;

    /*
     * Exactly thirteen keys - four of them renamed on the way across
     * (onCallDutyPolicy* -> onCallPolicy*, onCallDutySchedule -> onCallSchedule).
     * A dropped key here is a page that cannot be attributed back to its
     * escalation rule.
     */
    expect(Object.keys(options).sort()).toEqual([
      "onCallDutyPolicyExecutionLogTimelineId",
      "onCallPolicyEscalationRuleId",
      "onCallPolicyExecutionLogId",
      "onCallPolicyId",
      "onCallScheduleId",
      "projectId",
      "triggeredByAlertEpisodeId",
      "triggeredByAlertId",
      "triggeredByIncidentEpisodeId",
      "triggeredByIncidentId",
      "userBelongsToTeamId",
      "userNotificationEventType",
      "userNotificationLogId",
    ]);

    expect(options.userNotificationLogId.toString()).toBe(LOG_ID.toString());
    expect(options.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(options.triggeredByIncidentId!.toString()).toBe(
      INCIDENT_ID.toString(),
    );
    expect(options.triggeredByAlertId!.toString()).toBe(ALERT_ID.toString());
    expect(options.triggeredByAlertEpisodeId!.toString()).toBe(
      ALERT_EPISODE_ID.toString(),
    );
    expect(options.triggeredByIncidentEpisodeId!.toString()).toBe(
      INCIDENT_EPISODE_ID.toString(),
    );
    expect(options.userNotificationEventType).toBe(
      UserNotificationEventType.IncidentCreated,
    );
    expect(options.onCallPolicyExecutionLogId!.toString()).toBe(
      EXECUTION_LOG_ID.toString(),
    );
    expect(options.onCallPolicyId!.toString()).toBe(POLICY_ID.toString());
    expect(options.onCallPolicyEscalationRuleId!.toString()).toBe(
      ESCALATION_RULE_ID.toString(),
    );
    expect(options.userBelongsToTeamId!.toString()).toBe(TEAM_ID.toString());
    expect(options.onCallDutyPolicyExecutionLogTimelineId!.toString()).toBe(
      TIMELINE_ID.toString(),
    );
    expect(options.onCallScheduleId!.toString()).toBe(SCHEDULE_ID.toString());
  });

  test("optional ids that are absent on the log are forwarded as undefined, not dropped", async () => {
    const created: Model = makeCreatedLog({
      ...INCIDENT_LOG,
      onCallDutyPolicyId: undefined,
      onCallDutyScheduleId: undefined,
      userBelongsToTeamId: undefined,
    });

    await callOnCreateSuccess(created);

    const options: ExecuteOptions = executeRuleSpy.mock
      .calls[0]![1] as ExecuteOptions;

    expect(Object.keys(options)).toContain("onCallPolicyId");
    expect(options.onCallPolicyId).toBeUndefined();
    expect(options.onCallScheduleId).toBeUndefined();
    expect(options.userBelongsToTeamId).toBeUndefined();
    // The two required ids are still there.
    expect(options.userNotificationLogId.toString()).toBe(LOG_ID.toString());
  });

  test("the rules are read once, with how long each waits: the immediate ones are those that wait for nothing", async () => {
    ruleFindBySpy.mockResolvedValue([
      makeRule(RULE_A_ID, 0),
      makeRule(RULE_B_ID, 5),
    ] as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    // One read, where a count and a read of the immediate rules were two (#12333).
    expect(countBySpy).not.toHaveBeenCalled();
    expect(ruleFindBySpy).toHaveBeenCalledTimes(1);
    const call: RuleQueryCall = ruleFindBySpy.mock
      .calls[0]![0] as RuleQueryCall;

    expect(call.query.ruleType).toBe(
      NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
    );
    expect(call.query.incidentSeverityId!.toString()).toBe(
      INCIDENT_SEVERITY_ID.toString(),
    );
    // Every rule of the cell, whenever it sends: no notifyAfterMinutes condition.
    expect(Object.keys(call.query).sort()).toEqual([
      "incidentSeverityId",
      "isOptOut",
      "projectId",
      "ruleType",
      "userId",
    ]);
    expect(
      (call as unknown as { select: Record<string, unknown> }).select,
    ).toEqual({ _id: true, notifyAfterMinutes: true });
    expect(call.limit).toBe(LIMIT_PER_PROJECT);
    expect(call.props.isRoot).toBe(true);

    // The rule that waits 5 minutes is the worker's, later.
    expect(executeRuleSpy).toHaveBeenCalledTimes(1);
    expect((executeRuleSpy.mock.calls[0]![0] as ObjectID).toString()).toBe(
      RULE_A_ID.toString(),
    );
  });

  test("a rule read without how long it waits is not taken for one that sends now", async () => {
    ruleFindBySpy.mockResolvedValue([
      {
        id: RULE_A_ID,
        _id: RULE_A_ID.toString(),
      },
    ] as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    expect(executeRuleSpy).not.toHaveBeenCalled();
  });

  test("an alert-episode log resolves alertSeverityId from the episode", async () => {
    await callOnCreateSuccess(makeCreatedLog(ALERT_EPISODE_LOG));

    // One read: the episode's severity is the cell the rules are read in.
    expect(ruleFindBySpy).toHaveBeenCalledTimes(1);
    const call: RuleQueryCall = ruleFindBySpy.mock
      .calls[0]![0] as RuleQueryCall;

    expect(call.query.alertSeverityId!.toString()).toBe(
      EPISODE_ALERT_SEVERITY_ID.toString(),
    );
    expect(call.query.incidentSeverityId).toBeUndefined();
  });

  test("when a log carries both an alert and an alert episode, the alert wins", async () => {
    const created: Model = makeCreatedLog({
      ...ALERT_LOG,
      triggeredByAlertEpisodeId: ALERT_EPISODE_ID,
    });

    await callOnCreateSuccess(created);

    /*
     * Its rules are read as they were counted - by the episode, read last -
     * and the immediate ones apart, as before, by the alert's severity:
     * `alert && alert.alertSeverityId ? ... : alertEpisode ...` - alert first.
     */
    expect(ruleFindBySpy).toHaveBeenCalledTimes(2);

    const counted: RuleQueryCall = ruleFindBySpy.mock
      .calls[0]![0] as RuleQueryCall;
    expect(counted.query.alertSeverityId!.toString()).toBe(
      EPISODE_ALERT_SEVERITY_ID.toString(),
    );

    const call: RuleQueryCall = ruleFindBySpy.mock
      .calls[1]![0] as RuleQueryCall;

    expect(call.query.notifyAfterMinutes).toBe(0);
    expect(call.query.alertSeverityId!.toString()).toBe(
      ALERT_SEVERITY_ID.toString(),
    );
  });

  test("when a log carries both an incident and an incident episode, the incident wins", async () => {
    const created: Model = makeCreatedLog({
      ...INCIDENT_LOG,
      triggeredByIncidentEpisodeId: INCIDENT_EPISODE_ID,
    });

    await callOnCreateSuccess(created);

    // Counted by the episode, read last; the immediate ones by the incident.
    expect(ruleFindBySpy).toHaveBeenCalledTimes(2);

    const call: RuleQueryCall = ruleFindBySpy.mock
      .calls[1]![0] as RuleQueryCall;

    expect(call.query.notifyAfterMinutes).toBe(0);
    expect(call.query.incidentSeverityId!.toString()).toBe(
      INCIDENT_SEVERITY_ID.toString(),
    );
  });

  test("an episode with no severity: its rules are read with none, as they were counted, and the immediate ones apart across every severity, as before", async () => {
    jest.spyOn(IncidentEpisodeService, "findOneById").mockResolvedValue({
      incidentSeverityId: null,
    } as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_EPISODE_LOG));

    expect(ruleFindBySpy).toHaveBeenCalledTimes(2);

    const counted: RuleQueryCall = ruleFindBySpy.mock
      .calls[0]![0] as RuleQueryCall;
    expect(counted.query.incidentSeverityId).toBeNull();
    expect(counted.query).not.toHaveProperty("notifyAfterMinutes");

    const immediate: RuleQueryCall = ruleFindBySpy.mock
      .calls[1]![0] as RuleQueryCall;
    expect(immediate.query.notifyAfterMinutes).toBe(0);
    expect(immediate.query.incidentSeverityId).toBeUndefined();
    expect(immediate.query.alertSeverityId).toBeUndefined();
    expect(executeRuleSpy).toHaveBeenCalledTimes(1);
  });

  test("a person with more rules in the cell than one read holds has the immediate ones read apart, as before", async () => {
    const full: Array<UserNotificationRule> = [];

    for (let i: number = 0; i < LIMIT_PER_PROJECT; i++) {
      full.push(makeRule(RULE_B_ID, 5));
    }

    ruleFindBySpy
      .mockResolvedValueOnce(full as never)
      .mockResolvedValueOnce([makeRule(RULE_A_ID)] as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    expect(ruleFindBySpy).toHaveBeenCalledTimes(2);
    const immediate: RuleQueryCall = ruleFindBySpy.mock
      .calls[1]![0] as RuleQueryCall;
    expect(immediate.query.notifyAfterMinutes).toBe(0);
    expect(immediate.query.incidentSeverityId!.toString()).toBe(
      INCIDENT_SEVERITY_ID.toString(),
    );
    expect(executeRuleSpy).toHaveBeenCalledTimes(1);
    expect((executeRuleSpy.mock.calls[0]![0] as ObjectID).toString()).toBe(
      RULE_A_ID.toString(),
    );
  });

  test("rules exist but none are immediate: nothing is sent, yet the log still says Executing", async () => {
    /*
     * The rules read includes DELAYED rules, so a user whose only rule is
     * "call me after 5 minutes" passes the zero-rule guard, sends nothing now,
     * and is left Executing for the worker to pick up on a later tick.
     */
    ruleFindBySpy.mockResolvedValue([makeRule(RULE_A_ID, 5)] as never);

    await callOnCreateSuccess(makeCreatedLog(INCIDENT_LOG));

    expect(executeRuleSpy).not.toHaveBeenCalled();
    const updates: Array<StatusUpdateCall> = statusUpdates();
    expect(updates[updates.length - 1]!.data.status).toBe(
      UserNotificationExecutionStatus.Executing,
    );
    expect(timelineUpdates()[0]!.data.statusMessage).toBe("Alert Sent");
  });

  test("the created item is returned on the happy path too", async () => {
    const created: Model = makeCreatedLog(INCIDENT_LOG);

    const returned: Model = await callOnCreateSuccess(created);

    expect(returned).toBe(created);
  });
});

/*
 * ------------------------------------------------------------------------- *
 * (B) getNotificationRuleType - event type to rule type.
 * -------------------------------------------------------------------------
 */

describe("UserOnCallLogService.getNotificationRuleType", () => {
  test.each<[UserNotificationEventType, NotificationRuleType]>([
    [
      UserNotificationEventType.IncidentCreated,
      NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
    ],
    [
      UserNotificationEventType.AlertCreated,
      NotificationRuleType.ON_CALL_EXECUTED_ALERT,
    ],
    [
      UserNotificationEventType.AlertEpisodeCreated,
      NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
    ],
    [
      UserNotificationEventType.IncidentEpisodeCreated,
      NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
    ],
  ])(
    "%s maps to %s",
    (
      eventType: UserNotificationEventType,
      expected: NotificationRuleType,
    ): void => {
      expect(UserOnCallLogService.getNotificationRuleType(eventType)).toBe(
        expected,
      );
    },
  );

  test("every member of UserNotificationEventType is mapped (no silent hole)", () => {
    const eventTypes: Array<UserNotificationEventType> = Object.values(
      UserNotificationEventType,
    );

    expect(eventTypes).toHaveLength(5);

    /*
     * A test page is the one member left out on purpose: its run says which
     * kind of record it stands in for (see the test below), so a new event
     * type still has to be mapped or added here deliberately.
     */
    const recordEventTypes: Array<UserNotificationEventType> =
      eventTypes.filter((eventType: UserNotificationEventType): boolean => {
        return eventType !== UserNotificationEventType.TestPage;
      });

    expect(recordEventTypes).toHaveLength(4);

    for (const eventType of recordEventTypes) {
      expect(() => {
        return UserOnCallLogService.getNotificationRuleType(eventType);
      }).not.toThrow();
    }
  });

  test("an unknown event type throws BadDataException", () => {
    expect(() => {
      return UserOnCallLogService.getNotificationRuleType(
        "Something Else" as UserNotificationEventType,
      );
    }).toThrow(BadDataException);
  });

  test("the unknown-event-type message names the problem", () => {
    expect(() => {
      return UserOnCallLogService.getNotificationRuleType(
        undefined as unknown as UserNotificationEventType,
      );
    }).toThrow("Invalid user notification event type.");
  });

  test("the two non-on-call rule types are never produced by this mapping", () => {
    /*
     * WHEN_USER_GOES_ON_CALL / OFF_CALL rules exist on the same table. If this
     * mapping ever returned one, a shift-change rule would be counted as
     * incident coverage - the exact confusion the plan flags in Gap E for
     * TeamComplianceService, which ignores ruleType altogether.
     */
    const produced: Array<NotificationRuleType> = Object.values(
      UserNotificationEventType,
    )
      .filter((eventType: UserNotificationEventType): boolean => {
        // A test page reads its rule type from its run (see below).
        return eventType !== UserNotificationEventType.TestPage;
      })
      .map((eventType: UserNotificationEventType): NotificationRuleType => {
        return UserOnCallLogService.getNotificationRuleType(eventType);
      });

    expect(produced).not.toContain(NotificationRuleType.WHEN_USER_GOES_ON_CALL);
    expect(produced).not.toContain(
      NotificationRuleType.WHEN_USER_GOES_OFF_CALL,
    );
    expect(new Set(produced).size).toBe(4);
  });

  test("a test page has no rule type of its own: its run says which it stands in for", () => {
    /*
     * A test page (OnCallTestPage) runs the rules of the kind of record its
     * run names (testPageRecordKind), so mapping its event type alone would
     * be a guess - and is refused rather than made.
     */
    expect(() => {
      return UserOnCallLogService.getNotificationRuleType(
        UserNotificationEventType.TestPage,
      );
    }).toThrow("Invalid user notification event type.");
  });
});

/*
 * ------------------------------------------------------------------------- *
 * (C) onUpdateSuccess - execution status to timeline status.
 * -------------------------------------------------------------------------
 */

describe("UserOnCallLogService.onUpdateSuccess - status translation", () => {
  let logFindBySpy: jest.SpyInstance;

  beforeEach(() => {
    logFindBySpy = jest
      .spyOn(UserOnCallLogService, "findBy")
      .mockResolvedValue([
        {
          onCallDutyPolicyExecutionLogTimelineId: TIMELINE_ID,
        },
      ] as never);
  });

  test.each<
    [UserNotificationExecutionStatus, OnCallDutyExecutionLogTimelineStatus]
  >([
    [
      UserNotificationExecutionStatus.Completed,
      OnCallDutyExecutionLogTimelineStatus.NotificationSent,
    ],
    [
      UserNotificationExecutionStatus.Error,
      OnCallDutyExecutionLogTimelineStatus.Error,
    ],
    [
      UserNotificationExecutionStatus.Executing,
      OnCallDutyExecutionLogTimelineStatus.Executing,
    ],
    [
      UserNotificationExecutionStatus.Scheduled,
      OnCallDutyExecutionLogTimelineStatus.Started,
    ],
    [
      UserNotificationExecutionStatus.Started,
      OnCallDutyExecutionLogTimelineStatus.Started,
    ],
    // The person could not take the page and passed it on (OnCallPagePassOn).
    [
      UserNotificationExecutionStatus.PassedOn,
      OnCallDutyExecutionLogTimelineStatus.PassedOn,
    ],
  ])(
    "%s on the log becomes %s on the timeline",
    async (
      status: UserNotificationExecutionStatus,
      expected: OnCallDutyExecutionLogTimelineStatus,
    ): Promise<void> => {
      await callOnUpdateSuccess({ status: status });

      expect(timelineUpdateSpy).toHaveBeenCalledTimes(1);
      const call: TimelineUpdateCall = timelineUpdates()[0]!;
      expect(call.data.status).toBe(expected);
      expect(call.id.toString()).toBe(TIMELINE_ID.toString());
      expect(call.props.isRoot).toBe(true);
    },
  );

  test("Scheduled and Started collapse to the same timeline status", async () => {
    /*
     * Two distinct execution states share one timeline state, so an operator
     * reading the timeline cannot tell "queued" from "picked up". Pinned so a
     * later change that splits them is a deliberate one.
     */
    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Scheduled,
    });
    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Started,
    });

    const written: Array<OnCallDutyExecutionLogTimelineStatus | undefined> =
      timelineUpdates().map(
        (
          call: TimelineUpdateCall,
        ): OnCallDutyExecutionLogTimelineStatus | undefined => {
          return call.data.status;
        },
      );

    expect(written).toEqual([
      OnCallDutyExecutionLogTimelineStatus.Started,
      OnCallDutyExecutionLogTimelineStatus.Started,
    ]);
  });

  /*
   * A step whose person passed the page on (OnCallPagePassOn) keeps saying
   * so: the run reads who passed its page on from these steps, and the
   * worker that sends a person's notifications may finish their log - or a
   * log just created may reach "executing" - after they passed it on.
   */
  test.each<[UserNotificationExecutionStatus]>([
    [UserNotificationExecutionStatus.Completed],
    [UserNotificationExecutionStatus.Executing],
    [UserNotificationExecutionStatus.Started],
    [UserNotificationExecutionStatus.Scheduled],
    [UserNotificationExecutionStatus.Error],
  ])(
    "%s on the log does not write over a step that says the page was passed on",
    async (status: UserNotificationExecutionStatus): Promise<void> => {
      logFindBySpy.mockResolvedValue([
        {
          onCallDutyPolicyExecutionLogTimelineId: TIMELINE_ID,
          onCallDutyPolicyExecutionLogTimeline: {
            status: OnCallDutyExecutionLogTimelineStatus.PassedOn,
          },
        },
      ] as never);

      await callOnUpdateSuccess({ status: status });

      expect(timelineUpdateSpy).not.toHaveBeenCalled();
    },
  );

  test.each<[OnCallDutyExecutionLogTimelineStatus]>([
    [OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged],
    [OnCallDutyExecutionLogTimelineStatus.Skipped],
    [OnCallDutyExecutionLogTimelineStatus.Error],
  ])(
    "passing a page on does not write over a step that says %s: it reached nobody to pass it on",
    async (stepStatus: OnCallDutyExecutionLogTimelineStatus): Promise<void> => {
      logFindBySpy.mockResolvedValue([
        {
          onCallDutyPolicyExecutionLogTimelineId: TIMELINE_ID,
          onCallDutyPolicyExecutionLogTimeline: { status: stepStatus },
        },
      ] as never);

      await callOnUpdateSuccess({
        status: UserNotificationExecutionStatus.PassedOn,
      });

      expect(timelineUpdateSpy).not.toHaveBeenCalled();
    },
  );

  test.each<[OnCallDutyExecutionLogTimelineStatus]>([
    [OnCallDutyExecutionLogTimelineStatus.Executing],
    [OnCallDutyExecutionLogTimelineStatus.Started],
    [OnCallDutyExecutionLogTimelineStatus.NotificationSent],
  ])(
    "escalating a page marks a step that says %s, with the log's message",
    async (stepStatus: OnCallDutyExecutionLogTimelineStatus): Promise<void> => {
      logFindBySpy.mockResolvedValue([
        {
          onCallDutyPolicyExecutionLogTimelineId: TIMELINE_ID,
          onCallDutyPolicyExecutionLogTimeline: { status: stepStatus },
        },
      ] as never);

      await callOnUpdateSuccess({
        status: UserNotificationExecutionStatus.PassedOn,
        statusMessage: "Escalated: could not take this page.",
      });

      expect(timelineUpdates()[0]!.data).toEqual({
        status: OnCallDutyExecutionLogTimelineStatus.PassedOn,
        statusMessage: "Escalated: could not take this page.",
      });
    },
  );

  /*
   * A page merged into the person's open page from another policy's run
   * (OnCallPageMerge): its step says Already Paged, and keeps saying so when
   * the page ends without taking the page over - it sent nothing, the other
   * page did. Taking the page over moves it on, as any page's.
   */
  test("a merged page's log marks its step Already Paged, with the log's message", async () => {
    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.AlreadyPaged,
      statusMessage:
        "Already paged about this by Payments, so not paged again.",
    });

    expect(timelineUpdates()[0]!.data).toEqual({
      status: OnCallDutyExecutionLogTimelineStatus.AlreadyPaged,
      statusMessage:
        "Already paged about this by Payments, so not paged again.",
    });
  });

  test("a merged page that ends without taking the page over leaves its step saying Already Paged, not Notification Sent", async () => {
    logFindBySpy.mockResolvedValue([
      {
        onCallDutyPolicyExecutionLogTimelineId: TIMELINE_ID,
        onCallDutyPolicyExecutionLogTimeline: {
          status: OnCallDutyExecutionLogTimelineStatus.AlreadyPaged,
        },
      },
    ] as never);

    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Completed,
      statusMessage: "Execution completed because incident is acknowledged.",
    });

    expect(timelineUpdateSpy).not.toHaveBeenCalled();
  });

  test.each<
    [UserNotificationExecutionStatus, OnCallDutyExecutionLogTimelineStatus]
  >([
    [
      UserNotificationExecutionStatus.Executing,
      OnCallDutyExecutionLogTimelineStatus.Executing,
    ],
    [
      UserNotificationExecutionStatus.PassedOn,
      OnCallDutyExecutionLogTimelineStatus.PassedOn,
    ],
  ])(
    "a merged page that is %s - it took the page over, or was escalated - moves its step on",
    async (
      status: UserNotificationExecutionStatus,
      stepStatus: OnCallDutyExecutionLogTimelineStatus,
    ): Promise<void> => {
      logFindBySpy.mockResolvedValue([
        {
          onCallDutyPolicyExecutionLogTimelineId: TIMELINE_ID,
          onCallDutyPolicyExecutionLogTimeline: {
            status: OnCallDutyExecutionLogTimelineStatus.AlreadyPaged,
          },
        },
      ] as never);

      await callOnUpdateSuccess({
        status: status,
        statusMessage:
          "Their page from Payments is over, so this policy pages them now.",
      });

      expect(timelineUpdates()[0]!.data).toEqual({
        status: stepStatus,
        statusMessage:
          "Their page from Payments is over, so this policy pages them now.",
      });
    },
  );

  test("every member of UserNotificationExecutionStatus has a case - the default is unreachable for valid members", async () => {
    /*
     * The enum has exactly seven members and the switch has exactly seven
     * cases, so `default: throw new BadDataException("Invalid status")`
     * cannot be hit by a value that came out of the enum. It is reachable
     * only when a caller pushes a string that was never a member (an API
     * payload, a migration, or a cast) into `data.status`.
     */
    const all: Array<UserNotificationExecutionStatus> = Object.values(
      UserNotificationExecutionStatus,
    );

    expect(all.sort()).toEqual([
      UserNotificationExecutionStatus.AlreadyPaged,
      UserNotificationExecutionStatus.Completed,
      UserNotificationExecutionStatus.Error,
      UserNotificationExecutionStatus.Executing,
      UserNotificationExecutionStatus.PassedOn,
      UserNotificationExecutionStatus.Scheduled,
      UserNotificationExecutionStatus.Started,
    ]);

    for (const status of all) {
      await expect(
        callOnUpdateSuccess({ status: status }),
      ).resolves.toBeDefined();
    }

    expect(timelineUpdateSpy).toHaveBeenCalledTimes(all.length);
  });

  test("a status that is not an enum member throws BadDataException", async () => {
    await expect(
      callOnUpdateSuccess({ status: "Cancelled" }),
    ).rejects.toBeInstanceOf(BadDataException);
  });

  test("the invalid-status throw happens AFTER the row lookup and writes no timeline", async () => {
    /*
     * findBy runs before the switch, so an invalid status costs a query and
     * then aborts the whole update hook with nothing written.
     */
    await expect(callOnUpdateSuccess({ status: "Cancelled" })).rejects.toThrow(
      "Invalid status",
    );

    expect(logFindBySpy).toHaveBeenCalledTimes(1);
    expect(timelineUpdateSpy).not.toHaveBeenCalled();
  });

  test("an update without a status is a no-op: no lookup, no timeline write", async () => {
    await callOnUpdateSuccess({ statusMessage: "just a note" });

    expect(logFindBySpy).not.toHaveBeenCalled();
    expect(timelineUpdateSpy).not.toHaveBeenCalled();
  });

  test("the statusMessage rides along to the timeline verbatim", async () => {
    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Error,
      statusMessage: NO_RULES_MESSAGE,
    });

    expect(timelineUpdates()[0]!.data.statusMessage).toBe(NO_RULES_MESSAGE);
  });

  test("a status update with no statusMessage writes undefined over whatever the timeline had", async () => {
    /*
     * `statusMessage: onUpdate.updateBy.data.statusMessage!` is unconditional,
     * so a bare status change blanks the timeline's existing message rather
     * than leaving it alone.
     */
    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Executing,
    });

    const call: TimelineUpdateCall = timelineUpdates()[0]!;
    expect(Object.keys(call.data)).toContain("statusMessage");
    expect(call.data.statusMessage).toBeUndefined();
  });

  test("every matched log row gets its own timeline update", async () => {
    const otherTimelineId: ObjectID = new ObjectID(
      "0a0a0a0a-0a0a-4a0a-8a0a-0a0a0a0a0a0a",
    );

    logFindBySpy.mockResolvedValue([
      { onCallDutyPolicyExecutionLogTimelineId: TIMELINE_ID },
      { onCallDutyPolicyExecutionLogTimelineId: otherTimelineId },
    ] as never);

    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Completed,
    });

    expect(timelineUpdateSpy).toHaveBeenCalledTimes(2);
    expect(
      timelineUpdates().map((call: TimelineUpdateCall): string => {
        return call.id.toString();
      }),
    ).toEqual([TIMELINE_ID.toString(), otherTimelineId.toString()]);
  });

  test("no matching log rows means no timeline updates at all", async () => {
    logFindBySpy.mockResolvedValue([] as never);

    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Completed,
    });

    expect(timelineUpdateSpy).not.toHaveBeenCalled();
  });

  test("a log row with no timeline id still issues an update, with an undefined id", async () => {
    /*
     * `id: item.onCallDutyPolicyExecutionLogTimelineId!` is a non-null
     * assertion over a genuinely optional column. Today the call is made with
     * `undefined` and the failure surfaces downstream rather than here.
     */
    logFindBySpy.mockResolvedValue([{}] as never);

    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Completed,
    });

    expect(timelineUpdateSpy).toHaveBeenCalledTimes(1);
    expect(timelineUpdates()[0]!.id).toBeUndefined();
  });

  test("the row lookup reuses the caller's query and selects only the timeline id", async () => {
    await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Completed,
    });

    const call: {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
      skip: number;
      limit: number;
      props: { isRoot: boolean };
    } = logFindBySpy.mock.calls[0]![0] as {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
      skip: number;
      limit: number;
      props: { isRoot: boolean };
    };

    expect(call.query["_id"]).toBe(LOG_ID.toString());
    expect(call.select["onCallDutyPolicyExecutionLogTimelineId"]).toBe(true);
    expect(call.skip).toBe(0);
    expect(call.limit).toBe(LIMIT_PER_PROJECT);
    expect(call.props.isRoot).toBe(true);
  });

  test("the hook returns the onUpdate it was handed", async () => {
    const returned: OnUpdate<Model> = await callOnUpdateSuccess({
      status: UserNotificationExecutionStatus.Completed,
    });

    expect(returned.updateBy.data.status).toBe(
      UserNotificationExecutionStatus.Completed,
    );
  });
});

/*
 * ------------------------------------------------------------------------- *
 * (D) onBeforeCreate - the status stamp.
 * -------------------------------------------------------------------------
 */

describe("UserOnCallLogService.onBeforeCreate - status is always Scheduled", () => {
  function createBy(data: Record<string, unknown>): CreateBy<Model> {
    return {
      data: data as unknown as Model,
      props: { isRoot: true },
    } as unknown as CreateBy<Model>;
  }

  test("a create with no status is stamped Scheduled", async () => {
    const create: CreateBy<Model> = createBy({ projectId: PROJECT_ID });

    await callOnBeforeCreate(create);

    expect(create.data.status).toBe(UserNotificationExecutionStatus.Scheduled);
  });

  test.each<[UserNotificationExecutionStatus]>([
    [UserNotificationExecutionStatus.Started],
    [UserNotificationExecutionStatus.Executing],
    [UserNotificationExecutionStatus.Completed],
    [UserNotificationExecutionStatus.Error],
  ])(
    "a caller asking for %s is overridden back to Scheduled",
    async (status: UserNotificationExecutionStatus): Promise<void> => {
      /*
       * A row created already Completed (or already Error) would never be
       * picked up by ExecutePendingExecutions, so this stamp is what guarantees
       * the escalation actually enters the pipeline.
       */
      const create: CreateBy<Model> = createBy({ status: status });

      await callOnBeforeCreate(create);

      expect(create.data.status).toBe(
        UserNotificationExecutionStatus.Scheduled,
      );
    },
  );

  test("a nonsense status string is also overridden", async () => {
    const create: CreateBy<Model> = createBy({ status: "Whatever" });

    await callOnBeforeCreate(create);

    expect(create.data.status).toBe(UserNotificationExecutionStatus.Scheduled);
  });

  test("the hook returns the same createBy with a null carryForward", async () => {
    const create: CreateBy<Model> = createBy({ projectId: PROJECT_ID });

    const result: OnCreate<Model> = await callOnBeforeCreate(create);

    expect(result.createBy).toBe(create);
    expect(result.carryForward).toBeNull();
  });

  test("nothing else on the create payload is touched", async () => {
    const create: CreateBy<Model> = createBy({
      projectId: PROJECT_ID,
      userId: USER_ID,
      statusMessage: "set by caller",
    });

    await callOnBeforeCreate(create);

    expect(create.data.projectId).toBe(PROJECT_ID);
    expect(create.data.userId).toBe(USER_ID);
    expect(create.data.statusMessage).toBe("set by caller");
  });
});

/*
 * ------------------------------------------------------------------------- *
 * The one rules read's helpers (#12333): when the rules read are the cell
 * the immediate ones used to be read in, and which of them send now.
 * -------------------------------------------------------------------------
 */

describe("isSamePagingRuleCell and isImmediateRule", () => {
  test("two severities read the same rules when each key is alike - in any case", () => {
    expect(
      isSamePagingRuleCell(
        { incidentSeverityId: INCIDENT_SEVERITY_ID },
        {
          incidentSeverityId: new ObjectID(
            INCIDENT_SEVERITY_ID.toString().toUpperCase(),
          ),
          alertSeverityId: undefined,
        },
      ),
    ).toBe(true);
    expect(
      isSamePagingRuleCell(
        { alertSeverityId: ALERT_SEVERITY_ID },
        { alertSeverityId: EPISODE_ALERT_SEVERITY_ID },
      ),
    ).toBe(false);
    expect(
      isSamePagingRuleCell(
        { incidentSeverityId: INCIDENT_SEVERITY_ID },
        { alertSeverityId: INCIDENT_SEVERITY_ID },
      ),
    ).toBe(false);
  });

  test("no severity (null) is like nothing but itself - not every severity (undefined)", () => {
    const none: ObjectID = null as unknown as ObjectID;

    expect(
      isSamePagingRuleCell(
        { incidentSeverityId: none },
        { incidentSeverityId: undefined },
      ),
    ).toBe(false);
    expect(
      isSamePagingRuleCell(
        { incidentSeverityId: none },
        { incidentSeverityId: none },
      ),
    ).toBe(true);
    expect(
      isSamePagingRuleCell(
        { incidentSeverityId: none },
        { incidentSeverityId: INCIDENT_SEVERITY_ID },
      ),
    ).toBe(false);
  });

  test("a log that names no record reads no rules: like nothing but another", () => {
    expect(isSamePagingRuleCell(null, {})).toBe(false);
    expect(isSamePagingRuleCell({}, null)).toBe(false);
    expect(isSamePagingRuleCell(null, null)).toBe(true);
  });

  test("a rule sends now when it waits for nothing; one read without its wait does not", () => {
    expect(isImmediateRule({ notifyAfterMinutes: 0 })).toBe(true);
    expect(isImmediateRule({ notifyAfterMinutes: 5 })).toBe(false);
    expect(isImmediateRule({ notifyAfterMinutes: undefined } as never)).toBe(
      false,
    );
    expect(isImmediateRule({ notifyAfterMinutes: null } as never)).toBe(false);
    expect(isImmediateRule({ notifyAfterMinutes: "0" } as never)).toBe(true);
  });
});
