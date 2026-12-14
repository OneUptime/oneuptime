import DataStore from "./DataStore";
import Project from "./Project";
import Service from "./Service";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import EnableMCP from "../../Types/Database/EnableMCP";
import DataSensitivity from "../../Types/DataSecurity/DataSensitivity";

/*
 * One edge of where data goes: a store read or written by a service (from
 * the service map), a service sending data to an external host or an AI
 * provider, or a store holding copies of another store's values (from
 * fingerprints).
 *
 * Computed by OneUptime from traces and scans; nobody writes a row. The Data
 * Flows page draws them, and a flow of Restricted data to an AI provider or
 * another region becomes an issue once a scan confirms the data reached it.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadDataSecurityFlow,
];

const createPermissions: Array<Permission> = [];

const updatePermissions: Array<Permission> = [];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.DeleteDataSecurityFlow,
];

// Columns OneUptime writes; people read them.
const serverWrittenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

const createOnlyColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: [],
};

@EnableDocumentation()
@EnableMCP()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/data-security-flow"))
@TableMetadata({
  tableName: "DataSecurityFlow",
  singularName: "Data Flow",
  pluralName: "Data Flows",
  // The Data Flows menu entry's icon, so its empty lists look like it.
  icon: IconProp.Share,
  tableDescription:
    "Where sensitive data goes: the services that read each store, where those services send data, and copies of a store's data found in another store.",
})
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  update: updatePermissions,
  delete: deletePermissions,
})
export default class DataSecurityFlow extends BaseModel {
  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this data flow belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this data flow belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Flow Key",
    description:
      "The flow's kind, source and destination, which identify it within the project.",
  })
  public flowKey?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Kind",
    description:
      "What the flow is: Read, Write, AI Provider, External Host or Copy.",
  })
  public kind?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "sourceDataStoreId",
    type: TableColumnType.Entity,
    modelType: DataStore,
    title: "Source Store",
    description: "Relation to the store the data comes from.",
  })
  public sourceDataStore?: DataStore = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Source Store ID",
    description: "The store the data comes from.",
  })
  public sourceDataStoreId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "serviceId",
    type: TableColumnType.Entity,
    modelType: Service,
    title: "Service",
    description: "Relation to the service the data passes through.",
  })
  public service?: Service = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Service ID",
    description: "The service the data passes through.",
  })
  public serviceId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "destinationDataStoreId",
    type: TableColumnType.Entity,
    modelType: DataStore,
    title: "Destination Store",
    description: "Relation to the store the data reaches.",
  })
  public destinationDataStore?: DataStore = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Destination Store ID",
    description: "The store the data reaches, for a write or a copy.",
  })
  public destinationDataStoreId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Destination",
    description:
      "Where the data goes, when it is not a store: a host or an AI provider.",
  })
  public destination?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    computed: true,
    title: "Data Types",
    description: "The sensitive data types that can travel along the flow.",
  })
  public dataTypeIds?: Array<string> = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataSensitivity),
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Sensitivity",
    description: "The sensitivity of the data that can travel along it.",
    defaultValue: "Public",
    isDefaultValueColumn: true,
  })
  public sensitivity?: DataSensitivity = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Confirmed",
    description:
      "A scan found the data at the destination, not only the path to it.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  public isConfirmed?: boolean = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Overlap Percent",
    description:
      "For a copy: how much of the source's values were found in the destination, from 0 to 100.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  public overlapPercent?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Calls",
    description:
      "How many calls the service map counted along the flow in its last window.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  public callCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "First Seen At",
    description: "When the flow was first seen.",
  })
  public firstSeenAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Last Seen At",
    description: "When the flow was last seen.",
  })
  public lastSeenAt?: Date = undefined;
}
