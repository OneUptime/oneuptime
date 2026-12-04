import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  EXCEPTION_ANOMALY_MINIMUM_COUNT,
  EXCEPTION_BASELINE_MINIMUM_WEEKS,
  EXCEPTION_MEASURES,
} from "Common/Types/Monitor/ExceptionMonitor/ExceptionMonitorEvaluation";
import { DEFAULT_RETENTION_IN_DAYS } from "Common/Models/DatabaseModels/TelemetryUsageBilling";
import { hasPage, readPage } from "./DocsContentSupport";
import { escapeRegExp } from "./DocsTranslationChecks";
import CriteriaFilterUtil from "../../../FeatureSet/Dashboard/src/Utils/Form/Monitor/CriteriaFilter";
import SpanUtil from "../../../FeatureSet/Dashboard/src/Utils/SpanUtil";
import {
  ANOMALY_SENSITIVITY_CHOICES,
  getComparisonChoices,
  METRIC_AGGREGATION_CHOICES,
  METRIC_RULE_WINDOW_OPTIONS,
  TELEMETRY_RULE_WINDOW_OPTIONS,
  TelemetryRuleChoice,
  TelemetryRuleCopy,
  TelemetryRuleWindowOption,
} from "../../../FeatureSet/Dashboard/src/Utils/Form/Monitor/TelemetryRule/TelemetryRuleText";
import {
  getDefaultRecipe,
  getRecipes,
  TelemetryRuleRecipe,
} from "../../../FeatureSet/Dashboard/src/Utils/Form/Monitor/TelemetryRule/TelemetryRuleRecipes";
import { TelemetryAlertRuleAction } from "Common/Types/Monitor/TelemetryAlertRule";
import StatusPageDisplaySettingsCopy, {
  DISPLAY_SECTIONS,
  DisplaySectionDefinition,
  MAX_UPTIME_HISTORY_DAYS,
  UPTIME_PRECISION_OPTIONS,
} from "../../../FeatureSet/Dashboard/src/Components/StatusPage/StatusPageDisplaySettingsCopy";
import StatusPageBrandingCopy, {
  isDefaultBarColorChosen,
} from "../../../FeatureSet/Dashboard/src/Components/StatusPage/StatusPageBrandingCopy";
import StatusPagePoweredByCopy, {
  POWERED_BY_COLUMN,
} from "../../../FeatureSet/Dashboard/src/Components/StatusPage/StatusPagePoweredByCopy";
import {
  STATUS_PAGE_GROUP_CSV_COLUMNS,
  StatusPageGroupCsvParseResult,
  parseStatusPageGroupCsv,
} from "../../../FeatureSet/Dashboard/src/Utils/StatusPageGroupCsv";
import slugify from "Common/Server/Types/MarkdownSlugify";
import TelemetryMonitorSchedule from "Common/Server/Utils/Monitor/TelemetryMonitorSchedule";
import CompareCriteria from "Common/Server/Utils/Monitor/Criteria/CompareCriteria";
import LogMonitorCriteria from "Common/Server/Utils/Monitor/Criteria/LogMonitorCriteria";
import MetricHourBaseline, {
  METRIC_BASELINE_MAX_SERIES,
  METRIC_BASELINE_MINIMUM_WEEKS,
} from "Common/Server/Utils/Monitor/MetricHourBaseline";
import { HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS } from "Common/Types/Telemetry/TelemetryRetentionConfig";
import MetricWindowCoverage, {
  MetricEvaluationWindow,
} from "Common/Server/Utils/Monitor/Criteria/MetricWindowCoverage";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageMonitorRule from "Common/Models/DatabaseModels/StatusPageMonitorRule";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import FrozenMonitorResources, {
  NOT_MONITORED_STATUS_COLOR,
} from "Common/Utils/StatusPage/FrozenMonitorResources";
import { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import AggregationIntervalUtil from "Common/Types/BaseDatabase/AggregationIntervalUtil";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import TelemetryCheckWindow from "Common/Types/Monitor/TelemetryCheckWindow";
import Includes from "Common/Types/BaseDatabase/Includes";
import Search from "Common/Types/BaseDatabase/Search";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import { isPlanGatedColumnDefault } from "Common/Types/Billing/PlanGatedColumnDefault";
import { Green } from "Common/Types/BrandColors";
import { JSONObject } from "Common/Types/JSON";
import LogSeverity from "Common/Types/Log/LogSeverity";
import {
  ANOMALY_SIGMA_BY_SENSITIVITY,
  ANOMALY_WINDOW_DAYS_OPTIONS,
  AnomalyDetectionSensitivity,
  CheckOn,
  CriteriaFilter,
  CriteriaFilterUtil as CommonCriteriaFilterUtil,
  DEFAULT_ANOMALY_WINDOW_DAYS,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
} from "Common/Types/Monitor/CriteriaFilter";
import LogMonitorResponse from "Common/Types/Monitor/LogMonitor/LogMonitorResponse";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import { MonitorStepExceptionMonitorUtil } from "Common/Types/Monitor/MonitorStepExceptionMonitor";
import { MonitorStepLogMonitorUtil } from "Common/Types/Monitor/MonitorStepLogMonitor";
import { MonitorStepMetricMonitorUtil } from "Common/Types/Monitor/MonitorStepMetricMonitor";
import MonitorStepProfileMonitor, {
  MonitorStepProfileMonitorUtil,
} from "Common/Types/Monitor/MonitorStepProfileMonitor";
import { MonitorStepTraceMonitorUtil } from "Common/Types/Monitor/MonitorStepTraceMonitor";
import MonitorType, {
  MonitorTypeCategory,
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import RollingTimeUtil from "Common/Types/RollingTime/RollingTimeUtil";
import StatusPageGroupStatusAggregation, {
  DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
} from "Common/Types/StatusPage/StatusPageGroupStatusAggregation";
import StatusPageGroupViewMode from "Common/Types/StatusPage/StatusPageGroupViewMode";
import UptimePrecision from "Common/Types/StatusPage/UptimePrecision";
import Text from "Common/Types/Text";
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import CertificateReissueUtil from "Common/Utils/CertificateReissue";
import { EVERY_FIFTEEN_MINUTE } from "Common/Utils/CronTime";
import MetricFormulaEvaluator from "Common/Utils/Metrics/MetricFormulaEvaluator";
import MetricZeroFill from "Common/Utils/Metrics/MetricZeroFill";
import TelemetryMonitorWindow, {
  DEFAULT_TELEMETRY_MONITOR_WINDOW_MS,
} from "Common/Utils/Monitor/TelemetryMonitorWindow";
import RulePatternMatchUtil from "Common/Utils/Rules/RulePatternMatchUtil";
import { ReceivingGapReason } from "Common/Utils/Telemetry/ReceivingGaps";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Docs overhaul task 10: what the English Logs, Metrics, Traces, Exceptions
 * and Profiles monitor pages and the status page Resources & Groups and
 * Branding & Domains pages say the product does, each fact read from where
 * the product keeps it - the monitor type catalog, the criteria form, the
 * step queries, the worker, the status page models and forms - so a page
 * fails HERE when the product changes under it, rather than in front of
 * the next reader. The translations say the same things in the English
 * pages' shape (TelemetryMonitorAndStatusPageDocsTranslations), so these
 * facts hold for every language.
 *
 * The rewrite audited four recent changes, and each is pinned:
 *
 *   - #4626: a telemetry check waits while its window holds time OneUptime
 *     itself was not receiving (ReceivingCoverage.planTelemetryEvaluation).
 *   - #4636: AI / LLM is a monitor type under Telemetry, which the Traces
 *     page sends readers to for bad AI answers.
 *   - #4565: a status page's More settings are one card (pinned in
 *     StatusPageBrandingDocs; the plan gates and defaults beside it here).
 *   - #4578: the installation's product branding, which the docs never
 *     describe: no page of this group names a licence or a white label.
 *
 * Pure modules are imported and run. React views cannot be imported into
 * App's tests, so a view is read as text and only its literal titles,
 * placeholders and defaults are compared. Facts other suites already hold
 * are left to them: the Logs group-by limits (LogsMonitorGroupByDocs), the
 * span status section (TracesMonitorSpanStatusDocs), the Branding page map
 * and More settings (StatusPageBrandingDocs), the custom domain flow and its
 * Status column (StatusPageCustomDomainsDocs) and who may check and reissue
 * (CustomDomainPermissionsDocs).
 */

const PACKAGES_DIR: string = path.resolve(__dirname, "../../../..");
const REPO_DIR: string = path.resolve(PACKAGES_DIR, "..");

function readSource(relativeToPackages: string): string {
  return fs.readFileSync(path.join(PACKAGES_DIR, relativeToPackages), "utf8");
}

function dashboardSource(relative: string): string {
  return readSource(path.join("App/FeatureSet/Dashboard/src", relative));
}

// Source text with every run of whitespace as one space, to read across lines.
function oneLine(text: string): string {
  return text.replace(/\s+/g, " ");
}

const LOGS: string = readPage("en", "monitor/logs-monitor");
const METRICS: string = readPage("en", "monitor/metrics-monitor");
const TRACES: string = readPage("en", "monitor/traces-monitor");
const EXCEPTIONS: string = readPage("en", "monitor/exceptions-monitor");
const PROFILES: string = readPage("en", "monitor/profiles-monitor");
const RESOURCES: string = readPage("en", "status-pages/resources-and-groups");
const BRANDING: string = readPage("en", "status-pages/branding-and-domains");

const TELEMETRY_JOB: string = oneLine(
  readSource(
    "App/FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor.ts",
  ),
);

// The monitor types the worker's schedule query picks up: the one telemetry list.
const SCHEDULED_TYPES: string =
  "monitorType: DatabaseQueryHelper.any( MonitorTypeHelper.getTelemetryMonitorTypes(), ),";

const LOG_FORM: string =
  "Components/Form/Monitor/LogMonitor/LogMonitorStepFrom.tsx";
const TRACE_FORM: string =
  "Components/Form/Monitor/TraceMonitor/TraceMonitorStepForm.tsx";
const EXCEPTION_FORM: string =
  "Components/Form/Monitor/ExceptionMonitor/ExceptionMonitorStepForm.tsx";

// ---- reading the pages -------------------------------------------------------

const HEADING_LINE: RegExp = /^(#{1,6}) (.+)$/;
const BOLD_SPAN: RegExp = /\*\*([^*\n]+?)\*\*/g;
const CODE_SPAN: RegExp = /`([^`\n]+)`/g;
const FENCE_LINE: RegExp = /^\s*```/;

/*
 * The part of a page under a heading ("## Criteria"), up to the next heading
 * of the same or a higher level.
 */
function sectionOf(markdown: string, heading: string): string {
  const lines: Array<string> = markdown.split("\n");
  const start: number = lines.indexOf(heading);

  expect({ heading: heading, found: start >= 0 }).toEqual({
    heading: heading,
    found: true,
  });

  const level: number = (heading.match(HEADING_LINE) as RegExpMatchArray)[1]!
    .length;
  let end: number = lines.length;
  let inFence: boolean = false;

  for (let index: number = start + 1; index < lines.length; index++) {
    const line: string = lines[index] as string;

    if (FENCE_LINE.test(line)) {
      inFence = !inFence;
      continue;
    }

    const match: RegExpMatchArray | null = inFence
      ? null
      : line.match(HEADING_LINE);

    if (match && match[1]!.length <= level) {
      end = index;
      break;
    }
  }

  return lines.slice(start + 1, end).join("\n");
}

// The cells of one table row, trimmed: "| a | b |" -> ["a", "b"].
function cellsOf(line: string): Array<string> {
  return line
    .trim()
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((cell: string): string => {
      return cell.trim();
    });
}

/*
 * The body rows of the first table whose header row starts with these
 * cells, each row as its cells.
 */
function tableRows(
  markdown: string,
  header: Array<string>,
): Array<Array<string>> {
  const lines: Array<string> = markdown.split("\n");
  const headerIndex: number = lines.findIndex((line: string): boolean => {
    if (!line.startsWith("|")) {
      return false;
    }

    const cells: Array<string> = cellsOf(line);

    return header.every((cell: string, index: number): boolean => {
      return cells[index] === cell;
    });
  });

  expect({ header: header, found: headerIndex >= 0 }).toEqual({
    header: header,
    found: true,
  });

  const rows: Array<Array<string>> = [];

  for (
    let index: number = headerIndex + 2;
    index < lines.length && (lines[index] as string).startsWith("|");
    index++
  ) {
    rows.push(cellsOf(lines[index] as string));
  }

  return rows;
}

function boldSpans(text: string): Array<string> {
  return Array.from(text.matchAll(BOLD_SPAN), (match: RegExpMatchArray) => {
    return match[1] as string;
  });
}

function codeSpans(text: string): Array<string> {
  return Array.from(text.matchAll(CODE_SPAN), (match: RegExpMatchArray) => {
    return match[1] as string;
  });
}

// A cell without its bold markers: "**Greater Than**" -> "Greater Than".
function plain(cell: string): string {
  return cell.replace(/\*\*/g, "").trim();
}

// The one line of a page that starts with this text.
function lineStartingWith(markdown: string, start: string): string {
  const line: string | undefined = markdown
    .split("\n")
    .find((candidate: string): boolean => {
      return candidate.startsWith(start);
    });

  expect({ start: start, found: line !== undefined }).toEqual({
    start: start,
    found: true,
  });

  return line as string;
}

// The anchors of a page's headings, outside fenced code.
function headingAnchors(markdown: string): Array<string> {
  const anchors: Array<string> = [];
  let inFence: boolean = false;

  for (const line of markdown.split("\n")) {
    if (FENCE_LINE.test(line)) {
      inFence = !inFence;
      continue;
    }

    const match: RegExpMatchArray | null = inFence
      ? null
      : line.match(HEADING_LINE);

    if (match) {
      anchors.push(slugify(match[2] as string));
    }
  }

  return anchors;
}

// The JSON of the first ```json block in a part of a page.
function jsonBlockOf(markdown: string): JSONObject {
  const match: RegExpMatchArray | null = markdown.match(
    /```json\n([\s\S]*?)\n```/,
  );

  expect(match).not.toBeNull();

  return JSON.parse((match as RegExpMatchArray)[1] as string) as JSONObject;
}

// "1,500" -> 1500 (the English pages' thousands separator).
function numberOf(text: string): number {
  return Number(text.replace(/,/g, ""));
}

// ---- reading the Dashboard's forms as text ---------------------------------------

interface SourceField {
  // The column the field writes: `field: { displayTooltip: true }`.
  column: string;
  title: string;
  // The folded section it is drawn in, if any (its variable's name).
  section: string | null;
  defaultValue: string | null;
  placeholder: string | null;
}

/*
 * The fields of a form written as `{ field: { x: true }, title: "...", ... }`
 * objects, in order: each object runs from its `field: {` to the next one.
 */
function sourceFields(source: string): Array<SourceField> {
  return source
    .split(/\n\s*field: \{/)
    .slice(1)
    .map((block: string): SourceField => {
      const column: RegExpMatchArray | null = block.match(/^\s*(\w+): true/);
      const title: RegExpMatchArray | null = block.match(/\btitle: "([^"]+)"/);
      const section: RegExpMatchArray | null = block.match(
        /collapsibleSection: (\w+)/,
      );
      const defaultValue: RegExpMatchArray | null = oneLine(block).match(
        /defaultValue: ([^,]+),/,
      );
      const placeholder: RegExpMatchArray | null = block.match(
        /\bplaceholder: "([^"]+)"/,
      );

      return {
        column: column ? (column[1] as string) : "",
        title: title ? (title[1] as string) : "",
        section: section ? (section[1] as string) : null,
        defaultValue: defaultValue ? (defaultValue[1] as string).trim() : null,
        placeholder: placeholder ? (placeholder[1] as string) : null,
      };
    })
    .filter((field: SourceField): boolean => {
      return field.title.length > 0;
    });
}

interface DurationOption {
  label: string;
  seconds: number;
}

// The "Last N ..." window options a form offers, in order.
function durationOptions(source: string): Array<DurationOption> {
  return Array.from(
    source.matchAll(/label: "(Last [^"]+)",\s*value: (\d+)/g),
    (match: RegExpMatchArray): DurationOption => {
      return { label: match[1] as string, seconds: Number(match[2]) };
    },
  );
}

// ---- the pages this file reads --------------------------------------------------

interface TelemetryPage {
  name: string;
  markdown: string;
  monitorType: MonitorType;
  // The MonitorType key the worker names it by.
  typeKey: string;
}

const TELEMETRY_PAGES: Array<TelemetryPage> = [
  {
    name: "Logs",
    markdown: LOGS,
    monitorType: MonitorType.Logs,
    typeKey: "Logs",
  },
  {
    name: "Metrics",
    markdown: METRICS,
    monitorType: MonitorType.Metrics,
    typeKey: "Metrics",
  },
  {
    name: "Traces",
    markdown: TRACES,
    monitorType: MonitorType.Traces,
    typeKey: "Traces",
  },
  {
    name: "Exceptions",
    markdown: EXCEPTIONS,
    monitorType: MonitorType.Exceptions,
    typeKey: "Exceptions",
  },
  {
    name: "Profiles",
    markdown: PROFILES,
    monitorType: MonitorType.Profiles,
    typeKey: "Profiles",
  },
];

// Every telemetry page: Create Monitor offers each type under Telemetry.
const PICKABLE_PAGES: Array<TelemetryPage> = TELEMETRY_PAGES;

describe("the telemetry monitors in Create Monitor", () => {
  it("offers Logs, Metrics, Traces, Exceptions, AI / LLM and Profiles under Telemetry, and Profiles nowhere else", () => {
    const categories: Array<MonitorTypeCategory> =
      MonitorTypeHelper.getMonitorTypeCategories();
    const telemetry: MonitorTypeCategory | undefined = categories.find(
      (category: MonitorTypeCategory): boolean => {
        return category.label === "Telemetry";
      },
    );

    expect(telemetry?.monitorTypes).toEqual(
      expect.arrayContaining([
        MonitorType.Logs,
        MonitorType.Metrics,
        MonitorType.Traces,
        MonitorType.Exceptions,
        MonitorType.Llm,
        MonitorType.Profiles,
      ]),
    );

    for (const category of categories) {
      expect({
        category: category.label,
        offersProfiles: category.monitorTypes.includes(MonitorType.Profiles),
      }).toEqual({
        category: category.label,
        offersProfiles: category.label === "Telemetry",
      });
    }
  });

  it.each(PICKABLE_PAGES)(
    "the $name page picks **$name** under **Telemetry**, behind More monitor types, or finds it by search",
    (entry: TelemetryPage) => {
      const title: string = MonitorTypeHelper.getTitle(entry.monitorType);

      expect(title).toBe(entry.name);
      // The six common types come first; everything else is one press away.
      expect(MonitorTypeHelper.getCommonMonitorTypes()).not.toContain(
        entry.monitorType,
      );
      expect(entry.markdown).toContain(
        `Under **Monitor Type**, click **More monitor types** and pick **${title}** under **Telemetry**, or type \`${title.toLowerCase()}\` in the search box.`,
      );
    },
  );

  // #4636
  it("sends readers who want to hear about bad AI answers to the AI / LLM type, under Telemetry, and its section", () => {
    const title: string = MonitorTypeHelper.getTitle(MonitorType.Llm);

    expect(title).toBe("AI / LLM");
    expect(MonitorTypeHelper.isTelemetryMonitor(MonitorType.Llm)).toBe(true);
    expect(TRACES).toContain(
      `pick **${title}** under **Telemetry** instead. It reads the AI calls in your traces for you, with no span filters to write.`,
    );

    const anchor: string = "get-told-when-the-ai-answers-badly";

    expect(TRACES).toContain(
      `](/docs/telemetry/ai-llm-observability#${anchor})`,
    );
    expect(
      headingAnchors(readPage("en", "telemetry/ai-llm-observability")),
    ).toContain(anchor);
  });

  it("walks the Profiles form Create Monitor draws: the function, the kind, the window, and what it reads now", () => {
    const form: string = dashboardSource(
      "Components/Form/Monitor/ProfileMonitor/ProfileMonitorStepForm.tsx",
    );
    const copy: string = dashboardSource(
      "Components/Form/Monitor/ProfileMonitor/ProfileMonitorCopy.ts",
    );
    const fields: Array<SourceField> = sourceFields(form);

    expect(
      oneLine(dashboardSource("Components/Form/Monitor/MonitorStep.tsx")),
    ).toContain('title="Profiles Monitor Configuration"');
    expect(
      fields.map((field: SourceField): string => {
        return `${field.title}${field.section ? " (folded)" : ""}`;
      }),
    ).toEqual([
      "Function",
      "What to analyze",
      "Monitor profiles for (time)",
      "Filter by Service (folded)",
      "Filter by Infrastructure Entity (folded)",
    ]);
    expect(copy).toContain('"What this monitor reads now"');
    expect(copy).toContain('"Every kind of profile"');

    const step: string = sectionOf(PROFILES, "## Create a profiles monitor");

    for (const label of [
      "Profiles Monitor Configuration",
      "Function",
      "What to analyze",
      "Monitor profiles for (time)",
      "What this monitor reads now",
      "More fields",
    ]) {
      expect(step).toContain(`**${label}**`);
    }

    // A new monitor reads CPU time over the last five minutes.
    const fiveMinutes: DurationOption | undefined = durationOptions(form).find(
      (option: DurationOption): boolean => {
        return (
          option.seconds ===
          MonitorStepProfileMonitorUtil.getDefault().lastXSecondsOfProfiles
        );
      },
    );

    expect(fiveMinutes?.label).toBe("Last 5 minutes");
    expect(MonitorStepProfileMonitorUtil.getDefault().profileTypes).toContain(
      "cpu",
    );
    expect(step).toContain(
      `A new monitor reads **CPU time** over the **${fiveMinutes?.label}**.`,
    );
  });

  it("says a Profiles monitor started from Create Monitor checks that profiles arrive, as the default criteria do", () => {
    const offline: MonitorCriteriaInstance | null =
      MonitorCriteriaInstance.getDefaultOfflineMonitorCriteriaInstance({
        monitorType: MonitorType.Profiles,
        monitorStatusId: ObjectID.generate(),
        incidentSeverityId: ObjectID.generate(),
        alertSeverityId: ObjectID.generate(),
        monitorName: "Checkout",
      });
    const online: MonitorCriteriaInstance | null =
      MonitorCriteriaInstance.getDefaultOnlineMonitorCriteriaInstance({
        monitorType: MonitorType.Profiles,
        monitorStatusId: ObjectID.generate(),
        monitorName: "Checkout",
      });

    expect(offline?.data?.filters).toEqual([
      expect.objectContaining({
        checkOn: CheckOn.ProfileCount,
        filterType: FilterType.EqualTo,
        value: 0,
      }),
    ]);
    expect(offline?.data?.incidents?.length).toBe(1);
    expect(online?.data?.filters).toEqual([
      expect.objectContaining({
        checkOn: CheckOn.ProfileCount,
        filterType: FilterType.GreaterThan,
        value: 0,
      }),
    ]);
    expect(PROFILES).toContain(
      "A monitor started from **Create Monitor** has two criteria: offline, with an incident, when the **Profile Count** is 0, and online when it is above 0.",
    );
  });

  it("Profiles is a monitor type the worker checks, whose criteria can be edited", () => {
    expect(MonitorTypeHelper.getActiveMonitorTypes()).toContain(
      MonitorType.Profiles,
    );
    expect(MonitorTypeHelper.isTelemetryMonitor(MonitorType.Profiles)).toBe(
      true,
    );
    expect(
      MonitorTypeHelper.doesMonitorTypeHaveCriteria(MonitorType.Profiles),
    ).toBe(true);
    expect(TELEMETRY_JOB).toContain(SCHEDULED_TYPES);
    expect(MonitorTypeHelper.getTelemetryMonitorTypes()).toContain(
      MonitorType.Profiles,
    );
  });
});

describe("how often a telemetry monitor is checked", () => {
  it.each(TELEMETRY_PAGES)(
    "the $name page says it is checked every minute, with no interval and no Probes & Interval page",
    (entry: TelemetryPage) => {
      expect(MonitorTypeHelper.isProbableMonitor(entry.monitorType)).toBe(
        false,
      );
      expect(
        MonitorTypeHelper.doesMonitorTypeHaveInterval(entry.monitorType),
      ).toBe(false);
      expect(entry.markdown).toMatch(
        new RegExp(
          `- \\*\\*Every minute\\.\\*\\* An? ${entry.name} monitor is not checked by probes, so it has no interval to set and no \\*\\*Probes & Interval\\*\\* page\\.`,
        ),
      );
    },
  );

  it("the worker picks up every telemetry monitor and checks it again a minute later", () => {
    expect(TELEMETRY_JOB).toContain(SCHEDULED_TYPES);

    for (const entry of TELEMETRY_PAGES) {
      expect({
        monitorType: entry.typeKey,
        picked: MonitorTypeHelper.getTelemetryMonitorTypes().includes(
          entry.monitorType,
        ),
      }).toEqual({ monitorType: entry.typeKey, picked: true });
    }

    /*
     * Next due at its own moment of its interval (#11060), and with no
     * interval at its own second of every minute: a minute after its last
     * check, whenever in the minute that was.
     */
    expect(TELEMETRY_JOB).toContain(
      "return TelemetryMonitorSchedule.getNextRunAt({ monitorId: data.monitor.id!, monitoringInterval: data.monitor.monitoringInterval, after: data.after,",
    );

    const monitorId: ObjectID = ObjectID.generate();
    const checked: Date = new Date("2026-11-26T10:00:07.250Z");

    for (const monitoringInterval of [undefined, null, ""]) {
      const next: Date = TelemetryMonitorSchedule.getNextRunAt({
        monitorId,
        monitoringInterval,
        after: checked,
      });
      const after: Date = TelemetryMonitorSchedule.getNextRunAt({
        monitorId,
        monitoringInterval,
        after: next,
      });

      expect(next.getTime()).toBeGreaterThan(checked.getTime());
      expect(next.getTime() - checked.getTime()).toBeLessThanOrEqual(60000);
      expect(after.getTime() - next.getTime()).toBe(60000);
    }
  });

  it("Create Monitor's Probes & Interval step and the monitor's Probes & Interval page are only for monitors probes check", () => {
    expect(oneLine(dashboardSource("Pages/Monitor/Create.tsx"))).toContain(
      'title: "Probes & Interval", id: "monitoring-interval", showIf: (values: FormValues<Monitor>) => { return MonitorTypeHelper.doesMonitorTypeHaveInterval(',
    );
    expect(
      oneLine(dashboardSource("Pages/Monitor/View/SideMenu.tsx")),
    ).toContain(
      'if (isProbeableMonitor) { configurationItems.push({ link: { title: "Probes & Interval",',
    );
  });
});

// #4626
describe("OneUptime's own downtime is not silence", () => {
  it("the worker plans each check from the monitor's own window, and skips it while that window holds a gap", () => {
    // The window is the step's, ending when the check was due (#11248).
    const window: number = TELEMETRY_JOB.indexOf(
      "const windowInMs: number = TelemetryMonitorWindow.getWindowInMs({ monitorType: monitor.monitorType!, monitorStep, });",
    );
    const plan: number = TELEMETRY_JOB.indexOf(
      "await ReceivingCoverage.planTelemetryEvaluation({ windowInMs: windowInMs, windowEndsAt: getTelemetryEvaluationWindowEnd({",
    );

    expect(window).toBeGreaterThan(-1);
    expect(plan).toBeGreaterThan(window);
    const skip: number = TELEMETRY_JOB.indexOf("if (!plan.evaluate) {");
    // With when the evaluation began, which its log entry times (#10809).
    const check: number = TELEMETRY_JOB.indexOf(
      "await MonitorResourceUtil.monitorResource(response, {",
    );

    expect(plan).toBeGreaterThan(-1);
    expect(skip).toBeGreaterThan(plan);
    expect(check).toBeGreaterThan(skip);
    // Skipped: no status change, nothing opened, nothing resolved.
    expect(TELEMETRY_JOB.slice(skip, check)).toContain("return; }");
  });

  it.each([
    {
      name: "Logs",
      monitorType: MonitorType.Logs,
      data: { logMonitor: { lastXSecondsOfLogs: 300 } },
    },
    {
      name: "Traces",
      monitorType: MonitorType.Traces,
      data: { traceMonitor: { lastXSecondsOfSpans: 300 } },
    },
    {
      name: "Exceptions",
      monitorType: MonitorType.Exceptions,
      data: { exceptionMonitor: { lastXSecondsOfExceptions: 300 } },
    },
    {
      name: "Profiles",
      monitorType: MonitorType.Profiles,
      data: { profileMonitor: { lastXSecondsOfProfiles: 300 } },
    },
    {
      name: "Metrics",
      monitorType: MonitorType.Metrics,
      data: { metricMonitor: { rollingTime: RollingTime.Past5Minutes } },
    },
  ])(
    "the window a $name check waits on is the one the monitor looks back over, and the last minute without one",
    (entry: { name: string; monitorType: MonitorType; data: JSONObject }) => {
      expect(
        TelemetryMonitorWindow.getWindowInMs({
          monitorType: entry.monitorType,
          monitorStep: { data: entry.data } as unknown as MonitorStep,
        }),
      ).toBe(5 * 60 * 1000);
      expect(
        TelemetryMonitorWindow.getWindowInMs({
          monitorType: entry.monitorType,
          monitorStep: { data: {} } as unknown as MonitorStep,
        }),
      ).toBe(DEFAULT_TELEMETRY_MONITOR_WINDOW_MS);
      expect(DEFAULT_TELEMETRY_MONITOR_WINDOW_MS).toBe(60 * 1000);
    },
  );

  it("waits for the three reasons the pages give: restarting or upgrading, just back, catching up", () => {
    expect(Object.values(ReceivingGapReason).sort()).toEqual([
      "CatchingUp",
      "NotReceiving",
      "Reconnecting",
    ]);
  });

  it.each(TELEMETRY_PAGES)(
    "the $name page says the check waits, and links to the page that explains it",
    (entry: TelemetryPage) => {
      expect(entry.markdown).toContain(
        "- **OneUptime's own downtime is not silence.**",
      );
      expect(entry.markdown).toContain(
        "it was restarting, being upgraded or catching up — the check waits: the status does not change, and no incident or alert is opened or resolved",
      );
      expect(entry.markdown).toContain(
        "[When OneUptime Is Not Receiving Data](/docs/monitor/when-oneuptime-is-not-receiving)",
      );
    },
  );
});

interface WindowForm {
  name: string;
  markdown: string;
  monitorType: MonitorType;
}

/*
 * A count monitor's window is its rule's Time window, in When to alert
 * (TelemetryRuleEditor), which writes the step's lastXSeconds... field.
 */
const WINDOW_FORMS: Array<WindowForm> = [
  { name: "Logs", markdown: LOGS, monitorType: MonitorType.Logs },
  { name: "Traces", markdown: TRACES, monitorType: MonitorType.Traces },
  {
    name: "Exceptions",
    markdown: EXCEPTIONS,
    monitorType: MonitorType.Exceptions,
  },
];

describe("the window a count looks back over", () => {
  it.each(WINDOW_FORMS)(
    "$name: the rule's Time window offers the last 5 seconds to the last 24 hours, and a new monitor starts at its recipe's, as the page's table says",
    (form: WindowForm) => {
      const options: Array<TelemetryRuleWindowOption> =
        TELEMETRY_RULE_WINDOW_OPTIONS;

      expect(options[0]).toEqual({ value: 5, label: "Last 5 seconds" });
      expect(options[options.length - 1]).toEqual({
        value: 24 * 60 * 60,
        label: "Last 24 hours",
      });

      // Create Monitor starts on the type's first recipe, and its window.
      const recipe: TelemetryRuleRecipe | null = getDefaultRecipe(
        form.monitorType,
      );
      const startsAt: TelemetryRuleWindowOption | undefined = options.find(
        (option: TelemetryRuleWindowOption): boolean => {
          return option.value === recipe?.windowInSeconds;
        },
      );

      expect(startsAt?.label).toBe("Last 5 minutes");

      const row: Array<string> | undefined = tableRows(form.markdown, [
        "Field",
      ]).find((cells: Array<string>): boolean => {
        return plain(cells[0] as string).startsWith(
          TelemetryRuleCopy.windowTitle,
        );
      });

      expect(row?.[0]).toBe(
        `**${TelemetryRuleCopy.windowTitle}** (in **${TelemetryRuleCopy.whenToAlertTitle}**)`,
      );
      expect(row?.[1]).toContain("the last 5 seconds up to the last 24 hours");
      expect(row?.[2]).toBe(`**${startsAt?.label}**`);
    },
  );

  it.each(WINDOW_FORMS)(
    "$name: the five-minute window the page's example uses is one of the rule's options",
    (form: WindowForm) => {
      const fiveMinutes: TelemetryRuleWindowOption | undefined =
        TELEMETRY_RULE_WINDOW_OPTIONS.find(
          (option: TelemetryRuleWindowOption): boolean => {
            return option.value === 300;
          },
        );

      expect(fiveMinutes?.label).toBe("Last 5 minutes");
      // "- **Time window**: **Last 5 minutes**", "... to ..." or "... at ...".
      expect(form.markdown).toMatch(
        new RegExp(
          `\\*\\*${escapeRegExp(TelemetryRuleCopy.windowTitle)}\\*\\*(: | to | at )\\*\\*${fiveMinutes?.label}\\*\\*`,
        ),
      );
    },
  );

  it.each(WINDOW_FORMS)(
    "$name: the recipes the page lists are the ones Create Monitor offers, with their rules",
    (form: WindowForm) => {
      const rows: Array<Array<string>> = tableRows(form.markdown, [
        "Pick",
        "Rule",
        "What happens",
      ]);
      const recipes: Array<TelemetryRuleRecipe> = getRecipes(form.monitorType);

      expect(
        rows.map((cells: Array<string>): string => {
          return plain(cells[0] as string);
        }),
      ).toEqual(
        recipes.map((recipe: TelemetryRuleRecipe): string => {
          return recipe.title;
        }),
      );

      for (const recipe of recipes) {
        const row: Array<string> = rows.find((cells: Array<string>) => {
          return plain(cells[0] as string) === recipe.title;
        }) as Array<string>;
        const comparison: string =
          getComparisonChoices({ monitorType: form.monitorType }).find(
            (choice: TelemetryRuleChoice<FilterType>): boolean => {
              return choice.value === recipe.filterType;
            },
          )?.label || "";
        const window: string =
          TELEMETRY_RULE_WINDOW_OPTIONS.find(
            (option: TelemetryRuleWindowOption): boolean => {
              return option.value === recipe.windowInSeconds;
            },
          )?.label || "";

        // An anomaly condition has no number: it asks for a sensitivity.
        expect(row[1]).toContain(
          recipe.threshold === undefined
            ? `**${comparison}** in **${window}**`
            : `**${comparison}** \`${recipe.threshold}\` in **${window}**`,
        );

        // A pick on another measure says which, first.
        if (recipe.measure) {
          const measureLabel: string | undefined = {
            [CheckOn.NewExceptionCount]: TelemetryRuleCopy.exceptionMeasureNew,
            [CheckOn.RegressedExceptionCount]:
              TelemetryRuleCopy.exceptionMeasureRegressed,
            [CheckOn.ExceptionCountIncreasePercent]:
              TelemetryRuleCopy.exceptionMeasureIncrease,
          }[recipe.measure as string];

          expect(row[1]?.startsWith(`**${measureLabel}**: `)).toBe(true);
        }
        expect(row[2]).toBe(
          recipe.action === TelemetryAlertRuleAction.Incident
            ? "Declares an incident, which resolves itself"
            : "Creates an alert, which resolves itself",
        );
      }
    },
  );

  it("a Profiles step saved without lastXSecondsOfProfiles has no window: every stored profile is counted", () => {
    const withoutWindow: MonitorStepProfileMonitor =
      MonitorStepProfileMonitorUtil.fromJSON({
        profileTypes: ["cpu"],
        telemetryServiceIds: [],
      });

    expect(withoutWindow.lastXSecondsOfProfiles).toBeUndefined();
    expect(
      MonitorStepProfileMonitorUtil.toQuery(withoutWindow).startTime,
    ).toBeUndefined();
    expect(
      MonitorStepProfileMonitorUtil.toQuery({
        ...withoutWindow,
        lastXSecondsOfProfiles: 300,
      }).startTime,
    ).toBeInstanceOf(InBetween);

    const row: Array<string> | undefined = tableRows(PROFILES, ["Field"]).find(
      (cells: Array<string>): boolean => {
        return cells[0] === "`lastXSecondsOfProfiles`";
      },
    );

    expect(row?.[2]).toBe(
      "None: always set it, or every stored profile is counted and the count never falls to 0",
    );
  });
});

describe("what each filter matches", () => {
  it("text filters are a substring search, which the analytics database runs ignoring case", () => {
    const generatorSource: string = oneLine(
      readSource("Common/Server/Utils/AnalyticsDatabase/StatementGenerator.ts"),
    );
    const searchBranch: string = generatorSource.slice(
      generatorSource.indexOf("} else if (value instanceof Search) {"),
    );

    expect(searchBranch).toContain(
      "whereStatement.append( SQL`AND ${columnRef(key)} ILIKE",
    );
  });

  it("Logs: the text matches the body ignoring case, a severity or a service is any of those chosen, attributes are conditions", () => {
    const query: Record<string, unknown> = MonitorStepLogMonitorUtil.toQuery({
      ...MonitorStepLogMonitorUtil.getDefault(),
      body: "terminated",
      severityTexts: [LogSeverity.Error],
      telemetryServiceIds: [ObjectID.generate()],
      attributes: { log_component: "IPSec" },
    }) as Record<string, unknown>;

    expect(query["body"]).toBeInstanceOf(Search);
    expect(query["severityText"]).toBeInstanceOf(Includes);
    expect(query["primaryEntityId"]).toBeInstanceOf(Includes);
    expect(query["attributes"]).toEqual({ log_component: "IPSec" });

    const rows: Array<Array<string>> = tableRows(LOGS, ["Field"]);

    expect(
      rows.find((cells: Array<string>): boolean => {
        return plain(cells[0] as string) === "Message contains";
      }),
    ).toEqual([
      "**Message contains**",
      "Logs whose body contains this text, ignoring case.",
      "Empty: every log",
    ]);
    expect(LOGS).toContain(
      "All the filters you set must match for a log to be counted.",
    );
  });

  it("Traces: the span name matches ignoring case, and the statuses are the three the filter offers", () => {
    const query: Record<string, unknown> = MonitorStepTraceMonitorUtil.toQuery({
      ...MonitorStepTraceMonitorUtil.getDefault(),
      spanName: "POST /api/checkout",
      spanStatuses: [SpanStatus.Error],
    }) as Record<string, unknown>;

    expect(query["name"]).toBeInstanceOf(Search);
    expect(query["statusCode"]).toBeInstanceOf(Includes);

    const statuses: Array<string> = SpanUtil.getSpanStatusDropdownOptions().map(
      (option: { label: string }): string => {
        return option.label;
      },
    );
    const row: Array<string> = tableRows(TRACES, ["Field"]).find(
      (cells: Array<string>): boolean => {
        return plain(cells[0] as string) === "Span Status";
      },
    ) as Array<string>;

    expect([...boldSpans(row[1] as string)].sort()).toEqual(
      [...statuses].sort(),
    );
    expect(statuses.sort()).toEqual(["Error", "Ok", "Unset"]);
  });

  it("Exceptions: the message matches ignoring case, types and environments exactly, and an empty list is no filter", () => {
    const query: Record<string, unknown> =
      MonitorStepExceptionMonitorUtil.toAnalyticsQuery({
        ...MonitorStepExceptionMonitorUtil.getDefault(),
        message: "timeout",
        exceptionTypes: ["TypeError"],
        environments: ["production"],
      }) as Record<string, unknown>;

    expect(query["message"]).toBeInstanceOf(Search);
    expect(query["exceptionType"]).toBeInstanceOf(Includes);
    expect(query["environment"]).toBeInstanceOf(Includes);
    expect((query["environment"] as Includes).values).toEqual(["production"]);

    // Exact and case-sensitive: trimmed and de-duplicated, never lowercased.
    expect(
      MonitorStepExceptionMonitorUtil.normalizeEnvironments([
        " production ",
        "Production",
        "production",
      ]),
    ).toEqual(["production", "Production"]);
    expect(
      (
        MonitorStepExceptionMonitorUtil.toAnalyticsQuery(
          MonitorStepExceptionMonitorUtil.getDefault(),
        ) as Record<string, unknown>
      )["environment"],
    ).toBeUndefined();

    expect(EXCEPTIONS).toContain(
      "Matching is exact and case-sensitive: `production` does not match `Production` or `prod`. Exceptions with no environment are not counted when this filter is set.",
    );
  });

  it("Profiles: types exactly, a type pattern ignoring case that wins over the list", () => {
    const step: MonitorStepProfileMonitor =
      MonitorStepProfileMonitorUtil.fromJSON({
        profileTypes: ["cpu"],
        telemetryServiceIds: [],
        lastXSecondsOfProfiles: 300,
      });

    expect(
      (MonitorStepProfileMonitorUtil.toQuery(step) as Record<string, unknown>)[
        "profileType"
      ],
    ).toBeInstanceOf(Includes);
    expect(
      (
        MonitorStepProfileMonitorUtil.toQuery({
          ...step,
          profileType: "alloc",
        }) as Record<string, unknown>
      )["profileType"],
    ).toBeInstanceOf(Search);

    const rows: Array<Array<string>> = tableRows(PROFILES, ["Field"]);

    expect(rows[0]?.[1]).toBe(
      "Profiles of any of these types, matched exactly, such as `cpu`.",
    );
    expect(rows[1]?.[1]).toBe(
      "Profiles whose type contains this text, ignoring case. When it is set, `profileTypes` is ignored.",
    );
  });

  it.each([
    { name: "Logs", markdown: LOGS, file: LOG_FORM },
    { name: "Traces", markdown: TRACES, file: TRACE_FORM },
    { name: "Exceptions", markdown: EXCEPTIONS, file: EXCEPTION_FORM },
  ])(
    "$name: the fields the page puts under More fields are the ones the form folds, in its order",
    (form: { name: string; markdown: string; file: string }) => {
      const fields: Array<SourceField> = sourceFields(
        dashboardSource(form.file),
      );
      const rows: Array<Array<string>> = tableRows(form.markdown, ["Field"]);
      const folded: Array<string> = rows
        .filter((cells: Array<string>): boolean => {
          return (cells[0] as string).includes(
            `(under **${MORE_FIELDS_SECTION_TITLE}**)`,
          );
        })
        .map((cells: Array<string>): string => {
          return boldSpans(cells[0] as string)[0] as string;
        });
      const shown: Array<string> = rows
        .filter((cells: Array<string>): boolean => {
          return (
            !(cells[0] as string).includes("(under **") &&
            !(cells[0] as string).includes("(in **")
          );
        })
        .map((cells: Array<string>): string => {
          return plain(cells[0] as string);
        });

      expect(folded).toEqual(
        fields
          .filter((field: SourceField): boolean => {
            return field.section !== null;
          })
          .map((field: SourceField): string => {
            return field.title;
          }),
      );
      expect(shown).toEqual(
        fields
          .filter((field: SourceField): boolean => {
            return field.section === null;
          })
          .map((field: SourceField): string => {
            return field.title;
          }),
      );
    },
  );
});

describe("log severities", () => {
  it("are the seven the page names, each stored from the OpenTelemetry severity numbers its table gives", () => {
    const ingest: string = readSource(
      "App/FeatureSet/Telemetry/Services/OtelLogsIngestService.ts",
    );
    /*
     * Ingest stores a log's severity from its number with the shared reader
     * (709ea4429f3), so Fluent Bit and OTLP exporters land alike.
     */
    expect(ingest).toContain("logSeverityFromNumber(");
    const severities: string = readSource("Common/Types/Log/LogSeverity.ts");
    const ranges: Array<Array<string>> = Array.from(
      severities.matchAll(
        /severityNumber >= (\d+) && severityNumber <= (\d+)\) \{\s*return LogSeverity\.(\w+);/g,
      ),
      (match: RegExpMatchArray): Array<string> => {
        return [
          LogSeverity[match[3] as keyof typeof LogSeverity],
          `${match[1]}–${match[2]}`,
        ];
      },
    );

    expect(ranges).toHaveLength(6);
    expect(severities).toMatch(/\}\s*return LogSeverity\.Unspecified;\s*\}/);

    const rows: Array<Array<string>> = tableRows(
      sectionOf(LOGS, "### Log severity"),
      ["Severity", "OpenTelemetry severity numbers"],
    ).map((cells: Array<string>): Array<string> => {
      return [plain(cells[0] as string), cells[1] as string];
    });

    expect(rows).toEqual([
      ...ranges,
      [LogSeverity.Unspecified, "Anything else"],
    ]);
    expect(Object.values(LogSeverity)).toHaveLength(7);
    expect(LOGS).toContain("Every log is stored with one of seven severities.");
  });

  it("the Log Severity filter offers every one of them", () => {
    expect(oneLine(dashboardSource(LOG_FORM))).toContain(
      'dropdownOptions: DropdownUtil.getDropdownOptionsFromEnum(LogSeverity), fieldType: FormFieldSchemaType.MultiSelectDropdown, title: "Log Severity",',
    );
  });
});

interface CountPage {
  name: string;
  markdown: string;
  monitorType: MonitorType;
  checkOn: CheckOn;
  header: Array<string>;
}

const COUNT_PAGES: Array<CountPage> = [
  {
    name: "Logs",
    markdown: LOGS,
    monitorType: MonitorType.Logs,
    checkOn: CheckOn.LogCount,
    header: ["Filter Condition", "Matches when the log count is…"],
  },
  {
    name: "Metrics",
    markdown: METRICS,
    monitorType: MonitorType.Metrics,
    checkOn: CheckOn.MetricValue,
    header: ["Condition", "Matches when the value is…"],
  },
  {
    name: "Traces",
    markdown: TRACES,
    monitorType: MonitorType.Traces,
    checkOn: CheckOn.SpanCount,
    header: ["Filter Condition", "Matches when the span count is…"],
  },
  {
    name: "Exceptions",
    markdown: EXCEPTIONS,
    monitorType: MonitorType.Exceptions,
    checkOn: CheckOn.ExceptionCount,
    header: ["Filter Condition", "Matches when the exception count is…"],
  },
];

/*
 * A Profiles monitor's criteria compare one of two numbers - a function's
 * share of the window, or the profile count - each with a table of its
 * own (see "the Profiles monitor's criteria" below).
 */
const PROFILE_CRITERIA: Array<{
  checkOn: CheckOn;
  header: Array<string>;
}> = [
  {
    checkOn: CheckOn.ProfileFunctionShare,
    header: ["Filter Condition", "Matches when the function's share is…"],
  },
  {
    checkOn: CheckOn.ProfileCount,
    header: ["Filter Condition", "Matches when the profile count is…"],
  },
];

/*
 * The conditions the form offers, by the names it shows them under: the
 * comparisons and the anomaly conditions show their own values, and a
 * metric's Is Empty and Is Not Empty show as Has No Data and Has Data.
 */
function offeredConditions(checkOn: CheckOn): Array<string> {
  return CriteriaFilterUtil.getFilterTypeOptionsByCheckOn(checkOn).map(
    (option: { label: unknown }): string => {
      return String(option.label);
    },
  );
}

const ANOMALY_CONDITIONS: Array<FilterType> = [
  FilterType.AnomalouslyHigh,
  FilterType.AnomalouslyLow,
  FilterType.Anomalous,
];

describe("criteria", () => {
  it.each(COUNT_PAGES)(
    "$name: the criteria compare what the page names, $checkOn first",
    (entry: CountPage) => {
      /*
       * An Exceptions monitor also compares new exceptions, regressed ones
       * and the rise over the usual (ExceptionMonitorEvaluation); every
       * other count page has its one number.
       */
      const expected: Array<CheckOn> =
        entry.monitorType === MonitorType.Exceptions
          ? [...EXCEPTION_MEASURES]
          : [entry.checkOn];

      expect(
        CriteriaFilterUtil.getCheckOnOptionsByMonitorType(
          entry.monitorType,
        ).map((option: { value: unknown }): unknown => {
          return option.value;
        }),
      ).toEqual(expected);

      for (const checkOn of expected) {
        expect(entry.markdown).toContain(`**${checkOn}**`);
      }
    },
  );

  it.each(COUNT_PAGES)(
    "$name: the conditions table lists exactly the conditions the form offers for $checkOn",
    (entry: CountPage) => {
      const listed: Array<string> = tableRows(entry.markdown, entry.header).map(
        (cells: Array<string>): string => {
          return plain(cells[0] as string);
        },
      );

      expect([...listed].sort()).toEqual(
        [...offeredConditions(entry.checkOn)].sort(),
      );
    },
  );

  it("offers the anomaly conditions on log, span, exception and metric criteria, and the profile page says why it has none", () => {
    for (const entry of COUNT_PAGES) {
      const hasAnomaly: boolean = offeredConditions(entry.checkOn).some(
        (condition: string): boolean => {
          return CommonCriteriaFilterUtil.isAnomalyFilterType(
            condition as FilterType,
          );
        },
      );

      expect({ page: entry.name, hasAnomaly: hasAnomaly }).toEqual({
        page: entry.name,
        hasAnomaly: [
          CheckOn.LogCount,
          CheckOn.SpanCount,
          CheckOn.ExceptionCount,
          CheckOn.MetricValue,
        ].includes(entry.checkOn),
      });
    }

    for (const criteria of PROFILE_CRITERIA) {
      expect({
        checkOn: criteria.checkOn,
        hasAnomaly: offeredConditions(criteria.checkOn).some(
          (condition: string): boolean => {
            return CommonCriteriaFilterUtil.isAnomalyFilterType(
              condition as FilterType,
            );
          },
        ),
      }).toEqual({ checkOn: criteria.checkOn, hasAnomaly: false });
    }

    // Only the count has a baseline: the rest of the page's measures do not.
    for (const checkOn of EXCEPTION_MEASURES) {
      expect({
        checkOn,
        hasAnomaly: offeredConditions(checkOn).some(
          (condition: string): boolean => {
            return CommonCriteriaFilterUtil.isAnomalyFilterType(
              condition as FilterType,
            );
          },
        ),
      }).toEqual({
        checkOn,
        hasAnomaly: checkOn === CheckOn.ExceptionCount,
      });
    }

    expect(EXCEPTIONS).toContain(
      "Only **Exception Count** has them: see [Spikes against what is normal](#spikes-against-what-is-normal).",
    );
    expect(EXCEPTIONS).not.toContain("Exception counts have no anomaly");
    expect(PROFILES).toContain(
      "Profile counts have no anomaly conditions: there is no baseline to compare them with.",
    );
  });

  it("the anomaly settings are the criteria form's: Low, Medium (the default) or High, over 14 (the default), 28, 60 or 90 days", () => {
    const form: string = oneLine(
      dashboardSource("Components/Form/Monitor/CriteriaFilter.tsx"),
    );
    const sensitivities: Array<string> = Array.from(
      form.matchAll(
        /value: AnomalyDetectionSensitivity\.(\w+), label: "\1 \(/g,
      ),
      (match: RegExpMatchArray): string => {
        return match[1] as string;
      },
    );
    const windows: Array<number> = Array.from(
      form.matchAll(/\{ value: (\d+), label: "\1 days/g),
      (match: RegExpMatchArray): number => {
        return Number(match[1]);
      },
    );

    expect(sensitivities).toEqual(Object.values(AnomalyDetectionSensitivity));
    expect(sensitivities).toEqual(["Low", "Medium", "High"]);
    expect(form).toContain("|| AnomalyDetectionSensitivity.Medium;");
    expect(windows).toEqual([14, 28, 60, 90]);
    expect(form).toContain('{ value: 14, label: "14 days (default)" }');
    expect(form).toContain("?.windowDays || 14;");

    const baseline: string = readSource(
      "Common/Server/Services/MetricBaselineService.ts",
    );

    expect(oneLine(baseline)).toContain(
      "public static readonly DEFAULT_WINDOW_DAYS: number = DEFAULT_ANOMALY_WINDOW_DAYS;",
    );
    expect(DEFAULT_ANOMALY_WINDOW_DAYS).toBe(14);
    expect(ANOMALY_WINDOW_DAYS_OPTIONS).toEqual([14, 28, 60, 90]);
    expect(baseline).toContain(
      "public static readonly MAX_WINDOW_DAYS: number = 90;",
    );

    // When to alert offers the same three, Medium unless one is chosen.
    expect(
      ANOMALY_SENSITIVITY_CHOICES.map(
        (choice: TelemetryRuleChoice<string>): string => {
          return choice.value;
        },
      ),
    ).toEqual(["Low", "Medium", "High"]);
    expect(
      oneLine(
        dashboardSource(
          "Components/Form/Monitor/TelemetryRule/TelemetryRuleEditor.tsx",
        ),
      ),
    ).toContain("AnomalyDetectionSensitivity.Medium");

    for (const markdown of [LOGS, TRACES, EXCEPTIONS]) {
      expect(markdown).toContain(
        "Pick a **Sensitivity** — Low, Medium (the default) or High — and, in the custom criteria, a **Baseline Window** of 14 (the default), 28, 60 or 90 days.",
      );
    }

    expect(METRICS).toContain(
      "**When to alert** shows **Sensitivity** — Low, Medium (the default) or High — instead, and the custom criteria a **Baseline Window** too — 14 days (the default), 28, 60 or 90 —",
    );
  });

  it("a metric's anomaly condition is judged by the days before it, and learns until its hour has two weeks", () => {
    const service: string = oneLine(
      readSource("Common/Server/Services/MetricBaselineService.ts"),
    );

    expect(service).toContain("AND day < toDate('${data.judgedDay}')");
    expect(METRIC_BASELINE_MINIMUM_WEEKS).toBe(2);

    expect(METRICS).toContain(
      "each data point is compared with the same hour of the week on earlier days, as far back as that window goes. What is happening now is never part of that comparison, so a change that lasts keeps alerting until, a week later, it has entered those earlier days.",
    );
    expect(METRICS).toContain(
      "Until that hour of the week has two weeks of history, the criteria is still learning and produces no alerts.",
    );
    expect(METRICS).toContain(
      "It is still learning: the hour of the week it compares against does not have two weeks of history yet.",
    );
    // What each query is compared with: MetricHourBaseline.getSource.
    expect(METRICS).toContain(
      "A monitor that names services is compared with those services alone.",
    );
    expect(METRICS).toContain(
      `**A Sum or a Count, and any query on a histogram,** is compared with the query's own data points. Those are kept as long as your metrics are, so the comparison reaches back no further than that: ${HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS} days unless you changed it.`,
    );
    // A query narrowed by an attribute: MetricHourBaseline.getSource and keepsWeeksNeeded.
    expect(METRICS).toContain(
      "**A query filtered or grouped by an attribute** is compared with its own data points, each series with its own, so a host is judged by what that host does. Those reach back as far as your metrics are kept.",
    );
    expect(METRICS).toContain(
      "If that is under two weeks, an average, minimum, maximum or percentile is compared with every series of its services instead, which only notices a change large enough to leave the range of them all, and a Sum, a Count or a query on a histogram stays learning. A percentile of a histogram always stays learning.",
    );
    expect(METRICS).toContain(
      "A query filtered or grouped by an attribute learns from its own series, so a new host or pod has to learn, however long the metric has been reporting.",
    );
    expect(METRICS).toContain(
      "A percentile of a histogram stays learning for good, and so does a Sum, a Count or a query on a histogram filtered or grouped by an attribute if your metrics are kept for under two weeks",
    );
    expect(
      MetricHourBaseline.getSource({
        isTotal: true,
        isPercentile: false,
        isDistribution: false,
        isNarrowedByAttributes: true,
        bucketInMinutes: 1,
      }),
    ).toBeNull();
    expect(
      MetricHourBaseline.getSource({
        isTotal: false,
        isPercentile: true,
        isDistribution: true,
        isNarrowedByAttributes: true,
        bucketInMinutes: 1,
        hasScope: true,
      }),
    ).toBeNull();
    expect(METRIC_BASELINE_MINIMUM_WEEKS * 7).toBe(14);
    expect(METRICS).toContain(
      `A monitor split into more than ${METRIC_BASELINE_MAX_SERIES.toLocaleString("en-US")} series is treated as if your metrics were kept for under two weeks.`,
    );
    expect(METRICS).toContain(
      "A Sum or a Count only counts as low on a complete data point with another complete one after it",
    );
    for (const page of [
      "ceph",
      "docker",
      "docker-swarm",
      "host",
      "iot-device",
      "kubernetes",
      "openstack",
      "podman",
      "proxmox",
      "storage-array",
      "vmware",
      "xcp-ng",
    ]) {
      expect(readPage("en", `monitor/${page}-monitor`)).toContain(
        "This monitor filters its queries by attributes, so each query, and each series of a grouped one, is compared with its own history, as far back as your metrics are kept. If that is under two weeks, a Sum, a Count or a query on a histogram stays in that state for good, and anything else is compared with every series of the metric. A percentile of a histogram always stays in that state.",
      );
    }

    // Every monitor that page speaks for hands over what it read.
    expect(
      readSource(
        "App/FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor.ts",
      ).match(/queryAttributes: readAttributes,/g),
    ).toHaveLength(13);
    expect(readPage("en", "monitor/kubernetes-monitor")).toContain(
      'Anomaly conditions stay in a "Learning" state and produce no alerts until that hour of the week has two weeks of history.',
    );
  });

  it("the Exceptions page's spike settings are the rule's: each sensitivity's numbers, the baseline windows and what is left empty", () => {
    const rows: Array<Array<string>> = tableRows(EXCEPTIONS, [
      "Setting",
      "What it does",
      "Default",
    ]);
    const rowOf: (title: string) => Array<string> = (
      title: string,
    ): Array<string> => {
      return rows.find((cells: Array<string>): boolean => {
        return boldSpans(cells[0] as string)[0] === title;
      }) as Array<string>;
    };

    const sigma: Record<string, number> = ANOMALY_SIGMA_BY_SENSITIVITY;
    const minimum: Record<string, number> = EXCEPTION_ANOMALY_MINIMUM_COUNT;

    expect(rowOf(TelemetryRuleCopy.sensitivityTitle)[1]).toContain(
      `${sigma["Low"]} standard deviations at Low, ${sigma["Medium"]} at Medium, ${sigma["High"]} at High.`,
    );
    expect(rowOf(TelemetryRuleCopy.sensitivityTitle)[2]).toBe("Medium");
    expect(rowOf(TelemetryRuleCopy.minimumCountTitle)[1]).toContain(
      `${minimum["Low"]} at Low, ${minimum["Medium"]} at Medium, ${minimum["High"]} at High.`,
    );
    expect(rowOf(TelemetryRuleCopy.baselineWindowTitle)[1]).toContain(
      `${ANOMALY_WINDOW_DAYS_OPTIONS.slice(0, -1).join(", ")} or ${ANOMALY_WINDOW_DAYS_OPTIONS[3]} days.`,
    );
    expect(rowOf(TelemetryRuleCopy.baselineWindowTitle)[2]).toBe(
      `${DEFAULT_ANOMALY_WINDOW_DAYS} days`,
    );
    expect(rowOf(TelemetryRuleCopy.sigmaCountTitle)[2]).toBe("Empty");
    expect(rowOf(TelemetryRuleCopy.minimumCountTitle)[2]).toBe("Empty");
  });

  it("the Exceptions page says what a spike rule needs, and how long it learns", () => {
    expect(EXCEPTION_BASELINE_MINIMUM_WEEKS).toBe(2);
    expect(DEFAULT_RETENTION_IN_DAYS).toBe(15);

    expect(EXCEPTIONS).toContain(
      "Until a service has two weeks of history, the criteria is still learning and does not fire, however many exceptions it throws. History only reaches as far back as OneUptime keeps exceptions: 15 days unless you changed it",
    );

    const recipe: TelemetryRuleRecipe = getRecipes(MonitorType.Exceptions).find(
      (candidate: TelemetryRuleRecipe): boolean => {
        return candidate.title === "Exceptions spike";
      },
    ) as TelemetryRuleRecipe;

    expect(recipe.filterType).toBe(FilterType.AnomalouslyHigh);
    expect(recipe.anomalyDetection?.sensitivity).toBe(
      AnomalyDetectionSensitivity.Medium,
    );
    expect(EXCEPTIONS).toContain(
      "**Exceptions spike** compares the window with the same hours of the weeks before, not with a fixed number.",
    );

    /*
     * The history is the monitor's own query, so its filters are not a
     * superset, the exceptions it leaves out left out too (#12264).
     */
    expect(
      oneLine(
        readSource("Common/Server/Utils/Monitor/ExceptionLearnedBaseline.ts"),
      ),
    ).toContain(
      "await ExceptionMonitorExclusion.countKeptPerWindow({ countQuery: { ...data.countQuery, time: new InBetween(week.start, week.end), }, excluded: data.excluded || NO_EXCLUDED_EXCEPTIONS,",
    );
    expect(EXCEPTIONS).toContain(
      "History is read with the monitor's own filters",
    );
  });

  it("a log count's baseline is scoped by the monitor's services and severities, a span count's by its services and statuses, and nothing else", () => {
    const inputKeys: (file: string) => Array<string> = (
      file: string,
    ): Array<string> => {
      const match: RegExpMatchArray | null = readSource(file).match(
        /getBaseline\(input: \{([\s\S]*?)\}\): Promise/,
      );

      expect(match).not.toBeNull();

      return Array.from(
        ((match as RegExpMatchArray)[1] as string).matchAll(/(\w+)\??:/g),
        (key: RegExpMatchArray): string => {
          return key[1] as string;
        },
      );
    };

    expect(
      inputKeys("Common/Server/Services/LogCountBaselineService.ts"),
    ).toEqual([
      "projectId",
      "telemetryServiceIds",
      "severityTexts",
      "windowEnd",
      "windowSeconds",
      "windowDays",
      "minSamples",
    ]);
    expect(
      inputKeys("Common/Server/Services/SpanCountBaselineService.ts"),
    ).toEqual([
      "projectId",
      "telemetryServiceIds",
      "spanStatusCodes",
      "windowEnd",
      "windowSeconds",
      "windowDays",
      "minSamples",
    ]);

    expect(LOGS).toContain(
      "The baseline covers the monitor's services and severities only: its text and attribute filters are not part of it.",
    );
    expect(TRACES).toContain(
      "The baseline covers the monitor's services and span statuses only: its span name and attribute filters are not part of it.",
    );
  });

  it("an anomalous log or span count is judged as a per-minute rate", () => {
    expect(
      readSource("Common/Server/Utils/Monitor/Criteria/LogMonitorCriteria.ts"),
    ).toContain(
      "const observedPerMinute: number = (logCount * 60) / windowSeconds;",
    );
    expect(
      readSource(
        "Common/Server/Utils/Monitor/Criteria/TraceMonitorCriteria.ts",
      ),
    ).toContain(
      "const observedPerMinute: number = (spanCount * 60) / windowSeconds;",
    );

    for (const markdown of [LOGS, TRACES]) {
      expect(markdown).toContain(
        "OneUptime turns the count into a per-minute rate and compares it with windows of the same length around the same time in earlier weeks, as far back as the **Baseline Window** goes; what is happening now is never part of that comparison.",
      );
    }
  });

  it("the pages say what it takes for a log or span count to read as unusually high, and to stop learning", () => {
    const minimum: Record<AnomalyDetectionSensitivity, number> =
      EXCEPTION_ANOMALY_MINIMUM_COUNT;
    const counts: string = `${minimum[AnomalyDetectionSensitivity.Low]}, ${minimum[AnomalyDetectionSensitivity.Medium]} or ${minimum[AnomalyDetectionSensitivity.High]}`;

    expect(LOGS).toContain(
      `only with at least ${counts} logs in it at Low, Medium or High sensitivity`,
    );
    expect(TRACES).toContain(
      `only with at least ${counts} spans in it at Low, Medium or High sensitivity`,
    );

    expect(EXCEPTION_BASELINE_MINIMUM_WEEKS).toBe(2);

    for (const markdown of [LOGS, TRACES]) {
      expect(markdown).toContain(
        "Until the monitor's services have two weeks of history, the criteria is still learning and does not fire.",
      );
      expect(markdown).toContain(
        "It is still learning: the monitor's services do not have two weeks of history yet",
      );
    }

    expect(
      readSource("Common/Server/Utils/Monitor/CountWindowBaseline.ts"),
    ).toContain("EXCEPTION_BASELINE_MINIMUM_WEEKS");

    for (const file of [
      "Common/Server/Utils/Monitor/Criteria/LogMonitorCriteria.ts",
      "Common/Server/Utils/Monitor/Criteria/TraceMonitorCriteria.ts",
    ]) {
      expect(oneLine(readSource(file))).toContain(
        "minimumCount: getExceptionAnomalySettings(",
      );
    }
  });

  it("a grouped Logs monitor's anomaly conditions never match, while a threshold does for the group that meets it", async () => {
    const grouped: LogMonitorResponse = {
      projectId: ObjectID.generate(),
      monitorId: ObjectID.generate(),
      logCount: 500,
      logQuery: {},
      groupByAttributes: ["con_name"],
      groupBreakdown: [
        {
          fingerprint: "hq-branch1",
          labels: { con_name: "HQ-Branch1" },
          logCount: 500,
        },
      ],
    };

    for (const filterType of ANOMALY_CONDITIONS) {
      const filter: CriteriaFilter = {
        checkOn: CheckOn.LogCount,
        filterType: filterType,
        value: undefined,
      };

      expect(
        await LogMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: grouped,
          criteriaFilter: filter,
        }),
      ).toBeNull();
    }

    expect(
      await LogMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
        dataToProcess: grouped,
        criteriaFilter: {
          checkOn: CheckOn.LogCount,
          filterType: FilterType.GreaterThan,
          value: 0,
        },
      }),
    ).toContain("For con_name = HQ-Branch1:");

    expect(LOGS).toContain(
      "- **Anomaly detection** (**Anomalously High**, **Anomalously Low**, **Anomalous**) is not evaluated per group - its baseline covers the whole monitor - so those filters never match on a grouped monitor.",
    );
  });
});

interface DefaultCriteriaPage {
  name: string;
  markdown: string;
  monitorType: MonitorType;
  header: Array<string>;
  // Whether the Filter cell names the filter before its condition.
  namesCheckOn: boolean;
}

const DEFAULT_CRITERIA_PAGES: Array<DefaultCriteriaPage> = [
  {
    name: "Logs",
    markdown: LOGS,
    monitorType: MonitorType.Logs,
    header: ["Criteria", "Filter", "Effect"],
    namesCheckOn: true,
  },
  {
    name: "Metrics",
    markdown: METRICS,
    monitorType: MonitorType.Metrics,
    header: ["Criteria", "Condition", "Effect"],
    namesCheckOn: false,
  },
  {
    name: "Traces",
    markdown: TRACES,
    monitorType: MonitorType.Traces,
    header: ["Criteria", "Filter", "Effect"],
    namesCheckOn: true,
  },
  {
    name: "Exceptions",
    markdown: EXCEPTIONS,
    monitorType: MonitorType.Exceptions,
    header: ["Criteria", "Filter", "Effect"],
    namesCheckOn: true,
  },
];

describe("the criteria a new monitor starts with", () => {
  it.each(DEFAULT_CRITERIA_PAGES)(
    "$name: the page's table is the pair of criteria a new monitor is given",
    (entry: DefaultCriteriaPage) => {
      const offline: MonitorCriteriaInstance =
        MonitorCriteriaInstance.getDefaultOfflineMonitorCriteriaInstance({
          monitorType: entry.monitorType,
          monitorStatusId: ObjectID.generate(),
          incidentSeverityId: ObjectID.generate(),
          alertSeverityId: ObjectID.generate(),
          monitorName: "…",
          metricOptions: { metricAliases: ["a", "b"] },
        });
      const online: MonitorCriteriaInstance | null =
        MonitorCriteriaInstance.getDefaultOnlineMonitorCriteriaInstance({
          monitorType: entry.monitorType,
          monitorStatusId: ObjectID.generate(),
          monitorName: "…",
          metricOptions: { metricAliases: ["a", "b"] },
        });

      expect(online).not.toBeNull();

      const rows: Array<Array<string>> = tableRows(
        entry.markdown,
        entry.header,
      );

      expect(rows).toHaveLength(2);

      const pairs: Array<[MonitorCriteriaInstance, Array<string>]> = [
        [offline, rows[0] as Array<string>],
        [online as MonitorCriteriaInstance, rows[1] as Array<string>],
      ];

      for (const [instance, row] of pairs) {
        const filter: CriteriaFilter = instance.data!
          .filters[0] as CriteriaFilter;

        expect(instance.data!.filters).toHaveLength(1);
        expect(row[0]).toBe(instance.data!.name);
        expect(row[1]).toBe(
          `${entry.namesCheckOn ? `**${filter.checkOn}** ` : ""}**${filter.filterType}** \`${filter.value}\``,
        );

        const declaresIncident: boolean = Boolean(
          instance.data!.createIncidents,
        );

        expect({ row: row[0], declaresIncident: declaresIncident }).toEqual({
          row: row[0],
          declaresIncident: (row[2] as string).includes("declares an incident"),
        });

        if (declaresIncident) {
          expect(instance.data!.incidents[0]?.autoResolveIncident).toBe(true);
          expect(row[2]).toBe(
            "Marks the monitor offline and declares an incident, resolved automatically",
          );
        } else {
          expect(row[2]).toBe("Marks the monitor online");
        }

        if (entry.monitorType === MonitorType.Metrics) {
          expect(filter.metricMonitorOptions).toEqual({
            metricAggregationType: EvaluateOverTimeType.AnyValue,
            metricAlias: "a",
          });
        }
      }
    },
  );

  it("Metrics: Create Monitor starts on one rule, the API on two criteria with the Any Value aggregation, and a reported 0 is not silence", () => {
    const recipe: TelemetryRuleRecipe | null = getDefaultRecipe(
      MonitorType.Metrics,
    );
    const measure: string | undefined = METRIC_AGGREGATION_CHOICES.find(
      (choice: TelemetryRuleChoice<EvaluateOverTimeType>): boolean => {
        return choice.value === recipe?.metricAggregationType;
      },
    )?.label;
    const window: string | undefined = METRIC_RULE_WINDOW_OPTIONS.find(
      (option: { value: RollingTime; label: string }): boolean => {
        return option.value === recipe?.rollingTime;
      },
    )?.label;
    const comparison: string | undefined = getComparisonChoices({
      monitorType: MonitorType.Metrics,
    }).find((choice: TelemetryRuleChoice<FilterType>): boolean => {
      return choice.value === recipe?.filterType;
    })?.label;

    expect(recipe?.action).toBe(TelemetryAlertRuleAction.Alert);
    expect(recipe?.threshold).toBeUndefined();
    expect(METRICS).toContain(
      `A Metrics monitor made in Create Monitor starts on one rule, on its first query: **${measure}** over **${window}**, **${comparison}** the **Value** you enter, and **Create an alert**.`,
    );
    expect(METRICS).toContain(
      `A new Metrics monitor created through the API or Terraform without criteria starts with two criteria on its first query, both with the **${EvaluateOverTimeType.AnyValue}** aggregation:`,
    );
    expect(METRICS).toContain(
      "The offline criteria fires on a reported value of 0, not on silence. To alert when a metric stops arriving, set its **If No Data** to **Trigger**.",
    );
  });
});

describe("the Metrics monitor", () => {
  it("offers the twenty time windows the page lists, one per rolling time a step stores", () => {
    const paragraph: string = lineStartingWith(
      METRICS,
      "The **Time window** in **When to alert** sets how far back every evaluation looks:",
    );

    expect(boldSpans(paragraph).slice(2)).toEqual(
      METRIC_RULE_WINDOW_OPTIONS.map(
        (option: { value: RollingTime; label: string }): string => {
          return option.label;
        },
      ),
    );
    expect(
      METRIC_RULE_WINDOW_OPTIONS.map(
        (option: { value: RollingTime; label: string }): RollingTime => {
          return option.value;
        },
      ),
    ).toEqual(Object.values(RollingTime));
    expect(RollingTimeUtil.getDefault()).toBe(RollingTime.Past1Minute);
    expect(MonitorStepMetricMonitorUtil.getDefault().rollingTime).toBe(
      RollingTime.Past1Minute,
    );
  });

  it("says how wide one data point is for every time range, as the aggregate query buckets the window", () => {
    const widths: Record<AggregationInterval, string> = {
      [AggregationInterval.Minute]: "minute",
      [AggregationInterval.FiveMinutes]: "5 minutes",
      [AggregationInterval.FifteenMinutes]: "15 minutes",
      [AggregationInterval.ThirtyMinutes]: "30 minutes",
      [AggregationInterval.Hour]: "hour",
      [AggregationInterval.Day]: "day",
      [AggregationInterval.Week]: "week",
      [AggregationInterval.Month]: "month",
      [AggregationInterval.Year]: "year",
      [AggregationInterval.Total]: "total",
    };
    // The rolling times in order, by the names When to alert gives them.
    const order: Array<string> = METRIC_RULE_WINDOW_OPTIONS.map(
      (option: { value: RollingTime; label: string }): string => {
        return option.label;
      },
    );
    const nameOf: (rollingTime: RollingTime) => string = (
      rollingTime: RollingTime,
    ): string => {
      return (
        METRIC_RULE_WINDOW_OPTIONS.find(
          (option: { value: RollingTime; label: string }): boolean => {
            return option.value === rollingTime;
          },
        )?.label || rollingTime
      );
    };
    const documented: Map<string, string> = new Map<string, string>();

    for (const [ranges, width] of tableRows(METRICS, [
      "Time window",
      "One data point per",
    ])) {
      for (const part of (ranges as string).split(", ")) {
        const [from, to] = part.split(" to ") as [string, string | undefined];
        const start: number = order.indexOf(from);
        const end: number = to ? order.indexOf(to) : start;

        expect({ part: part, known: start >= 0 && end >= start }).toEqual({
          part: part,
          known: true,
        });

        for (let index: number = start; index <= end; index++) {
          documented.set(order[index] as string, width as string);
        }
      }
    }

    expect([...documented.keys()].sort()).toEqual([...order].sort());

    /*
     * Every window ends at one instant, not now, so the check is the same on
     * whatever day it runs. Past 1, 3 and 7 Days and Past 180 Days each sit
     * on a bucket's edge: a day range is 24 hours a day, not calendar days,
     * or a window the clocks went back inside would be an hour longer and
     * tip into the next bucket (RollingTimeUtilLondon).
     */
    const windowEnd: Date = new Date(Date.UTC(2026, 9, 16, 12, 0, 0));

    for (const rollingTime of Object.values(RollingTime)) {
      const window: InBetween<Date> = RollingTimeUtil.convertToStartAndEndDate(
        rollingTime,
        windowEnd,
      );
      const interval: AggregationInterval =
        AggregationIntervalUtil.getAggregationIntervalForWindow({
          startDate: window.startValue,
          endDate: window.endValue,
        });

      expect({
        rollingTime: rollingTime,
        width: documented.get(nameOf(rollingTime)),
      }).toEqual({ rollingTime: rollingTime, width: widths[interval] });
    }

    /*
     * The worker pins no bucket: the window decides it - except for a
     * monitor that reads its whole window as one value (a recommended cloud
     * monitor's count, MonitorStepMetricMonitor.aggregatesWholeWindow),
     * which no form sets.
     */
    expect(TELEMETRY_JOB.split("aggregationInterval").length - 1).toBe(1);
    expect(TELEMETRY_JOB).toContain(
      "...(aggregatesWholeWindow ? { aggregationInterval: AggregationInterval.Total } : {}),",
    );
  });

  it("aggregates each bucket the ways Aggregate by lists, by Avg unless told otherwise", () => {
    const row: Array<string> = tableRows(
      sectionOf(METRICS, "### Metric queries"),
      ["Field", "What it does", "Default"],
    ).find((cells: Array<string>): boolean => {
      return plain(cells[0] as string) === "Aggregate by";
    }) as Array<string>;
    const named: Array<string> =
      (row[1] as string).match(/\b(Avg|Sum|Min|Max|Count|P\d\d)\b/g) || [];

    expect([...named].sort()).toEqual(Object.values(AggregationType).sort());
    expect(row[2]).toBe(AggregationType.Avg);
    expect(TELEMETRY_JOB).toContain(
      ".aggegationType as MetricsAggregationType) || MetricsAggregationType.Avg;",
    );
  });

  it("reduces the rule's data points the six ways the Measured as table lists, in its order, each named as the custom criteria name it", () => {
    const rows: Array<Array<string>> = tableRows(METRICS, [
      "Measured as",
      "In the custom criteria",
      "The condition is checked against…",
    ]);

    expect(
      rows.map((cells: Array<string>): EvaluateOverTimeType | undefined => {
        return METRIC_AGGREGATION_CHOICES.find(
          (choice: TelemetryRuleChoice<EvaluateOverTimeType>): boolean => {
            return choice.label === cells[0];
          },
        )?.value;
      }),
    ).toEqual(CommonCriteriaFilterUtil.getMetricAggregationTypes());
    expect(
      rows.map((cells: Array<string>): string => {
        return cells[1] as string;
      }),
    ).toEqual(CommonCriteriaFilterUtil.getMetricAggregationTypes());
    /*
     * The six a metric rule reduces its points with. Percentile and the
     * counts came with #10355, and a comparison with the previous check
     * with #10821, for a check's own window; a Metrics monitor's query reads
     * its percentiles itself, and counting is #10824.
     */
    expect(CommonCriteriaFilterUtil.getMetricAggregationTypes()).toEqual(
      Object.values(EvaluateOverTimeType).filter(
        (type: EvaluateOverTimeType): boolean => {
          return (
            type !== EvaluateOverTimeType.Percentile &&
            type !== EvaluateOverTimeType.PreviousCheck &&
            !CommonCriteriaFilterUtil.isCountedWindowType(type)
          );
        },
      ),
    );
  });

  it("works the growing-queue example out the way the evaluator does", () => {
    const minuteRows: Array<Array<string>> = tableRows(METRICS, ["Minute"]);
    const values: Array<number> = (minuteRows[0] as Array<string>)
      .slice(1)
      .map(numberOf);

    expect(values).toEqual([640, 980, 1500, 1620, 1100]);
    expect(METRICS).toContain(
      "A rule **Above** `1000` gives a different answer for each way it is **Measured as**:",
    );

    for (const [aggregation, compared, matches] of tableRows(METRICS, [
      "Measured as",
      "Compared with 1,000",
      "Matches?",
    ])) {
      const evaluationType: EvaluateOverTimeType =
        METRIC_AGGREGATION_CHOICES.find(
          (choice: TelemetryRuleChoice<EvaluateOverTimeType>): boolean => {
            return choice.label === aggregation;
          },
        )?.value as EvaluateOverTimeType;
      const reduced: Array<number> = CompareCriteria.reduceWindow({
        values: values,
        evaluationType: evaluationType,
      });
      const isMet: boolean = CompareCriteria.greaterThan({
        value: values,
        evaluationType: evaluationType,
        threshold: 1000,
      });

      expect({ aggregation: aggregation, compared: compared }).toEqual({
        aggregation: aggregation,
        compared: reduced
          .map((value: number): string => {
            return value.toLocaleString("en-US");
          })
          .join(", "),
      });
      expect({ aggregation: aggregation, matches: matches }).toEqual({
        aggregation: aggregation,
        matches: expect.stringMatching(isMet ? /^Yes/ : /^No/),
      });
    }
  });

  it("treats no data as each criteria's If No Data says, Ignore unless it is set, under More fields", () => {
    expect(Object.values(NoDataPolicy)).toEqual([
      "Ignore",
      "Treat As Zero",
      "Trigger",
    ]);
    expect(
      oneLine(
        readSource(
          "Common/Server/Utils/Monitor/Criteria/MetricMonitorCriteria.ts",
        ),
      ),
    ).toContain(
      "const policy: NoDataPolicy = input.criteriaFilter.metricMonitorOptions?.onNoDataPolicy || NoDataPolicy.Ignore;",
    );

    const form: string = oneLine(
      dashboardSource("Components/Form/Monitor/CriteriaFilter.tsx"),
    );

    expect(form).toContain("<FoldedSection title={MORE_FIELDS_SECTION_TITLE}");
    expect(form).toContain('title="If No Data"');

    // When to alert's words for the same three, folded the same way.
    const editor: string = oneLine(
      dashboardSource(
        "Components/Form/Monitor/TelemetryRule/TelemetryRuleEditor.tsx",
      ),
    );

    expect(editor).toContain(
      '{ value: NoDataPolicy.Ignore, label: translationKey("Nothing") }',
    );
    expect(editor).toContain(
      'value: NoDataPolicy.TreatAsZero, label: translationKey("Count it as zero"),',
    );
    expect(editor).toContain(
      'value: NoDataPolicy.Trigger, label: translationKey("Alert, as if it matched"),',
    );
    expect(editor).toContain("(rule.onNoDataPolicy || NoDataPolicy.Ignore)");
    expect(editor).toContain("title={MORE_FIELDS_SECTION_TITLE}");
    expect(TelemetryRuleCopy.noDataTitle).toBe("If there is no data");
    expect(METRICS).toContain(
      "the rule does what **If there is no data** says, under **More fields** in **When to alert**: **Nothing** (the default — the rule does not match), **Count it as zero**, or **Alert, as if it matched**.",
    );
  });

  /*
   * #4793: All Values waits for a series' data to cover the time range, and
   * the evaluation log quotes the evaluator's own waiting message. #4912's
   * follow-up: data that keeps arriving late (from CloudWatch, from a
   * collector whose clock runs behind) counts as far as it reaches -
   * staleness is judged by when a series' data arrived (createdAt), which
   * the worker reads when a series looks behind - and the alert or incident
   * says how late it arrives.
   */
  it("says All Values waits for the whole time range, quoting the evaluator's own message, and that data still arriving late counts as far as it reaches", () => {
    const window: MetricEvaluationWindow = {
      startMs: Date.UTC(2026, 9, 16, 12, 0, 30),
      endMs: Date.UTC(2026, 9, 16, 12, 15, 30),
      completeFromMs: null,
    };
    const message: string = MetricWindowCoverage.describeWait(
      MetricWindowCoverage.judge({
        window: window,
        // A series two minutes old: the minutes from 12:13 on.
        samples: [13, 14, 15].map((minute: number) => {
          return {
            timestamp: new Date(Date.UTC(2026, 9, 16, 12, minute, 0)),
            value: 1,
          };
        }),
      }),
    );

    expect(message).toBe(
      "Waiting for 15 minutes of data: 2 of 15 minutes so far.",
    );
    // Quoted as code, without its full stop.
    expect(METRICS).toContain(
      `the evaluation log says how far it has got: \`${message.slice(0, -1)}\`.`,
    );

    expect(METRICS).toContain(
      "- **Every value needs the whole time range.** A series meets a rule measured as **Every value (the whole window)**",
    );
    expect(
      METRIC_AGGREGATION_CHOICES.find(
        (choice: TelemetryRuleChoice<EvaluateOverTimeType>): boolean => {
          return choice.value === EvaluateOverTimeType.AllValues;
        },
      )?.label,
    ).toBe("Every value (the whole window)");
    expect(METRICS).toContain(
      "Data that keeps arriving late — from CloudWatch, or from a collector whose clock runs behind — counts as far as it reaches, and the alert or incident says how late it arrives.",
    );
    expect(METRICS).not.toContain("takes the place of now");

    const criteria: string = oneLine(
      readSource(
        "Common/Server/Utils/Monitor/Criteria/MetricMonitorCriteria.ts",
      ),
    );

    expect(criteria).toContain("MetricWindowCoverage.judge(");
    // Each series is judged with the arrivals of what the criteria compares.
    expect(criteria).toContain("arrival: getComparedArrival(series.arrivals),");
    expect(criteria).toContain(
      "arrival: getComparedArrival(metricResponse.metricResultArrivals),",
    );
    expect(criteria).toContain("arrival: input.arrival,");
    /*
     * Without arrivals - nothing looked behind - a Metrics monitor's series
     * are still measured against its own newest data point.
     */
    expect(criteria).toContain(
      "): boolean { return Boolean(monitorStep.data?.metricMonitor); }",
    );
    expect(criteria).toContain(
      "MetricMonitorCriteria.judgesFreshnessByNewestData(input.monitorStep) ? MetricWindowCoverage.getNewestDataPointMs(",
    );

    // Counts as far as it reaches: stale only once nothing has arrived.
    const windowCoverage: string = oneLine(
      readSource("Common/Server/Utils/Monitor/Criteria/WindowCoverage.ts"),
    );
    expect(windowCoverage).toContain(
      "? sinceNewestArrivalMs > allowedArrivalGapMs : staleForMs > allowedGapMs;",
    );

    // The worker reads when each series' data arrived, from createdAt.
    expect(
      oneLine(
        readSource(
          "App/FeatureSet/Workers/Jobs/TelemetryMonitor/MetricSeriesArrivals.ts",
        ),
      ),
    ).toContain("await MetricService.readSeriesArrivals({");
    expect(
      oneLine(readSource("Common/Server/Services/MetricService.ts")),
    ).toContain("toUnixTimestamp(max(createdAt)) AS __arrival_newest");

    /*
     * And the alert or incident says how late: the details block of the
     * whole monitor's root cause - the Metric Details and each of the seven
     * platforms' own blocks (XCP-ng's the seventh) - and the lines a grouped
     * monitor opens each series' alert and incident with.
     */
    const evaluator: string = oneLine(
      readSource("Common/Server/Utils/Monitor/MonitorCriteriaEvaluator.ts"),
    );
    expect(evaluator).toContain("- Data Arrives: about ");
    expect(
      evaluator.split("...MonitorCriteriaEvaluator.describeDataLag(").length -
        1,
    ).toBe(8);
    expect(evaluator).toContain(
      "return mdText`- ${r.rootCause} ${MetricWindowCoverage.describeLag(dataLagMs)}`;",
    );
    expect(MetricWindowCoverage.describeLag(11 * 60 * 1000)).toBe(
      "Its data arrives about 11 minutes late.",
    );
  });

  it("formulas take the operators the page lists, with or without a $, and queries are named a, b, c in order", () => {
    const section: string = sectionOf(METRICS, "### Formulas");

    for (const operator of ["+", "-", "*", "/", "%", "^"]) {
      expect(section).toContain(`\`${operator}\``);
      expect({
        operator: operator,
        error: MetricFormulaEvaluator.validateFormula({
          formula: `(a ${operator} b) ${operator} 2`,
          availableVariables: ["a", "b"],
        }),
      }).toEqual({ operator: operator, error: null });
    }

    expect(
      MetricFormulaEvaluator.getReferencedVariables("$a / b * 100"),
    ).toEqual(["a", "b"]);
    expect(
      MetricFormulaEvaluator.validateFormula({
        formula: "a & b",
        availableVariables: ["a", "b"],
      }),
    ).not.toBeNull();

    // Every example the section gives is a formula the evaluator accepts.
    for (const example of codeSpans(section).filter((span: string) => {
      return span.includes(" ");
    })) {
      expect({
        example: example,
        error: MetricFormulaEvaluator.validateFormula({
          formula: example,
          availableVariables: ["a", "b"],
        }),
      }).toEqual({ example: example, error: null });
    }

    expect(
      [0, 1, 2].map((index: number): string => {
        return Text.getLetterFromAByNumber(index);
      }),
    ).toEqual(["a", "b", "c"]);
    expect(dashboardSource("Components/Metrics/MetricView.tsx")).toContain(
      "const candidate: string = Text.getLetterFromAByNumber(index);",
    );
    expect(METRICS).toContain(
      "Each query and formula gets a variable — `a`, `b`, `c` and so on — in the order you add them.",
    );
  });

  /*
   * Issue #6761: the worker's formulas read a query counting what happened
   * as 0 in a bucket it has no data point in, once the bucket has been over
   * for a minute (MetricZeroFill), so a failure share reads 0% where nothing
   * failed - and a gauge, an average or a percentile leaves its bucket out.
   */
  it("says how a formula reads a count with no data point in a bucket, as the worker reads it", () => {
    expect(METRICS).toContain(
      "Formulas are worked out for each bucket from the queries' data points. A query that counts what happened, the sum or the count of a counter or a histogram, counts 0 in a bucket it has no data point in, once the bucket has been over for a minute, so a failure share reads 0% where nothing failed. A gauge, an average or a percentile with no data point is unknown, and the formula leaves that bucket out.",
    );

    // "over for a minute": the ingest queue's normal lag.
    expect(MetricZeroFill.SETTLE_MS).toBe(60 * 1000);

    const worker: string = oneLine(
      readSource(
        "App/FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor.ts",
      ),
    );

    // Every metric-backed reader evaluates its formulas with the catalog's word.
    expect(worker).toContain(
      "select: { name: true, unit: true, isMonotonic: true, aggregationTemporality: true, },",
    );
    expect(worker).toContain("zeroFill: input.zeroFill,");
    expect(
      worker.split("zeroFill: zeroFill,").length - 1,
    ).toBeGreaterThanOrEqual(
      MonitorTypeHelper.getMetricBackedMonitorTypes().length,
    );
  });
});

/*
 * #11334: Criteria & Statuses says a check's window includes its start but
 * not its end, so a record stamped where one window ends and the next
 * begins is judged once, by the later check. Every check takes its window
 * from TelemetryCheckWindow, and every read writes its end that way.
 */
describe("When telemetry monitors check: the edge between two windows", () => {
  const CRITERIA: string = readPage("en", "monitor/criteria-and-statuses");

  it("says a window includes its start but not its end, and the later check judges the record on the edge", () => {
    expect(CRITERIA).toContain(
      "no data is judged twice, and none is left out. A window includes its start but not its end, so data stamped exactly at the moment one window ends and the next begins is judged once, by the later check.",
    );

    const dueAt: Date = new Date("2026-11-27T10:01:07.000Z");
    const first: InBetween<Date> = TelemetryCheckWindow.ofSeconds(60, dueAt);
    const next: InBetween<Date> = TelemetryCheckWindow.ofSeconds(
      60,
      new Date(dueAt.getTime() + 60000),
    );

    expect(first.includesEnd).toBe(false);
    expect(next.startValue.getTime()).toBe(first.endValue.getTime());
  });

  it("every telemetry step and every rolling time builds its window there", () => {
    expect(TELEMETRY_JOB).not.toContain(
      "RollingTimeUtil.convertToStartAndEndDate(",
    );
    expect(
      TELEMETRY_JOB.split("TelemetryCheckWindow.ofRollingTime(").length - 1,
    ).toBe(MonitorTypeHelper.getMetricBackedMonitorTypes().length);

    for (const step of [
      "MonitorStepLogMonitor",
      "MonitorStepTraceMonitor",
      "MonitorStepExceptionMonitor",
      "MonitorStepProfileMonitor",
      "MonitorStepSecurityEventsMonitor",
      "MonitorStepLlmMonitor",
    ]) {
      const source: string = readSource(`Common/Types/Monitor/${step}.ts`);

      expect(source).toContain("TelemetryCheckWindow.ofSeconds(");
      expect(source).not.toContain("new InBetween(startDate, endDate)");
    }
  });
});

describe("the Exceptions monitor", () => {
  /*
   * An infrastructure entity is a property of each occurrence, not of the
   * exception group: an entity-scoped monitor counts its new and regressed
   * exceptions among the groups of the window's occurrences it counts,
   * whose fingerprints it reads first (ExceptionMonitorMeasureReader).
   */
  it("applies the infrastructure entity filter to new and regressed exceptions, through their occurrences in the window", () => {
    const reader: string = oneLine(
      readSource("Common/Server/Utils/Monitor/ExceptionMonitorMeasures.ts"),
    );

    /*
     * Over the check's own window, its end left out (#11334): the window's
     * occurrences per fingerprint, the count's own read (#12264).
     */
    expect(reader).toContain(
      "MonitorStepExceptionMonitorUtil.hasEntityFilter(data.config) ? getWindowCounts().then(",
    );
    expect(reader).toContain(
      "windowCounts = ExceptionInstanceService.countByFingerprint({ query: { ...data.countQuery, time: window },",
    );
    expect(reader).toContain(
      "return ExceptionMonitorMeasureReader.toGroupFingerprints( counts, excluded, );",
    );
    /*
     * The window is the check's own (getWindow), which an incident's or
     * alert's {{exceptions}} reads too (#12583).
     */
    expect(reader).toContain(
      "const window: InBetween<Date> = ExceptionMonitorMeasureReader.getWindow({ config: data.config, evaluateUntil: data.evaluateUntil, });",
    );
    expect(reader).toContain(
      "return TelemetryCheckWindow.ofSeconds( ExceptionMonitorMeasureReader.getWindowSeconds(data.config), data.evaluateUntil, );",
    );
    expect(reader).toContain(
      "query.fingerprint = new Includes(data.fingerprints);",
    );
    expect(
      MonitorStepExceptionMonitorUtil.hasEntityFilter({
        entityKeys: ["host:web-1"],
      }),
    ).toBe(true);

    expect(EXCEPTIONS).toContain(
      "New and regressed exceptions are matched by service, exception type, environment and message, and by the infrastructure entity filter too: an exception counts when one of its occurrences in the window came from one of the chosen entities.",
    );
    expect(EXCEPTIONS).not.toContain(
      "the infrastructure entity filter applies to the other two only",
    );
  });

  it("leaves out resolved and archived exceptions unless told to count them, and the page's table says Off", () => {
    const step: ReturnType<typeof MonitorStepExceptionMonitorUtil.getDefault> =
      MonitorStepExceptionMonitorUtil.getDefault();

    expect(step.includeResolved).toBe(false);
    expect(step.includeArchived).toBe(false);
    expect(MonitorStepExceptionMonitorUtil.fromJSON({}).includeResolved).toBe(
      false,
    );
    /*
     * The check leaves them out of its count in-process, never with a list
     * sent to ClickHouse (#12264).
     */
    const exclusion: string = oneLine(
      readSource("Common/Server/Utils/Monitor/ExceptionMonitorExclusion.ts"),
    );

    expect(exclusion).toContain(
      "const resolved: boolean = !data.config.includeResolved;",
    );
    expect(exclusion).toContain(
      "const archived: boolean = !data.config.includeArchived;",
    );
    expect(TELEMETRY_JOB).toContain(
      "const excluded: ExcludedExceptions = await ExceptionMonitorExclusion.read({ projectId: data.projectId, config: exceptionMonitorConfig, });",
    );
    expect(TELEMETRY_JOB).toContain(
      "const exceptionCount: number = ExceptionMonitorExclusion.countKept( windowCounts, excluded, );",
    );
    expect(TELEMETRY_JOB).not.toContain(
      "new IncludesNone(excludedFingerprints)",
    );

    for (const title of [
      "Include Resolved Exceptions",
      "Include Archived Exceptions",
    ]) {
      const row: Array<string> | undefined = tableRows(EXCEPTIONS, [
        "Field",
      ]).find((cells: Array<string>): boolean => {
        return boldSpans(cells[0] as string)[0] === title;
      });

      expect(row?.[2]).toBe("Off");
    }
  });

  it("un-resolves an exception when it occurs again, so it is counted again", () => {
    const upsert: string = oneLine(
      readSource("App/FeatureSet/Telemetry/Utils/Exception.ts"),
    );
    const conflict: string = upsert.slice(upsert.indexOf("DO UPDATE SET"));

    /*
     * A resolved row stays resolved only while STAYS_RESOLVED_SQL holds, so
     * an occurrence after it was resolved reopens it. Since #5416 a late copy
     * of an older occurrence does not, nor, for an exception resolved in the
     * next release, one from the release it was resolved after.
     */
    expect(conflict).toContain('"isResolved" = ${STAYS_RESOLVED_SQL},');
    expect(upsert).toContain(
      'export const STAYS_RESOLVED_SQL: string = `("TelemetryException"."isResolved" AND NOT ${REOPENS_RESOLVED_EXCEPTION_SQL})`;',
    );
    expect(upsert).toContain(
      'OR EXCLUDED."lastSeenAt" > "TelemetryException"."markedAsResolvedAt"',
    );
    // And stamps when it came back: the Regressed Exceptions a monitor alerts on.
    expect(conflict).toContain(
      '"regressedAt" = CASE WHEN "TelemetryException"."isResolved" AND NOT ${STAYS_RESOLVED_SQL} THEN now()',
    );
    expect(conflict).not.toContain('"isArchived" = false');
    expect(EXCEPTIONS).toContain(
      "When a resolved exception occurs again, it is un-resolved automatically and counted again.",
    );
  });

  it("the API example is a step the product reads back as written", () => {
    const example: JSONObject = jsonBlockOf(
      sectionOf(EXCEPTIONS, "### Environments"),
    )["exceptionMonitor"] as JSONObject;
    const keys: Array<string> = Object.keys(
      MonitorStepExceptionMonitorUtil.toJSON(
        MonitorStepExceptionMonitorUtil.getDefault(),
      ),
    );

    for (const key of Object.keys(example)) {
      expect({ key: key, known: keys.includes(key) }).toEqual({
        key: key,
        known: true,
      });
    }

    const step: ReturnType<typeof MonitorStepExceptionMonitorUtil.fromJSON> =
      MonitorStepExceptionMonitorUtil.fromJSON(example);

    expect(step.environments).toEqual(["production"]);
    expect(step.lastXSecondsOfExceptions).toBe(300);
  });

  it("counts the worked example's exceptions as the page does", () => {
    const counted: number = tableRows(EXCEPTIONS, [
      "Exceptions",
      "Environment",
      "State",
      "Counted?",
    ])
      .map((cells: Array<string>): number => {
        const yes: RegExpMatchArray | null = (cells[3] as string).match(
          /^Yes: (\d+)$/,
        );

        return yes ? Number(yes[1]) : 0;
      })
      .reduce((sum: number, count: number): number => {
        return sum + count;
      }, 0);

    const moreThan: string | undefined = getComparisonChoices({
      monitorType: MonitorType.Exceptions,
    }).find((choice: TelemetryRuleChoice<FilterType>): boolean => {
      return choice.value === FilterType.GreaterThan;
    })?.label;

    expect(EXCEPTIONS).toContain(
      `The **Exception Count** is ${counted}, so **${moreThan}** \`0\` matches`,
    );
  });
});

describe("the Profiles monitor's criteria", () => {
  it("compare a function's share or the profile count, which the page names", () => {
    expect(
      CriteriaFilterUtil.getCheckOnOptionsByMonitorType(
        MonitorType.Profiles,
      ).map((option: { value: unknown }): unknown => {
        return option.value;
      }),
    ).toEqual(
      PROFILE_CRITERIA.map((criteria: { checkOn: CheckOn }): CheckOn => {
        return criteria.checkOn;
      }).reverse(),
    );

    for (const criteria of PROFILE_CRITERIA) {
      expect(PROFILES).toContain(`**${criteria.checkOn}**`);
    }
  });

  it.each(PROFILE_CRITERIA)(
    "$checkOn: the conditions table lists exactly the conditions the form offers",
    (criteria: { checkOn: CheckOn; header: Array<string> }) => {
      const listed: Array<string> = tableRows(PROFILES, criteria.header).map(
        (cells: Array<string>): string => {
          return plain(cells[0] as string);
        },
      );

      expect([...listed].sort()).toEqual(
        [...offeredConditions(criteria.checkOn)].sort(),
      );
    },
  );

  it("a function's share is the window's time in stacks with a frame that contains the text, any case, each stack once", () => {
    const query: string = oneLine(
      readSource("Common/Server/Services/ProfileAggregationService.ts"),
    );

    /*
     * The stacks whose frames match, a sample's own or, written without
     * them, its stack's stored frames (appendFramesMatch, #12234).
     */
    expect(query).toContain("SELECT toFloat64(sumIf(value, `;");
    expect(query).toContain(
      "framesFilter: SQL`arrayExists(x -> positionCaseInsensitiveUTF8(x, ${{ type: TableColumnType.Text, value: request.frameText, }}) > 0, stacktrace)`, });",
    );
    expect(query).toContain(
      "statement.append(SQL`)) AS matchedValue, toFloat64(sum(value)) AS windowTotal,",
    );
    expect(oneLine(PROFILES)).toContain(
      "**Function Share (in %)** is the share of the window's time, from 0 to 100, that ran through the monitor's function: each stack with a frame that matches `functionName` counts once, whatever its depth, so the function's own code and everything it calls are both in it.",
    );
  });

  it("reads one unit, and judges no share when nothing was profiled", () => {
    const share: string = oneLine(
      readSource("Common/Server/Utils/Profile/ProfileMonitorShare.ts"),
    );
    const criteria: string = oneLine(
      readSource(
        "Common/Server/Utils/Monitor/Criteria/ProfileMonitorCriteria.ts",
      ),
    );

    expect(share).toContain(
      "query.profileType = new Includes( narrowProfileTypesToOneUnit(types, activity), );",
    );
    expect(criteria).toContain(
      "if (!reading || !(reading.windowSampleCount > 0)) { return null; }",
    );
    expect(PROFILES).toContain(
      "- **One unit at a time.** A share adds up samples of one unit",
    );
    expect(PROFILES).toContain(
      "a **Function Share (in %)** criteria does not match a window with nothing in it",
    );
  });

  it("Profiles' alert link: a threshold above today, an alert that resolves itself, the incident switched off", () => {
    const view: string = oneLine(dashboardSource("Utils/ProfilesView.ts"));
    const prefill: string = oneLine(
      dashboardSource("Utils/ProfileMonitorPrefill.ts"),
    );

    expect(view).toContain(
      "const above: number = share + Math.max(10, share * 0.5); const rounded: number = Math.ceil(above / 5) * 5;",
    );
    expect(PROFILES).toContain(
      "Profiles suggests 30%: half again above today's share, at least 10 points more, rounded up to a multiple of 5.",
    );
    expect(prefill).toContain(
      "checkOn: CheckOn.ProfileFunctionShare, filterType: FilterType.GreaterThan, value: data.link.threshold,",
    );
    expect(prefill).toContain(
      "checkOn: CheckOn.ProfileFunctionShare, filterType: FilterType.LessThanOrEqualTo, value: data.link.threshold,",
    );
    expect(prefill).toContain("autoResolveAlert: true,");
    expect(prefill).toContain(
      "changeMonitorStatus: Boolean(data.seeds.unhealthyMonitorStatusId), createIncidents: false, createAlerts: Boolean(alertSeverityId),",
    );
    expect(oneLine(PROFILES)).toContain(
      "**Function Share (in %)** **Greater Than** `30` raises an alert, which resolves itself, and marks the monitor degraded; **Less Than Or Equal To** `30` marks it operational. The incident is filled in but switched off: turn it on to page someone.",
    );
  });
});

describe("the Profiles monitor", () => {
  it("the configuration example is a step the product reads, and the fields table names every field it has", () => {
    const example: JSONObject = jsonBlockOf(
      sectionOf(PROFILES, "## Create a profiles monitor"),
    )["profileMonitor"] as JSONObject;
    const keys: Array<string> = Object.keys(
      MonitorStepProfileMonitorUtil.toJSON(
        MonitorStepProfileMonitorUtil.getDefault(),
      ),
    );

    for (const key of Object.keys(example)) {
      expect({ key: key, known: keys.includes(key) }).toEqual({
        key: key,
        known: true,
      });
    }

    const step: MonitorStepProfileMonitor =
      MonitorStepProfileMonitorUtil.fromJSON(example);

    expect(step.profileTypes).toEqual(["cpu"]);
    expect(step.lastXSecondsOfProfiles).toBe(300);
    expect(MonitorStepProfileMonitorUtil.getFunctionName(step)).toBe(
      "parseOrder",
    );

    expect(
      tableRows(PROFILES, ["Field"])
        .map((cells: Array<string>): string => {
          return codeSpans(cells[0] as string)[0] as string;
        })
        .sort(),
    ).toEqual([...keys].sort());
  });

  it("is created through the API with the type Profiles, or Terraform's profile_monitor attribute", () => {
    expect(PROFILES).toContain(
      `Create a monitor with the monitor type \`${MonitorType.Profiles}\``,
    );
    expect(PROFILES).toContain(
      "In Terraform, pass the configuration as the step's `profile_monitor` attribute, written with `jsonencode()`.",
    );
    expect(
      fs.readFileSync(
        path.join(
          REPO_DIR,
          "Scripts/TerraformProvider/StaticFiles/monitorsteps.go",
        ),
        "utf8",
      ),
    ).toContain('{"profile_monitor", "profileMonitor"},');
  });
});

describe("status page resources", () => {
  /*
   * The resource form (StatusPageResourceFormFields) imports React's types,
   * which App does not have, so it is read as text: the target field (a
   * monitor, or a monitor group), the display name, the description, then
   * the display options getStatusPageResourceAdvancedFields folds.
   */
  const resourceFormSource: string = dashboardSource(
    "Components/StatusPage/StatusPageResourceFormFields.ts",
  );
  const resourceFields: Array<SourceField> = sourceFields(resourceFormSource);

  const resourceField: (title: string) => SourceField = (
    title: string,
  ): SourceField => {
    const field: SourceField | undefined = resourceFields.find(
      (candidate: SourceField): boolean => {
        return candidate.title === title;
      },
    );

    expect({ title: title, inForm: field !== undefined }).toEqual({
      title: title,
      inForm: true,
    });

    return field as SourceField;
  };

  // The display options, in the order getStatusPageResourceAdvancedFields draws them.
  const displayOptions: Array<SourceField> = sourceFields(
    resourceFormSource.slice(
      resourceFormSource.indexOf(
        "export const getStatusPageResourceAdvancedFields",
      ),
      resourceFormSource.indexOf(
        "export interface StatusPageResourceFormFieldsOptions",
      ),
    ),
  );

  it("Add Monitor asks for the monitor and its display name, and folds everything else under More fields", () => {
    const form: string = oneLine(resourceFormSource);

    // The form: the target field, the display name, the description, the options.
    expect(form).toContain(
      'return [ targetField, { field: { displayName: true, }, title: "Display Name",',
    );
    expect(form).toContain(
      "...getStatusPageResourceAdvancedFields(advancedSection), ]; };",
    );
    expect(
      displayOptions.map((field: SourceField): string => {
        return field.title;
      }),
    ).toEqual([
      "Tooltip",
      "Show Current Resource Status",
      "Show Uptime %",
      "Select Uptime Precision",
      "Show Status History Chart",
    ]);

    for (const field of displayOptions) {
      expect({ title: field.title, section: field.section }).toEqual({
        title: field.title,
        section: "advancedSection",
      });
    }

    expect(resourceField("Description").section).toBe("advancedSection");
    expect(resourceField("Display Name").section).toBeNull();
    expect(resourceField("Monitor").section).toBeNull();
    expect(resourceField("Monitor").placeholder).toBe("Select Monitor");
    expect(resourceField("Monitor Group").placeholder).toBe(
      "Select Monitor Group",
    );
    expect(form).toContain(
      'const targetField: ModelField<StatusPageResource> = options.targetType === StatusPageResourceTargetType.MonitorGroup ? { field: { monitorGroup: true, }, title: "Monitor Group",',
    );

    expect(RESOURCES).toContain(
      "Choose it in **Monitor** (placeholder **Select Monitor**).",
    );
    expect(RESOURCES).toContain(
      "Click it and **Monitor** becomes **Monitor Group** (**Select Monitor Group**)",
    );
    expect(RESOURCES).toContain(
      `**${MORE_FIELDS_SECTION_TITLE}** is folded. It holds **Description**`,
    );
  });

  it("the display options table gives each option's column and the default the form and the resource start with", () => {
    // How the page's Default column words each default the form declares.
    const described: Record<string, string> = {
      true: "On",
      false: "Off",
      "UptimePrecision.ONE_DECIMAL": "One decimal",
    };
    const rows: Array<Array<string>> = tableRows(RESOURCES, [
      "Field",
      "Default",
      "What it does",
    ]);

    expect(rows).toHaveLength(displayOptions.length);
    expect(UptimePrecision.ONE_DECIMAL).toBe("99.9% (One Decimal)");

    for (const [name, defaultText] of rows) {
      const title: string = boldSpans(name as string)[0] as string;
      const column: string = codeSpans(name as string)[0] as string;
      const field: SourceField = resourceField(title);

      expect({ title: title, column: field.column }).toEqual({
        title: title,
        column: column,
      });
      expect({ title: title, default: defaultText }).toEqual({
        title: title,
        default:
          field.defaultValue === null ? "Empty" : described[field.defaultValue],
      });

      // A switch starts where the resource's own column does.
      if (field.defaultValue === "true" || field.defaultValue === "false") {
        expect({
          column: column,
          default: new StatusPageResource().getTableColumnMetadata(column)
            .defaultValue,
        }).toEqual({
          column: column,
          default: field.defaultValue === "true",
        });
      }
    }

    for (const column of ["displayName", "displayDescription"]) {
      expect(
        new StatusPageResource().getTableColumnMetadata(column),
      ).toBeTruthy();
      expect(RESOURCES).toContain(`(\`${column}\`)`);
    }
  });

  it("names the four uptime precisions as the dropdown stores them", () => {
    expect(
      codeSpans(
        lineStartingWith(RESOURCES, "**Precision is a judgment call.**"),
      ),
    ).toEqual(Object.values(UptimePrecision));
  });

  it("uptime percentages and history charts cover 1 to 90 days, 90 unless the page says otherwise", () => {
    const uptime: DisplaySectionDefinition = DISPLAY_SECTIONS.find(
      (section: DisplaySectionDefinition): boolean => {
        return section.id === "uptime-history";
      },
    ) as DisplaySectionDefinition;
    const defaultDays: unknown = new StatusPage().getTableColumnMetadata(
      "showUptimeHistoryInDays",
    ).defaultValue;

    expect(uptime.title).toBe(StatusPageDisplaySettingsCopy.uptimeTitle);
    expect(uptime.days?.column).toBe("showUptimeHistoryInDays");
    expect(uptime.days?.maxDays).toBe(MAX_UPTIME_HISTORY_DAYS);
    expect(MAX_UPTIME_HISTORY_DAYS).toBe(90);
    expect(defaultDays).toBe(90);
    expect(StatusPageDisplaySettingsCopy.daysOutOfRange).toBe(
      "Enter a whole number of days between 1 and {{max}}.",
    );
    expect(RESOURCES).toContain(
      `That is **${StatusPageDisplaySettingsCopy.uptimeTitle}** in the **${StatusPageDisplaySettingsCopy.cardTitle}** card on **Status Pages → your page → Advanced → Settings**. It accepts 1 to ${MAX_UPTIME_HISTORY_DAYS} days and defaults to ${defaultDays}.`,
    );
    expect(BRANDING).toContain(`from 1 to ${MAX_UPTIME_HISTORY_DAYS} days`);
  });

  it("a monitor is on a page once: a second resource for it is refused with the words the page quotes", () => {
    const service: string = oneLine(
      readSource("Common/Server/Services/StatusPageResourceService.ts"),
    );

    expect(service).toContain(
      'const thing: string = target.monitorId ? "monitor" : "monitor group";',
    );
    expect(service).toContain(
      "`This ${thing} is already added to this status page.",
    );
    expect(RESOURCES).toContain(
      '*"This monitor is already added to this status page"*',
    );
    expect(RESOURCES).toContain(
      ':::details "This monitor is already added to this status page"',
    );
  });

  /*
   * A resource shows one monitor or one monitor group (#6540, #6558): the
   * page quotes the server's two refusals word for word, and says what
   * pointing a resource at the other kind does.
   */
  it("a resource shows one monitor or one monitor group: the page quotes both refusals", () => {
    const service: string = oneLine(
      readSource("Common/Server/Services/StatusPageResourceService.ts"),
    );

    const both: string =
      "A status page resource shows a monitor or a monitor group, not both. Send one of them.";
    const neither: string =
      "A status page resource needs a monitor or a monitor group to show";

    expect(service).toContain(`"${both}"`);
    expect(service).toContain(
      `"${neither}, and this one has neither. Send the monitor or the monitor group it shows."`,
    );
    expect(service).toContain(
      `"${neither}, and this change leaves it with neither. Send the monitor or the monitor group it shows in the same change."`,
    );
    expect(RESOURCES).toContain(
      `A resource shows one monitor or one monitor group, never both and never neither. Pointing a resource at one clears the other, so moving a row from a monitor to a monitor group is one change. Through the API, a resource that names both is refused with *"${both}"*, and one that names neither, or a change that would leave it with neither, with *"${neither}"*.`,
    );
    expect(RESOURCES).toContain(`:::details "${neither}"`);
    expect(RESOURCES).toContain(
      "Send `monitorId` or `monitorGroupId`, one of the two.",
    );
  });

  // Edit resource opens on what the row shows, its link swapping the picker (#6559).
  it("Edit resource opens on what a row shows, and its link swaps the picker in that dialog alone", () => {
    const panel: string = oneLine(
      dashboardSource("Components/StatusPage/StatusPageResourcePanel.tsx"),
    );
    const targetSwitch: string = dashboardSource(
      "Components/StatusPage/StatusPageResourceTargetSwitch.tsx",
    );
    const list: string = readSource(
      "Common/UI/Components/StatusPage/ResourceList.tsx",
    );

    expect(panel).toContain('title="Edit resource"');
    expect(panel).toContain(
      "targetType: getStatusPageResourceTargetType(statusPageResource),",
    );
    expect(targetSwitch).toContain(
      'translator.translateText("Show a Monitor instead.")',
    );
    expect(targetSwitch).toContain(
      'translator.translateText("Show a Monitor Group instead.")',
    );
    expect(list).toContain(
      'translator.translateText("Same as the monitor group name")',
    );
    expect(RESOURCES).toContain(
      "**Edit resource**, the pencil on a row, opens on what the row shows: a monitor group's row on **Monitor Group**, with the group picked, and a monitor's row on **Monitor**.",
    );
    expect(RESOURCES).toContain(
      "the link under the dropdown reads **Show a Monitor instead.** on a group's row and **Show a Monitor Group instead.** on a monitor's. It swaps the dropdown in that dialog only, and saving points the row at what you picked instead.",
    );
    expect(RESOURCES).toContain(
      "In the list, a group's row whose display name is the group's own says **Same as the monitor group name**.",
    );
  });

  it("the old /groups address forwards to the Resources screen", () => {
    expect(dashboardSource("Utils/RouteMap.ts")).toContain(
      "[PageMap.STATUS_PAGE_VIEW_GROUPS]: `${RouteParams.ModelID}/groups`,",
    );

    const groups: string = oneLine(
      dashboardSource("Pages/StatusPages/View/Groups.tsx"),
    );

    expect(groups).toContain(
      "RouteMap[PageMap.STATUS_PAGE_VIEW_RESOURCES] as Route,",
    );
    expect(groups).toContain(
      "<Navigate to={resourcesRoute.toString()} replace={true} />",
    );
    expect(RESOURCES).toContain(
      "the old `/groups` address now opens this screen.",
    );
  });

  /*
   * Issue #6478: a resource nothing checks keeps its row, in gray, and
   * decides no status: not its group's, not the page's.
   */
  it("draws a monitor whose monitoring is off as Not monitored, deciding no status (#6478)", () => {
    const overviewWords: Record<string, unknown> = (
      JSON.parse(
        readSource("App/FeatureSet/StatusPage/src/Locales/en.json"),
      ) as Record<string, Record<string, unknown>>
    )["overview"] as Record<string, unknown>;
    const overview: string = oneLine(
      readSource("App/FeatureSet/StatusPage/src/Pages/Overview/Overview.tsx"),
    );

    expect(overviewWords["notMonitored"]).toBe("Not monitored");
    expect(overviewWords["noResourcesAreMonitored"]).toBe(
      "No Resources are monitored right now",
    );
    expect(overview).toContain('t("overview.noResourcesAreMonitored")');
    expect(NOT_MONITORED_STATUS_COLOR.toString().toLowerCase()).toBe("#6b7280");

    // A monitor whose monitoring is off, and a group whose monitors all have it off.
    expect(
      FrozenMonitorResources.getNotMonitoredResourceIds({
        statusPageResources: [
          {
            _id: "monitor-off",
            monitorId: "a",
            monitor: { disableActiveMonitoring: true },
          },
          {
            _id: "monitor-on",
            monitorId: "b",
            monitor: { disableActiveMonitoring: false },
          },
          { _id: "group-off", monitorGroupId: "c" },
          { _id: "group-mixed", monitorGroupId: "d" },
        ],
        monitorGroupResources: {
          c: [{ monitor: { disableActiveMonitoring: true } }],
          d: [
            { monitor: { disableActiveMonitoring: true } },
            { monitor: { disableActiveMonitoring: false } },
          ],
        },
      }),
    ).toEqual(["monitor-off", "group-off"]);

    /*
     * Its history bars, and a group's bars and uptime, keep the time up to
     * when monitoring was turned off and leave out the time after (#6480,
     * #6987): every SQL statement a status page's bars and uptime are read
     * with reads the mark after the LEAD. The day statements keep such a
     * row apart, in no status, so a day it fills reads Not monitored
     * (#7112); the uptime's drops it. And the rows the page reads for a
     * percentage carry the mark.
     */
    const timelineService: string = readSource(
      "Common/Server/Services/MonitorStatusTimelineService.ts",
    );
    const methodBody: (method: string) => string = (method: string): string => {
      const start: number = timelineService.indexOf(method);

      return timelineService.slice(
        start,
        // To the next method.
        timelineService.indexOf("  public async ", start + method.length),
      );
    };
    const dropsOffRows: RegExp = /AND NOT (src\.)?is_off/;
    /*
     * In no status in a monitor's day; in a group's, ranked below every
     * status - a pause's row at 0 and a row with monitoring turned off at
     * -1, so the day says which it was (#11433).
     */
    const keepsOffRowsApart: RegExp =
      /CASE WHEN src\.is_off THEN (NULL|0) ELSE |CASE\s+WHEN src\.is_off AND src\.paused_by IS NOT NULL THEN 0\s+WHEN src\.is_off THEN -1\s+ELSE /;
    const readsTheMark: string = 't."isMonitoringOff" IS TRUE AS is_off';

    /*
     * Since #8960 the statements read their rows in one place, which cuts
     * each monitor's time before its first check as well
     * (getTimelineSourceCtes): it reads the mark, and a statement that
     * reads its rows through it reads the mark with them.
     */
    expect(methodBody("public static getTimelineSourceCtes(")).toContain(
      readsTheMark,
    );

    for (const method of [
      "public async getDailyUptimeAggregate(",
      "public async getMonitorGroupDailyUptimeAggregate(",
    ]) {
      const body: string = methodBody(method);
      expect({
        method: method,
        reads:
          body.includes(readsTheMark) ||
          body.includes("Service.getTimelineSourceCtes("),
        keepsApart: keepsOffRowsApart.test(body),
        drops: dropsOffRows.test(body),
      }).toEqual({
        method: method,
        reads: true,
        keepsApart: true,
        drops: false,
      });
    }

    const mergedDowntime: string = methodBody(
      "public async getMergedDowntimeSeconds(",
    );
    expect(
      mergedDowntime.includes(readsTheMark) ||
        mergedDowntime.includes("Service.getTimelineSourceCtes("),
    ).toBe(true);
    expect(dropsOffRows.test(mergedDowntime)).toBe(true);
    expect(readSource("Common/Server/Services/StatusPageService.ts")).toContain(
      "isMonitoringOff: true,",
    );

    expect(RESOURCES).toContain(
      "- **A monitor whose monitoring is off shows Not monitored.** Nothing checks it, so the status it last had says nothing now: its row shows **Not monitored** in gray, and counts toward neither the group above it nor the overall status banner. Its history bars keep its history up to when its monitoring was turned off and leave out the time after: a day it was off reads **Not monitored**, not no data, and a day it was off for in part says for how long. A monitor group counts only its monitors whose monitoring is on, and shows **Not monitored** when it is off for all of them; its bars and uptime leave out each monitor's time with monitoring off, and a day it was off for all of them reads **Not monitored** too. When nothing on the page is monitored, the banner says so.",
    );
  });

  /*
   * Issue #8899: a monitor nothing has checked yet holds the operational
   * status every monitor is created in. Its row says Not monitored yet, in
   * gray, and decides no status - not its group's, not the page's - unless
   * something else set its status before its first check.
   */
  it("draws a monitor nothing has checked yet as Not monitored yet, deciding no status (#8899)", () => {
    const overviewWords: Record<string, unknown> = (
      JSON.parse(
        readSource("App/FeatureSet/StatusPage/src/Locales/en.json"),
      ) as Record<string, Record<string, unknown>>
    )["overview"] as Record<string, unknown>;
    const overview: string = oneLine(
      readSource("App/FeatureSet/StatusPage/src/Pages/Overview/Overview.tsx"),
    );

    expect(overviewWords["notMonitoredYet"]).toBe("Not monitored yet");
    expect(overviewWords["noResourcesAreMonitoredYet"]).toBe(
      "No Resources are monitored yet",
    );
    expect(overview).toContain('t("overview.noResourcesAreMonitoredYet")');

    const operational: string = "status-operational";
    const offline: string = "status-offline";
    const startingStatusIds: ReadonlySet<string> =
      FrozenMonitorResources.getStartingStatusIds([
        { _id: operational, isOperationalState: true, isOfflineState: false },
        { _id: offline, isOperationalState: false, isOfflineState: true },
      ]);
    const brandNew: (statusId: string) => {
      disableActiveMonitoring: boolean;
      firstMeasuredAt: null;
      monitorType: string;
      currentMonitorStatusId: string;
    } = (statusId: string) => {
      return {
        disableActiveMonitoring: false,
        firstMeasuredAt: null,
        monitorType: "Website",
        currentMonitorStatusId: statusId,
      };
    };

    const resources: Parameters<
      typeof FrozenMonitorResources.getNotMonitoredYetResourceIds
    >[0]["statusPageResources"] = [
      { _id: "monitor-new", monitorId: "a", monitor: brandNew(operational) },
      // An incident set it Offline before its first check: shown as it is.
      { _id: "monitor-set", monitorId: "b", monitor: brandNew(offline) },
      { _id: "group-new", monitorGroupId: "c" },
      { _id: "group-mixed", monitorGroupId: "d" },
    ];
    const monitorGroupResources: Parameters<
      typeof FrozenMonitorResources.getNotMonitoredYetResourceIds
    >[0]["monitorGroupResources"] = {
      c: [{ monitor: brandNew(operational) }],
      d: [
        { monitor: brandNew(operational) },
        { monitor: { disableActiveMonitoring: true } },
      ],
    };

    // Each decides no status, as a monitor nothing checks does...
    expect(
      FrozenMonitorResources.getNotMonitoredResourceIds({
        statusPageResources: resources,
        monitorGroupResources,
        startingStatusIds,
      }),
    ).toEqual(["monitor-new", "group-new", "group-mixed"]);
    // ...and the page words the ones nothing has checked yet apart.
    expect(
      FrozenMonitorResources.getNotMonitoredYetResourceIds({
        statusPageResources: resources,
        monitorGroupResources,
        startingStatusIds,
      }),
    ).toEqual(["monitor-new", "group-new"]);

    expect(RESOURCES).toContain(
      "- **A monitor nothing has checked yet shows Not monitored yet.** Every monitor starts in the operational status, so until its first check comes back, its row shows **Not monitored yet** in gray rather than that status, and counts toward neither the group above it nor the overall status banner. A monitor group leaves its monitors nothing has checked yet out of its status, and shows **Not monitored yet** when none of them has been checked. Its history bars and uptime start at the first check too: a day before it reads as no data, not as a day up, and a resource nothing has checked yet shows a dash for its uptime and is left out of the uptime of the group above it and of the overall uptime percent. A status an incident or a person set before the first check is shown, and counted in the uptime, as it is. When nothing on the page has been checked yet, the banner says so.",
    );
  });

  /*
   * Issue #8960, documented in #9032: a monitor's bars and uptime start at
   * its first check. Every statement that measures its time reads its rows
   * through the cut (getTimelineSourceCtes and getFirstCheckCutSql), of a
   * status a monitor starts in only; a resource nothing measured shows a
   * dash and is left out of its group's average and the page's.
   */
  it("starts a monitor's bars and uptime at its first check, as the page says (#8960)", () => {
    const timelineService: string = oneLine(
      readSource("Common/Server/Services/MonitorStatusTimelineService.ts"),
    );

    expect(timelineService).toContain("public static getFirstCheckCutSql(");
    expect(timelineService).toContain('ms."isOperationalState" IS TRUE');
    expect(timelineService).toContain('ms."isOfflineState" IS NOT TRUE');
    expect(timelineService).toContain(
      "COALESCE(m.\"firstMeasuredAt\", 'infinity'::timestamptz)",
    );

    const monitorOverview: string = oneLine(
      readSource(
        "App/FeatureSet/StatusPage/src/Components/Monitor/MonitorOverview.tsx",
      ),
    );

    // A reading that covers nothing is a dash, never 100%.
    expect(monitorOverview).toContain("uptimePercent === null");
    expect(monitorOverview).toContain("EMPTY_VALUE_MARK");

    expect(RESOURCES).toContain(
      "Its history bars and uptime start at the first check too: a day before it reads as no data, not as a day up, and a resource nothing has checked yet shows a dash for its uptime and is left out of the uptime of the group above it and of the overall uptime percent.",
    );
  });

  /*
   * Each docs language names it as that language's status page draws it:
   * the page's overview.notMonitoredYet.
   */
  it("names Not monitored yet as each language's status page draws it (#8899)", () => {
    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      const statusPageWords: Record<
        string,
        Record<string, unknown>
      > = JSON.parse(
        readSource(`App/FeatureSet/StatusPage/src/Locales/${language}.json`),
      ) as Record<string, Record<string, unknown>>;
      const word: string = String(
        (statusPageWords["overview"] || {})["notMonitoredYet"],
      );
      const page: string = readPage(
        language,
        "status-pages/resources-and-groups",
      );

      expect({ language, word, named: page.includes(`**${word}**`) }).toEqual({
        language,
        word,
        named: true,
      });
    }
  });

  /*
   * Issue #11433: a day a pause left out of uptime reads as paused, and why,
   * not as Not monitored. The docs name such a day as the bar's label says
   * it after the date - its status page's, which the monitor's Uptime
   * history card on the Dashboard words the same - in every language, on
   * each page that tells what paused time counts as.
   */
  it("names a paused day as each language's status page labels its bar (#11433)", () => {
    const afterTheDate: (label: string) => string = (label: string): string => {
      return label.replace(/^\{\{date\}\}\s*[:：]\s*/, "");
    };
    const boldSpans: (page: string) => Array<string> = (
      page: string,
    ): Array<string> => {
      return (page.match(/\*\*[^*]+\*\*/g) || []).map(
        (span: string): string => {
          return span.slice(2, -2);
        },
      );
    };
    const PAGES: Array<[string, Array<string>]> = [
      [
        "incidents/declaring-incidents",
        ["dayLabelPausedByIncident", "dayLabelPausedForMaintenance"],
      ],
      ["scheduled-maintenance/index", ["dayLabelPausedForMaintenance"]],
      [
        "status-pages/resources-and-groups",
        ["dayLabelPausedByIncident", "dayLabelPausedForMaintenance"],
      ],
    ];
    const DASHBOARD_KEYS: Record<string, string> = {
      dayLabelPausedByIncident: "{{date}}: paused by an incident",
      dayLabelPausedForMaintenance:
        "{{date}}: paused for scheduled maintenance",
      dayLabelPausedByIncidentAndMaintenance:
        "{{date}}: paused by an incident and scheduled maintenance",
    };

    expect(SUPPORTED_DOCS_LANGUAGE_CODES.length).toBe(17);

    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      const history: Record<string, string> = (
        JSON.parse(
          readSource(`App/FeatureSet/StatusPage/src/Locales/${language}.json`),
        ) as Record<string, Record<string, string>>
      )["uptimeHistory"] as Record<string, string>;
      const dashboard: Record<string, string> = JSON.parse(
        readSource(`App/FeatureSet/Dashboard/src/Locales/${language}.json`),
      ) as Record<string, string>;

      // The Dashboard's card labels a paused day's bar as the status page does.
      for (const key of Object.keys(DASHBOARD_KEYS)) {
        expect({
          language,
          key,
          label: dashboard[DASHBOARD_KEYS[key]!],
        }).toEqual({ language, key, label: history[key] });
      }

      // Three reasons, three labels, none of them the monitoring-off one.
      expect(
        new Set([
          history["dayLabelPausedByIncident"],
          history["dayLabelPausedForMaintenance"],
          history["dayLabelPausedByIncidentAndMaintenance"],
          history["dayLabelMonitoringOff"],
        ]).size,
      ).toBe(4);

      for (const [pageName, keys] of PAGES) {
        const spans: Array<string> = boldSpans(
          readPage(language, pageName),
        ).map((span: string): string => {
          return span.toLocaleLowerCase(language);
        });

        for (const key of keys) {
          const word: string = afterTheDate(history[key]!);

          expect(word).not.toContain("{{");
          expect({
            language,
            pageName,
            word,
            named: spans.includes(word.toLocaleLowerCase(language)),
          }).toEqual({ language, pageName, word, named: true });
        }
      }
    }
  });
});

describe("status page groups", () => {
  const resourcesView: string = dashboardSource(
    "Pages/StatusPages/View/Resources.tsx",
  );
  const groupForm: Array<SourceField> = sourceFields(
    resourcesView.slice(
      resourcesView.lastIndexOf(
        "field: {",
        resourcesView.indexOf('title: "Group Name"'),
      ) - 10,
      resourcesView.indexOf(
        "The resource form, shared by every way of creating one.",
      ),
    ),
  );

  const groupField: (title: string) => SourceField = (
    title: string,
  ): SourceField => {
    const field: SourceField | undefined = groupForm.find(
      (candidate: SourceField): boolean => {
        return candidate.title === title;
      },
    );

    expect({ title: title, inForm: field !== undefined }).toEqual({
      title: title,
      inForm: true,
    });

    return field as SourceField;
  };

  it("Create New Status Page Group asks two fields, then folds Layout and More fields", () => {
    expect(
      groupForm
        .filter((field: SourceField): boolean => {
          return field.section === null;
        })
        .map((field: SourceField): string => {
          return field.title;
        }),
    ).toEqual(["Group Name", "Parent Group"]);
    expect(groupField("Parent Group").placeholder).toBe(
      "No parent group (top level)",
    );
    expect(
      groupForm
        .filter((field: SourceField): boolean => {
          return field.section === "layoutSection";
        })
        .map((field: SourceField): string => {
          return field.title;
        }),
    ).toEqual([
      "View Mode",
      "Row Axis Label",
      "Row Axis Values",
      "Column Axis Label",
      "Column Axis Values",
    ]);
    expect(
      groupForm
        .filter((field: SourceField): boolean => {
          return field.section === "advancedSection";
        })
        .map((field: SourceField): string => {
          return field.title;
        }),
    ).toEqual([
      "Group Description",
      "Expand on Status Page by Default",
      "Show Current Group Status",
      "Status Aggregation",
      "Offline Threshold (%)",
      "Show Uptime %",
      "Select Uptime Precision",
    ]);

    const dialog: string = oneLine(resourcesView);

    expect(dialog).toContain(
      '? "Create New Status Page Group" : "Edit Status Page Group"',
    );
    expect(dialog).toContain('? "Create Status Page Group" : "Save Changes"');
    expect(RESOURCES).toContain(
      "**Create New Status Page Group** opens: two fields, then two folded sections.",
    );
    expect(RESOURCES).toContain(
      "The two fields are **Group Name** (`name`) and **Parent Group** (`parentStatusPageGroupId`).",
    );

    for (const column of ["name", "parentStatusPageGroupId"]) {
      expect(new StatusPageGroup().getTableColumnMetadata(column)).toBeTruthy();
    }
  });

  it("a group starts expanded, showing its status, without an uptime %, and listed rather than a grid", () => {
    const group: StatusPageGroup = new StatusPageGroup();

    for (const [title, column, on] of [
      ["Expand on Status Page by Default", "isExpandedByDefault", true],
      ["Show Current Group Status", "showCurrentStatus", true],
      ["Show Uptime %", "showUptimePercent", false],
    ] as Array<[string, string, boolean]>) {
      expect({ title: title, form: groupField(title).defaultValue }).toEqual({
        title: title,
        form: String(on),
      });
      expect({
        column: column,
        model: group.getTableColumnMetadata(column).defaultValue,
      }).toEqual({ column: column, model: on });
      expect(RESOURCES).toContain(
        `**${title}** (\`${column}\`) — ${on ? "on" : "off"} by default`,
      );
    }

    expect(groupField("Status Aggregation").defaultValue).toBe(
      "StatusPageGroupStatusAggregation.WorstStatus",
    );
    expect(group.getTableColumnMetadata("statusAggregation").defaultValue).toBe(
      StatusPageGroupStatusAggregation.WorstStatus,
    );
    expect(groupField("Offline Threshold (%)").defaultValue).toBe(
      "DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT",
    );
    expect(
      group.getTableColumnMetadata("offlineThresholdPercent").defaultValue,
    ).toBe(DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT);
    expect(RESOURCES).toContain(
      "**Status Aggregation** (`statusAggregation`) — **Worst status** by default",
    );
    expect(RESOURCES).toContain(
      "**Offline Threshold (%)** (`offlineThresholdPercent`)",
    );

    expect(groupField("Select Uptime Precision").defaultValue).toBe(
      "UptimePrecision.ONE_DECIMAL",
    );
    expect(Object.values(StatusPageGroupViewMode)).toEqual(["List", "Grid"]);
    expect(groupField("View Mode").defaultValue).toBe(
      "StatusPageGroupViewMode.List",
    );
    expect(group.getTableColumnMetadata("viewMode").defaultValue).toBe(
      StatusPageGroupViewMode.List,
    );
    expect(RESOURCES).toContain(
      `| **${StatusPageGroupViewMode.List}** (the default) |`,
    );
  });

  it("a grid's axes take the placeholders and buttons the page gives", () => {
    const rows: Array<Array<string>> = tableRows(RESOURCES, [
      "Field",
      "What to enter",
    ]);
    const view: string = oneLine(resourcesView);

    expect(
      rows.map((cells: Array<string>): string => {
        return plain(cells[0] as string);
      }),
    ).toEqual([
      "Row Axis Label",
      "Row Axis Values",
      "Column Axis Label",
      "Column Axis Values",
    ]);
    expect(rows[0]?.[1]).toContain(
      `placeholder \`${groupField("Row Axis Label").placeholder}\``,
    );
    expect(rows[2]?.[1]).toContain(
      `placeholder \`${groupField("Column Axis Label").placeholder}\``,
    );
    expect(view).toContain('placeholder="e.g. Auth" addButtonLabel="Add Row"');
    expect(view).toContain(
      'placeholder="e.g. US-East" addButtonLabel="Add Column"',
    );
    expect(rows[1]?.[1]).toBe(
      "The rows, added one at a time with **Add Row** (placeholder `e.g. Auth`).",
    );
    expect(rows[3]?.[1]).toBe(
      "The columns, added with **Add Column** (placeholder `e.g. US-East`).",
    );
  });
});

describe("status page monitor rules", () => {
  it("a rule starts enabled, and adds its monitors with Show Uptime % on", () => {
    const rule: StatusPageMonitorRule = new StatusPageMonitorRule();

    expect(rule.getTableColumnMetadata("isEnabled").defaultValue).toBe(true);
    expect(rule.getTableColumnMetadata("showUptimePercent").defaultValue).toBe(
      true,
    );
    // Unlike a resource added by hand.
    expect(
      new StatusPageResource().getTableColumnMetadata("showUptimePercent")
        .defaultValue,
    ).toBe(false);
    // Enabled is on the rule's edit form only: a new rule starts on.
    expect(RESOURCES).toContain(
      "A new rule is on: its **Enabled** switch is on its edit form.",
    );
    expect(RESOURCES).toContain("on a rule, **Show Uptime %** starts on.");
  });

  it("the rule form walks the steps and fields the page names", () => {
    const view: string = dashboardSource(
      "Pages/StatusPages/View/MonitorRules.tsx",
    );
    const form: string = dashboardSource(
      "Components/StatusPage/StatusPageMonitorRuleForm.ts",
    );

    // What it matches, then where the monitors go: no Basic Info step.
    for (const step of ["Match", "Group"]) {
      expect(view).toContain(`{ title: "${step}", id: "`);
      expect(RESOURCES).toContain(`On **${step}**,`);
    }
    expect(view).not.toContain('"Basic Info"');
    expect(RESOURCES).not.toContain("**Basic Info**");

    for (const title of [
      "Monitor Labels",
      "Monitor Name",
      "Monitor Description",
      "Adds Monitors To",
    ]) {
      expect(view).toContain(`title: "${title}"`);
      expect(RESOURCES).toContain(`**${title}**`);
    }

    // The group field and the button, worded in the form's copy.
    expect(form).toContain(
      'groupFieldTitle: translationKey("Add Monitors To")',
    );
    expect(view).toContain("title: StatusPageMonitorRuleCopy.groupFieldTitle,");
    expect(RESOURCES).toContain("**Add Monitors To**");
    expect(form).toContain(
      'createButton: translationKey("Create Monitor Rule")',
    );
    expect(RESOURCES).toContain("click **Create Monitor Rule**");

    // The name, made from the group until somebody types one.
    expect(form).toContain(
      'toGroup: translationKey("Add monitors to {{group}}")',
    );
    expect(RESOURCES).toContain(
      'The rule\'s **Name** is filled in from it, such as "Add monitors to Website", until you type a name of your own.',
    );
  });

  it("matches names and descriptions by a case-insensitive regular expression or a * wildcard, as the page's examples show", () => {
    expect(RulePatternMatchUtil.matches("api-checkout", "^api-.*")).toBe(true);
    expect(RulePatternMatchUtil.matches("API-Checkout", "^api-.*")).toBe(true);
    expect(RulePatternMatchUtil.matches("web-api", "^api-.*")).toBe(false);
    expect(RulePatternMatchUtil.matches("eu-checkout-api", "*checkout*")).toBe(
      true,
    );
    expect(RulePatternMatchUtil.matches("eu-payments", "*checkout*")).toBe(
      false,
    );
    expect(RulePatternMatchUtil.matches("anything at all", ".*")).toBe(true);
    expect(RESOURCES).toContain(
      "The two patterns take a case-insensitive regular expression (`^api-.*`) or a `*` wildcard (`*checkout*`); `.*` matches every monitor.",
    );
  });
});

describe("importing groups from CSV", () => {
  it("the columns table is the importer's columns, and only name is required", () => {
    expect(
      tableRows(RESOURCES, ["Column", "What it sets"]).map(
        (cells: Array<string>): string => {
          return codeSpans(cells[0] as string)[0] as string;
        },
      ),
    ).toEqual(STATUS_PAGE_GROUP_CSV_COLUMNS);

    const nameOnly: StatusPageGroupCsvParseResult =
      parseStatusPageGroupCsv("name\nAPI");
    const withoutName: StatusPageGroupCsvParseResult = parseStatusPageGroupCsv(
      "description\nThe API",
    );

    expect(nameOnly.errors).toEqual([]);
    expect(nameOnly.rows).toHaveLength(1);
    expect(withoutName.errors.length).toBeGreaterThan(0);
    expect(RESOURCES).toContain("Only `name` is required;");
  });

  it("downloads the template under the name the page gives, and reports each row as created, failed or skipped", () => {
    expect(
      dashboardSource("Components/StatusPage/ImportGroupsFromCsvModal.tsx"),
    ).toContain('filename: "status-page-groups-template.csv",');
    expect(dashboardSource("Utils/StatusPageGroupImportRunner.ts")).toContain(
      'export type StatusPageGroupImportRowStatus = "created" | "failed" | "skipped";',
    );
    expect(RESOURCES).toContain(
      "Click **Download CSV Template** to get `status-page-groups-template.csv`.",
    );
    expect(RESOURCES).toContain(
      "An **Import results** table lists every row as **Created**, **Failed** or **Skipped**",
    );
  });
});

describe("status page branding", () => {
  const statusPage: StatusPage = new StatusPage();

  it("the overall uptime % shows to 99%, 99.9%, 99.99% (the default) or 99.999%", () => {
    const precision: unknown = statusPage.getTableColumnMetadata(
      "overallUptimePercentPrecision",
    ).defaultValue;
    const labels: Array<string> = UPTIME_PRECISION_OPTIONS.map(
      (option: { label: string }): string => {
        return option.label;
      },
    );
    const defaultLabel: string | undefined = UPTIME_PRECISION_OPTIONS.find(
      (option: { value: unknown }): boolean => {
        return option.value === precision;
      },
    )?.label;

    expect(labels).toEqual(["99%", "99.9%", "99.99%", "99.999%"]);
    expect(defaultLabel).toBe("99.99%");
    expect(BRANDING).toContain(
      "**Precision** beside it picks how many decimals the percentage shows: `99%`, `99.9%`, `99.99%` (the default) or `99.999%`.",
    );
  });

  it("names the plan each feature needs: Scale for the overall uptime % and hiding Powered by, Growth for custom code", () => {
    const planOf: (column: string) => PlanType | undefined = (
      column: string,
    ): PlanType | undefined => {
      return statusPage.getColumnBillingAccessControl(column)?.update;
    };

    expect(planOf("showOverallUptimePercentOnStatusPage")).toBe(PlanType.Scale);
    // Its precision can be changed on every plan.
    expect(planOf("overallUptimePercentPrecision")).toBeUndefined();
    expect(planOf("hidePoweredByOneUptimeBranding")).toBe(PlanType.Scale);

    for (const column of [
      "headerHTML",
      "footerHTML",
      "customCSS",
      "customJavaScript",
    ]) {
      expect({ column: column, plan: planOf(column) }).toEqual({
        column: column,
        plan: PlanType.Growth,
      });
    }

    expect(BRANDING).toContain(
      `On OneUptime Cloud, turning the percentage on needs the **${PlanType.Scale}** plan; its precision can be changed on every plan.`,
    );
    expect(BRANDING).toContain(
      `On OneUptime Cloud, hiding it needs the **${PlanType.Scale}** plan.`,
    );
    expect(BRANDING).toContain(
      `On OneUptime Cloud, adding or changing any of them needs the **${PlanType.Growth}** plan.`,
    );
  });

  it("emptying custom code, or showing Powered by again, needs no plan", () => {
    for (const column of [
      "headerHTML",
      "footerHTML",
      "customCSS",
      "customJavaScript",
    ]) {
      const metadata: ReturnType<StatusPage["getTableColumnMetadata"]> =
        statusPage.getTableColumnMetadata(column);

      expect({
        column: column,
        empty: isPlanGatedColumnDefault(metadata, ""),
      }).toEqual({
        column: column,
        empty: true,
      });
      expect(isPlanGatedColumnDefault(metadata, null)).toBe(true);
      expect(isPlanGatedColumnDefault(metadata, "body { color: red; }")).toBe(
        false,
      );
    }

    const poweredBy: ReturnType<StatusPage["getTableColumnMetadata"]> =
      statusPage.getTableColumnMetadata("hidePoweredByOneUptimeBranding");

    expect(isPlanGatedColumnDefault(poweredBy, false)).toBe(true);
    expect(isPlanGatedColumnDefault(poweredBy, true)).toBe(false);
    expect(BRANDING).toContain(
      "Emptying one works on every plan, so custom code a trial added can always be removed.",
    );
  });

  it("custom code is served only on a verified custom domain", () => {
    for (const column of [
      "headerHTML",
      "footerHTML",
      "customCSS",
      "customJavaScript",
    ]) {
      expect({
        column: column,
        description: statusPage.getTableColumnMetadata(column).description,
      }).toEqual({
        column: column,
        description: expect.stringContaining("verified custom domain"),
      });
    }

    expect(BRANDING).toContain(
      "Custom HTML, CSS and JavaScript are served only on a verified custom domain.",
    );
  });

  /*
   * #4578: the line names the product; the switch is the page's own. Hiding
   * it is an Enterprise feature, so it has a card of its own under "What
   * your status page shows" (StatusPagePoweredBySettings), no longer a row
   * of that card.
   */
  it("Powered by OneUptime has a card of its own, the inverse of hidePoweredByOneUptimeBranding, on by default", () => {
    expect(
      DISPLAY_SECTIONS.map((section: DisplaySectionDefinition): string => {
        return section.id;
      }),
    ).not.toContain("powered-by");
    expect(
      DISPLAY_SECTIONS.map(
        (section: DisplaySectionDefinition): string | undefined => {
          return section.show?.column;
        },
      ),
    ).not.toContain("hidePoweredByOneUptimeBranding");
    expect(POWERED_BY_COLUMN).toBe("hidePoweredByOneUptimeBranding");
    expect(
      statusPage.getTableColumnMetadata("hidePoweredByOneUptimeBranding")
        .defaultValue,
    ).toBe(false);
    const footerSource: string = oneLine(
      readSource("App/FeatureSet/StatusPage/src/Components/Footer/Footer.tsx"),
    );

    expect(footerSource).toContain(
      "const showPoweredBy: boolean = !props.hidePoweredByOneUptimeBranding;",
    );
    expect(footerSource).toContain(
      "showPoweredBy ? getPoweredByLink() : null;",
    );
    // Folded under More settings, below the card of what the page shows.
    expect(BRANDING).toContain(
      `It has a card of its own, **${StatusPagePoweredByCopy.cardTitle}**, folded under **More settings** below the **${StatusPageDisplaySettingsCopy.cardTitle}** card on **Status Pages → your page → Advanced → Settings** (\`{id}/settings\`): **${StatusPagePoweredByCopy.switchTitle}**, on by default.`,
    );
    expect(BRANDING).toContain(
      "Self-hosted, hiding it is part of the Enterprise Edition: on the Community Edition, every status page shows the line.",
    );
    expect(BRANDING).not.toContain("It is the last switch of the");
  });

  it("search engines may index a new status page, and a page kept out is served noindex, nofollow", () => {
    expect(
      statusPage.getTableColumnMetadata("enableSearchEngineIndexing")
        .defaultValue,
    ).toBe(true);

    const header: string = readSource(
      "Common/Server/Utils/StatusPageSearchEngineIndexing.ts",
    );

    expect(header).toContain("X-Robots-Tag");
    expect(header).toContain("noindex, nofollow");
    expect(BRANDING).toContain(
      `One switch, **${StatusPageBrandingCopy.searchEngineIndexingSwitchTitle}**, decides whether Google, Bing and other search engines may list the page. It is on by default.`,
    );
    expect(BRANDING).toContain(
      "Switch it off and the page is served with `noindex, nofollow` (a robots meta tag and an `X-Robots-Tag` header)",
    );
  });

  it("a new status page's bars start green", () => {
    expect(
      oneLine(readSource("Common/Server/Services/StatusPageService.ts")),
    ).toContain(
      "if (!createBy.data.defaultBarColor) { createBy.data.defaultBarColor = Green;",
    );
    expect(isDefaultBarColorChosen(Green)).toBe(false);
    expect(BRANDING).toContain("Every new status page starts with green.");
  });

  it("every placeholder the page quotes is one the Dashboard draws", () => {
    const sources: Record<string, string> = {
      // The page and its copy module, which holds the page title's example.
      branding:
        dashboardSource("Pages/StatusPages/View/Branding.tsx") +
        dashboardSource("Components/StatusPage/StatusPageBrandingCopy.ts"),
      customCode: dashboardSource("Pages/StatusPages/View/CustomHtmlCss.tsx"),
      domains:
        dashboardSource("Components/CustomDomain/CustomDomainCopy.ts") +
        dashboardSource("Components/CustomDomain/CustomDomainsTable.tsx") +
        dashboardSource("Components/CustomDomain/AddCustomDomainModal.tsx"),
    };

    for (const [where, placeholders] of [
      [
        "branding",
        [
          "Upload logo",
          "Logo of My Company",
          "Upload cover image",
          "e.g., Acme Status",
          "https://link.com",
          "Acme, Inc.",
          "All languages",
          "When Uptime Percent >=",
          "Then, Bar Color is",
        ],
      ],
      [
        "customCode",
        [
          "Insert Custom HTML here.",
          "Insert Custom CSS here.",
          "Insert Custom JavaScript here.",
        ],
      ],
      // Add Custom Domain asks for the address: one field.
      ["domains", ["status.example.com"]],
    ] as Array<[string, Array<string>]>) {
      for (const placeholder of placeholders) {
        expect({
          placeholder: placeholder,
          drawn: (sources[where] as string).includes(placeholder),
          quoted: BRANDING.includes(`\`${placeholder}\``),
        }).toEqual({ placeholder: placeholder, drawn: true, quoted: true });
      }
    }
  });
});

describe("custom domain timings", () => {
  it("unverified domains are checked every 15 minutes in their first hour, as the page says", () => {
    expect(EVERY_FIFTEEN_MINUTE).toBe("*/15 * * * *");
    expect(
      oneLine(
        readSource(
          "App/FeatureSet/Workers/Jobs/StatusPageCerts/StatusPageCerts.ts",
        ),
      ),
    ).toContain(
      '"StatusPageCerts:VerifyCnameWhoseCnameisNotVerified", { schedule: IsDevelopment ? EVERY_FIFTEEN_MINUTE : EVERY_FIFTEEN_MINUTE,',
    );
    // After the first hour, less often (CustomDomainCheckScheduleDocs, #12687).
    expect(BRANDING).toContain(
      "OneUptime checks the CNAME record of every unverified domain and verifies yours as soon as it is live, whether or not you come back: every 15 minutes for the first hour after the domain is added,",
    );
  });

  it("Check now orders a domain's certificate at most once every 15 minutes", () => {
    expect(
      readSource("Common/Server/Utils/Greenlock/CertificateOrder.ts"),
    ).toContain(
      "public static readonly ON_DEMAND_ORDER_WINDOW_IN_MINUTES: number = 15;",
    );
    expect(BRANDING).toContain(
      "It orders at most once per domain every 15 minutes;",
    );
  });

  it("a domain can be reissued once every 24 hours", () => {
    expect(CertificateReissueUtil.COOLDOWN_IN_HOURS).toBe(24);
    expect(BRANDING).toContain(
      `A domain can be reissued only once every ${CertificateReissueUtil.COOLDOWN_IN_HOURS} hours.`,
    );
  });
});

/*
 * #4578 gave an installation its own product name and logos, behind a
 * licence. These pages document what every installation has; the licence
 * and what it unlocks are not described here in any language.
 */
describe("what these pages never describe", () => {
  const PAGES: Array<string> = [
    "monitor/logs-monitor",
    "monitor/metrics-monitor",
    "monitor/traces-monitor",
    "monitor/exceptions-monitor",
    "monitor/profiles-monitor",
    "status-pages/resources-and-groups",
    "status-pages/branding-and-domains",
  ];

  it.each(
    SUPPORTED_DOCS_LANGUAGE_CODES.flatMap((language: string) => {
      return PAGES.map((page: string): { language: string; page: string } => {
        return { language: language, page: page };
      });
    }),
  )(
    "$language $page names no licence and no white label",
    (entry: { language: string; page: string }) => {
      expect(hasPage(entry.language, entry.page)).toBe(true);

      const markdown: string = readPage(entry.language, entry.page);

      expect(markdown).not.toMatch(/white[\s_-]?label/i);
      expect(markdown).not.toMatch(/licen[cs]e/i);
    },
  );
});
