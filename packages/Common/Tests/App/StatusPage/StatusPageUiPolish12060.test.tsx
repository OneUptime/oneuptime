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
import { act, cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import File from "../../../Models/DatabaseModels/File";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import Color from "../../../Types/Color";
import MimeType from "../../../Types/File/MimeType";
import StatusPageTheme from "../../../Types/StatusPage/StatusPageTheme";
import Navigation from "../../../UI/Utils/Navigation";
import StatusPageFooter, {
  FOOTER_LINKS_CLASS_NAME,
  FOOTER_VISITOR_CONTROLS_TEST_ID,
} from "../../../../App/FeatureSet/StatusPage/src/Components/Footer/Footer";
import StatusPageHeader, {
  STATUS_PAGE_BRAND_MARK_TEST_ID,
  STATUS_PAGE_NAME_TEST_ID,
} from "../../../../App/FeatureSet/StatusPage/src/Components/Header/Header";
import StatusHeroBanner, {
  StatusHeroBannerKind,
} from "../../../../App/FeatureSet/StatusPage/src/Components/StatusHeroBanner/StatusHeroBanner";
import StatusPageThemeUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPageTheme";
import englishLocale from "../../../../App/FeatureSet/StatusPage/src/Locales/en.json";

const STATUS_PAGE_STYLES_DIR: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "StatusPage",
  "src",
  "Styles",
);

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
  jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Status Page UI polish (#12060)", () => {
  test("Header pairs text-only title with an aria-hidden geometric brand mark and omits it when a custom logo is uploaded", () => {
    const { rerender } = render(
      <I18nextProvider i18n={translation}>
        <MemoryRouter>
          <StatusPageHeader
            name="Acme Cloud Status"
            links={[]}
            overviewRoute={new Route("/")}
            onLogoClicked={() => {}}
          />
        </MemoryRouter>
      </I18nextProvider>,
    );

    const mark: HTMLElement = screen.getByTestId(
      STATUS_PAGE_BRAND_MARK_TEST_ID,
    );
    expect(mark).toHaveAttribute("aria-hidden", "true");
    expect(mark.querySelector("svg")).not.toBeNull();

    const title: HTMLElement = screen.getByTestId(STATUS_PAGE_NAME_TEST_ID);
    expect(title).toHaveTextContent(/^Acme Cloud Status$/);

    const logoFile: File = new File();
    logoFile.file = new Uint8Array([
      60, 115, 118, 103, 47, 62,
    ]) as unknown as Buffer;
    logoFile.fileType = MimeType.svg;
    Object.defineProperty(globalThis.URL, "createObjectURL", {
      configurable: true,
      writable: true,
      value: (): string => {
        return "blob:logo";
      },
    });

    rerender(
      <I18nextProvider i18n={translation}>
        <MemoryRouter>
          <StatusPageHeader
            name="Acme Cloud Status"
            logo={logoFile}
            logoAltText="Acme Cloud Status"
            links={[]}
            overviewRoute={new Route("/")}
            onLogoClicked={() => {}}
          />
        </MemoryRouter>
      </I18nextProvider>,
    );

    expect(screen.queryByTestId(STATUS_PAGE_BRAND_MARK_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(STATUS_PAGE_NAME_TEST_ID)).toBeNull();
  });

  test("StatusHeroBanner renders architectural top accent rail, mesh overlay, and structured uptime telemetry readout", () => {
    const { container } = render(
      <StatusHeroBanner
        id="overview-alert"
        title="All Resources are Operational"
        subtitle="All 5 services operating normally"
        uptimeLabel="99.97% uptime"
        uptimeCaption="Last 90 days"
        color={new Color("#10b981")}
        kind={StatusHeroBannerKind.Operational}
      />,
    );

    const rail: Element | null = container.querySelector(
      ".status-hero-accent-rail",
    );
    const mesh: Element | null = container.querySelector(".status-hero-mesh");
    const statDot: Element | null = container.querySelector(
      ".status-hero-stat-dot",
    );

    expect(rail).not.toBeNull();
    expect(rail).toHaveAttribute("aria-hidden", "true");
    expect(mesh).not.toBeNull();
    expect(mesh).toHaveAttribute("aria-hidden", "true");
    expect(statDot).not.toBeNull();
    expect(statDot).toHaveStyle({ backgroundColor: "#10b981" });
    expect(screen.getByTestId("status-hero-uptime")).toHaveTextContent(
      "99.97% uptime",
    );
  });

  test("StatusPageFooter renders two-tier layout with custom links, RSS icon link, compact visitor controls, copyright, and Powered by badge", () => {
    act(() => {
      StatusPageThemeUtil.setPageTheme(StatusPageTheme.System);
    });

    const { container } = render(
      <I18nextProvider i18n={translation}>
        <MemoryRouter>
          <StatusPageFooter
            links={[
              {
                title: "Privacy",
                to: URL.fromString("https://acme.example/privacy"),
                openInNewTab: true,
              },
              {
                title: "Terms",
                to: URL.fromString("https://acme.example/terms"),
                openInNewTab: true,
              },
            ]}
            copyright="2026 Acme Cloud, Inc."
            isPrivateStatusPage={false}
            isPreview={false}
            hidePoweredByOneUptimeBranding={false}
          />
        </MemoryRouter>
      </I18nextProvider>,
    );

    expect(container.querySelector("footer .flex-wrap")?.className).toBe(
      FOOTER_LINKS_CLASS_NAME,
    );
    expect(screen.getByRole("link", { name: "Privacy" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Terms" })).toBeInTheDocument();

    const rssLink: HTMLElement = screen.getByRole("link", {
      name: englishLocale.footer.rssFeed,
    });
    expect(rssLink).toHaveAttribute("href", "/rss");
    expect(rssLink.querySelector("svg")).not.toBeNull();

    // Vertical separator sits between custom links and RSS link.
    expect(container.querySelector(".status-page-footer-sep")).not.toBeNull();

    // Visitor controls dock holds both the compact language picker and theme switch.
    const visitorControls: HTMLElement = screen.getByTestId(
      FOOTER_VISITOR_CONTROLS_TEST_ID,
    );
    expect(
      visitorControls.querySelector('[data-testid="language-picker"]'),
    ).not.toBeNull();
    expect(
      visitorControls.querySelector('[data-testid="status-page-theme-switch"]'),
    ).not.toBeNull();

    // Bottom attribution row renders copyright and the styled Powered by badge.
    expect(
      container.querySelector(".status-page-footer-divider"),
    ).not.toBeNull();
    expect(screen.getByText(/2026 Acme Cloud, Inc\./)).toBeInTheDocument();
    const poweredBy: HTMLElement = screen.getByRole("link", {
      name: englishLocale.footer.poweredBy,
    });
    expect(poweredBy).toHaveClass("status-page-footer-powered");
  });

  test("StatusPageFooter omits bottom divider row when copyright is empty and Powered by branding is hidden", () => {
    const { container } = render(
      <I18nextProvider i18n={translation}>
        <MemoryRouter>
          <StatusPageFooter
            links={[]}
            copyright=""
            isPrivateStatusPage={true}
            hidePoweredByOneUptimeBranding={true}
          />
        </MemoryRouter>
      </I18nextProvider>,
    );

    expect(container.querySelector(".status-page-footer-divider")).toBeNull();
    expect(container.querySelector(".status-page-footer-powered")).toBeNull();
    expect(container.querySelector(".status-page-footer-sep")).toBeNull();
  });

  test("StatusPage stylesheets never reference the undefined --ou-border-primary CSS variable", () => {
    for (const fileName of ["StatusPageNeutral.css", "StatusPageThemes.css"]) {
      const css: string = fs.readFileSync(
        path.join(STATUS_PAGE_STYLES_DIR, fileName),
        "utf8",
      );
      expect(css).not.toContain("--ou-border-primary");
    }
  });
});
