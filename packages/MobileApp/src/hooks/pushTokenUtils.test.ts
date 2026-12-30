import AsyncStorage from "@react-native-async-storage/async-storage";
import { unregisterPushDevice } from "../api/pushDevice";
import {
  getPreviousPushTokenToReport,
  PREVIOUS_PUSH_TOKEN_KEY,
  previousPushTokenReported,
  PUSH_TOKEN_KEY,
  unregisterPushToken,
} from "./pushTokenUtils";
import * as UnifiedPush from "../notifications/unifiedPush";
import { describe, expect, test, beforeEach } from "@jest/globals";

/*
 * This runs during logout, and that is the whole design constraint.
 *
 * Logging out has to finish. If this throws - the device is offline, the server
 * is down, the token was never stored - the responder is left signed in with a
 * screen that says otherwise, and the next person to pick up the handset can
 * read every page in the account. So every path here has to settle, and the
 * only thing that varies is how much of the work got done.
 *
 * The other half is the token itself. Leaving the row registered server-side
 * means the pages keep arriving on a phone that is no longer signed in, so the
 * call to the server has to happen whenever there is anything to unregister.
 */

jest.mock("../api/pushDevice", () => {
  return {
    unregisterPushDevice: jest.fn(async () => {
      return undefined;
    }),
  };
});

const DEVICE_TOKEN: string = "ExponentPushToken[handset]";

function unregisterSpy(): jest.Mock {
  return unregisterPushDevice as unknown as jest.Mock;
}

function removeItemSpy(): jest.Mock {
  return AsyncStorage.removeItem as unknown as jest.Mock;
}

describe("unregisterPushToken with a token on the device", () => {
  beforeEach(async () => {
    await AsyncStorage.clear();
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, DEVICE_TOKEN);
    unregisterSpy().mockResolvedValue(undefined as never);
  });

  test("tells the server to stop paging this handset", async () => {
    await unregisterPushToken();

    expect(unregisterSpy()).toHaveBeenCalledWith(DEVICE_TOKEN);
  });

  test("tells it exactly once, not once per registered project", async () => {
    /*
     * The token is the device identity; the server resolves it to every row it
     * holds. A second call would be a second round trip holding up a logout.
     */
    await unregisterPushToken();

    expect(unregisterSpy()).toHaveBeenCalledTimes(1);
  });

  test("clears the stored token so the next sign-in starts clean", async () => {
    await unregisterPushToken();

    expect(await AsyncStorage.getItem(PUSH_TOKEN_KEY)).toBeNull();
  });

  test("unregisters with the server before dropping the stored token", async () => {
    /*
     * Order matters. The stored token is the only copy of the device identity
     * the app holds, so discarding it first would leave nothing to unregister
     * WITH if the request then failed - the server would keep paging a handset
     * nobody could ever detach.
     */
    await unregisterPushToken();

    expect(unregisterSpy().mock.invocationCallOrder[0]).toBeLessThan(
      removeItemSpy().mock.invocationCallOrder[0],
    );
  });

  test("then leaves the push app, also when the server could not be told: nothing it still sends reaches a phone nobody is signed in on", async () => {
    const leavePushApp: jest.SpyInstance = jest
      .spyOn(UnifiedPush, "unregisterUnifiedPush")
      .mockResolvedValue(undefined);
    unregisterSpy().mockRejectedValueOnce(new Error("offline") as never);

    await unregisterPushToken();

    expect(leavePushApp).toHaveBeenCalledTimes(1);
    expect(unregisterSpy().mock.invocationCallOrder[0]).toBeLessThan(
      leavePushApp.mock.invocationCallOrder[0]!,
    );
    leavePushApp.mockRestore();
  });

  test("running twice is harmless, because the second pass finds nothing", async () => {
    /*
     * Logout can be pressed twice, and the auth flow calls this on more than
     * one path.
     */
    await unregisterPushToken();
    await unregisterPushToken();

    expect(unregisterSpy()).toHaveBeenCalledTimes(1);
  });
});

describe("unregisterPushToken forgets what the server was told about critical alerts", () => {
  const KEY: string = "oneuptime_critical_alerts_reported";

  beforeEach(async () => {
    await AsyncStorage.clear();
    unregisterSpy().mockResolvedValue(undefined as never);
  });

  test("the devices it was told about are gone with the sign-out: whoever signs in next is told afresh", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, DEVICE_TOKEN);
    await AsyncStorage.setItem(
      KEY,
      JSON.stringify({ deviceToken: DEVICE_TOKEN, isEnabled: true }),
    );

    await unregisterPushToken();

    expect(await AsyncStorage.getItem(KEY)).toBeNull();
  });

  test("even when dropping the stored token failed", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, DEVICE_TOKEN);
    await AsyncStorage.setItem(
      KEY,
      JSON.stringify({ deviceToken: DEVICE_TOKEN, isEnabled: true }),
    );
    // The token's removal fails; nothing after it may be skipped for that.
    removeItemSpy().mockRejectedValueOnce(new Error("storage unavailable"));

    await expect(unregisterPushToken()).resolves.toBeUndefined();

    expect(await AsyncStorage.getItem(KEY)).toBeNull();
  });

  test("the responder's own switch is kept: it belongs to the phone, not the account", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, DEVICE_TOKEN);
    await AsyncStorage.setItem("oneuptime_critical_alerts_enabled", "true");

    await unregisterPushToken();

    expect(
      await AsyncStorage.getItem("oneuptime_critical_alerts_enabled"),
    ).toBe("true");
  });
});

describe("unregisterPushToken with nothing to unregister", () => {
  beforeEach(async () => {
    await AsyncStorage.clear();
    unregisterSpy().mockResolvedValue(undefined as never);
  });

  test("does not call the server when no token was ever stored", async () => {
    /*
     * A responder who never granted notification permission has no token. A
     * request carrying null would be a pointless round trip on a logout, and
     * the server would have to guess what it was being asked to detach.
     */
    await unregisterPushToken();

    expect(unregisterSpy()).not.toHaveBeenCalled();
  });

  test("does not touch storage when no token was ever stored", async () => {
    await unregisterPushToken();

    expect(removeItemSpy()).not.toHaveBeenCalled();
  });

  test("treats an empty stored token as nothing to unregister", async () => {
    /*
     * An interrupted registration can leave the key present but empty.
     * Unregistering the empty string would ask the server to detach a device
     * that does not exist.
     */
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, "");

    await unregisterPushToken();

    expect(unregisterSpy()).not.toHaveBeenCalled();
  });

  test("still resolves, so logout is never held up", async () => {
    await expect(unregisterPushToken()).resolves.toBeUndefined();
  });
});

describe("unregisterPushToken when something goes wrong", () => {
  beforeEach(async () => {
    await AsyncStorage.clear();
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, DEVICE_TOKEN);
  });

  test("a failing server call does not reject", async () => {
    /*
     * The single most important behaviour in this file. Logout awaits this; a
     * rejection here aborts the sign-out and strands the responder inside an
     * account they asked to leave.
     */
    unregisterSpy().mockRejectedValue(
      new Error("Request failed with status code 500") as never,
    );

    await expect(unregisterPushToken()).resolves.toBeUndefined();
  });

  test("a network failure does not reject either", async () => {
    unregisterSpy().mockRejectedValue(new Error("Network Error") as never);

    await expect(unregisterPushToken()).resolves.toBeUndefined();
  });

  test("a failing storage read does not reject", async () => {
    /*
     * AsyncStorage is a native module; a corrupted store or a locked database
     * throws on read. Logout still has to complete.
     */
    (AsyncStorage.getItem as unknown as jest.Mock).mockRejectedValueOnce(
      new Error("storage unavailable") as never,
    );

    await expect(unregisterPushToken()).resolves.toBeUndefined();
  });

  test("a failing storage write does not reject", async () => {
    unregisterSpy().mockResolvedValue(undefined as never);
    removeItemSpy().mockRejectedValueOnce(
      new Error("storage unavailable") as never,
    );

    await expect(unregisterPushToken()).resolves.toBeUndefined();
  });

  test("a failing storage read means the server is never asked either", async () => {
    (AsyncStorage.getItem as unknown as jest.Mock).mockRejectedValueOnce(
      new Error("storage unavailable") as never,
    );

    await unregisterPushToken();

    expect(unregisterSpy()).not.toHaveBeenCalled();
  });
});

describe("PUSH_TOKEN_KEY", () => {
  test("keeps the storage key that installs in the wild already use", () => {
    /*
     * This is a persisted key, not an internal name. Every phone that has ever
     * registered has its token filed under this exact string, so changing it
     * orphans that value on upgrade: the app would stop finding the token it
     * has to unregister, and those handsets would keep receiving pages for an
     * account that had signed out.
     */
    expect(PUSH_TOKEN_KEY).toBe("oneuptime_expo_push_token");
  });
});

/*
 * Expo gives the app a new push token on a phone set up from a backup of the
 * old one, while the app's data - this stored token among it - comes along.
 * The app then tells every project the token it had before, and the server
 * moves the device registered with it, rules and all, to the new token,
 * instead of adding a new device beside one that can no longer be reached.
 */
describe("getPreviousPushTokenToReport", () => {
  const OLD_TOKEN: string = "ExponentPushToken[old-handset]";
  const NEW_TOKEN: string = "ExponentPushToken[new-handset]";

  beforeEach(async () => {
    await AsyncStorage.clear();
  });

  test("the first registration on this install has nothing to report, and writes nothing", async () => {
    expect(await getPreviousPushTokenToReport(NEW_TOKEN)).toBeNull();
    expect(await AsyncStorage.getItem(PREVIOUS_PUSH_TOKEN_KEY)).toBeNull();
  });

  test("an unchanged token has nothing to report", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, NEW_TOKEN);

    expect(await getPreviousPushTokenToReport(NEW_TOKEN)).toBeNull();
    expect(await AsyncStorage.getItem(PREVIOUS_PUSH_TOKEN_KEY)).toBeNull();
  });

  test("a new token on a phone that kept the old one: the old one, kept until every project is told", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, OLD_TOKEN);

    expect(await getPreviousPushTokenToReport(NEW_TOKEN)).toBe(OLD_TOKEN);
    expect(await AsyncStorage.getItem(PREVIOUS_PUSH_TOKEN_KEY)).toBe(OLD_TOKEN);
  });

  test("not every project was told last time: the old one is reported again, though the new one is stored by now", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, NEW_TOKEN);
    await AsyncStorage.setItem(PREVIOUS_PUSH_TOKEN_KEY, OLD_TOKEN);

    expect(await getPreviousPushTokenToReport(NEW_TOKEN)).toBe(OLD_TOKEN);
  });

  test("a kept old token that is the token now is nothing to report, and is cleared", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, NEW_TOKEN);
    await AsyncStorage.setItem(PREVIOUS_PUSH_TOKEN_KEY, NEW_TOKEN);

    expect(await getPreviousPushTokenToReport(NEW_TOKEN)).toBeNull();
    expect(await AsyncStorage.getItem(PREVIOUS_PUSH_TOKEN_KEY)).toBeNull();
  });

  test("once every project was told, there is nothing left to report", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, OLD_TOKEN);
    await getPreviousPushTokenToReport(NEW_TOKEN);
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, NEW_TOKEN);

    await previousPushTokenReported();

    expect(await AsyncStorage.getItem(PREVIOUS_PUSH_TOKEN_KEY)).toBeNull();
    expect(await getPreviousPushTokenToReport(NEW_TOKEN)).toBeNull();
  });

  /*
   * Registering must never depend on it: a phone whose storage cannot be
   * read registers as it always did, with nothing to report.
   */
  test("storage that cannot be read reports nothing, and does not reject", async () => {
    (AsyncStorage.getItem as unknown as jest.Mock).mockRejectedValueOnce(
      new Error("storage unavailable") as never,
    );

    await expect(getPreviousPushTokenToReport(NEW_TOKEN)).resolves.toBeNull();
  });

  test("storage that cannot be written reports nothing, and does not reject", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, OLD_TOKEN);
    (AsyncStorage.setItem as unknown as jest.Mock).mockRejectedValueOnce(
      new Error("storage unavailable") as never,
    );

    await expect(getPreviousPushTokenToReport(NEW_TOKEN)).resolves.toBeNull();
  });

  test("a note that cannot be cleared does not reject", async () => {
    removeItemSpy().mockRejectedValueOnce(
      new Error("storage unavailable") as never,
    );

    await expect(previousPushTokenReported()).resolves.toBeUndefined();
  });

  test("keeps its storage key fixed: it outlives an app update", () => {
    expect(PREVIOUS_PUSH_TOKEN_KEY).toBe("oneuptime_expo_previous_push_token");
    expect(PREVIOUS_PUSH_TOKEN_KEY).not.toBe(PUSH_TOKEN_KEY);
  });
});

describe("unregisterPushToken and an old token not yet reported", () => {
  beforeEach(async () => {
    await AsyncStorage.clear();
    unregisterSpy().mockResolvedValue(undefined as never);
  });

  test("signing out forgets it: it is not the next account's to report", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, DEVICE_TOKEN);
    await AsyncStorage.setItem(
      PREVIOUS_PUSH_TOKEN_KEY,
      "ExponentPushToken[old-handset]",
    );

    await unregisterPushToken();

    expect(await AsyncStorage.getItem(PREVIOUS_PUSH_TOKEN_KEY)).toBeNull();
    expect(unregisterSpy()).toHaveBeenCalledWith(DEVICE_TOKEN);
  });

  test("with none kept, storage is not touched for it", async () => {
    await AsyncStorage.setItem(PUSH_TOKEN_KEY, DEVICE_TOKEN);
    removeItemSpy().mockClear();

    await unregisterPushToken();

    expect(removeItemSpy().mock.calls).toEqual([[PUSH_TOKEN_KEY]]);
  });
});
