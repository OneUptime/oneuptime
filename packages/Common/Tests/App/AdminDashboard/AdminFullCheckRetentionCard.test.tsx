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
 * HOW LONG THIS SERVER'S INCIDENTS, ALERTS AND MONITOR STATUS CHANGES KEEP
 * THE CHECK BEHIND THEM IN FULL (#12203), on Admin Dashboard > Settings >
 * Data Retention, after how long it keeps its notification and run logs.
 *
 * The card says what is kept and what a check keeps after the length - its
 * status code, response time and matched criteria, not its response body -
 * and the length: "90 days", "1 year", or Forever for an empty one, as the
 * hourly trim reads it. Its edit form picks Forever or one of the lengths,
 * and Forever saves what the server stores as empty. It is drawn only on a
 * self-hosted server: OneUptime Cloud keeps checks in full for 90 days.
 * Every word is in every language the Admin Dashboard speaks.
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

import FullCheckRetentionCard from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/FullCheckRetentionCard";
import FullCheckRetentionCopy, {
  FULL_CHECK_RETENTION_CARD_TEST_ID,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/FullCheckRetentionCopy";
import LogRetentionCopy, {
  getLogRetentionOptions,
  getLogRetentionText,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/LogRetentionCopy";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { withPlainSpaces } from "../../../Types/NoBreakSpaces";
import {
  getLogRetentionProblem,
  toLogRetentionServerValue,
} from "../../../Types/Retention/LogRetention";
import {
  FULL_CHECK_RETENTION,
  KEEP_EVERY_CHECK_IN_FULL,
} from "../../../Types/Retention/StoredCheckRetention";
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
      <FullCheckRetentionCard />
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
  test("says what is kept, and what a check keeps after the length", async () => {
    stored = { fullCheckRetentionInDays: 90 };

    await renderIn();

    const card: HTMLElement = screen.getByTestId(
      FULL_CHECK_RETENTION_CARD_TEST_ID,
    );

    expect(card).toHaveTextContent(FullCheckRetentionCopy.title);
    expect(card).toHaveTextContent(
      "Incidents, alerts and monitor status changes keep the check behind them",
    );
    expect(card).toHaveTextContent(FullCheckRetentionCopy.fullChecksTitle);
    expect(card).toHaveTextContent(
      "status code, response time and matched criteria, not its response body",
    );
  });

  test("reads the length it shows, and nothing else, from the server's settings", async () => {
    await renderIn();

    const request: { select: Record<string, unknown> } = mockGetItem.mock
      .calls[0]![0] as { select: Record<string, unknown> };

    // With the row's id, which every read of a model's details asks for.
    expect(Object.keys(request.select).sort()).toEqual([
      "_id",
      "fullCheckRetentionInDays",
    ]);
  });

  test("a server as it starts: 90 days", async () => {
    stored = { fullCheckRetentionInDays: 90 };

    await renderIn();

    const card: HTMLElement = screen.getByTestId(
      FULL_CHECK_RETENTION_CARD_TEST_ID,
    );

    expect(textOf(card)).toContain("90 days");
    expect(card).not.toHaveTextContent(LogRetentionCopy.forever);
  });

  test("two years is said in years, and an empty length as Forever", async () => {
    stored = { fullCheckRetentionInDays: 730 };

    await renderIn();

    expect(
      textOf(screen.getByTestId(FULL_CHECK_RETENTION_CARD_TEST_ID)),
    ).toContain("2 years");

    cleanup();
    stored = { fullCheckRetentionInDays: null as unknown as number };

    await renderIn();

    expect(
      screen.getByTestId(FULL_CHECK_RETENTION_CARD_TEST_ID),
    ).toHaveTextContent(LogRetentionCopy.forever);
  });

  test("its edit form is titled as its button, and asks for the length", async () => {
    stored = { fullCheckRetentionInDays: 90 };

    await renderIn();

    const card: HTMLElement = screen.getByTestId(
      FULL_CHECK_RETENTION_CARD_TEST_ID,
    );

    fireEvent.click(
      within(card).getByRole("button", {
        name: FullCheckRetentionCopy.editButton,
      }),
    );
    await settle();

    const dialog: HTMLElement = screen.getByRole("dialog");

    expect(dialog).toHaveTextContent(FullCheckRetentionCopy.editButton);
    expect(dialog).toHaveTextContent(FullCheckRetentionCopy.fullChecksTitle);
  });

  test("a German reader reads it in German", async () => {
    stored = { fullCheckRetentionInDays: null as unknown as number };

    await renderIn("de");

    const german: Locale = readLocale("de");
    const card: HTMLElement = screen.getByTestId(
      FULL_CHECK_RETENTION_CARD_TEST_ID,
    );

    expect(card).toHaveTextContent(
      german[FullCheckRetentionCopy.title] as string,
    );
    expect(card).toHaveTextContent(german[LogRetentionCopy.forever] as string);
    expect(card).toHaveTextContent(
      german[FullCheckRetentionCopy.fullChecksTitle] as string,
    );
  });

  test("on OneUptime Cloud it is not drawn: checks are kept in full for 90 days there", async () => {
    mockBillingEnabled = true;

    await renderIn();

    expect(screen.queryByTestId(FULL_CHECK_RETENTION_CARD_TEST_ID)).toBeNull();
    expect(mockGetItem).not.toHaveBeenCalled();
  });
});

describe("the picks", () => {
  test("Forever, then a month to two years, shortest first, as the server takes them", () => {
    const options: Array<DropdownOption> = getLogRetentionOptions(
      FULL_CHECK_RETENTION,
      ENGLISH,
    );

    expect(
      options.map((option: DropdownOption): unknown => {
        return option.value;
      }),
    ).toEqual([KEEP_EVERY_CHECK_IN_FULL, 30, 90, 180, 365, 730]);
    expect(
      options.map((option: DropdownOption): string => {
        return withPlainSpaces(String(option.label));
      }),
    ).toEqual([
      "Forever",
      "30 days",
      "90 days",
      "180 days",
      "1 year",
      "2 years",
    ]);

    // Every pick is one the server takes, as it is.
    for (const option of options) {
      expect({
        value: option.value,
        problem: getLogRetentionProblem(FULL_CHECK_RETENTION, option.value),
      }).toEqual({ value: option.value, problem: null });
    }
  });

  test("Forever saves what the server stores as empty, and an empty length shows it", () => {
    const forever: DropdownOption = getLogRetentionOptions(
      FULL_CHECK_RETENTION,
      ENGLISH,
    )[0] as DropdownOption;

    expect(forever.label).toBe("Forever");
    expect(toLogRetentionServerValue(forever.value)).toBeNull();
    expect(getLogRetentionText(FULL_CHECK_RETENTION, null, ENGLISH)).toBe(
      forever.label,
    );
  });

  test("what a length shows is what the trim reads", () => {
    expect(getLogRetentionText(FULL_CHECK_RETENTION, 0, ENGLISH)).toBe(
      "Forever",
    );
    expect(
      withPlainSpaces(getLogRetentionText(FULL_CHECK_RETENTION, 180, ENGLISH)),
    ).toBe("180 days");
    // Written straight to the database under the shortest pick: the trim keeps the shortest pick.
    expect(
      withPlainSpaces(getLogRetentionText(FULL_CHECK_RETENTION, 7, ENGLISH)),
    ).toBe("30 days");
  });
});

describe("where it is", () => {
  test("on Settings > Data Retention, after the notification and run logs", () => {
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

    const logs: number = page.indexOf("<LogRetentionCard />");
    const checks: number = page.indexOf("<FullCheckRetentionCard />");

    expect(logs).toBeGreaterThan(-1);
    expect(checks).toBeGreaterThan(logs);
    expect(page.split("<FullCheckRetentionCard />").length).toBe(2);
  });
});

describe("in every language", () => {
  const WORDS: Array<string> = [
    FullCheckRetentionCopy.title,
    FullCheckRetentionCopy.description,
    FullCheckRetentionCopy.editButton,
    FullCheckRetentionCopy.fullChecksTitle,
    FullCheckRetentionCopy.fullChecksDescription,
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
});
