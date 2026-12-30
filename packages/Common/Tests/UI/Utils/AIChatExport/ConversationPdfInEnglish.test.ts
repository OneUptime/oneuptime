/** @jest-environment-options {"customExportConditions": ["node", "require", "default"]} */
// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import buildConversationPdf from "../../../../../App/FeatureSet/Dashboard/src/Components/AIChat/Export/ConversationPdf";
import PdfDocument from "../../../../../App/FeatureSet/Dashboard/src/Components/AIChat/Export/PdfDocument";
import { sanitizeForPdf } from "../../../../../App/FeatureSet/Dashboard/src/Components/AIChat/Export/PdfText";
import AIConversationMessage from "../../../../Models/DatabaseModels/AIConversationMessage";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AIChatMessageRole from "../../../../Types/AI/AIChatMessageRole";
import AIChatMessageStatus from "../../../../Types/AI/AIChatMessageStatus";
import {
  AIChatWidget,
  AIChatWidgetType,
} from "../../../../Types/AI/AIChatTypes";
import {
  getDateDisplayLanguage,
  setDateDisplayLanguage,
} from "../../../../Types/DateLanguage";
import ObjectID from "../../../../Types/ObjectID";

/*
 * A CONVERSATION'S PDF IS IN ENGLISH THROUGHOUT (#22160).
 *
 * Its fonts draw Latin-1 alone. "Exported from OneUptime on ..." and the
 * durations were written in English for that reason, and a chart's ticks, a
 * stat, a message's time and the answer's tokens followed the page's
 * language: a Persian reader's PDF showed each of them as a row of question
 * marks. The whole document is written in English now, whichever language
 * its reader's page is in, and the page keeps its own.
 */

/*
 * The Markdown parser and writer are native ESM, which this Jest does not
 * load: without them an answer's text is drawn as the one paragraph it is.
 */
jest.mock("remark-parse", () => {
  return { __esModule: true, default: (): void => {} };
});
jest.mock("mdast-util-gfm", () => {
  return { __esModule: true, gfmToMarkdown: (): void => {} };
});
jest.mock("mdast-util-to-markdown", () => {
  return {
    __esModule: true,
    toMarkdown: (): string => {
      return "";
    },
  };
});
jest.mock("unified", () => {
  return {
    __esModule: true,
    unified: (): never => {
      throw new Error("no parser in this test");
    },
  };
});

/*
 * jsPDF and its tables are packages of the Dashboard, which are not installed
 * where Common's tests run on GitHub. This is a page of A4 that takes whatever
 * is drawn on it: what the PDF says is read before it is drawn.
 */
jest.mock(
  "jspdf",
  () => {
    const page: Record<string, unknown> = {
      internal: {
        pageSize: {
          getWidth: (): number => {
            return 595;
          },
          getHeight: (): number => {
            return 842;
          },
        },
      },
      getCurrentPageInfo: (): { pageNumber: number } => {
        return { pageNumber: 1 };
      },
      getNumberOfPages: (): number => {
        return 1;
      },
      getTextWidth: (text: string): number => {
        return text.length * 5;
      },
      splitTextToSize: (text: string): Array<string> => {
        return [text];
      },
    };

    return {
      __esModule: true,
      jsPDF: function (): Record<string, unknown> {
        return new Proxy(page, {
          get: (known: Record<string, unknown>, name: string): unknown => {
            return known[name] || ((): void => {});
          },
        });
      },
    };
  },
  { virtual: true },
);
jest.mock(
  "jspdf-autotable",
  () => {
    return { __esModule: true, default: (): void => {} };
  },
  { virtual: true },
);

const QUESTION: AIConversationMessage = {
  id: new ObjectID("11111111-1111-4111-8111-111111111111"),
  role: AIChatMessageRole.User,
  status: AIChatMessageStatus.Completed,
  contentInMarkdown: "How slow is checkout?",
  createdAt: new Date("2026-11-05T10:14:00.000Z"),
} as AIConversationMessage;

const LATENCY: AIChatWidget = {
  id: "w1",
  type: AIChatWidgetType.TimeSeriesChart,
  title: "p95 latency",
  data: {
    unit: "ms",
    series: [
      {
        name: "checkout",
        points: [
          { x: "2026-11-05T09:00:00.000Z", y: 1250 },
          { x: "2026-11-05T09:30:00.000Z", y: 4321.5 },
          { x: "2026-11-05T10:00:00.000Z", y: 2600 },
        ],
      },
    ],
  },
} as unknown as AIChatWidget;

const SLOWEST: AIChatWidget = {
  id: "w2",
  type: AIChatWidgetType.StatCards,
  title: "Slowest",
  data: { stats: [{ label: "Requests", value: 12345, unit: "requests" }] },
} as unknown as AIChatWidget;

const ANSWER: AIConversationMessage = {
  id: new ObjectID("22222222-2222-4222-8222-222222222222"),
  role: AIChatMessageRole.Assistant,
  status: AIChatMessageStatus.Completed,
  contentInMarkdown: "Checkout answers in 4.3 seconds at the 95th percentile.",
  widgets: [LATENCY, SLOWEST],
  createdAt: new Date("2026-11-05T10:15:00.000Z"),
} as AIConversationMessage;

const RUN: AIRun = {
  totalTokens: 12345,
  totalCostInUSDCents: 1.5,
  toolCallCount: 2,
} as AIRun;

// Every text the PDF of the conversation draws, before its font has its say.
async function textsDrawnIn(language: string): Promise<Array<string>> {
  const sanitize: SpyInstance<typeof PdfDocument.prototype.sanitize> =
    jest.spyOn(PdfDocument.prototype, "sanitize");

  setDateDisplayLanguage(language);

  try {
    await buildConversationPdf({
      title: "Checkout",
      messages: [QUESTION, ANSWER],
      latestRun: RUN,
      exportedAt: new Date("2026-11-05T10:16:00.000Z"),
    });

    // The page's own language is untouched.
    expect(getDateDisplayLanguage()).toBe(language);

    return sanitize.mock.calls.map((call: [string]): string => {
      return call[0];
    });
  } finally {
    sanitize.mockRestore();
  }
}

afterEach(() => {
  setDateDisplayLanguage("en");
});

describe("a conversation's PDF", () => {
  test("says in English what it says on an English page: a tick, a stat, a time, the tokens", async () => {
    const texts: Array<string> = await textsDrawnIn("en");
    const all: string = texts.join("\n");

    expect(texts).toContain("3,000 ms");
    expect(all).toContain("12,345 requests");
    expect(all).toContain("12,345 tokens");
    expect(all).toContain("$0.0150");
    expect(all).toContain("Nov 5, 2026");
  });

  test.each(["de", "ar", "fa", "ja"])(
    "reads the same for a reader whose page is in %s, with no letter its font cannot draw",
    async (language: string) => {
      const texts: Array<string> = await textsDrawnIn(language);

      expect(texts).toEqual(await textsDrawnIn("en"));
      expect(
        texts.filter((text: string): boolean => {
          return sanitizeForPdf(text).isLossy;
        }),
      ).toEqual([]);
    },
  );
});
