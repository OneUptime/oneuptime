import LabelsElement from "Common/UI/Components/Label/Labels";
import {
  ARCHIVED_FACET_SELECT,
  getArchivableValueFacetOptions,
} from "../ArchivableValue/ArchivedValueFacetOptions";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import { StateListType } from "Common/Utils/StateOrder";
import AffectedResourcesCell from "../AffectedResources/AffectedResourcesCell";
import { getPreferredAffectedResourceKeys } from "../AffectedResources/AffectedResourceNames";
import ProjectUtil from "Common/UI/Utils/Project";
import IncidentElement from "./Incident";
import AppLink from "../AppLink/AppLink";
import { Black } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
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
import useBulkOwnerActions from "Common/UI/Components/BulkUpdate/BulkOwnerActions";
import useValueChangeActions from "Common/UI/Components/BulkUpdate/ValueChangeActions";
import User from "Common/UI/Utils/User";
import useEventStateActions from "../EventView/useEventStateActions";
import { EventStateKind } from "../EventView/EventStateKinds";
import { isOwnedByViewer } from "../ResourceOwners/OwnedByViewer";
import useBulkAddToEpisodeActions from "../EpisodeMembers/BulkAddToEpisodeActions";
import { INCIDENT_EPISODE_MEMBER_KIND } from "../EpisodeMembers/EpisodeMemberKinds";
import Pill from "Common/UI/Components/Pill/Pill";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import Query from "Common/Types/BaseDatabase/Query";
import Search from "Common/Types/BaseDatabase/Search";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentCustomField from "Common/Models/DatabaseModels/IncidentCustomField";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentStateUtil from "../../Utils/IncidentState";
import IncidentTemplate from "Common/Models/DatabaseModels/IncidentTemplate";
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
import buildAffectedResourcesFacet from "../AffectedResources/buildAffectedResourcesFacet";
import buildStatusPageScopeFacet from "./buildStatusPageScopeFacet";
import useCustomFieldFacets from "../CustomFields/useCustomFieldFacets";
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
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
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
import Dictionary from "Common/Types/Dictionary";
import {
  CreateFromRecordAddress,
  CreatedRecordKind,
  getCreateFromRecordQuery,
} from "../CreateFromRecord/CreateFromRecord";
import NoTemplatesYetModal from "../Template/NoTemplatesYetModal";
import { getRouteWithComposerOpen } from "../EventNotes/EventNotesUtil";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import TableDate from "Common/UI/Components/Table/TableDate";
import { getResolvedAtShown } from "../../Utils/EventDuration";
import { ACTIVE_QUEUE_POLL_INTERVAL_IN_MS } from "Common/UI/Components/ModelTable/LiveRows";
import { INCIDENTS_LIST_URL_STATE_KEY } from "../../Utils/ListUrlStateKeys";

export interface ComponentProps {
  query?: Query<Incident> | undefined;
  noItemsMessage?: string | undefined;
  /*
   * The page's own words for the table's empty state - an all-clear list
   * ("No active incidents") says so here. See EmptyStateOptions.
   */
  emptyState?: EmptyStateOptions | undefined;
  title?: string | undefined;
  description?: string | undefined;
  disableCreate?: boolean | undefined;
  saveFilterProps?: SaveFilterProps | undefined;
  /*
   * The page is where this list lives: it opens with the filters its reader
   * last set on it (useRememberedFilters). Not a record's own tab, whose
   * list is about that record.
   */
  remembersFilters?: boolean | undefined;
  /*
   * The record whose Incidents tab this is - a monitor, a host, a cluster:
   * Declare Incident and Create from Template open the create page with it
   * already picked (Components/CreateFromRecord).
   */
  createFrom?: CreateFromRecordAddress | undefined;
  /*
   * Active triage queue ("Active Incidents"): enables direct 1-click
   * Acknowledge on unacknowledged rows and visibility-aware live refresh.
   */
  isActiveQueue?: boolean | undefined;
  /*
   * Buttons of the page's own, in the card's header before Create from
   * Template and Declare Incident: Active Incidents' All Projects.
   */
  cardButtons?: Array<CardButtonSchema> | undefined;
}

const IncidentsTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [incidentTemplates, setIncidentTemplates] = useState<
    Array<IncidentTemplate>
  >([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  /*
   * What failed, in English (a key), said first in the Error dialog when
   * nobody explained the failure: its title, "Error", names nothing (#7680).
   */
  const [errorWhatFailed, setErrorWhatFailed] = useState<string>("");
  const [showIncidentTemplateModal, setShowIncidentTemplateModal] =
    useState<boolean>(false);
  const [incidentStates, setIncidentStates] = useState<IncidentState[]>([]);
  const [visibleIncidents, setVisibleIncidents] = useState<Array<Incident>>([]);

  /*
   * The project's states that count as resolved: its resolved state and any
   * state placed after it (Common/Utils/ResolvedState).
   */
  const resolvedStateIds: Array<string> = ResolvedStateUtil.getResolvedStateIds(
    {
      list: StateListType.IncidentState,
      states: incidentStates,
    },
  ).map((stateId: ObjectID) => {
    return stateId.toString();
  });

  const isIncidentResolved: (incident: Incident) => boolean = (
    incident: Incident,
  ): boolean => {
    const stateId: string | undefined =
      incident.currentIncidentState?._id?.toString();

    return Boolean(stateId && resolvedStateIds.includes(stateId));
  };

  const resolvedIncidentIds: Array<string> = visibleIncidents
    .filter((incident: Incident) => {
      return isIncidentResolved(incident);
    })
    .map((incident: Incident) => {
      return incident.id?.toString() || "";
    })
    .filter((incidentId: string) => {
      return Boolean(incidentId);
    });

  const {
    endDateByEventId: resolvedAtByIncidentId,
    isLoading: isLoadingIncidentDurations,
  } = useEventTimelineEndDates<IncidentStateTimeline>({
    eventIds: resolvedIncidentIds,
    eventIdField: "incidentId",
    stateIdField: "incidentStateId",
    timelineModelType: IncidentStateTimeline,
    resolvedStateIds: resolvedStateIds,
  });

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<Incident>({ modelType: Incident });

  /*
   * Acknowledge, Resolve and Change State, in each row's ⋯ menu and in Bulk
   * Actions, as the incident's own page offers them (EventView/
   * useEventStateActions).
   */
  const {
    rowActions: stateRowActions,
    bulkActions: stateBulkActions,
    modals: stateActionModals,
  } = useEventStateActions<Incident>({
    kind: EventStateKind.Incident,
    states: incidentStates,
    isInstantRowAcknowledge: props.isActiveQueue,
    getAddNoteRoute: props.isActiveQueue
      ? (incident: Incident): Route | null => {
          if (!incident.id) {
            return null;
          }

          return getRouteWithComposerOpen(
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_VIEW_INTERNAL_NOTE] as Route,
              { modelId: incident.id },
            ),
          );
        }
      : undefined,
  });

  // Change Severity: the incident's Edit form's severity, from the list.
  const {
    rowActions: severityRowActions,
    bulkActions: severityBulkActions,
    modals: severityModals,
  } = useValueChangeActions<Incident, IncidentSeverity>({
    modelType: Incident,
    column: "incidentSeverity",
    idColumn: "incidentSeverityId",
    valueModelType: IncidentSeverity,
    title: "Change Severity",
    fieldTitle: "Severity",
    placeholder: "Choose a severity",
    // The list's own Severity filter wears the same icon.
    icon: IconProp.Fire,
  });

  // Add to Existing Episode / Add to New Episode.
  const { bulkActions: episodeBulkActions, modals: episodeBulkActionModals } =
    useBulkAddToEpisodeActions<Incident>(INCIDENT_EPISODE_MEMBER_KIND);

  const incidentExtraFacets: Array<ResourceFacet> = [
    {
      key: "currentIncidentState",
      label: "State",
      icon: IconProp.Flag,
      isMultiSelect: true,
      searchPlaceholder: "Search states...",
      loadOptions: async (
        projectId: ObjectID,
        searchTerm: string,
      ): Promise<Array<FilterChipDropdownOption>> => {
        const query: Query<IncidentState> = {
          projectId: projectId,
        } as Query<IncidentState>;
        if (searchTerm.trim()) {
          (query as unknown as Record<string, unknown>)["name"] = new Search(
            searchTerm.trim(),
          );
        }
        const result: ListResult<IncidentState> =
          await ModelAPI.getList<IncidentState>({
            modelType: IncidentState,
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
        // Archived states too - old incidents are in them - listed last.
        return getArchivableValueFacetOptions({
          values: result.data,
          toOption: (s: IncidentState): FilterChipDropdownOption => {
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
        const result: ListResult<IncidentState> =
          await ModelAPI.getList<IncidentState>({
            modelType: IncidentState,
            query: {
              projectId: projectId,
              _id: new Includes(values),
            } as Query<IncidentState>,
            limit: values.length,
            skip: 0,
            select: { _id: true, name: true, color: true },
            sort: {},
          });
        return result.data.map((s: IncidentState) => {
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
      key: "incidentSeverity",
      label: "Severity",
      icon: IconProp.Fire,
      isMultiSelect: true,
      searchPlaceholder: "Search severities...",
      loadOptions: async (
        projectId: ObjectID,
        searchTerm: string,
      ): Promise<Array<FilterChipDropdownOption>> => {
        const query: Query<IncidentSeverity> = {
          projectId: projectId,
        } as Query<IncidentSeverity>;
        if (searchTerm.trim()) {
          (query as unknown as Record<string, unknown>)["name"] = new Search(
            searchTerm.trim(),
          );
        }
        const result: ListResult<IncidentSeverity> =
          await ModelAPI.getList<IncidentSeverity>({
            modelType: IncidentSeverity,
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
        // Archived severities too - old incidents have them - listed last.
        return getArchivableValueFacetOptions({
          values: result.data,
          toOption: (s: IncidentSeverity): FilterChipDropdownOption => {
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
        const result: ListResult<IncidentSeverity> =
          await ModelAPI.getList<IncidentSeverity>({
            modelType: IncidentSeverity,
            query: {
              projectId: projectId,
              _id: new Includes(values),
            } as Query<IncidentSeverity>,
            limit: values.length,
            skip: 0,
            select: { _id: true, name: true, color: true },
            sort: {},
          });
        return result.data.map((s: IncidentSeverity) => {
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
    buildAffectedResourcesFacet<Incident>({
      parentModelType: Incident,
      // Burn rate incidents are linked to the SLO that declared them.
      includeServiceLevelObjective: true,
      includeCloudResource: true,
      includeNetworkDevice: true,
    }),
    // Incidents limited to some status pages (Incident.statusPages).
    buildStatusPageScopeFacet(),
    getAcknowledgedByFacet(),
  ];

  /*
   * One chip per custom field this project has defined, appended after the
   * built-in ones. They arrive a render or two late (the definitions are
   * fetched), which is what `areFacetsLoading` below tells the bar.
   */
  const { facets: customFieldFacets, isLoading: areCustomFieldFacetsLoading } =
    useCustomFieldFacets({ customFieldsModelType: IncidentCustomField });

  /*
   * One namespace for everything this table mirrors into the URL, so the
   * column filters (persisted by ModelTable) and the facet chips (persisted
   * by useResourceOwners) always travel together. Falls back to a stable
   * per-table id for the pages that embed this table without saved views.
   */
  const tableUrlStateKey: string =
    props.saveFilterProps?.tableId || INCIDENTS_LIST_URL_STATE_KEY;

  // Before anything below reads the list's filters from its address.
  useRememberedFilters(
    props.remembersFilters ? { listKey: tableUrlStateKey } : null,
  );

  const {
    getOwnersForResource,
    isLoadingOwners,
    onResourcesFetched,
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<Incident>({
    persistKey: tableUrlStateKey,
    ownerUserModelType: IncidentOwnerUser,
    ownerTeamModelType: IncidentOwnerTeam,
    resourceIdField: "incidentId",
    showLabelsFacet: true,
    extraFacets: [...incidentExtraFacets, ...customFieldFacets],
    areFacetsLoading: areCustomFieldFacetsLoading,
  });

  const preferredAffectedResourceKeys: Array<string> =
    getPreferredAffectedResourceKeys(facetSaveState);

  /*
   * Assign to Me and Add Owner in each row's ⋯ menu, and Assign to Me in
   * Bulk Actions beside Add and Remove Owner: the incident's owners are who
   * is on it. A row the viewer owns already is not offered Assign to Me.
   */
  const {
    bulkActions: ownerBulkActions,
    rowActions: ownerRowActions,
    modals: ownerBulkActionModals,
  } = useBulkOwnerActions<Incident>({
    ownerUserModelType: IncidentOwnerUser,
    ownerTeamModelType: IncidentOwnerTeam,
    resourceIdField: "incidentId",
    offerAssignToMeInBulk: true,
    isOwnedByMe: (incident: Incident): boolean | undefined => {
      return isOwnedByViewer({
        owners: getOwnersForResource(incident),
        viewerId: User.getUserId(),
      });
    },
  });

  /*
   * The project's incident states, as an incident's page draws them, through the
   * cache (#12706): going from the list to an incident and back reads them once
   * a minute, one entry shared with the incident's page. The Incident States
   * settings page drops them when it changes one.
   */
  useEffect(() => {
    const fetchIncidentStates: () => Promise<void> =
      async (): Promise<void> => {
        try {
          setIncidentStates(
            await IncidentStateUtil.getIncidentStatesToDraw(
              ProjectUtil.getCurrentProjectId(),
            ),
          );
        } catch (err) {
          setErrorWhatFailed(
            translationKey("The incident states could not be loaded."),
          );
          setError(API.getFriendlyMessage(err));
        }
      };

    fetchIncidentStates();
  }, []);

  const fetchIncidentTemplates: () => Promise<void> =
    async (): Promise<void> => {
      setError("");
      setIsLoading(true);

      try {
        const listResult: ListResult<IncidentTemplate> =
          await ModelAPI.getList<IncidentTemplate>({
            modelType: IncidentTemplate,
            query: {},
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              templateName: true,
              _id: true,
            },
            sort: {},
          });

        setIncidentTemplates(listResult.data);
      } catch (err) {
        setErrorWhatFailed(
          translationKey("The incident templates could not be loaded."),
        );
        setError(API.getFriendlyMessage(err));
      }

      setIsLoading(false);
    };

  let cardbuttons: Array<CardButtonSchema> = [];

  // The record this tab belongs to, in the create page's address.
  const createQuery: Dictionary<string> = getCreateFromRecordQuery(
    CreatedRecordKind.Incident,
    props.createFrom,
  );

  if (!props.disableCreate) {
    /*
     * Both buttons route to the incident create page instead of the table's
     * built in create modal, so ModelTable's permission gate never sees them.
     * Gate them here or a viewer walks the whole flow and is refused at the
     * end (issue #3306).
     */
    cardbuttons = [
      PermissionGate.gateCardButton(
        {
          title: "Create from Template",
          icon: IconProp.Template,
          buttonStyle: ButtonStyleType.OUTLINE,
          onClick: async (): Promise<void> => {
            setShowIncidentTemplateModal(true);
            await fetchIncidentTemplates();
          },
        },
        new Incident(),
        ModelAction.Create,
      ),
      PermissionGate.gateCardButton(
        {
          title: "Declare Incident",
          onClick: () => {
            Navigation.navigate(
              RouteUtil.getPageRoute(PageMap.INCIDENT_CREATE, {
                query: createQuery,
              }),
            );
          },
          buttonStyle: ButtonStyleType.NORMAL,
          icon: IconProp.Add,
        },
        new Incident(),
        ModelAction.Create,
      ),
    ].filter((button: CardButtonSchema | null): boolean => {
      return button !== null;
    }) as Array<CardButtonSchema>;
  }

  return (
    <>
      <ModelTable<Incident>
        name="Incidents"
        userPreferencesKey="incidents-table"
        customFieldsModelType={IncidentCustomField}
        bulkActions={{
          buttons: [
            ...stateBulkActions,
            ...severityBulkActions,
            ...ownerBulkActions,
            ...labelBulkActions,
            ...episodeBulkActions,
            ModalTableBulkDefaultActions.Delete,
          ],
          /*
           * An incident's delete takes its own metrics with it, and gives
           * its monitors back only once no other open incident holds them -
           * asked again by every delete: several are deleted at once.
           */
          deleteConcurrency: BULK_ACTION_CONCURRENCY,
        }}
        actionButtons={[
          ...stateRowActions,
          ...severityRowActions,
          ...ownerRowActions,
        ]}
        modelType={Incident}
        saveFilterProps={props.saveFilterProps}
        urlStateKey={tableUrlStateKey}
        id="incidents-table"
        isDeleteable={true}
        showCreateForm={false}
        topContent={filterBar}
        emptyState={{ ...props.emptyState, ...facetEmptyState }}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        query={mergeFiltersIntoQuery(props.query)}
        onFetchSuccess={(
          data: Array<Incident>,
          _totalCount: number,
          read?: ModelTableRead,
        ) => {
          setVisibleIncidents(data);
          // The list's own reads keep recent owners of the same rows (#12431).
          onResourcesFetched(data, { isBackground: read?.isBackground });
        }}
        isEditable={false}
        isCreateable={false}
        isViewable={true}
        cardProps={{
          title: props.title || "Incidents",
          buttons: [...(props.cardButtons || []), ...cardbuttons],
          description:
            props.description ||
            "An incident is a problem that affects your users, like an outage or a slowdown. Declare one to page on-call, track the fix and update your status page.",
        }}
        createVerb="Declare"
        noItemsMessage={props.noItemsMessage}
        showRefreshButton={true}
        livePollIntervalInMs={
          props.isActiveQueue ? ACTIVE_QUEUE_POLL_INTERVAL_IN_MS : undefined
        }
        searchableFields={["title", "description"]}
        showViewIdButton={true}
        viewPageRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.INCIDENTS]!,
        )}
        filters={[
          {
            title: "Incident ID",
            type: FieldType.Text,
            field: {
              _id: true,
            },
          },
          {
            title: "Incident Number",
            type: FieldType.Number,
            field: {
              incidentNumber: true,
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
              declaredAt: true,
            },
            title: "Declared",
            type: FieldType.Date,
          },
        ]}
        selectMoreFields={{
          incidentNumberWithPrefix: true,
          isPrivate: true,
          linkedAlertCount: true,
          // Change State offers a row the states for its labels.
          labels: {
            _id: true,
          },
          /*
           * The Resources Affected column lists several M2M relations under one
           * `field` block, but BaseModelTable only auto-selects the FIRST key
           * of each column.field. Include the remaining relations explicitly
           * so all attached resources actually load.
           */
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
           * can read incidents but not SLOs.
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
              incidentNumber: true,
            },
            title: "Incident Number",
            type: FieldType.Text,
            getElement: (item: Incident): ReactElement => {
              if (!item.incidentNumber) {
                return <TableEmptyValue />;
              }

              const numberLabel: string =
                item.incidentNumberWithPrefix || `#${item.incidentNumber}`;

              const numberContent: ReactElement = item._id ? (
                <AppLink
                  className="hover:underline"
                  to={RouteUtil.populateRouteParams(
                    RouteMap[PageMap.INCIDENT_VIEW] as Route,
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
                        "Private incident — visible only to its owners, Project Admins, and Project Owners",
                      )}
                      className="inline-flex items-center gap-1 ml-2 px-1.5 py-0.5 rounded text-xs font-medium bg-red-50 text-red-700 border border-red-200 align-middle"
                    >
                      <Icon icon={IconProp.Lock} className="w-3 h-3" />
                      {translator.translateText("Private")}
                    </span>
                  )}
                  {typeof item.linkedAlertCount === "number" &&
                    item.linkedAlertCount > 0 &&
                    item._id && (
                      <AppLink
                        to={RouteUtil.populateRouteParams(
                          RouteMap[PageMap.INCIDENT_VIEW_ALERTS] as Route,
                          {
                            modelId: new ObjectID(item._id as string),
                          },
                        )}
                        className="inline-flex items-center gap-1 ml-2 px-1.5 py-0.5 rounded text-xs font-medium bg-amber-50 text-amber-800 border border-amber-200 hover:bg-amber-100 align-middle"
                        title={translator.translateText(
                          "View alerts linked to this incident",
                        )}
                      >
                        <Icon icon={IconProp.Link} className="w-3 h-3" />
                        <span>
                          {item.linkedAlertCount === 1
                            ? translator.translateText("1 Alert")
                            : translator.translateTemplate("{{count}} Alerts", {
                                count: item.linkedAlertCount,
                              })}
                        </span>
                      </AppLink>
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

            getElement: (item: Incident): ReactElement => {
              return <IncidentElement incident={item} />;
            },
          },
          {
            field: {
              currentIncidentState: {
                _id: true,
                name: true,
                color: true,
                isAcknowledgedState: true,
              },
            },
            title: "State",
            type: FieldType.Entity,

            getElement: (item: Incident): ReactElement => {
              if (item["currentIncidentState"]) {
                return (
                  <Pill
                    isMinimal={true}
                    color={item.currentIncidentState.color || Black}
                    text={item.currentIncidentState.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.IncidentState,
                      item.currentIncidentState.name,
                    )}
                  />
                );
              }

              return <></>;
            },
          },
          {
            field: {
              incidentSeverity: {
                _id: true,
                name: true,
                color: true,
              },
            },

            title: "Severity",
            type: FieldType.Entity,
            /*
             * On a phone's card too, under the state, as the alerts list
             * draws it: how bad an incident is decides who opens it first,
             * and the card left it out (#9011).
             *
             * Where the list does not fit its card - beside the side menu up
             * to about 1600px - the severity sits under the state, and the
             * duration under when it was declared, the labels and owners
             * under the title: every value of the row kept, the row's View
             * in sight (TableFit). A table of nine columns ran 560px past
             * its card at 1280px.
             */
            hideBelowLargeScreen: true,
            foldInto: "currentIncidentState",
            getElement: (item: Incident): ReactElement => {
              if (item["incidentSeverity"]) {
                return (
                  <Pill
                    isMinimal={true}
                    color={item.incidentSeverity.color || Black}
                    text={item.incidentSeverity.name || "Unknown"}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.IncidentSeverity,
                      item.incidentSeverity.name,
                    )}
                  />
                );
              }

              return <></>;
            },
          },
          {
            /*
             * Who has it in hand, as the alerts list says it (#21627), and
             * since when under the pointer: read from the incident itself
             * (Acknowledger). Where the list has no room for one more column
             * it is the first to go under another, so the list keeps every
             * column it had there.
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
            foldInto: "currentIncidentState",
            foldsFirst: true,
            showTitleWhenFolded: (item: Incident): boolean => {
              return !isStateSayingAcknowledged(item);
            },
            getElement: (item: Incident): ReactElement => {
              return getAcknowledgedByElement(item);
            },
            getExportValue: (item: Incident): string => {
              return getAcknowledgedByExportValue(item, translator);
            },
          },
          {
            /*
             * One "Affected Resources" cell — mirrors the form's single
             * picker. Pulls monitors + hosts + k8s + docker in one selection
             * so the row shows whatever the user actually attached. Named
             * as the alerts list, the incident's own card and the list's
             * filter chip name it: the column said "Resources Affected"
             * under a chip that said "Affected Resources".
             */
            field: {
              monitors: {
                name: true,
                _id: true,
                projectId: true,
              },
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
            },
            title: "Affected Resources",
            type: FieldType.EntityArray,

            getElement: (item: Incident): ReactElement => {
              return (
                <AffectedResourcesCell
                  monitors={item.monitors || []}
                  hosts={item.hosts || []}
                  networkDevices={item.networkDevices || []}
                  kubernetesClusters={item.kubernetesClusters || []}
                  dockerHosts={item.dockerHosts || []}
                  podmanHosts={item.podmanHosts || []}
                  proxmoxClusters={item.proxmoxClusters || []}
                  openStackClouds={item.openStackClouds || []}
                  vmwareVCenters={item.vmwareVCenters || []}
                  xcpNgPools={item.xcpNgPools || []}
                  cephClusters={item.cephClusters || []}
                  storageArrays={item.storageArrays || []}
                  dockerSwarmClusters={item.dockerSwarmClusters || []}
                  iotFleets={item.iotFleets || []}
                  databaseServers={item.databaseServers || []}
                  cloudResources={item.cloudResources || []}
                  services={item.services || []}
                  serviceLevelObjectives={item.serviceLevelObjectives || []}
                  preferredResourceKeys={preferredAffectedResourceKeys}
                />
              );
            },
          },
          {
            field: {
              declaredAt: true,
            },
            title: "Declared",
            type: FieldType.DateTime,
            hideOnMobile: true,
          },
          {
            /*
             * When it was resolved (#13650): the start of its run of resolved
             * states, read with its Duration's, so it costs no request of its
             * own. Off until someone switches it on under Columns, so the
             * list is as wide as it was; then under when it was declared
             * where the list folds. Not a field of the incident, so not
             * sorted by, and not exported: an export can hold every page's
             * rows, and these times are read for this page's alone. A date,
             * kept whole as Declared's is: never cut short in a column of
             * its own, and on one line under Declared's - "Resolved" before
             * it, or above it where the two do not fit on one.
             */
            id: "resolvedAt",
            field: {
              declaredAt: true,
            },
            title: "Resolved",
            type: FieldType.DateTime,
            isHiddenByDefault: true,
            disableSort: true,
            disableCsvExport: true,
            hideBelowLargeScreen: true,
            foldInto: "declaredAt",
            showTitleWhenFolded: true,
            getElement: (item: Incident): ReactElement => {
              const incidentId: string = item.id?.toString() || "";
              const resolvedAt: Date | undefined = getResolvedAtShown({
                isResolved: isIncidentResolved(item),
                isLoading: isLoadingIncidentDurations,
                resolvedAt: incidentId
                  ? resolvedAtByIncidentId[incidentId]
                  : undefined,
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
              declaredAt: true,
            },
            title: "Duration",
            type: FieldType.Element,
            disableSort: true,
            disableCsvExport: true,
            // Under when it was declared, where the list folds (Severity).
            hideBelowLargeScreen: true,
            foldInto: "declaredAt",
            getElement: (item: Incident): ReactElement => {
              const incidentId: string = item.id?.toString() || "";
              const isResolved: boolean = isIncidentResolved(item);
              const resolvedAt: Date | undefined = incidentId
                ? resolvedAtByIncidentId[incidentId]
                : undefined;

              if (
                !item.declaredAt ||
                (isResolved && (isLoadingIncidentDurations || !resolvedAt))
              ) {
                return <TableEmptyValue />;
              }

              return (
                <LiveDuration
                  startDate={item.declaredAt}
                  endDate={isResolved ? resolvedAt : undefined}
                  isCompact={true}
                />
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

            getElement: (item: Incident): ReactElement => {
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
            getElement: (item: Incident): ReactElement => {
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

      {incidentTemplates.length === 0 &&
        showIncidentTemplateModal &&
        !isLoading && (
          <NoTemplatesYetModal
            title="No Incident Templates"
            description="This project has no incident templates yet. Create them in Incidents → Settings → Templates & Notes."
            templatesRoute={RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES] as Route,
            )}
            onClose={() => {
              setShowIncidentTemplateModal(false);
            }}
          />
        )}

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

      {showIncidentTemplateModal && incidentTemplates.length > 0 ? (
        <BasicFormModal<JSONObject>
          title="Create Incident from Template"
          isLoading={isLoading}
          submitButtonText="Create from Template"
          onClose={() => {
            setShowIncidentTemplateModal(false);
            setIsLoading(false);
          }}
          onSubmit={async (data: JSONObject) => {
            const incidentTemplateId: ObjectID = data[
              "incidentTemplateId"
            ] as ObjectID;

            // The declare page, filled in from the template.
            Navigation.navigate(
              RouteUtil.getPageRoute(PageMap.INCIDENT_CREATE, {
                query: {
                  ...createQuery,
                  incidentTemplateId: incidentTemplateId.toString(),
                },
              }),
            );
          }}
          formProps={{
            initialValues: {},
            fields: [
              {
                field: {
                  incidentTemplateId: true,
                },
                title: "Select Incident Template",
                description:
                  "Select an incident template to create an incident from.",
                fieldType: FormFieldSchemaType.Dropdown,
                dropdownOptions: DropdownUtil.getDropdownOptionsFromEntityArray(
                  {
                    array: incidentTemplates,
                    labelField: "templateName",
                    valueField: "_id",
                  },
                ),
                required: true,
                placeholder: "Select Template",
              },
            ],
          }}
        />
      ) : (
        <> </>
      )}

      {labelBulkActionModals}
      {ownerBulkActionModals}
      {episodeBulkActionModals}

      {stateActionModals}
      {severityModals}
    </>
  );
};

export default IncidentsTable;
