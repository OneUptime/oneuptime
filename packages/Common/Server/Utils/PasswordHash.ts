import { EncryptionSecret } from "../EnvironmentConfig";
import BadDataException from "../../Types/Exception/BadDataException";
import HashedString from "../../Types/HashedString";
import ObjectID from "../../Types/ObjectID";
import PreviousEncryptionSecret from "./EncryptionSecretRotation/PreviousEncryptionSecret";
import { getThreadpoolSize } from "./LibuvThreadpool";
import crypto from "crypto";

/*
 * Password hashing for user credentials.
 *
 * WHY THIS IS NOT A PLAIN HASH
 *
 * SHA-256 is designed to be fast, and that is exactly wrong for a password.
 * A commodity GPU computes billions of SHA-256 digests per second, so a
 * leaked User table is a dictionary attack that finishes over lunch — a
 * per-user salt stops the attacker amortising that work across accounts, but
 * it does nothing to slow down any single guess.
 *
 * scrypt is deliberately expensive in BOTH time and memory. The memory cost
 * is the important half: it is what stops an attacker buying a thousandfold
 * speedup with GPUs or custom silicon, because memory bandwidth is the one
 * thing that hardware cannot cheaply parallelise.
 *
 * THE CONSTRUCTION
 *
 *   input   = HMAC-SHA256(key = EncryptionSecret, message = password)
 *   derived = scrypt(input, salt, 32 bytes, { N, r, p })
 *
 * The HMAC step carries the instance-wide EncryptionSecret as a "pepper".
 * The pepper lives in configuration, not in the database, so a dump of
 * Postgres alone is not enough to start guessing — the attacker also needs
 * the deployment's secret. It also normalises the password to a fixed 32
 * bytes before scrypt sees it, which sidesteps every question about very
 * long or oddly-encoded inputs.
 *
 * THE STORED FORMAT
 *
 *   scrypt$N=16384,r=8,p=1$<64 hex characters>
 *
 * The hash carries the algorithm and the cost parameters it was produced
 * with. That is what makes raising the cost later a non-event: old hashes
 * keep verifying against the parameters recorded in them, and each user's
 * hash is re-derived at their next successful login. Nothing about a cost
 * bump requires a migration or a forced password reset.
 *
 * The salt is NOT in this string — it lives in the row's own salt column
 * (see TableColumn.hashSaltColumn), which is where the previous scheme put
 * it and where the write path keeps it in step with the hash.
 *
 * WHILE ENCRYPTION_SECRET IS ROTATED (#12875)
 *
 * The pepper is ENCRYPTION_SECRET, so a hash written before a rotation
 * matches no password under the new one, and nothing can hash it again
 * without the password. While ENCRYPTION_SECRET_PREVIOUS is set, a password
 * that does not match under ENCRYPTION_SECRET is checked under it too
 * (verifyUnderPreviousSecret), and the caller hashes it again under the new
 * one once it matches (DatabaseService.verifyHashedColumnValue). A sign-in
 * with no password to check then spends what a wrong one costs: two
 * derivations (spendVerificationTime).
 */

/*
 * N is the CPU/memory cost. Memory used is 128 * N * r bytes, so the values
 * below cost 16 MiB and roughly 50ms per hash on current server hardware.
 *
 * That is a deliberate middle: enough to make offline guessing expensive,
 * cheap enough that a burst of logins, a few at a time
 * (SCRYPT_DERIVATIONS_AT_ONCE), does not exhaust the libuv thread pool or
 * the box's memory. Raising N is a one-line change — bump it here, and
 * every user is migrated to the new cost as they log in.
 */
const CURRENT_PARAMS: ScryptParams = {
  N: 16384,
  r: 8,
  p: 1,
};

/** Bytes of derived key. 32 bytes = the 64 hex characters stored. */
const KEY_LENGTH_IN_BYTES: number = 32;

const SCHEME_NAME: string = "scrypt";

/*
 * Refuse absurd parameters read back out of the database. Stored values are
 * ours, not an attacker's, but a corrupted row must fail the login rather
 * than ask Node to allocate gigabytes.
 */
const MAX_N: number = 1048576; // 2^20
const MAX_R: number = 32;
const MAX_P: number = 16;

/*
 * At most four derivations run at once in a process, and at most half of
 * libuv's threadpool, the rest waiting their turn in order (#12172).
 *
 * A derivation holds a thread of libuv's threadpool and its 16 MiB for its
 * whole 50 ms, and a burst of sign-ins used to take every thread there was.
 * With the pool's default four threads, 100 sign-ins at once held all four
 * for a second. Every gzip request body the API inflates, every static file
 * it reads and every name it looks up waited behind them: an inflate waited
 * 0.6 s at the median and 1 s at p99 with 4 or 8 CPUs, and 2 s to 4.3 s at
 * p99 with one or two.
 *
 *   - Half the pool, so the other half always serves the rest of the
 *     server. A pod sized for its CPUs (LibuvThreadpool) has at least 8
 *     threads from 4 CPUs on: 4 derivations, as the four threads allowed
 *     before. With 1 or 2 CPUs the pool stays at 4: 2 derivations.
 *   - At most four, whatever the pool, so a pool sized for many CPUs does
 *     not hold more of scrypt's 16 MiB at once than the default pool did
 *     (64 MiB). A pool of 16 with no cap let 16 run: the burst's memory
 *     peak went from 150-180 MB to 250 MB, and an inflate still waited
 *     0.55 s at p99 behind it.
 *
 * Measured in containers limited to 1, 2, 4 and 8 CPUs, 100 sign-ins at
 * once next to an inflate every 2.5 ms: p99 of an inflate from 1-4.3 s to
 * 7-71 ms, and the burst of sign-ins took 8% to 15% longer to clear.
 */
export const MAX_SCRYPT_DERIVATIONS_AT_ONCE: number = 4;

export function getScryptDerivationsAtOnce(threadpoolSize: number): number {
  return Math.max(
    1,
    Math.min(MAX_SCRYPT_DERIVATIONS_AT_ONCE, Math.floor(threadpoolSize / 2)),
  );
}

export const SCRYPT_DERIVATIONS_AT_ONCE: number =
  getScryptDerivationsAtOnce(getThreadpoolSize());

export interface ScryptParams {
  N: number;
  r: number;
  p: number;
}

interface ParsedPasswordHash {
  params: ScryptParams;
  derivedKey: string;
}

export default class PasswordHash {
  // Derivations running now, and those waiting their turn, in arrival order.
  private static derivationsRunning: number = 0;
  private static readonly derivationsWaiting: Array<() => void> = [];

  /**
   * A fresh, cryptographically random salt: 32 bytes as 64 hex characters.
   *
   * A salt is not a secret — its one job is to be UNIQUE per user, so that no
   * precomputed table and no cracked password is ever worth anything against
   * a second account.
   */
  public static generateSalt(): string {
    return crypto.randomBytes(32).toString("hex");
  }

  /** The `algorithm$params$` prefix that hashes written today carry. */
  public static getCurrentPrefix(): string {
    return `${SCHEME_NAME}$${PasswordHash.encodeParams(CURRENT_PARAMS)}$`;
  }

  public static getCurrentParams(): ScryptParams {
    return { ...CURRENT_PARAMS };
  }

  private static encodeParams(params: ScryptParams): string {
    return `N=${params.N},r=${params.r},p=${params.p}`;
  }

  /**
   * Pull the parameters and derived key back out of a stored value.
   *
   * Returns null for anything that is not one of our scrypt hashes — which
   * includes every password written before this scheme existed. Callers use
   * null to mean "fall back to the legacy comparison", so this must never
   * throw on unrecognised input.
   */
  private static parse(storedValue: string): ParsedPasswordHash | null {
    const parts: Array<string> = storedValue.split("$");

    if (parts.length !== 3 || parts[0] !== SCHEME_NAME) {
      return null;
    }

    const match: RegExpMatchArray | null = (parts[1] as string).match(
      /^N=(\d+),r=(\d+),p=(\d+)$/,
    );

    if (!match) {
      return null;
    }

    const params: ScryptParams = {
      N: Number(match[1]),
      r: Number(match[2]),
      p: Number(match[3]),
    };

    const isSane: boolean =
      params.N > 1 &&
      params.N <= MAX_N &&
      (params.N & (params.N - 1)) === 0 && // scrypt requires a power of two
      params.r > 0 &&
      params.r <= MAX_R &&
      params.p > 0 &&
      params.p <= MAX_P;

    if (!isSane || !parts[2]) {
      return null;
    }

    return { params: params, derivedKey: parts[2] };
  }

  /**
   * The pepper step. Keyed with the instance's EncryptionSecret, so the
   * database alone cannot be attacked offline.
   */
  private static applyPepper(plainValue: string, secret: ObjectID): Buffer {
    return crypto
      .createHmac("sha256", secret.toString())
      .update(plainValue, "utf8")
      .digest();
  }

  // One derivation, in its turn (SCRYPT_DERIVATIONS_AT_ONCE).
  private static async derive(data: {
    plainValue: string;
    salt: string;
    params: ScryptParams;
    secret: ObjectID;
  }): Promise<string> {
    await PasswordHash.takeDerivationTurn();

    try {
      return await PasswordHash.scrypt(data);
    } finally {
      PasswordHash.handBackDerivationTurn();
    }
  }

  private static async takeDerivationTurn(): Promise<void> {
    if (PasswordHash.derivationsRunning < SCRYPT_DERIVATIONS_AT_ONCE) {
      PasswordHash.derivationsRunning++;
      return;
    }

    // Handed over by a derivation that ends (handBackDerivationTurn).
    await new Promise<void>((resolve: () => void): void => {
      PasswordHash.derivationsWaiting.push(resolve);
    });
  }

  private static handBackDerivationTurn(): void {
    const next: (() => void) | undefined =
      PasswordHash.derivationsWaiting.shift();

    if (next) {
      next();
      return;
    }

    PasswordHash.derivationsRunning--;
  }

  private static scrypt(data: {
    plainValue: string;
    salt: string;
    params: ScryptParams;
    secret: ObjectID;
  }): Promise<string> {
    const { N, r, p } = data.params;

    return new Promise<string>(
      (resolve: (value: string) => void, reject: (error: Error) => void) => {
        crypto.scrypt(
          PasswordHash.applyPepper(data.plainValue, data.secret),
          data.salt,
          KEY_LENGTH_IN_BYTES,
          {
            N: N,
            r: r,
            p: p,
            /*
             * Node rejects the call outright when 128 * N * r exceeds
             * maxmem, and its default is a flat 32 MiB. Scale the ceiling
             * with the parameters instead, so raising N does not silently
             * become "Invalid scrypt params" at runtime.
             */
            maxmem: 128 * N * r * 2,
          },
          (error: Error | null, derivedKey: Buffer): void => {
            if (error) {
              return reject(error);
            }

            return resolve(derivedKey.toString("hex"));
          },
        );
      },
    );
  }

  /**
   * Hash a password for storage, at today's cost parameters.
   *
   * The returned string records the algorithm and the parameters used, so it
   * stays verifiable after those parameters change.
   */
  public static async hash(data: {
    plainValue: string;
    salt: string;
  }): Promise<string> {
    if (!data.plainValue) {
      return "";
    }

    if (!data.salt) {
      throw new BadDataException("A salt is required to hash a password.");
    }

    const derivedKey: string = await PasswordHash.derive({
      plainValue: data.plainValue,
      salt: data.salt,
      params: CURRENT_PARAMS,
      secret: EncryptionSecret,
    });

    return `${PasswordHash.getCurrentPrefix()}${derivedKey}`;
  }

  /**
   * Check a password against a stored value, whichever scheme wrote it.
   *
   * Three schemes are in circulation and all three have to keep working, or
   * the change that introduced the next one locks people out:
   *
   *   scrypt$...   this one. Verified at the parameters recorded in the hash.
   *   salted SHA   `SHA256("v2:" + salt + ":" + secret + ":" + password)`.
   *   bare SHA     `SHA256(secret + password)`, from before salts existed.
   *
   * Normally the last two are told apart by whether the row has a salt,
   * which is the rule they were written under. During a rolling deployment,
   * however, an old pod can write a bare SHA digest while leaving a new pod's
   * salt behind. Anything without a recognised scheme prefix therefore tries
   * the selected legacy scheme first and the bare scheme as a compatibility
   * fallback.
   */
  public static async verify(data: {
    plainValue: string;
    storedValue: string;
    salt?: string | null | undefined;
  }): Promise<boolean> {
    return await PasswordHash.verifyWith({ ...data, secret: EncryptionSecret });
  }

  /**
   * While ENCRYPTION_SECRET is rotated (#12875): whether a password matches
   * a stored value written with ENCRYPTION_SECRET_PREVIOUS as its pepper -
   * one written before the rotation, not hashed again yet. False when none
   * is set. Ask only once verify has said no, and hash it again under the
   * current secret once this says yes.
   */
  public static async verifyUnderPreviousSecret(data: {
    plainValue: string;
    storedValue: string;
    salt?: string | null | undefined;
  }): Promise<boolean> {
    const previousSecret: ObjectID | null = PreviousEncryptionSecret.get();

    if (!previousSecret) {
      return false;
    }

    return await PasswordHash.verifyWith({ ...data, secret: previousSecret });
  }

  // verify, with `secret` as the pepper.
  private static async verifyWith(data: {
    plainValue: string;
    storedValue: string;
    salt?: string | null | undefined;
    secret: ObjectID;
  }): Promise<boolean> {
    if (!data.plainValue || !data.storedValue) {
      return false;
    }

    const parsed: ParsedPasswordHash | null = PasswordHash.parse(
      data.storedValue,
    );

    if (!parsed) {
      /*
       * A SHA-256 hash is checked in microseconds, a scrypt one in tens of
       * milliseconds: a scrypt derivation is spent as well, so a sign-in
       * for an account that has not signed in since scrypt came in takes as
       * long as any other (see spendVerificationTime).
       */
      const matchesLegacyScheme: boolean =
        await PasswordHash.verifyLegacy(data);

      await PasswordHash.spendDerivation(data.plainValue);

      return matchesLegacyScheme;
    }

    /*
     * A scrypt hash is meaningless without the salt it was derived with.
     * Reaching here without one means the caller did not select the salt
     * column, which would otherwise look exactly like a wrong password.
     */
    if (!data.salt) {
      throw new BadDataException(
        "Cannot verify a salted password hash without its salt. Select the salt column alongside the hash.",
      );
    }

    const derivedKey: string = await PasswordHash.derive({
      plainValue: data.plainValue,
      salt: data.salt,
      params: parsed.params,
      secret: data.secret,
    });

    return HashedString.isEqual(derivedKey, parsed.derivedKey);
  }

  // The two SHA-256 schemes that came before scrypt (see verify).
  private static async verifyLegacy(data: {
    plainValue: string;
    storedValue: string;
    salt?: string | null | undefined;
    secret: ObjectID;
  }): Promise<boolean> {
    const matchesSelectedLegacyScheme: boolean = await HashedString.verifyValue(
      {
        plainValue: data.plainValue,
        hashedValue: data.storedValue,
        encryptionSecret: data.secret,
        salt: data.salt || null,
      },
    );

    if (matchesSelectedLegacyScheme || !data.salt) {
      return matchesSelectedLegacyScheme;
    }

    /*
     * Rolling-deploy compatibility. A pod running the pre-salt write path
     * can replace a password with the original bare SHA-256 digest while a
     * salt written by a newer pod remains on the row. A bare digest carries
     * no scheme marker, so trying only the salted-SHA construction would
     * lock that resource out permanently. Fall back to the original scheme
     * when a supplied salt does not match; the successful caller upgrades
     * the row to scrypt immediately afterwards.
     */
    return await HashedString.verifyValue({
      plainValue: data.plainValue,
      hashedValue: data.storedValue,
      encryptionSecret: data.secret,
      salt: null,
    });
  }

  /**
   * Spend what checking a password costs, and check nothing: for a sign-in
   * with no password to check it against - an address no account has, or
   * an account nobody has set a password on yet (an invitation not claimed).
   *
   * Without it, such a sign-in was answered in the time a database read
   * takes, and a wrong password for a real account in the time a scrypt
   * derivation takes (tens of milliseconds), so how long "Email or password
   * does not match." took said which addresses have accounts (#9745). This
   * derives a key from what was typed, at today's parameters, with a fresh
   * salt, and throws it away. Nothing typed, nothing spent: an empty
   * password is refused before any account is read.
   *
   * While ENCRYPTION_SECRET is rotated (#12875) a wrong password is checked
   * under both secrets (verifyUnderPreviousSecret): two derivations, so this
   * spends two as well.
   */
  public static async spendVerificationTime(plainValue: string): Promise<void> {
    if (!plainValue) {
      return;
    }

    await PasswordHash.spendDerivation(plainValue);

    if (PreviousEncryptionSecret.get()) {
      await PasswordHash.spendDerivation(plainValue);
    }
  }

  // One derivation, at today's parameters with a fresh salt, thrown away.
  private static async spendDerivation(plainValue: string): Promise<void> {
    if (!plainValue) {
      return;
    }

    await PasswordHash.derive({
      plainValue: plainValue,
      salt: PasswordHash.generateSalt(),
      params: CURRENT_PARAMS,
      secret: EncryptionSecret,
    });
  }

  /**
   * Should this stored value be re-hashed the next time the password is
   * known to be correct?
   *
   * True for every hash that is not exactly what `hash()` writes today: the
   * two SHA-256 schemes that came before, and any scrypt hash carrying
   * parameters that are no longer current. This is the whole upgrade
   * mechanism — raising the cost above is enough to start migrating users.
   */
  public static needsUpgrade(storedValue: string): boolean {
    if (!storedValue) {
      return false;
    }

    return !storedValue.startsWith(PasswordHash.getCurrentPrefix());
  }
}
