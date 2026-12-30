import { describe, expect, test } from "@jest/globals";
import fs from "node:fs";
import path from "node:path";
import { NotificationChannelId } from "../notifications/channels";
import {
  REGISTRATION_LOST_EVENT,
  UNIFIED_PUSH_MODULE_NAME,
} from "../notifications/unifiedPush";
import {
  APP_ROOT,
  autolinkedModules,
  type AutolinkedModule,
} from "./autolinkedModules";

/*
 * What pages an Android phone without Google (modules/unified-push), pinned
 * from JavaScript. Its own rules have JVM unit tests beside them
 * (android/src/test). What is held here is what would go wrong without an
 * error anywhere, as it once did (#22155): JavaScript asks for a module that no
 * build has, and the phone is never paged.
 */

const MODULE_ROOT: string = path.join(APP_ROOT, "modules/unified-push");

function read(file: string): string {
  return fs.readFileSync(
    path.join(MODULE_ROOT, "android/src/main", file),
    "utf8",
  );
}

function kotlin(name: string): string {
  return read(`java/com/oneuptime/unifiedpush/${name}.kt`);
}

function isUnifiedPush(module: AutolinkedModule): boolean {
  return module.packageName === "unified-push";
}

test("the module is part of every Android build, and of no iOS build", () => {
  expect(autolinkedModules("android").find(isUnifiedPush)?.projects).toEqual([
    expect.objectContaining({
      sourceDir: path.join(MODULE_ROOT, "android"),
      modules: [
        {
          classifier: "com.oneuptime.unifiedpush.UnifiedPushModule",
          name: null,
        },
      ],
    }),
  ]);
  expect(autolinkedModules("apple").some(isUnifiedPush)).toBe(false);
});

describe("The Kotlin and the JavaScript speak the same names", () => {
  test("the module, its functions and its event", () => {
    const module: string = kotlin("UnifiedPushModule");

    expect(module).toContain(`Name("${UNIFIED_PUSH_MODULE_NAME}")`);
    expect(module).toContain(
      `private const val REGISTRATION_LOST_EVENT = "${REGISTRATION_LOST_EVENT}"`,
    );
    expect(
      [...module.matchAll(/AsyncFunction\("(\w+)"\)/g)].map(
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      ),
    ).toEqual(["hasGooglePush", "hasPushApp", "register", "unregister"]);
  });

  test("the channel of a page that names none", () => {
    expect(kotlin("Push")).toContain(
      `const val ORDINARY_CHANNEL = "${NotificationChannelId.HIGH}"`,
    );
  });
});

test("the push app, which is another app, reaches the receiver with all it has to say", () => {
  // Android drops a broadcast no receiver is there for, without a word.
  const receiver: string = read("AndroidManifest.xml").split("<receiver")[1]!;

  expect(receiver).toContain('android:name=".PagePushReceiver"');
  expect(receiver).toContain('android:exported="true"');
  for (const news of [
    "MESSAGE",
    "NEW_ENDPOINT",
    "REGISTRATION_FAILED",
    "UNREGISTERED",
  ]) {
    expect(receiver).toContain(
      `<action android:name="org.unifiedpush.android.connector.${news}" />`,
    );
  }
});
