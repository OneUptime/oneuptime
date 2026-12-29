import LabelsElement from "Common/UI/Components/Label/Labels";
import {
  ARCHIVED_FACET_SELECT,
  getArchivableValueFacetOptions,
} from "../ArchivableValue/ArchivedValueFacetOptions";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import { StateListType } from "Common/Utils/StateOrder";
import ProjectUtil from "Common/UI/Utils/Project";
import AlertElement from "./Alert";
import AppLink from "../AppLink/AppLink";
import { Black } from "Common/Types/BrandColors";
import Dictionary from "Common/Types/Dictionary";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import {
  ModalTableBulkDefaultActions,
  ModelTableRead,
  SaveFilterProps,
} from "Common/UI/Components/ModelTable/BaseModelTable";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { BULK_ACTION_CONCURRENCY } from "Common/UI/Components/BulkUpdate/BulkActionRunner";
import EmptyStateOptions from "Common/UI/Components/ModelTable/EmptyStateOptions";
import useBulkLabelActions from "Common/UI/Components/BulkUpdate/BulkLabelActions";
import useCustomFieldFacets from "../CustomFields/useCustomFieldFacets";
import useBulkOwnerActions from "Common/UI/Components/BulkUpdate/BulkOwnerActions";
import useValueChangeActions from "Common/UI/Components/BulkUpdate/ValueChangeActions";
import User from "Common/UI/Utils/User";
import useEventStateActions from "../EventView/useEventStateActions";
import { EventStateKind } from "../EventView/EventStateKinds";
import { isOwnedByViewer } from "../ResourceOwners/OwnedByViewer";
import useBulkIncidentLinkActions from "./BulkIncidentLinkActions";
import useBulkAddToEpisodeActions from "../EpisodeMembers/BulkAddToEpisodeActions";
import { ALERT_EPISODE_MEMBER_KIND } from "../EpisodeMembers/EpisodeMemberKinds";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import FieldType from "Common/UI/Components/Types/FieldType";
import Query from "Common/Types/BaseDatabase/Query";
import Search from "Common/Types/BaseDatabase/Search";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertCustomField from "Common/Models/DatabaseModels/AlertCustomField";
import AlertOwnerTeam from "Common/Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "Common/Models/DatabaseModels/AlertOwnerUser";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import AlertStateUtil from "../../Utils/AlertState";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import buildAffectedResourcesFacet from "../AffectedResources/buildAffectedResourcesFacet";
import {
  getAffectedResourcesExportValue,
  getPreferredAffectedResourceKeys,
  hasConcreteAffectedResources,
} from "../AffectedResources/AffectedResourceNames";
import OwnersCell from "../ResourceOwners/OwnersCell";
import useResourceOwners, {
  ResourceFacet,
  buildEntityFacetQuery,
} from "../ResourceOwners/useResourceOwners";
import {
  FilterChipDropdownOption,
  FilterOperator,
} from "../ResourceOwners/FilterChipDropdown";
import Includes from "Common/Types/BaseDatabase/Includes";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import useRememberedFilters from "Common/UI/Hooks/useRememberedFilters";
import React, {
  FunctionComponent,
  ReactElement,
  useState,
  useEffect,
} from "react";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import Route from "Common/Types/API/Route";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import Navigation from "Common/UI/Utils/Navigation";
import AffectedResourcesCell, {
  ComponentProps as AffectedResourcesCellProps,
} from "../AffectedResources/AffectedResourcesCell";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import API from "Common/UI/Utils/API/API";
import ObjectID from "Common/Types/ObjectID";
import AlertStateTimeline from "Common/Models/DatabaseModels/AlertStateTimeline";
import {
  getAcknowledgedByElement,
  getAcknowledgedByExportValue,
} from "../EventView/AcknowledgedBy";
import {
  getAcknowledgedByFacet,
  isStateSayingAcknowledged,
} from "../EventView/Acknowledger";
import LiveDuration from "../EventView/LiveDuration";
import useEventTimelineEndDates from "../EventView/useEventTimelineEndDates";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  CreateFromRecordAddress,
  CreatedRecordKind,
  getCreateFromRecordQuery,
} from "../CreateFromRecord/CreateFromRecord";
import { getRouteWithComposerOpen } from "../EventNotes/EventNotesUtil";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import TableDate from "Common/UI/Components/Table/TableDate";
import { getResolvedAtShown } from "../../Utils/EventDuration";
import { ACTIVE_QUEUE_POLL_INTERVAL_IN_MS } from "Common/UI/Components/ModelTable/LiveRows";
import { ALERTS_LIST_URL_STATE_KEY } from "../../Utils/ListUrlStateKeys";

export interface ComponentProps {
  query?: Query<Alert> | undefined;
  noItemsMessage?: string | undefined;
  /*
   * The page's own words for the table's empty state - an all-clear list
   * ("No active incidents") says so here. See EmptyStateOptions.
   */
  emptyState?: EmptyStateOptions | undefined;
  title?: string | undefined;
  description?: string | undefined;
  saveFilterProps?: SaveFilterProps | undefined;
  /*
   * The page is where this list lives: it opens with the filters its reader
   * last set on it (useRememberedFilters). Not a record's own tab, whose
   * list is about that record.
   */
  remembersFilters?: boolean | undefined;
  disableCreate?: boolean | undefined;
  /*
   * The record whose Alerts tab this is - a monitor, a host, a cluster:
   * Create Alert opens the create page with it already picked
   * (Components/CreateFromRecord). The table draws no create form of its
   * own, so this replaces the create values it used to take and never used.
   */
  createFrom?: CreateFromRecordAddress | undefined;
  /*
   * Active triage queue ("Active Alerts"): enables direct 1-click Acknowledge
   * on unacknowledged rows and visibility-aware live refresh.
   */
  isActiveQueue?: boolean | undefined;
}

/*
 * The Affected Resources column's own id, under which a viewer's show/hide
 * and column order are kept (ModelTable/ColumnPreference).
 *
 * The list had a Monitor column beside this one, naming the same monitor on
 * every row. That column is gone: Affected Resources names the monitor,
 * first. Left to its derived id ("hosts", its first field), the column would
 * stay off for anyone who had switched it off while the Monitor column named
 * the monitor - and their list would name no monitor at all. A new id comes
 * back on once for them; the stale "monitor" and "hosts" entries are dropped
 * when a layout is read (sanitizeColumnPreference).
 */
export const ALERTS_AFFECTED_RESOURCES_COLUMN_ID: string = "affected-resources";

/*
 * The Episode chip's two choices (#13515): an alert in an episode, or in
 * none. They are OneUptime's words, not a record's name, so the chip draws
 * them in the reader's language wherever it shows them (translatesLabel) and
 * they follow a change of language.
 */
const ALERT_EPISODE_FACET_OPTIONS: Array<FilterChipDropdownOption> = [
  {
    value: "grouped",
    label: translationKey("In an episode"),
    translatesLabel: true,
  },
  {
    value: "ungrouped",
    label: translationKey("Not in an episode"),
    translatesLabel: true,
  },
];

type GetAlertAffectedResourcesFunction = (
  alert: Alert,
) => AffectedResourcesCellProps;

/*
 * What an alert's Affected Resources names, for its cell and its CSV alike:
 * concrete affected resources (hosts, network devices, clusters, databases,
 * cloud resources, services, SLOs) when any are linked — omitting the
 * triggering monitor so single-CI alerts don't look duplicated beside their
 * monitor — and falling back to the alert's monitor when no concrete resource
 * is linked (standalone Website, API, Ping or Synthetic monitors).
 */
export const getAlertAffectedResources: GetAlertAffectedResourcesFunction = (
  alert: Alert,
): AffectedResourcesCellProps => {
  return {
    hosts: alert.hosts || [],
    networkDevices: alert.networkDevices || [],
    kubernetesClusters: alert.kubernetesClusters || [],
    dockerHosts: alert.dockerHosts || [],
    podmanHosts: alert.podmanHosts || [],
    proxmoxClusters: alert.proxmoxClusters || [],
    openStackClouds: alert.openStackClouds || [],
    vmwareVCenters: alert.vmwareVCenters || [],
    xcpNgPools: alert.xcpNgPools || [],
    cephClusters: alert.cephClusters || [],
    storageArrays: alert.storageArrays || [],
    dockerSwarmClusters: alert.dockerSwarmClusters || [],
    iotFleets: alert.iotFleets || [],
    databaseServers: alert.databaseServers || [],
    cloudResources: alert.cloudResources || [],
    services: alert.services || [],
    serviceLevelObjectives: alert.serviceLevelObjectives || [],
    monitors:
      !hasConcreteAffectedResources(alert) && alert.monitor
        ? [alert.monitor]
        : [],
  };
};

const AlertsTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [error, setError] = useState<string>("");
  /*
   * What failed, in English (a key), said first in the Error dialog when
   * nobody explained the failure: its title, "Error", names nothing (#7680).
   */
  const [errorWhatFailed, setErrorWhatFailed] = useState<string>("");
  const [alertStates, setAlertStates] = useState<AlertState[]>([]);
  const [visibleAlerts, setVisibleAlerts] = useState<Array<Alert>>([]);

  /*
   * The project's states that count as resolved: its resolved state and any
   * state placed after it (Common/Utils/ResolvedState).
   */
  const resolvedStateIds: Array<string> = ResolvedStateUtil.getResolvedStateIds(
    {
      list: StateListType.AlertState,
      states: alertStates,
    },
  ).map((stateId: ObjectID) => {
    return stateId.toString();
  });

  const isAlertResolved: (alert: Alert) => boolean = (
    alert: Alert,
  ): boolean => {
    const stateId: string | undefined =
      alert.currentAlertState?._id?.toString();

    return Boolean(stateId && resolvedStateIds.includes(stateId));
  };

  const resolvedAlertIds: Array<string> = visibleAlerts
    .filter((alert: Alert) => {
      return isAlertResolved(alert);
    })
    .map((alert: Alert) => {
      return alert.id?.toString() || "";
    })
    .filter((alertId: string) => {
      return Boolean(alertId);
    });

  const {
    endDateByEventId: resolvedAtByAlertId,
    isLoading: isLoadingAlertDurations,
  } = useEventTimelineEndDates<AlertStateTimeline>({
    eventIds: resolvedAlertIds,
    eventIdField: "alertId",
    stateIdField: "alertStateId",
    timelineModelType: AlertStateTimeline,
    resolvedStateIds: resolvedStateIds,
  });

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<Alert>({ modelType: Alert });

  /*
   * Acknowledge, Resolve and Change State, in each row's ⋯ menu and in Bulk
   * Actions, as the alert's own page offers them (EventView/
   * useEventStateActions).
   */
  const {
    rowActions: stateRowActions,
    bulkActions: stateBulkActions,
    modals: stateActionModals,
  } = useEventStateActions<Alert>({
    kind: EventStateKind.Alert,
    states: alertStates,
    isInstantRowAcknowledge: props.isActiveQueue,
    getAddNoteRoute: props.isActiveQueue
      ? (alert: Alert): Route | null => {
          if (!alert.id) {
            return null;
          }

          return getRouteWithComposerOpen(
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERT_VIEW_INTERNAL_NOTE] as Route,
              { modelId: alert.id },
            ),
          );
        }
      : undefined,
  });

  // Change Severity: the alert's Edit form's severity, from the list.
  const {
    rowActions: severityRowActions,
    bulkActions: severityBulkActions,
    modals: severityModals,
  } = useValueChangeActions<Alert, AlertSeverity>({
    modelType: Alert,
    column: "alertSeverity",
    idColumn: "alertSeverityId",
    valueModelType: AlertSeverity,
    title: "Change Severity",
    fieldTitle: "Severity",
    placeholder: "Choose a severity",
    // The list's own Severity filter wears the same icon.
    icon: IconProp.Fire,
  });

  const {
    bulkActions: incidentLinkBulkActions,
    modals: incidentLinkBulkActionModals,
  } = useBulkIncidentLinkActions();

  // Add to Existing Episode / Add to New Episode.
  const { bulkActions: episodeBulkActions, modals: episodeBulkActionModals } =
    useBulkAddToEpisodeActions<Alert>(ALERT_EPISODE_MEMBER_KIND);

  const alertExtraFacets: Array<ResourceFacet> = [
    {
      key: "currentAlertState",
      label: "State",
      icon: IconProp.Flag,
      isMultiSelect: true,
      searchPlaceholder: "Search states...",
      loadOptions: async (
        projectId: ObjectID,
        searchTerm: string,
      ): Promise<Array<FilterChipDropdownOption>> => {
        const query: Query<AlertState> = {
          projectId: projectId,
        } as Query<AlertState>;
        if (searchTerm.trim()) {
          (query as unknown as Record<string, unknown>)["name"] = new Search(
            searchTerm.trim(),
          );
        }
        const result: ListResult<AlertState> =
          await ModelAPI.getList<AlertState>({
            modelType: AlertState,
            query: query,
            limit: 50,
            skip: 0,
            select: {
              _id: true,
              name: true,
              order: true,
              color: true,
              ...ARCHIVED_FACET_SELECT,
            },
            sort: { order: SortOrder.Ascending },
          });
        // Archived states too - old alerts are in them - listed last.
        return getArchivableValueFacetOptions({
          values: result.data,
          toOption: (s: AlertState): FilterChipDropdownOption => {
            return {
              value: s.id?.toString() || "",
              label: s.name?.toString() || "",
              color: s.color?.toString() || "#9ca3af",
            };
          },
        });
      },
      resolveOptions: async (
        projectId: ObjectID,
        values: Array<string>,
      ): Promise<Array<FilterChipDropdownOption>> => {
        if (values.length === 0) {
          return [];
        }
        const result: ListResult<AlertState> =
          await ModelAPI.getList<AlertState>({
            modelType: AlertState,
            query: {
              projectId: projectId,
              _id: new Includes(values),
            } as Query<AlertState>,
            limit: values.length,
            skip: 0,
            select: { _id: true, name: true, color: true },
            sort: {},
          });
        return result.data.map((s: AlertState) => {
          return {
            value: s.id?.toString() || "",
            label: s.name?.toString() || "",
            color: s.color?.toString() || "#9ca3af",
          };
        });
      },
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildEntityFacetQuery(values, operator, true);
      },
    },
    {
      key: "alertSeverity",
      label: "Severity",
      icon: IconProp.Fire,
      isMultiSelect: true,
      searchPlaceholder: "Search severities...",
      loadOptions: async (
        projectId: ObjectID,
        searchTerm: string,
      ): Promise<Array<FilterChipDropdownOption>> => {
        const query: Query<AlertSeverity> = {
          projectId: projectId,
        } as Query<AlertSeverity>;
        if (searchTerm.trim()) {
          (query as unknown as Record<string, unknown>)["name"] = new Search(
            searchTerm.trim(),
          );
        }
        const result: ListResult<AlertSeverity> =
          await ModelAPI.getList<AlertSeverity>({
            modelType: AlertSeverity,
            query: query,
            limit: 50,
            skip: 0,
            select: {
              _id: true,
              name: true,
              order: true,
              color: true,
              ...ARCHIVED_FACET_SELECT,
            },
            sort: { order: SortOrder.Ascending },
          });
        // Archived severities too - old alerts have them - listed last.
        return getArchivableValueFacetOptions({
          values: result.data,
          toOption: (s: AlertSeverity): FilterChipDropdownOption => {
            return {
              value: s.id?.toString() || "",
              label: s.name?.toString() || "",
              color: s.color?.toString() || "#9ca3af",
            };
          },
        });
      },
      resolveOptions: async (
        projectId: ObjectID,
        values: Array<string>,
      ): Promise<Array<FilterChipDropdownOption>> => {
        if (values.length === 0) {
          return [];
        }
        const result: ListResult<AlertSeverity> =
          await ModelAPI.getList<AlertSeverity>({
            modelType: AlertSeverity,
            query: {
              projectId: projectId,
              _id: new Includes(values),
            } as Query<AlertSeverity>,
            limit: values.length,
            skip: 0,
            select: { _id: true, name: true, color: true },
            sort: {},
          });
        return result.data.map((s: AlertSeverity) => {
          return {
            value: s.id?.toString() || "",
            label: s.name?.toString() || "",
            color: s.color?.toString() || "#9ca3af",
          };
        });
      },
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildEntityFacetQuery(values, operator, true);
      },
    },
    {
      key: "monitor",
      // Alert.monitor is M2O — filter against the FK column directly.
      queryField: "monitorId",
      label: "Monitor",
      icon: IconProp.AltGlobe,
      isMultiSelect: true,
      searchPlaceholder: "Search monitors...",
      loadOptions: async (
        projectId: ObjectID,
        searchTerm: string,
      ): Promise<Array<FilterChipDropdownOption>> => {
        const query: Query<Monitor> = {
          projectId: projectId,
        } as Query<Monitor>;
        if (searchTerm.trim()) {
          (query as unknown as Record<string, unknown>)["name"] = new Search(
            searchTerm.trim(),
          );
        }
        const result: ListResult<Monitor> = await ModelAPI.getList<Monitor>({
          modelType: Monitor,
          query: query,
          limit: 50,
          skip: 0,
          select: { _id: true, name: true },
          sort: { name: SortOrder.Ascending },
        });
        return result.data.map((m: Monitor): FilterChipDropdownOption => {
          return {
            value: m.id?.toString() || "",
            label: m.name?.toString() || "",
            icon: IconProp.AltGlobe,
          };
        });
      },
      resolveOptions: async (
        projectId: ObjectID,
        values: Array<string>,
      ): Promise<Array<FilterChipDropdownOption>> => {
        if (values.length === 0) {
          return [];
        }
        const result: ListResult<Monitor> = await ModelAPI.getList<Monitor>({
          modelType: Monitor,
          query: {
            projectId: projectId,
            _id: new Includes(values),
          } as Query<Monitor>,
          limit: values.length,
          skip: 0,
          select: { _id: true, name: true },
          sort: {},
        });
        return result.data.map((m: Monitor): FilterChipDropdownOption => {
          return {
            value: m.id?.toString() || "",
            label: m.name?.toString() || "",
            icon: IconProp.AltGlobe,
          };
        });
      },
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildEntityFacetQuery(values, operator, true);
      },
    },
    buildAffectedResourcesFacet<Alert>({
      parentModelType: Alert,
      // Alert's monitor relation is M2O — query against the FK column.
      monitorQueryField: "monitorId",
      /*
       * The Affected Resources column lists the monitor, but filtering by it
       * stays with the Monitor facet above. That one queries monitorId
       * directly; routing it through here would list every monitor in two
       * chips and filter via an ID lookup capped at LIMIT_PER_PROJECT
       * alerts, which a noisy monitor can pass.
       */
      excludeMonitor: true,
      // Burn rate alerts are linked to the SLO that raised them.
      includeServiceLevelObjective: true,
      includeCloudResource: true,
      includeNetworkDevice: true,
    }),
    {
      key: "alertEpisodeMembership",
      queryField: "alertEpisodeId",
      label: "Episode",
      icon: IconProp.Layers,
      isMultiSelect: false,
      // In an episode or in none: there is no "is not" or "is empty" to ask.
      supportedOperators: ["is"],
      loadOptions: async (): Promise<Array<FilterChipDropdownOption>> => {
        return ALERT_EPISODE_FACET_OPTIONS;
      },
      resolveOptions: async (
        _projectId: ObjectID,
        values: Array<string>,
      ): Promise<Array<FilterChipDropdownOption>> => {
        return ALERT_EPISODE_FACET_OPTIONS.filter(
          (option: FilterChipDropdownOption): boolean => {
            return values.includes(option.value);
          },
        );
      },
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        if (operator !== "is" || values.length !== 1) {
          return undefined;
        }
        if (values[0] === "grouped") {
          return new NotNull();
        }
        if (values[0] === "ungrouped") {
          return new IsNull();
        }
        return undefined;
      },
    },
    getAcknowledgedByFacet(),
  ];

  /*
   * One namespace for everything this table mirrors into the URL, so the
   * column filters (persisted by ModelTable) and the facet chips (persisted
   * by useResourceOwners) always travel together. Falls back to a stable
   * per-table id for the pages that embed this table without saved views.
   */
  const tableUrlStateKey: string =
    props.saveFilterProps?.tableId || ALERTS_LIST_URL_STATE_KEY;

  // Before anything below reads the list's filters from its address.
  useRememberedFilters(
    props.remembersFilters ? { listKey: tableUrlStateKey } : null,
  );

  /*
   * One chip per custom field this project has defined, appended after the
   * built-in ones. They arrive a render or two late (the definitions are
   * fetched), which is what `areFacetsLoading` below tells the bar.
   */
  const { facets: customFieldFacets, isLoading: areCustomFieldFacetsLoading } =
    useCustomFieldFacets({ customFieldsModelType: AlertCustomField });
  const {
    getOwnersForResource,
    isLoadingOwners,
    onResourcesFetched,
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<Alert>({
    persistKey: tableUrlStateKey,
    ownerUserModelType: AlertOwnerUser,
    ownerTeamModelType: AlertOwnerTeam,
    resourceIdField: "alertId",
    showLabelsFacet: true,
    extraFacets: [...alertExtraFacets, ...customFieldFacets],
    areFacetsLoading: areCustomFieldFacetsLoading,
  });

  const preferredAffectedResourceKeys: Array<string> =
    getPreferredAffectedResourceKeys(facetSaveState);

  /*
   * Assign to Me and Add Owner in each row's ⋯ menu, and Assign to Me in
   * Bulk Actions beside Add and Remove Owner. A row the viewer owns already
   * is not offered Assign to Me.
   */
  const {
    bulkActions: ownerBulkActions,
    rowActions: ownerRowActions,
    modals: ownerBulkActionModals,
  } = useBulkOwnerActions<Alert>({
    ownerUserModelType: AlertOwnerUser,
    ownerTeamModelType: AlertOwnerTeam,
    resourceIdField: "alertId",
    offerAssignToMeInBulk: true,
    isOwnedByMe: (alert: Alert): boolean | undefined => {
      return isOwnedByViewer({
        owners: getOwnersForResource(alert),
        viewerId: User.getUserId(),
      });
    },
  });

  /*
   * The project's alert states, as an alert's page draws them, through the
   * cache (#12706): going from the list to an alert and back reads them once
   * a minute, one entry shared with the alert's page. The Alert States
   * settings page drops them when it changes one.
   */
  useEffect(() => {
    const fetchAlertStates: () => Promise<void> = async (): Promise<void> => {
      try {
        setAlertStates(
          await AlertStateUtil.getAlertStatesToDraw(
            ProjectUtil.getCurrentProjectId(),
          ),
        );
      } catch (err) {
        setErrorWhatFailed(
          translationKey("The alert states could not be loaded."),
        );
        setError(API.getFriendlyMessage(err));
      }
    };

    fetchAlertStates();
  }, []);

  let cardbuttons: Array<CardButtonSchema> = [];

  // The record this tab belongs to, in the create page's address.
  const createQuery: Dictionary<string> = getCreateFromRecordQuery(
    CreatedRecordKind.Alert,
    props.createFrom,
  );

  if (!props.disableCreate) {
    /*
     * These route to a dedicated create page instead of the table's built in
     * create modal, so ModelTable's own permission gate never sees them. Gate
     * them here or a viewer walks the whole flow and is refused at the end
     * (issue #3306).
     */
    cardbuttons = [
      PermissionGate.gateCardButton(
        {
          title: "Create Alert",
          phoneTitle: "Create",
          onClick: () => {
            Navigation.navigate(
              RouteUtil.getPageRoute(PageMap.ALERT_CREATE, {
                query: createQuery,
              }),
            );
          },
          buttonStyle: ButtonStyleType.NORMAL,
          icon: IconProp.Add,
        },
        new Alert(),
        ModelAction.Create,
      ),
    ].filter((button: CardButtonSchema | null): boolean => {
      return button !== null;
    }) as Array<CardButtonSchema>;
  }

  return (
    <>
      <ModelTable<Alert>
        name="Alerts"
        userPreferencesKey="alerts-table"
        customFieldsModelType={AlertCustomField}
        bulkActions={{
          buttons: [
            ...stateBulkActions,
            ...severityBulkActions,
            ...ownerBulkActions,
            ...labelBulkActions,
            ...incidentLinkBulkActions,
            ...episodeBulkActions,
            ModalTableBulkDefaultActions.Delete,
          ],
          /*
           * An alert's delete takes its own metrics with it and checks
           * nothing across alerts: several are deleted at once.
           */
          deleteConcurrency: BULK_ACTION_CONCURRENCY,
        }}
        actionButtons={[
          ...stateRowActions,
          ...severityRowActions,
          ...ownerRowActions,
        ]}
        modelType={Alert}
        id="alerts-table"
        isDeleteable={true}
        topContent={filterBar}
        emptyState={{ ...props.emptyState, ...facetEmptyState }}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        query={mergeFiltersIntoQuery(props.query)}
        onFetchSuccess={(
          data: Array<Alert>,
          _totalCount: number,
          read?: ModelTableRead,
        ) => {
          setVisibleAlerts(data);
          // The list's own reads keep recent owners of the same rows (#12431).
          onResourcesFetched(data, { isBackground: read?.isBackground });
        }}
        isEditable={false}
        isCreateable={false}
        isViewable={true}
        cardProps={{
          title: props.title || "Alerts",
          buttons: cardbuttons,
          description:
            props.description ||
            "Alerts flag problems for your team to look into before users are affected. Unlike incidents, they never appear on status pages.",
        }}
        noItemsMessage={props.noItemsMessage}
        showRefreshButton={true}
        livePollIntervalInMs={
          props.isActiveQueue ? ACTIVE_QUEUE_POLL_INTERVAL_IN_MS : undefined
        }
        searchableFields={["title", "description"]}
        showViewIdButton={true}
        saveFilterProps={props.saveFilterProps}
        urlStateKey={tableUrlStateKey}
        viewPageRoute={RouteUtil.populateRouteParams(RouteMap[PageMap.ALERTS]!)}
        filters={[
          {
            title: "Alert ID",
            type: FieldType.Text,
            field: {
              _id: true,
            },
          },
          {
            title: "Alert Number",
            type: FieldType.Number,
            field: {
              alertNumber: true,
            },
          },
          {
            field: {
              title: true,
            },
            title: "Title",
            type: FieldType.Text,
          },
          {
            field: {
              createdAt: true,
            },
            title: "Created",
            type: FieldType.Date,
          },
        ]}
        selectMoreFields={{
          alertNumberWithPrefix: true,
          isPrivate: true,
          alertEpisodeId: true,
          alertEpisode: {
            _id: true,
            episodeNumber: true,
            episodeNumberWithPrefix: true,
            title: true,
            isFlapping: true,
          },
          // Change State offers a row the states for its labels.
          labels: {
            _id: true,
          },
          /*
           * The Affected Resources column lists several M2M relations under one
           * `field` block, but BaseModelTable only auto-selects the FIRST key
           * of each column.field. Include the remaining relations explicitly
           * so all attached resources actually load.
           */
          networkDevices: {
            name: true,
            _id: true,
            projectId: true,
          },
          kubernetesClusters: {
            name: true,
            _id: true,
            projectId: true,
          },
          dockerHosts: {
            name: true,
            _id: true,
            projectId: true,
          },
          podmanHosts: {
            name: true,
            _id: true,
            projectId: true,
          },
          proxmoxClusters: {
            name: true,
            _id: true,
            projectId: true,
          },
          openStackClouds: {
            name: true,
            _id: true,
            projectId: true,
          },
          vmwareVCenters: {
            name: true,
            _id: true,
            projectId: true,
          },
          xcpNgPools: {
            name: true,
            _id: true,
            projectId: true,
          },
          cephClusters: {
            name: true,
            _id: true,
            projectId: true,
          },
          storageArrays: {
            name: true,
            _id: true,
            projectId: true,
          },
          dockerSwarmClusters: {
            name: true,
            _id: true,
            projectId: true,
          },
          iotFleets: {
            name: true,
            _id: true,
            projectId: true,
          },
          databaseServers: {
            name: true,
            _id: true,
            projectId: true,
          },
          cloudResources: {
            name: true,
            _id: true,
            projectId: true,
            // Opens an environment in App Platforms, a resource in Cloud.
            cloudResourceKind: true,
          },
          services: {
            name: true,
            _id: true,
            projectId: true,
            serviceColor: true,
          },
          /*
           * Only columns ServiceLevelObjective flags canReadOnRelationQuery.
           * Any other SLO column would fail the whole list for a role that
           * can read alerts but not SLOs.
           */
          serviceLevelObjectives: {
            name: true,
            _id: true,
            projectId: true,
          },
        }}
        columns={[
          {
            field: {
              alertNumber: true,
            },
            title: "Alert Number",
            type: FieldType.Text,
            getElement: (item: Alert): ReactElement => {
              if (!item.alertNumber) {
                return <TableEmptyValue />;
              }

              const numberLabel: string =
                item.alertNumberWithPrefix || `#${item.alertNumber}`;

              const numberContent: ReactElement = item._id ? (
                <AppLink
                  className="hover:underline"
                  to={RouteUtil.populateRouteParams(
                    RouteMap[PageMap.ALERT_VIEW] as Route,
                    {
                      modelId: new ObjectID(item._id as string),
                    },
                  )}
                >
                  <span>{numberLabel}</span>
                </AppLink>
              ) : (
                <span>{numberLabel}</span>
              );

              return (
                <span className="inline-flex items-center">
                  {numberContent}
                  {item.isPrivate === true && (
                    <span
                      title={translator.translateText(
                        "Private alert — visible only to its owners, Project Admins, and Project Owners",
                      )}
                      className="inline-flex items-center gap-1 ml-2 px-1.5 py-0.5 rounded text-xs font-medium bg-red-50 text-red-700 border border-red-200 align-middle"
                    >
                      <Icon icon={IconProp.Lock} className="w-3 h-3" />
                      {translator.translateText("Private")}
                    </span>
                  )}
                </span>
              );
            },
          },
          {
            field: {
              title: true,
            },
            title: "Title",
            type: FieldType.Element,
            getElement: (item: Alert): ReactElement => {
              return <AlertElement alert={item} />;
            },
          },
          {
            field: {
              currentAlertState: {
                _id: true,
                name: true,
                color: true,
                isAcknowledgedState: true,
              },
            },
            title: "State",
            type: FieldType.Entity,

            getElement: (item: Alert): ReactElement => {
              if (item["currentAlertState"]) {
                return (
                  <Pill
                    isMinimal={true}
                    color={item.currentAlertState.color || Black}
                    text={item.currentAlertState.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.AlertState,
                      item.currentAlertState.name,
                    )}
                  />
                );
              }

              return <></>;
            },
          },
          {
            field: {
              alertSeverity: {
                _id: true,
                name: true,
                color: true,
              },
            },

            title: "Severity",
            type: FieldType.Entity,
            /*
             * Where the list does not fit its card - beside the side menu up
             * to about 1600px - the severity sits under the state, and the
             * duration under when it was created, the labels and owners
             * under the title: every value of the row kept, the row's View
             * in sight (TableFit). A table of nine columns ran 520px past
             * its card at 1280px.
             */
            hideBelowLargeScreen: true,
            foldInto: "currentAlertState",

            getElement: (item: Alert): ReactElement => {
              if (item["alertSeverity"]) {
                return (
                  <Pill
                    isMinimal={true}
                    color={item.alertSeverity.color || Black}
                    text={item.alertSeverity.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.AlertSeverity,
                      item.alertSeverity.name,
                    )}
                  />
                );
              }

              return <></>;
            },
          },
          {
            /*
             * Who has it in hand (#21627), and since when under the pointer:
             * read from the alert itself (Acknowledger). Where the list has
             * no room for one more column it is the first to go under
             * another, so the list keeps every column it had there; its name
             * goes with it, as a person under "Resolved" reads as the one
             * who resolved it.
             */
            field: {
              acknowledgedByUser: {
                _id: true,
                name: true,
                email: true,
                profilePictureId: true,
              },
              acknowledgedByUserId: true,
              acknowledgedByActorType: true,
              acknowledgedAt: true,
            },
            title: "Acknowledged By",
            type: FieldType.Entity,
            hideBelowLargeScreen: true,
            foldInto: "currentAlertState",
            foldsFirst: true,
            showTitleWhenFolded: (item: Alert): boolean => {
              return !isStateSayingAcknowledged(item);
            },
            getElement: (item: Alert): ReactElement => {
              return getAcknowledgedByElement(item);
            },
            getExportValue: (item: Alert): string => {
              return getAcknowledgedByExportValue(item, translator);
            },
          },
          {
            id: ALERTS_AFFECTED_RESOURCES_COLUMN_ID,
            field: {
              hosts: {
                name: true,
                _id: true,
                projectId: true,
              },
              networkDevices: {
                name: true,
                _id: true,
                projectId: true,
              },
              kubernetesClusters: {
                name: true,
                _id: true,
                projectId: true,
              },
              dockerHosts: {
                name: true,
                _id: true,
                projectId: true,
              },
              podmanHosts: {
                name: true,
                _id: true,
                projectId: true,
              },
              proxmoxClusters: {
                name: true,
                _id: true,
                projectId: true,
              },
              openStackClouds: {
                name: true,
                _id: true,
                projectId: true,
              },
              vmwareVCenters: {
                name: true,
                _id: true,
                projectId: true,
              },
              xcpNgPools: {
                name: true,
                _id: true,
                projectId: true,
              },
              cephClusters: {
                name: true,
                _id: true,
                projectId: true,
              },
              storageArrays: {
                name: true,
                _id: true,
                projectId: true,
              },
              dockerSwarmClusters: {
                name: true,
                _id: true,
                projectId: true,
              },
              iotFleets: {
                name: true,
                _id: true,
                projectId: true,
              },
              databaseServers: {
                name: true,
                _id: true,
                projectId: true,
              },
              cloudResources: {
                name: true,
                _id: true,
                projectId: true,
                cloudResourceKind: true,
              },
              services: {
                name: true,
                _id: true,
                projectId: true,
                serviceColor: true,
              },
              serviceLevelObjectives: {
                name: true,
                _id: true,
                projectId: true,
              },
              /*
               * The monitor the alert is about, used as fallback in Affected
               * Resources when no concrete infrastructure, service or SLO is
               * linked. The list has no Monitor column. Declared as a secondary
               * key so hosts stays the column's primary field; the table's
               * relation select asks for it on every read
               * (getRelationSelectFromColumns).
               */
              monitor: {
                name: true,
                _id: true,
                projectId: true,
              },
            },
            title: "Affected Resources",
            type: FieldType.EntityArray,

            getElement: (item: Alert): ReactElement => {
              return (
                <AffectedResourcesCell
                  {...getAlertAffectedResources(item)}
                  preferredResourceKeys={preferredAffectedResourceKeys}
                />
              );
            },
            /*
             * The cell's names in the cell's order. Read field by field, the
             * file would put the monitor last, after every other resource.
             */
            getExportValue: (item: Alert): string => {
              return getAffectedResourcesExportValue(
                getAlertAffectedResources(item),
              );
            },
          },
          {
            field: {
              createdAt: true,
            },
            title: "Created",
            type: FieldType.DateTime,
            hideOnMobile: true,
          },
          {
            /*
             * When it was resolved (#13650): the start of its run of resolved
             * states, read with its Duration's, so it costs no request of its
             * own. Off until someone switches it on under Columns, so the
             * list is as wide as it was; then under when it was created
             * where the list folds. Not a field of the alert, so not sorted
             * by, and not exported: an export can hold every page's rows, and
             * these times are read for this page's alone. A date, kept whole
             * as Created's is: never cut short in a column of its own, and
             * on one line under Created's - "Resolved" before it, or above it
             * where the two do not fit on one.
             */
            id: "resolvedAt",
            field: {
              createdAt: true,
            },
            title: "Resolved",
            type: FieldType.DateTime,
            isHiddenByDefault: true,
            disableSort: true,
            disableCsvExport: true,
            hideBelowLargeScreen: true,
            foldInto: "createdAt",
            showTitleWhenFolded: true,
            getElement: (item: Alert): ReactElement => {
              const alertId: string = item.id?.toString() || "";
              const resolvedAt: Date | undefined = getResolvedAtShown({
                isResolved: isAlertResolved(item),
                isLoading: isLoadingAlertDurations,
                resolvedAt: alertId ? resolvedAtByAlertId[alertId] : undefined,
              });

              return resolvedAt ? (
                <span className="whitespace-nowrap">
                  <TableDate value={resolvedAt} />
                </span>
              ) : (
                <TableEmptyValue />
              );
            },
          },
          {
            field: {
              createdAt: true,
            },
            title: "Duration",
            type: FieldType.Element,
            disableSort: true,
            disableCsvExport: true,
            // Under when it was created, where the list folds (Severity).
            hideBelowLargeScreen: true,
            foldInto: "createdAt",
            getElement: (item: Alert): ReactElement => {
              const alertId: string = item.id?.toString() || "";
              const isResolved: boolean = isAlertResolved(item);
              const resolvedAt: Date | undefined = alertId
                ? resolvedAtByAlertId[alertId]
                : undefined;

              if (
                !item.createdAt ||
                (isResolved && (isLoadingAlertDurations || !resolvedAt))
              ) {
                return <TableEmptyValue />;
              }

              return (
                <LiveDuration
                  startDate={item.createdAt}
                  endDate={isResolved ? resolvedAt : undefined}
                  isCompact={true}
                />
              );
            },
          },
          {
            field: {
              alertEpisode: {
                _id: true,
                episodeNumber: true,
                episodeNumberWithPrefix: true,
                title: true,
                isFlapping: true,
              },
            },
            title: "Episode",
            type: FieldType.Entity,
            hideOnMobile: true,
            hideBelowLargeScreen: true,
            foldInto: "title",
            getElement: (item: Alert): ReactElement => {
              if (!item.alertEpisode || !item.alertEpisode._id) {
                return <TableEmptyValue />;
              }

              const episodeLabel: string =
                item.alertEpisode.episodeNumberWithPrefix ||
                (item.alertEpisode.episodeNumber
                  ? `#${item.alertEpisode.episodeNumber}`
                  : item.alertEpisode.title || "Episode");

              return (
                <span className="inline-flex flex-wrap items-center gap-1.5">
                  <AppLink
                    className="text-indigo-600 hover:underline font-medium"
                    to={RouteUtil.populateRouteParams(
                      RouteMap[PageMap.ALERT_EPISODE_VIEW] as Route,
                      {
                        modelId: new ObjectID(item.alertEpisode._id as string),
                      },
                    )}
                  >
                    <span>{episodeLabel}</span>
                  </AppLink>
                  {item.alertEpisode.isFlapping === true ? (
                    <Pill
                      isMinimal={true}
                      tone={PillTone.Warning}
                      text="Flapping"
                    />
                  ) : (
                    <></>
                  )}
                </span>
              );
            },
            getExportValue: (item: Alert): string => {
              if (!item.alertEpisode) {
                return "";
              }
              return (
                item.alertEpisode.episodeNumberWithPrefix ||
                (item.alertEpisode.episodeNumber
                  ? `#${item.alertEpisode.episodeNumber}`
                  : item.alertEpisode.title || "")
              );
            },
          },
          {
            field: {
              labels: {
                name: true,
                color: true,
              },
            },
            title: "Labels",
            type: FieldType.EntityArray,
            hideOnMobile: true,
            // Under the title, where the list folds (Severity).
            hideBelowLargeScreen: true,
            foldInto: "title",

            getElement: (item: Alert): ReactElement => {
              return <LabelsElement labels={item["labels"] || []} />;
            },
          },
          {
            field: {
              _id: true,
            },
            title: "Owners",
            type: FieldType.Element,
            hideOnMobile: true,
            // Under the title, where the list folds (Severity).
            hideBelowLargeScreen: true,
            foldInto: "title",
            getElement: (item: Alert): ReactElement => {
              return (
                <OwnersCell
                  owners={getOwnersForResource(item)}
                  isLoading={isLoadingOwners}
                />
              );
            },
          },
        ]}
      />

      {error && (
        <ConfirmModal
          title={`Error`}
          description={`${error}`}
          errorWhatFailed={
            errorWhatFailed
              ? translator.translateText(errorWhatFailed) || errorWhatFailed
              : undefined
          }
          submitButtonText={"Close"}
          onSubmit={() => {
            return setError("");
          }}
        />
      )}

      {labelBulkActionModals}
      {ownerBulkActionModals}
      {incidentLinkBulkActionModals}
      {episodeBulkActionModals}

      {stateActionModals}
      {severityModals}
    </>
  );
};

export default AlertsTable;
