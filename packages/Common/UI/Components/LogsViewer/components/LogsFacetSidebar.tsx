import React, {
  FunctionComponent,
  ReactElement,
  useId,
  useMemo,
  useState,
} from "react";
import TableSkeleton from "../../Skeleton/TableSkeleton";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import {
  FacetData,
  FacetValue,
  ActiveFilter,
  LogsSavedViewOption,
} from "../types";
import FacetSection from "./FacetSection";
import SavedViewsFacetSection from "../../SavedViews/SavedViewsFacetSection";
import Service from "../../../../Models/DatabaseModels/Service";
import Dictionary from "../../../../Types/Dictionary";
import { getSeverityColor } from "./severityColors";
import LogSeverity from "../../../../Types/Log/LogSeverity";
import { TelemetryEntityNameMap } from "../../../Utils/Telemetry/TelemetryEntityNames";
import { mergeFacetValueDisplayMap } from "../LogsEntityNames";
import IconProp from "../../../../Types/Icon/IconProp";
import {
  RESOURCE_FACET_CATALOG_KEYS,
  ResourceFacetDefinition,
  getResourceFacetDefinition,
  isCatalogResourceFacetKey,
} from "../../../../Types/Telemetry/ResourceFacetCatalog";
import HiddenFacetsFooter from "../../TelemetryViewer/components/HiddenFacetsFooter";
import FacetSidebarPanel from "../../TelemetryViewer/components/FacetSidebarPanel";
import {
  FacetVisibility,
  computeFacetVisibility,
  getFacetValuesInScope,
  getSidebarFacetEmptyStateText,
} from "../../TelemetryViewer/FacetVisibility";
import useFacetSearchExemptions, {
  FacetSearchExemptions,
} from "../../TelemetryViewer/useFacetSearchExemptions";
import {
  FacetSectionSelection,
  FacetSelections,
  buildFacetSelections,
  getFacetChipsToClear,
  getFacetSectionSelection,
  getSelectedValuesByKey,
  withSelectedFacetValues,
} from "../../TelemetryViewer/FacetSelection";
import {
  UncountedFacets,
  getUncountedFacets,
} from "../../TelemetryViewer/FacetCountRequests";
import TelemetryLoadErrorMessage from "../../TelemetryViewer/components/TelemetryLoadErrorMessage";
import { TelemetryLoadError } from "../../../Utils/Telemetry/TelemetryLoadError";

export interface LogsFacetSidebarProps {
  facetData: FacetData;
  isLoading: boolean;
  serviceMap: Dictionary<Service>;
  /*
   * Generic resolver names for resource facet values the maps above do not
   * hold (e.g. a RUM application id under "Service"). Used only when the
   * server sent no displayName and no preloaded map names the value.
   */
  entityNameMap?: TelemetryEntityNameMap | undefined;
  // An unchecked value was clicked: keep only its rows.
  onIncludeFilter: (facetKey: string, value: string) => void;
  /*
   * Leave a value's rows out. Absent where the explorer cannot exclude: the
   * rows then carry no exclude button.
   */
  onExcludeFilter?: ((facetKey: string, value: string) => void) | undefined;
  /*
   * Take one chip off - the chip's own x. A click on a checked value takes
   * off the chips that put it there, through this.
   */
  onRemoveFilter: (facetKey: string, value: string) => void;
  activeFilters?: Array<ActiveFilter> | undefined;
  savedViews?: Array<LogsSavedViewOption> | undefined;
  // Every saved view the host has, and its search of them (#10646).
  savedViewCount?: number | undefined;
  onSavedViewSearch?: ((text: string) => void) | undefined;
  selectedSavedViewId?: string | null | undefined;
  onSavedViewSelect?: ((viewId: string) => void) | undefined;
  // Toggling the applied view off here has to clear it, not re-apply it.
  onClearSavedView?: (() => void) | undefined;
  /*
   * Called (debounced) when typing in a resource facet's search box. Lets
   * the parent re-issue the facets request with the typed text scoped to
   * that facet, so the result includes resources beyond the loaded subset.
   */
  onFacetSearchChange?:
    | ((facetKey: string, searchText: string) => void)
    | undefined;
  // Lets a disclosure toggle point at the panel with aria-controls.
  id?: string | undefined;
  /*
   * Below md the sidebar stacks above the list at full width rather than
   * sitting beside it. When true it is also folded away there, until the
   * caller's toggle opens it. From md up it always shows. The fold is CSS
   * only, so the sidebar stays mounted and keeps its search and expand state.
   */
  isCollapsedOnSmallScreens?: boolean | undefined;
  /*
   * The viewer is pinned to a scope (it shows locked chips): list only the
   * values found in it, never the project's zero-count catalog padding.
   * See getFacetValuesInScope.
   */
  onlyShowValuesInScope?: boolean | undefined;
  /*
   * Facets whose counts the server stopped at the query time limit, those it
   * could not count for another reason (FacetCountAnswer), and why the facets
   * did not load at all (issue #4707): a note at the top says so and names
   * them, with a way to try again, and they show no counts.
   */
  timedOutFacets?: Array<string> | undefined;
  failedFacets?: Record<string, string> | undefined;
  facetError?: TelemetryLoadError | undefined;
  onRetryFacets?: (() => void) | undefined;
  /*
   * Off while the list says the search could not finish: one message, and
   * one Try again, for the whole search. The stopped facets still say so.
   */
  showCountsNotice?: boolean | undefined;
}

/*
 * Facets whose search box also asks the server: the Service facet and every
 * resource type in the catalog, all resolved against Postgres.
 */
function isServerSearchableFacetKey(key: string): boolean {
  return key === "primaryEntityId" || isCatalogResourceFacetKey(key);
}

/*
 * Only resource facets fold away while empty — an empty list there means the
 * project has no resource of that type. Service and severity always show.
 */
function isHideableFacetKey(key: string): boolean {
  return isCatalogResourceFacetKey(key);
}

const SEVERITY_ORDER: Array<string> = [
  LogSeverity.Fatal,
  LogSeverity.Error,
  LogSeverity.Warning,
  LogSeverity.Information,
  LogSeverity.Debug,
  LogSeverity.Trace,
  LogSeverity.Unspecified,
];

function buildSeverityColorMap(): Record<string, string> {
  const map: Record<string, string> = {};

  for (const severity of SEVERITY_ORDER) {
    map[severity] = getSeverityColor(severity).fill;
  }

  return map;
}

function buildServiceDisplayMap(
  serviceMap: Dictionary<Service>,
): Record<string, string> {
  const map: Record<string, string> = {};

  for (const [id, service] of Object.entries(serviceMap)) {
    if (service?.name) {
      map[id] = service.name;
    }
  }

  return map;
}

function buildServiceColorMap(
  serviceMap: Dictionary<Service>,
): Record<string, string> {
  const map: Record<string, string> = {};

  for (const [id, service] of Object.entries(serviceMap)) {
    if (service?.serviceColor) {
      map[id] = service.serviceColor.toString();
    }
  }

  return map;
}

function getFacetTitle(key: string): string {
  const resourceDefinition: ResourceFacetDefinition | undefined =
    getResourceFacetDefinition(key);

  if (resourceDefinition) {
    return resourceDefinition.label;
  }

  const titleMap: Record<string, string> = {
    severityText: "Severity",
    primaryEntityId: "Service",
    traceId: "Trace ID",
    spanId: "Span ID",
  };

  return titleMap[key] || key;
}

function getFacetIcon(key: string): IconProp | undefined {
  if (key === "primaryEntityId" || key === "serviceId") {
    return IconProp.SquareStack;
  }

  return getResourceFacetDefinition(key)?.icon;
}

// Severity, then Service, then resources in catalog order.
const PRIORITY_FACET_KEYS: ReadonlyArray<string> = [
  "severityText",
  "primaryEntityId",
  ...RESOURCE_FACET_CATALOG_KEYS,
];

const LogsFacetSidebar: FunctionComponent<LogsFacetSidebarProps> = (
  props: LogsFacetSidebarProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const severityColorMap: Record<string, string> = useMemo(() => {
    return buildSeverityColorMap();
  }, []);

  const serviceDisplayMap: Record<string, string> = useMemo(() => {
    return mergeFacetValueDisplayMap(
      buildServiceDisplayMap(props.serviceMap),
      props.entityNameMap,
    );
  }, [props.serviceMap, props.entityNameMap]);

  const serviceColorMap: Record<string, string> = useMemo(() => {
    return buildServiceColorMap(props.serviceMap);
  }, [props.serviceMap]);

  /*
   * Every resource type - a host, a Docker or Podman host, a Kubernetes
   * cluster, a Proxmox cluster, a vCenter ... - gets the resolver's names
   * underneath the server displayName (#11072: the viewer no longer reads
   * the project's first 10,000 hosts and clusters to name them).
   */
  const entityNameDisplayMap: Record<string, string> = useMemo(() => {
    return mergeFacetValueDisplayMap({}, props.entityNameMap);
  }, [props.entityNameMap]);

  const facetKeys: Array<string> = useMemo(() => {
    const otherKeys: Array<string> = Object.keys(props.facetData).filter(
      (key: string) => {
        return !PRIORITY_FACET_KEYS.includes(key);
      },
    );
    return [
      ...PRIORITY_FACET_KEYS.filter((key: string) => {
        return props.facetData[key] !== undefined;
      }),
      ...otherKeys.sort(),
    ];
  }, [props.facetData]);

  /*
   * What each value is doing, read from the chips, and so which chips a
   * click on it takes off (see FacetSelection).
   */
  const selections: FacetSelections = useMemo(() => {
    return buildFacetSelections(props.activeFilters);
  }, [props.activeFilters]);

  // Every value that is filtering, per facet: a facet in use never folds away.
  const activeValuesByKey: Record<string, Set<string>> = useMemo(() => {
    return getSelectedValuesByKey(selections);
  }, [selections]);

  const [showHidden, setShowHidden] = useState<boolean>(false);
  const facetListId: string = useId();

  const facetSearch: FacetSearchExemptions = useFacetSearchExemptions({
    facetData: props.facetData,
    onFacetSearchChange: props.onFacetSearchChange,
  });

  // What the sections list: under a locked scope, only values in it.
  const facetData: FacetData = useMemo(() => {
    return props.onlyShowValuesInScope
      ? getFacetValuesInScope({
          facetData: props.facetData,
          activeValuesByKey: activeValuesByKey,
        })
      : props.facetData;
  }, [props.onlyShowValuesInScope, props.facetData, activeValuesByKey]);

  const uncounted: UncountedFacets = useMemo(() => {
    return getUncountedFacets({
      timedOutFacets: props.timedOutFacets,
      failedFacets: props.failedFacets,
      facetError: props.facetError,
    });
  }, [props.timedOutFacets, props.failedFacets, props.facetError]);

  // A facet that was not counted is never folded away as empty.
  const visibility: FacetVisibility = useMemo(() => {
    return computeFacetVisibility({
      keys: facetKeys,
      facetData: facetData,
      isHideable: isHideableFacetKey,
      activeValuesByKey: activeValuesByKey,
      searchExemptKeys: facetSearch.searchExemptKeys,
      showHidden: showHidden,
      getTitle: getFacetTitle,
      stoppedKeys: uncounted.keys,
    });
  }, [
    facetKeys,
    facetData,
    activeValuesByKey,
    facetSearch.searchExemptKeys,
    showHidden,
    uncounted,
  ]);

  return (
    <FacetSidebarPanel
      id={props.id}
      isCollapsedOnSmallScreens={props.isCollapsedOnSmallScreens}
    >
      <div className="border-b border-gray-100 px-3 py-2.5">
        <h3 className="text-[11px] font-semibold uppercase tracking-widest text-gray-500">
          {translator.translateText("Filters")}
        </h3>
      </div>

      {props.isLoading && Object.keys(props.facetData).length === 0 && (
        <div className="flex flex-1 items-center justify-center py-8">
          <TableSkeleton rows={6} columns={1} hasHeader={false} />
        </div>
      )}

      {!props.isLoading &&
        uncounted.notice &&
        props.showCountsNotice !== false && (
          <TelemetryLoadErrorMessage
            error={uncounted.notice}
            subject="counts"
            variant="note"
            onRetry={props.onRetryFacets}
            notCounted={
              props.facetError
                ? undefined
                : facetKeys
                    .filter((key: string): boolean => {
                      return uncounted.keys.has(key);
                    })
                    .map(getFacetTitle)
            }
          />
        )}

      <div id={facetListId} className="flex-1 overflow-y-auto">
        {props.savedViews && props.savedViews.length > 0 && (
          <SavedViewsFacetSection
            savedViews={props.savedViews}
            selectedSavedViewId={props.selectedSavedViewId}
            onSelect={props.onSavedViewSelect}
            onClear={props.onClearSavedView}
            totalCount={props.savedViewCount}
            onSearchTextChange={props.onSavedViewSearch}
          />
        )}

        {visibility.visibleKeys.map((key: string) => {
          /*
           * A value that is filtering keeps its row even when the answer
           * left it out, so it can always be clicked off where it was
           * clicked on.
           */
          const values: Array<FacetValue> = withSelectedFacetValues(
            facetData[key] || [],
            selections.get(key),
          );
          const sectionSelection: FacetSectionSelection =
            getFacetSectionSelection(selections, key);

          let valueDisplayMap: Record<string, string> | undefined;
          let valueColorMap: Record<string, string> | undefined;

          if (key === "primaryEntityId" || key === "serviceId") {
            valueDisplayMap = serviceDisplayMap;
            valueColorMap = serviceColorMap;
          } else if (key === "severityText") {
            valueColorMap = severityColorMap;
          } else if (isCatalogResourceFacetKey(key)) {
            valueDisplayMap = entityNameDisplayMap;
          }

          const onSearchChange: ((text: string) => void) | undefined =
            isServerSearchableFacetKey(key)
              ? facetSearch.getSearchChangeHandler(key)
              : undefined;

          return (
            <FacetSection
              key={key}
              facetKey={key}
              title={getFacetTitle(key)}
              values={values}
              onIncludeValue={props.onIncludeFilter}
              onExcludeValue={props.onExcludeFilter}
              onClearValue={(facetKey: string, value: string) => {
                for (const chip of getFacetChipsToClear(
                  selections,
                  facetKey,
                  value,
                )) {
                  props.onRemoveFilter(chip.facetKey, chip.value);
                }
              }}
              valueDisplayMap={valueDisplayMap}
              valueColorMap={valueColorMap}
              activeValues={sectionSelection.includedValues}
              excludedValues={sectionSelection.excludedValues}
              lockedValues={sectionSelection.lockedValues}
              onSearchChange={onSearchChange}
              icon={getFacetIcon(key)}
              searchText={facetSearch.searchTextByKey[key] ?? ""}
              onSearchTextChange={(text: string) => {
                facetSearch.setSearchText(key, text);
              }}
              emptyStateText={getSidebarFacetEmptyStateText({
                isHideable: isHideableFacetKey(key),
                emptyStateNoun: getResourceFacetDefinition(key)?.pluralLabel,
                searchedAtArrivalText: facetSearch.searchedAtArrivalByKey[key],
                isScoped: props.onlyShowValuesInScope,
              })}
              isCountStopped={uncounted.keys.has(key)}
            />
          );
        })}

        <HiddenFacetsFooter
          hiddenCount={visibility.hiddenCount}
          hiddenTitles={visibility.hiddenTitles}
          isShowingHidden={showHidden}
          controlsId={facetListId}
          onToggle={() => {
            setShowHidden(!showHidden);
          }}
        />
      </div>
    </FacetSidebarPanel>
  );
};

export default LogsFacetSidebar;
