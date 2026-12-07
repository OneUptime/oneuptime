import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import ProbeUtil from "../../Utils/Probe";
import { BILLING_ENABLED } from "Common/UI/Config";
import useRefreshProbesOnFocus from "../../Components/NetworkDevice/useRefreshProbesOnFocus";
import Route from "Common/Types/API/Route";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkDeviceOwnerTeam from "Common/Models/DatabaseModels/NetworkDeviceOwnerTeam";
import NetworkDeviceOwnerUser from "Common/Models/DatabaseModels/NetworkDeviceOwnerUser";
import OwnersCell from "../../Components/ResourceOwners/OwnersCell";
import NetworkDeviceRole from "Common/Models/DatabaseModels/NetworkDeviceRole";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import NetworkDeviceOidTemplate from "Common/Models/DatabaseModels/NetworkDeviceOidTemplate";
import NetworkSnmpCredentialProfile from "Common/Models/DatabaseModels/NetworkSnmpCredentialProfile";
import Probe from "Common/Models/DatabaseModels/Probe";
import { NetworkDeviceMonitoringMethodUtil } from "Common/Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import {
  ADD_DEVICE_CREATE_VERB,
  ADD_DEVICE_CREDENTIAL_PROFILE_DESCRIPTION,
  ADD_DEVICE_CREDENTIAL_PROFILE_PLACEHOLDER,
  ADD_DEVICE_HOSTNAME_DESCRIPTION,
  ADD_DEVICE_MORE_FIELDS,
  ADD_DEVICE_NAME_DESCRIPTION,
  ADD_DEVICE_NAME_PLACEHOLDER,
  ADD_DEVICE_PING_MONITOR_DESCRIPTION,
  ADD_DEVICE_PING_MONITOR_TITLE,
  ADD_DEVICE_PING_PROBES_DESCRIPTION,
  ADD_DEVICE_PLURAL_NAME,
  ADD_DEVICE_PROBE_DESCRIPTION,
  ADD_DEVICE_SINGULAR_NAME,
  ADD_DEVICE_SITE_DESCRIPTION,
  ADD_DEVICE_SITE_PLACEHOLDER,
  ADD_DEVICE_SNMP_SECTION,
  getDeviceNameForCreate,
} from "./AddDeviceForm";
import {
  ADD_DEVICE_NO_PROBE_DESCRIPTION,
  ADD_PROBE_LINK_TEXT,
  ProbeDropdownOption,
  ProbeDropdownOptionGroup,
  getDefaultProbeId,
  getGroupedProbeDropdownOptions,
  getProbeDropdownOptions,
  hasProjectProbe,
} from "../../Components/NetworkDevice/ProbeOptions";
import {
  AddDevicePrefill,
  NetworkQuickAction,
  clearNetworkQuickAction,
  getNetworkQuickActionRoute,
  getRequestedAddDevicePrefill,
  isNetworkQuickActionRequested,
} from "../../Components/Network/NetworkQuickActions";
import EmptyStateOptions from "Common/UI/Components/ModelTable/EmptyStateOptions";
import { TableEmptyStateActionStyle } from "Common/UI/Components/Table/TableEmptyState";
import Navigation from "Common/UI/Utils/Navigation";
import {
  pingMonitorProvisionedMessage,
  provisionPingMonitorForDevice,
  ProvisionedPingMonitor,
} from "../../Components/NetworkDevice/PingMonitorProvisioning";
import { PingMonitorOrigin } from "Common/Utils/NetworkDiscovery/PingMonitorBuilder";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { JSONObject } from "Common/Types/JSON";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import {
  DEVICE_ROLE_DROPDOWN_MODAL,
  DEVICE_ROLE_FIELD_DESCRIPTION,
  DEVICE_ROLE_FIELD_PLACEHOLDER,
  DEVICE_ROLE_FIELD_TITLE,
  getDeviceRoleSettingsLink,
} from "../../Components/NetworkDevice/DeviceRoleFormFields";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { ARCHIVE_INSTEAD_OF_DELETE } from "../../Components/Archive/ResourceArchiveCopy";
import useBulkLabelActions from "Common/UI/Components/BulkUpdate/BulkLabelActions";
import useBulkOwnerActions from "Common/UI/Components/BulkUpdate/BulkOwnerActions";
import useBulkArchiveActions from "Common/UI/Components/BulkUpdate/BulkArchiveActions";
import useBulkOidTemplateActions from "../../Components/NetworkDevice/useBulkOidTemplateActions";
import useBulkCreatePingMonitors from "../../Components/NetworkDevice/useBulkCreatePingMonitors";
import useBulkCreateDeviceMonitors from "../../Components/NetworkDevice/DeviceMonitorCreation/useBulkCreateDeviceMonitors";
import useBulkSwitchToProbePolling from "../../Components/NetworkDevice/useBulkSwitchToProbePolling";
import useBulkSnmpCredentialProfileActions from "../../Components/NetworkDevice/useBulkSnmpCredentialProfileActions";
import useBulkShortenDeviceNames from "../../Components/NetworkDevice/useBulkShortenDeviceNames";
import { RoleNameWithIcon } from "../../Components/NetworkDevice/RoleIcon";
import useBulkApplyNamingRules from "../../Components/NetworkDevice/Naming/useBulkApplyNamingRules";
import useBulkSiteActions from "../../Components/NetworkDevice/useBulkSiteActions";
import useBulkDeviceRoleActions from "../../Components/NetworkDevice/useBulkDeviceRoleActions";
import useBulkApplyVendorTemplate from "../../Components/NetworkDevice/useBulkApplyVendorTemplate";
import useBulkSnmpWalk from "../../Components/NetworkDevice/useBulkSnmpWalk";
import UnboundDevicesBanner from "../../Components/NetworkDevice/UnboundDevicesBanner";
import { isDifferentText } from "../../Components/NetworkDevice/DeviceDetailText";
import OidTemplateElement from "../../Components/NetworkDevice/OidTemplateElement";
import FieldType from "Common/UI/Components/Types/FieldType";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import LabelsElement from "Common/UI/Components/Label/Labels";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import AppLink from "../../Components/AppLink/AppLink";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { Gray500, Green, Red500, Yellow500 } from "Common/Types/BrandColors";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import ProbeElement from "Common/UI/Components/Probe/Probe";
import Query from "Common/Types/BaseDatabase/Query";
import Includes from "Common/Types/BaseDatabase/Includes";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import DeviceSummaryCards from "../../Components/NetworkDevice/DeviceSummaryCards";
import { NETWORK_DEVICE_METRIC_DESCRIPTIONS } from "../../Components/MetricDescriptions/NetworkDeviceMetricDescriptions";
import DeviceStatusUtil, {
  BOUND_MONITOR_PENDING_TOOLTIP,
  DEVICE_BOUND_MONITOR_SELECT,
  DEVICE_PROBE_WAIT_SELECT,
  DEVICE_STATUS_SELECT,
  DeviceReachabilityResult,
  NEVER_POLLED_PENDING_TOOLTIP,
  NO_MONITOR_QUALIFIER,
  NO_PROBE_QUALIFIER,
  NO_SNMP_INTERFACES_LABEL,
  NetworkDeviceStatus,
  PROBE_POLLED_DOWN_TOOLTIP,
  PROBE_POLLED_UP_TOOLTIP,
  SNMP_FAILING_QUALIFIER,
  UNBOUND_MONITOR_BACKED_PENDING_TOOLTIP,
  getBoundMonitorNotCheckedQualifier,
  getStaleQualifierTooltip,
  hasNoSnmpInventory,
  isSnmpFailing,
  isUnboundMonitorBackedDevice,
  isUnpolledProbeDevice,
} from "../../Components/NetworkDevice/DeviceStatusUtil";
import {
  DEVICE_FACET_QUERY_FIELDS,
  DEVICE_INTERFACES_FACET_KEY,
  DEVICE_INTERFACES_FACET_OPTIONS,
  DEVICE_LAST_SEEN_FACET_KEY,
  DEVICE_LAST_SEEN_FACET_OPERATORS,
  DEVICE_PROBE_FACET_KEY,
  DEVICE_ROLE_FACET_KEY,
  DEVICE_SITE_FACET_KEY,
  DEVICE_SNMP_FACET_KEY,
  DEVICE_SNMP_FACET_OPTIONS,
  DEVICE_STATUS_FACET_KEY,
  DEVICE_STATUS_FACET_OPTIONS,
  NETWORK_DEVICES_TABLE_ID,
  PENDING_DEVICES_FACET_SELECTION,
  buildDeviceInterfacesFacetQuery,
  buildDeviceLastSeenFacetQuery,
  buildDeviceSnmpFacetQuery,
  buildDeviceStatusFacetQuery,
} from "../../Components/NetworkDevice/DeviceFacets";
import { DeviceSummaryTile } from "../../Components/NetworkDevice/DeviceSummaryTiles";
import { applyFacetTileSelection } from "../../Components/ResourceOwners/FacetTileSelection";
import useResourceOwners, {
  ResourceFacet,
  buildEntityFacetQuery,
} from "../../Components/ResourceOwners/useResourceOwners";
import {
  FilterChipDropdownOption,
  FilterOperator,
} from "../../Components/ResourceOwners/FilterChipDropdownTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { getNetworkDeviceSnmpFormFields } from "./SnmpConfigFormFields";
import { getMacAddressFormField } from "./MacAddressFormField";
import {
  NetworkDeviceAssetFacts,
  getNetworkDeviceAssetFacts,
} from "Common/Utils/NetworkDevice/NetworkDeviceAssetFacts";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import { errorInSentence } from "Common/UI/Utils/ErrorInSentence";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

/*
 * Stable object identity, because ModelTable decides whether to refetch by
 * comparing the query it was handed against the previous render's. The facet bar
 * merges its chips into a copy of this.
 */
const BASE_DEVICE_QUERY: Query<NetworkDevice> = {
  isArchived: false,
};

// How many rows an option picker asks for per search.
const FACET_PICKER_PAGE_SIZE: number = 50;

/*
 * The create form's "Also create a Ping monitor for incidents" opt-in.
 *
 * Every device registered here is probe-polled: the probe assigned on the
 * step below pings it on its schedule, so it has a real status from its
 * first poll and needs no monitor to read Up or Down. What a monitor adds is
 * ALERTING — criteria, incidents, on-call — and until alert policies land,
 * a Ping monitor created on the device's address and bound to it is the only
 * one-click way to get that. This is the same opt-in the discovery import's
 * Review dialog offers, for the device an operator is registering by hand.
 *
 * Neither field is a NetworkDevice column: they ride to the server in the
 * form's miscDataProps (overrideFieldKey), which NetworkDeviceService ignores,
 * and are acted on HERE after the device exists. The monitor is created
 * second on purpose — the device is the thing being registered, and a plan
 * limit or a permission gap on the monitor must not cost the operator the
 * device. A monitor whose bind then fails is deleted again by the shared
 * helper, so a failure never leaves a billable orphan behind.
 *
 * OFF by default, like the discovery opt-in: monitors are billable and
 * plan-limited, and a create form must not spend the operator's quota on a
 * box they did not tick. (A hidden checkbox that defaulted on would also be
 * forwarded — BasicForm seeds defaultValue with no showIf check.)
 */
export const CREATE_PING_MONITOR_FIELD_KEY: string = "createPingMonitor";
export const PING_PROBES_FIELD_KEY: string = "pingProbes";

/*
 * What onBeforeCreate saw, kept for onCreateSuccess. ModelTable does not
 * hand miscDataProps to onCreateSuccess, and a create is single-flight (the
 * modal is modal), so a ref is the honest place for it.
 */
interface PendingPingMonitorRequest {
  wantsPingMonitor: boolean;
  probeIds: Array<string>;
  deviceName: string;
  hostname: string;
}

/*
 * A multi-select's value as either the ids or the {label, value} options —
 * the dropdown emits ids, but a hand-set initial value could carry options,
 * and a wrong guess here would attach no probe at all.
 */
function readProbeIds(value: unknown): Array<string> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value
    .map((entry: unknown): string => {
      if (typeof entry === "string") {
        return entry.trim();
      }

      if (entry && typeof entry === "object" && "value" in entry) {
        return String((entry as { value: unknown }).value || "").trim();
      }

      return "";
    })
    .filter((probeId: string): boolean => {
      return probeId.length > 0;
    });
}

/*
 * Whether to offer the opt-in at all.
 *
 * It no longer asks anything about the device: this form registers only
 * probe-polled devices, and a Ping monitor is useful on every one of them
 * (it is what raises the incident when the pings stop). What is left is the
 * permission check — offering a box the operator cannot act on would create
 * the device and then fail a moment later with a message about a permission
 * they were never shown a box for.
 *
 * Takes no form values, which a `showIf` may do: BasicForm passes them and a
 * callback is free to ignore them.
 */
export function shouldOfferPingMonitor(): boolean {
  return PermissionGate.check(new Monitor(), ModelAction.Create).isAllowed;
}

const NetworkDevices: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [probes, setProbes] = useState<Array<Probe>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  /*
   * Opened from an "Add Device" link elsewhere (the Overview, say): the form
   * opens as soon as the table is drawn - after the probes are in, because
   * the Probe field is built from them. Read once, at mount, and the action
   * leaves the address at once so a refresh does not open it again.
   */
  const [isAddDeviceRequested] = useState<boolean>((): boolean => {
    return isNetworkQuickActionRequested(NetworkQuickAction.AddDevice);
  });

  /*
   * What the link filled in: the address and probe of an exporter the
   * Traffic page saw sending flows before it was a device. Read with the
   * action, once.
   */
  const [addDevicePrefill] = useState<AddDevicePrefill>(
    (): AddDevicePrefill => {
      return isAddDeviceRequested ? getRequestedAddDevicePrefill() : {};
    },
  );

  useEffect(() => {
    if (isAddDeviceRequested) {
      clearNetworkQuickAction();
    }
  }, [isAddDeviceRequested]);

  /*
   * Bumped after a Ping monitor is created (or fails) for a device the form
   * just created: ModelTable refetches BEFORE onCreateSuccess runs, so the
   * new row would otherwise show "No monitor" until the next refresh even
   * though its monitor was bound a moment later.
   */
  const [refreshToggle, setRefreshToggle] = useState<string>("");
  const [pingMonitorNotice, setPingMonitorNotice] = useState<{
    type: AlertType;
    message: string;
  } | null>(null);
  const pendingPingMonitorRequest: MutableRefObject<PendingPingMonitorRequest | null> =
    useRef<PendingPingMonitorRequest | null>(null);

  /*
   * Every site's default probe that this page has already looked up, keyed by
   * site id. A site's probe is one column on one row, so it is fetched with a
   * single getItem the first time that site is picked and remembered for the
   * life of the page: re-opening the create form, or switching back and forth
   * between two sites, must not put a request on the wire per click. An empty
   * string is a real answer ("this site has no default probe") and is cached
   * as such, so a site without one is asked about once too.
   */
  const siteProbeIds: MutableRefObject<Map<string, string>> = useRef<
    Map<string, string>
  >(new Map<string, string>());

  /*
   * The last probe this page filled in for the operator. Read only to decide
   * whether the Probe box still holds a DEFAULT (which a newly picked site is
   * free to replace) or a probe the operator chose themselves (which it is
   * not) — see onSiteSelected.
   */
  const lastAutoFilledProbeId: MutableRefObject<string> = useRef<string>("");

  /*
   * The chips above the table. Rebuilt only when the probes land, so the array
   * identity the facet bar memoises against stays stable across renders.
   */
  const deviceFacets: Array<ResourceFacet> = useMemo(() => {
    return [
      {
        key: DEVICE_STATUS_FACET_KEY,
        queryField: DEVICE_FACET_QUERY_FIELDS.status,
        label: "Status",
        icon: IconProp.Heartbeat,
        isMultiSelect: false,
        /*
         * "is" only. The three values partition one column, so "up or
         * pending" is not expressible as a single field query, and the empty
         * operators would write IsNull/NotNull over `isReachable` —
         * duplicating Pending under different wording.
         */
        supportedOperators: ["is"],
        options: DEVICE_STATUS_FACET_OPTIONS,
        toQueryValue: (
          values: Array<string>,
          operator: FilterOperator,
        ): unknown => {
          return buildDeviceStatusFacetQuery(values, operator);
        },
      },
      {
        key: DEVICE_LAST_SEEN_FACET_KEY,
        queryField: DEVICE_FACET_QUERY_FIELDS.lastSeen,
        label: "Last Seen",
        icon: IconProp.Clock,
        type: "dateRange",
        /*
         * The question the Status chip does not answer: not "is it up now"
         * but "when did it last answer". "Has not answered since last
         * Tuesday" and "answered between the 1st and the 5th" live here.
         * Status owns `isReachable` and this chip owns `lastSeenAt`, so the
         * two no longer have to exclude each other.
         */
        supportedOperators: DEVICE_LAST_SEEN_FACET_OPERATORS,
        toQueryValue: (
          values: Array<string>,
          operator: FilterOperator,
        ): unknown => {
          return buildDeviceLastSeenFacetQuery(values, operator);
        },
      },
      {
        key: DEVICE_INTERFACES_FACET_KEY,
        queryField: DEVICE_FACET_QUERY_FIELDS.interfaces,
        label: "Interfaces",
        icon: IconProp.ArrowUpDown,
        isMultiSelect: false,
        supportedOperators: ["is"],
        options: DEVICE_INTERFACES_FACET_OPTIONS,
        toQueryValue: (
          values: Array<string>,
          operator: FilterOperator,
        ): unknown => {
          return buildDeviceInterfacesFacetQuery(values, operator);
        },
      },
      {
        /*
         * The walk's own outcome, separate from Status: "Failing" is how an
         * operator finds the devices that answer ping but not SNMP — the
         * rows wearing the "SNMP failing" pill — and "Not configured" the
         * pinged-only ones that still need credentials. Same "is"-only,
         * single-select shape as Status, for the same partition reason.
         */
        key: DEVICE_SNMP_FACET_KEY,
        queryField: DEVICE_FACET_QUERY_FIELDS.snmp,
        label: "SNMP",
        icon: IconProp.Key,
        isMultiSelect: false,
        supportedOperators: ["is"],
        options: DEVICE_SNMP_FACET_OPTIONS,
        toQueryValue: (
          values: Array<string>,
          operator: FilterOperator,
        ): unknown => {
          return buildDeviceSnmpFacetQuery(values, operator);
        },
      },
      {
        key: DEVICE_SITE_FACET_KEY,
        queryField: DEVICE_FACET_QUERY_FIELDS.site,
        label: "Site",
        icon: IconProp.BuildingOffice,
        isMultiSelect: true,
        searchPlaceholder: "Search sites...",
        supportedOperators: ["is", "is_not", "is_empty", "is_not_empty"],
        loadOptions: async (
          projectId: ObjectID,
          searchTerm: string,
        ): Promise<Array<FilterChipDropdownOption>> => {
          const query: Query<NetworkSite> = {
            projectId: projectId,
          } as Query<NetworkSite>;

          if (searchTerm.trim()) {
            (query as unknown as Record<string, unknown>)["name"] = new Search(
              searchTerm.trim(),
            );
          }

          const result: ListResult<NetworkSite> =
            await ModelAPI.getList<NetworkSite>({
              modelType: NetworkSite,
              query: query,
              limit: FACET_PICKER_PAGE_SIZE,
              skip: 0,
              select: { _id: true, name: true },
              sort: { name: SortOrder.Ascending },
            });

          return result.data.map((site: NetworkSite) => {
            return {
              value: site.id?.toString() || "",
              label: site.name?.toString() || "",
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

          const result: ListResult<NetworkSite> =
            await ModelAPI.getList<NetworkSite>({
              modelType: NetworkSite,
              query: {
                projectId: projectId,
                _id: new Includes(values),
              } as Query<NetworkSite>,
              limit: values.length,
              skip: 0,
              select: { _id: true, name: true },
              sort: {},
            });

          return result.data.map((site: NetworkSite) => {
            return {
              value: site.id?.toString() || "",
              label: site.name?.toString() || "",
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
        /*
         * "is empty" is the useful half of this chip: an unassigned role means
         * the device is classified from its SNMP identity, so the empty set is
         * how an operator finds the ping-only devices that have nothing to
         * classify and still need an answer.
         */
        key: DEVICE_ROLE_FACET_KEY,
        queryField: DEVICE_FACET_QUERY_FIELDS.role,
        label: "Role",
        icon: IconProp.Identification,
        isMultiSelect: true,
        searchPlaceholder: "Search device roles...",
        supportedOperators: ["is", "is_not", "is_empty", "is_not_empty"],
        loadOptions: async (
          projectId: ObjectID,
          searchTerm: string,
        ): Promise<Array<FilterChipDropdownOption>> => {
          const query: Query<NetworkDeviceRole> = {
            projectId: projectId,
          } as Query<NetworkDeviceRole>;

          if (searchTerm.trim()) {
            (query as unknown as Record<string, unknown>)["name"] = new Search(
              searchTerm.trim(),
            );
          }

          const result: ListResult<NetworkDeviceRole> =
            await ModelAPI.getList<NetworkDeviceRole>({
              modelType: NetworkDeviceRole,
              query: query,
              limit: FACET_PICKER_PAGE_SIZE,
              skip: 0,
              select: { _id: true, name: true },
              // The order the settings page and the map legend use.
              sort: { order: SortOrder.Ascending },
            });

          return result.data.map((role: NetworkDeviceRole) => {
            return {
              value: role.id?.toString() || "",
              label: role.name?.toString() || "",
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

          const result: ListResult<NetworkDeviceRole> =
            await ModelAPI.getList<NetworkDeviceRole>({
              modelType: NetworkDeviceRole,
              query: {
                projectId: projectId,
                _id: new Includes(values),
              } as Query<NetworkDeviceRole>,
              limit: values.length,
              skip: 0,
              select: { _id: true, name: true },
              sort: {},
            });

          return result.data.map((role: NetworkDeviceRole) => {
            return {
              value: role.id?.toString() || "",
              label: role.name?.toString() || "",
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
        key: DEVICE_PROBE_FACET_KEY,
        queryField: DEVICE_FACET_QUERY_FIELDS.probe,
        label: "Probe",
        icon: IconProp.Signal,
        isMultiSelect: true,
        searchPlaceholder: "Search probes...",
        supportedOperators: ["is", "is_not", "is_empty", "is_not_empty"],
        // Reuses the probes the create form already needed, so the chip is free.
        options: probes.map((probe: Probe): FilterChipDropdownOption => {
          return {
            value: probe.id?.toString() || "",
            label: probe.name?.toString() || "",
          };
        }),
        toQueryValue: (
          values: Array<string>,
          operator: FilterOperator,
        ): unknown => {
          return buildEntityFacetQuery(values, operator, true);
        },
      },
    ];
  }, [probes]);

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
    clearAllFacets,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<NetworkDevice>({
    /*
     * The Owner chip, with the Owners column that explains it: a device can
     * be found by the person or the team that owns it - the server answers
     * the chip in the list's own query. The column is hidden by default,
     * like Labels beside its chip, so the list still fits a laptop's width;
     * Customize Columns shows it.
     */
    ownerUserModelType: NetworkDeviceOwnerUser,
    ownerTeamModelType: NetworkDeviceOwnerTeam,
    resourceIdField: "networkDeviceId",
    showLabelsFacet: true,
    extraFacets: deviceFacets,
    persistKey: NETWORK_DEVICES_TABLE_ID,
  });

  type OnSummaryTileClickFunction = (tile: DeviceSummaryTile) => void;

  const onSummaryTileClick: OnSummaryTileClickFunction = (
    tile: DeviceSummaryTile,
  ): void => {
    applyFacetTileSelection({
      selection: tile.selection,
      facetSelections: facetSelections,
      facetOperators: facetOperators,
      setFacetSelection: setFacetSelection,
      clearAllFacets: clearAllFacets,
    });
  };

  type OnShowUnboundDevicesFunction = () => void;

  /*
   * The banner's way in: the same chip the Pending tile sets. No chip owns
   * `monitorId`, so "monitor-backed with nothing bound" is not expressible
   * on the bar; Pending is the honest superset, and each unbound device in
   * it wears its "No monitor" pill.
   */
  const onShowUnboundDevices: OnShowUnboundDevicesFunction = (): void => {
    applyFacetTileSelection({
      selection: PENDING_DEVICES_FACET_SELECTION,
      facetSelections: facetSelections,
      facetOperators: facetOperators,
      setFacetSelection: setFacetSelection,
      clearAllFacets: clearAllFacets,
    });
  };

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<NetworkDevice>({
      modelType: NetworkDevice,
      // One at a time: each device's labels match its alert policies again.
      concurrency: 1,
    });

  // Owners in Bulk Actions too: the list shows and filters devices by them.
  const { bulkActions: ownerBulkActions, modals: ownerBulkActionModals } =
    useBulkOwnerActions<NetworkDevice>({
      ownerUserModelType: NetworkDeviceOwnerUser,
      ownerTeamModelType: NetworkDeviceOwnerTeam,
      resourceIdField: "networkDeviceId",
    });

  const { archiveBulkActions, archiveRowActions } =
    useBulkArchiveActions<NetworkDevice>({
      modelType: NetworkDevice,
      // One at a time: each device's write recomputes its site's health.
      concurrency: 1,
      // Where Archive says to unarchive: Network's side menu names it so.
      archivedPageTitle: translationKey("Archived Devices"),
    });

  /*
   * Linking an EXISTING fleet to an OID Collection Template. Without a bulk
   * path the template only ever reaches devices created after it shipped,
   * which is the opposite of the problem issue #3507 describes: the routers
   * that need it were imported months ago.
   */
  const {
    bulkActions: oidTemplateBulkActions,
    modals: oidTemplateBulkActionModals,
  } = useBulkOidTemplateActions();

  /*
   * The fleet-wide fix for devices imported (or created) monitor-backed with
   * nothing bound: one Ping monitor per selected device, created on its
   * address and bound to it. Discovery import's "create Ping monitors" is
   * off by default, so a large estate can easily hold hundreds of devices
   * reading "No monitor" — and fixing them one Overview page at a time is
   * not a real option.
   */
  const {
    bulkActions: createPingMonitorBulkActions,
    modals: createPingMonitorBulkActionModals,
  } = useBulkCreatePingMonitors();

  /*
   * Monitors from a template for devices already added (issue #10990):
   * however they came in, on the server, never a second one from the same
   * template. What turns an estate added months ago into a monitored one
   * without deleting and rediscovering it.
   */
  const {
    bulkActions: createDeviceMonitorBulkActions,
    modals: createDeviceMonitorBulkActionModals,
  } = useBulkCreateDeviceMonitors();

  /*
   * The other way out of "No monitor", and the better one for most of the
   * fleet: switch the device to probe polling, so the probe pings it — no
   * monitor, nothing billable. There is no migration doing this (only an
   * operator knows which probe can reach a device), so this is where the
   * banner above the list sends them.
   */
  const {
    bulkActions: switchToProbePollingBulkActions,
    modals: switchToProbePollingBulkActionModals,
  } = useBulkSwitchToProbePolling();

  /*
   * Credentials for an EXISTING fleet. A device registered without a
   * community string is pinged and nothing more, and the devices that need
   * one were imported long before anybody wrote the profile down — so the
   * profile has to be attachable to a selection, not just to the next device
   * somebody creates. Beside "Switch to probe polling" because they are the
   * same job at two depths: that one gets a device polled at all, this one
   * gets it walked.
   */
  const {
    bulkActions: snmpCredentialProfileBulkActions,
    modals: snmpCredentialProfileBulkActionModals,
  } = useBulkSnmpCredentialProfileActions();

  /*
   * Short names for an EXISTING fleet (issue #3678). The scan setting names
   * what discovery imports from now on by its hostname rather than its full
   * DNS name, but a device already registered is never renamed by a later
   * scan — so the hundreds imported as "wb-0660-kds01.wbhq.com" need a way to
   * become "wb-0660-kds01" that is not one edit per device. Confirm-only: it
   * asks nothing, so it has no modal to mount below the table.
   */
  const { bulkActions: shortenDeviceNameBulkActions } =
    useBulkShortenDeviceNames();

  /*
   * The project's naming convention, for a selection (issue #6619): the
   * selected devices that do not follow the naming rules, renamed after a
   * preview of every rename.
   */
  const {
    bulkActions: applyNamingRulesBulkActions,
    modals: applyNamingRulesModals,
  } = useBulkApplyNamingRules({
    onRenamed: (): void => {
      setRefreshToggle(ObjectID.generate().toString());
    },
  });

  /*
   * Where a device is, what it is and what it collects, for a whole
   * selection: thirty discovered switches filed into a customer's site,
   * given the "Access Switch" role and their vendor's health template, each
   * in one dialog instead of thirty Settings pages. They lead the menu,
   * ahead of labels, because they are what onboarding a discovered estate
   * is made of.
   */
  const { bulkActions: siteBulkActions, modals: siteBulkActionModals } =
    useBulkSiteActions();

  const {
    bulkActions: deviceRoleBulkActions,
    modals: deviceRoleBulkActionModals,
  } = useBulkDeviceRoleActions();

  const {
    bulkActions: vendorTemplateBulkActions,
    modals: vendorTemplateBulkActionModals,
  } = useBulkApplyVendorTemplate();

  /*
   * Walking the selection at once (issue #5548): every router, or every
   * device at a site, opened on the Network's SNMP Walk page to compare
   * what they answer and collect an OID on all of them. It changes nothing
   * on the devices, so it asks nothing first and has no modal.
   */
  const { bulkActions: snmpWalkBulkActions } = useBulkSnmpWalk();

  /*
   * The probe the create form starts on before a site is picked.
   *
   * A probe is REQUIRED to register a device — nothing polls one without it —
   * and most projects run exactly one custom probe, so making the operator
   * find it in a dropdown is a question with one possible answer. Global
   * probes are excluded: they sit on the public internet and cannot reach an
   * RFC1918 address, so pre-selecting one would hand the operator a device
   * that is guaranteed to read Down. Ambiguity is left to the operator: with
   * two custom probes there is no "the" probe, and with none the box stays
   * empty and the form asks for one (getDefaultProbeId).
   */
  const defaultProbeId: string = useMemo(() => {
    return getDefaultProbeId(probes);
  }, [probes]);

  /*
   * The probes as options, built once per fetch. A probe with no name is
   * listed by its id rather than blanking the page (getProbeDropdownOptions).
   */
  const probeOptions: Array<{ label: string; value: string }> = useMemo(() => {
    return getProbeDropdownOptions(probes);
  }, [probes]);

  // The same probes for the dropdown, the project's own under their heading.
  const groupedProbeOptions: Array<
    ProbeDropdownOption | ProbeDropdownOptionGroup
  > = useMemo(() => {
    return getGroupedProbeDropdownOptions(probes, {
      isOneUptimeCloud: BILLING_ENABLED,
    });
  }, [probes]);

  /*
   * The prefilled address, and the probe it was received by when that is a
   * probe the form offers (else the form's own default probe stands).
   */
  const addDeviceInitialValues: FormValues<NetworkDevice> | undefined =
    useMemo(() => {
      if (!addDevicePrefill.address) {
        return undefined;
      }

      const values: FormValues<NetworkDevice> = {
        hostname: addDevicePrefill.address,
      } as FormValues<NetworkDevice>;

      if (
        addDevicePrefill.probeId &&
        probeOptions.some((option: { value: string }): boolean => {
          return option.value === addDevicePrefill.probeId;
        })
      ) {
        (values as Record<string, unknown>)["probe"] = addDevicePrefill.probeId;
      }

      /*
       * The site whose default SNMPv3 credentials signed the traps it sent
       * before it was a device (#11174): added there, it is polled with
       * them and its traps are taken as its neighbours' are.
       */
      if (addDevicePrefill.siteId) {
        (values as Record<string, unknown>)["site"] = addDevicePrefill.siteId;
      }

      return values;
    }, [addDevicePrefill, probeOptions]);

  /*
   * What an empty list offers besides Add Device: the other way in, a scan
   * that finds the devices for you. Only when the list is truly empty - a
   * chip that hides every row gets "Clear Filters" instead, from the facet
   * bar's own empty state.
   */
  const devicesEmptyState: EmptyStateOptions = {
    actions: [
      {
        title: "Discover Devices",
        icon: IconProp.Search,
        style: TableEmptyStateActionStyle.Button,
        dataTestId: "network-devices-empty-discover",
        onClick: (): void => {
          Navigation.navigate(
            getNetworkQuickActionRoute(NetworkQuickAction.DiscoverDevices),
          );
        },
      },
    ],
    // The chips' own state last, so a filter that hides every row wins.
    ...facetEmptyState,
  };

  type ResolveSiteProbeIdFunction = (siteId: string) => Promise<string>;

  /** The site's own default probe, fetched at most once per site id. */
  const resolveSiteProbeId: ResolveSiteProbeIdFunction = async (
    siteId: string,
  ): Promise<string> => {
    const cached: string | undefined = siteProbeIds.current.get(siteId);

    if (cached !== undefined) {
      return cached;
    }

    const site: NetworkSite | null = await ModelAPI.getItem<NetworkSite>({
      modelType: NetworkSite,
      id: new ObjectID(siteId),
      select: {
        probeId: true,
      },
    });

    const siteProbeId: string = site?.probeId?.toString() || "";

    siteProbeIds.current.set(siteId, siteProbeId);

    return siteProbeId;
  };

  type OnSiteSelectedFunction = (
    value: unknown,
    currentFormValues: FormValues<NetworkDevice>,
    setNewFormValues: (currentFormValues: FormValues<NetworkDevice>) => void,
  ) => void;

  /*
   * Picking a site fills in the site's default probe.
   *
   * A site carries the probe deployed on its network precisely so that every
   * device registered into it does not have to be told again, and the probe
   * is a required field here — so the site's answer is filled in where the
   * operator can see and change it, rather than left blank for them to guess
   * at.
   *
   * It never overwrites a probe the operator picked themselves: the box is
   * refilled only while it still holds a value this form put there (the
   * single-custom-probe default, or the probe filled in for a previously
   * chosen site).
   *
   * The values written are the snapshot taken when the site changed, plus the
   * site and the probe — an edit made on this step during the one request
   * this costs would be rolled back with it. That is the whole exposure, it
   * is one round trip wide, and it is visible when it happens.
   */
  const onSiteSelected: OnSiteSelectedFunction = (
    value: unknown,
    currentFormValues: FormValues<NetworkDevice>,
    setNewFormValues: (currentFormValues: FormValues<NetworkDevice>) => void,
  ): void => {
    const siteId: string = String(value || "").trim();

    // Clearing the site says nothing about which probe can reach the device.
    if (!siteId) {
      return;
    }

    const currentProbeId: string = String(
      (currentFormValues as Record<string, unknown>)["probe"] || "",
    ).trim();

    const isOperatorsOwnChoice: boolean =
      currentProbeId.length > 0 &&
      currentProbeId !== defaultProbeId &&
      currentProbeId !== lastAutoFilledProbeId.current;

    if (isOperatorsOwnChoice) {
      return;
    }

    resolveSiteProbeId(siteId)
      .then((siteProbeId: string): void => {
        // A site with no default probe leaves whatever is in the box.
        if (!siteProbeId || siteProbeId === currentProbeId) {
          return;
        }

        lastAutoFilledProbeId.current = siteProbeId;

        /*
         * The site is written back beside the probe on purpose: this write
         * lands after the dropdown's own setFieldValue, over values that were
         * snapshot before it, so a write carrying only the probe would undo
         * the very selection that triggered it.
         */
        setNewFormValues({
          ...currentFormValues,
          site: siteId,
          probe: siteProbeId,
        });
      })
      .catch(() => {
        /*
         * Non-fatal on purpose, and NOT cached: the probe field is required
         * and visible, so a site whose probe could not be read costs the
         * operator one pick rather than the form, and the next site change
         * asks again instead of remembering a failure as an answer.
         */
      });
  };

  const fetchProbes: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    try {
      const probes: Array<Probe> = await ProbeUtil.getAllProbes();
      setProbes(probes);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchProbes().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  // Back from the "Add a probe" tab: the new probe is in the list at once.
  useRefreshProbesOnFocus(setProbes);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  return (
    <Fragment>
      {pingMonitorNotice && (
        <Alert
          dataTestId="network-device-ping-monitor-notice"
          type={pingMonitorNotice.type}
          title={pingMonitorNotice.message}
          onClose={() => {
            setPingMonitorNotice(null);
          }}
        />
      )}
      <UnboundDevicesBanner onShowUnboundDevices={onShowUnboundDevices} />
      <DeviceSummaryCards
        facetSelections={facetSelections}
        facetOperators={facetOperators}
        onTileClick={onSummaryTileClick}
      />
      <ModelTable<NetworkDevice>
        modelType={NetworkDevice}
        // Archive in each row's ⋯ menu, as in Bulk Actions.
        actionButtons={[...archiveRowActions]}
        id={NETWORK_DEVICES_TABLE_ID}
        userPreferencesKey={NETWORK_DEVICES_TABLE_ID}
        refreshToggle={refreshToggle}
        query={mergeFiltersIntoQuery(BASE_DEVICE_QUERY)}
        onFetchSuccess={(data: Array<NetworkDevice>) => {
          onResourcesFetched(data);
        }}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        /*
         * No snapshot note any more: the Status chip filters on a stored
         * verdict rather than on a wall-clock window taken when the value was
         * picked, so there is no drift between the rows and the pills for a
         * note to have to explain.
         */
        topContent={filterBar}
        /*
         * "No network devices yet" under a chip that matched nothing reads as
         * an empty project. The chips are the bar's own state, so the table is
         * told about them: it says nothing matches and offers to clear them.
         */
        emptyState={devicesEmptyState}
        isDeleteable={true}
        // Archive is the reversible way off this list.
        deleteConfirmationWarning={ARCHIVE_INSTEAD_OF_DELETE}
        isEditable={false}
        isCreateable={true}
        /*
         * "Add Device": the device is what is being added, and inside Network
         * it needs no "Network" in front of it.
         */
        createVerb={ADD_DEVICE_CREATE_VERB}
        singularName={ADD_DEVICE_SINGULAR_NAME}
        pluralName={ADD_DEVICE_PLURAL_NAME}
        showCreateForm={isAddDeviceRequested}
        createInitialValues={addDeviceInitialValues}
        showRefreshButton={true}
        /*
         * Bulk "Delete" is not listed here - ModelTable adds it to a table
         * whose rows are deleted from it (isDeleteable), for anyone who may
         * delete the model (issue #3559: cleaning up a fleet of stale or
         * duplicated devices one row at a time is not a real option). What
         * else leaves with a device is DeleteConsequences' sentence, said by
         * every Delete of one.
         */
        bulkActions={{
          buttons: [
            ...siteBulkActions,
            ...deviceRoleBulkActions,
            ...labelBulkActions,
            ...ownerBulkActions,
            ...vendorTemplateBulkActions,
            ...oidTemplateBulkActions,
            ...snmpWalkBulkActions,
            ...snmpCredentialProfileBulkActions,
            ...switchToProbePollingBulkActions,
            ...createDeviceMonitorBulkActions,
            ...createPingMonitorBulkActions,
            ...applyNamingRulesBulkActions,
            ...shortenDeviceNameBulkActions,
            ...archiveBulkActions,
          ],
        }}
        name="Network Devices"
        isViewable={true}
        /*
         * The DNS name too: a device renamed to its short hostname — by the
         * scan setting or the bulk action — has to stay findable by the full
         * name people know it by.
         */
        searchableFields={["name", "description", "dnsName"]}
        /*
         * The Vendor filter read `vendor` before it read the maker the
         * server keeps (issue #9363): a link or a bookmark made then still
         * filters by Vendor.
         */
        renamedFilterKeys={{ vendor: "manufacturer" }}
        /*
         * Only what the chips cannot express — free text.
         *
         * Status, Last Seen, Interfaces, Site, Probe and Labels have all moved to
         * the facet bar, and their fields have to be gone from here:
         * BaseModelTable spreads this popup's query OVER the page's, so a popup
         * filter on a chip's field would replace the chip's constraint silently,
         * while the chip and the lit tile above carried on claiming it applied.
         */
        filters={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              hostname: true,
            },
            title: "Hostname",
            type: FieldType.Text,
          },
          {
            /*
             * The maker the Vendor / Model column shows (issue #9363), which
             * the server keeps on each device: the vendor saved on it or read
             * by its poll, or else what its SNMP identity, its controller or
             * the Discovered Devices list names. The `vendor` column alone
             * missed every device whose maker came from anywhere else.
             */
            field: {
              manufacturer: true,
            },
            title: "Vendor",
            type: FieldType.Text,
          },
          {
            /*
             * No chip owns `oidTemplateId`, so this one is free to live here:
             * it is how an operator finds the fleet a template already covers
             * — and, after a bulk link, how they check it landed.
             */
            field: {
              oidTemplate: {
                name: true,
              },
            },
            title: "OID Collection Template",
            type: FieldType.Entity,
            filterEntityType: NetworkDeviceOidTemplate,
            filterQuery: {
              projectId: ProjectUtil.getCurrentProjectId()!,
            },
            filterDropdownField: {
              label: "name",
              value: "_id",
            },
          },
        ]}
        cardProps={{
          title: "Devices",
          description:
            "Switches, routers, firewalls and anything else with an address. Each is pinged by its probe, or watched by a monitor.",
        }}
        showViewIdButton={true}
        onBeforeCreate={async (
          item: NetworkDevice,
          miscDataProps: JSONObject,
        ): Promise<NetworkDevice> => {
          /*
           * Only a TRUTHY checkbox reaches miscDataProps (ModelForm drops
           * false), which is exactly the "off unless ticked" this needs.
           */
          /*
           * Name is optional on this form: a device added without one is
           * named after its hostname - the same rule the server applies, so
           * the Ping monitor below is named after the name the device gets.
           */
          item.name = getDeviceNameForCreate(item.name, item.hostname);

          pendingPingMonitorRequest.current = {
            wantsPingMonitor: Boolean(
              miscDataProps[CREATE_PING_MONITOR_FIELD_KEY],
            ),
            probeIds: readProbeIds(miscDataProps[PING_PROBES_FIELD_KEY]),
            deviceName: item.name || "",
            hostname: item.hostname || "",
          };

          return item;
        }}
        onCreateSuccess={async (
          createdDevice: NetworkDevice,
        ): Promise<NetworkDevice> => {
          const request: PendingPingMonitorRequest | null =
            pendingPingMonitorRequest.current;
          pendingPingMonitorRequest.current = null;

          /*
           * The ticked box is the whole condition now. It used to be one of
           * four, because the opt-in only applied to a monitor-backed device
           * with nothing bound; this form registers probe-polled devices
           * only, and a Ping monitor is a fair thing to want on any of them.
           * What has not changed is that a request is consumed once (the ref
           * is cleared above), so a second create cannot reuse it.
           */
          if (!request || !request.wantsPingMonitor || !createdDevice.id) {
            return createdDevice;
          }

          const deviceName: string = createdDevice.name || request.deviceName;

          try {
            const provisioned: ProvisionedPingMonitor =
              await provisionPingMonitorForDevice({
                deviceId: createdDevice.id,
                deviceName: deviceName,
                address: createdDevice.hostname || request.hostname,
                probeIds: request.probeIds,
                origin: PingMonitorOrigin.DeviceCreateForm,
              });

            setPingMonitorNotice({
              type: AlertType.SUCCESS,
              message: pingMonitorProvisionedMessage(provisioned.monitorName),
            });
          } catch (err) {
            /*
             * The device exists and stays — that is the whole point of
             * creating it first. Say so, say what the device still does
             * (its probe polls it either way), and say what it does not.
             */
            setPingMonitorNotice({
              type: AlertType.DANGER,
              message: translator.translateTemplate(
                "{{deviceName}} was created and its probe polls it as usual, but its Ping monitor was not created: {{error}} Nothing raises an incident for this device yet — open it and use Create Ping Monitor to try again.",
                {
                  deviceName: deviceName,
                  error: errorInSentence(API.getFriendlyMessage(err)),
                },
              ),
            });
          }

          setRefreshToggle(ObjectID.generate().toString());

          return createdDevice;
        }}
        /*
         * One page, four questions, and no "how is this device monitored?"
         * among them. Adding a device is a statement about the device: its
         * address, what it is called, where it is, and which probe can reach
         * it. Only the address has no answer the form can give - the name
         * defaults to it, the site is optional, and the probe is filled in
         * wherever there is one answer (the site's, or the project's only
         * custom probe).
         *
         * SNMP and the rarely needed fields fold away under their own
         * headers (AddDeviceForm.ts says why), so the form ends in Add Device
         * with nothing to walk through first. The bound-monitor override is
         * a rare answer to "this one thing cannot be polled", and it lives on
         * the device's Settings page where the operator meets it already
         * knowing what their device is.
         */
        formFields={[
          {
            /*
             * First: the one thing only the person adding the device knows,
             * and the thing everything else (the default name, the Ping
             * monitor) is built from.
             */
            field: {
              hostname: true,
            },
            title: "Hostname",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "10.0.0.1 or switch-01.example.com",
            description: ADD_DEVICE_HOSTNAME_DESCRIPTION,
          },
          {
            /*
             * Optional: left empty, the device is named after its hostname
             * (onBeforeCreate here, and NetworkDeviceService for the API).
             */
            field: {
              name: true,
            },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: ADD_DEVICE_NAME_PLACEHOLDER,
            description: ADD_DEVICE_NAME_DESCRIPTION,
          },
          {
            /*
             * Asked BEFORE the probe, because it answers it: a site carries
             * the probe deployed on its network, and picking one fills the
             * probe box in below (onSiteSelected).
             */
            field: {
              site: true,
            },
            title: "Site",
            description: ADD_DEVICE_SITE_DESCRIPTION,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: NetworkSite,
              labelField: "name",
              valueField: "_id",
            },
            onChange: onSiteSelected,
            required: false,
            placeholder: ADD_DEVICE_SITE_PLACEHOLDER,
          },
          {
            field: {
              probe: true,
            },
            title: "Probe",
            /*
             * Required, for every device this form creates. A probe-polled
             * device with no probe is nothing at all: nothing pings it,
             * nothing walks it, and it sits on Pending wearing "No probe"
             * until somebody notices.
             */
            description: hasProjectProbe(probes)
              ? ADD_DEVICE_PROBE_DESCRIPTION
              : ADD_DEVICE_NO_PROBE_DESCRIPTION,
            /*
             * The Network Overview's "Add a probe" dialog, in a new tab so
             * this form is not lost; the probes are read again when the
             * person comes back (onWindowFocus, below).
             */
            sideLink: {
              text: ADD_PROBE_LINK_TEXT,
              url: getNetworkQuickActionRoute(NetworkQuickAction.AddProbe),
              openLinkInNewTab: true,
            },
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: groupedProbeOptions,
            required: true,
            // "" when the project has no single obvious probe — see above.
            defaultValue: defaultProbeId,
            placeholder: "Probe",
          },
          /*
           * SNMP, folded. A device without it is pinged: it has a status and
           * a response time from its first poll. With a community string (or
           * a v3 user, or a saved credential profile) the same probe walks it
           * as well - interfaces, traffic, hardware and health. The folded
           * header says that in one sentence instead of asking nine
           * questions.
           */
          ...getNetworkDeviceSnmpFormFields({
            collapsibleSection: ADD_DEVICE_SNMP_SECTION,
          }),
          {
            /*
             * Last in the fold: the shared set a fleet points at. The
             * device's own credentials above win when both are set, and the
             * site can carry a default set too.
             */
            field: {
              snmpCredentialProfile: true,
            },
            title: "SNMP Credential Profile",
            collapsibleSection: ADD_DEVICE_SNMP_SECTION,
            description: ADD_DEVICE_CREDENTIAL_PROFILE_DESCRIPTION,
            sideLink: {
              text: "Manage credential profiles",
              url: RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.NETWORK_DEVICE_SETTINGS_SNMP_CREDENTIAL_PROFILES
                ] as Route,
              ),
              openLinkInNewTab: true,
            },
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: NetworkSnmpCredentialProfile,
              labelField: "name",
              valueField: "_id",
            },
            required: false,
            placeholder: ADD_DEVICE_CREDENTIAL_PROFILE_PLACEHOLDER,
          },
          /*
           * More fields: what most devices never need, listed by name on the
           * folded header.
           */
          {
            field: {
              description: true,
            },
            title: "Description",
            collapsibleSection: ADD_DEVICE_MORE_FIELDS,
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Core switch in the US East datacenter",
          },
          {
            field: {
              networkDeviceRole: true,
            },
            title: DEVICE_ROLE_FIELD_TITLE,
            collapsibleSection: ADD_DEVICE_MORE_FIELDS,
            description: DEVICE_ROLE_FIELD_DESCRIPTION,
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: DEVICE_ROLE_DROPDOWN_MODAL,
            sideLink: getDeviceRoleSettingsLink(),
            required: false,
            placeholder: DEVICE_ROLE_FIELD_PLACEHOLDER,
          },
          /*
           * The device's other address: the one a switch's forwarding table
           * knows it by, which is how a ping-only device lands on its switch
           * port on the map. A router's ARP table usually fills it in.
           */
          getMacAddressFormField({
            collapsibleSection: ADD_DEVICE_MORE_FIELDS,
          }),
          {
            /*
             * Not a NetworkDevice column — see CREATE_PING_MONITOR_FIELD_KEY.
             * overrideField keeps it out of the device payload and
             * showEvenIfPermissionDoesNotExist is required because there is
             * no column to derive field permissions from (the same shape as
             * the monitor create form's `probes` field).
             */
            overrideField: {
              [CREATE_PING_MONITOR_FIELD_KEY]: true,
            },
            overrideFieldKey: CREATE_PING_MONITOR_FIELD_KEY,
            showEvenIfPermissionDoesNotExist: true,
            title: ADD_DEVICE_PING_MONITOR_TITLE,
            collapsibleSection: ADD_DEVICE_MORE_FIELDS,
            showIf: shouldOfferPingMonitor,
            description: ADD_DEVICE_PING_MONITOR_DESCRIPTION,
            fieldType: FormFieldSchemaType.Checkbox,
            required: false,
          },
          {
            overrideField: {
              [PING_PROBES_FIELD_KEY]: true,
            },
            overrideFieldKey: PING_PROBES_FIELD_KEY,
            showEvenIfPermissionDoesNotExist: true,
            title: "Ping from probes",
            collapsibleSection: ADD_DEVICE_MORE_FIELDS,
            /*
             * Only once the opt-in is ticked, and only when there is a probe
             * to offer. Global probes sit on the public internet and cannot
             * reach an RFC1918 address, so an operator on a private network
             * needs to be able to name the probe that can.
             */
            showIf: (values: FormValues<NetworkDevice>): boolean => {
              return (
                shouldOfferPingMonitor() &&
                Boolean(
                  (values as Record<string, unknown>)[
                    CREATE_PING_MONITOR_FIELD_KEY
                  ],
                ) &&
                probes.length > 0
              );
            },
            description: ADD_DEVICE_PING_PROBES_DESCRIPTION,
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownOptions: probeOptions,
            required: false,
            placeholder: "Project default probes",
          },
        ]}
        columns={[
          {
            field: {
              _id: true,
            },
            title: "Status",
            headerTooltip: NETWORK_DEVICE_METRIC_DESCRIPTIONS.deviceStatus,
            type: FieldType.Element,
            getElement: (item: NetworkDevice): ReactElement => {
              /*
               * A monitor-backed device is never polled, so SNMP freshness
               * says nothing about it — its monitor is the only thing that
               * knows whether it is up, and without this branch every one of
               * them would sit on "Pending" forever.
               */
              if (
                NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
                  item.monitoringMethod,
                )
              ) {
                if (!item.currentMonitorStatus?.name) {
                  /*
                   * Pending is the verdict; "No monitor" is the qualifier
                   * that says whether it will ever change on its own. A
                   * second pill and not a fourth verdict — see
                   * NO_MONITOR_QUALIFIER.
                   */
                  if (isUnboundMonitorBackedDevice(item)) {
                    return (
                      <div className="flex items-center gap-1.5">
                        <Pill
                          text="Pending"
                          color={Gray500}
                          size={PillSize.Small}
                          tooltip={UNBOUND_MONITOR_BACKED_PENDING_TOOLTIP}
                        />
                        <Pill
                          text={NO_MONITOR_QUALIFIER.text}
                          color={Gray500}
                          size={PillSize.Small}
                          tooltip={NO_MONITOR_QUALIFIER.tooltip}
                        />
                      </div>
                    );
                  }

                  /*
                   * Bound, but the monitor is not checked - its monitoring
                   * is off, or it is archived - so it gives the device no
                   * verdict (issue #6965): Pending, and the qualifier says
                   * why it will not change until the monitor is checked
                   * again.
                   */
                  const notCheckedQualifier: {
                    text: string;
                    tooltip: string;
                    pendingTooltip: string;
                  } | null = getBoundMonitorNotCheckedQualifier(item);

                  if (notCheckedQualifier) {
                    return (
                      <div className="flex items-center gap-1.5">
                        <Pill
                          text="Pending"
                          color={Gray500}
                          size={PillSize.Small}
                          tooltip={notCheckedQualifier.pendingTooltip}
                        />
                        <Pill
                          text={notCheckedQualifier.text}
                          color={Gray500}
                          size={PillSize.Small}
                          tooltip={notCheckedQualifier.tooltip}
                        />
                      </div>
                    );
                  }

                  return (
                    <Pill
                      text="Pending"
                      color={Gray500}
                      size={PillSize.Small}
                      tooltip={BOUND_MONITOR_PENDING_TOOLTIP}
                    />
                  );
                }

                return (
                  <Pill
                    text={item.currentMonitorStatus.name}
                    isUserContent={isRecordNameAsWritten(
                      StateListType.MonitorStatus,
                      item.currentMonitorStatus.name,
                    )}
                    color={item.currentMonitorStatus.color || Gray500}
                    size={PillSize.Small}
                    tooltip="Reported by the monitor bound to this device."
                  />
                );
              }

              const reachability: DeviceReachabilityResult =
                DeviceStatusUtil.getReachability(item);

              /*
               * The qualifiers ride along as second pills beside the
               * verdict rather than replacing it — see the qualifier notes
               * in DeviceStatusUtil. "No probe" is the Pending that never
               * resolves on its own for a probe-polled device; "SNMP
               * failing" qualifies an Up whose walk is not keeping up (the
               * device answers ping, its interfaces and inventory are
               * frozen); "Stale" says nothing has polled the device lately.
               * The row still says what the last poll found; the second
               * pill says what to do about it.
               */
              const qualifierPills: Array<ReactElement> = [];

              if (isUnpolledProbeDevice(item)) {
                qualifierPills.push(
                  <Pill
                    key="no-probe"
                    text={NO_PROBE_QUALIFIER.text}
                    color={Gray500}
                    size={PillSize.Small}
                    tooltip={NO_PROBE_QUALIFIER.tooltip}
                  />,
                );
              }

              if (isSnmpFailing(item)) {
                qualifierPills.push(
                  <Pill
                    key="snmp-failing"
                    text={SNMP_FAILING_QUALIFIER.text}
                    color={Yellow500}
                    size={PillSize.Small}
                    tooltip={SNMP_FAILING_QUALIFIER.tooltip}
                  />,
                );
              }

              if (reachability.isStale) {
                qualifierPills.push(
                  <Pill
                    key="stale"
                    text="Stale"
                    color={Yellow500}
                    size={PillSize.Small}
                    tooltip={getStaleQualifierTooltip(
                      item,
                      reachability.staleWindowInMinutes,
                    )}
                  />,
                );
              }

              let verdictPill: ReactElement;

              if (reachability.status === NetworkDeviceStatus.Up) {
                verdictPill = (
                  <Pill
                    text="Up"
                    color={Green}
                    size={PillSize.Small}
                    tooltip={PROBE_POLLED_UP_TOOLTIP}
                  />
                );
              } else if (reachability.status === NetworkDeviceStatus.Down) {
                verdictPill = (
                  <Pill
                    text="Down"
                    color={Red500}
                    size={PillSize.Small}
                    tooltip={PROBE_POLLED_DOWN_TOOLTIP}
                  />
                );
              } else {
                verdictPill = (
                  <Pill
                    text="Pending"
                    color={Gray500}
                    size={PillSize.Small}
                    tooltip={NEVER_POLLED_PENDING_TOOLTIP}
                  />
                );
              }

              if (qualifierPills.length === 0) {
                return verdictPill;
              }

              return (
                <div className="flex flex-wrap items-center gap-1.5">
                  {verdictPill}
                  {qualifierPills}
                </div>
              );
            },
          },
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Element,
            // Its name, and its own data under it: the cell reads the name's way.
            getLineText: (item: NetworkDevice): string | undefined => {
              return item.name;
            },
            getElement: (item: NetworkDevice): ReactElement => {
              const route: Route = RouteUtil.populateRouteParams(
                RouteMap[PageMap.NETWORK_DEVICE_VIEW] as Route,
                {
                  modelId: new ObjectID(item._id as string),
                },
              );
              return (
                <div>
                  <AppLink
                    to={route}
                    className="text-sm font-medium text-gray-900 hover:underline"
                  >
                    {(item.name as string) || <TableEmptyValue />}
                  </AppLink>
                  {/*
                   * The SNMP name under the name, when it is a different
                   * one: a device named after it read "core-sw-01" twice.
                   */}
                  {isDifferentText(item.sysName, item.name) && (
                    <div className="text-xs text-gray-500">{item.sysName}</div>
                  )}
                </div>
              );
            },
          },
          {
            field: {
              hostname: true,
            },
            title: "Hostname",
            type: FieldType.Text,
            hideOnMobile: true,
          },
          {
            /*
             * Sorted by the maker it shows (issue #9363): the server keeps
             * on each device the maker its asset facts name, which is what
             * the cell draws below and what the Vendor filter matches. Keyed
             * by the `vendor` column, the header put every device whose
             * maker came from discovery, its controller or its sysDescr
             * where a device with none goes.
             */
            field: {
              manufacturer: true,
            },
            /*
             * The identity it had while keyed by `vendor`, so whoever hid or
             * moved it with Customize Columns keeps it hidden or moved.
             */
            id: "vendor",
            title: "Vendor / Model",
            type: FieldType.Element,
            hideOnMobile: true,
            /*
             * The device's asset facts (issue #4569), so the list names the
             * same maker and model as the device's page and its Inventory
             * item: ENTITY-MIB's, else what the sysDescr names - a Meraki MX
             * implements no ENTITY-MIB and reports "Meraki MX85".
             */
            getElement: (item: NetworkDevice): ReactElement => {
              const facts: NetworkDeviceAssetFacts =
                getNetworkDeviceAssetFacts(item);

              if (!facts.manufacturer && !facts.model) {
                return <TableEmptyValue />;
              }

              return (
                <div>
                  <div className="text-sm text-gray-900">
                    {facts.manufacturer || <TableEmptyValue />}
                  </div>
                  {facts.model && (
                    <div className="text-xs text-gray-500">{facts.model}</div>
                  )}
                </div>
              );
            },
            getExportValue: (item: NetworkDevice): string => {
              return getNetworkDeviceAssetFacts(item).manufacturer || "";
            },
          },
          {
            field: {
              oidTemplate: {
                name: true,
              },
            },
            title: "Template",
            type: FieldType.Entity,
            hideOnMobile: true,
            /*
             * Off until someone asks for it (Customize Columns): most devices
             * collect their vendor's health template or none, and a column of
             * dashes is one more thing to read on every row.
             */
            isHiddenByDefault: true,
            /*
             * `selectedProperty` and `getElement` do two different jobs and
             * both are needed. Without the first, the column key is the
             * relation itself, so the cell stringifies to "[object Object]"
             * and the CSV exporter — which never calls getElement — writes
             * the raw object (OneUptime/oneuptime#3490). Naming the property
             * extends the key to "oidTemplate.name", which both resolve to
             * the string.
             */
            selectedProperty: "name",
            getElement: (item: NetworkDevice): ReactElement => {
              return <OidTemplateElement oidTemplate={item["oidTemplate"]} />;
            },
          },
          {
            field: {
              networkDeviceRole: {
                name: true,
                topologyIcon: true,
              },
            },
            title: "Role",
            type: FieldType.Entity,
            hideOnMobile: true,
            // Off until asked for: most rows read "Auto", worked out by SNMP.
            isHiddenByDefault: true,
            /*
             * Same pair as the Template column above and for the same reason:
             * `selectedProperty` keeps the CSV exporter (which never calls
             * getElement) from writing the raw relation object.
             */
            selectedProperty: "name",
            getElement: (item: NetworkDevice): ReactElement => {
              if (!item.networkDeviceRole?.name) {
                /*
                 * Not "none": an unassigned role means the classifier works it
                 * out from the device's SNMP identity, which is the intended
                 * state for most devices rather than a gap to fill in.
                 */
                return (
                  <span
                    className="text-sm text-gray-500"
                    title={translator.translateText(
                      "No role assigned — worked out from the device's SNMP identity.",
                    )}
                  >
                    {translator.translateText("Auto")}
                  </span>
                );
              }

              // With the icon the map draws the role with (#12555).
              return (
                <RoleNameWithIcon
                  name={item.networkDeviceRole.name}
                  icon={item.networkDeviceRole.topologyIcon}
                />
              );
            },
          },
          {
            field: {
              site: {
                name: true,
                _id: true,
              },
            },
            title: "Site",
            type: FieldType.Entity,
            hideOnMobile: true,
            getElement: (item: NetworkDevice): ReactElement => {
              if (!item.site?.name || !item.site?._id) {
                return <TableEmptyValue />;
              }

              const route: Route = RouteUtil.populateRouteParams(
                RouteMap[PageMap.NETWORK_SITE_VIEW] as Route,
                {
                  modelId: new ObjectID(item.site._id.toString()),
                },
              );

              return (
                <AppLink
                  to={route}
                  className="text-sm text-gray-900 hover:underline"
                >
                  {item.site.name}
                </AppLink>
              );
            },
          },
          {
            field: {
              probe: {
                name: true,
                iconFileId: true,
              },
            },
            title: "Probe",
            type: FieldType.Entity,
            hideOnMobile: true,
            /*
             * Off until asked for: most projects poll every device from the
             * same probe, so the column says one name on every row. The
             * Probe chip still filters by it.
             */
            isHiddenByDefault: true,
            getElement: (item: NetworkDevice): ReactElement => {
              /*
               * A monitor-backed device is never walked, so it has no probe
               * BY DESIGN — the import path withholds one deliberately
               * because a host that answered no SNMP has nothing to walk
               * with. Rendering the shared element's "No probe found." on it
               * reads as a lookup failure and sent operators hunting for a
               * probe to assign, which is what OneUptime/oneuptime#3447 is.
               */
              if (
                NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
                  item.monitoringMethod,
                )
              ) {
                return (
                  <span
                    className="text-sm text-gray-500"
                    title={translator.translateText(
                      "Monitor-backed devices are not polled by a probe. Their status comes from the monitor bound to them.",
                    )}
                  >
                    {translator.translateText("Not polled")}
                  </span>
                );
              }

              return <ProbeElement probe={item["probe"]} />;
            },
          },
          {
            field: {
              interfacesUp: true,
            },
            title: "Interfaces (Up / Down)",
            headerTooltip:
              NETWORK_DEVICE_METRIC_DESCRIPTIONS.deviceInterfacesUpDown,
            type: FieldType.Element,
            getElement: (item: NetworkDevice): ReactElement => {
              /*
               * Interface counts are written by the SNMP walk and by nothing
               * else, so on a monitor-backed device they are not "zero
               * interfaces" — they are "never collected". "0 / 0" states the
               * device has no working ports, which is a different and wrong
               * claim (#3447).
               */
              if (
                NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
                  item.monitoringMethod,
                )
              ) {
                return (
                  <TableEmptyValue
                    title={translator.translateText(
                      "Interface inventory comes from an SNMP walk, which does not run on a monitor-backed device.",
                    )}
                  />
                );
              }

              /*
               * The same claim on a probe-polled device that is pinged and
               * never walked: it has no credentials, so nothing has ever
               * collected its interfaces. "No SNMP" says what is missing;
               * a device that has not been polled at all gets "—", because
               * before the first poll nothing is known either way.
               */
              if (hasNoSnmpInventory(item)) {
                return (
                  <span
                    className="text-sm text-gray-500"
                    title={NO_SNMP_INTERFACES_LABEL.tooltip}
                  >
                    {NO_SNMP_INTERFACES_LABEL.text}
                  </span>
                );
              }

              if (!item.lastPolledAt) {
                return (
                  <TableEmptyValue
                    title={translator.translateText(
                      "Interfaces are collected by the first successful SNMP walk. This device has not been polled yet.",
                    )}
                  />
                );
              }

              const up: number = (item.interfacesUp as number) || 0;
              const down: number = (item.interfacesDown as number) || 0;
              return (
                <span className="text-sm font-medium">
                  <span className="text-emerald-700">{up}</span>
                  <span className="text-gray-400"> / </span>
                  <span className={down > 0 ? "text-red-700" : "text-gray-500"}>
                    {down}
                  </span>
                </span>
              );
            },
          },
          {
            field: {
              lastSeenAt: true,
            },
            title: "Last Seen",
            type: FieldType.Element,
            getElement: (item: NetworkDevice): ReactElement => {
              /*
               * `lastSeenAt` only ever moves when a probe's poll reaches
               * the device (ping or SNMP), so a monitor-backed device's is
               * NULL for life. "Never" reads as "this device has not been
               * reachable once", which is exactly the wrong thing to tell
               * an operator whose ping monitor says it is up (#3447).
               */
              if (
                !item.lastSeenAt &&
                NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
                  item.monitoringMethod,
                )
              ) {
                return (
                  <TableEmptyValue
                    title={translator.translateText(
                      "Last contact is stamped by a probe's poll, which does not run on a monitor-backed device. Its status comes from the monitor bound to it.",
                    )}
                  />
                );
              }

              if (!item.lastSeenAt) {
                return (
                  <span className="text-sm text-gray-500">
                    {translator.translateText("Never")}
                  </span>
                );
              }

              const lastSeen: Date = OneUptimeDate.fromString(item.lastSeenAt);

              return (
                <span
                  className="text-sm text-gray-600"
                  title={OneUptimeDate.getDateAsLocalFormattedString(lastSeen)}
                >
                  {OneUptimeDate.fromNow(lastSeen)}
                </span>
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
            /*
             * Hidden by default, like Template, Role and Probe: at a laptop's
             * width the list ran past its card, cutting Last Seen in half and
             * hiding the row's actions, and "No labels attached." on every
             * row was the widest cell. The Labels filter above the list and
             * Customize Columns still have it.
             */
            isHiddenByDefault: true,
            getElement: (item: NetworkDevice): ReactElement => {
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
            // Hidden by default like Labels: the Owner chip above still has it.
            isHiddenByDefault: true,
            getElement: (item: NetworkDevice): ReactElement => {
              return (
                <OwnersCell
                  owners={getOwnersForResource(item)}
                  isLoading={isLoadingOwners}
                />
              );
            },
          },
        ]}
        selectMoreFields={{
          /*
           * Carries `monitoringMethod` and `currentMonitorStatus` as well as
           * the poll columns: the status pill reads a monitor-backed
           * device's health from its monitor, not from a poll — nothing
           * polls those, so the poll columns alone would leave every one of
           * them stuck on "Pending". It also carries `isSnmpReachable`,
           * `probeId` and `isPollingEnabled`, which the "SNMP failing" and
           * "No probe" qualifier pills are decided from.
           */
          ...DEVICE_STATUS_SELECT,
          // For the "No monitor" qualifier beside a monitor-backed Pending.
          monitorId: true,
          // For the "Monitoring off" and "Monitor archived" qualifiers.
          ...DEVICE_BOUND_MONITOR_SELECT,
          /*
           * For the Stale pill: whether the device waits its turn on a
           * probe that is behind, and which (#12619). Added to what the
           * Probe column reads of the probe, not in place of it.
           */
          ...DEVICE_PROBE_WAIT_SELECT,
          interfacesDown: true,
          sysName: true,
          /*
           * What the Vendor / Model cell reads its maker and model from,
           * through the asset facts. The column itself is keyed by the maker
           * the server keeps (manufacturer), which it sorts by.
           */
          vendor: true,
          deviceModel: true,
          /*
           * What "Shorten Names to Hostname" plans its confirmation from and
           * checks each row against before renaming it. Selected explicitly
           * rather than relying on the Name and Hostname columns happening to
           * be declared: DNS Name has no column of its own, and a row missing
           * its hostname would lose its " (10.0.0.5)" suffix handling, while
           * one missing its DNS name would misstate what the rename keeps.
           */
          name: true,
          hostname: true,
          dnsName: true,
          /*
           * What the site, role and vendor template actions read off a row:
           * whether "Clear Site" / "Clear Device Role" would clear anything,
           * and the vendor template dialog's preview of which template each
           * device gets (its SNMP identity, and whether an OID Collection
           * Template already decides what it collects). Selected here rather
           * than left to the Site, Role and Template columns, which a viewer
           * can hide - and two of which are hidden by default. The SNMP
           * identity is also what the Vendor / Model cell reads a maker and a
           * model from when ENTITY-MIB gave none (issue #4569).
           */
          siteId: true,
          networkDeviceRoleId: true,
          oidTemplateId: true,
          sysObjectId: true,
          sysDescr: true,
          /*
           * What discovery read about a device its own poll has not, and
           * when its poll last did (issue #5185): a switch OneUptime only
           * pings shows the maker and model the scan of its address read.
           * Only the Vendor / Model cell reads these, through the asset
           * facts; the template actions keep to the device's own identity.
           */
          discoveredDetails: true,
          lastSnmpSeenAt: true,
        }}
        onViewPage={(item: NetworkDevice): Promise<Route> => {
          return Promise.resolve(
            new Route(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.NETWORK_DEVICE_VIEW] as Route,
                {
                  modelId: item._id,
                },
              ).toString(),
            ),
          );
        }}
      />
      {siteBulkActionModals}
      {applyNamingRulesModals}
      {deviceRoleBulkActionModals}
      {labelBulkActionModals}
      {ownerBulkActionModals}
      {vendorTemplateBulkActionModals}
      {oidTemplateBulkActionModals}
      {snmpCredentialProfileBulkActionModals}
      {switchToProbePollingBulkActionModals}
      {createPingMonitorBulkActionModals}
      {createDeviceMonitorBulkActionModals}
    </Fragment>
  );
};

export default NetworkDevices;
