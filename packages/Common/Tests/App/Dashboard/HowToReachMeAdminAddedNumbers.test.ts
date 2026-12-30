import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  hasUnverifiedAdminAddedPhone,
  isOwnPhonePaged,
  isOwnPhoneUsableUnverified,
  readAllowUnverifiedAdminPhoneNotifications,
  readAllowUnverifiedAdminPhoneNotificationsFor,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/OwnUnverifiedAdminPhones";
import {
  NotificationMethodChoice,
  isPagedMethod,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/NotificationMethodChoice";
import { loadOwnPagingMethods } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/PagingLadderApi";
import {
  PagingMethodChoice,
  getAddableMethodChoices,
  getMemberMethodChoices,
  isPagedMethodChoice,
  isUnverifiedButPaged,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/PagingLadderMethods";
import {
  UserReadinessWire,
  getPagedMethods,
  getSelfAddressedConsequence,
  getStatusConsequence,
  getVerifiedMethods,
  parseReadinessSummary,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/Readiness/ReadinessTypes";
import UserCall from "../../../Models/DatabaseModels/UserCall";
import UserEmail from "../../../Models/DatabaseModels/UserEmail";
import UserSMS from "../../../Models/DatabaseModels/UserSMS";
import UserWhatsApp from "../../../Models/DatabaseModels/UserWhatsApp";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import { stubDashboardCustomNotificationChannels } from "./CustomNotificationChannelsStub";

/*
 * A NUMBER AN ADMINISTRATOR ADDED, NOT VERIFIED YET, IN HOW TO REACH ME
 * (#12627). A self-hosted server may page such a number before its owner
 * verifies it (#11265, Admin Dashboard > Settings > Call & SMS). How to
 * Reach Me lets a step name it exactly when a page would reach it, and the
 * server's ladder save (PagingLadderService) accepts it exactly then: these
 * are the Dashboard's halves - what it reads, what it offers, and what the
 * readiness sentences say about it.
 */

const ME: string = "a0000000-0000-4000-8000-000000000001";
const PROJECT_ID: string = "a0000000-0000-4000-8000-0000000000f1";

const EMAIL_ID: string = "c0000000-0000-4000-8000-000000000001";
const ADMIN_SMS_ID: string = "c0000000-0000-4000-8000-000000000041";
const SELF_SMS_ID: string = "c0000000-0000-4000-8000-000000000042";
const ADMIN_CALL_ID: string = "c0000000-0000-4000-8000-000000000043";
const VERIFIED_CALL_ID: string = "c0000000-0000-4000-8000-000000000044";
const WHATSAPP_ID: string = "c0000000-0000-4000-8000-000000000045";

const POLICY_ROUTE: string = `/user-notification-method-admin/user/${ME}`;

type PhoneModel = UserSMS | UserCall;

const phoneRow: <TModel extends PhoneModel>(
  modelType: { new (): TModel },
  id: string,
  flags: { isVerified: boolean; isAddedByAdmin: boolean },
) => TModel = <TModel extends PhoneModel>(
  modelType: { new (): TModel },
  id: string,
  flags: { isVerified: boolean; isAddedByAdmin: boolean },
): TModel => {
  const row: TModel = new modelType();
  row._id = id;
  row.phone = new Phone("+15550199");
  row.isVerified = flags.isVerified;
  row.isAddedByAdmin = flags.isAddedByAdmin;
  return row;
};

describe("which of your numbers a page reaches", () => {
  test("a number an administrator added waits for its code: paged only on a server that pages such numbers", () => {
    const row: { isVerified: boolean; isAddedByAdmin: boolean } = {
      isVerified: false,
      isAddedByAdmin: true,
    };

    expect(hasUnverifiedAdminAddedPhone([row])).toBe(true);
    expect(
      isOwnPhoneUsableUnverified({
        row: row,
        allowUnverifiedAdminPhoneNotifications: true,
      }),
    ).toBe(true);
    expect(
      isOwnPhonePaged({
        row: row,
        allowUnverifiedAdminPhoneNotifications: true,
      }),
    ).toBe(true);

    expect(
      isOwnPhoneUsableUnverified({
        row: row,
        allowUnverifiedAdminPhoneNotifications: false,
      }),
    ).toBe(false);
    expect(
      isOwnPhonePaged({
        row: row,
        allowUnverifiedAdminPhoneNotifications: false,
      }),
    ).toBe(false);
  });

  test("a number you added yourself is paged only once you verify it, whatever the server allows", () => {
    const row: { isVerified: boolean; isAddedByAdmin: boolean } = {
      isVerified: false,
      isAddedByAdmin: false,
    };

    expect(hasUnverifiedAdminAddedPhone([row])).toBe(false);
    expect(
      isOwnPhonePaged({
        row: row,
        allowUnverifiedAdminPhoneNotifications: true,
      }),
    ).toBe(false);
  });

  test("a verified number is paged as verified, never as 'unverified but paged'", () => {
    for (const isAddedByAdmin of [true, false]) {
      for (const allow of [true, false]) {
        const row: { isVerified: boolean; isAddedByAdmin: boolean } = {
          isVerified: true,
          isAddedByAdmin: isAddedByAdmin,
        };

        expect(
          isOwnPhonePaged({
            row: row,
            allowUnverifiedAdminPhoneNotifications: allow,
          }),
        ).toBe(true);
        expect(
          isOwnPhoneUsableUnverified({
            row: row,
            allowUnverifiedAdminPhoneNotifications: allow,
          }),
        ).toBe(false);
      }
    }

    expect(
      hasUnverifiedAdminAddedPhone([
        { isVerified: true, isAddedByAdmin: true },
      ]),
    ).toBe(false);
  });
});

describe("whether this server pages them, as your own Notification Methods read says", () => {
  let getSpy: ReturnType<typeof jest.spyOn>;

  const answer: (response: unknown) => void = (response: unknown): void => {
    getSpy = jest.spyOn(API, "get").mockImplementation(() => {
      if (response instanceof Error) {
        return Promise.reject(response) as never;
      }

      return Promise.resolve(response) as never;
    });
  };

  beforeEach(() => {
    jest
      .spyOn(ModelAPI, "getCommonHeaders")
      .mockReturnValue({ tenantid: PROJECT_ID } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("reads the server's answer from your own methods' read, with the project's headers", async () => {
    answer(
      new HTTPResponse<JSONObject>(
        200,
        { methods: [], allowUnverifiedAdminPhoneNotifications: true },
        {},
      ),
    );

    await expect(
      readAllowUnverifiedAdminPhoneNotifications(new ObjectID(ME)),
    ).resolves.toBe(true);

    expect(getSpy).toHaveBeenCalledTimes(1);

    const request: { url: { toString: () => string }; headers: unknown } = (
      getSpy.mock.calls[0] as Array<unknown>
    )[0] as { url: { toString: () => string }; headers: unknown };

    expect(request.url.toString()).toContain(POLICY_ROUTE);
    expect(request.headers).toEqual({ tenantid: PROJECT_ID });
  });

  test.each([
    [
      "says no",
      new HTTPResponse<JSONObject>(
        200,
        { methods: [], allowUnverifiedAdminPhoneNotifications: false },
        {},
      ),
    ],
    [
      "says nothing of it",
      new HTTPResponse<JSONObject>(200, { methods: [] }, {}),
    ],
    ["refuses", new HTTPErrorResponse(403, { message: "Not allowed" }, {})],
    ["cannot be reached", new Error("Network Error")],
  ])(
    "is no when the read %s: a number that might not be called is not offered",
    async (_when: string, response: unknown) => {
      answer(response);

      await expect(
        readAllowUnverifiedAdminPhoneNotifications(new ObjectID(ME)),
      ).resolves.toBe(false);
    },
  );

  test("is not asked at all when no number of yours waits for its code after an administrator added it", async () => {
    answer(
      new HTTPResponse<JSONObject>(
        200,
        { methods: [], allowUnverifiedAdminPhoneNotifications: true },
        {},
      ),
    );

    await expect(
      readAllowUnverifiedAdminPhoneNotificationsFor({
        userId: new ObjectID(ME),
        rows: [
          { isVerified: true, isAddedByAdmin: true },
          { isVerified: false, isAddedByAdmin: false },
        ],
      }),
    ).resolves.toBe(false);
    expect(getSpy).not.toHaveBeenCalled();

    await expect(
      readAllowUnverifiedAdminPhoneNotificationsFor({
        userId: new ObjectID(ME),
        rows: [{ isVerified: false, isAddedByAdmin: true }],
      }),
    ).resolves.toBe(true);
    expect(getSpy).toHaveBeenCalledTimes(1);
  });
});

describe("your own methods, as How to Reach Me reads them", () => {
  let getListSpy: ReturnType<typeof jest.spyOn>;
  let getSpy: ReturnType<typeof jest.spyOn>;

  const givenRows: (data: {
    smses: Array<UserSMS>;
    calls: Array<UserCall>;
    allow: boolean;
  }) => void = (data: {
    smses: Array<UserSMS>;
    calls: Array<UserCall>;
    allow: boolean;
  }): void => {
    const email: UserEmail = new UserEmail();
    email._id = EMAIL_ID;
    email.email = new Email("me@example.com");
    email.isVerified = true;

    const whatsApp: UserWhatsApp = new UserWhatsApp();
    whatsApp._id = WHATSAPP_ID;
    whatsApp.phone = new Phone("+15550199");
    whatsApp.isVerified = false;

    getListSpy = jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation((request: unknown) => {
        const modelType: unknown = (request as { modelType: unknown })
          .modelType;
        const rows: Array<unknown> =
          modelType === UserEmail
            ? [email]
            : modelType === UserSMS
              ? data.smses
              : modelType === UserCall
                ? data.calls
                : modelType === UserWhatsApp
                  ? [whatsApp]
                  : [];

        return Promise.resolve({
          data: rows,
          count: rows.length,
          skip: 0,
          limit: rows.length,
        }) as never;
      });

    getSpy = jest
      .spyOn(API, "get")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(
          200,
          { methods: [], allowUnverifiedAdminPhoneNotifications: data.allow },
          {},
        ) as never,
      );
  };

  const byId: (
    choices: Array<PagingMethodChoice>,
    id: string,
  ) => PagingMethodChoice | undefined = (
    choices: Array<PagingMethodChoice>,
    id: string,
  ): PagingMethodChoice | undefined => {
    return choices.find((choice: PagingMethodChoice): boolean => {
      return choice.methodId === id;
    });
  };

  beforeEach(() => {
    stubDashboardCustomNotificationChannels();
    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID(PROJECT_ID));
    jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({} as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("reads your SMS and call numbers verified or not, with who added each", async () => {
    givenRows({ smses: [], calls: [], allow: true });

    await loadOwnPagingMethods(new ObjectID(ME));

    for (const modelType of [UserSMS, UserCall]) {
      const read: { query: JSONObject; select: JSONObject } = (
        getListSpy.mock.calls.find((call: Array<unknown>): boolean => {
          return (call[0] as { modelType: unknown }).modelType === modelType;
        }) as Array<unknown>
      )[0] as { query: JSONObject; select: JSONObject };

      expect(read.query["isVerified"]).toBeUndefined();
      expect(read.query["userId"]).toEqual(new ObjectID(ME));
      expect(read.select).toEqual({
        phone: true,
        isVerified: true,
        isAddedByAdmin: true,
      });
    }

    // Nothing waits for its code after an administrator added it: not asked.
    expect(getSpy).not.toHaveBeenCalled();
  });

  test("on a server that pages them, your numbers an administrator added are steps it may name, marked as such; one you added is not", async () => {
    givenRows({
      smses: [
        phoneRow(UserSMS, ADMIN_SMS_ID, {
          isVerified: false,
          isAddedByAdmin: true,
        }),
        phoneRow(UserSMS, SELF_SMS_ID, {
          isVerified: false,
          isAddedByAdmin: false,
        }),
      ],
      calls: [
        phoneRow(UserCall, ADMIN_CALL_ID, {
          isVerified: false,
          isAddedByAdmin: true,
        }),
        phoneRow(UserCall, VERIFIED_CALL_ID, {
          isVerified: true,
          isAddedByAdmin: true,
        }),
      ],
      allow: true,
    });

    const choices: Array<PagingMethodChoice> = await loadOwnPagingMethods(
      new ObjectID(ME),
    );

    expect(byId(choices, ADMIN_SMS_ID)).toMatchObject({
      methodColumn: "userSmsId",
      isVerified: false,
      isUsableUnverified: true,
    });
    expect(byId(choices, ADMIN_CALL_ID)).toMatchObject({
      methodColumn: "userCallId",
      isVerified: false,
      isUsableUnverified: true,
    });

    // Yours, waiting for its code: listed to verify, never a step.
    expect(byId(choices, SELF_SMS_ID)!.isVerified).toBe(false);
    expect(byId(choices, SELF_SMS_ID)!.isUsableUnverified).toBeUndefined();
    // A WhatsApp number is paged only once verified, wherever it came from.
    expect(byId(choices, WHATSAPP_ID)!.isUsableUnverified).toBeUndefined();
    // Verified: as it always was.
    expect(byId(choices, VERIFIED_CALL_ID)!.isVerified).toBe(true);
    expect(byId(choices, VERIFIED_CALL_ID)!.isUsableUnverified).toBeUndefined();

    expect(
      getAddableMethodChoices({ choices: choices, isPushTurnedOff: false }).map(
        (choice: PagingMethodChoice): string => {
          return choice.methodId;
        },
      ),
    ).toEqual([EMAIL_ID, ADMIN_SMS_ID, ADMIN_CALL_ID, VERIFIED_CALL_ID]);

    // Asked once, about you.
    expect(getSpy).toHaveBeenCalledTimes(1);
    expect(
      (
        (getSpy.mock.calls[0] as Array<unknown>)[0] as {
          url: { toString: () => string };
        }
      ).url.toString(),
    ).toContain(POLICY_ROUTE);
  });

  test("on a server that does not, none of your numbers waiting for its code is a step", async () => {
    givenRows({
      smses: [
        phoneRow(UserSMS, ADMIN_SMS_ID, {
          isVerified: false,
          isAddedByAdmin: true,
        }),
      ],
      calls: [
        phoneRow(UserCall, ADMIN_CALL_ID, {
          isVerified: false,
          isAddedByAdmin: true,
        }),
      ],
      allow: false,
    });

    const choices: Array<PagingMethodChoice> = await loadOwnPagingMethods(
      new ObjectID(ME),
    );

    expect(byId(choices, ADMIN_SMS_ID)!.isUsableUnverified).toBeUndefined();
    expect(byId(choices, ADMIN_CALL_ID)!.isUsableUnverified).toBeUndefined();
    expect(
      getAddableMethodChoices({ choices: choices, isPushTurnedOff: false }).map(
        (choice: PagingMethodChoice): string => {
          return choice.methodId;
        },
      ),
    ).toEqual([EMAIL_ID]);
  });
});

describe("a member's methods, as On-Call Readiness masks them", () => {
  const METHODS: Array<NotificationMethodChoice> = [
    {
      methodType: "SMS",
      methodId: ADMIN_SMS_ID,
      maskedIdentifier: "+1 ••• ••• 0199",
      isVerified: false,
      isUsableUnverified: true,
    },
    {
      methodType: "Call",
      methodId: ADMIN_CALL_ID,
      maskedIdentifier: "+1 ••• ••• 0199",
      isVerified: false,
    },
    {
      methodType: "Email",
      methodId: EMAIL_ID,
      maskedIdentifier: "m•••@example.com",
      isVerified: true,
      // Never both: a verified method is paged as verified.
      isUsableUnverified: true,
    },
  ];

  test("a number the server pages before it is verified may be a step, marked unverified; one it does not page may not", () => {
    const choices: Array<PagingMethodChoice> = getMemberMethodChoices(METHODS);

    expect(choices.map(isPagedMethodChoice)).toEqual([true, false, true]);
    expect(choices.map(isUnverifiedButPaged)).toEqual([true, false, false]);
    expect(choices[2]!.isUsableUnverified).toBeUndefined();

    expect(
      getAddableMethodChoices({ choices: choices, isPushTurnedOff: false }).map(
        (choice: PagingMethodChoice): string => {
          return choice.methodId;
        },
      ),
    ).toEqual([ADMIN_SMS_ID, EMAIL_ID]);

    expect(METHODS.map(isPagedMethod)).toEqual([true, false, true]);
  });
});

describe("On-Call Readiness, read in the Dashboard", () => {
  // Bo: on call, with only a text number an administrator added.
  const summaryWith: (data: {
    status: string;
    isUsableUnverified: boolean;
    isFallbackEnabled?: boolean;
  }) => UserReadinessWire = (data: {
    status: string;
    isUsableUnverified: boolean;
    isFallbackEnabled?: boolean;
  }): UserReadinessWire => {
    return parseReadinessSummary({
      projectId: PROJECT_ID,
      isFallbackEnabled: data.isFallbackEnabled ?? true,
      users: [
        {
          userId: ME,
          userName: "Bo",
          userEmail: "bo@example.com",
          status: data.status,
          methods: [
            {
              methodType: "SMS",
              methodId: ADMIN_SMS_ID,
              maskedIdentifier: "+1 ••• ••• 0199",
              isVerified: false,
              isAddedByAdmin: true,
              isUsableUnverified: data.isUsableUnverified,
            },
          ],
          coverage: [
            {
              ruleType: "When incident is created",
              severityId: "b0000000-0000-4000-8000-000000000001",
              severityName: "Critical",
              hasRule: false,
              isOptOut: null,
            },
          ],
          reasons: [],
          reachedVia: ["Direct"],
        },
      ],
    } as unknown as JSONObject).users[0]!;
  };

  test("keeps whether an administrator added a number, and whether the server pages it", () => {
    const paged: UserReadinessWire = summaryWith({
      status: "PartiallyReady",
      isUsableUnverified: true,
    });

    expect(paged.methods[0]).toMatchObject({
      isVerified: false,
      isAddedByAdmin: true,
      isUsableUnverified: true,
    });
    expect(getPagedMethods(paged)).toHaveLength(1);
    // Still not verified, wherever "verified" is what is asked.
    expect(getVerifiedMethods(paged)).toHaveLength(0);

    const notPaged: UserReadinessWire = summaryWith({
      status: "NotReachable",
      isUsableUnverified: false,
    });

    expect(notPaged.methods[0]!.isUsableUnverified).toBeUndefined();
    expect(getPagedMethods(notPaged)).toHaveLength(0);
  });

  test("a gap is caught by the fallback on that number, and the sentences say so", () => {
    const bo: UserReadinessWire = summaryWith({
      status: "PartiallyReady",
      isUsableUnverified: true,
    });

    expect(getStatusConsequence(bo, { isFallbackEnabled: true })).toBe(
      "Bo has 1 rule gap. Those pages still reach them on SMS through the fallback, so nothing is dropped — but with default timing rather than the rules they would have chosen.",
    );
    expect(getSelfAddressedConsequence(bo, { isFallbackEnabled: true })).toBe(
      "1 severity or rule type has no working notification rule on your account. Those pages still reach you through the fallback, but with default timing rather than the rules you would have chosen.",
    );
  });

  test("where the server does not page it, the fallback has nothing to use, as before", () => {
    const bo: UserReadinessWire = summaryWith({
      status: "PartiallyReady",
      isUsableUnverified: false,
    });

    expect(getStatusConsequence(bo, { isFallbackEnabled: true })).toBe(
      "Bo has 1 rule gap and no verified method for the fallback to use, so that page is dropped.",
    );
  });

  test("unreachable with that number, it is the channel being off that is said, not a missing method", () => {
    const bo: UserReadinessWire = summaryWith({
      status: "NotReachable",
      isUsableUnverified: true,
    });

    expect(getStatusConsequence(bo, { isFallbackEnabled: true })).toBe(
      "Bo can only be reached on SMS, and this project has those channels switched off, so every page routed to them is dropped.",
    );
  });
});
