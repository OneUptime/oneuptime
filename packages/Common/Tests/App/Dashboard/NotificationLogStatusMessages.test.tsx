import "@testing-library/jest-dom";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import i18next from "i18next";
import React, { FunctionComponent } from "react";
import { initReactI18next } from "react-i18next";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ObjectID from "../../../Types/ObjectID";
import ProjectUtil from "../../../UI/Utils/Project";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

/*
 * WHAT BECAME OF A MESSAGE, IN ITS LOG (#22215).
 *
 * View Status Message of the project's logs of SMS messages, calls, pushes
 * and the others is where a person looks when a phone stayed quiet. It was
 * the server's own line in every language, and could be a database's error.
 * It says the line in the reader's words where there are some, as the
 * on-call logs do (MessageLineWords), and any other as it was written.
 *
 * The tables run as they are and hand their actions to ModelTable, replaced
 * by a recorder; the dialogs are drawn from the Dashboard's own locale files.
 */

jest.mock("../../../UI/Utils/Permission", () => {
  const none: () => Array<never> = () => {
    return [];
  };

  return {
    __esModule: true,
    default: {
      getAllPermissions: none,
      getProjectPermissions: none,
      getGlobalPermissions: none,
    },
  };
});

interface RecordedAction {
  title: string;
  onClick: (item: unknown, onCompleteAction: VoidFunction) => unknown;
}

let actions: Array<RecordedAction> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: { actionButtons: Array<RecordedAction> }) => {
      actions = props.actionButtons;
      return null;
    },
  };
});

import CallLogsTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/CallLogsTable";
import EmailLogsTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/EmailLogsTable";
import PushLogsTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/PushLogsTable";
import SmsLogsTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/SmsLogsTable";
import TelegramLogsTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/TelegramLogsTable";
import WebhookLogsTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/WebhookLogsTable";
import WhatsAppLogsTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/WhatsAppLogsTable";

const LOGS: Array<[string, FunctionComponent]> = [
  ["SMS", SmsLogsTable],
  ["call", CallLogsTable],
  ["push", PushLogsTable],
  ["WhatsApp", WhatsAppLogsTable],
  ["Telegram", TelegramLogsTable],
  ["webhook", WebhookLogsTable],
];

async function readIn(language: string): Promise<void> {
  await i18next.use(initReactI18next).init({
    lng: language,
    fallbackLng: "en",
    resources: {
      [language]: { translation: readDashboardLocale(language) },
      en: { translation: readDashboardLocale("en") },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
  await i18next.changeLanguage(language);
}

beforeEach(async () => {
  actions = [];
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID("22215000-0000-4000-8000-0000000000c1"));
  await readIn("de");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

// The dialog that View Status Message of a log's row opens.
async function openStatusMessage(
  Log: FunctionComponent,
  row: Record<string, unknown>,
): Promise<HTMLElement> {
  render(<Log />);

  const action: RecordedAction | undefined = actions.find(
    (candidate: RecordedAction): boolean => {
      return candidate.title === "View Status Message";
    },
  );

  await act(async () => {
    await action!.onClick(row, () => {});
  });

  return screen.getByRole("dialog");
}

describe.each(LOGS)("the %s log", (_name: string, Log: FunctionComponent) => {
  test("says in the reader's language that OneUptime could not read its database", async () => {
    const dialog: HTMLElement = await openStatusMessage(Log, {
      statusMessage: "OneUptime could not read its database.",
    });

    expect(dialog).toHaveTextContent(
      "OneUptime konnte seine Datenbank nicht lesen.",
    );
  });

  test("shows a provider's own words as they were written", async () => {
    const line: string = "The 'To' number +1555 is not a valid phone number.";
    const dialog: HTMLElement = await openStatusMessage(Log, {
      statusMessage: line,
    });

    expect(dialog).toHaveTextContent(line);
  });

  test("says so when a row has no line", async () => {
    const dialog: HTMLElement = await openStatusMessage(Log, {});

    expect(dialog).toHaveTextContent("Keine Daten");
  });
});

describe("a line the Dashboard has no words for, on a page read from the right", () => {
  test.each([
    ["SMS", SmsLogsTable],
    ["call", CallLogsTable],
  ] as Array<[string, FunctionComponent]>)(
    "keeps its own direction: the %s log",
    async (_name: string, Log: FunctionComponent) => {
      await readIn("fa");

      const line: string = "The 'To' number +1555 is not a valid phone number.";
      const dialog: HTMLElement = await openStatusMessage(Log, {
        statusMessage: line,
      });

      expect(within(dialog).getByText(line)).toHaveAttribute("dir", "ltr");
    },
  );
});

// It keeps a mail service's own answers as they were said (EmailLogReason).
test("the email log says that the database was not read in the reader's language too", async () => {
  const dialog: HTMLElement = await openStatusMessage(EmailLogsTable, {
    statusMessage: "OneUptime could not read its database.",
  });

  expect(dialog).toHaveTextContent(
    "OneUptime konnte seine Datenbank nicht lesen.",
  );
});

test("a WhatsApp message's row gives the provider's ID beside the line", async () => {
  const dialog: HTMLElement = await openStatusMessage(WhatsAppLogsTable, {
    statusMessage: "WhatsApp returned HTTP 503 (tried 3 times).",
    whatsAppMessageId: "wamid.1",
  });

  expect(dialog).toHaveTextContent("WhatsApp hat mit HTTP 503 geantwortet.");
  expect(dialog).toHaveTextContent("Nachrichten-ID: wamid.1");
});
