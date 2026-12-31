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
        t: (value: string, options?: Record<string, unknown>): string => {
          let result: string = value;
          if (
            options &&
            typeof options["count"] === "number" &&
            options["count"] === 1 &&
            value === "{{count}} days ago"
          ) {
            result = "{{count}} day ago";
          }
          if (options) {
            for (const [k, v] of Object.entries(options)) {
              result = result.replace(
                new RegExp(`\\{\\{\\s*${k}\\s*\\}\\}`, "g"),
                String(v),
              );
            }
          }
          return result;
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
  STATUS_PAGE_LIVE_PREVIEW_ADDRESS_BAR_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_CUSTOM_FOOTER_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_CUSTOM_HEADER_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_DARK_BUTTON_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_EVENT_CARD_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_EXPAND_BUTTON_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_EXPANDED_CANVAS_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_FAVICON_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_HERO_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_LIGHT_BUTTON_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_OPEN_LIVE_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_SAMPLE_NOTICE_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_SCENARIO_INCIDENT_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_SCENARIO_LIVE_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_SCENARIO_MAINTENANCE_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_STYLE_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_VIEWPORT_DESKTOP_TEST_ID,
  STATUS_PAGE_LIVE_PREVIEW_VIEWPORT_MOBILE_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageLivePreview";
import {
  buildPreviewResourceModel,
  computePreviewHeroState,
  formatPreviewUptimePercent,
  getPreviewThemeStyleSheet,
  parsePreviewMarkdown,
  PreviewBarSegment,
  PreviewMarkdownBlock,
  PreviewResourceItem,
  PreviewResourceModel,
  resolvePreviewAddress,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageLivePreviewModel";
import {
  sanitizePreviewHtml,
  scopePreviewCss,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/StatusPageLivePreviewSanitizer";
import File from "../../../Models/DatabaseModels/File";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageDomain from "../../../Models/DatabaseModels/StatusPageDomain";
import StatusPageFooterLink from "../../../Models/DatabaseModels/StatusPageFooterLink";
import StatusPageGroup from "../../../Models/DatabaseModels/StatusPageGroup";
import StatusPageHeaderLink from "../../../Models/DatabaseModels/StatusPageHeaderLink";
import StatusPageHistoryChartBarColorRule from "../../../Models/DatabaseModels/StatusPageHistoryChartBarColorRule";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import Color from "../../../Types/Color";
import MimeType from "../../../Types/File/MimeType";
import ObjectID from "../../../Types/ObjectID";
import StatusPageTheme from "../../../Types/StatusPage/StatusPageTheme";
import StatusPageVisualTheme from "../../../Types/StatusPage/StatusPageVisualTheme";
import UptimePrecision from "../../../Types/StatusPage/UptimePrecision";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const GROUP_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const MONITOR_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

describe("StatusPageLivePreviewSanitizer", () => {
  test("strips scripts, styles, iframes, inline event handlers, and javascript: links", () => {
    const raw: string =
      '<div onclick="alert(1)"><style>body { background: red; }</style><script>window.evil=true</script><iframe src="https://evil.example"></iframe><a href="javascript:alert(2)" target="_blank">Click</a><img src="logo.png" onerror="steal()" /></div>';
    const clean: string = sanitizePreviewHtml(raw);

    expect(clean).not.toContain("<script");
    expect(clean).not.toContain("<style");
    expect(clean).not.toContain("background: red");
    expect(clean).not.toContain("<iframe");
    expect(clean).not.toContain("onclick");
    expect(clean).not.toContain("onerror");
    expect(clean).not.toContain("javascript:");
    expect(clean).not.toContain('target="_blank"');
    expect(clean).toContain('href="#"');
    expect(clean).toContain("Click");
  });

  test("blocks regex-bypass markup such as slash-delimited handlers, nested scripts, svg/math, and entity-encoded javascript URLs", () => {
    const raw: string = [
      '<header class="brand">',
      '<img/src="x"/onerror="window.__x=1">',
      '<img src="x"onerror="window.__x=2">',
      "<scr<script>ipt>window.__x=3</scr</script>ipt>",
      '<svg onload="window.__x=4"><a href="javascript:void(0)">svg</a></svg>',
      '<a href="&#106;avascript:void(0)">Entity</a>',
      '<a href="java&#x09;script:void(0)">Tab</a>',
      '<a href="https://status.example.com">Docs</a>',
      '<form action="https://evil.example"><input name="x" /></form>',
      "</header>",
    ].join("");

    const clean: string = sanitizePreviewHtml(raw);

    expect(clean).not.toMatch(/onerror/i);
    expect(clean).not.toMatch(/onload/i);
    expect(clean).not.toMatch(/<script/i);
    expect(clean).not.toMatch(/<svg/i);
    expect(clean).not.toMatch(/<form/i);
    expect(clean).not.toMatch(/<input/i);
    expect(clean).not.toMatch(/javascript:/i);
    expect(clean).toContain('href="https://status.example.com"');
    expect(clean).toContain("Docs");
  });

  test("scopes custom CSS under the preview class and translates html.dark and data-status-page-theme selectors without leaking @import", () => {
    const raw: string = `
      @import url("https://evil.example/x.css");
      header { background: #111; }
      html.dark .banner { color: #fff; }
      html[data-status-page-theme].dark .status-page-card { border-color: #333; }
      html[data-status-page-theme]:not(.dark) .status-hero-banner { background: #fff; }
      html[data-status-page-theme] .status-page-masthead { padding: 8px; }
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
      ".preview-scope.preview-dark .status-page-card { border-color: #333; }",
    );
    expect(scoped).toContain(
      ".preview-scope:not(.preview-dark) .status-hero-banner { background: #fff; }",
    );
    expect(scoped).toContain(
      ".preview-scope .status-page-masthead { padding: 8px; }",
    );
    expect(scoped).toContain(
      "@media (min-width: 640px) { .preview-scope .card { padding: 12px; } }",
    );
  });

  test("blocks CSS escape @import, @scope, @starting-style, string brace desync, and external url() beacons", () => {
    const raw: string = `
      @\\69mport url("https://evil.example/escaped.css");
      @scope (:root) { button { display: none; } }
      @starting-style { body { opacity: 0; } }
      .ok { content: "{"; color: red; }
      body { display: block; background-image: url("https://evil.example/beacon"); }
      .escaped-bg { background: \\75rl("https://evil.example/beacon2"); color: green; }
      .data-img { background: url("data:image/png;base64,iVBORw0KGgo="); }
      \\68tml { font-size: 16px; }
    `;

    const scoped: string = scopePreviewCss({
      rawCss: raw,
      scopeClass: "preview-scope",
      darkClass: "preview-dark",
    });

    expect(scoped.toLowerCase()).not.toContain("import");
    expect(scoped.toLowerCase()).not.toContain("@scope");
    expect(scoped).not.toContain("evil.example");
    // @starting-style inner rule must be scoped inside .preview-scope, never bare body.
    expect(scoped).toContain(
      "@starting-style { .preview-scope { opacity: 0; } }",
    );
    // Unmatched `{` inside quoted string must not prevent scoping of subsequent `body` rule.
    expect(scoped).toContain(
      '.preview-scope .ok { content: "{"; color: red; }',
    );
    expect(scoped).toContain(".preview-scope { display: block; }");
    // Escaped `url(...)` beacon is stripped while safe declarations remain.
    expect(scoped).toContain(".preview-scope .escaped-bg { color: green; }");
    // Inline raster data URI remains allowed.
    expect(scoped).toContain(
      '.preview-scope .data-img { background: url("data:image/png;base64,iVBORw0KGgo="); }',
    );
    // Escaped `\68tml` selector is decoded and mapped to `.preview-scope`.
    expect(scoped).toContain(".preview-scope { font-size: 16px; }");
  });

  test("blocks inline style attributes, comment/backslash smuggling, non-whitespace url() prefixes, and at-rule prelude breakouts", () => {
    const htmlWithStyle: string =
      '<div style="background:url(https://evil.example/leak);position:fixed;inset:0">Preview</div>';
    const cleanHtml: string = sanitizePreviewHtml(htmlWithStyle);
    expect(cleanHtml).not.toContain("style=");
    expect(cleanHtml).not.toContain("evil.example");
    expect(cleanHtml).toContain("Preview");

    const hostileCss: string = [
      ".a { background: url\\2f *x*\\2f (https://evil.example/c1); color: #111; }",
      ".b { background: 0px+url(https://evil.example/c2); color: #222; }",
      ".c { background: \\5c 75rl(https://evil.example/c3); color: #333; }",
      ".sel\\2f *break*\\2f { color: red; }",
      "@media (min-width: 1px) \\7b body { display: none; }",
      "@media (min-width: 1px) /* { .x { color: red; } }",
    ].join("\n");

    const scoped: string = scopePreviewCss({
      rawCss: hostileCss,
      scopeClass: "preview-scope",
      darkClass: "preview-dark",
    });

    expect(scoped).not.toContain("evil.example");
    expect(scoped).not.toContain("display: none");
    expect(scoped).not.toContain("color: red");
    expect(scoped).toContain(".preview-scope .a { color: #111; }");
    expect(scoped).toContain(".preview-scope .b { color: #222; }");
    expect(scoped).toContain(".preview-scope .c { color: #333; }");
  });
});

describe("StatusPageLivePreviewModel", () => {
  test("resolvePreviewAddress prefers verified live custom domain and falls back to hosted URL", () => {
    const liveDomain: StatusPageDomain = new StatusPageDomain();
    liveDomain.fullDomain = "status.acme.io";
    liveDomain.isCnameVerified = true;
    liveDomain.isSslOrdered = true;
    liveDomain.isSslProvisioned = true;

    const pendingDomain: StatusPageDomain = new StatusPageDomain();
    pendingDomain.fullDomain = "pending.acme.io";
    pendingDomain.isCnameVerified = false;

    const hostedUrl: string = `https://oneuptime.com/status-page/${STATUS_PAGE_ID.toString()}`;

    expect(
      resolvePreviewAddress({
        domains: [pendingDomain, liveDomain],
        oneUptimeUrl: hostedUrl,
      }),
    ).toEqual({
      displayAddress: "status.acme.io",
      openUrl: "https://status.acme.io",
      isCustomDomain: true,
    });

    expect(
      resolvePreviewAddress({
        domains: [pendingDomain],
        oneUptimeUrl: hostedUrl,
      }),
    ).toEqual({
      displayAddress: `oneuptime.com/status-page/${STATUS_PAGE_ID.toString()}`,
      openUrl: hostedUrl,
      isCustomDomain: false,
    });
  });

  test("buildPreviewResourceModel groups real resources, applies bar color rules in Incident mode, and marks Maintenance", () => {
    const group: StatusPageGroup = new StatusPageGroup();
    group._id = GROUP_ID.toString();
    group.name = "Core APIs";
    group.order = 1;
    group.isExpandedByDefault = true;

    const opStatus: MonitorStatus = new MonitorStatus();
    opStatus.name = "Operational";
    opStatus.color = new Color("#10b981");
    opStatus.isOperationalState = true;

    const monitor: Monitor = new Monitor();
    monitor._id = MONITOR_ID.toString();
    monitor.name = "GraphQL Gateway";
    monitor.currentMonitorStatus = opStatus;

    const resource: StatusPageResource = new StatusPageResource();
    resource._id = "res-1";
    resource.displayName = "GraphQL API";
    resource.statusPageGroupId = GROUP_ID;
    resource.monitorId = MONITOR_ID;
    resource.order = 1;
    resource.showCurrentStatus = true;
    resource.showStatusHistoryChart = true;

    const rules: Array<StatusPageHistoryChartBarColorRule> = [
      {
        uptimePercentGreaterThanOrEqualTo: 100,
        barColor: new Color("#22c55e"),
      },
      { uptimePercentGreaterThanOrEqualTo: 99, barColor: new Color("#fde047") },
      { uptimePercentGreaterThanOrEqualTo: 95, barColor: new Color("#c2410c") },
      { uptimePercentGreaterThanOrEqualTo: 0, barColor: new Color("#7f1d1d") },
    ] as Array<StatusPageHistoryChartBarColorRule>;

    const monitorsById: Map<string, Monitor> = new Map([
      [MONITOR_ID.toString(), monitor],
    ]);

    const incidentModel: PreviewResourceModel = buildPreviewResourceModel({
      resources: [resource],
      groups: [group],
      monitorsById,
      scenario: "incident",
      fallbackBarColorHex: "#22c55e",
      barColorRules: rules,
      viewport: "desktop",
      isExpanded: false,
    });

    expect(incidentModel.isSampleData).toBe(false);
    expect(incidentModel.primaryResourceName).toBe("GraphQL API");
    expect(incidentModel.sections).toHaveLength(1);
    expect(incidentModel.sections[0]!.groupName).toBe("Core APIs");

    const colors: Array<string> =
      incidentModel.sections[0]!.resources[0]!.bars.map(
        (b: PreviewBarSegment): string => {
          return b.colorHex.toLowerCase();
        },
      );
    expect(colors).toContain("#22c55e");
    expect(colors).toContain("#fde047");
    expect(colors).toContain("#c2410c");
    expect(colors).toContain("#7f1d1d");

    const maintenanceModel: PreviewResourceModel = buildPreviewResourceModel({
      resources: [resource],
      groups: [group],
      monitorsById,
      scenario: "maintenance",
      fallbackBarColorHex: "#22c55e",
      barColorRules: rules,
      viewport: "mobile",
      isExpanded: false,
    });

    const maintItem: PreviewResourceItem =
      maintenanceModel.sections[0]!.resources[0]!;
    expect(maintItem.isUnderMaintenance).toBe(true);
    expect(maintItem.bars).toHaveLength(20);
    expect(maintItem.bars[maintItem.bars.length - 1]!.isMaintenance).toBe(true);
  });

  test("formatPreviewUptimePercent honors precision and reader locale", () => {
    expect(
      formatPreviewUptimePercent({
        percent: 99.985,
        precision: UptimePrecision.NO_DECIMAL,
        language: "en",
      }),
    ).toBe("100%");
    expect(
      formatPreviewUptimePercent({
        percent: 99.98,
        precision: UptimePrecision.TWO_DECIMAL,
        language: "en",
      }),
    ).toBe("99.98%");
    expect(
      formatPreviewUptimePercent({
        percent: 99.98,
        precision: UptimePrecision.TWO_DECIMAL,
        language: "de",
      }),
    ).toContain("99,98");
    expect(
      formatPreviewUptimePercent({
        percent: 99.98,
        precision: UptimePrecision.TWO_DECIMAL,
        language: "fa",
      }),
    ).toContain("۹۹");
  });

  test("parsePreviewMarkdown parses headings, bold, code, lists, and inert links safely", () => {
    const blocks: Array<PreviewMarkdownBlock> = parsePreviewMarkdown(
      "# Welcome\nCheck **API** status or `v2` at [our docs](https://example.com).\n- Region US\n- Region EU",
    );

    expect(blocks).toHaveLength(3);
    expect(blocks[0]!.kind).toBe("heading");
    expect(blocks[1]!.kind).toBe("paragraph");
    expect(blocks[1]!.tokens).toEqual(
      expect.arrayContaining([
        { kind: "bold", value: "API" },
        { kind: "code", value: "v2" },
        { kind: "link", value: "our docs" },
      ]),
    );
    expect(blocks[2]!.kind).toBe("list");
    expect(blocks[2]!.items).toHaveLength(2);
  });

  test("computePreviewHeroState and getPreviewThemeStyleSheet cover all scenarios and themes", () => {
    expect(
      computePreviewHeroState({
        scenario: "live",
        worstLiveStatus: null,
        showOverallUptimePercent: true,
      }),
    ).toMatchObject({
      kind: "operational",
      showUptimeStat: true,
    });

    expect(
      computePreviewHeroState({
        scenario: "live",
        worstLiveStatus: {
          name: "Degraded",
          colorHex: "#f59e0b",
          isTranslatable: false,
        },
        showOverallUptimePercent: true,
      }),
    ).toMatchObject({
      kind: "degraded",
      title: "Degraded",
      showUptimeStat: false,
    });

    const css: string = getPreviewThemeStyleSheet({
      scopeClass: "sp-scope",
      darkClass: "sp-dark",
    });
    expect(css).toContain('.sp-scope[data-preview-style="bold"]');
    expect(css).toContain('.sp-scope[data-preview-style="minimal"]');
    expect(css).toContain('.sp-scope[data-preview-style="compact"]');
    expect(css).toContain(".sp-scope.sp-dark");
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

  test("renders branding details, favicon, custom domain, toggles Light/Dark with dark logo handling, and opens live URL safely", async () => {
    const logoFile: File = new File();
    logoFile.file = Buffer.from("light-logo");
    logoFile.fileType = MimeType.png;

    const faviconFile: File = new File();
    faviconFile.file = Buffer.from("favicon-bytes");
    faviconFile.fileType = MimeType.png;

    const statusPage: StatusPage = new StatusPage();
    statusPage._id = STATUS_PAGE_ID.toString();
    statusPage.name = "Acme Status";
    statusPage.pageTitle = "Acme Live Status";
    statusPage.overviewPageDescription = "Real-time **system** health.";
    statusPage.copyrightText = "Acme Corp 2026";
    statusPage.defaultBarColor = new Color("#0ea5e9");
    statusPage.theme = StatusPageTheme.Light;
    statusPage.logoFile = logoFile;
    statusPage.logoAltText = "Acme Logo";
    statusPage.faviconFile = faviconFile;
    statusPage.isPublicStatusPage = true;
    statusPage.defaultLanguage = "de";

    const headerLink: StatusPageHeaderLink = new StatusPageHeaderLink();
    headerLink._id = "hl-1";
    headerLink.title = "Docs";

    const footerLink: StatusPageFooterLink = new StatusPageFooterLink();
    footerLink._id = "fl-1";
    footerLink.title = "Privacy";

    const customDomain: StatusPageDomain = new StatusPageDomain();
    customDomain._id = "dom-1";
    customDomain.fullDomain = "status.acme.example";
    customDomain.isCnameVerified = true;
    customDomain.isSslOrdered = true;
    customDomain.isSslProvisioned = true;

    getItemMock.mockResolvedValue(statusPage);
    getListMock.mockImplementation(
      async (params: { modelType: unknown }): Promise<unknown> => {
        if (params.modelType === StatusPageHeaderLink) {
          return { data: [headerLink], count: 1, skip: 0, limit: 100 };
        }
        if (params.modelType === StatusPageFooterLink) {
          return { data: [footerLink], count: 1, skip: 0, limit: 100 };
        }
        if (params.modelType === StatusPageDomain) {
          return { data: [customDomain], count: 1, skip: 0, limit: 100 };
        }
        return { data: [], count: 0, skip: 0, limit: 100 };
      },
    );

    render(
      <StatusPageLivePreview statusPageId={STATUS_PAGE_ID} refreshToken={0} />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("status-page-live-preview-logo-wrapper"),
      ).toHaveAttribute("data-light-plate", "false");
    });

    // Intro markdown renders bold text without raw asterisks.
    expect(screen.getByText("system")).toBeInTheDocument();
    expect(screen.queryByText(/\*\*system\*\*/)).not.toBeInTheDocument();

    // Browser chrome shows uploaded favicon, verified custom domain, and Open live page link.
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_FAVICON_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_ADDRESS_BAR_TEST_ID),
    ).toHaveTextContent("status.acme.example");
    const openLiveLink: HTMLElement = screen.getByTestId(
      STATUS_PAGE_LIVE_PREVIEW_OPEN_LIVE_TEST_ID,
    );
    expect(openLiveLink).toHaveAttribute("href", "https://status.acme.example");
    expect(openLiveLink).toHaveAttribute("target", "_blank");
    expect(openLiveLink).toHaveAttribute("rel", "noopener noreferrer");

    // Empty resources shows honest Sample services label.
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_SAMPLE_NOTICE_TEST_ID),
    ).toHaveTextContent("Sample services");

    // Footer shows custom links, RSS feed, configured default language, copyright, and Powered by OneUptime.
    expect(screen.getByText("Docs")).toBeInTheDocument();
    expect(screen.getByText("Privacy")).toBeInTheDocument();
    expect(screen.getByText("RSS Feed")).toBeInTheDocument();
    expect(screen.getByText("Deutsch")).toBeInTheDocument();
    expect(screen.getByText("Acme Corp 2026")).toBeInTheDocument();
    expect(screen.getByText("Powered by OneUptime")).toBeInTheDocument();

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

  test("renders real resource groups, switches Desktop/Mobile, previews Incident/Maintenance scenarios, and opens Expanded modal", async () => {
    const statusPage: StatusPage = new StatusPage();
    statusPage._id = STATUS_PAGE_ID.toString();
    statusPage.name = "Cloud Status";
    statusPage.visualTheme = StatusPageVisualTheme.Bold;
    statusPage.isPublicStatusPage = false;
    statusPage.hidePoweredByOneUptimeBranding = true;
    statusPage.showIncidentsOnStatusPage = false;
    statusPage.showAnnouncementsOnStatusPage = true;
    statusPage.showScheduledMaintenanceEventsOnStatusPage = true;
    statusPage.showSubscriberPageOnStatusPage = false;
    statusPage.showUptimeHistoryInDays = 30;
    statusPage.showOverallUptimePercentOnStatusPage = true;
    statusPage.overallUptimePercentPrecision = UptimePrecision.ONE_DECIMAL;

    const group: StatusPageGroup = new StatusPageGroup();
    group._id = GROUP_ID.toString();
    group.name = "Payments Platform";
    group.order = 1;
    group.isExpandedByDefault = true;

    const resource: StatusPageResource = new StatusPageResource();
    resource._id = "res-pay-1";
    resource.displayName = "Checkout Gateway";
    resource.displayDescription = "Card authorization and settlement";
    resource.statusPageGroupId = GROUP_ID;
    resource.monitorId = MONITOR_ID;
    resource.order = 1;
    resource.showCurrentStatus = true;
    resource.showStatusHistoryChart = true;

    const opStatus: MonitorStatus = new MonitorStatus();
    opStatus.name = "Operational";
    opStatus.color = new Color("#10b981");
    opStatus.isOperationalState = true;

    const monitor: Monitor = new Monitor();
    monitor._id = MONITOR_ID.toString();
    monitor.name = "Checkout Gateway";
    monitor.currentMonitorStatus = opStatus;

    getItemMock.mockResolvedValue(statusPage);
    getListMock.mockImplementation(
      async (params: { modelType: unknown }): Promise<unknown> => {
        if (params.modelType === StatusPageGroup) {
          return { data: [group], count: 1, skip: 0, limit: 100 };
        }
        if (params.modelType === StatusPageResource) {
          return { data: [resource], count: 1, skip: 0, limit: 100 };
        }
        if (params.modelType === Monitor) {
          return { data: [monitor], count: 1, skip: 0, limit: 100 };
        }
        return { data: [], count: 0, skip: 0, limit: 100 };
      },
    );

    render(
      <StatusPageLivePreview statusPageId={STATUS_PAGE_ID} refreshToken={0} />,
    );

    await waitFor(() => {
      expect(screen.getByText("Payments Platform")).toBeInTheDocument();
    });

    // Real resources shown; no Sample services banner.
    expect(screen.getByText("Checkout Gateway")).toBeInTheDocument();
    expect(
      screen.getByText("Card authorization and settlement"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId(STATUS_PAGE_LIVE_PREVIEW_SAMPLE_NOTICE_TEST_ID),
    ).not.toBeInTheDocument();

    // Respects Bold style, Private access, Hidden Powered by OneUptime, Hidden Subscribe, 30-day window.
    const canvas: HTMLElement = screen.getByTestId(
      STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID,
    );
    expect(canvas).toHaveAttribute("data-preview-style", "bold");
    expect(screen.getByText("Private")).toBeInTheDocument();
    expect(screen.getByText("Sign Out")).toBeInTheDocument();
    expect(screen.queryByText("RSS Feed")).not.toBeInTheDocument();
    expect(screen.queryByText("Powered by OneUptime")).not.toBeInTheDocument();
    expect(screen.queryByText("Subscribe")).not.toBeInTheDocument();
    expect(screen.getByText("30 days ago")).toBeInTheDocument();
    expect(screen.getByText("30-day uptime")).toBeInTheDocument();

    // Switch viewport to Mobile and back to Desktop.
    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_VIEWPORT_MOBILE_TEST_ID),
    );
    expect(canvas).toHaveAttribute("data-preview-viewport", "mobile");

    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_VIEWPORT_DESKTOP_TEST_ID),
    );
    expect(canvas).toHaveAttribute("data-preview-viewport", "desktop");

    // Switch to Incident scenario: updates hero, shows Incident card naming real resource & hidden-incidents note.
    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_SCENARIO_INCIDENT_TEST_ID),
    );
    expect(canvas).toHaveAttribute("data-preview-scenario", "incident");
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_HERO_TEST_ID),
    ).toHaveAttribute("data-status-kind", "degraded");
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_EVENT_CARD_TEST_ID),
    ).toHaveTextContent("Degraded performance on Checkout Gateway");
    expect(
      screen.getByText("Incidents are hidden in Settings."),
    ).toBeInTheDocument();

    // Switch to Maintenance scenario.
    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_SCENARIO_MAINTENANCE_TEST_ID),
    );
    expect(canvas).toHaveAttribute("data-preview-scenario", "maintenance");
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_HERO_TEST_ID),
    ).toHaveAttribute("data-status-kind", "maintenance");
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_EVENT_CARD_TEST_ID),
    ).toHaveTextContent("Scheduled maintenance for Checkout Gateway");
    expect(screen.getByText("Under maintenance")).toBeInTheDocument();

    // Switch back to Live.
    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_SCENARIO_LIVE_TEST_ID),
    );
    expect(
      screen.queryByTestId(STATUS_PAGE_LIVE_PREVIEW_EVENT_CARD_TEST_ID),
    ).not.toBeInTheDocument();

    // Expand full-width preview dialog and close it.
    fireEvent.click(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_EXPAND_BUTTON_TEST_ID),
    );
    expect(
      screen.getByTestId(STATUS_PAGE_LIVE_PREVIEW_EXPANDED_CANVAS_TEST_ID),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("close-button"));
    expect(
      screen.queryByTestId(STATUS_PAGE_LIVE_PREVIEW_EXPANDED_CANVAS_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("renders sanitized custom header/footer HTML and scoped CSS, and prevents link clicks from navigating", async () => {
    const statusPage: StatusPage = new StatusPage();
    statusPage._id = STATUS_PAGE_ID.toString();
    statusPage.name = "Custom Status";
    statusPage.headerHTML =
      '<div class="custom-nav"><a href="https://example.com/leave">Leave Site</a><script>bad()</script><style>body{display:none}</style></div>';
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
    expect(headerEl.innerHTML).not.toContain("<style");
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

  /*
   * As on the page itself: every bar as wide as the next, and every row's
   * name and the dates under the list as wide as the bars (#14992).
   */
  test("lines every row and the dates up with day bars that are all as wide", async () => {
    const statusPage: StatusPage = new StatusPage();
    statusPage._id = STATUS_PAGE_ID.toString();
    statusPage.name = "Acme Status";
    statusPage.theme = StatusPageTheme.Light;

    getItemMock.mockResolvedValue(statusPage);
    getListMock.mockResolvedValue({ data: [], count: 0 });

    render(
      <StatusPageLivePreview statusPageId={STATUS_PAGE_ID} refreshToken={0} />,
    );

    const canvas: HTMLElement = await screen.findByTestId(
      STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID,
    );
    const strips: Array<HTMLElement> = Array.from(
      canvas.querySelectorAll<HTMLElement>(".day-bars"),
    );
    const columns: Array<HTMLElement> = Array.from(
      canvas.querySelectorAll<HTMLElement>(".day-bars-column"),
    );

    expect(strips.length).toBeGreaterThan(0);

    for (const strip of strips) {
      const bars: Array<HTMLElement> = Array.from(
        strip.children,
      ) as Array<HTMLElement>;

      expect(
        bars.map((bar: HTMLElement): string => {
          return bar.style.getPropertyValue("--day-bar-index");
        }),
      ).toEqual(
        bars.map((_bar: HTMLElement, index: number): string => {
          return index.toString();
        }),
      );
      expect(strip.style.getPropertyValue("--day-bars-count")).toBe(
        bars.length.toString(),
      );
      expect(strip.closest(".day-bars-column")).not.toBeNull();
    }

    // One for each row and one for the dates, all measured alike.
    const dates: HTMLElement = canvas.querySelector(
      ".status-page-uptime-axis",
    ) as HTMLElement;

    expect(columns).toContain(dates);
    expect(columns.length).toBeGreaterThan(strips.length);

    for (const name of ["--day-bars-count", "--day-bars-gap-asked"]) {
      expect(
        new Set(
          [...strips, ...columns].map((box: HTMLElement): string => {
            return box.style.getPropertyValue(name);
          }),
        ).size,
      ).toBe(1);
    }
  });

  test("renders straight uptime bars with whole-pixel gaps matching the public status page (#13513)", async () => {
    const statusPage: StatusPage = new StatusPage();
    statusPage._id = STATUS_PAGE_ID.toString();
    statusPage.name = "Acme Status";
    statusPage.theme = StatusPageTheme.Light;

    getItemMock.mockResolvedValue(statusPage);
    getListMock.mockResolvedValue({ data: [], count: 0 });

    render(
      <StatusPageLivePreview statusPageId={STATUS_PAGE_ID} refreshToken={0} />,
    );

    const canvas: HTMLElement = await screen.findByTestId(
      STATUS_PAGE_LIVE_PREVIEW_CANVAS_TEST_ID,
    );

    const bars: NodeListOf<HTMLElement> = canvas.querySelectorAll(
      ".status-page-uptime-bar",
    );

    expect(bars.length).toBeGreaterThan(0);

    const ROUNDED_CORNER_PATTERN: RegExp = /(?:^|:)rounded(?!-none$)(?:-|$)/;
    const FRACTIONAL_GAP_PATTERN: RegExp = /(?:^|:)gap-\[\d+\.\d+px\]$/;

    for (const bar of Array.from(bars)) {
      const barTokens: Array<string> = bar.className
        .split(/\s+/)
        .filter(Boolean);

      expect(barTokens).toContain("rounded-none");
      expect(
        barTokens.filter((token: string) => {
          return ROUNDED_CORNER_PATTERN.test(token);
        }),
      ).toEqual([]);

      const parentTokens: Array<string> = (bar.parentElement?.className || "")
        .split(/\s+/)
        .filter(Boolean);

      expect(parentTokens).toContain("gap-[2px]");
      expect(
        parentTokens.filter((token: string) => {
          return FRACTIONAL_GAP_PATTERN.test(token);
        }),
      ).toEqual([]);
    }
  });

  test("scopePreviewCss rejects unescaped newlines inside quoted strings and non-identifier property names", () => {
    const newlineBreakout: string = scopePreviewCss({
      rawCss:
        'a { content: "x\n} body { background: url(https://attacker.example/leak) } /*"; color: red; }',
      scopeClass: "sp-scope",
      darkClass: "sp-dark",
    });
    expect(newlineBreakout).not.toContain("attacker.example");
    expect(newlineBreakout).not.toContain("url(");
    expect(newlineBreakout).not.toContain("body {");

    const invalidProp: string = scopePreviewCss({
      rawCss:
        ".card { col\\6fr: red; bad prop: 1px; color: green; --brand-bg: #fff; }",
      scopeClass: "sp-scope",
      darkClass: "sp-dark",
    });
    expect(invalidProp).not.toContain("col\\6fr");
    expect(invalidProp).not.toContain("bad prop");
    expect(invalidProp).toContain("color: green;");
    expect(invalidProp).toContain("--brand-bg: #fff;");
  });
});
