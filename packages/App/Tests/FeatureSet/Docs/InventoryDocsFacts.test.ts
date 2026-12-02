type CronHandler = () => Promise<void>;

interface MockCapturedJob {
  schedule: string;
  run: CronHandler;
}

/*
 * The Workers jobs register themselves through RunCron when they are
 * imported, and export nothing: the Cron util is replaced by a recorder, so
 * a test reads each job's schedule and runs its handler, as the jobs' own
 * suites (App/Tests/Workers/Jobs/TelemetryEntity/) do.
 */
const mockCapturedJobs: Record<string, MockCapturedJob> = {};

jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (
        jobName: string,
        options: { schedule: string },
        runFunction: CronHandler,
      ): void => {
        mockCapturedJobs[jobName] = {
          schedule: options.schedule,
          run: runFunction,
        };
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/InventoryItemService", () => {
  return {
    __esModule: true,
    default: {
      hardDeleteBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/InventoryItemRelationshipService", () => {
  return {
    __esModule: true,
    default: {
      hardDeleteBy: jest.fn(),
    },
  };
});

import {
  CMDB_SYNC,
  INVENTORY_CUSTOM_FIELDS,
  INVENTORY_OVERVIEW,
} from "./InventoryAndApiDocsPages";
import {
  bold,
  boldIn,
  codeIn,
  englishPage,
  englishSection,
  leadOf,
  lineStartingWith,
  listOf,
  readRepoFile,
  rowStartingWith,
  sourceFilesUnder,
  tableWithHeader,
} from "./InventoryAndApiDocsSupport";
import { escapeRegExp } from "./DocsTranslationChecks";
import { INVENTORY_ASSET_FIELD_LABELS } from "../../../FeatureSet/Dashboard/src/Components/Inventory/InventoryAssetLabels";
import {
  INVENTORY_SOURCE_ORDER,
  getInventorySourceDescriptor,
  getInventorySourceLabel,
  isDeletePermanentForSource,
  sourceHasLivenessSignal,
} from "../../../FeatureSet/Dashboard/src/Components/Inventory/InventorySource";
import { getInventoryTypeLabel } from "../../../FeatureSet/Dashboard/src/Components/Inventory/InventoryTypeCatalog";
import {
  CUSTOM_FIELD_TYPE_LABELS,
  getCustomFieldTypeOptions,
} from "../../../FeatureSet/Dashboard/src/Components/CustomFields/CustomFieldSettingsCopy";
import { getCustomFieldFacetOperators } from "../../../FeatureSet/Dashboard/src/Components/CustomFields/CustomFieldFacets";
import {
  FILTER_OPERATOR_LABELS,
  FilterOperator,
} from "../../../FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import InventoryItemCustomField from "Common/Models/DatabaseModels/InventoryItemCustomField";
import IoTDevice from "Common/Models/DatabaseModels/IoTDevice";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import {
  INVENTORY_SOURCES,
  hasCustomFieldValues,
  partitionOrphanRows,
} from "Common/Server/Utils/Telemetry/InventoryEntityRegistry";
import InventoryItemService from "Common/Server/Services/InventoryItemService";
import InventoryItemRelationshipService from "Common/Server/Services/InventoryItemRelationshipService";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import CustomFieldType from "Common/Types/CustomField/CustomFieldType";
import ExceptionCode from "Common/Types/Exception/ExceptionCode";
import ObjectID from "Common/Types/ObjectID";
import EntityRelationshipType from "Common/Types/Telemetry/EntityRelationshipType";
import EntitySource from "Common/Types/Telemetry/EntitySource";
import EntityType from "Common/Types/Telemetry/EntityType";
import {
  INVENTORY_ENTITY_TYPES,
  MANUAL_ENTITY_TYPES,
} from "Common/Types/Telemetry/EntityTypeGroups";
import {
  INVENTORY_LIVE_WINDOW_MINUTES,
  INVENTORY_STALE_AFTER_MINUTES,
  hasInventoryHeartbeat,
} from "Common/Types/Telemetry/InventoryLiveness";
import {
  ESPER_DEVICE_NAME_PLACEHOLDER,
  ESPER_SERIAL_NUMBER_PLACEHOLDER,
  MANAGED_DEVICE_HOST_NAME_ATTRIBUTE,
  MANAGED_DEVICE_RESOURCE_TYPE,
  MANAGED_DEVICE_SERIAL_NUMBER_ATTRIBUTE,
  ManagedDeviceHostMatch,
} from "Common/Types/DeviceManagement/ManagedDeviceIdentity";
import {
  DEFAULT_DEVICE_MANAGEMENT_READ_INTERVAL_IN_MINUTES,
  INTUNE_CLOUDS,
  MANAGED_DEVICE_APPS_READ_INTERVAL_IN_HOURS,
  WORKSPACE_ONE_AUTH_METHODS,
  readSotiServer,
  readWorkspaceOneServer,
} from "Common/Types/DeviceManagement/DeviceManagementConnectionSettings";
import { WORKSPACE_ONE_MAX_APP_DEVICES_PER_READ } from "Common/Server/Utils/DeviceManagement/WorkspaceOne/WorkspaceOneConnector";
import { WORKSPACE_ONE_READ_PERMISSIONS } from "Common/Server/Utils/DeviceManagement/WorkspaceOne/WorkspaceOneApiClient";
import { SOTI_READ_PERMISSIONS } from "Common/Server/Utils/DeviceManagement/Soti/SotiApiClient";
import { PRIVATE_SERVER_HINT } from "Common/Server/Utils/DeviceManagement/TenantServerClient";
import {
  MANAGED_DEVICE_ONLINE_WINDOW_MINUTES,
  MANAGED_DEVICE_STATUS_LABELS,
  MANAGED_DEVICE_SYNC_ONLINE_WINDOW_MINUTES,
  ManagedDeviceStatus,
  getManagedDeviceOnlineWindowMinutes,
} from "Common/Types/DeviceManagement/ManagedDeviceStatus";
import DeviceManagementProvider, {
  DEVICE_MANAGEMENT_PROVIDERS,
  getDeviceManagementProviderTitle,
} from "Common/Types/DeviceManagement/DeviceManagementProvider";
import { INTUNE_READ_PERMISSION } from "Common/Server/Utils/DeviceManagement/Intune/IntuneGraphClient";
import { ManagedDevicePlatform } from "Common/Types/DeviceManagement/ManagedDevicePlatform";
import EsperConnector from "Common/Server/Utils/DeviceManagement/Esper/EsperConnector";
import { ESPER_IMPORTED_PLATFORMS } from "Common/Server/Utils/DeviceManagement/Esper/EsperParsers";
import { DeviceManagementSession } from "Common/Server/Utils/DeviceManagement/DeviceManagementTypes";
import { REMOVED_DEVICE_RETENTION_DAYS } from "Common/Server/Utils/DeviceManagement/ManagedDeviceSync";
import { withMeaningKeyAsItsWord } from "Common/Types/MeaningKeys";
import {
  MANAGED_DEVICE_BATTERY_LEVEL_METRIC_NAME,
  MANAGED_DEVICE_CHECK_IN_AGE_METRIC_NAME,
  MANAGED_DEVICE_SECURITY_PATCH_AGE_METRIC_NAME,
  MANAGED_DEVICE_STORAGE_USED_METRIC_NAME,
} from "Common/Types/DeviceManagement/ManagedDeviceCheckIn";
import { ANDROID_SECURITY_PATCH_MAX_AGE_DAYS } from "Common/Types/Host/AndroidSecurityPatch";
import {
  MANAGED_DEVICE_ALERT_MONITORING_INTERVAL,
  MANAGED_DEVICE_LOW_BATTERY_PERCENT,
  MANAGED_DEVICE_STOPPED_CHECKING_IN_MINUTES,
  MANAGED_DEVICE_STORAGE_NEARLY_FULL_PERCENT,
  ManagedDeviceAlertTemplate,
  getManagedDeviceAlertTemplateById,
  getManagedDeviceAlertTemplatesFor,
  getManagedDeviceConnectionStoppedReadingMinutes,
} from "Common/Types/Monitor/ManagedDeviceAlertTemplates";
import {
  DeviceManagementConnectionReadOutcome,
  MANAGED_DEVICE_CONNECTION_READ_AGE_METRIC_NAME,
  getDeviceManagementConnectionReading,
} from "Common/Types/DeviceManagement/DeviceManagementConnectionReading";
import {
  DeviceManagementConnectionStatus,
  getDeviceManagementStaleAfterMinutes,
} from "Common/Types/DeviceManagement/DeviceManagementConnectionHealth";
import { getDeviceManagementHealthWords } from "../../../FeatureSet/Dashboard/src/Components/DeviceManagement/DeviceManagementWords";
import { getHostAlertTemplateById } from "Common/Types/Monitor/HostAlertTemplates";
import { TopologyApiLimits } from "Common/Types/Topology/TopologyApi";
import { startsCollapsed } from "Common/UI/Components/SideMenu/SideMenuSectionState";
import { EVERY_FIFTEEN_MINUTE, EVERY_THREE_HOURS } from "Common/Utils/CronTime";
import { INVENTORY_ASSET_FIELDS } from "Common/Utils/Inventory/InventoryAssetDetails";
import {
  NetworkDeviceAssetFactKey,
  NetworkDeviceFactDetails,
  getNetworkDeviceAssetFacts,
  getNetworkDeviceDnsName,
  getNetworkDeviceFactDetails,
  getNetworkDeviceHostname,
  getNetworkDeviceIpAddress,
  getNetworkDeviceLocation,
  getNetworkDeviceManufacturer,
} from "Common/Utils/NetworkDevice/NetworkDeviceAssetFacts";
import {
  DiscoveredDetailsPatch,
  planDiscoveredDetails,
} from "Common/Utils/NetworkDiscovery/DiscoveredDetailsPlan";
import {
  SnmpVendorIdentityRead,
  getSnmpVendorIdentity,
} from "Common/Types/Monitor/SnmpMonitor/SnmpVendorIdentity";
import { pickDeviceOwnMac } from "Common/Utils/NetworkDevice/DeviceOwnMacUtil";
import { parseSystemDescription } from "Common/Utils/NetworkDevice/SystemDescriptionUtil";
import { inferRelationshipType } from "Common/Utils/Telemetry/EntityRelationship";
import { beforeAll, describe, expect, it } from "@jest/globals";

// Imported for their side effect: RunCron (recorded above) keeps each handler.
import "../../../FeatureSet/Workers/Jobs/TelemetryEntity/PruneStaleEntities";
import "../../../FeatureSet/Workers/Jobs/TelemetryEntity/SyncInventoryEntities";

/*
 * What the English Inventory pages say about the product, held to the code
 * that makes it true (docs overhaul task 26b).
 *
 * Markdown is not compiled, so nothing else notices when a source is
 * relabelled, a kind of item stops being catalogued, a retention window or
 * a schedule moves, the side menu gains a page or the custom field chips
 * offer other comparisons while the pages keep the old words. Each test
 * reads the source of truth - the source and type catalogues, the Workers
 * jobs run with their database calls recorded, the relationship rules, the
 * models' plans and permissions, the filter chips' operators, or a
 * Dashboard page read as text (an App test does not render a React page) -
 * and checks the page still says what it does.
 *
 * ApiReferenceDocsFacts holds the CMDB page's requests and the API reference
 * to the API; InventoryAndApiDocsTranslations holds the sixteen other
 * languages to these pages; InventoryAssetDetailsWiring,
 * InventoryMacFirmwareWiring and HostAssetAttributesWiring hold the asset
 * tables of the CMDB page to the asset vocabulary.
 */

const DEVICE_GUIDE: string = "monitor/network-device-monitor";
const DASHBOARD_APP: string = "App/FeatureSet/Dashboard/src";
const INVENTORY_MENU: string = `${DASHBOARD_APP}/Pages/Inventory/SideMenu.tsx`;
const ITEM_MENU: string = `${DASHBOARD_APP}/Pages/Inventory/View/SideMenu.tsx`;
const ITEM_SETTINGS: string = `${DASHBOARD_APP}/Pages/Inventory/View/Settings.tsx`;
const INVENTORY_TABLE: string = `${DASHBOARD_APP}/Components/Inventory/InventoryTable.tsx`;
const CONNECTIONS: string = `${DASHBOARD_APP}/Components/Inventory/InventoryRelationships.tsx`;
const LINKED_RESOURCE: string = `${DASHBOARD_APP}/Components/Inventory/LinkedResource.ts`;
const SETTINGS_POLICY: string = `${DASHBOARD_APP}/Components/Inventory/InventorySettingsPolicy.ts`;
const ARCHIVE_CARD: string = `${DASHBOARD_APP}/Components/TelemetryResource/ArchiveResourceCard.tsx`;
const CUSTOM_FIELDS_PAGE_BASE: string = `${DASHBOARD_APP}/Pages/Settings/Base/CustomFieldsPageBase.tsx`;
const CUSTOM_FIELD_OPTIONS: string = `${DASHBOARD_APP}/Components/CustomFields/CustomFieldOptionsField.tsx`;
const COLOR_PICKER: string =
  "Common/UI/Components/Forms/Fields/ColorPicker.tsx";
const OPTIONS_EDITOR: string =
  "Common/UI/Components/CustomFields/DropdownOptionsInput.tsx";
const CUSTOM_FIELD_COLUMNS: string =
  "Common/UI/Components/ModelTable/CustomFieldColumns.tsx";
const ENTITY_REGISTRY: string =
  "Common/Server/Utils/Telemetry/EntityRegistry.ts";
const CUSTOM_FIELD_VALUE_STORES: string =
  "Common/Server/Utils/CustomField/CustomFieldValueStores.ts";
const CUSTOM_FIELD_RENAME: string =
  "Common/Server/Utils/CustomField/CustomFieldRename.ts";
const SERVER_DIR: string = "Common/Server";

const PRUNE_JOB: string = "TelemetryEntity:PruneStaleEntities";
const SYNC_JOB: string = "TelemetryEntity:SyncInventoryEntities";

const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_HOURS: number = 24;

// A side menu's titles, as the menu files write them, one per line.
const MENU_TITLE_LINE: RegExp = /^(\s*)title: "([^"]+)",$/;
// What is left of a row of kinds once every kind is taken out: separators.
const LIST_SEPARATORS: RegExp = /(\s|,|\||\band\b)+/g;
// "1 day", "7 days": a retention window as the overview's table states it.
const DAYS_CELL: RegExp = /^(\d+) days?$/;
// "the last 30 minutes": a liveness window as the overview states it.
const MINUTES_PHRASE: RegExp = /(\d+) minutes/;
// A member of a TypeScript set or array of entity types, as source text.
const ENTITY_TYPE_MEMBER: RegExp = /EntityType\.(\w+)/g;
// What getSourceTitle answers, in the Inventory side menu's own file.
const SOURCE_TITLE_RETURN: RegExp = /return "([^"]+)";/g;
// A Connections section as the component lists it.
const CONNECTIONS_SECTION: RegExp = /\{ section: "\w+", title: "([^"]+)" \}/g;
// A linked resource kind, by the entity type it is read from.
const LINKED_RESOURCE_ENTRY: RegExp =
  /\[EntityType\.(\w+)\]: LinkedResourceKind\.\w+/g;
// A string constant of a source file: `export const NAME: string = "Value";`.
const STRING_CONSTANT: (name: string) => RegExp = (name: string): RegExp => {
  return new RegExp(`${escapeRegExp(name)}: string = "([^"]+)"`);
};

interface MenuSection {
  title: string;
  items: Array<string>;
  defaultCollapsed: boolean | undefined;
}

interface DeleteCall {
  query: {
    entityType?: EntityType;
    source?: EntitySource;
    lastSeenAt?: { objectLiteralParameters?: Record<string, unknown> };
    isArchived?: unknown;
  };
}

/*
 * A side menu's sections and their links, read from the menu file's
 * `sections` array, and only from it: each section's title is indented
 * less than its links' titles. A section the file builds from a list
 * (By Source) has no literal links.
 */
function menuSections(relativePath: string): Array<MenuSection> {
  const file: string = readRepoFile(relativePath);
  const sectionsStart: number = file.indexOf("const sections");

  if (sectionsStart < 0) {
    throw new Error(`${relativePath} declares no "const sections"`);
  }

  const sectionsEnd: number = file.indexOf("\n  ];", sectionsStart);

  if (sectionsEnd < 0) {
    throw new Error(`${relativePath} never closes its sections array`);
  }

  const source: string = file.slice(sectionsStart, sectionsEnd);
  const titles: Array<{ indent: number; title: string; at: number }> = [];
  let offset: number = 0;

  for (const line of source.split("\n")) {
    const match: RegExpMatchArray | null = line.match(MENU_TITLE_LINE);

    if (match) {
      titles.push({
        indent: (match[1] as string).length,
        title: match[2] as string,
        at: offset,
      });
    }

    offset += line.length + 1;
  }

  if (titles.length === 0) {
    throw new Error(`${relativePath}'s sections array has no titles`);
  }

  const sectionIndent: number = Math.min(
    ...titles.map((title: { indent: number }): number => {
      return title.indent;
    }),
  );
  const sections: Array<MenuSection> = [];

  titles.forEach(
    (
      title: { indent: number; title: string; at: number },
      index: number,
    ): void => {
      if (title.indent === sectionIndent) {
        const next: { at: number } | undefined = titles
          .slice(index + 1)
          .find((candidate: { indent: number }): boolean => {
            return candidate.indent === sectionIndent;
          });
        const body: string = source.slice(
          title.at,
          next ? next.at : source.length,
        );
        const explicit: boolean | undefined = body.includes(
          "defaultCollapsed: true",
        )
          ? true
          : body.includes("defaultCollapsed: false")
            ? false
            : undefined;

        sections.push({
          title: title.title,
          items: [],
          defaultCollapsed: explicit,
        });
        return;
      }

      sections[sections.length - 1]?.items.push(title.title);
    },
  );

  return sections;
}

function collapsedSectionTitles(sections: Array<MenuSection>): Array<string> {
  return sections
    .filter((section: MenuSection): boolean => {
      return startsCollapsed({
        title: section.title,
        defaultCollapsed: section.defaultCollapsed,
      });
    })
    .map((section: MenuSection): string => {
      return section.title;
    });
}

/*
 * The members of a `new Set<EntityType>([...])` or a Map's keys declared
 * under `name` in a source file, as entity types.
 */
function entityTypesDeclaredAs(source: string, name: string): Set<EntityType> {
  const start: number = source.indexOf(name);

  if (start < 0) {
    throw new Error(`Nothing is declared as "${name}"`);
  }

  const end: number = source.indexOf("]);", start);

  if (end < 0) {
    throw new Error(`"${name}" is not a list of entity types`);
  }

  const declaration: string = source.slice(start, end);

  return new Set<EntityType>(
    Array.from(declaration.matchAll(ENTITY_TYPE_MEMBER)).map(
      (match: RegExpMatchArray): EntityType => {
        return EntityType[match[1] as keyof typeof EntityType];
      },
    ),
  );
}

// The entity types that become Inventory items when telemetry names them.
function catalogedFromTelemetry(): Array<EntityType> {
  const membershipOnly: Set<EntityType> = membershipOnlyTypes();

  return Object.values(EntityType).filter((type: EntityType): boolean => {
    return (
      !membershipOnly.has(type) &&
      !INVENTORY_ENTITY_TYPES.has(type) &&
      !MANUAL_ENTITY_TYPES.has(type)
    );
  });
}

function membershipOnlyTypes(): Set<EntityType> {
  return entityTypesDeclaredAs(
    readRepoFile(ENTITY_REGISTRY),
    "const MEMBERSHIP_ONLY_TYPES",
  );
}

// The overview's sources table: a row per source, in the list's order.
function sourcesTable(): Array<Array<string>> {
  return tableWithHeader(
    englishSection(INVENTORY_OVERVIEW, "## How items get into Inventory"),
    "Source",
  );
}

// The overview's row for a source, by the label the Source column gives it.
function sourceRow(source: EntitySource): Array<string> {
  return rowStartingWith(sourcesTable(), bold(getInventorySourceLabel(source)));
}

/*
 * The record each mirrored kind is copied from, as the overview's Mirrored
 * row names it (by the record's plural name: "RUM applications", which the
 * Inventory list types as a browser application).
 */
const MIRRORED_RECORDS: ReadonlyMap<EntityType, { new (): BaseModel }> =
  new Map<EntityType, { new (): BaseModel }>([
    [EntityType.NetworkDevice, NetworkDevice],
    [EntityType.CloudResource, CloudResource],
    [EntityType.IoTDevice, IoTDevice],
    [EntityType.ServerlessFunction, ServerlessFunction],
    [EntityType.RumApplication, RumApplication],
    [EntityType.DockerHost, DockerHost],
    [EntityType.PodmanHost, PodmanHost],
  ]);

const pruneDeletes: Array<DeleteCall> = [];
const relationshipDeletes: Array<DeleteCall> = [];
let pruneRanAt: number = 0;

beforeAll(async () => {
  const entityMock: { hardDeleteBy: jest.Mock } =
    InventoryItemService as unknown as { hardDeleteBy: jest.Mock };
  const relationshipMock: { hardDeleteBy: jest.Mock } =
    InventoryItemRelationshipService as unknown as {
      hardDeleteBy: jest.Mock;
    };

  // Zero rows deleted ends each batching loop after one pass.
  entityMock.hardDeleteBy.mockResolvedValue(0);
  relationshipMock.hardDeleteBy.mockResolvedValue(0);

  pruneRanAt = Date.now();
  await (mockCapturedJobs[PRUNE_JOB] as MockCapturedJob).run();

  for (const call of entityMock.hardDeleteBy.mock.calls) {
    pruneDeletes.push(call[0] as DeleteCall);
  }

  for (const call of relationshipMock.hardDeleteBy.mock.calls) {
    relationshipDeletes.push(call[0] as DeleteCall);
  }
});

// How long a delete waits, in whole hours: the prune's cutoff, from the run.
function hoursBefore(call: DeleteCall): number {
  const cutoff: Date = Object.values(
    call.query.lastSeenAt?.objectLiteralParameters || {},
  )[0] as Date;

  return Math.round((pruneRanAt - cutoff.getTime()) / HOUR_IN_MS);
}

// The retention window of each type the prune sweeps, in hours.
function pruneWindows(): Map<EntityType, number> {
  return new Map<EntityType, number>(
    pruneDeletes.map((call: DeleteCall): [EntityType, number] => {
      return [call.query.entityType as EntityType, hoursBefore(call)];
    }),
  );
}

/*
 * The words the overview's retention table uses for each kind of item, by
 * entity type. A kind is named once, in the row of its window.
 */
const RETENTION_WORDS: ReadonlyArray<[string, ReadonlyArray<EntityType>]> = [
  ["Pods", [EntityType.KubernetesPod]],
  ["deployments", [EntityType.KubernetesDeployment]],
  ["Proxmox guests", [EntityType.ProxmoxGuest]],
  ["OpenStack instances", [EntityType.OpenStackInstance]],
  ["VMware virtual machines", [EntityType.VMwareVirtualMachine]],
  [
    "Kubernetes nodes and namespaces",
    [EntityType.KubernetesNode, EntityType.KubernetesNamespace],
  ],
  ["Proxmox nodes", [EntityType.ProxmoxNode]],
  ["OpenStack hypervisors", [EntityType.OpenStackHypervisor]],
  [
    "VMware hosts, clusters and datastores",
    [
      EntityType.VMwareHost,
      EntityType.VMwareCluster,
      EntityType.VMwareDatastore,
    ],
  ],
  [
    "the databases and remote services your traces call",
    [EntityType.Database, EntityType.RemoteService],
  ],
  ["Services", [EntityType.Service]],
  ["hosts", [EntityType.Host]],
  [
    "Kubernetes, Proxmox and Ceph clusters",
    [
      EntityType.KubernetesCluster,
      EntityType.ProxmoxCluster,
      EntityType.CephCluster,
    ],
  ],
  ["OpenStack clouds", [EntityType.OpenStackCloud]],
  ["storage arrays", [EntityType.StorageArray]],
  ["vCenters", [EntityType.VMwareVCenter]],
  ["XCP-ng pools", [EntityType.XcpNgPool]],
  ["Docker Swarm clusters", [EntityType.DockerSwarmCluster]],
];

describe("Inventory Overview: where items come from", () => {
  const overview: string = englishPage(INVENTORY_OVERVIEW);

  it("names the three sources in the list's order, as the Source column labels them, with their API values", () => {
    expect(
      sourcesTable().map((row: Array<string>): Array<string> => {
        return [row[0] as string, row[1] as string];
      }),
    ).toEqual(
      INVENTORY_SOURCE_ORDER.map((source: EntitySource): Array<string> => {
        return [bold(getInventorySourceLabel(source)), `\`${source}\``];
      }),
    );
  });

  it("lists every kind OneUptime mirrors, by the record it is copied from, on the mirror's fifteen-minute schedule", () => {
    const mirrored: string = sourceRow(EntitySource.Inventory)[2] as string;

    // The mirror's sources are the mirrored types, and each has its record.
    expect(
      INVENTORY_SOURCES.map((source: { entityType: EntityType }): string => {
        return source.entityType;
      }).sort(),
    ).toEqual([...INVENTORY_ENTITY_TYPES].sort());
    expect([...MIRRORED_RECORDS.keys()].sort()).toEqual(
      [...INVENTORY_ENTITY_TYPES].sort(),
    );

    for (const [type, record] of MIRRORED_RECORDS) {
      const plural: string = (new record().pluralName as string).toLowerCase();

      expect({ type, named: mirrored.toLowerCase().includes(plural) }).toEqual({
        type,
        named: true,
      });
    }

    expect(mirrored).toContain("Copied every 15 minutes.");
    expect(overview).toContain('-->|"Mirrored every<br/>15 minutes"|');
    expect((mockCapturedJobs[SYNC_JOB] as MockCapturedJob).schedule).toBe(
      EVERY_FIFTEEN_MINUTE,
    );
    expect(EVERY_FIFTEEN_MINUTE).toBe("*/15 * * * *");
  });

  it("names only kinds that become items: never the membership-only ones", () => {
    const lead: string = leadOf(overview);
    const discovered: string = sourceRow(EntitySource.Discovered)[2] as string;
    const membershipOnly: Set<EntityType> = membershipOnlyTypes();

    // The membership-only kinds the page used to name.
    for (const type of [
      EntityType.Container,
      EntityType.Process,
      EntityType.ServiceInstance,
      EntityType.TelemetrySdk,
    ]) {
      expect({ type, membershipOnly: membershipOnly.has(type) }).toEqual({
        type,
        membershipOnly: true,
      });
    }

    for (const text of [lead, discovered]) {
      for (const word of ["container", "process", "service instance", "SDK"]) {
        expect({ text, word, named: text.includes(word) }).toEqual({
          text,
          word,
          named: false,
        });
      }
    }

    // What the lead and the Discovered row do name is catalogued.
    const cataloged: Array<EntityType> = catalogedFromTelemetry();

    for (const type of [
      EntityType.Service,
      EntityType.Host,
      EntityType.KubernetesPod,
      EntityType.VMwareVirtualMachine,
      EntityType.ProxmoxGuest,
    ]) {
      expect(cataloged).toContain(type);
    }

    expect(lead).toContain(
      "services, hosts, Kubernetes objects, virtual machines, network devices, cloud resources, IoT devices, serverless functions",
    );
    expect(discovered).toContain(
      "a service, host, Kubernetes object or virtual machine that sends telemetry.",
    );
  });

  it("says a discovered or mirrored item cannot be renamed or retyped, and that its Settings page says where to change it", () => {
    const policy: string = readRepoFile(SETTINGS_POLICY);

    expect(overview).toContain(
      "A discovered or mirrored item cannot be renamed or given another type: its source would overwrite the change on its next pass. The item's **Settings** page says where to make a lasting change instead.",
    );
    expect(policy).toContain("This item was discovered from telemetry.");
    expect(policy).toContain(
      "This item is mirrored from another OneUptime resource.",
    );
    expect(
      new InventoryItem().getColumnAccessControlFor("entityType")?.update,
    ).toEqual([]);
    expect(
      new InventoryItem().getColumnAccessControlFor("source")?.update,
    ).toEqual([]);
  });

  it("gives a heartbeat to discovered items only, with the Status column's windows", () => {
    const statusRows: Array<Array<string>> = tableWithHeader(
      englishSection(INVENTORY_OVERVIEW, "### How long a silent item stays"),
      "Status",
    );

    expect(
      INVENTORY_SOURCE_ORDER.map((source: EntitySource): boolean => {
        return sourceHasLivenessSignal(source);
      }),
    ).toEqual([true, false, false]);
    /*
     * Of the mirrored items, the host of a device an Esper connection
     * imports has one too: its check-ins (issue #9586).
     */
    expect(
      hasInventoryHeartbeat({
        source: EntitySource.Inventory,
        resourceType: MANAGED_DEVICE_RESOURCE_TYPE,
      }),
    ).toBe(true);
    expect(
      hasInventoryHeartbeat({
        source: EntitySource.Inventory,
        resourceType: "NetworkDevice",
      }),
    ).toBe(false);
    expect(overview).toContain(
      "So does a managed device: each time it checks in with its device manager. Other mirrored items and the ones you added have no heartbeat, so their status stays blank rather than alarming.",
    );
    expect(
      statusRows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual([bold("Live"), bold("Recent"), bold("Stale")]);

    const live: RegExpMatchArray | null = (
      rowStartingWith(statusRows, bold("Live"))[1] as string
    ).match(MINUTES_PHRASE);

    expect(Number(live?.[1])).toBe(INVENTORY_LIVE_WINDOW_MINUTES);
    expect(INVENTORY_STALE_AFTER_MINUTES).toBe(DAY_IN_HOURS * 60);
    expect(rowStartingWith(statusRows, bold("Recent"))[1]).toBe(
      "Seen within the last day.",
    );
    expect(rowStartingWith(statusRows, bold("Stale"))[1]).toContain(
      "Not seen for more than a day. The **Gone Quiet** page lists these.",
    );
  });
});

describe("Inventory Overview: how long a silent item stays", () => {
  function silentItems(): string {
    return englishSection(
      INVENTORY_OVERVIEW,
      "### How long a silent item stays",
    );
  }

  it("removes discovered items every three hours, archived ones and their custom field values included", () => {
    expect((mockCapturedJobs[PRUNE_JOB] as MockCapturedJob).schedule).toBe(
      EVERY_THREE_HOURS,
    );
    expect(EVERY_THREE_HOURS).toBe("0 */3 * * *");
    expect(pruneDeletes.length).toBeGreaterThan(0);

    for (const call of pruneDeletes) {
      expect(call.query.source).toBe(EntitySource.Discovered);
      // No archive filter: an archived discovered item goes the same way.
      expect(Object.keys(call.query).includes("isArchived")).toBe(false);
    }

    expect(silentItems()).toContain(
      "Every three hours, OneUptime removes the discovered items that have been silent for longer than their kind's window, archived ones included, and their custom field values go with them. Mirrored items and the ones you added are never removed this way.",
    );
  });

  it("states each kind's window as the prune uses it, naming every catalogued kind it sweeps and none it never catalogues", () => {
    const windows: Map<EntityType, number> = pruneWindows();
    const rows: Array<Array<string>> = tableWithHeader(
      silentItems(),
      "Kind of item",
    );
    const cataloged: Array<EntityType> = catalogedFromTelemetry();
    const named: Array<EntityType> = [];

    for (const row of rows) {
      const days: RegExpMatchArray | null = (row[1] as string).match(DAYS_CELL);

      expect({ row: row[1], days: Boolean(days) }).toEqual({
        row: row[1],
        days: true,
      });

      const hours: number = Number(days![1]) * DAY_IN_HOURS;
      let kinds: string = row[0] as string;

      // Longest first: "VMware hosts" is taken out before "hosts" is looked for.
      for (const [words, types] of [...RETENTION_WORDS].sort(
        (
          a: [string, ReadonlyArray<EntityType>],
          b: [string, ReadonlyArray<EntityType>],
        ): number => {
          return b[0].length - a[0].length;
        },
      )) {
        if (!kinds.includes(words)) {
          continue;
        }

        kinds = kinds.split(words).join("|");

        for (const type of types) {
          expect({ type, hours: windows.get(type) }).toEqual({ type, hours });
          named.push(type);
        }
      }

      // Nothing on the row is a kind the test does not know.
      expect({ row: row[0], rest: kinds.replace(LIST_SEPARATORS, "") }).toEqual(
        { row: row[0], rest: "" },
      );
    }

    // Every kind the prune sweeps that becomes an item is in the table.
    const swept: Array<EntityType> = Array.from(windows.keys()).filter(
      (type: EntityType): boolean => {
        return cataloged.includes(type);
      },
    );

    expect([...named].sort()).toEqual([...swept].sort());
  });

  it("removes a discovered relationship after thirty days unseen", () => {
    expect(relationshipDeletes.length).toBeGreaterThan(0);

    for (const call of relationshipDeletes) {
      expect(call.query.source).toBe(EntitySource.Discovered);
      expect(hoursBefore(call)).toBe(30 * DAY_IN_HOURS);
    }

    expect(silentItems()).toContain(
      "A relationship OneUptime discovered is removed once it has not been seen again for 30 days.",
    );
  });
});

describe("Inventory Overview: finding your way around", () => {
  function findYourWay(): string {
    return englishSection(INVENTORY_OVERVIEW, "## Find your way around");
  }

  it("opens Inventory from the Products menu's Resources group", () => {
    const section: string = findYourWay();
    const navigation: string = readRepoFile(
      `${DASHBOARD_APP}/Utils/NavigationItems.tsx`,
    );
    const entry: string = navigation.slice(
      navigation.indexOf('t("navbar.items.inventoryTitle"'),
    );

    expect(entry.slice(0, entry.indexOf("},\n    {"))).toContain(
      "category: resourcesCategory",
    );
    expect(section).toContain("Open **Products → Resources → Inventory**.");
  });

  it("names the folded sections as the menu folds them", () => {
    const section: string = findYourWay();
    const folded: Array<string> = collapsedSectionTitles(
      menuSections(INVENTORY_MENU),
    );

    expect(folded).toEqual(["By Source", "Settings", "Help", "Advanced"]);
    expect(section).toContain(
      `${listOf(folded.map(bold), "and")} start folded: click a section's title to open it.`,
    );
  });

  it("lists every page of the menu, in the menu's order, under its section", () => {
    const pages: Array<string> = tableWithHeader(findYourWay(), "Page").map(
      (row: Array<string>): string => {
        return row[0] as string;
      },
    );
    const expected: Array<string> = menuSections(INVENTORY_MENU).flatMap(
      (entry: MenuSection): Array<string> => {
        if (entry.title === "Inventory") {
          return entry.items.map(bold);
        }

        if (entry.items.length === 0) {
          return [bold(entry.title)];
        }

        return entry.items.map((item: string): string => {
          return bold(`${entry.title} → ${item}`);
        });
      },
    );

    expect(pages).toEqual(expected);
  });

  it("names the By Source pages as the menu titles them, and Gone Quiet as the stale list of every item with a heartbeat", () => {
    const section: string = findYourWay();
    const source: string = readRepoFile(INVENTORY_MENU);
    const getSourceTitle: string = source.slice(
      source.indexOf("const getSourceTitle"),
      source.indexOf("type ScopedItemsRouteFunction"),
    );
    const titles: Array<string> = Array.from(
      getSourceTitle.matchAll(SOURCE_TITLE_RETURN),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(titles).toEqual(["Discovered", "Mirrored", "Added by You"]);
    expect(section).toContain(
      `| **By Source** | The items of one source: ${listOf(titles.map(bold), "or")}. |`,
    );

    const goneQuiet: string = source.slice(
      source.indexOf('title: "Gone Quiet"'),
      source.indexOf('title: "By Source"'),
    );

    /*
     * No source: discovered items and the hosts of managed devices both go
     * quiet (issue #9586), and the Stale status is only ever theirs.
     */
    expect(goneQuiet).not.toContain("source:");
    expect(goneQuiet).toContain("staleOnly: true");
    expect(section).toContain(
      "| **Gone Quiet** | The items not heard from for more than a day: discovered items that sent no telemetry, and devices that stopped checking in with their device manager. |",
    );
  });

  it("lists an item's own pages in its side menu's order", () => {
    const itemMenu: Array<MenuSection> = menuSections(ITEM_MENU);
    const line: string = lineStartingWith(
      findYourWay(),
      "Open an item, and its own side menu",
    );
    const expected: Array<string> = itemMenu.flatMap(
      (entry: MenuSection): Array<string> => {
        return entry.title === "Advanced"
          ? [entry.title, ...entry.items]
          : entry.items;
      },
    );

    expect(boldIn(line)).toEqual(expected);
  });

  it("shows the incidents, alerts and maintenance of the linked resource an item stands for", () => {
    const linked: Array<string> = Array.from(
      readRepoFile(LINKED_RESOURCE).matchAll(LINKED_RESOURCE_ENTRY),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(linked).toEqual([
      "Service",
      "Host",
      "KubernetesCluster",
      "DockerHost",
      "PodmanHost",
      "ProxmoxCluster",
      "OpenStackCloud",
      "VMwareVCenter",
      "XcpNgPool",
      "CephCluster",
      "StorageArray",
      "DockerSwarmCluster",
      "Database",
      "DatabaseServer",
      "CloudResource",
    ]);
    expect(findYourWay()).toContain(
      "The incidents, alerts and maintenance events are those of the linked resource the item stands for — a service, host, Kubernetes, Proxmox, Ceph or Docker Swarm cluster, Docker or Podman host, vCenter, XCP-ng pool, OpenStack cloud, storage array, database or cloud resource; on any other item, those pages say which resource to look at instead.",
    );
  });

  it("lists the Asset Details card's facts in the card's order", () => {
    /*
     * As the card draws each in English: a meaning key draws its word
     * (Model, a machine's model, #9838).
     */
    const facts: string = listOf(
      INVENTORY_ASSET_FIELDS.map((field: string): string => {
        return withMeaningKeyAsItsWord(
          INVENTORY_ASSET_FIELD_LABELS[
            field as keyof typeof INVENTORY_ASSET_FIELD_LABELS
          ],
        );
      }),
      "and",
    );

    expect(findYourWay().toLowerCase()).toContain(
      `that describes both the same way: ${facts.toLowerCase()}.`,
    );
  });

  it("groups an item's connections as the Connections page does, capped where the server stops counting", () => {
    const section: string = findYourWay();
    const groups: Array<string> = Array.from(
      readRepoFile(CONNECTIONS).matchAll(CONNECTIONS_SECTION),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(groups).toEqual(["Calls", "Called by", "Runs on", "Related"]);
    expect(section).toContain(
      `grouped into ${listOf(groups.map(bold), "and")}.`,
    );
    expect(TopologyApiLimits.EntityConnectionScanLimit).toBe(100_000);
    expect(section).toContain(
      'a group with more than 100,000 connections shows "100,000+"',
    );
    expect(readRepoFile(CONNECTIONS)).toContain('"Show more"');
    expect(section).toContain("**Show more** pages through the rest");
  });
});

describe("Inventory Overview: adding, archiving and relationships", () => {
  it("adds an item with the list's Add Item form: a type, a name and a description", () => {
    const table: string = readRepoFile(INVENTORY_TABLE);
    const steps: string = englishSection(
      INVENTORY_OVERVIEW,
      "## Add something by hand",
    );

    expect(table).toContain('singularName="Item"');
    expect(table).toContain('createVerb="Add"');
    expect(steps).toContain(
      "Click **Add Item**. Pick its **Type**, give it a **Name**, and optionally a **Description**.",
    );

    const form: string = table.slice(
      table.indexOf("formFields={["),
      table.indexOf("filters={["),
    );

    for (const title of ["Type", "Name", "Description"]) {
      expect(form).toContain(`title: "${title}"`);
    }

    expect(form).toContain("Two items of the same type cannot share a name.");
    expect(steps).toContain(
      "The name and the type together are the item's identity, so two items of the same type cannot share a name.",
    );
  });

  it("names the three types a person may add, by value and label, and no other", () => {
    const steps: string = englishSection(
      INVENTORY_OVERVIEW,
      "## Add something by hand",
    );

    expect(steps).toContain("You can add three types by hand:");
    expect(MANUAL_ENTITY_TYPES.size).toBe(3);

    for (const type of MANUAL_ENTITY_TYPES) {
      expect(steps).toContain(
        `- \`${type}\` (**${getInventoryTypeLabel(type)}**): `,
      );
    }
  });

  it("archives rather than deletes: only an item added by hand is gone for good", () => {
    const rows: Array<Array<string>> = tableWithHeader(
      englishSection(INVENTORY_OVERVIEW, "## Archive instead of deleting"),
      "Source",
    );

    expect(
      rows.map((row: Array<string>): Array<string> => {
        return [row[0] as string, row[2] as string];
      }),
    ).toEqual([
      [
        bold(getInventorySourceLabel(EntitySource.Discovered)),
        "Comes back with the next batch of its telemetry.",
      ],
      [
        bold(getInventorySourceLabel(EntitySource.Inventory)),
        "Comes back with the next copy. Delete the original record instead.",
      ],
      [bold(getInventorySourceLabel(EntitySource.Manual)), "Gone for good."],
    ]);
    expect(
      INVENTORY_SOURCE_ORDER.map((source: EntitySource): boolean => {
        return isDeletePermanentForSource(source);
      }),
    ).toEqual([false, false, true]);
    expect(
      getInventorySourceDescriptor(EntitySource.Inventory)?.deleteCaveat,
    ).toContain("Delete the original record to remove it for good");
  });

  it("archives from the list in one go or from the item's Settings page", () => {
    const section: string = englishSection(
      INVENTORY_OVERVIEW,
      "## Archive instead of deleting",
    );
    const table: string = readRepoFile(INVENTORY_TABLE);
    const settings: string = readRepoFile(ITEM_SETTINGS);
    const card: string = readRepoFile(ARCHIVE_CARD);

    expect(table).toContain("archiveBulkActions");
    expect(table).toContain("unarchiveBulkActions");
    expect(settings).toContain("<ArchiveResourceCard<InventoryItem>");
    expect(card).toContain('title: isArchived ? "Unarchive" : "Archive"');
    expect(section).toContain(
      "To archive items, select them in **All Items** and archive them in one go, or open an item and use the **Archive** card on its **Settings** page.",
    );
  });

  it("archives a mirrored item whose record went, instead of deleting it, only when it carries custom field values", () => {
    const section: string = englishSection(
      INVENTORY_OVERVIEW,
      "## Archive instead of deleting",
    );
    const typed: InventoryItem = new InventoryItem();
    const untyped: InventoryItem = new InventoryItem();
    const typedId: ObjectID = ObjectID.generate();
    const untypedId: ObjectID = ObjectID.generate();

    typed.id = typedId;
    typed.resourceId = ObjectID.generate();
    typed.customFields = { "Asset Tag": "IT-004821" };
    untyped.id = untypedId;
    untyped.resourceId = ObjectID.generate();
    untyped.customFields = {};

    expect(hasCustomFieldValues(typed)).toBe(true);
    expect(hasCustomFieldValues(untyped)).toBe(false);
    expect(
      partitionOrphanRows({
        rows: [typed, untyped],
        liveResourceIds: new Set<string>(),
      }),
    ).toEqual({ deletableIds: [untypedId], archivableIds: [typedId] });
    expect(section).toContain(
      "When a mirrored device is removed from its owning record, OneUptime removes its item too, unless the item carries custom field values you entered.",
    );
  });

  it("lists every relationship OneUptime draws between items, and no other, with true examples", () => {
    const section: string = englishSection(
      INVENTORY_OVERVIEW,
      "## Relationships and topology",
    );
    const cataloged: Array<EntityType> = catalogedFromTelemetry();
    const drawn: Set<string> = new Set<string>([
      // Derived from the spans that cross services (ComputeServiceDependencies).
      EntityRelationshipType.DependsOn,
    ]);

    for (const from of cataloged) {
      for (const to of cataloged) {
        const type: EntityRelationshipType | null = inferRelationshipType(
          from,
          to,
        );

        if (type) {
          drawn.add(type);
        }
      }
    }

    const listed: Array<string> = tableWithHeader(section, "Relationship").map(
      (row: Array<string>): string => {
        return codeIn(row[0] as string)[0] as string;
      },
    );

    expect([...listed].sort()).toEqual([...drawn].sort());
    expect(listed).not.toContain(EntityRelationshipType.InstanceOf);

    // Each example is a pair the rules relate that way.
    const examples: ReadonlyArray<
      [string, EntityType, EntityType, EntityRelationshipType]
    > = [
      [
        "A pod runs on a node",
        EntityType.KubernetesPod,
        EntityType.KubernetesNode,
        EntityRelationshipType.RunsOn,
      ],
      [
        "a virtual machine runs on its host",
        EntityType.VMwareVirtualMachine,
        EntityType.VMwareHost,
        EntityRelationshipType.RunsOn,
      ],
      [
        "A pod, node or namespace is a member of a cluster",
        EntityType.KubernetesNamespace,
        EntityType.KubernetesCluster,
        EntityRelationshipType.MemberOf,
      ],
      [
        "A service is hosted on a host",
        EntityType.Service,
        EntityType.Host,
        EntityRelationshipType.HostedOn,
      ],
      [
        "A pod is part of its deployment",
        EntityType.KubernetesPod,
        EntityType.KubernetesDeployment,
        EntityRelationshipType.PartOf,
      ],
    ];

    for (const [words, from, to, type] of examples) {
      expect(section).toContain(words);
      expect({ words, type: inferRelationshipType(from, to) }).toEqual({
        words,
        type,
      });
    }
  });
});

describe("Inventory Custom Fields", () => {
  const page: string = englishPage(INVENTORY_CUSTOM_FIELDS);

  it("sells custom fields on Growth, and answers 402 below it", () => {
    const model: InventoryItemCustomField = new InventoryItemCustomField();

    for (const plan of [
      model.createBillingPlan,
      model.readBillingPlan,
      model.updateBillingPlan,
      model.deleteBillingPlan,
    ]) {
      expect(plan).toBe(PlanType.Growth);
    }

    expect(ExceptionCode.PaymentRequiredException).toBe(402);
    expect(page).toContain(
      "On OneUptime Cloud, custom fields are part of the **Growth** plan and above. Below it, fields cannot be defined, listed or changed: the API answers `402 Payment Required`",
    );
  });

  it("opens the custom fields page from the Inventory menu's Settings section", () => {
    const settings: MenuSection | undefined = menuSections(INVENTORY_MENU).find(
      (section: MenuSection): boolean => {
        return section.title === "Settings";
      },
    );

    expect(settings?.items).toEqual(["Custom Fields"]);
    expect(page).toContain(
      "Go to **Products → Resources → Inventory**, open **Settings** in the side menu, then **Custom Fields**.",
    );
  });

  it("creates a field with the table's create button and the form's three fields", () => {
    const base: string = readRepoFile(CUSTOM_FIELDS_PAGE_BASE);

    expect(new InventoryItemCustomField().singularName).toBe(
      "Inventory Item Custom Field",
    );
    expect(page).toContain(
      "Click **Create Inventory Item Custom Field**. Give it a **Field Name**, an optional **Field Description**, and a **Field Type** from the table below.",
    );

    for (const title of ["Field Name", "Field Description", "Field Type"]) {
      expect(base).toContain(`title: "${title}"`);
    }
  });

  it("lists a dropdown's options with the options field's colours and drag handles", () => {
    const options: string = readRepoFile(CUSTOM_FIELD_OPTIONS);
    const colors: string = readRepoFile(COLOR_PICKER);

    expect(options).toContain('title: "Dropdown Options"');
    expect(colors.match(STRING_CONSTANT("NO_COLOR_LABEL"))?.[1]).toBe(
      "No color",
    );
    expect(colors.match(STRING_CONSTANT("CUSTOM_COLOR_LABEL"))?.[1]).toBe(
      "Custom color",
    );
    expect(page).toContain(
      "add its options under **Dropdown Options**. Each option can carry a colour, used the same way in the table cell and in the filter chip: pick one of the named colours, **No color**, or **Custom color** for an exact colour code.",
    );

    // The options field edits its list with the option editor, dragged by a handle.
    const editor: string = readRepoFile(OPTIONS_EDITOR);

    expect(options).toContain(
      'import DropdownOptionsInput from "Common/UI/Components/CustomFields/DropdownOptionsInput";',
    );
    expect(editor).toContain('import DragHandle from "../Table/DragHandle";');
    expect(editor).toContain("const onDragEnd: OnDragEndFn");
    expect(page).toContain(
      "Drag an option by its handle to change where it is listed.",
    );
  });

  it("lists every field type as the Field Type picker names it, in the picker's order", () => {
    const rows: Array<Array<string>> = tableWithHeader(
      englishSection(INVENTORY_CUSTOM_FIELDS, "## Defining Fields"),
      "Type",
    );

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(
      getCustomFieldTypeOptions().map((option: { label: string }): string => {
        return bold(option.label);
      }),
    );
  });

  it("offers on each chip the comparisons its field type gets", () => {
    const rows: Array<Array<string>> = tableWithHeader(
      englishSection(INVENTORY_CUSTOM_FIELDS, "## Filter the list"),
      "Field type",
    );
    const typeByLabel: Map<string, CustomFieldType> = new Map<
      string,
      CustomFieldType
    >(
      Object.values(CustomFieldType).map(
        (type: CustomFieldType): [string, CustomFieldType] => {
          return [CUSTOM_FIELD_TYPE_LABELS[type], type];
        },
      ),
    );
    const covered: Array<CustomFieldType> = [];

    for (const row of rows) {
      const comparisons: string = row[1] as string;

      for (const label of boldIn(row[0] as string)) {
        const type: CustomFieldType = typeByLabel.get(label) as CustomFieldType;
        const operators: Array<FilterOperator> = getCustomFieldFacetOperators({
          name: label,
          customFieldType: type,
          // A dropdown with options offers them; without, it is a text chip.
          dropdownOptions: "In Service",
        });

        expect({ label, comparisons }).toEqual({
          label,
          comparisons: operators
            .map((operator: FilterOperator): string => {
              return FILTER_OPERATOR_LABELS[operator];
            })
            .join(", "),
        });
        covered.push(type);
      }
    }

    expect([...covered].sort()).toEqual(
      [...Object.values(CustomFieldType)].sort(),
    );
  });

  it("starts custom field columns hidden and never sorts them", () => {
    const columns: string = readRepoFile(CUSTOM_FIELD_COLUMNS);

    expect(columns).toContain("disableSort: true");
    expect(columns).toContain(
      "const isHidden: boolean = data.isHiddenByDefault !== false;",
    );
    expect(page).toContain(
      "Custom field columns start hidden: turn them on from the column picker. They cannot be sorted",
    );
  });

  it("moves values with a renamed option, but not with a renamed field: only incident custom fields move theirs", () => {
    const stores: string = readRepoFile(CUSTOM_FIELD_VALUE_STORES);
    // Every server source that renames a field's stored values, wherever it is.
    const renamers: Array<string> = sourceFilesUnder(SERVER_DIR).filter(
      (file: string): boolean => {
        return (
          file !== CUSTOM_FIELD_RENAME &&
          readRepoFile(file).includes("renameCustomField(")
        );
      },
    );

    expect(readRepoFile(CUSTOM_FIELD_RENAME)).toContain(
      "export const renameCustomField: (",
    );
    expect(stores).toContain("new InventoryItemCustomField().tableName");
    expect(renamers).toEqual([
      `${SERVER_DIR}/Services/IncidentCustomFieldService.ts`,
    ]);
    expect(page).toContain(
      "Renaming a field does not move the values already stored under the old name. Incident custom fields are the exception",
    );
    expect(page).toContain(
      "Renaming an option moves it on every item that has it",
    );
  });
});

/*
 * Descriptions real devices send, from the parser's own suite
 * (Common/Tests/Utils/NetworkDevice/SystemDescriptionUtil.test.ts).
 */
const CISCO_IOS_DESCRIPTION: string =
  "Cisco IOS Software, C2960 Software (C2960-LANBASEK9-M), Version 15.0(2)SE11, RELEASE SOFTWARE (fc3)";
const JUNOS_DESCRIPTION: string =
  "Juniper Networks, Inc. ex2200-24t-4g Ethernet Switch, kernel JUNOS 12.3R6.6, Build date: 2014-03-13 07:40:03 UTC Copyright (c) 1996-2014 Juniper Networks, Inc.";
const ARISTA_DESCRIPTION: string =
  "Arista Networks EOS version 4.20.1F running on an Arista Networks DCS-7050SX-64";
const LINUX_DESCRIPTION: string =
  "Linux fw01 5.10.0-21-amd64 #1 SMP Debian 5.10.162-1 (2023-01-21) x86_64";
const UNIFI_DESCRIPTION: string = "USW-24-PoE, 6.5.59.14773, Linux 3.6.5";
const ARUBA_DESCRIPTION: string =
  "Aruba JL258A 2930F-8G-PoE+-2SFP+ Switch, revision WC.16.10.0012, ROM WC.16.01.0008 (/ws/swbuildm/rel_xxx)";

describe("Exporting to a CMDB: what a network device's record gives", () => {
  function networkSection(): string {
    return englishSection(CMDB_SYNC, "## Network Device Asset Attributes");
  }

  // The "Where it comes from" cell of the network table's row for a key.
  function sourceOf(key: string): string {
    const row: Array<string> | undefined = tableWithHeader(
      networkSection(),
      "Field",
    ).find((candidate: Array<string>): boolean => {
      return candidate[1] === `\`${key}\``;
    });

    if (!row) {
      throw new Error(`The network device table has no row for ${key}`);
    }

    return row[2] as string;
  }

  it("reads a Meraki MX's make and model from its system description, and guesses nothing from one it does not know", () => {
    expect(parseSystemDescription("Meraki MX85")).toEqual({
      manufacturer: "Cisco Meraki",
      model: "MX85",
      operatingSystem: "Meraki MX firmware",
    });
    expect(parseSystemDescription("Acme Widget OS 1.2 on a box")).toEqual({});
    expect(networkSection()).toContain(
      "a Cisco Meraki MX reports `Meraki MX85`, which fills in the make, the model and the operating system. A platform whose `sysDescr` has no known shape adds nothing, rather than a guess.",
    );
  });

  /*
   * Issue #5384: the vendors the page names are the ones the poll asks, for
   * the fields the page says it asks them for, and an MX is not one of them.
   */
  it("names the vendors whose own MIB is read, for what each one fills", () => {
    function fieldsOf(sysObjectId: string): Array<string> {
      return Array.from(
        new Set<string>(
          (getSnmpVendorIdentity(sysObjectId)?.reads || []).map(
            (read: SnmpVendorIdentityRead): string => {
              return read.field;
            },
          ),
        ),
      );
    }

    const FORTIGATE: string = "1.3.6.1.4.1.12356.101.1.644";
    const JUNIPER: string = "1.3.6.1.4.1.2636.1.1.1.2.57";
    const MIKROTIK: string = "1.3.6.1.4.1.14988.1";
    const SOPHOS: string = "1.3.6.1.4.1.2604.5";

    for (const sysObjectId of [FORTIGATE, JUNIPER, MIKROTIK, SOPHOS]) {
      expect(fieldsOf(sysObjectId)).toContain("serialNumber");
    }

    expect(sourceOf("host.serial_number")).toBe(
      "ENTITY-MIB `entPhysicalSerialNum`, else the vendor's own MIB on FortiGate, Juniper, MikroTik and Sophos devices",
    );

    // Juniper's sysDescr names its release; the others' firmware is the MIB's.
    expect(fieldsOf(JUNIPER)).not.toContain("firmwareVersion");

    for (const sysObjectId of [FORTIGATE, MIKROTIK, SOPHOS]) {
      expect(fieldsOf(sysObjectId)).toContain("firmwareVersion");
    }

    expect(getSnmpVendorIdentity("1.3.6.1.4.1.29671.2.111")).toBeUndefined();
    expect(networkSection()).toContain(
      "unless its vendor keeps them in a MIB of its own that OneUptime reads: FortiGate, Juniper, MikroTik and Sophos.",
    );
  });

  it("fills a MAC nothing else names from the device's first Ethernet port, after what was typed or learned", () => {
    const ownPort: Record<string, unknown> = {
      ownMacAddress: {
        value: pickDeviceOwnMac([
          {
            interfaceIndex: 2,
            macAddress: "aa:bb:cc:06:25:ee",
            interfaceType: 6,
          },
          {
            interfaceIndex: 1,
            macAddress: "aa:bb:cc:06:25:ed",
            interfaceType: 6,
          },
        ]),
        method: "snmp",
        readBy: { type: "probe", id: "probe-1" },
        readAt: "2026-10-23T09:00:00.000Z",
      },
    };

    expect(
      getNetworkDeviceAssetFacts({ discoveredDetails: ownPort }).macAddress,
    ).toBe("AA-BB-CC-06-25-ED");
    expect(
      getNetworkDeviceAssetFacts({
        macAddress: "00:1b:54:c2:7a:01",
        discoveredDetails: ownPort,
      }).macAddress,
    ).toBe("00-1B-54-C2-7A-01");
    expect(sourceOf("host.mac")).toBe(
      "Typed on the device, or learned from a walked router's ARP table. Otherwise the MAC of its first Ethernet port, as its SNMP walk or a discovery scan reads it",
    );
  });

  /*
   * A device with no SNMP credentials of its own is not walked, so what a
   * discovery scan reads of it is all it has. The page says it gets these, and
   * that the scan is where they came from; these read them back the way the
   * Asset Details card does.
   */
  describe("what a discovery scan reads of a device nothing walks", () => {
    const SCAN: Record<string, unknown> = {
      type: "discoveryScan",
      id: "20000000-0000-4000-8000-000000000001",
      name: "Store subnets",
    };

    function reading(value: string): Record<string, unknown> {
      return {
        value: value,
        method: "snmp",
        readBy: SCAN,
        readAt: "2026-10-23T09:00:00.000Z",
      };
    }

    const SCANNED: Record<string, unknown> = {
      scannedMacAddress: reading("00:1b:54:c2:7a:01"),
      model: reading("WS-C2960X-48TS-L"),
      serialNumber: reading("FOC1932X0K1"),
      firmwareVersion: reading("15.2(7r)E"),
      softwareVersion: reading("15.2(7)E2"),
    };

    const SCAN_READING: Array<NetworkDeviceAssetFactKey> = [
      "macAddress",
      "model",
      "serialNumber",
      "firmwareVersion",
      "osVersion",
    ];

    it("gives it the details the page lists, with the scan as their source", () => {
      const details: NetworkDeviceFactDetails = getNetworkDeviceFactDetails({
        hostname: "10.20.12.7",
        discoveredDetails: SCANNED,
      });

      expect(details.facts.macAddress.value).toBe("00-1B-54-C2-7A-01");
      expect(details.facts.model.value).toBe("WS-C2960X-48TS-L");
      expect(details.facts.serialNumber.value).toBe("FOC1932X0K1");
      expect(details.facts.firmwareVersion.value).toBe("15.2(7r)E");
      expect(details.facts.osVersion.value).toBe("15.2(7)E2");

      for (const fact of SCAN_READING) {
        expect(details.facts[fact].source?.readBy).toEqual(SCAN);
      }

      expect(networkSection()).toContain(
        "A device that is not walked, because it is monitored by ping alone or not yet polled, still gets its name, make, model, serial number, firmware, operating system, OS version and location from what the last discovery scan of its address read over SNMP, and its MAC address from a walked router's ARP table or from that scan.",
      );
    });

    it("lists them on the device guide, and what the scan could not read keeps its last value", () => {
      const guide: string = englishPage(DEVICE_GUIDE);

      expect(guide).toContain(
        "- The system name, description, `sysObjectID`, location, contact, model, serial number, firmware and software version the last [discovery scan](#discovering-devices-with-a-network-scan) of its address read over SNMP, and the reverse-DNS and NetBIOS names it found.",
      );
      expect(guide).toContain(
        "- Its MAC address, from the ARP table of a walked router in its site, or else from the first Ethernet port that scan read.",
      );

      // A result that read none of them, as a probe older than this one sends.
      const patch: DiscoveredDetailsPatch = planDiscoveredDetails({
        projectId: "10000000-0000-4000-8000-000000000001",
        scan: {
          id: "20000000-0000-4000-8000-000000000002",
          completedAt: "2026-10-24T09:00:00.000Z",
        },
        hosts: [
          {
            ipAddress: "10.20.12.7",
            sysName: "edge-sw-07",
            snmpReachable: true,
          },
        ],
        devices: [
          {
            deviceId: "40000000-0000-4000-8000-000000000007",
            projectId: "10000000-0000-4000-8000-000000000001",
            hostname: "10.20.12.7",
            discoveredDetails: SCANNED,
          },
        ],
      })[0]!;

      for (const key of Object.keys(SCANNED)) {
        expect(patch.unset).not.toContain(key);
        expect(Object.keys(patch.set)).not.toContain(key);
      }

      expect(guide).toContain(
        "A host that stops answering them still counts as having answered, and what the scan could not read keeps its last value.",
      );
    });

    it("says how long a scan may take over them", () => {
      expect(
        readRepoFile("Probe/Utils/Monitors/MonitorTypes/SnmpMonitor.ts"),
      ).toContain("const HARDWARE_IDENTITY_BUDGET_MS: number = 5000;");
      expect(englishPage(DEVICE_GUIDE)).toContain(
        "A scan reads a host's MAC address, model, serial number, firmware and software version with a few more requests after its system group, for at most five seconds per host.",
      );
    });
  });

  it("names the operating system a platform always runs, whatever its sysDescr says", () => {
    expect(
      getNetworkDeviceAssetFacts({
        sysObjectId: "1.3.6.1.4.1.12356.101.1.644",
      }).operatingSystem,
    ).toBe("FortiOS");
    expect(
      getNetworkDeviceAssetFacts({ sysDescr: "Meraki MX85" }).operatingSystem,
    ).toBe("Meraki MX firmware");
    expect(sourceOf("os.name")).toBe(
      "The operating system `sysDescr` names, or the one the platform always runs: FortiOS on a FortiGate, Meraki's MX firmware on an MX",
    );
  });

  it("names the operating systems a system description gives, as the parser names them", () => {
    const systems: Array<string | undefined> = [
      CISCO_IOS_DESCRIPTION,
      JUNOS_DESCRIPTION,
      ARISTA_DESCRIPTION,
      LINUX_DESCRIPTION,
    ].map((description: string): string | undefined => {
      return parseSystemDescription(description).operatingSystem;
    });

    expect(systems).toEqual(["Cisco IOS", "Junos OS", "Arista EOS", "Linux"]);
    expect(englishSection(CMDB_SYNC, "## Asset Details")).toContain(
      `What \`sysDescr\` names: ${systems.join(", ")} |`,
    );
  });

  it("says the Asset Details card takes a device's model, firmware and OS version from ENTITY-MIB, else from its system description", () => {
    const rows: Array<Array<string>> = tableWithHeader(
      englishSection(CMDB_SYNC, "## Asset Details"),
      "Fact",
    );
    // What the card shows of a device that implements no ENTITY-MIB.
    const described: ReturnType<typeof getNetworkDeviceAssetFacts> =
      getNetworkDeviceAssetFacts({ sysDescr: ARUBA_DESCRIPTION });
    // And of one that does: ENTITY-MIB wins.
    const walked: ReturnType<typeof getNetworkDeviceAssetFacts> =
      getNetworkDeviceAssetFacts({
        sysDescr: ARUBA_DESCRIPTION,
        deviceModel: "2930F",
        firmwareVersion: "WC.16.01.0009",
        softwareVersion: "WC.16.11.0001",
      });

    expect([
      described.model,
      described.firmwareVersion,
      described.osVersion,
    ]).toEqual([
      "JL258A 2930F-8G-PoE+-2SFP+",
      "WC.16.01.0008",
      "WC.16.10.0012",
    ]);
    expect([walked.model, walked.firmwareVersion, walked.osVersion]).toEqual([
      "2930F",
      "WC.16.01.0009",
      "WC.16.11.0001",
    ]);

    for (const key of [
      "device.model.name",
      "device.firmware.version",
      "os.version",
    ]) {
      const row: Array<string> | undefined = rows.find(
        (candidate: Array<string>): boolean => {
          return candidate[1] === `\`${key}\``;
        },
      );

      expect({ key, onANetworkDevice: row?.[3] }).toEqual({
        key,
        onANetworkDevice: "ENTITY-MIB, else what `sysDescr` names",
      });
    }
  });

  it("takes firmware from ENTITY-MIB, else from the system description of the platforms that give one", () => {
    expect(parseSystemDescription(UNIFI_DESCRIPTION).firmwareVersion).toBe(
      "6.5.59.14773",
    );
    expect(parseSystemDescription(ARUBA_DESCRIPTION).firmwareVersion).toBe(
      "WC.16.01.0008",
    );
    expect(parseSystemDescription(ARUBA_DESCRIPTION).manufacturer).toBe(
      "Aruba",
    );
    expect(
      parseSystemDescription(CISCO_IOS_DESCRIPTION).firmwareVersion,
    ).toBeUndefined();
    expect(
      getNetworkDeviceAssetFacts({
        firmwareVersion: "1.2.3",
        sysDescr: UNIFI_DESCRIPTION,
      }).firmwareVersion,
    ).toBe("1.2.3");
    expect(sourceOf("device.firmware.version")).toBe(
      "ENTITY-MIB `entPhysicalFirmwareRev`, else the vendor's own MIB on FortiGate, MikroTik and Sophos devices, else the firmware `sysDescr` names on Ubiquiti, HPE and Aruba devices",
    );
  });

  it("never names a device by its IP address, and keeps the address and the DNS name apart", () => {
    expect(
      getNetworkDeviceHostname({ hostname: "10.241.124.1" }),
    ).toBeUndefined();
    expect(
      getNetworkDeviceHostname({
        hostname: "10.241.124.1",
        sysName: "core-sw-01",
      }),
    ).toBe("core-sw-01");
    expect(getNetworkDeviceIpAddress({ hostname: "10.241.124.1" })).toBe(
      "10.241.124.1",
    );
    expect(
      getNetworkDeviceIpAddress({ hostname: "sw1.example.com" }),
    ).toBeUndefined();
    expect(getNetworkDeviceDnsName({ hostname: "sw1.example.com" })).toBe(
      "sw1.example.com",
    );
    expect(sourceOf("host.name")).toContain(
      "Left out when only its IP address names it",
    );
    expect(sourceOf("host.ip")).toBe(
      "The address OneUptime polls, when it is an IP address. For a device polled at a DNS name, the address its probe last resolved that name to",
    );
    expect(networkSection()).toContain(
      "The hostname is never the IP address. A device that only its address names has `host.ip` and no `host.name`.",
    );
  });

  /*
   * Issue #5185: a device polled at a DNS name has the address its probe
   * resolved the name to - and only for that name.
   */
  it("gives a device polled at a DNS name the address its probe resolved, as both tables say", () => {
    const resolved: Record<string, unknown> = {
      ipAddress: {
        value: "10.0.0.1",
        method: "dns",
        readBy: { type: "probe", id: "30000000-0000-4000-8000-000000000001" },
        readAt: "2026-10-23T09:00:00.000Z",
      },
    };

    expect(
      getNetworkDeviceIpAddress({
        hostname: "sw1.example.com",
        discoveredDetails: resolved,
      }),
    ).toBe("10.0.0.1");
    // A device polled at an address keeps that address, whatever is recorded.
    expect(
      getNetworkDeviceIpAddress({
        hostname: "10.241.124.1",
        discoveredDetails: resolved,
      }),
    ).toBe("10.241.124.1");

    const assetRow: Array<string> | undefined = tableWithHeader(
      englishSection(CMDB_SYNC, "## Asset Details"),
      "Fact",
    ).find((candidate: Array<string>): boolean => {
      return candidate[1] === "`host.ip`";
    });
    expect(assetRow?.[3]).toBe(
      "The address OneUptime polls, when it is an IP address, else the address its probe resolved that DNS name to",
    );
  });

  /*
   * Issue #5185: a device that is not walked takes its system group from the
   * discovery scan that last read its address; ENTITY-MIB's rows still need
   * its own walk.
   */
  it("fills a device that is not walked from what a discovery scan read, and a detail no scan read stays unknown", () => {
    const scan: Record<string, unknown> = {
      type: "discoveryScan",
      id: "80000000-0000-4000-8000-000000000001",
      name: "Store subnets",
    };
    const read: (value: string) => Record<string, unknown> = (
      value: string,
    ): Record<string, unknown> => {
      return {
        value: value,
        method: "snmp",
        readBy: scan,
        readAt: "2026-10-23T07:00:00.000Z",
      };
    };

    const facts: ReturnType<typeof getNetworkDeviceAssetFacts> =
      getNetworkDeviceAssetFacts({
        hostname: "10.20.12.7",
        discoveredDetails: {
          sysName: read("edge-sw-07"),
          sysDescr: read(CISCO_IOS_DESCRIPTION),
          sysObjectId: read("1.3.6.1.4.1.9.1.1208"),
          sysLocation: read("Store 12, back office rack"),
          macAddress: {
            value: "00:1b:54:c2:7a:07",
            method: "arpTable",
            readBy: { type: "networkDevice", id: "router-1" },
            readAt: "2026-10-23T07:00:00.000Z",
          },
        },
      });

    expect({
      hostname: facts.hostname,
      manufacturer: facts.manufacturer,
      operatingSystem: facts.operatingSystem,
      location: facts.location,
      macAddress: facts.macAddress,
      serialNumber: facts.serialNumber,
    }).toEqual({
      hostname: "edge-sw-07",
      manufacturer: "Cisco",
      operatingSystem: "Cisco IOS",
      location: "Store 12, back office rack",
      macAddress: "00-1B-54-C2-7A-07",
      serialNumber: undefined,
    });
    expect(networkSection()).toContain(
      "The ENTITY-MIB rows fill in after the device's first SNMP walk. A device that is not walked, because it is monitored by ping alone or not yet polled, still gets its name, make, model, serial number, firmware, operating system, OS version and location from what the last discovery scan of its address read over SNMP, and its MAC address from a walked router's ARP table or from that scan.",
    );
  });

  it("never replaces a saved value with what discovery reads, and of two readings uses the newer", () => {
    const scanLocation: Record<string, unknown> = {
      sysLocation: {
        value: "Hall 3, Rack 2",
        method: "snmp",
        readBy: { type: "discoveryScan", id: "scan-1" },
        readAt: "2026-10-23T09:00:00.000Z",
      },
    };

    // Saved: the device was never walked, so the column is someone's.
    expect(
      getNetworkDeviceLocation({
        sysLocation: "Hall 2, Rack 14",
        discoveredDetails: scanLocation,
      }),
    ).toBe("Hall 2, Rack 14");
    // Two readings: the scan's is newer than the walk's.
    expect(
      getNetworkDeviceLocation({
        sysLocation: "Hall 2, Rack 14",
        lastSnmpSeenAt: "2026-10-23T08:00:00.000Z",
        discoveredDetails: scanLocation,
      }),
    ).toBe("Hall 3, Rack 2");
    // And the walk's is newer than the scan's.
    expect(
      getNetworkDeviceLocation({
        sysLocation: "Hall 2, Rack 14",
        lastSnmpSeenAt: "2026-10-23T10:00:00.000Z",
        discoveredDetails: scanLocation,
      }),
    ).toBe("Hall 2, Rack 14");

    expect(networkSection()).toContain(
      "A value saved on the device, typed or set through the API, is never replaced by what discovery reads. Of a value the device's own walk read and one a scan read, the newer is used.",
    );
    expect(networkSection()).toContain(
      "The item's **Asset Details** card says where each value came from and when.",
    );
  });

  it("takes the make from ENTITY-MIB, else the system description, else the sysObjectID's vendor", () => {
    expect(
      getNetworkDeviceManufacturer({
        vendor: "Juniper Networks",
        sysDescr: "Meraki MX85",
      }),
    ).toBe("Juniper Networks");
    expect(getNetworkDeviceManufacturer({ sysDescr: "Meraki MX85" })).toBe(
      "Cisco Meraki",
    );
    expect(sourceOf("device.manufacturer")).toBe(
      "ENTITY-MIB `entPhysicalMfgName`, else the maker `sysDescr` names, else the vendor of the `sysObjectID`",
    );
  });

  it("leaves out an agent's default location", () => {
    expect(
      getNetworkDeviceLocation({
        sysLocation: "Sitting on the Dock of the Bay",
      }),
    ).toBeUndefined();
    expect(
      getNetworkDeviceLocation({ sysLocation: "Frankfurt DC, Rack B4" }),
    ).toBe("Frankfurt DC, Rack B4");
    expect(sourceOf("device.location")).toBe(
      "`sysLocation`, unless it is an agent's default such as Net-SNMP's \"Sitting on the Dock of the Bay\"",
    );
  });

  it("copies a device's values on the mirror's schedule, replacing the ones before", () => {
    expect((mockCapturedJobs[SYNC_JOB] as MockCapturedJob).schedule).toBe(
      EVERY_FIFTEEN_MINUTE,
    );
    expect(networkSection()).toContain(
      "These values are copied from the Network Device record every fifteen minutes, and they **replace** the previous values rather than adding to them",
    );
  });

  it("archives a mirrored item that carries custom field values when its record goes, and says only that one is", () => {
    const fresh: string = englishSection(CMDB_SYNC, "## Keep it fresh");

    expect(fresh).toContain(
      "A mirrored item that carries custom field values is archived rather than deleted when its record goes",
    );
    expect(fresh).not.toContain("An item that carries custom field values");
  });
});

describe("Inventory Overview: devices from Esper (issue #9586)", () => {
  const ESPER_SECTION: string = "## Import devices from Esper";
  const CONNECTIONS_TABLE: string = `${DASHBOARD_APP}/Components/DeviceManagement/DeviceManagementConnectionsTable.tsx`;
  const CONNECT_FORM: string = `${DASHBOARD_APP}/Components/DeviceManagement/EsperConnectionFormModal.tsx`;

  function esper(): string {
    return englishSection(INVENTORY_OVERVIEW, ESPER_SECTION);
  }

  it("reads the devices on the default schedule and the apps on theirs", () => {
    expect(esper()).toContain(
      `OneUptime reads it on a schedule: the devices every ${DEFAULT_DEVICE_MANAGEMENT_READ_INTERVAL_IN_MINUTES} minutes, and each Android device's apps every ${MANAGED_DEVICE_APPS_READ_INTERVAL_IN_HOURS} hours.`,
    );
  });

  /*
   * #9837: an Esper tenant's Apple devices are imported too - its iPhones,
   * iPads and Apple TVs (Esper manages no Mac) - and their apps are not
   * read, since Esper lists an Apple device's by ID alone.
   */
  it("imports the tenant's Android and Apple devices, and only an Android device's apps", () => {
    const connector: EsperConnector = new EsperConnector();
    const session: DeviceManagementSession = connector.openSession(
      {
        provider: DeviceManagementProvider.Esper,
        projectId: "11111111-1111-4111-8111-111111111111",
        config: { tenant: "acme", readIntervalInMinutes: 15 },
        apiKey: "esper-key-0123456789abcdefGHIJKL",
      },
      {
        transport: async (): Promise<never> => {
          throw new Error("no request is sent");
        },
        maxRequests: 1,
        maxDurationMs: 1000,
      },
    );

    expect(ESPER_IMPORTED_PLATFORMS).toEqual(["ANDROID", "APPLE"]);
    expect(esper()).toContain(
      "its Android devices, including the ones whose app never started, and its iPhones, iPads and Apple TVs.",
    );
    expect(
      session.readsAppsOf({ platform: ManagedDevicePlatform.Android }),
    ).toBe(true);
    expect(
      session.readsAppsOf({ platform: ManagedDevicePlatform.IPadOS }),
    ).toBe(false);
    expect(esper()).toContain(
      "an Android device's security patch level and installed apps",
    );
  });

  it("opens Managed Devices from the Inventory menu, and connects from its table's button and form", () => {
    const menu: Array<MenuSection> = menuSections(INVENTORY_MENU);
    const table: string = readRepoFile(CONNECTIONS_TABLE);
    const form: string = readRepoFile(CONNECT_FORM);

    expect(
      menu.some((section: MenuSection): boolean => {
        return section.items.includes("Managed Devices");
      }),
    ).toBe(true);
    // The table's button: its createVerb and its singularName (#9837).
    expect(table).toContain('createVerb="Connect"');
    expect(table).toContain('singularName="device manager"');
    // The choice it opens names Esper by its product name.
    expect(
      DEVICE_MANAGEMENT_PROVIDERS.map(
        (provider: DeviceManagementProvider): string => {
          return getDeviceManagementProviderTitle(provider);
        },
      ),
    ).toEqual([
      "Esper",
      "Microsoft Intune",
      "Workspace ONE UEM",
      "SOTI MobiControl",
    ]);
    // The form's two questions, the fold and its button.
    for (const title of ['title: "Tenant"', 'title: "API Key"']) {
      expect(form).toContain(title);
    }
    expect(form).toContain("getAdvancedFormSection");
    expect(form).toContain('"Connect"');
    expect(esper()).toContain(
      "Go to **Products → Resources → Inventory**, then **Managed Devices**, click **Connect device manager**, and pick **Esper**. Enter the **Tenant**",
    );
  });

  it("names the attributes and the placeholders the import matches a device by, in the order it tries them", () => {
    const rows: Array<Array<string>> = tableWithHeader(
      englishSection(INVENTORY_OVERVIEW, "### One device, not two"),
      "Resource attribute",
    );

    expect(
      rows.map((row: Array<string>): Array<string> => {
        return [row[0] as string, row[1] as string];
      }),
    ).toEqual([
      [
        `\`${MANAGED_DEVICE_HOST_NAME_ATTRIBUTE}\``,
        `\`${ESPER_DEVICE_NAME_PLACEHOLDER}\``,
      ],
      [
        `\`${MANAGED_DEVICE_SERIAL_NUMBER_ATTRIBUTE}\``,
        `\`${ESPER_SERIAL_NUMBER_PLACEHOLDER}\``,
      ],
    ]);
    // The rules, as ManagedDeviceHostMatch numbers them.
    expect(Object.values(ManagedDeviceHostMatch)).toEqual([
      ManagedDeviceHostMatch.Name,
      ManagedDeviceHostMatch.SerialNumber,
      ManagedDeviceHostMatch.Created,
    ]);
    expect(
      englishSection(INVENTORY_OVERVIEW, "### One device, not two"),
    ).toContain(
      "OneUptime finds a device's item by its name in Esper, then by its serial number, and makes one only when none matches. The Android Agent sets both from its `device_name` and `device_serial` settings",
    );
  });

  it("says when a device is offline, and how long a removed one is kept", () => {
    const quiet: string = englishSection(
      INVENTORY_OVERVIEW,
      "### When a device goes quiet, or leaves Esper",
    );

    expect(quiet).toContain(
      `An Android device that has not checked in for ${MANAGED_DEVICE_ONLINE_WINDOW_MINUTES} minutes is ${bold(MANAGED_DEVICE_STATUS_LABELS[ManagedDeviceStatus.Offline])}`,
    );
    // #9837: an Apple device checks in hours apart, and is offline after a day.
    expect(MANAGED_DEVICE_SYNC_ONLINE_WINDOW_MINUTES).toBe(24 * 60);
    expect(
      getManagedDeviceOnlineWindowMinutes({
        provider: DeviceManagementProvider.Esper,
        platform: ManagedDevicePlatform.IPadOS,
      }),
    ).toBe(MANAGED_DEVICE_SYNC_ONLINE_WINDOW_MINUTES);
    expect(quiet).toContain(
      `an iPhone, iPad or Apple TV, which checks in when Apple's push service wakes it, often hours apart, is ${bold(MANAGED_DEVICE_STATUS_LABELS[ManagedDeviceStatus.Offline])} after a day.`,
    );
    expect(quiet).toContain(
      `A device removed from Esper is marked ${bold(MANAGED_DEVICE_STATUS_LABELS[ManagedDeviceStatus.Removed])}`,
    );
    expect(quiet).toContain(
      `${REMOVED_DEVICE_RETENTION_DAYS} days after it left, the device is deleted`,
    );
  });

  /*
   * #9835: the connection's row opens its recommended monitors, and Esper
   * Device Stopped Checking In alerts per device after an hour, from the
   * metric each read writes, checked every 5 minutes.
   */
  it("says how to get an alert when a device stops checking in, as the row, the template and the metric do", () => {
    const alerts: string = englishSection(
      INVENTORY_OVERVIEW,
      "### Get an alert when a device stops checking in",
    );
    const template: { name: string } | undefined =
      getManagedDeviceAlertTemplateById("esper-device-stopped-checking-in");
    const appleTemplate:
      | { name: string; thresholdInMinutes?: number | undefined }
      | undefined = getManagedDeviceAlertTemplateById(
      "esper-apple-device-stopped-checking-in",
    );
    const table: string = readRepoFile(CONNECTIONS_TABLE);

    expect(table).toContain('title: "Set up alerts"');
    expect(alerts).toContain(
      `On **Managed Devices**, click **Set up alerts** on the connection's row, and create ${bold(template!.name)} and ${bold(appleTemplate!.name)}.`,
    );
    expect(MANAGED_DEVICE_STOPPED_CHECKING_IN_MINUTES).toBe(60);
    expect(alerts).toContain(
      "each Android device that has not checked in with Esper for more than an hour",
    );
    expect(appleTemplate!.thresholdInMinutes).toBe(24 * 60);
    expect(alerts).toContain(
      "each Apple device that has not for more than a day",
    );
    expect(alerts).toContain(`\`${MANAGED_DEVICE_CHECK_IN_AGE_METRIC_NAME}\``);
    expect(MANAGED_DEVICE_ALERT_MONITORING_INTERVAL).toBe("*/5 * * * *");
    expect(alerts).toContain("latest reading every 5 minutes");
    expect(alerts).toContain(
      `A device that also runs the Android Agent is left to ${bold(getHostAlertTemplateById("host-stopped-reporting")!.name)}, so it never alerts twice`,
    );
  });
});

/*
 * #9837: a Microsoft Intune tenant, read through Microsoft Graph by an app
 * registration of its own with one application permission. The page says
 * what the connector asks for, and the words its form and its template use.
 */
describe("Inventory Overview: devices from Microsoft Intune (issue #9837)", () => {
  const INTUNE_SECTION: string = "## Import devices from Microsoft Intune";
  const INTUNE_FORM: string = `${DASHBOARD_APP}/Components/DeviceManagement/IntuneConnectionFormModal.tsx`;

  function intune(): string {
    return englishSection(INVENTORY_OVERVIEW, INTUNE_SECTION);
  }

  it("names the one permission the connector reads with, and where to grant it", () => {
    expect(INTUNE_READ_PERMISSION).toBe(
      "DeviceManagementManagedDevices.Read.All",
    );
    expect(intune()).toContain(
      "Under `API permissions`, click `Add a permission`, then `Microsoft Graph`, then `Application permissions`, and add `DeviceManagementManagedDevices.Read.All`. Then click `Grant admin consent`",
    );
    expect(intune()).toContain(
      "the `Application (client) ID` and the `Directory (tenant) ID`",
    );
    expect(intune()).toContain("copy its `Value`, not its `Secret ID`");
  });

  it("connects from the table's button and the Intune form, with the clouds it reads", () => {
    const form: string = readRepoFile(INTUNE_FORM);

    for (const title of [
      'title: "Tenant ID"',
      'title: "Application (Client) ID"',
      'title: "Client Secret"',
      'title: "Cloud"',
    ]) {
      expect(form).toContain(title);
    }
    expect(intune()).toContain(
      "Go to **Products → Resources → Inventory**, then **Managed Devices**, click **Connect device manager**, and pick **Microsoft Intune**. Enter the **Tenant ID**, the **Application (Client) ID** and the **Client Secret**.",
    );
    // Commercial, GCC, GCC High and DoD: no China.
    expect([...INTUNE_CLOUDS]).toEqual(["public", "gcc", "usgov", "dod"]);
    expect(intune()).toContain(
      "If the tenant is in a US government cloud, pick it as the **Cloud** under **More fields**.",
    );
  });

  it("reads on the default schedule, every device's apps on theirs, and nothing of a device's user", () => {
    expect(intune()).toContain(
      `the devices every ${DEFAULT_DEVICE_MANAGEMENT_READ_INTERVAL_IN_MINUTES} minutes, and each device's apps every ${MANAGED_DEVICE_APPS_READ_INTERVAL_IN_HOURS} hours.`,
    );
    expect(intune()).toContain("Nothing about a device's user is read.");
    expect(intune()).toContain(
      "which Microsoft Graph lists on its beta version only",
    );
  });

  it("says a device is offline after a day, as its status and its template read it", () => {
    const template:
      | { name: string; thresholdInMinutes?: number | undefined }
      | undefined = getManagedDeviceAlertTemplateById(
      "intune-device-stopped-checking-in",
    );

    expect(
      getManagedDeviceOnlineWindowMinutes({
        provider: DeviceManagementProvider.Intune,
        platform: ManagedDevicePlatform.Windows,
      }),
    ).toBe(24 * 60);
    expect(intune()).toContain(
      `a device that has not for a day is ${bold(MANAGED_DEVICE_STATUS_LABELS[ManagedDeviceStatus.Offline])}.`,
    );
    expect(template!.thresholdInMinutes).toBe(24 * 60);
    expect(intune()).toContain(
      `click **Set up alerts** on the connection's row and create ${bold(template!.name)}.`,
    );
  });

  it("says how two devices that share a name are told apart", () => {
    expect(intune()).toContain(
      "each is named by its serial number instead, and takes its name back once no other device has it.",
    );
  });
});

/*
 * #10086: a Workspace ONE UEM server, read through its REST API by an
 * OAuth client with a read-only role - or, on premises, an
 * administrator's account. The page says what the connector asks for, and
 * the words its form and its template use.
 */
describe("Inventory Overview: devices from Workspace ONE UEM (issue #10086)", () => {
  const SECTION: string = "## Import devices from Workspace ONE UEM";
  const FORM: string = `${DASHBOARD_APP}/Components/DeviceManagement/WorkspaceOneConnectionFormModal.tsx`;

  function workspaceOne(): string {
    return englishSection(INVENTORY_OVERVIEW, SECTION);
  }

  it("names the read-only role the connector reads with, and where the OAuth client is made", () => {
    expect(WORKSPACE_ONE_READ_PERMISSIONS).toBe(
      "API > REST: Devices and Apps, Read",
    );
    expect(workspaceOne()).toContain(
      "Under `API`, then `REST`, select `Read` for `Devices` and for `Apps`, and nothing else.",
    );
    expect(workspaceOne()).toContain(
      "Go to `Groups & Settings`, then `Configurations`, then `OAuth Client Management`, and click `Add`.",
    );
    expect(workspaceOne()).toContain(
      "Copy its `Client ID` and its `Client Secret`: Workspace ONE shows the secret once.",
    );
  });

  it("connects from the table's button and the Workspace ONE form, with both ways in", () => {
    const form: string = readRepoFile(FORM);

    for (const title of [
      'title: "REST API URL"',
      'title: "Sign in with"',
      'title: "OAuth client"',
      'title: "Administrator account"',
      'title: "Client ID"',
      'title: "Client Secret"',
      'title: "Region"',
      'title: "Username"',
      'title: "Password"',
      'title: "REST API Key"',
    ]) {
      expect(form).toContain(title);
    }
    expect([...WORKSPACE_ONE_AUTH_METHODS]).toEqual(["oauth", "basic"]);
    expect(workspaceOne()).toContain(
      "Go to **Products → Resources → Inventory**, then **Managed Devices**, click **Connect device manager**, and pick **Workspace ONE UEM**. Enter the **REST API URL**",
    );
    expect(readWorkspaceOneServer("https://as1234.awmdm.com/API")).toBe(
      "as1234.awmdm.com",
    );
    expect(workspaceOne()).toContain(
      "pick **Administrator account** under **Sign in with**",
    );
  });

  it("says where a server may be read from, as the connector's refusal does", () => {
    expect(PRIVATE_SERVER_HINT).toContain(
      "OneUptime Cloud reads servers on the public internet only.",
    );
    expect(workspaceOne()).toContain(
      "OneUptime Cloud reads servers on the public internet only, so a server on a private network is read by a self-hosted OneUptime.",
    );
  });

  it("reads on the default schedule, at most a few devices' apps a read, and nothing of a device's user", () => {
    expect(workspaceOne()).toContain(
      `the devices every ${DEFAULT_DEVICE_MANAGEMENT_READ_INTERVAL_IN_MINUTES} minutes, and each device's apps every ${MANAGED_DEVICE_APPS_READ_INTERVAL_IN_HOURS} hours.`,
    );
    expect(workspaceOne()).toContain(
      `a read reads the apps of at most ${WORKSPACE_ONE_MAX_APP_DEVICES_PER_READ} devices`,
    );
    expect(workspaceOne()).toContain("nothing about a device's user is read.");
  });

  it("says a device is offline after a day, as its status and its template read it", () => {
    const template:
      | { name: string; thresholdInMinutes?: number | undefined }
      | undefined = getManagedDeviceAlertTemplateById(
      "workspace-one-device-stopped-checking-in",
    );

    expect(
      getManagedDeviceOnlineWindowMinutes({
        provider: DeviceManagementProvider.WorkspaceOne,
        platform: ManagedDevicePlatform.IOS,
      }),
    ).toBe(MANAGED_DEVICE_SYNC_ONLINE_WINDOW_MINUTES);
    expect(workspaceOne()).toContain(
      `a device that has not for a day is ${bold(MANAGED_DEVICE_STATUS_LABELS[ManagedDeviceStatus.Offline])}.`,
    );
    expect(template!.thresholdInMinutes).toBe(24 * 60);
    expect(workspaceOne()).toContain(
      `click **Set up alerts** on the connection's row and create ${bold(template!.name)}.`,
    );
  });
});

/*
 * #10087: a SOTI MobiControl server, read through its REST API by an API
 * client and a read-only MobiControl user. The page says what the
 * connector asks for, and the words its form and its templates use.
 */
describe("Inventory Overview: devices from SOTI MobiControl (issue #10087)", () => {
  const SECTION: string = "## Import devices from SOTI MobiControl";
  const FORM: string = `${DASHBOARD_APP}/Components/DeviceManagement/SotiConnectionFormModal.tsx`;

  function soti(): string {
    return englishSection(INVENTORY_OVERVIEW, SECTION);
  }

  it("names the permissions the user reads with, and where the API client is made", () => {
    expect(SOTI_READ_PERMISSIONS).toBe(
      "Web Console Access and View Installed Applications, and View Groups on the device groups to read",
    );
    expect(soti()).toContain(
      "Allow `Web Console Access` and `View Installed Applications` in its general permissions and nothing else, and give it `View Groups` on the device groups OneUptime reads.",
    );
    expect(soti()).toContain(
      "go to `Global Settings`, then `Services`, then `API Client`, and add one.",
    );
    expect(soti()).toContain("`MCAdmin.exe APIClientAdd -n:OneUptime`");
  });

  it("connects from the table's button and the SOTI form", () => {
    const form: string = readRepoFile(FORM);

    for (const title of [
      'title: "Server"',
      'title: "Client ID"',
      'title: "Client Secret"',
      'title: "Username"',
      'title: "Password"',
    ]) {
      expect(form).toContain(title);
    }
    expect(soti()).toContain(
      "Go to **Products → Resources → Inventory**, then **Managed Devices**, click **Connect device manager**, and pick **SOTI MobiControl**. Enter the **Server**",
    );
    expect(
      readSotiServer("https://acme.mobicontrolcloud.com/MobiControl"),
    ).toBe("acme.mobicontrolcloud.com");
  });

  it("says when a device is offline: its agent's live connection, an Apple device's day, a disabled one", () => {
    expect(
      getManagedDeviceOnlineWindowMinutes({
        provider: DeviceManagementProvider.Soti,
        platform: ManagedDevicePlatform.Android,
      }),
    ).toBe(MANAGED_DEVICE_ONLINE_WINDOW_MINUTES);
    expect(soti()).toContain(
      `one whose agent has not been connected for ${MANAGED_DEVICE_ONLINE_WINDOW_MINUTES} minutes is ${bold(MANAGED_DEVICE_STATUS_LABELS[ManagedDeviceStatus.Offline])}.`,
    );
    expect(
      getManagedDeviceOnlineWindowMinutes({
        provider: DeviceManagementProvider.Soti,
        platform: ManagedDevicePlatform.IPadOS,
      }),
    ).toBe(MANAGED_DEVICE_SYNC_ONLINE_WINDOW_MINUTES);
    expect(soti()).toContain(
      `An iPhone, iPad or Mac checks in through Apple's push service, hours apart, and is ${bold(MANAGED_DEVICE_STATUS_LABELS[ManagedDeviceStatus.Offline])} after a day.`,
    );
    expect(soti()).toContain(
      `A device an administrator disabled is ${bold(MANAGED_DEVICE_STATUS_LABELS[ManagedDeviceStatus.Disabled])}`,
    );
  });

  it("says how to get an alert, as its two templates fire", () => {
    const agents:
      | { name: string; thresholdInMinutes?: number | undefined }
      | undefined = getManagedDeviceAlertTemplateById(
      "soti-device-stopped-checking-in",
    );
    const apple:
      | { name: string; thresholdInMinutes?: number | undefined }
      | undefined = getManagedDeviceAlertTemplateById(
      "soti-apple-device-stopped-checking-in",
    );

    expect(agents!.thresholdInMinutes).toBe(
      MANAGED_DEVICE_STOPPED_CHECKING_IN_MINUTES,
    );
    expect(apple!.thresholdInMinutes).toBe(24 * 60);
    expect(soti()).toContain(
      `create ${bold(agents!.name)} and ${bold(apple!.name)}.`,
    );
    expect(soti()).toContain(
      "whose agent has not been connected for more than an hour",
    );
    expect(soti()).toContain(
      "each Apple device that has not checked in for more than a day",
    );
    expect(soti()).toContain("Nothing about a device's user is read.");
  });
});

/*
 * #10097, #10098, #10099: an Android device's security patch and the ID its
 * device manager knows it by, as Inventory shows them and alerts on them.
 * The page says what the card, the columns and the templates do, in their
 * words: the Asset Details card reads its patch as the Security Patch Level
 * column does, the Device Manager ID column sits beside Agent Permissions,
 * and each device manager's connection is offered Security Patch Out of
 * Date, which leaves a device the Android agent reports to its host.
 */
describe("Inventory Overview: an Android device's patch and its device manager's ID (#10097, #10098, #10099)", () => {
  const SECURITY_PATCH_STATUS: string = `${DASHBOARD_APP}/Components/Inventory/SecurityPatchStatus.tsx`;
  const DEVICE_MANAGER_IDS: string = `${DASHBOARD_APP}/Components/Inventory/DeviceManagerIds.tsx`;
  const INVENTORY_TABLE: string = `${DASHBOARD_APP}/Components/Inventory/InventoryTable.tsx`;

  function patchTemplate(id: string): { name: string } {
    const template: { name: string } | undefined =
      getManagedDeviceAlertTemplateById(id);

    expect(template).toBeDefined();
    return template!;
  }

  it("says the Asset Details card tells an out-of-date patch, as the column does, and its age", () => {
    const assets: string = englishSection(
      INVENTORY_OVERVIEW,
      "### Asset details",
    );

    // The pill's words and the column's title, as the Dashboard writes them.
    expect(readRepoFile(SECURITY_PATCH_STATUS)).toContain(
      'translationKey("Out of Date")',
    );
    expect(readRepoFile(SECURITY_PATCH_STATUS)).toContain(
      '"{{count}} days old"',
    );
    expect(assets).toContain(
      "It says whether the patch is **Out of Date**, as the **Security Patch Level** column does, and how many days old it is.",
    );
  });

  it("says the Device Manager ID column sits beside the Agent Permissions one, with the ID Secure Remote ADB takes", () => {
    const assets: string = englishSection(
      INVENTORY_OVERVIEW,
      "### Asset details",
    );

    expect(readRepoFile(DEVICE_MANAGER_IDS)).toContain(
      'translationKey("Device Manager ID")',
    );
    expect(readRepoFile(INVENTORY_TABLE).replace(/\s+/g, " ")).toContain(
      "getInventoryAgentPermissionsColumn(), getInventoryDeviceManagerIdColumn(),",
    );
    expect(assets).toContain(
      "Beside them, the **Device Manager ID** column holds the ID a device's device manager knows it by, such as the Esper ID that `espercli secureadb connect --device` takes.",
    );
    expect(englishPage(INVENTORY_OVERVIEW)).toContain(
      "| Its Esper device ID | The **Device Manager ID** column of **All Items** |",
    );
  });

  it("says how to get an alert when an Esper device falls behind, as the template and the metric do", () => {
    const alerts: string = englishSection(
      INVENTORY_OVERVIEW,
      "### Get an alert when a device stops checking in",
    );

    expect(ANDROID_SECURITY_PATCH_MAX_AGE_DAYS).toBe(90);
    expect(alerts).toContain(
      `Create ${bold(patchTemplate("esper-security-patch-out-of-date").name)} too, and each Android device whose security patch level, as Esper reports it, is more than 90 days old opens an alert of its own, resolved once the device is updated.`,
    );
    expect(alerts).toContain(
      `\`${MANAGED_DEVICE_SECURITY_PATCH_AGE_METRIC_NAME}\``,
    );
    expect(alerts).toContain(
      `A device that runs the Android Agent is left to its host's ${bold(getHostAlertTemplateById("android-security-patch-out-of-date")!.name)}, so it never alerts twice.`,
    );
  });

  it.each([
    [
      "intune-security-patch-out-of-date",
      "## Import devices from Microsoft Intune",
    ],
    [
      "workspace-one-security-patch-out-of-date",
      "## Import devices from Workspace ONE UEM",
    ],
    [
      "soti-security-patch-out-of-date",
      "## Import devices from SOTI MobiControl",
    ],
  ])(
    "names %s where its service's alerts are set up",
    (id: string, heading: string) => {
      expect(englishSection(INVENTORY_OVERVIEW, heading)).toContain(
        `${bold(patchTemplate(id).name)} alerts on each Android device whose security patch level is more than 90 days old, as Esper's does.`,
      );
    },
  );
});

/*
 * #10006, #10007, #10008: a connection's own alert when it stops reading,
 * each device's battery and storage alerts, and a device's alerts on its
 * item. The page says what the templates do, in their words: the
 * connection's waits as long as its row does before it says Stale, the
 * device's alert at the Android Agent's own levels and leave a device the
 * agent reports to its host, and each service is offered the ones its
 * device list can feed.
 */
describe("Inventory Overview: a connection that stops reading, a device's battery and storage, and its alerts on its item (#10006, #10007, #10008)", () => {
  function template(id: string): ManagedDeviceAlertTemplate {
    const found: ManagedDeviceAlertTemplate | undefined =
      getManagedDeviceAlertTemplateById(id);

    expect(found).toBeDefined();
    return found!;
  }

  it("says the connection's alert waits as long as its row does before it says Stale, with the metric it reads", () => {
    const section: string = englishSection(
      INVENTORY_OVERVIEW,
      "### Get an alert when the connection stops reading",
    );
    const staleWord: string = getDeviceManagementHealthWords(
      DeviceManagementConnectionStatus.Stale,
    ).label;

    expect(staleWord).toBe("Stale");
    expect(section).toContain(
      `Create ${bold(template("esper-connection-stopped-reading").name)}, and the connection opens an alert of its own once no read of it has worked for as long as its row waits before its **Status** says ${bold(staleWord)}: three of its read intervals and ten minutes more, and never less than half an hour, so 55 minutes at the default 15.`,
    );
    // The rule the sentence states, read from the code at each interval.
    expect(DEFAULT_DEVICE_MANAGEMENT_READ_INTERVAL_IN_MINUTES).toBe(15);
    expect(getManagedDeviceConnectionStoppedReadingMinutes()).toBe(55);
    for (const interval of [5, 10, 15, 30, 60]) {
      expect(getManagedDeviceConnectionStoppedReadingMinutes(interval)).toBe(
        Math.max(30, interval * 3 + 10),
      );
      expect(getManagedDeviceConnectionStoppedReadingMinutes(interval)).toBe(
        getDeviceManagementStaleAfterMinutes(interval),
      );
    }
    expect(section).toContain(
      `\`${MANAGED_DEVICE_CONNECTION_READ_AGE_METRIC_NAME}\``,
    );
    expect(section).toContain(
      "Its first debugging step lists the connection's last readings, each with the error its read failed with",
    );
    /*
     * #10286: turning the connection off writes its last reading, 0 - a
     * connection that is off is never overdue - and resolves its alert;
     * deleting it turns off the monitors that read it alone.
     */
    expect(section).toContain(
      "Turning the connection off resolves the alert it had open, as nothing is overdue of a connection that is off, and its devices' alerts stay as they are until it reads again. Deleting the connection resolves what the monitors that read it alone had open, and turns their monitoring off.",
    );
    expect(
      getDeviceManagementConnectionReading({
        connectionId: "8a4e1c2d-3b5f-4a6c-9d7e-0f1a2b3c4d5e",
        connectionName: "Esper acme",
        provider: DeviceManagementProvider.Esper,
        readIntervalInMinutes: 15,
        outcome: DeviceManagementConnectionReadOutcome.Off,
        lastSuccessfulReadAt: new Date("2026-11-19T09:00:00Z"),
        asOf: new Date("2026-11-19T12:00:00Z"),
      }).ageInMinutes,
    ).toBe(0);
  });

  it("says a device's battery and storage alerts fire at the Android Agent's levels, and leave a device it reports to its host", () => {
    const alerts: string = englishSection(
      INVENTORY_OVERVIEW,
      "### Get an alert when a device stops checking in",
    );
    const lowBattery: ManagedDeviceAlertTemplate =
      template("esper-low-battery");
    const storage: ManagedDeviceAlertTemplate = template(
      "esper-storage-nearly-full",
    );

    expect(MANAGED_DEVICE_LOW_BATTERY_PERCENT).toBe(20);
    expect(MANAGED_DEVICE_STORAGE_NEARLY_FULL_PERCENT).toBe(90);
    expect(lowBattery.minBatteryPercent).toBe(20);
    expect(storage.maxStorageUsedPercent).toBe(90);
    // The Android Agent's own templates alert at the same levels.
    expect(getHostAlertTemplateById("android-low-battery")!.summary).toContain(
      "below 20%",
    );
    expect(
      getHostAlertTemplateById("android-storage-nearly-full")!.description,
    ).toContain("90%");

    expect(alerts).toContain(
      `Create ${bold(lowBattery.name)} and ${bold(storage.name)} too: each device whose battery, as Esper last read it, is below 20% opens an alert of its own, and so does each device whose storage is more than 90% full`,
    );
    expect(alerts).toContain(
      `\`${MANAGED_DEVICE_BATTERY_LEVEL_METRIC_NAME}\` and \`${MANAGED_DEVICE_STORAGE_USED_METRIC_NAME}\``,
    );
    expect(alerts).toContain(
      `A device that runs the Android Agent is left to its host's ${bold(getHostAlertTemplateById("android-low-battery")!.name)} and ${bold(getHostAlertTemplateById("android-storage-nearly-full")!.name)}, which alert at the same levels, so it never alerts twice.`,
    );
  });

  it("says a device's alerts are on its card and its item's Alerts and Incidents pages, as the side menu names them", () => {
    const alerts: string = englishSection(
      INVENTORY_OVERVIEW,
      "### Get an alert when a device stops checking in",
    );
    const menu: string = readRepoFile(ITEM_MENU);

    expect(menu).toContain('title: "Alerts"');
    expect(menu).toContain('title: "Incidents"');
    expect(alerts).toContain(
      "its **Esper** card lists the incidents and alerts open about it, each a link to its page, and the **Alerts** and **Incidents** pages of a device the Android Agent does not report list every one its connection's monitors raised about it.",
    );
  });

  /*
   * #10288: Workspace ONE's and SOTI's device lists say whether a device is
   * on its charger, and their Low Battery leaves such a device be; Esper's
   * and Intune's say no such thing, so theirs read the battery alone.
   */
  it.each([
    [
      "workspace-one-low-battery",
      "## Import devices from Workspace ONE UEM",
      "A device Workspace ONE says is on power, on its charger or its dock, is left out of **Workspace ONE Low Battery**, and an alert it had open resolves.",
    ],
    [
      "soti-low-battery",
      "## Import devices from SOTI MobiControl",
      "An Android device MobiControl says is charging is left out of **SOTI Low Battery**, and an alert it had open resolves.",
    ],
  ])(
    "says %s leaves a device on its charger be, as its template does",
    (id: string, heading: string, sentence: string) => {
      const lowBattery: ManagedDeviceAlertTemplate = template(id);

      expect(englishSection(INVENTORY_OVERVIEW, heading)).toContain(sentence);
      expect(sentence).toContain(bold(lowBattery.name));
      expect(lowBattery.description).toContain("is left be");
      expect(lowBattery.getEarlierMonitorSteps).toBeDefined();
    },
  );

  it("says nothing of a charger for Esper's and Intune's Low Battery, which read the battery alone", () => {
    for (const id of ["esper-low-battery", "intune-low-battery"]) {
      expect(template(id).description).not.toContain("is left be");
    }

    expect(
      englishSection(
        INVENTORY_OVERVIEW,
        "## Import devices from Microsoft Intune",
      ),
    ).not.toContain("charger");
  });

  it.each([
    [
      DeviceManagementProvider.Intune,
      "## Import devices from Microsoft Intune",
      "**Intune Low Battery**, **Intune Storage Nearly Full** and **Intune Connection Stopped Reading** alert as Esper's do. Intune knows the battery of an iPhone or an iPad alone, as of its last check-in, so **Intune Low Battery** alerts on those.",
    ],
    [
      DeviceManagementProvider.WorkspaceOne,
      "## Import devices from Workspace ONE UEM",
      "**Workspace ONE Low Battery**, **Workspace ONE Storage Nearly Full** and **Workspace ONE Connection Stopped Reading** alert as Esper's do.",
    ],
    [
      DeviceManagementProvider.Soti,
      "## Import devices from SOTI MobiControl",
      "**SOTI Low Battery**, **SOTI Storage Nearly Full** and **SOTI Connection Stopped Reading** alert as Esper's do.",
    ],
  ])(
    "names the %s connection's own, battery and storage alerts as its templates do",
    (provider: DeviceManagementProvider, heading: string, sentence: string) => {
      const offered: Array<string> = getManagedDeviceAlertTemplatesFor(
        provider,
      ).map((offeredTemplate: ManagedDeviceAlertTemplate): string => {
        return offeredTemplate.name;
      });
      const named: Array<string> = [
        ...sentence.matchAll(/\*\*([^*]+)\*\*/g),
      ].map((match: RegExpMatchArray): string => {
        return match[1] as string;
      });

      expect(englishSection(INVENTORY_OVERVIEW, heading)).toContain(sentence);
      // Every template the sentence names is one the connection is offered.
      for (const name of named) {
        expect({ provider, name, offered: offered.includes(name) }).toEqual({
          provider,
          name,
          offered: true,
        });
      }
      // And a battery alert is offered where the sentence names one.
      expect(
        offered.some((name: string): boolean => {
          return name.endsWith("Low Battery");
        }),
      ).toBe(sentence.includes("Low Battery**"));
    },
  );
});
