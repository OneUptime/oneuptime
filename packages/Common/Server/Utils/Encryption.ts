import { EncryptionSecret } from "../EnvironmentConfig";
import {
  ENCRYPTED_VALUE_PREFIX,
  isEncryptedValue,
} from "../../Types/Database/EncryptedValue";
import SaltedAES from "./SaltedAES";
import CaptureSpan from "./Telemetry/CaptureSpan";

/*
 * Every encrypted column of every row read is decrypted here, and workers
 * that walk encrypted rows (connections, probes, workflows) decrypt each
 * one on every run. Until #12170 each call hashed ENCRYPTION_SECRET again
 * and ran AES in crypto-js, in JavaScript on the event loop: 70-220 us a
 * value. SaltedAES runs it in Node's OpenSSL, in the same format, and the
 * passphrase is hashed once per secret, so a value costs 6-14 us.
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

    return SaltedAES.decrypt(encryptedText, Encryption.getPassphrase());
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
}
