import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import User from "./User";
import Route from "../../Types/API/Route";
import AllowAccessIfSubscriptionIsUnpaid from "../../Types/Database/AccessControl/AllowAccessIfSubscriptionIsUnpaid";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import AllowUserQueryWithoutTenant from "../../Types/Database/AllowUserQueryWithoutTenant";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import CurrentUserCanAccessRecordBy from "../../Types/Database/CurrentUserCanAccessRecordBy";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

@EnableDocumentation({
  isMasterAdminApiDocs: true,
})
@AllowAccessIfSubscriptionIsUnpaid()
@TableAccessControl({
  create: [Permission.CurrentUser],
  read: [Permission.CurrentUser],
  delete: [Permission.CurrentUser],
  update: [Permission.CurrentUser],
})
@CrudApiEndpoint(new Route("/user-totp-auth"))
@TableMetadata({
  tableName: "UserTotpAuth",
  singularName: "TOTP Auth",
  pluralName: "TOTP Auth",
  icon: IconProp.ShieldCheck,
  tableDescription: "TOTP Authentication for users",
})
@AllowUserQueryWithoutTenant(true)
@CurrentUserCanAccessRecordBy("userId")
class UserTotpAuth extends BaseModel {
  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [Permission.CurrentUser],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "TOTP Auth Name",
    description: "Name of the TOTP authentication",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [],
    update: [],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    title: "TOTP Auth Secret",
    description: "Secret of the TOTP authentication",
  })
  public twoFactorSecret?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    title: "TOTP Auth OTP URL",
    description: "OTP URL of the TOTP authentication",
  })
  public twoFactorOtpUrl?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Is Verified",
    isDefaultValueColumn: true,
    description:
      "Is this TOTP authentication verified and validated (has user entered the token to verify it)",
    defaultValue: false,
  })
  public isVerified?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "User",
    description: "Relation to User who owns this TOTP authentication",
  })
  public user?: User = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [],
  })
  /*
   * Each sign-in with two-factor authentication reads the person's
   * authenticator apps by it, as do re-authentication and the clearing of
   * sign-in settings; deleting a user deletes theirs (ON DELETE CASCADE).
   * Without it each read went through the whole table (#12206).
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "User ID",
    description: "User ID who owns this TOTP authentication",
  })
  public userId?: ObjectID = undefined;
}

export default UserTotpAuth;
