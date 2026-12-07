import Encryption from "../Encryption";
import { ENCRYPTION_KEY_CHECK_TEXT } from "../EncryptionKeyCheck";
import logger from "../Logger";
import { PENDING_REHASH_TABLE, quoteIdentifier } from "./RotationTables";
import { DataSource, QueryRunner } from "typeorm";

/*
 * A ROTATION OF ENCRYPTION_SECRET ENDS WITH ITS OLD KEY (#13025).
 *
 * When a rotation (EncryptionSecretRotation) begins, it lists every
 * credential kept only as a hash of the key it replaces
 * (EncryptionSecretPendingRehash), and writes down the key it goes to
 * (InstanceEncryptionKeyCheck.rotationKeyCheck). While
 * ENCRYPTION_SECRET_PREVIOUS is set, RehashOnUse takes a credential off the
 * list when it is presented. Once the old key was taken out, nothing took
 * the rest off: the list and the key it went to stayed until the next
 * rotation began. Every backup made meanwhile carried the list, and its
 * restore (Scripts/Install/EncryptionKeyCheck.js) said to set
 * ENCRYPTION_SECRET_PREVIOUS to the retired key again, for credentials
 * long reissued.
 *
 * So a rotation ends when OneUptime starts without its old key once it has
 * finished: the database's key check and the rotation's both read with
 * ENCRYPTION_SECRET. The first process to see it empties the list, clears
 * the rotation's key check, and says how many credentials the list still
 * held: those still hashed with the old key are refused from now on. Never
 * while ENCRYPTION_SECRET_PREVIOUS is set; never before the rotation has
 * finished (the key check is still the old key's, and a process started
 * with the new key alone does not start); never for a rotation to another
 * key.
 *
 * The rotation's key check goes with the list. npm run
 * rotate-encryption-secret reads the list whenever ENCRYPTION_SECRET_PREVIOUS
 * is set and that check reads with ENCRYPTION_SECRET: with the old key put
 * back after the end (users locked out, or a backup from the rotation's last
 * phase restored, which restore.sh starts at once), an empty list would read
 * as "every one has been hashed again", and taking the key out again would
 * lock them out. Without the check, it says what it says before a rotation,
 * and the credentials work again anyway: RehashOnUse finds each under the
 * previous key without the list.
 *
 * One transaction, in the order begin() takes the same rows, so neither
 * waits on the other: the list emptied, then the rotation's key check
 * cleared only while it is the one read, else rolled back. A process that
 * ends it too, or a rotation that begins meanwhile, is left as it left them.
 */

export enum RotationEndOutcome {
  // ENCRYPTION_SECRET_PREVIOUS is set: nothing is read.
  PreviousKeySet = "previous-key-set",
  // None written down, not finished, or one to another key.
  NothingToEnd = "nothing-to-end",
  // This process ended it.
  Ended = "ended",
  // Another process ended it first, or a rotation began meanwhile.
  EndedElsewhere = "ended-elsewhere",
  // It could not be read or written: said, and tried at the next start.
  Failed = "failed",
}

export interface RotationEndResult {
  outcome: RotationEndOutcome;
  // How many credentials the list held, when this process emptied it.
  removed?: number | undefined;
}

const KEY_CHECK_TABLE: string = "InstanceEncryptionKeyCheck";

type Row = Record<string, unknown>;

function firstRowOf(result: unknown): Row | undefined {
  const row: unknown = Array.isArray(result) ? result[0] : undefined;

  return row && typeof row === "object" && !Array.isArray(row)
    ? (row as Row)
    : undefined;
}

function countOf(result: unknown): number {
  const count: number = Number(firstRowOf(result)?.["count"]);

  return Number.isFinite(count) ? count : 0;
}

// Whether ENCRYPTION_SECRET wrote a check value: the known text, encrypted.
function readsWithKey(checkValue: unknown): boolean {
  return (
    typeof checkValue === "string" &&
    Encryption.readsCheckValue({
      checkValue,
      checkText: ENCRYPTION_KEY_CHECK_TEXT,
    }) === true
  );
}

// An error's message, for a log line that must never carry a stored value.
function reasonOf(error: unknown): string {
  const message: string =
    error instanceof Error ? error.message : String(error || "");

  return message.replace(/U2FsdGVkX1[A-Za-z0-9+/=]*/g, "[ciphertext]");
}

/*
 * What the log says once a rotation has ended. The settings are named,
 * never followed by "=" or ":": the log's redaction takes what follows a
 * name with SECRET in it for its value.
 */
export function rotationEndedLine(removed: number): string {
  const ended: string =
    "The rotation of ENCRYPTION_SECRET has ended, as OneUptime started without ENCRYPTION_SECRET_PREVIOUS once it had finished.";

  if (removed === 0) {
    return `${ended} Every password, API key and token it listed had been hashed again with ENCRYPTION_SECRET.`;
  }

  const listed: string =
    removed === 1
      ? "1 password, API key or token"
      : `${removed.toLocaleString("en-US")} passwords, API keys or tokens`;

  return `${ended} ${listed} it listed as not presented since it began may still be hashed with the key it replaced: from now on, an API key or token among them is refused, and a user among them signs in only after resetting their password. To accept them again, set ENCRYPTION_SECRET_PREVIOUS to that key again and restart OneUptime: each is then hashed again with ENCRYPTION_SECRET when it is presented.`;
}

export default class RotationEnd {
  /*
   * Run by every App process at boot, and by the migrate Job, once
   * ENCRYPTION_SECRET reads the database's key check
   * (InstanceEncryptionKeyCheckService.checkAtBoot): one query, and the
   * transaction above only the once. Never throws.
   */
  public static async endIfOver(options: {
    dataSource: DataSource;
    // The key check's one row (INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID).
    keyCheckRowId: string;
  }): Promise<RotationEndResult> {
    if (Encryption.getPreviousSecret() !== null) {
      return { outcome: RotationEndOutcome.PreviousKeySet };
    }

    let rotationKeyCheck: string;

    try {
      const row: Row | undefined = firstRowOf(
        await options.dataSource.query(
          `SELECT "keyCheck", "rotationKeyCheck" FROM ${quoteIdentifier(KEY_CHECK_TABLE)} WHERE "_id" = $1`,
          [options.keyCheckRowId],
        ),
      );
      const rotation: unknown = row?.["rotationKeyCheck"];

      if (
        typeof rotation !== "string" ||
        !rotation ||
        !readsWithKey(rotation) ||
        !readsWithKey(row?.["keyCheck"])
      ) {
        return { outcome: RotationEndOutcome.NothingToEnd };
      }

      rotationKeyCheck = rotation;
    } catch (error) {
      logger.warn(
        `Could not read whether a rotation of ENCRYPTION_SECRET has ended (${reasonOf(error)}). OneUptime reads it again at its next start.`,
      );
      return { outcome: RotationEndOutcome.Failed };
    }

    const runner: QueryRunner = options.dataSource.createQueryRunner();
    let removed: number = 0;

    try {
      await runner.connect();
      await runner.startTransaction();

      removed = countOf(
        await runner.query(
          `WITH "removed" AS (DELETE FROM ${quoteIdentifier(PENDING_REHASH_TABLE)} RETURNING 1) SELECT count(*) AS "count" FROM "removed"`,
        ),
      );

      const ended: number = countOf(
        await runner.query(
          `WITH "ended" AS (UPDATE ${quoteIdentifier(KEY_CHECK_TABLE)} SET "rotationKeyCheck" = NULL WHERE "_id" = $1 AND "rotationKeyCheck" = $2 RETURNING 1) SELECT count(*) AS "count" FROM "ended"`,
          [options.keyCheckRowId, rotationKeyCheck],
        ),
      );

      if (ended === 0) {
        await runner.rollbackTransaction();
        return { outcome: RotationEndOutcome.EndedElsewhere };
      }

      await runner.commitTransaction();
    } catch (error) {
      if (runner.isTransactionActive) {
        await runner.rollbackTransaction().catch(() => {
          // The connection is released below either way.
        });
      }

      logger.warn(
        `Could not end the rotation of ENCRYPTION_SECRET, which has finished, though OneUptime started without ENCRYPTION_SECRET_PREVIOUS (${reasonOf(error)}). It tries again at its next start.`,
      );
      return { outcome: RotationEndOutcome.Failed };
    } finally {
      await runner.release();
    }

    if (removed === 0) {
      logger.info(rotationEndedLine(removed));
    } else {
      logger.warn(rotationEndedLine(removed));
    }

    return { outcome: RotationEndOutcome.Ended, removed };
  }
}
