import { describe, expect, jest, test } from "@jest/globals";
import fs from "node:fs";
import path from "node:path";
import type { NotificationHandler } from "expo-notifications";
import type * as Setup from "../notifications/setup";
import {
  APP_ROOT,
  autolinkedModules,
  type AutolinkedModule,
} from "./autolinkedModules";

/*
 * What shows a page that arrives while the iPhone app is open
 * (modules/foreground-notifications), pinned from JavaScript. Only Xcode
 * compiles the Swift. Held here is what would lose a page without an error
 * anywhere (#22228): a module no build has, two answers to iOS, or none.
 */

const MODULE_ROOT: string = path.join(
  APP_ROOT,
  "modules/foreground-notifications",
);

const SWIFT: string = fs.readFileSync(
  path.join(MODULE_ROOT, "ios/Sources/ForegroundNotifications.swift"),
  "utf8",
);

const mockRequireOptionalNativeModule: jest.Mock<(name: string) => unknown> =
  jest.fn<(name: string) => unknown>();

jest.mock("expo-modules-core", () => {
  return {
    PermissionStatus: { GRANTED: "granted" },
    requireOptionalNativeModule: (name: string): unknown => {
      return mockRequireOptionalNativeModule(name);
    },
  };
});

/** The app as it starts, in a build with the native modules named. */
function start(nativeModules: Array<string>): {
  setup: typeof Setup;
  handler: NotificationHandler | undefined;
} {
  mockRequireOptionalNativeModule.mockImplementation((name: string) => {
    return nativeModules.includes(name) ? {} : null;
  });
  jest.resetModules();
  const { setNotificationHandler } = jest.requireMock<{
    setNotificationHandler: jest.Mock<(handler: NotificationHandler) => void>;
  }>("expo-notifications");
  setNotificationHandler.mockClear();

  return {
    setup: jest.requireActual<typeof Setup>("../notifications/setup"),
    handler: setNotificationHandler.mock.calls[0]?.[0],
  };
}

function isForegroundNotifications(module: AutolinkedModule): boolean {
  return module.packageName === "foreground-notifications";
}

test("the module is part of every iPhone build, and of no Android build", () => {
  expect(
    autolinkedModules("apple").find(isForegroundNotifications),
  ).toMatchObject({
    pods: [
      {
        podName: "ForegroundNotifications",
        podspecDir: path.join(MODULE_ROOT, "ios"),
      },
    ],
    modules: [{ class: "ForegroundNotificationsModule" }],
    appDelegateSubscribers: ["ForegroundNotificationsSubscriber"],
  });
  expect(autolinkedModules("android").some(isForegroundNotifications)).toBe(
    false,
  );
});

test("the Swift has the classes that Expo is told to make", () => {
  expect(SWIFT).toContain(
    "public final class ForegroundNotificationsModule: Module {",
  );
  expect(SWIFT).toContain(
    "public final class ForegroundNotificationsSubscriber: ExpoAppDelegateSubscriber {",
  );
});

describe("iOS gets one answer for each notification", () => {
  test("the module's, where JavaScript finds it by its name", () => {
    const name: string = SWIFT.match(/\bName\("(\w+)"\)/)![1]!;

    expect(start([name]).handler).toBeUndefined();
  });

  test("JavaScript's in a build without it, and the same: show it, with its sound", async () => {
    const answer: Awaited<
      ReturnType<NotificationHandler["handleNotification"]>
    > = await start([]).handler!.handleNotification({} as never);

    const options: Record<string, boolean | undefined> = {
      ".banner": answer.shouldShowBanner,
      ".list": answer.shouldShowList,
      ".sound": answer.shouldPlaySound,
      ".badge": answer.shouldSetBadge,
    };
    expect(options).toEqual({
      ".banner": true,
      ".list": true,
      ".sound": true,
      ".badge": true,
    });
    expect(SWIFT).toContain(
      `completionHandler([${Object.keys(options).join(", ")}])`,
    );
  });

  test("Expo asks in the words the module listens to, and would answer by itself for one that did not", () => {
    const question: RegExp = /func willPresent\([^{]*?-> Bool/;
    const words: (swift: string) => string | undefined = (swift: string) => {
      return swift.match(question)?.[0].replace(/\s/g, "");
    };
    const manager: string = fs.readFileSync(
      path.join(
        path.dirname(
          require.resolve("expo-notifications/package.json", {
            paths: [APP_ROOT],
          }),
        ),
        "ios/ExpoNotifications/Notifications/NotificationCenterManager.swift",
      ),
      "utf8",
    );

    expect(words(SWIFT)).toBeDefined();
    expect(words(SWIFT)).toBe(words(manager));
  });
});
