import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";
import { cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import { Location } from "react-router-dom";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import NavBarItem from "../../../UI/Components/Navbar/NavBarItem";
import Navigation from "../../../UI/Utils/Navigation";
import StatusPageNavBar from "../../../../App/FeatureSet/StatusPage/src/Components/NavBar/NavBar";
import StatusPageFooter, {
  FOOTER_LINKS_CLASS_NAME,
} from "../../../../App/FeatureSet/StatusPage/src/Components/Footer/Footer";
import englishLocale from "../../../../App/FeatureSet/StatusPage/src/Locales/en.json";
import StatusPageInTab from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageInTab";
import { getJestSpyOn } from "../../Spy";

const STATUS_PAGE_SRC: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "StatusPage",
  "src",
);

const STATUS_PAGE_ID: string = "11111111-1111-4111-8111-111111111111";

const INDIGO_CLASS_PATTERN: RegExp = /\b(?:[\w-]+:)*indigo-\d{2,3}\b/;
const SOURCE_FILE_PATTERN: RegExp = /\.tsx?$/;

const listTsFiles: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  const results: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      if (entry.name === "Server" || entry.name === "Locales") {
        continue;
      }

      results.push(...listTsFiles(fullPath));
      continue;
    }

    if (SOURCE_FILE_PATTERN.test(entry.name)) {
      results.push(fullPath);
    }
  }

  return results;
};

const stripComments: (source: string) => string = (source: string): string => {
  return source.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\/\/.*$/gm, " ");
};

const translation: i18n = createInstance();

beforeAll(async () => {
  await translation.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: englishLocale },
    },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  StatusPageInTab.set(STATUS_PAGE_ID);
  Navigation.setLocation({
    pathname: "/",
    search: "",
    hash: "",
    state: null,
    key: "test",
  } as Location);
  getJestSpyOn(Navigation, "navigate").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  StatusPageInTab.set(null);
  jest.restoreAllMocks();
});

describe("Status Page universal neutral branding (no OneUptime indigo leaks)", () => {
  test("StatusPage TypeScript sources contain no hardcoded indigo utility classes", () => {
    const files: Array<string> = listTsFiles(STATUS_PAGE_SRC);

    expect(files.length).toBeGreaterThan(60);

    const offenders: Array<string> = [];

    for (const file of files) {
      const code: string = stripComments(fs.readFileSync(file, "utf8"));

      if (INDIGO_CLASS_PATTERN.test(code)) {
        offenders.push(path.relative(STATUS_PAGE_SRC, file));
      }
    }

    expect(offenders).toEqual([]);
  });

  test("StatusPage Index imports StatusPageNeutral.css after Theme.css and scopes every rule to html[data-status-page-theme]", () => {
    const indexSource: string = stripComments(
      fs.readFileSync(path.join(STATUS_PAGE_SRC, "Index.tsx"), "utf8"),
    );
    const themeImportIndex: number = indexSource.indexOf(
      'import "Common/UI/Styles/Theme.css";',
    );
    const neutralImportIndex: number = indexSource.indexOf(
      'import "./Styles/StatusPageNeutral.css";',
    );
    const themesImportIndex: number = indexSource.indexOf(
      'import "./Styles/StatusPageThemes.css";',
    );

    expect(themeImportIndex).toBeGreaterThan(-1);
    expect(neutralImportIndex).toBeGreaterThan(themeImportIndex);
    expect(themesImportIndex).toBeGreaterThan(neutralImportIndex);

    for (const cssFile of ["StatusPageNeutral.css", "StatusPageThemes.css"]) {
      const cssSource: string = stripComments(
        fs.readFileSync(path.join(STATUS_PAGE_SRC, "Styles", cssFile), "utf8"),
      );
      /*
       * Strip @keyframes blocks (which are namespaced animations, not selectors)
       * and unwrap @media wrappers so selectors inside media queries are checked
       * with the same html[data-status-page-theme] scoping requirement.
       */
      const withoutKeyframes: string = cssSource.replace(
        /@keyframes\s+[\w-]+\s*\{[^{}]*(?:\{[^{}]*\}[^{}]*)*\}/g,
        "",
      );
      const unwrappedMedia: string = withoutKeyframes.replace(
        /@media[^{]+\{([\s\S]*?\})\s*\}/g,
        "$1",
      );
      const ruleHeaders: Array<string> = unwrappedMedia
        .split("}")
        .map((block: string): string => {
          return (block.split("{")[0] || "").trim();
        })
        .filter((header: string): boolean => {
          return header.length > 0;
        });

      expect(ruleHeaders.length).toBeGreaterThan(10);

      for (const header of ruleHeaders) {
        const selectors: Array<string> = header
          .split(",")
          .map((selector: string): string => {
            return selector.trim();
          })
          .filter((selector: string): boolean => {
            return selector.length > 0;
          });

        for (const selector of selectors) {
          // Every selector must stay scoped to public status pages so Dashboard/Accounts keep their branding.
          if (selector.startsWith("html[data-status-page-theme]")) {
            continue;
          }
          // Continuation lines inside :is(...) carry no html prefix of their own.
          expect(header.startsWith("html[data-status-page-theme]")).toBe(true);
        }
      }
    }
  });

  test("NavBarItem uses indigo by default (Dashboard) and neutral tones when isNeutral is set", () => {
    const { rerender } = render(
      <NavBarItem
        id="brand-item"
        title="Overview"
        isTitleTranslated={true}
        icon={IconProp.CheckCircle}
        route={new Route("/")}
        isActive={true}
      />,
    );

    const brandLink: HTMLElement = document.getElementById("brand-item")!;
    expect(brandLink).toHaveClass("bg-indigo-50", "text-indigo-700");

    rerender(
      <NavBarItem
        id="neutral-item"
        title="Overview"
        isTitleTranslated={true}
        icon={IconProp.CheckCircle}
        route={new Route("/")}
        isActive={true}
        isNeutral={true}
      />,
    );

    const neutralLink: HTMLElement = document.getElementById("neutral-item")!;
    expect(neutralLink).not.toHaveClass("bg-indigo-50");
    expect(neutralLink).not.toHaveClass("text-indigo-700");
    expect(neutralLink).toHaveClass(
      "bg-gray-100",
      "text-gray-900",
      "font-semibold",
    );
  });

  test("StatusPageNavBar renders a single unified underline tab bar with zero indigo classes", () => {
    render(
      <I18nextProvider i18n={translation}>
        <StatusPageNavBar
          show={true}
          isPreview={false}
          isPrivateStatusPage={false}
          enableEmailSubscribers={true}
          enableSMSSubscribers={false}
          showIncidentsOnStatusPage={true}
          showAnnouncementsOnStatusPage={true}
          showScheduledMaintenanceEventsOnStatusPage={true}
          showSubscriberPageOnStatusPage={true}
        />
      </I18nextProvider>,
    );

    const overviewItem: HTMLElement = document.getElementById(
      "overview-nav-bar-item",
    )!;
    expect(overviewItem).toHaveAttribute("aria-current", "page");
    expect(overviewItem).toHaveClass(
      "border-gray-900",
      "text-gray-900",
      "font-semibold",
    );
    expect(overviewItem.className).not.toMatch(/indigo/);
    expect(screen.queryByTestId("mobile-nav-toggle")).toBeNull();
  });

  test.each([
    ["incident detail", "/incidents/inc-123", false, "incidents-nav-bar-item"],
    [
      "announcement detail",
      "/announcements/ann-123",
      false,
      "announcements-nav-bar-item",
    ],
    [
      "scheduled event detail",
      "/scheduled-events/evt-123",
      false,
      "scheduled-events-nav-bar-item",
    ],
    [
      "preview incident detail",
      `/status-page/${STATUS_PAGE_ID}/incidents/inc-123`,
      true,
      "incidents-nav-bar-item",
    ],
  ])(
    "StatusPageNavBar keeps the parent section active on %s pages",
    (
      _label: string,
      pathname: string,
      isPreview: boolean,
      expectedActiveId: string,
    ) => {
      Navigation.setLocation({
        pathname,
        search: "",
        hash: "",
        state: null,
        key: "test",
      } as Location);

      render(
        <I18nextProvider i18n={translation}>
          <StatusPageNavBar
            show={true}
            isPreview={isPreview}
            isPrivateStatusPage={false}
            enableEmailSubscribers={true}
            enableSMSSubscribers={false}
            showIncidentsOnStatusPage={true}
            showAnnouncementsOnStatusPage={true}
            showScheduledMaintenanceEventsOnStatusPage={true}
            showSubscriberPageOnStatusPage={true}
          />
        </I18nextProvider>,
      );

      const expectedActiveItem: HTMLElement =
        document.getElementById(expectedActiveId)!;
      const overviewItem: HTMLElement = document.getElementById(
        "overview-nav-bar-item",
      )!;

      expect(expectedActiveItem).toHaveAttribute("aria-current", "page");
      expect(expectedActiveItem).toHaveClass(
        "border-gray-900",
        "text-gray-900",
        "font-semibold",
      );
      expect(overviewItem).not.toHaveAttribute("aria-current", "page");
    },
  );

  test("StatusPageNavBar scrolls the active tab into view for narrow horizontal strips", () => {
    const scrollIntoViewMock: Mock<
      typeof HTMLElement.prototype.scrollIntoView
    > = jest.fn<typeof HTMLElement.prototype.scrollIntoView>();
    const originalScrollIntoView: typeof HTMLElement.prototype.scrollIntoView =
      HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = scrollIntoViewMock;

    try {
      Navigation.setLocation({
        pathname: "/subscribe/email",
        search: "",
        hash: "",
        state: null,
        key: "test",
      } as Location);

      render(
        <I18nextProvider i18n={translation}>
          <StatusPageNavBar
            show={true}
            isPreview={false}
            isPrivateStatusPage={false}
            enableEmailSubscribers={true}
            enableSMSSubscribers={false}
            showIncidentsOnStatusPage={true}
            showAnnouncementsOnStatusPage={true}
            showScheduledMaintenanceEventsOnStatusPage={true}
            showSubscriberPageOnStatusPage={true}
          />
        </I18nextProvider>,
      );

      expect(scrollIntoViewMock).toHaveBeenCalledWith({
        behavior: "auto",
        inline: "center",
        block: "nearest",
      });
    } finally {
      HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
    }
  });

  test("StatusPageFooter wraps links compactly on mobile instead of stacking vertically", () => {
    const { container } = render(
      <I18nextProvider i18n={translation}>
        <StatusPageFooter
          links={[
            { title: "Privacy", to: new Route("/privacy") },
            { title: "Terms", to: new Route("/terms") },
          ]}
          copyright="2026 Acme"
          isPrivateStatusPage={false}
          isPreview={false}
        />
      </I18nextProvider>,
    );

    const linksRow: Element | null =
      container.querySelector("footer .flex-wrap");
    expect(linksRow).not.toBeNull();
    expect(linksRow!.className).toBe(FOOTER_LINKS_CLASS_NAME);
    expect(linksRow!.className).not.toContain("flex-col");
  });
});
