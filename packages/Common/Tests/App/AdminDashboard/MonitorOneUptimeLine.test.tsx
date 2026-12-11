import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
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
 * Health landing page of every edition ends with a quiet line that opens it
 * (#13558), where a card with two buttons stood:
 *
 *   - titled as the docs page is, with what that page covers, and a link
 *     that opens it in a new tab;
 *   - the page it opens is one the docs serve;
 *   - in the landing page's footer whatever the server answers, since it
 *     reads nothing itself;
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

// The page's frame: what is in it is what is read here.
jest.mock("../../../UI/Components/Page/Page", () => {
  const react: typeof import("react") = jest.requireActual(
    "react",
  ) as typeof import("react");

  return {
    __esModule: true,
    default: (props: { children?: React.ReactNode }): ReactElement => {
      return react.createElement(
        "main",
        { "data-testid": "page" },
        props.children,
      );
    },
  };
});

import MonitorOneUptimeLine, {
  MONITOR_ONEUPTIME_COPY,
  MONITOR_ONEUPTIME_GUIDE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/MonitorOneUptimeLine";
import HealthLanding from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Index";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import { withNoBreakSpacesInLocale } from "../../../Types/NoBreakSpaces";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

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

// Every sentence the line looks up, by its English key.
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

// The line's links, by their words.
function linkNamed(name: string): HTMLElement {
  return within(screen.getByTestId("monitor-oneuptime-line")).getByRole(
    "link",
    { name: name },
  );
}

beforeEach(() => {
  mockGet.mockReset();
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the Monitor OneUptime line", () => {
  test("is titled as the docs page is, and says what that page covers", async () => {
    await renderIn("en", <MonitorOneUptimeLine />);

    const line: HTMLElement = screen.getByTestId("monitor-oneuptime-line");

    expect(line).toHaveTextContent(MONITOR_ONEUPTIME_COPY.title);
    expect(line).toHaveTextContent(MONITOR_ONEUPTIME_COPY.description);

    const page: string = fs.readFileSync(
      docsPageFile(MONITOR_ONEUPTIME_GUIDE),
      "utf8",
    );

    expect(page.split("\n")[0]).toBe(`# ${MONITOR_ONEUPTIME_COPY.title}`);
  });

  test("opens the docs page in a new tab", async () => {
    await renderIn("en", <MonitorOneUptimeLine />);

    const guide: HTMLElement = linkNamed(MONITOR_ONEUPTIME_COPY.readTheGuide);

    expect(guide).toHaveAttribute("href", MONITOR_ONEUPTIME_GUIDE);
    expect(guide).toHaveAttribute("target", "_blank");
    expect(MONITOR_ONEUPTIME_GUIDE).toBe("/docs/self-hosted/monitor-oneuptime");
    expect(fs.existsSync(docsPageFile(MONITOR_ONEUPTIME_GUIDE))).toBe(true);
  });

  test("asks the server nothing", async () => {
    await renderIn("en", <MonitorOneUptimeLine />);

    expect(mockGet).not.toHaveBeenCalled();
  });

  // #12833: a project on this server watches it, set up in one click.
  test("on a self-hosted OneUptime, opens Settings > Monitor This OneUptime, in the same tab", async () => {
    await renderIn("en", <MonitorOneUptimeLine isBillingEnabled={false} />);

    const settings: HTMLElement = linkNamed(
      MONITOR_ONEUPTIME_COPY.monitorThisOneUptime,
    );

    expect(settings).toHaveAttribute(
      "href",
      RouteMap[PageMap.SETTINGS_SELF_MONITORING]!.toString(),
    );
    expect(settings).not.toHaveAttribute("target");
  });

  test("on OneUptime Cloud, which its own team watches, offers only the guide", async () => {
    await renderIn("en", <MonitorOneUptimeLine isBillingEnabled={true} />);

    expect(
      within(screen.getByTestId("monitor-oneuptime-line")).getAllByRole("link"),
    ).toEqual([linkNamed(MONITOR_ONEUPTIME_COPY.readTheGuide)]);
  });
});

describe("the Health landing page of every edition", () => {
  test("ends with the line, in its footer, which opens the docs page", async () => {
    await renderIn("en", <HealthLanding />);

    const footer: HTMLElement = screen.getByTestId("health-landing-footer");

    expect(
      within(footer).getByTestId("monitor-oneuptime-line"),
    ).toBeInTheDocument();
    expect(linkNamed(MONITOR_ONEUPTIME_COPY.readTheGuide)).toHaveAttribute(
      "href",
      MONITOR_ONEUPTIME_GUIDE,
    );
    // Nothing of the page comes after its footer.
    expect(screen.getByTestId("page").lastElementChild).toBe(footer);
  });

  test("shows it when the server answers nothing at all", async () => {
    mockGet.mockReset();
    mockGet.mockRejectedValue(new Error("The server could not be reached."));

    await renderIn("en", <HealthLanding />);

    expect(screen.getByTestId("monitor-oneuptime-line")).toHaveTextContent(
      MONITOR_ONEUPTIME_COPY.title,
    );
  });
});

describe("the line in every language", () => {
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
      // As the line draws them: French's marks kept with their words.
      const entries: Locale = withNoBreakSpacesInLocale({
        locale: readLocale(locale),
        language: locale,
        english: readLocale("en"),
      }) as Locale;
      const wordOf: (key: string) => string = (key: string): string => {
        return String(entries[key]).replace(/\s+/g, " ");
      };

      await renderIn(locale, <MonitorOneUptimeLine isBillingEnabled={false} />);

      expect(screen.getByTestId("monitor-oneuptime-line")).toHaveTextContent(
        wordOf(MONITOR_ONEUPTIME_COPY.title),
      );
      expect(
        linkNamed(wordOf(MONITOR_ONEUPTIME_COPY.readTheGuide)),
      ).toBeInTheDocument();
      expect(
        linkNamed(wordOf(MONITOR_ONEUPTIME_COPY.monitorThisOneUptime)),
      ).toBeInTheDocument();
    },
  );
});
