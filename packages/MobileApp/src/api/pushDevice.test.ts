import apiClient from "./client";
import {
  registerPushDevice,
  setCriticalAlertsEnabledOnServer,
  unregisterPushDevice,
} from "./pushDevice";
import { describe, expect, test, beforeEach, afterEach } from "@jest/globals";

jest.mock("./client", () => {
  return {
    __esModule: true,
    default: {
      post: jest.fn(async () => {
        return { data: { success: true } };
      }),
    },
  };
});

/*
 * The two requests that carry the responder's critical-alert choice to the
 * server. The server is the authority - it is what stamps the flag onto the
 * push payload - so a request that silently drops the field leaves the phone
 * configured to ring while the server keeps sending ordinary notifications.
 */

function postSpy(): jest.SpyInstance {
  return apiClient.post as unknown as jest.SpyInstance;
}

function lastBody(): Record<string, unknown> {
  const calls: Array<Array<unknown>> = postSpy().mock.calls;

  return calls[calls.length - 1]![1] as Record<string, unknown>;
}

describe("registerPushDevice carries the critical alert opt-in", () => {
  beforeEach(() => {
    postSpy().mockClear();
    postSpy().mockResolvedValue({ data: { success: true } } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("sends the flag when the responder had it on", async () => {
    /*
     * Every project the responder belongs to gets its own device row, and a
     * row created without this defaults to off. Omitting it here is how a
     * phone silently stops overriding Do Not Disturb for a project the
     * responder joined yesterday.
     */
    await registerPushDevice({
      deviceToken: "ExponentPushToken[abc]",
      projectId: "project-1",
      isCriticalAlertEnabled: true,
    });

    expect(lastBody()["isCriticalAlertEnabled"]).toBe(true);
  });

  test("sends false when the responder has not opted in", async () => {
    await registerPushDevice({
      deviceToken: "ExponentPushToken[abc]",
      projectId: "project-1",
      isCriticalAlertEnabled: false,
    });

    expect(lastBody()["isCriticalAlertEnabled"]).toBe(false);
  });

  /*
   * The app leaves it out only when it could not ask the OS. A device the
   * phone already has then keeps what it holds - "false" here would turn
   * critical pages ordinary over one failed read - and the server creates a
   * new one with it off, as before.
   */
  test("says nothing about critical alerts when the caller does not know", async () => {
    await registerPushDevice({
      deviceToken: "ExponentPushToken[abc]",
      projectId: "project-1",
    });

    expect("isCriticalAlertEnabled" in lastBody()).toBe(false);
  });

  test("still sends everything registration needed before this feature", async () => {
    await registerPushDevice({
      deviceToken: "ExponentPushToken[abc]",
      projectId: "project-1",
      isCriticalAlertEnabled: true,
    });

    const body: Record<string, unknown> = lastBody();

    expect(body["deviceToken"]).toBe("ExponentPushToken[abc]");
    expect(body["projectId"]).toBe("project-1");
    expect(body["deviceType"]).toBeDefined();
    expect(body["deviceName"]).toBeDefined();
  });

  /*
   * A phone set up from a backup of the old one gets a new token while the
   * app keeps its data: it says which token it had before, and the server
   * moves the device registered with it, rules and all, to the new token.
   */
  test("says which token it had before, when it has one to say", async () => {
    await registerPushDevice({
      deviceToken: "ExponentPushToken[new]",
      projectId: "project-1",
      previousDeviceToken: "ExponentPushToken[old]",
    });

    expect(lastBody()["deviceToken"]).toBe("ExponentPushToken[new]");
    expect(lastBody()["previousDeviceToken"]).toBe("ExponentPushToken[old]");
  });

  test("with no token before, the request is what it always was: no previousDeviceToken at all", async () => {
    await registerPushDevice({
      deviceToken: "ExponentPushToken[abc]",
      projectId: "project-1",
      isCriticalAlertEnabled: true,
    });

    expect(Object.keys(lastBody()).sort()).toEqual(
      [
        "deviceName",
        "deviceToken",
        "deviceType",
        "isCriticalAlertEnabled",
        "projectId",
      ].sort(),
    );
  });

  test("an empty token before is no token", async () => {
    await registerPushDevice({
      deviceToken: "ExponentPushToken[abc]",
      projectId: "project-1",
      previousDeviceToken: "",
    });

    expect("previousDeviceToken" in lastBody()).toBe(false);
  });

  test("sends explicit unifiedpush deviceType when provided", async () => {
    const unifiedPushToken: string = JSON.stringify({
      endpoint: "https://ntfy.corp.internal/up-device-1",
      keys: { p256dh: "pub", auth: "sec" },
    });

    await registerPushDevice({
      deviceToken: unifiedPushToken,
      projectId: "project-1",
      deviceType: "unifiedpush",
      isCriticalAlertEnabled: true,
    });

    expect(lastBody()["deviceType"]).toBe("unifiedpush");
    expect(lastBody()["deviceToken"]).toBe(unifiedPushToken);
    expect(lastBody()["isCriticalAlertEnabled"]).toBe(true);
  });

  test('an "already registered" response is still treated as success', async () => {
    postSpy().mockRejectedValue({
      response: {
        status: 400,
        data: { message: "This device is already registered" },
      },
    } as never);

    await expect(
      registerPushDevice({
        deviceToken: "ExponentPushToken[abc]",
        projectId: "project-1",
        isCriticalAlertEnabled: true,
      }),
    ).resolves.toEqual({});
  });
});

/*
 * A server that restates a phone's choices on registration says what the
 * device holds afterwards; the app then needs to send nothing more. An older
 * server says nothing, and the app tells it outright.
 */
describe("registerPushDevice says what the server holds", () => {
  beforeEach(() => {
    postSpy().mockClear();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([[true], [false]])(
    "the server says its device holds %s",
    async (isCriticalAlertEnabled: boolean) => {
      postSpy().mockResolvedValue({
        data: {
          success: true,
          alreadyRegistered: true,
          isCriticalAlertEnabled: isCriticalAlertEnabled,
        },
      } as never);

      expect(
        await registerPushDevice({
          deviceToken: "ExponentPushToken[abc]",
          projectId: "project-1",
          isCriticalAlertEnabled: isCriticalAlertEnabled,
        }),
      ).toEqual({ isCriticalAlertEnabled: isCriticalAlertEnabled });
    },
  );

  test.each([
    ["a server from before it said", { success: true }],
    ["a value that is not a boolean", { isCriticalAlertEnabled: "true" }],
    ["no body", undefined],
  ])("%s: nothing said", async (_name: string, data: unknown) => {
    postSpy().mockResolvedValue({ data: data } as never);

    expect(
      await registerPushDevice({
        deviceToken: "ExponentPushToken[abc]",
        projectId: "project-1",
        isCriticalAlertEnabled: true,
      }),
    ).toEqual({});
  });

  test('an older server\'s "already registered" refusal says nothing either: the same answer', async () => {
    postSpy().mockRejectedValue({
      response: {
        status: 400,
        data: { message: "This device is already registered" },
      },
    } as never);

    expect(
      await registerPushDevice({
        deviceToken: "ExponentPushToken[abc]",
        projectId: "project-1",
        isCriticalAlertEnabled: true,
      }),
    ).toEqual({});
  });
});

describe("setCriticalAlertsEnabledOnServer", () => {
  beforeEach(() => {
    postSpy().mockClear();
    postSpy().mockResolvedValue({ data: { success: true } } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("posts to the critical alerts route", async () => {
    await setCriticalAlertsEnabledOnServer({
      deviceToken: "ExponentPushToken[abc]",
      isEnabled: true,
    });

    expect(postSpy().mock.calls[0]![0]).toBe("/api/user-push/critical-alerts");
  });

  test("identifies the handset by its push token", async () => {
    /*
     * The token, not a row id: the app holds no row ids, and one phone owns a
     * row per project. The server fans the change out across them.
     */
    await setCriticalAlertsEnabledOnServer({
      deviceToken: "ExponentPushToken[abc]",
      isEnabled: true,
    });

    expect(lastBody()["deviceToken"]).toBe("ExponentPushToken[abc]");
  });

  test("sends the requested state", async () => {
    await setCriticalAlertsEnabledOnServer({
      deviceToken: "ExponentPushToken[abc]",
      isEnabled: true,
    });

    expect(lastBody()["isEnabled"]).toBe(true);
  });

  test("can turn the override off again", async () => {
    await setCriticalAlertsEnabledOnServer({
      deviceToken: "ExponentPushToken[abc]",
      isEnabled: false,
    });

    expect(lastBody()["isEnabled"]).toBe(false);
  });

  test("a failed request is surfaced, not swallowed", async () => {
    /*
     * This is the difference between a switch that means something and one
     * that lies. If the server never heard about it, the responder must not be
     * left looking at an "on" toggle.
     */
    postSpy().mockRejectedValue(new Error("network unreachable") as never);

    await expect(
      setCriticalAlertsEnabledOnServer({
        deviceToken: "ExponentPushToken[abc]",
        isEnabled: true,
      }),
    ).rejects.toThrow("network unreachable");
  });
});

describe("unregisterPushDevice is unaffected", () => {
  beforeEach(() => {
    postSpy().mockClear();
    postSpy().mockResolvedValue({ data: { success: true } } as never);
  });

  test("still posts the token to the unregister route", async () => {
    await unregisterPushDevice("ExponentPushToken[abc]");

    expect(postSpy().mock.calls[0]![0]).toBe("/api/user-push/unregister");
  });

  test("still stays quiet on failure so logout is never blocked", async () => {
    postSpy().mockRejectedValue(new Error("offline") as never);

    await expect(
      unregisterPushDevice("ExponentPushToken[abc]"),
    ).resolves.toBeUndefined();
  });
});
