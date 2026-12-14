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
@CrudApiEndpoint(new Route("/user-webauthn"))
@TableMetadata({
  tableName: "UserWebAuthn",
  singularName: "WebAuthn Credential",
  pluralName: "WebAuthn Credentials",
  icon: IconProp.ShieldCheck,
  tableDescription: "WebAuthn credentials for users (security keys)",
})
@AllowUserQueryWithoutTenant(true)
@CurrentUserCanAccessRecordBy("userId")
class UserWebAuthn extends BaseModel {
  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [Permission.CurrentUser],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Credential Name",
    description: "Name of the WebAuthn credential",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    title: "Credential ID",
    description: "Unique identifier for the WebAuthn credential",
  })
  public credentialId?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    title: "Public Key",
    description: "Public key of the WebAuthn credential",
  })
  public publicKey?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    title: "Counter",
    description: "Counter for the WebAuthn credential",
  })
  public counter?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    title: "Transports",
    description: "Transports supported by the WebAuthn credential",
  })
  public transports?: string = undefined;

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
    description: "Is this WebAuthn credential verified and validated",
    defaultValue: false,
  })
  public isVerified?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    title: "Registered as a Passkey",
    description:
      "Whether this credential was registered for passwordless sign-in. Older credentials have no recorded purpose.",
  })
  public isPasskey?: boolean = undefined;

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
    description: "Relation to User who owns this WebAuthn credential",
  })
  public user?: User = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [],
  })
  /*
   * Each sign-in with two-factor authentication reads the person's security
   * keys by it, as do re-authentication and the clearing of sign-in
   * settings; deleting a user deletes theirs (ON DELETE CASCADE). Without it
   * each read went through the whole table (#12206).
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "User ID",
    description: "User ID who owns this WebAuthn credential",
  })
  public userId?: ObjectID = undefined;
}

export default UserWebAuthn;
