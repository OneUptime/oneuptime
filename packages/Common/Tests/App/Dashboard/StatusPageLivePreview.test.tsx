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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
        i18n: {
          resolvedLanguage: "en",
          language: "en",
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
    },
  };
});

import StatusPageLivePreview, {
  STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_CUSTOM_FOOTER_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_CUSTOM_HEADER_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_DARK_BUTTON_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_LIGHT_BUTTON_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_STYLE_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageLivePreview";
import {
  sanitizePreviewHtml,
  scopePreviewCss,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageLivePreviewSanitizer";
import File from "../../../Models/DatabaseModels/File";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageFooterLink from "../../../Models/DatabaseModels/StatusPageFooterLink";
import StatusPageHeaderLink from "../../../Models/DatabaseModels/StatusPageHeaderLink";
import Color from "../../../Types/Color";
import MimeType from "../../../Types/File/MimeType";
import ObjectID from "../../../Types/ObjectID";
import StatusPageTheme from "../../../Types/StatusPage/StatusPageTheme";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

describe("StatusPageLivePreviewSanitizer", () => {
  test("strips scripts, iframes, inline event handlers, and javascript: links", () => {
    const raw: string =
      '<div onclick="alert(1)"><script>window.evil=true</script><iframe src="https://evil.example"></iframe><a href="javascript:alert(2)" target="_blank">Click</a><img src="logo.png" onerror="steal()" /></div>';
    const clean: string = sanitizePreviewHtml(raw);

    expect(clean).not.toContain("<script");
    expect(clean).not.toContain("<iframe");
    expect(clean).not.toContain("onclick");
    expect(clean).not.toContain("onerror");
    expect(clean).not.toContain("javascript:");
    expect(clean).not.toContain('target="_blank"');
    expect(clean).toContain('href="#"');
    expect(clean).toContain("Click");
  });

  test("scopes custom CSS under the preview class and translates html.dark rules without leaking @import", () => {
    const raw: string = `
      @import url("https://evil.example/x.css");
      header { background: #111; }
      html.dark .banner { color: #fff; }
      @media (min-width: 640px) { .card { padding: 12px; } }
    `;

    const scoped: string = scopePreviewCss({
      rawCss: raw,
      scopeClass: "preview-scope",
      darkClass: "preview-dark",
    });

    expect(scoped).not.toContain("@import");
    expect(scoped).toContain(".preview-scope header { background: #111; }");
    expect(scoped).toContain(
      ".preview-scope.preview-dark .banner { color: #fff; }",
    );
    expect(scoped).toContain(
      "@media (min-width: 640px) { .preview-scope .card { padding: 12px; } }",
    );
  });
});

describe("StatusPageLivePreview", () => {
  beforeEach(() => {
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    getItemMock.mockReset();
    getListMock.mockReset();
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("renders branding details, toggles Light/Dark with dark logo handling, and blocks navigation inside preview clicks", async () => {
    const logoFile: File = new File();
    logoFile.file = Buffer.from("light-logo");
    logoFile.fileType = MimeType.png;

    const statusPage: StatusPage = new StatusPage();
    statusPage._id = STATUS_PAGE_ID.toString();
    statusPage.name = "Acme Status";
    statusPage.pageTitle = "Acme Live Status";
    statusPage.overviewPageDescription = "Real-time system health.";
    statusPage.copyrightText = "Acme Corp 2026";
    statusPage.defaultBarColor = new Color("#0ea5e9");
    statusPage.theme = StatusPageTheme.Light;
    statusPage.logoFile = logoFile;
    statusPage.logoAltText = "Acme Logo";

    const headerLink: StatusPageHeaderLink = new StatusPageHeaderLink();
    headerLink._id = "hl-1";
    headerLink.title = "Docs";

    const footerLink: StatusPageFooterLink = new StatusPageFooterLink();
    footerLink._id = "fl-1";
    footerLink.title = "Privacy";

    getItemMock.mockResolvedValue(statusPage);
    getListMock.mockImplementation(
      async (params: { modelType: unknown }): Promise<unknown> => {
        if (params.modelType === StatusPageHeaderLink) {
          return { data: [headerLink], count: 1, skip: 0, limit: 100 };
        }
        if (params.modelType === StatusPageFooterLink) {
          return { data: [footerLink], count: 1, skip: 0, limit: 100 };
        }
        return { data: [], count: 0, skip: 0, limit: 100 };
      },
    );

    render(
      <StatusPageLivePreview statusPageId={STATUS_PAGE_ID} refreshToken={0} />,
    );

    await waitFor(() => {
      expect(screen.getByText("Real-time system health.")).toBeInTheDocument();
      expect(
        screen.getByTestId("status-page-live-preview-logo-wrapper"),
      ).toHaveAttribute("data-light-plate", "false");
    });

    expect(screen.getByText("Docs")).toBeInTheDocument();
    expect(screen.getByText("Privacy")).toBeInTheDocument();
    expect(screen.getByText("Acme Corp 2026")).toBeInTheDocument();
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID),
    ).toHaveAttribute("data-preview-theme", "light");

    // Switching to dark preview applies a light backdrop plate when no dark logo is uploaded.
    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_DARK_BUTTON_TEST_ID),
    );
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID),
    ).toHaveAttribute("data-preview-theme", "dark");
    expect(
      screen.getByTestId("status-page-live-preview-logo-wrapper"),
    ).toHaveAttribute("data-light-plate", "true");

    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_LIGHT_BUTTON_TEST_ID),
    );
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID),
    ).toHaveAttribute("data-preview-theme", "light");
  });

  test("renders sanitized custom header/footer HTML and scoped CSS, and prevents link clicks from navigating", async () => {
    const statusPage: StatusPage = new StatusPage();
    statusPage._id = STATUS_PAGE_ID.toString();
    statusPage.name = "Custom Status";
    statusPage.headerHTML =
      '<div class="custom-nav"><a href="https://example.com/leave">Leave Site</a><script>bad()</script></div>';
    statusPage.footerHTML = '<div class="custom-foot">Custom Footer</div>';
    statusPage.customCSS = ".custom-nav { color: red; }";

    getItemMock.mockResolvedValue(statusPage);
    getListMock.mockResolvedValue({ data: [], count: 0, skip: 0, limit: 100 });

    render(
      <StatusPageLivePreview statusPageId={STATUS_PAGE_ID} refreshToken={0} />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_CUSTOM_HEADER_TEST_ID),
      ).toBeInTheDocument();
    });

    const headerEl: HTMLElement = screen.getByTestId(
      STATUS_PAGE_LIVE_PREVIEW_CUSTOM_HEADER_TEST_ID,
    );
    expect(headerEl.innerHTML).not.toContain("<script");
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_CUSTOM_FOOTER_TEST_ID),
    ).toHaveTextContent("Custom Footer");
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_STYLE_TEST_ID).textContent,
    ).toContain(".status-page-live-preview-scope .custom-nav");

    // Clicking a link inside custom HTML must be prevented from navigating.
    const link: HTMLElement = screen.getByText("Leave Site");
    const clickEvent: MouseEvent = new MouseEvent("click", {
      bubbles: true,
      cancelable: true,
    });
    const dispatchResult: boolean = link.dispatchEvent(clickEvent);
    expect(dispatchResult).toBe(false);
    expect(clickEvent.defaultPrevented).toBe(true);
  });

  /*
   * The Dashboard's stylesheet is built for the classes its code writes; a
   * status page's own HTML may carry any class, which only Tailwind's
   * runtime styles. The page's stylesheet partial gives the page a loader
   * for it (TailwindStylesheet.ejs), and the preview asks for it when the
   * HTML it draws carries a class - as the page itself loads it (#12407).
   */
  describe("Tailwind's runtime, for the page's own HTML", () => {
    interface RuntimeLoaderWindow {
      oneUptimeLoadTailwindRuntime?: unknown;
    }

    const runtimeWindow: RuntimeLoaderWindow =
      window as unknown as RuntimeLoaderWindow;
    let loadRuntime: MockFunction;

    beforeEach(() => {
      loadRuntime = getJestMockFunction();
      runtimeWindow.oneUptimeLoadTailwindRuntime = loadRuntime;
      getListMock.mockResolvedValue({
        data: [],
        count: 0,
        skip: 0,
        limit: 100,
      });
    });

    afterEach(() => {
      delete runtimeWindow.oneUptimeLoadTailwindRuntime;
    });

    const renderPreviewOf: (html: {
      header?: string;
      footer?: string;
    }) => Promise<void> = async (html: {
      header?: string;
      footer?: string;
    }): Promise<void> => {
      const statusPage: StatusPage = new StatusPage();
      statusPage._id = STATUS_PAGE_ID.toString();
      statusPage.name = "Custom Status";

      if (html.header !== undefined) {
        statusPage.headerHTML = html.header;
      }

      if (html.footer !== undefined) {
        statusPage.footerHTML = html.footer;
      }

      getItemMock.mockResolvedValue(statusPage);

      render(
        <StatusPageLivePreview
          statusPageId={STATUS_PAGE_ID}
          refreshToken={0}
        />,
      );

      // The canvas is drawn once the page's settings are read.
      await waitFor(() => {
        expect(
          screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID),
        ).toBeInTheDocument();
      });
    };

    /*
     * The preview asks from an effect, which React may run just after the
     * canvas is drawn. Taking the preview away runs every effect it has not
     * run yet first: after cleanup(), the preview has asked for whatever it
     * would.
     */
    test("is asked for when the page's header or footer HTML carries a class", async () => {
      await renderPreviewOf({
        footer: '<div class="mx-auto max-w-5xl py-6">Custom Footer</div>',
      });
      cleanup();

      expect(loadRuntime).toHaveBeenCalledTimes(1);
    });

    test("is not asked for when the page has no HTML of its own, or none with a class", async () => {
      await renderPreviewOf({ header: "<p>Only words</p>" });
      cleanup();
      await renderPreviewOf({});
      cleanup();

      expect(loadRuntime).not.toHaveBeenCalled();
    });
  });
});
