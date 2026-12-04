import { EncryptionSecret } from "../../EnvironmentConfig";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import logger from "../Logger";
import SecretKeyComparison from "../SecretKeyComparison";
import PreviousEncryptionSecret from "./PreviousEncryptionSecret";
import { PENDING_REHASH_TABLE, quoteIdentifier } from "./RotationTables";
import ObjectID from "../../../Types/ObjectID";
import { DataSource } from "typeorm";

/*
 * WHAT IS KEPT ONLY AS A HASH, WHILE ENCRYPTION_SECRET IS ROTATED (#12875).
 *
 * A password, an API key, the master API key, a SCIM bearer token and a
 * blocklist feed's secret are kept only as a hash keyed by
 * ENCRYPTION_SECRET, never as their text, so a rotation
 * (EncryptionSecretRotation) cannot hash them again. While
 * ENCRYPTION_SECRET_PREVIOUS is set, OneUptime looks each up under the
 * current secret and then the previous one; one found under the previous
 * one is hashed again under the current one (replaceHash), and either way it
 * is taken off the list of those not hashed again yet
 * (EncryptionSecretPendingRehash, markPresented), which the rotation lists.
 *
 * Neither ever throws: a credential that was accepted is not refused because
 * its bookkeeping failed. It is hashed again the next time it is presented.
 */

// How long a credential taken off the list is not taken off it again here.
const MARKED_FOR_MS: number = 10 * 60 * 1000;
const MOST_MARKED: number = 10000;

export interface RehashedCredential {
  // The table and the column its hash is kept in, as Postgres names them.
  tableName: string;
  columnName: string;
  recordId: ObjectID | string;
}

export default class RehashOnUse {
  private static marked: Map<string, number> = new Map<string, number>();

  // ENCRYPTION_SECRET_PREVIOUS, while a rotation is under way; null otherwise.
  public static getPreviousSecret(): ObjectID | null {
    return PreviousEncryptionSecret.get();
  }

  /*
   * A credential was presented, and accepted, while ENCRYPTION_SECRET_PREVIOUS
   * is set: its hash is the current secret's (now), so it is off the list.
   */
  public static async markPresented(
    credential: RehashedCredential,
  ): Promise<void> {
    if (RehashOnUse.getPreviousSecret() === null) {
      return;
    }

    const key: string = `${credential.tableName}.${credential.columnName}.${credential.recordId.toString()}`;
    const markedUntil: number | undefined = RehashOnUse.marked.get(key);

    if (markedUntil !== undefined && markedUntil > Date.now()) {
      return;
    }

    try {
      const dataSource: DataSource | null = PostgresAppInstance.getDataSource();

      if (!dataSource) {
        return;
      }

      await dataSource.query(
        `DELETE FROM ${quoteIdentifier(PENDING_REHASH_TABLE)} WHERE "credentialTable" = $1 AND "credentialColumn" = $2 AND "credentialId" = $3`,
        [
          credential.tableName,
          credential.columnName,
          credential.recordId.toString(),
        ],
      );

      if (RehashOnUse.marked.size >= MOST_MARKED) {
        RehashOnUse.marked.clear();
      }

      RehashOnUse.marked.set(key, Date.now() + MARKED_FOR_MS);
    } catch (err) {
      logger.warn(
        `Could not take ${credential.tableName}.${credential.columnName} ${credential.recordId.toString()} off the credentials still to hash again with ENCRYPTION_SECRET: it is taken off when it is presented again.`,
      );
      logger.warn(err);
    }
  }

  /*
   * A credential found by the hash the previous secret made: its row keeps
   * the current secret's hash of it instead - only while the row still
   * holds the hash it was found by, so one changed meanwhile is left as it
   * was changed - and it is off the list.
   */
  public static async replaceHash(
    credential: RehashedCredential & {
      previousHash: string;
      currentHash: string;
    },
  ): Promise<void> {
    try {
      const dataSource: DataSource | null = PostgresAppInstance.getDataSource();

      if (!dataSource) {
        return;
      }

      const column: string = quoteIdentifier(credential.columnName);

      await dataSource.query(
        `UPDATE ${quoteIdentifier(credential.tableName)} SET ${column} = $1 WHERE "_id" = $2 AND ${column} = $3`,
        [
          credential.currentHash,
          credential.recordId.toString(),
          credential.previousHash,
        ],
      );
    } catch (err) {
      logger.warn(
        `Could not hash ${credential.tableName}.${credential.columnName} ${credential.recordId.toString()} again with ENCRYPTION_SECRET: it is hashed again when it is presented again.`,
      );
      logger.warn(err);
      return;
    }

    await RehashOnUse.markPresented(credential);
  }

  /*
   * A credential checked by comparing its hash with the one stored (the
   * master API key, a blocklist feed's secret), that did not match under
   * the current secret: whether it matches under the previous one - and if
   * so, its row keeps the current secret's hash of it from now on. False,
   * with nothing read or written, while no rotation is under way.
   */
  public static async matchesUnderPreviousSecret(
    credential: RehashedCredential & {
      storedHash: string | null | undefined;
      // The credential's hash under a secret, as it is stored.
      hashUnder: (secret: ObjectID) => string | null;
    },
  ): Promise<boolean> {
    const previousSecret: ObjectID | null = RehashOnUse.getPreviousSecret();

    if (!previousSecret || !credential.storedHash) {
      return false;
    }

    const previousHash: string | null = credential.hashUnder(previousSecret);

    if (
      !previousHash ||
      !SecretKeyComparison.timingSafeEqual(previousHash, credential.storedHash)
    ) {
      return false;
    }

    const currentHash: string | null = credential.hashUnder(EncryptionSecret);

    if (currentHash) {
      await RehashOnUse.replaceHash({
        tableName: credential.tableName,
        columnName: credential.columnName,
        recordId: credential.recordId,
        previousHash: credential.storedHash,
        currentHash,
      });
    }

    return true;
  }
}
