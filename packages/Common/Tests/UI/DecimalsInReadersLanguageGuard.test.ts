// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";
import {
  listScanRoots,
  listSourceFiles,
  toRelativePath,
} from "../ForeignHiddenRuleGuard";

/*
 * A FIGURE WITH DECIMALS IS WRITTEN IN THE READER'S LANGUAGE.
 *
 * toFixed and toPrecision write English: "12.5", with a point and Latin
 * digits, on every page (issue #22160). A German page said "24.0 MB" where
 * German writes "24,0 MB", and a Persian one had two kinds of digits in one
 * row. About 220 calls in 116 files wrote so. What a page draws goes through
 * Types/DateLanguage now: formatReaderFigure and formatReaderNumber for a
 * figure, formatReaderDollars for an amount, writeFigureInLanguage for a text
 * a formatter wrote in English, and figureInSentence or withSentenceDigits
 * (the Dashboard's SentenceDigits) for a value of a translated sentence.
 *
 * This reads every front end, the shared code they draw with and the
 * enterprise screens through the TypeScript AST, and holds each call that is
 * left to LEFT_IN_ENGLISH below, with how many a file has and why they may
 * stay. A new call fails it, and so does an entry whose calls are gone: the
 * list only gets shorter. A bare count and a percentage put together by hand
 * in an element are CountsInReadersDigitsGuard's.
 *
 * The phone app is not read: it is English in every language.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

const ENTERPRISE_FOLDER: string = path.join(REPOSITORY_ROOT, "ee");

// The Common Test job and the Community Edition have no ee/.
const ENTERPRISE_PRESENT: boolean = fs.existsSync(ENTERPRISE_FOLDER);

const WRITERS: ReadonlySet<string> = new Set<string>([
  "toFixed",
  "toPrecision",
]);

const DASHBOARD: string = "packages/App/FeatureSet/Dashboard/src";
const COMMON: string = "packages/Common";

interface LeftInEnglish {
  calls: number;
  why: string;
}

/*
 * The calls that stay, each file with why. To take one off, write the figure
 * with one of the functions above and lower the number, or delete the line.
 */
const LEFT_IN_ENGLISH: Record<string, LeftInEnglish> = {
  /* ---- What writes a figure for the reader: its English, and the rounding every language shares. ---- */
  [`${COMMON}/Types/DateLanguage.ts`]: {
    calls: 2,
    why: "formatReaderFigure and formatReaderDollars themselves",
  },
  [`${COMMON}/Utils/Milliseconds.ts`]: {
    calls: 2,
    why: "formatMilliseconds itself",
  },
  [`${COMMON}/Utils/ValueFormatter.ts`]: {
    calls: 8,
    why: "a metric's value, handed to writeFigureInLanguage",
  },
  [`${COMMON}/UI/Components/Charts/Utils/ChartCount.ts`]: {
    calls: 5,
    why: "a chart's count, handed to writeFigureInLanguage",
  },
  [`${COMMON}/Types/Date.ts`]: {
    calls: 1,
    why: "a duration in English, for a caller that hands in no translator",
  },

  /* ---- Written in English, and put in the reader's language before it is drawn. ---- */
  [`${DASHBOARD}/Components/AIChat/ChatActivityFeed.tsx`]: {
    calls: 1,
    why: "the `english` of formatDurationInUnit",
  },
  [`${DASHBOARD}/Components/Dashboard/Components/TraceChartData.ts`]: {
    calls: 2,
    why: "handed to writeFigureInLanguage",
  },
  [`${DASHBOARD}/Components/MessageQueue/Topology/MessageQueueTopologyModel.ts`]:
    { calls: 4, why: "handed to writeFigureInLanguage" },
  [`${DASHBOARD}/Components/TelemetryResource/telemetryFormat.ts`]: {
    calls: 4,
    why: "handed to writeFigureInLanguage",
  },
  [`${DASHBOARD}/Components/Topology/TopologyMeta.ts`]: {
    calls: 3,
    why: "the English branch, and the `english` of formatDurationInUnit",
  },
  [`${DASHBOARD}/Pages/Database/Utils/DatabaseServerPresentation.ts`]: {
    calls: 17,
    why: "handed to writeFigureInLanguage, or the `english` of a duration",
  },
  [`${DASHBOARD}/Pages/IoT/Utils/IoTDeviceAttention.ts`]: {
    calls: 2,
    why: "a whole number in a reason, drawn with withSentenceDigits",
  },
  [`${DASHBOARD}/Pages/Kubernetes/Utils/KubernetesCostUtils.ts`]: {
    calls: 1,
    why: "an amount's English; the reader's is written by Intl",
  },
  [`${DASHBOARD}/Pages/Rum/View/MobileOverviewHelpers.ts`]: {
    calls: 1,
    why: "handed to writeFigureInLanguage",
  },
  [`${DASHBOARD}/Pages/StorageArray/Utils/StorageArrayResourceUtils.ts`]: {
    calls: 5,
    why: "handed to writeFigureInLanguage",
  },
  [`${DASHBOARD}/Utils/ReplayCorrelation.ts`]: {
    calls: 1,
    why: "a time, rounded, then written by formatDurationInUnit",
  },
  [`${DASHBOARD}/Utils/TraceWaterfall.ts`]: {
    calls: 1,
    why: "a tick of the time axis, written by TraceWaterfall.tsx with writeFigureInLanguage",
  },
  [`${COMMON}/Types/DatabaseServer/DatabaseHealth.ts`]: {
    calls: 4,
    why: "a value of a reason, drawn with withSentenceDigits",
  },
  [`${COMMON}/Types/Host/HostHealth.ts`]: {
    calls: 1,
    why: "a value of a reason, drawn with withSentenceDigits",
  },
  [`${COMMON}/Utils/Monitor/MonitorUptimeSummaryUtil.ts`]: {
    calls: 1,
    why: "an uptime, written by the monitor's overview with writeFigureInLanguage",
  },
  [`${COMMON}/Utils/SessionReplay/SessionReplayHealth.ts`]: {
    calls: 1,
    why: "the English of a size, for a caller that hands in no translator",
  },

  /* ---- Only when the browser's Intl refuses the language or the currency. ---- */
  [`${DASHBOARD}/Components/Cloud/CloudCostWords.ts`]: {
    calls: 1,
    why: "a currency Intl does not know",
  },
  [`${DASHBOARD}/Components/OnCallTestPage/SendTestPageModal.tsx`]: {
    calls: 1,
    why: "a language Intl does not know",
  },
  [`${DASHBOARD}/Pages/OpenStack/Utils/OpenStackSpendView.ts`]: {
    calls: 1,
    why: "a currency Intl does not know",
  },
  [`${COMMON}/Types/Cloud/CloudCostReportWords.ts`]: {
    calls: 1,
    why: "a currency Intl does not know",
  },
  [`${COMMON}/UI/Components/ProgressBar/ProgressBar.tsx`]: {
    calls: 1,
    why: "a language Intl does not know",
  },
  "ee/AdminDashboard/Backups/BackupFormat.ts": {
    calls: 1,
    why: "a language Intl does not know",
  },

  /* ---- A place, a width or a colour: read by the browser. ---- */
  "packages/App/FeatureSet/AdminDashboard/src/Pages/Health/CapacityTrend.tsx": {
    calls: 4,
    why: "the points of an SVG line",
  },
  [`${DASHBOARD}/Components/AI/LlmUsageBreakdown.tsx`]: {
    calls: 1,
    why: "a bar's width",
  },
  [`${DASHBOARD}/Components/Dashboard/Components/DashboardResourceHoneycomb.tsx`]:
    { calls: 2, why: "the points of an SVG polygon" },
  [`${DASHBOARD}/Components/NetworkDevice/TransceiverRxSparkline.tsx`]: {
    calls: 2,
    why: "the points of an SVG line",
  },
  [`${DASHBOARD}/Components/ResourceShowcase/ResourceShowcase.ts`]: {
    calls: 1,
    why: "the points of an SVG path",
  },
  [`${COMMON}/UI/Components/Pill/PillColors.ts`]: {
    calls: 1,
    why: "a colour's opacity",
  },

  /* ---- A rounding: a number again, or text only a program reads. ---- */
  [`${DASHBOARD}/Components/AIChat/Export/PdfChart.ts`]: {
    calls: 1,
    why: "a tick's value, rounded",
  },
  [`${DASHBOARD}/Components/StatusPage/HistoryChartBarColorPreviewModel.ts`]: {
    calls: 1,
    why: "a rule's percentage, rounded; its CSV has this figure, the page writes it with writeFigureInLanguage",
  },
  [`${DASHBOARD}/Pages/Slo/SloSettingsFormFields.ts`]: {
    calls: 1,
    why: "a share, rounded, then written by formatSloPercent",
  },
  [`${DASHBOARD}/Utils/AIInsightMonitorPrefill.ts`]: {
    calls: 1,
    why: "a monitor's threshold, rounded",
  },
  [`${DASHBOARD}/Utils/Measurement/EventMeasurements.ts`]: {
    calls: 1,
    why: "an amount, rounded, then written by the measurement's own words",
  },
  [`${COMMON}/Types/Call/CallVoice.ts`]: {
    calls: 1,
    why: "a price, rounded up to whole cents",
  },
  [`${COMMON}/UI/Components/Charts/Utils/ValueAxisTicks.ts`]: {
    calls: 2,
    why: "an axis's steps, rounded",
  },
  [`${COMMON}/Utils/Metrics/RetiredCloudMetricMoves.ts`]: {
    calls: 1,
    why: "a threshold in another unit, rounded",
  },
  [`${COMMON}/Utils/Monitor/RootCauseFacts.ts`]: {
    calls: 2,
    why: "finds a figure in a root cause, which is stored in English",
  },
  [`${COMMON}/Utils/ObservabilityImport/Grafana/GrafanaValueMappings.ts`]: {
    calls: 1,
    why: "a mapped value in another unit, rounded",
  },
  [`${COMMON}/Utils/Storage/StorageUsage.ts`]: {
    calls: 1,
    why: "whether the size reads as 1,024 of its unit",
  },
  [`${COMMON}/Utils/Telemetry/LlmLogEvents.ts`]: {
    calls: 1,
    why: "a time in nanoseconds, digit by digit",
  },

  /* ---- Copied, exported or sent: a program or another person reads it. ---- */
  [`${DASHBOARD}/Components/AIChat/Export/ConversationPdf.ts`]: {
    calls: 1,
    why: "the exported PDF is an English document",
  },
  [`${DASHBOARD}/Utils/InvestigationFindings.ts`]: {
    calls: 2,
    why: "the prompt for the AI and the note on the incident",
  },
  [`${COMMON}/Types/Kubernetes/KubernetesRightSizing.ts`]: {
    calls: 2,
    why: "quantities to paste into a manifest",
  },
  [`${COMMON}/UI/Utils/AIChatExport/ConversationMarkdown.ts`]: {
    calls: 1,
    why: "the exported Markdown is an English document",
  },
  [`${COMMON}/Utils/Exceptions/ExceptionInsight.ts`]: {
    calls: 2,
    why: "the insight's Markdown, stored in English",
  },
  [`${COMMON}/Utils/Metrics/MetricInsight.ts`]: {
    calls: 1,
    why: "the insight's Markdown, stored in English",
  },
  [`${COMMON}/Utils/Slo/SloMonthlyReport.ts`]: {
    calls: 1,
    why: "the report's CSV",
  },

  /* ---- Part of a text that is English on every page. ---- */
  [`${COMMON}/Types/Billing/PayAsYouGoPricing.ts`]: {
    calls: 1,
    why: "a price as the pricing page writes it",
  },
  [`${COMMON}/Types/Email/EmailReputation.ts`]: {
    calls: 1,
    why: "a rate in a finding of OneUptime Health, which draws a finding's values as the server wrote them",
  },
  [`${COMMON}/Types/InstallationHealth/AddressCheckFindings.ts`]: {
    calls: 1,
    why: "a size in a finding of OneUptime Health, which draws a finding's values as the server wrote them",
  },
  [`${COMMON}/Types/Monitor/MessageQueueAlertTemplates.ts`]: {
    calls: 2,
    why: "an alert template's description, and its threshold rounded",
  },
  [`${COMMON}/Types/Rum/WebVitals.ts`]: {
    calls: 1,
    why: "the thresholds in a vital's description",
  },
  [`${COMMON}/Types/SetupHealth/SetupHealth.ts`]: {
    calls: 1,
    why: "formatEnglishUsd, for the English of a setup finding",
  },
  [`${COMMON}/Types/Telemetry/TelemetryIngestionBudget.ts`]: {
    calls: 1,
    why: "the server's messages about a budget",
  },
  [`${COMMON}/Utils/NetworkDevice/TransceiverHealthUtil.ts`]: {
    calls: 5,
    why: "the English reading in an alert; the page has its own writer",
  },
  [`${COMMON}/Utils/Project/ProjectBalance.ts`]: {
    calls: 1,
    why: "an amount in the server's messages; a page puts it in writeFigureInLanguage",
  },
};

interface WriterCall {
  file: string;
  line: number;
  written: string;
}

const WHITESPACE_RUN: RegExp = /\s+/g;

const mentionsWriter: (text: string) => boolean = (text: string): boolean => {
  return Array.from(WRITERS).some((name: string): boolean => {
    return text.includes(name);
  });
};

const findWriterCalls: (fileName: string, text: string) => Array<WriterCall> = (
  fileName: string,
  text: string,
): Array<WriterCall> => {
  // Most files have none: their text is not parsed.
  if (!mentionsWriter(text)) {
    return [];
  }

  const source: ts.SourceFile = ts.createSourceFile(
    fileName,
    text,
    ts.ScriptTarget.Latest,
    true,
    fileName.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const calls: Array<WriterCall> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      WRITERS.has(node.expression.name.text)
    ) {
      calls.push({
        file: fileName,
        line:
          source.getLineAndCharacterOfPosition(
            node.expression.name.getStart(source),
          ).line + 1,
        written: node.getText(source).replace(WHITESPACE_RUN, " "),
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return calls;
};

// Every front end and the enterprise screens, and the code they share.
const SCAN_ROOTS: Array<string> = [
  ...listScanRoots(REPOSITORY_ROOT),
  path.join(REPOSITORY_ROOT, COMMON, "Types"),
  path.join(REPOSITORY_ROOT, COMMON, "Utils"),
];

const SOURCE_FILES: Array<string> = SCAN_ROOTS.flatMap(
  (root: string): Array<string> => {
    return listSourceFiles(root);
  },
);

const CALLS: Array<WriterCall> = SOURCE_FILES.flatMap(
  (file: string): Array<WriterCall> => {
    return findWriterCalls(
      toRelativePath(REPOSITORY_ROOT, file),
      fs.readFileSync(file, "utf8"),
    );
  },
);

const callsIn: (file: string) => Array<WriterCall> = (
  file: string,
): Array<WriterCall> => {
  return CALLS.filter((call: WriterCall): boolean => {
    return call.file === file;
  });
};

const foundIn: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  return findWriterCalls("Example.tsx", text).map(
    (call: WriterCall): string => {
      return `${call.line}: ${call.written}`;
    },
  );
};

describe("a figure with decimals", () => {
  test("is written in the reader's language, not with toFixed or toPrecision", () => {
    const files: Array<string> = Array.from(
      new Set<string>(
        CALLS.map((call: WriterCall): string => {
          return call.file;
        }),
      ),
    );

    expect(
      files.flatMap((file: string): Array<string> => {
        const calls: Array<WriterCall> = callsIn(file);
        const mayHave: number = LEFT_IN_ENGLISH[file]?.calls || 0;

        return calls.length <= mayHave
          ? []
          : [
              `${file} may have ${mayHave} and has ${calls.length}: ${calls
                .map((call: WriterCall): string => {
                  return `line ${call.line} ${call.written}`;
                })
                .join(
                  "; ",
                )}. Write what a page draws with formatReaderFigure (Common/Types/DateLanguage), or with figureInSentence in a translated sentence. If it is copied, exported, compared or sent, name it in LEFT_IN_ENGLISH with why`,
            ];
      }),
    ).toEqual([]);
  });

  test("and the list of what is left only gets shorter", () => {
    expect(
      Object.keys(LEFT_IN_ENGLISH)
        .filter((file: string): boolean => {
          return ENTERPRISE_PRESENT || !file.startsWith("ee/");
        })
        .filter((file: string): boolean => {
          return callsIn(file).length < LEFT_IN_ENGLISH[file]!.calls;
        })
        .map((file: string): string => {
          return `${file} has ${callsIn(file).length} now: lower its number in LEFT_IN_ENGLISH, or delete the line at 0`;
        }),
    ).toEqual([]);
  });

  test("and each one left says why", () => {
    expect(
      Object.keys(LEFT_IN_ENGLISH).filter((file: string): boolean => {
        const left: LeftInEnglish = LEFT_IN_ENGLISH[file]!;

        return left.calls < 1 || left.why.trim().length < 10;
      }),
    ).toEqual([]);
  });

  test("and the scan reads the front ends and the code they share", () => {
    const files: Set<string> = new Set<string>(
      SOURCE_FILES.map((file: string): string => {
        return toRelativePath(REPOSITORY_ROOT, file);
      }),
    );

    for (const file of [
      `${DASHBOARD}/Pages/Docker/View/Containers.tsx`,
      "packages/App/FeatureSet/AdminDashboard/src/Pages/Health/ClickhouseCapacity.tsx",
      "packages/App/FeatureSet/StatusPage/src/Pages/Overview/Overview.tsx",
      "packages/App/FeatureSet/Accounts/src/Utils/MarketplacePurchase.ts",
      `${COMMON}/UI/Components/Table/TableRow.tsx`,
      `${COMMON}/Utils/Billing/InvoiceAmount.ts`,
      `${COMMON}/Types/DateLanguage.ts`,
      ...(ENTERPRISE_PRESENT
        ? ["ee/AdminDashboard/Health/PostgresCluster.tsx"]
        : []),
    ]) {
      expect(files).toContain(file);
    }
  });
});

describe("the scan", () => {
  test("finds a figure written with toFixed or toPrecision", () => {
    expect(
      foundIn(
        [
          "const a = `${megabytes.toFixed(1)} MB`;",
          "const b = <b>{share.toFixed(0)}%</b>;",
          'const c = cost?.toFixed(4) ?? "";',
          "const d = String(Number((bytes / 1024).toPrecision(3)));",
          "const e = reading",
          "  .toFixed(2)",
          '  .replace(".00", "");',
        ].join("\n"),
      ),
    ).toEqual([
      "1: megabytes.toFixed(1)",
      "2: share.toFixed(0)",
      "3: cost?.toFixed(4)",
      "4: (bytes / 1024).toPrecision(3)",
      "6: reading .toFixed(2)",
    ]);
  });

  test("leaves alone what only names it, and what writes for the reader", () => {
    expect(
      foundIn(
        [
          "// It was `${value.toFixed(1)}%` before.",
          "/* value.toFixed(2) */",
          'const a = "value.toFixed(1)";',
          "const b = formatReaderFigure(value, { decimals: 1 });",
          "const c = Math.round(value);",
        ].join("\n"),
      ),
    ).toEqual([]);
  });
});
