import crypto from "crypto";
import DatabaseConfig from "../../../Server/DatabaseConfig";
import { EncryptionSecret } from "../../../Server/EnvironmentConfig";
import MailService from "../../../Server/Services/MailService";
import UserService from "../../../Server/Services/UserService";
import UserSessionService from "../../../Server/Services/UserSessionService";
import UserTotpAuthService from "../../../Server/Services/UserTotpAuthService";
import UserWebAuthnService from "../../../Server/Services/UserWebAuthnService";
import UserTwoFactorBackupCodeService from "../../../Server/Services/UserTwoFactorBackupCodeService";
import logger from "../../../Server/Utils/Logger";
import ServerSendingStatus from "../../../Server/Utils/ServerSending/ServerSendingStatus";
import SsoManagedSignIn from "../../../Server/Utils/SsoManagedSignIn";
import { SsoManagedBy } from "../../../Types/SSO/SsoManagedSignIn";
import User from "../../../Models/DatabaseModels/User";
import Hostname from "../../../Types/API/Hostname";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import Protocol from "../../../Types/API/Protocol";
import OneUptimeDate from "../../../Types/Date";
import Email from "../../../Types/Email";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import HashedString from "../../../Types/HashedString";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import UserAuthenticationStatus from "../../../Types/UserAuthenticationStatus";
import {
  PASSWORD_RESET_LINK_CANNOT_BE_EMAILED_MESSAGE,
  SET_PASSWORD_LINK_CANNOT_BE_EMAILED_MESSAGE,
  SET_PASSWORD_LINK_EXPIRY_DAYS,
  SET_PASSWORD_LINK_HAS_PASSWORD_MESSAGE,
} from "../../../Types/Accounts/SetPasswordLink";
import TwoFactorAuthStatus from "../../../Types/TwoFactorAuthStatus";
import { getJestSpyOn } from "../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * UserService.getAuthenticationStatus / setPassword / sendPasswordResetLink --
 * the three methods behind Admin Dashboard > Users > (a user) > Authentication.
 *
 * These are the only place in the product where one human changes another
 * human's credentials, so every invariant they carry is a security property
 * rather than a nicety, and each one of them can break WITHOUT the page looking
 * any different:
 *
 *  - the status page reads `enableTwoFactorAuth`. `User` also has a
 *    `twoFactorAuthEnabled` column left over from the initial migration that
 *    nothing writes. Reading the wrong one renders "Two-factor auth: disabled"
 *    for a user who has it very much enabled -- the page still renders, the
 *    operator is just told the opposite of the truth.
 *  - setPassword hands the write path an UNHASHED HashedString on purpose.
 *    "Helpfully" pre-hashing it would store a digest that does not agree with
 *    the per-user salt the write path mints, and nothing fails until the user
 *    tries to log in.
 *  - sendPasswordResetLink stores only a SHA-256 of the token. Storing the
 *    token itself would still produce a working link, so no test that merely
 *    follows the link would notice; the difference only shows up in what a
 *    leaked database row is worth.
 *
 * Everything below stubs at this service's own boundary -- `findOneBy` and
 * `updateOneById` on the UserService singleton, plus MailService and
 * DatabaseConfig -- so the assertions are about what these three methods ASK
 * for, which is exactly where the bugs above would live. No database is
 * involved.
 * ---------------------------------------------------------------------------
 */

// The values the mocked DatabaseConfig reports, so the expected link is exact.
const TEST_HOSTNAME: string = "oneuptime.example.com";
const EXPECTED_ORIGIN: string = `http://${TEST_HOSTNAME}`;

type BuildUserFunction = (data: {
  id: ObjectID;
  email?: string | undefined;
  password?: HashedString | undefined;
  isPasswordGenerated?: boolean | undefined;
  isEmailVerified?: boolean | undefined;
  enableTwoFactorAuth?: boolean | undefined;
  twoFactorAuthEnabled?: boolean | undefined;
  resetPasswordToken?: string | undefined;
  resetPasswordExpires?: Date | undefined;
  isMasterAdmin?: boolean | undefined;
}) => User;

const buildUser: BuildUserFunction = (data: {
  id: ObjectID;
  email?: string | undefined;
  password?: HashedString | undefined;
  isPasswordGenerated?: boolean | undefined;
  isEmailVerified?: boolean | undefined;
  enableTwoFactorAuth?: boolean | undefined;
  twoFactorAuthEnabled?: boolean | undefined;
  resetPasswordToken?: string | undefined;
  resetPasswordExpires?: Date | undefined;
  isMasterAdmin?: boolean | undefined;
}): User => {
  const user: User = new User();
  user.id = data.id;

  if (data.email !== undefined) {
    user.email = new Email(data.email);
  }

  /*
   * Assigned only when supplied, so an omitted field leaves the column
   * genuinely absent -- the same shape a `select` that did not ask for it
   * produces -- rather than explicitly undefined.
   */
  if (data.password !== undefined) {
    user.password = data.password;
  }

  if (data.isPasswordGenerated !== undefined) {
    user.isPasswordGenerated = data.isPasswordGenerated;
  }

  if (data.isEmailVerified !== undefined) {
    user.isEmailVerified = data.isEmailVerified;
  }

  if (data.enableTwoFactorAuth !== undefined) {
    user.enableTwoFactorAuth = data.enableTwoFactorAuth;
  }

  if (data.twoFactorAuthEnabled !== undefined) {
    user.twoFactorAuthEnabled = data.twoFactorAuthEnabled;
  }

  if (data.resetPasswordToken !== undefined) {
    user.resetPasswordToken = data.resetPasswordToken;
  }

  if (data.resetPasswordExpires !== undefined) {
    user.resetPasswordExpires = data.resetPasswordExpires;
  }

  if (data.isMasterAdmin !== undefined) {
    user.isMasterAdmin = data.isMasterAdmin;
  }

  return user;
};

describe("UserService -- master-admin authentication management", () => {
  let userId: ObjectID;
  let findOneBySpy: any;
  let updateOneByIdSpy: any;
  let sendMailSpy: any;
  let revokeSessionsSpy: any;
  let totpCountSpy: any;
  let webAuthnCountSpy: any;
  let emailKnownNotSetUpSpy: any;
  let getStateForSpy: any;

  beforeEach(() => {
    jest.restoreAllMocks();

    userId = ObjectID.generate();

    findOneBySpy = getJestSpyOn(UserService, "findOneBy").mockImplementation(
      async (): Promise<User | null> => {
        return null;
      },
    );

    updateOneByIdSpy = getJestSpyOn(
      UserService,
      "updateOneById",
    ).mockImplementation(async (): Promise<void> => {
      return undefined;
    });

    sendMailSpy = getJestSpyOn(MailService, "sendMail").mockImplementation(
      async (): Promise<any> => {
        return {};
      },
    );

    /*
     * Revocation belongs to the update hook, not to setPassword. It is stubbed
     * here purely so the "was it called?" assertion cannot accidentally reach a
     * real session table.
     */
    revokeSessionsSpy = getJestSpyOn(
      UserSessionService,
      "revokeAllSessionsByUserId",
    ).mockImplementation(async (): Promise<void> => {
      return undefined;
    });

    /*
     * getAuthenticationStatus counts this user's verified authenticators to
     * derive the tri-state `twoFactorAuthStatus`. Stubbed to zero by default so
     * every test that is not ABOUT two factor auth keeps describing a user with
     * nothing set up; the cases below that care override them.
     */
    totpCountSpy = getJestSpyOn(
      UserTotpAuthService,
      "countBy",
    ).mockImplementation(async (): Promise<PositiveNumber> => {
      return new PositiveNumber(0);
    });

    webAuthnCountSpy = getJestSpyOn(
      UserWebAuthnService,
      "countBy",
    ).mockImplementation(async (): Promise<PositiveNumber> => {
      return new PositiveNumber(0);
    });

    /*
     * getAuthenticationStatus also reads the user's remaining two factor
     * BACKUP codes, which is a third table and therefore a third stub. Without
     * it the real service reaches a repository that is not connected in this
     * suite, and every test here fails with "Database not connected" rather
     * than anything to do with what it was checking.
     *
     * Deliberately NOT folded into the two counts above -- backup codes are a
     * way back in to an account whose factor is unreachable, not a factor.
     * Common/Tests/Server/Services/UserTwoFactorBackupCodeAdminSurface.test.ts
     * is what pins that distinction; here it only has to be stubbed.
     */
    getJestSpyOn(
      UserTwoFactorBackupCodeService,
      "countUnusedForUser",
    ).mockImplementation(async (): Promise<number> => {
      return 0;
    });

    getJestSpyOn(DatabaseConfig, "getHost").mockImplementation(
      async (): Promise<Hostname> => {
        return new Hostname(TEST_HOSTNAME);
      },
    );

    getJestSpyOn(DatabaseConfig, "getHttpProtocol").mockImplementation(
      async (): Promise<Protocol> => {
        return Protocol.HTTP;
      },
    );

    // A server whose email is set up, unless a test says otherwise.
    emailKnownNotSetUpSpy = getJestSpyOn(
      ServerSendingStatus,
      "isEmailKnownNotSetUp",
    ).mockImplementation(async (): Promise<boolean> => {
      return false;
    });

    getJestSpyOn(logger, "info").mockImplementation((): void => {
      return undefined;
    });

    /*
     * The deliberate-failure cases below hand a rejection to the CaptureSpan
     * decorator, which records it. That is correct behaviour, and it is also a
     * stack trace on stderr for a test that passed -- silenced so a genuine
     * error in this suite's output is still worth reading.
     */
    getJestSpyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });

    /*
     * Whether SSO manages the person's sign-in (#9762, #9763), for the
     * page's warnings: not, unless a test says so. The rule itself is
     * pinned in Tests/Server/Utils/SsoManagedSignIn.
     */
    getStateForSpy = getJestSpyOn(
      SsoManagedSignIn,
      "getStateFor",
    ).mockResolvedValue({
      managedBy: null,
      managingProjects: [],
      otherProjects: [],
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  type ResolveUserFunction = (user: User | null) => void;

  // Makes the next (and every subsequent) findOneBy return this row.
  const resolveUser: ResolveUserFunction = (user: User | null): void => {
    findOneBySpy.mockImplementation(async (): Promise<User | null> => {
      return user;
    });
  };

  describe("getAuthenticationStatus", () => {
    test("throws NotFoundException when there is no such user", async () => {
      /*
       * Returning a status object full of `false` for a user id that does not
       * exist would render an ordinary-looking page describing nobody -- an
       * operator acting on a mistyped id has to be told, not shown defaults.
       */
      resolveUser(null);

      await expect(UserService.getAuthenticationStatus(userId)).rejects.toThrow(
        NotFoundException,
      );
    });

    test("hasPassword is true when the password column is set", async () => {
      /*
       * The column carries a scrypt digest read out of the row, so the flag has
       * to be derived from presence, not from any particular shape of value.
       */
      resolveUser(
        buildUser({
          id: userId,
          password: new HashedString("a-stored-scrypt-digest", true),
        }),
      );

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.hasPassword).toBe(true);
    });

    test("hasPassword is false for an SSO-only user with no password", async () => {
      /*
       * This is the fact the Authentication page exists to show: a user with no
       * password cannot be helped by "send them a reset link", they need one
       * set. Reporting true here would send the operator down the wrong path.
       */
      resolveUser(buildUser({ id: userId }));

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.hasPassword).toBe(false);
    });

    test("hasPassword is false when the stored password was randomly generated at provider sign-in or SCIM provisioning (#10528)", async () => {
      resolveUser(
        buildUser({
          id: userId,
          password: new HashedString("a-stored-scrypt-digest", true),
          isPasswordGenerated: true,
        }),
      );

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.hasPassword).toBe(false);
    });

    test("isEmailVerified mirrors the column", async () => {
      resolveUser(buildUser({ id: userId, isEmailVerified: true }));

      const verified: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);
      expect(verified.isEmailVerified).toBe(true);

      resolveUser(buildUser({ id: userId, isEmailVerified: false }));

      const unverified: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);
      expect(unverified.isEmailVerified).toBe(false);
    });

    test("reads enableTwoFactorAuth, not the vestigial twoFactorAuthEnabled column", async () => {
      /*
       * THE SUBTLE ONE. `User` declares BOTH `enableTwoFactorAuth` and
       * `twoFactorAuthEnabled`. Only `enableTwoFactorAuth` is the one login
       * consults and the one the rest of the product writes;
       * `twoFactorAuthEnabled` is a leftover that nothing maintains.
       *
       * This row is the disagreeing case: 2FA is genuinely ON, and the dead
       * column says off. Reading the dead column would compile, would render,
       * and would tell an operator "two-factor auth is disabled" about a user
       * who cannot get in without their authenticator -- which is exactly the
       * moment the operator is deciding whether to reset it.
       */
      resolveUser(
        buildUser({
          id: userId,
          enableTwoFactorAuth: true,
          twoFactorAuthEnabled: false,
        }),
      );

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.isTwoFactorAuthEnabled).toBe(true);
    });

    test("does not report 2FA on just because the vestigial column is set", async () => {
      /*
       * The mirror of the case above, so the test cannot pass by hard-coding
       * true: the dead column says on, the live one says off, and the answer
       * has to follow the live one.
       */
      resolveUser(
        buildUser({
          id: userId,
          enableTwoFactorAuth: false,
          twoFactorAuthEnabled: true,
        }),
      );

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.isTwoFactorAuthEnabled).toBe(false);
    });

    test("isMasterAdmin mirrors the account, and the SSO rule is asked about this account as it is", async () => {
      resolveUser(buildUser({ id: userId, isMasterAdmin: true }));

      const admin: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(admin.isMasterAdmin).toBe(true);
      expect(getStateForSpy).toHaveBeenCalledTimes(1);
      expect(getStateForSpy.mock.calls[0][0].userId.toString()).toBe(
        userId.toString(),
      );
      expect(getStateForSpy.mock.calls[0][0].isMasterAdmin).toBe(true);

      resolveUser(buildUser({ id: userId }));

      const person: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(person.isMasterAdmin).toBe(false);
      expect(getStateForSpy.mock.calls[1][0].isMasterAdmin).toBe(false);
    });

    test.each([
      [SsoManagedBy.Server, SsoManagedBy.Server],
      [SsoManagedBy.Projects, SsoManagedBy.Projects],
      [null, null],
    ])(
      "signInManagedBy says why SSO manages their sign-in (%s), for the page's warnings",
      async (managedBy: SsoManagedBy | null, expected: SsoManagedBy | null) => {
        getStateForSpy.mockResolvedValue({
          managedBy: managedBy,
          managingProjects: [],
          otherProjects: [],
        });
        resolveUser(buildUser({ id: userId }));

        const status: UserAuthenticationStatus =
          await UserService.getAuthenticationStatus(userId);

        expect(status.signInManagedBy).toBe(expected);
      },
    );

    test("a rule that cannot be read is logged, and the page is still shown: never an error over the whole status", async () => {
      getStateForSpy.mockRejectedValue(new Error("connection refused"));
      resolveUser(
        buildUser({
          id: userId,
          password: new HashedString("a-stored-scrypt-digest", true),
        }),
      );

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.signInManagedBy).toBeNull();
      expect(status.hasPassword).toBe(true);
      expect(logger.error).toHaveBeenCalled();
    });

    test("hasPendingPasswordResetLink is false when no token has ever been minted", async () => {
      resolveUser(buildUser({ id: userId }));

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.hasPendingPasswordResetLink).toBe(false);
    });

    test("hasPendingPasswordResetLink is false once the token has expired", async () => {
      /*
       * Nothing clears `resetPasswordToken` when it lapses -- the column keeps
       * the last token until something overwrites it. Treating "column is set"
       * as "link is pending" would therefore report a live link for every user
       * who ever requested one, and /reset-password would refuse it.
       */
      resolveUser(
        buildUser({
          id: userId,
          resetPasswordToken: "a-hashed-token",
          resetPasswordExpires: OneUptimeDate.getSomeHoursAgo(1),
        }),
      );

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.hasPendingPasswordResetLink).toBe(false);
    });

    test("hasPendingPasswordResetLink is false for a token with no expiry at all", async () => {
      /*
       * A token with a null expiry is not an eternal link -- /reset-password
       * requires an unexpired expiry to redeem it, so a row in this shape has
       * nothing redeemable on it.
       */
      resolveUser(
        buildUser({
          id: userId,
          resetPasswordToken: "a-hashed-token",
        }),
      );

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.hasPendingPasswordResetLink).toBe(false);
    });

    test("hasPendingPasswordResetLink is true for an unexpired token", async () => {
      resolveUser(
        buildUser({
          id: userId,
          resetPasswordToken: "a-hashed-token",
          resetPasswordExpires: OneUptimeDate.getSomeHoursAfter(1),
        }),
      );

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.hasPendingPasswordResetLink).toBe(true);
    });

    test("returns exactly the vetted fields -- never the password digest itself", async () => {
      /*
       * The whole reason this is a DTO rather than a selected row: the caller
       * is a master admin, whose props bypass column read permissions, so
       * handing the model back would put every user's password digest (and the
       * hash of their outstanding reset token) into a browser's network tab.
       *
       * Asserting the exact key set rather than "password is undefined" is
       * deliberate -- a future field added to the row would otherwise ride
       * along unnoticed.
       */
      const digest: string = "a-stored-scrypt-digest";

      resolveUser(
        buildUser({
          id: userId,
          password: new HashedString(digest, true),
          resetPasswordToken: "a-hashed-token",
          resetPasswordExpires: OneUptimeDate.getSomeHoursAfter(1),
        }),
      );

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(Object.keys(status).sort()).toEqual([
        "hasPassword",
        "hasPendingPasswordResetLink",
        "isEmailVerified",
        "isMasterAdmin",
        "isTwoFactorAuthEnabled",
        "signInManagedBy",
        "twoFactorAuthStatus",
        "unusedTwoFactorBackupCodeCount",
        "verifiedTwoFactorAuthMethodCount",
      ]);

      const serialized: string = JSON.stringify(status);
      expect(serialized).not.toContain(digest);
      expect(serialized).not.toContain("a-hashed-token");

      /*
       * Typed per field rather than "everything is a boolean". Two of these
       * deliberately are not, and the point of the check is unchanged: nothing
       * structured (a row, a model, a nested object) may ride along, because
       * anything that did would carry columns nobody vetted.
       */
      expect(typeof status.hasPassword).toBe("boolean");
      expect(typeof status.isEmailVerified).toBe("boolean");
      expect(typeof status.isTwoFactorAuthEnabled).toBe("boolean");
      expect(typeof status.hasPendingPasswordResetLink).toBe("boolean");
      expect(typeof status.twoFactorAuthStatus).toBe("string");
      expect(typeof status.verifiedTwoFactorAuthMethodCount).toBe("number");
      expect(typeof status.unusedTwoFactorBackupCodeCount).toBe("number");
      expect(typeof status.isMasterAdmin).toBe("boolean");
      // Why SSO manages their sign-in, a word - or null.
      expect(
        status.signInManagedBy === null ||
          typeof status.signInManagedBy === "string",
      ).toBe(true);
    });

    test("selects exactly the columns the row-derived fields come from", async () => {
      /*
       * Pinned literally because both halves matter. Dropping a column here
       * turns its boolean permanently false rather than raising anything --
       * losing `enableTwoFactorAuth` would silently report 2FA off for
       * everyone. Adding one widens what a root read pulls out of the row for
       * no reason.
       */
      resolveUser(buildUser({ id: userId }));

      await UserService.getAuthenticationStatus(userId);

      const call: any = findOneBySpy.mock.calls[0][0];

      expect(call.select).toEqual({
        _id: true,
        password: true,
        isPasswordGenerated: true,
        isEmailVerified: true,
        enableTwoFactorAuth: true,
        resetPasswordToken: true,
        resetPasswordExpires: true,
        // Whether SSO manages their sign-in is never asked of a master admin.
        isMasterAdmin: true,
      });

      expect(call.query).toEqual({ _id: userId });
      expect(call.props).toEqual({ isRoot: true });
    });

    /*
     * ---------------------------------------------------------------------
     * The tri-state. `isTwoFactorAuthEnabled` above is the REQUIREMENT;
     * `twoFactorAuthStatus` is the requirement and the configuration folded
     * together, and the middle value is the one this whole feature turns on:
     * an account an admin has mandated that has nothing set up behind the
     * mandate. Rendering that as "2FA: Yes" is how an operator walks away from
     * the one user who cannot sign in.
     * ---------------------------------------------------------------------
     */
    type SetVerifiedFactorCountsFunction = (data: {
      totp: number;
      webAuthn: number;
    }) => void;

    const setVerifiedFactorCounts: SetVerifiedFactorCountsFunction = (data: {
      totp: number;
      webAuthn: number;
    }): void => {
      totpCountSpy.mockImplementation(async (): Promise<PositiveNumber> => {
        return new PositiveNumber(data.totp);
      });

      webAuthnCountSpy.mockImplementation(async (): Promise<PositiveNumber> => {
        return new PositiveNumber(data.webAuthn);
      });
    };

    test("NotEnabled when the requirement is off and nothing is set up", async () => {
      resolveUser(buildUser({ id: userId, enableTwoFactorAuth: false }));
      setVerifiedFactorCounts({ totp: 0, webAuthn: 0 });

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.twoFactorAuthStatus).toBe(TwoFactorAuthStatus.NotEnabled);
      expect(status.verifiedTwoFactorAuthMethodCount).toBe(0);
    });

    test("still NotEnabled for a user who enrolled voluntarily and is no longer required to", async () => {
      /*
       * The status is about the REQUIREMENT first. Somebody who set up an
       * authenticator and then had the mandate lifted is not "configured" in
       * the sense the page means -- login will not ask them for it -- but the
       * count still reports what they have, so an operator can see it is there.
       */
      resolveUser(buildUser({ id: userId, enableTwoFactorAuth: false }));
      setVerifiedFactorCounts({ totp: 2, webAuthn: 0 });

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.twoFactorAuthStatus).toBe(TwoFactorAuthStatus.NotEnabled);
      expect(status.verifiedTwoFactorAuthMethodCount).toBe(2);
    });

    test("EnabledPendingSetup when required with nothing set up", async () => {
      /*
       * THE STATE THIS FEATURE EXISTS FOR. Before forced enrolment this was
       * unreachable and would have been a lockout; now it is what an admin
       * creates on purpose, and the page has to say so rather than reporting a
       * cheerful "Yes".
       */
      resolveUser(buildUser({ id: userId, enableTwoFactorAuth: true }));
      setVerifiedFactorCounts({ totp: 0, webAuthn: 0 });

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.twoFactorAuthStatus).toBe(
        TwoFactorAuthStatus.EnabledPendingSetup,
      );
      expect(status.verifiedTwoFactorAuthMethodCount).toBe(0);
      expect(status.isTwoFactorAuthEnabled).toBe(true);
    });

    test("EnabledConfigured once one authenticator app is verified", async () => {
      resolveUser(buildUser({ id: userId, enableTwoFactorAuth: true }));
      setVerifiedFactorCounts({ totp: 1, webAuthn: 0 });

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.twoFactorAuthStatus).toBe(
        TwoFactorAuthStatus.EnabledConfigured,
      );
      expect(status.verifiedTwoFactorAuthMethodCount).toBe(1);
    });

    test("EnabledConfigured for a user whose only factor is a security key", async () => {
      /*
       * Counting only the TOTP table would report this user as Pending Setup
       * and invite an operator to "fix" an account that is working perfectly.
       */
      resolveUser(buildUser({ id: userId, enableTwoFactorAuth: true }));
      setVerifiedFactorCounts({ totp: 0, webAuthn: 1 });

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.twoFactorAuthStatus).toBe(
        TwoFactorAuthStatus.EnabledConfigured,
      );
      expect(status.verifiedTwoFactorAuthMethodCount).toBe(1);
    });

    test("the method count is the sum of both tables", async () => {
      resolveUser(buildUser({ id: userId, enableTwoFactorAuth: true }));
      setVerifiedFactorCounts({ totp: 2, webAuthn: 3 });

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.verifiedTwoFactorAuthMethodCount).toBe(5);
    });

    test("counts only VERIFIED factors, in both tables", async () => {
      /*
       * The load-bearing filter. UserTotpAuthService.onBeforeCreate writes
       * `isVerified: false` and only the enrolment step flips it, so every
       * abandoned QR scan leaves a row behind. Counting those would label a
       * user who has never once typed a code "Enabled - Configured" -- and
       * that user is precisely the one an operator came to this page to help.
       */
      resolveUser(buildUser({ id: userId, enableTwoFactorAuth: true }));

      await UserService.getAuthenticationStatus(userId);

      for (const spy of [totpCountSpy, webAuthnCountSpy]) {
        expect(spy).toHaveBeenCalledTimes(1);
        expect(spy.mock.calls[0][0]).toEqual({
          query: {
            userId: userId,
            isVerified: true,
          },
          props: {
            isRoot: true,
          },
        });
      }
    });

    test("does not count anything for a user that does not exist", async () => {
      resolveUser(null);

      await expect(UserService.getAuthenticationStatus(userId)).rejects.toThrow(
        NotFoundException,
      );

      expect(totpCountSpy).not.toHaveBeenCalled();
      expect(webAuthnCountSpy).not.toHaveBeenCalled();
    });

    test("the tri-state follows enableTwoFactorAuth, not the vestigial column", async () => {
      /*
       * The same trap as the boolean above, one level up: a derivation that
       * read `twoFactorAuthEnabled` would report Pending Setup for an account
       * under no mandate at all, and send an operator chasing an enrolment
       * that is never going to be demanded.
       */
      resolveUser(
        buildUser({
          id: userId,
          enableTwoFactorAuth: false,
          twoFactorAuthEnabled: true,
        }),
      );
      setVerifiedFactorCounts({ totp: 0, webAuthn: 0 });

      const status: UserAuthenticationStatus =
        await UserService.getAuthenticationStatus(userId);

      expect(status.twoFactorAuthStatus).toBe(TwoFactorAuthStatus.NotEnabled);
    });
  });

  describe("setPassword", () => {
    const VALID_PASSWORD: string = "a-perfectly-fine-password";

    type ExpectRejectedBeforeAnyQueryFunction = (
      password: string,
    ) => Promise<void>;

    /*
     * Validating FIRST is the point of the ordering, not an accident of it.
     * Every OneUptime password form enforces the length rule in the browser;
     * an admin API is precisely the caller that is not a browser. A guard
     * placed after the read would still reject the value, but only after the
     * request had already spent a query -- and, more importantly, the shape
     * "read the row, then decide" is the one that invites a later edit to slip
     * an update in between.
     */
    const expectRejectedBeforeAnyQuery: ExpectRejectedBeforeAnyQueryFunction =
      async (password: string): Promise<void> => {
        // A row is available on purpose: nothing may go looking for it.
        resolveUser(buildUser({ id: userId, email: "user@example.com" }));

        await expect(
          UserService.setPassword({ userId: userId, password: password }),
        ).rejects.toThrow(BadDataException);

        expect(findOneBySpy).not.toHaveBeenCalled();
        expect(updateOneByIdSpy).not.toHaveBeenCalled();
      };

    test("rejects a password shorter than the minimum, before touching the database", async () => {
      await expectRejectedBeforeAnyQuery("short");
    });

    test("rejects a password that is only whitespace, before touching the database", async () => {
      /*
       * Long enough to pass the length rule, and still not a password. It is
       * rejected rather than trimmed on purpose -- trimming would store
       * something other than what was typed.
       */
      await expectRejectedBeforeAnyQuery("       ");
    });

    test("rejects an empty password, before touching the database", async () => {
      await expectRejectedBeforeAnyQuery("");
    });

    test("accepts a password of exactly the minimum length", async () => {
      /*
       * Guards the boundary from the off-by-one direction: a `<=` here would
       * start rejecting passwords that every existing OneUptime form accepts.
       */
      resolveUser(buildUser({ id: userId, email: "user@example.com" }));

      await UserService.setPassword({
        userId: userId,
        password: "violet river la",
      });

      expect(updateOneByIdSpy).toHaveBeenCalledTimes(1);
    });

    // One rule (#9123): Set Password took six characters, sign-up fifteen.
    test("rejects the six characters it used to take, before touching the database", async () => {
      await expectRejectedBeforeAnyQuery("abcdef");
    });

    test("rejects a predictable password of any length, before touching the database", async () => {
      await expectRejectedBeforeAnyQuery("password123456789");
    });

    test("throws NotFoundException for a user that does not exist, and updates nothing", async () => {
      resolveUser(null);

      await expect(
        UserService.setPassword({
          userId: userId,
          password: VALID_PASSWORD,
        }),
      ).rejects.toThrow(NotFoundException);

      expect(updateOneByIdSpy).not.toHaveBeenCalled();
    });

    test("hands the write path the PLAINTEXT wrapped in an unhashed HashedString", async () => {
      /*
       * THE CENTRAL ASSERTION OF THIS FILE.
       *
       * `sanitizeCreateOrUpdate` is what mints a fresh per-user salt and runs
       * scrypt, and it only does that for a HashedString whose isValueHashed()
       * is false. Passing a bare string, or "helpfully" pre-hashing here,
       * strands the row: the stored digest and the row's salt stop agreeing
       * with each other.
       *
       * Nothing about that failure is visible at the time. The update commits,
       * the admin page says the password was set, the operator tells the user
       * their new password -- and the account is locked out at the next login
       * attempt, with no error anywhere pointing back at this line.
       */
      resolveUser(buildUser({ id: userId, email: "user@example.com" }));

      await UserService.setPassword({
        userId: userId,
        password: VALID_PASSWORD,
      });

      const call: any = updateOneByIdSpy.mock.calls[0][0];
      const password: any = call.data.password;

      expect(password).toBeInstanceOf(HashedString);
      expect(password.isValueHashed()).toBe(false);
      expect(password.toString()).toBe(VALID_PASSWORD);
    });

    test("writes the password alone: the write's own hook ends the links", async () => {
      /*
       * A link mailed five minutes before the admin intervened must not still
       * be redeemable afterwards -- whoever holds it could set the password
       * again, undoing the intervention. That is true of every new password,
       * so it is the write's own hook that ends them, in this same UPDATE
       * (UserServiceNewPasswordEndsLinks.test.ts runs the real write): one rule
       * in one place, rather than one each writer has to remember. The profile
       * page has no route of its own to remember it in, which is how a reset
       * link came to outlive a password changed there. The next test holds this
       * write to going through the hooks.
       */
      resolveUser(buildUser({ id: userId, email: "user@example.com" }));

      await UserService.setPassword({
        userId: userId,
        password: VALID_PASSWORD,
      });

      expect(updateOneByIdSpy).toHaveBeenCalledTimes(1);
      expect(Object.keys(updateOneByIdSpy.mock.calls[0][0].data)).toEqual([
        "password",
      ]);
    });

    test("updates the row that was found, as root, WITHOUT ignoring hooks", async () => {
      /*
       * `ignoreHooks: true` would make this update look identical and behave
       * completely differently: `onUpdateSuccess` is what revokes every session
       * the user has open and mails them "Password Changed.". Skipping it would
       * leave an attacker's stolen session alive across the very password
       * change meant to kill it, and tell the user nothing.
       */
      resolveUser(buildUser({ id: userId, email: "user@example.com" }));

      await UserService.setPassword({
        userId: userId,
        password: VALID_PASSWORD,
      });

      const call: any = updateOneByIdSpy.mock.calls[0][0];

      expect(call.id.toString()).toBe(userId.toString());
      expect(call.props.isRoot).toBe(true);
      expect(call.props.ignoreHooks).toBeFalsy();
    });

    test("does not revoke sessions or send mail itself", async () => {
      /*
       * The hook already does both. Doing them here as well would not be
       * harmlessly redundant -- the user would receive two identical
       * "Password Changed." emails from one admin action, which reads as a
       * second, unexplained change to their account.
       */
      resolveUser(buildUser({ id: userId, email: "user@example.com" }));

      await UserService.setPassword({
        userId: userId,
        password: VALID_PASSWORD,
      });

      expect(revokeSessionsSpy).not.toHaveBeenCalled();
      expect(sendMailSpy).not.toHaveBeenCalled();
    });
  });

  /*
   * An account in use: it has a password, so a link sent to it resets that
   * password. One with none is sent a link to set its first (#9139), below.
   */
  const buildAccountWithPassword: () => User = (): User => {
    return buildUser({
      id: userId,
      email: "user@example.com",
      password: new HashedString("a-stored-scrypt-digest", true),
    });
  };

  describe("sendPasswordResetLink", () => {
    type SentLinkFunction = () => string;

    // The URL the operator's click actually put in the user's inbox.
    const sentLink: SentLinkFunction = (): string => {
      const mail: any = sendMailSpy.mock.calls[0][0];
      return mail.vars.tokenVerifyUrl as string;
    };

    type StoredTokenFunction = () => string;

    // What the row now holds in resetPasswordToken.
    const storedToken: StoredTokenFunction = (): string => {
      return updateOneByIdSpy.mock.calls[0][0].data
        .resetPasswordToken as string;
    };

    test("throws NotFoundException for a user that does not exist, and sends no mail", async () => {
      resolveUser(null);

      await expect(
        UserService.sendPasswordResetLink({ userId: userId }),
      ).rejects.toThrow(NotFoundException);

      expect(updateOneByIdSpy).not.toHaveBeenCalled();
      expect(sendMailSpy).not.toHaveBeenCalled();
    });

    test("stores a hash of the token and mails the token itself", async () => {
      /*
       * The property that makes a leaked database row worthless. What is
       * written to `resetPasswordToken` must NOT be the string in the email --
       * if it were, anyone with read access to the User table (a backup, a
       * replica, a support query) could mint themselves a working reset link
       * for any account without touching the mail system at all.
       *
       * Both halves are asserted, because either alone is satisfiable by a
       * bug: "they differ" alone passes if the stored value is unrelated
       * garbage that /reset-password could never match, and "it hashes to the
       * stored value" is only meaningful once we know they are not the same
       * string to begin with.
       *
       * The hash is unsalted on purpose -- /reset-password looks the row up BY
       * this digest, which a per-row salt would make impossible.
       */
      resolveUser(buildAccountWithPassword());

      await UserService.sendPasswordResetLink({ userId: userId });

      const stored: string = storedToken();
      const tokenInEmail: string = sentLink().split("/reset-password/")[1]!;

      expect(tokenInEmail).toBeTruthy();
      expect(stored).toBeTruthy();
      expect(stored).not.toBe(tokenInEmail);

      expect(await HashedString.hashValue(tokenInEmail, EncryptionSecret)).toBe(
        stored,
      );
    });

    test("mints a different token on every send", async () => {
      /*
       * A token derived from anything stable about the user -- their id, their
       * email -- would make yesterday's expired link valid again the moment a
       * new one is issued.
       */
      resolveUser(buildAccountWithPassword());

      await UserService.sendPasswordResetLink({ userId: userId });
      await UserService.sendPasswordResetLink({ userId: userId });

      const first: string = updateOneByIdSpy.mock.calls[0][0].data
        .resetPasswordToken as string;
      const second: string = updateOneByIdSpy.mock.calls[1][0].data
        .resetPasswordToken as string;

      expect(first).not.toBe(second);
    });

    test("mints the token from the CSPRNG, never ObjectID's non-crypto fallback", async () => {
      /*
       * The token is a bearer secret: whoever holds it can set the password.
       * ObjectID.generate() falls back to Math.random() when no Web Crypto
       * API is present, so the token comes from node:crypto directly.
       */
      const randomUUIDSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        crypto,
        "randomUUID",
      );
      const objectIdSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ObjectID,
        "generate",
      );

      resolveUser(buildAccountWithPassword());

      try {
        await UserService.sendPasswordResetLink({ userId: userId });

        const tokenInEmail: string = sentLink().split("/reset-password/")[1]!;

        expect(randomUUIDSpy).toHaveBeenCalledTimes(1);
        expect(tokenInEmail).toBe(randomUUIDSpy.mock.results[0]!.value);
        expect(tokenInEmail).toMatch(
          /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/,
        );
        expect(objectIdSpy).not.toHaveBeenCalled();
      } finally {
        randomUUIDSpy.mockRestore();
        objectIdSpy.mockRestore();
      }
    });

    test("the link points at the ordinary /accounts/reset-password page", async () => {
      /*
       * There is deliberately no admin-specific redemption route: the link an
       * operator sends is redeemed by exactly the page the public
       * /forgot-password flow uses. A different path here would mean a second
       * code path capable of setting passwords, which is the thing this feature
       * was careful not to create.
       */
      resolveUser(buildAccountWithPassword());

      await UserService.sendPasswordResetLink({ userId: userId });

      const link: string = sentLink();
      const token: string = link.split("/reset-password/")[1]!;

      expect(link).toBe(`${EXPECTED_ORIGIN}/accounts/reset-password/${token}`);
    });

    test("expires the link roughly 24 hours out", async () => {
      /*
       * In the future, or the link is dead on arrival and the operator is told
       * it was sent. Bounded above, or a mis-set expiry turns one admin action
       * into a password-reset link that stays redeemable for months.
       */
      resolveUser(buildAccountWithPassword());

      const before: Date = OneUptimeDate.getCurrentDate();

      await UserService.sendPasswordResetLink({ userId: userId });

      const expires: Date = updateOneByIdSpy.mock.calls[0][0].data
        .resetPasswordExpires as Date;

      expect(expires).toBeInstanceOf(Date);
      expect(OneUptimeDate.hasExpired(expires)).toBe(false);

      const hoursOut: number = OneUptimeDate.getHoursBetweenTwoDates(
        before,
        expires,
      );

      expect(hoursOut).toBeGreaterThanOrEqual(23);
      expect(hoursOut).toBeLessThanOrEqual(25);
    });

    test("writes the token as root against the requested user", async () => {
      resolveUser(buildAccountWithPassword());

      await UserService.sendPasswordResetLink({ userId: userId });

      const call: any = updateOneByIdSpy.mock.calls[0][0];

      expect(call.id.toString()).toBe(userId.toString());
      expect(call.props.isRoot).toBe(true);
    });

    test("sends the ForgotPassword template to the user's own address", async () => {
      /*
       * The template is what renders the link into something clickable; a
       * template type that does not reference `tokenVerifyUrl` would mail a
       * cheerful message with no link in it, and this method would still
       * report success.
       */
      resolveUser(buildAccountWithPassword());

      await UserService.sendPasswordResetLink({ userId: userId });

      const mail: any = sendMailSpy.mock.calls[0][0];

      expect(mail.templateType).toBe(EmailTemplateType.ForgotPassword);
      expect(mail.toEmail.toString()).toBe("user@example.com");

      // Routeless URLs render with a trailing slash; the template links it as-is.
      expect(mail.vars.homeURL).toBe(`${EXPECTED_ORIGIN}/`);
    });

    test("returns the address the link went to", async () => {
      /*
       * The operator pressed a button on a page identified by user id, not by
       * email. Returning the address is what lets the UI say WHERE the link
       * went, so a link sent to a stale address is noticed immediately rather
       * than becoming "the user says they never got it".
       */
      resolveUser(buildAccountWithPassword());

      const email: Email = await UserService.sendPasswordResetLink({
        userId: userId,
      });

      expect(email.toString()).toBe("user@example.com");
    });

    test("a mail failure propagates instead of being reported as sent", async () => {
      /*
       * Most MailService calls in UserService are deliberately not awaited --
       * a signup should not fail because SMTP is down. This one is the
       * exception, and the exception is the whole point: a human is standing in
       * front of the page waiting to tell someone "check your email".
       * Swallowing the error here leaves them waiting for a link that was never
       * sent.
       */
      resolveUser(buildAccountWithPassword());

      sendMailSpy.mockImplementation(async (): Promise<never> => {
        throw new Error("SMTP server is unreachable");
      });

      await expect(
        UserService.sendPasswordResetLink({ userId: userId }),
      ).rejects.toThrow("SMTP server is unreachable");
    });

    test("treats a REJECTED mail send as a failure, not a delivery", async () => {
      /*
       * The catch-shaped failure: the notification service was unreachable, so
       * the HTTP client threw. This is the rarer of the two, and it is the only
       * one a bare try/catch would have caught -- see the sibling test below
       * for the one that matters more.
       */
      resolveUser(buildAccountWithPassword());

      sendMailSpy.mockImplementation(async (): Promise<never> => {
        throw new Error("connect ECONNREFUSED");
      });

      await expect(
        UserService.sendPasswordResetLink({ userId: userId }),
      ).rejects.toThrow("connect ECONNREFUSED");
    });

    test("treats a RESOLVED HTTPErrorResponse as a failure, not a delivery", async () => {
      /*
       * THE ONE THAT ACTUALLY BITES. MailService.sendMail is an HTTP call, and
       * this codebase's API client only REJECTS when no response came back at
       * all. A response that says no -- 400 "Global SMTP Config not found" on
       * a fresh self-hosted instance, an SMTP auth failure, a rejected
       * recipient -- comes back as a RESOLVED HTTPErrorResponse. And because
       * HTTPErrorResponse extends HTTPResponse, it satisfies sendMail's
       * declared return type, so nothing about it looks wrong to the compiler
       * either.
       *
       * Without an explicit instanceof check, the awaited call returns
       * normally, the rollback never runs, and the operator is told the link
       * was sent while a live 24 hour token sits on a row nobody was emailed
       * about. That is the exact state this method exists to avoid, reached by
       * the most ordinary failure there is.
       */
      resolveUser(buildAccountWithPassword());

      sendMailSpy.mockImplementation(async (): Promise<any> => {
        return new HTTPErrorResponse(
          400,
          { message: "Global SMTP Config not found" },
          {},
        );
      });

      await expect(
        UserService.sendPasswordResetLink({ userId: userId }),
      ).rejects.toThrow("Global SMTP Config not found");

      // ...and the token it had already armed is taken back off the row.
      expect(updateOneByIdSpy).toHaveBeenCalledTimes(2);
      expect(
        updateOneByIdSpy.mock.calls[1]![0].data.resetPasswordToken,
      ).toBeFalsy();
      expect(
        updateOneByIdSpy.mock.calls[1]![0].data.resetPasswordExpires,
      ).toBeFalsy();
    });

    test("takes the token back off the row when the mail could not be sent", async () => {
      /*
       * The token is written BEFORE the send, because the link in the email has
       * to be redeemable the moment it lands. That ordering means a failed send
       * would otherwise strand a live 24 hour token on a row nobody was ever
       * told about -- and getAuthenticationStatus would then report "reset link
       * pending" on the same screen as the error saying it could not be sent.
       *
       * So the send is unwound: the second update clears both columns, and the
       * page and the operator end up telling the same story.
       */
      resolveUser(buildAccountWithPassword());

      sendMailSpy.mockImplementation(async (): Promise<never> => {
        throw new Error("SMTP server is unreachable");
      });

      await expect(
        UserService.sendPasswordResetLink({ userId: userId }),
      ).rejects.toThrow("SMTP server is unreachable");

      expect(updateOneByIdSpy).toHaveBeenCalledTimes(2);

      const clearingUpdate: any = updateOneByIdSpy.mock.calls[1]![0];

      expect(clearingUpdate.id.toString()).toBe(userId.toString());
      expect(clearingUpdate.data.resetPasswordToken).toBeFalsy();
      expect(clearingUpdate.data.resetPasswordExpires).toBeFalsy();
      expect(clearingUpdate.props.isRoot).toBe(true);

      /*
       * The columns are cleared, not merely overwritten with something else:
       * a non-null token here would still read as a pending link.
       */
      expect("resetPasswordToken" in clearingUpdate.data).toBe(true);
      expect("resetPasswordExpires" in clearingUpdate.data).toBe(true);
    });

    test("still reports the mail failure even if the token cannot be cleared", async () => {
      /*
       * The cleanup is best-effort and must never replace the error worth
       * reporting. If it could, an SMTP outage plus a database blip would
       * surface to the operator as a database error about a write they never
       * asked for -- and the orphaned token expires by itself regardless.
       */
      resolveUser(buildAccountWithPassword());

      sendMailSpy.mockImplementation(async (): Promise<never> => {
        throw new Error("SMTP server is unreachable");
      });

      updateOneByIdSpy.mockImplementation(
        async (update: any): Promise<void> => {
          if (update.data.resetPasswordToken === null) {
            throw new Error("Database is unavailable");
          }

          return undefined;
        },
      );

      await expect(
        UserService.sendPasswordResetLink({ userId: userId }),
      ).rejects.toThrow("SMTP server is unreachable");
    });

    test("does not touch the token again when the mail was sent", async () => {
      /*
       * The mirror of the unwind: on the happy path there is exactly ONE write,
       * the one that armed the link. A second update here would clear the token
       * the user is about to click.
       */
      resolveUser(buildAccountWithPassword());

      await UserService.sendPasswordResetLink({ userId: userId });

      expect(updateOneByIdSpy).toHaveBeenCalledTimes(1);
      expect(
        updateOneByIdSpy.mock.calls[0]![0].data.resetPasswordToken,
      ).toBeTruthy();
    });

    test("does not resolve before the mail send settles", async () => {
      /*
       * The failure above can only propagate if the send is awaited. This pins
       * the awaiting directly, so a refactor to fire-and-forget is caught even
       * if it happens to keep rejections visible some other way.
       */
      resolveUser(buildAccountWithPassword());

      let mailCompleted: boolean = false;

      sendMailSpy.mockImplementation(async (): Promise<any> => {
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 10);
        });
        mailCompleted = true;
        return {};
      });

      await UserService.sendPasswordResetLink({ userId: userId });

      expect(mailCompleted).toBe(true);
    });
  });

  /*
   * Users > Create User (#9139): the master admin enters a name and an email,
   * and OneUptime emails the new user a link to choose their own password.
   * That link is the reset link's token with another page, other words and a
   * longer life - decided from the account (it has no password yet), never
   * from the caller.
   */
  describe("sendPasswordResetLink, for an account with no password yet", () => {
    const buildNewAccount: () => User = (): User => {
      return buildUser({ id: userId, email: "new.person@example.com" });
    };

    const sentMail: () => any = (): any => {
      return sendMailSpy.mock.calls[0][0];
    };

    test("emails the SetPassword template, with the set-password page's link", async () => {
      resolveUser(buildNewAccount());

      const email: Email = await UserService.sendPasswordResetLink({
        userId: userId,
      });

      expect(email.toString()).toBe("new.person@example.com");

      const mail: any = sentMail();
      const link: string = mail.vars.tokenVerifyUrl as string;
      const token: string = link.split("/set-password/")[1]!;

      expect(mail.templateType).toBe(EmailTemplateType.SetPassword);
      expect(mail.toEmail.toString()).toBe("new.person@example.com");
      expect(mail.subject).toBe("Set Your Password for OneUptime");
      expect(link).toBe(`${EXPECTED_ORIGIN}/accounts/set-password/${token}`);
      expect(mail.vars.email).toBe("new.person@example.com");
      expect(mail.vars.expiresInDays).toBe(
        String(SET_PASSWORD_LINK_EXPIRY_DAYS),
      );
    });

    test("stores only the token's hash, from the CSPRNG, as a reset does", async () => {
      resolveUser(buildNewAccount());

      await UserService.sendPasswordResetLink({ userId: userId });

      const stored: string = updateOneByIdSpy.mock.calls[0][0].data
        .resetPasswordToken as string;
      const tokenInEmail: string = (
        sentMail().vars.tokenVerifyUrl as string
      ).split("/set-password/")[1]!;

      expect(tokenInEmail).toMatch(
        /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/,
      );
      expect(stored).not.toBe(tokenInEmail);
      expect(await HashedString.hashValue(tokenInEmail, EncryptionSecret)).toBe(
        stored,
      );
    });

    test("works for the set-password link's days, not a reset's one", async () => {
      resolveUser(buildNewAccount());

      const before: Date = OneUptimeDate.getCurrentDate();

      await UserService.sendPasswordResetLink({ userId: userId });

      const expires: Date = updateOneByIdSpy.mock.calls[0][0].data
        .resetPasswordExpires as Date;
      const hoursOut: number = OneUptimeDate.getHoursBetweenTwoDates(
        before,
        expires,
      );

      expect(hoursOut).toBeGreaterThanOrEqual(
        SET_PASSWORD_LINK_EXPIRY_DAYS * 24 - 1,
      );
      expect(hoursOut).toBeLessThanOrEqual(
        SET_PASSWORD_LINK_EXPIRY_DAYS * 24 + 1,
      );
    });

    test("an account with a password is still sent the reset link", async () => {
      resolveUser(buildAccountWithPassword());

      await UserService.sendPasswordResetLink({ userId: userId });

      expect(sentMail().templateType).toBe(EmailTemplateType.ForgotPassword);
      expect(sentMail().vars.tokenVerifyUrl).toContain(
        "/accounts/reset-password/",
      );
    });

    test("asked for by its owner from Forgot password (#9260), the email carries where the request came from", async () => {
      resolveUser(buildNewAccount());

      await UserService.sendPasswordResetLink({
        userId: userId,
        requestOrigin: {
          requestedAt: "Nov 17, 2026, 09:30 UTC",
          requestIpAddress: "203.0.113.7",
          requestLocation: "",
          requestDevice: "Firefox on Linux",
        },
      });

      const mail: any = sentMail();

      expect(mail.templateType).toBe(EmailTemplateType.SetPassword);
      expect(mail.vars.tokenVerifyUrl).toContain("/accounts/set-password/");
      expect(mail.vars.requestedAt).toBe("Nov 17, 2026, 09:30 UTC");
      expect(mail.vars.requestIpAddress).toBe("203.0.113.7");
      expect(mail.vars.requestDevice).toBe("Firefox on Linux");
      expect(mail.vars.expiresInDays).toBe(
        String(SET_PASSWORD_LINK_EXPIRY_DAYS),
      );
    });

    test("sent by a master admin, the email names no request: the template says an administrator made the account", async () => {
      resolveUser(buildNewAccount());

      await UserService.sendPasswordResetLink({ userId: userId });

      expect(sentMail().vars.requestedAt).toBeUndefined();
    });

    test("reads whether the account has a password, as root", async () => {
      resolveUser(buildNewAccount());

      await UserService.sendPasswordResetLink({ userId: userId });

      const query: any = findOneBySpy.mock.calls[0][0];

      expect(query.select.password).toBe(true);
      expect(query.props.isRoot).toBe(true);
    });

    test("a server with no email set up makes no link, and says what to do", async () => {
      resolveUser(buildNewAccount());
      emailKnownNotSetUpSpy.mockImplementation(async (): Promise<boolean> => {
        return true;
      });

      await expect(
        UserService.sendPasswordResetLink({ userId: userId }),
      ).rejects.toThrow(SET_PASSWORD_LINK_CANNOT_BE_EMAILED_MESSAGE);

      expect(updateOneByIdSpy).not.toHaveBeenCalled();
      expect(sendMailSpy).not.toHaveBeenCalled();
    });

    test("a reset on a server with no email set up says to set the password instead", async () => {
      resolveUser(buildAccountWithPassword());
      emailKnownNotSetUpSpy.mockImplementation(async (): Promise<boolean> => {
        return true;
      });

      await expect(
        UserService.sendPasswordResetLink({ userId: userId }),
      ).rejects.toThrow(PASSWORD_RESET_LINK_CANNOT_BE_EMAILED_MESSAGE);

      expect(updateOneByIdSpy).not.toHaveBeenCalled();
    });

    test("a refused send says the set-password email was not sent, why, and takes the link back", async () => {
      /*
       * The mail service has already recorded the refusal where #9246 put
       * it (a refused recipient in Settings > Emails, a server-wide failure
       * in the banner). Here it is only turned into the sentence the master
       * admin reads, with the mail server's words after OneUptime's.
       */
      resolveUser(buildNewAccount());

      sendMailSpy.mockImplementation(async (): Promise<any> => {
        return new HTTPErrorResponse(
          400,
          {
            message:
              "Amazon SES has not verified the recipient new.person@example.com.",
          },
          {},
        );
      });

      await expect(
        UserService.sendPasswordResetLink({ userId: userId }),
      ).rejects.toThrow(
        "The email with a link to set their password was not sent. Amazon SES has not verified the recipient new.person@example.com.",
      );

      expect(updateOneByIdSpy).toHaveBeenCalledTimes(2);
      expect(
        updateOneByIdSpy.mock.calls[1]![0].data.resetPasswordToken,
      ).toBeFalsy();
    });
  });

  describe("getSetPasswordLink", () => {
    test("returns the set-password link for an account with no password, and mails nothing", async () => {
      resolveUser(buildUser({ id: userId, email: "new.person@example.com" }));

      const result: { link: string; email: Email } =
        await UserService.getSetPasswordLink({ userId: userId });

      const token: string = result.link.split("/set-password/")[1]!;

      expect(result.link).toBe(
        `${EXPECTED_ORIGIN}/accounts/set-password/${token}`,
      );
      expect(result.email.toString()).toBe("new.person@example.com");
      expect(sendMailSpy).not.toHaveBeenCalled();

      const write: any = updateOneByIdSpy.mock.calls[0][0];

      expect(write.id.toString()).toBe(userId.toString());
      expect(write.props.isRoot).toBe(true);
      expect(await HashedString.hashValue(token, EncryptionSecret)).toBe(
        write.data.resetPasswordToken,
      );
      expect(OneUptimeDate.hasExpired(write.data.resetPasswordExpires)).toBe(
        false,
      );
    });

    test("refuses an account with a password, and writes no token", async () => {
      /*
       * A link to set the password of an account in use would be a quiet way
       * into it: its owner would hear only once the link was spent.
       */
      resolveUser(buildAccountWithPassword());

      await expect(
        UserService.getSetPasswordLink({ userId: userId }),
      ).rejects.toThrow(SET_PASSWORD_LINK_HAS_PASSWORD_MESSAGE);

      expect(updateOneByIdSpy).not.toHaveBeenCalled();
    });

    test("refuses a user that does not exist", async () => {
      resolveUser(null);

      await expect(
        UserService.getSetPasswordLink({ userId: userId }),
      ).rejects.toThrow(NotFoundException);

      expect(updateOneByIdSpy).not.toHaveBeenCalled();
    });

    test("works even when the server cannot send email: that is what it is for", async () => {
      resolveUser(buildUser({ id: userId, email: "new.person@example.com" }));
      emailKnownNotSetUpSpy.mockImplementation(async (): Promise<boolean> => {
        return true;
      });

      const result: { link: string; email: Email } =
        await UserService.getSetPasswordLink({ userId: userId });

      expect(result.link).toContain("/accounts/set-password/");
    });
  });
});
