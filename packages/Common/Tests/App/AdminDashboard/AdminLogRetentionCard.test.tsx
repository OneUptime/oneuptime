import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * HOW LONG THIS SERVER KEEPS ITS NOTIFICATION AND RUN LOGS (#12202), on
 * Admin Dashboard > Settings > Data Retention, with the server's other
 * retention settings.
 *
 * The card says what each kind holds and how long it is kept - "30 days",
 * "1 year", or Forever for an empty length - as the purge reads it; its
 * edit form picks Forever or one of the kind's lengths, and Forever saves
 * what the server stores as empty. It is
 * drawn only on a self-hosted server: OneUptime Cloud's log tables keep
 * their own windows. Every word is in every language the Admin Dashboard
 * speaks.
 */

jest.setTimeout(60000);

const mockGetItem: MockFunction = getJestMockFunction();

let mockBillingEnabled: boolean = false;

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      createOrUpdate: async (): Promise<unknown> => {
        return { data: {} };
      },
      getList: async (): Promise<unknown> => {
        return { data: [], count: 0, skip: 0, limit: 10 };
      },
      count: async (): Promise<number> => {
        return 0;
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

/*
 * A self-hosted server unless a test says otherwise, whatever config.env
 * says: the suites run with BILLING_ENABLED=true, OneUptime Cloud.
 */
jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return mockBillingEnabled;
    },
  });

  return mockedConfig;
});

import LogRetentionCard from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/LogRetentionCard";
import LogRetentionCopy, {
  LOG_RETENTION_CARD_TEST_ID,
  getLogRetentionOptions,
  getLogRetentionText,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/LogRetentionCopy";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { withPlainSpaces } from "../../../Types/NoBreakSpaces";
import {
  KEEP_EVERY_LOG,
  NOTIFICATION_LOG_RETENTION,
  RUN_LOG_RETENTION,
  getLogRetentionProblem,
  toLogRetentionServerValue,
} from "../../../Types/Retention/LogRetention";
import { createTranslator, Translator } from "../../../Types/Translator";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import API from "../../../UI/Utils/API/API";
import UserUtil from "../../../UI/Utils/User";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

const ADMIN_DIRECTORY: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
);

const LOCALES_DIR: string = path.join(ADMIN_DIRECTORY, "Locales");

type Locale = Record<string, unknown>;

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

// The Admin Dashboard's words in `language`, as a page's translator reads them.
function translatorFor(language: string): Translator {
  const locale: Locale = readLocale(language);

  return createTranslator(
    (text: string): string => {
      const value: unknown = locale[text];

      return typeof value === "string" ? value : text;
    },
    language,
    { drawsOnPage: true },
  );
}

const ENGLISH: Translator = translatorFor("en");

let stored: Partial<GlobalConfig> = {};

async function settle(): Promise<void> {
  for (let index: number = 0; index < 20; index++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function renderIn(locale: string = "en"): Promise<void> {
  const translation: i18n = createInstance();

  await translation.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [locale]: { translation: readLocale(locale) },
    },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={translation}>
      <LogRetentionCard />
    </I18nextProvider>,
  );

  await settle();
}

// What a reader reads, without the spaces held to a number.
function textOf(element: HTMLElement): string {
  return withPlainSpaces(element.textContent || "");
}

beforeEach(() => {
  mockBillingEnabled = false;
  stored = {};
  mockGetItem.mockReset();
  mockGetItem.mockImplementation(async (): Promise<unknown> => {
    const item: GlobalConfig = new GlobalConfig();
    Object.assign(item, stored);
    return item;
  });

  getJestSpyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);
  getJestSpyOn(API, "fetch").mockImplementation(async (): Promise<unknown> => {
    return new HTTPErrorResponse(500, { message: "Not in this test." }, {});
  });
});

afterEach(() => {
  cleanup();
});

describe("the card", () => {
  test("says what each kind holds, and that older logs go for good", async () => {
    stored = {
      notificationLogRetentionInDays: 30,
      runLogRetentionInDays: 90,
    };

    await renderIn();

    const card: HTMLElement = screen.getByTestId(LOG_RETENTION_CARD_TEST_ID);

    expect(card).toHaveTextContent(LogRetentionCopy.title);
    expect(card).toHaveTextContent("can't be brought back");
    expect(card).toHaveTextContent(LogRetentionCopy.notificationLogsTitle);
    expect(card).toHaveTextContent("emails, SMS, calls, push notifications");
    expect(card).toHaveTextContent(LogRetentionCopy.runLogsTitle);
    expect(card).toHaveTextContent("Workflow runs, on-call policy runs");
  });

  test("reads the two lengths it shows, and nothing else, from the server's settings", async () => {
    await renderIn();

    const request: { select: Record<string, unknown> } = mockGetItem.mock
      .calls[0]![0] as { select: Record<string, unknown> };

    expect(request.select).toMatchObject({
      notificationLogRetentionInDays: true,
      runLogRetentionInDays: true,
    });
    // With the row's id, which every read of a model's details asks for.
    expect(Object.keys(request.select).sort()).toEqual([
      "_id",
      "notificationLogRetentionInDays",
      "runLogRetentionInDays",
    ]);
  });

  test("a server as it starts: 30 days of notification logs and 90 days of run logs", async () => {
    stored = {
      notificationLogRetentionInDays: 30,
      runLogRetentionInDays: 90,
    };

    await renderIn();

    const card: HTMLElement = screen.getByTestId(LOG_RETENTION_CARD_TEST_ID);

    expect(textOf(card)).toContain("30 days");
    expect(textOf(card)).toContain("90 days");
    expect(card).not.toHaveTextContent(LogRetentionCopy.forever);
  });

  test("a length of a year or more is said in years, and an empty one as Forever", async () => {
    // No notification log length: the server's row holds none, an empty one.
    stored = {
      runLogRetentionInDays: 1095,
    };

    await renderIn();

    const card: HTMLElement = screen.getByTestId(LOG_RETENTION_CARD_TEST_ID);

    expect(card).toHaveTextContent(LogRetentionCopy.forever);
    expect(textOf(card)).toContain("3 years");
  });

  test("its edit form is titled as its button, and asks for both lengths", async () => {
    stored = {
      notificationLogRetentionInDays: 30,
      runLogRetentionInDays: 90,
    };

    await renderIn();

    const card: HTMLElement = screen.getByTestId(LOG_RETENTION_CARD_TEST_ID);

    fireEvent.click(
      within(card).getByRole("button", { name: LogRetentionCopy.editButton }),
    );
    await settle();

    const dialog: HTMLElement = screen.getByRole("dialog");

    expect(dialog).toHaveTextContent(LogRetentionCopy.editButton);
    expect(dialog).toHaveTextContent(LogRetentionCopy.notificationLogsTitle);
    expect(dialog).toHaveTextContent(LogRetentionCopy.runLogsTitle);
  });

  test("a German reader reads it in German", async () => {
    stored = {
      notificationLogRetentionInDays: null as unknown as number,
      runLogRetentionInDays: 90,
    };

    await renderIn("de");

    const german: Locale = readLocale("de");
    const card: HTMLElement = screen.getByTestId(LOG_RETENTION_CARD_TEST_ID);

    expect(card).toHaveTextContent(german[LogRetentionCopy.title] as string);
    expect(card).toHaveTextContent(german[LogRetentionCopy.forever] as string);
    expect(card).toHaveTextContent(
      german[LogRetentionCopy.runLogsTitle] as string,
    );
  });

  test("on OneUptime Cloud it is not drawn: the log tables keep their own windows", async () => {
    mockBillingEnabled = true;

    await renderIn();

    expect(screen.queryByTestId(LOG_RETENTION_CARD_TEST_ID)).toBeNull();
    expect(mockGetItem).not.toHaveBeenCalled();
  });
});

describe("the picks", () => {
  test("Forever, then each kind's lengths, shortest first, as the server takes them", () => {
    for (const policy of [NOTIFICATION_LOG_RETENTION, RUN_LOG_RETENTION]) {
      expect(
        getLogRetentionOptions(policy, ENGLISH).map(
          (option: DropdownOption): unknown => {
            return option.value;
          },
        ),
      ).toEqual([KEEP_EVERY_LOG, ...policy.choicesInDays]);

      // Every pick is one the server takes, as it is.
      for (const option of getLogRetentionOptions(policy, ENGLISH)) {
        expect({
          value: option.value,
          problem: getLogRetentionProblem(policy, option.value),
        }).toEqual({ value: option.value, problem: null });
      }
    }
  });

  test("Forever is a pick of its own, and saves what the server stores as empty", () => {
    for (const policy of [NOTIFICATION_LOG_RETENTION, RUN_LOG_RETENTION]) {
      const forever: DropdownOption = getLogRetentionOptions(
        policy,
        ENGLISH,
      )[0] as DropdownOption;

      expect(forever.label).toBe("Forever");
      expect(toLogRetentionServerValue(forever.value)).toBeNull();
      // What an empty length shows is the pick that saves one.
      expect(getLogRetentionText(policy, null, ENGLISH)).toBe(forever.label);
    }
  });

  test("Forever is in the reader's language, as the card says it", () => {
    const german: Locale = readLocale("de");
    const forever: DropdownOption = getLogRetentionOptions(
      RUN_LOG_RETENTION,
      translatorFor("de"),
    )[0] as DropdownOption;

    expect(forever.label).toBe(german[LogRetentionCopy.forever]);
    expect(forever.label).not.toBe(LogRetentionCopy.forever);
  });

  test("in the page's words for a length: days under a year, then years", () => {
    expect(
      getLogRetentionOptions(NOTIFICATION_LOG_RETENTION, ENGLISH).map(
        (option: DropdownOption): string => {
          return withPlainSpaces(String(option.label));
        },
      ),
    ).toEqual([
      "Forever",
      "7 days",
      "14 days",
      "30 days",
      "60 days",
      "90 days",
      "180 days",
      "1 year",
    ]);
    expect(
      getLogRetentionOptions(RUN_LOG_RETENTION, ENGLISH).map(
        (option: DropdownOption): string => {
          return withPlainSpaces(String(option.label));
        },
      ),
    ).toEqual([
      "Forever",
      "90 days",
      "180 days",
      "1 year",
      "2 years",
      "3 years",
    ]);
  });

  test("what a length shows is what the purge reads", () => {
    expect(getLogRetentionText(RUN_LOG_RETENTION, null, ENGLISH)).toBe(
      "Forever",
    );
    expect(getLogRetentionText(RUN_LOG_RETENTION, 0, ENGLISH)).toBe("Forever");
    expect(
      withPlainSpaces(getLogRetentionText(RUN_LOG_RETENTION, 180, ENGLISH)),
    ).toBe("180 days");
    // Written straight to the database under the shortest pick: the purge keeps the shortest pick.
    expect(
      withPlainSpaces(
        getLogRetentionText(NOTIFICATION_LOG_RETENTION, 3, ENGLISH),
      ),
    ).toBe("7 days");
  });
});

describe("where it is", () => {
  test("on Settings > Data Retention, after the server's limits on resolved alerts", () => {
    const page: string = fs.readFileSync(
      path.join(
        ADMIN_DIRECTORY,
        "Pages",
        "Settings",
        "DataRetention",
        "Index.tsx",
      ),
      "utf8",
    );

    const alerts: number = page.indexOf(
      "<ResolvedRecordRetentionLimitsCard copy={ALERT_RETENTION_LIMITS_COPY} />",
    );
    const logs: number = page.indexOf("<LogRetentionCard />");

    expect(alerts).toBeGreaterThan(-1);
    expect(logs).toBeGreaterThan(alerts);
    expect(page.split("<LogRetentionCard />").length).toBe(2);
  });
});

describe("in every language", () => {
  const WORDS: Array<string> = [
    LogRetentionCopy.title,
    LogRetentionCopy.description,
    LogRetentionCopy.editButton,
    LogRetentionCopy.notificationLogsTitle,
    LogRetentionCopy.notificationLogsDescription,
    LogRetentionCopy.runLogsTitle,
    LogRetentionCopy.runLogsDescription,
    LogRetentionCopy.forever,
  ];

  test("English holds every word as itself", () => {
    const english: Locale = readLocale("en");

    for (const word of WORDS) {
      expect(english[word]).toBe(word);
    }
  });

  test.each(
    ADMIN_DASHBOARD_LANGUAGES.map((code: string) => {
      return [code];
    }),
  )("%s words every one of them", (code: string) => {
    const locale: Locale = readLocale(code);

    for (const word of WORDS) {
      expect(locale[word]).toBeTruthy();
      expect(locale[word]).not.toBe(word);
    }
  });

  test.each(
    ADMIN_DASHBOARD_LANGUAGES.map((code: string) => {
      return [code];
    }),
  )(
    "%s calls Notification Logs what its Dashboard calls them",
    (code: string) => {
      const dashboard: Locale = JSON.parse(
        fs.readFileSync(
          path.join(
            ADMIN_DIRECTORY,
            "..",
            "..",
            "Dashboard",
            "src",
            "Locales",
            `${code}.json`,
          ),
          "utf8",
        ),
      ) as Locale;

      expect(readLocale(code)[LogRetentionCopy.notificationLogsTitle]).toBe(
        dashboard[LogRetentionCopy.notificationLogsTitle],
      );
    },
  );
});
