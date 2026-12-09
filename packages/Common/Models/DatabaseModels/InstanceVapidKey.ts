import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import { Column, Entity } from "typeorm";

/*
 * The key pair this installation pushes to browsers with when neither
 * VAPID_PUBLIC_KEY nor VAPID_PRIVATE_KEY is set (#12843, Server/Utils/
 * VapidKeys): the quick start, the Helm chart, or a `docker compose up`
 * without npm start, which writes a pair into config.env itself.
 *
 * One row: a P-256 pair, made by whichever OneUptime process starts first
 * (InstanceVapidKeyService) and read by every other one, so every process,
 * and every restart, pushes with the pair the browsers subscribed with. A
 * browser subscribed with one pair gets nothing signed with another.
 *
 * The private key is kept encrypted with ENCRYPTION_SECRET, like the
 * server's other secrets; the public key is public - every browser is given
 * it. Internal and root-only: there is no CRUD API.
 *
 * Deleting the row makes a new pair at the next start, and every browser has
 * to be registered for push notifications again.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "InstanceVapidKey",
  singularName: "Instance VAPID Key",
  pluralName: "Instance VAPID Keys",
  icon: IconProp.Key,
  tableDescription:
    "Internal: the key pair this installation pushes to browsers with when VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY are not set.",
})
@Entity({
  name: "InstanceVapidKey",
})
export default class InstanceVapidKey extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.VeryLongText,
    title: "Public Key",
    description:
      "The P-256 public key browsers subscribe with, as URL-safe base64: the uncompressed point.",
  })
  @Column({
    nullable: false,
    type: ColumnType.VeryLongText,
  })
  public publicKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    encrypted: true,
    type: TableColumnType.VeryLongText,
    title: "Private Key",
    description:
      "The P-256 private key every browser push is signed with, as URL-safe base64, encrypted at rest. Never returned by any API.",
  })
  @Column({
    nullable: false,
    type: ColumnType.VeryLongText,
  })
  public privateKey?: string = undefined;
}
