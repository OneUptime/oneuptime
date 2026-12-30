import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import DashboardSloComponent, {
  SloWidgetDisplayType,
  SloWidgetMetric,
} from "Common/Types/Dashboard/DashboardComponents/DashboardSloComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import DashboardResourceList from "../Utils/DashboardResourceList";
import DashboardWidgetTimeRangeZoom, {
  DashboardWidgetTimeRangeZoomHandlers,
} from "../Utils/DashboardWidgetTimeRangeZoom";
import DashboardWidgetZoomHint from "./DashboardWidgetZoomHint";
import DashboardWidgetLine from "./DashboardWidgetLine";
import { getNumberSpacingClassName } from "./DashboardWidgetDigits";
import SloWidgetData from "../Utils/SloWidgetData";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import { RangeStartAndEndDateTimeUtil } from "Common/Types/Time/RangeStartAndEndDateTime";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import SloStatus from "Common/Types/ServiceLevelObjective/SloStatus";
import {
  getSloWidgetAmbiguousText,
  getSloWidgetNotFoundText,
  resolveSloWidgetSource,
  SLO_WIDGET_MULTIPLE_SELECTION_TEXT,
  SLO_WIDGET_NO_SELECTION_TEXT,
  SLO_WIDGET_AMBIGUOUS_NEXT_STEP_TEXT,
  SloWidgetSource,
  SloWidgetSourceState,
} from "Common/Utils/Dashboard/SloWidgetSource";
import { WIDGET_VARIABLE_REMOVED_TEXT } from "Common/Utils/Dashboard/WidgetVariableWords";
import {
  getSloStatusColor,
  getSloStatusText,
} from "Common/Utils/Slo/SloStatusColor";
import {
  formatSloChartValue,
  formatSloPercent,
  getSloChartAggregationInterval,
  getSloHistoryMetricName,
  getSloMetricLabel,
  getSloWidgetTileDisplay,
  getSloWidgetTitle,
  getSloWidgetTitleSentence,
  SLI_DECIMALS,
  SloWidgetTileDisplay,
  SloWidgetTitleData,
  SloWidgetTitleSentence,
} from "Common/Utils/Slo/SloWidgetFormat";
import API from "Common/UI/Utils/API/API";
import ProjectUtil from "Common/UI/Utils/Project";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import ServiceHoursNote from "Common/UI/Components/ServiceHours/ServiceHoursNote";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { getLineDirection } from "Common/UI/Utils/LineDirection";
import LineChartElement from "Common/UI/Components/Charts/Line/LineChart";
import ChartCurve from "Common/UI/Components/Charts/Types/ChartCurve";
import DataPoint from "Common/UI/Components/Charts/Types/DataPoint";
import ChartReferenceLineProps, {
  ReferenceLineLabelPlacement,
} from "Common/UI/Components/Charts/Types/ReferenceLineProps";
import SeriesPoint from "Common/UI/Components/Charts/Types/SeriesPoints";
import {
  XAxis as ChartXAxis,
  XAxisAggregateType,
} from "Common/UI/Components/Charts/Types/XAxis/XAxis";
import XAxisType from "Common/UI/Components/Charts/Types/XAxis/XAxisType";
import YAxis, {
  YAxisPrecision,
} from "Common/UI/Components/Charts/Types/YAxis/YAxis";
import YAxisType from "Common/UI/Components/Charts/Types/YAxis/YAxisType";
import { translateText, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { useDashboardWidgetPlace } from "./DashboardWidgetPreview";
import DashboardWidgetError, {
  DashboardWidgetState,
} from "./DashboardWidgetError";
import {
  DASHBOARD_WIDGET_SETUP_LINE_CLASS_NAME,
  DASHBOARD_WIDGET_SETUP_LINE_TEST_ID,
  DashboardWidgetPlace,
  DashboardWidgetSetupNeed,
  getDashboardWidgetSetupLine,
} from "./DashboardWidgetSetupCopy";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardSloComponent;
}

/*
 * The row under an SLI chart that names the target's line (#6694): the
 * legend's gap above it (mt-2) and one line of text-xs. The chart gives it
 * this much of its height, so the tile never overflows.
 */
export const SLO_WIDGET_LEGEND_ROW_IN_PX: number = 24;

export const SLO_WIDGET_TITLE_TEST_ID: string = "slo-widget-title";
export const SLO_WIDGET_TITLE_NAME_TEST_ID: string = "slo-widget-title-name";
// A tile's big figure, once the SLO is evaluated.
export const SLO_WIDGET_TILE_VALUE_TEST_ID: string = "slo-widget-tile-value";

/*
 * How a title looks where it is drawn, as one line and as a row of pieces
 * (SloWidgetTitle): over the tile and the chart, in small capitals across
 * the widget; over a placeholder's notice, as wide as its words.
 */
interface SloWidgetTitleLook {
  lineClassName: string;
  rowClassName: string;
  as: "div" | "p";
}

const TILE_TITLE_LOOK: SloWidgetTitleLook = {
  lineClassName:
    "text-[11px] font-medium text-gray-400 truncate uppercase tracking-wider w-full text-center",
  rowClassName:
    "flex w-full justify-center text-[11px] font-medium text-gray-400 uppercase tracking-wider",
  as: "div",
};

const PLACEHOLDER_TITLE_LOOK: SloWidgetTitleLook = {
  lineClassName: "text-xs font-medium text-gray-500 truncate max-w-full",
  rowClassName: "flex max-w-full text-xs font-medium text-gray-500",
  as: "p",
};

/*
 * The SLO's name in a title of pieces: it keeps the line, up to the whole
 * of it, and the words beside it give way first - the line's end, which a
 * title cut short always lost first.
 */
const TITLE_NAME_CLASS_NAME: string = "max-w-full shrink-0 truncate";

/*
 * The board's words beside the name: " · Error budget remaining". Cut at
 * their end when the line runs out, and their spaces kept - a box of its
 * own drops the spaces at its ends, which part them from the name.
 */
const TITLE_WORDS_CLASS_NAME: string =
  "min-w-0 overflow-hidden text-ellipsis whitespace-pre";

/*
 * THE WIDGET'S TITLE (#6858): one line, cut where the widget ends.
 *
 * The board's own title - "{{name}} · {{metric}}" - holds the SLO's name.
 * Drawn as one line it reads the board's way, so on an Arabic board an
 * English name lost its start where the line was cut ("...T AVAILABILITY
 * (EU WEST, 30 DAYS)"), and the metric after it went out of sight. A name
 * that reads the other way from the board is drawn in a box of its own
 * instead: cut at its own end, beside the board's words, which read the
 * board's way. Hovering the line reads the whole title. A title in the
 * board's way - every title on an English board with English names - is
 * one line, drawn as it always was.
 */
const SloWidgetTitle: FunctionComponent<{
  // The whole title, as one line.
  title: string;
  sentence: SloWidgetTitleSentence | null;
  look: SloWidgetTitleLook;
}> = (props: {
  title: string;
  sentence: SloWidgetTitleSentence | null;
  look: SloWidgetTitleLook;
}): ReactElement => {
  const language: string = useTranslator().language;
  const sentence: SloWidgetTitleSentence | null = props.sentence;

  if (!sentence || !getLineDirection(sentence.name, language)) {
    return (
      <DashboardWidgetLine
        as={props.look.as}
        text={props.title}
        className={props.look.lineClassName}
        title={props.title}
        dataTestId={SLO_WIDGET_TITLE_TEST_ID}
      />
    );
  }

  const Tag: "div" | "p" = props.look.as;

  return (
    <Tag
      className={props.look.rowClassName}
      title={props.title}
      data-testid={SLO_WIDGET_TITLE_TEST_ID}
    >
      <TranslatedSentence
        template={sentence.template}
        values={sentence.values}
        slots={{
          name: (
            <DashboardWidgetLine
              as="span"
              text={sentence.name}
              className={TITLE_NAME_CLASS_NAME}
              dataTestId={SLO_WIDGET_TITLE_NAME_TEST_ID}
            />
          ),
        }}
        renderText={(text: string): ReactElement => {
          return <span className={TITLE_WORDS_CLASS_NAME}>{text}</span>;
        }}
      />
    </Tag>
  );
};

/*
 * Chrome shared by the "nothing to render" states so the setup, error and
 * empty-history cases all read the same as the sibling widgets' (Gauge /
 * Value) centred icon-plus-caption treatment.
 */
type GetPlaceholderFunction = (data: {
  icon: IconProp;
  iconClassName: string;
  iconBackgroundClassName: string;
  /*
   * As it is written: the widget's own title, never looked up (#22102), or
   * the product's words, translated by who hands them over.
   */
  title?: string | undefined;
  // A title that holds the SLO's name, drawn as SloWidgetTitle draws it.
  titleElement?: ReactElement | undefined;
  message: string;
  // The message's test id: the setup line's, while no SLO is picked.
  messageTestId?: string | undefined;
  /*
   * What to do about it, on a line of its own under the message. Only for who
   * can do it where the widget is drawn: a public dashboard's visitor was
   * told to edit the widget (issue #22194).
   */
  nextStep?: string | undefined;
}) => ReactElement;

const getPlaceholder: GetPlaceholderFunction = (data: {
  icon: IconProp;
  iconClassName: string;
  iconBackgroundClassName: string;
  title?: string | undefined;
  titleElement?: ReactElement | undefined;
  message: string;
  messageTestId?: string | undefined;
  nextStep?: string | undefined;
}): ReactElement => {
  /*
   * The box every widget's error is drawn in: in the smallest tile the icon
   * gives up its room to the words, which scroll when they still do not fit.
   */
  return (
    <DashboardWidgetState
      icon={
        <div
          className={`w-10 h-10 rounded-full flex items-center justify-center ${data.iconBackgroundClassName}`}
        >
          <div className={`h-5 w-5 ${data.iconClassName}`}>
            <Icon icon={data.icon} className="h-5 w-5" />
          </div>
        </div>
      }
    >
      {data.titleElement ? (
        data.titleElement
      ) : data.title ? (
        <DashboardWidgetLine
          as="p"
          text={data.title}
          className="text-xs font-medium text-gray-500 truncate max-w-full"
        />
      ) : (
        <></>
      )}
      {/*
       * The setup line's look for every state's sentence (no SLO picked,
       * none to follow): one widget, one way of saying what is wrong, dark
       * enough to read. A read that failed is every widget's error line
       * (DashboardWidgetError).
       */}
      <p
        className={DASHBOARD_WIDGET_SETUP_LINE_CLASS_NAME}
        data-testid={data.messageTestId}
      >
        {translateText(data.message)}
      </p>
      {data.nextStep ? (
        <p
          className={DASHBOARD_WIDGET_SETUP_LINE_CLASS_NAME}
          data-testid={DASHBOARD_WIDGET_SETUP_LINE_TEST_ID}
        >
          {translateText(data.nextStep)}
        </p>
      ) : (
        <></>
      )}
    </DashboardWidgetState>
  );
};

const DashboardSloComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [slo, setSlo] = useState<ServiceLevelObjective | null>(null);
  const [chartPoints, setChartPoints] = useState<Array<DataPoint>>([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  /*
   * How many active SLOs carry the selected name, for a widget that follows
   * a toolbar variable: 0 and 2 are both reasons to show no numbers, and they
   * say different things. Null for a pinned widget, which never looks up by
   * name.
   */
  const [nameMatchCount, setNameMatchCount] = useState<number | null>(null);

  const sloMetric: SloWidgetMetric =
    props.component.arguments.sloMetric || SloWidgetMetric.Sli;
  const displayType: SloWidgetDisplayType =
    props.component.arguments.displayType || SloWidgetDisplayType.Tile;
  const isChart: boolean = displayType === SloWidgetDisplayType.Chart;

  /*
   * Which SLO this widget shows — pinned by id, or whichever SLO the bound
   * toolbar variable currently names. Resolved by the same function the
   * public-dashboard policy uses, so the browser and the server can never
   * disagree about it.
   */
  const source: SloWidgetSource = useMemo((): SloWidgetSource => {
    return resolveSloWidgetSource({
      serviceLevelObjectiveId:
        props.component.arguments.serviceLevelObjectiveId,
      serviceLevelObjectiveVariableId:
        props.component.arguments.serviceLevelObjectiveVariableId,
      variables: props.variables,
    });
  }, [
    props.component.arguments.serviceLevelObjectiveId,
    props.component.arguments.serviceLevelObjectiveVariableId,
    props.variables,
  ]);

  const sourceState: SloWidgetSourceState = source.state;
  const pinnedServiceLevelObjectiveId: string | undefined =
    source.serviceLevelObjectiveId;
  const selectedSloName: string | undefined = source.sloName;
  const isFollowingSelection: boolean =
    sourceState === SloWidgetSourceState.FollowsSelection;

  /*
   * What the widget says while no SLO is picked, for where it is drawn: a
   * click opens its settings only on the board being edited (issue
   * #7160).
   */
  const place: DashboardWidgetPlace = useDashboardWidgetPlace(props.isEditMode);
  const canEditWidget: boolean = place !== DashboardWidgetPlace.Board;
  const setupMessage: string = getDashboardWidgetSetupLine(
    DashboardWidgetSetupNeed.Slo,
    place,
  );

  /*
   * The latest variables, read at request time. A public request for a
   * variable-bound widget sends them so the server can resolve the viewer's
   * pick — but the fetch must re-run only when the RESOLVED source changes,
   * not whenever some unrelated variable on the dashboard moves.
   */
  const variablesRef: React.MutableRefObject<
    Array<DashboardVariable> | undefined
  > = useRef<Array<DashboardVariable> | undefined>(props.variables);
  variablesRef.current = props.variables;

  /*
   * The public endpoints resolve the widget — and therefore the SLO they are
   * allowed to read — from this id, so the fetch depends on it. Depend on the
   * STRING: a re-render can hand us a fresh ObjectID for the same widget, and
   * an identity-based dep would refetch on every one of those (arePropsEqual
   * below compares the same way).
   */
  const componentIdKey: string = props.componentId.toString();

  /*
   * refreshTick is a dep so each auto-refresh re-resolves a relative range
   * ("Past 1 hour") into a fresh concrete window; without it the window is
   * frozen at mount and every refresh re-queries the same stale span. Same
   * reasoning as DashboardGaugeComponent.
   */
  const startAndEndDate: InBetween<Date> = useMemo(() => {
    return RangeStartAndEndDateTimeUtil.getStartAndEndDate(
      props.dashboardStartAndEndDate,
    );
  }, [props.dashboardStartAndEndDate, props.refreshTick]);

  /*
   * Guard against an out-of-order response overwriting a newer one: the
   * time-range picker, the toolbar and auto-refresh can all fire while a
   * request is in flight (mirrors DashboardLogChartComponent's sequence ref).
   */
  const requestSequenceRef: React.MutableRefObject<number> = useRef<number>(0);

  const fetchData: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const requestSequence: number = ++requestSequenceRef.current;
      const isStale: () => boolean = (): boolean => {
        return requestSequence !== requestSequenceRef.current;
      };

      setIsLoading(true);

      if (
        sourceState !== SloWidgetSourceState.Pinned &&
        sourceState !== SloWidgetSourceState.FollowsSelection
      ) {
        /*
         * Unconfigured, or following a variable that names no single SLO
         * right now. Nothing to read — and on a public dashboard nothing the
         * server could scope — so the placeholder below explains what to do.
         */
        setSlo(null);
        setChartPoints([]);
        setError(null);
        setNameMatchCount(null);
        setIsLoading(false);
        return;
      }

      /*
       * A public dashboard has no session and no "current project" — its
       * reads go through the dashboard-scoped public endpoints instead, which
       * derive the SLO and the project from the stored widget server-side.
       */
      const isPublicDashboard: boolean = DashboardResourceList.isPublic();
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

      if (!isPublicDashboard && !projectId) {
        setError("No project selected.");
        setIsLoading(false);
        return;
      }

      try {
        let fetchedSlo: ServiceLevelObjective | null = null;
        let sloId: ObjectID | null = null;

        if (sourceState === SloWidgetSourceState.Pinned) {
          sloId = new ObjectID(pinnedServiceLevelObjectiveId as string);

          fetchedSlo = await SloWidgetData.fetchSlo({
            serviceLevelObjectiveId: sloId,
            componentId: props.componentId,
          });

          if (isStale()) {
            return;
          }

          setNameMatchCount(null);
        } else {
          const matches: Array<ServiceLevelObjective> =
            await SloWidgetData.fetchSlosByName({
              sloName: selectedSloName as string,
              componentId: props.componentId,
              projectId: projectId,
              variables: variablesRef.current,
            });

          if (isStale()) {
            return;
          }

          setNameMatchCount(matches.length);

          /*
           * Only an unambiguous match is shown. Two active SLOs sharing the
           * picked name would otherwise render whichever one sorted first,
           * under a toolbar that cannot tell them apart.
           */
          fetchedSlo = matches.length === 1 ? matches[0] || null : null;

          const matchedId: string | undefined = fetchedSlo?._id?.toString();
          sloId = matchedId ? new ObjectID(matchedId) : null;
        }

        setSlo(fetchedSlo);

        if (!isChart || !fetchedSlo || !sloId) {
          // A tile needs only the row; a missing SLO has no history to chart.
          setChartPoints([]);
          setError(null);
          setIsLoading(false);
          return;
        }

        const startDate: Date = startAndEndDate.startValue;
        const endDate: Date = startAndEndDate.endValue;
        const rangeInMinutes: number = OneUptimeDate.getMinutesBetweenTwoDates(
          startDate,
          endDate,
        );
        const aggregationInterval: AggregationInterval =
          getSloChartAggregationInterval(rangeInMinutes);

        /*
         * Read the series through SloHistory's `/aggregate` endpoint rather
         * than getList: the worker writes one row per metric every ~5 minutes,
         * so a long window holds far more rows than a single unpaginated page
         * can return, and a row-count cap silently truncates the newest data.
         * Aggregating server-side bounds the response by the WINDOW instead,
         * and the GROUP BY also collapses the rare un-merged duplicate row a
         * ReplacingMergeTree can expose. (Same approach as the SLO detail
         * page's charts.)
         */
        const result: AggregatedResult =
          await SloWidgetData.aggregateSloHistory({
            componentId: props.componentId,
            /*
             * A public chart that follows a toolbar variable can only be
             * resolved from the viewer's selection; a pinned one sends none.
             */
            variables:
              sourceState === SloWidgetSourceState.FollowsSelection
                ? variablesRef.current || []
                : undefined,
            aggregateBy: {
              query: {
                /*
                 * On a public dashboard there is no current project and the
                 * server pins the scope itself; the ObjectID cast keeps the
                 * authenticated query shape unchanged.
                 */
                projectId: projectId as ObjectID,
                sloId: sloId,
                metricName: getSloHistoryMetricName(sloMetric),
                bucketStart: new InBetween(startDate, endDate),
              },
              /*
               * All three series are instantaneous gauges, so averaging the
               * buckets that fall inside one chart point is the right roll-up.
               */
              aggregationType: AggregationType.Avg,
              aggregateColumnName: "value",
              aggregationTimestampColumnName: "bucketStart",
              aggregationInterval: aggregationInterval,
              startTimestamp: startDate,
              endTimestamp: endDate,
              // Oldest -> newest so the line renders left to right.
              sort: {
                bucketStart: SortOrder.Ascending,
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
            },
          });

        if (isStale()) {
          return;
        }

        const points: Array<DataPoint> = [];

        for (const row of result.data) {
          /*
           * `SloHistory.value` is a ClickHouse Decimal, so it can arrive as a
           * string — coerce, and drop anything non-finite so a bad row cannot
           * render as a NaN gap in the line.
           */
          const value: number = Number(row.value);

          if (!row.timestamp || !isFinite(value)) {
            continue;
          }

          points.push({
            x: OneUptimeDate.fromString(row.timestamp),
            y: value,
          });
        }

        setChartPoints(points);
        setError(null);
      } catch (err: unknown) {
        if (!isStale()) {
          setError(API.getFriendlyErrorMessage(err as Error));
        }
      }

      if (!isStale()) {
        setIsLoading(false);
      }
    }, [
      sourceState,
      pinnedServiceLevelObjectiveId,
      selectedSloName,
      sloMetric,
      isChart,
      startAndEndDate,
      componentIdKey,
    ]);

  useEffect(() => {
    fetchData();
  }, [fetchData, props.refreshTick]);

  /*
   * Drag-to-zoom on the history chart retimes the whole board, the same
   * gesture the metric chart widgets beside it answer to. None in edit mode,
   * and the reset only while the board is zoomed.
   */
  const timeRangeZoom: DashboardWidgetTimeRangeZoomHandlers =
    DashboardWidgetTimeRangeZoom.getHandlers(props);

  /*
   * In the reader's words: the metric's label, and the title around the
   * SLO's name, which stays as written - set apart where it reads the other
   * way, as an English name on an Arabic dashboard does.
   */
  const metricLabel: string = getSloMetricLabel(sloMetric, translator);
  const titleData: SloWidgetTitleData = {
    widgetTitle: props.component.arguments.widgetTitle,
    sloName: slo?.name,
    sloMetric: sloMetric,
    followsSelection: isFollowingSelection,
    translator: translator,
  };
  const title: string = getSloWidgetTitle(titleData);
  const titleSentence: SloWidgetTitleSentence | null =
    getSloWidgetTitleSentence(titleData);
  const placeholderTitle: string =
    props.component.arguments.widgetTitle || metricLabel;

  // ── Loading ────────────────────────────────────────────────────────────
  if (isLoading && !slo) {
    return (
      <div className="w-full h-full flex flex-col items-center justify-center rounded-md animate-pulse">
        <div className="h-3 w-20 bg-gray-100 rounded mb-3"></div>
        <div
          className={`bg-gray-100 rounded mb-2 ${isChart ? "h-20 w-full" : "h-8 w-24"}`}
        ></div>
        <div className="h-4 w-28 bg-gray-50 rounded mt-1"></div>
      </div>
    );
  }

  /*
   * ── Error ──────────────────────────────────────────────────────────────
   * Every widget's error line (issue #7330): a server's message nobody
   * explained says why and what to do next, and English from the server
   * keeps its own reading direction on an Arabic board.
   */
  if (error) {
    return <DashboardWidgetError icon={IconProp.Percent} error={error} />;
  }

  // ── Not configured ─────────────────────────────────────────────────────
  if (sourceState === SloWidgetSourceState.Unconfigured) {
    return getPlaceholder({
      icon: IconProp.Percent,
      iconClassName: "text-emerald-300",
      iconBackgroundClassName: "bg-emerald-50",
      title:
        props.component.arguments.widgetTitle ||
        translator.translateText("SLO Widget"),
      message: setupMessage,
      messageTestId: DASHBOARD_WIDGET_SETUP_LINE_TEST_ID,
    });
  }

  // ── Following a variable that is gone ──────────────────────────────────
  if (sourceState === SloWidgetSourceState.VariableMissing) {
    return getPlaceholder({
      icon: IconProp.Filter,
      iconClassName: "text-gray-300",
      iconBackgroundClassName: "bg-gray-50",
      title: placeholderTitle,
      message: WIDGET_VARIABLE_REMOVED_TEXT,
      nextStep: canEditWidget ? setupMessage : undefined,
    });
  }

  // ── Following a variable that names no single SLO right now ────────────
  if (
    sourceState === SloWidgetSourceState.NoSelection ||
    sourceState === SloWidgetSourceState.MultipleSelection
  ) {
    /*
     * The reader's next action, not an error: the same emerald treatment as
     * the setup state, and it names the TOOLBAR — the one control that works
     * in the view mode a dashboard opens in.
     */
    return getPlaceholder({
      icon: IconProp.Filter,
      iconClassName: "text-emerald-300",
      iconBackgroundClassName: "bg-emerald-50",
      title: placeholderTitle,
      message:
        sourceState === SloWidgetSourceState.MultipleSelection
          ? SLO_WIDGET_MULTIPLE_SELECTION_TEXT
          : SLO_WIDGET_NO_SELECTION_TEXT,
    });
  }

  // ── Following a selection that matches no single active SLO ────────────
  if (isFollowingSelection && !slo) {
    const sloName: string = selectedSloName || "";
    const isAmbiguous: boolean = nameMatchCount !== null && nameMatchCount > 1;

    return getPlaceholder({
      icon: IconProp.Percent,
      iconClassName: "text-gray-300",
      iconBackgroundClassName: "bg-gray-50",
      title: placeholderTitle,
      message: isAmbiguous
        ? getSloWidgetAmbiguousText(sloName, translator)
        : getSloWidgetNotFoundText(sloName, translator),
      nextStep:
        isAmbiguous && canEditWidget
          ? SLO_WIDGET_AMBIGUOUS_NEXT_STEP_TEXT
          : undefined,
    });
  }

  // ── Configured, but the SLO is gone (deleted after the widget was saved)
  if (!slo) {
    return getPlaceholder({
      icon: IconProp.Percent,
      iconClassName: "text-gray-300",
      iconBackgroundClassName: "bg-gray-50",
      title: placeholderTitle,
      message: "This SLO no longer exists.",
    });
  }

  const sloStatus: SloStatus | undefined = slo.sloStatus;
  const statusColor: Color = getSloStatusColor(sloStatus);

  const statusPill: ReactElement = (
    <Pill
      text={getSloStatusText(sloStatus)}
      color={statusColor}
      size={PillSize.Small}
    />
  );

  /*
   * A long title is cut to the tile ("Checkout availability ·
   * Verbleibendes Fehlerbudget" on a narrow German one): hovering it reads
   * it whole.
   */
  const titleElement: ReactElement = (
    <SloWidgetTitle
      title={title}
      sentence={titleSentence}
      look={TILE_TITLE_LOOK}
    />
  );

  // ── Chart ──────────────────────────────────────────────────────────────
  if (isChart) {
    if (chartPoints.length === 0) {
      /*
       * SLO history is written every few minutes, so a zoom into a narrow
       * enough window lands here with no chart to double-click. The empty
       * state takes the double-click instead (it is only armed while the
       * board is zoomed), so the way back is where the pointer already is.
       */
      return (
        <div
          className={`group/zoomhint relative w-full h-full ${
            timeRangeZoom.onTimeRangeReset ? "select-none" : ""
          }`}
          onDoubleClick={timeRangeZoom.onTimeRangeReset}
        >
          {getPlaceholder({
            icon: IconProp.Percent,
            iconClassName: "text-gray-300",
            iconBackgroundClassName: "bg-gray-50",
            titleElement: (
              <SloWidgetTitle
                title={title}
                sentence={titleSentence}
                look={PLACEHOLDER_TITLE_LOOK}
              />
            ),
            message:
              "No history for the selected time range — the SLO is evaluated every few minutes.",
          })}
          <DashboardWidgetZoomHint
            zoom={timeRangeZoom}
            isChartShown={false}
            className="absolute right-1 top-0"
          />
        </div>
      );
    }

    const target: number | undefined = slo.targetPercentage;
    const referenceLines: Array<ChartReferenceLineProps> | undefined =
      sloMetric === SloWidgetMetric.Sli &&
      typeof target === "number" &&
      isFinite(target)
        ? [
            {
              value: target,
              label: translator.translateTemplate("Target {{target}}", {
                target:
                  formatSloPercent(target, SLI_DECIMALS, translator) || "",
              }),
              color: "#f59e0b",
              strokeDasharray: "4 4",
            },
          ]
        : undefined;

    const xAxis: ChartXAxis = {
      legend: "Time",
      options: {
        type: XAxisType.Time,
        min: startAndEndDate.startValue,
        max: startAndEndDate.endValue,
        aggregateType: XAxisAggregateType.Average,
      },
    };

    const yAxis: YAxis = {
      legend: sloMetric === SloWidgetMetric.BurnRate ? "×" : "%",
      options: {
        type: YAxisType.Number,
        /*
         * Burn rate has no ceiling and starts at 0; the two percentage
         * series are capped at 100 but can dip far below it (and error
         * budget remaining can go negative), so let the floor auto-fit.
         */
        min: sloMetric === SloWidgetMetric.BurnRate ? 0 : "auto",
        max: sloMetric === SloWidgetMetric.BurnRate ? "auto" : 100,
        precision: YAxisPrecision.TwoDecimals,
        // The axis and the tooltip in the reader's figures: "99,874 %".
        formatter: (value: number): string => {
          return formatSloChartValue(sloMetric, value, translator);
        },
      },
    };

    const series: Array<SeriesPoint> = [
      {
        seriesName: metricLabel,
        data: chartPoints,
      },
    ];

    /*
     * Reserve the title row and the status row out of the widget height so
     * the chart never overflows its tile at small sizes - and, under an SLI
     * chart, the legend's row that names the target's line.
     */
    const chartHeightInPx: number = Math.max(
      props.dashboardComponentHeightInPx -
        58 -
        (referenceLines ? SLO_WIDGET_LEGEND_ROW_IN_PX : 0),
      80,
    );

    return (
      <div
        className="group/zoomhint relative w-full h-full flex flex-col"
        style={{
          opacity: isLoading ? 0.5 : 1,
          transition: "opacity 0.2s ease-in-out",
        }}
      >
        {titleElement}
        <div className="flex-1 min-h-0">
          <LineChartElement
            data={series}
            xAxis={xAxis}
            yAxis={yAxis}
            curve={ChartCurve.MONOTONE}
            heightInPx={chartHeightInPx}
            showLegend={false}
            /*
             * Each SLO widget is an independent tile with its own metric and
             * y-axis scale, so crosshair syncing across widgets would be
             * misleading rather than helpful.
             */
            sync={false}
            syncid={`slo-widget-${props.componentId.toString()}`}
            referenceLines={referenceLines}
            /*
             * The target's name in a legend under the plot, as on the SLO
             * pages' charts: at the end of its line it sat on the SLI
             * whenever the SLI ran near the target.
             */
            referenceLineLabelPlacement={ReferenceLineLabelPlacement.Legend}
            // Centred, like the title above it and the status pill below.
            isReferenceLineLegendCentered={true}
            onTimeRangeSelect={timeRangeZoom.onTimeRangeSelect}
            onTimeRangeReset={timeRangeZoom.onTimeRangeReset}
            /*
             * The chart's window is the board's and nothing else's: with no
             * board gesture on offer (edit mode, a host that owns no range)
             * it must not take up any other zoom it happens to sit under.
             */
            disableTimeRangeZoom={
              !timeRangeZoom.onTimeRangeSelect &&
              !timeRangeZoom.onTimeRangeReset
            }
          />
        </div>
        <div className="flex flex-wrap items-center justify-center gap-x-2 pt-1">
          {statusPill}
          <ServiceHoursNote record={slo} isBrief={true} />
        </div>
        {/*
         * The title row is centred and small, so the hint floats over the
         * top corner instead of taking a row from the tile - as on an
         * untitled log or trace widget - and it never takes the pointer
         * from the chart beneath.
         */}
        <DashboardWidgetZoomHint
          zoom={timeRangeZoom}
          isChartShown={true}
          className="absolute right-1 top-0"
        />
      </div>
    );
  }

  /*
   * ── Tile ─────────────────────────────────────────────────────────────
   * The figure, the line under it and "Not evaluated yet", the reader's way.
   */
  const tile: SloWidgetTileDisplay = getSloWidgetTileDisplay({
    sloMetric: sloMetric,
    slo: slo,
    translator: translator,
  });

  /*
   * Scale the big number to the tile. The not-evaluated placeholder is a
   * sentence rather than a number, so it gets a fixed small size instead —
   * at the value font size it would overflow every tile.
   */
  const valueFontPx: number = Math.max(
    Math.min(
      props.dashboardComponentHeightInPx * 0.3,
      props.dashboardComponentWidthInPx * 0.22,
      44,
    ),
    18,
  );

  return (
    <div
      className="w-full h-full flex flex-col items-center justify-center gap-1 overflow-hidden"
      style={{
        opacity: isLoading ? 0.5 : 1,
        transition: "opacity 0.2s ease-in-out",
      }}
    >
      {titleElement}

      {tile.isEvaluated ? (
        <div
          data-testid={SLO_WIDGET_TILE_VALUE_TEST_ID}
          className={`text-center font-bold text-gray-900 ${getNumberSpacingClassName(tile.value)} truncate max-w-full`}
          style={{
            fontSize: `${valueFontPx}px`,
            lineHeight: 1.15,
            letterSpacing: "-0.03em",
          }}
        >
          {tile.value}
        </div>
      ) : (
        <div className="text-sm text-gray-500 text-center">{tile.value}</div>
      )}

      {tile.subline ? (
        <div className="text-xs text-gray-500 text-center tabular-nums truncate max-w-full">
          {tile.subline}
        </div>
      ) : (
        <></>
      )}
      <ServiceHoursNote
        record={slo}
        isBrief={true}
        className="max-w-full truncate text-center"
      />

      {/*
       * An SLO with no status yet has not been evaluated: the line above
       * says so, and a grey "Unknown" pill under it would only say it again.
       */}
      {tile.isEvaluated || sloStatus ? (
        <div className="pt-0.5">{statusPill}</div>
      ) : (
        <></>
      )}
    </div>
  );
};

function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.refreshTick !== next.refreshTick ||
    prev.isEditMode !== next.isEditMode ||
    prev.isSelected !== next.isSelected ||
    !DashboardWidgetTimeRangeZoom.isSameZoom(prev, next) ||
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

  /*
   * A widget that follows a toolbar variable must re-render when the
   * selection moves; a pinned widget re-renders too but its resolved source
   * does not change, so it does not refetch.
   */
  if (!JSONFunctions.deepEqual(prev.variables, next.variables)) {
    return false;
  }

  return JSONFunctions.deepEqual(
    prev.component.arguments,
    next.component.arguments,
  );
}

export default React.memo(DashboardSloComponentElement, arePropsEqual);
