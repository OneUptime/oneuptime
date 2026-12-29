import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import DashboardSecurityEventsListComponent from "Common/Types/Dashboard/DashboardComponents/DashboardSecurityEventsListComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import DashboardResourceListBase, {
  ResourceListColumn,
  ResourceListNameCell,
} from "./DashboardResourceListBase";
import AnalyticsModelAPI, {
  ListResult,
} from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import DashboardResourceList from "../Utils/DashboardResourceList";
import API from "Common/UI/Utils/API/API";
import { RangeStartAndEndDateTimeUtil } from "Common/Types/Time/RangeStartAndEndDateTime";
import { WIDGET_NO_EVENTS_BUT_REFUSED } from "../../SecurityEvents/RefusedTelemetry/RefusedTelemetryCopy";
import { readIsPeriodRefused } from "../../SecurityEvents/RefusedTelemetry/useProjectRefusedTelemetry";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Includes from "Common/Types/BaseDatabase/Includes";
import Search from "Common/Types/BaseDatabase/Search";
import Sort from "Common/Types/BaseDatabase/Sort";
import Query from "Common/Types/BaseDatabase/Query";
import IconProp from "Common/Types/Icon/IconProp";
import JSONFunctions from "Common/Types/JSONFunctions";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import {
  DashboardDateTime,
  getDashboardDateTime,
  DashboardRowTimeLabeller,
  getDashboardRowTimeLabeller,
} from "../Utils/DashboardDateTime";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";
import {
  getSecurityEventSeverityColor,
  getSecurityEventSeverityText,
  resolveSecurityEventsListLimit,
} from "./SecurityEventsWidgetData";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/Types/Translator";
import useDashboardListWidgetSort, {
  DashboardListWidgetSort,
} from "../Utils/UseDashboardListWidgetSort";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardSecurityEventsListComponent;
}

/*
 * The events in the dashboard's time range, newest first unless a viewer
 * clicks a column (issue #5082): Severity sorts the most severe first, by
 * the OCSF severity id. The message is free text, so it does not sort.
 *
 * One line per event, as the list always had: the time and the severity
 * are as wide as they need, and the class, the message and the host share
 * the rest - the message the most - each cut short with an ellipsis and
 * whole on hover.
 */
const COLUMNS: Array<ResourceListColumn> = [
  { label: "Time", widthPct: "22%", fitContent: true, sortKey: "time" },
  {
    label: "Severity",
    widthPct: "12%",
    fitContent: true,
    sortKey: "severity",
  },
  { label: "Class", widthPct: "18%", sortKey: "class" },
  { label: "Message", widthPct: "34%" },
  { label: "Host", widthPct: "14%", sortKey: "host" },
];

const DashboardSecurityEventsListComponentElement: FunctionComponent<
  ComponentProps
> = (props: ComponentProps): ReactElement => {
  const translator: Translator = useTranslator();
  const { isNarrow }: DashboardWidgetRoom = useDashboardWidgetRoom();
  const [securityEvents, setSecurityEvents] = useState<Array<SecurityEvent>>(
    [],
  );
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isRefusedInRange, setIsRefusedInRange] = useState<boolean>(false);
  const requestSequenceRef: React.MutableRefObject<number> = useRef<number>(0);
  const widgetSort: DashboardListWidgetSort = useDashboardListWidgetSort(
    props,
    DashboardComponentType.SecurityEventsList,
  );

  const fetchData: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const requestSequence: number = ++requestSequenceRef.current;
      const isStale: () => boolean = (): boolean => {
        return requestSequence !== requestSequenceRef.current;
      };

      setIsLoading(true);

      if (DashboardResourceList.isPublic()) {
        setSecurityEvents([]);
        setIsLoading(false);
        setError(
          "Security event widgets are not available on public dashboards.",
        );
        return;
      }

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
        const query: Query<SecurityEvent> = {
          time: new InBetween<Date>(
            startAndEndDate.startValue,
            startAndEndDate.endValue,
          ),
        };

        const severityFilters: Array<string> = (
          props.component.arguments.severityFilters || []
        ).filter(Boolean);
        if (severityFilters.length > 0) {
          query.severityName = new Includes(severityFilters);
        }

        const classNameFilters: Array<string> = (
          props.component.arguments.classNameFilters || []
        ).filter(Boolean);
        if (classNameFilters.length > 0) {
          query.className = new Includes(classNameFilters);
        }

        const messageContains: string | undefined =
          props.component.arguments.messageContains?.trim() || undefined;
        if (messageContains) {
          query.message = new Search(messageContains);
        }

        const listResult: ListResult<SecurityEvent> =
          await AnalyticsModelAPI.getList<SecurityEvent>({
            modelType: SecurityEvent,
            query: query,
            limit: resolveSecurityEventsListLimit(
              props.component.arguments.limit,
            ),
            skip: 0,
            select: {
              time: true,
              severityName: true,
              className: true,
              message: true,
              principalHost: true,
            },
            // The viewer's pick, else the widget's own sort, else newest first.
            sort: widgetSort.modelSort as Sort<SecurityEvent>,
          });

        if (isStale()) {
          return;
        }

        /*
         * Nothing found over a time range in which an ingestion budget or
         * rate refused some of the logs or traces Security Events reads is
         * not "no security events" (#10431): the line says so.
         */
        const isRefused: boolean =
          listResult.data.length === 0 &&
          (await readIsPeriodRefused({
            from: startAndEndDate.startValue,
            to: startAndEndDate.endValue,
          }));

        if (isStale()) {
          return;
        }

        setSecurityEvents(listResult.data);
        setIsRefusedInRange(isRefused);
        setError(null);
      } catch (err: unknown) {
        if (isStale()) {
          return;
        }
        setSecurityEvents([]);
        setError(API.getFriendlyErrorMessage(err as Error));
      }

      if (!isStale()) {
        setIsLoading(false);
      }
    }, [
      props.dashboardStartAndEndDate,
      props.component.arguments.severityFilters,
      props.component.arguments.classNameFilters,
      props.component.arguments.messageContains,
      props.component.arguments.limit,
      widgetSort.sortKey,
    ]);

  useEffect(() => {
    void fetchData();
  }, [fetchData, props.refreshTick]);

  // The time is the first column: a narrow widget showed its date, and no event.
  const getRowTime: DashboardRowTimeLabeller | null = isNarrow
    ? getDashboardRowTimeLabeller(
        securityEvents.map((securityEvent: SecurityEvent): Date | undefined => {
          return securityEvent.time;
        }),
      )
    : null;

  const rows: Array<ReactElement> = securityEvents.map(
    (securityEvent: SecurityEvent, index: number): ReactElement => {
      const severity: string =
        (securityEvent.severityName as string) || "Unknown";
      const severityColor: string = getSecurityEventSeverityColor(severity);
      /*
       * OCSF's word in the reader's language, in the cell and its title,
       * as the Security Events page's severity pill says it (#8295).
       */
      const severityText: string = getSecurityEventSeverityText(
        severity,
        translator,
      );
      const time: DashboardDateTime | null = securityEvent.time
        ? getDashboardDateTime(
            securityEvent.time as unknown as string,
            // Events arrive seconds apart; minutes cannot order them.
            { showSeconds: true },
          )
        : null;
      const className: string = (securityEvent.className as string) || "";
      const message: string = (securityEvent.message as string) || "";
      const host: string = (securityEvent.principalHost as string) || "";

      return (
        <tr
          key={index}
          className="hover:bg-gray-50/50 transition-colors duration-100"
        >
          <td
            className="whitespace-nowrap px-3 py-1.5 text-xs text-gray-500 tabular-nums"
            title={time?.title}
          >
            {getValueOrQuietDash(
              getRowTime?.(securityEvent.time) || time?.label,
              { isSmall: true },
            )}
          </td>
          <td className="whitespace-nowrap px-3 py-1.5" title={severityText}>
            <span className="inline-flex items-center gap-1">
              <span
                className="inline-block h-1.5 w-1.5 shrink-0 rounded-full"
                style={{ backgroundColor: severityColor }}
              />
              <span
                className="text-xs font-medium"
                style={{ fontSize: "10px", color: severityColor }}
              >
                {severityText}
              </span>
            </span>
          </td>
          <ResourceListNameCell
            name={className}
            className="max-w-0 truncate px-3 py-1.5 text-xs text-gray-500"
            title={className}
          />
          <ResourceListNameCell
            name={message}
            className="max-w-0 truncate px-3 py-1.5 text-xs text-gray-600"
            title={message}
          />
          <ResourceListNameCell
            name={host}
            className="max-w-0 truncate px-3 py-1.5 text-xs text-gray-400"
            title={host}
          />
        </tr>
      );
    },
  );

  return (
    <DashboardResourceListBase
      title={props.component.arguments.title}
      countLabel={{
        one: "{{count}} event",
        other: "{{count}} events",
      }}
      columns={COLUMNS}
      count={securityEvents.length}
      isLoading={isLoading}
      error={error}
      isEmpty={securityEvents.length === 0}
      emptyMessage={
        isRefusedInRange
          ? WIDGET_NO_EVENTS_BUT_REFUSED
          : "No security events for the selected time range and filters"
      }
      emptyIcon={IconProp.ShieldExclamation}
      sort={widgetSort.listSort}
    >
      {rows}
    </DashboardResourceListBase>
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

  return (
    JSONFunctions.deepEqual(
      prev.component.arguments,
      next.component.arguments,
    ) && JSONFunctions.deepEqual(prev.variables, next.variables)
  );
}

export default React.memo(
  DashboardSecurityEventsListComponentElement,
  arePropsEqual,
);
