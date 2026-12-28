import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import URL from "../../Types/API/URL";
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

export enum InvoiceStatus {
  Paid = "paid",
  Draft = "draft",
  Void = "void",
  Uncollectible = "uncollectible",
  Deleted = "deleted",
  Open = "open",
  Undefined = "",
}

@AllowAccessIfSubscriptionIsUnpaid()
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ReadInvoices,
    Permission.ManageProjectBilling,
    Permission.BillingAdmin,
    Permission.BillingMember,
    Permission.BillingViewer,
  ],
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/billing-invoices"))
@TableMetadata({
  tableName: "BillingInvoice",
  singularName: "Invoice",
  pluralName: "Invoices",
  icon: IconProp.Invoice,
  tableDescription: "Manage invoices for your project",
})
export default class BillingInvoice extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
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
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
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
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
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
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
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
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    example: 9999,
  })
  public amount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    example: "USD",
  })
  public currencyCode?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongURL,
    example: "https://invoices.oneuptime.com/download/inv_1234567890",
  })
  public downloadableLink?: URL = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(InvoiceStatus),
    example: "paid",
  })
  public status?: InvoiceStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    example: "cus_1234567890abcdef",
  })
  public paymentProviderCustomerId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    example: "sub_1234567890abcdef",
  })
  public paymentProviderSubscriptionId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    example: "in_1234567890abcdef",
  })
  public paymentProviderInvoiceId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    example: "2024-01-15T00:00:00.000Z",
  })
  public invoiceDate?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadInvoices,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    example: "INV-2024-0001",
  })
  public invoiceNumber?: string = undefined;
}
