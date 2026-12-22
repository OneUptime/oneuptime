import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import {
  buildCodeHandoffPrompt,
  buildCodeHandoffRoute,
  isCodeHandoffContext,
  readCodeHandoffPromptFromQuery,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiCodeHandoff";
import AIChatUnavailableReason from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AIChatAvailability";
import AIChatUnavailableView from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AIChatUnavailableView";
import {
  PageSearchCommandDescriptor,
  buildPageSearchCommandDescriptors,
} from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPaletteHelpers";
import {
  PAGE_SEARCH_AREAS,
  PageSearchArea,
} from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/PageSearchIndex";
import {
  RECORD_PAGE_SEARCH_KINDS,
  RecordPageSearchKind,
  RecordPageSearchPage,
} from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/RecordPageSearchIndex";
import { ProductOnboarding } from "../../../../App/FeatureSet/Dashboard/src/Components/ProductOnboarding/ProductOnboarding";
import { PRODUCT_ONBOARDINGS } from "../../../../App/FeatureSet/Dashboard/src/Components/ProductOnboarding/ProductOnboardings";
import SettingsSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Settings/SideMenu";
import {
  DashboardNavigationItems,
  useDashboardNavigationItems,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/NavigationItems";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import AIChatPageContextType, {
  AIChatPageContext,
} from "../../../Types/AI/AIChatPageContext";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import {
  PRODUCT_TITLES,
  getProductTitle,
} from "../../../Types/Product/ProductCatalog";
import ProductKey from "../../../Types/Product/ProductKey";
import { createTranslator, Translator } from "../../../Types/Translator";
import { MoreMenuItem } from "../../../UI/Components/Navbar/NavBar";
import User from "../../../UI/Utils/User";
import {
  DESKTOP_WIDTH,
  PROJECT_ID,
  goTo,
  renderMenu,
  setViewportWidth,
} from "./SideMenuHarness";

/*
 * AI CLARITY, NON-COLLIDING NAMING, SETTINGS GROUPING, ONBOARDING & CODE
 * HANDOFF (#11669).
 */

let billingEnabledForTest: boolean = false;

jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "BILLING_ENABLED", {
    get: (): boolean => {
      return billingEnabledForTest;
    },
  });

  return mocked;
});

const ENGLISH_TRANSLATOR: Translator = createTranslator(undefined);

function buildAllPageSearchDescriptors(): Array<PageSearchCommandDescriptor> {
  return buildPageSearchCommandDescriptors({
    areas: PAGE_SEARCH_AREAS,
    availability: {
      isBillingEnabled: true,
      isMonitorGroupsEnabled: true,
      canDeleteProject: true,
    },
    getRouteTemplate: (pageKey: string): string | undefined => {
      return RouteMap[pageKey as PageMap]?.toString();
    },
    getRoutePath: (pageKey: string): string | undefined => {
      const template: string | undefined =
        RouteMap[pageKey as PageMap]?.toString();
      return template ? template.replace(":projectId", PROJECT_ID) : undefined;
    },
    getProductTitle: (): string | undefined => {
      return undefined;
    },
    translate: (text: string): string => {
      return text;
    },
    catalog: [],
  });
}

function readDashboardNavigationItems(): DashboardNavigationItems {
  let captured: DashboardNavigationItems | null = null;

  const Probe: React.FunctionComponent = (): React.ReactElement => {
    captured = useDashboardNavigationItems();
    return <div />;
  };

  render(<Probe />);
  if (!captured) {
    throw new Error("Expected useDashboardNavigationItems() to run");
  }
  return captured;
}

beforeEach(() => {
  billingEnabledForTest = false;
  setViewportWidth(DESKTOP_WIDTH);
  goTo(`/dashboard/${PROJECT_ID}/settings`);
});

afterEach(() => {
  jest.restoreAllMocks();
  cleanup();
});

describe("LLM Observability naming, icon distinction, and search aliases", () => {
  test("ProductCatalog and NavigationItems name it LLM Observability with a non-Sparkles icon", () => {
    expect(PRODUCT_TITLES[ProductKey.Llm]).toBe("LLM Observability");
    expect(getProductTitle(ProductKey.Llm)).toBe("LLM Observability");

    const { moreMenuItems } = readDashboardNavigationItems();
    const navItem: MoreMenuItem | undefined = moreMenuItems.find(
      (item: MoreMenuItem): boolean => {
        return item.key === ProductKey.Llm;
      },
    );
    expect(navItem?.icon).toBe(IconProp.CPUChip);
    expect(navItem?.icon).not.toBe(IconProp.Sparkles);
    expect(navItem?.keywords).toEqual(
      expect.arrayContaining(["ai / llm", "ai/llm"]),
    );
  });

  test("searching former title 'AI / LLM' finds LLM Observability in Command Palette", () => {
    const llmArea: PageSearchArea | undefined = PAGE_SEARCH_AREAS.find(
      (area: PageSearchArea): boolean => {
        return area.id === "llm";
      },
    );
    expect(llmArea?.title).toBe("LLM Observability");
    expect(llmArea?.formerTitles).toContain("AI / LLM");

    const descriptors: Array<PageSearchCommandDescriptor> =
      buildAllPageSearchDescriptors();
    const llmHits: Array<PageSearchCommandDescriptor> = descriptors.filter(
      (entry: PageSearchCommandDescriptor): boolean => {
        return (
          entry.areaId === "llm" &&
          entry.breadcrumb[0] === "LLM Observability" &&
          entry.breadcrumbKeywords.some((kw: string): boolean => {
            return kw.toLowerCase().includes("ai / llm");
          })
        );
      },
    );
    expect(llmHits.length).toBeGreaterThan(0);
  });

  test("searching 'AI Logs' still finds Project Settings > AI > AI Activity and record AI Activity pages", () => {
    const descriptors: Array<PageSearchCommandDescriptor> =
      buildAllPageSearchDescriptors();
    const aiLogsRoutePath: string = (
      RouteMap[PageMap.SETTINGS_AI_LOGS]?.toString() || ""
    ).replace(":projectId", PROJECT_ID);
    const settingsActivity: PageSearchCommandDescriptor | undefined =
      descriptors.find((entry: PageSearchCommandDescriptor): boolean => {
        return (
          entry.routePath === aiLogsRoutePath &&
          !entry.isAction &&
          !entry.isSetting
        );
      });

    expect(settingsActivity?.title).toBe("AI Activity");
    expect(
      [
        ...(settingsActivity?.titleAliases || []),
        ...(settingsActivity?.keywords || []),
      ].some((kw: string): boolean => {
        return kw.toLowerCase().includes("ai logs");
      }),
    ).toBe(true);

    const aiLogsRecordEntries: Array<RecordPageSearchPage> =
      RECORD_PAGE_SEARCH_KINDS.flatMap(
        (kind: RecordPageSearchKind): Array<RecordPageSearchPage> => {
          return kind.pages.filter((entry: RecordPageSearchPage): boolean => {
            return String(entry.page).endsWith("_VIEW_AI_LOGS");
          });
        },
      );
    expect(aiLogsRecordEntries.length).toBeGreaterThan(10);
    for (const entry of aiLogsRecordEntries) {
      expect(entry.title).toMatch(/Activity/);
      expect(entry.formerTitles?.length).toBeGreaterThan(0);
    }
  });
});

describe("ProductOnboardings drift fixes", () => {
  test("AI Insights uses full name 'AI Insights' with proactive-detection anchor, and Code links to ai/ai-agent", () => {
    const insights: ProductOnboarding =
      PRODUCT_ONBOARDINGS[ProductKey.AIInsights];
    expect(insights.name).toBe("AI Insights");
    expect(insights.docsRoute.toString()).toBe(
      "/docs/ai/ai-sre#insights-proactive-detection",
    );

    const code: ProductOnboarding = PRODUCT_ONBOARDINGS[ProductKey.Code];
    expect(code.docsRoute.toString()).toBe("/docs/ai/ai-agent");
  });
});

describe("Project Settings > AI visual grouping and MCP direction subtitles", () => {
  test("renders the four sub-groups and distinguishes Inbound MCP Server from Outbound External MCP Servers", async () => {
    billingEnabledForTest = true;
    await renderMenu(<SettingsSideMenu />);

    const groupLabels: Array<string> = Array.from(
      document.querySelectorAll('[data-testid="side-menu-group-label"]'),
    ).map((el: Element): string => {
      return el.textContent?.trim() || "";
    });

    expect(groupLabels).toEqual([
      "General & Guardrails",
      "Models & Credits",
      "MCP: Inbound & Outbound",
      "Outcomes & Activity",
    ]);

    const subtitles: Array<string> = Array.from(
      document.querySelectorAll('[data-testid="side-menu-item-subtitle"]'),
    ).map((el: Element): string => {
      return el.textContent?.trim() || "";
    });

    expect(subtitles).toEqual([
      "Models powering OneUptime AI",
      "Inbound — connect external AI clients",
      "Outbound — tools for OneUptime AI",
    ]);
  });
});

describe("AIChatUnavailableView self-hosted 1-click LLM provider setup", () => {
  test("shows Connect an LLM Provider plus Configure Global LLM Providers for self-hosted Master Admins", () => {
    billingEnabledForTest = false;
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);

    render(
      <AIChatUnavailableView
        reason={AIChatUnavailableReason.NoProviderConfigured}
      />,
    );

    expect(screen.getByTestId("ask-ai-unavailable-action")).toHaveTextContent(
      "Connect an LLM Provider",
    );
    const adminLink: HTMLElement = screen.getByTestId(
      "ask-ai-unavailable-admin-providers",
    );
    expect(adminLink).toHaveTextContent("Configure Global LLM Providers");
    expect(adminLink.getAttribute("href")).toContain("/settings/llm-providers");
  });

  test("omits global admin link for non-master-admin or cloud billing installs", () => {
    billingEnabledForTest = false;
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);

    render(
      <AIChatUnavailableView
        reason={AIChatUnavailableReason.NoProviderConfigured}
      />,
    );

    expect(screen.getByTestId("ask-ai-unavailable-action")).toHaveTextContent(
      "Connect an LLM Provider",
    );
    expect(
      screen.queryByTestId("ask-ai-unavailable-admin-providers"),
    ).toBeNull();
  });
});

describe("Ask AI -> Code handoff", () => {
  test("enables handoff for Incident, Alert, Exception, and Trace pages with an entityId", () => {
    expect(
      isCodeHandoffContext({
        type: AIChatPageContextType.Incident,
        entityId: "inc-1",
      }),
    ).toBe(true);
    expect(
      isCodeHandoffContext({
        type: AIChatPageContextType.Alert,
        entityId: "alt-1",
      }),
    ).toBe(true);
    expect(
      isCodeHandoffContext({
        type: AIChatPageContextType.Exception,
        entityId: "exc-1",
      }),
    ).toBe(true);
    expect(
      isCodeHandoffContext({
        type: AIChatPageContextType.Trace,
        entityId: "tr-1",
      }),
    ).toBe(true);

    // Non-code contexts or list views without an entityId do not offer handoff.
    expect(isCodeHandoffContext({ type: AIChatPageContextType.Incident })).toBe(
      false,
    );
    expect(
      isCodeHandoffContext({
        type: AIChatPageContextType.Home,
        entityId: "home",
      }),
    ).toBe(false);
    expect(isCodeHandoffContext(undefined)).toBe(false);
  });

  test("builds prefilled /code?prompt=... route and round-trips query reading", () => {
    const context: AIChatPageContext = {
      type: AIChatPageContextType.Incident,
      entityId: "inc-42",
      entityTitle: "Checkout 500s",
    };

    const prompt: string | null = buildCodeHandoffPrompt(
      context,
      ENGLISH_TRANSLATOR,
    );
    expect(prompt).toContain("Checkout 500s");
    expect(prompt).toContain("inc-42");

    const route: Route | null = buildCodeHandoffRoute(
      context,
      ENGLISH_TRANSLATOR,
    );
    expect(route).not.toBeNull();
    const url: string = route!.toString();
    expect(url).toContain("/code?prompt=");

    const query: string = decodeURIComponent(url.split("?prompt=")[1] || "");
    expect(readCodeHandoffPromptFromQuery(query)).toBe(prompt);
  });
});
