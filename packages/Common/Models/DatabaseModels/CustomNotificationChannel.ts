import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableEditionAccessControl from "../../Types/Database/AccessControl/TableEditionAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import {
  CustomChannelTransport,
  DEFAULT_CUSTOM_CHANNEL_TRANSPORT,
  DEFAULT_MQTT_QOS,
} from "../../Types/CustomNotificationChannel/CustomChannelTransport";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import { Column, Entity, JoinColumn, ManyToOne } from "typeorm";

/*
 * A CUSTOM CHANNEL: A WAY TO REACH PEOPLE THAT THE INSTALLATION'S ADMIN ADDS.
 *
 * Email, SMS, a call or a push each reach a person at an address of their own,
 * which they add and verify. A custom channel reaches everybody through one
 * service the admin runs - their company's own app, a pager system, a gateway
 * that scrubs what leaves the network - and OneUptime tells that service who
 * the page is for (their id, name and email) and what it is about. So people
 * set nothing up: the channel is there for everyone, their on-call rules point
 * at it like at any other method, and each page is POSTed to the channel's URL,
 * signed with its secret, with links its service calls back to acknowledge,
 * escalate or resolve (CustomNotificationChannelPayload).
 *
 * It belongs to the installation, not to a project, and only a master admin
 * reads or writes it: every list below is empty. The URL and the secret are
 * the admin's own - whoever holds the secret can sign requests as OneUptime -
 * so they never reach a project member, not through this table and not
 * through a rule that points at a channel (UserNotificationRule's relation is
 * read by nobody). Members see a channel's id and name alone, from
 * CustomNotificationChannelAPI's list of the channels that are on.
 *
 * An Enterprise feature (EnterpriseFeature.CustomNotificationChannels):
 * adding or changing a channel needs it (EditionPermissions), and nothing is
 * sent to one while it is not active. The table stays in core, as every
 * enterprise table does, so switching editions needs no migration; deleting
 * a channel needs no license.
 */
@TableEditionAccessControl({
  requiresEnterprise: true,
})
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/custom-notification-channel"))
@Entity({
  name: "CustomNotificationChannel",
})
@TableMetadata({
  tableName: "CustomNotificationChannel",
  singularName: "Custom Channel",
  pluralName: "Custom Channels",
  icon: IconProp.Webhook,
  tableDescription:
    "Ways to reach people that the server's admin adds: each page goes to the channel's URL as a signed JSON request.",
})
class CustomNotificationChannel extends BaseModel {
  // What people see in their notification methods and on-call rules.
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "Name",
    required: true,
    unique: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    description:
      "What people see in their notification methods and on-call rules, for example CorpoApp.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    unique: false,
    nullable: false,
  })
  public name?: string = undefined;

  /*
   * How OneUptime delivers pages to this channel (#13419): HTTP webhook
   * ("http", default for full backwards compatibility) or native MQTT broker
   * ("mqtt").
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "Transport",
    required: false,
    unique: false,
    isDefaultValueColumn: true,
    defaultValue: DEFAULT_CUSTOM_CHANNEL_TRANSPORT,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(CustomChannelTransport),
    canReadOnRelationQuery: false,
    description:
      "How OneUptime delivers pages to this channel: HTTP webhook or MQTT broker.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    unique: false,
    nullable: false,
    default: DEFAULT_CUSTOM_CHANNEL_TRANSPORT,
  })
  public transport?: CustomChannelTransport = undefined;

  /*
   * Where every page is POSTed when transport is "http". The admin's own
   * service, which may well be on the installation's private network, so
   * CustomNotificationChannelService checks it allowing private targets, as it
   * does a person's own webhook. Nullable so MQTT channels do not require a
   * webhook URL.
   *
   * An address can carry its service's credential, so it is kept encrypted
   * at rest (`encrypted: true`), as the signing secret below is:
   * DatabaseService encrypts both on every write and decrypts them on every
   * read, the sender's and the Admin Dashboard's included. The
   * EncryptWebhookAddresses data migration encrypts the values stored
   * before. Text, as a ciphertext is longer than its value.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "Webhook URL",
    required: false,
    unique: false,
    encrypted: true,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    description:
      "Where OneUptime sends each page for HTTP channels, as a JSON POST request signed with the signing secret. Kept encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    unique: false,
    nullable: true,
  })
  public webhookUrl?: string = undefined;

  /*
   * MQTT broker address when transport is "mqtt" (mqtt://, mqtts://, ws://, or
   * wss://). Kept encrypted at rest just like webhookUrl, since an address may
   * identify internal infrastructure or carry userinfo.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "MQTT Broker URL",
    required: false,
    unique: false,
    encrypted: true,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    description:
      "MQTT broker URL (mqtt://, mqtts://, ws://, or wss://) for MQTT channels. Kept encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    unique: false,
    nullable: true,
  })
  public mqttBrokerUrl?: string = undefined;

  /*
   * MQTT topic template supporting safe interpolated tokens such as
   * {{user.email}}, {{user.id}}, {{project.id}}, {{event}}, {{recordType}}, and
   * {{channel.id}}.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "MQTT Topic Template",
    required: false,
    unique: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: false,
    description:
      "Topic template where each MQTT page is published, for example oneuptime/pages/{{user.email}}.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    unique: false,
    nullable: true,
  })
  public mqttTopicTemplate?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "MQTT QoS",
    required: false,
    unique: false,
    isDefaultValueColumn: true,
    defaultValue: DEFAULT_MQTT_QOS,
    type: TableColumnType.Number,
    canReadOnRelationQuery: false,
    description: "MQTT Quality of Service level (0, 1, or 2). Defaults to 1.",
  })
  @Column({
    type: ColumnType.Number,
    unique: false,
    nullable: true,
    default: DEFAULT_MQTT_QOS,
  })
  public mqttQos?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "MQTT Retain",
    required: false,
    unique: false,
    isDefaultValueColumn: true,
    defaultValue: false,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: false,
    description:
      "Whether published MQTT messages set the Retain flag. Defaults to false.",
  })
  @Column({
    type: ColumnType.Boolean,
    default: false,
    nullable: false,
  })
  public mqttRetain?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "MQTT Client ID Prefix",
    required: false,
    unique: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: false,
    description:
      "Optional prefix for generated MQTT client identifiers. Defaults to oneuptime.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    unique: false,
    nullable: true,
  })
  public mqttClientIdPrefix?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "MQTT Username",
    required: false,
    unique: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: false,
    description: "Optional username for authenticating to the MQTT broker.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    unique: false,
    nullable: true,
  })
  public mqttUsername?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    title: "MQTT Password",
    required: false,
    unique: false,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    description:
      "Optional password for authenticating to the MQTT broker. Kept encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    unique: false,
    nullable: true,
  })
  public mqttPassword?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    title: "MQTT Client Certificate (PEM)",
    required: false,
    unique: false,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    description:
      "Optional PEM-encoded client certificate for mutual TLS (mTLS) with the MQTT broker. Kept encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    unique: false,
    nullable: true,
  })
  public mqttClientCertPem?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    title: "MQTT Client Private Key (PEM)",
    required: false,
    unique: false,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    description:
      "Optional PEM-encoded private key matching the mTLS client certificate. Kept encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    unique: false,
    nullable: true,
  })
  public mqttClientKeyPem?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    title: "MQTT CA Certificate (PEM)",
    required: false,
    unique: false,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    description:
      "Optional PEM-encoded CA certificate to trust for this MQTT broker in addition to the cluster trusted CA bundle. Kept encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    unique: false,
    nullable: true,
  })
  public mqttCaCertPem?: string = undefined;

  /*
   * The HMAC key every request is signed with (X-OneUptime-Signature). The
   * service checks it to know a page came from OneUptime; whoever reads it can
   * forge one. Generated when the admin leaves it empty. Kept encrypted at
   * rest, as the URL above is.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    title: "Signing Secret",
    required: true,
    unique: false,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    description:
      "Every request carries an HMAC-SHA256 signature of its body made with this secret, in the X-OneUptime-Signature header (sha256=<hex>). Kept encrypted at rest.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    unique: false,
    nullable: false,
  })
  public secret?: string = undefined;

  /*
   * Off stops every page to the channel without deleting it: the rules that
   * point at it stay, each page they make is recorded as not sent, and turning
   * it back on sends again. Deleting the channel deletes those rules.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "On",
    description:
      "Whether OneUptime sends pages to this channel. Turn it off to stop sending without removing it from anyone's on-call rules.",
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    defaultValue: true,
  })
  @Column({
    type: ColumnType.Boolean,
    default: true,
  })
  public isEnabled?: boolean = undefined;

  /*
   * Whether everyone is paged through the channel without adding it
   * themselves: OneUptime adds it to every member's on-call rules in every
   * project, now and whenever somebody joins, and pages through it a
   * responder who has no rule for what fired (the fallback). Off, it is one
   * more method people may pick in their rules.
   *
   * Turning it off later stops adding it; the rules it added stay, since
   * people may have changed them since.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "Page Everyone",
    description:
      "Whether OneUptime adds this channel to everyone's on-call rules, including people who join later.",
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    defaultValue: true,
  })
  @Column({
    type: ColumnType.Boolean,
    default: true,
  })
  public pageEveryoneByDefault?: boolean = undefined;

  /*
   * HOW ITS PAGES GO (#12943) (Types/CustomNotificationChannel/
   * CustomChannelHealth): when one last got through, since when they have
   * been failing, and why - the HTTP status its service answered, or how it
   * did not answer - with the attempts the last failed page took. Written
   * by the sender as it sends, at most once an hour while nothing changes,
   * and started again when the channel's URL or secret are saved.
   *
   * In OneUptime's words only, never the service's answer or the error a
   * request threw, which can carry the URL; and read by master admins
   * alone, as the URL is.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    canReadOnRelationQuery: false,
    title: "Delivery Health",
    description:
      "How the pages sent through this channel went: when one last got through, since when they have been failing, and the HTTP status or why the service did not answer. Written by OneUptime, and started again when the channel's URL or signing secret are saved.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public deliveryHealth?: JSONObject = undefined;

  /*
   * When OneUptime finished adding the channel to the rules of everybody who
   * was a member then; null while that is still to do. The worker job that
   * does it (AddCustomChannelToEveryonesRules) picks up every channel that is
   * on, pages everyone and has this null, so a run stopped part way is taken
   * up again by the next one, and a channel it finished is never swept again
   * - somebody who removed it from their rules afterwards keeps it removed.
   * CustomNotificationChannelService clears it whenever a channel starts
   * paging everyone; people who join later get it as they join.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "Added To Everyone's Rules At",
    description:
      "When OneUptime finished adding this channel to everyone's on-call rules. Empty while that is still to do.",
    type: TableColumnType.Date,
    required: false,
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public addedToEveryonesRulesAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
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
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "createdByUserId" })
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
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;
}

export default CustomNotificationChannel;
