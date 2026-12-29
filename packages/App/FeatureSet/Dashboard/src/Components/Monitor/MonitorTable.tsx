import LabelsElement from "Common/UI/Components/Label/Labels";
import {
  ARCHIVED_FACET_SELECT,
  getArchivableValueFacetOptions,
} from "../ArchivableValue/ArchivedValueFacetOptions";
import MonitorTypeUtil from "../../Utils/MonitorType";
import ProjectUtil from "Common/UI/Utils/Project";

import { Black } from "Common/Types/BrandColors";
import MonitorRowStatusUtil, {
  MonitorRowStatus,
} from "Common/Utils/Monitor/MonitorRowStatus";
import { STARTING_STATUS_SELECT } from "Common/Utils/Monitor/MonitorFirstCheck";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import {
  BulkActionButtonSchema,
  BulkActionOnClickProps,
} from "Common/UI/Components/BulkUpdate/BulkUpdateForm";
import {
  BulkMonitorProbeChangeMode,
  runBulkMonitorProbeChange,
} from "./BulkMonitorProbeChange";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import {
  ModalTableBulkDefaultActions,
  ModelTableRead,
  SaveFilterProps,
} from "Common/UI/Components/ModelTable/BaseModelTable";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import EmptyStateOptions from "Common/UI/Components/ModelTable/EmptyStateOptions";
import Column from "Common/UI/Components/ModelTable/Column";
import useBulkLabelActions from "Common/UI/Components/BulkUpdate/BulkLabelActions";
import useCustomFieldFacets from "../CustomFields/useCustomFieldFacets";
import useBulkOwnerActions from "Common/UI/Components/BulkUpdate/BulkOwnerActions";
import useBulkArchiveActions from "Common/UI/Components/BulkUpdate/BulkArchiveActions";
import {
  UsedByListActions,
  getUsedByListActions,
} from "../UsedBy/UsedByListActions";
import { UsedByRecordKind } from "Common/Types/UsedBy/UsedBy";
import {
  DISABLE_SWITCH_ACTION,
  ENABLE_SWITCH_ACTION,
  SwitchActionsResult,
  useSwitchActions,
} from "Common/UI/Components/BulkUpdate/BulkSwitchActions";
import { ModelSwitchConfirmation } from "Common/UI/Components/ModelSwitch/ModelSwitchRow";
import { getTurnOffMonitoringConfirmation } from "./MonitoringCard";
import {
  ARCHIVE_INSTEAD_OF_DELETE,
  MONITOR_ARCHIVE_COPY,
} from "../Archive/ResourceArchiveCopy";
import { getArchivedColumns } from "../Archive/ArchivedColumns";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import FieldType from "Common/UI/Components/Types/FieldType";
import Query from "Common/Types/BaseDatabase/Query";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorCustomField from "Common/Models/DatabaseModels/MonitorCustomField";
import MonitorOwnerTeam from "Common/Models/DatabaseModels/MonitorOwnerTeam";
import MonitorOwnerUser from "Common/Models/DatabaseModels/MonitorOwnerUser";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import MonitorTemplate from "Common/Models/DatabaseModels/MonitorTemplate";
import Probe from "Common/Models/DatabaseModels/Probe";
import useRememberedFilters from "Common/UI/Hooks/useRememberedFilters";
import React, {
  FunctionComponent,
  ReactElement,
  useState,
  useEffect,
} from "react";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import MonitorDuplicatePlan from "../../Utils/DuplicatePlans/MonitorDuplicatePlan";
import PageMap from "../../Utils/PageMap";
import MonitorElement from "./Monitor";
import MonitorTemplateElement from "./MonitorTemplateElement";
import MonitorTypeTitle from "./MonitorTypeTitle";
import {
  MONITOR_TEMPLATE_FACET_KEY,
  MONITOR_TEMPLATE_FACET_QUERY_FIELD,
  buildMonitorTemplateFacetQuery,
  isQueryScopedToMonitorTemplate,
  isQueryScopedToNetworkSite,
} from "./MonitorFacets";
import { MONITOR_SITE_FACET } from "./MonitorSiteFacet";
import {
  MONITOR_SITE_FIELD_TITLE,
  canReadMonitorSite,
} from "./MonitorSiteField";
import NetworkSiteElement from "../NetworkSite/NetworkSiteElement";
import OwnersCell from "../ResourceOwners/OwnersCell";
import useResourceOwners, {
  ResourceFacet,
  buildEntityFacetQuery,
  buildEnumFacetQuery,
} from "../ResourceOwners/useResourceOwners";
import {
  FilterChipDropdownOption,
  FilterOperator,
} from "../ResourceOwners/FilterChipDropdown";
import Includes from "Common/Types/BaseDatabase/Includes";
import Search from "Common/Types/BaseDatabase/Search";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ActionButtonSchema, {
  RowActionConfirmation,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import { CardButtonSchema } from "Common/UI/Components/Card/Card";
import Navigation from "Common/UI/Utils/Navigation";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import ObjectID from "Common/Types/ObjectID";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import ProbeUtil from "../../Utils/Probe";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useMonitorTemplateBulkActions from "./TemplateChange/useMonitorTemplateBulkActions";
import useBulkMonitorSiteActions from "./useBulkMonitorSiteActions";
import useIsMonitorSiteOffered from "./useIsMonitorSiteOffered";
import { MonitorTemplateChangeDialogTemplate } from "./TemplateChange/MonitorTemplateChangeDialog";
import MonitorStatusSummaryCards from "./MonitorStatusSummaryCards";
import {
  applyMonitorStatusSummaryTile,
  MONITOR_MONITORING_FACET,
  MonitorStatusBuckets,
  MonitorStatusSummaryTile,
  shouldShowMonitorStatusSummary,
} from "./MonitorStatusSummaryTiles";
import { MonitorRowTelemetry } from "./MonitorListTelemetry";
import useMonitorListTelemetry, {
  UseMonitorListTelemetryResult,
} from "./useMonitorListTelemetry";
import RelativeTime from "../EpisodeView/RelativeTime";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { formatMilliseconds } from "Common/Utils/Milliseconds";
import { MONITORS_LIST_URL_STATE_KEY } from "../../Utils/ListUrlStateKeys";

export interface ComponentProps {
  query?: Query<Monitor> | undefined;
  noItemsMessage?: string | undefined;
  /*
   * The page's own words for the table's empty state - an all-clear list
   * ("No active incidents") says so here. See EmptyStateOptions.
   */
  emptyState?: EmptyStateOptions | undefined;
  title?: string | undefined;
  description?: string | undefined;
  disableCreate?: boolean | undefined;
  actionButtons?: Array<ActionButtonSchema<Monitor>> | undefined;
  cardButtons?: Array<CardButtonSchema> | undefined;
  saveFilterProps?: SaveFilterProps | undefined;
  /*
   * The page is where this list lives: it opens with the filters its reader
   * last set on it (useRememberedFilters). Not a record's own tab, whose
   * list is about that record.
   */
  remembersFilters?: boolean | undefined;
  videoLink?: Route | URL | undefined;
  refreshToggle?: string | undefined;
  /*
   * The Archived page. Lists archived monitors only, offers Unarchive as its
   * bulk action, and ends with when and by whom each was archived. Every
   * other mount lists live monitors only: archived ones are not checked, so
   * their frozen status would otherwise sit in "Not Operational", "Disabled"
   * and every other list as if it were current.
   */
  isArchivedView?: boolean | undefined;
  /*
   * Whether a monitor can be deleted from this list - in each row's ⋯ menu
   * and in Bulk Actions. On by default: every list of monitors is one of the
   * places a monitor is deleted from. Off where the list is another
   * resource's members (a monitor group's monitors, whose row action is
   * Remove): deleting there would take the monitor out of every group,
   * status page and SLO it is on, not only out of this one.
   */
  isDeleteable?: boolean | undefined;
  /*
   * The template this list is of - its Linked Monitors - for its bulk
   * actions: Move to Another Template and Unlink from Template. Every other
   * list offers Link to Template and Unlink from Template (issues #11260,
   * #11266).
   */
  linkedToTemplate?: MonitorTemplateChangeDialogTemplate | undefined;
  /*
   * A dialog of the template bulk actions closed: a change it started may
   * still run, and the page shows it (MonitorTemplateChangesNotice, #11454).
   */
  onTemplateChangeDialogClosed?: (() => void) | undefined;
  /*
   * Whether to show the fleet status summary strip above the table. Enabled
   * by default on unscoped live monitor lists and hidden automatically on
   * archived or pre-filtered status pages.
   */
  showStatusSummary?: boolean | undefined;
}

const MonitorsTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [probes, setProbes] = useState<Array<Probe>>([]);
  const [showAddProbesModal, setShowAddProbesModal] = useState<boolean>(false);
  const [showRemoveProbesModal, setShowRemoveProbesModal] =
    useState<boolean>(false);
  const [bulkActionProps, setBulkActionProps] =
    useState<BulkActionOnClickProps<Monitor> | null>(null);

  /*
   * The template page's own Linked Monitors table is this table, scoped by
   * `monitorTemplateId`. There, a Template chip would not narrow that scope —
   * `mergeFiltersIntoQuery` builds one object, so the chip would overwrite it —
   * and the column would repeat one value down every row. Read off the query
   * rather than off a prop, so a caller that scopes the table cannot forget it.
   */
  const isScopedToTemplate: boolean = isQueryScopedToMonitorTemplate(
    props.query,
  );

  /*
   * A network site's Monitors page is this table scoped by `siteId` (issue
   * #22009), without the Network Site chip and column for the same reasons.
   * Neither is drawn for a reader who may not see where a monitor is, nor in
   * a project that does not use Network - where the chip still shows once an
   * address, a saved view or the remembered filters set it.
   */
  const canReadSite: boolean = canReadMonitorSite();
  const isSiteOffered: boolean = useIsMonitorSiteOffered();
  const isScopedToSite: boolean = isQueryScopedToNetworkSite(props.query);
  const siteFacets: Array<ResourceFacet> =
    canReadSite && !isScopedToSite
      ? [{ ...MONITOR_SITE_FACET, isShownOnlyWhenSet: !isSiteOffered }]
      : [];

  const isArchivedView: boolean = Boolean(props.isArchivedView);

  const showStatusSummary: boolean = shouldShowMonitorStatusSummary({
    query: props.query,
    isArchivedView: isArchivedView,
    showStatusSummary: props.showStatusSummary,
  });

  const currentProjectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  const {
    getTelemetryForMonitor,
    isTelemetryLoadingForMonitor,
    onMonitorsFetched,
  }: UseMonitorListTelemetryResult = useMonitorListTelemetry();

  /*
   * The archive state is part of every mount's scope, set here rather than by
   * each page, so a new page built on this table cannot forget it.
   */
  const scopedQuery: Query<Monitor> = {
    ...(props.query || {}),
    isArchived: isArchivedView,
  } as Query<Monitor>;

  /*
   * A row's Delete and Archive, and the bulk ones, say what still uses the
   * monitors first: status pages, SLOs, rules that name them (#7435).
   */
  const usedBy: UsedByListActions<Monitor> = getUsedByListActions<Monitor>(
    UsedByRecordKind.Monitor,
  );

  const {
    archiveBulkActions,
    unarchiveBulkActions,
    archiveRowActions,
    unarchiveRowActions,
  } = useBulkArchiveActions<Monitor>({
    modelType: Monitor,
    singularName: MONITOR_ARCHIVE_COPY.singularName,
    pluralName: MONITOR_ARCHIVE_COPY.pluralName,
    archiveConfirmMessage: MONITOR_ARCHIVE_COPY.bulkArchiveConfirmMessage,
    unarchiveConfirmMessage: MONITOR_ARCHIVE_COPY.bulkUnarchiveConfirmMessage,
    archiveConfirmDetails: usedBy.archiveConfirmDetails,
    getArchiveConfirmationDetails: usedBy.getArchiveConfirmationDetails,
  });

  /*
   * Enable and Disable (the shared bulk switch, as on every list that turns
   * its records on and off). A monitor's switch is the other way round -
   * Disable Monitoring on - so Enable writes false and Disable true. The
   * list reads disableActiveMonitoring (selectMoreFields below), so a
   * monitor already in the state asked for is left alone and listed.
   */
  const {
    bulkActions: monitorSwitchBulkActions,
    rowActions: monitorSwitchRowActions,
  }: SwitchActionsResult<Monitor> = useSwitchActions<Monitor>({
    modelType: Monitor,
    column: "disableActiveMonitoring",
    actions: [
      { ...ENABLE_SWITCH_ACTION, value: false },
      { ...DISABLE_SWITCH_ACTION, value: true },
    ],
    /*
     * A row's Disable asks what the monitor's own Monitoring switch asks
     * before monitoring is turned off (MonitoringCard), naming the monitor;
     * Enable turns it on at once, as that switch does.
     */
    getRowConfirmation: (data: {
      value: boolean;
      item: Monitor;
      name: string;
    }): RowActionConfirmation | undefined => {
      // Disable Monitoring on is monitoring turned off.
      const confirmation: ModelSwitchConfirmation | undefined =
        getTurnOffMonitoringConfirmation(!data.value);

      if (!confirmation) {
        return undefined;
      }

      return {
        title: confirmation.title,
        description: confirmation.description,
        submitButtonText: confirmation.submitButtonText,
        submitButtonType: confirmation.submitButtonType,
        details: (
          <p
            data-testid="row-switch-name"
            className="break-words text-sm font-semibold text-gray-900"
          >
            {data.name}
          </p>
        ),
      };
    },
  });

  const monitorTemplateFacet: ResourceFacet = {
    key: MONITOR_TEMPLATE_FACET_KEY,
    queryField: MONITOR_TEMPLATE_FACET_QUERY_FIELD,
    label: "Template",
    icon: IconProp.Template,
    isMultiSelect: true,
    searchPlaceholder: "Search templates...",
    /*
     * "is empty" is the one that earns its place: it lists every monitor that
     * came from no template — the rows the Template column shows as "—", and
     * the ones a template rollout has not reached.
     */
    supportedOperators: ["is", "is_not", "is_empty", "is_not_empty"],
    loadOptions: async (
      projectId: ObjectID,
      searchTerm: string,
    ): Promise<Array<FilterChipDropdownOption>> => {
      const query: Query<MonitorTemplate> = {
        projectId: projectId,
      } as Query<MonitorTemplate>;

      if (searchTerm.trim()) {
        (query as unknown as Record<string, unknown>)["templateName"] =
          new Search(searchTerm.trim());
      }

      const result: ListResult<MonitorTemplate> =
        await ModelAPI.getList<MonitorTemplate>({
          modelType: MonitorTemplate,
          query: query,
          limit: 50,
          skip: 0,
          select: { _id: true, templateName: true },
          sort: { templateName: SortOrder.Ascending },
        });

      return result.data.map((template: MonitorTemplate) => {
        return {
          value: template.id?.toString() || "",
          label: template.templateName?.toString() || "",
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

      const result: ListResult<MonitorTemplate> =
        await ModelAPI.getList<MonitorTemplate>({
          modelType: MonitorTemplate,
          query: {
            projectId: projectId,
            _id: new Includes(values),
          } as Query<MonitorTemplate>,
          limit: values.length,
          skip: 0,
          select: { _id: true, templateName: true },
          sort: {},
        });

      return result.data.map((template: MonitorTemplate) => {
        return {
          value: template.id?.toString() || "",
          label: template.templateName?.toString() || "",
        };
      });
    },
    toQueryValue: (
      values: Array<string>,
      operator: FilterOperator,
    ): unknown => {
      return buildMonitorTemplateFacetQuery(values, operator);
    },
  };

  /*
   * Paired with the chip above: the column answers "which template is this
   * monitor on", the chip answers "which monitors are on that template", and
   * the answer to the second is what a user does after editing a template.
   *
   * Off by default, because most monitors are not created from a template at
   * all, so on a typical project this column is a stripe of dashes crowding
   * out status and labels - the columns people actually open this list for.
   * The chip covers the same ground for the projects that do use templates,
   * and the picker turns the column back on.
   *
   * A stored layout only protects the viewers who arranged THIS column:
   * `order` listing it beats isHiddenByDefault (see
   * ColumnPreference.getCustomizableColumns), but a layout saved before
   * #3491 added the column names it nowhere, so it falls through to this
   * default and the column is off. That is everyone who customized the table
   * before that release - the intended outcome, since they never had the
   * column to lose, but not the same thing as "only affects people who never
   * opened the picker".
   */
  const monitorTemplateColumn: Column<Monitor> = {
    field: {
      monitorTemplate: {
        _id: true,
        templateName: true,
      },
    },
    title: "Template",
    type: FieldType.Entity,
    /*
     * Deliberately NOT hideOnMobile. The two flags look complementary and are
     * not: `hideOnMobile` is enforced at render (Table/TableHeader and
     * Table/TableRow drop the column), while the picker knows nothing about
     * it. Carrying both would let a phone viewer tick "Template", watch the
     * shown-columns count go up, and get no column - and the picker is the
     * only way back to a column that ships hidden. isHiddenByDefault already
     * buys the screen space hideOnMobile was here for.
     */
    isHiddenByDefault: true,
    description: "The monitor template this monitor is linked to, if any.",
    getElement: (item: Monitor): ReactElement => {
      return <MonitorTemplateElement monitorTemplate={item.monitorTemplate} />;
    },
    getExportValue: (item: Monitor): string => {
      return item.monitorTemplate?.templateName || "";
    },
  };

  /*
   * Off by default like Template: most monitors are at no network site, and
   * the ones that are say so on their own page.
   */
  const monitorSiteColumn: Column<Monitor> = {
    field: {
      site: {
        _id: true,
        name: true,
      },
    },
    title: MONITOR_SITE_FIELD_TITLE,
    type: FieldType.Entity,
    isHiddenByDefault: true,
    description: "The network site this monitor is at, if any.",
    getElement: (item: Monitor): ReactElement => {
      return item.site?._id ? (
        <NetworkSiteElement networkSite={item.site} />
      ) : (
        <TableEmptyValue />
      );
    },
    getExportValue: (item: Monitor): string => {
      return item.site?.name || "";
    },
  };

  const monitorExtraFacets: Array<ResourceFacet> = [
    {
      key: "currentMonitorStatus",
      label: "Status",
      icon: IconProp.Heartbeat,
      isMultiSelect: true,
      searchPlaceholder: "Search statuses...",
      loadOptions: async (
        projectId: ObjectID,
        searchTerm: string,
      ): Promise<Array<FilterChipDropdownOption>> => {
        const query: Query<MonitorStatus> = {
          projectId: projectId,
        } as Query<MonitorStatus>;
        if (searchTerm.trim()) {
          (query as unknown as Record<string, unknown>)["name"] = new Search(
            searchTerm.trim(),
          );
        }
        const result: ListResult<MonitorStatus> =
          await ModelAPI.getList<MonitorStatus>({
            modelType: MonitorStatus,
            query: query,
            limit: 50,
            skip: 0,
            select: {
              _id: true,
              name: true,
              priority: true,
              color: true,
              ...ARCHIVED_FACET_SELECT,
            },
            sort: { priority: SortOrder.Ascending },
          });
        // Archived statuses too - monitors can still be in them - listed last.
        return getArchivableValueFacetOptions({
          values: result.data,
          toOption: (s: MonitorStatus): FilterChipDropdownOption => {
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
        const result: ListResult<MonitorStatus> =
          await ModelAPI.getList<MonitorStatus>({
            modelType: MonitorStatus,
            query: {
              projectId: projectId,
              _id: new Includes(values),
            } as Query<MonitorStatus>,
            limit: values.length,
            skip: 0,
            select: { _id: true, name: true, color: true },
            sort: {},
          });
        return result.data.map((s: MonitorStatus) => {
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
      key: "monitorType",
      label: "Type",
      icon: IconProp.Cube,
      isMultiSelect: true,
      searchPlaceholder: "Search monitor types...",
      options: MonitorTypeUtil.monitorTypesAsDropdownOptions().map(
        (o: DropdownOption): FilterChipDropdownOption => {
          // Named as the Monitor Type column and the type picker name it.
          return {
            value: o.value.toString(),
            label: translator.translateText(o.label) || o.label,
          };
        },
      ),
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildEnumFacetQuery(values, operator);
      },
    },
    ...(showStatusSummary ? [MONITOR_MONITORING_FACET] : []),
    ...(isScopedToTemplate ? [] : [monitorTemplateFacet]),
    ...siteFacets,
  ];

  /*
   * One namespace for everything this table mirrors into the URL, so the
   * column filters (persisted by ModelTable) and the facet chips (persisted
   * by useResourceOwners) always travel together. Falls back to a stable
   * per-table id for the pages that embed this table without saved views.
   */
  const tableUrlStateKey: string =
    props.saveFilterProps?.tableId || MONITORS_LIST_URL_STATE_KEY;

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
    useCustomFieldFacets({ customFieldsModelType: MonitorCustomField });
  const {
    getOwnersForResource,
    isLoadingOwners,
    onResourcesFetched,
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSelections,
    facetOperators,
    setFacetSelection,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<Monitor>({
    ownerUserModelType: MonitorOwnerUser,
    ownerTeamModelType: MonitorOwnerTeam,
    resourceIdField: "monitorId",
    showLabelsFacet: true,
    extraFacets: [...monitorExtraFacets, ...customFieldFacets],
    areFacetsLoading: areCustomFieldFacetsLoading,
    persistKey: tableUrlStateKey,
  });

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<Monitor>({ modelType: Monitor });

  /*
   * A change of the monitors' template, once it is done, reads the list
   * again: their Template column, and on a template's page which are left.
   */
  const [templateChangeToggle, setTemplateChangeToggle] = useState<number>(0);

  const { bulkActions: templateBulkActions, modals: templateBulkActionModals } =
    useMonitorTemplateBulkActions({
      template: props.linkedToTemplate,
      onChanged: (): void => {
        setTemplateChangeToggle((toggle: number): number => {
          return toggle + 1;
        });
      },
      onDialogClosed: props.onTemplateChangeDialogClosed,
    });

  const { bulkActions: siteBulkActions, modals: siteBulkActionModals } =
    useBulkMonitorSiteActions();

  const { bulkActions: ownerBulkActions, modals: ownerBulkActionModals } =
    useBulkOwnerActions<Monitor>({
      ownerUserModelType: MonitorOwnerUser,
      ownerTeamModelType: MonitorOwnerTeam,
      resourceIdField: "monitorId",
    });

  useEffect(() => {
    const fetchProbes: () => Promise<void> = async (): Promise<void> => {
      try {
        const allProbes: Array<Probe> = await ProbeUtil.getAllProbes();
        setProbes(allProbes);
      } catch {
        // probes will remain empty, bulk actions will still work
      }
    };

    fetchProbes();
  }, []);

  /*
   * Add Probe and Remove Probe in Bulk Actions (BulkMonitorProbeChange):
   * through the shared runner, several monitors at once, whether the probe
   * is on them read a window of monitors at a time. The form closes first,
   * as every bulk action's form does: the progress dialog, and its Stop, is
   * what the person sees while the monitors change - the form left open
   * over it hid both.
   */
  const runProbeChange: (
    probeId: ObjectID,
    mode: BulkMonitorProbeChangeMode,
  ) => Promise<void> = async (
    probeId: ObjectID,
    mode: BulkMonitorProbeChangeMode,
  ): Promise<void> => {
    const actionProps: BulkActionOnClickProps<Monitor> | null = bulkActionProps;

    setShowAddProbesModal(false);
    setShowRemoveProbesModal(false);
    setBulkActionProps(null);

    if (!actionProps) {
      return;
    }

    await runBulkMonitorProbeChange({
      actionProps: actionProps,
      probeId: probeId,
      projectId: ProjectUtil.getCurrentProjectId()!,
      mode: mode,
      translate: (reason: string): string => {
        return translator.translateTemplate(reason);
      },
    });
  };

  const handleBulkAddProbes: (probeId: ObjectID) => Promise<void> = async (
    probeId: ObjectID,
  ): Promise<void> => {
    await runProbeChange(probeId, "add");
  };

  const handleBulkRemoveProbes: (probeId: ObjectID) => Promise<void> = async (
    probeId: ObjectID,
  ): Promise<void> => {
    await runProbeChange(probeId, "remove");
  };

  // Add Probe and Remove Probe sit together in Bulk Actions (ActionMenuGroup).
  const PROBE_MENU_GROUP: string = "probes";

  const getBulkAddProbesAction: () => BulkActionButtonSchema<Monitor> =
    (): BulkActionButtonSchema<Monitor> => {
      return {
        title: "Add Probe",
        buttonStyleType: ButtonStyleType.NORMAL,
        // With Remove Probe, a run of its own in Bulk Actions.
        menuGroup: PROBE_MENU_GROUP,
        icon: IconProp.Signal,
        onClick: async (
          actionProps: BulkActionOnClickProps<Monitor>,
        ): Promise<void> => {
          setBulkActionProps(actionProps);
          setShowAddProbesModal(true);
        },
      };
    };

  const getBulkRemoveProbesAction: () => BulkActionButtonSchema<Monitor> =
    (): BulkActionButtonSchema<Monitor> => {
      return {
        title: "Remove Probe",
        buttonStyleType: ButtonStyleType.NORMAL,
        menuGroup: PROBE_MENU_GROUP,
        icon: IconProp.Close,
        onClick: async (
          actionProps: BulkActionOnClickProps<Monitor>,
        ): Promise<void> => {
          setBulkActionProps(actionProps);
          setShowRemoveProbesModal(true);
        },
      };
    };

  let cardbuttons: Array<CardButtonSchema> = props.cardButtons
    ? [...props.cardButtons]
    : [];

  if (!props.disableCreate && !isArchivedView) {
    /*
     * A card button that routes to the monitor create page rather than the
     * table's built in create modal - which means ModelTable's own permission
     * gate never sees it. Without this check a viewer could open the whole
     * wizard and only find out at submit, via a validation error about a field
     * they were never shown (issue #3306).
     */
    const createMonitorButton: CardButtonSchema | null =
      PermissionGate.gateCardButton(
        {
          title: "Create Monitor",
          phoneTitle: "Create",
          onClick: () => {
            Navigation.navigate(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.MONITOR_CREATE] as Route,
              ),
            );
          },
          buttonStyle: ButtonStyleType.NORMAL,
          icon: IconProp.Add,
        },
        new Monitor(),
        ModelAction.Create,
      );

    cardbuttons = [
      ...(props.cardButtons || []),
      ...(createMonitorButton ? [createMonitorButton] : []),
    ];
  }

  const onSummaryTileClick: (
    tile: MonitorStatusSummaryTile,
    statusBuckets: MonitorStatusBuckets,
  ) => void = (
    tile: MonitorStatusSummaryTile,
    statusBuckets: MonitorStatusBuckets,
  ): void => {
    if (!setFacetSelection) {
      return;
    }

    applyMonitorStatusSummaryTile({
      tile: tile,
      statusBuckets: statusBuckets,
      facetSelections: facetSelections || {},
      facetOperators: facetOperators || {},
      setFacetSelection: setFacetSelection,
    });
  };

  const inlineTelemetryColumns: Array<Column<Monitor>> = isArchivedView
    ? []
    : [
        {
          id: "latestResponseTime",
          field: {
            _id: true,
          },
          title: "Response Time",
          type: FieldType.Element,
          disableSort: true,
          hideOnMobile: true,
          getElement: (item: Monitor): ReactElement => {
            if (isTelemetryLoadingForMonitor(item)) {
              return <InlineValueSkeleton widthClassName="w-12" />;
            }

            const telemetry: MonitorRowTelemetry = getTelemetryForMonitor(item);

            if (telemetry.responseTimeInMs === null) {
              return <TableEmptyValue />;
            }

            return (
              <span className="text-sm tabular-nums text-gray-700">
                {formatMilliseconds(translator, telemetry.responseTimeInMs, {
                  maximumFractionDigits: 0,
                })}
              </span>
            );
          },
        },
        {
          id: "lastChecked",
          field: {
            _id: true,
          },
          title: "Last Checked",
          type: FieldType.Element,
          disableSort: true,
          hideOnMobile: true,
          getElement: (item: Monitor): ReactElement => {
            if (isTelemetryLoadingForMonitor(item)) {
              return <InlineValueSkeleton widthClassName="w-16" />;
            }

            const telemetry: MonitorRowTelemetry = getTelemetryForMonitor(item);

            if (!telemetry.lastCheckedAt) {
              return <TableEmptyValue />;
            }

            return (
              <RelativeTime
                date={telemetry.lastCheckedAt}
                className="text-sm text-gray-700"
              />
            );
          },
        },
      ];

  return (
    <div>
      {showStatusSummary && currentProjectId ? (
        <MonitorStatusSummaryCards
          projectId={currentProjectId}
          baseQuery={scopedQuery}
          facetSelections={facetSelections || {}}
          facetOperators={facetOperators || {}}
          onTileClick={onSummaryTileClick}
          /*
           * Read again when the page asks, or the monitors' template
           * changed. As monitors change it reads again on its own, at most
           * every 30 s: not with the table's reads below (#12436).
           */
          refreshToken={`${props.refreshToggle || ""}-${templateChangeToggle}`}
        />
      ) : (
        <></>
      )}
      <ModelTable<Monitor>
        modelType={Monitor}
        enableJsonImportExport={!props.disableCreate && !isArchivedView}
        name={
          isArchivedView ? MONITOR_ARCHIVE_COPY.archivedPageTitle : "Monitors"
        }
        /*
         * Two keys, because the two mounts declare two different column sets:
         * the template page's Linked Monitors card drops the Template column
         * (see monitorTemplateColumn below). A saved layout only records the
         * columns the picker was showing, so saving from the scoped page over
         * a shared key would write "monitorTemplate" out of both `order` and
         * `hidden` - and a column in neither list falls back to its declared
         * default, which is now hidden. Sharing the key would silently switch
         * the Template column back off for anyone who had turned it on.
         *
         * Accepted cost of the split: anyone who had arranged the Linked
         * Monitors card while it shared the monitors-list key loses that one
         * arrangement once, and the card returns to its declared columns.
         *
         * A network site's Monitors page has a key of its own for the same
         * reason: it drops the Network Site column.
         */
        userPreferencesKey={
          isArchivedView
            ? "monitors-archived-table"
            : isScopedToTemplate
              ? "monitor-template-monitors-table"
              : isScopedToSite
                ? "network-site-monitors-table"
                : "monitors-table"
        }
        customFieldsModelType={MonitorCustomField}
        id={isArchivedView ? "monitors-archived-table" : "Monitors-table"}
        saveFilterProps={props.saveFilterProps}
        urlStateKey={tableUrlStateKey}
        bulkActions={{
          buttons: isArchivedView
            ? [...unarchiveBulkActions, ModalTableBulkDefaultActions.Delete]
            : [
                ...monitorSwitchBulkActions,
                getBulkAddProbesAction(),
                getBulkRemoveProbesAction(),
                ...labelBulkActions,
                ...ownerBulkActions,
                ...templateBulkActions,
                ...(isSiteOffered || (canReadSite && isScopedToSite)
                  ? siteBulkActions
                  : []),
                ...archiveBulkActions,
                ModalTableBulkDefaultActions.Delete,
              ],
          deleteConfirmationDetails: usedBy.deleteConfirmationDetails,
        }}
        getDeleteConfirmation={usedBy.getDeleteConfirmation}
        /*
         * Each row's ⋯ menu: Enable or Disable (the one that changes the
         * row), the page's own actions, then Archive - or, on the Archived
         * page, Unarchive alone.
         */
        actionButtons={
          isArchivedView
            ? [...(props.actionButtons || []), ...unarchiveRowActions]
            : [
                ...monitorSwitchRowActions,
                ...(props.actionButtons || []),
                ...archiveRowActions,
              ]
        }
        isDeleteable={props.isDeleteable !== false}
        // An archived monitor is off the main list already.
        deleteConfirmationWarning={
          isArchivedView ? undefined : ARCHIVE_INSTEAD_OF_DELETE
        }
        showViewIdButton={true}
        isEditable={false}
        isCreateable={false}
        duplicatePlan={isArchivedView ? undefined : MonitorDuplicatePlan}
        isViewable={true}
        refreshToggle={`${props.refreshToggle || ""}-${templateChangeToggle}`}
        topContent={filterBar}
        emptyState={{ ...props.emptyState, ...facetEmptyState }}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        query={mergeFiltersIntoQuery(scopedQuery)}
        /*
         * The rows' owners and probe readings. A read the list makes to
         * keep itself current, of the same rows, keeps those on show while
         * they are recent (#12431, #12436): such a read is the list's own
         * request alone, where it was eight or nine.
         */
        onFetchSuccess={(
          data: Array<Monitor>,
          _totalCount: number,
          read?: ModelTableRead,
        ) => {
          onResourcesFetched(data, { isBackground: read?.isBackground });

          if (!isArchivedView) {
            onMonitorsFetched(data, { isBackground: read?.isBackground });
          }
        }}
        createEditModalWidth={ModalWidth.Large}
        cardProps={{
          title: props.title || "Monitors",
          description:
            props.description ||
            "Monitors check your websites, APIs, servers and other resources on a schedule, and can open an incident or alert when a check fails.",
          buttons: cardbuttons,
        }}
        videoLink={props.videoLink}
        /*
         * Everything the status column's rule reads (MonitorRowStatus): the
         * flags that say nothing checks a monitor, and whether anything has
         * measured it yet, with when it was created and how often it is
         * checked, which say whether its first result is overdue.
         */
        selectMoreFields={{
          isArchived: true,
          disableActiveMonitoring: true,
          disableActiveMonitoringBecauseOfManualIncident: true,
          disableActiveMonitoringBecauseOfScheduledMaintenanceEvent: true,
          isNoProbeEnabledOnThisMonitor: true,
          isAllProbesDisconnectedFromThisMonitor: true,
          noProbeCanCheckReason: true,
          monitorType: true,
          firstMeasuredAt: true,
          createdAt: true,
          monitoringInterval: true,
          telemetryMonitorLastMonitorAt: true,
          serverMonitorRequestReceivedAt: true,
          incomingRequestMonitorHeartbeatCheckedAt: true,
          incomingEmailMonitorLastEmailReceivedAt: true,
          incomingEmailMonitorHeartbeatCheckedAt: true,
          /*
           * The site each is at: what Set and Clear Network Site weigh, and
           * its column, which the products' answer can add after the list was
           * read - the table does not read again for a column.
           */
          ...(canReadSite
            ? { siteId: true, site: { _id: true, name: true } }
            : {}),
        }}
        noItemsMessage={props.noItemsMessage}
        showRefreshButton={true}
        searchableFields={["name", "description"]}
        viewPageRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITORS]!,
        )}
        filters={[
          {
            title: "Monitor ID",
            type: FieldType.Text,
            field: {
              _id: true,
            },
          },
          {
            title: "Name",
            type: FieldType.Text,
            field: {
              name: true,
            },
          },
          {
            title: "Created At",
            type: FieldType.Date,
            field: {
              createdAt: true,
            },
          },
        ]}
        columns={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Element,
            getElement: (item: Monitor): ReactElement => {
              return <MonitorElement monitor={item} />;
            },
            // An English name on an Arabic page is cut short at its own end.
            getLineText: (item: Monitor): string | undefined => {
              return item.name;
            },
          },
          {
            field: {
              monitorType: true,
            },
            title: "Monitor Type",
            type: FieldType.Text,
            hideOnMobile: true,
            // The type's name in the reader's language, not its stored English.
            getElement: (item: Monitor): ReactElement => {
              return <MonitorTypeTitle monitorType={item.monitorType} />;
            },
          },
          {
            field: {
              currentMonitorStatus: {
                color: true,
                name: true,
                // What tells the status every monitor starts in (#8899).
                ...STARTING_STATUS_SELECT,
              },
            },

            title: "Monitor Status",
            type: FieldType.Entity,

            /*
             * What the monitor's own page says of it, from the rule the
             * Monitor List widget reads too (MonitorRowStatus): why nothing
             * checks it (Archived, Disabled, no probes), why nothing has yet
             * (Paused, No results yet, Waiting for data - the operational
             * status it was created in is not one a check stands behind),
             * and otherwise its status, pulsing as a live status does.
             */
            getElement: (item: Monitor): ReactElement => {
              if (!item["currentMonitorStatus"]) {
                throw new BadDataException("Monitor Status not found");
              }

              const status: MonitorRowStatus =
                MonitorRowStatusUtil.getRowStatus(item);

              if (status.isProductWords) {
                return (
                  <Statusbubble
                    shouldAnimate={false}
                    color={status.color || Black}
                    text={status.text}
                  />
                );
              }

              return (
                <Statusbubble
                  color={status.color || Black}
                  shouldAnimate={status.shouldAnimate}
                  text={status.text}
                  isUserContent={isRecordNameAsWritten(
                    StateListType.MonitorStatus,
                    status.text,
                  )}
                />
              );
            },
          },
          ...inlineTelemetryColumns,
          ...(isScopedToTemplate ? [] : [monitorTemplateColumn]),
          ...(isSiteOffered && !isScopedToSite ? [monitorSiteColumn] : []),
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

            getElement: (item: Monitor): ReactElement => {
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
            getElement: (item: Monitor): ReactElement => {
              return (
                <OwnersCell
                  owners={getOwnersForResource(item)}
                  isLoading={isLoadingOwners}
                />
              );
            },
          },
          ...(isArchivedView ? getArchivedColumns<Monitor>() : []),
        ]}
      />

      {showAddProbesModal && (
        <BasicFormModal
          title="Add Probe to Monitors"
          description="Select a probe to add to the selected monitors. Monitors that already have this probe assigned will be skipped."
          onClose={() => {
            setShowAddProbesModal(false);
            setBulkActionProps(null);
          }}
          submitButtonText="Add Probe"
          onSubmit={async (formData: { probeId: ObjectID }) => {
            await handleBulkAddProbes(formData.probeId);
          }}
          formProps={{
            fields: [
              {
                field: {
                  probeId: true,
                },
                title: "Select Probe",
                fieldType: FormFieldSchemaType.Dropdown,
                required: true,
                dropdownOptions: probes.map((probe: Probe) => {
                  return {
                    label: probe.name || "",
                    isUserContent: true,
                    value: probe.id?.toString() || "",
                  };
                }),
              },
            ],
          }}
        />
      )}

      {labelBulkActionModals}
      {ownerBulkActionModals}
      {templateBulkActionModals}
      {siteBulkActionModals}

      {showRemoveProbesModal && (
        <BasicFormModal
          title="Remove Probe from Monitors"
          description="Select a probe to remove from the selected monitors. Monitors that do not have this probe assigned will be skipped."
          onClose={() => {
            setShowRemoveProbesModal(false);
            setBulkActionProps(null);
          }}
          submitButtonText="Remove Probe"
          submitButtonStyleType={ButtonStyleType.DANGER}
          onSubmit={async (formData: { probeId: ObjectID }) => {
            await handleBulkRemoveProbes(formData.probeId);
          }}
          formProps={{
            fields: [
              {
                field: {
                  probeId: true,
                },
                title: "Select Probe",
                fieldType: FormFieldSchemaType.Dropdown,
                required: true,
                dropdownOptions: probes.map((probe: Probe) => {
                  return {
                    label: probe.name || "",
                    isUserContent: true,
                    value: probe.id?.toString() || "",
                  };
                }),
              },
            ],
          }}
        />
      )}
    </div>
  );
};

export default MonitorsTable;
