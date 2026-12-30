import IoTFleet from "./IoTFleet";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * IoT device registry + per-device MQTT credential.
 *
 * Registering a device does two things:
 *
 *   1. Issues a PER-DEVICE credential (secretKey) the device presents
 *      on MQTT CONNECT (username = this row's id, password = the
 *      secret). Device-authenticated clients can only publish to
 *      their own oneuptime/<fleet>/<device>/... topics, and a single
 *      compromised device can be revoked (isEnabled=false) without
 *      rotating the project-wide ingestion key.
 *
 *   2. Marks the device as EXPECTED: registered devices survive the
 *      stale-inventory cleanup (flipped to Down instead of deleted),
 *      and IoT Device monitors inject an absent series for registered
 *      devices that stop reporting — silent deaths alert per device.
 *
 * This is distinct from IoTDevice, the ingest-written inventory
 * snapshot: credentials are user-managed rows keyed on the same
 * (fleet, externalId) identity the device stamps on its datapoints.
 */
@EnableDocumentation()
@OwnedThrough("iotFleetId", IoTFleet)
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/iot-device-credential"))
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.CreateIoTDeviceCredential,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ReadIoTDeviceCredential,
    Permission.ReadIoTFleet,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.DeleteIoTDeviceCredential,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.EditIoTDeviceCredential,
  ],
})
@TableMetadata({
  tableName: "IoTDeviceCredential",
  singularName: "IoT Device Credential",
  pluralName: "IoT Device Credentials",
  icon: IconProp.Lock,
  tableDescription:
    "Registered IoT devices and their per-device MQTT credentials. Registered devices get individual authentication, topic isolation, revocation, and silent-death offline detection.",
})
export default class IoTDeviceCredential extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateIoTDeviceCredential,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateIoTDeviceCredential,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateIoTDeviceCredential,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "iotFleetId",
    type: TableColumnType.Entity,
    modelType: IoTFleet,
    title: "IoT Fleet",
    description: "Fleet this device belongs to.",
  })
  public iotFleet?: IoTFleet = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateIoTDeviceCredential,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "IoT Fleet ID",
    description: "ID of the IoT Fleet this device belongs to.",
  })
  public iotFleetId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateIoTDeviceCredential,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Device ID",
    description:
      "The device id — must match the device.id label the device stamps on its datapoints. It is also the <device> segment of the device's MQTT topics, so a device that reports directly over MQTT cannot use an id containing '/', '+', or '#' (such devices can still report through a gateway).",
    canReadOnRelationQuery: true,
    example: "sensor-001",
  })
  public externalId?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateIoTDeviceCredential,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditIoTDeviceCredential,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Name",
    description: "Any friendly name of this device",
    canReadOnRelationQuery: true,
    example: "Boiler room temperature sensor",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateIoTDeviceCredential,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditIoTDeviceCredential,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    defaultValue: true,
    title: "Enabled",
    description:
      "Disabled credentials are rejected at MQTT CONNECT and stop the device's silent-death offline detection.",
  })
  public isEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    title: "Last Connected At",
    description: "When this credential last authenticated an MQTT connection.",
  })
  public lastConnectedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateIoTDeviceCredential,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateIoTDeviceCredential,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
      Permission.ReadIoTFleet,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadIoTDeviceCredential,
    ],
    update: [],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    presentedKey: true,
    type: TableColumnType.ObjectID,
    isDefaultValueColumn: false,
    computed: true,
    title: "Device Secret",
    description:
      "Secret this device presents as the MQTT password (with this credential's ID as the username).",
    example: "c3d4e5f6-a7b8-9012-cdef-123456789012",
  })
  public secretKey?: ObjectID = undefined;
}
