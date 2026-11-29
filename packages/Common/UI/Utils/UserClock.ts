import API from "./API/API";
import ModelAPI from "./ModelAPI/ModelAPI";
import UserUtil from "./User";
import { Logger } from "./Logger";
import User from "../../Models/DatabaseModels/User";
import OneUptimeDate from "../../Types/Date";
import { ClockFormat, getUserChosenClock } from "../../Types/UserClock";

/*
 * A SIGNED-IN PERSON'S CLOCK, AS THE DASHBOARD READS IT (#10304).
 *
 * A person's 12- or 24-hour clock is part of their account
 * (Types/UserClock), and every browser they use writes their times on it.
 * A browser keeps it beside their time zone (UserUtil.setSavedUserClock):
 * from their sign-in's answer, and from User Profile when they change it.
 * A browser that was signed in before they changed it elsewhere - or that
 * a sign-in through single sign-on never told - follows their account once
 * the Dashboard has read it (UserClockInit).
 *
 * Best effort and never throws: a clock that cannot be read leaves the
 * page on the clock it shows, and is logged.
 */
export default class UserClockUtil {
  /*
   * The signed-in person's own clock - a clock, or null for Automatic -
   * read from their account; undefined when nobody is signed in, or when it
   * cannot be read.
   */
  public static async readSignedInUserClock(): Promise<
    ClockFormat | null | undefined
  > {
    if (!UserUtil.isLoggedIn()) {
      return undefined;
    }

    try {
      const user: User | null = await ModelAPI.getItem({
        modelType: User,
        id: UserUtil.getUserId(),
        select: {
          clockFormat: true,
        },
      });

      return user ? getUserChosenClock(user) : undefined;
    } catch (err) {
      Logger.error(
        `Error reading your clock: ${API.getFriendlyErrorMessage(err as Error)}`,
      );
      return undefined;
    }
  }

  /*
   * Writes every time on the clock on the signed-in person's account when
   * this page writes them on another, and keeps it for this browser's next
   * page. Resolves whether it changed, so the page can draw its times
   * again.
   */
  public static async followSignedInUserClock(): Promise<boolean> {
    const clock: ClockFormat | null | undefined =
      await UserClockUtil.readSignedInUserClock();

    if (clock === undefined || clock === OneUptimeDate.getUserClock()) {
      return false;
    }

    UserUtil.setSavedUserClock(clock);

    return true;
  }
}
