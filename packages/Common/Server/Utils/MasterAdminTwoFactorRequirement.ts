import GlobalConfigService from "../Services/GlobalConfigService";
import UserService from "../Services/UserService";
import UserSessionService from "../Services/UserSessionService";
import logger from "./Logger";
import User from "../../Models/DatabaseModels/User";
import {
  TwoFactorRequirementAccount,
  isCoveredByMasterAdminTwoFactorRequirement,
} from "../../Types/Accounts/MasterAdminTwoFactorRequirement";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import QueryHelper from "../Types/Database/QueryHelper";
import ObjectID from "../../Types/ObjectID";
import { SessionEndCause } from "../../Types/UserSession/SessionEndCause";

/*
 * TWO-FACTOR AUTHENTICATION REQUIRED OF EVERY MASTER ADMIN, ON THE SERVER
 * (#13125, Types/Accounts/MasterAdminTwoFactorRequirement says what it is).
 *
 * Every place that asks whether a sign-in needs a second step asks here,
 * from the account as it is now: POST /identity/login and its second steps,
 * a sign-up that would sign its new account in, and Confirm It's You
 * (Utils/Reauthentication). The server's switch is read only for a master
 * admin it would cover whose own two-factor authentication is off, so no
 * other sign-in reads it, and a read that fails throws: the sign-in is
 * refused rather than take it for "not required".
 *
 * Sessions signed in without a second step are ended, as Require Two
 * Factor Auth ends one person's: every master admin's it covers when the
 * switch is turned on, but the session that turned it on, and an
 * account's own when it is made a master admin while the switch is on.
 */
export default class MasterAdminTwoFactorRequirement {
  /*
   * Whether the server requires a second step of this account because it
   * is a master admin: the switch is on, and covers it.
   */
  public static async isRequiredAsMasterAdmin(
    account: TwoFactorRequirementAccount,
  ): Promise<boolean> {
    if (!isCoveredByMasterAdminTwoFactorRequirement(account)) {
      return false;
    }

    return await GlobalConfigService.getRequireTwoFactorAuthForMasterAdmins();
  }

  /*
   * Whether this account's sign-in with a password or an emailed link asks
   * for a second step: its own two-factor authentication is on, or the
   * server requires it of the master admin it is.
   */
  public static async isRequiredOf(
    account: TwoFactorRequirementAccount,
  ): Promise<boolean> {
    if (account.enableTwoFactorAuth === true) {
      return true;
    }

    return await MasterAdminTwoFactorRequirement.isRequiredAsMasterAdmin(
      account,
    );
  }

  /*
   * A second step has just signed in an account the switch alone required
   * it of: its own two-factor authentication is turned on, as if its person
   * had turned it on on their profile, so the profile, the Admin Dashboard
   * and OneUptime Health say it is on, and turning the switch off later
   * takes no second step out of their sign-in. A root write, as Require Two
   * Factor Auth's is (UserService.setTwoFactorAuthRequired), ending no
   * session: the one signing in is the second step's. Never throws: the
   * sign-in has passed its second step, and the next one turns it on.
   */
  public static async turnOnForAccountSignedInWithIt(
    userId: ObjectID,
  ): Promise<void> {
    try {
      await UserService.updateOneById({
        id: userId,
        data: {
          enableTwoFactorAuth: true,
        },
        props: {
          isRoot: true,
        },
      });
    } catch (err) {
      logger.error(
        `Could not turn on two-factor authentication for master admin ${userId.toString()}, whom the server requires it of; their next sign-in asks for their second step again.`,
      );
      logger.error(err);
    }
  }

  /*
   * The switch has just been turned on: every master admin it covers whose
   * own two-factor authentication is off is signed out, as Require Two
   * Factor Auth signs one person out, but in the session that turned it on
   * - its person sets theirs up at their next sign-in. Returns how many
   * master admins were signed out.
   */
  public static async endSessionsOfMasterAdminsWithoutIt(data: {
    exceptSessionId?: ObjectID | undefined;
  }): Promise<number> {
    const masterAdmins: Array<User> = await UserService.findBy({
      query: {
        isMasterAdmin: true,
        enableTwoFactorAuth: false,
        isPasswordGenerated: false,
      },
      select: {
        _id: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    let signedOut: number = 0;

    for (const masterAdmin of masterAdmins) {
      if (!masterAdmin.id) {
        continue;
      }

      if (data.exceptSessionId) {
        await UserSessionService.revokeOtherSessionsOfUser(
          {
            userId: masterAdmin.id,
            exceptSessionId: data.exceptSessionId,
          },
          { cause: SessionEndCause.TwoFactorRequired },
        );
      } else {
        await UserSessionService.revokeAllSessionsByUserId(masterAdmin.id, {
          cause: SessionEndCause.TwoFactorRequired,
        });
      }

      signedOut++;
    }

    return signedOut;
  }

  /*
   * These accounts have just been made master admins: while the switch is
   * on, each it covers whose own two-factor authentication is off is signed
   * out, as Require Two Factor Auth signs one person out, so none of them
   * is a master admin in a session signed in with a password alone.
   */
  public static async endSessionsOfNewMasterAdminsWithoutIt(
    userIds: Array<ObjectID>,
  ): Promise<void> {
    if (userIds.length === 0) {
      return;
    }

    if (!(await GlobalConfigService.getRequireTwoFactorAuthForMasterAdmins())) {
      return;
    }

    const newMasterAdmins: Array<User> = await UserService.findBy({
      query: {
        _id: QueryHelper.any(userIds),
        isMasterAdmin: true,
        enableTwoFactorAuth: false,
        isPasswordGenerated: false,
      },
      select: {
        _id: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const newMasterAdmin of newMasterAdmins) {
      if (!newMasterAdmin.id) {
        continue;
      }

      await UserSessionService.revokeAllSessionsByUserId(newMasterAdmin.id, {
        cause: SessionEndCause.TwoFactorRequired,
      });
    }
  }
}
