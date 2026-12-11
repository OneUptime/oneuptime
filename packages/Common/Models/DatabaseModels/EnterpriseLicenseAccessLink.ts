import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import EnterpriseLicense from "./EnterpriseLicense";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import Email from "../../Types/Email";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * A LINK TO AN ENTERPRISE LICENSE'S PAGE, EMAILED TO ONE PERSON (#13779).
 *
 * The people at a customer open their license's page - its key, how to
 * apply it, its installations - with a link emailed to them, one link per
 * person per email: the license email, the renewal, a reminder, or one they
 * asked for on the page. Whoever has the link can see the key, so it is
 * kept like a password reset's: the link's token is mailed and never
 * stored, only its SHA-256 hash, and the link stops working when it
 * expires, when OneUptime revokes it, or when its address is no longer
 * one of the license's contacts (Utils/EnterpriseLicense/
 * EnterpriseLicenseContacts). No client reads these rows (the access
 * control is empty, and no CRUD route serves them): the license server
 * makes, opens and revokes them, and OneUptime's master admins revoke a
 * license's links from its page in the Admin Dashboard (Revoke Page Links).
 */
@TableAccessControl({
  create: [],
  read: [],
  update: [],
  delete: [],
})
@CrudApiEndpoint(new Route("/enterprise-license-access-link"))
@TableMetadata({
  tableName: "EnterpriseLicenseAccessLink",
  singularName: "License Page Link",
  pluralName: "License Page Links",
  icon: IconProp.Link,
  tableDescription:
    "Links to an enterprise license's page, each emailed to one person at the customer.",
})
@Entity({
  name: "EnterpriseLicenseAccessLink",
})
@Index(["enterpriseLicenseId", "createdAt"])
export default class EnterpriseLicenseAccessLink extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "enterpriseLicenseId",
    type: TableColumnType.Entity,
    modelType: EnterpriseLicense,
    title: "Enterprise License",
    description: "The license whose page this link opens.",
  })
  @ManyToOne(
    () => {
      return EnterpriseLicense;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "enterpriseLicenseId" })
  public enterpriseLicense?: EnterpriseLicense = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Enterprise License ID",
    description: "ID of the license whose page this link opens.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public enterpriseLicenseId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Email,
    title: "Email",
    description: "The person the link was emailed to.",
  })
  @Column({
    nullable: false,
    type: ColumnType.Email,
    length: ColumnLength.Email,
    transformer: Email.getDatabaseTransformer(),
  })
  public email?: Email = undefined;

  /*
   * The SHA-256 hash of the link's token, as hex. The token itself is only
   * ever mailed.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    secret: true,
    required: true,
    unique: true,
    type: TableColumnType.ShortText,
    title: "Token Hash",
    description:
      "The SHA-256 hash of the link's token. The token is never stored.",
    hideColumnInDocumentation: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    unique: true,
  })
  public tokenHash?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Expires At",
    description: "When the link stops working.",
  })
  @Column({
    nullable: false,
    type: ColumnType.Date,
  })
  public expiresAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Revoked At",
    description:
      "When OneUptime revoked the link. A revoked link no longer works.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public revokedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Last Opened At",
    description: "When the license page was last opened with this link.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public lastUsedAt?: Date = undefined;
}
