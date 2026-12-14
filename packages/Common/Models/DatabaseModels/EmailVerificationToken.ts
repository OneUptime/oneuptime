import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import Email from "../../Types/Email";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";

@CrudApiEndpoint(new Route("/email-verification-token"))
@TableMetadata({
  tableName: "EmailVerificationToken",
  singularName: "Email Verification Token",
  pluralName: "Email Verification Tokens",
  icon: IconProp.Email,
  tableDescription: "Email verification token is stored here",
})
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
export default class EmailVerificationToken extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userId",
    required: true,
    type: TableColumnType.Entity,
    modelType: User,
  })
  public user?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  /*
   * Deleting a user deletes their tokens (ON DELETE CASCADE), and the
   * database finds them by this: without an index it read every token there
   * is, inside the delete (#12212).
   */
  @TableColumn({ required: true, type: TableColumnType.ObjectID })
  public userId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Email })
  public email?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    secret: true,
    required: true,
    unique: true,
    type: TableColumnType.ObjectID,
  })
  public token?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({ required: true, type: TableColumnType.Date })
  public expires?: Date = undefined;
}
