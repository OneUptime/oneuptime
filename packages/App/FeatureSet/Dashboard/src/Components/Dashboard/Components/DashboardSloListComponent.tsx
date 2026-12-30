import { getStatusTextProps } from "Common/UI/Utils/StatusColorStyle";
import ServiceHoursNote from "Common/UI/Components/ServiceHours/ServiceHoursNote";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import DashboardSloListComponent from "Common/Types/Dashboard/DashboardComponents/DashboardSloListComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import DashboardResourceListBase, {
  ResourceListColumn,
  ResourceListNameCell,
  ResourceListViewMode,
} from "./DashboardResourceListBase";
import { HoneycombTile } from "./DashboardResourceHoneycomb";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";
import DashboardResourceList from "../Utils/DashboardResourceList";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import Route from "Common/Types/API/Route";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import Sort from "Common/Types/BaseDatabase/Sort";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import { JSONObject } from "Common/Types/JSON";
import { DashboardWidgetSortDirection } from "Common/Types/Dashboard/DashboardWidgetSort";
import DashboardVariable, {
  DashboardVariableType,
} from "Common/Types/Dashboard/DashboardVariable";
import IconProp from "Common/Types/Icon/IconProp";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import DashboardLabelVariable from "Common/Utils/Dashboard/LabelVariable";
import DashboardModelQueryInterpolation from "Common/Utils/Dashboard/ModelQueryVariableInterpolation";
import DashboardVariableInterpolation from "Common/Utils/Dashboard/VariableInterpolation";
import {
  getSloListRowDisplay,
  getSloListStatusFilterQuery,
  SLO_LIST_ATTRIBUTE_TO_COLUMN,
  SLO_LIST_DEFAULT_MAX_ROWS,
  SloBurnRateTone,
  SloListRowDisplay,
  SloStatusSummaryEntry,
  summarizeSloStatuses,
} from "Common/Utils/Slo/SloListWidgetFormat";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import AppLink from "../../AppLink/AppLink";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useDashboardListWidgetSort, {
  DashboardListWidgetSort,
} from "../Utils/UseDashboardListWidgetSort";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardSloListComponent;
}

/*
 * Exactly the fields a row renders. The public endpoint pins its own copy
 * server-side (PublicDashboardResourceListPolicy) and ignores this one, so it
 * is the widget's contract, never its access control.
 *
 * `isEnabled` is read so a disabled SLO, which is not evaluated and keeps the
 * status it had when it was switched off, reads "Disabled" instead of that
 * frozen status (getSloListRowDisplay, summarizeSloStatuses).
 */
export const SLO_LIST_WIDGET_SELECT: Select<ServiceLevelObjective> = {
  _id: true,
  name: true,
  targetPercentage: true,
  currentSliPercentage: true,
  errorBudgetRemainingPercentage: true,
  errorBudgetRemainingSeconds: true,
  currentBurnRate: true,
  sloStatus: true,
  isEnabled: true,
  // A request SLO's budget line is in requests (#8441).
  sliType: true,
  errorBudgetRemainingEvents: true,
  // The hours its numbers are measured over (#1599).
  serviceHours: true,
  serviceHoursTimezone: true,
};

const COLUMNS: Array<ResourceListColumn> = [
  { label: "SLO", widthPct: "31%", sortKey: "name" },
  { label: "Status", widthPct: "17%", sortKey: "status" },
  { label: "SLI", widthPct: "15%", alignRight: true, sortKey: "sli" },
  { label: "Error Budget", widthPct: "25%", sortKey: "errorBudget" },
  {
    label: "Burn Rate",
    widthPct: "12%",
    alignRight: true,
    sortKey: "burnRate",
  },
];

/*
 * Core classes only, all of which Theme.css remaps for dark mode. The status
 * colour itself is applied inline from the brand palette, which reads on
 * both themes.
 */
const BURN_RATE_TONE_CLASS_NAME: Record<SloBurnRateTone, string> = {
  [SloBurnRateTone.Unknown]: "text-gray-400",
  [SloBurnRateTone.Sustainable]: "text-gray-700",
  [SloBurnRateTone.Elevated]: "text-amber-700 font-semibold",
  [SloBurnRateTone.Critical]: "text-red-600 font-semibold",
};

type GetSloRouteFunction = (sloId: string) => Route | undefined;

const getSloRoute: GetSloRouteFunction = (sloId: string): Route | undefined => {
  /*
   * A public dashboard has no session, so a link into the SLO pages would
   * bounce an anonymous viewer to the login screen. Rows render the name as
   * plain text there instead.
   */
  if (!sloId || DashboardResourceList.isPublic()) {
    return undefined;
  }

  return RouteUtil.populateRouteParams(RouteMap[PageMap.SLO_VIEW] as Route, {
    modelId: new ObjectID(sloId),
  });
};

type IsNarrowedByVariableFunction = (
  variables: Array<DashboardVariable> | undefined,
) => boolean;

/*
 * True when a toolbar variable the list follows currently narrows it, so an
 * empty result reads as "nothing matches this selection" rather than as a
 * project with no SLOs.
 */
const isNarrowedByVariable: IsNarrowedByVariableFunction = (
  variables: Array<DashboardVariable> | undefined,
): boolean => {
  return (variables || []).some((variable: DashboardVariable): boolean => {
    return (
      variable.type === DashboardVariableType.TelemetryAttribute &&
      Boolean(variable.attributeKey) &&
      Object.prototype.hasOwnProperty.call(
        SLO_LIST_ATTRIBUTE_TO_COLUMN,
        variable.attributeKey as string,
      ) &&
      Boolean(DashboardVariableInterpolation.resolveValue(variable))
    );
  });
};

const DashboardSloListComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { isShort }: DashboardWidgetRoom = useDashboardWidgetRoom();
  const [slos, setSlos] = useState<Array<ServiceLevelObjective>>([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const requestVersion: React.MutableRefObject<number> = useRef<number>(0);
  const widgetSort: DashboardListWidgetSort = useDashboardListWidgetSort(
    props,
    DashboardComponentType.SloList,
  );

  const maxRows: number =
    props.component.arguments.maxRows || SLO_LIST_DEFAULT_MAX_ROWS;
  const viewMode: ResourceListViewMode =
    props.component.arguments.viewMode === "honeycomb" ? "honeycomb" : "list";
  const sloStatuses: Array<string> | undefined =
    props.component.arguments.sloStatuses;
  const labelIds: Array<string> | undefined =
    props.component.arguments.labelIds;
  const labelVariableId: string | undefined =
    props.component.arguments.labelVariableId;

  // Array arguments are compared by value, not by reference, in the deps.
  const sloStatusesKey: string = (sloStatuses || []).join(",");
  const labelIdsKey: string = (labelIds || []).join(",");

  const fetchSlos: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const version: number = ++requestVersion.current;
      setIsLoading(true);

      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

      if (!DashboardResourceList.isPublic() && !projectId) {
        setIsLoading(false);
        setError("No project selected.");
        return;
      }

      try {
        let query: Record<string, unknown> = {
          projectId: projectId,
          /*
           * Archived SLOs are hidden from every SLO list and are no longer
           * evaluated, so their numbers are frozen at archive time. The public
           * policy pins the same predicate server-side.
           *
           * Disabled SLOs are not evaluated either, but they are still live
           * objectives, so they stay listed — marked Disabled and ordered
           * after the enabled ones by every sort but the name
           * (Common/Utils/Dashboard/DashboardWidgetSorts) — unless a status
           * filter is set, which matches enabled SLOs only.
           */
          isArchived: false,
          ...getSloListStatusFilterQuery(sloStatuses),
        };

        const labelFilter: ReturnType<typeof DashboardLabelVariable.getFilter> =
          DashboardLabelVariable.getFilter({
            labelIds,
            labelVariableId,
            variables: props.variables,
          });

        if (labelFilter) {
          query["labels"] = labelFilter;
        }

        /*
         * An SLO picked in a `sloName` toolbar variable narrows the list to that
         * objective, exactly as it narrows the SLO metric charts beside it.
         */
        query = DashboardModelQueryInterpolation.applyToQuery(
          query,
          props.variables,
          SLO_LIST_ATTRIBUTE_TO_COLUMN,
        );

        const listResult: ListResult<ServiceLevelObjective> =
          await ModelAPI.getList<ServiceLevelObjective>({
            modelType: ServiceLevelObjective,
            requestOptions: DashboardResourceList.getRequestOptions(
              "slo-list",
              {
                componentId: props.componentId,
                variables: props.variables,
                viewerSort: widgetSort.viewerPick,
              },
            ),
            query: query as Query<ServiceLevelObjective>,
            limit: maxRows,
            skip: 0,
            select: widgetSort.withSortSelect(
              SLO_LIST_WIDGET_SELECT as JSONObject,
            ) as typeof SLO_LIST_WIDGET_SELECT,
            // The viewer's pick, else the widget's own sort, else least budget first.
            sort: widgetSort.modelSort as Sort<ServiceLevelObjective>,
          });

        if (version !== requestVersion.current) {
          return;
        }

        setSlos(listResult.data);
        setError(null);
      } catch (err: unknown) {
        if (version !== requestVersion.current) {
          return;
        }

        setError(API.getFriendlyErrorMessage(err as Error));
      }

      setIsLoading(false);
    }, [
      maxRows,
      sloStatusesKey,
      labelIdsKey,
      labelVariableId,
      props.componentId,
      props.variables,
      widgetSort.sortKey,
    ]);

  useEffect(() => {
    fetchSlos();

    return () => {
      // A slower request for a previous selection must not replace this one.
      requestVersion.current++;
    };
  }, [fetchSlos, props.refreshTick]);

  const summary: Array<SloStatusSummaryEntry> = summarizeSloStatuses(slos);

  /*
   * Worst first - by status, or least error budget first, the list's own
   * order - the list is ordered enabled-first, then least-budget-first, so
   * when it is capped the rows left out are disabled ones first and then the
   * healthiest — worth saying, because the counts in the strip then
   * describe the rows shown, not the whole project. "Most urgent", not
   * "least budget": a disabled SLO cut off below the cap can hold less
   * (frozen) budget than a live one shown above it. Sorted any other way,
   * the rows shown are only the first ones in that order.
   */
  const isCapped: boolean = slos.length > 0 && slos.length >= maxRows;
  const isMostUrgentFirst: boolean =
    (widgetSort.state.sort?.column === "status" &&
      widgetSort.state.sort.direction ===
        DashboardWidgetSortDirection.Descending) ||
    (widgetSort.state.sort?.column === "errorBudget" &&
      widgetSort.state.sort.direction ===
        DashboardWidgetSortDirection.Ascending);

  const summaryElement: ReactElement | undefined =
    slos.length > 0 ? (
      <div
        className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-gray-500"
        data-testid="slo-list-summary"
      >
        {summary.map((entry: SloStatusSummaryEntry): ReactElement => {
          return (
            <span
              key={entry.label}
              className="inline-flex items-center gap-1.5 tabular-nums"
            >
              <span
                className="inline-block w-2 h-2 rounded-full"
                style={{ backgroundColor: entry.color.toString() }}
              ></span>
              {/* "۲" on a Persian page, as the figures in the rows. */}
              <span className="font-semibold text-gray-700">
                {translator.formatNumber(entry.count)}
              </span>
              <span>{translator.translateText(entry.label)}</span>
            </span>
          );
        })}
        {isCapped ? (
          <span className="text-gray-500">
            {isMostUrgentFirst
              ? translator.translatePlural(
                  {
                    one: "Showing the {{count}} most urgent",
                    other: "Showing the {{count}} most urgent",
                  },
                  maxRows,
                )
              : translator.translatePlural(
                  {
                    one: "Showing the first {{count}}",
                    other: "Showing the first {{count}}",
                  },
                  maxRows,
                )}
          </span>
        ) : (
          <></>
        )}
      </div>
    ) : undefined;

  const honeycombTiles: Array<HoneycombTile> = slos.map(
    (slo: ServiceLevelObjective): HoneycombTile => {
      const sloId: string = slo._id?.toString() || "";
      const name: string =
        slo.name || (translator.translateText("Unnamed SLO") as string);
      // The figures as the reader's language writes them: "99,874 %".
      const display: SloListRowDisplay = getSloListRowDisplay(slo, translator);

      return {
        id: sloId || name,
        status: display.statusText,
        color: display.statusColor.toString(),
        route: getSloRoute(sloId),
        tooltip: {
          title: name,
          details: [
            { label: "SLI", value: display.sli },
            { label: "Error budget", value: display.budget },
            { label: "Burn rate", value: display.burnRate },
          ],
        },
      };
    },
  );

  const rows: Array<ReactElement> = slos.map(
    (slo: ServiceLevelObjective): ReactElement => {
      const sloId: string = slo._id?.toString() || "";
      const name: string =
        slo.name || (translator.translateText("Unnamed SLO") as string);
      /*
       * The figures, the target line ("Ziel 99,9 %") and the budget line in
       * the reader's language.
       */
      const display: SloListRowDisplay = getSloListRowDisplay(slo, translator);
      const route: Route | undefined = getSloRoute(sloId);
      const statusColor: string = display.statusColor.toString();

      return (
        <tr
          key={sloId || name}
          className="hover:bg-gray-50/50 transition-colors duration-100 group"
          data-testid="slo-list-row"
        >
          {/*
           * Cut short at its own end: an English name on an Arabic page
           * loses its end ("Checkout availab..."), not its start.
           */}
          <ResourceListNameCell
            name={name}
            className="px-3 py-2 text-xs text-gray-700 truncate max-w-0"
            dataTestId="slo-list-name"
          >
            {route ? (
              <AppLink
                to={route}
                className="hover:underline text-gray-700 group-hover:text-blue-600"
              >
                {name}
              </AppLink>
            ) : (
              <span title={name}>{name}</span>
            )}
            <ServiceHoursNote
              record={slo}
              isBrief={true}
              className="truncate"
            />
          </ResourceListNameCell>
          <td className="px-3 py-2">
            <span className="inline-flex items-center gap-1.5 text-xs font-medium whitespace-nowrap">
              <span
                className="inline-block w-2 h-2 rounded-full flex-shrink-0"
                style={{ backgroundColor: statusColor }}
              ></span>
              {/*
               * The status's colour, and on the dark theme the nearest
               * lighter shade of it that reads on the dark card.
               */}
              <span {...getStatusTextProps(statusColor)}>
                {translator.translateText(display.statusText)}
              </span>
            </span>
          </td>
          {/*
           * What the figure is measured against, under it. A short widget
           * keeps each SLO to one line, with that line under the pointer.
           */}
          <td
            className="px-3 py-2 text-right"
            title={(isShort && display.target) || undefined}
          >
            <div className="text-xs font-medium text-gray-900 tabular-nums">
              {getValueOrQuietDash(display.sli, { isSmall: true })}
            </div>
            {display.target && !isShort ? (
              <div className="text-xs text-gray-500 tabular-nums whitespace-nowrap">
                {display.target}
              </div>
            ) : (
              <></>
            )}
          </td>
          <td
            className="px-3 py-2"
            title={(isShort && display.budgetTime) || undefined}
          >
            <div className="flex items-center gap-2">
              <div
                className="flex-1 h-1.5 rounded-full bg-gray-100 overflow-hidden"
                role="progressbar"
                aria-label={translator.translateTemplate(
                  "Error budget remaining for {{name}}",
                  { name: name },
                )}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={
                  display.budgetFillPercent === null
                    ? undefined
                    : display.budgetFillPercent
                }
              >
                {display.budgetFillPercent !== null ? (
                  <div
                    className="h-full rounded-full"
                    style={{
                      width: `${display.budgetFillPercent}%`,
                      backgroundColor: statusColor,
                    }}
                  ></div>
                ) : (
                  <></>
                )}
              </div>
              <span className="text-xs font-medium text-gray-900 tabular-nums w-14 text-right">
                {getValueOrQuietDash(display.budget, { isSmall: true })}
              </span>
            </div>
            {display.budgetTime && !isShort ? (
              <div className="text-xs text-gray-500 tabular-nums mt-0.5 whitespace-nowrap">
                {display.budgetTime}
              </div>
            ) : (
              <></>
            )}
          </td>
          <td
            className={`px-3 py-2 text-right text-xs tabular-nums ${
              BURN_RATE_TONE_CLASS_NAME[display.burnRateTone]
            }`}
          >
            {getValueOrQuietDash(display.burnRate, { isSmall: true })}
          </td>
        </tr>
      );
    },
  );

  const isFiltered: boolean =
    Boolean(sloStatuses && sloStatuses.length > 0) ||
    Boolean(labelIds && labelIds.length > 0) ||
    Boolean(labelVariableId) ||
    isNarrowedByVariable(props.variables);

  return (
    <DashboardResourceListBase
      title={DashboardLabelVariable.interpolateTitle(
        props.component.arguments.title,
        props.variables,
      )}
      countLabel={{
        one: "{{count}} SLO",
        other: "{{count}} SLOs",
      }}
      columns={COLUMNS}
      count={slos.length}
      isLoading={isLoading}
      error={error}
      isEmpty={slos.length === 0}
      emptyMessage={
        isFiltered
          ? "No active SLOs match this selection"
          : "No SLOs yet — create one to see it here"
      }
      emptyIcon={IconProp.Percent}
      viewMode={viewMode}
      honeycombTiles={honeycombTiles}
      summary={summaryElement}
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
    !JSONFunctions.deepEqual(prev.variables, next.variables) ||
    prev.dashboardComponentWidthInPx !== next.dashboardComponentWidthInPx ||
    prev.dashboardComponentHeightInPx !== next.dashboardComponentHeightInPx
  ) {
    return false;
  }

  return JSONFunctions.deepEqual(
    prev.component.arguments,
    next.component.arguments,
  );
}

export default React.memo(DashboardSloListComponentElement, arePropsEqual);
