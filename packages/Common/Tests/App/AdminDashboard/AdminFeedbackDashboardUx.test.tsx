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
  waitFor,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ADMIN DASHBOARD > FEEDBACK UX REDESIGN (#13005).
 *
 * Covers the pure view-model helpers, KPI overview strip, tab navigation,
 * search + kind + quick-filter controls, topic drill-down from By Question
 * and Docs Pages, empty/filtered/loading/error states, Ask AI & Docs
 * visual breakdowns, consolidated Settings + paused collection state,
 * accessibility roles, and RTL / German rendering.
 */

jest.setTimeout(60000);

let billingEnabled: boolean = false;

const mockFetchFeedbackSummary: MockFunction = getJestMockFunction();
const mockFetchFeedbackList: MockFunction = getJestMockFunction();
const mockDeleteFeedbackAnswer: MockFunction = getJestMockFunction();

let askSwitchOnChange: ((isOn: boolean) => void) | undefined;

jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;
  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return billingEnabled;
    },
  });

  return mockedConfig;
});

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Utils/ProductFeedback",
  () => {
    return {
      __esModule: true,
      fetchFeedbackSummary: (...args: Array<unknown>): unknown => {
        return mockFetchFeedbackSummary(...args);
      },
      fetchFeedbackList: (...args: Array<unknown>): unknown => {
        return mockFetchFeedbackList(...args);
      },
      deleteFeedbackAnswer: (...args: Array<unknown>): unknown => {
        return mockDeleteFeedbackAnswer(...args);
      },
    };
  },
);

jest.mock("../../../UI/Components/ModelSwitch/ModelSwitchCard", () => {
  const react: typeof React = jest.requireActual("react") as typeof React;

  return {
    __esModule: true,
    default: (props: {
      cardTitle?: string;
      column?: string;
      dataTestId?: string;
      onChange?: (isOn: boolean) => void;
    }) => {
      if (props.column === "disableProductFeedback") {
        askSwitchOnChange = props.onChange;
      }

      return react.createElement(
        "div",
        { "data-testid": props.dataTestId, "data-column": props.column },
        props.cardTitle,
      );
    },
  };
});

jest.mock("../../../UI/Components/Page/Page", () => {
  const react: typeof React = jest.requireActual("react") as typeof React;

  return {
    __esModule: true,
    default: (props: {
      title?: string;
      description?: string;
      headerRight?: React.ReactNode;
      children?: React.ReactNode;
    }) => {
      return react.createElement(
        "div",
        { "data-testid": "page", "data-title": props.title },
        props.description
          ? react.createElement(
              "p",
              { "data-testid": "page-description" },
              props.description,
            )
          : null,
        props.headerRight
          ? react.createElement(
              "div",
              { "data-testid": "page-header-right" },
              props.headerRight,
            )
          : null,
        props.children,
      );
    },
  };
});

import FeedbackPage from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Feedback/Index";
import {
  FeedbackOverviewMetrics,
  FeedbackQuickFilter,
  computeFeedbackOverviewMetrics,
  formatFeedbackPercent,
  getFeedbackAnswerTone,
  getFeedbackPageDisplay,
  getFeedbackTopicTone,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Feedback/FeedbackHelpers";
import { AskAiSourceOfNoProduct } from "../../../Types/AI/AskAiRatings";
import ProductKey from "../../../Types/Product/ProductKey";
import {
  DocsFeedbackReason,
  GiveFeedbackCategory,
  PRODUCT_FEEDBACK_RETENTION_IN_DAYS,
  ProductFeedbackAdminSummary,
  ProductFeedbackKind,
  ProductFeedbackListItem,
  summarizeDocsPageFeedback,
  summarizeProductFeedback,
} from "../../../Types/ProductFeedback/ProductFeedback";
import { PillTone } from "../../../UI/Components/Pill/PillTone";
import { resetTabUrlStateForTests } from "../../../UI/Components/Tabs/Tabs";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

async function localeInstance(lang: string = "en"): Promise<i18n> {
  const instance: i18n = createInstance();
  const enLocale: Record<string, unknown> = JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
  ) as Record<string, unknown>;
  const targetLocale: Record<string, unknown> =
    lang === "en"
      ? enLocale
      : (JSON.parse(
          fs.readFileSync(path.join(LOCALES_DIR, `${lang}.json`), "utf8"),
        ) as Record<string, unknown>);

  await instance.init({
    lng: lang,
    fallbackLng: "en",
    resources: {
      en: { translation: enLocale },
      [lang]: { translation: targetLocale },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

const ANSWERS: Array<ProductFeedbackListItem> = [
  {
    id: "13005000-0000-4000-8000-000000000001",
    kind: ProductFeedbackKind.General,
    topic: GiveFeedbackCategory.Broken,
    score: null,
    isPositive: null,
    details: "Add SLO does nothing after I pick a monitor and press Save.",
    page: "/dashboard/:projectId/slos",
    version: "16.0.0",
    createdAt: "2026-11-18T08:48:00.000Z",
  },
  {
    id: "13005000-0000-4000-8000-000000000002",
    kind: ProductFeedbackKind.SetupFlow,
    topic: "website_down",
    score: 2,
    isPositive: null,
    details: "The test email went to spam.",
    page: "/dashboard/:projectId/monitors/setup",
    version: "16.0.0",
    createdAt: "2026-11-18T08:15:00.000Z",
  },
  {
    id: "13005000-0000-4000-8000-000000000003",
    kind: ProductFeedbackKind.DocsPage,
    topic: "monitor/website-monitor",
    score: null,
    isPositive: false,
    details: null,
    reason: DocsFeedbackReason.Unclear,
    page: "/docs/de/monitor/website-monitor",
    version: "16.0.0",
    createdAt: "2026-11-18T07:40:00.000Z",
  },
  {
    id: "13005000-0000-4000-8000-000000000004",
    kind: ProductFeedbackKind.Explanation,
    topic: "how_oneuptime_works",
    score: null,
    isPositive: true,
    details: null,
    page: "/dashboard/:projectId/home",
    version: "16.0.0",
    createdAt: "2026-11-18T07:00:00.000Z",
  },
];

function populatedSummary(
  overrides: Partial<ProductFeedbackAdminSummary> = {},
): ProductFeedbackAdminSummary {
  return {
    sinceDays: 90,
    retentionInDays: PRODUCT_FEEDBACK_RETENTION_IN_DAYS,
    topics: summarizeProductFeedback(
      ANSWERS.map((answer: ProductFeedbackListItem) => {
        return {
          kind: answer.kind,
          topic: answer.topic,
          score: answer.score,
          isPositive: answer.isPositive,
          hasDetails: Boolean(answer.details),
        };
      }),
    ),
    docsPages: summarizeDocsPageFeedback([
      {
        page: "monitor/website-monitor",
        isHelpful: false,
        reason: DocsFeedbackReason.Unclear,
      },
      {
        page: "monitor/website-monitor",
        isHelpful: false,
        reason: DocsFeedbackReason.Missing,
      },
      { page: "monitor/website-monitor", isHelpful: true, reason: null },
      { page: "status-pages/subscribers", isHelpful: true, reason: null },
    ]),
    askAi: {
      helpful: 42,
      notHelpful: 9,
      ratedDown: billingEnabled
        ? null
        : [
            {
              question: "Why did checkout-api page twice last night?",
              ratedAt: "2026-11-18T08:30:00.000Z",
            },
          ],
      ratedDownDrewOn: [
        { source: ProductKey.Logs, answers: 4 },
        { source: AskAiSourceOfNoProduct.Docs, answers: 2 },
      ],
    },
    ...overrides,
  };
}

async function renderFeedback(lang: string = "en"): Promise<void> {
  render(
    <I18nextProvider i18n={await localeInstance(lang)}>
      <FeedbackPage />
    </I18nextProvider>,
  );
}

beforeEach(() => {
  billingEnabled = false;
  askSwitchOnChange = undefined;
  resetTabUrlStateForTests();
  mockFetchFeedbackSummary.mockReset();
  mockFetchFeedbackList.mockReset();
  mockDeleteFeedbackAnswer.mockReset();

  mockFetchFeedbackSummary.mockResolvedValue(populatedSummary() as never);
  mockFetchFeedbackList.mockResolvedValue({
    items: ANSWERS,
    count: ANSWERS.length,
  } as never);
});

afterEach(() => {
  cleanup();
  resetTabUrlStateForTests();
});

describe("FeedbackHelpers pure view-model logic", () => {
  test("computes overview metrics across product, docs, and Ask AI for self-hosted vs Cloud", () => {
    const summary: ProductFeedbackAdminSummary = populatedSummary();
    const selfHosted: FeedbackOverviewMetrics = computeFeedbackOverviewMetrics(
      summary,
      false,
    );

    expect(selfHosted.productAnswers).toBe(3);
    expect(selfHosted.productAnswersWithDetails).toBe(2);
    expect(selfHosted.productNeedsAttention).toBe(2); // 1 broken + 1 hard setup
    expect(selfHosted.docsAnswers).toBe(4);
    expect(selfHosted.docsHelpful).toBe(2);
    expect(selfHosted.docsNotHelpful).toBe(2);
    expect(selfHosted.docsHelpfulPercent).toBe(50);
    expect(selfHosted.askAiHelpful).toBe(42);
    expect(selfHosted.askAiNotHelpful).toBe(9);
    expect(selfHosted.askAiTotal).toBe(51);
    expect(selfHosted.askAiHelpfulPercent).toBe(82);
    expect(selfHosted.totalAnswers).toBe(7);
    expect(selfHosted.totalNeedsAttention).toBe(4);

    // On Cloud, docs metrics are excluded.
    const cloud: FeedbackOverviewMetrics = computeFeedbackOverviewMetrics(
      summary,
      true,
    );
    expect(cloud.docsAnswers).toBe(0);
    expect(cloud.docsHelpfulPercent).toBeNull();
    expect(cloud.totalAnswers).toBe(3);
    expect(cloud.totalNeedsAttention).toBe(2);
  });

  test("maps answer ratings to calm semantic PillTones", () => {
    expect(
      getFeedbackAnswerTone({
        kind: ProductFeedbackKind.SetupFlow,
        score: 1,
        isPositive: null,
      }),
    ).toBe(PillTone.Danger);
    expect(
      getFeedbackAnswerTone({
        kind: ProductFeedbackKind.SetupFlow,
        score: 2,
        isPositive: null,
      }),
    ).toBe(PillTone.Warning);
    expect(
      getFeedbackAnswerTone({
        kind: ProductFeedbackKind.SetupFlow,
        score: 3,
        isPositive: null,
      }),
    ).toBe(PillTone.Neutral);
    expect(
      getFeedbackAnswerTone({
        kind: ProductFeedbackKind.SetupFlow,
        score: 5,
        isPositive: null,
      }),
    ).toBe(PillTone.Success);
    expect(
      getFeedbackAnswerTone({
        kind: ProductFeedbackKind.Explanation,
        score: null,
        isPositive: true,
      }),
    ).toBe(PillTone.Success);
    expect(
      getFeedbackAnswerTone({
        kind: ProductFeedbackKind.DocsPage,
        score: null,
        isPositive: false,
      }),
    ).toBe(PillTone.Warning);
  });

  test("maps topic summaries to semantic tones", () => {
    expect(
      getFeedbackTopicTone({
        kind: ProductFeedbackKind.SetupFlow,
        topic: "website_down",
        answers: 2,
        averageScore: 1.5,
        hardAnswers: 2,
        positiveAnswers: 0,
        negativeAnswers: 0,
        answersWithDetails: 1,
      }),
    ).toBe(PillTone.Danger);
    expect(
      getFeedbackTopicTone({
        kind: ProductFeedbackKind.SetupFlow,
        topic: "on_call",
        answers: 2,
        averageScore: 3.0,
        hardAnswers: 0,
        positiveAnswers: 0,
        negativeAnswers: 0,
        answersWithDetails: 0,
      }),
    ).toBe(PillTone.Warning);
    expect(
      getFeedbackTopicTone({
        kind: ProductFeedbackKind.SetupFlow,
        topic: "status_page",
        answers: 2,
        averageScore: 4.5,
        hardAnswers: 0,
        positiveAnswers: 0,
        negativeAnswers: 0,
        answersWithDetails: 0,
      }),
    ).toBe(PillTone.Success);
    expect(
      getFeedbackTopicTone({
        kind: ProductFeedbackKind.General,
        topic: GiveFeedbackCategory.Broken,
        answers: 1,
        averageScore: null,
        hardAnswers: 0,
        positiveAnswers: 0,
        negativeAnswers: 0,
        answersWithDetails: 1,
      }),
    ).toBe(PillTone.Danger);
  });

  test("formats anonymized dashboard and docs routes into readable labels without truncation", () => {
    expect(
      getFeedbackPageDisplay(
        "/dashboard/:projectId/slos",
        ProductFeedbackKind.General,
      ),
    ).toEqual({
      labelKey: "SLOs",
      shortRoute: "/slos",
      fullRoute: "/dashboard/:projectId/slos",
      docsLanguage: null,
    });

    expect(
      getFeedbackPageDisplay(
        "/dashboard/:projectId/monitors/setup",
        ProductFeedbackKind.SetupFlow,
      ),
    ).toEqual({
      labelKey: "Monitors",
      shortRoute: "/monitors/setup",
      fullRoute: "/dashboard/:projectId/monitors/setup",
      docsLanguage: null,
    });

    expect(
      getFeedbackPageDisplay(
        "/docs/de/monitor/website-monitor",
        ProductFeedbackKind.DocsPage,
      ),
    ).toEqual({
      labelKey: null,
      shortRoute: "monitor/website-monitor",
      fullRoute: "/docs/de/monitor/website-monitor",
      docsLanguage: "de",
    });

    expect(
      getFeedbackPageDisplay("/custom/path", ProductFeedbackKind.General),
    ).toEqual({
      labelKey: null,
      shortRoute: "/custom/path",
      fullRoute: "/custom/path",
      docsLanguage: null,
    });

    expect(getFeedbackPageDisplay("", ProductFeedbackKind.General)).toEqual({
      labelKey: null,
      shortRoute: "",
      fullRoute: "",
      docsLanguage: null,
    });
  });

  test("formats percentages in English and Persian, and Arabic in Latin digits", () => {
    expect(formatFeedbackPercent(82, "en")).toBe("82%");
    expect(formatFeedbackPercent(82, "fa")).toContain("۸۲");
    // A pinned locale (getNumberLocale), for every region of Arabic too.
    expect(formatFeedbackPercent(82, "ar")).toContain("82");
    expect(formatFeedbackPercent(82, "ar-EG")).toContain("82");
  });
});

describe("KPI Overview Strip & Tab Navigation", () => {
  test("renders 4 interactive KPI cards on self-hosted and switches tabs/filters on click", async () => {
    await renderFeedback();

    const overview: HTMLElement = await screen.findByTestId(
      "admin-feedback-overview",
    );

    expect(
      within(overview).getByTestId("admin-feedback-kpi-answers"),
    ).toHaveTextContent("7");
    expect(
      within(overview).getByTestId("admin-feedback-kpi-attention"),
    ).toHaveTextContent("4");
    expect(
      within(overview).getByTestId("admin-feedback-kpi-ask-ai"),
    ).toHaveTextContent("82%");
    expect(
      within(overview).getByTestId("admin-feedback-kpi-docs"),
    ).toHaveTextContent("50%");

    // Clicking Needs attention activates the Needs attention filter on Responses.
    fireEvent.click(screen.getByTestId("admin-feedback-kpi-attention"));

    await waitFor(() => {
      expect(mockFetchFeedbackList).toHaveBeenLastCalledWith(
        expect.objectContaining({
          onlyNeedsAttention: true,
        }),
      );
    });

    // Clicking Ask AI Helpful jumps to the Ask AI tab.
    fireEvent.click(screen.getByTestId("admin-feedback-kpi-ask-ai"));
    expect(screen.getByTestId("tab-Ask AI")).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Clicking Docs Helpful jumps to the Docs Pages tab.
    fireEvent.click(screen.getByTestId("admin-feedback-kpi-docs"));
    expect(screen.getByTestId("tab-Docs Pages")).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  test("renders 3 KPI cards and omits Docs Pages tab on OneUptime Cloud", async () => {
    billingEnabled = true;
    mockFetchFeedbackSummary.mockResolvedValue(populatedSummary() as never);

    await renderFeedback();

    await screen.findByTestId("admin-feedback-overview");
    expect(screen.queryByTestId("admin-feedback-kpi-docs")).toBeNull();
    expect(screen.queryByTestId("tab-Docs Pages")).toBeNull();
    expect(screen.getByTestId("page-description")).toHaveTextContent(
      "See what people struggled with across product flows and Ask AI.",
    );
  });

  test("shows a skeleton strip while summary is loading", async () => {
    mockFetchFeedbackSummary.mockReturnValue(new Promise(() => {}) as never);

    await renderFeedback();

    expect(
      screen.getByTestId("admin-feedback-overview-loading"),
    ).toBeInTheDocument();
  });
});

describe("Responses search, quick filters, drill-down, and empty states", () => {
  test("filters by quick filter (With comments / Needs attention) and debounced search, then clears cleanly", async () => {
    await renderFeedback();
    await screen.findByTestId("admin-feedback-overview");

    // Click "With comments" quick filter.
    fireEvent.click(
      screen.getByTestId(
        `admin-feedback-quick-filter-${FeedbackQuickFilter.WithComments}`,
      ),
    );

    await waitFor(() => {
      expect(mockFetchFeedbackList).toHaveBeenLastCalledWith(
        expect.objectContaining({
          onlyWithDetails: true,
        }),
      );
    });

    // Active filters bar appears with Clear filters button.
    expect(
      screen.getByTestId("admin-feedback-active-filters"),
    ).toBeInTheDocument();

    // Type a search query (debounced).
    fireEvent.change(screen.getByTestId("admin-feedback-search"), {
      target: { value: "spam" },
    });

    await waitFor(() => {
      expect(mockFetchFeedbackList).toHaveBeenLastCalledWith(
        expect.objectContaining({
          onlyWithDetails: true,
          search: "spam",
        }),
      );
    });

    // Clear all filters.
    fireEvent.click(screen.getByTestId("admin-feedback-clear-filters"));

    await waitFor(() => {
      expect(mockFetchFeedbackList).toHaveBeenLastCalledWith({
        kind: null,
        skip: 0,
        limit: expect.any(Number),
      });
    });
    expect(screen.queryByTestId("admin-feedback-active-filters")).toBeNull();
  });

  test("shows filtered empty state with Clear filters button when filters match nothing", async () => {
    await renderFeedback();
    await screen.findByTestId("admin-feedback-overview");

    mockFetchFeedbackList.mockResolvedValue({ items: [], count: 0 } as never);

    fireEvent.click(
      screen.getByTestId(
        `admin-feedback-quick-filter-${FeedbackQuickFilter.NeedsAttention}`,
      ),
    );

    expect(
      await screen.findByTestId("admin-feedback-list-filtered-empty"),
    ).toHaveTextContent("No matching answers");

    fireEvent.click(screen.getByTestId("admin-feedback-empty-clear-filters"));

    await waitFor(() => {
      expect(mockFetchFeedbackList).toHaveBeenLastCalledWith({
        kind: null,
        skip: 0,
        limit: expect.any(Number),
      });
    });
  });

  test("drills down from By Question into Responses pre-filtered by kind and topic", async () => {
    await renderFeedback();
    await screen.findByTestId("admin-feedback-overview");

    fireEvent.click(screen.getByTestId("tab-By Question"));

    const summaryBody: HTMLElement = document.getElementById(
      "admin-feedback-summary-body",
    ) as HTMLElement;
    const firstRow: HTMLElement = summaryBody.querySelector(
      "tr",
    ) as HTMLElement;

    fireEvent.click(
      within(firstRow).getByRole("button", { name: "View answers" }),
    );

    await waitFor(() => {
      expect(screen.getByTestId("tab-Responses")).toHaveAttribute(
        "aria-selected",
        "true",
      );
    });
    await waitFor(() => {
      expect(mockFetchFeedbackList).toHaveBeenLastCalledWith(
        expect.objectContaining({
          kind: ProductFeedbackKind.SetupFlow,
          topic: "website_down",
        }),
      );
    });
    expect(screen.getByTestId("admin-feedback-topic-pill")).toHaveTextContent(
      "Topic: Know when my website or API is down",
    );
  });

  test("drills down from Docs Pages into Responses pre-filtered to that docs page", async () => {
    await renderFeedback();
    await screen.findByTestId("admin-feedback-overview");

    fireEvent.click(screen.getByTestId("tab-Docs Pages"));

    const docsBody: HTMLElement = document.getElementById(
      "admin-feedback-docs-body",
    ) as HTMLElement;
    const firstRow: HTMLElement = docsBody.querySelector("tr") as HTMLElement;

    fireEvent.click(
      within(firstRow).getByRole("button", { name: "View answers" }),
    );

    await waitFor(() => {
      expect(screen.getByTestId("tab-Responses")).toHaveAttribute(
        "aria-selected",
        "true",
      );
    });
    await waitFor(() => {
      expect(mockFetchFeedbackList).toHaveBeenLastCalledWith(
        expect.objectContaining({
          kind: ProductFeedbackKind.DocsPage,
          topic: "monitor/website-monitor",
        }),
      );
    });
  });
});

describe("Ask AI, Docs off-state, and Settings panels", () => {
  test("shows Ask AI empty state when zero answers have been rated", async () => {
    mockFetchFeedbackSummary.mockResolvedValue(
      populatedSummary({
        askAi: {
          helpful: 0,
          notHelpful: 0,
          ratedDown: null,
          ratedDownDrewOn: [],
        },
      }) as never,
    );

    await renderFeedback();
    await screen.findByTestId("admin-feedback-overview");

    fireEvent.click(screen.getByTestId("tab-Ask AI"));

    expect(
      await screen.findByTestId("admin-feedback-ask-ai-empty"),
    ).toHaveTextContent("No answers rated yet");
  });

  test("shows Ask AI rated-down questions heading on self-hosted", async () => {
    await renderFeedback();
    await screen.findByTestId("admin-feedback-overview");

    fireEvent.click(screen.getByTestId("tab-Ask AI"));

    expect(
      screen.getByText("Questions behind rated-down answers"),
    ).toBeVisible();
    expect(
      screen.getByTestId("admin-feedback-ask-ai-rated-down"),
    ).toHaveTextContent("Why did checkout-api page twice last night?");
  });

  test("shows Docs turned-off state with Open Settings button that switches to Settings tab", async () => {
    mockFetchFeedbackSummary.mockResolvedValue(
      populatedSummary({
        docsPages: [],
      }) as never,
    );

    await renderFeedback();
    await screen.findByTestId("admin-feedback-overview");

    fireEvent.click(screen.getByTestId("tab-Docs Pages"));

    expect(
      await screen.findByTestId("admin-feedback-docs-off"),
    ).toHaveTextContent("Docs feedback is turned off");

    fireEvent.click(screen.getByTestId("admin-feedback-docs-open-settings"));

    expect(screen.getByTestId("tab-Settings")).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByTestId("admin-feedback-docs-switch")).toBeVisible();
  });

  test("groups both switches and Retention & Privacy card in Settings, and shows Collection paused pill when off", async () => {
    await renderFeedback();
    await screen.findByTestId("admin-feedback-overview");

    expect(screen.queryByTestId("admin-feedback-paused-pill")).toBeNull();

    await act(async () => {
      askSwitchOnChange?.(false);
    });

    expect(screen.getByTestId("admin-feedback-paused-pill")).toHaveTextContent(
      "Collection paused",
    );

    fireEvent.click(screen.getByTestId("tab-Settings"));
    expect(screen.getByTestId("admin-feedback-switch")).toBeVisible();
    expect(screen.getByTestId("admin-feedback-docs-switch")).toBeVisible();
    expect(screen.getByText("Retention and Privacy")).toBeVisible();
    expect(screen.getByText("Anonymous by default")).toBeVisible();
  });

  test("Refresh button in header reloads both summary and list", async () => {
    await renderFeedback();
    await screen.findByTestId("admin-feedback-overview");

    expect(mockFetchFeedbackSummary).toHaveBeenCalledTimes(1);
    expect(mockFetchFeedbackList).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("admin-feedback-refresh"));

    await waitFor(() => {
      expect(mockFetchFeedbackSummary).toHaveBeenCalledTimes(2);
      expect(mockFetchFeedbackList).toHaveBeenCalledTimes(2);
    });
  });

  test("renders accessible tablist and radiogroup roles in German and Persian", async () => {
    await renderFeedback("de");
    await screen.findByTestId("admin-feedback-overview");

    expect(screen.getByRole("tablist")).toBeInTheDocument();
    expect(screen.getByRole("radiogroup")).toBeInTheDocument();
    expect(screen.getByTestId("tab-Settings")).toHaveTextContent(
      "Einstellungen",
    );

    cleanup();
    resetTabUrlStateForTests();

    await renderFeedback("fa");
    await screen.findByTestId("admin-feedback-overview");
    expect(screen.getByTestId("tab-Settings")).toHaveTextContent("تنظیمات");
  });
});
