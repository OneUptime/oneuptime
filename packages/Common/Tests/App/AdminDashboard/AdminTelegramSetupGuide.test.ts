import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import Permission, { PermissionProps } from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import { PROJECT_NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS } from "../../../Utils/Project/NotificationChannels";
import {
  buildTelegramSetupMarkdown,
  TELEGRAM_PROJECT_SWITCH_STEP,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Telegram/TelegramSetupGuide";

/*
 * Admin Dashboard > Settings > Telegram ends its setup guide by walking the
 * server admin through a first message. Telegram starts off in every
 * project, and until a project has it on nobody there can link a Telegram
 * account (UserTelegramService refuses the row) - so the guide used to send
 * users to link an account the server would refuse on every new project.
 *
 * It now says, before that step, that each project has to switch Telegram on
 * and exactly who can: a project owner, a Billing Admin or someone with
 * Manage Billing (the Project column's own update permissions) - not a
 * project admin, and not the server admin reading the guide, who is often
 * none of them.
 */

// A numbered step of a Markdown list: "1. ...".
const NUMBERED_STEP: RegExp = /^\d+\. /;

const WEBHOOK_URL: string =
  "https://oneuptime.example.com/api/notification/telegram/webhook";

const guide: string = buildTelegramSetupMarkdown(WEBHOOK_URL);

// The numbered steps under one "### " heading, in order.
const getSteps: (heading: string) => Array<string> = (
  heading: string,
): Array<string> => {
  const sections: Array<string> = guide.split("\n### ");
  const section: string | undefined = sections.find(
    (candidate: string): boolean => {
      return candidate.startsWith(heading);
    },
  );

  expect(section).toBeDefined();

  // The section's first line is its heading ("3. Test end-to-end").
  return (section || "")
    .split("\n")
    .slice(1)
    .filter((line: string): boolean => {
      return NUMBERED_STEP.test(line);
    });
};

const getPermissionTitle: (permission: Permission) => string = (
  permission: Permission,
): string => {
  return (
    PermissionHelper.getAllPermissionProps().find(
      (props: PermissionProps): boolean => {
        return props.permission === permission;
      },
    )?.title || ""
  );
};

describe("the Telegram setup guide's project enablement steps", () => {
  const steps: Array<string> = getSteps("3. Enable Telegram in projects");

  test("is three steps, numbered in order", () => {
    expect(
      steps.map((step: string): string => {
        return step.split(".")[0]!;
      }),
    ).toEqual(["1", "2", "3"]);
  });

  test("has the project switch on before anyone is asked to link an account", () => {
    const switchStep: number = steps.findIndex((step: string): boolean => {
      return step.includes(TELEGRAM_PROJECT_SWITCH_STEP);
    });
    const linkStep: number = steps.findIndex((step: string): boolean => {
      return step.includes("User Settings → Notification Methods → Telegram");
    });

    expect(switchStep).toBe(0);
    expect(linkStep).toBe(1);
    expect(switchStep).toBeLessThan(linkStep);
  });

  test("says exactly who can switch Telegram on, and where", () => {
    expect(TELEGRAM_PROJECT_SWITCH_STEP).toContain(
      "a Project Owner, a **Billing Admin** or someone with **Manage Billing** turns **Telegram** on in **Project Settings → Notifications → Notification Channels**.",
    );
    expect(TELEGRAM_PROJECT_SWITCH_STEP).toContain(
      "It starts off in every project, and until it is on nobody in the project can link a Telegram account.",
    );
  });

  test("names the people the switch's update permissions let in, and no Project Admin", () => {
    // "a Project Owner, a Billing Admin or someone with Manage Billing"
    expect(
      PROJECT_NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS.map(getPermissionTitle),
    ).toEqual(["Project Owner", "Billing Admin", "Manage Billing"]);

    expect(TELEGRAM_PROJECT_SWITCH_STEP).toContain("Project Owner");
    expect(TELEGRAM_PROJECT_SWITCH_STEP).toContain("**Billing Admin**");
    expect(TELEGRAM_PROJECT_SWITCH_STEP).toContain("**Manage Billing**");
    expect(TELEGRAM_PROJECT_SWITCH_STEP.toLowerCase()).not.toContain(
      "Project Admin",
    );
  });

  test("tells users where their own Telegram toggles are, not the project's page", () => {
    expect(steps[2]).toContain(
      "users can toggle Telegram in **User Settings → Notification Settings**",
    );
  });
});

describe("the rest of the guide", () => {
  test("carries this installation's webhook address under its heading without dumping a curl wall", () => {
    expect(guide).toContain(`### Webhook endpoint\n- \`${WEBHOOK_URL}\``);
    expect(guide).not.toContain("curl -X POST");
  });

  test("keeps its sections in order, matching the 60-second setup flow", () => {
    const headings: Array<string> = guide
      .split("\n")
      .filter((line: string): boolean => {
        return line.startsWith("### ");
      });

    expect(headings).toEqual([
      "### 1. Create a bot and connect it",
      "### 2. Send a test message",
      "### 3. Enable Telegram in projects",
      "### 4. How Telegram reaches OneUptime",
      "### Webhook endpoint",
    ]);
  });

  test("does not refer to a form above the guide", () => {
    expect(guide.toLowerCase()).not.toContain("field above");
    expect(guide.toLowerCase()).not.toContain("form above");
  });

  test("is what the settings page shows in its Setup Guide modal, with the webhook the API answers on", () => {
    const page: string = fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "..",
        "..",
        "App",
        "FeatureSet",
        "AdminDashboard",
        "src",
        "Pages",
        "Settings",
        "Telegram",
        "Index.tsx",
      ),
      "utf8",
    );

    expect(page).toContain(
      'import { buildTelegramSetupMarkdown } from "./TelegramSetupGuide";',
    );
    expect(page).toContain("/notification/telegram/webhook");
    // In the reader's language, laid out the way it reads (#8677).
    expect(page).toContain("text={telegramSetupMarkdown}");
    expect(page).toContain(
      "readingDirection={getReadingDirection(translator.language)}",
    );
    // One guide: the page no longer keeps a duplicate copy inline.
    expect(page).not.toContain("### 3. Enable Telegram in projects");
  });
});

/*
 * A server Telegram cannot reach - behind a VPN, or a firewall that lets
 * nothing in - links Telegram accounts by polling Telegram for the bot's
 * messages (Common/Server/Utils/TelegramUpdatePolling). The guide offers it
 * first, because it needs nothing but outbound HTTPS, and calls the switch
 * what the More settings toggle calls it.
 */
describe("the guide's two ways for messages to reach OneUptime", () => {
  const POLL_SWITCH: string = "Poll Telegram for Messages";

  const settingsPage: string = fs.readFileSync(
    path.join(
      __dirname,
      "..",
      "..",
      "..",
      "..",
      "App",
      "FeatureSet",
      "AdminDashboard",
      "src",
      "Pages",
      "Settings",
      "Telegram",
      "Index.tsx",
    ),
    "utf8",
  );

  const section: string =
    guide.split("\n### ").find((candidate: string): boolean => {
      return candidate.startsWith("4. How Telegram reaches OneUptime");
    }) || "";

  test("offers polling before the optional webhook section", () => {
    const polling: number = section.indexOf(
      "#### Poll Telegram for Messages (recommended)",
    );
    const webhook: number = section.indexOf("#### Webhook (optional)");

    expect(polling).toBeGreaterThan(-1);
    expect(webhook).toBeGreaterThan(polling);
  });

  test("says polling needs nothing to reach the server, and no webhook secret", () => {
    const polling: string = section.substring(
      0,
      section.indexOf("#### Webhook"),
    );

    expect(polling).toContain(`Leave **${POLL_SWITCH}** on`);
    expect(polling).toContain("over outbound HTTPS");
    expect(polling).toContain("nothing has to reach this server");
    expect(polling).toContain("no webhook secret");
    // The poller removes a webhook, which stops getUpdates: the guide says so.
    expect(polling).toContain("OneUptime removes it");
  });

  test("points webhook users to More settings and one-click Register Webhook", () => {
    const webhook: string = section.substring(section.indexOf("#### Webhook"));

    expect(webhook).toContain("**More settings**");
    expect(webhook).toContain(`turn **${POLL_SWITCH}** off`);
    expect(webhook).toContain("**Register Webhook**");
  });

  test("names the switch the way the settings page titles it and keeps webhook controls hidden while polling", () => {
    expect(settingsPage).toContain(`title: "${POLL_SWITCH}",`);
    expect(settingsPage).toContain(
      'nextData["telegramPollForUpdates"] = true;',
    );
    expect(settingsPage).toContain("enablePolling: true,");
    expect(settingsPage).toContain('data-testid="telegram-webhook-panel"');
    expect(settingsPage).toContain('dataTestId="telegram-toggle-manual-curl"');
  });
});
