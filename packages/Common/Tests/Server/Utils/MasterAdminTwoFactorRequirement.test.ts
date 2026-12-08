import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import UserService from "../../../Server/Services/UserService";
import UserSessionService from "../../../Server/Services/UserSessionService";
import logger from "../../../Server/Utils/Logger";
import MasterAdminTwoFactorRequirement from "../../../Server/Utils/MasterAdminTwoFactorRequirement";
import User from "../../../Models/DatabaseModels/User";
import {
  TwoFactorRequirementAccount,
  isCoveredByMasterAdminTwoFactorRequirement,
} from "../../../Types/Accounts/MasterAdminTwoFactorRequirement";
import ObjectID from "../../../Types/ObjectID";
import { SessionEndCause } from "../../../Types/UserSession/SessionEndCause";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * TWO-FACTOR AUTHENTICATION REQUIRED OF EVERY MASTER ADMIN (#13125), ON THE
 * SERVER (Server/Utils/MasterAdminTwoFactorRequirement).
 *
 * Every sign-in, sign-up and confirmation that asks whether a second step is
 * required asks here, from the account as it is now. The server's switch
 * (GlobalConfig.requireTwoFactorAuthForMasterAdmins) is read only for a
 * master admin it would cover whose own two-factor authentication is off,
 * and a read that fails throws: nothing is let through on a failed read.
 * When the switch is turned on, and when someone is made a master admin
 * while it is on, the sessions of the master admins it covers who have no
 * second step on are ended, as Require Two Factor Auth ends one person's.
 * The services at the edges are stood in; the rule itself runs.
 */

const MASTER_ADMIN_ID: ObjectID = new ObjectID(
  "71717171-7171-4171-8171-717171717171",
);
const OTHER_MASTER_ADMIN_ID: ObjectID = new ObjectID(
  "72727272-7272-4272-8272-727272727272",
);
const SESSION_ID: ObjectID = new ObjectID(
  "73737373-7373-4373-8373-737373737373",
);

const MASTER_ADMIN: TwoFactorRequirementAccount = {
  isMasterAdmin: true,
  enableTwoFactorAuth: false,
  isPasswordGenerated: false,
};

let switchRead: SpyInstance<
  typeof GlobalConfigService.getRequireTwoFactorAuthForMasterAdmins
>;

function switchIs(value: boolean | Error): void {
  if (value instanceof Error) {
    switchRead.mockRejectedValue(value);
    return;
  }

  switchRead.mockResolvedValue(value);
}

function accountRow(id: ObjectID | null): User {
  const user: User = new User();

  if (id) {
    user._id = id.toString();
  }

  return user;
}

beforeEach(() => {
  switchRead = jest
    .spyOn(GlobalConfigService, "getRequireTwoFactorAuthForMasterAdmins")
    .mockResolvedValue(false);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who the switch covers", () => {
  test("a master admin whose password is their own, whatever their own two-factor authentication is", () => {
    expect(isCoveredByMasterAdminTwoFactorRequirement(MASTER_ADMIN)).toBe(true);
    expect(
      isCoveredByMasterAdminTwoFactorRequirement({
        ...MASTER_ADMIN,
        enableTwoFactorAuth: true,
      }),
    ).toBe(true);
    // A column not read is not a password single sign-on generated.
    expect(
      isCoveredByMasterAdminTwoFactorRequirement({ isMasterAdmin: true }),
    ).toBe(true);
  });

  test("nobody else: an account that is no master admin, or one single sign-on made", () => {
    for (const account of [
      { ...MASTER_ADMIN, isMasterAdmin: false },
      { ...MASTER_ADMIN, isMasterAdmin: undefined },
      { ...MASTER_ADMIN, isPasswordGenerated: true },
      {},
    ] as Array<TwoFactorRequirementAccount>) {
      expect(isCoveredByMasterAdminTwoFactorRequirement(account)).toBe(false);
    }
  });
});

describe("whether a sign-in asks for a second step", () => {
  test("an account whose own two-factor authentication is on: always, without reading the switch", async () => {
    for (const account of [
      { ...MASTER_ADMIN, enableTwoFactorAuth: true },
      { enableTwoFactorAuth: true, isMasterAdmin: false },
      { ...MASTER_ADMIN, enableTwoFactorAuth: true, isPasswordGenerated: true },
    ] as Array<TwoFactorRequirementAccount>) {
      expect(await MasterAdminTwoFactorRequirement.isRequiredOf(account)).toBe(
        true,
      );
    }

    expect(switchRead).not.toHaveBeenCalled();
  });

  test("a master admin whose own is off: the switch decides, read at every sign-in", async () => {
    switchIs(true);
    expect(
      await MasterAdminTwoFactorRequirement.isRequiredOf(MASTER_ADMIN),
    ).toBe(true);

    switchIs(false);
    expect(
      await MasterAdminTwoFactorRequirement.isRequiredOf(MASTER_ADMIN),
    ).toBe(false);

    expect(switchRead).toHaveBeenCalledTimes(2);
  });

  test("anyone the switch does not cover: never, and the switch is not read", async () => {
    switchIs(true);

    for (const account of [
      { enableTwoFactorAuth: false, isMasterAdmin: false },
      { ...MASTER_ADMIN, isPasswordGenerated: true },
    ] as Array<TwoFactorRequirementAccount>) {
      expect(await MasterAdminTwoFactorRequirement.isRequiredOf(account)).toBe(
        false,
      );
      expect(
        await MasterAdminTwoFactorRequirement.isRequiredAsMasterAdmin(account),
      ).toBe(false);
    }

    expect(switchRead).not.toHaveBeenCalled();
  });

  test("a switch that cannot be read throws, so the sign-in is refused rather than let through", async () => {
    switchIs(new Error("connection refused"));

    await expect(
      MasterAdminTwoFactorRequirement.isRequiredOf(MASTER_ADMIN),
    ).rejects.toThrow("connection refused");
    await expect(
      MasterAdminTwoFactorRequirement.isRequiredAsMasterAdmin(MASTER_ADMIN),
    ).rejects.toThrow("connection refused");
  });
});

describe("a second step the switch required has signed a master admin in", () => {
  test("their own two-factor authentication is turned on, by OneUptime itself, on their account alone", async () => {
    const update: SpyInstance<typeof UserService.updateOneById> = jest
      .spyOn(UserService, "updateOneById")
      .mockResolvedValue(undefined as never);

    await MasterAdminTwoFactorRequirement.turnOnForAccountSignedInWithIt(
      MASTER_ADMIN_ID,
    );

    expect(update).toHaveBeenCalledTimes(1);
    expect(update).toHaveBeenCalledWith({
      id: MASTER_ADMIN_ID,
      data: { enableTwoFactorAuth: true },
      props: { isRoot: true },
    });
  });

  test("a write that fails is logged, and never fails the sign-in", async () => {
    jest
      .spyOn(UserService, "updateOneById")
      .mockRejectedValue(new Error("connection refused"));
    const logged: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {});

    await expect(
      MasterAdminTwoFactorRequirement.turnOnForAccountSignedInWithIt(
        MASTER_ADMIN_ID,
      ),
    ).resolves.toBeUndefined();
    expect(logged).toHaveBeenCalled();
  });
});

describe("turned on: the master admins it covers without a second step are signed out", () => {
  let findMasterAdmins: SpyInstance<typeof UserService.findBy>;
  let revokeOthers: SpyInstance<
    typeof UserSessionService.revokeOtherSessionsOfUser
  >;
  let revokeAll: SpyInstance<
    typeof UserSessionService.revokeAllSessionsByUserId
  >;

  beforeEach(() => {
    findMasterAdmins = jest
      .spyOn(UserService, "findBy")
      .mockResolvedValue([
        accountRow(MASTER_ADMIN_ID),
        accountRow(OTHER_MASTER_ADMIN_ID),
      ] as never);
    revokeOthers = jest
      .spyOn(UserSessionService, "revokeOtherSessionsOfUser")
      .mockResolvedValue(1 as never);
    revokeAll = jest
      .spyOn(UserSessionService, "revokeAllSessionsByUserId")
      .mockResolvedValue(undefined as never);
  });

  test("asks, as OneUptime, for every master admin with their own off and a password of their own", async () => {
    await MasterAdminTwoFactorRequirement.endSessionsOfMasterAdminsWithoutIt({
      exceptSessionId: SESSION_ID,
    });

    const asked: { query: Record<string, unknown>; props: unknown } =
      findMasterAdmins.mock.calls[0]![0] as unknown as {
        query: Record<string, unknown>;
        props: unknown;
      };

    expect(asked.query).toEqual({
      isMasterAdmin: true,
      enableTwoFactorAuth: false,
      isPasswordGenerated: false,
    });
    expect(asked.props).toEqual({ isRoot: true });
  });

  test("ends every session of each, but the one that turned it on, and says how many were signed out", async () => {
    const signedOut: number =
      await MasterAdminTwoFactorRequirement.endSessionsOfMasterAdminsWithoutIt({
        exceptSessionId: SESSION_ID,
      });

    expect(signedOut).toBe(2);
    expect(revokeAll).not.toHaveBeenCalled();
    expect(revokeOthers).toHaveBeenCalledTimes(2);

    for (const [index, id] of [
      MASTER_ADMIN_ID,
      OTHER_MASTER_ADMIN_ID,
    ].entries()) {
      const call: Array<unknown> = revokeOthers.mock.calls[index]!;
      const data: { userId: ObjectID; exceptSessionId: ObjectID } = call[0] as {
        userId: ObjectID;
        exceptSessionId: ObjectID;
      };

      expect(data.userId.toString()).toBe(id.toString());
      expect(data.exceptSessionId.toString()).toBe(SESSION_ID.toString());
      expect(call[1]).toEqual({ cause: SessionEndCause.TwoFactorRequired });
    }
  });

  test("turned on with no session to keep - the master API key - ends all of theirs", async () => {
    await MasterAdminTwoFactorRequirement.endSessionsOfMasterAdminsWithoutIt(
      {},
    );

    expect(revokeOthers).not.toHaveBeenCalled();
    expect(revokeAll).toHaveBeenCalledTimes(2);
    expect(revokeAll.mock.calls[0]![1]).toEqual({
      cause: SessionEndCause.TwoFactorRequired,
    });
  });

  test("an account read back with no id is passed over, and not counted", async () => {
    findMasterAdmins.mockResolvedValue([
      accountRow(null),
      accountRow(MASTER_ADMIN_ID),
    ] as never);

    expect(
      await MasterAdminTwoFactorRequirement.endSessionsOfMasterAdminsWithoutIt({
        exceptSessionId: SESSION_ID,
      }),
    ).toBe(1);
    expect(revokeOthers).toHaveBeenCalledTimes(1);
  });

  test("a read that fails is thrown to the switch's save, which logs it", async () => {
    findMasterAdmins.mockRejectedValue(new Error("connection refused"));

    await expect(
      MasterAdminTwoFactorRequirement.endSessionsOfMasterAdminsWithoutIt({
        exceptSessionId: SESSION_ID,
      }),
    ).rejects.toThrow("connection refused");
    expect(revokeOthers).not.toHaveBeenCalled();
  });
});

describe("made master admins while it is on: those it covers without a second step are signed out", () => {
  let findNewMasterAdmins: SpyInstance<typeof UserService.findBy>;
  let revokeAll: SpyInstance<
    typeof UserSessionService.revokeAllSessionsByUserId
  >;

  beforeEach(() => {
    findNewMasterAdmins = jest
      .spyOn(UserService, "findBy")
      .mockResolvedValue([accountRow(MASTER_ADMIN_ID)] as never);
    revokeAll = jest
      .spyOn(UserSessionService, "revokeAllSessionsByUserId")
      .mockResolvedValue(undefined as never);
  });

  test("every session of each is ended, asked of the accounts just made master admins alone", async () => {
    switchIs(true);

    await MasterAdminTwoFactorRequirement.endSessionsOfNewMasterAdminsWithoutIt(
      [MASTER_ADMIN_ID, OTHER_MASTER_ADMIN_ID],
    );

    const asked: Record<string, unknown> = (
      findNewMasterAdmins.mock.calls[0]![0] as unknown as {
        query: Record<string, unknown>;
      }
    ).query;

    expect(asked["_id"]).toBeDefined();
    expect(asked["isMasterAdmin"]).toBe(true);
    expect(asked["enableTwoFactorAuth"]).toBe(false);
    expect(asked["isPasswordGenerated"]).toBe(false);

    expect(revokeAll).toHaveBeenCalledTimes(1);
    expect(revokeAll.mock.calls[0]![0].toString()).toBe(
      MASTER_ADMIN_ID.toString(),
    );
    expect(revokeAll.mock.calls[0]![1]).toEqual({
      cause: SessionEndCause.TwoFactorRequired,
    });
  });

  test("while it is off, nobody is signed out, and no account is read", async () => {
    switchIs(false);

    await MasterAdminTwoFactorRequirement.endSessionsOfNewMasterAdminsWithoutIt(
      [MASTER_ADMIN_ID],
    );

    expect(findNewMasterAdmins).not.toHaveBeenCalled();
    expect(revokeAll).not.toHaveBeenCalled();
  });

  test("nobody made one: nothing is read", async () => {
    switchIs(true);

    await MasterAdminTwoFactorRequirement.endSessionsOfNewMasterAdminsWithoutIt(
      [],
    );

    expect(switchRead).not.toHaveBeenCalled();
    expect(findNewMasterAdmins).not.toHaveBeenCalled();
  });

  test("a switch that cannot be read is thrown to the write, which logs it", async () => {
    switchIs(new Error("connection refused"));

    await expect(
      MasterAdminTwoFactorRequirement.endSessionsOfNewMasterAdminsWithoutIt([
        MASTER_ADMIN_ID,
      ]),
    ).rejects.toThrow("connection refused");
    expect(revokeAll).not.toHaveBeenCalled();
  });
});
