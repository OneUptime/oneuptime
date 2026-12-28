import IncomingCallPolicy from "./IncomingCallPolicy";
import Project from "./Project";
import ProjectCallSMSConfig from "./ProjectCallSMSConfig";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import Phone from "../../Types/Phone";

const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.ReadProjectIncomingCallPolicy,
];

@EnableDocumentation()
@CanAccessIfCanReadOn("incomingCallPolicy")
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: readPermissions,
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/incoming-call-policy-phone-number"))
@TableMetadata({
  tableName: "IncomingCallPolicyPhoneNumber",
  singularName: "Incoming Call Policy Phone Number",
  pluralName: "Incoming Call Policy Phone Numbers",
  icon: IconProp.Call,
  tableDescription:
    "Phone numbers that route incoming calls to an incoming call policy.",
})
export default class IncomingCallPolicyPhoneNumber extends BaseModel {
  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Project that owns this incoming call phone number.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project that owns this phone number.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    manyToOneRelationColumn: "incomingCallPolicyId",
    type: TableColumnType.Entity,
    modelType: IncomingCallPolicy,
    title: "Incoming Call Policy",
    description: "Incoming call policy that receives calls to this number.",
  })
  public incomingCallPolicy?: IncomingCallPolicy = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Incoming Call Policy ID",
    description: "ID of the policy that receives calls to this number.",
  })
  public incomingCallPolicyId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    manyToOneRelationColumn: "projectCallSMSConfigId",
    type: TableColumnType.Entity,
    modelType: ProjectCallSMSConfig,
    title: "Project Call/SMS Config",
    description: "Call provider configuration that owns this phone number.",
  })
  public projectCallSMSConfig?: ProjectCallSMSConfig = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project Call/SMS Config ID",
    description: "ID of the call provider configuration that owns this number.",
  })
  public projectCallSMSConfigId?: ObjectID = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    required: true,
    type: TableColumnType.Phone,
    canReadOnRelationQuery: true,
    title: "Phone Number",
    description: "Phone number that routes calls to the policy.",
  })
  public phoneNumber?: Phone = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Call Provider Phone Number ID",
    description: "The call provider identifier for this phone number.",
  })
  public callProviderPhoneNumberId?: string = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Country Code",
    description: "Country code associated with this phone number.",
  })
  public countryCode?: string = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Area Code",
    description: "Area code associated with this phone number.",
  })
  public areaCode?: string = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Purchased At",
    description: "When this phone number was attached to the policy.",
  })
  public phoneNumberPurchasedAt?: Date = undefined;
}
