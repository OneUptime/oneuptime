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
import EnterpriseLicenseActivityType from "../../Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "../../Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import EnterpriseLicenseReminderStage from "../../Types/EnterpriseLicense/EnterpriseLicenseReminderStage";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * WHAT AN ENTERPRISE LICENSE'S CUSTOMER WAS SENT, AND WHAT THEY DID (#13779).
 *
 * A row for each email the license server sent the people at the customer -
 * the license email, its renewal, each expiry reminder, the user limit
 * email, a link they asked for - with who it went to and whether the mail
 * service took it, and a row for each license key shown and offline token
 * issued on the license's page. OneUptime's master admins read it on the
 * license's page in the Admin Dashboard: whether the customer was told,
 * and when.
 *
 * It is also how each automatic email is sent once. Such an email is
 * claimed before it is sent, with a key naming it (dedupKey: the reminder's
 * stage and the expiry it is about, say), and a license holds each key
 * once: a job run twice, or on two workers at once, sends nothing twice.
 * An email a person sends again from the Admin Dashboard has no key.
 */
@TableAccessControl({
  create: [],
  read: [],
  update: [],
  delete: [],
})
@CrudApiEndpoint(new Route("/enterprise-license-activity"))
@TableMetadata({
  tableName: "EnterpriseLicenseActivity",
  singularName: "License Activity",
  pluralName: "License Activity",
  icon: IconProp.List,
  tableDescription:
    "The emails an enterprise license's customer was sent, and what they did on their license page.",
})
@Entity({
  name: "EnterpriseLicenseActivity",
})
@Index(["enterpriseLicenseId", "createdAt"])
// Each automatic email once per license (rows without a key never clash).
@Index(["enterpriseLicenseId", "dedupKey"], { unique: true })
export default class EnterpriseLicenseActivity extends BaseModel {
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
    description: "The license this happened to.",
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
    description: "ID of the license this happened to.",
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
    type: TableColumnType.ShortText,
    allowedValues: Object.values(EnterpriseLicenseActivityType),
    title: "Activity",
    description: "What happened: an email sent, a key shown, a token issued.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public activityType?: EnterpriseLicenseActivityType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(EnterpriseLicenseReminderStage),
    title: "Reminder",
    description: "For an expiry reminder: which one it was.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public reminderStage?: EnterpriseLicenseReminderStage = undefined;

  /*
   * The key the email was claimed with, so it is sent once (see above).
   * Empty for an email a person sent, and for what is not an email.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Sent Once Key",
    description:
      "Names an automatic email, so each is sent once for a license.",
    hideColumnInDocumentation: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public dedupKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Sent To",
    description: "The addresses the email was sent to.",
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public recipients?: Array<string> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(EnterpriseLicenseEmailDelivery),
    title: "Delivery",
    description:
      "Whether the mail service took the email for every person, some of them, or none.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public deliveryStatus?: EnterpriseLicenseEmailDelivery = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "License Expiry",
    description: "The license's expiry date when this happened.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public licenseExpiresAt?: Date = undefined;

  /*
   * Who at the customer did it, on the license page: the contact whose link
   * opened it. Empty for what the license server or a OneUptime admin did.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Email,
    title: "By",
    description:
      "The person at the customer who did it on the license page, when it was them.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Email,
    length: ColumnLength.Email,
    transformer: Email.getDatabaseTransformer(),
  })
  public actorEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Instance ID",
    description: "For an offline license token: the installation it is for.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public instanceId?: string = undefined;
}
