import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import { Column, Entity, Index } from "typeorm";

@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "AcmeCertificate",
  singularName: "Acme Certificate",
  pluralName: "Acme Certificate",
  icon: IconProp.Lock,
  tableDescription: "Lets Encrypt Certificates",
})
@Entity({
  name: "AcmeCertificate",
})
export default class AcmeCertificate extends BaseModel {
  /*
   * Reserved sentinel domain used to persist an auto-generated ACME account
   * key durably in Postgres (encrypted at rest via certificateKey) so Valkey
   * restarts or evictions never cause account-key churn. Not a valid DNS
   * hostname; filtered out by nginx cert writers, renewal sweeps, cleanup
   * jobs, and TLS expiry diagnostics.
   */
  public static readonly ACME_ACCOUNT_KEY_RECORD_DOMAIN: string =
    "__oneuptime_acme_account_key__";

  public static isInternalRecordDomain(domain?: string | undefined): boolean {
    const normalized: string = (domain || "").trim().toLowerCase();
    return (
      normalized === AcmeCertificate.ACME_ACCOUNT_KEY_RECORD_DOMAIN ||
      normalized.startsWith("__oneuptime_")
    );
  }

  @Index()
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.LongText })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
    unique: false,
  })
  public domain?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.VeryLongText })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: false,
    unique: false,
  })
  public certificate?: string = undefined;

  /*
   * The private key of the certificate Let's Encrypt issued for the domain.
   * Whoever holds it can serve the domain as its owner, so it is kept
   * encrypted at rest, as the keys customers upload for their own
   * certificates are (StatusPageDomain.customCertificateKey). The Greenlock
   * store writes it through the service, which encrypts it
   * (GreenlockUtil.orderCert, on every order and renewal), and the ingress's
   * certificate sidecar reads it decrypted, from the app
   * (App/API/IngressCertificates.ts) or the database
   * (rust/crates/ou-ingress). The keys stored before were encrypted by the
   * EncryptLetsEncryptKeys data migration; until it reaches a row, that
   * row's key reads as itself.
   * Nobody reads it through the API (read: []).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    type: TableColumnType.VeryLongText,
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: false,
    unique: false,
  })
  public certificateKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Date })
  @Column({
    type: ColumnType.Date,
    nullable: false,
    unique: false,
  })
  public issuedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Date })
  @Column({
    type: ColumnType.Date,
    nullable: false,
    unique: false,
  })
  public expiresAt?: Date = undefined;
}
