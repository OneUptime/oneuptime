import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";
import DashboardLogStreamComponent from "Common/Types/Dashboard/DashboardComponents/DashboardLogStreamComponent";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import AnalyticsModelAPI, {
  ListResult,
} from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import Log from "Common/Models/AnalyticsModels/Log";
import DashboardResourceList from "../Utils/DashboardResourceList";
import API from "Common/UI/Utils/API/API";
import IconProp from "Common/Types/Icon/IconProp";
import DashboardWidgetError from "./DashboardWidgetError";
import DashboardWidgetEmpty from "./DashboardWidgetEmpty";
import { RangeStartAndEndDateTimeUtil } from "Common/Types/Time/RangeStartAndEndDateTime";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  DashboardDateTime,
  getDashboardDateTime,
  DashboardRowTimeLabeller,
  getDashboardRowTimeLabeller,
} from "../Utils/DashboardDateTime";
import Query from "Common/Types/BaseDatabase/Query";
import JSONFunctions from "Common/Types/JSONFunctions";
import {
  queryStringToFilter,
  LogFilter,
} from "Common/Types/Log/LogQueryToFilter";
import DashboardVariableInterpolation from "Common/Utils/Dashboard/VariableInterpolation";
import DashboardWidgetLine from "./DashboardWidgetLine";
import DashboardWidgetHeader from "./DashboardWidgetHeader";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardLogStreamComponent;
}

type SeverityColor = {
  dot: string;
  text: string;
  bg: string;
};

const getSeverityColor: (severity: string) => SeverityColor = (
  severity: string,
): SeverityColor => {
  const lower: string = severity.toLowerCase();
  if (lower === "fatal") {
    return {
      dot: "bg-purple-500",
      text: "text-purple-700",
      bg: "bg-purple-50",
    };
  }
  if (lower === "error") {
    return { dot: "bg-red-500", text: "text-red-700", bg: "bg-red-50" };
  }
  if (lower === "warning") {
    return {
      dot: "bg-yellow-500",
      text: "text-yellow-700",
      bg: "bg-yellow-50",
    };
  }
  if (lower === "information") {
    return { dot: "bg-blue-500", text: "text-blue-700", bg: "bg-blue-50" };
  }
  if (lower === "debug") {
    return { dot: "bg-gray-400", text: "text-gray-600", bg: "bg-gray-50" };
  }
  if (lower === "trace") {
    return { dot: "bg-gray-300", text: "text-gray-500", bg: "bg-gray-50" };
  }
  return { dot: "bg-gray-300", text: "text-gray-500", bg: "bg-gray-50" };
};

const DashboardLogStreamComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { isShort, isNarrow }: DashboardWidgetRoom = useDashboardWidgetRoom();
  const [logs, setLogs] = useState<Array<Log>>([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);

  const maxRows: number = props.component.arguments.maxRows || 50;
  const severityFilter: string | undefined =
    props.component.arguments.severityFilter;
  const bodyContains: string | undefined =
    props.component.arguments.bodyContains;
  const attributeFilterQuery: string | undefined =
    props.component.arguments.attributeFilterQuery;

  const fetchLogs: () => Promise<void> = useCallback(async () => {
    setIsLoading(true);

    const startAndEndDate: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(
        props.dashboardStartAndEndDate,
      );

    if (!startAndEndDate.startValue || !startAndEndDate.endValue) {
      setIsLoading(false);
      setError("Please select a valid start and end date.");
      return;
    }

    try {
      const query: Query<Log> = {
        time: new InBetween<Date>(
          startAndEndDate.startValue,
          startAndEndDate.endValue,
        ),
      } as Query<Log>;

      if (severityFilter && severityFilter !== "") {
        (query as Record<string, unknown>)["severityText"] = severityFilter;
      }

      if (bodyContains && bodyContains.trim() !== "") {
        (query as Record<string, unknown>)["body"] = bodyContains.trim();
      }

      let baseAttributes: Record<string, unknown> | undefined;
      if (attributeFilterQuery && attributeFilterQuery.trim() !== "") {
        const parsedFilter: LogFilter = queryStringToFilter(
          attributeFilterQuery.trim(),
        );
        baseAttributes = parsedFilter.attributes;
      }

      /*
       * Layer dashboard variable selections on top of any
       * widget-configured attribute filters. A "cluster=$cluster"
       * variable here narrows the log stream the same way it does the
       * metric charts on the same dashboard.
       */
      const interpolatedAttributes: Record<string, unknown> =
        DashboardVariableInterpolation.applyToAttributes(
          baseAttributes,
          props.variables,
        );

      if (Object.keys(interpolatedAttributes).length > 0) {
        (query as Record<string, unknown>)["attributes"] =
          interpolatedAttributes;
      }

      const listResult: ListResult<Log> = await AnalyticsModelAPI.getList<Log>({
        modelType: Log,
        query: query,
        limit: maxRows,
        skip: 0,
        select: {
          time: true,
          severityText: true,
          body: true,
          primaryEntityId: true,
          traceId: true,
          spanId: true,
          attributes: true,
        },
        sort: {
          time: SortOrder.Descending,
        },
        requestOptions: DashboardResourceList.getRequestOptions("log", {
          componentId: props.componentId,
          variables: props.variables,
        }),
      });

      setLogs(listResult.data);
      setError("");
    } catch (err: unknown) {
      setError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);
  }, [
    props.dashboardStartAndEndDate,
    severityFilter,
    bodyContains,
    attributeFilterQuery,
    maxRows,
    props.variables,
    props.componentId,
  ]);

  useEffect(() => {
    fetchLogs();
  }, [fetchLogs, props.refreshTick]);

  if (isLoading && logs.length === 0) {
    return (
      <div className="h-full flex flex-col animate-pulse">
        <div className="h-3 w-24 bg-gray-100 rounded mb-3"></div>
        <div className="flex-1 space-y-2">
          {Array.from({ length: 6 }).map((_: unknown, i: number) => {
            return (
              <div
                key={i}
                className="flex gap-2 items-center"
                style={{ opacity: 1 - i * 0.12 }}
              >
                <div className="w-1.5 h-1.5 bg-gray-200 rounded-full"></div>
                <div className="h-3 w-16 bg-gray-100 rounded"></div>
                <div
                  className="h-3 bg-gray-50 rounded flex-1"
                  style={{ maxWidth: `${40 + Math.random() * 50}%` }}
                ></div>
              </div>
            );
          })}
        </div>
      </div>
    );
  }

  if (error) {
    return <DashboardWidgetError icon={IconProp.List} error={error} />;
  }

  const getRowTime: DashboardRowTimeLabeller | null = isNarrow
    ? getDashboardRowTimeLabeller(
        logs.map((log: Log): Date | undefined => {
          return log.time;
        }),
      )
    : null;

  return (
    <div
      className="h-full overflow-auto flex flex-col"
      style={{
        opacity: isLoading ? 0.5 : 1,
        transition: "opacity 0.2s ease-in-out",
      }}
    >
      {props.component.arguments.title && (
        <DashboardWidgetHeader
          title={props.component.arguments.title}
          summary={translator.translatePlural(
            { one: "{{count}} entry", other: "{{count}} entries" },
            logs.length,
          )}
          narrowSummary={translator.formatNumber(logs.length)}
        />
      )}
      <div className="flex-1 overflow-auto rounded-md border border-gray-100">
        <div className="divide-y divide-gray-50">
          {logs.map((log: Log, index: number) => {
            const severity: string =
              (log.severityText as string) || "Unspecified";
            const colors: SeverityColor = getSeverityColor(severity);
            const body: string = (log.body as string) || "";
            const time: DashboardDateTime | null = log.time
              ? getDashboardDateTime(
                  log.time as unknown as string,
                  // Log lines arrive seconds apart; the minute alone cannot order them.
                  { showSeconds: true },
                )
              : null;

            return (
              <div
                key={index}
                className={`flex items-start gap-2 px-3 hover:bg-gray-50/50 transition-colors duration-100 group ${
                  isShort ? "py-0.5" : "py-1.5"
                }`}
              >
                {/*
                 * A narrow widget says the severity by its dot alone, its
                 * word under the pointer and for a screen reader: with it, and
                 * the date, there was no room left for the line itself.
                 */}
                <div
                  className={`flex items-center gap-1.5 shrink-0 ${
                    isNarrow ? "h-4" : "mt-0.5"
                  }`}
                  title={isNarrow ? severity : undefined}
                >
                  <div
                    className={`w-1.5 h-1.5 rounded-full ${colors.dot}`}
                  ></div>
                  {isNarrow ? (
                    <span className="sr-only">{severity}</span>
                  ) : (
                    <span
                      className={`text-xs font-medium ${colors.text} ${colors.bg} px-1 py-0.5 rounded w-12 text-center`}
                      style={{ fontSize: "10px" }}
                    >
                      {severity.substring(0, 4).toUpperCase()}
                    </span>
                  )}
                </div>
                {time && (
                  <span
                    className="text-xs text-gray-500 shrink-0 tabular-nums whitespace-nowrap"
                    style={{ fontSize: "11px" }}
                    title={time.title}
                  >
                    {getValueOrQuietDash(getRowTime?.(log.time) || time.label, {
                      isSmall: true,
                    })}
                  </span>
                )}
                {/*
                 * The service's own words, English on an Arabic board as
                 * often as not: read their way and cut at their own end,
                 * where the board's way cut off the start that tells one
                 * line from the next.
                 */}
                <DashboardWidgetLine
                  as="span"
                  text={body}
                  title={body}
                  className="text-[11px] leading-4 text-gray-600 truncate flex-1 font-mono"
                />
              </div>
            );
          })}
        </div>
        {/*
         * Nothing in the window: the widget's icon over the shared no-data
         * line (#8038), in the middle of the box its lines would fill.
         */}
        {logs.length === 0 && (
          <DashboardWidgetEmpty icon={IconProp.List} message="No logs found" />
        )}
      </div>
    </div>
  );
};

function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.refreshTick !== next.refreshTick ||
    prev.isEditMode !== next.isEditMode ||
    prev.isSelected !== next.isSelected ||
    prev.dashboardComponentWidthInPx !== next.dashboardComponentWidthInPx ||
    prev.dashboardComponentHeightInPx !== next.dashboardComponentHeightInPx
  ) {
    return false;
  }

  if (
    !JSONFunctions.deepEqual(
      prev.dashboardStartAndEndDate,
      next.dashboardStartAndEndDate,
    )
  ) {
    return false;
  }

  return JSONFunctions.deepEqual(
    prev.component.arguments,
    next.component.arguments,
  );
}

export default React.memo(DashboardLogStreamComponentElement, arePropsEqual);
