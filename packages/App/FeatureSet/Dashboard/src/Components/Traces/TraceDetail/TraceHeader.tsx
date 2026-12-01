import OneUptimeDate from "Common/Types/Date";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Color from "Common/Types/Color";
import { getFigure } from "Common/UI/Components/EmptyFigure/EmptyFigure";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import DefinedTerm from "Common/UI/Components/Glossary/DefinedTerm";
import Route from "Common/Types/API/Route";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import { ComposedValue, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import SpanUtil from "../../../Utils/SpanUtil";
import { exceptionTimeValue } from "../../../Utils/ExceptionDetailPresentation";
import {
  ERROR_COUNT,
  OrphanSpanNote,
  SPAN_COUNT,
  ServiceSummary,
  TraceServiceInfo,
  TraceSummary,
  abbreviateId,
  formatDurationNano,
  formatPercent,
  getOrphanSpanNote,
  getServiceInfo,
} from "../../../Utils/TraceDetailPresentation";
import { getReaderNumberLocale } from "Common/Types/DateLanguage";
import { getTraceServiceRoute } from "../../../Utils/TelemetryEntityRoute";

export interface ComponentProps {
  traceId: string;
  summary: TraceSummary;
  // Spans not loaded yet remain: a missing parent may be among them.
  hasMoreSpans: boolean;
  serviceInfoById: Map<string, TraceServiceInfo>;
  services: Array<ServiceSummary>;
  selectedServiceIds: Array<string>;
  onToggleService: (serviceId: string) => void;
  onClearServices: () => void;
  onShowErrors: () => void;
  isRefreshing: boolean;
  onRefresh: () => void;
  shareUrl: string;
  onAddToDashboard?: (() => void) | undefined;
  onDeclareIncident?: (() => void) | undefined;
  /*
   * "Fix performance with AI" with what it found (TracePerformanceSuggestion)
   * - only on a trace worth fixing; nothing otherwise.
   */
  performanceSuggestion?: ReactNode | undefined;
}

interface Stat {
  // English, a key of the locales: drawn in the reader's language.
  label: string;
  value: ReactElement | string;
  testId: string;
  // English too.
  hint?: string | undefined;
  // The label drawn as a defined term: what the word means, one tap away.
  glossaryTerm?: GlossaryTerm | undefined;
}

/*
 * The top of the trace page: what the request was, whether it failed, how
 * long it took and where the time went — with the service chips doubling as
 * the waterfall's service filter.
 */
const TraceHeader: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { summary } = props;
  const translator: Translator = useTranslator();
  const rootService: TraceServiceInfo | null = summary.rootSpan
    ? getServiceInfo(
        props.serviceInfoById,
        summary.rootSpan.serviceId,
        translator,
      )
    : null;
  const rootServiceRoute: Route | undefined =
    rootService && props.serviceInfoById.has(rootService.id)
      ? getTraceServiceRoute(rootService.id)
      : undefined;
  /*
   * How long ago it started, written in the language the "Started" sentence
   * is filled in: never a German time in an English sentence.
   */
  const startedRelative: ComposedValue | undefined = summary.startTime
    ? exceptionTimeValue(summary.startTime)
    : undefined;
  const startedAbsolute: string | null = summary.startTime
    ? OneUptimeDate.getDateAsUserFriendlyFormattedString(summary.startTime)
    : null;
  const orphanNote: OrphanSpanNote | null = getOrphanSpanNote({
    orphanCount: summary.orphanCount,
    hasMoreSpans: props.hasMoreSpans,
    translator,
  });

  const stats: Array<Stat> = [
    {
      label: "Duration",
      value: formatDurationNano(summary.durationUnixNano),
      testId: "trace-stat-duration",
    },
    {
      label: "Spans",
      // A trace's page shows its spans: what one is, where it is counted (#9133).
      glossaryTerm: GlossaryTerm.Span,
      value:
        // More spans follow the loaded ones, and they are not counted yet.
        summary.totalSpanCount === null ? (
          `${summary.loadedSpanCount.toLocaleString(getReaderNumberLocale())}+`
        ) : summary.totalSpanCount > summary.loadedSpanCount ? (
          <span>
            {summary.loadedSpanCount.toLocaleString(getReaderNumberLocale())}
            <span className="ml-1 text-sm font-normal text-gray-500">
              {translator.translateTemplate("of {{total}}", {
                total: summary.totalSpanCount.toLocaleString(
                  getReaderNumberLocale(),
                ),
              })}
            </span>
          </span>
        ) : (
          summary.loadedSpanCount.toLocaleString(getReaderNumberLocale())
        ),
      testId: "trace-stat-spans",
    },
    {
      label: "Services",
      value: summary.serviceCount.toLocaleString(getReaderNumberLocale()),
      testId: "trace-stat-services",
    },
    {
      label: "Errors",
      value:
        summary.errorCount > 0 ? (
          <button
            type="button"
            className="inline-flex items-baseline gap-1.5 text-red-600 hover:underline"
            onClick={props.onShowErrors}
            title={translator.translateText(
              "Show only the spans with an error status",
            )}
          >
            {summary.errorCount.toLocaleString(getReaderNumberLocale())}
            <span className="text-sm font-normal text-red-600">
              {translator.translateTemplate("{{percent}} of spans", {
                percent: formatPercent(summary.errorRatePercent),
              })}
            </span>
          </button>
        ) : (
          <span className="text-gray-900">0</span>
        ),
      testId: "trace-stat-errors",
    },
    {
      label: "Depth",
      value: summary.maxDepth.toLocaleString(getReaderNumberLocale()),
      testId: "trace-stat-depth",
      hint: "The deepest chain of nested spans",
    },
  ];

  return (
    <section
      className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm"
      data-testid="trace-header"
    >
      <div className="flex flex-col gap-4 p-5 lg:flex-row lg:items-start lg:justify-between">
        <div className="flex min-w-0 flex-1 items-start gap-3">
          <div
            className={`mt-0.5 flex h-10 w-10 flex-none items-center justify-center rounded-lg ${summary.isError ? "bg-red-50" : "bg-emerald-50"}`}
            aria-hidden="true"
          >
            <Icon
              icon={summary.isError ? IconProp.Error : IconProp.CheckCircle}
              className={`h-5 w-5 ${summary.isError ? "text-red-600" : "text-emerald-600"}`}
            />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <Pill
                text={
                  summary.isError
                    ? translator.translatePlural(
                        ERROR_COUNT,
                        summary.errorCount,
                      )
                    : translator.translateText("No errors") ?? "No errors"
                }
                isUserContent={true}
                tone={summary.isError ? PillTone.Danger : PillTone.Success}
                dataTestId="trace-status"
              />
              {summary.rootSpan?.kind && (
                <Pill
                  text={SpanUtil.getSpanKindFriendlyName(
                    summary.rootSpan.kind,
                    translator,
                  )}
                  isUserContent={true}
                  tone={PillTone.Neutral}
                  isDotHidden={true}
                />
              )}
              {rootService &&
                (rootServiceRoute ? (
                  <Link
                    to={rootServiceRoute}
                    className="inline-flex transition-opacity hover:opacity-80"
                    dataTestId="trace-root-service-link"
                  >
                    <Pill
                      text={rootService.name}
                      isUserContent={true}
                      color={new Color(rootService.color)}
                    />
                  </Link>
                ) : (
                  <Pill
                    text={rootService.name}
                    isUserContent={true}
                    color={new Color(rootService.color)}
                  />
                ))}
              {orphanNote && (
                <Pill
                  text={orphanNote.label}
                  isUserContent={true}
                  tone={PillTone.Warning}
                  tooltip={orphanNote.hint}
                  isTooltipUserContent={true}
                  dataTestId="trace-orphans"
                />
              )}
            </div>
            <h2
              className="mt-1.5 break-words text-lg font-semibold leading-snug text-gray-900"
              data-testid="trace-title"
            >
              {summary.rootSpan?.name || translator.translateText("Trace")}
            </h2>
            <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-gray-500">
              <span className="inline-flex items-center gap-1.5">
                <span>{translator.translateText("Trace")}</span>
                <code
                  className="rounded bg-gray-100 px-1.5 py-0.5 font-mono text-[11px] text-gray-700"
                  title={props.traceId}
                  data-testid="trace-id"
                >
                  {abbreviateId(props.traceId)}
                </code>
                <CopyTextButton
                  textToBeCopied={props.traceId}
                  iconOnly={true}
                  size="xs"
                  title="Copy trace ID"
                />
              </span>
              {startedAbsolute && (
                <span
                  className="inline-flex items-center gap-1"
                  title={startedAbsolute}
                >
                  <Icon icon={IconProp.Clock} className="h-3.5 w-3.5" />
                  {startedRelative
                    ? translator.translateTemplate(
                        "Started {{relative}} · {{time}}",
                        { relative: startedRelative, time: startedAbsolute },
                      )
                    : translator.translateTemplate("Started {{time}}", {
                        time: startedAbsolute,
                      })}
                </span>
              )}
            </div>
          </div>
        </div>
        {/*
         * On a phone the two small actions share a row. "Fix performance
         * with AI" is not here: it shows below, only on a trace worth
         * fixing, beside what it found.
         */}
        <div className="grid flex-none grid-cols-2 gap-2 sm:flex sm:flex-wrap sm:items-center">
          {props.onAddToDashboard && (
            <Button
              title="Add to Dashboard"
              icon={IconProp.ChartPie}
              buttonStyle={ButtonStyleType.NORMAL}
              buttonSize={ButtonSize.Small}
              dataTestId="trace-add-to-dashboard"
              onClick={props.onAddToDashboard}
            />
          )}
          {props.onDeclareIncident && (
            <Button
              title="Declare Incident"
              icon={IconProp.Alert}
              buttonStyle={ButtonStyleType.DANGER_OUTLINE}
              buttonSize={ButtonSize.Small}
              dataTestId="trace-declare-incident"
              onClick={props.onDeclareIncident}
            />
          )}
          <CopyTextButton
            textToBeCopied={props.shareUrl}
            size="md"
            variant="ghost"
            label="Copy link"
            copiedLabel={translator.translateText("Link copied") || ""}
            title="Copy a link to this trace"
            className="w-full !border-gray-300 font-medium !text-gray-700 shadow-sm sm:w-auto"
          />
          <Button
            title="Refresh"
            icon={IconProp.Refresh}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            isLoading={props.isRefreshing}
            dataTestId="trace-refresh"
            onClick={props.onRefresh}
          />
        </div>
      </div>

      {props.performanceSuggestion && (
        <div className="px-5 pb-4">{props.performanceSuggestion}</div>
      )}

      {/* gap-px over a gray ground draws the dividers at any column count. */}
      <dl className="grid grid-cols-2 gap-px border-t border-gray-200 bg-gray-200 sm:grid-cols-5">
        {stats.map((stat: Stat, index: number): ReactElement => {
          return (
            <div
              key={stat.label}
              className={`bg-white px-5 py-3 ${index === stats.length - 1 ? "col-span-2 sm:col-span-1" : ""}`}
              data-testid={stat.testId}
              title={
                stat.hint ? translator.translateText(stat.hint) : undefined
              }
            >
              <dt className="text-xs font-medium text-gray-500">
                {stat.glossaryTerm ? (
                  <DefinedTerm term={stat.glossaryTerm}>
                    {translator.translateText(stat.label)}
                  </DefinedTerm>
                ) : (
                  translator.translateText(stat.label)
                )}
              </dt>
              <dd className="mt-0.5 text-xl font-semibold tabular-nums text-gray-900">
                {getFigure(stat.value)}
              </dd>
            </div>
          );
        })}
      </dl>

      {props.services.length > 0 && (
        <div
          className="border-t border-gray-200 px-5 py-4"
          data-testid="trace-service-breakdown"
        >
          <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
            <div className="text-xs font-medium text-gray-500">
              {translator.translateText("Time spent by service")}
              <span className="ml-1 font-normal text-gray-500">
                {translator.translateText(
                  "(self time — click a service to filter the spans)",
                )}
              </span>
            </div>
            {props.selectedServiceIds.length > 0 && (
              <button
                type="button"
                className="text-xs font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
                onClick={props.onClearServices}
              >
                {translator.translateText("Show all services")}
              </button>
            )}
          </div>
          <div
            className="flex h-2.5 w-full overflow-hidden rounded-full bg-gray-100"
            role="img"
            aria-label={props.services
              .map((service: ServiceSummary) => {
                return `${service.name} ${formatPercent(service.percent)}`;
              })
              .join(", ")}
          >
            {props.services.map((service: ServiceSummary): ReactElement => {
              const isDimmed: boolean =
                props.selectedServiceIds.length > 0 &&
                !props.selectedServiceIds.includes(service.id);
              return (
                <div
                  key={service.id || "unknown"}
                  className={`h-full transition-opacity ${isDimmed ? "opacity-25" : ""}`}
                  style={{
                    width: `${service.percent}%`,
                    backgroundColor: service.color,
                  }}
                  title={`${service.name}: ${formatDurationNano(service.selfTimeUnixNano)} (${formatPercent(service.percent)})`}
                />
              );
            })}
          </div>
          <div className="mt-3 flex flex-wrap gap-2">
            {props.services.map((service: ServiceSummary): ReactElement => {
              const isSelected: boolean = props.selectedServiceIds.includes(
                service.id,
              );
              return (
                <button
                  key={service.id || "unknown"}
                  type="button"
                  aria-pressed={isSelected}
                  data-testid="trace-service-chip"
                  className={`inline-flex items-center gap-2 rounded-md border px-2.5 py-1 text-xs transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                    isSelected
                      ? "border-indigo-300 bg-indigo-50 text-indigo-900"
                      : "border-gray-200 bg-white text-gray-700 hover:border-gray-300 hover:bg-gray-50"
                  }`}
                  onClick={() => {
                    props.onToggleService(service.id);
                  }}
                >
                  <span
                    className="h-2.5 w-2.5 rounded-sm"
                    style={{ backgroundColor: service.color }}
                    aria-hidden="true"
                  />
                  <span className="max-w-[12rem] truncate font-medium">
                    {service.name}
                  </span>
                  <span className="tabular-nums text-gray-500">
                    {formatPercent(service.percent)}
                  </span>
                  <span className="max-sm:hidden tabular-nums text-gray-500 sm:inline">
                    {translator.translatePlural(SPAN_COUNT, service.spanCount)}
                  </span>
                  {service.errorCount > 0 && (
                    <span className="rounded bg-red-50 px-1 font-medium tabular-nums text-red-600">
                      {translator.translatePlural(
                        ERROR_COUNT,
                        service.errorCount,
                      )}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </div>
      )}
    </section>
  );
};

export default TraceHeader;
