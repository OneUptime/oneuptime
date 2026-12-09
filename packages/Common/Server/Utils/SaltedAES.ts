import { Buffer, isUtf8 } from "buffer";
import crypto from "crypto";

/*
 * OPENSSL'S SALTED AES, AS CRYPTO-JS WROTE AND READ IT.
 *
 * Encryption (the encrypted columns, the ACME account key, a backup's check
 * value, ...) stores what crypto-js's AES.encrypt(text, passphrase) wrote
 * until #12170, which is what `openssl enc -aes-256-cbc -md md5` writes:
 * base64 of "Salted__", an 8-byte random salt, and the AES-256-CBC
 * ciphertext of the text's UTF-8 with PKCS#7 padding. The key (32 bytes)
 * and the IV (16 bytes) come from OpenSSL's EVP_BytesToKey over the
 * passphrase and the salt: MD5, one round.
 *
 * crypto-js did all of it in JavaScript, on the event loop. This does it
 * with Node's OpenSSL, in the same format, so every value stored before
 * reads as it did and crypto-js reads every value written now.
 *
 * decrypt gives crypto-js's answer for every text crypto-js answered the
 * same way twice, including the ones that are not a value it wrote: the
 * wrong passphrase's "" or "Malformed UTF-8 data" (or, now and then, a few
 * characters of garbage), the base64 crypto-js read leniently, and a
 * ciphertext cut short. A text without the "Salted__" header is the one
 * exception: crypto-js decrypted it with a key from a fresh random salt, so
 * its answer was random ("" for a short text, mostly "Malformed UTF-8 data"
 * for a long one), and this always throws "Malformed UTF-8 data".
 * Tests/Server/Utils/SaltedAESCryptoJsCompatibility.test.ts holds all of
 * it to crypto-js itself.
 */

const SALTED_HEADER: Buffer = Buffer.from("Salted__", "latin1");
const SALT_LENGTH: number = 8;
const KEY_LENGTH: number = 32;
const BLOCK_LENGTH: number = 16;

// What crypto-js threw for bytes that are not UTF-8, and what callers expect.
export const MALFORMED_UTF8_MESSAGE: string = "Malformed UTF-8 data";

/*
 * A lone surrogate: a high one with no low after it, or a low one with no
 * high before it. crypto-js read text as UTF-8 through encodeURIComponent,
 * which throws a URIError on one.
 */
const LONE_SURROGATE: RegExp =
  /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/;

// A character outside base64's alphabet, before its padding.
const NOT_BASE64: RegExp = /[^A-Za-z0-9+/]/g;

// Base64 as encrypt writes it: the alphabet, then at most two "=".
const CANONICAL_BASE64: RegExp = /^[A-Za-z0-9+/]+={0,2}$/;

export default class SaltedAES {
  /*
   * The passphrase for a secret, as Encryption has always made it: the
   * SHA-256 of the secret's UTF-8, in lowercase hex - whose UTF-8 bytes are
   * what EVP_BytesToKey reads.
   */
  public static passphraseOf(secret: string): Buffer {
    SaltedAES.refuseLoneSurrogates(secret);

    return Buffer.from(
      crypto.createHash("sha256").update(secret, "utf8").digest("hex"),
      "utf8",
    );
  }

  public static encrypt(text: string, passphrase: Buffer): string {
    SaltedAES.refuseLoneSurrogates(text);

    const salt: Buffer = crypto.randomBytes(SALT_LENGTH);
    const { key, iv }: { key: Buffer; iv: Buffer } = SaltedAES.keyAndIv(
      passphrase,
      salt,
    );
    const cipher: crypto.Cipheriv = crypto.createCipheriv(
      "aes-256-cbc",
      key,
      iv,
    );

    return Buffer.concat([
      SALTED_HEADER,
      salt,
      cipher.update(text, "utf8"),
      cipher.final(),
    ]).toString("base64");
  }

  public static decrypt(text: string, passphrase: Buffer): string {
    const data: Buffer = SaltedAES.readBase64(text);

    if (
      data.length < SALTED_HEADER.length ||
      !data.subarray(0, SALTED_HEADER.length).equals(SALTED_HEADER)
    ) {
      throw new Error(MALFORMED_UTF8_MESSAGE);
    }

    const ciphertextStart: number = SALTED_HEADER.length + SALT_LENGTH;

    // The header, with no ciphertext after it: crypto-js read it as "".
    if (data.length <= ciphertextStart) {
      return "";
    }

    const ciphertext: Buffer = data.subarray(ciphertextStart);
    const { key, iv }: { key: Buffer; iv: Buffer } = SaltedAES.keyAndIv(
      passphrase,
      data.subarray(SALTED_HEADER.length, ciphertextStart),
    );
    const decipher: crypto.Decipheriv = crypto.createDecipheriv(
      "aes-256-cbc",
      key,
      iv,
    );
    decipher.setAutoPadding(false);

    // crypto-js decrypted a last block cut short as if zeros filled it.
    const shortBy: number =
      (BLOCK_LENGTH - (ciphertext.length % BLOCK_LENGTH)) % BLOCK_LENGTH;
    const plain: Buffer = Buffer.concat([
      decipher.update(
        shortBy
          ? Buffer.concat([ciphertext, Buffer.alloc(shortBy)])
          : ciphertext,
      ),
      decipher.final(),
    ]);

    /*
     * crypto-js's PKCS#7 unpadding checks nothing: the low byte of the
     * 32-bit word that holds the last byte (the last byte itself, for a
     * whole block) is how many bytes to drop, and dropping more than there
     * are leaves "".
     */
    const length: number =
      ciphertext.length - plain.readUInt8((ciphertext.length - 1) | 3);

    if (length <= 0) {
      return "";
    }

    const utf8: Buffer = plain.subarray(0, length);

    if (!isUtf8(utf8)) {
      throw new Error(MALFORMED_UTF8_MESSAGE);
    }

    return utf8.toString("utf8");
  }

  /*
   * The text `text` holds when `passphrase` is the one it was written with,
   * or null when it is not. Never throws.
   *
   * decrypt reads a value as crypto-js did, and so reads a wrong key's value
   * as "" most of the time, and now and then as a few characters of garbage
   * (#12874): nothing in it says the key was wrong. This reads only what
   * encrypt writes: canonical base64 of the "Salted__" header, a salt, and
   * whole AES blocks whose PKCS#7 padding is valid and whose text is UTF-8.
   * A wrong key's last block ends in valid padding about once in 256, and
   * the text before it is UTF-8 far less often still, so a wrong key reads
   * as null all but always, where the right one always reads the text.
   *
   * What tells whether a key is the one a value was written with
   * (Encryption.readsWith): ENCRYPTION_SECRET's key check
   * (EncryptionKeyCheck), and the key each value is under while a rotation
   * re-encrypts them.
   */
  public static decryptStrict(text: string, passphrase: Buffer): string | null {
    if (
      typeof text !== "string" ||
      text.length % 4 !== 0 ||
      !CANONICAL_BASE64.test(text)
    ) {
      return null;
    }

    const data: Buffer = Buffer.from(text, "base64");
    const ciphertextStart: number = SALTED_HEADER.length + SALT_LENGTH;
    const ciphertextLength: number = data.length - ciphertextStart;

    if (
      ciphertextLength <= 0 ||
      ciphertextLength % BLOCK_LENGTH !== 0 ||
      !data.subarray(0, SALTED_HEADER.length).equals(SALTED_HEADER)
    ) {
      return null;
    }

    try {
      const { key, iv }: { key: Buffer; iv: Buffer } = SaltedAES.keyAndIv(
        passphrase,
        data.subarray(SALTED_HEADER.length, ciphertextStart),
      );
      const decipher: crypto.Decipheriv = crypto.createDecipheriv(
        "aes-256-cbc",
        key,
        iv,
      );

      // OpenSSL's own PKCS#7 check: final() throws on padding that is not.
      const plain: Buffer = Buffer.concat([
        decipher.update(data.subarray(ciphertextStart)),
        decipher.final(),
      ]);

      return isUtf8(plain) ? plain.toString("utf8") : null;
    } catch {
      return null;
    }
  }

  /*
   * The bytes crypto-js's base64 parser read from `text`: it stops at the
   * first "=", and takes any other character outside the alphabet - a
   * space, a line break, the "-" and "_" of base64url - as six zero bits in
   * its place, where Node's decoder skips it or reads it as base64url.
   */
  private static readBase64(text: string): Buffer {
    const padding: number = text.indexOf("=");

    return Buffer.from(
      (padding === -1 ? text : text.slice(0, padding)).replace(NOT_BASE64, "A"),
      "base64",
    );
  }

  // OpenSSL's EVP_BytesToKey: MD5, one round, a 32-byte key and a 16-byte IV.
  private static keyAndIv(
    passphrase: Buffer,
    salt: Buffer,
  ): { key: Buffer; iv: Buffer } {
    const first: Buffer = crypto.hash(
      "md5",
      Buffer.concat([passphrase, salt]),
      "buffer",
    );
    const second: Buffer = crypto.hash(
      "md5",
      Buffer.concat([first, passphrase, salt]),
      "buffer",
    );
    const third: Buffer = crypto.hash(
      "md5",
      Buffer.concat([second, passphrase, salt]),
      "buffer",
    );

    return {
      key: Buffer.concat([first, second], KEY_LENGTH),
      iv: third,
    };
  }

  // crypto-js's encodeURIComponent refused a lone surrogate; so does this.
  private static refuseLoneSurrogates(text: string): void {
    if (LONE_SURROGATE.test(text)) {
      throw new URIError("URI malformed");
    }
  }
}
