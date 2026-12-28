import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";

/*
 * CREDENTIALS NOT HASHED AGAIN YET SINCE ENCRYPTION_SECRET WAS ROTATED (#12875).
 *
 * Some credentials are kept only as a hash keyed by ENCRYPTION_SECRET, never
 * as their text: a password (PasswordHash), an API key and the master API
 * key (HashedApiKey), a SCIM bearer token (PresentedKey.toStoredHash), a
 * blocklist feed's secret (SecurityBlocklistFeedService.hashSecret). A
 * rotation (EncryptionSecretRotation) cannot hash them again with the new
 * secret, so while ENCRYPTION_SECRET_PREVIOUS is set OneUptime looks each up
 * under the previous secret too, and hashes it again under the new one the
 * first time it is presented (RehashOnUse).
 *
 * One row per such credential, made when the rotation begins and deleted
 * when the credential is presented. What is left is what still needs the
 * previous secret once it is taken out: API keys and tokens to reissue, and
 * users who must reset their password. `npm run rotate-encryption-secret`
 * lists them. Once it is taken out, the rotation has ended: the first
 * OneUptime process started without it empties the list, and logs how many
 * were left (RotationEnd, #13025).
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "EncryptionSecretPendingRehash",
  singularName: "Encryption Secret Pending Rehash",
  pluralName: "Encryption Secret Pending Rehashes",
  icon: IconProp.Key,
  tableDescription:
    "Internal: credentials kept only as a hash of the previous ENCRYPTION_SECRET that have not been presented since it was rotated.",
})
export default class EncryptionSecretPendingRehash extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Credential Table",
    description: "The table the credential is kept in, such as ApiKey.",
  })
  public credentialTable?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Credential Column",
    description: "The column the credential's hash is kept in, such as apiKey.",
  })
  public credentialColumn?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ObjectID,
    title: "Credential ID",
    description: "The ID of the row the credential is kept in.",
    example: "a1b2c3d4-e5f6-7890-ab12-cd34ef567890",
  })
  public credentialId?: ObjectID = undefined;
}
