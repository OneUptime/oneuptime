import { getNumberLocale } from "Common/Types/DateLanguage";
import { PRODUCT_TITLES } from "Common/Types/Product/ProductCatalog";
import ProductKey from "Common/Types/Product/ProductKey";
import {
  DocsPageFeedbackSummary,
  GiveFeedbackCategory,
  NEEDS_ATTENTION_GIVE_FEEDBACK_CATEGORIES,
  PRODUCT_FEEDBACK_HARD_SCORE,
  ProductFeedbackAdminSummary,
  ProductFeedbackKind,
  ProductFeedbackTopicSummary,
} from "Common/Types/ProductFeedback/ProductFeedback";
import { translationKey } from "Common/Types/Translator";
import { PillTone } from "Common/UI/Components/Pill/PillTone";

/*
 * Pure view-model helpers for Admin Dashboard > Feedback (#13005).
 *
 * Keeps metric roll-ups, semantic pill tones, and human-readable page route
 * formatting cleanly separated from React rendering so every rule is easy
 * to verify in unit tests.
 */

export enum FeedbackQuickFilter {
  All = "all",
  NeedsAttention = "needs_attention",
  WithComments = "with_comments",
}

export enum FeedbackTabName {
  Responses = "Responses",
  ByQuestion = "By Question",
  AskAi = "Ask AI",
  DocsPages = "Docs Pages",
  Settings = "Settings",
}

// Ensures every tab title is picked up by the Admin Dashboard locale scanner.
export const FEEDBACK_TAB_TITLES: Readonly<Record<FeedbackTabName, string>> = {
  [FeedbackTabName.Responses]: translationKey("Responses"),
  [FeedbackTabName.ByQuestion]: translationKey("By Question"),
  [FeedbackTabName.AskAi]: translationKey("Ask AI"),
  [FeedbackTabName.DocsPages]: translationKey("Docs Pages"),
  [FeedbackTabName.Settings]: translationKey("Settings"),
};

export interface FeedbackOverviewMetrics {
  productAnswers: number;
  productAnswersWithDetails: number;
  productNeedsAttention: number;
  docsAnswers: number;
  docsHelpful: number;
  docsNotHelpful: number;
  docsHelpfulPercent: number | null;
  askAiHelpful: number;
  askAiNotHelpful: number;
  askAiTotal: number;
  askAiHelpfulPercent: number | null;
  totalAnswers: number;
  totalNeedsAttention: number;
}

export interface FeedbackPageDisplay {
  /*
   * Human-readable product area key (already present in AdminDashboard's
   * locales), or null for custom/unrecognized routes or docs pages.
   */
  labelKey: string | null;
  // Compact route with the redundant `/dashboard/:projectId` prefix stripped.
  shortRoute: string;
  // Exact anonymized route stored on the answer.
  fullRoute: string;
  // Docs language code (e.g. "de") when the answer came from `/docs/<lang>/...`.
  docsLanguage: string | null;
}

const DASHBOARD_SECTION_LABELS: Readonly<Record<string, string>> = {
  home: translationKey("Home"),
  monitors: PRODUCT_TITLES[ProductKey.Monitors],
  incidents: PRODUCT_TITLES[ProductKey.Incidents],
  alerts: PRODUCT_TITLES[ProductKey.Alerts],
  "status-pages": PRODUCT_TITLES[ProductKey.StatusPages],
  "scheduled-maintenance-events":
    PRODUCT_TITLES[ProductKey.ScheduledMaintenance],
  "on-call-duty": PRODUCT_TITLES[ProductKey.OnCall],
  logs: PRODUCT_TITLES[ProductKey.Logs],
  metrics: PRODUCT_TITLES[ProductKey.Metrics],
  traces: PRODUCT_TITLES[ProductKey.Traces],
  exceptions: PRODUCT_TITLES[ProductKey.Exceptions],
  profiles: PRODUCT_TITLES[ProductKey.Profiles],
  dashboards: PRODUCT_TITLES[ProductKey.Dashboards],
  workflows: PRODUCT_TITLES[ProductKey.Workflows],
  runbooks: PRODUCT_TITLES[ProductKey.Runbooks],
  services: PRODUCT_TITLES[ProductKey.Services],
  slos: PRODUCT_TITLES[ProductKey.Slos],
  hosts: PRODUCT_TITLES[ProductKey.Hosts],
  kubernetes: PRODUCT_TITLES[ProductKey.Kubernetes],
  "ai-chat": PRODUCT_TITLES[ProductKey.AIChat],
  settings: translationKey("Settings"),
};

const DASHBOARD_PREFIX: RegExp = /^\/dashboard\/:[^/]+/;
const DOCS_LANG_PATH: RegExp = /^\/docs\/([a-z]{2}(?:-[a-z]{2})?)\/(.+)$/i;

export const computeFeedbackOverviewMetrics: (
  summary: ProductFeedbackAdminSummary | null,
  isCloud: boolean,
) => FeedbackOverviewMetrics = (
  summary: ProductFeedbackAdminSummary | null,
  isCloud: boolean,
): FeedbackOverviewMetrics => {
  const topics: Array<ProductFeedbackTopicSummary> = summary?.topics || [];
  let productAnswers: number = 0;
  let productAnswersWithDetails: number = 0;
  let productNeedsAttention: number = 0;

  for (const topic of topics) {
    productAnswers += topic.answers;
    productAnswersWithDetails += topic.answersWithDetails;

    if (topic.kind === ProductFeedbackKind.SetupFlow) {
      productNeedsAttention += topic.hardAnswers;
    } else if (
      topic.kind === ProductFeedbackKind.Explanation ||
      topic.kind === ProductFeedbackKind.CheckIn
    ) {
      productNeedsAttention += topic.negativeAnswers;
    } else if (
      topic.kind === ProductFeedbackKind.General &&
      (
        NEEDS_ATTENTION_GIVE_FEEDBACK_CATEGORIES as ReadonlyArray<string>
      ).includes(topic.topic)
    ) {
      productNeedsAttention += topic.answers;
    }
  }

  const docsPages: Array<DocsPageFeedbackSummary> = isCloud
    ? []
    : summary?.docsPages || [];
  let docsAnswers: number = 0;
  let docsHelpful: number = 0;
  let docsNotHelpful: number = 0;

  for (const page of docsPages) {
    docsAnswers += page.answers;
    docsHelpful += page.helpful;
    docsNotHelpful += page.notHelpful;
  }

  const docsRated: number = docsHelpful + docsNotHelpful;
  const docsHelpfulPercent: number | null =
    docsRated > 0 ? Math.round((docsHelpful / docsRated) * 100) : null;

  const askAiHelpful: number = summary?.askAi.helpful || 0;
  const askAiNotHelpful: number = summary?.askAi.notHelpful || 0;
  const askAiTotal: number = askAiHelpful + askAiNotHelpful;
  const askAiHelpfulPercent: number | null =
    askAiTotal > 0 ? Math.round((askAiHelpful / askAiTotal) * 100) : null;

  return {
    productAnswers,
    productAnswersWithDetails,
    productNeedsAttention,
    docsAnswers,
    docsHelpful,
    docsNotHelpful,
    docsHelpfulPercent,
    askAiHelpful,
    askAiNotHelpful,
    askAiTotal,
    askAiHelpfulPercent,
    totalAnswers: productAnswers + docsAnswers,
    totalNeedsAttention: productNeedsAttention + docsNotHelpful,
  };
};

export const getFeedbackAnswerTone: (data: {
  score: number | null;
  isPositive: boolean | null;
  kind: ProductFeedbackKind;
}) => PillTone = (data: {
  score: number | null;
  isPositive: boolean | null;
  kind: ProductFeedbackKind;
}): PillTone => {
  if (data.score !== null) {
    if (data.score <= 1) {
      return PillTone.Danger;
    }

    if (data.score <= PRODUCT_FEEDBACK_HARD_SCORE) {
      return PillTone.Warning;
    }

    if (data.score === 3) {
      return PillTone.Neutral;
    }

    return PillTone.Success;
  }

  if (data.isPositive === true) {
    return PillTone.Success;
  }

  if (data.isPositive === false) {
    return PillTone.Warning;
  }

  return PillTone.Neutral;
};

export const getFeedbackTopicTone: (
  row: ProductFeedbackTopicSummary,
) => PillTone = (row: ProductFeedbackTopicSummary): PillTone => {
  if (row.averageScore !== null) {
    if (row.averageScore <= PRODUCT_FEEDBACK_HARD_SCORE) {
      return PillTone.Danger;
    }

    if (row.averageScore < 3.5) {
      return PillTone.Warning;
    }

    return PillTone.Success;
  }

  if (row.kind === ProductFeedbackKind.General) {
    if (row.topic === GiveFeedbackCategory.Broken) {
      return PillTone.Danger;
    }

    if (row.topic === GiveFeedbackCategory.Confusing) {
      return PillTone.Warning;
    }

    if (row.topic === GiveFeedbackCategory.Idea) {
      return PillTone.Info;
    }

    return PillTone.Neutral;
  }

  const rated: number = row.positiveAnswers + row.negativeAnswers;

  if (rated === 0) {
    return PillTone.Neutral;
  }

  if (row.negativeAnswers === 0) {
    return PillTone.Success;
  }

  if (row.negativeAnswers / rated >= 0.5) {
    return PillTone.Warning;
  }

  return PillTone.Neutral;
};

export const getFeedbackPageDisplay: (
  page: string,
  kind: ProductFeedbackKind,
) => FeedbackPageDisplay = (
  page: string,
  kind: ProductFeedbackKind,
): FeedbackPageDisplay => {
  const fullRoute: string = page.trim();

  if (!fullRoute) {
    return {
      labelKey: null,
      shortRoute: "",
      fullRoute: "",
      docsLanguage: null,
    };
  }

  if (kind === ProductFeedbackKind.DocsPage) {
    const match: RegExpMatchArray | null = fullRoute.match(DOCS_LANG_PATH);

    if (match) {
      return {
        labelKey: null,
        shortRoute: match[2] || fullRoute,
        fullRoute,
        docsLanguage: match[1] ? match[1].toLowerCase() : null,
      };
    }

    return {
      labelKey: null,
      shortRoute: fullRoute.replace(/^\/docs\//, ""),
      fullRoute,
      docsLanguage: null,
    };
  }

  const stripped: string = fullRoute.replace(DASHBOARD_PREFIX, "") || "/";
  const firstSegment: string =
    stripped.split("/").filter((part: string): boolean => {
      return part.length > 0;
    })[0] || "";
  const labelKey: string | null =
    DASHBOARD_SECTION_LABELS[firstSegment.toLowerCase()] || null;

  return {
    labelKey,
    shortRoute: stripped,
    fullRoute,
    docsLanguage: null,
  };
};

export const formatFeedbackPercent: (
  percent: number,
  language: string,
) => string = (percent: number, language: string): string => {
  try {
    // Arabic in Latin digits, in every engine and for every region (ar-EG).
    return new Intl.NumberFormat(getNumberLocale(language), {
      style: "percent",
      maximumFractionDigits: 0,
    }).format(percent / 100);
  } catch {
    return `${percent}%`;
  }
};
