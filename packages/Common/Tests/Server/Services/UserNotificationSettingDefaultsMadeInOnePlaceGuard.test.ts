import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * EVERY DEFAULT NOTIFICATION SETTING IS MADE IN ONE PLACE.
 *
 * A notification seeds a person's setting for its event just before it
 * tells them: sendUserNotification sends nothing to a person with no
 * setting, and many events are newer than most members. Notifications tell
 * their people inside a SharedReads pass that reads everybody's setting
 * once (OwnerNotificationDelivery, #12334), so a setting made after that
 * read must be read as the person's own, or they are handed none and are
 * not told (#12664).
 *
 * UserNotificationSettingService.createDefaultSetting makes each default
 * setting that way. A seeding that called create() itself would bring the
 * bug back for its event, as addCloudBudgetNotificationSettings did: of the
 * people a budget's notice told together, only the first was told.
 *
 * This reads the service and fails on a create() anywhere but there.
 */

// packages/Common/Tests/Server/Services -> packages/Common/Server/Services.
const SERVICE_FILE: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "Server",
  "Services",
  "UserNotificationSettingService.ts",
);

const HELPER_SIGNATURE: string = "private async createDefaultSetting(";

// A create of a setting: the service's own, or one through its export.
const CREATE_CALL: RegExp =
  /\b(?:this|super|UserNotificationSettingService)\.(?:create|createMany)\(/g;

function readService(): string {
  return fs.readFileSync(SERVICE_FILE, "utf8");
}

// Where createDefaultSetting's body starts and ends in the service's source.
function helperSpan(source: string): { start: number; end: number } {
  const start: number = source.indexOf(HELPER_SIGNATURE);
  // Its closing brace: the first one at a method's indent after it.
  const end: number = source.indexOf("\n  }\n", start);

  return { start, end };
}

describe("every default notification setting is made in one place", () => {
  test("the service makes a setting with create() only inside createDefaultSetting", () => {
    const source: string = readService();
    const { start, end } = helperSpan(source);

    expect(start).toBeGreaterThan(-1);
    expect(end).toBeGreaterThan(start);

    const creates: Array<number> = Array.from(source.matchAll(CREATE_CALL)).map(
      (match: RegExpMatchArray): number => {
        return match.index as number;
      },
    );

    expect(creates).toHaveLength(1);
    expect(creates[0]).toBeGreaterThan(start);
    expect(creates[0]).toBeLessThan(end);
  });

  test("createDefaultSetting forgets the person in the pass, whether or not the create went through", () => {
    const source: string = readService();
    const { start, end } = helperSpan(source);
    const helper: string = source.slice(start, end);

    const finallyAt: number = helper.indexOf("} finally {");
    const forgetAt: number = helper.indexOf("SharedReads.forgetPerson(");

    expect(finallyAt).toBeGreaterThan(-1);
    expect(forgetAt).toBeGreaterThan(finallyAt);
    // The key the person's setting is read under in a pass.
    expect(helper.slice(forgetAt)).toContain("settingReadKey(");
  });

  test("each seeding that starts from another setting's channels makes its setting through createDefaultSetting", () => {
    const source: string = readService();

    for (const seeding of [
      "public async addIncidentSlaBreachedNotificationSettings(",
      "public async addCloudBudgetNotificationSettings(",
      "private async addNotificationSettingIfNotExists(",
    ]) {
      const start: number = source.indexOf(seeding);
      const end: number = source.indexOf("\n  }\n", start);

      expect(start).toBeGreaterThan(-1);
      expect(source.slice(start, end)).toContain(
        "await this.createDefaultSetting(",
      );
    }
  });
});
