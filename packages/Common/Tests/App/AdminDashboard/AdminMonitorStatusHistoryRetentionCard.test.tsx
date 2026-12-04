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
 * HOW LONG THIS SERVER KEEPS ITS MONITORS' STATUS HISTORY (#12211), on
 * Admin Dashboard > Settings > Data Retention, after how long it keeps
 * OneUptime AI's history.
 *
 * The card says what is kept - each monitor's status changes and feed,
 * which uptime and SLOs are worked out from - what always stays - a
 * monitor's current status and its last 90 days - and the length: Forever
 * for an empty one, where every server starts, or "400 days", "2 years",
 * as the daily purge reads it. Its edit form picks Forever or one of the
 * lengths, every one longer than an SLO looks back, and Forever saves what
 * the server stores as empty. It is drawn on OneUptime Cloud too: the
 * length applies wherever it is set. Every word is in every language the
 * Admin Dashboard speaks.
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

// A self-hosted server unless a test says otherwise, whatever config.env says.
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

import LogRetentionCopy, {
  getLogRetentionOptions,
  getLogRetentionText,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/LogRetentionCopy";
import MonitorStatusHistoryRetentionCard from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/MonitorStatusHistoryRetentionCard";
import MonitorStatusHistoryRetentionCopy, {
  MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/MonitorStatusHistoryRetentionCopy";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { withPlainSpaces } from "../../../Types/NoBreakSpaces";
import {
  KEEP_EVERY_LOG,
  getLogRetentionProblem,
  toLogRetentionServerValue,
} from "../../../Types/Retention/LogRetention";
import {
  LONGEST_SLO_WINDOW_IN_DAYS,
  MONITOR_STATUS_HISTORY_RETENTION,
} from "../../../Types/Retention/MonitorStatusHistoryRetention";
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
      <MonitorStatusHistoryRetentionCard />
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
  test("says what is kept, what it is for, and what always stays", async () => {
    await renderIn();

    const card: HTMLElement = screen.getByTestId(
      MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID,
    );

    expect(card).toHaveTextContent(MonitorStatusHistoryRetentionCopy.title);
    expect(card).toHaveTextContent(
      "How long this server keeps each monitor's status changes and feed. Uptime and SLOs are worked out from them.",
    );
    expect(card).toHaveTextContent(
      MonitorStatusHistoryRetentionCopy.statusChangesTitle,
    );
    expect(textOf(card)).toContain(
      "A monitor's current status and last 90 days of changes always stay. Every length keeps what SLOs measure",
    );
  });

  test("reads the length it shows, and nothing else, from the server's settings", async () => {
    await renderIn();

    const request: { select: Record<string, unknown> } = mockGetItem.mock
      .calls[0]![0] as { select: Record<string, unknown> };

    // With the row's id, which every read of a model's details asks for.
    expect(Object.keys(request.select).sort()).toEqual([
      "_id",
      "monitorStatusHistoryRetentionInDays",
    ]);
  });

  test("a server as it starts: Forever", async () => {
    stored = {
      monitorStatusHistoryRetentionInDays: null as unknown as number,
    };

    await renderIn();

    expect(
      screen.getByTestId(MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID),
    ).toHaveTextContent(LogRetentionCopy.forever);
  });

  test("400 days is said in days, and two years in years", async () => {
    stored = { monitorStatusHistoryRetentionInDays: 400 };

    await renderIn();

    expect(
      textOf(screen.getByTestId(MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID)),
    ).toContain("400 days");

    cleanup();
    stored = { monitorStatusHistoryRetentionInDays: 730 };

    await renderIn();

    const card: HTMLElement = screen.getByTestId(
      MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID,
    );

    expect(textOf(card)).toContain("2 years");
    expect(card).not.toHaveTextContent(LogRetentionCopy.forever);
  });

  test("its edit form is titled as its button, and asks for the length", async () => {
    await renderIn();

    const card: HTMLElement = screen.getByTestId(
      MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID,
    );

    fireEvent.click(
      within(card).getByRole("button", {
        name: MonitorStatusHistoryRetentionCopy.editButton,
      }),
    );
    await settle();

    const dialog: HTMLElement = screen.getByRole("dialog");

    expect(dialog).toHaveTextContent(
      MonitorStatusHistoryRetentionCopy.editButton,
    );
    expect(dialog).toHaveTextContent(
      MonitorStatusHistoryRetentionCopy.statusChangesTitle,
    );
  });

  test("a French reader reads it in French", async () => {
    await renderIn("fr");

    const french: Locale = readLocale("fr");
    const card: HTMLElement = screen.getByTestId(
      MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID,
    );

    expect(card).toHaveTextContent(
      french[MonitorStatusHistoryRetentionCopy.title] as string,
    );
    expect(card).toHaveTextContent(french[LogRetentionCopy.forever] as string);
    expect(card).toHaveTextContent(
      french[MonitorStatusHistoryRetentionCopy.statusChangesTitle] as string,
    );
  });

  test("on OneUptime Cloud it is drawn too: the length applies wherever it is set", async () => {
    mockBillingEnabled = true;
    stored = { monitorStatusHistoryRetentionInDays: 1095 };

    await renderIn();

    expect(
      textOf(screen.getByTestId(MONITOR_STATUS_HISTORY_RETENTION_CARD_TEST_ID)),
    ).toContain("3 years");
    expect(mockGetItem).toHaveBeenCalled();
  });
});

describe("the picks", () => {
  test("Forever, then 400 days to five years, shortest first, as the server takes them", () => {
    const options: Array<DropdownOption> = getLogRetentionOptions(
      MONITOR_STATUS_HISTORY_RETENTION,
      ENGLISH,
    );

    expect(
      options.map((option: DropdownOption): unknown => {
        return option.value;
      }),
    ).toEqual([KEEP_EVERY_LOG, 400, 730, 1095, 1825]);
    expect(
      options.map((option: DropdownOption): string => {
        return withPlainSpaces(String(option.label));
      }),
    ).toEqual(["Forever", "400 days", "2 years", "3 years", "5 years"]);

    // Every pick is one the server takes, as it is.
    for (const option of options) {
      expect({
        value: option.value,
        problem: getLogRetentionProblem(
          MONITOR_STATUS_HISTORY_RETENTION,
          option.value,
        ),
      }).toEqual({ value: option.value, problem: null });
    }
  });

  test("no pick is as short as an SLO looks back", () => {
    for (const option of getLogRetentionOptions(
      MONITOR_STATUS_HISTORY_RETENTION,
      ENGLISH,
    )) {
      if (option.value === KEEP_EVERY_LOG) {
        continue;
      }

      expect(option.value as number).toBeGreaterThan(
        LONGEST_SLO_WINDOW_IN_DAYS,
      );
    }
  });

  test("Forever saves what the server stores as empty, and an empty length shows it", () => {
    const forever: DropdownOption = getLogRetentionOptions(
      MONITOR_STATUS_HISTORY_RETENTION,
      ENGLISH,
    )[0] as DropdownOption;

    expect(forever.label).toBe("Forever");
    expect(toLogRetentionServerValue(forever.value)).toBeNull();
    expect(
      getLogRetentionText(MONITOR_STATUS_HISTORY_RETENTION, null, ENGLISH),
    ).toBe(forever.label);
  });

  test("what a length shows is what the purge reads", () => {
    expect(
      withPlainSpaces(
        getLogRetentionText(MONITOR_STATUS_HISTORY_RETENTION, 1825, ENGLISH),
      ),
    ).toBe("5 years");
    // Written straight to the database under the shortest pick: the purge keeps the shortest pick.
    expect(
      withPlainSpaces(
        getLogRetentionText(MONITOR_STATUS_HISTORY_RETENTION, 30, ENGLISH),
      ),
    ).toBe("400 days");
  });
});

describe("where it is", () => {
  test("on Settings > Data Retention, after OneUptime AI's history", () => {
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

    const aiHistory: number = page.indexOf("<AIHistoryRetentionCard />");
    const statusHistory: number = page.indexOf(
      "<MonitorStatusHistoryRetentionCard />",
    );

    expect(aiHistory).toBeGreaterThan(-1);
    expect(statusHistory).toBeGreaterThan(aiHistory);
    expect(page.split("<MonitorStatusHistoryRetentionCard />").length).toBe(2);
  });

  test("its card is drawn whatever the billing, unlike the log cards", () => {
    const card: string = fs.readFileSync(
      path.join(
        ADMIN_DIRECTORY,
        "Pages",
        "Settings",
        "DataRetention",
        "MonitorStatusHistoryRetentionCard.tsx",
      ),
      "utf8",
    );

    expect(card).not.toContain("BILLING_ENABLED");
  });
});

describe("in every language", () => {
  const WORDS: Array<string> = [
    MonitorStatusHistoryRetentionCopy.title,
    MonitorStatusHistoryRetentionCopy.description,
    MonitorStatusHistoryRetentionCopy.editButton,
    MonitorStatusHistoryRetentionCopy.statusChangesTitle,
    MonitorStatusHistoryRetentionCopy.statusChangesDescription,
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
