import PasswordHash, {
  getScryptDerivationsAtOnce,
  MAX_SCRYPT_DERIVATIONS_AT_ONCE,
  SCRYPT_DERIVATIONS_AT_ONCE,
  ScryptParams,
} from "../../../Server/Utils/PasswordHash";
import { getThreadpoolSize } from "../../../Server/Utils/LibuvThreadpool";
import { EncryptionSecret } from "../../../Server/EnvironmentConfig";
import ColumnLength from "../../../Types/Database/ColumnLength";
import HashedString from "../../../Types/HashedString";
import BadDataException from "../../../Types/Exception/BadDataException";
import crypto from "crypto";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * Password hashing with scrypt.
 *
 * A per-user salt stops one attacker's work being reused across accounts, but
 * it does nothing to slow down a single guess — SHA-256 is a few nanoseconds,
 * so a leaked User table used to be a dictionary attack that finished over
 * lunch. scrypt makes each guess cost real time AND real memory, which is the
 * half that GPUs and custom silicon cannot buy their way out of.
 *
 * These tests pin four things:
 *
 *   1. the construction is exactly scrypt over an HMAC-peppered password,
 *      recomputed here from primitives rather than read back off the
 *      implementation;
 *   2. the stored string carries its own cost parameters, which is what makes
 *      raising the cost later a one-line change instead of a migration;
 *   3. every earlier scheme still verifies, or the deploy locks everyone out;
 *   4. needsUpgrade() reports precisely the hashes that are not what we write
 *      today — that predicate IS the migration.
 */

const SALT: string =
  "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

type ScryptFunction = (data: {
  plainValue: string;
  salt: string;
  params?: ScryptParams;
}) => string;

/*
 * The construction, spelled out from Node primitives. Deliberately NOT built
 * on anything in PasswordHash: if the implementation drifts, this has to
 * disagree with it.
 */
const scryptFromPrimitives: ScryptFunction = (data: {
  plainValue: string;
  salt: string;
  params?: ScryptParams;
}): string => {
  const params: ScryptParams = data.params || { N: 16384, r: 8, p: 1 };

  const peppered: Buffer = crypto
    .createHmac("sha256", EncryptionSecret.toString())
    .update(data.plainValue, "utf8")
    .digest();

  return crypto
    .scryptSync(peppered, data.salt, 32, {
      N: params.N,
      r: params.r,
      p: params.p,
      maxmem: 128 * params.N * params.r * 2,
    })
    .toString("hex");
};

describe("PasswordHash — the stored format", () => {
  test("is algorithm, parameters, then digest", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "password",
      salt: SALT,
    });

    expect(stored).toMatch(/^scrypt\$N=\d+,r=\d+,p=\d+\$[0-9a-f]{64}$/);
  });

  test("records the parameters actually in use", async () => {
    const params: ScryptParams = PasswordHash.getCurrentParams();
    const stored: string = await PasswordHash.hash({
      plainValue: "password",
      salt: SALT,
    });

    expect(stored.split("$")[1]).toBe(
      `N=${params.N},r=${params.r},p=${params.p}`,
    );
  });

  test("fits the column that stores it, with room to raise the cost", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "password",
      salt: SALT,
    });

    expect(stored.length).toBeLessThanOrEqual(ColumnLength.HashedString);
    // Headroom for a much larger N and a longer parameter list later.
    expect(ColumnLength.HashedString - stored.length).toBeGreaterThan(100);
  });

  test("the cost is high enough to be worth having", () => {
    const params: ScryptParams = PasswordHash.getCurrentParams();

    /*
     * scrypt's memory cost is 128 * N * r bytes. Anything below a few MiB is
     * not meaningfully harder than a fast hash on attack hardware.
     */
    expect(128 * params.N * params.r).toBeGreaterThanOrEqual(16 * 1024 * 1024);
    // N must be a power of two or scrypt rejects it outright.
    expect(params.N & (params.N - 1)).toBe(0);
  });
});

describe("PasswordHash — the construction", () => {
  test("is scrypt over the peppered password, digit for digit", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "correct-horse-battery-staple",
      salt: SALT,
    });

    expect(stored.split("$")[2]).toBe(
      scryptFromPrimitives({
        plainValue: "correct-horse-battery-staple",
        salt: SALT,
      }),
    );
  });

  test("the pepper participates — this is not plain scrypt(password, salt)", async () => {
    /*
     * Without the HMAC step, a stolen database would be crackable on its own.
     * The pepper lives in configuration, so the attacker needs that too.
     */
    const stored: string = await PasswordHash.hash({
      plainValue: "password",
      salt: SALT,
    });

    const withoutPepper: string = crypto
      .scryptSync("password", SALT, 32, {
        N: 16384,
        r: 8,
        p: 1,
        maxmem: 128 * 16384 * 8 * 2,
      })
      .toString("hex");

    expect(stored.split("$")[2]).not.toBe(withoutPepper);
  });

  test("is not a SHA-256 digest of anything", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "password",
      salt: SALT,
    });

    const digest: string = stored.split("$")[2] as string;

    expect(digest).not.toBe(
      HashedString.computeHash("password", EncryptionSecret, SALT),
    );
    expect(digest).not.toBe(
      HashedString.computeHash("password", EncryptionSecret, null),
    );
  });
});

describe("PasswordHash.generateSalt", () => {
  test("returns 64 hex characters", () => {
    expect(PasswordHash.generateSalt()).toMatch(/^[0-9a-f]{64}$/);
  });

  test("fits the ShortText column that stores it", () => {
    expect(PasswordHash.generateSalt().length).toBeLessThanOrEqual(
      ColumnLength.ShortText,
    );
  });

  test("never repeats across a large sample", () => {
    const salts: Set<string> = new Set<string>();

    for (let i: number = 0; i < 5000; i++) {
      salts.add(PasswordHash.generateSalt());
    }

    expect(salts.size).toBe(5000);
  });
});

describe("PasswordHash.hash", () => {
  test("the same password under two salts gives two different hashes", async () => {
    const first: string = await PasswordHash.hash({
      plainValue: "shared",
      salt: PasswordHash.generateSalt(),
    });
    const second: string = await PasswordHash.hash({
      plainValue: "shared",
      salt: PasswordHash.generateSalt(),
    });

    expect(first).not.toBe(second);
  });

  test("the same password under the same salt is stable", async () => {
    expect(await PasswordHash.hash({ plainValue: "p", salt: SALT })).toBe(
      await PasswordHash.hash({ plainValue: "p", salt: SALT }),
    );
  });

  test("different passwords under the same salt differ", async () => {
    expect(await PasswordHash.hash({ plainValue: "a", salt: SALT })).not.toBe(
      await PasswordHash.hash({ plainValue: "b", salt: SALT }),
    );
  });

  test("an empty password hashes to an empty string, not to a usable hash", async () => {
    expect(await PasswordHash.hash({ plainValue: "", salt: SALT })).toBe("");
  });

  test("refuses to hash without a salt", async () => {
    await expect(
      PasswordHash.hash({ plainValue: "password", salt: "" }),
    ).rejects.toThrow(BadDataException);
  });

  test("handles a very long password", async () => {
    /*
     * The HMAC step normalises the input to 32 bytes before scrypt sees it,
     * so there is no length limit to trip over (unlike bcrypt's 72 bytes).
     */
    const long: string = "x".repeat(10000);

    const stored: string = await PasswordHash.hash({
      plainValue: long,
      salt: SALT,
    });

    await expect(
      PasswordHash.verify({
        plainValue: long,
        storedValue: stored,
        salt: SALT,
      }),
    ).resolves.toBe(true);
  });

  test("handles unicode and does not confuse it with its bytes", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "pässwörd–🔐",
      salt: SALT,
    });

    await expect(
      PasswordHash.verify({
        plainValue: "pässwörd–🔐",
        storedValue: stored,
        salt: SALT,
      }),
    ).resolves.toBe(true);

    await expect(
      PasswordHash.verify({
        plainValue: "password-🔐",
        storedValue: stored,
        salt: SALT,
      }),
    ).resolves.toBe(false);
  });
});

describe("PasswordHash.verify — scrypt hashes", () => {
  test("accepts the right password", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "right",
      salt: SALT,
    });

    await expect(
      PasswordHash.verify({
        plainValue: "right",
        storedValue: stored,
        salt: SALT,
      }),
    ).resolves.toBe(true);
  });

  test("rejects the wrong password", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "right",
      salt: SALT,
    });

    await expect(
      PasswordHash.verify({
        plainValue: "wrong",
        storedValue: stored,
        salt: SALT,
      }),
    ).resolves.toBe(false);
  });

  test("rejects the right password under someone else's salt", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "shared",
      salt: PasswordHash.generateSalt(),
    });

    await expect(
      PasswordHash.verify({
        plainValue: "shared",
        storedValue: stored,
        salt: PasswordHash.generateSalt(),
      }),
    ).resolves.toBe(false);
  });

  test("throws rather than silently failing when the salt was not selected", async () => {
    /*
     * A missing salt is a bug in the caller's SELECT, not a bad password.
     * Returning false would turn it into "nobody can log in" with no clue why.
     */
    const stored: string = await PasswordHash.hash({
      plainValue: "right",
      salt: SALT,
    });

    await expect(
      PasswordHash.verify({
        plainValue: "right",
        storedValue: stored,
        salt: null,
      }),
    ).rejects.toThrow(BadDataException);
  });

  test("verifies a hash written at older cost parameters", async () => {
    /*
     * The whole point of putting the parameters in the hash: raising the cost
     * must not invalidate what is already stored.
     */
    const cheapParams: ScryptParams = { N: 1024, r: 8, p: 1 };
    const stored: string = `scrypt$N=1024,r=8,p=1$${scryptFromPrimitives({
      plainValue: "old-cost",
      salt: SALT,
      params: cheapParams,
    })}`;

    await expect(
      PasswordHash.verify({
        plainValue: "old-cost",
        storedValue: stored,
        salt: SALT,
      }),
    ).resolves.toBe(true);

    await expect(
      PasswordHash.verify({
        plainValue: "wrong",
        storedValue: stored,
        salt: SALT,
      }),
    ).resolves.toBe(false);
  });

  test("does not accept a hash verified at the wrong parameters", async () => {
    // Same password, same salt, different N — must not collide.
    const atCheap: string = scryptFromPrimitives({
      plainValue: "password",
      salt: SALT,
      params: { N: 1024, r: 8, p: 1 },
    });

    const stored: string = await PasswordHash.hash({
      plainValue: "password",
      salt: SALT,
    });

    expect(stored.split("$")[2]).not.toBe(atCheap);
  });

  test("returns false for empty input rather than throwing", async () => {
    await expect(
      PasswordHash.verify({
        plainValue: "",
        storedValue: "anything",
        salt: SALT,
      }),
    ).resolves.toBe(false);

    await expect(
      PasswordHash.verify({
        plainValue: "anything",
        storedValue: "",
        salt: SALT,
      }),
    ).resolves.toBe(false);
  });
});

describe("PasswordHash.verify — the schemes that came before", () => {
  test("a bare SHA-256 hash from before salts existed still verifies", async () => {
    const legacy: string = await HashedString.hashValue(
      "old-password",
      EncryptionSecret,
    );

    await expect(
      PasswordHash.verify({
        plainValue: "old-password",
        storedValue: legacy,
        salt: null,
      }),
    ).resolves.toBe(true);

    await expect(
      PasswordHash.verify({
        plainValue: "guess",
        storedValue: legacy,
        salt: null,
      }),
    ).resolves.toBe(false);
  });

  test("a salted SHA-256 hash still verifies", async () => {
    const saltedSha: string = await HashedString.hashValue(
      "interim-password",
      EncryptionSecret,
      SALT,
    );

    await expect(
      PasswordHash.verify({
        plainValue: "interim-password",
        storedValue: saltedSha,
        salt: SALT,
      }),
    ).resolves.toBe(true);

    await expect(
      PasswordHash.verify({
        plainValue: "guess",
        storedValue: saltedSha,
        salt: SALT,
      }),
    ).resolves.toBe(false);
  });

  test("a salted SHA-256 hash checked without its salt fails, it does not throw", async () => {
    /*
     * Only scrypt hashes throw on a missing salt. A bare digest is
     * indistinguishable between the two SHA-256 schemes, so the salt's
     * absence is the scheme selector rather than an error.
     */
    const saltedSha: string = await HashedString.hashValue(
      "interim-password",
      EncryptionSecret,
      SALT,
    );

    await expect(
      PasswordHash.verify({
        plainValue: "interim-password",
        storedValue: saltedSha,
        salt: null,
      }),
    ).resolves.toBe(false);
  });

  test("a bare legacy hash with a stale salt still verifies during a rolling deployment", async () => {
    /*
     * An old pod knows nothing about the salt column. If it changes a
     * password after a new pod has already put a salt on the row, it writes
     * the original bare digest and leaves that salt behind. New code must try
     * the bare legacy scheme after the salted legacy scheme fails, then the
     * caller upgrades the row to scrypt.
     */
    const legacy: string = await HashedString.hashValue(
      "rolling-password",
      EncryptionSecret,
    );

    await expect(
      PasswordHash.verify({
        plainValue: "rolling-password",
        storedValue: legacy,
        salt: SALT,
      }),
    ).resolves.toBe(true);

    await expect(
      PasswordHash.verify({
        plainValue: "wrong-password",
        storedValue: legacy,
        salt: SALT,
      }),
    ).resolves.toBe(false);
  });
});

describe("PasswordHash.verify — malformed stored values", () => {
  type CaseList = ReadonlyArray<string>;

  const MALFORMED: CaseList = [
    "scrypt$",
    "scrypt$$",
    "scrypt$N=16384,r=8,p=1$",
    "scrypt$N=16384,r=8$deadbeef",
    "scrypt$garbage$deadbeef",
    "scrypt$N=16384,r=8,p=1$deadbeef$extra",
    "bcrypt$N=16384,r=8,p=1$deadbeef",
    "$scrypt$N=16384,r=8,p=1$deadbeef",
    "scrypt$N=0,r=8,p=1$deadbeef",
    "scrypt$N=16383,r=8,p=1$deadbeef", // not a power of two
    "scrypt$N=99999999999,r=8,p=1$deadbeef", // absurd memory ask
    "scrypt$N=16384,r=0,p=1$deadbeef",
    "scrypt$N=16384,r=8,p=0$deadbeef",
    "scrypt$N=16384,r=999,p=1$deadbeef",
  ];

  test.each(MALFORMED)(
    "%s is rejected without throwing and without allocating",
    async (storedValue: string) => {
      /*
       * Anything unparseable falls through to the legacy SHA-256 comparison,
       * where it simply will not match. It must never throw, and an absurd N
       * must never reach scrypt.
       */
      await expect(
        PasswordHash.verify({
          plainValue: "password",
          storedValue: storedValue,
          salt: SALT,
        }),
      ).resolves.toBe(false);
    },
  );
});

describe("PasswordHash.needsUpgrade", () => {
  test("a hash written today does not need upgrading", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "password",
      salt: SALT,
    });

    expect(PasswordHash.needsUpgrade(stored)).toBe(false);
  });

  test("a bare SHA-256 hash needs upgrading", async () => {
    expect(
      PasswordHash.needsUpgrade(
        await HashedString.hashValue("password", EncryptionSecret),
      ),
    ).toBe(true);
  });

  test("a salted SHA-256 hash needs upgrading", async () => {
    expect(
      PasswordHash.needsUpgrade(
        await HashedString.hashValue("password", EncryptionSecret, SALT),
      ),
    ).toBe(true);
  });

  test("a scrypt hash at stale cost parameters needs upgrading", () => {
    /*
     * This is what turns a cost bump into a migration: change the parameters
     * and every existing hash starts reporting true here.
     */
    expect(
      PasswordHash.needsUpgrade(`scrypt$N=1024,r=8,p=1$${"a".repeat(64)}`),
    ).toBe(true);
  });

  test("an empty stored value does not, because there is nothing to upgrade", () => {
    expect(PasswordHash.needsUpgrade("")).toBe(false);
  });

  test("the current prefix is exactly what hash() writes", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "password",
      salt: SALT,
    });

    expect(stored.startsWith(PasswordHash.getCurrentPrefix())).toBe(true);
  });
});

/*
 * A sign-in with no password to check - an address no account has, or an
 * account nobody has set a password on - used to be refused in the time a
 * database read takes, and a wrong password for a real account in the time
 * a scrypt derivation takes: how long "Email or password does not match."
 * took said which addresses have accounts (#9745). spendVerificationTime is
 * the derivation spent in place of a check, and a legacy SHA-256 check
 * spends one too, so every refusal costs what a scrypt check costs.
 */
describe("PasswordHash - every check costs one scrypt derivation (#9745)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  interface Derivation {
    keyLength: number;
    options: Record<string, number>;
  }

  // The derivations crypto.scrypt was asked for, with their parameters.
  const derivationsOf: (spy: jest.SpyInstance) => Array<Derivation> = (
    spy: jest.SpyInstance,
  ): Array<Derivation> => {
    return spy.mock.calls.map((call: Array<unknown>): Derivation => {
      return {
        keyLength: call[2] as number,
        options: call[3] as Record<string, number>,
      };
    });
  };

  const currentParams: Record<string, number> =
    PasswordHash.getCurrentParams() as unknown as Record<string, number>;

  test("spendVerificationTime derives one key, at today's parameters", async () => {
    const scrypt: jest.SpyInstance = jest.spyOn(crypto, "scrypt");

    await expect(
      PasswordHash.spendVerificationTime("whatever was typed"),
    ).resolves.toBeUndefined();

    const derivations: Array<Derivation> = derivationsOf(scrypt);

    expect(derivations).toHaveLength(1);
    expect(derivations[0]!.keyLength).toBe(32);
    expect(derivations[0]!.options).toMatchObject(currentParams);
  });

  test("spendVerificationTime costs what checking a wrong password does", async () => {
    const stored: string = await PasswordHash.hash({
      plainValue: "the real password",
      salt: SALT,
    });

    const scrypt: jest.SpyInstance = jest.spyOn(crypto, "scrypt");

    await PasswordHash.verify({
      plainValue: "a guess",
      storedValue: stored,
      salt: SALT,
    });

    const checked: Array<Derivation> = derivationsOf(scrypt);

    scrypt.mockClear();

    await PasswordHash.spendVerificationTime("a guess");

    expect(checked).toHaveLength(1);
    expect(derivationsOf(scrypt)).toEqual(checked);
  });

  test("spendVerificationTime spends nothing on nothing typed", async () => {
    const scrypt: jest.SpyInstance = jest.spyOn(crypto, "scrypt");

    await PasswordHash.spendVerificationTime("");

    expect(scrypt).not.toHaveBeenCalled();
  });

  test("spendVerificationTime salts every derivation afresh, so nothing is kept or compared", async () => {
    const scrypt: jest.SpyInstance = jest.spyOn(crypto, "scrypt");

    await PasswordHash.spendVerificationTime("same input");
    await PasswordHash.spendVerificationTime("same input");

    const salts: Array<unknown> = scrypt.mock.calls.map(
      (call: Array<unknown>): unknown => {
        return call[1];
      },
    );

    expect(salts).toHaveLength(2);
    expect(salts[0]).not.toBe(salts[1]);
  });

  test.each([
    ["a bare SHA-256 hash", null],
    ["a salted SHA-256 hash", SALT],
  ])(
    "checking %s spends a derivation too, right password or wrong",
    async (_case: string, salt: string | null) => {
      const legacy: string = await HashedString.hashValue(
        "old-password",
        EncryptionSecret,
        salt || undefined,
      );

      const scrypt: jest.SpyInstance = jest.spyOn(crypto, "scrypt");

      await expect(
        PasswordHash.verify({
          plainValue: "old-password",
          storedValue: legacy,
          salt: salt,
        }),
      ).resolves.toBe(true);

      await expect(
        PasswordHash.verify({
          plainValue: "a guess",
          storedValue: legacy,
          salt: salt,
        }),
      ).resolves.toBe(false);

      const derivations: Array<Derivation> = derivationsOf(scrypt);

      expect(derivations).toHaveLength(2);

      for (const derivation of derivations) {
        expect(derivation.options).toMatchObject(currentParams);
      }
    },
  );
});

/*
 * A burst of sign-ins takes a few of libuv's threads, never all of them
 * (#12172). A derivation holds a thread and 16 MiB for its 50 ms, and 100
 * sign-ins at once used to hold every thread of the pool for a second, with
 * every gzip body, static file and DNS lookup of the server waiting behind
 * them. Now at most half the pool derives at once, and never more than
 * four: what the default pool of four allowed before, in memory.
 */
describe("PasswordHash - a few derivations at once, the rest in turn (#12172)", () => {
  type ScryptCallback = (error: Error | null, derivedKey: Buffer) => void;

  // A crypto.scrypt that finishes only when told to, and counts what runs.
  interface HeldScrypt {
    running: () => number;
    mostAtOnce: () => number;
    started: () => number;
    finishNext: (error?: Error) => void;
  }

  const holdScrypt: () => HeldScrypt = (): HeldScrypt => {
    const callbacks: Array<ScryptCallback> = [];
    let running: number = 0;
    let mostAtOnce: number = 0;
    let started: number = 0;

    jest.spyOn(crypto, "scrypt").mockImplementation(((
      ...args: Array<unknown>
    ): void => {
      running++;
      started++;
      mostAtOnce = Math.max(mostAtOnce, running);
      callbacks.push(args[args.length - 1] as ScryptCallback);
    }) as unknown as typeof crypto.scrypt);

    return {
      running: (): number => {
        return running;
      },
      mostAtOnce: (): number => {
        return mostAtOnce;
      },
      started: (): number => {
        return started;
      },
      finishNext: (error?: Error): void => {
        const callback: ScryptCallback | undefined = callbacks.shift();

        if (!callback) {
          throw new Error("No derivation is running.");
        }

        running--;
        callback(error || null, Buffer.alloc(32, 7));
      },
    };
  };

  // Lets promises that were handed a turn run up to their next wait.
  const settle: () => Promise<void> = async (): Promise<void> => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  };

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([
    [1, 1],
    [2, 1],
    [3, 1],
    [4, 2],
    [5, 2],
    [6, 3],
    [8, 4],
    [16, 4],
    [64, 4],
    [1024, 4],
  ])(
    "a pool of %i threads: %i at once",
    (threadpoolSize: number, atOnce: number) => {
      expect(getScryptDerivationsAtOnce(threadpoolSize)).toBe(atOnce);
    },
  );

  test("this process's: half of the pool it runs, at most four", () => {
    expect(SCRYPT_DERIVATIONS_AT_ONCE).toBe(
      getScryptDerivationsAtOnce(getThreadpoolSize()),
    );
    expect(SCRYPT_DERIVATIONS_AT_ONCE).toBeLessThanOrEqual(
      MAX_SCRYPT_DERIVATIONS_AT_ONCE,
    );
  });

  test("a burst of sign-ins runs SCRYPT_DERIVATIONS_AT_ONCE at a time, and every one is answered", async () => {
    const held: HeldScrypt = holdScrypt();
    const burst: number = SCRYPT_DERIVATIONS_AT_ONCE * 3 + 1;

    const hashes: Array<Promise<string>> = [];

    for (let i: number = 0; i < burst; i++) {
      hashes.push(
        PasswordHash.hash({ plainValue: `password ${i}`, salt: SALT }),
      );
    }

    await settle();
    expect(held.running()).toBe(SCRYPT_DERIVATIONS_AT_ONCE);

    for (let finished: number = 0; finished < burst; finished++) {
      held.finishNext();
      await settle();
      expect(held.running()).toBe(
        Math.min(SCRYPT_DERIVATIONS_AT_ONCE, burst - finished - 1),
      );
    }

    const stored: Array<string> = await Promise.all(hashes);

    expect(stored).toHaveLength(burst);
    expect(held.started()).toBe(burst);
    expect(held.mostAtOnce()).toBe(SCRYPT_DERIVATIONS_AT_ONCE);
  });

  test("checks and the time spent for an unknown address wait in the same line, in the order they came", async () => {
    const held: HeldScrypt = holdScrypt();
    const count: number = SCRYPT_DERIVATIONS_AT_ONCE + 2;
    const order: Array<string> = [];
    const answers: Array<Promise<void>> = [];

    for (let i: number = 0; i < count; i++) {
      const name: string = i % 2 === 0 ? `verify ${i}` : `unknown ${i}`;

      const answer: Promise<unknown> =
        i % 2 === 0
          ? PasswordHash.verify({
              plainValue: "a guess",
              storedValue: `scrypt$N=16384,r=8,p=1$${"a".repeat(64)}`,
              salt: SALT,
            })
          : PasswordHash.spendVerificationTime("a guess");

      answers.push(
        answer.then((): void => {
          order.push(name);
        }),
      );
    }

    await settle();
    expect(held.running()).toBe(SCRYPT_DERIVATIONS_AT_ONCE);

    for (let i: number = 0; i < count; i++) {
      held.finishNext();
      await settle();
    }

    await Promise.all(answers);

    expect(order).toEqual(
      Array.from({ length: count }, (_value: unknown, i: number): string => {
        return i % 2 === 0 ? `verify ${i}` : `unknown ${i}`;
      }),
    );
  });

  test("a sign-in that comes while others wait its turn waits behind them", async () => {
    const held: HeldScrypt = holdScrypt();
    const first: Array<Promise<string>> = [];

    for (let i: number = 0; i < SCRYPT_DERIVATIONS_AT_ONCE + 1; i++) {
      first.push(PasswordHash.hash({ plainValue: `first ${i}`, salt: SALT }));
    }

    await settle();

    // One ends: its turn goes to the one waiting, not back to the pool.
    held.finishNext();
    await settle();
    expect(held.running()).toBe(SCRYPT_DERIVATIONS_AT_ONCE);
    expect(held.started()).toBe(SCRYPT_DERIVATIONS_AT_ONCE + 1);

    const late: Promise<string> = PasswordHash.hash({
      plainValue: "late",
      salt: SALT,
    });

    await settle();
    expect(held.running()).toBe(SCRYPT_DERIVATIONS_AT_ONCE);
    expect(held.started()).toBe(SCRYPT_DERIVATIONS_AT_ONCE + 1);

    for (let i: number = 0; i < SCRYPT_DERIVATIONS_AT_ONCE + 1; i++) {
      held.finishNext();
      await settle();
    }

    await expect(Promise.all([...first, late])).resolves.toHaveLength(
      SCRYPT_DERIVATIONS_AT_ONCE + 2,
    );
    expect(held.mostAtOnce()).toBe(SCRYPT_DERIVATIONS_AT_ONCE);
    expect(held.running()).toBe(0);
  });

  test("a derivation that fails hands its turn on", async () => {
    const held: HeldScrypt = holdScrypt();
    const burst: number = SCRYPT_DERIVATIONS_AT_ONCE + 1;

    const hashes: Array<Promise<string>> = [];

    for (let i: number = 0; i < burst; i++) {
      hashes.push(
        PasswordHash.hash({ plainValue: `password ${i}`, salt: SALT }),
      );
    }

    await settle();
    expect(held.running()).toBe(SCRYPT_DERIVATIONS_AT_ONCE);

    held.finishNext(new Error("Invalid scrypt params"));
    await settle();

    // The one waiting started in its place.
    expect(held.running()).toBe(SCRYPT_DERIVATIONS_AT_ONCE);
    expect(held.started()).toBe(burst);

    await expect(hashes[0]).rejects.toThrow("Invalid scrypt params");

    for (let i: number = 1; i < burst; i++) {
      held.finishNext();
      await settle();
    }

    await expect(Promise.all(hashes.slice(1))).resolves.toHaveLength(burst - 1);
    expect(held.running()).toBe(0);
  });

  test("a derivation that throws before it starts hands its turn on", async () => {
    // Node checks its arguments before it queues anything (#12172 keeps that).
    const scrypt: jest.SpyInstance = jest
      .spyOn(crypto, "scrypt")
      .mockImplementationOnce((): void => {
        throw new RangeError("Invalid scrypt params");
      });

    await expect(
      PasswordHash.hash({ plainValue: "password", salt: SALT }),
    ).rejects.toThrow("Invalid scrypt params");

    scrypt.mockRestore();

    const stored: Array<string> = await Promise.all(
      Array.from(
        { length: SCRYPT_DERIVATIONS_AT_ONCE + 1 },
        (): Promise<string> => {
          return PasswordHash.hash({ plainValue: "password", salt: SALT });
        },
      ),
    );

    expect(stored).toHaveLength(SCRYPT_DERIVATIONS_AT_ONCE + 1);
  });

  test("real derivations in turn still give the same key", async () => {
    const stored: Array<string> = await Promise.all(
      Array.from(
        { length: SCRYPT_DERIVATIONS_AT_ONCE + 2 },
        (): Promise<string> => {
          return PasswordHash.hash({ plainValue: "password", salt: SALT });
        },
      ),
    );

    expect(new Set(stored).size).toBe(1);
    await expect(
      PasswordHash.verify({
        plainValue: "password",
        storedValue: stored[0]!,
        salt: SALT,
      }),
    ).resolves.toBe(true);
  });
});
