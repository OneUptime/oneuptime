import SaltedAES from "../../../Server/Utils/SaltedAES";
import Encryption, {
  readsBackupEncryption,
} from "../../../Server/Utils/Encryption";
import { EncryptionSecret } from "../../../Server/EnvironmentConfig";
import { BACKUP_ENCRYPTION_CHECK_TEXT } from "../../../Types/Backup/BackupManifest";
import { describe, expect, test } from "@jest/globals";
import CryptoJS from "crypto-js";

/*
 * Whether a key reads a stored value, as the key check asks it (#12874).
 *
 * SaltedAES.decrypt reads a wrong key's value as "" most of the time - its
 * padding byte is not checked - and otherwise throws "Malformed UTF-8 data"
 * or answers garbage, so it cannot tell a wrong key from an empty value.
 * decryptStrict can: whole blocks, the padding OpenSSL checks, and UTF-8,
 * or null. Every value OneUptime wrote reads with its own key - crypto-js's
 * from before #12170 too - and none with another.
 */

const RIGHT_KEY: string = "right-key";

// Written once with RIGHT_KEY, so what another key reads of it is fixed.
const SMTP_PASSWORD: string = "smtp-password";
const SMTP_PASSWORD_CIPHERTEXT: string =
  "U2FsdGVkX1/932khQ76vKEDlpBEyKKqv/2G5r1IB0oY=";

const WRONG_KEYS: Array<string> = Array.from(
  { length: 400 },
  (_value: unknown, index: number): string => {
    return `wrong-key-${index}`;
  },
);

describe("SaltedAES.decryptStrict", () => {
  test("reads what encrypt wrote with the same passphrase: short, long and unicode", () => {
    const passphrase: Buffer = SaltedAES.passphraseOf(RIGHT_KEY);

    for (const text of [
      "x",
      SMTP_PASSWORD,
      "a".repeat(5000),
      "héllo wörld 🚀 — ünïcodé",
      "0123456789abcdef",
    ]) {
      expect(
        SaltedAES.decryptStrict(
          SaltedAES.encrypt(text, passphrase),
          passphrase,
        ),
      ).toBe(text);
    }

    expect(SaltedAES.decryptStrict(SMTP_PASSWORD_CIPHERTEXT, passphrase)).toBe(
      SMTP_PASSWORD,
    );
  });

  test("reads what crypto-js wrote before #12170, with the key it wrote it with", () => {
    const passphrase: string = CryptoJS.SHA256(RIGHT_KEY).toString();

    for (const text of [SMTP_PASSWORD, "a".repeat(300), "ünïcodé 🚀"]) {
      const written: string = CryptoJS.AES.encrypt(text, passphrase).toString();

      expect(
        SaltedAES.decryptStrict(written, SaltedAES.passphraseOf(RIGHT_KEY)),
      ).toBe(text);
    }
  });

  test("reads nothing with another key, where decrypt mostly reads an empty string", () => {
    let readAsEmpty: number = 0;

    for (const key of WRONG_KEYS) {
      const passphrase: Buffer = SaltedAES.passphraseOf(key);

      expect(
        SaltedAES.decryptStrict(SMTP_PASSWORD_CIPHERTEXT, passphrase),
      ).toBeNull();

      try {
        if (SaltedAES.decrypt(SMTP_PASSWORD_CIPHERTEXT, passphrase) === "") {
          readAsEmpty++;
        }
      } catch {
        // "Malformed UTF-8 data": the other way decrypt answers a wrong key.
      }
    }

    // Why the check needs decryptStrict: most wrong keys read as "".
    expect(readAsEmpty).toBeGreaterThan(WRONG_KEYS.length / 2);
  });

  test("reads nothing that is not a whole ciphertext", () => {
    const passphrase: Buffer = SaltedAES.passphraseOf(RIGHT_KEY);
    const data: Buffer = Buffer.from(SMTP_PASSWORD_CIPHERTEXT, "base64");

    for (const text of [
      "",
      "not a ciphertext",
      SMTP_PASSWORD,
      // The header and salt with no ciphertext.
      data.subarray(0, 16).toString("base64"),
      // A block cut short.
      data.subarray(0, data.length - 1).toString("base64"),
      // No "Salted__" header.
      data.subarray(8).toString("base64"),
      // Base64 encrypt never writes: a line break, spaces, URL-safe letters.
      `${SMTP_PASSWORD_CIPHERTEXT.slice(0, 20)}\n${SMTP_PASSWORD_CIPHERTEXT.slice(20)}`,
      ` ${SMTP_PASSWORD_CIPHERTEXT}`,
      SMTP_PASSWORD_CIPHERTEXT.replace(/\+/g, "-").replace(/\//g, "_"),
      SMTP_PASSWORD_CIPHERTEXT.replace(/[=]+$/, ""),
    ]) {
      expect({ text, read: SaltedAES.decryptStrict(text, passphrase) }).toEqual(
        { text, read: null },
      );
    }

    expect(
      SaltedAES.decryptStrict(undefined as unknown as string, passphrase),
    ).toBeNull();
  });

  test("reads an empty value as empty: what a key check counts as unread", () => {
    const passphrase: Buffer = SaltedAES.passphraseOf(RIGHT_KEY);

    expect(
      SaltedAES.decryptStrict(SaltedAES.encrypt("", passphrase), passphrase),
    ).toBe("");
  });
});

describe("Encryption.readsWith", () => {
  test("reads a value with ENCRYPTION_SECRET, or with the secret given", async () => {
    const stored: string = await Encryption.encrypt("api-token");

    expect(Encryption.readsWith(stored)).toBe("api-token");
    expect(Encryption.readsWith(stored, EncryptionSecret.toString())).toBe(
      "api-token",
    );
    expect(Encryption.readsWith(stored, "another secret")).toBeNull();
    expect(Encryption.readsWith(SMTP_PASSWORD_CIPHERTEXT, RIGHT_KEY)).toBe(
      SMTP_PASSWORD,
    );
    expect(Encryption.readsWith(SMTP_PASSWORD_CIPHERTEXT)).toBeNull();
  });

  test("is null for no ciphertext, and never throws", () => {
    for (const value of [undefined, null, "", "plain text", "U2FsdGVkX1"]) {
      expect(Encryption.readsWith(value)).toBeNull();
    }
  });

  test("keeps the passphrases of a few secrets, and stays right past them", () => {
    for (let round: number = 0; round < 3; round++) {
      for (const key of WRONG_KEYS.slice(0, 10)) {
        expect(Encryption.readsWith(SMTP_PASSWORD_CIPHERTEXT, key)).toBeNull();
      }

      expect(Encryption.readsWith(SMTP_PASSWORD_CIPHERTEXT, RIGHT_KEY)).toBe(
        SMTP_PASSWORD,
      );
    }
  });
});

describe("Encryption.readsCheckValue", () => {
  test("true when the value decrypts to the text, false when not, null when there is none", async () => {
    const checkValue: string = await Encryption.encrypt("known text");

    expect(
      Encryption.readsCheckValue({ checkValue, checkText: "known text" }),
    ).toBe(true);
    expect(
      Encryption.readsCheckValue({ checkValue, checkText: "another text" }),
    ).toBe(false);
    expect(
      Encryption.readsCheckValue({
        checkValue,
        checkText: "known text",
        secret: "another secret",
      }),
    ).toBe(false);
    expect(
      Encryption.readsCheckValue({
        checkValue: "U2FsdGVkX19vdGhlcnNlY3JldA==",
        checkText: "known text",
      }),
    ).toBe(false);

    for (const missing of [undefined, null, ""]) {
      expect(
        Encryption.readsCheckValue({
          checkValue: missing,
          checkText: "known text",
        }),
      ).toBeNull();
    }
  });
});

describe("readsBackupEncryption (moved from the Enterprise restore preview)", () => {
  test("answers whether a backup's encryption check reads with ENCRYPTION_SECRET", async () => {
    expect(
      await readsBackupEncryption(
        await Encryption.encrypt(BACKUP_ENCRYPTION_CHECK_TEXT),
      ),
    ).toBe(true);
    expect(
      await readsBackupEncryption(
        SaltedAES.encrypt(
          BACKUP_ENCRYPTION_CHECK_TEXT,
          SaltedAES.passphraseOf("the old installation's key"),
        ),
      ),
    ).toBe(false);
    expect(await readsBackupEncryption("U2FsdGVkX19vdGhlcnNlY3JldA==")).toBe(
      false,
    );
    expect(await readsBackupEncryption(undefined)).toBeNull();
  });
});
