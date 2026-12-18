import DatabaseConfig from "../../../Server/DatabaseConfig";
import UserService from "../../../Server/Services/UserService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import EmailChangeConfirmation from "../../../Server/Utils/EmailChange/EmailChangeConfirmation";
import EmailAddressChangedNotice from "../../../Server/Utils/EmailChange/EmailAddressChangedNotice";
import User from "../../../Models/DatabaseModels/User";
import {
  BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE,
  DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
} from "../../../Types/Accounts/SignInMessages";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Email from "../../../Types/Email";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import { setTestBillingEnabled } from "../Enterprise/TestBillingFlag";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { stubRowsCallerMayWriteLikeFindBy } from "../TestingUtils/RowsCallerMayWrite";
import { confirmEverySession } from "../TestingUtils/ReauthenticationConfirmed";

jest.mock("../../../Server/EnvironmentConfig", () => {
  const flag: typeof import("../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../Enterprise/TestBillingFlag",
    ) as typeof import("../Enterprise/TestBillingFlag");

  return flag.withLiveBillingFlag(
    jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

/*
 * ONEUPTIME CLOUD KEEPS NO ACCOUNT AT A DISPOSABLE EMAIL SERVICE.
 *
 * No account signs up with an address at a disposable email service on
 * OneUptime Cloud (Server/Utils/DisposableEmailDomain), so none is moved to
 * one either: UserService.onBeforeUpdate refuses a new `email` there, before
 * it holds the change for the new address to confirm (#9821) or asks
 * anything of the account. OneUptime's own writes - a confirmed change,
 * single sign-on, SCIM - are root, and are not asked. A self-hosted server
 * is left as it was.
 */

const USER_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");

const OLD_EMAIL: string = "river@old-mailbox.example.com";
const FREE_EMAIL: string = "river@new-mailbox.example.com";
const DISPOSABLE_EMAIL: string = "p68349861beo8vx@euploading.com";

interface UserServiceInternals {
  onBeforeUpdate: (updateBy: UpdateBy<User>) => Promise<OnUpdate<User>>;
}

function userService(): UserServiceInternals {
  return UserService as unknown as UserServiceInternals;
}

function ownRow(email: string = OLD_EMAIL): User {
  const user: User = new User();
  user.id = USER_ID;
  user._id = USER_ID.toString();
  user.email = new Email(email);
  return user;
}

function signedInProps(): DatabaseCommonInteractionProps {
  return {
    userId: USER_ID,
    requestOrigin: {
      ipAddress: "203.0.113.7",
    } as DatabaseCommonInteractionProps["requestOrigin"],
  };
}

function update(
  patch: Record<string, unknown>,
  props: DatabaseCommonInteractionProps = signedInProps(),
): UpdateBy<User> {
  return {
    query: { _id: USER_ID.toString() } as unknown as UpdateBy<User>["query"],
    data: patch as unknown as UpdateBy<User>["data"],
    props: props,
    limit: 1,
    skip: 0,
  };
}

async function refusalOf(updateBy: UpdateBy<User>): Promise<unknown> {
  try {
    await userService().onBeforeUpdate(updateBy);
  } catch (error) {
    return error;
  }

  return null;
}

type Stubs = {
  findBy: jest.SpyInstance;
  assertMayAsk: jest.SpyInstance;
  sendForPendingChange: jest.SpyInstance;
};

let stubs: Stubs;

beforeEach(() => {
  setTestBillingEnabled(true);

  // Every session here has confirmed it's its person's (#10155).
  confirmEverySession();

  const findBy: jest.SpyInstance = jest
    .spyOn(UserService, "findBy")
    .mockResolvedValue([ownRow()] as never);

  stubRowsCallerMayWriteLikeFindBy(UserService, findBy);

  jest.spyOn(UserService, "findOneBy").mockResolvedValue(null as never);
  jest
    .spyOn(UserService, "updateOneById")
    .mockResolvedValue(undefined as never);
  jest.spyOn(UserService, "updateOneBy").mockResolvedValue(1 as never);
  jest.spyOn(EmailChangeConfirmation, "canSendEmail").mockResolvedValue(true);
  jest.spyOn(EmailAddressChangedNotice, "send").mockResolvedValue(true);
  jest.spyOn(TeamMemberService, "findBy").mockResolvedValue([] as never);

  // No domain is blocked on Settings > Authentication, unless a test says.
  jest.spyOn(DatabaseConfig, "getBlockedEmailDomains").mockResolvedValue("");

  stubs = {
    findBy: findBy,
    assertMayAsk: jest
      .spyOn(EmailChangeConfirmation, "assertMayAsk")
      .mockResolvedValue(undefined),
    sendForPendingChange: jest
      .spyOn(EmailChangeConfirmation, "sendForPendingChange")
      .mockResolvedValue(undefined),
  };
});

afterEach(() => {
  jest.restoreAllMocks();
  setTestBillingEnabled(false);
});

describe("on OneUptime Cloud", () => {
  test("a person's own new address at a disposable email service is refused, before anything is asked or held (the regression)", async () => {
    const updateBy: UpdateBy<User> = update({
      email: new Email(DISPOSABLE_EMAIL),
    });

    const refusal: unknown = await refusalOf(updateBy);

    expect(refusal).toBeInstanceOf(BadDataException);
    expect((refusal as BadDataException).message).toBe(
      DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
    );
    expect(stubs.findBy).not.toHaveBeenCalled();
    expect(stubs.assertMayAsk).not.toHaveBeenCalled();
    expect(stubs.sendForPendingChange).not.toHaveBeenCalled();

    const data: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;

    expect(data["newUnverifiedTemporaryEmail"]).toBeUndefined();
  });

  test("a subdomain of one, in any case, is refused too", async () => {
    const refusal: unknown = await refusalOf(
      update({ email: new Email("River@Mail.Guerrillamail.COM") }),
    );

    expect((refusal as BadDataException).message).toBe(
      DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
    );
  });

  test("a master admin's write is refused too: only OneUptime's own writes are not asked", async () => {
    const refusal: unknown = await refusalOf(
      update(
        { email: new Email(DISPOSABLE_EMAIL) },
        { userId: USER_ID, isMasterAdmin: true },
      ),
    );

    expect((refusal as BadDataException).message).toBe(
      DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
    );
  });

  test("OneUptime's own write - a confirmed change, single sign-on, SCIM - is not asked", async () => {
    const updateBy: UpdateBy<User> = update(
      { email: new Email(DISPOSABLE_EMAIL) },
      { isRoot: true },
    );

    expect(await refusalOf(updateBy)).toBeNull();
    expect(String(updateBy.data.email)).toBe(DISPOSABLE_EMAIL);
  });

  test("any other new address is held for its link, as before", async () => {
    const updateBy: UpdateBy<User> = update({ email: new Email(FREE_EMAIL) });

    expect(await refusalOf(updateBy)).toBeNull();

    const data: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;

    expect(data["email"]).toBeUndefined();
    expect(String(data["newUnverifiedTemporaryEmail"])).toBe(FREE_EMAIL);
  });

  test("an update that changes no address is not asked", async () => {
    const updateBy: UpdateBy<User> = update({ timezone: "Europe/Berlin" });

    expect(await refusalOf(updateBy)).toBeNull();
  });
});

describe("on a self-hosted server", () => {
  test("an address at a disposable email service is held for its link as any other", async () => {
    setTestBillingEnabled(false);

    const updateBy: UpdateBy<User> = update({
      email: new Email(DISPOSABLE_EMAIL),
    });

    expect(await refusalOf(updateBy)).toBeNull();

    const data: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;

    expect(String(data["newUnverifiedTemporaryEmail"])).toBe(DISPOSABLE_EMAIL);
  });
});

/*
 * NO SERVER KEEPS AN ACCOUNT AT A DOMAIN ITS MASTER ADMIN BLOCKED.
 *
 * Settings > Authentication's blocked email domains
 * (Server/Utils/EmailDomainBlocklist) make no account, so none is moved to
 * one either: on OneUptime Cloud and a self-hosted server alike.
 */
describe("at a domain the master admin blocked", () => {
  test.each([
    { billingEnabled: true, server: "OneUptime Cloud" },
    { billingEnabled: false, server: "self-hosted" },
  ])(
    "a person's own new address there is refused, before anything is asked or held ($server)",
    async ({ billingEnabled }: { billingEnabled: boolean }) => {
      setTestBillingEnabled(billingEnabled);
      jest
        .spyOn(DatabaseConfig, "getBlockedEmailDomains")
        .mockResolvedValue("junk-inbox.test\nblocked-mail.test");

      const updateBy: UpdateBy<User> = update({
        email: new Email("river@mail.blocked-mail.test"),
      });

      const refusal: unknown = await refusalOf(updateBy);

      expect(refusal).toBeInstanceOf(BadDataException);
      expect((refusal as BadDataException).message).toBe(
        BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE,
      );
      expect(stubs.assertMayAsk).not.toHaveBeenCalled();
      expect(stubs.sendForPendingChange).not.toHaveBeenCalled();
    },
  );

  test("OneUptime's own write is not asked", async () => {
    jest
      .spyOn(DatabaseConfig, "getBlockedEmailDomains")
      .mockResolvedValue("blocked-mail.test");

    const updateBy: UpdateBy<User> = update(
      { email: new Email("river@blocked-mail.test") },
      { isRoot: true },
    );

    expect(await refusalOf(updateBy)).toBeNull();
  });
});
