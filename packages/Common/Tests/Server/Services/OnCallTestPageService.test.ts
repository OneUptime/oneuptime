import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import User from "../../../Models/DatabaseModels/User";
import UserNotificationRule from "../../../Models/DatabaseModels/UserNotificationRule";
import UserOnCallLogTimeline from "../../../Models/DatabaseModels/UserOnCallLogTimeline";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import AlertSeverityService from "../../../Server/Services/AlertSeverityService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import IncidentSeverityService from "../../../Server/Services/IncidentSeverityService";
import OnCallDutyPolicyEscalationRuleScheduleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyEscalationRuleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyEscalationRuleTeamService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleTeamService";
import OnCallDutyPolicyEscalationRuleUserService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleUserService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyExecutionLogTimelineService from "../../../Server/Services/OnCallDutyPolicyExecutionLogTimelineService";
import OnCallDutyPolicyScheduleService from "../../../Server/Services/OnCallDutyPolicyScheduleService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import OnCallTestPageService, {
  ON_CALL_TEST_PAGE_NOT_AUTHORIZED_MESSAGE,
  getAcknowledgement,
  getNotPagedMessage,
  getPreviewMethodsOfRule,
  getPreviewWarningCodes,
  getPreviewWarnings,
  getReachedThroughText,
  getResultStatus,
  getStepStatus,
  toDelivery,
  toDeliveryLogReading,
} from "../../../Server/Services/OnCallTestPageService";
import ProjectCallSMSConfigService from "../../../Server/Services/ProjectCallSMSConfigService";
import ProjectService from "../../../Server/Services/ProjectService";
import SmsLogService from "../../../Server/Services/SmsLogService";
import CallLogService from "../../../Server/Services/CallLogService";
import WhatsAppLogService from "../../../Server/Services/WhatsAppLogService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import UserNotificationRuleService from "../../../Server/Services/UserNotificationRuleService";
import UserOnCallLogTimelineService from "../../../Server/Services/UserOnCallLogTimelineService";
import UserService from "../../../Server/Services/UserService";
import logger from "../../../Server/Utils/Logger";
import OnCallTestPageEvents from "../../../Server/Utils/OnCall/OnCallTestPageEvents";
import ProjectMembership from "../../../Server/Utils/TeamMember/ProjectMembership";
import PendingInviteeProfiles, {
  WithheldProfile,
} from "../../../Server/Utils/TeamMember/PendingInviteeProfiles";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CallStatus from "../../../Types/Call/CallStatus";
import { getSentToCallAndSmsGatewayMessage } from "../../../Types/CallAndSMS/CallAndSmsGatewayLine";
import Email from "../../../Types/Email";
import MailStatus from "../../../Types/Mail/MailStatus";
import {
  NotificationLogKind,
  NotificationLogStatusLine,
} from "../../../Types/Notification/NotificationLogStatus";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import TooManyRequestsException from "../../../Types/Exception/TooManyRequestsException";
import Name from "../../../Types/Name";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyExecutionLogTimelineStatus from "../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  NOT_A_PROJECT_MEMBER_TIMELINE_MESSAGE,
  PUSH_NOT_SENT_TO_BROWSER_THAT_NO_LONGER_RECEIVES_MESSAGE,
  SENDING_NOTIFICATION_TO_USER_TIMELINE_MESSAGE,
} from "../../../Types/OnCallDutyPolicy/OnCallPageLine";
import {
  getCallAnsweredAndLastedMessage,
  getCallIdStatusMessage,
  getCallOutcomeMessage,
  getMessageIdStatusMessage,
  getProviderDeliveryStatusMessage,
} from "../../../Types/OnCallDutyPolicy/OnCallSentLine";
import {
  ON_CALL_TEST_PAGES_PER_PROJECT_PER_HOUR,
  ON_CALL_TEST_PAGE_LIMIT_UNREADABLE_MESSAGE,
  ON_CALL_TEST_PAGE_PROJECT_LIMIT_MESSAGE,
  ON_CALL_TEST_PAGE_ENDED_UNANSWERED_MESSAGE,
  ON_CALL_TEST_PAGE_ANSWER_WINDOW_IN_MINUTES,
  OnCallTestPageDelivery as OnCallTestPageResultDelivery,
  OnCallTestPageDeliveryStatus,
  OnCallTestPageFix,
  OnCallTestPageKind,
  OnCallTestPageLineCode,
  OnCallTestPageNotPaged,
  OnCallTestPageNotPagedCode,
  OnCallTestPagePreview,
  OnCallTestPagePreviewMethod,
  OnCallTestPagePreviewPerson,
  OnCallTestPageReachedThroughCode,
  OnCallTestPageRecordKind,
  OnCallTestPageResult,
  OnCallTestPageResultSummary,
  OnCallTestPageStatus,
  OnCallTestPageStepStatus,
  OnCallTestPageWarningCode,
  getOnCallTestPagePersonTooSoonMessage,
  getOnCallTestPagePolicyTooSoonMessage,
} from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import Phone from "../../../Types/Phone";
import PushStatus from "../../../Types/PushNotification/PushStatus";
import SmsStatus from "../../../Types/SmsStatus";
import TelegramStatus from "../../../Types/TelegramStatus";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";
import UserNotificationStatus from "../../../Types/UserNotification/UserNotificationStatus";
import UserType from "../../../Types/UserType";
import WhatsAppStatus from "../../../Types/WhatsAppStatus";
import {
  ProjectNotificationChannel,
  getProjectNotificationChannelOffMessage,
} from "../../../Utils/Project/NotificationChannels";
import { expectUserIdWhileMember } from "../TestingUtils/MembershipCondition";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * SENDING A TEST PAGE, AND WHAT BECAME OF IT (OnCallTestPageService).
 *
 * Who may send one (anybody to themselves; to a member, who may send them a
 * setup reminder), how often (a person every two minutes, a policy every
 * five, twenty a project an hour - refused while the shared cache cannot be
 * read), what it will send before it is sent, and the chain as it happened.
 */

const PROJECT: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000001");
const POLICY: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000002");
const RUN: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000003");
const SEVERITY: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000004");
const RULE_1: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000005");
const TEAM: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000006");
const SCHEDULE: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000007");
const LINE_ANA: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000008");
const LINE_BOB: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000009");
const ANA: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-0000000000a1");
const BOB: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-0000000000b1");
const CARA: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-0000000000c1");
const DAN: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-0000000000d1");

const NAMES: Record<string, string> = {
  [ANA.toString()]: "Ana Lopez",
  [BOB.toString()]: "Bob Stone",
  [CARA.toString()]: "Cara Diaz",
  [DAN.toString()]: "Dan Wu",
};

function memberProps(
  permissions: Array<Permission>,
  userId: ObjectID = ANA,
): DatabaseCommonInteractionProps {
  const tenantPermission: UserTenantAccessPermission = {
    projectId: PROJECT,
    _type: "UserTenantAccessPermission",
    permissions: permissions.map((permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        isBlockPermission: false,
      };
    }),
  };

  return {
    userId: userId,
    tenantId: PROJECT,
    userType: UserType.User,
    userTenantAccessPermission: {
      [PROJECT.toString()]: tenantPermission,
    },
  };
}

let setIfNotExists: jest.SpyInstance;
let incrementIfBelow: jest.SpyInstance;
let deleteIfValue: jest.SpyInstance;
let sent: jest.SpyInstance;

beforeEach(() => {
  setIfNotExists = jest
    .spyOn(GlobalCache, "setStringIfNotExists")
    .mockResolvedValue(true as never);
  incrementIfBelow = jest
    .spyOn(GlobalCache, "incrementIfBelow")
    .mockResolvedValue(1 as never);
  deleteIfValue = jest
    .spyOn(GlobalCache, "deleteKeyIfValue")
    .mockResolvedValue(true as never);

  jest
    .spyOn(IncidentSeverityService, "findOneBy")
    .mockResolvedValue({ name: "Critical" } as never);
  jest
    .spyOn(AlertSeverityService, "findOneBy")
    .mockResolvedValue({ name: "High" } as never);
  jest
    .spyOn(IncidentSeverityService, "findOneById")
    .mockResolvedValue({ name: "Critical" } as never);
  jest
    .spyOn(AlertSeverityService, "findOneById")
    .mockResolvedValue({ name: "High" } as never);

  jest.spyOn(ProjectMembership, "isMember").mockResolvedValue(true as never);

  jest.spyOn(UserService, "findOneById").mockImplementation((async (data: {
    id: ObjectID;
  }) => {
    const user: User = new User();
    user.id = data.id;
    user.name = new Name(NAMES[data.id.toString()] || "Someone");
    return user;
  }) as never);

  sent = jest
    .spyOn(OnCallTestPageEvents, "onTestPageSent")
    .mockImplementation(() => {
      return undefined;
    });

  jest.spyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who may send a test page to a member", () => {
  test.each([
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.OnCallAdmin,
    Permission.EditProjectOnCallDutyPolicy,
  ])("%s may", (permission: Permission) => {
    expect(() => {
      OnCallTestPageService.assertMaySendToMember(memberProps([permission]));
    }).not.toThrow();
  });

  test.each([
    Permission.ProjectMember,
    Permission.OnCallMember,
    Permission.Viewer,
  ])(
    "%s may not: a test pages somebody else, under the project's name",
    (permission: Permission) => {
      expect(() => {
        OnCallTestPageService.assertMaySendToMember(memberProps([permission]));
      }).toThrow(ON_CALL_TEST_PAGE_NOT_AUTHORIZED_MESSAGE);
    },
  );

  test("a master admin may", () => {
    expect(() => {
      OnCallTestPageService.assertMaySendToMember({
        isMasterAdmin: true,
        userId: ANA,
      });
    }).not.toThrow();
  });
});

describe("how often tests are sent", () => {
  const KEY: {
    namespace: string;
    id: ObjectID;
    intervalInSeconds: number;
    tooSoonMessage: string;
  } = {
    namespace: "oncall-test-page-person",
    id: BOB,
    intervalInSeconds: 120,
    tooSoonMessage: getOnCallTestPagePersonTooSoonMessage(120),
  };

  const NOW: Date = new Date("2026-11-11T09:30:00.000Z");
  const HOUR: number = Math.floor(NOW.getTime() / (60 * 60 * 1000));

  test("claims the person's window, then counts one of the project's hour", async () => {
    await OnCallTestPageService.claimLimits({
      projectId: PROJECT,
      key: KEY,
      now: NOW,
    });

    expect(setIfNotExists).toHaveBeenCalledTimes(1);
    expect(setIfNotExists.mock.calls[0]![0]).toBe("oncall-test-page-person");
    expect(setIfNotExists.mock.calls[0]![1]).toBe(
      `${PROJECT.toString()}:${BOB.toString()}`,
    );
    expect(setIfNotExists.mock.calls[0]![3]).toEqual({
      expiresInSeconds: 120,
    });
    expect(incrementIfBelow).toHaveBeenCalledWith(
      "oncall-test-page-project",
      `${PROJECT.toString()}:${HOUR}`,
      {
        limit: ON_CALL_TEST_PAGES_PER_PROJECT_PER_HOUR,
        expiresInSeconds: 3600,
      },
    );
    expect(ON_CALL_TEST_PAGES_PER_PROJECT_PER_HOUR).toBe(20);
    expect(deleteIfValue).not.toHaveBeenCalled();
  });

  test("a second test inside the window is refused with how long to wait, and counts nothing", async () => {
    setIfNotExists.mockResolvedValue(false as never);

    await expect(
      OnCallTestPageService.claimLimits({
        projectId: PROJECT,
        key: KEY,
        now: NOW,
      }),
    ).rejects.toThrow(new TooManyRequestsException(KEY.tooSoonMessage));
    expect(incrementIfBelow).not.toHaveBeenCalled();
  });

  test("the project's twenty-first test in an hour is refused, and hands its window back", async () => {
    incrementIfBelow.mockResolvedValue(null as never);

    await expect(
      OnCallTestPageService.claimLimits({
        projectId: PROJECT,
        key: KEY,
        now: NOW,
      }),
    ).rejects.toThrow(ON_CALL_TEST_PAGE_PROJECT_LIMIT_MESSAGE);

    // Only the window this call claimed: its own token.
    expect(deleteIfValue).toHaveBeenCalledTimes(1);
    expect(deleteIfValue.mock.calls[0]![0]).toBe("oncall-test-page-person");
    expect(deleteIfValue.mock.calls[0]![1]).toBe(
      `${PROJECT.toString()}:${BOB.toString()}`,
    );
    expect(deleteIfValue.mock.calls[0]![2]).toBe(
      setIfNotExists.mock.calls[0]![2],
    );
  });

  test("a cache that cannot be read refuses the test rather than sending it without a limit", async () => {
    setIfNotExists.mockRejectedValue(new Error("redis is down") as never);

    await expect(
      OnCallTestPageService.claimLimits({ projectId: PROJECT, key: KEY }),
    ).rejects.toThrow(ON_CALL_TEST_PAGE_LIMIT_UNREADABLE_MESSAGE);
  });

  test("a project count that cannot be read refuses it too, and hands the window back", async () => {
    incrementIfBelow.mockRejectedValue(new Error("redis is down") as never);

    await expect(
      OnCallTestPageService.claimLimits({ projectId: PROJECT, key: KEY }),
    ).rejects.toThrow(ON_CALL_TEST_PAGE_LIMIT_UNREADABLE_MESSAGE);
    expect(deleteIfValue).toHaveBeenCalledTimes(1);
  });

  test("refusals are 429s", async () => {
    setIfNotExists.mockResolvedValue(false as never);

    await expect(
      OnCallTestPageService.claimLimits({ projectId: PROJECT, key: KEY }),
    ).rejects.toBeInstanceOf(TooManyRequestsException);
  });
});

/*
 * A fire drill's policies (#7012) claim their limits together, all or
 * nothing: a drill never pages some of its policies and is refused the
 * rest, and a refused one counts nothing and hands back every window.
 */
describe("the limits of several tests sent at once", () => {
  const POLICY_A: ObjectID = new ObjectID(
    "7e5ae000-0000-4000-8000-0000000000f1",
  );
  const POLICY_B: ObjectID = new ObjectID(
    "7e5ae000-0000-4000-8000-0000000000f2",
  );
  const POLICY_C: ObjectID = new ObjectID(
    "7e5ae000-0000-4000-8000-0000000000f3",
  );

  function policyKey(id: ObjectID): {
    namespace: string;
    id: ObjectID;
    intervalInSeconds: number;
    tooSoonMessage: string;
  } {
    return {
      namespace: "oncall-test-page-policy",
      id: id,
      intervalInSeconds: 300,
      tooSoonMessage: `Policy ${id.toString()} was tested a moment ago.`,
    };
  }

  const NOW: Date = new Date("2026-11-11T09:30:00.000Z");
  const HOUR: number = Math.floor(NOW.getTime() / (60 * 60 * 1000));

  test("claims each one's window, then one of the project's hour for each, in one add", async () => {
    await OnCallTestPageService.claimLimitsOfEach({
      projectId: PROJECT,
      keys: [policyKey(POLICY_A), policyKey(POLICY_B), policyKey(POLICY_C)],
      now: NOW,
    });

    expect(
      setIfNotExists.mock.calls.map((call: Array<unknown>) => {
        return [call[0], call[1], call[3]];
      }),
    ).toEqual(
      [POLICY_A, POLICY_B, POLICY_C].map((id: ObjectID) => {
        return [
          "oncall-test-page-policy",
          `${PROJECT.toString()}:${id.toString()}`,
          { expiresInSeconds: 300 },
        ];
      }),
    );
    expect(incrementIfBelow).toHaveBeenCalledTimes(1);
    expect(incrementIfBelow).toHaveBeenCalledWith(
      "oncall-test-page-project",
      `${PROJECT.toString()}:${HOUR}`,
      {
        limit: ON_CALL_TEST_PAGES_PER_PROJECT_PER_HOUR,
        expiresInSeconds: 3600,
        by: 3,
      },
    );
    expect(deleteIfValue).not.toHaveBeenCalled();
  });

  test("a window already taken refuses them all with its words, and hands back the ones claimed before it", async () => {
    setIfNotExists
      .mockResolvedValueOnce(true as never)
      .mockResolvedValueOnce(false as never);

    await expect(
      OnCallTestPageService.claimLimitsOfEach({
        projectId: PROJECT,
        keys: [policyKey(POLICY_A), policyKey(POLICY_B), policyKey(POLICY_C)],
        now: NOW,
      }),
    ).rejects.toThrow(
      new TooManyRequestsException(policyKey(POLICY_B).tooSoonMessage),
    );

    // The third is never asked for, and nothing is counted.
    expect(setIfNotExists).toHaveBeenCalledTimes(2);
    expect(incrementIfBelow).not.toHaveBeenCalled();
    expect(deleteIfValue).toHaveBeenCalledTimes(1);
    expect(deleteIfValue.mock.calls[0]![1]).toBe(
      `${PROJECT.toString()}:${POLICY_A.toString()}`,
    );
    expect(deleteIfValue.mock.calls[0]![2]).toBe(
      setIfNotExists.mock.calls[0]![2],
    );
  });

  test("a project hour without room for them all refuses them all, and hands back every window", async () => {
    incrementIfBelow.mockResolvedValue(null as never);

    await expect(
      OnCallTestPageService.claimLimitsOfEach({
        projectId: PROJECT,
        keys: [policyKey(POLICY_A), policyKey(POLICY_B)],
        now: NOW,
      }),
    ).rejects.toThrow(ON_CALL_TEST_PAGE_PROJECT_LIMIT_MESSAGE);

    expect(deleteIfValue).toHaveBeenCalledTimes(2);
    expect(
      deleteIfValue.mock.calls.map((call: Array<unknown>) => {
        return call[1];
      }),
    ).toEqual([
      `${PROJECT.toString()}:${POLICY_A.toString()}`,
      `${PROJECT.toString()}:${POLICY_B.toString()}`,
    ]);
  });

  test("a cache that cannot be read midway refuses them all, and hands back what it claimed", async () => {
    setIfNotExists
      .mockResolvedValueOnce(true as never)
      .mockRejectedValueOnce(new Error("redis is down") as never);

    await expect(
      OnCallTestPageService.claimLimitsOfEach({
        projectId: PROJECT,
        keys: [policyKey(POLICY_A), policyKey(POLICY_B)],
        now: NOW,
      }),
    ).rejects.toThrow(ON_CALL_TEST_PAGE_LIMIT_UNREADABLE_MESSAGE);

    expect(incrementIfBelow).not.toHaveBeenCalled();
    expect(deleteIfValue).toHaveBeenCalledTimes(1);
  });

  test("one key is claimed exactly as a single test is: one add, with no `by`", async () => {
    await OnCallTestPageService.claimLimitsOfEach({
      projectId: PROJECT,
      keys: [policyKey(POLICY_A)],
      now: NOW,
    });

    expect(incrementIfBelow).toHaveBeenCalledWith(
      "oncall-test-page-project",
      `${PROJECT.toString()}:${HOUR}`,
      {
        limit: ON_CALL_TEST_PAGES_PER_PROJECT_PER_HOUR,
        expiresInSeconds: 3600,
      },
    );
  });

  test("no keys claims nothing", async () => {
    await OnCallTestPageService.claimLimitsOfEach({
      projectId: PROJECT,
      keys: [],
      now: NOW,
    });

    expect(setIfNotExists).not.toHaveBeenCalled();
    expect(incrementIfBelow).not.toHaveBeenCalled();
  });
});

describe("sending a test page to a person", () => {
  let startTestPage: jest.SpyInstance;

  beforeEach(() => {
    startTestPage = jest
      .spyOn(OnCallDutyPolicyExecutionLogService, "startTestPage")
      .mockResolvedValue({
        executionLogId: RUN,
        outcome: { paged: [], notPaged: [], hadScheduleGap: false },
      } as never);
  });

  test("to themselves: one run paging them, credited to them, limited per person", async () => {
    await OnCallTestPageService.sendToPerson({
      projectId: PROJECT,
      targetUserId: ANA,
      sentByUserId: ANA,
      recordKind: OnCallTestPageRecordKind.Incident,
      severityId: SEVERITY,
    });

    expect(setIfNotExists.mock.calls[0]![0]).toBe("oncall-test-page-person");
    expect(setIfNotExists.mock.calls[0]![1]).toBe(
      `${PROJECT.toString()}:${ANA.toString()}`,
    );
    expect(setIfNotExists.mock.calls[0]![3]).toEqual({
      expiresInSeconds: 120,
    });
    expect(startTestPage).toHaveBeenCalledWith({
      projectId: PROJECT,
      userIds: [ANA],
      recordKind: OnCallTestPageRecordKind.Incident,
      severityId: SEVERITY,
      startedByUserId: ANA,
    });
    expect(sent).toHaveBeenCalledWith({
      projectId: PROJECT,
      executionLogId: RUN,
      sentByUserId: ANA,
      kind: OnCallTestPageKind.Self,
      recordKind: OnCallTestPageRecordKind.Incident,
    });
  });

  test("to a member: their window, and recorded as a member's test", async () => {
    await OnCallTestPageService.sendToPerson({
      projectId: PROJECT,
      targetUserId: BOB,
      sentByUserId: ANA,
      recordKind: OnCallTestPageRecordKind.Alert,
      severityId: SEVERITY,
    });

    expect(setIfNotExists.mock.calls[0]![1]).toBe(
      `${PROJECT.toString()}:${BOB.toString()}`,
    );
    expect(startTestPage.mock.calls[0]![0]).toMatchObject({
      userIds: [BOB],
      startedByUserId: ANA,
    });
    expect(sent.mock.calls[0]![0]).toMatchObject({
      kind: OnCallTestPageKind.Member,
    });
  });

  test("somebody who is not a member of the project is refused before anything is counted", async () => {
    (ProjectMembership.isMember as unknown as jest.Mock).mockResolvedValue(
      false as never,
    );

    await expect(
      OnCallTestPageService.sendToPerson({
        projectId: PROJECT,
        targetUserId: DAN,
        sentByUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      }),
    ).rejects.toBeInstanceOf(NotAuthorizedException);
    expect(setIfNotExists).not.toHaveBeenCalled();
    expect(startTestPage).not.toHaveBeenCalled();
  });

  test("a severity of another project is refused before anything is counted", async () => {
    jest
      .spyOn(IncidentSeverityService, "findOneBy")
      .mockResolvedValue(null as never);

    await expect(
      OnCallTestPageService.sendToPerson({
        projectId: PROJECT,
        targetUserId: ANA,
        sentByUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      }),
    ).rejects.toThrow("Pick one of this project's incident severities.");
    expect(setIfNotExists).not.toHaveBeenCalled();
  });

  test("the severity is looked up in the project, of the kind tested", async () => {
    const alertRead: jest.SpyInstance = jest
      .spyOn(AlertSeverityService, "findOneBy")
      .mockResolvedValue(null as never);

    await expect(
      OnCallTestPageService.readSeverity({
        projectId: PROJECT,
        recordKind: OnCallTestPageRecordKind.Alert,
        severityId: SEVERITY,
      }),
    ).rejects.toThrow("Pick one of this project's alert severities.");

    expect(
      (alertRead.mock.calls[0]![0] as { query: Record<string, unknown> }).query,
    ).toEqual({ _id: SEVERITY.toString(), projectId: PROJECT });
  });

  test("a refused test starts nothing", async () => {
    setIfNotExists.mockResolvedValue(false as never);

    await expect(
      OnCallTestPageService.sendToPerson({
        projectId: PROJECT,
        targetUserId: ANA,
        sentByUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      }),
    ).rejects.toBeInstanceOf(TooManyRequestsException);
    expect(startTestPage).not.toHaveBeenCalled();
    expect(sent).not.toHaveBeenCalled();
  });
});

describe("testing a policy", () => {
  let startPolicyTest: jest.SpyInstance;

  beforeEach(() => {
    jest
      .spyOn(OnCallDutyPolicyService, "findOneBy")
      .mockResolvedValue({ id: POLICY, name: "Primary" } as never);
    startPolicyTest = jest
      .spyOn(OnCallDutyPolicyExecutionLogService, "startPolicyTest")
      .mockResolvedValue(RUN as never);
  });

  test("its window is five minutes a policy; the run walks every level only when asked", async () => {
    const id: ObjectID = await OnCallTestPageService.testPolicy({
      projectId: PROJECT,
      policyId: POLICY,
      sentByUserId: ANA,
      recordKind: OnCallTestPageRecordKind.Incident,
      severityId: SEVERITY,
      walksEscalation: true,
    });

    expect(id).toBe(RUN);
    expect(setIfNotExists.mock.calls[0]![0]).toBe("oncall-test-page-policy");
    expect(setIfNotExists.mock.calls[0]![1]).toBe(
      `${PROJECT.toString()}:${POLICY.toString()}`,
    );
    expect(setIfNotExists.mock.calls[0]![3]).toEqual({
      expiresInSeconds: 300,
    });
    expect(startPolicyTest).toHaveBeenCalledWith({
      projectId: PROJECT,
      onCallDutyPolicyId: POLICY,
      recordKind: OnCallTestPageRecordKind.Incident,
      severityId: SEVERITY,
      walksEscalation: true,
      startedByUserId: ANA,
    });
    expect(sent.mock.calls[0]![0]).toMatchObject({
      kind: OnCallTestPageKind.Policy,
    });
  });

  test("tested again too soon, says how long to wait", async () => {
    setIfNotExists.mockResolvedValue(false as never);

    await expect(
      OnCallTestPageService.testPolicy({
        projectId: PROJECT,
        policyId: POLICY,
        sentByUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
        walksEscalation: false,
      }),
    ).rejects.toThrow(getOnCallTestPagePolicyTooSoonMessage(300));
    expect(startPolicyTest).not.toHaveBeenCalled();
  });

  test("a policy of another project is not found", async () => {
    jest
      .spyOn(OnCallDutyPolicyService, "findOneBy")
      .mockResolvedValue(null as never);

    await expect(
      OnCallTestPageService.testPolicy({
        projectId: PROJECT,
        policyId: POLICY,
        sentByUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
        walksEscalation: false,
      }),
    ).rejects.toThrow(new BadDataException("On-call policy not found."));
    expect(setIfNotExists).not.toHaveBeenCalled();
  });
});

describe("what a test will send, before it is sent", () => {
  let rulesRead: jest.SpyInstance;

  function rule(
    id: string,
    notifyAfterMinutes: number,
    methods: Partial<UserNotificationRule>,
  ): UserNotificationRule {
    return {
      id: new ObjectID(id),
      notifyAfterMinutes: notifyAfterMinutes,
      ...methods,
    } as unknown as UserNotificationRule;
  }

  beforeEach(() => {
    rulesRead = jest
      .spyOn(UserNotificationRuleService, "findBy")
      .mockResolvedValue([
        rule("7e5ae000-0000-4000-8000-000000000101", 5, {
          userCall: { phone: new Phone("+15550101"), isVerified: true },
        } as never),
        rule("7e5ae000-0000-4000-8000-000000000102", 0, {
          userSms: { phone: new Phone("+15550100"), isVerified: true },
        } as never),
        rule("7e5ae000-0000-4000-8000-000000000103", 0, {
          userEmail: {
            email: new Email("ana@example.com"),
            isVerified: false,
          },
        } as never),
      ] as never);

    jest
      .spyOn(UserNotificationRuleService, "findOneBy")
      .mockResolvedValue(null as never);

    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      enableSmsNotifications: true,
      enableCallNotifications: false,
      enableWhatsAppNotifications: true,
      enableTelegramNotifications: true,
      disableOnCallNotificationFallback: false,
    } as never);

    jest
      .spyOn(ProjectCallSMSConfigService, "getProjectDefaultTwilioConfig")
      .mockResolvedValue(undefined as never);
  });

  test("for yourself: your methods for the severity, in the order a page reaches them, with where to", async () => {
    const preview: OnCallTestPagePreview =
      await OnCallTestPageService.getPreview({
        projectId: PROJECT,
        callerUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      });

    expect(preview.kind).toBe(OnCallTestPageKind.Self);
    expect(preview.people).toHaveLength(1);

    const person: OnCallTestPagePreview["people"][number] = preview.people[0]!;

    expect(person.userName).toBe("Ana Lopez");
    expect(
      person.methods.map((method: { channel: OnCallPageChannel }) => {
        return method.channel;
      }),
    ).toEqual([
      OnCallPageChannel.SMS,
      OnCallPageChannel.Email,
      OnCallPageChannel.Call,
    ]);
    expect(person.methods[0]!.address).toBe("+15550100");
    expect(person.methods[2]!.notifyAfterMinutes).toBe(5);
    expect(person.hasNoRule).toBe(false);
  });

  test("reads the rules a real page of the severity runs", async () => {
    await OnCallTestPageService.getPreview({
      projectId: PROJECT,
      callerUserId: ANA,
      recordKind: OnCallTestPageRecordKind.Alert,
      severityId: SEVERITY,
    });

    const query: Record<string, unknown> = (
      rulesRead.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;

    expectUserIdWhileMember(query["userId"], {
      userId: ANA,
      projectId: PROJECT,
    });
    expect(query["ruleType"]).toBe(NotificationRuleType.ON_CALL_EXECUTED_ALERT);
    expect(query["alertSeverityId"]).toBe(SEVERITY);
    expect(query["incidentSeverityId"]).toBeUndefined();
    expect(query["isOptOut"]).toBeDefined();
  });

  test("warns about what will not go out: an unverified method, a channel the project turned off", async () => {
    const preview: OnCallTestPagePreview =
      await OnCallTestPageService.getPreview({
        projectId: PROJECT,
        callerUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      });

    expect(preview.people[0]!.warnings).toEqual([
      getProjectNotificationChannelOffMessage(ProjectNotificationChannel.Call),
      "This Email method is not verified, so the test can't use it.",
    ]);
  });

  test("the same warnings come as codes, with what each is about, for the Dashboard to word (#7015)", async () => {
    const preview: OnCallTestPagePreview =
      await OnCallTestPageService.getPreview({
        projectId: PROJECT,
        callerUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      });

    expect(preview.people[0]!.warningCodes).toEqual([
      {
        code: OnCallTestPageWarningCode.ChannelOff,
        channel: OnCallPageChannel.Call,
        message: getProjectNotificationChannelOffMessage(
          ProjectNotificationChannel.Call,
        ),
      },
      {
        code: OnCallTestPageWarningCode.MethodNotVerified,
        channel: OnCallPageChannel.Email,
        message: "This Email method is not verified, so the test can't use it.",
      },
    ]);
    // A test of a person has no "why them", and no levels to walk.
    expect(preview.people[0]!.reachedThroughCode).toBeUndefined();
    expect(preview.notPagedCodes).toEqual([]);
    expect(preview.walkLevels).toBeUndefined();
  });

  test("for a member: no addresses of theirs, and a member's kind", async () => {
    const preview: OnCallTestPagePreview =
      await OnCallTestPageService.getPreview({
        projectId: PROJECT,
        callerUserId: ANA,
        targetUserId: BOB,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      });

    expect(preview.kind).toBe(OnCallTestPageKind.Member);
    expect(preview.people[0]!.userName).toBe("Bob Stone");

    for (const method of preview.people[0]!.methods) {
      expect(method.address).toBeUndefined();
    }
  });

  test("with no rule for the severity: like a real page, what the fallback picks (#7262) - or nothing, opted out", async () => {
    rulesRead.mockResolvedValue([] as never);

    const fallbackRead: jest.SpyInstance = jest
      .spyOn(UserNotificationRuleService, "getFallbackRules")
      .mockResolvedValue([
        {
          channelName: "Email",
          rule: {
            notifyAfterMinutes: 0,
            userEmail: {
              email: new Email("ana@example.com"),
              isVerified: true,
            },
          } as unknown as UserNotificationRule,
        },
      ] as never);

    let preview: OnCallTestPagePreview = await OnCallTestPageService.getPreview(
      {
        projectId: PROJECT,
        callerUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      },
    );

    expect(preview.people[0]!.hasNoRule).toBe(true);
    // The fallback's reader, asked for the person and the kind of page tested.
    expect(fallbackRead).toHaveBeenCalledTimes(1);
    expect(fallbackRead.mock.calls[0]![0]).toEqual({
      projectId: PROJECT,
      userId: ANA,
      ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
    });
    expect(preview.people[0]!.methods).toEqual([
      {
        channel: OnCallPageChannel.Email,
        address: "ana@example.com",
        notifyAfterMinutes: 0,
        isVerified: true,
        canAcknowledge: true,
        isFallback: true,
      },
    ]);
    // One method listed: "the method above".
    expect(preview.people[0]!.warnings[0]).toBe(
      "No on-call rule covers this severity: like a real page, the test falls back to the method above.",
    );
    expect(preview.people[0]!.warningCodes![0]!.code).toBe(
      OnCallTestPageWarningCode.NoRuleFallsBackToListed,
    );

    fallbackRead.mockClear();
    jest
      .spyOn(UserNotificationRuleService, "findOneBy")
      .mockResolvedValue({ id: RULE_1 } as never);

    preview = await OnCallTestPageService.getPreview({
      projectId: PROJECT,
      callerUserId: ANA,
      recordKind: OnCallTestPageRecordKind.Incident,
      severityId: SEVERITY,
    });

    expect(preview.people[0]!.isOptedOut).toBe(true);
    expect(preview.people[0]!.warnings[0]).toBe(
      "Opted out of pages of this severity, so the test sends nothing.",
    );
    expect(preview.people[0]!.warningCodes).toEqual([
      {
        code: OnCallTestPageWarningCode.OptedOut,
        message:
          "Opted out of pages of this severity, so the test sends nothing.",
      },
    ]);
    // Opted out: nothing is sent, so the fallback is not asked.
    expect(preview.people[0]!.methods).toEqual([]);
    expect(fallbackRead).not.toHaveBeenCalled();
  });

  test("its cost counts the texts and calls it sends - never a call the project switched off, which sends nothing (#7529)", async () => {
    const preview: OnCallTestPagePreview =
      await OnCallTestPageService.getPreview({
        projectId: PROJECT,
        callerUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      });

    // Calls are off in this project: Ana's call is listed, warned of, and not counted.
    expect(preview.cost.smsCount).toBe(1);
    expect(preview.cost.callCount).toBe(0);
    expect(preview.cost.paidCallCount).toBe(0);
  });

  test("with calls on, the same call is counted", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      enableSmsNotifications: true,
      enableCallNotifications: true,
      enableWhatsAppNotifications: true,
      enableTelegramNotifications: true,
      disableOnCallNotificationFallback: false,
    } as never);

    const preview: OnCallTestPagePreview =
      await OnCallTestPageService.getPreview({
        projectId: PROJECT,
        callerUserId: ANA,
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: SEVERITY,
      });

    expect(preview.cost.smsCount).toBe(1);
    expect(preview.cost.callCount).toBe(1);
  });

  test("the project's switches are read once for the preview: its cost reads the ones its warnings read", async () => {
    const projectRead: jest.SpyInstance = jest.spyOn(
      ProjectService,
      "findOneById",
    );

    projectRead.mockClear();

    await OnCallTestPageService.getPreview({
      projectId: PROJECT,
      callerUserId: ANA,
      recordKind: OnCallTestPageRecordKind.Incident,
      severityId: SEVERITY,
    });

    expect(projectRead).toHaveBeenCalledTimes(1);
  });

  test("a cost asked for on its own reads the project's switches itself", async () => {
    const [cost]: Array<OnCallTestPagePreview["cost"]> =
      await OnCallTestPageService.getCosts({
        projectId: PROJECT,
        peopleOfEach: [
          [
            {
              userId: ANA.toString(),
              userName: "Ana Lopez",
              methods: [
                {
                  channel: OnCallPageChannel.Call,
                  notifyAfterMinutes: 0,
                  isVerified: true,
                  canAcknowledge: true,
                },
                {
                  channel: OnCallPageChannel.SMS,
                  notifyAfterMinutes: 0,
                  isVerified: true,
                  canAcknowledge: true,
                },
              ],
              hasNoRule: false,
              isOptedOut: false,
              warnings: [],
            },
          ],
        ],
      });

    expect(cost!.callCount).toBe(0);
    expect(cost!.smsCount).toBe(1);
  });

  /*
   * A number an administrator added that nobody verified yet (#12627): a
   * self-hosted server may page it (#11265), and How to Reach Me may name
   * it then. The preview says what a page does with it - sent, and priced,
   * exactly when the page sends it.
   */
  describe("a number an administrator added, not verified yet", () => {
    let policy: jest.SpyInstance;

    beforeEach(() => {
      policy = jest
        .spyOn(GlobalConfigService, "getAllowUnverifiedAdminPhoneNotifications")
        .mockResolvedValue(false as never);

      rulesRead.mockResolvedValue([
        rule("7e5ae000-0000-4000-8000-000000000104", 0, {
          userSms: {
            phone: new Phone("+15550100"),
            isVerified: false,
            isAddedByAdmin: true,
          },
        } as never),
        rule("7e5ae000-0000-4000-8000-000000000105", 5, {
          userCall: {
            phone: new Phone("+15550101"),
            isVerified: false,
            isAddedByAdmin: true,
          },
        } as never),
      ] as never);
    });

    const previewOfAna: () => Promise<
      OnCallTestPagePreview["people"][number]
    > = async (): Promise<OnCallTestPagePreview["people"][number]> => {
      const preview: OnCallTestPagePreview =
        await OnCallTestPageService.getPreview({
          projectId: PROJECT,
          callerUserId: ANA,
          recordKind: OnCallTestPageRecordKind.Incident,
          severityId: SEVERITY,
        });

      return preview.people[0]!;
    };

    test("with the server's policy on, the test sends to it, and warns of nothing unverified", async () => {
      policy.mockResolvedValue(true as never);

      const person: OnCallTestPagePreview["people"][number] =
        await previewOfAna();

      expect(
        person.methods.map((method: OnCallTestPagePreviewMethod) => {
          return [method.channel, method.isVerified];
        }),
      ).toEqual([
        [OnCallPageChannel.SMS, true],
        [OnCallPageChannel.Call, true],
      ]);
      expect(
        (person.warningCodes || []).filter(
          (warning: { code: OnCallTestPageWarningCode }): boolean => {
            return warning.code === OnCallTestPageWarningCode.MethodNotVerified;
          },
        ),
      ).toEqual([]);
    });

    test("with the policy off, it is listed as not verified: the test can't use it", async () => {
      const person: OnCallTestPagePreview["people"][number] =
        await previewOfAna();

      expect(
        person.methods.map((method: OnCallTestPagePreviewMethod) => {
          return method.isVerified;
        }),
      ).toEqual([false, false]);
      expect(
        (person.warningCodes || []).filter(
          (warning: { code: OnCallTestPageWarningCode }): boolean => {
            return warning.code === OnCallTestPageWarningCode.MethodNotVerified;
          },
        ),
      ).toHaveLength(2);
    });

    test("the rules are read with whether each number was added by an admin", async () => {
      await previewOfAna();

      const select: Record<string, Record<string, unknown>> = (
        rulesRead.mock.calls[0]![0] as {
          select: Record<string, Record<string, unknown>>;
        }
      ).select;

      expect(select["userSms"]!["isAddedByAdmin"]).toBe(true);
      expect(select["userCall"]!["isAddedByAdmin"]).toBe(true);
    });

    test("a policy that cannot be read is a no", async () => {
      policy.mockRejectedValue(new Error("database is away"));

      const person: OnCallTestPagePreview["people"][number] =
        await previewOfAna();

      expect(
        person.methods.map((method: OnCallTestPagePreviewMethod) => {
          return method.isVerified;
        }),
      ).toEqual([false, false]);
    });

    test("one rule read alone: a number its owner added, or a WhatsApp number, is not sent to even with the policy on", () => {
      const methods: Array<OnCallTestPagePreviewMethod> =
        getPreviewMethodsOfRule({
          rule: {
            notifyAfterMinutes: 0,
            userSms: {
              phone: new Phone("+15550100"),
              isVerified: false,
              isAddedByAdmin: false,
            },
            userWhatsApp: {
              phone: new Phone("+15550102"),
              isVerified: false,
              isAddedByAdmin: true,
            },
            userCall: {
              phone: new Phone("+15550101"),
              isVerified: false,
              isAddedByAdmin: true,
            },
          } as unknown as UserNotificationRule,
          showAddresses: false,
          allowUnverifiedAdminPhoneNotifications: true,
        });

      expect(
        methods.map((method: OnCallTestPagePreviewMethod) => {
          return [method.channel, method.isVerified];
        }),
      ).toEqual([
        [OnCallPageChannel.SMS, false],
        [OnCallPageChannel.WhatsApp, false],
        [OnCallPageChannel.Call, true],
      ]);
    });

    test("one rule read alone, with nothing said of the policy, is read as off", () => {
      expect(
        getPreviewMethodsOfRule({
          rule: {
            notifyAfterMinutes: 0,
            userCall: {
              phone: new Phone("+15550101"),
              isVerified: false,
              isAddedByAdmin: true,
            },
          } as unknown as UserNotificationRule,
          showAddresses: false,
        })[0]!.isVerified,
      ).toBe(false);
    });
  });

  /*
   * #13085: the view of who would be told reads a person's methods with
   * the numbers whose last pages were not delivered, as On-Call Readiness
   * marks them (#12946), by the id of each number's row. A test's own
   * preview is asked nothing of it, and says nothing of it: a test is how
   * one finds out whether the next page arrives.
   */
  describe("a number whose last pages were not delivered (#13085)", () => {
    const SMS_ID: ObjectID = new ObjectID(
      "7e5ae000-0000-4000-8000-0000000005a1",
    );
    const WHATSAPP_ID: ObjectID = new ObjectID(
      "7e5ae000-0000-4000-8000-0000000005a2",
    );
    const OTHER_SMS_ID: ObjectID = new ObjectID(
      "7e5ae000-0000-4000-8000-0000000005a3",
    );

    // The ids as Readiness keys them: lower-cased.
    const undelivered: ReadonlySet<string> = new Set<string>([
      SMS_ID.toString().toLowerCase(),
      WHATSAPP_ID.toString().toLowerCase(),
    ]);

    test("a rule's number among them is marked, by its id; every other method is not", () => {
      const methods: Array<OnCallTestPagePreviewMethod> =
        getPreviewMethodsOfRule({
          rule: {
            notifyAfterMinutes: 0,
            userSmsId: new ObjectID(SMS_ID.toString().toUpperCase()),
            userSms: { phone: new Phone("+15550100"), isVerified: true },
            // A rule the fallback builds names the row itself.
            userWhatsApp: {
              id: WHATSAPP_ID,
              phone: new Phone("+15550102"),
              isVerified: true,
            },
            userEmail: {
              email: new Email("ana@example.com"),
              isVerified: true,
            },
          } as unknown as UserNotificationRule,
          showAddresses: false,
          undeliveredMethodIds: undelivered,
        });

      expect(
        methods.map((method: OnCallTestPagePreviewMethod) => {
          return [method.channel, method.isUndelivered];
        }),
      ).toEqual([
        [OnCallPageChannel.Email, undefined],
        [OnCallPageChannel.SMS, true],
        [OnCallPageChannel.WhatsApp, true],
      ]);
      expect(Object.keys(methods[0]!).includes("isUndelivered")).toBe(false);
    });

    // An email address whose last emails bounced is marked so too (#13086).
    test("an email address among them is marked, by its id, whether the rule names it or the fallback's row does", () => {
      const EMAIL_ID: ObjectID = new ObjectID(
        "7e5ae000-0000-4000-8000-0000000005a4",
      );
      const bounced: ReadonlySet<string> = new Set<string>([
        EMAIL_ID.toString().toLowerCase(),
      ]);

      for (const rule of [
        {
          notifyAfterMinutes: 0,
          userEmailId: new ObjectID(EMAIL_ID.toString().toUpperCase()),
          userEmail: { email: new Email("ana@example.com"), isVerified: true },
        },
        {
          notifyAfterMinutes: 0,
          userEmail: {
            id: EMAIL_ID,
            email: new Email("ana@example.com"),
            isVerified: true,
          },
        },
      ]) {
        expect(
          getPreviewMethodsOfRule({
            rule: rule as unknown as UserNotificationRule,
            showAddresses: false,
            undeliveredMethodIds: bounced,
          }),
        ).toEqual([
          expect.objectContaining({
            channel: OnCallPageChannel.Email,
            isUndelivered: true,
          }),
        ]);
      }

      // Another address of theirs is not.
      expect(
        getPreviewMethodsOfRule({
          rule: {
            notifyAfterMinutes: 0,
            userEmailId: ObjectID.generate(),
            userEmail: {
              email: new Email("ana@example.org"),
              isVerified: true,
            },
          } as unknown as UserNotificationRule,
          showAddresses: false,
          undeliveredMethodIds: bounced,
        })[0]!.isUndelivered,
      ).toBeUndefined();
    });

    test("another number of theirs is not marked", () => {
      expect(
        getPreviewMethodsOfRule({
          rule: {
            notifyAfterMinutes: 0,
            userSmsId: OTHER_SMS_ID,
            userSms: { phone: new Phone("+15550103"), isVerified: true },
          } as unknown as UserNotificationRule,
          showAddresses: false,
          undeliveredMethodIds: undelivered,
        })[0]!.isUndelivered,
      ).toBeUndefined();
    });

    test("asked nothing of it, as a test's preview is, nothing is said of it", () => {
      expect(
        Object.keys(
          getPreviewMethodsOfRule({
            rule: {
              notifyAfterMinutes: 0,
              userSmsId: SMS_ID,
              userSms: { phone: new Phone("+15550100"), isVerified: true },
            } as unknown as UserNotificationRule,
            showAddresses: false,
          })[0]!,
        ).includes("isUndelivered"),
      ).toBe(false);
    });

    test("one person's methods: the rules are read with their numbers' ids, and the fallback's pick is marked too", async () => {
      rulesRead.mockResolvedValue([
        rule("7e5ae000-0000-4000-8000-000000000106", 0, {
          userSmsId: SMS_ID,
          userSms: { phone: new Phone("+15550100"), isVerified: true },
        } as never),
      ] as never);

      const person: OnCallTestPagePreviewPerson =
        await OnCallTestPageService.getPersonPreview({
          projectId: PROJECT,
          userId: ANA,
          recordKind: OnCallTestPageRecordKind.Incident,
          severityId: SEVERITY,
          showAddresses: false,
          project: null,
          undeliveredMethodIds: undelivered,
        });

      expect(person.methods).toEqual([
        {
          channel: OnCallPageChannel.SMS,
          notifyAfterMinutes: 0,
          isVerified: true,
          canAcknowledge: true,
          isUndelivered: true,
        },
      ]);

      const select: Record<string, unknown> = (
        rulesRead.mock.calls[0]![0] as { select: Record<string, unknown> }
      ).select;

      expect(select["userSmsId"]).toBe(true);
      expect(select["userWhatsAppId"]).toBe(true);
      expect(select["userEmailId"]).toBe(true);

      // No rule: the fallback's one paid pick is a number not delivered.
      rulesRead.mockResolvedValue([] as never);

      const pickedSms: UserNotificationRule = {
        userSmsId: SMS_ID,
        userSms: { phone: new Phone("+15550100"), isVerified: true },
      } as unknown as UserNotificationRule;

      jest
        .spyOn(UserNotificationRuleService, "getFallbackRules")
        .mockResolvedValue([{ channelName: "SMS", rule: pickedSms }] as never);

      const noRule: OnCallTestPagePreviewPerson =
        await OnCallTestPageService.getPersonPreview({
          projectId: PROJECT,
          userId: ANA,
          recordKind: OnCallTestPageRecordKind.Incident,
          severityId: SEVERITY,
          showAddresses: false,
          project: null,
          readsFallbackMethods: true,
          undeliveredMethodIds: undelivered,
        });

      expect(
        noRule.methods.map((method: OnCallTestPagePreviewMethod) => {
          return [method.channel, method.isFallback, method.isUndelivered];
        }),
      ).toEqual([[OnCallPageChannel.SMS, true, true]]);
    });
  });
});

describe("who a policy's first level pages right now", () => {
  beforeEach(() => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleService, "findBy")
      .mockResolvedValue([
        { id: RULE_1, order: 1 },
        { id: new ObjectID("7e5ae000-0000-4000-8000-000000000201"), order: 2 },
      ] as never);

    jest
      .spyOn(OnCallDutyPolicyEscalationRuleTeamService, "findBy")
      .mockResolvedValue([
        { teamId: TEAM, team: { name: "Platform" } },
      ] as never);
    jest
      .spyOn(TeamMemberService, "getUsersInTeams")
      .mockResolvedValue([{ id: ANA }, { id: BOB }] as never);

    jest
      .spyOn(OnCallDutyPolicyEscalationRuleUserService, "findBy")
      .mockResolvedValue([{ userId: BOB }, { userId: DAN }] as never);

    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue([
        {
          onCallDutyPolicyScheduleId: SCHEDULE,
          onCallDutyPolicySchedule: { name: "Primary rotation" },
          pageNextInRotation: false,
        },
      ] as never);
    jest
      .spyOn(OnCallDutyPolicyScheduleService, "getCurrentOnCallInSchedule")
      .mockResolvedValue({ userId: CARA } as never);

    jest
      .spyOn(OnCallDutyPolicyEscalationRuleService, "getAwayOverride")
      .mockResolvedValue(null as never);

    jest
      .spyOn(ProjectMembership, "getMemberUserIds")
      .mockResolvedValue(
        new Set<string>([
          ANA.toString().toLowerCase(),
          BOB.toString().toLowerCase(),
          CARA.toString().toLowerCase(),
        ]) as never,
      );
    (ProjectMembership.isMember as unknown as jest.Mock).mockImplementation(
      (async (data: { userId: ObjectID }) => {
        return data.userId.toString() !== DAN.toString();
      }) as never,
    );
  });

  test("each team's members, its people and who is on call, once each - and who it cannot reach, and why", async () => {
    const level: Awaited<
      ReturnType<typeof OnCallTestPageService.readFirstLevel>
    > = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(
      level.targets.map(
        (target: { userId: ObjectID; reachedThrough?: string | undefined }) => {
          return [target.userId.toString(), target.reachedThrough];
        },
      ),
    ).toEqual([
      [ANA.toString(), "Team Platform"],
      [BOB.toString(), "Team Platform"],
      [CARA.toString(), "Schedule Primary rotation"],
    ]);
    expect(level.notPaged).toEqual(["Dan Wu is not a member of this project."]);
    expect(level.levelCount).toBe(2);

    // The same, as codes the Dashboard words in its reader's language (#7015).
    expect(
      level.targets.map(
        (target: {
          reachedThroughCode?:
            | { code: OnCallTestPageReachedThroughCode; name: string }
            | undefined;
        }) => {
          return target.reachedThroughCode;
        },
      ),
    ).toEqual([
      { code: OnCallTestPageReachedThroughCode.Team, name: "Platform" },
      { code: OnCallTestPageReachedThroughCode.Team, name: "Platform" },
      {
        code: OnCallTestPageReachedThroughCode.Schedule,
        name: "Primary rotation",
      },
    ]);
    expect(level.notPagedCodes).toEqual([
      {
        code: OnCallTestPageNotPagedCode.NotProjectMember,
        userName: "Dan Wu",
        message: "Dan Wu is not a member of this project.",
      },
    ]);
  });

  /*
   * Someone only invited to the project - put on a rule before they
   * accepted - is named as the project knows them: the name typed for them,
   * else their address, never their account's own name (#9823).
   */
  test("someone only invited is not a member, named by the name typed for them, else their address", async () => {
    const withheldIn: jest.SpyInstance = jest
      .spyOn(PendingInviteeProfiles, "readWithheldProfilesInProject")
      .mockResolvedValue(
        new Map<string, WithheldProfile>([
          [DAN.toString().toLowerCase(), { inviteeName: "Dan (invited)" }],
        ]),
      );

    let level: Awaited<
      ReturnType<typeof OnCallTestPageService.readFirstLevel>
    > = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(level.notPaged).toEqual([
      "Dan (invited) is not a member of this project.",
    ]);
    expect(JSON.stringify(level)).not.toContain("Dan Wu");

    // One read for the level's people, in the policy's project.
    expect(withheldIn).toHaveBeenCalledTimes(1);
    expect(
      (withheldIn.mock.calls[0]![0] as { projectId: ObjectID }).projectId,
    ).toBe(PROJECT);

    withheldIn.mockResolvedValue(
      new Map<string, WithheldProfile>([
        [DAN.toString().toLowerCase(), { inviteeName: null }],
      ]),
    );
    (UserService.findOneById as unknown as jest.Mock).mockImplementation(
      (async (data: { id: ObjectID }) => {
        const user: User = new User();
        user.id = data.id;
        user.name = new Name(NAMES[data.id.toString()] || "Someone");
        user.email = new Email("dan@example.com");
        return user;
      }) as never,
    );

    level = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(level.notPaged).toEqual([
      "dan@example.com is not a member of this project.",
    ]);
  });

  test("somebody away with a cover is paged through who covers them; away with nobody covering, is said", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleService, "getAwayOverride")
      .mockImplementation((async (data: { userId: ObjectID }) => {
        if (data.userId.toString() === ANA.toString()) {
          return {
            coverUserId: CARA,
            endsAt: new Date("2026-11-12T09:00:00Z"),
          };
        }

        if (data.userId.toString() === BOB.toString()) {
          return {
            coverUserId: null,
            endsAt: new Date("2026-11-12T09:00:00Z"),
          };
        }

        return null;
      }) as never);

    const level: Awaited<
      ReturnType<typeof OnCallTestPageService.readFirstLevel>
    > = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(level.targets[0]).toEqual({
      userId: CARA,
      reachedThrough: "Covering for Ana Lopez",
      reachedThroughCode: {
        code: OnCallTestPageReachedThroughCode.CoveringFor,
        name: "Ana Lopez",
      },
    });
    expect(level.notPaged).toContainEqual(
      expect.stringMatching(
        /^Bob Stone is away until .+, with nobody covering\.$/,
      ),
    );
    // When they are back goes as a date, for the reader's own clock.
    expect(level.notPagedCodes).toContainEqual({
      code: OnCallTestPageNotPagedCode.AwayWithNobodyCovering,
      userName: "Bob Stone",
      awayUntil: "2026-11-12T09:00:00.000Z",
      message: expect.stringMatching(
        /^Bob Stone is away until .+, with nobody covering\.$/,
      ),
    });
  });

  test("a schedule with nobody on call, and a team with nobody in it, are said", async () => {
    jest
      .spyOn(OnCallDutyPolicyScheduleService, "getCurrentOnCallInSchedule")
      .mockResolvedValue(null as never);
    jest
      .spyOn(TeamMemberService, "getUsersInTeams")
      .mockResolvedValue([] as never);

    const level: Awaited<
      ReturnType<typeof OnCallTestPageService.readFirstLevel>
    > = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(level.notPaged).toEqual(
      expect.arrayContaining([
        "Team Platform has no members.",
        "Nobody is on call in schedule Primary rotation now.",
      ]),
    );
    expect(level.notPagedCodes).toEqual(
      expect.arrayContaining([
        {
          code: OnCallTestPageNotPagedCode.TeamHasNoMembers,
          teamName: "Platform",
          message: "Team Platform has no members.",
        },
        {
          code: OnCallTestPageNotPagedCode.NobodyOnCall,
          scheduleName: "Primary rotation",
          message: "Nobody is on call in schedule Primary rotation now.",
        },
      ]),
    );
  });

  test("REGRESSION (#12654): a schedule in its off hours is said as off hours until when - not as nobody on call", async () => {
    jest
      .spyOn(OnCallDutyPolicyScheduleService, "getCurrentOnCallInSchedule")
      .mockResolvedValue(null as never);
    jest
      .spyOn(OnCallDutyPolicyScheduleService, "getOffHoursInSchedule")
      .mockResolvedValue({
        isOffHours: true,
        onCallHoursBeginAt: new Date("2026-12-07T07:00:00.000Z"),
      } as never);

    const level: Awaited<
      ReturnType<typeof OnCallTestPageService.readFirstLevel>
    > = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    const offHours: OnCallTestPageNotPaged | undefined =
      level.notPagedCodes.find((notPaged: OnCallTestPageNotPaged) => {
        return notPaged.code === OnCallTestPageNotPagedCode.OffHours;
      });

    expect(offHours).toEqual({
      code: OnCallTestPageNotPagedCode.OffHours,
      scheduleName: "Primary rotation",
      onCallHoursBeginAt: "2026-12-07T07:00:00.000Z",
      message: expect.stringMatching(
        /^Schedule Primary rotation is off hours until .+: nobody is meant to be on call in it now\.$/,
      ),
    });
    expect(level.notPaged).not.toContain(
      "Nobody is on call in schedule Primary rotation now.",
    );
  });

  test("a schedule whose off hours cannot be read: nobody on call, as before", async () => {
    jest
      .spyOn(OnCallDutyPolicyScheduleService, "getCurrentOnCallInSchedule")
      .mockResolvedValue(null as never);
    jest
      .spyOn(OnCallDutyPolicyScheduleService, "getOffHoursInSchedule")
      .mockRejectedValue(new Error("the database is away") as never);

    const level: Awaited<
      ReturnType<typeof OnCallTestPageService.readFirstLevel>
    > = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(level.notPaged).toContain(
      "Nobody is on call in schedule Primary rotation now.",
    );
  });

  test("a schedule paged by its rotation: who is next, or that nobody is", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue([
        {
          onCallDutyPolicyScheduleId: SCHEDULE,
          onCallDutyPolicySchedule: { name: "Primary rotation" },
          pageNextInRotation: true,
        },
      ] as never);
    const next: jest.SpyInstance = jest
      .spyOn(OnCallDutyPolicyScheduleService, "getNextInRotationInSchedule")
      .mockResolvedValue({ nextUserId: CARA } as never);

    let level: Awaited<
      ReturnType<typeof OnCallTestPageService.readFirstLevel>
    > = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(level.targets[2]).toEqual({
      userId: CARA,
      reachedThrough: "Schedule Primary rotation (next in rotation)",
      reachedThroughCode: {
        code: OnCallTestPageReachedThroughCode.ScheduleNextInRotation,
        name: "Primary rotation",
      },
    });

    next.mockResolvedValue(null as never);

    level = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(level.notPagedCodes).toContainEqual({
      code: OnCallTestPageNotPagedCode.NobodyNextInRotation,
      scheduleName: "Primary rotation",
      message: "Nobody is next in the rotation of schedule Primary rotation.",
    });
  });

  test("a schedule paged as on call and as next in its rotation: both from one read of its layers (#9316)", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue([
        {
          onCallDutyPolicyScheduleId: SCHEDULE,
          onCallDutyPolicySchedule: { name: "Primary rotation" },
          pageNextInRotation: false,
        },
        {
          onCallDutyPolicyScheduleId: SCHEDULE,
          onCallDutyPolicySchedule: { name: "Primary rotation" },
          pageNextInRotation: true,
        },
      ] as never);
    const onCall: jest.SpyInstance = jest
      .spyOn(OnCallDutyPolicyScheduleService, "getCurrentOnCallInSchedule")
      .mockResolvedValue({ userId: CARA } as never);
    const next: jest.SpyInstance = jest
      .spyOn(OnCallDutyPolicyScheduleService, "getNextInRotationInSchedule")
      .mockResolvedValue({ nextUserId: ANA } as never);

    await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    const onCallReads: unknown = (
      onCall.mock.calls[0]![1] as { layerReads?: unknown }
    ).layerReads;
    const nextReads: unknown = (
      next.mock.calls[0]![1] as { layerReads?: unknown }
    ).layerReads;

    expect(onCallReads).toBeInstanceOf(Map);
    // The same reads: the schedule's layers are read once, for both.
    expect(nextReads).toBe(onCallReads);
    expect(onCall.mock.calls[0]![1]).toEqual(
      expect.objectContaining({ onCallDutyPolicyId: POLICY }),
    );
    expect(next.mock.calls[0]![1]).toEqual(
      expect.objectContaining({ onCallDutyPolicyId: POLICY }),
    );
  });

  test("a first level that names nobody says so, as the first", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleTeamService, "findBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleUserService, "findBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue([] as never);

    const level: Awaited<
      ReturnType<typeof OnCallTestPageService.readFirstLevel>
    > = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(level.targets).toEqual([]);
    expect(level.notPagedCodes).toEqual([
      {
        code: OnCallTestPageNotPagedCode.LevelNamesNobody,
        levelOrder: 1,
        message:
          "The first escalation rule pages nobody yet. Add people, a team or a schedule to it.",
      },
    ]);
  });

  test("a team with no name gives no reason, rather than half of one", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleTeamService, "findBy")
      .mockResolvedValue([{ teamId: TEAM, team: { name: "" } }] as never);
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleUserService, "findBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue([] as never);

    const level: Awaited<
      ReturnType<typeof OnCallTestPageService.readFirstLevel>
    > = await OnCallTestPageService.readFirstLevel({
      projectId: PROJECT,
      policyId: POLICY,
    });

    expect(level.targets).toEqual([{ userId: ANA }, { userId: BOB }]);
  });

  test("a policy with no escalation rules pages nobody, and says so", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleService, "findBy")
      .mockResolvedValue([] as never);

    expect(
      await OnCallTestPageService.readFirstLevel({
        projectId: PROJECT,
        policyId: POLICY,
      }),
    ).toEqual({
      targets: [],
      notPaged: [
        "This policy has no escalation rules yet, so a test pages nobody.",
      ],
      notPagedCodes: [
        {
          code: OnCallTestPageNotPagedCode.PolicyHasNoLevels,
          message:
            "This policy has no escalation rules yet, so a test pages nobody.",
        },
      ],
      levelCount: 0,
    });
  });
});

describe("what became of a test: the chain as it happened", () => {
  let runRead: jest.SpyInstance;

  function line(
    id: ObjectID,
    userId: ObjectID,
    status: OnCallDutyExecutionLogTimelineStatus,
  ): OnCallDutyPolicyExecutionLogTimeline {
    return {
      id: id,
      status: status,
      statusMessage: "",
      alertSentToUserId: userId,
      alertSentToUser: { name: new Name(NAMES[userId.toString()]!) },
      userBelongsToTeam: { name: "Platform" },
      onCallDutyPolicyEscalationRule: { name: "First", order: 1 },
    } as unknown as OnCallDutyPolicyExecutionLogTimeline;
  }

  function delivery(data: {
    id: string;
    userId: ObjectID;
    lineId: ObjectID;
    sms?: boolean;
    status: UserNotificationStatus;
    statusMessage?: string;
    sentAt: string;
    acknowledgedAt?: string;
  }): UserOnCallLogTimeline {
    return {
      id: new ObjectID(data.id),
      userId: data.userId,
      onCallDutyPolicyExecutionLogTimelineId: data.lineId,
      status: data.status,
      statusMessage: data.statusMessage || "",
      createdAt: new Date(data.sentAt),
      acknowledgedAt: data.acknowledgedAt
        ? new Date(data.acknowledgedAt)
        : undefined,
      isAcknowledged: Boolean(data.acknowledgedAt),
      ...(data.sms
        ? {
            userSmsId: new ObjectID("7e5ae000-0000-4000-8000-000000000301"),
            userSms: { phone: new Phone("+15550100") },
          }
        : {
            userEmailId: new ObjectID("7e5ae000-0000-4000-8000-000000000302"),
            userEmail: { email: new Email("bob@example.com") },
          }),
    } as unknown as UserOnCallLogTimeline;
  }

  beforeEach(() => {
    runRead = jest
      .spyOn(OnCallDutyPolicyExecutionLogService, "findOneBy")
      .mockResolvedValue({
        id: RUN,
        projectId: PROJECT,
        status: OnCallDutyPolicyStatus.Completed,
        statusMessage:
          "Test page acknowledged by Ana Lopez by SMS after 14 seconds.",
        createdAt: new Date("2026-11-11T09:00:00.000Z"),
        userNotificationEventType: UserNotificationEventType.TestPage,
        testPageRecordKind: OnCallTestPageRecordKind.Incident,
        testPageSeverityId: SEVERITY,
        testPageWalksEscalation: false,
        createdByUserId: DAN,
        acknowledgedAt: new Date("2026-11-11T09:00:14.000Z"),
        acknowledgedByUserId: ANA,
        acknowledgedByUser: { name: new Name("Ana Lopez") },
        onCallDutyPolicyId: POLICY,
        onCallDutyPolicy: { name: "Primary" },
      } as never);

    jest
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "findBy")
      .mockResolvedValue([
        line(
          LINE_ANA,
          ANA,
          OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
        ),
        line(LINE_BOB, BOB, OnCallDutyExecutionLogTimelineStatus.Error),
      ] as never);

    jest.spyOn(UserOnCallLogTimelineService, "findBy").mockResolvedValue([
      delivery({
        id: "7e5ae000-0000-4000-8000-000000000401",
        userId: ANA,
        lineId: LINE_ANA,
        sms: true,
        status: UserNotificationStatus.Acknowledged,
        sentAt: "2026-11-11T09:00:00.000Z",
        acknowledgedAt: "2026-11-11T09:00:14.000Z",
      }),
      delivery({
        id: "7e5ae000-0000-4000-8000-000000000402",
        userId: BOB,
        lineId: LINE_BOB,
        status: UserNotificationStatus.Error,
        statusMessage:
          "Email notification not sent because email bob@example.com is not verified.",
        sentAt: "2026-11-11T09:00:01.000Z",
      }),
    ] as never);

    jest.spyOn(SmsLogService, "findBy").mockResolvedValue([] as never);
  });

  test("a policy's test, acknowledged: by whom, by what, and how long after their message", async () => {
    const result: OnCallTestPageResult = await OnCallTestPageService.getResult({
      projectId: PROJECT,
      executionLogId: RUN,
      props: memberProps([], DAN),
    });

    expect(result).toMatchObject({
      executionLogId: RUN.toString(),
      kind: OnCallTestPageKind.Policy,
      policyId: POLICY.toString(),
      policyName: "Primary",
      recordKind: OnCallTestPageRecordKind.Incident,
      severityName: "Critical",
      walksEscalation: false,
      status: OnCallTestPageStatus.Acknowledged,
      startedAt: "2026-11-11T09:00:00.000Z",
      endsAt: "2026-11-11T09:15:00.000Z",
      acknowledgedByName: "Ana Lopez",
      acknowledgedChannel: OnCallPageChannel.SMS,
      acknowledgedAfterSeconds: 14,
    });
  });

  test("each step, with its messages, and where a message that did not go out is fixed", async () => {
    const result: OnCallTestPageResult = await OnCallTestPageService.getResult({
      projectId: PROJECT,
      executionLogId: RUN,
      props: { isRoot: true },
    });

    expect(result.steps).toHaveLength(2);
    expect(result.steps[0]).toMatchObject({
      status: OnCallTestPageStepStatus.Acknowledged,
      userName: "Ana Lopez",
      teamName: "Platform",
      levelOrder: 1,
      levelName: "First",
    });
    expect(result.steps[0]!.deliveries[0]).toMatchObject({
      channel: OnCallPageChannel.SMS,
      status: OnCallTestPageDeliveryStatus.Acknowledged,
      address: "+15550100",
      canAcknowledge: true,
    });
    expect(result.steps[1]!.status).toBe(OnCallTestPageStepStatus.Failed);
    expect(result.steps[1]!.deliveries[0]).toMatchObject({
      channel: OnCallPageChannel.Email,
      status: OnCallTestPageDeliveryStatus.Failed,
      fix: OnCallTestPageFix.NotificationMethods,
    });
  });

  test("who sent it may read it, as may who it paged", async () => {
    await expect(
      OnCallTestPageService.getResult({
        projectId: PROJECT,
        executionLogId: RUN,
        props: memberProps([], DAN),
      }),
    ).resolves.toBeDefined();

    await expect(
      OnCallTestPageService.getResult({
        projectId: PROJECT,
        executionLogId: RUN,
        props: memberProps([], BOB),
      }),
    ).resolves.toBeDefined();
  });

  test("somebody else needs to be allowed to read the project's execution logs", async () => {
    await expect(
      OnCallTestPageService.getResult({
        projectId: PROJECT,
        executionLogId: RUN,
        props: memberProps([], CARA),
      }),
    ).rejects.toThrow(ON_CALL_TEST_PAGE_NOT_AUTHORIZED_MESSAGE);

    await expect(
      OnCallTestPageService.getResult({
        projectId: PROJECT,
        executionLogId: RUN,
        props: memberProps([Permission.OnCallViewer], CARA),
      }),
    ).resolves.toBeDefined();
  });

  test("a run that is not a test page, or of another project, is not found", async () => {
    runRead.mockResolvedValue({
      id: RUN,
      userNotificationEventType: UserNotificationEventType.IncidentCreated,
    } as never);

    await expect(
      OnCallTestPageService.getResult({
        projectId: PROJECT,
        executionLogId: RUN,
        props: { isRoot: true },
      }),
    ).rejects.toThrow("Test page not found.");

    expect(
      (runRead.mock.calls[0]![0] as { query: Record<string, unknown> }).query,
    ).toEqual({ _id: RUN.toString(), projectId: PROJECT });
  });

  test("a test of people is yours when it paged only you, a member's when it paged somebody else", async () => {
    runRead.mockResolvedValue({
      id: RUN,
      status: OnCallDutyPolicyStatus.Executing,
      createdAt: new Date("2026-11-11T09:00:00.000Z"),
      userNotificationEventType: UserNotificationEventType.TestPage,
      testPageRecordKind: OnCallTestPageRecordKind.Incident,
      testPageSeverityId: SEVERITY,
      createdByUserId: ANA,
    } as never);

    jest
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "findBy")
      .mockResolvedValue([
        line(
          LINE_ANA,
          ANA,
          OnCallDutyExecutionLogTimelineStatus.NotificationSent,
        ),
      ] as never);

    let result: OnCallTestPageResult = await OnCallTestPageService.getResult({
      projectId: PROJECT,
      executionLogId: RUN,
      props: memberProps([], ANA),
    });

    expect(result.kind).toBe(OnCallTestPageKind.Self);
    expect(result.status).toBe(OnCallTestPageStatus.Paging);
    expect(result.policyId).toBeUndefined();

    jest
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "findBy")
      .mockResolvedValue([
        line(
          LINE_BOB,
          BOB,
          OnCallDutyExecutionLogTimelineStatus.NotificationSent,
        ),
      ] as never);

    result = await OnCallTestPageService.getResult({
      projectId: PROJECT,
      executionLogId: RUN,
      props: memberProps([], ANA),
    });

    expect(result.kind).toBe(OnCallTestPageKind.Member);
  });

  test("a text the provider says reached the phone reads Delivered", async () => {
    jest.spyOn(SmsLogService, "findBy").mockResolvedValue([
      {
        userOnCallLogTimelineId: new ObjectID(
          "7e5ae000-0000-4000-8000-000000000401",
        ),
        status: SmsStatus.Delivered,
      },
    ] as never);
    runRead.mockResolvedValue({
      id: RUN,
      status: OnCallDutyPolicyStatus.Executing,
      createdAt: new Date("2026-11-11T09:00:00.000Z"),
      userNotificationEventType: UserNotificationEventType.TestPage,
      testPageRecordKind: OnCallTestPageRecordKind.Incident,
      testPageSeverityId: SEVERITY,
      createdByUserId: ANA,
    } as never);
    jest.spyOn(UserOnCallLogTimelineService, "findBy").mockResolvedValue([
      delivery({
        id: "7e5ae000-0000-4000-8000-000000000401",
        userId: ANA,
        lineId: LINE_ANA,
        sms: true,
        status: UserNotificationStatus.Sent,
        sentAt: "2026-11-11T09:00:00.000Z",
      }),
    ] as never);

    const result: OnCallTestPageResult = await OnCallTestPageService.getResult({
      projectId: PROJECT,
      executionLogId: RUN,
      props: { isRoot: true },
    });

    expect(result.steps[0]!.deliveries[0]!.status).toBe(
      OnCallTestPageDeliveryStatus.Delivered,
    );
  });

  /*
   * ISSUE #7260: the result says each line it knows as a code too, with the
   * values it names, so the Dashboard words it in the reader's language -
   * the run's own line, each person's and each message's. Each keeps its
   * English for every other reader of the API, and a line no code stands
   * for - a provider's own error, an acknowledgement - comes without one.
   */
  test("each line it knows comes with its code and its English; a line it does not know, with its English alone", async () => {
    runRead.mockResolvedValue({
      id: RUN,
      projectId: PROJECT,
      status: OnCallDutyPolicyStatus.Completed,
      statusMessage: ON_CALL_TEST_PAGE_ENDED_UNANSWERED_MESSAGE,
      createdAt: new Date("2026-11-11T09:00:00.000Z"),
      userNotificationEventType: UserNotificationEventType.TestPage,
      testPageRecordKind: OnCallTestPageRecordKind.Incident,
      testPageSeverityId: SEVERITY,
      testPageWalksEscalation: false,
      createdByUserId: DAN,
      onCallDutyPolicyId: POLICY,
      onCallDutyPolicy: { name: "Primary" },
    } as never);

    jest
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "findBy")
      .mockResolvedValue([
        {
          ...line(
            LINE_ANA,
            ANA,
            OnCallDutyExecutionLogTimelineStatus.NotificationSent,
          ),
          statusMessage: SENDING_NOTIFICATION_TO_USER_TIMELINE_MESSAGE,
        },
        {
          ...line(LINE_BOB, BOB, OnCallDutyExecutionLogTimelineStatus.Skipped),
          statusMessage: NOT_A_PROJECT_MEMBER_TIMELINE_MESSAGE,
        },
      ] as never);

    const twilioError: string =
      "Twilio error 21610: Attempt to send to unsubscribed recipient.";

    jest.spyOn(UserOnCallLogTimelineService, "findBy").mockResolvedValue([
      delivery({
        id: "7e5ae000-0000-4000-8000-000000000401",
        userId: ANA,
        lineId: LINE_ANA,
        sms: true,
        status: UserNotificationStatus.Error,
        statusMessage: twilioError,
        sentAt: "2026-11-11T09:00:00.000Z",
      }),
      delivery({
        id: "7e5ae000-0000-4000-8000-000000000402",
        userId: ANA,
        lineId: LINE_ANA,
        status: UserNotificationStatus.Error,
        statusMessage:
          "Email notification not sent because email bob@example.com is not verified.",
        sentAt: "2026-11-11T09:00:01.000Z",
      }),
    ] as never);

    const result: OnCallTestPageResult = await OnCallTestPageService.getResult({
      projectId: PROJECT,
      executionLogId: RUN,
      props: { isRoot: true },
    });

    // The run's own line: nobody acknowledged it in its window.
    expect(result.statusMessage).toBe(
      ON_CALL_TEST_PAGE_ENDED_UNANSWERED_MESSAGE,
    );
    expect(result.statusMessageCode).toEqual({
      code: OnCallTestPageLineCode.EndedUnanswered,
      minutes: ON_CALL_TEST_PAGE_ANSWER_WINDOW_IN_MINUTES,
    });

    // A person's line: being paged, and one who is not a member, by name.
    expect(result.steps[0]!.statusMessage).toBe(
      SENDING_NOTIFICATION_TO_USER_TIMELINE_MESSAGE,
    );
    expect(result.steps[0]!.statusMessageCode).toEqual({
      code: OnCallTestPageLineCode.SendingToPerson,
    });
    expect(result.steps[1]!.statusMessage).toBe(
      NOT_A_PROJECT_MEMBER_TIMELINE_MESSAGE,
    );
    expect(result.steps[1]!.statusMessageCode).toEqual({
      code: OnCallTestPageLineCode.NotProjectMember,
      name: "Bob Stone",
    });

    // A message's line: the provider's own error has none, an unverified email has one.
    const [sms, email] = result.steps[0]!.deliveries;

    expect(sms!.statusMessage).toBe(twilioError);
    expect(sms!.statusMessageCode).toBeUndefined();
    expect(email!.statusMessage).toBe(
      "Email notification not sent because email bob@example.com is not verified.",
    );
    expect(email!.statusMessageCode).toEqual({
      code: OnCallTestPageLineCode.MethodNotVerified,
      channel: OnCallPageChannel.Email,
    });
  });

  test("a line names someone only invited to the project by the name typed for them, a member by their own (#9823)", async () => {
    jest
      .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "findBy")
      .mockResolvedValue([
        line(
          LINE_ANA,
          ANA,
          OnCallDutyExecutionLogTimelineStatus.NotificationSent,
        ),
        {
          ...line(LINE_BOB, BOB, OnCallDutyExecutionLogTimelineStatus.Skipped),
          statusMessage: NOT_A_PROJECT_MEMBER_TIMELINE_MESSAGE,
          overridedByUserId: CARA,
          overridedByUser: { name: new Name("Cara Diaz") },
        },
      ] as never);

    const withheldIn: jest.SpyInstance = jest
      .spyOn(PendingInviteeProfiles, "readWithheldProfilesInProject")
      .mockResolvedValue(
        new Map<string, WithheldProfile>([
          [BOB.toString().toLowerCase(), { inviteeName: "Bob (invited)" }],
          [CARA.toString().toLowerCase(), { inviteeName: "Cara (invited)" }],
        ]),
      );

    const result: OnCallTestPageResult = await OnCallTestPageService.getResult({
      projectId: PROJECT,
      executionLogId: RUN,
      props: { isRoot: true },
    });

    expect(result.steps[0]!.userName).toBe("Ana Lopez");
    expect(result.steps[1]!.userName).toBe("Bob (invited)");
    expect(result.steps[1]!.coveringForName).toBe("Cara (invited)");
    expect(result.steps[1]!.statusMessageCode).toEqual({
      code: OnCallTestPageLineCode.NotProjectMember,
      name: "Bob (invited)",
    });
    expect(JSON.stringify(result.steps)).not.toContain("Bob Stone");
    expect(JSON.stringify(result.steps)).not.toContain("Cara Diaz");

    // One read for the run's people, in its project.
    expect(withheldIn).toHaveBeenCalledTimes(1);
    expect(
      (withheldIn.mock.calls[0]![0] as { projectId: ObjectID }).projectId,
    ).toBe(PROJECT);
  });

  test("an acknowledged test's own line has no code: its words name who and how, as written", async () => {
    const result: OnCallTestPageResult = await OnCallTestPageService.getResult({
      projectId: PROJECT,
      executionLogId: RUN,
      props: { isRoot: true },
    });

    expect(result.statusMessage).toBe(
      "Test page acknowledged by Ana Lopez by SMS after 14 seconds.",
    );
    expect(result.statusMessageCode).toBeUndefined();
    // A line with no words of its own has no code either.
    expect(result.steps[0]!.statusMessageCode).toBeUndefined();
  });
});

/*
 * #9386: WHAT BECAME OF SEVERAL TESTS, IN SHORT - a fire drill's results on
 * its monitor's card. Worked out as the full result works it out
 * (getAcknowledgement): two reads however many tests, the runs handed in and
 * only the messages they were acknowledged from.
 */
describe("what became of several tests, in short", () => {
  const RUN_2: ObjectID = new ObjectID("7e5ae000-0000-4000-8000-000000000013");
  const POLICY_2: ObjectID = new ObjectID(
    "7e5ae000-0000-4000-8000-000000000012",
  );

  let readMessages: jest.SpyInstance;

  function runOf(
    id: ObjectID,
    data: Partial<OnCallDutyPolicyExecutionLog> = {},
  ): OnCallDutyPolicyExecutionLog {
    return {
      id: id,
      status: OnCallDutyPolicyStatus.Executing,
      createdAt: new Date("2026-11-11T09:00:00.000Z"),
      onCallDutyPolicyId: POLICY,
      onCallDutyPolicy: { name: "Primary" },
      ...data,
    } as unknown as OnCallDutyPolicyExecutionLog;
  }

  beforeEach(() => {
    readMessages = jest
      .spyOn(UserOnCallLogTimelineService, "findBy")
      .mockResolvedValue([
        {
          id: new ObjectID("7e5ae000-0000-4000-8000-000000000501"),
          userId: ANA,
          onCallDutyPolicyExecutionLogId: RUN,
          createdAt: new Date("2026-11-11T09:00:02.000Z"),
          acknowledgedAt: new Date("2026-11-11T09:00:16.000Z"),
          isAcknowledged: true,
          userPushId: new ObjectID("7e5ae000-0000-4000-8000-000000000502"),
        },
      ] as never);
  });

  test("each test's state, and who acknowledged it, by what and how fast - in the order the runs are handed in", async () => {
    const summaries: Array<OnCallTestPageResultSummary> =
      await OnCallTestPageService.getResultSummaries({
        projectId: PROJECT,
        runs: [
          runOf(RUN, {
            status: OnCallDutyPolicyStatus.Completed,
            acknowledgedAt: new Date("2026-11-11T09:00:16.000Z"),
            acknowledgedByUserId: ANA,
            acknowledgedByUser: { name: new Name("Ana Lopez") } as never,
          }),
          runOf(RUN_2, {
            onCallDutyPolicyId: POLICY_2,
            onCallDutyPolicy: { name: "Platform" } as never,
          }),
        ],
      });

    expect(summaries).toEqual([
      {
        executionLogId: RUN.toString(),
        policyId: POLICY.toString(),
        policyName: "Primary",
        status: OnCallTestPageStatus.Acknowledged,
        startedAt: "2026-11-11T09:00:00.000Z",
        endsAt: "2026-11-11T09:15:00.000Z",
        acknowledgedByName: "Ana Lopez",
        acknowledgedChannel: OnCallPageChannel.Push,
        acknowledgedAfterSeconds: 14,
      },
      {
        executionLogId: RUN_2.toString(),
        policyId: POLICY_2.toString(),
        policyName: "Platform",
        status: OnCallTestPageStatus.Paging,
        startedAt: "2026-11-11T09:00:00.000Z",
        endsAt: "2026-11-11T09:15:00.000Z",
      },
    ]);
  });

  test("reads only the messages acknowledged, of these runs and this project, once for all of them", async () => {
    await OnCallTestPageService.getResultSummaries({
      projectId: PROJECT,
      runs: [runOf(RUN), runOf(RUN_2)],
    });

    expect(readMessages).toHaveBeenCalledTimes(1);

    const query: Record<string, unknown> = (
      readMessages.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;

    expect(query["projectId"]).toBe(PROJECT);
    expect(query["isAcknowledged"]).toBe(true);
    expect(JSON.stringify(query["onCallDutyPolicyExecutionLogId"])).toContain(
      RUN_2.toString(),
    );
  });

  test("no runs read nothing", async () => {
    expect(
      await OnCallTestPageService.getResultSummaries({
        projectId: PROJECT,
        runs: [],
      }),
    ).toEqual([]);
    expect(readMessages).not.toHaveBeenCalled();
  });

  test("a message of another run is never taken for this run's answer", async () => {
    const [summary]: Array<OnCallTestPageResultSummary> =
      await OnCallTestPageService.getResultSummaries({
        projectId: PROJECT,
        runs: [
          runOf(RUN_2, {
            status: OnCallDutyPolicyStatus.Completed,
            acknowledgedAt: new Date("2026-11-11T09:00:16.000Z"),
            acknowledgedByUserId: ANA,
            acknowledgedByUser: { name: new Name("Ana Lopez") } as never,
          }),
        ],
      });

    // Acknowledged, by whom - but no message of its own says by what.
    expect(summary).toEqual(
      expect.objectContaining({
        status: OnCallTestPageStatus.Acknowledged,
        acknowledgedByName: "Ana Lopez",
      }),
    );
    expect(summary!.acknowledgedChannel).toBeUndefined();
    expect(summary!.acknowledgedAfterSeconds).toBeUndefined();
  });
});

describe("who acknowledged a test, by what and how fast", () => {
  const sms: UserOnCallLogTimeline = {
    userId: ANA,
    isAcknowledged: true,
    createdAt: new Date("2026-11-11T09:00:00.000Z"),
    acknowledgedAt: new Date("2026-11-11T09:00:40.000Z"),
    userSmsId: new ObjectID("7e5ae000-0000-4000-8000-000000000601"),
  } as unknown as UserOnCallLogTimeline;

  const call: UserOnCallLogTimeline = {
    userId: ANA,
    isAcknowledged: true,
    createdAt: new Date("2026-11-11T09:00:05.000Z"),
    acknowledgedAt: new Date("2026-11-11T09:00:20.000Z"),
    userCallId: new ObjectID("7e5ae000-0000-4000-8000-000000000602"),
  } as unknown as UserOnCallLogTimeline;

  test("nothing while nobody has", () => {
    expect(getAcknowledgement({ run: {}, deliveries: [sms] })).toEqual({});
  });

  test("the message they first acknowledged it from: its channel, and the time since it went out", () => {
    expect(
      getAcknowledgement({
        run: {
          acknowledgedAt: new Date("2026-11-11T09:00:20.000Z"),
          acknowledgedByUserId: ANA,
          acknowledgedByUser: { name: new Name("Ana Lopez") } as never,
        },
        deliveries: [sms, call],
      }),
    ).toEqual({
      acknowledgedByName: "Ana Lopez",
      acknowledgedChannel: OnCallPageChannel.Call,
      acknowledgedAfterSeconds: 15,
    });
  });

  test("by their email when they have no name; a message of somebody else's is not theirs", () => {
    expect(
      getAcknowledgement({
        run: {
          acknowledgedAt: new Date("2026-11-11T09:00:20.000Z"),
          acknowledgedByUserId: BOB,
          acknowledgedByUser: {
            email: new Email("bob@example.com"),
          } as never,
        },
        deliveries: [sms, call],
      }),
    ).toEqual({ acknowledgedByName: "bob@example.com" });
  });
});

describe("the result's words, from the records", () => {
  test("where a test stands, from its run", () => {
    expect(
      getResultStatus({
        status: OnCallDutyPolicyStatus.Completed,
        acknowledgedAt: new Date(),
      }),
    ).toBe(OnCallTestPageStatus.Acknowledged);
    expect(getResultStatus({ status: OnCallDutyPolicyStatus.Executing })).toBe(
      OnCallTestPageStatus.Paging,
    );
    expect(getResultStatus({ status: OnCallDutyPolicyStatus.Started })).toBe(
      OnCallTestPageStatus.Paging,
    );
    expect(getResultStatus({ status: OnCallDutyPolicyStatus.Error })).toBe(
      OnCallTestPageStatus.Failed,
    );
    expect(getResultStatus({ status: OnCallDutyPolicyStatus.Completed })).toBe(
      OnCallTestPageStatus.Ended,
    );
    expect(
      getResultStatus({
        status: OnCallDutyPolicyStatus.CompletedWithNoNotifications,
      }),
    ).toBe(OnCallTestPageStatus.Ended);
  });

  test("what became of a step, from its line", () => {
    expect(
      getStepStatus(
        OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
      ),
    ).toBe(OnCallTestPageStepStatus.Acknowledged);
    expect(getStepStatus(OnCallDutyExecutionLogTimelineStatus.Skipped)).toBe(
      OnCallTestPageStepStatus.Skipped,
    );
    expect(getStepStatus(OnCallDutyExecutionLogTimelineStatus.Error)).toBe(
      OnCallTestPageStepStatus.Failed,
    );
    expect(
      getStepStatus(OnCallDutyExecutionLogTimelineStatus.NotificationSent),
    ).toBe(OnCallTestPageStepStatus.Paged);
  });

  test("a push can be acknowledged from - the On-Call app's Acknowledge test page (#7014) - and a skipped message says where it is fixed", () => {
    const push: UserOnCallLogTimeline = {
      id: new ObjectID("7e5ae000-0000-4000-8000-000000000501"),
      userPushId: new ObjectID("7e5ae000-0000-4000-8000-000000000502"),
      userPush: { deviceName: "Pixel" },
      status: UserNotificationStatus.Skipped,
      statusMessage:
        "Push notification not sent: this device no longer receives push notifications. Open the mobile app on it to register it again.",
      createdAt: new Date("2026-11-11T09:00:00.000Z"),
    } as unknown as UserOnCallLogTimeline;

    expect(toDelivery({ delivery: push })).toMatchObject({
      channel: OnCallPageChannel.Push,
      address: "Pixel",
      canAcknowledge: true,
      fix: OnCallTestPageFix.NotificationMethods,
      sentAt: "2026-11-11T09:00:00.000Z",
      // Its line as a code (#7260): a phone's app, not a browser.
      statusMessageCode: {
        code: OnCallTestPageLineCode.PushDeviceNoLongerReceives,
        isMobileApp: true,
      },
    });
  });

  test("a message's line as a code: a browser that no longer receives, a channel that is off (#7260)", () => {
    const browser: UserOnCallLogTimeline = {
      id: new ObjectID("7e5ae000-0000-4000-8000-000000000503"),
      userPushId: new ObjectID("7e5ae000-0000-4000-8000-000000000504"),
      userPush: { deviceName: "Chrome on macOS" },
      status: UserNotificationStatus.Skipped,
      statusMessage: PUSH_NOT_SENT_TO_BROWSER_THAT_NO_LONGER_RECEIVES_MESSAGE,
      createdAt: new Date("2026-11-11T09:00:00.000Z"),
    } as unknown as UserOnCallLogTimeline;

    expect(toDelivery({ delivery: browser }).statusMessageCode).toEqual({
      code: OnCallTestPageLineCode.PushDeviceNoLongerReceives,
      isMobileApp: false,
    });

    const smsOff: UserOnCallLogTimeline = {
      id: new ObjectID("7e5ae000-0000-4000-8000-000000000505"),
      userSmsId: new ObjectID("7e5ae000-0000-4000-8000-000000000506"),
      userSms: { phone: new Phone("+15550100") },
      status: UserNotificationStatus.Error,
      statusMessage: getProjectNotificationChannelOffMessage(
        ProjectNotificationChannel.SMS,
      ),
      createdAt: new Date("2026-11-11T09:00:00.000Z"),
    } as unknown as UserOnCallLogTimeline;

    const delivered: ReturnType<typeof toDelivery> = toDelivery({
      delivery: smsOff,
    });

    expect(delivered.statusMessage).toBe(
      getProjectNotificationChannelOffMessage(ProjectNotificationChannel.SMS),
    );
    expect(delivered.statusMessageCode).toEqual({
      code: OnCallTestPageLineCode.ChannelOff,
      channel: OnCallPageChannel.SMS,
    });
  });

  test("a preview shows where to only to the person it is for", () => {
    const rule: UserNotificationRule = {
      notifyAfterMinutes: 0,
      userSms: { phone: new Phone("+15550100"), isVerified: true },
      userWebhook: { name: "Pager bridge" },
    } as unknown as UserNotificationRule;

    expect(
      getPreviewMethodsOfRule({ rule: rule, showAddresses: true }),
    ).toEqual([
      {
        channel: OnCallPageChannel.SMS,
        notifyAfterMinutes: 0,
        isVerified: true,
        canAcknowledge: true,
        address: "+15550100",
      },
      {
        channel: OnCallPageChannel.Webhook,
        notifyAfterMinutes: 0,
        isVerified: true,
        canAcknowledge: false,
        address: "Pager bridge",
      },
    ]);

    for (const method of getPreviewMethodsOfRule({
      rule: rule,
      showAddresses: false,
    })) {
      expect(method.address).toBeUndefined();
    }
  });

  test("a project that does not fall back says the test sends nothing", () => {
    expect(
      getPreviewWarnings({
        methods: [],
        project: { disableOnCallNotificationFallback: true } as never,
        hasNoRule: true,
        isOptedOut: false,
      }),
    ).toEqual([
      "No on-call rule covers this severity, and this project does not fall back to verified methods: the test sends nothing.",
    ]);
    expect(
      getPreviewWarningCodes({
        methods: [],
        project: { disableOnCallNotificationFallback: true } as never,
        hasNoRule: true,
        isOptedOut: false,
      }),
    ).toEqual([
      {
        code: OnCallTestPageWarningCode.NoRuleNoFallback,
        message:
          "No on-call rule covers this severity, and this project does not fall back to verified methods: the test sends nothing.",
      },
    ]);
  });

  test("a person with no rule, read with what the fallback picks (#7262): falls back to the methods listed, or is sent nothing", () => {
    const fallbackEmail: OnCallTestPagePreviewMethod = {
      channel: OnCallPageChannel.Email,
      notifyAfterMinutes: 0,
      isVerified: true,
      canAcknowledge: true,
      isFallback: true,
    };

    expect(
      getPreviewWarningCodes({
        methods: [fallbackEmail],
        project: { disableOnCallNotificationFallback: false } as never,
        hasNoRule: true,
        isOptedOut: false,
        readsFallbackMethods: true,
      }),
    ).toEqual([
      {
        code: OnCallTestPageWarningCode.NoRuleFallsBackToListed,
        message:
          "No on-call rule covers this severity: like a real page, the test falls back to the method above.",
      },
    ]);
    // Two methods the fallback picks: "the methods above".
    expect(
      getPreviewWarnings({
        methods: [
          fallbackEmail,
          { ...fallbackEmail, channel: OnCallPageChannel.Push },
        ],
        project: { disableOnCallNotificationFallback: false } as never,
        hasNoRule: true,
        isOptedOut: false,
        readsFallbackMethods: true,
      }),
    ).toEqual([
      "No on-call rule covers this severity: like a real page, the test falls back to the methods above.",
    ]);
    expect(
      getPreviewWarnings({
        methods: [],
        project: { disableOnCallNotificationFallback: false } as never,
        hasNoRule: true,
        isOptedOut: false,
        readsFallbackMethods: true,
      }),
    ).toEqual([
      "No on-call rule covers this severity, and no verified method can be used instead: the test sends nothing.",
    ]);
    expect(
      getPreviewWarningCodes({
        methods: [],
        project: null,
        hasNoRule: true,
        isOptedOut: false,
        readsFallbackMethods: true,
      })[0]!.code,
    ).toBe(OnCallTestPageWarningCode.NoRuleNothingToFallBackTo);

    // Read without what the fallback picks: every verified method, as before.
    expect(
      getPreviewWarningCodes({
        methods: [],
        project: { disableOnCallNotificationFallback: false } as never,
        hasNoRule: true,
        isOptedOut: false,
      }),
    ).toEqual([
      {
        code: OnCallTestPageWarningCode.NoRuleFallsBack,
        message:
          "No on-call rule covers this severity: like a real page, the test goes to every verified method instead.",
      },
    ]);

    // A project that does not fall back says so, however it was read.
    expect(
      getPreviewWarningCodes({
        methods: [],
        project: { disableOnCallNotificationFallback: true } as never,
        hasNoRule: true,
        isOptedOut: false,
        readsFallbackMethods: true,
      })[0]!.code,
    ).toBe(OnCallTestPageWarningCode.NoRuleNoFallback);

    // A person with rules is told nothing about the fallback.
    expect(
      getPreviewWarningCodes({
        methods: [{ ...fallbackEmail, isFallback: false }],
        project: null,
        hasNoRule: false,
        isOptedOut: false,
        readsFallbackMethods: true,
      }),
    ).toEqual([]);
  });

  test("a custom channel that is off is said to be off, with its channel's code", () => {
    expect(
      getPreviewWarningCodes({
        methods: [
          {
            channel: OnCallPageChannel.CustomChannel,
            notifyAfterMinutes: 0,
            isVerified: false,
            canAcknowledge: false,
          },
          {
            channel: OnCallPageChannel.WhatsApp,
            notifyAfterMinutes: 0,
            isVerified: true,
            canAcknowledge: true,
          },
        ],
        project: {
          enableWhatsAppNotifications: false,
        } as never,
        hasNoRule: false,
        isOptedOut: false,
      }),
    ).toEqual([
      {
        code: OnCallTestPageWarningCode.ChannelOff,
        channel: OnCallPageChannel.WhatsApp,
        message: getProjectNotificationChannelOffMessage(
          ProjectNotificationChannel.WhatsApp,
        ),
      },
      {
        code: OnCallTestPageWarningCode.MethodNotVerified,
        channel: OnCallPageChannel.CustomChannel,
        message: "This custom channel is turned off, so the test can't use it.",
      },
    ]);
  });

  test("why a person is paged, in English, as the preview always said it", () => {
    expect(
      [
        OnCallTestPageReachedThroughCode.Team,
        OnCallTestPageReachedThroughCode.Schedule,
        OnCallTestPageReachedThroughCode.ScheduleNextInRotation,
        OnCallTestPageReachedThroughCode.CoveringFor,
      ].map((code: OnCallTestPageReachedThroughCode): string => {
        return getReachedThroughText({ code: code, name: "Ops" });
      }),
    ).toEqual([
      "Team Ops",
      "Schedule Ops",
      "Schedule Ops (next in rotation)",
      "Covering for Ops",
    ]);
  });

  test("why a target reaches nobody, in English, as the preview always said it - a later level by its number", () => {
    expect(
      [
        { code: OnCallTestPageNotPagedCode.PolicyHasNoLevels },
        { code: OnCallTestPageNotPagedCode.LevelNamesNobody, levelOrder: 1 },
        { code: OnCallTestPageNotPagedCode.LevelNamesNobody, levelOrder: 3 },
        { code: OnCallTestPageNotPagedCode.TeamHasNoMembers, teamName: "Ops" },
        {
          code: OnCallTestPageNotPagedCode.NobodyNextInRotation,
          scheduleName: "Nights",
        },
        { code: OnCallTestPageNotPagedCode.NobodyOnCall, scheduleName: "Days" },
        {
          code: OnCallTestPageNotPagedCode.NotProjectMember,
          userName: "Dan Wu",
        },
      ].map((notPaged: Parameters<typeof getNotPagedMessage>[0]): string => {
        return getNotPagedMessage(notPaged);
      }),
    ).toEqual([
      "This policy has no escalation rules yet, so a test pages nobody.",
      "The first escalation rule pages nobody yet. Add people, a team or a schedule to it.",
      "Escalation rule 3 pages nobody yet. Add people, a team or a schedule to it.",
      "Team Ops has no members.",
      "Nobody is next in the rotation of schedule Nights.",
      "Nobody is on call in schedule Days now.",
      "Dan Wu is not a member of this project.",
    ]);
    expect(
      getNotPagedMessage({
        code: OnCallTestPageNotPagedCode.AwayWithNobodyCovering,
        userName: "Bob Stone",
        awayUntil: "2026-11-12T09:00:00.000Z",
      }),
    ).toMatch(/^Bob Stone is away until .+, with nobody covering\.$/);
  });
});

/*
 * #11416: A TEST PAGE'S RESULT SAYS WHAT BECAME OF EACH MESSAGE AS ITS LOG
 * DOES.
 *
 * The result read each message from the page's own notification, which says
 * Sent once the provider took it - of a call still ringing and one that was
 * answered, of an SMS waiting for its carrier's receipt and of one the
 * server's own gateway took for good - and asked the SMS log only whether
 * an SMS was delivered. It now reads each SMS's, call's and WhatsApp
 * message's own log, by the notification it was sent for, and the status
 * the log of every other channel holds once its provider took the message,
 * and hands each on as the logs read it (logStatus). Never the log's
 * message, which can name a provider's id.
 */
describe("#11416: each message of a test, as its log says it", () => {
  const CALL_SID: string = "CA1342fe1b2c904d1ab04f0fc7a58abca9";
  const SMS_SID: string = "SM1342fe1b2c904d1ab04f0fc7a58abca9";
  const ANSWERED: string = getCallOutcomeMessage({
    callId: CALL_SID,
    sentence: getCallAnsweredAndLastedMessage(42),
  });
  const SMS_ROW: string = "7e5ae000-0000-4000-8000-000000000601";
  const CALL_ROW: string = "7e5ae000-0000-4000-8000-000000000602";
  const WHATSAPP_ROW: string = "7e5ae000-0000-4000-8000-000000000603";
  const EMAIL_ROW: string = "7e5ae000-0000-4000-8000-000000000604";

  function message(data: {
    id: string;
    channel: "sms" | "call" | "whatsapp" | "email" | "push" | "telegram";
    status: UserNotificationStatus;
    statusMessage?: string | undefined;
    isAcknowledged?: boolean | undefined;
  }): UserOnCallLogTimeline {
    const methods: Record<typeof data.channel, Record<string, unknown>> = {
      sms: {
        userSmsId: new ObjectID("7e5ae000-0000-4000-8000-000000000611"),
        userSms: { phone: new Phone("+15550100") },
      },
      call: {
        userCallId: new ObjectID("7e5ae000-0000-4000-8000-000000000612"),
        userCall: { phone: new Phone("+15550100") },
      },
      whatsapp: {
        userWhatsAppId: new ObjectID("7e5ae000-0000-4000-8000-000000000613"),
        userWhatsApp: { phone: new Phone("+15550100") },
      },
      email: {
        userEmailId: new ObjectID("7e5ae000-0000-4000-8000-000000000614"),
        userEmail: { email: new Email("ana@example.com") },
      },
      push: {
        userPushId: new ObjectID("7e5ae000-0000-4000-8000-000000000615"),
        userPush: { deviceName: "Pixel" },
      },
      telegram: {
        userTelegramId: new ObjectID("7e5ae000-0000-4000-8000-000000000616"),
        userTelegram: { telegramUserHandle: "ana" },
      },
    };

    return {
      id: new ObjectID(data.id),
      userId: ANA,
      onCallDutyPolicyExecutionLogTimelineId: LINE_ANA,
      status: data.status,
      statusMessage: data.statusMessage || "",
      createdAt: new Date("2026-11-11T09:00:00.000Z"),
      isAcknowledged: Boolean(data.isAcknowledged),
      acknowledgedAt: data.isAcknowledged
        ? new Date("2026-11-11T09:00:20.000Z")
        : undefined,
      ...methods[data.channel],
    } as unknown as UserOnCallLogTimeline;
  }

  describe("one message", () => {
    test("an SMS its carrier accepted is on its way, as the SMS log says: Sent, its receipt still to come", () => {
      const result: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: SMS_ROW,
          channel: "sms",
          status: UserNotificationStatus.Sent,
          statusMessage: getMessageIdStatusMessage(SMS_SID),
        }),
        log: toDeliveryLogReading({
          kind: NotificationLogKind.SMS,
          status: SmsStatus.Sent,
          statusMessage: getProviderDeliveryStatusMessage({
            status: SmsStatus.Sent,
            messageId: SMS_SID,
          }),
        }),
      });

      expect(result.status).toBe(OnCallTestPageDeliveryStatus.Sent);
      expect(result.logStatus).toEqual({
        kind: NotificationLogKind.SMS,
        status: SmsStatus.Sent,
      });
    });

    test("an SMS the carrier delivered reads Delivered, as before", () => {
      const result: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: SMS_ROW,
          channel: "sms",
          status: UserNotificationStatus.Sent,
        }),
        log: { kind: NotificationLogKind.SMS, status: SmsStatus.Delivered },
      });

      expect(result.status).toBe(OnCallTestPageDeliveryStatus.Delivered);
      expect(result.logStatus).toEqual({
        kind: NotificationLogKind.SMS,
        status: SmsStatus.Delivered,
      });
    });

    test("an SMS the server's own gateway took is Sent for good, read from the page's message when its log is not", () => {
      const result: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: SMS_ROW,
          channel: "sms",
          status: UserNotificationStatus.Sent,
          statusMessage: getSentToCallAndSmsGatewayMessage(200),
        }),
      });

      expect(result.status).toBe(OnCallTestPageDeliveryStatus.Sent);
      expect(result.logStatus).toEqual({
        kind: NotificationLogKind.SMS,
        status: SmsStatus.Sent,
        line: NotificationLogStatusLine.SentToGateway,
      });
    });

    test("a call still ringing is Calling, and an answered one reached them", () => {
      const ringing: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: CALL_ROW,
          channel: "call",
          status: UserNotificationStatus.Sent,
          statusMessage: getCallIdStatusMessage(CALL_SID),
        }),
        log: toDeliveryLogReading({
          kind: NotificationLogKind.Call,
          status: CallStatus.Calling,
          statusMessage: getCallIdStatusMessage(CALL_SID),
        }),
      });
      const answered: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: CALL_ROW,
          channel: "call",
          status: UserNotificationStatus.Sent,
          statusMessage: ANSWERED,
        }),
        log: toDeliveryLogReading({
          kind: NotificationLogKind.Call,
          status: CallStatus.Success,
          statusMessage: ANSWERED,
        }),
      });

      expect([ringing.status, ringing.logStatus]).toEqual([
        OnCallTestPageDeliveryStatus.Sent,
        { kind: NotificationLogKind.Call, status: CallStatus.Calling },
      ]);
      expect([answered.status, answered.logStatus]).toEqual([
        OnCallTestPageDeliveryStatus.Delivered,
        {
          kind: NotificationLogKind.Call,
          status: CallStatus.Success,
          line: NotificationLogStatusLine.Answered,
        },
      ]);
    });

    test("an answered call is read from the page's own message too, which keeps the call's line", () => {
      const result: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: CALL_ROW,
          channel: "call",
          status: UserNotificationStatus.Sent,
          statusMessage: ANSWERED,
        }),
      });

      expect(result.status).toBe(OnCallTestPageDeliveryStatus.Delivered);
      expect(result.logStatus?.line).toBe(NotificationLogStatusLine.Answered);
    });

    test("a call that rang out is not answered, in its log's word", () => {
      const result: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: CALL_ROW,
          channel: "call",
          status: UserNotificationStatus.NotAnswered,
        }),
        log: { kind: NotificationLogKind.Call, status: CallStatus.MissedCall },
      });

      expect(result.status).toBe(OnCallTestPageDeliveryStatus.NotAnswered);
      expect(result.logStatus).toEqual({
        kind: NotificationLogKind.Call,
        status: CallStatus.MissedCall,
      });
    });

    test("an email, a push notification and a Telegram message are their logs' last status once sent", () => {
      expect(
        toDelivery({
          delivery: message({
            id: EMAIL_ROW,
            channel: "email",
            status: UserNotificationStatus.Sent,
          }),
        }).logStatus,
      ).toEqual({
        kind: NotificationLogKind.Email,
        status: MailStatus.Success,
      });
      expect(
        toDelivery({
          delivery: message({
            id: EMAIL_ROW,
            channel: "push",
            status: UserNotificationStatus.Sent,
          }),
        }).logStatus,
      ).toEqual({ kind: NotificationLogKind.Push, status: PushStatus.Success });
      expect(
        toDelivery({
          delivery: message({
            id: EMAIL_ROW,
            channel: "telegram",
            status: UserNotificationStatus.Sent,
          }),
        }).logStatus,
      ).toEqual({
        kind: NotificationLogKind.Telegram,
        status: TelegramStatus.Sent,
      });
    });

    test("acknowledged from it, it says so first - and keeps what its log says", () => {
      const result: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: SMS_ROW,
          channel: "sms",
          status: UserNotificationStatus.Acknowledged,
          isAcknowledged: true,
        }),
        log: { kind: NotificationLogKind.SMS, status: SmsStatus.Delivered },
      });

      expect(result.status).toBe(OnCallTestPageDeliveryStatus.Acknowledged);
      expect(result.logStatus).toEqual({
        kind: NotificationLogKind.SMS,
        status: SmsStatus.Delivered,
      });
    });

    test("an SMS the carrier could not deliver failed, in its log's word, and still says where it is fixed", () => {
      const result: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: SMS_ROW,
          channel: "sms",
          status: UserNotificationStatus.Error,
          statusMessage: getProviderDeliveryStatusMessage({
            status: SmsStatus.Undelivered,
            messageId: SMS_SID,
            errorCode: "30003",
          }),
        }),
        log: { kind: NotificationLogKind.SMS, status: SmsStatus.Undelivered },
      });

      expect(result.status).toBe(OnCallTestPageDeliveryStatus.Failed);
      expect(result.logStatus).toEqual({
        kind: NotificationLogKind.SMS,
        status: SmsStatus.Undelivered,
      });
    });

    test("a message that was not sent has no log to read: it says why, as before", () => {
      const result: OnCallTestPageResultDelivery = toDelivery({
        delivery: message({
          id: EMAIL_ROW,
          channel: "email",
          status: UserNotificationStatus.Error,
          statusMessage:
            "Email notification not sent because email ana@example.com is not verified.",
        }),
      });

      expect(result.status).toBe(OnCallTestPageDeliveryStatus.Failed);
      expect(result.logStatus).toBeUndefined();
      expect(result.fix).toBe(OnCallTestPageFix.NotificationMethods);
    });

    test("a log's reading carries its status and what its message says - never the message", () => {
      const reading: ReturnType<typeof toDeliveryLogReading> =
        toDeliveryLogReading({
          kind: NotificationLogKind.Call,
          status: CallStatus.Success,
          statusMessage: ANSWERED,
        });

      expect(reading).toEqual({
        kind: NotificationLogKind.Call,
        status: CallStatus.Success,
        line: NotificationLogStatusLine.Answered,
      });
      expect(JSON.stringify(reading)).not.toContain(CALL_SID);
      expect(
        toDeliveryLogReading({
          kind: NotificationLogKind.SMS,
          status: SmsStatus.Sent,
          statusMessage: getMessageIdStatusMessage(SMS_SID),
        }),
      ).toEqual({ kind: NotificationLogKind.SMS, status: SmsStatus.Sent });
    });
  });

  describe("a test's result", () => {
    let smsLogs: jest.SpyInstance;
    let callLogs: jest.SpyInstance;
    let whatsAppLogs: jest.SpyInstance;

    beforeEach(() => {
      jest
        .spyOn(OnCallDutyPolicyExecutionLogService, "findOneBy")
        .mockResolvedValue({
          id: RUN,
          projectId: PROJECT,
          status: OnCallDutyPolicyStatus.Executing,
          createdAt: new Date("2026-11-11T09:00:00.000Z"),
          userNotificationEventType: UserNotificationEventType.TestPage,
          testPageRecordKind: OnCallTestPageRecordKind.Incident,
          testPageSeverityId: SEVERITY,
          createdByUserId: ANA,
        } as never);
      jest
        .spyOn(OnCallDutyPolicyExecutionLogTimelineService, "findBy")
        .mockResolvedValue([
          {
            id: LINE_ANA,
            status: OnCallDutyExecutionLogTimelineStatus.NotificationSent,
            statusMessage: "",
            alertSentToUserId: ANA,
            alertSentToUser: { name: new Name("Ana Lopez") },
          },
        ] as never);
      jest.spyOn(UserOnCallLogTimelineService, "findBy").mockResolvedValue([
        message({
          id: SMS_ROW,
          channel: "sms",
          status: UserNotificationStatus.Sent,
          statusMessage: getMessageIdStatusMessage(SMS_SID),
        }),
        message({
          id: CALL_ROW,
          channel: "call",
          status: UserNotificationStatus.Sent,
          statusMessage: ANSWERED,
        }),
        message({
          id: WHATSAPP_ROW,
          channel: "whatsapp",
          status: UserNotificationStatus.Sent,
        }),
        message({
          id: EMAIL_ROW,
          channel: "email",
          status: UserNotificationStatus.Sent,
        }),
      ] as never);

      smsLogs = jest.spyOn(SmsLogService, "findBy").mockResolvedValue([
        {
          userOnCallLogTimelineId: new ObjectID(SMS_ROW),
          status: SmsStatus.Sent,
          statusMessage: getProviderDeliveryStatusMessage({
            status: SmsStatus.Sent,
            messageId: SMS_SID,
          }),
        },
      ] as never);
      callLogs = jest.spyOn(CallLogService, "findBy").mockResolvedValue([
        {
          userOnCallLogTimelineId: new ObjectID(CALL_ROW),
          status: CallStatus.Success,
          statusMessage: ANSWERED,
        },
      ] as never);
      whatsAppLogs = jest
        .spyOn(WhatsAppLogService, "findBy")
        .mockResolvedValue([
          {
            userOnCallLogTimelineId: new ObjectID(WHATSAPP_ROW),
            status: WhatsAppStatus.Read,
            statusMessage: "Delivery status: Read. Message ID: wamid.1.",
          },
          // An older try of the same message: the latest one says.
          {
            userOnCallLogTimelineId: new ObjectID(WHATSAPP_ROW),
            status: WhatsAppStatus.Failed,
          },
        ] as never);
    });

    async function readResult(): Promise<OnCallTestPageResult> {
      return OnCallTestPageService.getResult({
        projectId: PROJECT,
        executionLogId: RUN,
        props: { isRoot: true },
      });
    }

    function deliveryOf(
      result: OnCallTestPageResult,
      id: string,
    ): OnCallTestPageResultDelivery {
      const delivery: OnCallTestPageResultDelivery | undefined =
        result.steps[0]!.deliveries.find(
          (candidate: OnCallTestPageResultDelivery): boolean => {
            return candidate.id === id;
          },
        );

      expect(delivery).toBeDefined();

      return delivery!;
    }

    test("each message reads as its own log says it: the SMS on its way, the call answered, the WhatsApp message read, the email gone for good", async () => {
      const result: OnCallTestPageResult = await readResult();

      expect(deliveryOf(result, SMS_ROW).logStatus).toEqual({
        kind: NotificationLogKind.SMS,
        status: SmsStatus.Sent,
      });
      expect(deliveryOf(result, SMS_ROW).status).toBe(
        OnCallTestPageDeliveryStatus.Sent,
      );
      expect(deliveryOf(result, CALL_ROW).logStatus).toEqual({
        kind: NotificationLogKind.Call,
        status: CallStatus.Success,
        line: NotificationLogStatusLine.Answered,
      });
      expect(deliveryOf(result, CALL_ROW).status).toBe(
        OnCallTestPageDeliveryStatus.Delivered,
      );
      expect(deliveryOf(result, WHATSAPP_ROW).logStatus).toEqual({
        kind: NotificationLogKind.WhatsApp,
        status: WhatsAppStatus.Read,
      });
      expect(deliveryOf(result, WHATSAPP_ROW).status).toBe(
        OnCallTestPageDeliveryStatus.Delivered,
      );
      expect(deliveryOf(result, EMAIL_ROW).logStatus).toEqual({
        kind: NotificationLogKind.Email,
        status: MailStatus.Success,
      });
    });

    /*
     * And an SMS log's error code (#11524): a test page's result says why an
     * SMS that Twilio refused as it was sent failed, from its code.
     */
    test("each log is read once, by the messages sent on it, for its status alone - and an SMS's error code", async () => {
      await readResult();

      for (const [spy, ids, extra] of [
        [smsLogs, [SMS_ROW], ["errorCode"]],
        [callLogs, [CALL_ROW], []],
        [whatsAppLogs, [WHATSAPP_ROW], []],
      ] as Array<[jest.SpyInstance, Array<string>, Array<string>]>) {
        expect(spy).toHaveBeenCalledTimes(1);

        const read: {
          query: { userOnCallLogTimelineId: { toString: () => string } };
          select: Record<string, boolean>;
          props: { isRoot?: boolean };
        } = spy.mock.calls[0]![0];

        expect(JSON.stringify(read.query.userOnCallLogTimelineId)).toContain(
          ids[0]!,
        );
        expect(Object.keys(read.select).sort()).toEqual(
          [
            "createdAt",
            "status",
            "statusMessage",
            "userOnCallLogTimelineId",
            ...extra,
          ].sort(),
        );
        expect(read.props.isRoot).toBe(true);
      }
    });

    test("no log's message reaches the result: not the call's id, not the SMS's", async () => {
      const result: OnCallTestPageResult = await readResult();

      for (const id of [SMS_ROW, WHATSAPP_ROW, EMAIL_ROW]) {
        expect(JSON.stringify(deliveryOf(result, id).logStatus)).not.toContain(
          "Message ID",
        );
      }

      expect(
        JSON.stringify(deliveryOf(result, CALL_ROW).logStatus),
      ).not.toContain(CALL_SID);
    });

    test("a test sent by email alone reads no log", async () => {
      jest.spyOn(UserOnCallLogTimelineService, "findBy").mockResolvedValue([
        message({
          id: EMAIL_ROW,
          channel: "email",
          status: UserNotificationStatus.Sent,
        }),
      ] as never);

      await readResult();

      expect(smsLogs).not.toHaveBeenCalled();
      expect(callLogs).not.toHaveBeenCalled();
      expect(whatsAppLogs).not.toHaveBeenCalled();
    });

    test("a log that cannot be read leaves its message as the page's message says it, and the rest as their logs do", async () => {
      jest.spyOn(logger, "error").mockImplementation((() => {}) as never);
      smsLogs.mockRejectedValue(new Error("connection reset"));

      const result: OnCallTestPageResult = await readResult();

      // The SMS: Sent, as its message says, with no word from its log.
      expect(deliveryOf(result, SMS_ROW).status).toBe(
        OnCallTestPageDeliveryStatus.Sent,
      );
      expect(deliveryOf(result, SMS_ROW).logStatus).toBeUndefined();
      // The call still reads its own log.
      expect(deliveryOf(result, CALL_ROW).logStatus?.line).toBe(
        NotificationLogStatusLine.Answered,
      );
    });
  });
});
