import SaltedAES, {
  MALFORMED_UTF8_MESSAGE,
} from "../../../Server/Utils/SaltedAES";
import Encryption from "../../../Server/Utils/Encryption";
import { EncryptionSecret } from "../../../Server/EnvironmentConfig";
import { ENCRYPTED_VALUE_PREFIX } from "../../../Types/Database/EncryptedValue";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import CryptoJS from "crypto-js";
import { SpyInstance } from "jest-mock";

/*
 * Server/Utils/SaltedAES against crypto-js 4.2.0 itself (#12170).
 *
 * Encryption ran crypto-js until #12170, so every value stored before then
 * is what crypto-js's AES.encrypt(text, SHA-256 hex of the secret) wrote,
 * and what crypto-js's AES.decrypt answered for a stored value is what a
 * read got. crypto-js stays here alone, as the reference:
 *
 *   - the values it wrote, fixed below as it wrote them, read back;
 *   - random text both ways: what crypto-js writes, SaltedAES reads, and
 *     what SaltedAES writes, crypto-js reads;
 *   - the same answer as crypto-js for what is not a value it wrote under
 *     this secret: another secret's values, bytes that are not UTF-8, base64
 *     it read leniently, and values cut short - every text crypto-js
 *     answered the same way twice;
 *   - a text without the "Salted__" header, which crypto-js answered at
 *     random, always throws "Malformed UTF-8 data";
 *   - and a call costs a fifth of what it did, or less.
 */

const FIXTURE_SECRET: string =
  "the ENCRYPTION_SECRET of the crypto-js fixtures (#12170)";
const OTHER_SECRET: string = "another ENCRYPTION_SECRET (#12170)";

interface Fixture {
  plaintext: string;
  ciphertext: string;
}

// Written by crypto-js 4.2.0 as Encryption did before #12170, under FIXTURE_SECRET.
const CRYPTO_JS_FIXTURES: Array<Fixture> = [
  {
    plaintext: "tok_0123456789abcdefghijklmnopqr",
    ciphertext:
      "U2FsdGVkX18/kAtsrT0tpnaczzX1t77oOXfsZty9C9EdBa16FUtkMALFYBkfXP/EImh+5VZPqdeSCEzVzVgF6A==",
  },
  {
    plaintext: "a",
    ciphertext: "U2FsdGVkX1+8YIe+MxzCPZQpYHtuTgft9k72qZDu7fM=",
  },
  {
    plaintext: "fifteen bytes!!",
    ciphertext: "U2FsdGVkX19dzEc20Sl5jQxA4rclc8hNefldK9VEnsk=",
  },
  {
    plaintext: "exactly 16 bytes",
    ciphertext:
      "U2FsdGVkX19wiCPViWx8/e99vNfPlGlfSHQcHgIFqlfUFkDj5l/xC964cQjGLSC4",
  },
  {
    plaintext: "seventeen bytes!!",
    ciphertext:
      "U2FsdGVkX18KMcLzzlhcRknrvxFe8EKLrtykSuXr3T2fyY4YDOiEoa3BKLlL/kKf",
  },
  {
    plaintext: "héllo wörld — ünïcodé 漢字 🎉🚀",
    ciphertext:
      "U2FsdGVkX1/Ioha6x21dROV5OLwQNcwr3HFiZkVpqxZOvbIZXPvIVt5pJyCojZnWjurmfRvcqO8cycWM19UR0A==",
  },
  {
    plaintext: "﻿starts with a byte order mark",
    ciphertext:
      "U2FsdGVkX19Su76egU35CtHIl+GKZvxKudx0Kqx/XvaDPVxCZfmj4g4Sqm7Wkle4nCrDlhN6c5L48Pp6NFfzHQ==",
  },
  {
    plaintext: "a NUL\u0000inside",
    ciphertext: "U2FsdGVkX19HOhdGvD0lBrLuzJ9FKNacTj54hDPa0zE=",
  },
  {
    plaintext: '{"apiKey":"abc-123","nested":{"value":42}}',
    ciphertext:
      "U2FsdGVkX1/Pv591Zsk+b1073uxPl7mv0KOauZOA4E7xrDlM0MN18im2T7iHuYDqwRbGxTWnDP0d2UM8Iypo0A==",
  },
  {
    plaintext:
      "-----BEGIN PRIVATE KEY-----\nMIIBVQIBADANBgkqhkiG9w0BAQEFAASCAT8wggE7AgEAAkEAq7BFUpkGp3+LQmlQ\n-----END PRIVATE KEY-----\n",
    ciphertext:
      "U2FsdGVkX18Y8yV0eaOQZVSj2zV0bGz8JtfjNpJXKKZWlnZJaYQ8dIGK/kvrIZbaaFeCRxzcHtvCnzd6Xowl8tc1YHc1DMBny9wsWthGFfoQJ7k1T2TcZRVAJg0gTl/BelixhaeVo2cmjkywrYGxVe0YCHjgC4E58MINNnlvCplWBuC4+gzaKp2s26VO5y5j",
  },
  {
    plaintext: "100% + %41 %%",
    ciphertext: "U2FsdGVkX183tXtT/BFe3+PhT6eglG2QIt3EJqlDo7g=",
  },
  {
    plaintext: "\r\n\t tabs, CRLF and trailing spaces   ",
    ciphertext:
      "U2FsdGVkX1877l2jo15BcXraIxE6m6Mi0bIict1u1kSqIMSSV/DIf2qOcLiqcN5K9Rfr1NarFASbCOp03Pbevg==",
  },
  {
    plaintext: "x".repeat(300),
    ciphertext:
      "U2FsdGVkX1/PMA0aIbrbdR3/oqf/iC+wyVQUIT4/6bEaL8RiBY4X3ggdondbBO4BX80OtuDRIvhCsENLJeWV9LWv8e+RaawA3nPzVzS+quKoFCI0WRya23oTU4JkGlj/8OUbv9Bfle4HIbQkB0mG3u1WGFr/DCuagGrqVmEdLyGgAerQKTBwtbD4hIl/LXoy+b5vTD36fyl8bJVpr482S7P7ajS3UPbcKQEKg34aba8+9orZTCLScbMGpGc8JqfhXBbjB7LvzcqagfszqzpW9YxqY+OltnczTMyiCRzbH2d2wGVYJCQ3f+5jagnW4dhQiI+OZjfrHr+ZrDWFanW8MsSZuUVZ+UxMku361UTk7XB4aJEUKn+qtbDlIWjhtwyLXLSvUu82EkeI+8KSF32QG+GC/Y3tLdyvdPqZL0Pcm6k=",
  },
];

type Outcome = { value: string } | { error: string };

const MALFORMED: Outcome = { error: `Error: ${MALFORMED_UTF8_MESSAGE}` };

/*
 * Values crypto-js wrote under FIXTURE_SECRET, and what crypto-js answered
 * for each under OTHER_SECRET: one of each answer it gives.
 */
const CRYPTO_JS_ANSWERS_UNDER_ANOTHER_SECRET: Array<{
  ciphertext: string;
  answer: Outcome;
}> = [
  {
    ciphertext: "U2FsdGVkX18MEPa+fZ/9D9k24gHIUyPe/zjQtS7bsfI=",
    answer: { value: "" },
  },
  {
    ciphertext: "U2FsdGVkX1/hhjZoFpd72NsqFsGCP/zrAJ7Kc+pOb+g=",
    answer: MALFORMED,
  },
  {
    ciphertext: "U2FsdGVkX18ssk3YK/RKdmzOmt+d1IrEpTVLH7jmu6I=",
    answer: { value: "r0" },
  },
];

// Encryption before #12170, call for call.
function cryptoJsEncrypt(text: string, secret: string): string {
  return CryptoJS.AES.encrypt(
    text,
    CryptoJS.SHA256(secret).toString(),
  ).toString();
}

function cryptoJsDecrypt(text: string, secret: string): string {
  return CryptoJS.AES.decrypt(
    text,
    CryptoJS.SHA256(secret).toString(),
  ).toString(CryptoJS.enc.Utf8);
}

function nativeEncrypt(text: string, secret: string): string {
  return SaltedAES.encrypt(text, SaltedAES.passphraseOf(secret));
}

function nativeDecrypt(text: string, secret: string): string {
  return SaltedAES.decrypt(text, SaltedAES.passphraseOf(secret));
}

// What a call answered: its value, or the error it threw (by name: realms differ).
function outcomeOf(call: () => string): Outcome {
  try {
    return { value: call() };
  } catch (error) {
    const thrown: { name?: unknown; message?: unknown } = error as {
      name?: unknown;
      message?: unknown;
    };

    return { error: `${String(thrown.name)}: ${String(thrown.message)}` };
  }
}

/*
 * Whether crypto-js read OpenSSL's "Salted__" header in `text` - as its
 * OpenSSL formatter decides it. Without it crypto-js decrypted with a key
 * from a random salt, and its answer was random.
 */
function cryptoJsReadsTheHeader(text: string): boolean {
  const words: Array<number> = CryptoJS.enc.Base64.parse(text).words;

  return words[0] === 0x53616c74 && words[1] === 0x65645f5f;
}

/*
 * What SaltedAES must answer for `text` under `secret`: crypto-js's answer
 * where crypto-js read the header, "Malformed UTF-8 data" where it did not.
 */
function expectCryptoJsAnswer(text: string, secret: string): void {
  const expected: Outcome = cryptoJsReadsTheHeader(text)
    ? outcomeOf(() => {
        return cryptoJsDecrypt(text, secret);
      })
    : MALFORMED;

  expect({
    text,
    answer: outcomeOf(() => {
      return nativeDecrypt(text, secret);
    }),
  }).toEqual({ text, answer: expected });
}

// A small seeded generator, so a failure reproduces.
function seededRandom(seed: number): () => number {
  let state: number = seed >>> 0;

  return (): number => {
    state = (state + 0x6d2b79f5) >>> 0;
    let mixed: number = state;
    mixed = Math.imul(mixed ^ (mixed >>> 15), mixed | 1);
    mixed ^= mixed + Math.imul(mixed ^ (mixed >>> 7), mixed | 61);
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;
  };
}

function pick<T>(random: () => number, items: Array<T>): T {
  return items[Math.floor(random() * items.length)]!;
}

// Every length of UTF-8 sequence, and no lone surrogate.
const CODE_POINT_RANGES: Array<[number, number]> = [
  [0x00, 0x7f],
  [0x80, 0x7ff],
  [0x800, 0xd7ff],
  [0xe000, 0xffff],
  [0x10000, 0x10ffff],
];

const AWKWARD_CHARACTERS: Array<string> = [
  "﻿",
  "\u0000",
  "%",
  "%25",
  "�",
  "￿",
  "=",
  "\r\n",
  "+",
  "/",
];

function randomText(random: () => number, maxLength: number): string {
  const length: number = 1 + Math.floor(random() * maxLength);
  let text: string = "";

  for (let index: number = 0; index < length; index++) {
    if (random() < 0.1) {
      text += pick(random, AWKWARD_CHARACTERS);
      continue;
    }

    const [low, high]: [number, number] = pick(random, CODE_POINT_RANGES);
    text += String.fromCodePoint(low + Math.floor(random() * (high - low + 1)));
  }

  return text;
}

// Characters crypto-js's base64 parser does not know.
const NOT_BASE64: Array<string> = [
  " ",
  "\n",
  "-",
  "_",
  ".",
  "*",
  "é",
  "🎉",
  "\u0000",
];

const BASE64_ALPHABET: string =
  "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

// A value as something between its writer and its reader might have changed it.
function mutate(random: () => number, text: string): string {
  const at: number = Math.floor(random() * (text.length + 1));

  switch (Math.floor(random() * 7)) {
    case 0: {
      // Its padding gone.
      let end: number = text.length;
      while (end > 0 && text[end - 1] === "=") {
        end--;
      }
      return text.slice(0, end);
    }
    case 1:
      // Something after it.
      return text + pick(random, [...NOT_BASE64, "=", "QQ", "A", "=junk"]);
    case 2:
      return text.slice(0, at) + pick(random, NOT_BASE64) + text.slice(at);
    case 3:
      return text.slice(0, at) + pick(random, NOT_BASE64) + text.slice(at + 1);
    case 4:
      return text.slice(0, at);
    case 5:
      return text.slice(0, at) + text.slice(at + 1);
    default:
      return (
        text.slice(0, at) +
        pick(random, BASE64_ALPHABET.split("")) +
        text.slice(at + 1)
      );
  }
}

describe("SaltedAES reads and writes what crypto-js did (#12170)", () => {
  test("the passphrase is crypto-js's SHA-256 of the secret, in hex", () => {
    for (const secret of [
      "secret",
      "please-change-this-to-random-value",
      " padded with spaces ",
      "",
      "sécret — 漢字 🎉",
      FIXTURE_SECRET,
      "x".repeat(10000),
    ]) {
      expect(SaltedAES.passphraseOf(secret).toString("utf8")).toBe(
        CryptoJS.SHA256(secret).toString(),
      );
    }
  });

  test("decrypts every value crypto-js wrote, fixed here as it wrote them", () => {
    for (const fixture of CRYPTO_JS_FIXTURES) {
      expect(nativeDecrypt(fixture.ciphertext, FIXTURE_SECRET)).toBe(
        fixture.plaintext,
      );
    }
  });

  test("answers crypto-js's values under another secret as crypto-js did: '', 'Malformed UTF-8 data', or a few characters of garbage", () => {
    for (const {
      ciphertext,
      answer,
    } of CRYPTO_JS_ANSWERS_UNDER_ANOTHER_SECRET) {
      expect(
        outcomeOf(() => {
          return nativeDecrypt(ciphertext, OTHER_SECRET);
        }),
      ).toEqual(answer);
      expect(
        outcomeOf(() => {
          return cryptoJsDecrypt(ciphertext, OTHER_SECRET);
        }),
      ).toEqual(answer);
    }
  });

  test("writes the format crypto-js wrote: the same prefix and the same length", () => {
    for (const fixture of CRYPTO_JS_FIXTURES) {
      const written: string = nativeEncrypt(fixture.plaintext, FIXTURE_SECRET);

      expect(written.startsWith(ENCRYPTED_VALUE_PREFIX)).toBe(true);
      expect(written).toHaveLength(fixture.ciphertext.length);
      expect(Buffer.from(written, "base64").toString("base64")).toBe(written);
      expect(cryptoJsDecrypt(written, FIXTURE_SECRET)).toBe(fixture.plaintext);
    }
  });

  test("every value has a salt of its own", () => {
    const written: Set<string> = new Set();

    for (let index: number = 0; index < 200; index++) {
      written.add(nativeEncrypt("the same value", FIXTURE_SECRET));
    }

    expect(written.size).toBe(200);
  });

  test("reads what crypto-js writes, and crypto-js reads what it writes, over random UTF-8", () => {
    const random: () => number = seededRandom(12170);

    for (let round: number = 0; round < 1500; round++) {
      const text: string = randomText(random, round % 100 === 0 ? 3000 : 80);

      expect(
        nativeDecrypt(cryptoJsEncrypt(text, FIXTURE_SECRET), FIXTURE_SECRET),
      ).toBe(text);
      expect(
        cryptoJsDecrypt(nativeEncrypt(text, FIXTURE_SECRET), FIXTURE_SECRET),
      ).toBe(text);
    }
  });

  test("answers every value under another secret exactly as crypto-js does", () => {
    const random: () => number = seededRandom(5170);
    const answers: Set<string> = new Set();

    for (let round: number = 0; round < 3000; round++) {
      const ciphertext: string = cryptoJsEncrypt(
        randomText(random, 60),
        FIXTURE_SECRET,
      );
      const answer: Outcome = outcomeOf(() => {
        return cryptoJsDecrypt(ciphertext, OTHER_SECRET);
      });

      expect(
        outcomeOf(() => {
          return nativeDecrypt(ciphertext, OTHER_SECRET);
        }),
      ).toEqual(answer);
      answers.add(
        "error" in answer ? "throws" : answer.value ? "garbage" : "empty",
      );
    }

    // Each way crypto-js answers a wrong secret came up.
    expect([...answers].sort()).toEqual(["empty", "garbage", "throws"]);
  });

  test("answers bytes that are not UTF-8 exactly as crypto-js does", () => {
    const sequences: Array<string> = [
      "c080", // an overlong NUL
      "e08080", // an overlong, three bytes
      "f0808080", // an overlong, four bytes
      "eda080", // a surrogate, D800
      "edbfbf", // a surrogate, DFFF
      "f4908080", // past U+10FFFF
      "f5", // a byte UTF-8 never uses
      "ff",
      "80", // a continuation byte alone
      "e282", // a sequence cut short
      "61e2", // the same, after a letter
      "efbbbf61", // a byte order mark
      "00", // NUL
      "f09f8e89", // an emoji, four bytes
      "2541", // "%A"
      "c3a9", // "é"
      "f48fbfbf", // U+10FFFF
    ];
    const random: () => number = seededRandom(8);

    for (let round: number = 0; round < 1000; round++) {
      const length: number = 1 + Math.floor(random() * 24);
      let hex: string = "";

      for (let index: number = 0; index < length; index++) {
        hex += Math.floor(random() * 256)
          .toString(16)
          .padStart(2, "0");
      }

      sequences.push(hex);
    }

    for (const hex of sequences) {
      const ciphertext: string = CryptoJS.AES.encrypt(
        CryptoJS.enc.Hex.parse(hex),
        CryptoJS.SHA256(FIXTURE_SECRET).toString(),
      ).toString();

      expect({
        hex,
        answer: outcomeOf(() => {
          return nativeDecrypt(ciphertext, FIXTURE_SECRET);
        }),
      }).toEqual({
        hex,
        answer: outcomeOf(() => {
          return cryptoJsDecrypt(ciphertext, FIXTURE_SECRET);
        }),
      });
    }
  });

  test("reads a value cut short at every length as crypto-js did", () => {
    for (const fixture of CRYPTO_JS_FIXTURES.slice(0, 6)) {
      for (
        let length: number = 0;
        length <= fixture.ciphertext.length;
        length++
      ) {
        const cut: string = fixture.ciphertext.slice(0, length);

        if (!cut) {
          continue;
        }

        expectCryptoJsAnswer(cut, FIXTURE_SECRET);
        expectCryptoJsAnswer(cut, OTHER_SECRET);
      }
    }
  });

  test("reads base64 as leniently as crypto-js did: no padding, anything after it, characters outside the alphabet", () => {
    const fixture: Fixture = CRYPTO_JS_FIXTURES[0]!;
    const unpadded: string = fixture.ciphertext.slice(
      0,
      fixture.ciphertext.indexOf("="),
    );

    // The text itself, where crypto-js read it whole.
    for (const lenient of [
      unpadded,
      `${fixture.ciphertext}\n`,
      `${fixture.ciphertext}=`,
      `${fixture.ciphertext} and anything after the padding`,
      `${unpadded}=garbage`,
    ]) {
      expect(nativeDecrypt(lenient, FIXTURE_SECRET)).toBe(fixture.plaintext);
      expect(cryptoJsDecrypt(lenient, FIXTURE_SECRET)).toBe(fixture.plaintext);
    }

    // And crypto-js's answer, whatever it was, for any change to a value.
    const random: () => number = seededRandom(64);

    for (let round: number = 0; round < 3000; round++) {
      let text: string = pick(random, CRYPTO_JS_FIXTURES).ciphertext;
      const changes: number = 1 + Math.floor(random() * 3);

      for (let change: number = 0; change < changes; change++) {
        text = mutate(random, text);
      }

      if (!text) {
        continue;
      }

      expectCryptoJsAnswer(text, FIXTURE_SECRET);
    }
  });

  test("a text without the Salted__ header always throws 'Malformed UTF-8 data', where crypto-js answered at random", () => {
    const headerless: Array<string> = [
      "plaintext written before the column was encrypted",
      '{"_type":"HashedString","value":"U2FsdGVkX1+8YIe+MxzCPZQpYHtuTgft9k72qZDu7fM="}',
      Buffer.from("not the header, but 32 bytes long").toString("base64"),
      "U2FsdGVkX0", // "Salted" and the start of another byte
      "U2FsdGVk",
      "=U2FsdGVkX1+8YIe+MxzCPZQpYHtuTgft9k72qZDu7fM=",
    ];

    for (const text of headerless) {
      expect(cryptoJsReadsTheHeader(text)).toBe(false);

      for (let read: number = 0; read < 3; read++) {
        expect(
          outcomeOf(() => {
            return nativeDecrypt(text, FIXTURE_SECRET);
          }),
        ).toEqual(MALFORMED);
      }
    }

    // crypto-js answered the same text differently from one read to the next.
    const answers: Set<string> = new Set();

    for (let read: number = 0; read < 200; read++) {
      answers.add(
        JSON.stringify(
          outcomeOf(() => {
            return cryptoJsDecrypt(headerless[2]!, FIXTURE_SECRET);
          }),
        ),
      );
    }

    expect(answers.size).toBeGreaterThan(1);
  });

  test("refuses a lone surrogate, in a value or in a secret, as crypto-js did", () => {
    for (const text of ["\ud800", "a\udc00b", "\udbff", "🎉\ud83c"]) {
      const expected: Outcome = { error: "URIError: URI malformed" };

      expect(
        outcomeOf(() => {
          return cryptoJsEncrypt(text, FIXTURE_SECRET);
        }),
      ).toEqual(expected);
      expect(
        outcomeOf(() => {
          return nativeEncrypt(text, FIXTURE_SECRET);
        }),
      ).toEqual(expected);
      expect(
        outcomeOf(() => {
          return CryptoJS.SHA256(text).toString();
        }),
      ).toEqual(expected);
      expect(
        outcomeOf(() => {
          return SaltedAES.passphraseOf(text).toString("hex");
        }),
      ).toEqual(expected);
    }
  });
});

describe("Encryption, on this server's ENCRYPTION_SECRET (#12170)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("decrypts what crypto-js encrypted, and crypto-js decrypts what it encrypts", async () => {
    const secret: string = EncryptionSecret.toString();

    for (const { plaintext } of CRYPTO_JS_FIXTURES) {
      expect(await Encryption.decrypt(cryptoJsEncrypt(plaintext, secret))).toBe(
        plaintext,
      );
      expect(cryptoJsDecrypt(await Encryption.encrypt(plaintext), secret)).toBe(
        plaintext,
      );
    }
  });

  test("hashes the secret once, and again only when the secret is another", async () => {
    const secret: string = EncryptionSecret.toString();
    Reflect.set(Encryption, "passphrase", null);
    const passphraseOf: SpyInstance<typeof SaltedAES.passphraseOf> = jest.spyOn(
      SaltedAES,
      "passphraseOf",
    );

    for (let call: number = 0; call < 50; call++) {
      await Encryption.decrypt(await Encryption.encrypt(`value ${call}`));
    }

    expect(passphraseOf).toHaveBeenCalledTimes(1);

    try {
      EncryptionSecret.id = OTHER_SECRET;
      const written: string = await Encryption.encrypt("under another secret");

      expect(passphraseOf).toHaveBeenCalledTimes(2);
      expect(cryptoJsDecrypt(written, OTHER_SECRET)).toBe(
        "under another secret",
      );
    } finally {
      EncryptionSecret.id = secret;
    }

    expect(
      cryptoJsDecrypt(await Encryption.encrypt("back on the first"), secret),
    ).toBe("back on the first");
    expect(passphraseOf).toHaveBeenCalledTimes(3);
  });

  /*
   * The acceptance criterion: at least 5x faster per call than Encryption
   * was. "Before" is crypto-js as Encryption called it, SHA-256 of the
   * secret included; "after" is Encryption itself, awaited as its callers
   * await it. Both run here, in turns, so a busy machine slows both.
   */
  test("encrypts and decrypts at least 5x faster per call than crypto-js did", async () => {
    const secret: string = EncryptionSecret.toString();

    async function microsecondsPerCall(
      call: () => unknown | Promise<unknown>,
    ): Promise<number> {
      const calls: number = 300;
      const rounds: Array<number> = [];

      for (let round: number = 0; round < 7; round++) {
        const start: bigint = process.hrtime.bigint();

        for (let index: number = 0; index < calls; index++) {
          await call();
        }

        rounds.push(Number(process.hrtime.bigint() - start) / calls / 1000);
      }

      // The median round, after the first (warming up).
      return rounds.slice(1).sort((a: number, b: number) => {
        return a - b;
      })[3]!;
    }

    for (const value of [
      "tok_0123456789abcdefghijklmnopqr",
      JSON.stringify({ type: "service_account", privateKey: "k".repeat(2000) }),
    ]) {
      const stored: string = cryptoJsEncrypt(value, secret);

      const before: { encrypt: number; decrypt: number } = {
        encrypt: await microsecondsPerCall(() => {
          return cryptoJsEncrypt(value, secret);
        }),
        decrypt: await microsecondsPerCall(() => {
          return cryptoJsDecrypt(stored, secret);
        }),
      };
      const after: { encrypt: number; decrypt: number } = {
        encrypt: await microsecondsPerCall(() => {
          return Encryption.encrypt(value);
        }),
        decrypt: await microsecondsPerCall(() => {
          return Encryption.decrypt(stored);
        }),
      };

      expect({
        value: value.length,
        encrypt: before.encrypt / after.encrypt >= 5,
        decrypt: before.decrypt / after.decrypt >= 5,
        before,
        after,
      }).toMatchObject({ value: value.length, encrypt: true, decrypt: true });
    }
  }, 120000);
});
