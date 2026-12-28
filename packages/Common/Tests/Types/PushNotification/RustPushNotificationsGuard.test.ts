import {
  CRITICAL_ALERT_SOUNDS,
  CriticalAlertSoundDefinition,
} from "../../../Types/PushNotification/CriticalAlertSound";
import { PUSH_NOTIFICATION_CATEGORIES } from "../../../Types/PushNotification/PushNotificationCategory";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A PAGE ON A PHONE HAS THE BUTTONS AND THE ALARM THE APP HAS FOR IT.
 *
 * The app draws Acknowledge and Escalate under a push of a category it
 * registered, and plays an alarm it bundles, on a channel it created. The
 * server names all three, from a list of its own
 * (rust/crates/ou-notifications/src/messaging_push/push.rs). A name that
 * differs fails silently: the page has no buttons, or no sound.
 * CriticalAlertSoundMobileParity holds the app's alarms to the same list of
 * Common's.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

function sourceOf(file: string): string {
  return fs.readFileSync(path.join(REPOSITORY_ROOT, file), "utf8");
}

const RUST_PUSH: string = sourceOf(
  "rust/crates/ou-notifications/src/messaging_push/push.rs",
);

// The strings of the Rust constant `name`, in order.
function rustStringsOf(name: string): Array<string> {
  const list: RegExpMatchArray | null = RUST_PUSH.match(
    new RegExp(`const ${name}: [^=]+=\\s*\\[([\\s\\S]*?)\\];`),
  );

  return [...(list?.[1] || "").matchAll(/"([^"]*)"/g)].map(
    (text: RegExpMatchArray): string => {
      return text[1] as string;
    },
  );
}

// The categories the app registers, each by the constant that names it.
function registeredByTheApp(): Array<string> {
  const source: string = sourceOf(
    "packages/MobileApp/src/notifications/categories.ts",
  );
  const registered: string =
    source.split("export const NOTIFICATION_CATEGORIES")[1]?.split("\n];")[0] ||
    "";

  return [...registered.matchAll(/identifier: ([A-Z_]+)/g)].map(
    (constant: RegExpMatchArray): string => {
      return (
        source.match(
          new RegExp(`const ${constant[1]}: string = "([^"]*)"`),
        )?.[1] || `${constant[1]} has no text`
      );
    },
  );
}

describe("The Rust server's push notifications", () => {
  test("name the categories the app registers, and no other", () => {
    const named: Array<string> = rustStringsOf("PUSH_NOTIFICATION_CATEGORIES");

    expect(named).toEqual([...PUSH_NOTIFICATION_CATEGORIES]);
    expect(named).toEqual(registeredByTheApp());
  });

  test("play the alarms of the app, each on its channel", () => {
    expect(rustStringsOf("CRITICAL_ALERT_SOUNDS")).toEqual(
      CRITICAL_ALERT_SOUNDS.flatMap(
        (alarm: CriticalAlertSoundDefinition): Array<string> => {
          return [alarm.sound, alarm.iosSoundName, alarm.androidChannelId];
        },
      ),
    );
  });
});
