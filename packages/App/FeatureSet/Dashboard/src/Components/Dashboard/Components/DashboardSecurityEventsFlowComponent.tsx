import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ChartSkeleton from "Common/UI/Components/Skeleton/ChartSkeleton";
import {
  ResponsiveContainer,
  Sankey,
  SankeyNodeProps,
  Tooltip,
} from "recharts";
import DashboardSecurityEventsFlowComponent from "Common/Types/Dashboard/DashboardComponents/DashboardSecurityEventsFlowComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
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
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Query from "Common/Types/BaseDatabase/Query";
import JSONFunctions from "Common/Types/JSONFunctions";
import DashboardWidgetError from "./DashboardWidgetError";
import DashboardWidgetEmpty from "./DashboardWidgetEmpty";
import IconProp from "Common/Types/Icon/IconProp";
import WidgetPlaceholder from "./WidgetPlaceholder";
import {
  SECURITY_EVENTS_FLOW_LABEL_GAP_IN_PX,
  SECURITY_EVENTS_FLOW_LAYER_COUNT,
  SECURITY_EVENTS_FLOW_MARGIN_IN_PX,
  SECURITY_EVENTS_FLOW_NODE_WIDTH_IN_PX,
  SecurityEventFlowRecord,
  SecurityEventsFlowData,
  SecurityEventsFlowLabelRoom,
  SecurityEventsFlowNode,
  buildSecurityEventsFlow,
  getSecurityEventSeverityColor,
  getSecurityEventsFlowInLanguage,
  getSecurityEventsFlowLabelRoom,
  resolveSecurityEventsFlowMaxEvents,
} from "./SecurityEventsWidgetData";
import DashboardChartTitle from "./DashboardChartTitle";
import { truncateLabelToWidth } from "Common/UI/Components/Charts/ChartLibrary/Annotations/AnnotationLayout";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/Types/Translator";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardSecurityEventsFlowComponent;
}

// Depth of the severity layer in the 3-layer source → class → severity flow.
const SEVERITY_LAYER_DEPTH: number = SECURITY_EVENTS_FLOW_LAYER_COUNT - 1;

const NEUTRAL_NODE_COLOR: string = "#94a3b8";

const LABEL_FONT_SIZE_IN_PX: number = 10;

type RenderSankeyNodeFunction = (nodeProps: SankeyNodeProps) => ReactElement;

/*
 * Custom node renderer: severity-layer nodes take their severity color,
 * every other layer stays neutral slate. A label sits right of its node, in
 * the room before the next layer - or, for a severity, in the margin past
 * it - cut at its end where the widget is narrower than its words, and whole
 * under the pointer. Written left of their nodes, the severities ran over
 * the classes before them in a narrow widget.
 */
const getSankeyNodeRenderer: (
  labelRoom: SecurityEventsFlowLabelRoom,
) => RenderSankeyNodeFunction = (
  labelRoom: SecurityEventsFlowLabelRoom,
): RenderSankeyNodeFunction => {
  const renderSankeyNode: RenderSankeyNodeFunction = (
    nodeProps: SankeyNodeProps,
  ): ReactElement => {
    const { x, y, width, height, payload } = nodeProps;

    const isSeverityLayer: boolean = payload.depth === SEVERITY_LAYER_DEPTH;
    /*
     * A severity's colour comes from OCSF's stored word; its label is the
     * reader's word for it (getSecurityEventsFlowInLanguage).
     */
    const fill: string = isSeverityLayer
      ? getSecurityEventSeverityColor(
          (payload as SecurityEventsFlowNode).severityName || payload.name,
        )
      : NEUTRAL_NODE_COLOR;

    const name: string = String(payload.name || "");

    return (
      <g>
        <title>{name}</title>
        <rect
          x={x}
          y={y}
          width={width}
          height={height}
          fill={fill}
          fillOpacity={0.9}
          rx={1.5}
        />
        <text
          x={x + width + SECURITY_EVENTS_FLOW_LABEL_GAP_IN_PX}
          y={y + height / 2}
          textAnchor="start"
          dominantBaseline="middle"
          fontSize={LABEL_FONT_SIZE_IN_PX}
          fill="var(--ou-chart-tick, #64748b)"
        >
          {truncateLabelToWidth({
            label: name,
            maxWidthPx: isSeverityLayer
              ? labelRoom.pastSeveritiesInPx
              : labelRoom.betweenLayersInPx,
            fontSizePx: LABEL_FONT_SIZE_IN_PX,
          })}
        </text>
      </g>
    );
  };

  return renderSankeyNode;
};

const DashboardSecurityEventsFlowComponentElement: FunctionComponent<
  ComponentProps
> = (props: ComponentProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [flowRecords, setFlowRecords] = useState<
    Array<SecurityEventFlowRecord>
  >([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isRefusedInRange, setIsRefusedInRange] = useState<boolean>(false);
  const requestSequenceRef: React.MutableRefObject<number> = useRef<number>(0);

  const fetchData: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const requestSequence: number = ++requestSequenceRef.current;
      const isStale: () => boolean = (): boolean => {
        return requestSequence !== requestSequenceRef.current;
      };

      setIsLoading(true);

      if (DashboardResourceList.isPublic()) {
        setFlowRecords([]);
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

        const listResult: ListResult<SecurityEvent> =
          await AnalyticsModelAPI.getList<SecurityEvent>({
            modelType: SecurityEvent,
            query: query,
            limit: resolveSecurityEventsFlowMaxEvents(
              props.component.arguments.maxEvents,
            ),
            skip: 0,
            select: {
              className: true,
              severityName: true,
              principalHost: true,
              targetHost: true,
              vendorName: true,
            },
            sort: {
              time: SortOrder.Descending,
            },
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

        setIsRefusedInRange(isRefused);
        setFlowRecords(
          listResult.data.map(
            (securityEvent: SecurityEvent): SecurityEventFlowRecord => {
              return {
                className: securityEvent.className as string | undefined,
                severityName: securityEvent.severityName as string | undefined,
                principalHost: securityEvent.principalHost as
                  | string
                  | undefined,
                targetHost: securityEvent.targetHost as string | undefined,
                vendorName: securityEvent.vendorName as string | undefined,
              };
            },
          ),
        );
        setError(null);
      } catch (err: unknown) {
        if (isStale()) {
          return;
        }
        setFlowRecords([]);
        setError(API.getFriendlyErrorMessage(err as Error));
      }

      if (!isStale()) {
        setIsLoading(false);
      }
    }, [
      props.dashboardStartAndEndDate,
      props.component.arguments.severityFilters,
      props.component.arguments.maxEvents,
    ]);

  useEffect(() => {
    void fetchData();
  }, [fetchData, props.refreshTick]);

  /*
   * The severity layer in the reader's words, as the Security Events page
   * draws a severity (#8295): its labels and the chart's tooltip.
   */
  const flowData: SecurityEventsFlowData = useMemo(() => {
    return getSecurityEventsFlowInLanguage(
      buildSecurityEventsFlow(flowRecords),
      translator,
    );
  }, [flowRecords, translator.language]);

  const labelRoom: SecurityEventsFlowLabelRoom = useMemo(() => {
    return getSecurityEventsFlowLabelRoom(props.dashboardComponentWidthInPx);
  }, [props.dashboardComponentWidthInPx]);
  const renderSankeyNode: RenderSankeyNodeFunction = useMemo(() => {
    return getSankeyNodeRenderer(labelRoom);
  }, [labelRoom]);

  return (
    <div className="flex h-full w-full flex-col">
      {props.component.arguments.title && (
        <DashboardChartTitle title={props.component.arguments.title} />
      )}

      <div className="min-h-0 flex-1">
        {isLoading && flowRecords.length === 0 && (
          <div className="flex h-full items-center justify-center">
            <ChartSkeleton hasLegend={false} fillsHeight={true} />
          </div>
        )}
        {!isLoading &&
          error &&
          /*
           * A public dashboard reads no security events: the widget says so, quietly,
           * where its data would be - as every widget it cannot draw does.
           */
          (DashboardResourceList.isPublic() ? (
            <WidgetPlaceholder
              icon={IconProp.ShieldExclamation}
              message={error}
            />
          ) : (
            <DashboardWidgetError
              icon={IconProp.ShieldExclamation}
              error={error}
            />
          ))}
        {!isLoading &&
          !error &&
          flowData.links.length === 0 &&
          (isRefusedInRange ? (
            <DashboardWidgetEmpty
              icon={IconProp.ShieldExclamation}
              message={WIDGET_NO_EVENTS_BUT_REFUSED}
            />
          ) : (
            <DashboardWidgetEmpty
              icon={IconProp.ShieldExclamation}
              message="No security events for the selected time range and filters"
            />
          ))}
        {!error && flowData.links.length > 0 && (
          <ResponsiveContainer width="100%" height="100%">
            <Sankey
              data={flowData}
              node={renderSankeyNode}
              link={{ stroke: "#cbd5e1" }}
              nodePadding={16}
              nodeWidth={SECURITY_EVENTS_FLOW_NODE_WIDTH_IN_PX}
              margin={{
                top: SECURITY_EVENTS_FLOW_MARGIN_IN_PX,
                right:
                  labelRoom.pastSeveritiesInPx +
                  SECURITY_EVENTS_FLOW_LABEL_GAP_IN_PX,
                bottom: SECURITY_EVENTS_FLOW_MARGIN_IN_PX,
                left: SECURITY_EVENTS_FLOW_MARGIN_IN_PX,
              }}
            >
              <Tooltip />
            </Sankey>
          </ResponsiveContainer>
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

  return (
    JSONFunctions.deepEqual(
      prev.component.arguments,
      next.component.arguments,
    ) && JSONFunctions.deepEqual(prev.variables, next.variables)
  );
}

export default React.memo(
  DashboardSecurityEventsFlowComponentElement,
  arePropsEqual,
);
