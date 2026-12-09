import KeyOfCiphertext, {
  CiphertextKey,
  CiphertextReading,
  isPlausibleText,
} from "../../../../Server/Utils/EncryptionSecretRotation/KeyOfCiphertext";
import SaltedAES from "../../../../Server/Utils/SaltedAES";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * Which of two keys wrote a value, while ENCRYPTION_SECRET is rotated
 * (#12875): the one that reads it strictly, and, when both do, the one that
 * reads it as text.
 */

const CURRENT: Buffer = SaltedAES.passphraseOf("the-new-key");
const PREVIOUS: Buffer = SaltedAES.passphraseOf("the-old-key");
const OTHER: Buffer = SaltedAES.passphraseOf("some-other-key");

const VALUES: Array<string> = [
  "smtp-password",
  "x",
  "a".repeat(3000),
  "-----BEGIN PRIVATE KEY-----\nMIIEvQ\n-----END PRIVATE KEY-----\n",
  "héllo wörld 🚀",
];

describe("KeyOfCiphertext.read", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("reads a value the current key wrote as the current key's", () => {
    for (const value of VALUES) {
      expect(
        KeyOfCiphertext.read({
          ciphertext: SaltedAES.encrypt(value, CURRENT),
          current: CURRENT,
          previous: PREVIOUS,
        }),
      ).toEqual({ key: CiphertextKey.Current, text: value });
    }
  });

  test("reads a value the previous key wrote as the previous key's", () => {
    for (const value of VALUES) {
      expect(
        KeyOfCiphertext.read({
          ciphertext: SaltedAES.encrypt(value, PREVIOUS),
          current: CURRENT,
          previous: PREVIOUS,
        }),
      ).toEqual({ key: CiphertextKey.Previous, text: value });
    }
  });

  test("reads a value a third key wrote, or no ciphertext at all, as neither's", () => {
    for (const ciphertext of [
      SaltedAES.encrypt("smtp-password", OTHER),
      "not a ciphertext",
      "",
    ]) {
      expect(
        KeyOfCiphertext.read({
          ciphertext,
          current: CURRENT,
          previous: PREVIOUS,
        }),
      ).toEqual({ key: CiphertextKey.Neither, text: null });
    }
  });

  test("tells 2,000 values of each key apart, none taken for the other's", () => {
    for (let index: number = 0; index < 2000; index++) {
      const value: string = `credential-${index}`;

      expect(
        KeyOfCiphertext.read({
          ciphertext: SaltedAES.encrypt(value, PREVIOUS),
          current: CURRENT,
          previous: PREVIOUS,
        }).key,
      ).toBe(CiphertextKey.Previous);

      expect(
        KeyOfCiphertext.read({
          ciphertext: SaltedAES.encrypt(value, CURRENT),
          current: CURRENT,
          previous: PREVIOUS,
        }).key,
      ).toBe(CiphertextKey.Current);
    }
  });

  test("when both keys read a value, takes the one that reads it as text", () => {
    const readings: Map<Buffer, string> = new Map<Buffer, string>([
      [CURRENT, "\u0001\u0007garbage"],
      [PREVIOUS, "smtp-password"],
    ]);

    jest
      .spyOn(SaltedAES, "decryptStrict")
      .mockImplementation(
        (_text: string, passphrase: Buffer): string | null => {
          return readings.get(passphrase) ?? null;
        },
      );

    expect(
      KeyOfCiphertext.read({
        ciphertext: "U2FsdGVkX1-anything",
        current: CURRENT,
        previous: PREVIOUS,
      }),
    ).toEqual({ key: CiphertextKey.Previous, text: "smtp-password" });

    readings.set(CURRENT, "smtp-password");
    readings.set(PREVIOUS, "\u0002garbage");

    expect(
      KeyOfCiphertext.read({
        ciphertext: "U2FsdGVkX1-anything",
        current: CURRENT,
        previous: PREVIOUS,
      }),
    ).toEqual({ key: CiphertextKey.Current, text: "smtp-password" });
  });

  test("when both keys read a value as text, says so, with the current key's text", () => {
    jest
      .spyOn(SaltedAES, "decryptStrict")
      .mockImplementation(
        (_text: string, passphrase: Buffer): string | null => {
          return passphrase === CURRENT ? "one" : "two";
        },
      );

    const reading: CiphertextReading = KeyOfCiphertext.read({
      ciphertext: "U2FsdGVkX1-anything",
      current: CURRENT,
      previous: PREVIOUS,
    });

    expect(reading).toEqual({ key: CiphertextKey.Both, text: "one" });
  });
});

/*
 * What OneUptime reads a value as while ENCRYPTION_SECRET_PREVIOUS is set
 * (Encryption.decrypt): read's text, with the current key tried first and
 * the previous one only when the current one does not read it as text.
 */
describe("KeyOfCiphertext.textOf", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("reads what either key wrote, and nothing a third key wrote", () => {
    for (const value of VALUES) {
      for (const key of [CURRENT, PREVIOUS]) {
        expect(
          KeyOfCiphertext.textOf({
            ciphertext: SaltedAES.encrypt(value, key),
            current: CURRENT,
            previous: PREVIOUS,
          }),
        ).toBe(value);
      }
    }

    expect(
      KeyOfCiphertext.textOf({
        ciphertext: SaltedAES.encrypt("smtp-password", OTHER),
        current: CURRENT,
        previous: PREVIOUS,
      }),
    ).toBeNull();
  });

  test("tries the previous key only when the current one does not read the value as text", () => {
    const tried: Array<Buffer> = [];

    jest
      .spyOn(SaltedAES, "decryptStrict")
      .mockImplementation(
        (_text: string, passphrase: Buffer): string | null => {
          tried.push(passphrase);
          return passphrase === CURRENT ? "smtp-password" : null;
        },
      );

    expect(
      KeyOfCiphertext.textOf({
        ciphertext: "U2FsdGVkX1-anything",
        current: CURRENT,
        previous: PREVIOUS,
      }),
    ).toBe("smtp-password");
    expect(tried).toEqual([CURRENT]);
  });

  test("gives the text read gives, whichever key wrote it", () => {
    const cases: Array<[string | null, string | null]> = [
      ["\u0001garbage", "smtp-password"],
      ["smtp-password", "\u0002garbage"],
      ["one", "two"],
      [null, "smtp-password"],
      ["\u0001garbage", null],
      ["\u0001garbage", "\u0002garbage"],
      [null, null],
    ];

    for (const [current, previous] of cases) {
      jest.restoreAllMocks();
      jest
        .spyOn(SaltedAES, "decryptStrict")
        .mockImplementation(
          (_text: string, passphrase: Buffer): string | null => {
            return passphrase === CURRENT ? current : previous;
          },
        );

      const data: { ciphertext: string; current: Buffer; previous: Buffer } = {
        ciphertext: "U2FsdGVkX1-anything",
        current: CURRENT,
        previous: PREVIOUS,
      };

      expect(KeyOfCiphertext.textOf(data)).toBe(
        KeyOfCiphertext.read(data).text,
      );
    }
  });
});

describe("isPlausibleText", () => {
  test("takes text, line breaks and tabs, and refuses control characters", () => {
    expect(isPlausibleText("smtp-password")).toBe(true);
    expect(isPlausibleText("line one\r\nline two\tend")).toBe(true);
    expect(isPlausibleText("héllo 🚀")).toBe(true);
    expect(isPlausibleText("")).toBe(true);
    expect(isPlausibleText("a\u0000b")).toBe(false);
    expect(isPlausibleText("\u001b[31m")).toBe(false);
    expect(isPlausibleText("del\u007f")).toBe(false);
  });
});
