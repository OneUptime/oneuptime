import Reseller from "./Reseller";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

@TableAccessControl({
  create: [],
  read: [Permission.ProjectOwner],
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/reseller-plan"))
@TableMetadata({
  tableName: "Reseller Plan",
  singularName: "Reseller Plan",
  pluralName: "Reseller Plans",
  icon: IconProp.Billing,
  tableDescription:
    "List of Reseller Plans that reseller use to sell OneUptime.",
})
export default class ResellerPlan extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "resellerId",
    type: TableColumnType.Entity,
    // Lazy: Reseller imports User, which imports Project, which imports this model (see modelTypeThunk).
    modelTypeThunk: () => {
      return Reseller;
    },
    title: "Reseller",
    description: "Relation to Reseller Resource in which this object belongs",
    example: "c3d4e5f6-a7b8-9012-cdef-123456789012",
  })
  public reseller?: Reseller = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Reseller ID",
    description: "ID of your OneUptime Reseller in which this object belongs",
    example: "c3d4e5f6-a7b8-9012-cdef-123456789012",
  })
  public resellerId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Plan ID",
    description:
      "ID of the plan. This is shared by the Reseller and OneUptime.",
    example: "plan_enterprise_2024",
  })
  public planId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description: "Name of the Reseller Plan",
    example: "Enterprise Plan",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(PlanType),
    canReadOnRelationQuery: true,
    title: "Plan Type",
    description: "Name of the Base Plan that the project should created with.",
    example: "Growth",
  })
  public planType?: PlanType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Description",
    description: "Description of the Reseller Plan",
    example: "Comprehensive monitoring solution for large organizations",
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Monitor Limit",
    description: "Monitor Limit of the OneUptime Project.",
    example: 100,
  })
  public monitorLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Team Member Limit",
    description: "Team Member Limit of the OneUptime Project.",
    example: 25,
  })
  public teamMemberLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    // Lazy: User imports Project, which imports this model (see modelTypeThunk).
    modelTypeThunk: () => {
      return User;
    },
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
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
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Other Features",
    description:
      "Other Features of this Reseller Plan. This is shown on the dashboard. Its a comma separated list of features",
    example: "Advanced Analytics, Custom Integrations, Priority Support",
  })
  public otherFeatures?: string = undefined;
}
