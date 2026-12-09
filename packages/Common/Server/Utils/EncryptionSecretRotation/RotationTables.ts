import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  getTableColumnNames,
  TableColumnMetadata,
} from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import { DataSource, EntityMetadata } from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";

/*
 * WHAT A ROTATION OF ENCRYPTION_SECRET WALKS (#12875), read from the models.
 *
 * Every column a model marks `encrypted: true` holds ciphertexts the
 * rotation re-encrypts (RotationTable). A presented key kept encrypted is
 * found by its lookup hash (TableColumnMetadata.lookupHashColumn), keyed by
 * ENCRYPTION_SECRET too: the rotation hashes it again from the key it
 * decrypts.
 *
 * What is kept only as a hash keyed by ENCRYPTION_SECRET cannot be hashed
 * again without its text, which nobody keeps (RehashedOnUseColumn): it is
 * hashed again the first time it is presented while
 * ENCRYPTION_SECRET_PREVIOUS is set (RehashOnUse). A password (a column with
 * a salt column: PasswordHash), a key kept only as its hash (a SCIM bearer
 * token: PresentedKey.toStoredHash), an API key (HashedApiKey), and a
 * blocklist feed's secret (SecurityBlocklistFeedService.hashSecret).
 */

export interface RotationColumn {
  // The model's property: what its TableColumn metadata is read by.
  property: string;
  // The column, in Postgres.
  column: string;
  metadata: TableColumnMetadata;
  // The column its lookup hash is kept in, in Postgres; null for none.
  lookupHashColumn: string | null;
}

export interface RotationTable {
  table: string;
  columns: Array<RotationColumn>;
  /*
   * Its "name" and "projectId" columns, in Postgres, when it has them: what
   * a row is listed by when a value of it does not decrypt (#13026,
   * EncryptionSecretAdoption).
   */
  nameColumn?: string | null | undefined;
  projectIdColumn?: string | null | undefined;
}

export enum RehashedOnUseKind {
  Password = "password",
  ApiKey = "apiKey",
  Token = "token",
  Secret = "secret",
}

export interface RehashedOnUseColumn {
  table: string;
  column: string;
  kind: RehashedOnUseKind;
  // Whether the table has a "name" and a "projectId", to list a row by.
  hasName: boolean;
  hasProjectId: boolean;
}

/*
 * The API keys kept as their hash (HashedApiKey): a project's, and the
 * master API key. Named: nothing in their metadata tells them from another
 * hashed column.
 */
export const API_KEY_COLUMNS: ReadonlyArray<{ table: string; column: string }> =
  [
    { table: "ApiKey", column: "apiKey" },
    { table: "GlobalConfig", column: "masterApiKey" },
  ];

/*
 * A blocklist feed's secret, kept as its hash (SecurityBlocklistFeedService
 * .hashSecret). Named, as the API keys are. The secret a rotation of the
 * feed's own replaced (previousSecret) works for a day only, and is not
 * listed: while ENCRYPTION_SECRET_PREVIOUS is set it is found under either
 * key too.
 */
export const SECRET_COLUMNS: ReadonlyArray<{ table: string; column: string }> =
  [{ table: "SecurityBlocklistFeed", column: "secret" }];

// SQL true where a column of this kind holds a hash the secret made.
export function storedAsHashSql(
  kind: RehashedOnUseKind,
  quotedColumn: string,
): string {
  switch (kind) {
    case RehashedOnUseKind.ApiKey:
    case RehashedOnUseKind.Secret:
      // HashedApiKey.isHash: a key stored as written, a uuid, is no hash.
      return `${quotedColumn} ~ '^[0-9a-f]{64}$'`;
    case RehashedOnUseKind.Token:
      // PresentedKey.isStoredHash: a token stored as written is no hash.
      return `${quotedColumn} ~ '^sha256\\$[0-9a-f]{64}$'`;
    case RehashedOnUseKind.Password:
    default:
      return `${quotedColumn} IS NOT NULL AND ${quotedColumn} <> ''`;
  }
}

// The table of credentials not hashed again yet (EncryptionSecretPendingRehash).
export const PENDING_REHASH_TABLE: string = "EncryptionSecretPendingRehash";

export function quoteIdentifier(name: string): string {
  return `"${name.replace(/"/g, '""')}"`;
}

interface ModelOfEntity {
  entity: EntityMetadata;
  model: BaseModel;
}

function modelsOf(dataSource: DataSource): Array<ModelOfEntity> {
  const models: Array<ModelOfEntity> = [];

  for (const entity of dataSource.entityMetadatas as Array<EntityMetadata>) {
    const target: unknown = entity.target;

    if (
      typeof target !== "function" ||
      !(target.prototype instanceof BaseModel)
    ) {
      continue;
    }

    models.push({
      entity,
      model: new (target as { new (): BaseModel })(),
    });
  }

  return models.sort((a: ModelOfEntity, b: ModelOfEntity): number => {
    return a.entity.tableName.localeCompare(b.entity.tableName);
  });
}

function columnNameOf(entity: EntityMetadata, property: string): string | null {
  const column: ColumnMetadata | undefined =
    entity.findColumnWithPropertyName(property);

  return column ? column.databaseName : null;
}

export default class RotationTables {
  // Every table with a column marked `encrypted: true`, by table name.
  public static findEncrypted(dataSource: DataSource): Array<RotationTable> {
    const tables: Array<RotationTable> = [];

    for (const { entity, model } of modelsOf(dataSource)) {
      const columns: Array<RotationColumn> = [];

      for (const property of getTableColumnNames(model).encrypted) {
        const metadata: TableColumnMetadata | undefined =
          model.getTableColumnMetadata(property);
        const column: string | null = columnNameOf(entity, property);

        if (!metadata || !column) {
          continue;
        }

        columns.push({
          property,
          column,
          metadata,
          lookupHashColumn: metadata.lookupHashColumn
            ? columnNameOf(entity, metadata.lookupHashColumn)
            : null,
        });
      }

      if (columns.length > 0) {
        tables.push({
          table: entity.tableName,
          columns,
          nameColumn: columnNameOf(entity, "name"),
          projectIdColumn: columnNameOf(entity, "projectId"),
        });
      }
    }

    return tables;
  }

  // Every column of a credential kept only as a hash keyed by the secret.
  public static findRehashedOnUse(
    dataSource: DataSource,
  ): Array<RehashedOnUseColumn> {
    const columns: Array<RehashedOnUseColumn> = [];

    for (const { entity, model } of modelsOf(dataSource)) {
      const hasName: boolean = Boolean(columnNameOf(entity, "name"));
      const hasProjectId: boolean = Boolean(columnNameOf(entity, "projectId"));

      for (const property of getTableColumnNames(model).all) {
        const metadata: TableColumnMetadata | undefined =
          model.getTableColumnMetadata(property);
        const column: string | null = columnNameOf(entity, property);

        if (!metadata || !column) {
          continue;
        }

        let kind: RehashedOnUseKind | null = null;

        const isNamedIn: (
          named: ReadonlyArray<{ table: string; column: string }>,
        ) => boolean = (
          named: ReadonlyArray<{ table: string; column: string }>,
        ): boolean => {
          return named.some(
            (entry: { table: string; column: string }): boolean => {
              return (
                entry.table === entity.tableName && entry.column === column
              );
            },
          );
        };

        if (isNamedIn(API_KEY_COLUMNS)) {
          kind = RehashedOnUseKind.ApiKey;
        } else if (isNamedIn(SECRET_COLUMNS)) {
          kind = RehashedOnUseKind.Secret;
        } else if (metadata.hashSaltColumn) {
          kind = RehashedOnUseKind.Password;
        } else if (
          metadata.presentedKey &&
          !metadata.encrypted &&
          metadata.type === TableColumnType.HashedString
        ) {
          kind = RehashedOnUseKind.Token;
        }

        if (kind) {
          columns.push({
            table: entity.tableName,
            column,
            kind,
            hasName,
            hasProjectId,
          });
        }
      }
    }

    return columns;
  }
}
