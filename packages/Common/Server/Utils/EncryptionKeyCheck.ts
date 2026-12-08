import Encryption from "./Encryption";
import {
  InstallKindWords,
  getInstallKindWords,
} from "../../Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "../../Types/ServerSetup/ServerSetupChecklist";

/*
 * WHETHER ENCRYPTION_SECRET IS THE KEY THIS DATABASE WAS ENCRYPTED WITH
 * (#12874).
 *
 * ENCRYPTION_SECRET encrypts every `encrypted: true` column, peppers every
 * password hash and keys the hash every API, probe, runner, agent and
 * ingestion key is looked up by. Started with another value than the one the
 * data was written with - a move to a new server with a fresh config.env, a
 * restore onto a new install, a Helm reinstall, a typo - OneUptime used to
 * say nothing: SaltedAES.decrypt reads a wrong key's value as "" most of the
 * time, so credentials went quietly empty, sign-ins failed as wrong
 * passwords, and every key was refused, with no common error.
 *
 * So the database keeps a known text, encrypted with the key
 * (InstanceEncryptionKeyCheck), and every App process reads it at boot -
 * one query and one decrypt - as the Health page does:
 *
 *   Matches             the key reads it: nothing to say.
 *   DoesNotMatch        the key does not: the boot stops with
 *                       ENCRYPTION_SECRET_MISMATCH_MESSAGE, unless
 *                       ALLOW_ENCRYPTION_SECRET_MISMATCH=true, so nothing
 *                       is written with the wrong key - which would leave
 *                       values under two keys once the right one is back.
 *                       npm run doctor and diagnose.sh find the line in the
 *                       log of the container that stopped.
 *
 * An installation older than the check has none stored. Its first boot reads
 * a sample of the values it encrypted, across tables, strictly
 * (Encryption.readsWith: a wrong key reads as null, never as ""):
 *
 *   SampleMatches       every value sampled reads - or there are none, a
 *                       new installation: the check is written with the key
 *                       (not while ENCRYPTION_SECRET is rotated: the
 *                       rotation writes it).
 *   SampleDoesNotMatch  a value does not: the Health page says the key is
 *                       wrong, the log says it once, and no check is
 *                       written, so a key that is already wrong is never
 *                       written down as the right one. Not a refusal: what
 *                       the sample says is not as certain as the check.
 *   Unknown             the check could not be read: said so, never taken
 *                       for a match.
 *
 * A rotation of ENCRYPTION_SECRET (#12875, EncryptionSecretRotation) writes
 * the check again with the new key once every value is re-encrypted with it.
 * Until then, with ENCRYPTION_SECRET_PREVIOUS set, a check or a value the
 * previous key wrote reads as the database's too, and no boot writes one.
 */

// What the check value holds once decrypted.
export const ENCRYPTION_KEY_CHECK_TEXT: string =
  "oneuptime-encryption-key-check";

/*
 * What is wrong, and what to do, in the words of the issue (#12874): the boot
 * log, the Health page (InstallationHealth's EncryptionSecretMismatch),
 * npm run doctor, diagnose.sh and restore.sh say it the same way.
 */
export const ENCRYPTION_SECRET_MISMATCH_PROBLEM: string =
  "ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.";

export const ENCRYPTION_SECRET_MISMATCH_FIX: string =
  "Set ENCRYPTION_SECRET back to the value it had when the data was written (your config.env backup, the <release>-secrets Secret, or your secret store).";

export const ENCRYPTION_SECRET_MISMATCH_MESSAGE: string = `${ENCRYPTION_SECRET_MISMATCH_PROBLEM} ${ENCRYPTION_SECRET_MISMATCH_FIX}`;

/*
 * The fix in the words of the standalone quickstart (#13059), which has no
 * config.env and no Secret: its init-secrets keeps the key in the
 * server-secrets volume, and its backup is oneuptime-secrets.tar (the Docker
 * Compose guide, "Back up the quickstart"). The app and the ingress read the
 * key from the volume only as they start, so they are recreated with it,
 * as the quickstart's doctor says of its cluster key. The same words as
 * InstallationHealth's EncryptionSecretMismatch on the quickstart.
 */
export const ENCRYPTION_SECRET_MISMATCH_FIX_ON: InstallKindWords = {
  [ServerInstallKind.DockerComposeQuickstart]:
    "Set ENCRYPTION_SECRET back to the value it had when the data was written: the quickstart keeps it in its server-secrets volume, which oneuptime-secrets.tar backs up (tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET prints it). Put that value in ENCRYPTION_SECRET in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d --force-recreate app ingress.",
};

// What is wrong, and what to do on this install: the message above anywhere else.
export const getEncryptionSecretMismatchMessage: (
  installKind: ServerInstallKind | null | undefined,
) => string = (installKind: ServerInstallKind | null | undefined): string => {
  const fix: string = getInstallKindWords({
    installKind: installKind,
    both: ENCRYPTION_SECRET_MISMATCH_FIX,
    byInstallKind: ENCRYPTION_SECRET_MISMATCH_FIX_ON,
  });

  return `${ENCRYPTION_SECRET_MISMATCH_PROBLEM} ${fix}`;
};

// The setting that starts OneUptime anyway, by its name.
export const ALLOW_ENCRYPTION_SECRET_MISMATCH: string =
  "ALLOW_ENCRYPTION_SECRET_MISMATCH";

/*
 * The step that makes ENCRYPTION_SECRET the database's key, when the key the
 * data was written with is lost for good (#13026, EncryptionSecretAdoption).
 */
export const ADOPT_ENCRYPTION_SECRET_STEP: string =
  "npm run adopt-encryption-secret on Docker Compose, or Adopt ENCRYPTION_SECRET on OneUptime Health";

/*
 * The step on the standalone quickstart (#13059), which has no npm scripts:
 * OneUptime Health's button, which works on every install.
 */
export const ADOPT_ENCRYPTION_SECRET_STEP_ON: InstallKindWords = {
  [ServerInstallKind.DockerComposeQuickstart]:
    "Adopt ENCRYPTION_SECRET on OneUptime Health",
};

// The step on this install: the one above anywhere else.
export const getAdoptEncryptionSecretStep: (
  installKind: ServerInstallKind | null | undefined,
) => string = (installKind: ServerInstallKind | null | undefined): string => {
  return getInstallKindWords({
    installKind: installKind,
    both: ADOPT_ENCRYPTION_SECRET_STEP,
    byInstallKind: ADOPT_ENCRYPTION_SECRET_STEP_ON,
  });
};

export enum EncryptionKeyCheckVerdict {
  Matches = "matches",
  DoesNotMatch = "does-not-match",
  SampleMatches = "sample-matches",
  SampleDoesNotMatch = "sample-does-not-match",
  Unknown = "unknown",
}

export interface EncryptionKeyCheckResult {
  verdict: EncryptionKeyCheckVerdict;
  // For a sample: how many values read with the key, and how many did not.
  sample?: { read: number; unread: number } | undefined;
  // For Unknown: why, without any value.
  reason?: string | undefined;
}

// What a boot does with a result: whether it goes on, and the line it logs.
export interface EncryptionKeyCheckBootAction {
  refusesToStart: boolean;
  log: { level: "error" | "warn" | "info"; message: string } | null;
}

export default class EncryptionKeyCheck {
  // A check value for the key: the known text, encrypted with it.
  public static async makeCheckValue(): Promise<string> {
    return await Encryption.encrypt(ENCRYPTION_KEY_CHECK_TEXT);
  }

  /*
   * What a stored check value says of ENCRYPTION_SECRET (or `secret`) - and,
   * with no `secret` given, of ENCRYPTION_SECRET_PREVIOUS while it is set:
   * until a rotation has re-encrypted every value, the check is the
   * previous key's.
   */
  public static readStoredCheck(
    checkValue: string,
    secret?: string | undefined,
  ): EncryptionKeyCheckResult {
    const isReadWith: (key: string | undefined) => boolean = (
      key: string | undefined,
    ): boolean => {
      return (
        Encryption.readsCheckValue({
          checkValue,
          checkText: ENCRYPTION_KEY_CHECK_TEXT,
          secret: key,
        }) === true
      );
    };

    const previousSecret: string | null =
      secret === undefined ? Encryption.getPreviousSecret() : null;

    return {
      verdict:
        isReadWith(secret) ||
        (previousSecret !== null && isReadWith(previousSecret))
          ? EncryptionKeyCheckVerdict.Matches
          : EncryptionKeyCheckVerdict.DoesNotMatch,
    };
  }

  /*
   * What a sample of stored ciphertexts says of ENCRYPTION_SECRET (or
   * `secret`), with no check stored. A value reads when the key reads it
   * strictly, as a value it wrote, and to text that is not empty: Encryption
   * never writes a ciphertext for "", so "" is a wrong key's answer, not a
   * value. No sample at all - nothing encrypted yet - matches. With no
   * `secret` given, a value ENCRYPTION_SECRET_PREVIOUS reads, while it is
   * set, reads too.
   */
  public static judgeSample(
    ciphertexts: ReadonlyArray<string>,
    secret?: string | undefined,
  ): EncryptionKeyCheckResult {
    let read: number = 0;
    let unread: number = 0;

    const previousSecret: string | null =
      secret === undefined ? Encryption.getPreviousSecret() : null;

    for (const ciphertext of ciphertexts) {
      const text: string | null =
        Encryption.readsWith(ciphertext, secret) ||
        (previousSecret !== null
          ? Encryption.readsWith(ciphertext, previousSecret)
          : null);

      if (text) {
        read++;
      } else {
        unread++;
      }
    }

    return {
      verdict:
        unread === 0
          ? EncryptionKeyCheckVerdict.SampleMatches
          : EncryptionKeyCheckVerdict.SampleDoesNotMatch,
      sample: { read, unread },
    };
  }

  // Whether a result says the key is not the database's.
  public static isMismatch(result: EncryptionKeyCheckResult): boolean {
    return (
      result.verdict === EncryptionKeyCheckVerdict.DoesNotMatch ||
      result.verdict === EncryptionKeyCheckVerdict.SampleDoesNotMatch
    );
  }

  /*
   * What the Health page reads of a result
   * (InstallationHealthRuntimeConfig.encryptionKeyCheck): a check or a
   * sample that does not decrypt is a mismatch either way.
   */
  public static toHealthAnswer(
    result: EncryptionKeyCheckResult,
  ): "matches" | "mismatch" | "unknown" {
    if (EncryptionKeyCheck.isMismatch(result)) {
      return "mismatch";
    }

    return result.verdict === EncryptionKeyCheckVerdict.Unknown
      ? "unknown"
      : "matches";
  }

  /*
   * What a boot does with a result. A stored check the key does not read
   * stops it, unless ALLOW_ENCRYPTION_SECRET_MISMATCH=true; a sample that
   * does not read is said, once, and the boot goes on. Either line is an
   * error, logged whatever LOG_LEVEL is but OFF, and on one line: what
   * npm run doctor and diagnose.sh look for in a container's log. Its fix
   * is in the words of the install it runs on (installKind): the
   * quickstart's own on the quickstart; left out, the words that name every
   * install.
   */
  public static getBootAction(data: {
    result: EncryptionKeyCheckResult;
    allowMismatch: boolean;
    installKind?: ServerInstallKind | null | undefined;
  }): EncryptionKeyCheckBootAction {
    const mismatch: string = getEncryptionSecretMismatchMessage(
      data.installKind,
    );

    switch (data.result.verdict) {
      /*
       * The setting is named, never written as NAME=value: the log's
       * redaction takes any value after a name with SECRET in it for one.
       */
      case EncryptionKeyCheckVerdict.DoesNotMatch:
        if (data.allowMismatch) {
          return {
            refusesToStart: false,
            log: {
              level: "error",
              // The deliberate step that ends it, when the old key is lost for good (#13026).
              message: `${mismatch} ${ALLOW_ENCRYPTION_SECRET_MISMATCH} is true, so OneUptime starts anyway, and what it encrypts from now on is encrypted with this key. Take ${ALLOW_ENCRYPTION_SECRET_MISMATCH} out once ENCRYPTION_SECRET is right - or, if the key the data was written with is lost for good, once this key is adopted as the database's (${getAdoptEncryptionSecretStep(data.installKind)}), which lists the stored values to enter again.`,
            },
          };
        }

        return {
          refusesToStart: true,
          log: {
            level: "error",
            message: `${mismatch} OneUptime did not start, so nothing is written with the wrong key. To start it with this key anyway, set ${ALLOW_ENCRYPTION_SECRET_MISMATCH} to true.`,
          },
        };
      case EncryptionKeyCheckVerdict.SampleDoesNotMatch:
        return {
          refusesToStart: false,
          log: {
            level: "error",
            message: `${mismatch} (${data.result.sample?.unread || 0} of ${(data.result.sample?.read || 0) + (data.result.sample?.unread || 0)} stored values sampled do not decrypt with it.)`,
          },
        };
      case EncryptionKeyCheckVerdict.Unknown:
        return {
          refusesToStart: false,
          log: {
            level: "warn",
            message: `OneUptime could not check whether ENCRYPTION_SECRET is the key this database was encrypted with${data.result.reason ? `: ${data.result.reason}` : ""}.`,
          },
        };
      case EncryptionKeyCheckVerdict.SampleMatches:
      case EncryptionKeyCheckVerdict.Matches:
      default:
        return { refusesToStart: false, log: null };
    }
  }
}
