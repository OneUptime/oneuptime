import { describe, expect, test } from "@jest/globals";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import {
  PAGE_ALARM_MODULE_NAME,
  PHONE_CHANGE_EVENT,
  PageHeldBackBy,
  type PageSound,
} from "../notifications/pageAlarm";
import {
  CRITICAL_ALERT_SOUND_OPTIONS,
  type CriticalAlertSoundOption,
} from "../notifications/criticalAlertSounds";
import { PREVIEW_DATA_KEY } from "../notifications/criticalAlertSoundPreview";
import { NotificationChannelId } from "../notifications/channels";
import { pageSound } from "./fakePageAlarm";

/*
 * What rings a critical page on Android (modules/page-alarm), pinned from
 * JavaScript. Its rules have JVM unit tests beside them (android/src/test),
 * and its README says how to try it on a phone. What is held here is what
 * would go wrong without an error anywhere:
 *
 * - the module left out of the build, or Expo's own service and receiver
 *   chosen before the module's: every page would play as an ordinary
 *   notification again, silent on a silenced phone (#21022);
 * - a name that differs between the Kotlin and the JavaScript, or between
 *   either and the server: a page on a channel the phone does not have, or a
 *   phone whose screen does not say why it would stay silent;
 * - a page that no longer says it is an alarm.
 */

const APP_ROOT: string = path.resolve(__dirname, "../..");
const MODULE_ROOT: string = path.join(APP_ROOT, "modules/page-alarm");
const KOTLIN_ROOT: string = path.join(
  MODULE_ROOT,
  "android/src/main/java/com/oneuptime/pagealarm",
);
const EXPO_NOTIFICATIONS: string = path.join(
  APP_ROOT,
  "node_modules/expo-notifications",
);

function read(file: string): string {
  return fs.readFileSync(file, "utf8");
}

function kotlin(name: string): string {
  return read(path.join(KOTLIN_ROOT, `${name}.kt`));
}

// The code alone: what a comment says about a flag is not a use of it.
function withoutComments(source: string): string {
  return source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
}

interface AutolinkedModule {
  packageName: string;
  projects?: Array<{
    name: string;
    sourceDir: string;
    modules: Array<{ classifier: string }>;
  }>;
}

function autolinkedModules(platform: string): Array<AutolinkedModule> {
  const output: string = execFileSync(
    process.execPath,
    [
      require.resolve(
        "expo-modules-autolinking/bin/expo-modules-autolinking.js",
        {
          paths: [APP_ROOT],
        },
      ),
      "resolve",
      "--platform",
      platform,
      "--json",
    ],
    { cwd: APP_ROOT, encoding: "utf8" },
  );
  return (JSON.parse(output) as { modules: Array<AutolinkedModule> }).modules;
}

describe("The module is part of every Android build, and of no iOS build", () => {
  test("Android builds compile it, from the app's own modules folder", () => {
    const pageAlarm: AutolinkedModule | undefined = autolinkedModules(
      "android",
    ).find((module: AutolinkedModule): boolean => {
      return module.packageName === "page-alarm";
    });

    expect(pageAlarm?.projects).toHaveLength(1);
    expect(pageAlarm?.projects?.[0]?.sourceDir).toBe(
      path.join(MODULE_ROOT, "android"),
    );
    expect(pageAlarm?.projects?.[0]?.modules).toEqual([
      { classifier: "com.oneuptime.pagealarm.PageAlarmModule", name: null },
    ]);
  });

  test("iOS builds do not: Apple's critical alerts need none of it", () => {
    expect(
      autolinkedModules("apple").map((module: AutolinkedModule): string => {
        return module.packageName;
      }),
    ).not.toContain("page-alarm");
  });
});

describe("Every page is drawn by the module, before Expo's own classes", () => {
  interface IntentFilter {
    action: string;
    priority: number;
  }

  // The first action of each component's filter, and the filter's priority.
  function intentFilter(manifest: string, component: string): IntentFilter {
    const declaration: string | undefined = manifest
      .split(/<(?:service|receiver)\b/)
      .find((element: string): boolean => {
        return element.includes(`android:name="${component}"`);
      });
    const priority: string | undefined = declaration?.match(
      /<intent-filter android:priority="(-?\d+)"/,
    )?.[1];

    return {
      action: declaration?.match(/<action android:name="([^"]+)"/)?.[1] ?? "",
      // Android's own default.
      priority: priority === undefined ? 0 : Number(priority),
    };
  }

  const ours: string = read(
    path.join(MODULE_ROOT, "android/src/main/AndroidManifest.xml"),
  );
  const expos: string = read(
    path.join(EXPO_NOTIFICATIONS, "android/src/main/AndroidManifest.xml"),
  );

  test.each([
    [
      "a push that arrives while the app is closed",
      ".PageMessagingService",
      ".service.ExpoFirebaseMessagingService",
      "com.google.firebase.MESSAGING_EVENT",
    ],
    [
      "a notification the app posts itself",
      ".PageNotificationsService",
      ".service.NotificationsService",
      "expo.modules.notifications.NOTIFICATION_EVENT",
    ],
  ])(
    "%s",
    (
      _what: string,
      component: string,
      expoComponent: string,
      action: string,
    ) => {
      const filter: IntentFilter = intentFilter(ours, component);
      const expoFilter: IntentFilter = intentFilter(expos, expoComponent);

      // Android hands the action to the one with the highest priority.
      expect(filter.action).toBe(action);
      expect(expoFilter.action).toBe(action);
      expect(filter.priority).toBeGreaterThan(expoFilter.priority);
    },
  );

  test("built with the Firebase that Expo's library is built with", () => {
    const firebase: RegExp =
      /implementation 'com\.google\.firebase:firebase-messaging:([\d.]+)'/;

    expect(
      read(path.join(MODULE_ROOT, "android/build.gradle")).match(firebase)?.[1],
    ).toBe(
      read(path.join(EXPO_NOTIFICATIONS, "android/build.gradle")).match(
        firebase,
      )?.[1],
    );
  });
});

describe("The Kotlin, the JavaScript and the server speak the same names", () => {
  const rules: string = kotlin("AlarmRules");
  const pageAlarmModule: string = kotlin("PageAlarmModule");

  test("the module, its functions and its event", () => {
    expect(pageAlarmModule).toContain(`Name("${PAGE_ALARM_MODULE_NAME}")`);
    expect(pageAlarmModule).toContain('AsyncFunction("prepareChannels")');
    expect(pageAlarmModule).toContain('AsyncFunction("readPageSound")');
    expect(pageAlarmModule).toContain(
      'AsyncFunction("readRingsUntilAnswered")',
    );
    expect(pageAlarmModule).toContain('AsyncFunction("setRingsUntilAnswered")');
    expect(pageAlarmModule).toContain('AsyncFunction("appIsUsed")');
    expect(pageAlarmModule).toContain(
      `private const val PHONE_CHANGE_EVENT = "${PHONE_CHANGE_EVENT}"`,
    );
  });

  test("everything it says about a page's sound, and nothing JavaScript does not read", () => {
    const keys: Array<string> = [
      ...pageAlarmModule.matchAll(/^\s*"(\w+)" to\b/gm),
    ].map((match: RegExpMatchArray): string => {
      return match[1]!;
    });
    const sound: PageSound = pageSound();

    expect(keys.sort()).toEqual(Object.keys(sound).sort());
  });

  test("every reason a page would stay silent, which is what the person is told", () => {
    const reasons: Array<string> = [
      ...rules
        .slice(rules.indexOf("enum class HeldBackBy"))
        .matchAll(/^\s*[A-Z_]+\("([a-z-]+)"\)/gm),
    ].map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(reasons.sort()).toEqual(Object.values(PageHeldBackBy).sort());
  });

  test("every alarm sound: the channel the server names, its title and its file", () => {
    const sounds: Array<Record<string, string | null>> = [
      ...rules.matchAll(
        /AlarmSound\("(\w*)", (?:null|"([^"]+)"), (?:null|"(\w+)")\)/g,
      ),
    ].map((match: RegExpMatchArray) => {
      return {
        channelId: `${NotificationChannelId.CRITICAL}${match[1]}`,
        title: match[2] ?? null,
        fileName: match[3] ? `${match[3]}.wav` : null,
      };
    });

    expect(rules).toContain(
      `const val CRITICAL_CHANNEL = "${NotificationChannelId.CRITICAL}"`,
    );
    expect(sounds).toEqual(
      CRITICAL_ALERT_SOUND_OPTIONS.map((option: CriticalAlertSoundOption) => {
        return {
          channelId: option.channelId,
          // The system default has no name of its own on its channel.
          title: option.fileName ? option.title : null,
          fileName: option.fileName,
        };
      }),
    );
  });

  test("the preview of an alarm sound, which plays once however long a page rings", () => {
    expect(rules).toContain(
      `const val PREVIEW_DATA_KEY = "${PREVIEW_DATA_KEY}"`,
    );
  });

  test("a page Google Play services draws by itself goes to the alarm channel too", () => {
    /*
     * None of the app's code runs for those (Firebase's notification
     * delegation, for an app whose pushes it slowed down). The channel the
     * server names is gone, and the manifest says which one stands for it.
     */
    const plugins: Array<unknown> = (
      JSON.parse(read(path.join(APP_ROOT, "app.json"))) as {
        expo: { plugins: Array<unknown> };
      }
    ).expo.plugins;
    const notifications: unknown = plugins.find((plugin: unknown): boolean => {
      return Array.isArray(plugin) && plugin[0] === "expo-notifications";
    });
    const defaultChannel: string = (
      notifications as [string, { defaultChannel: string }]
    )[1].defaultChannel;

    expect(rules).toContain(`const val ALARM_CHANNEL = "${defaultChannel}"`);
  });
});

describe("A critical page plays as an alarm", () => {
  /*
   * #21022, in the two places it can come back from. Seen on Android 15 to
   * 17: either one alone leaves a phone on Mute silent.
   */
  test("its channel has the usage of an alarm, and no flag that takes it off the alarm volume", () => {
    const channels: string = withoutComments(kotlin("AlarmChannels"));

    expect(channels).toContain("attributes(AudioAttributes.USAGE_ALARM)");
    // FLAG_AUDIBILITY_ENFORCED follows the ringer; 1.8.0 set it.
    expect(channels).not.toMatch(/setFlags|FLAG_/);
  });

  test("and the page itself says it is one, without which Android 16 plays the channel as a notification", () => {
    expect(withoutComments(kotlin("PagePresentationDelegate"))).toMatch(
      /if \(route\.isAlarm\) \{\s*category = AndroidNotification\.CATEGORY_ALARM/,
    );
  });
});

describe("A page that rings until it is answered", () => {
  test("is put back into the shade when its time is up, by a receiver Android can find", () => {
    /*
     * Android drops a broadcast for a receiver that the manifest does not
     * name, without a word: the page would be gone, and nobody had seen it.
     */
    const receiver: string | undefined = kotlin("PageRinger").match(
      /class (\w+) : BroadcastReceiver\(\)/,
    )?.[1];

    expect(receiver).toBeDefined();
    expect(
      read(path.join(MODULE_ROOT, "android/src/main/AndroidManifest.xml")),
    ).toMatch(
      new RegExp(
        `<receiver\\s+android:name="\\.${receiver}"\\s+android:exported="false"`,
      ),
    );
  });
});
