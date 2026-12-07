import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React, { ReactElement } from "react";

/*
 * Notification Logs open on the tab a link asks for (#7374): the verify
 * dialog's "Open Notification Logs", under an SMS code that has not come,
 * opens ?tab=sms, not the Email tab every visit starts on. The first tab
 * is the bare address, and a tab that is not there opens the first.
 */

function stub(testId: string): () => ReactElement {
  const LogTableStub: () => ReactElement = (): ReactElement => {
    return <div data-testid={testId} />;
  };

  return LogTableStub;
}

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/EmailLogsTable",
  () => {
    return { __esModule: true, default: stub("email-logs") };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/SmsLogsTable",
  () => {
    return { __esModule: true, default: stub("sms-logs") };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/WhatsAppLogsTable",
  () => {
    return { __esModule: true, default: stub("whatsapp-logs") };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/TelegramLogsTable",
  () => {
    return { __esModule: true, default: stub("telegram-logs") };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/WebhookLogsTable",
  () => {
    return { __esModule: true, default: stub("webhook-logs") };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/CallLogsTable",
  () => {
    return { __esModule: true, default: stub("call-logs") };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/PushLogsTable",
  () => {
    return { __esModule: true, default: stub("push-logs") };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/WorkspaceLogsTable",
  () => {
    return { __esModule: true, default: stub("workspace-logs") };
  },
);

import NotificationLogsTabs from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/NotificationLogsTabs";
import {
  DEFAULT_NOTIFICATION_LOGS_TAB,
  NOTIFICATION_LOGS_TAB_NAMES,
  NotificationLogsTab,
  getNotificationLogsTabByName,
  getNotificationLogsTabQueryString,
  readNotificationLogsTab,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/NotificationLogsTabQuery";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import { withMeaningKeyAsItsWord } from "../../../Types/MeaningKeys";

const PAGE: string = `/dashboard/${PROJECT_ID}/settings/notification-logs`;

afterEach(() => {
  cleanup();
  goTo(PAGE);
});

async function renderTabs(): Promise<void> {
  await act(async () => {
    render(<NotificationLogsTabs />);
  });
}

function selectedTab(): string {
  return (
    screen
      .getAllByRole("tab")
      .find((tab: HTMLElement): boolean => {
        return tab.getAttribute("aria-selected") === "true";
      })
      ?.textContent?.trim() || ""
  );
}

describe("the tab an address asks for", () => {
  test("is read from its slug, and nothing else", () => {
    expect(readNotificationLogsTab("sms")).toBe(NotificationLogsTab.SMS);
    expect(readNotificationLogsTab("whatsapp")).toBe(
      NotificationLogsTab.WhatsApp,
    );
    expect(readNotificationLogsTab("SMS")).toBeNull();
    expect(readNotificationLogsTab("nonsense")).toBeNull();
    expect(readNotificationLogsTab("")).toBeNull();
    expect(readNotificationLogsTab(null)).toBeNull();
    expect(readNotificationLogsTab(undefined)).toBeNull();
  });

  test("the first tab is the bare address; every other carries ?tab=", () => {
    expect(DEFAULT_NOTIFICATION_LOGS_TAB).toBe(NotificationLogsTab.Email);
    expect(getNotificationLogsTabQueryString(NotificationLogsTab.Email)).toBe(
      "",
    );
    expect(getNotificationLogsTabQueryString(NotificationLogsTab.SMS)).toBe(
      "?tab=sms",
    );
    expect(
      getNotificationLogsTabQueryString(NotificationLogsTab.WhatsApp),
    ).toBe("?tab=whatsapp");
  });

  test("each tab's name (including meaning-keyed Call and Push) maps back to its canonical slug", () => {
    for (const tab of Object.values(NotificationLogsTab)) {
      expect(getNotificationLogsTabByName(NOTIFICATION_LOGS_TAB_NAMES[tab])).toBe(
        tab,
      );
    }

    expect(getNotificationLogsTabByName("Call (phone call)")).toBe(
      NotificationLogsTab.Call,
    );
    expect(getNotificationLogsTabByName("Push (push notification)")).toBe(
      NotificationLogsTab.Push,
    );
    expect(getNotificationLogsTabByName("Unknown")).toBeNull();
  });
});

describe("Notification Logs, opened from a link", () => {
  test("every slug names a tab the page draws, by its name, in its order", async () => {
    goTo(PAGE);
    await renderTabs();

    /*
     * In English: the Call and Push tabs are named by keys that name their
     * meaning (#11418), which English reads as the bare word.
     */
    expect(
      screen.getAllByRole("tab").map((tab: HTMLElement): string => {
        return tab.textContent?.trim() || "";
      }),
    ).toEqual(
      Object.values(NOTIFICATION_LOGS_TAB_NAMES).map(withMeaningKeyAsItsWord),
    );
    expect(
      screen.getAllByRole("tab").map((tab: HTMLElement): string => {
        return tab.textContent?.trim() || "";
      }),
    ).toEqual([
      "Email",
      "SMS",
      "WhatsApp",
      "Telegram",
      "Webhook",
      "Call",
      "Push",
      "Workspace",
    ]);
  });

  test.each([
    ["sms", "SMS", "sms-logs"],
    ["whatsapp", "WhatsApp", "whatsapp-logs"],
    ["call", "Call", "call-logs"],
  ])(
    "?tab=%s opens on %s",
    async (slug: string, tabName: string, testId: string) => {
      goTo(`${PAGE}?tab=${slug}`);
      await renderTabs();

      expect(selectedTab()).toBe(tabName);
      expect(screen.getByTestId(testId)).toBeInTheDocument();
    },
  );

  test("the bare address, and a tab it does not know, open Email", async () => {
    for (const address of [PAGE, `${PAGE}?tab=nonsense`]) {
      goTo(address);
      await renderTabs();

      expect(selectedTab()).toBe("Email");
      expect(screen.getByTestId("email-logs")).toBeInTheDocument();
      cleanup();
    }
  });

  test("switching tabs keeps canonical ?tab= slugs in sync (including Call and Push) and clears on Email", async () => {
    goTo(`${PAGE}?tab=sms`);
    await renderTabs();

    expect(selectedTab()).toBe("SMS");
    expect(window.location.search).toBe("?tab=sms");

    await act(async () => {
      fireEvent.click(screen.getByRole("tab", { name: "Call" }));
    });
    expect(selectedTab()).toBe("Call");
    expect(window.location.search).toBe("?tab=call");

    await act(async () => {
      fireEvent.click(screen.getByRole("tab", { name: "Push" }));
    });
    expect(selectedTab()).toBe("Push");
    expect(window.location.search).toBe("?tab=push");

    await act(async () => {
      fireEvent.click(screen.getByRole("tab", { name: "Email" }));
    });
    expect(selectedTab()).toBe("Email");
    expect(window.location.search).toBe("");
  });
});
