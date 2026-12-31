import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useEffect,
  useMemo,
  useState,
} from "react";
import Service from "Common/Models/DatabaseModels/Service";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import ProjectUtil from "Common/UI/Utils/Project";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import StartAndEndDate, {
  StartAndEndDateType,
} from "Common/UI/Components/Date/StartAndEndDate";
import { getLlmProviderTitle } from "Common/Types/Telemetry/LlmProviders";
import {
  LlmUsageDimension,
  LlmUsageGroup,
  LlmUsageResponse,
  LlmUsageService,
  LlmUsageSource,
  isLlmUsageHiddenGroup,
} from "Common/Types/Telemetry/LlmUsageApi";
import TelemetryServiceUtil from "Common/UI/Utils/TelemetryService";
import { fetchLlmUsage } from "./LlmObservabilityReads";
import ServiceElement from "../Service/ServiceElement";
import LlmUsageTotalsTiles, {
  EMPTY_LLM_USAGE_TOTALS,
  LlmUsageTotals,
  getLlmUsageTotals,
} from "./LlmUsageTotals";
import {
  LLM_USAGE_SOURCE_WORDS,
  getLlmUsageRowSource,
  isFromUsageMetrics,
} from "./LlmUsageSourceCopy";
import {
  formatLlmCost,
  formatLlmCount,
} from "../LlmConversations/LlmConversationFormat";
import LlmHiddenByScrubRule, {
  LLM_HIDDEN_BY_A_SCRUB_RULE,
} from "../LlmConversations/LlmHiddenByScrubRule";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import {
  composedValue,
  formatList,
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import { ENTITY_DROPDOWN_NOT_FOUND_LABEL } from "Common/UI/Components/EntityDropdown/EntityDropdownNotFound";
import {
  TelemetryServicesOnPage,
  useTelemetryServicesOnPage,
} from "../Telemetry/TelemetryServicesOnPage";
import { formatReaderFigure } from "Common/Types/DateLanguage";

const DEFAULT_WINDOW_DAYS: number = 7;

/*
 * How many groups the leaderboard shows. A manager reads a ranking, not a
 * directory: past a couple of dozen rows the page stops answering "who are the
 * biggest users" and starts being a data dump.
 */
const TOP_K_GROUPS: number = 25;

/*
 * How many services the "counted from usage metrics" line names before it
 * says how many more there are.
 */
const NAMED_METRIC_SERVICES: number = 3;

const UNATTRIBUTED_LABEL: string = translationKey("Unattributed");

const ATTRIBUTION_DOCS_URL: string = "/docs/telemetry/ai-coding-assistants";

/*
 * What the Unattributed row is, in the words of the dimension on screen:
 * usage that doesn't say who made it, which team, which model or which
 * provider - a coding assistant's usage metrics name no provider, so they
 * are the Provider table's Unattributed row. Said only when the table has
 * that row: a project whose usage is all named needs no footnote. A
 * service is always named (telemetry that names none is the Unknown
 * Service), so that table has none.
 */
const UNATTRIBUTED_NOTES: Partial<Record<LlmUsageDimension, string>> = {
  [LlmUsageDimension.Employee]: translationKey(
    "{{unattributed}} is usage that doesn't say who made it, for example sent without {{userEmail}}.",
  ),
  [LlmUsageDimension.Team]: translationKey(
    "{{unattributed}} is usage that doesn't say which team, for example sent without {{teamId}}.",
  ),
  [LlmUsageDimension.Model]: translationKey(
    "{{unattributed}} is usage that doesn't say which model.",
  ),
  [LlmUsageDimension.Provider]: translationKey(
    "{{unattributed}} is usage that doesn't say which provider, such as a coding assistant's usage metrics.",
  ),
};

/*
 * The usage whose person or team a scrub rule hid (#10435): one row, in
 * place of a "[REDACTED]" person who was everybody, and what it is, in the
 * words of the dimension on screen. Said only when the table has that row.
 * Named as Conversations and Calls name a person or a team a rule hid
 * (LlmHiddenByScrubRule, #10631).
 */
const HIDDEN_LABEL: string = LLM_HIDDEN_BY_A_SCRUB_RULE;

const HIDDEN_NOTES: Partial<Record<LlmUsageDimension, string>> = {
  [LlmUsageDimension.Employee]: translationKey(
    "{{hidden}} is usage whose person a scrub rule hid, so it isn't counted as anyone's.",
  ),
  [LlmUsageDimension.Team]: translationKey(
    "{{hidden}} is usage whose team a scrub rule hid, so it isn't counted as any team's.",
  ),
};

// Who and which team: what the attribution guide helps set.
const DIMENSIONS_WITH_ATTRIBUTION_GUIDE: Array<LlmUsageDimension> = [
  LlmUsageDimension.Employee,
  LlmUsageDimension.Team,
];

export type LlmUsageDimensionKey =
  | LlmUsageDimension.Employee
  | LlmUsageDimension.Team
  | LlmUsageDimension.Model
  | LlmUsageDimension.Provider
  | LlmUsageDimension.Service;

interface LlmUsageDimensionOption {
  key: LlmUsageDimensionKey;
  label: string;
  columnTitle: string;
}

/*
 * Every dimension reads one /telemetry/llm/usage read: the AI calls grouped
 * on their columns (the person's email, else their id; the team; the
 * requested model; the provider; the service) and the usage metrics on the
 * attribute keys that say the same (LlmMetricUsageUtil.getGroupKeys), each
 * service counted from the signal it sends. So every dimension adds up to
 * the same totals as the tiles above it.
 */
const DIMENSIONS: Array<LlmUsageDimensionOption> = [
  {
    key: LlmUsageDimension.Employee,
    label: "Employee",
    columnTitle: translationKey("Employee"),
  },
  {
    key: LlmUsageDimension.Team,
    label: "Team",
    columnTitle: translationKey("Team / cost centre"),
  },
  {
    key: LlmUsageDimension.Model,
    label: "Model",
    columnTitle: translationKey("Model"),
  },
  {
    key: LlmUsageDimension.Provider,
    label: "Provider",
    columnTitle: translationKey("Provider"),
  },
  {
    key: LlmUsageDimension.Service,
    label: "Application / Service",
    columnTitle: translationKey("Application / Service"),
  },
];

interface LlmUsageState {
  rows: Array<LlmUsageGroup>;
  // Denominator for the share column: the totals, over ALL groups.
  totalCost: number;
  totalGroups: number;
  // The services whose tokens or cost were counted from their usage metrics.
  metricServiceIds: Array<string>;
  // The caller may not read metrics: the figures are the AI calls' alone.
  metricsLeftOut: boolean;
  /*
   * The read's totals, for the tiles above the table (#12276), and the
   * range they are of: a switch to another dimension reads the same
   * totals again, so the tiles keep the range's while it does.
   */
  totals: LlmUsageTotals;
  totalsRangeKey: string;
  isLoading: boolean;
  hasError: boolean;
}

const EMPTY_STATE: LlmUsageState = {
  rows: [],
  totalCost: 0,
  totalGroups: 0,
  metricServiceIds: [],
  metricsLeftOut: false,
  totals: EMPTY_LLM_USAGE_TOTALS,
  totalsRangeKey: "",
  isLoading: true,
  hasError: false,
};

// What a range's totals are kept by.
function getRangeKey(range: InBetween<Date>): string {
  return `${range.startValue.getTime()}-${range.endValue.getTime()}`;
}

function getDimension(key: LlmUsageDimensionKey): LlmUsageDimensionOption {
  return (
    DIMENSIONS.find((dimension: LlmUsageDimensionOption): boolean => {
      return dimension.key === key;
    }) || DIMENSIONS[0]!
  );
}

// The read's answer, as the table and the tiles above it draw it.
export function toLlmUsageState(
  usage: LlmUsageResponse,
  range: InBetween<Date>,
): LlmUsageState {
  return {
    rows: usage.groups.slice(0, TOP_K_GROUPS),
    totalCost: usage.totals.costUsd,
    totalGroups: usage.groups.length,
    metricServiceIds: usage.services
      .filter((service: LlmUsageService): boolean => {
        return (
          isFromUsageMetrics(service.tokenSource) ||
          isFromUsageMetrics(service.costSource)
        );
      })
      .map((service: LlmUsageService): string => {
        return service.serviceId;
      }),
    metricsLeftOut: usage.metricsLeftOut,
    totals: getLlmUsageTotals(usage),
    totalsRangeKey: getRangeKey(range),
    isLoading: false,
    hasError: false,
  };
}

const LlmUsageBreakdown: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [dimensionKey, setDimensionKey] = useState<LlmUsageDimensionKey>(
    LlmUsageDimension.Employee,
  );

  const [usage, setUsage] = useState<LlmUsageState>(EMPTY_STATE);

  /*
   * The services the page names - the Service dimension's rows, and the
   * services counted from their usage metrics - read by their ids as each
   * table lands (TelemetryServicesOnPage): never the project's first 10,000
   * by name, past which a service's row read as its bare id (#10921).
   */
  const servicesOnPage: TelemetryServicesOnPage = useTelemetryServicesOnPage();

  const [range, setRange] = useState<InBetween<Date>>(() => {
    return new InBetween<Date>(
      OneUptimeDate.getSomeDaysAgo(DEFAULT_WINDOW_DAYS),
      OneUptimeDate.getCurrentDate(),
    );
  });

  const dimension: LlmUsageDimensionOption = useMemo(() => {
    return getDimension(dimensionKey);
  }, [dimensionKey]);

  /*
   * The table's columns as wide as a person makes them (Common's
   * Table/ColumnResize), after each row's number: what the rows are, then
   * their counts, which are never cut.
   */
  const resizableColumns: ResizableColumns = useResizableColumns({
    tableKey: "llm-usage-breakdown-table",
    columns: [
      { id: "group", cellNumber: 2 },
      { id: "calls", cellNumber: 3 },
      { id: "inputTokens", cellNumber: 4 },
      { id: "outputTokens", cellNumber: 5 },
      { id: "totalTokens", cellNumber: 6 },
      { id: "cost", cellNumber: 7 },
      { id: "share", cellNumber: 8 },
    ],
  });

  useEffect(() => {
    let cancelled: boolean = false;
    const rangeKey: string = getRangeKey(range);

    /*
     * The range's totals stay on the tiles while another dimension of it
     * is read: they are the same totals, read again.
     */
    const keptTotals: (previous: LlmUsageState) => Partial<LlmUsageState> = (
      previous: LlmUsageState,
    ): Partial<LlmUsageState> => {
      return previous.totalsRangeKey === rangeKey &&
        previous.totals.figures !== null
        ? { totals: previous.totals, totalsRangeKey: rangeKey }
        : {};
    };

    setUsage((previous: LlmUsageState): LlmUsageState => {
      return { ...EMPTY_STATE, isLoading: true, ...keptTotals(previous) };
    });

    const load: () => Promise<void> = async (): Promise<void> => {
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

      if (!projectId) {
        if (!cancelled) {
          setUsage({ ...EMPTY_STATE, isLoading: false });
        }
        return;
      }

      /*
       * One read for the whole table: each group's calls, tokens and cost,
       * every group (the share column's denominator is the totals, so the
       * percentages never lie), ranked by cost on the server.
       */
      let read: LlmUsageResponse | null = null;

      try {
        read = await fetchLlmUsage({
          range: range,
          dimension: dimension.key,
        });
      } catch {
        read = null;
      }

      if (cancelled) {
        return;
      }

      /*
       * A failed read is the error state INSTEAD of the table: a table of
       * zeros would claim, in the one column the page exists to report,
       * that nobody spent anything. The tiles say they could not be loaded
       * too, unless they hold the range's totals already.
       */
      if (read) {
        setUsage(toLlmUsageState(read, range));
        return;
      }

      setUsage((previous: LlmUsageState): LlmUsageState => {
        return {
          ...EMPTY_STATE,
          isLoading: false,
          hasError: true,
          totals: getLlmUsageTotals(null),
          totalsRangeKey: rangeKey,
          ...keptTotals(previous),
        };
      });
    };

    void load();

    return () => {
      cancelled = true;
    };
  }, [range, dimension]);

  /*
   * The services the table on screen names, read by their ids: the rows of
   * the Service dimension, and the few services named as counted from their
   * usage metrics. A manager-facing leaderboard tells nobody anything with
   * a raw id.
   */
  const serviceIdsOnPage: Array<string> = useMemo(() => {
    return [
      ...(dimension.key === LlmUsageDimension.Service
        ? usage.rows.map((row: LlmUsageGroup): string => {
            return row.key || "";
          })
        : []),
      ...usage.metricServiceIds.slice(0, NAMED_METRIC_SERVICES),
    ];
  }, [usage, dimension.key]);

  useEffect(() => {
    void servicesOnPage.readServicesOf(serviceIdsOnPage);
  }, [serviceIdsOnPage]);

  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  /*
   * Whether a service the page names is gone: read by its id, and no
   * service answered. A read that failed says nothing of it.
   */
  const isServiceGone: (serviceId: string) => boolean = (
    serviceId: string,
  ): boolean => {
    return (
      ObjectID.isValidUUID(serviceId) &&
      !servicesOnPage.error &&
      !servicesOnPage.isReading(serviceId) &&
      !servicesOnPage.getService(serviceId)
    );
  };

  // A service id as the reader knows it: its name, else the id itself.
  const getServiceName: (serviceId: string, sentence: Translator) => string = (
    serviceId: string,
    sentence: Translator,
  ): string => {
    if (TelemetryServiceUtil.isUnknownServiceId(serviceId, projectId)) {
      return (
        TelemetryServiceUtil.getUnknownService(projectId!, sentence).name || ""
      );
    }

    const telemetryService: Service | undefined =
      servicesOnPage.getService(serviceId);

    if (!telemetryService && isServiceGone(serviceId)) {
      return (
        sentence.translateText(ENTITY_DROPDOWN_NOT_FOUND_LABEL) ||
        ENTITY_DROPDOWN_NOT_FOUND_LABEL
      );
    }

    return (
      TelemetryServiceUtil.getServiceDisplayName(
        telemetryService?.name,
        sentence,
      ) || serviceId
    );
  };

  type RenderDimensionValueFunction = (row: LlmUsageGroup) => ReactElement;

  const renderDimensionValue: RenderDimensionValueFunction = (
    row: LlmUsageGroup,
  ): ReactElement => {
    if (!row.key) {
      /*
       * Never silently dropped. An unattributed row is a real bucket of
       * spend; hiding it would make this page's totals disagree with the
       * conversation tiles and the budgets, and quietly understate the bill.
       */
      return (
        <span
          className="rounded bg-amber-50 px-2 py-0.5 text-xs font-medium text-amber-700"
          data-testid="llm-usage-unattributed"
        >
          {translator.translateText(UNATTRIBUTED_LABEL)}
        </span>
      );
    }

    /*
     * Spend a scrub rule hid the person or team of: one row, never a
     * person called "[REDACTED]" (#10435).
     */
    if (HIDDEN_NOTES[dimension.key] && isLlmUsageHiddenGroup(row.key)) {
      return <LlmHiddenByScrubRule dataTestId="llm-usage-hidden" />;
    }

    if (dimension.key === LlmUsageDimension.Service) {
      // Telemetry that named no service: the project's "Unknown Service".
      if (
        projectId &&
        TelemetryServiceUtil.isUnknownServiceId(row.key, projectId)
      ) {
        return (
          <ServiceElement
            service={TelemetryServiceUtil.getUnknownService(
              projectId,
              translator,
            )}
          />
        );
      }

      const telemetryService: Service | undefined = servicesOnPage.getService(
        row.key,
      );

      if (telemetryService) {
        return <ServiceElement service={telemetryService} />;
      }

      // Its service's name is on its way: never a bare id meanwhile.
      if (servicesOnPage.isReading(row.key)) {
        return <InlineValueSkeleton widthClassName="w-24" />;
      }

      // Read by its id, and no service answered: deleted since.
      if (isServiceGone(row.key)) {
        return (
          <span
            className="text-sm italic text-gray-500"
            title={row.key}
            data-testid="llm-usage-service-not-found"
          >
            {translator.translateText(ENTITY_DROPDOWN_NOT_FOUND_LABEL)}
          </span>
        );
      }

      // The read failed: the id, which still says which service it was.
      return <span className="font-mono text-xs text-gray-500">{row.key}</span>;
    }

    if (dimension.key === LlmUsageDimension.Provider) {
      // "Azure OpenAI", not "azure.ai.openai".
      return (
        <span className="text-sm text-gray-900">
          {getLlmProviderTitle(row.key) || row.key}
        </span>
      );
    }

    return <span className="text-sm text-gray-900">{row.key}</span>;
  };

  /*
   * Where a row's figures came from, under its name, when not from AI calls
   * alone: a coding tool's usage metrics have no rows in the Calls list,
   * and an unlabelled figure would read as a contradiction of it.
   */
  const renderRowSource: (row: LlmUsageGroup) => ReactElement | null = (
    row: LlmUsageGroup,
  ): ReactElement | null => {
    const source: LlmUsageSource = getLlmUsageRowSource(row);

    if (!isFromUsageMetrics(source)) {
      return null;
    }

    return (
      <div
        className="mt-0.5 text-xs text-gray-500"
        data-testid="llm-usage-row-source"
      >
        {translator.translateText(LLM_USAGE_SOURCE_WORDS[source])}
      </div>
    );
  };

  // A metrics-only row counted no call: "—", never a 0 that claims none were made.
  const isMetricsOnly: (row: LlmUsageGroup) => boolean = (
    row: LlmUsageGroup,
  ): boolean => {
    return (
      row.calls === 0 && getLlmUsageRowSource(row) === LlmUsageSource.Metrics
    );
  };

  /*
   * A figure nothing counted, in one quiet way everywhere in the table:
   * a dash, lighter than the figures around it.
   */
  const notCounted: ReactElement = (
    <span data-testid="llm-usage-not-counted">
      <TableEmptyValue />
    </span>
  );

  /*
   * A cost nothing reported - calls whose model has no price, or a tool
   * whose metrics count tokens only - is "—", never a $0 that claims the
   * usage was free.
   */
  const renderCost: (row: LlmUsageGroup) => ReactNode = (
    row: LlmUsageGroup,
  ): ReactNode => {
    return row.costSource === LlmUsageSource.None
      ? notCounted
      : formatLlmCost(row.costUsd);
  };

  const renderCount: (value: number, unknown: boolean) => ReactNode = (
    value: number,
    unknown: boolean,
  ): ReactNode => {
    return unknown ? notCounted : formatLlmCount(value);
  };

  type RenderShareFunction = (row: LlmUsageGroup) => ReactElement;

  const renderShare: RenderShareFunction = (
    row: LlmUsageGroup,
  ): ReactElement => {
    // Nothing to share out, or no cost of the row's own: no share to draw.
    if (usage.totalCost <= 0 || row.costSource === LlmUsageSource.None) {
      return notCounted;
    }

    const share: number = (row.costUsd / usage.totalCost) * 100;

    return (
      <div className="flex items-center gap-2">
        <div className="h-1.5 w-24 rounded-full bg-gray-100">
          <div
            className="h-1.5 rounded-full bg-violet-500"
            style={{
              width: `${Math.min(100, Math.max(0, share)).toFixed(1)}%`,
            }}
          />
        </div>
        <span className="w-12 text-right text-xs text-gray-600">
          {formatReaderFigure(share, { decimals: 1, isPercent: true })}
        </span>
      </div>
    );
  };

  /*
   * The services counted from their usage metrics, named: the first few,
   * then how many more ("+2"), in the sentence's language. Not over the
   * services' own table, where each row already says it under its name.
   */
  const metricServices: ReactElement | null =
    !usage.isLoading &&
    !usage.hasError &&
    usage.metricServiceIds.length > 0 &&
    dimension.key !== LlmUsageDimension.Service ? (
      <div
        className="text-sm text-gray-500"
        data-testid="llm-usage-metric-services"
      >
        {translator.translateTemplate(
          "Services counted from usage metrics: {{services}}",
          {
            services: composedValue((sentence: Translator): string => {
              const names: Array<string> = usage.metricServiceIds
                .slice(0, NAMED_METRIC_SERVICES)
                .map((serviceId: string): string => {
                  return getServiceName(serviceId, sentence);
                });
              const more: number =
                usage.metricServiceIds.length - NAMED_METRIC_SERVICES;

              if (more > 0) {
                names.push(`+${sentence.formatNumber(more)}`);
              }

              return formatList(names, sentence);
            }),
          },
        )}
      </div>
    ) : null;

  // The footnote on the Unattributed row, when the table on screen has one.
  const unattributedNote: string | undefined =
    !usage.isLoading &&
    !usage.hasError &&
    usage.rows.some((row: LlmUsageGroup): boolean => {
      return !row.key;
    })
      ? UNATTRIBUTED_NOTES[dimension.key]
      : undefined;

  // The footnote on the hidden row, when the table on screen has one (#10435).
  const hiddenNote: string | undefined =
    !usage.isLoading &&
    !usage.hasError &&
    usage.rows.some((row: LlmUsageGroup): boolean => {
      return isLlmUsageHiddenGroup(row.key);
    })
      ? HIDDEN_NOTES[dimension.key]
      : undefined;

  /*
   * The footnote's slots: the row's name, set in its weight, and the
   * attribute it names - only the slots its sentence has, since a sentence
   * drawn without one of its slots falls back to English.
   */
  const getUnattributedNoteSlots: (
    template: string,
  ) => Record<string, ReactElement> = (
    template: string,
  ): Record<string, ReactElement> => {
    const slots: Record<string, ReactElement> = {
      unattributed: (
        <span className="font-medium text-gray-700">
          {translator.translateText(UNATTRIBUTED_LABEL)}
        </span>
      ),
    };

    if (template.includes("{{userEmail}}")) {
      slots["userEmail"] = <code>user.email</code>;
    }

    if (template.includes("{{teamId}}")) {
      slots["teamId"] = <code>team.id</code>;
    }

    return slots;
  };

  return (
    <div className="space-y-5">
      <div className="rounded-lg border border-violet-100 bg-violet-50/40 p-4">
        <div className="flex items-start gap-3">
          <Icon
            icon={IconProp.UserGroup}
            className="mt-0.5 h-5 w-5 text-violet-500"
          />
          <div>
            <div className="text-sm font-semibold text-gray-900">
              {translator.translateText("Who is spending what")}
            </div>
            <div className="mt-0.5 text-sm text-gray-600">
              {translator.translateText(
                "LLM spend and token usage for the selected time range, ranked by cost. Switch the dimension to see it broken down by employee, team, model, provider, or the application that made the call.",
              )}
            </div>
          </div>
        </div>
      </div>

      <div className="flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between">
        <div
          className="flex flex-wrap gap-2"
          role="group"
          aria-label={translator.translateText("Usage dimension")}
        >
          {DIMENSIONS.map((option: LlmUsageDimensionOption): ReactElement => {
            const isActive: boolean = option.key === dimension.key;

            return (
              <button
                key={option.key}
                type="button"
                aria-pressed={isActive}
                onClick={() => {
                  setDimensionKey(option.key);
                }}
                className={
                  isActive
                    ? "rounded-full border border-violet-200 bg-violet-50 px-3 py-1 text-sm font-medium text-violet-700"
                    : "rounded-full border border-gray-200 bg-white px-3 py-1 text-sm text-gray-600 hover:bg-gray-50"
                }
              >
                {translator.translateText(option.label)}
              </button>
            );
          })}
        </div>

        <StartAndEndDate
          type={StartAndEndDateType.DateTime}
          value={range}
          onValueChanged={(value: InBetween<Date> | null) => {
            if (value) {
              setRange(value);
            }
          }}
        />
      </div>

      {/*
       * The range's totals: what a coding-assistant fleet, which has no
       * conversations, reads its token and cost totals from. They are the
       * table's read's (#12276), loading only while the range's are.
       */}
      <LlmUsageTotalsTiles
        range={range}
        totals={
          usage.totalsRangeKey === getRangeKey(range)
            ? usage.totals
            : EMPTY_LLM_USAGE_TOTALS
        }
        isLoading={
          usage.isLoading && usage.totalsRangeKey !== getRangeKey(range)
        }
      />

      <div className="rounded-lg border border-gray-200 bg-white">
        <div className="flex flex-col gap-1 border-b border-gray-200 p-4">
          <div className="text-base font-medium text-gray-900">
            {translator.translateTemplate("Usage by {{dimension}}", {
              dimension: translatableTerm(dimension.label, {
                inSentence: true,
              }),
            })}
          </div>
          {/*
           * Only over rows it counts: while the table loads, when it could
           * not be read, or when it is empty, a line about the ranking says
           * nothing true. "Top 25 of 3" says nothing true either: the top
           * is named only when the table leaves groups out.
           */}
          {!usage.isLoading && !usage.hasError && usage.totalGroups > 0 ? (
            <div
              className="text-sm text-gray-500"
              data-testid="llm-usage-breakdown-top"
            >
              {usage.totalGroups > TOP_K_GROUPS
                ? translator.translateTemplate(
                    "Top {{top}} of {{total}} by cost over the selected range.",
                    {
                      top: translator.formatNumber(TOP_K_GROUPS),
                      total: translator.formatNumber(usage.totalGroups),
                    },
                  )
                : translator.translateText(
                    "Ranked by cost over the selected range.",
                  )}
            </div>
          ) : (
            <></>
          )}
          {metricServices}
          {/*
           * What the reader's role leaves out, quietly, as the product says
           * what a role may not see, with the one next step - in one
           * sentence pair, so each language says both in one voice.
           */}
          {!usage.isLoading && !usage.hasError && usage.metricsLeftOut ? (
            <div
              className="flex items-start gap-1.5 text-sm text-gray-500"
              data-testid="llm-usage-metrics-left-out"
            >
              <Icon
                icon={IconProp.Lock}
                className="mt-0.5 h-4 w-4 flex-none text-gray-400"
              />
              <div>
                {translator.translateText(
                  "Usage metrics are left out: your role cannot read metrics. Ask a Project Admin for access.",
                )}
              </div>
            </div>
          ) : null}
        </div>

        {/*
         * What the Unattributed row is, when the table has one: attribution
         * is only as good as what the telemetry named, and saying so plainly
         * is the difference between a manager trusting that row and filing
         * a bug about it.
         */}
        {unattributedNote ? (
          <div
            className="border-b border-gray-200 bg-gray-50 px-4 py-2 text-xs text-gray-600"
            data-testid="llm-usage-unattributed-note"
          >
            <TranslatedSentence
              template={unattributedNote}
              slots={getUnattributedNoteSlots(unattributedNote)}
            />
            {DIMENSIONS_WITH_ATTRIBUTION_GUIDE.includes(dimension.key) ? (
              <>
                {" "}
                <a
                  className="font-medium text-violet-700 hover:underline"
                  href={ATTRIBUTION_DOCS_URL}
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  {translator.translateText(
                    "How to attribute AI coding assistant usage",
                  )}
                </a>
              </>
            ) : null}
          </div>
        ) : null}

        {/*
         * What the hidden row is, when the table has one: spend nobody's
         * name can be put to, because a scrub rule hid it - said, so the
         * row is never read as one person's or as a bug.
         */}
        {hiddenNote ? (
          <div
            className="border-b border-gray-200 bg-gray-50 px-4 py-2 text-xs text-gray-600"
            data-testid="llm-usage-hidden-note"
          >
            <TranslatedSentence
              template={hiddenNote}
              slots={{
                hidden: (
                  <span className="font-medium text-gray-700">
                    {translator.translateText(HIDDEN_LABEL)}
                  </span>
                ),
              }}
            />
          </div>
        ) : null}

        <div className="overflow-x-auto">
          {resizableColumns.styles}
          <table
            className={`${resizableColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200 text-sm`}
            {...resizableColumns.tableAttributes}
          >
            <thead className="bg-gray-50">
              <tr>
                <th className="px-4 py-2 text-left font-medium text-gray-500">
                  #
                </th>
                <ResizableHeaderCell
                  className="px-4 py-2 text-left font-medium text-gray-500"
                  resize={resizableColumns.getResize(
                    "group",
                    translator.translateText(dimension.columnTitle) ||
                      dimension.columnTitle,
                    ColumnWidthKind.Name,
                  )}
                >
                  <span>
                    {translator.translateText(dimension.columnTitle) ||
                      dimension.columnTitle}
                  </span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="px-4 py-2 text-right font-medium text-gray-500"
                  resize={resizableColumns.getResize(
                    "calls",
                    translator.translateText("Calls") || "Calls",
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Calls")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="px-4 py-2 text-right font-medium text-gray-500"
                  resize={resizableColumns.getResize(
                    "inputTokens",
                    translator.translateText("Input tokens") || "Input tokens",
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Input tokens")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="px-4 py-2 text-right font-medium text-gray-500"
                  resize={resizableColumns.getResize(
                    "outputTokens",
                    translator.translateText("Output tokens") ||
                      "Output tokens",
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Output tokens")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="px-4 py-2 text-right font-medium text-gray-500"
                  resize={resizableColumns.getResize(
                    "totalTokens",
                    translator.translateText("Total tokens") || "Total tokens",
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Total tokens")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  className="px-4 py-2 text-right font-medium text-gray-500"
                  resize={resizableColumns.getResize(
                    "cost",
                    translator.translateText("Cost (USD)") || "Cost (USD)",
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Cost (USD)")}</span>
                </ResizableHeaderCell>
                {/*
                 * "Share of cost", not "Share": every language words the
                 * bare English as the verb (German "Teilen"), as the
                 * product's Share buttons and pages mean it.
                 */}
                <ResizableHeaderCell
                  className="px-4 py-2 text-left font-medium text-gray-500"
                  resize={resizableColumns.getResize(
                    "share",
                    translator.translateText("Share of cost") ||
                      "Share of cost",
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{translator.translateText("Share of cost")}</span>
                </ResizableHeaderCell>
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-100">
              {usage.isLoading ? (
                <tr>
                  <td className="px-4 py-6 text-gray-500" colSpan={8}>
                    {translator.translateText("Loading usage…")}
                  </td>
                </tr>
              ) : null}

              {!usage.isLoading && usage.hasError ? (
                <tr>
                  <td className="px-4 py-6 text-gray-500" colSpan={8}>
                    {translator.translateText(
                      "Usage could not be loaded for this time range. Try a narrower range or refresh the page.",
                    )}
                  </td>
                </tr>
              ) : null}

              {!usage.isLoading &&
              !usage.hasError &&
              usage.rows.length === 0 ? (
                <tr>
                  <td className="px-4 py-6 text-gray-500" colSpan={8}>
                    {translator.translateText(
                      "No LLM usage found in this time range.",
                    )}
                  </td>
                </tr>
              ) : null}

              {!usage.isLoading
                ? usage.rows.map(
                    (row: LlmUsageGroup, index: number): ReactElement => {
                      const metricsOnly: boolean = isMetricsOnly(row);
                      // Nothing reported a token: "—", never a 0 nobody measured.
                      const noTokens: boolean =
                        row.tokenSource === LlmUsageSource.None;

                      return (
                        <tr
                          key={`${row.key || "unattributed"}-${index}`}
                          data-testid="llm-usage-row"
                        >
                          <td className="px-4 py-2 text-gray-500">
                            {index + 1}
                          </td>
                          <td className="px-4 py-2">
                            {renderDimensionValue(row)}
                            {renderRowSource(row)}
                          </td>
                          <td className="px-4 py-2 text-right font-mono text-xs text-gray-700">
                            {renderCount(row.calls, metricsOnly)}
                          </td>
                          <td className="px-4 py-2 text-right font-mono text-xs text-gray-700">
                            {renderCount(row.inputTokens, noTokens)}
                          </td>
                          <td className="px-4 py-2 text-right font-mono text-xs text-gray-700">
                            {renderCount(row.outputTokens, noTokens)}
                          </td>
                          <td className="px-4 py-2 text-right font-mono text-xs text-gray-700">
                            {renderCount(row.totalTokens, noTokens)}
                          </td>
                          <td className="px-4 py-2 text-right font-mono text-xs text-gray-900">
                            {renderCost(row)}
                          </td>
                          <td className="px-4 py-2">{renderShare(row)}</td>
                        </tr>
                      );
                    },
                  )
                : null}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
};

export default LlmUsageBreakdown;
