import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import AllowAccessIfSubscriptionIsUnpaid from "../../Types/Database/AccessControl/AllowAccessIfSubscriptionIsUnpaid";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

@AllowAccessIfSubscriptionIsUnpaid()
@TenantColumn("projectId")
/*
 * `Permission.ProjectUser` on read, and on the projectId column, is what lets
 * the dashboard shell count this project's payment methods at boot - it decides
 * whether to warn that billing is unconfigured, and a refusal there replaces the
 * whole app with an error page. A count needs the table and the column it
 * filters on, and nothing else, so ProjectUser reaches neither the card details
 * nor who added them; those stay with the billing roles.
 */
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ManageProjectBilling,
    Permission.CreateBillingPaymentMethod,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectUser,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.BillingAdmin,
    Permission.BillingMember,
    Permission.BillingViewer,
    Permission.ReadBillingPaymentMethod,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ManageProjectBilling,
    Permission.DeleteBillingPaymentMethod,
  ],
  update: [],
})
@CrudApiEndpoint(new Route("/billing-payment-methods"))
@TableMetadata({
  tableName: "BillingPaymentMethod",
  singularName: "Payment Method",
  pluralName: "Payment Methods",
  icon: IconProp.Billing,
  tableDescription:
    "Manage billing payment methods like visa and master card for your project",
})
export default class BillingPaymentMethod extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.CreateBillingPaymentMethod,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.ReadBillingPaymentMethod,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.CreateBillingPaymentMethod,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectUser,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.ReadBillingPaymentMethod,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.CreateBillingPaymentMethod,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.ReadBillingPaymentMethod,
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
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.CreateBillingPaymentMethod,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.ReadBillingPaymentMethod,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.CreateBillingPaymentMethod,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.ReadBillingPaymentMethod,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.ShortText })
  public paymentMethodType?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.ReadBillingPaymentMethod,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.ShortText })
  public paymentProviderPaymentMethodId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.ReadBillingPaymentMethod,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.ShortText })
  public paymentProviderCustomerId?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.CreateBillingPaymentMethod,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.ReadBillingPaymentMethod,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.ShortText })
  public last4Digits?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.CreateBillingPaymentMethod,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      Permission.ReadBillingPaymentMethod,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Boolean })
  public isDefault?: boolean = undefined;
}
