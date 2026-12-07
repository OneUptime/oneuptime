import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * OneUptime Health's way to Monitor OneUptime (#12832).
 *
 * That docs page turns on the telemetry OneUptime sends about itself, says
 * where to send it, and lists every metric and the alerts to start from. The
 * Health landing page of every edition ends with a card that opens it:
 *
 *   - titled as the docs page is, with a line that says what the page
 *     covers, and a button that opens it in a new tab;
 *   - the page it opens is one the docs serve;
 *   - on the landing page whatever the other cards answer, since it reads
 *     nothing itself;
 *   - with its words in every language the Admin Dashboard speaks.
 *
 * The admin API is a stand-in; the locale files and the docs page are the
 * real ones.
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

import MonitorOneUptimeCard, {
  MONITOR_ONEUPTIME_COPY,
  MONITOR_ONEUPTIME_GUIDE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/MonitorOneUptimeCard";
import CommunityHealthOverview from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/CommunityHealthOverview";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import { withNoBreakSpacesInLocale } from "../../../Types/NoBreakSpaces";
import Navigation from "../../../UI/Utils/Navigation";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";
import type { SpyInstance } from "jest-mock";

const APP_DIR: string = path.join(__dirname, "..", "..", "..", "..", "App");

const LOCALES_DIR: string = path.join(
  APP_DIR,
  "FeatureSet",
  "AdminDashboard",
  "src",
  "Locales",
);

const DOCS_CONTENT_DIR: string = path.join(
  APP_DIR,
  "FeatureSet",
  "Docs",
  "Content",
);

const DOCS_PREFIX: string = "/docs/";

// Every sentence the card looks up, by its English key.
const SENTENCES: Array<string> = [
  MONITOR_ONEUPTIME_COPY.title,
  MONITOR_ONEUPTIME_COPY.description,
  MONITOR_ONEUPTIME_COPY.readTheGuide,
  MONITOR_ONEUPTIME_COPY.monitorThisOneUptime,
];

type Locale = Record<string, unknown>;

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

async function instanceFor(locale: string): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [locale]: { translation: readLocale(locale) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function renderIn(locale: string, element: ReactElement): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(<I18nextProvider i18n={instance}>{element}</I18nextProvider>);

  await flush();
}

// The English docs page a path the docs serve is written in.
function docsPageFile(docsPath: string): string {
  return path.join(
    DOCS_CONTENT_DIR,
    "en",
    `${docsPath.slice(DOCS_PREFIX.length)}.md`,
  );
}

// Each window.open the test sees, with its arguments.
function watchWindowOpen(): Array<Array<unknown>> {
  const opened: Array<Array<unknown>> = [];

  jest
    .spyOn(window, "open")
    .mockImplementation((...args: Array<unknown>): null => {
      opened.push(args);
      return null;
    });

  return opened;
}

beforeEach(() => {
  mockGet.mockReset();
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the Monitor OneUptime card", () => {
  test("is titled as the docs page is, and says what that page covers", async () => {
    await renderIn("en", <MonitorOneUptimeCard />);

    expect(screen.getByText(MONITOR_ONEUPTIME_COPY.title)).toBeInTheDocument();
    expect(
      screen.getByText(MONITOR_ONEUPTIME_COPY.description),
    ).toBeInTheDocument();

    const page: string = fs.readFileSync(
      docsPageFile(MONITOR_ONEUPTIME_GUIDE),
      "utf8",
    );

    expect(page.split("\n")[0]).toBe(`# ${MONITOR_ONEUPTIME_COPY.title}`);
  });

  test("opens the docs page in a new tab", async () => {
    const opened: Array<Array<unknown>> = watchWindowOpen();

    await renderIn("en", <MonitorOneUptimeCard />);

    fireEvent.click(
      screen.getByRole("button", { name: MONITOR_ONEUPTIME_COPY.readTheGuide }),
    );

    expect(opened).toEqual([[MONITOR_ONEUPTIME_GUIDE, "_blank"]]);
    expect(MONITOR_ONEUPTIME_GUIDE).toBe("/docs/self-hosted/monitor-oneuptime");
    expect(fs.existsSync(docsPageFile(MONITOR_ONEUPTIME_GUIDE))).toBe(true);
  });

  test("asks the server nothing", async () => {
    await renderIn("en", <MonitorOneUptimeCard />);

    expect(mockGet).not.toHaveBeenCalled();
  });

  // #12833: a project on this server watches it, set up in one click.
  test("on a self-hosted OneUptime, opens Settings > Monitor This OneUptime", async () => {
    const navigate: SpyInstance<typeof Navigation.navigate> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {
        return;
      });

    await renderIn("en", <MonitorOneUptimeCard isBillingEnabled={false} />);

    fireEvent.click(
      screen.getByRole("button", {
        name: MONITOR_ONEUPTIME_COPY.monitorThisOneUptime,
      }),
    );

    expect(navigate).toHaveBeenCalledTimes(1);
    expect(String(navigate.mock.calls[0]![0])).toBe(
      RouteMap[PageMap.SETTINGS_SELF_MONITORING]!.toString(),
    );
  });

  test("on OneUptime Cloud, which its own team watches, offers only the guide", async () => {
    await renderIn("en", <MonitorOneUptimeCard isBillingEnabled={true} />);

    expect(
      screen.queryByRole("button", {
        name: MONITOR_ONEUPTIME_COPY.monitorThisOneUptime,
      }),
    ).toBeNull();
    expect(
      screen.getByRole("button", { name: MONITOR_ONEUPTIME_COPY.readTheGuide }),
    ).toBeInTheDocument();
  });
});

describe("the Health landing page of every edition", () => {
  test("shows the card, which opens the docs page", async () => {
    const opened: Array<Array<unknown>> = watchWindowOpen();

    await renderIn("en", <CommunityHealthOverview />);

    expect(screen.getByText(MONITOR_ONEUPTIME_COPY.title)).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: MONITOR_ONEUPTIME_COPY.readTheGuide }),
    );

    expect(opened).toEqual([[MONITOR_ONEUPTIME_GUIDE, "_blank"]]);
  });

  test("shows it when the server answers nothing at all", async () => {
    mockGet.mockReset();
    mockGet.mockRejectedValue(new Error("The server could not be reached."));

    await renderIn("en", <CommunityHealthOverview />);

    expect(screen.getByText(MONITOR_ONEUPTIME_COPY.title)).toBeInTheDocument();
  });
});

describe("the card in every language", () => {
  test("English has every key, as written", () => {
    const english: Locale = readLocale("en");

    for (const sentence of SENTENCES) {
      expect([sentence, english[sentence]]).toEqual([sentence, sentence]);
    }
  });

  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has words for every sentence",
    (locale: string) => {
      const entries: Locale = readLocale(locale);

      for (const sentence of SENTENCES) {
        const value: unknown = entries[sentence];

        expect([sentence, typeof value]).toEqual([sentence, "string"]);
        expect([sentence, (value as string).trim().length > 0]).toEqual([
          sentence,
          true,
        ]);
      }
    },
  );

  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "renders in %s",
    async (locale: string) => {
      // As the card draws them: French's marks kept with their words.
      const entries: Locale = withNoBreakSpacesInLocale({
        locale: readLocale(locale),
        language: locale,
        english: readLocale("en"),
      }) as Locale;

      await renderIn(locale, <MonitorOneUptimeCard />);

      expect(
        screen.getByText(
          String(entries[MONITOR_ONEUPTIME_COPY.title]).replace(/\s+/g, " "),
        ),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("button", {
          name: String(entries[MONITOR_ONEUPTIME_COPY.readTheGuide]).replace(
            /\s+/g,
            " ",
          ),
        }),
      ).toBeInTheDocument();
    },
  );
});
