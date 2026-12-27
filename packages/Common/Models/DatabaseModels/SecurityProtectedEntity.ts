import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableAuditLog from "../../Types/Database/EnableAuditLog";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import { SecurityEntityType } from "../../Types/SecurityCase/SecurityEntity";

/*
 * A user, host or address the project's containment never touches: a
 * break-glass account, a domain controller, the VPN gateway every attack on
 * the network names, the office's address. A playbook's containment step
 * reports one as protected instead of acting on it, an approver cannot pick
 * it, and the blocklist refuses to block it (SecurityProtectedEntity.ts in
 * Types has the matching rules: a value or a `*` pattern, whatever the case,
 * and an address or a range, matched as a range).
 *
 * The list is part of how playbooks act, so it is kept like a playbook: the
 * Admin tier and whoever may set up playbooks change it, and every Security
 * tier reads it - an approver sees why a target is not offered.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadSecurityPlaybook,
];

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.CreateSecurityPlaybook,
];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.EditSecurityPlaybook,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.DeleteSecurityPlaybook,
];

const editableColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: updatePermissions,
};

@EnableDocumentation()
@EnableAuditLog()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  delete: deletePermissions,
  update: updatePermissions,
})
@CrudApiEndpoint(new Route("/security-protected-entity"))
@TableMetadata({
  tableName: "SecurityProtectedEntity",
  singularName: "Protected Entity",
  pluralName: "Protected Entities",
  icon: IconProp.Lock,
  tableDescription:
    "Users, hosts, containers, IP addresses, domains and files that security playbooks never contain and the blocklist never blocks, such as break-glass accounts, domain controllers, VPN gateways, office addresses and your own domains.",
})
export default class SecurityProtectedEntity extends BaseModel {
  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this protected entity belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this protected entity belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: [
      SecurityEntityType.User,
      SecurityEntityType.Host,
      SecurityEntityType.Container,
      SecurityEntityType.IpAddress,
      SecurityEntityType.Domain,
      SecurityEntityType.FileHash,
    ],
    canReadOnRelationQuery: true,
    title: "Type",
    description:
      "User, Host, Container, IP Address, Domain or File Hash: what the value names.",
  })
  public entityType?: SecurityEntityType = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Value",
    description:
      "The user's sign-in name, the host's name or the container's, matched whatever the case. * stands for any run of characters: svc-* protects every service account. A container in Kubernetes is written as its namespace and its pod, such as kube-system/coredns-*, and kube-system/* protects every pod of the namespace. For an IP Address, an IPv4 or IPv6 address or a range such as 203.0.113.0/24, which protects every address inside it. For a Domain, a name such as status.example.com, or *.example.com to protect every name under it as well. For a File Hash, the file's MD5, SHA-1 or SHA-256 hash.",
  })
  public value?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Description",
    description: "Why it is protected, for whoever reads the list later.",
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description: "The person who protected it.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the person who protected it.",
  })
  public createdByUserId?: ObjectID = undefined;
}
