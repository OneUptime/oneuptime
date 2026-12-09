import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import Project from "../../../Models/DatabaseModels/Project";
import UserCall from "../../../Models/DatabaseModels/UserCall";
import UserEmail from "../../../Models/DatabaseModels/UserEmail";
import UserNotificationRule from "../../../Models/DatabaseModels/UserNotificationRule";
import UserSMS from "../../../Models/DatabaseModels/UserSMS";
import GlobalConfigService, {
  Service as GlobalConfigServiceType,
} from "../../../Server/Services/GlobalConfigService";
import OnCallReadinessService, {
  ReadinessMethodType,
  ReadinessStatus,
  ResponderSource,
  UserReadiness,
} from "../../../Server/Services/OnCallReadinessService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserCallService from "../../../Server/Services/UserCallService";
import UserEmailService from "../../../Server/Services/UserEmailService";
import UserNotificationMethodAdminService from "../../../Server/Services/UserNotificationMethodAdminService";
import UserNotificationRuleService, {
  NotificationDeletionImpact,
  PostDeletionReachability,
} from "../../../Server/Services/UserNotificationRuleService";
import UserSmsService from "../../../Server/Services/UserSmsService";
import WhoIsToldService from "../../../Server/Services/WhoIsToldService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import ChannelVerification, {
  ChannelVerificationOutcome,
  ChannelVerificationResult,
  VerifiableChannelFields,
} from "../../../Server/Utils/ChannelVerification";
import ProjectMembership from "../../../Server/Utils/TeamMember/ProjectMembership";
import VerificationCode from "../../../Server/Utils/VerificationCode";
import logger from "../../../Server/Utils/Logger";
import AuditLogAction from "../../../Types/AuditLog/AuditLogAction";
import ObjectID from "../../../Types/ObjectID";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

type GlobalConfigWithHooks = GlobalConfigServiceType & {
  onUpdateSuccess(
    onUpdate: OnUpdate<GlobalConfig>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<GlobalConfig>>;
};

type AdminMethodServiceWithRecord = {
  recordAdminMethodChange(data: {
    action: AuditLogAction;
    actorUserId: ObjectID | undefined;
    ownerUserId: ObjectID;
    projectId: ObjectID;
    methodType: ReadinessMethodType;
    modelType: { new (): UserSMS };
    methodId: ObjectID;
    isVerified: boolean;
    maskedIdentifier: string;
    props: { isRoot: boolean };
  }): Promise<void>;
  writeAuditLog(data: Record<string, unknown>): Promise<void>;
  notifyOwnerOfAdminChange(data: Record<string, unknown>): Promise<void>;
};

type WhoIsToldPrivate = {
  verifiedChannelsOf(person: UserReadiness): Array<OnCallPageChannel>;
};

const PROJECT_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000013456",
);
const USER_ID: ObjectID = new ObjectID("20000000-0000-4000-8000-000000013456");
const EMAIL_ID: ObjectID = new ObjectID("30000000-0000-4000-8000-000000013456");
const SMS_ID: ObjectID = new ObjectID("40000000-0000-4000-8000-000000013456");
const CALL_ID: ObjectID = new ObjectID("50000000-0000-4000-8000-000000013456");

function makeGlobalConfigUpdate(
  data: Record<string, unknown>,
): OnUpdate<GlobalConfig> {
  return {
    updateBy: {
      query: {},
      data,
      limit: 1,
      skip: 0,
      props: { isRoot: true },
    } as unknown as UpdateBy<GlobalConfig>,
    carryForward: undefined,
  };
}

describe("On-call readiness cache invalidation for admin phone policy and verification (#13456)", () => {
  beforeEach(() => {
    jest.spyOn(logger, "info").mockImplementation((): void => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("toggling allowUnverifiedAdminPhoneNotifications clears the readiness cache immediately", async () => {
    const clearCacheSpy: SpyInstance<typeof OnCallReadinessService.clearCache> =
      jest.spyOn(OnCallReadinessService, "clearCache");

    const service: GlobalConfigWithHooks =
      GlobalConfigService as unknown as GlobalConfigWithHooks;

    await service.onUpdateSuccess(
      makeGlobalConfigUpdate({ allowUnverifiedAdminPhoneNotifications: true }),
      [new ObjectID("60000000-0000-4000-8000-000000013456")],
    );

    expect(clearCacheSpy).toHaveBeenCalledTimes(1);

    await service.onUpdateSuccess(
      makeGlobalConfigUpdate({ allowUnverifiedAdminPhoneNotifications: false }),
      [new ObjectID("60000000-0000-4000-8000-000000013456")],
    );

    expect(clearCacheSpy).toHaveBeenCalledTimes(2);
  });

  test("toggling disablePushNotifications clears the readiness cache immediately", async () => {
    const clearCacheSpy: SpyInstance<typeof OnCallReadinessService.clearCache> =
      jest.spyOn(OnCallReadinessService, "clearCache");

    const service: GlobalConfigWithHooks =
      GlobalConfigService as unknown as GlobalConfigWithHooks;

    await service.onUpdateSuccess(
      makeGlobalConfigUpdate({ disablePushNotifications: true }),
      [new ObjectID("60000000-0000-4000-8000-000000013457")],
    );

    expect(clearCacheSpy).toHaveBeenCalledTimes(1);
  });

  test("an admin changing their own notification method via the admin endpoint still clears the readiness cache", async () => {
    const clearCacheSpy: SpyInstance<typeof OnCallReadinessService.clearCache> =
      jest.spyOn(OnCallReadinessService, "clearCache");

    const adminService: AdminMethodServiceWithRecord =
      UserNotificationMethodAdminService as unknown as AdminMethodServiceWithRecord;

    jest
      .spyOn(adminService, "writeAuditLog")
      .mockResolvedValue(undefined as never);
    const notifySpy: SpyInstance<typeof adminService.notifyOwnerOfAdminChange> =
      jest
        .spyOn(adminService, "notifyOwnerOfAdminChange")
        .mockResolvedValue(undefined as never);

    await adminService.recordAdminMethodChange({
      action: AuditLogAction.Create,
      actorUserId: USER_ID,
      ownerUserId: USER_ID,
      projectId: PROJECT_ID,
      methodType: ReadinessMethodType.SMS,
      modelType: UserSMS,
      methodId: SMS_ID,
      isVerified: false,
      maskedIdentifier: "+1 ••• ••• 4821",
      props: { isRoot: true },
    });

    expect(clearCacheSpy).toHaveBeenCalledTimes(1);
    expect(notifySpy).not.toHaveBeenCalled();
  });

  test("ChannelVerification.verifyCode and markVerified clear the readiness cache", async () => {
    const clearCacheSpy: SpyInstance<typeof OnCallReadinessService.clearCache> =
      jest.spyOn(OnCallReadinessService, "clearCache");

    jest.spyOn(ProjectMembership, "isMember").mockResolvedValue(true);

    const code: string = "123456";
    const row: VerifiableChannelFields & { _id?: string } = {
      _id: SMS_ID.toString(),
      userId: USER_ID,
      projectId: PROJECT_ID,
      isVerified: false,
      verificationCode: VerificationCode.hashCode({
        code,
        channelId: SMS_ID,
      }),
      verificationCodeExpiresAt: new Date(Date.now() + 60_000),
      verificationFailedAttempts: 0,
    };

    const fakeService: DatabaseService<UserSMS> = {
      findOneById: jest.fn(async () => {
        return row;
      }),
      updateOneById: jest.fn(async (arg: { data: VerifiableChannelFields }) => {
        Object.assign(row, arg.data);
      }),
      atomicIncrementColumnValueByOneAndGetValue: jest.fn(async () => {
        row.verificationFailedAttempts =
          (row.verificationFailedAttempts || 0) + 1;
        return row.verificationFailedAttempts;
      }),
      getModel: () => {
        return { tableName: "UserSMS" };
      },
    } as unknown as DatabaseService<UserSMS>;

    const outcome: ChannelVerificationResult =
      await ChannelVerification.verifyCode({
        service: fakeService,
        itemId: SMS_ID,
        userId: USER_ID,
        code,
      });

    expect(outcome.outcome).toBe(ChannelVerificationOutcome.Verified);
    expect(clearCacheSpy).toHaveBeenCalledTimes(1);

    await ChannelVerification.markVerified({
      service: fakeService,
      itemId: CALL_ID,
    });

    expect(clearCacheSpy).toHaveBeenCalledTimes(2);
  });
});

describe("Deletion impact and WhoIsTold treat active unverified admin-added phones as usable (#13456)", () => {
  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("deleting a verified email while an active unverified admin-added SMS survives keeps reachability dependent on paid channels rather than NotReachable", async () => {
    const emailRow: UserEmail = new UserEmail();
    emailRow.userId = USER_ID;
    emailRow.isVerified = true;

    jest.spyOn(UserEmailService, "findOneBy").mockResolvedValue(emailRow);
    jest
      .spyOn(UserNotificationRuleService, "findBy")
      .mockResolvedValue([] as Array<UserNotificationRule>);

    const project: Project = new Project();
    project.disableOnCallNotificationFallback = false;
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);

    const readiness: UserReadiness = {
      userId: USER_ID,
      userName: "Alex Ops",
      userEmail: "alex@example.com",
      status: ReadinessStatus.Ready,
      methods: [
        {
          methodId: EMAIL_ID,
          methodType: ReadinessMethodType.Email,
          maskedIdentifier: "a•••@example.com",
          isVerified: true,
        },
        {
          methodId: SMS_ID,
          methodType: ReadinessMethodType.SMS,
          maskedIdentifier: "+1 ••• ••• 4821",
          isVerified: false,
          isAddedByAdmin: true,
          isUsableUnverified: true,
        },
      ],
      coverage: [],
      reasons: [],
      reachedVia: [ResponderSource.Direct],
      teams: [],
    };

    jest
      .spyOn(OnCallReadinessService, "getReadinessForUsers")
      .mockResolvedValue([readiness]);

    const impact: NotificationDeletionImpact =
      await UserNotificationRuleService.getNotificationMethodDeletionImpact({
        projectId: PROJECT_ID,
        methodType: ReadinessMethodType.Email,
        methodId: EMAIL_ID,
      });

    expect(impact.reachability).toBe(
      PostDeletionReachability.DependsOnProjectSettings,
    );
  });

  test("deleting the only active unverified admin-added phone reports NotReachable when policy is on", async () => {
    const smsRow: UserSMS = new UserSMS();
    smsRow.userId = USER_ID;
    smsRow.isVerified = false;
    smsRow.isAddedByAdmin = true;

    jest.spyOn(UserSmsService, "findOneBy").mockResolvedValue(smsRow);
    jest
      .spyOn(GlobalConfigService, "getAllowUnverifiedAdminPhoneNotifications")
      .mockResolvedValue(true);
    jest
      .spyOn(UserNotificationRuleService, "findBy")
      .mockResolvedValue([] as Array<UserNotificationRule>);

    const project: Project = new Project();
    project.disableOnCallNotificationFallback = false;
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);

    const readiness: UserReadiness = {
      userId: USER_ID,
      userName: "Alex Ops",
      userEmail: "alex@example.com",
      status: ReadinessStatus.Ready,
      methods: [
        {
          methodId: SMS_ID,
          methodType: ReadinessMethodType.SMS,
          maskedIdentifier: "+1 ••• ••• 4821",
          isVerified: false,
          isAddedByAdmin: true,
          isUsableUnverified: true,
        },
      ],
      coverage: [],
      reasons: [],
      reachedVia: [ResponderSource.Direct],
      teams: [],
    };

    jest
      .spyOn(OnCallReadinessService, "getReadinessForUsers")
      .mockResolvedValue([readiness]);

    const impact: NotificationDeletionImpact =
      await UserNotificationRuleService.getNotificationMethodDeletionImpact({
        projectId: PROJECT_ID,
        methodType: ReadinessMethodType.SMS,
        methodId: SMS_ID,
      });

    expect(impact.reachability).toBe(PostDeletionReachability.NotReachable);
  });

  test("deleting an unverified admin-added call number does not warn of reachability loss when the policy is off", async () => {
    const callRow: UserCall = new UserCall();
    callRow.userId = USER_ID;
    callRow.isVerified = false;
    callRow.isAddedByAdmin = true;

    jest.spyOn(UserCallService, "findOneBy").mockResolvedValue(callRow);
    jest
      .spyOn(GlobalConfigService, "getAllowUnverifiedAdminPhoneNotifications")
      .mockResolvedValue(false);
    jest
      .spyOn(UserNotificationRuleService, "findBy")
      .mockResolvedValue([] as Array<UserNotificationRule>);

    const project: Project = new Project();
    project.disableOnCallNotificationFallback = false;
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);

    const readiness: UserReadiness = {
      userId: USER_ID,
      userName: "Alex Ops",
      userEmail: "alex@example.com",
      status: ReadinessStatus.Ready,
      methods: [
        {
          methodId: EMAIL_ID,
          methodType: ReadinessMethodType.Email,
          maskedIdentifier: "a•••@example.com",
          isVerified: true,
        },
        {
          methodId: CALL_ID,
          methodType: ReadinessMethodType.Call,
          maskedIdentifier: "+1 ••• ••• 4821",
          isVerified: false,
          isAddedByAdmin: true,
        },
      ],
      coverage: [],
      reasons: [],
      reachedVia: [ResponderSource.Direct],
      teams: [],
    };

    jest
      .spyOn(OnCallReadinessService, "getReadinessForUsers")
      .mockResolvedValue([readiness]);

    const impact: NotificationDeletionImpact =
      await UserNotificationRuleService.getNotificationMethodDeletionImpact({
        projectId: PROJECT_ID,
        methodType: ReadinessMethodType.Call,
        methodId: CALL_ID,
      });

    expect(impact.reachability).toBe(PostDeletionReachability.Reachable);
  });

  test("WhoIsToldService includes active unverified admin-added phone channels alongside verified channels", () => {
    const person: UserReadiness = {
      userId: USER_ID,
      userName: "Alex Ops",
      userEmail: "alex@example.com",
      status: ReadinessStatus.Ready,
      methods: [
        {
          methodId: SMS_ID,
          methodType: ReadinessMethodType.SMS,
          maskedIdentifier: "+1 ••• ••• 4821",
          isVerified: false,
          isAddedByAdmin: true,
          isUsableUnverified: true,
        },
        {
          methodId: CALL_ID,
          methodType: ReadinessMethodType.Call,
          maskedIdentifier: "+1 ••• ••• 9999",
          isVerified: false,
          isAddedByAdmin: false,
        },
      ],
      coverage: [],
      reasons: [],
      reachedVia: [ResponderSource.Direct],
      teams: [],
    };

    const channels: Array<OnCallPageChannel> = (
      WhoIsToldService as unknown as WhoIsToldPrivate
    ).verifiedChannelsOf(person);

    expect(channels).toEqual([OnCallPageChannel.SMS]);
  });
});
