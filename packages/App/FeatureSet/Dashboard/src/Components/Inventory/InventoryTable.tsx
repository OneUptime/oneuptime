import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { ARCHIVE_INSTEAD_OF_DELETE } from "../Archive/ResourceArchiveCopy";
import useBulkArchiveActions from "Common/UI/Components/BulkUpdate/BulkArchiveActions";
import InventoryItemCustomField from "Common/Models/DatabaseModels/InventoryItemCustomField";
import FieldType from "Common/UI/Components/Types/FieldType";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { TableEmptyStateActionStyle } from "Common/UI/Components/Table/TableEmptyState";
import EmptyStateOptions from "Common/UI/Components/ModelTable/EmptyStateOptions";
import IconProp from "Common/Types/Icon/IconProp";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import { MANUAL_ENTITY_TYPES } from "Common/Types/Telemetry/EntityTypeGroups";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Query from "Common/Types/BaseDatabase/Query";
import ProjectUtil from "Common/UI/Utils/Project";
import Navigation from "Common/UI/Utils/Navigation";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import {
  InventoryLivenessBadge,
  InventorySourceBadge,
  InventoryTypeBadge,
} from "./InventoryBadges";
import {
  INVENTORY_TYPE_DESCRIPTORS,
  InventoryTypeDescriptor,
  getInventoryTypeLabel,
} from "./InventoryTypeCatalog";
import {
  INVENTORY_ARCHIVED_TABLE_ID,
  INVENTORY_ITEMS_TABLE_ID,
  InventoryFacetLockedQuery,
  buildInventoryFacets,
} from "./InventoryFacets";
import { fetchInventoryPlacementOptions } from "./InventoryPlacementApi";
import {
  getInventoryLiveness,
  formatMinutesAgo,
  InventoryLiveness,
} from "./InventoryLiveness";
import { getInventorySourceLabel } from "./InventorySource";
import { INVENTORY_ASSET_FIELD_LABELS } from "./InventoryAssetLabels";
import {
  INVENTORY_ASSET_FIELDS,
  InventoryAssetField,
  getInventoryAssetValue,
} from "Common/Utils/Inventory/InventoryAssetDetails";
import { getInventoryItemPlacement } from "Common/Utils/Inventory/InventoryItemPlacement";
import Columns from "Common/UI/Components/ModelTable/Columns";
import useCustomFieldFacets, {
  CustomFieldFacetsResult,
} from "../CustomFields/useCustomFieldFacets";
import useResourceOwners, {
  ResourceFacet,
  UseResourceOwnersResult,
} from "../ResourceOwners/useResourceOwners";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useMemo,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import AndroidAgentPermissions, {
  ANDROID_AGENT_PERMISSIONS_ATTRIBUTE,
  AndroidAgentPermission,
} from "Common/Types/Host/AndroidAgentPermissions";
import {
  SecurityPatchReading,
  SecurityPatchStatusPill,
  readSecurityPatch,
} from "./SecurityPatchStatus";
import DeviceManagerIds, {
  DEVICE_MANAGER_ID_TITLE,
  getDeviceManagerIdsExportValue,
} from "./DeviceManagerIds";
import { resolveInventoryRowViewRoute } from "./ResolveTypedRowLink";

/*
 * The inventory list — the one place the whole estate is listed, whatever
 * discovered it.
 *
 * Rows arrive from three directions and the Source column is what tells them
 * apart: `discovered` from OpenTelemetry resource attributes at ingest,
 * `inventory` mirrored from OneUptime's poller-collected tables (network
 * devices, cloud resources, IoT devices, ...), and `manual` for things that
 * emit no telemetry and appear in no inventory — a vendor API, an appliance —
 * which a user registers here so a dependency can terminate somewhere real.
 *
 * Create is restricted to the manual entity types. That restriction is
 * enforced server-side in InventoryItemService.onBeforeCreate; the dropdown
 * below just avoids offering choices the API would reject.
 *
 * Presentation-wise the rule is that no cell shows a wire value. Types render
 * through the catalog ("Kubernetes Pod", not `k8s.pod`), sources through their
 * descriptor, and `lastSeenAt` through the liveness rule rather than as a bare
 * timestamp — a date on its own does not answer the question the column is
 * being asked, which is "is this thing still there?".
 */

/*
 * Manual types, in catalog order, labelled for humans. Ordering matters here:
 * a dropdown of dotted strings in enum-declaration order is the kind of
 * detail that makes a form feel unfinished.
 */
const manualEntityTypeOptions: Array<DropdownOption> =
  INVENTORY_TYPE_DESCRIPTORS.filter(
    (descriptor: InventoryTypeDescriptor): boolean => {
      return MANUAL_ENTITY_TYPES.has(descriptor.entityType);
    },
  ).map((descriptor: InventoryTypeDescriptor): DropdownOption => {
    return {
      label: descriptor.label,
      value: descriptor.entityType,
    };
  });

/*
 * One column per asset fact (Common/Utils/Inventory/InventoryAssetDetails),
 * hidden until the viewer turns it on from the column picker (OneUptime
 * issue #4569). They are what a CMDB export wants - hostname, IP address,
 * serial number, model, OS - in the same columns whether a row is a host or
 * a network device, and the list's CSV export carries whichever are on.
 *
 * A row that is not a machine (a service, a pod) has no asset facts, and a
 * fact a machine has not reported is unknown: both cells read as a muted
 * dash, and both export as an empty cell. Each column reads the attribute
 * bags, so they are selected however many asset columns are showing.
 */
export const INVENTORY_ASSET_COLUMN_ID_PREFIX: string = "inventory-asset-";

export function getInventoryAssetColumns(): Columns<InventoryItem> {
  return INVENTORY_ASSET_FIELDS.map(
    (field: InventoryAssetField): Columns<InventoryItem>[number] => {
      return {
        field: {
          entityType: true,
          identifyingAttributes: true,
          descriptiveAttributes: true,
        },
        id: `${INVENTORY_ASSET_COLUMN_ID_PREFIX}${field}`,
        title: INVENTORY_ASSET_FIELD_LABELS[field],
        type: FieldType.Element,
        isHiddenByDefault: true,
        disableSort: true,
        hideOnMobile: true,
        getElement: (item: InventoryItem): ReactElement => {
          const value: string | undefined = getInventoryAssetValue(item, field);

          if (!value) {
            return <TableEmptyValue />;
          }

          return <span className="text-sm text-gray-900">{value}</span>;
        },
        getExportValue: (item: InventoryItem): string => {
          return getInventoryAssetValue(item, field) || "";
        },
      };
    },
  );
}

/*
 * An Android device's Security Patch Level (#9965), beside the asset facts
 * and hidden as they are until the viewer turns it on: the patch level as
 * the device reports it, and whether it is behind - more than 90 days old,
 * the rule the Security Patch Level filter and the Security Patch Out of
 * Date alert read (Common/Types/Host/AndroidSecurityPatch), in the words
 * the device's Asset Details card says it in (SecurityPatchStatus). The
 * CSV export carries the level itself. Anything with no patch level reads
 * the quiet dash, and exports an empty cell.
 */
export const INVENTORY_SECURITY_PATCH_COLUMN_ID: string = `${INVENTORY_ASSET_COLUMN_ID_PREFIX}${InventoryAssetField.SecurityPatch}`;

export function getInventorySecurityPatchColumn(
  now: Date,
): Columns<InventoryItem>[number] {
  return {
    field: {
      entityType: true,
      identifyingAttributes: true,
      descriptiveAttributes: true,
    },
    id: INVENTORY_SECURITY_PATCH_COLUMN_ID,
    title: INVENTORY_ASSET_FIELD_LABELS[InventoryAssetField.SecurityPatch],
    type: FieldType.Element,
    isHiddenByDefault: true,
    disableSort: true,
    hideOnMobile: true,
    getElement: (item: InventoryItem): ReactElement => {
      const reading: SecurityPatchReading | undefined = readSecurityPatch(
        getInventoryAssetValue(item, InventoryAssetField.SecurityPatch),
        now,
      );

      if (!reading) {
        return <TableEmptyValue />;
      }

      return (
        <div className="flex flex-col items-start gap-1">
          <span className="text-sm text-gray-900">{reading.level}</span>
          <SecurityPatchStatusPill status={reading.status} />
        </div>
      );
    },
    getExportValue: (item: InventoryItem): string => {
      return (
        getInventoryAssetValue(item, InventoryAssetField.SecurityPatch) || ""
      );
    },
  };
}

/*
 * Agent Permissions (#9967): on an Android device the OneUptime Android
 * agent runs on, whether it still lacks READ_LOGS, READ_DROPBOX_DATA or
 * usage access, which only adb grants - so a fleet owner finds the devices
 * to run the grants on, and exports them, with their names, serial numbers
 * and, in the Device Manager ID column beside it, the ID Esper's Secure
 * Remote ADB takes, from one list. Hidden until turned on. The CSV export
 * writes what the agent sends: the missing grants' names, or "none".
 */
export const INVENTORY_AGENT_PERMISSIONS_COLUMN_ID: string =
  "inventory-agent-permissions";

export function getInventoryAgentPermissionsColumn(): Columns<InventoryItem>[number] {
  return {
    field: {
      entityType: true,
      descriptiveAttributes: true,
    },
    id: INVENTORY_AGENT_PERMISSIONS_COLUMN_ID,
    title: "Agent Permissions",
    type: FieldType.Element,
    isHiddenByDefault: true,
    disableSort: true,
    hideOnMobile: true,
    getElement: (item: InventoryItem): ReactElement => {
      const missing: Array<AndroidAgentPermission> | undefined =
        AndroidAgentPermissions.readMissing(
          (item.descriptiveAttributes as Record<string, unknown> | undefined)?.[
            ANDROID_AGENT_PERMISSIONS_ATTRIBUTE
          ],
        );

      if (!missing) {
        return <TableEmptyValue />;
      }

      if (missing.length === 0) {
        return (
          <Pill text={AGENT_PERMISSIONS_GRANTED} tone={PillTone.Success} />
        );
      }

      return (
        <div className="flex flex-col items-start gap-1">
          <Pill text={AGENT_PERMISSIONS_MISSING} tone={PillTone.Warning} />
          <div className="flex flex-wrap gap-1">
            {missing.map((permission: AndroidAgentPermission): ReactElement => {
              return (
                <code
                  key={permission}
                  className="rounded bg-gray-100 px-1 text-xs text-gray-700"
                >
                  {permission}
                </code>
              );
            })}
          </div>
        </div>
      );
    },
    getExportValue: (item: InventoryItem): string => {
      const value: unknown = (
        item.descriptiveAttributes as Record<string, unknown> | undefined
      )?.[ANDROID_AGENT_PERMISSIONS_ATTRIBUTE];

      return AndroidAgentPermissions.readMissing(value) &&
        typeof value === "string"
        ? value.trim()
        : "";
    },
  };
}

const AGENT_PERMISSIONS_GRANTED: string = translationKey("All Granted");
const AGENT_PERMISSIONS_MISSING: string = translationKey("Missing");

/*
 * Device Manager ID (#10097): the ID each device manager that imports a
 * device knows it by, which its console and CLI reach it by - Esper's is
 * what `espercli secureadb connect --device` takes to grant the Android
 * agent's permissions (DeviceManagerIds says why). Beside Agent
 * Permissions, hidden as it is until turned on, so the devices that still
 * lack a grant are exported with the ID each command takes. Each ID can be
 * copied; the CSV export writes the IDs alone.
 */
export const INVENTORY_DEVICE_MANAGER_ID_COLUMN_ID: string =
  "inventory-device-manager-id";

export function getInventoryDeviceManagerIdColumn(): Columns<InventoryItem>[number] {
  return {
    field: {
      entityType: true,
      descriptiveAttributes: true,
    },
    id: INVENTORY_DEVICE_MANAGER_ID_COLUMN_ID,
    title: DEVICE_MANAGER_ID_TITLE,
    type: FieldType.Element,
    isHiddenByDefault: true,
    disableSort: true,
    hideOnMobile: true,
    getElement: (item: InventoryItem): ReactElement => {
      return <DeviceManagerIds attributes={item.descriptiveAttributes} />;
    },
    getExportValue: (item: InventoryItem): string => {
      return getDeviceManagerIdsExportValue(item.descriptiveAttributes);
    },
  };
}

export interface ComponentProps {
  /**
   * Extra narrowing for embedded lists. Applied as part of the model query rather
   * than as a filter chip, so it is the page's scope and not something the
   * user removes one chip at a time.
   */
  query?: Query<InventoryItem> | undefined;
  /**
   * Distinguishes two mounts of this table (scoped vs unscoped) in saved
   * column preferences and URL state. Defaults to the plain items table.
   */
  tableKey?: string | undefined;
  cardTitle?: string | undefined;
  cardDescription?: string | undefined;
  /** Only meaningful with `query`: used to remount when the scope changes. */
  refreshToggle?: string | undefined;
  /**
   * Show the archived items instead of the live ones. The two are the same
   * table over disjoint halves of the same column, so they share everything
   * except which half they select and what you can do to a row once you are
   * looking at it.
   */
  archivedOnly?: boolean | undefined;
}

const InventoryTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isArchivedView: boolean = Boolean(props.archivedOnly);

  const tableKey: string =
    props.tableKey ||
    (isArchivedView ? INVENTORY_ARCHIVED_TABLE_ID : INVENTORY_ITEMS_TABLE_ID);

  /*
   * Project custom fields are first-class Inventory facets, just as they are
   * on Monitors, Incidents and Alerts. The base facet list is reduced only
   * when an embedded list already owns that query field; otherwise an
   * active chip could replace the fixed scope. Overview drill-downs instead
   * arrive as editable facet selections through InventoryListFacetRoute.
   */
  const customFieldFacetsResult: CustomFieldFacetsResult = useCustomFieldFacets(
    {
      customFieldsModelType: InventoryItemCustomField,
    },
  );

  /*
   * The Cluster, Host and Datacenter chips offer the places of the items
   * this list holds: the archived ones' on the Archived page (#11470).
   */
  const builtInFacets: Array<ResourceFacet> = useMemo(() => {
    return buildInventoryFacets(
      (props.query || {}) as InventoryFacetLockedQuery,
      {
        isArchived: isArchivedView,
        loadPlacementOptions: fetchInventoryPlacementOptions,
      },
    );
  }, [props.query, isArchivedView]);

  const inventoryFacets: Array<ResourceFacet> = useMemo(() => {
    return [...builtInFacets, ...customFieldFacetsResult.facets];
  }, [builtInFacets, customFieldFacetsResult.facets]);

  const {
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSaveState,
    restoreFacetState,
  }: UseResourceOwnersResult<InventoryItem> = useResourceOwners<InventoryItem>({
    showOwnerFacet: false,
    showLabelsFacet: false,
    extraFacets: inventoryFacets,
    areFacetsLoading: customFieldFacetsResult.isLoading,
    persistKey: tableKey,
  });

  const {
    archiveBulkActions,
    unarchiveBulkActions,
    archiveRowActions,
    unarchiveRowActions,
  } = useBulkArchiveActions<InventoryItem>({
    modelType: InventoryItem,
  });

  const assetColumns: Columns<InventoryItem> = useMemo(() => {
    return getInventoryAssetColumns();
  }, []);

  /*
   * One clock for the whole render pass. Reading `new Date()` per cell would
   * let two rows in the same table be aged against different instants, which
   * is invisible right up until it puts a row either side of a threshold.
   */
  const now: Date = new Date();

  /*
   * An empty inventory fills itself: items arrive with telemetry, so the
   * way forward is the setup guide as much as the Create button. Under
   * a facet that matched nothing the table says nothing matches instead
   * (the chips reach it through facetEmptyState) - not "nothing here".
   *
   * The archive is empty until somebody archives an item, and neither
   * telemetry nor the setup guide puts anything in it. It reads "No
   * archived items", like every other Archived page, over the card's
   * description (what archiving does and how to undo it), which the empty
   * state shows in the header's place.
   */
  const emptyState: EmptyStateOptions = isArchivedView
    ? {
        ...facetEmptyState,
        title: "No archived items.",
        icon: IconProp.Archive,
      }
    : {
        ...facetEmptyState,
        title: "Nothing here yet.",
        icon: IconProp.Cube,
        description:
          "Items appear here on their own as you send OpenTelemetry data and register infrastructure in OneUptime. You can also add something by hand — a vendor API or an appliance that will never report telemetry on its own.",
        actions: [
          {
            title: "Read the setup guide",
            icon: IconProp.Book,
            style: TableEmptyStateActionStyle.Link,
            dataTestId: "inventory-setup-guide",
            onClick: () => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  RouteMap[PageMap.INVENTORY_DOCUMENTATION] as Route,
                ),
              );
            },
          },
        ],
      };

  return (
    <Fragment>
      <ModelTable<InventoryItem>
        modelType={InventoryItem}
        id={tableKey}
        userPreferencesKey={tableKey}
        topContent={filterBar}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        saveFilterProps={{
          tableId: tableKey,
        }}
        /*
         * Inventory follows the same list/detail contract as Services and
         * Hosts: the row's button opens the item, and its ⋯ menu holds what
         * those lists' menus hold - Archive (Unarchive on the Archived page)
         * and Delete. Every other change lives on the item's own pages.
         */
        actionButtons={isArchivedView ? unarchiveRowActions : archiveRowActions}
        isDeleteable={true}
        // An archived item is off the main list already.
        deleteConfirmationWarning={
          isArchivedView ? undefined : ARCHIVE_INSTEAD_OF_DELETE
        }
        isEditable={false}
        isCreateable={!isArchivedView}
        isViewable={true}
        bulkActions={{
          buttons: isArchivedView
            ? [...unarchiveBulkActions]
            : [...archiveBulkActions],
        }}
        customFieldsModelType={InventoryItemCustomField}
        viewPageRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.INVENTORY_VIEW_ROOT]!,
        )}
        onViewPage={resolveInventoryRowViewRoute}
        singularName="Item"
        pluralName="Items"
        name="Inventory"
        sortBy="lastSeenAt"
        sortOrder={SortOrder.Descending}
        createVerb="Add"
        refreshToggle={props.refreshToggle}
        searchableFields={["displayName", "description", "entityKey"]}
        searchPlaceholder="Search inventory..."
        cardProps={{
          title: props.cardTitle || "Inventory",
          titleGlossaryTerm: GlossaryTerm.Inventory,
          description:
            props.cardDescription ||
            "Everything OneUptime knows about: services, hosts and containers from telemetry, network devices, cloud resources, and anything you add by hand.",
        }}
        query={mergeFiltersIntoQuery({
          projectId: ProjectUtil.getCurrentProjectId()!,
          isArchived: isArchivedView,
          ...(props.query || {}),
        })}
        showRefreshButton={true}
        emptyState={emptyState}
        /*
         * Only the fields a human owns. Type and key are absent on purpose:
         * the key is derived from (project, type, name) server-side, and
         * letting either change after create would re-identify the row and
         * strand every edge pointing at the old key.
         */
        formFields={[
          {
            field: { entityType: true },
            title: "Type",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownOptions: manualEntityTypeOptions,
            required: true,
            description:
              "What kind of thing this is. Only types OneUptime cannot discover on its own can be added by hand — everything else appears here automatically.",
          },
          {
            field: { displayName: true },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Stripe Payments API",
            description:
              "Names the item and, together with its type, forms its identity. Two items of the same type cannot share a name.",
            validation: {
              minLength: 2,
            },
          },
          {
            field: { description: true },
            title: "Description",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Vendor-managed. No telemetry. Owned by Payments.",
          },
        ]}
        filters={[
          {
            field: { displayName: true },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: { entityKey: true },
            title: "Identity Key",
            type: FieldType.Text,
          },
          {
            field: { firstSeenAt: true },
            title: "First Seen",
            type: FieldType.DateTime,
          },
        ]}
        /*
         * The Name cell renders where the item sits and its description under
         * its name, and the Status cell is derived from source + lastSeenAt,
         * so all of them have to be fetched even when their own columns are
         * hidden.
         */
        selectMoreFields={{
          description: true,
          source: true,
          lastSeenAt: true,
          resourceId: true,
          resourceType: true,
          identifyingAttributes: true,
          descriptiveAttributes: true,
        }}
        columns={[
          {
            field: { displayName: true },
            title: "Name",
            type: FieldType.Text,
            isNotCustomizable: true,
            getElement: (item: InventoryItem): ReactElement => {
              /*
               * Where it sits tells two items of one name apart: two VMs
               * called web-01 on two ESXi hosts (#11254).
               */
              const placement: string | null = getInventoryItemPlacement({
                entityType: item.entityType,
                identifyingAttributes: item.identifyingAttributes as
                  | Record<string, unknown>
                  | undefined,
                descriptiveAttributes: item.descriptiveAttributes as
                  | Record<string, unknown>
                  | undefined,
              });
              return (
                <div className="flex flex-col">
                  <span className="font-medium text-gray-900">
                    {item.displayName ||
                      item.entityKey ||
                      translator.translateText("Unnamed")}
                  </span>
                  {placement ? (
                    <span
                      className="text-xs text-gray-500 line-clamp-1"
                      data-testid="inventory-item-placement"
                    >
                      {placement}
                    </span>
                  ) : null}
                  {item.description ? (
                    <span className="text-xs text-gray-500 line-clamp-1">
                      {item.description}
                    </span>
                  ) : null}
                </div>
              );
            },
            getExportValue: (item: InventoryItem): string => {
              return item.displayName || item.entityKey || "";
            },
          },
          {
            field: { entityType: true },
            title: "Type",
            type: FieldType.Text,
            getElement: (item: InventoryItem): ReactElement => {
              return <InventoryTypeBadge entityType={item.entityType} />;
            },
            getExportValue: (item: InventoryItem): string => {
              return getInventoryTypeLabel(item.entityType || "");
            },
          },
          {
            field: { source: true },
            title: "Source",
            type: FieldType.Text,
            getElement: (item: InventoryItem): ReactElement => {
              return <InventorySourceBadge source={item.source} />;
            },
            getExportValue: (item: InventoryItem): string => {
              return getInventorySourceLabel(item.source);
            },
          },
          {
            /*
             * Status is derived from `source` + `lastSeenAt` rather than
             * being a column of its own, so it declares a placeholder field
             * and an explicit id — see Column.id.
             */
            field: { _id: true, resourceType: true },
            id: "inventory-status",
            title: "Status",
            type: FieldType.Element,
            disableSort: true,
            getElement: (item: InventoryItem): ReactElement => {
              return (
                <InventoryLivenessBadge
                  source={item.source}
                  resourceType={item.resourceType}
                  lastSeenAt={item.lastSeenAt}
                  now={now}
                  showAge={true}
                />
              );
            },
            getExportValue: (item: InventoryItem): string => {
              const liveness: InventoryLiveness = getInventoryLiveness({
                source: item.source,
                resourceType: item.resourceType,
                lastSeenAt: item.lastSeenAt,
                now,
              }).liveness;

              return liveness === InventoryLiveness.NotTracked ? "" : liveness;
            },
          },
          {
            field: { lastSeenAt: true },
            title: "Last Seen",
            type: FieldType.Element,
            hideOnMobile: true,
            getElement: (item: InventoryItem): ReactElement => {
              if (!item.lastSeenAt) {
                return <TableEmptyValue />;
              }

              const minutes: number = Math.max(
                0,
                Math.floor(
                  (now.getTime() - new Date(item.lastSeenAt).getTime()) /
                    (60 * 1000),
                ),
              );

              return (
                <span
                  className="text-sm text-gray-500"
                  title={OneUptimeDate.getDateAsLocalFormattedString(
                    item.lastSeenAt,
                  )}
                >
                  {formatMinutesAgo(minutes)}
                </span>
              );
            },
            getExportValue: (item: InventoryItem): string => {
              return item.lastSeenAt
                ? OneUptimeDate.getDateAsLocalFormattedString(item.lastSeenAt)
                : "";
            },
          },
          {
            field: { entityKey: true },
            title: "Identity Key",
            type: FieldType.Text,
            isHiddenByDefault: true,
            description:
              "The stable hash OneUptime identifies this item by across every signal it appears in.",
          },
          {
            field: { firstSeenAt: true },
            title: "First Seen",
            type: FieldType.DateTime,
            isHiddenByDefault: true,
          },
          ...assetColumns,
          getInventorySecurityPatchColumn(now),
          getInventoryAgentPermissionsColumn(),
          getInventoryDeviceManagerIdColumn(),
        ]}
      />
    </Fragment>
  );
};

export default InventoryTable;
