/** @timezone UTC */

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import User from "../../../Models/DatabaseModels/User";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { ClockFormat } from "../../../Types/UserClock";
import { Logger } from "../../../UI/Utils/Logger";
import LoginUtil from "../../../UI/Utils/Login";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import UserUtil from "../../../UI/Utils/User";
import UserClockUtil from "../../../UI/Utils/UserClock";
import Analytics from "../../../UI/Utils/Analytics";

/*
 * A PERSON'S CLOCK, AS THE BROWSER KEEPS IT (#10304).
 *
 * A person's 12- or 24-hour clock is part of their account. The browser
 * keeps it beside their time zone, and hands it OneUptimeDate before the
 * first render (UserUtil.initializeUserClock), so no time is drawn on the
 * wrong clock. It is kept from their sign-in's answer - never the clock of
 * whoever used the browser before - and the Dashboard reads their account
 * once it is up, for a browser that was signed in before they changed it,
 * or through single sign-on (UserClockUtil.followSignedInUserClock).
 */

const USER_ID: ObjectID = new ObjectID("10304000-0000-4000-8000-0000000000b1");
const AFTERNOON: Date = new Date("2026-01-01T17:14:00.000Z");

type GetItem = (
  data: Parameters<typeof ModelAPI.getItem>[0],
) => ReturnType<typeof ModelAPI.getItem>;

// A time of the afternoon as the page writes it now.
const writtenTime: () => string = (): string => {
  return OneUptimeDate.getTimeStringInTimezone(AFTERNOON, { timezone: "UTC" });
};

const signedIn: (isLoggedIn: boolean) => void = (isLoggedIn: boolean): void => {
  jest.spyOn(UserUtil, "isLoggedIn").mockReturnValue(isLoggedIn);
  jest.spyOn(UserUtil, "getUserId").mockReturnValue(USER_ID);
};

const accountWith: (clock: string | null | undefined) => User = (
  clock: string | null | undefined,
): User => {
  const user: User = new User(USER_ID);

  if (clock !== undefined) {
    user.clockFormat = clock as string;
  }

  return user;
};

beforeEach(() => {
  window.localStorage.clear();
});

afterEach(() => {
  jest.restoreAllMocks();
  OneUptimeDate.setUserClock(null);
  window.localStorage.clear();
});

describe("the clock this browser keeps", () => {
  test("is the one saved, applied before the first render", () => {
    window.localStorage.setItem("user_clock", "24-hour");

    UserUtil.initializeUserClock();

    expect(OneUptimeDate.getUserClock()).toBe(ClockFormat.TwentyFourHour);
    expect(writtenTime()).toBe("17:14");
  });

  test("none kept is Automatic: the browser's clock, 12-hour in this runtime", () => {
    UserUtil.initializeUserClock();

    expect(OneUptimeDate.getUserClock()).toBeNull();
    expect(writtenTime()).toBe("5:14 PM");
  });

  test("a kept value that is no clock is Automatic, never a broken page", () => {
    window.localStorage.setItem("user_clock", "25-hour");

    UserUtil.initializeUserClock();

    expect(OneUptimeDate.getUserClock()).toBeNull();
    expect(UserUtil.getSavedUserClock()).toBeNull();
  });

  test("saving a clock keeps it and writes on it at once; saving none forgets it", () => {
    UserUtil.setSavedUserClock(ClockFormat.TwentyFourHour);

    expect(window.localStorage.getItem("user_clock")).toBe("24-hour");
    expect(UserUtil.getSavedUserClock()).toBe(ClockFormat.TwentyFourHour);
    expect(writtenTime()).toBe("17:14");

    UserUtil.setSavedUserClock(null);

    expect(window.localStorage.getItem("user_clock")).toBeNull();
    expect(UserUtil.getSavedUserClock()).toBeNull();
    expect(writtenTime()).toBe("5:14 PM");
  });

  test("a browser that keeps nothing still writes this page on the clock", () => {
    jest.spyOn(Logger, "error").mockImplementation((): void => {});
    // Every browser's storage, as Storage's own setItem.
    const storage: { setItem: (key: string, value: string) => void } =
      Storage.prototype as unknown as {
        setItem: (key: string, value: string) => void;
      };

    jest.spyOn(storage, "setItem").mockImplementation((): void => {
      throw new Error("The quota has been exceeded.");
    });

    UserUtil.setSavedUserClock(ClockFormat.TwentyFourHour);

    expect(OneUptimeDate.getUserClock()).toBe(ClockFormat.TwentyFourHour);
    expect(writtenTime()).toBe("17:14");
  });
});

describe("signing in", () => {
  beforeEach(() => {
    jest.spyOn(Navigation, "navigate").mockImplementation((): void => {});
    jest.spyOn(Analytics, "userAuth").mockImplementation((): void => {});
  });

  const signInAs: (user: JSONUser) => void = (user: JSONUser): void => {
    LoginUtil.login({ user: user });
  };

  test("keeps the clock the answer names", () => {
    signInAs({
      _id: USER_ID.toString(),
      email: "ada@example.com",
      clockFormat: "24-hour",
    });

    expect(UserUtil.getSavedUserClock()).toBe(ClockFormat.TwentyFourHour);
    expect(OneUptimeDate.getUserClock()).toBe(ClockFormat.TwentyFourHour);
  });

  test("an answer with no clock is Automatic, never the clock of whoever signed in here before", () => {
    UserUtil.setSavedUserClock(ClockFormat.TwelveHour);

    signInAs({ _id: USER_ID.toString(), email: "grace@example.com" });

    expect(UserUtil.getSavedUserClock()).toBeNull();
    expect(OneUptimeDate.getUserClock()).toBeNull();
  });
});

describe("following the clock on the person's account", () => {
  test("reads only the clock, and writes on it when the page wrote on another", async () => {
    signedIn(true);
    const read: SpyInstance<GetItem> = jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValue(accountWith("24-hour") as never);

    await expect(UserClockUtil.followSignedInUserClock()).resolves.toBe(true);

    const options: Parameters<typeof ModelAPI.getItem>[0] =
      read.mock.calls[0]![0];

    expect(options.modelType).toBe(User);
    expect(options.id.toString()).toBe(USER_ID.toString());
    expect(options.select).toEqual({ clockFormat: true });
    expect(OneUptimeDate.getUserClock()).toBe(ClockFormat.TwentyFourHour);
    expect(window.localStorage.getItem("user_clock")).toBe("24-hour");
  });

  test("changes nothing, and draws nothing again, when the page writes on it already", async () => {
    signedIn(true);
    UserUtil.setSavedUserClock(ClockFormat.TwentyFourHour);
    jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValue(accountWith("24-hour") as never);

    await expect(UserClockUtil.followSignedInUserClock()).resolves.toBe(false);
    expect(OneUptimeDate.getUserClock()).toBe(ClockFormat.TwentyFourHour);
  });

  test("an account on Automatic takes this browser off the clock it kept", async () => {
    signedIn(true);
    UserUtil.setSavedUserClock(ClockFormat.TwentyFourHour);
    jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValue(accountWith(null) as never);

    await expect(UserClockUtil.followSignedInUserClock()).resolves.toBe(true);
    expect(OneUptimeDate.getUserClock()).toBeNull();
    expect(UserUtil.getSavedUserClock()).toBeNull();
  });

  test("a visitor who is not signed in reads nothing", async () => {
    signedIn(false);
    const read: SpyInstance<GetItem> = jest.spyOn(ModelAPI, "getItem");

    await expect(
      UserClockUtil.readSignedInUserClock(),
    ).resolves.toBeUndefined();
    await expect(UserClockUtil.followSignedInUserClock()).resolves.toBe(false);
    expect(read).not.toHaveBeenCalled();
  });

  test("a read that fails changes nothing, and is logged", async () => {
    signedIn(true);
    UserUtil.setSavedUserClock(ClockFormat.TwelveHour);
    const logged: SpyInstance<(error: string | Error) => void> = jest
      .spyOn(Logger, "error")
      .mockImplementation((): void => {});
    jest
      .spyOn(ModelAPI, "getItem")
      .mockRejectedValue(new Error("Network down") as never);

    await expect(UserClockUtil.followSignedInUserClock()).resolves.toBe(false);
    expect(OneUptimeDate.getUserClock()).toBe(ClockFormat.TwelveHour);
    expect(logged).toHaveBeenCalledTimes(1);
  });
});

interface JSONUser {
  _id: string;
  email: string;
  clockFormat?: string;
  [key: string]: string | undefined;
}
