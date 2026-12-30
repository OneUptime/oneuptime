// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import { afterEach, describe, expect, test } from "@jest/globals";
import {
  inEnglishDates,
  setDateDisplayLanguage,
} from "../../../Types/DateLanguage";
import { formatFacetCount } from "../../../UI/Components/TelemetryViewer/FacetCount";
import {
  Translator,
  createTranslator,
} from "../../../UI/Utils/TranslateTemplate";
import {
  formatInvoiceAmount,
  formatInvoiceAmountsTotal,
} from "../../../Utils/Billing/InvoiceAmount";
import {
  ProfileValueUnit,
  formatProfileShare,
  formatProfileValue,
} from "../../../Utils/Profiles/ProfileTypes";
import MarketplacePurchaseUtil from "../../../../App/FeatureSet/Accounts/src/Utils/MarketplacePurchase";
import { formatUSD } from "../../../../App/FeatureSet/Dashboard/src/Components/Billing/MarketplaceUsage";
import { getCloudSpendChangeLine } from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudCostWords";
import { formatReviewPercent } from "../../../../App/FeatureSet/Dashboard/src/Components/Code/CodeProductionReviewCopy";
import { formatSize } from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityFormat";
import { formatUsdCents } from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/OnCall/OnCallSetup";
import {
  formatLlmCost,
  formatLlmCount,
  formatLlmShare,
  formatLlmTokens,
} from "../../../../App/FeatureSet/Dashboard/src/Components/LlmConversations/LlmConversationFormat";
import { percentInSentence } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourcePart/SentenceDigits";
import { formatEvidenceSize } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/Evidence/SecurityCaseEvidenceCopy";
import {
  formatSignalBytes,
  formatSignalDuration,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/Rail/ReplaySignals";
import {
  writeReplayFigureInLanguage,
  writeReplayMeasureInLanguage,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/ReplayTimeFormat";
import { formatTraceMetricValue } from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/TraceDetail/TraceSignals";
import ProfileUtil from "../../../../App/FeatureSet/Dashboard/src/Utils/ProfileUtil";
import { formatPercent as formatTraceShare } from "../../../../App/FeatureSet/Dashboard/src/Utils/TraceDetailPresentation";
import { dashboardTranslator } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * THE FIGURES OF AI, PROFILES, BILLING, TRACES AND EVIDENCE, IN THE PAGE'S
 * LANGUAGE (#22160).
 *
 * What a call to a model cost, a function's share of a profile, an invoice,
 * a trace's share and a sidebar's count were written with toFixed, or with a
 * dollar sign before it, in every language. Each reads here as an English, a
 * German and a Persian page draws it; ProductFiguresInThePagesLanguage holds
 * the infrastructure pages'.
 */

const KIB: number = 1024;
const MIB: number = 1024 * KIB;
const GIB: number = 1024 * MIB;

type FigureCase = [string, () => string, string, string, string];

// The marks a language writes around its signs.
const DIRECTION_MARKS: RegExp = /[\u200E\u200F]/g;
const ARABIC_INDIC_DIGIT: RegExp = /[\u0660-\u0669]/;

const CASES: Array<FigureCase> = [
  [
    "a call to a model",
    () => {
      return formatLlmCost(0.0012);
    },
    "$0.0012",
    "0,0012\u00A0$",
    "$۰٫۰۰۱۲",
  ],
  [
    "a call that cost next to nothing",
    () => {
      return formatLlmCost(0.00001);
    },
    "<$0.0001",
    "<0,0001\u00A0$",
    "<$۰٫۰۰۰۱",
  ],
  [
    "a conversation",
    () => {
      return formatLlmCost(0.042);
    },
    "$0.042",
    "0,042\u00A0$",
    "$۰٫۰۴۲",
  ],
  [
    "a month of a model",
    () => {
      return formatLlmCost(1204);
    },
    "$1,204.00",
    "1.204,00\u00A0$",
    "$۱٬۲۰۴٫۰۰",
  ],
  [
    "a call without a price",
    () => {
      return formatLlmCost(0);
    },
    "$0",
    "0\u00A0$",
    "$۰",
  ],
  [
    "a conversation's tokens",
    () => {
      return formatLlmTokens(12_345);
    },
    "12.3k",
    "12,3k",
    "۱۲٫۳k",
  ],
  [
    "a month's tokens",
    () => {
      return formatLlmTokens(4_500_000);
    },
    "4.5M",
    "4,5M",
    "۴٫۵M",
  ],
  [
    "a model's calls",
    () => {
      return formatLlmCount(1204);
    },
    "1,204",
    "1.204",
    "۱٬۲۰۴",
  ],
  [
    "a model's share of failed calls",
    () => {
      return formatLlmShare(31, 1000);
    },
    "3.1%",
    "3,1\u00A0%",
    "۳٫۱٪",
  ],
  [
    "next to no failed calls",
    () => {
      return formatLlmShare(1, 100_000);
    },
    "<0.1%",
    "<0,1\u00A0%",
    "<۰٫۱٪",
  ],
  [
    "a function's time",
    () => {
      return formatProfileValue(2.41e9, ProfileValueUnit.Nanoseconds);
    },
    "2.41 s",
    "2,41 s",
    "۲٫۴۱ s",
  ],
  [
    "a function's memory",
    () => {
      return formatProfileValue(12.5 * MIB, ProfileValueUnit.Bytes);
    },
    "12.5 MB",
    "12,5 MB",
    "۱۲٫۵ MB",
  ],
  [
    "a function's samples",
    () => {
      return formatProfileValue(1230, ProfileValueUnit.Count);
    },
    "1.23K",
    "1,23K",
    "۱٫۲۳K",
  ],
  [
    "a function's share",
    () => {
      return formatProfileShare(3.24);
    },
    "3.2%",
    "3,2\u00A0%",
    "۳٫۲٪",
  ],
  [
    "a function next to nobody runs",
    () => {
      return formatProfileShare(0.04);
    },
    "<0.1%",
    "<0,1\u00A0%",
    "<۰٫۱٪",
  ],
  [
    "a frame of the flame graph",
    () => {
      return ProfileUtil.formatPercent(41.4);
    },
    "41%",
    "41\u00A0%",
    "۴۱٪",
  ],
  [
    "an invoice",
    () => {
      return formatInvoiceAmount({ amount: 125_050, currencyCode: "usd" });
    },
    "1,250.50 USD",
    "1.250,50 USD",
    "۱٬۲۵۰٫۵۰ USD",
  ],
  [
    "the open invoices, in two currencies",
    () => {
      return formatInvoiceAmountsTotal([
        { amount: 2250, currencyCode: "usd" },
        { amount: 1000, currencyCode: "eur" },
      ]);
    },
    "22.50 USD + 10.00 EUR",
    "22,50 USD + 10,00 EUR",
    "۲۲٫۵۰ USD + ۱۰٫۰۰ EUR",
  ],
  [
    "a balance",
    () => {
      return formatUsdCents(1250);
    },
    "12.50\u00A0USD",
    "12,50\u00A0USD",
    "۱۲٫۵۰\u00A0USD",
  ],
  [
    "a plan bought from a marketplace",
    () => {
      return MarketplacePurchaseUtil.formatPrice(22);
    },
    "$22",
    "22\u00A0$",
    "$۲۲",
  ],
  [
    "a plan with cents",
    () => {
      return MarketplacePurchaseUtil.formatPrice(0.5);
    },
    "$0.50",
    "0,50\u00A0$",
    "$۰٫۵۰",
  ],
  [
    "a month billed by a marketplace",
    () => {
      return formatUSD(1204.5);
    },
    "$1204.50",
    "1.204,50\u00A0$",
    "$۱٬۲۰۴٫۵۰",
  ],
  [
    "a metric recorded with a trace",
    () => {
      return formatTraceMetricValue(0.254);
    },
    "0.25",
    "0,25",
    "۰٫۲۵",
  ],
  [
    "a metric in the thousands",
    () => {
      return formatTraceMetricValue(1204.4);
    },
    "1,204",
    "1.204",
    "۱٬۲۰۴",
  ],
  [
    "a service's share of a trace",
    () => {
      return formatTraceShare(7.52);
    },
    "7.5%",
    "7,5\u00A0%",
    "۷٫۵٪",
  ],
  [
    "a service that did next to nothing",
    () => {
      return formatTraceShare(0.4);
    },
    "<1%",
    "<1\u00A0%",
    "<۱٪",
  ],
  [
    "a whole trace",
    () => {
      return formatTraceShare(100);
    },
    "100%",
    "100\u00A0%",
    "۱۰۰٪",
  ],
  [
    "a filter's count",
    () => {
      return formatFacetCount(1234);
    },
    "1.2K",
    "1,2K",
    "۱٫۲K",
  ],
  [
    "a filter's small count",
    () => {
      return formatFacetCount(999);
    },
    "999",
    "999",
    "۹۹۹",
  ],
  [
    "an evidence file",
    () => {
      return formatEvidenceSize(12.4 * KIB);
    },
    "12.4\u00A0KB",
    "12,4\u00A0KB",
    "۱۲٫۴\u00A0KB",
  ],
  [
    "a small evidence file",
    () => {
      return formatEvidenceSize(820);
    },
    "820\u00A0B",
    "820\u00A0B",
    "۸۲۰\u00A0B",
  ],
  [
    "a table of a data warehouse",
    () => {
      return formatSize(1.5 * GIB);
    },
    "1.5\u00A0GB",
    "1,5\u00A0GB",
    "۱٫۵\u00A0GB",
  ],
];

afterEach(() => {
  setDateDisplayLanguage("en");
});

describe("English reads exactly as it did", () => {
  test.each(CASES)(
    "%s",
    (_name: string, write: () => string, english: string) => {
      for (const language of ["en", "en-GB"]) {
        setDateDisplayLanguage(language);
        expect(write()).toBe(english);
      }
    },
  );
});

describe("German and Persian in their own signs and digits", () => {
  test.each(CASES)(
    "%s",
    (
      _name: string,
      write: () => string,
      _english: string,
      german: string,
      persian: string,
    ) => {
      setDateDisplayLanguage("de");
      expect(write()).toBe(german);
      setDateDisplayLanguage("fa");
      expect(write().replace(DIRECTION_MARKS, "")).toBe(persian);
    },
  );
});

describe("Arabic writes Latin digits", () => {
  test.each(CASES)("%s", (_name: string, write: () => string) => {
    setDateDisplayLanguage("ar");
    expect(ARABIC_INDIC_DIGIT.test(write())).toBe(false);
  });
});

describe("what is kept for others is English", () => {
  test("an incident's summary of a profile, written on a German page", () => {
    setDateDisplayLanguage("de");

    expect(
      inEnglishDates((): string => {
        return `${formatProfileShare(3.24)} ${formatProfileValue(
          2.41e9,
          ProfileValueUnit.Nanoseconds,
        )}`;
      }),
    ).toBe("3.2% 2.41 s");
  });
});

/*
 * A budget's threshold, a month's growth and a region's share of its CPUs
 * were the language's digits with an English "%" after them: "80%" on a
 * German page, "۸۰%" on a Persian one.
 */
describe("a percentage in a sentence takes the sentence's own percent sign", () => {
  const say: (
    language: string,
    value: number,
    options?: { showsSign: boolean },
  ) => string = (
    language: string,
    value: number,
    options?: { showsSign: boolean },
  ): string => {
    return createTranslator((text: string): string => {
      return text;
    }, language)
      .translateTemplate("{{percent}}", {
        percent: percentInSentence(value, options),
      })
      .replace(DIRECTION_MARKS, "");
  };

  test.each([
    ["en", "80%", "12.5%", "1,600%", "+20%", "\u221220%"],
    [
      "de",
      "80\u00A0%",
      "12,5\u00A0%",
      "1.600\u00A0%",
      "+20\u00A0%",
      "-20\u00A0%",
    ],
    ["fa", "۸۰٪", "۱۲٫۵٪", "۱٬۶۰۰٪", "+۲۰٪", "\u2212۲۰٪"],
  ])(
    "in %s",
    (
      language: string,
      whole: string,
      withDecimals: string,
      thousands: string,
      growth: string,
      fall: string,
    ) => {
      expect([
        say(language, 80),
        say(language, 12.5),
        say(language, 1600),
        say(language, 20, { showsSign: true }),
        say(language, -20, { showsSign: true }),
      ]).toEqual([whole, withDecimals, thousands, growth, fall]);
    },
  );

  test("an English sentence on a page of another language keeps English figures", () => {
    const german: Translator = createTranslator((): undefined => {
      return undefined;
    }, "de");

    expect(
      german.translateTemplate("{{percent}} of vCPUs allocated", {
        percent: percentInSentence(80),
      }),
    ).toBe("80% of vCPUs allocated");
  });

  test.each([
    ["en", "20% more than last month by now"],
    ["de", "20\u00A0% mehr als im Vormonat bis heute"],
    ["fa", "۲۰٪ بیشتر از ماه گذشته تا همین زمان"],
  ])("a cloud's spend this month, in %s", (language: string, line: string) => {
    expect(
      withoutIsolateMarks(
        getCloudSpendChangeLine({
          current: 1200,
          previous: 1000,
          translator: dashboardTranslator(language),
        })?.text || "",
      ).replace(DIRECTION_MARKS, ""),
    ).toBe(line);
  });
});

describe("a review of production, in its translator's language", () => {
  test.each([
    ["en", "2.5%", "12%", "0%"],
    ["de", "2,5\u00A0%", "12\u00A0%", "0\u00A0%"],
    ["fa", "۲٫۵٪", "۱۲٪", "۰٪"],
  ])("in %s", (language: string, small: string, large: string, no: string) => {
    const review: (share: number) => string = (share: number): string => {
      return formatReviewPercent(
        share,
        createTranslator((): undefined => {
          return undefined;
        }, language),
      ).replace(DIRECTION_MARKS, "");
    };

    expect([review(2.5), review(12.4), review(0)]).toEqual([small, large, no]);
  });
});

describe("a session replay's measures", () => {
  test.each([
    ["en", "1.2KB", "3.4MB", "482ms", "2.4s", "2m 5s", "0.105"],
    ["de", "1,2KB", "3,4MB", "482ms", "2,4s", "2m 5s", "0,105"],
    ["fa", "۱٫۲KB", "۳٫۴MB", "۴۸۲ms", "۲٫۴s", "۲m ۵s", "۰٫۱۰۵"],
    ["ar", "1.2KB", "3.4MB", "482ms", "2.4s", "2m 5s", "0.105"],
  ])(
    "in %s",
    (
      language: string,
      body: string,
      image: string,
      request: string,
      task: string,
      trace: string,
      shift: string,
    ) => {
      const translator: ReturnType<typeof createTranslator> = createTranslator(
        (): undefined => {
          return undefined;
        },
        language,
      );

      expect(formatSignalBytes(1229, translator)).toBe(body);
      expect(formatSignalBytes(3.4 * MIB, translator)).toBe(image);
      expect(formatSignalDuration(482, translator)).toBe(request);
      expect(formatSignalDuration(2400, translator)).toBe(task);
      expect(formatSignalDuration(125_000, translator)).toBe(trace);
      expect(writeReplayMeasureInLanguage("0.105", language)).toBe(shift);
    },
  );

  test("without a translator they read in English, as the player's own tests hold them", () => {
    setDateDisplayLanguage("de");

    expect(formatSignalBytes(1229)).toBe("1.2KB");
    expect(formatSignalDuration(2400)).toBe("2.4s");
    expect(writeReplayMeasureInLanguage("0.105", undefined)).toBe("0.105");
  });

  test("a clock keeps its point where the digits are Latin", () => {
    expect(writeReplayFigureInLanguage("1:02.3", "de")).toBe("1:02.3");
    expect(writeReplayFigureInLanguage("1:02.3", "fa")).toBe("۱:۰۲٫۳");
  });
});
