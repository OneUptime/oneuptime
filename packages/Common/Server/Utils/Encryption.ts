import { EncryptionSecret } from "../EnvironmentConfig";
import { BACKUP_ENCRYPTION_CHECK_TEXT } from "../../Types/Backup/BackupManifest";
import {
  ENCRYPTED_VALUE_PREFIX,
  isEncryptedValue,
} from "../../Types/Database/EncryptedValue";
import ObjectID from "../../Types/ObjectID";
import KeyOfCiphertext from "./EncryptionSecretRotation/KeyOfCiphertext";
import PreviousEncryptionSecret from "./EncryptionSecretRotation/PreviousEncryptionSecret";
import SaltedAES from "./SaltedAES";
import CaptureSpan from "./Telemetry/CaptureSpan";

// Secrets whose passphrase readsWith keeps: the current and previous keys.
const MAX_KEPT_PASSPHRASES: number = 4;

/*
 * Every encrypted column of every row read is decrypted here, and workers
 * that walk encrypted rows (connections, probes, workflows) decrypt each
 * one on every run. Until #12170 each call hashed ENCRYPTION_SECRET again
 * and ran AES in crypto-js, in JavaScript on the event loop: 70-220 us a
 * value. SaltedAES runs it in Node's OpenSSL, in the same format, and the
 * passphrase is hashed once per secret, so a value costs 6-14 us.
 *
 * While ENCRYPTION_SECRET is rotated (#12875), ENCRYPTION_SECRET_PREVIOUS
 * set, decrypt reads a value with the key that wrote it (KeyOfCiphertext),
 * and encrypt writes with ENCRYPTION_SECRET only.
 */
export default class Encryption {
  /*
   * How every value this class produces begins. OpenSSL's salted AES
   * (SaltedAES, as crypto-js's AES.encrypt with a passphrase wrote it)
   * writes a "Salted__" + salt header, which base64-encodes to this prefix.
   * Nothing but our own ciphertext starts with it, so a stored value that
   * does not is plaintext that predates a column being encrypted — a row
   * written before the column was made a secret, waiting for its backfill —
   * and decrypt must hand it back untouched rather than turn it to garbage.
   * See looksEncrypted. The one value, kept in
   * Types/Database/EncryptedValue: a column's transformer reads it too.
   */
  public static readonly CIPHERTEXT_PREFIX: string = ENCRYPTED_VALUE_PREFIX;

  // The passphrase SaltedAES uses, and the secret it was made from.
  private static passphrase: { secret: string; bytes: Buffer } | null = null;

  // The passphrases readsWith made, by the secret each was made from.
  private static passphrases: Map<string, Buffer> = new Map<string, Buffer>();

  /*
   * Whether `value` is ciphertext this class wrote. A column freshly made
   * encrypted still holds legacy plaintext until its backfill runs, and in
   * the window before it does every read of the column passes through here;
   * a value that is not our ciphertext is returned as it is, so the read
   * neither throws ("Malformed UTF-8 data") nor yields an empty string.
   */
  public static looksEncrypted(value: string): boolean {
    return isEncryptedValue(value);
  }

  @CaptureSpan()
  public static async encrypt(text: string): Promise<string> {
    if (!text) {
      return "";
    }

    return SaltedAES.encrypt(text, Encryption.getPassphrase());
  }

  @CaptureSpan()
  public static async decrypt(encryptedText: string): Promise<string> {
    if (!encryptedText) {
      return "";
    }

    /*
     * While ENCRYPTION_SECRET is rotated: a value either key wrote, read
     * with the key that wrote it. One neither reads is read as before.
     */
    const previousSecret: string | null = Encryption.getPreviousSecret();

    if (previousSecret !== null) {
      const text: string | null = KeyOfCiphertext.textOf({
        ciphertext: encryptedText,
        current: Encryption.getPassphrase(),
        previous: Encryption.passphraseOf(previousSecret),
      });

      if (text !== null) {
        return text;
      }
    }

    return SaltedAES.decrypt(encryptedText, Encryption.getPassphrase());
  }

  /*
   * ENCRYPTION_SECRET_PREVIOUS while a rotation is under way (#12875); null
   * when unset, empty, or ENCRYPTION_SECRET itself.
   */
  public static getPreviousSecret(): string | null {
    const previousSecret: ObjectID | null = PreviousEncryptionSecret.get();

    return previousSecret ? previousSecret.toString() : null;
  }

  /*
   * The text a ciphertext holds when `secret` (ENCRYPTION_SECRET unless
   * given) is the key it was written with, or null when it is not - read
   * strictly (SaltedAES.decryptStrict), so a wrong key is null where decrypt
   * mostly reads it as "" (#12874). Null for no ciphertext. Never throws.
   */
  public static readsWith(
    encryptedText: string | null | undefined,
    secret?: string | undefined,
  ): string | null {
    if (!encryptedText || typeof encryptedText !== "string") {
      return null;
    }

    try {
      return SaltedAES.decryptStrict(
        encryptedText,
        secret === undefined
          ? Encryption.getPassphrase()
          : Encryption.passphraseOf(secret),
      );
    } catch {
      return null;
    }
  }

  /*
   * Whether `secret` (ENCRYPTION_SECRET unless given) is the key a check
   * value was written with: a known text, encrypted - a backup's
   * encryptionCheck (BackupManifest), this database's key check
   * (EncryptionKeyCheck). Null when there is no check value to read.
   */
  public static readsCheckValue(data: {
    checkValue: string | null | undefined;
    checkText: string;
    secret?: string | undefined;
  }): boolean | null {
    if (!data.checkValue) {
      return null;
    }

    return (
      Encryption.readsWith(data.checkValue, data.secret) === data.checkText
    );
  }

  /*
   * The SHA-256 of ENCRYPTION_SECRET, made once: the secret is read when
   * EnvironmentConfig loads, and a different one (a test's) makes it again.
   */
  private static getPassphrase(): Buffer {
    const secret: string = EncryptionSecret.toString();

    if (!Encryption.passphrase || Encryption.passphrase.secret !== secret) {
      Encryption.passphrase = {
        secret,
        bytes: SaltedAES.passphraseOf(secret),
      };
    }

    return Encryption.passphrase.bytes;
  }

  // The passphrase of any secret, kept for the few readsWith is asked about.
  private static passphraseOf(secret: string): Buffer {
    const kept: Buffer | undefined = Encryption.passphrases.get(secret);

    if (kept) {
      return kept;
    }

    const bytes: Buffer = SaltedAES.passphraseOf(secret);

    if (Encryption.passphrases.size >= MAX_KEPT_PASSPHRASES) {
      Encryption.passphrases.clear();
    }

    Encryption.passphrases.set(secret, bytes);

    return bytes;
  }
}

/*
 * Whether this installation's ENCRYPTION_SECRET is the key a backup was
 * made with: it reads the backup's check value (BackupManifest.
 * encryptionCheck). Null when the backup carries none. Enterprise's restore
 * preview reads it; it lives here, beside the database's own key check
 * (EncryptionKeyCheck), so both editions read a check value one way.
 */
export async function readsBackupEncryption(
  encryptionCheck: string | undefined,
): Promise<boolean | null> {
  return Encryption.readsCheckValue({
    checkValue: encryptionCheck,
    checkText: BACKUP_ENCRYPTION_CHECK_TEXT,
  });
}
