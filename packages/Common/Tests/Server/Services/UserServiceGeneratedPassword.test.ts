import DatabaseConfig from "../../../Server/DatabaseConfig";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import MailService from "../../../Server/Services/MailService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import UserService from "../../../Server/Services/UserService";
import UserSessionService from "../../../Server/Services/UserSessionService";
import UserTotpAuthService from "../../../Server/Services/UserTotpAuthService";
import UserTwoFactorBackupCodeService from "../../../Server/Services/UserTwoFactorBackupCodeService";
import UserWebAuthnService from "../../../Server/Services/UserWebAuthnService";
import Reauthentication from "../../../Server/Utils/Reauthentication/Reauthentication";
import TwoFactorWrongCodes from "../../../Server/Utils/TwoFactorWrongCodes";
import logger from "../../../Server/Utils/Logger";
import User from "../../../Models/DatabaseModels/User";
import Hostname from "../../../Types/API/Hostname";
import Protocol from "../../../Types/API/Protocol";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Email from "../../../Types/Email";
import HashedString from "../../../Types/HashedString";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import Timezone from "../../../Types/Timezone";
import { ReauthenticationMethods } from "../../../Types/Accounts/Reauthentication";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";
import { confirmEverySession } from "../TestingUtils/ReauthenticationConfirmed";

/*
 * Whether a person's sign-in is managed by single sign-on (#9688) has a
 * suite of its own: here it lets everyone through.
 */
jest.mock("../../../Server/Utils/SsoManagedSignIn");

/*
 * ---------------------------------------------------------------------------
 * GENERATED PASSWORDS (#10528): MARKED AT PROVIDER/SCIM CREATION, CLEARED BY
 * EVERY PASSWORD WRITE.
 *
 * Every account OneUptime creates via Google, Microsoft, SAML/OIDC SSO,
 * Vercel or SCIM calls `UserService.createByEmail({ generateRandomPassword:
 * true })`. The random password marks the account as claimed (so sign-up
 * cannot claim it as an invitation), and `isPasswordGenerated = true` marks
 * that nobody was ever given it:
 *
 *   - `createByEmail({ generateRandomPassword: true })` marks
 *     `isPasswordGenerated = true`; `createByEmail` without it leaves it unset;
 *   - `createUserOnSignup` always forces `isPasswordGenerated = false`;
 *   - EVERY password write clears `isPasswordGenerated = false` in the same
 *     UPDATE: the profile page, a reset link, a master admin's Set Password,
 *     a master admin's API write, claiming an invitation, clearing sign-in
 *     settings (`password: null`), a root `ignoreHooks: true` write, and a
 *     hook-free `*WithoutHooks` write;
 *   - non-password updates leave `isPasswordGenerated` untouched;
 *   - a non-root caller cannot write `isPasswordGenerated` directly;
 *   - end to end with `Reauthentication.getMethods`: a generated-password
 *     account confirms with `signInAgain: true`, and once a reset link writes
 *     a password it confirms with `password: true`.
 * ---------------------------------------------------------------------------
 */

const USER_ID: ObjectID = new ObjectID("10528000-0000-4000-8000-0000000000a1");
const NEW_PASSWORD: string = "a brand new user chosen passphrase";

type AccountRow = Record<string, unknown>;

let accounts: Array<AccountRow>;
let repositoryUpdate: jest.Mock;
let managerQuery: jest.Mock;

function accountOf(id: ObjectID): AccountRow {
  return accounts.find((account: AccountRow): boolean => {
    return account["_id"] === id.toString();
  })!;
}

function holds(term: unknown, value: unknown): boolean {
  if (term instanceof FindOperator) {
    return Object.values(term.objectLiteralParameters || {})
      .flat()
      .map(String)
      .includes(String(value));
  }

  return String(term) === String(value);
}

function read(findBy: unknown): Array<User> {
  const options: {
    query: Record<string, unknown>;
    select: Record<string, unknown>;
  } = findBy as {
    query: Record<string, unknown>;
    select: Record<string, unknown>;
  };

  return accounts
    .filter((account: AccountRow): boolean => {
      return Object.keys(options.query).every((column: string): boolean => {
        return holds(options.query[column], account[column]);
      });
    })
    .map((account: AccountRow): User => {
      const user: User = new User();

      for (const column of Object.keys(options.select)) {
        if (options.select[column] && account[column] !== undefined) {
          (user as unknown as Record<string, unknown>)[column] =
            account[column];
        }
      }

      return user;
    });
}

function writes(): Array<{
  criteria: Record<string, unknown>;
  values: Record<string, unknown>;
}> {
  return repositoryUpdate.mock.calls.map((call: Array<unknown>) => {
    return {
      criteria: call[0] as Record<string, unknown>,
      values: call[1] as Record<string, unknown>,
    };
  });
}

beforeEach(() => {
  confirmEverySession();

  accounts = [
    {
      _id: USER_ID.toString(),
      email: new Email("sso-owner@example.com"),
      name: new Name("River Song"),
      password: new HashedString("generated-password-hash", true),
      passwordSalt: "generated-salt",
      isPasswordGenerated: true,
      isEmailVerified: true,
      enableTwoFactorAuth: false,
      timezone: null,
    },
  ];

  jest
    .spyOn(UserService as unknown as { _findBy: () => unknown }, "_findBy")
    .mockImplementation((async (findBy: unknown): Promise<Array<User>> => {
      return read(findBy);
    }) as never);

  repositoryUpdate = jest.fn(
    async (
      criteria: Record<string, unknown>,
      values: Record<string, unknown>,
    ): Promise<{ affected: number }> => {
      const account: AccountRow | undefined = accounts.find(
        (candidate: AccountRow): boolean => {
          return candidate["_id"] === String(criteria["_id"]);
        },
      );

      if (!account) {
        return { affected: 0 };
      }

      Object.assign(account, values);
      return { affected: 1 };
    },
  ) as unknown as jest.Mock;

  managerQuery = jest.fn(async (): Promise<Array<unknown>> => {
    return [{ _id: USER_ID.toString() }];
  }) as unknown as jest.Mock;

  jest.spyOn(UserService, "getRepository").mockReturnValue({
    update: repositoryUpdate,
    metadata: {
      tableName: "User",
      primaryColumns: [{ databaseName: "_id" }],
      updateDateColumn: { databaseName: "updatedAt" },
      findColumnWithPropertyName: (propertyName: string) => {
        const allowed: ReadonlyArray<string> = [
          "_id",
          "password",
          "passwordSalt",
          "isPasswordGenerated",
          "lastActive",
        ];

        return allowed.includes(propertyName)
          ? { databaseName: propertyName }
          : undefined;
      },
    },
    manager: {
      query: managerQuery,
      connection: {
        driver: {
          preparePersistentValue: (value: unknown): unknown => {
            return value;
          },
        },
      },
    },
  } as never);

  jest
    .spyOn(UserSessionService, "revokeAllSessionsByUserId")
    .mockResolvedValue(undefined);
  jest.spyOn(TwoFactorWrongCodes, "forget").mockResolvedValue(undefined);
  jest
    .spyOn(DatabaseConfig, "getHost")
    .mockResolvedValue(new Hostname("oneuptime.example.com"));
  jest
    .spyOn(DatabaseConfig, "getHttpProtocol")
    .mockResolvedValue(Protocol.HTTPS);
  jest.spyOn(MailService, "sendMail").mockResolvedValue(undefined as never);
  jest.spyOn(logger, "info").mockImplementation((): void => {});
  jest.spyOn(TeamMemberService, "findBy").mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function newPassword(): HashedString {
  return new HashedString(NEW_PASSWORD);
}

describe("UserService.createByEmail marks generated passwords (#10528)", () => {
  test("sets isPasswordGenerated = true when generateRandomPassword is true", async () => {
    const createSpy: jest.SpyInstance = jest
      .spyOn(UserService, "create")
      .mockImplementation(async (input: { data: User }): Promise<User> => {
        return input.data;
      });

    const created: User = await UserService.createByEmail({
      email: new Email("google-user@example.com"),
      name: new Name("Google User"),
      isEmailVerified: true,
      generateRandomPassword: true,
      props: { isRoot: true },
    });

    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(created.password).toBeInstanceOf(HashedString);
    expect(created.isPasswordGenerated).toBe(true);
  });

  test("does not mark isPasswordGenerated when generateRandomPassword is false or omitted (invitations)", async () => {
    const createSpy: jest.SpyInstance = jest
      .spyOn(UserService, "create")
      .mockImplementation(async (input: { data: User }): Promise<User> => {
        return input.data;
      });

    const invited: User = await UserService.createByEmail({
      email: new Email("invited@example.com"),
      name: new Name("Invited User"),
      props: { isRoot: true },
    });

    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(invited.password).toBeUndefined();
    expect(invited.isPasswordGenerated).toBeUndefined();
  });

  test("createUserOnSignup always forces isPasswordGenerated = false even if smuggled", async () => {
    jest.spyOn(Semaphore, "lock").mockResolvedValue({} as SemaphoreMutex);
    jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);
    const createSpy: jest.SpyInstance = jest
      .spyOn(UserService, "create")
      .mockImplementation(async (input: { data: User }): Promise<User> => {
        return input.data;
      });
    jest.spyOn(UserService, "countBy").mockResolvedValue(new PositiveNumber(1));

    const user: User = new User();
    user.email = new Email("signup@example.com");
    user.password = new HashedString(NEW_PASSWORD);
    user.isPasswordGenerated = true;

    const created: User = await UserService.createUserOnSignup({
      user: user,
      props: { isRoot: true },
    });

    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(created.isPasswordGenerated).toBe(false);
  });
});

describe("every password write clears isPasswordGenerated = false (#10528)", () => {
  const WAYS_A_PASSWORD_IS_WRITTEN: Array<[string, () => Promise<unknown>]> = [
    [
      "the profile page, as the signed-in owner",
      (): Promise<unknown> => {
        return UserService.updateOneById({
          id: USER_ID,
          data: { password: newPassword() },
          props: { userId: USER_ID },
        });
      },
    ],
    [
      "a reset link, writing as root",
      (): Promise<unknown> => {
        return UserService.updateOneById({
          id: USER_ID,
          data: {
            password: newPassword(),
            resetPasswordToken: null!,
            resetPasswordExpires: null!,
            isEmailVerified: true,
          },
          props: { isRoot: true },
        });
      },
    ],
    [
      "a master admin's Set Password",
      (): Promise<unknown> => {
        return UserService.setPassword({
          userId: USER_ID,
          password: NEW_PASSWORD,
        });
      },
    ],
    [
      "a master admin writing through the API",
      (): Promise<unknown> => {
        return UserService.updateOneById({
          id: USER_ID,
          data: { password: newPassword() },
          props: { isMasterAdmin: true },
        });
      },
    ],
    [
      "claiming an account via updateOneByIdAndFetch",
      (): Promise<unknown> => {
        return UserService.updateOneByIdAndFetch({
          id: USER_ID,
          data: {
            password: newPassword(),
            isEmailVerified: true,
          },
          select: { _id: true, email: true },
          props: { isRoot: true },
        });
      },
    ],
    [
      "a root write with ignoreHooks: true",
      (): Promise<unknown> => {
        return UserService.updateOneById({
          id: USER_ID,
          data: { password: newPassword() },
          props: { isRoot: true, ignoreHooks: true },
        });
      },
    ],
    [
      "clearing the password to null (LocalSignInClearing)",
      (): Promise<unknown> => {
        return UserService.updateOneById({
          id: USER_ID,
          data: {
            password: null!,
            passwordSalt: null!,
          },
          props: { isRoot: true },
        });
      },
    ],
  ];

  test.each(WAYS_A_PASSWORD_IS_WRITTEN)(
    "%s clears isPasswordGenerated in the same UPDATE",
    async (_label: string, write: () => Promise<unknown>) => {
      expect(accountOf(USER_ID)["isPasswordGenerated"]).toBe(true);

      await write();

      expect(accountOf(USER_ID)["isPasswordGenerated"]).toBe(false);
      expect(writes()).toHaveLength(1);
      expect(writes()[0]!.values["isPasswordGenerated"]).toBe(false);
    },
  );

  test("hook-free updateColumnsByIdWithoutHooks writing password also clears isPasswordGenerated", async () => {
    await UserService.updateColumnsByIdWithoutHooks({
      id: USER_ID,
      data: {
        password: "hashed-value" as unknown as HashedString,
        passwordSalt: "fresh-salt",
      },
    });

    expect(managerQuery).toHaveBeenCalledTimes(1);
    const [sql, params]: [string, Array<unknown>] = managerQuery.mock
      .calls[0] as [string, Array<unknown>];
    expect(sql).toContain('"isPasswordGenerated" = $');
    expect(params).toContain(false);
  });

  test("hook-free compareAndSetColumnsByIdWithoutHooks writing password also clears isPasswordGenerated", async () => {
    await UserService.compareAndSetColumnsByIdWithoutHooks({
      id: USER_ID,
      data: {
        password: "hashed-value" as unknown as HashedString,
      },
      expectedData: {
        password: "old-hash" as unknown as HashedString,
      },
    });

    expect(managerQuery).toHaveBeenCalledTimes(1);
    const [sql, params]: [string, Array<unknown>] = managerQuery.mock
      .calls[0] as [string, Array<unknown>];
    expect(sql).toContain('"isPasswordGenerated" = $');
    expect(params).toContain(false);
  });

  test("a non-password update leaves isPasswordGenerated untouched", async () => {
    await UserService.updateOneById({
      id: USER_ID,
      data: { timezone: Timezone.EuropeLondon },
      props: { userId: USER_ID },
    });

    expect(accountOf(USER_ID)["isPasswordGenerated"]).toBe(true);
    expect(writes()).toHaveLength(1);
    expect(writes()[0]!.values).not.toHaveProperty("isPasswordGenerated");
  });

  test("a non-password hook-free write (lastActive) does not touch isPasswordGenerated", async () => {
    await UserService.updateColumnsByIdWithoutHooks({
      id: USER_ID,
      data: { lastActive: new Date() },
      skipUpdateDateColumn: true,
    });

    expect(managerQuery).toHaveBeenCalledTimes(1);
    const [sql]: [string] = managerQuery.mock.calls[0] as [string];
    expect(sql).not.toContain('"isPasswordGenerated"');
  });

  test("a non-root caller cannot write isPasswordGenerated directly", async () => {
    const callerProps: DatabaseCommonInteractionProps = { userId: USER_ID };

    await expect(
      UserService.updateOneById({
        id: USER_ID,
        data: { isPasswordGenerated: false },
        props: callerProps,
      }),
    ).rejects.toThrow("User is not allowed to update on isPasswordGenerated");

    await expect(
      UserService.updateOneById({
        id: USER_ID,
        data: { password: newPassword(), isPasswordGenerated: true },
        props: callerProps,
      }),
    ).rejects.toThrow("User is not allowed to update on isPasswordGenerated");

    expect(writes()).toHaveLength(0);
    expect(accountOf(USER_ID)["isPasswordGenerated"]).toBe(true);
  });
});

describe("Reauthentication.getMethods before and after a reset link sets a password (#10528)", () => {
  test("generated password offers Sign In Again; after a reset link writes a password it asks for the password", async () => {
    jest.spyOn(UserTotpAuthService, "findBy").mockResolvedValue([]);
    jest.spyOn(UserWebAuthnService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(UserTwoFactorBackupCodeService, "countUnusedForUser")
      .mockResolvedValue(0);

    // Before: SSO/Google/SCIM-created account with generated password.
    const before: ReauthenticationMethods =
      await Reauthentication.getMethods(USER_ID);
    expect(before).toEqual({
      password: false,
      secondStep: null,
      passkey: false,
      signInAgain: true,
    });

    // Reset link sets a real password (as POST /identity/reset-password does).
    await UserService.updateOneById({
      id: USER_ID,
      data: {
        password: newPassword(),
        resetPasswordToken: null!,
        resetPasswordExpires: null!,
        isEmailVerified: true,
      },
      props: { isRoot: true },
    });

    expect(accountOf(USER_ID)["isPasswordGenerated"]).toBe(false);

    // After: account now confirms with its user-chosen password.
    const after: ReauthenticationMethods =
      await Reauthentication.getMethods(USER_ID);
    expect(after).toEqual({
      password: true,
      secondStep: null,
      passkey: false,
      signInAgain: false,
    });
  });
});
