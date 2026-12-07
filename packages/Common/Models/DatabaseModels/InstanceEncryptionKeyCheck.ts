import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import { Column, Entity } from "typeorm";

/*
 * WHICH ENCRYPTION_SECRET THIS DATABASE WAS ENCRYPTED WITH (#12874).
 *
 * One row: a known text (ENCRYPTION_KEY_CHECK_TEXT), encrypted with
 * ENCRYPTION_SECRET by the first OneUptime process that started with it
 * (InstanceEncryptionKeyCheckService). Every App process decrypts it at boot,
 * and the Health page whenever it is read: a ciphertext the key reads back
 * as that text says the key is the one the database was written with, and
 * one it does not says it is not - before a credential reads as "", a
 * password sign-in fails, or an API, probe or ingestion key is refused.
 *
 * Written once, and never through the API: an installation older than this
 * table writes it only once a sample of the values it encrypted reads with
 * the key (EncryptionKeyCheck), so a key that is already wrong is never
 * written down as the right one. A rotation of ENCRYPTION_SECRET (#12875,
 * EncryptionSecretRotation) writes it again with the new key once every
 * value is re-encrypted with it; meanwhile rotationKeyCheck says which key
 * it rotates to.
 *
 * Not `encrypted: true`, though it is a ciphertext: the services' encrypt and
 * decrypt never touch it, and neither does a rotation's walk of the encrypted
 * columns. It holds nothing secret: the text is known, and any other value
 * encrypted with the key would tell a guess of it apart as well.
 *
 * Deleting the row writes it again at the next boot, from a sample of the
 * values the database holds.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "InstanceEncryptionKeyCheck",
  singularName: "Instance Encryption Key Check",
  pluralName: "Instance Encryption Key Checks",
  icon: IconProp.Key,
  tableDescription:
    "Internal: a known text encrypted with ENCRYPTION_SECRET, which says whether ENCRYPTION_SECRET is the key this database was encrypted with.",
})
@Entity({
  name: "InstanceEncryptionKeyCheck",
})
export default class InstanceEncryptionKeyCheck extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Key Check",
    description:
      "A known text, encrypted with ENCRYPTION_SECRET. Never returned by any API.",
  })
  @Column({
    nullable: false,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public keyCheck?: string = undefined;

  /*
   * The known text, encrypted with the key a rotation of ENCRYPTION_SECRET
   * rotates to (#12875): written when it begins, so a rotation run again,
   * after an interruption, carries on the one begun - and leaves alone the
   * list it made of the credentials still to hash again
   * (EncryptionSecretPendingRehash). Null before any rotation, and once one
   * has ended: OneUptime, started without ENCRYPTION_SECRET_PREVIOUS after it
   * finished, clears it and empties the list (RotationEnd, #13025).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Rotation Key Check",
    description:
      "The known text, encrypted with the key a rotation of ENCRYPTION_SECRET rotates to. Never returned by any API.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public rotationKeyCheck?: string = undefined;
}
