import { afterEach, describe, expect, jest, test } from "@jest/globals";
import Project from "../../../Models/DatabaseModels/Project";
import UserCall from "../../../Models/DatabaseModels/UserCall";
import UserIncomingCallNumber from "../../../Models/DatabaseModels/UserIncomingCallNumber";
import ProjectCallSMSConfigService from "../../../Server/Services/ProjectCallSMSConfigService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserCallService from "../../../Server/Services/UserCallService";
import UserIncomingCallNumberService from "../../../Server/Services/UserIncomingCallNumberService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import ChannelVerification from "../../../Server/Utils/ChannelVerification";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
import { getJestSpyOn } from "../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "11675200-0000-4000-8000-000000000001",
);
const USER_ID: ObjectID = new ObjectID("11675200-0000-4000-8000-000000000002");
const ITEM_ID: ObjectID = new ObjectID("11675200-0000-4000-8000-000000000003");
const PHONE: Phone = new Phone("+14155550199");

interface ServiceHooks {
  onBeforeCreate: (
    createBy: CreateBy<UserIncomingCallNumber>,
  ) => Promise<OnCreate<UserIncomingCallNumber>>;
  onCreateSuccess: (
    onCreate: OnCreate<UserIncomingCallNumber>,
    createdItem: UserIncomingCallNumber,
  ) => Promise<UserIncomingCallNumber>;
}

function getHooks(): ServiceHooks {
  return UserIncomingCallNumberService as unknown as ServiceHooks;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("UserIncomingCallNumberService reusing verified UserCall numbers (issue #11675)", () => {
  test("marks a matching verified UserCall number as verified in onCreateSuccess with zero SMS sent", async () => {
    const project: Project = new Project();
    project.enableSmsNotifications = false;
    project.smsOrCallCurrentBalanceInUSDCents = 0;

    getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(project);
    getJestSpyOn(UserCallService, "findOneBy").mockResolvedValue({
      _id: "11675200-0000-4000-8000-000000000099",
    } as UserCall);
    getJestSpyOn(UserIncomingCallNumberService, "findOneBy").mockResolvedValue(
      null,
    );

    const data: UserIncomingCallNumber = new UserIncomingCallNumber();
    data.projectId = PROJECT_ID;
    data.userId = USER_ID;
    data.phone = PHONE;

    const createBy: CreateBy<UserIncomingCallNumber> = {
      data,
      props: { userId: USER_ID, tenantId: PROJECT_ID },
    };

    const onCreate: OnCreate<UserIncomingCallNumber> =
      await getHooks().onBeforeCreate(createBy);

    // Must not stamp isVerified on createBy.data (non-creatable column); carries forward instead.
    expect(onCreate.createBy.data.isVerified).toBeFalsy();
    expect(onCreate.carryForward).toEqual({ verifiedByUserCall: true });

    const updateSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      UserIncomingCallNumberService,
      "updateOneById",
    ).mockResolvedValue(undefined as never);
    const sendCodeSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      ChannelVerification,
      "sendFirstCodeOrRemoveItem",
    ).mockResolvedValue(undefined as never);

    const createdItem: UserIncomingCallNumber = new UserIncomingCallNumber();
    createdItem.id = ITEM_ID;
    createdItem.projectId = PROJECT_ID;
    createdItem.userId = USER_ID;
    createdItem.phone = PHONE;
    createdItem.isVerified = false;

    const returned: UserIncomingCallNumber = await getHooks().onCreateSuccess(
      onCreate,
      createdItem,
    );

    expect(returned.isVerified).toBe(true);
    expect(updateSpy).toHaveBeenCalledWith({
      id: ITEM_ID,
      data: { isVerified: true },
      props: { isRoot: true, ignoreHooks: true },
    });
    expect(sendCodeSpy).not.toHaveBeenCalled();
  });

  test("sends SMS verification as normal when no matching verified UserCall exists", async () => {
    const project: Project = new Project();
    project.enableSmsNotifications = true;
    project.smsOrCallCurrentBalanceInUSDCents = 5000;

    getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(project);
    getJestSpyOn(
      ProjectCallSMSConfigService,
      "getProjectDefaultTwilioConfig",
    ).mockResolvedValue(undefined);
    getJestSpyOn(UserCallService, "findOneBy").mockResolvedValue(null);
    getJestSpyOn(UserIncomingCallNumberService, "findOneBy").mockResolvedValue(
      null,
    );

    const data: UserIncomingCallNumber = new UserIncomingCallNumber();
    data.projectId = PROJECT_ID;
    data.userId = USER_ID;
    data.phone = PHONE;

    const onCreate: OnCreate<UserIncomingCallNumber> =
      await getHooks().onBeforeCreate({
        data,
        props: { userId: USER_ID, tenantId: PROJECT_ID },
      });

    expect(onCreate.carryForward).toBeNull();

    const sendCodeSpy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      ChannelVerification,
      "sendFirstCodeOrRemoveItem",
    ).mockResolvedValue(undefined as never);

    const createdItem: UserIncomingCallNumber = new UserIncomingCallNumber();
    createdItem.id = ITEM_ID;
    createdItem.projectId = PROJECT_ID;
    createdItem.userId = USER_ID;
    createdItem.phone = PHONE;
    createdItem.isVerified = false;

    await getHooks().onCreateSuccess(onCreate, createdItem);

    expect(sendCodeSpy).toHaveBeenCalledTimes(1);
  });
});
