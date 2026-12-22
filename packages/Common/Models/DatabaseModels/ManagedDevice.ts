import DeviceManagementConnection from "./DeviceManagementConnection";
import InventoryItem from "./InventoryItem";
import Project from "./Project";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import { ManagedDeviceHostMatch } from "../../Types/DeviceManagement/ManagedDeviceIdentity";
import { ManagedDevicePlatform } from "../../Types/DeviceManagement/ManagedDevicePlatform";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";

/*
 * Written by OneUptime only - each read of the device's connection - and
 * read by everyone who may read the project's Inventory, whose hosts these
 * devices are.
 */
const READ_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.TelemetryAdmin,
  Permission.TelemetryMember,
  Permission.TelemetryViewer,
  Permission.ReadTelemetryService,
];

/*
 * One device a device management service enrolls (an Android device in an
 * Esper tenant), as the last read of its connection found it: what it is,
 * its group, its Android version, build and security patch, when it last
 * checked in, and whether it is still in the service's device list.
 *
 * One row per device per connection, by the service's own ID for it. A
 * device that leaves the service's list is kept, marked removed (removedAt),
 * so it is never silently left behind; it goes for good 30 days later.
 *
 * Each device is ONE host in Inventory (inventoryItemId): the host telemetry
 * names by the device's Esper name, or found by its serial number, or made
 * for it (ManagedDeviceIdentity), so a device whose apps or Android agent
 * send telemetry is one row with what they send.
 */
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: READ_PERMISSIONS,
  update: [],
  delete: [],
})
@CrudApiEndpoint(new Route("/managed-device"))
@TableMetadata({
  tableName: "ManagedDevice",
  singularName: "Managed Device",
  pluralName: "Managed Devices",
  icon: IconProp.DevicePhoneMobile,
  tableDescription:
    "Devices a device management service such as Esper or Microsoft Intune enrolls, imported by a device management connection: each device's hardware, operating system, group and last check-in. Written by OneUptime; not user-editable.",
})
export default class ManagedDevice extends BaseModel {
  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this device belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this device belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    manyToOneRelationColumn: "connectionId",
    type: TableColumnType.Entity,
    modelType: DeviceManagementConnection,
    title: "Connection",
    description: "The device management connection that imports this device.",
  })
  public connection?: DeviceManagementConnection = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Connection ID",
    description:
      "ID of the device management connection that imports this device.",
  })
  public connectionId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Device ID",
    description:
      "The service's own ID for the device: Esper's device UUID, or Intune's managed device ID.",
    example: "811a2d27-13fd-4358-8dc3-aed049e73ce7",
  })
  public providerDeviceId?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Device Name",
    description:
      "The name the service gave the device (Esper's generated name, like ESP-ID-AAAAW, or its name in Intune): the device's host.name in Inventory, unless another device of the connection has it too.",
    example: "ESP-ID-AAAAW",
  })
  public deviceName?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Alias",
    description: "The name people gave the device in the service's console.",
    example: "Store 0412 Kiosk 2",
  })
  public alias?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Serial Number",
    description: "The device's serial number, when the service knows it.",
  })
  public serialNumber?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "IMEI",
    description: "The device's IMEI, when it has a cellular radio.",
  })
  public imei?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Manufacturer",
    description: "Who made the device.",
  })
  public manufacturer?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Brand",
    description: "The brand the device is sold under.",
  })
  public brand?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    // Named "Model" in the API, and as a machine's model on screen (MeaningKeys).
    title: "Model (hardware model)",
    description: "The device's model.",
  })
  public model?: string = undefined;

  /*
   * What the device runs (ManagedDevicePlatform): its operating system in
   * Inventory, and how long it may go without checking in before it is
   * offline. Empty on a row written before #9837, when every device was an
   * Esper Android device: read as Android.
   */
  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ManagedDevicePlatform),
    canReadOnRelationQuery: true,
    title: "Platform",
    description:
      "What the device runs: 'android', 'ios', 'ipados', 'tvos', 'macos', 'windows', 'linux' or 'other'. Empty is Android.",
    example: "ipados",
  })
  public platform?: ManagedDevicePlatform = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "OS Version",
    description:
      "The version of the operating system the device runs: Android's, iOS's or iPadOS's, Windows' or macOS's.",
    example: "13",
  })
  public osVersion?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Build Number",
    description: "The operating system build the device runs.",
    example: "TQ3A.230901.001",
  })
  public buildNumber?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Security Patch Level",
    description: "The date of the Android security patch the device has.",
    example: "2024-09-01",
  })
  public securityPatchLevel?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Agent Version",
    description: "The version of the service's agent on the device.",
  })
  public agentVersion?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Service State",
    description:
      "The device's state as the service reports it: Esper's state number (1 online, 20 disabled, 60 offline, 70 factory reset in progress, 30 to 200 provisioning steps). Empty for Intune, whose status is its last check-in.",
  })
  public providerState?: number = undefined;

  /*
   * Not indexed (#12359): every read moves it on each device that checked
   * in since the last one, and an update that changes a column an index
   * names cannot be HOT - it writes an entry into every index on the table
   * and leaves a dead one in each for vacuum. Nothing reads devices in its
   * order but a person sorting their project's list, which reads the
   * project's devices by ("projectId", "removedAt") and sorts them. The
   * table keeps half of each page free for these updates
   * (1809188823600-SetManagedDeviceFillfactor).
   */
  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Last Check-In",
    description:
      "When the device last checked in with the service. A device that has not checked in for 30 minutes is offline.",
  })
  public lastCheckInAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Group ID",
    description: "The service's ID of the group the device is in.",
  })
  public groupId?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Group",
    description: "The name of the group the device is in.",
  })
  public groupName?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Group Path",
    description:
      "Where the device's group sits among the service's groups, from the top.",
  })
  public groupPath?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    title: "Kiosk Mode",
    description: "Whether the device runs one app in kiosk mode.",
  })
  public isKioskMode?: boolean = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Battery Level",
    description: "The device's battery charge, in percent, at its last report.",
  })
  public batteryLevel?: number = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "IP Addresses",
    description: "The device's IP addresses at its last report.",
  })
  public ipAddresses?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "MAC Address",
    description: "The device's Wi-Fi MAC address, or its Ethernet one.",
  })
  public macAddress?: string = undefined;

  /*
   * The rest of what the service reports, read by the device's card:
   * memory and storage, its network, its second IMEI, its kernel and
   * bootloader, the app it runs in kiosk mode (ManagedDeviceDetails).
   */
  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Details",
    description:
      "The rest of what the service reports about the device: memory and storage, network, kernel and bootloader versions.",
  })
  public details?: JSONObject = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Provisioned At",
    description: "When the service enrolled the device.",
  })
  public provisionedAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Removed At",
    description:
      "When a read first found the device gone from the service's device list. Empty while it is enrolled.",
  })
  public removedAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Apps Read At",
    description: "When the device's installed apps were last read.",
  })
  public appsReadAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "App Count",
    description: "How many apps the device had when they were last read.",
  })
  public appCount?: number = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    manyToOneRelationColumn: "inventoryItemId",
    type: TableColumnType.Entity,
    modelType: InventoryItem,
    title: "Inventory Item",
    description: "The device's host in Inventory.",
  })
  public inventoryItem?: InventoryItem = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Inventory Item ID",
    description: "ID of the device's host in Inventory.",
  })
  public inventoryItemId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ManagedDeviceHostMatch),
    title: "Inventory Match",
    description:
      "How the device's host in Inventory was found: 'name' (the host telemetry names by the device's name in the service), 'serial-number' (the one host whose host.serial_number or host.name is the device's serial number) or 'created' (none was found, so OneUptime made one).",
  })
  public inventoryMatch?: ManagedDeviceHostMatch = undefined;

  /*
   * What the import last wrote to the device's host: its attributes and
   * display name. A value telemetry or a person changed since is left
   * alone (ManagedDeviceInventory), so the import never fights them.
   * Server only.
   */
  @ColumnAccessControl({ create: [], read: [], update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Inventory Attributes Written",
    description:
      "What OneUptime last wrote to the device's host in Inventory, so it never overwrites what telemetry or a person changed since.",
  })
  public inventoryAttributes?: JSONObject = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMISSIONS, update: [] })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Host Archived On Removal",
    description:
      "Whether OneUptime archived the device's host because the device left the service's device list. It is restored if the device comes back.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  public isInventoryItemArchivedOnRemoval?: boolean = undefined;
}
