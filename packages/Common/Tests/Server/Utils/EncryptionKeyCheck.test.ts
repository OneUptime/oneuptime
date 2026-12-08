import EncryptionKeyCheck, {
  ALLOW_ENCRYPTION_SECRET_MISMATCH,
  ENCRYPTION_KEY_CHECK_TEXT,
  ENCRYPTION_SECRET_MISMATCH_MESSAGE,
  EncryptionKeyCheckBootAction,
  EncryptionKeyCheckResult,
  EncryptionKeyCheckVerdict,
} from "../../../Server/Utils/EncryptionKeyCheck";
import Encryption from "../../../Server/Utils/Encryption";
import { redactLogString } from "../../../Server/Utils/LogRedaction";
import SaltedAES from "../../../Server/Utils/SaltedAES";
import { describe, expect, test } from "@jest/globals";

/*
 * What a key check, or a sample of stored values, says of ENCRYPTION_SECRET,
 * and what a boot does with it (#12874).
 */

const OTHER_KEY: string = "the key another installation used";

function encryptWith(text: string, secret: string): string {
  return SaltedAES.encrypt(text, SaltedAES.passphraseOf(secret));
}

// The words of the issue, which every place that says it uses.
const ISSUE_WORDS: string =
  "ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match. Set ENCRYPTION_SECRET back to the value it had when the data was written (your config.env backup, the <release>-secrets Secret, or your secret store).";

describe("EncryptionKeyCheck", () => {
  test("says the issue's words", () => {
    expect(ENCRYPTION_SECRET_MISMATCH_MESSAGE).toBe(ISSUE_WORDS);
  });

  describe("a stored check", () => {
    test("matches when ENCRYPTION_SECRET reads it", async () => {
      const checkValue: string = await EncryptionKeyCheck.makeCheckValue();

      expect(Encryption.readsWith(checkValue)).toBe(ENCRYPTION_KEY_CHECK_TEXT);
      expect(EncryptionKeyCheck.readStoredCheck(checkValue)).toEqual({
        verdict: EncryptionKeyCheckVerdict.Matches,
      });
    });

    test("does not match when another key wrote it, or it is not a check", () => {
      for (const checkValue of [
        encryptWith(ENCRYPTION_KEY_CHECK_TEXT, OTHER_KEY),
        encryptWith("some other text", OTHER_KEY),
        "U2FsdGVkX19vdGhlcnNlY3JldA==",
        "damaged",
      ]) {
        expect(EncryptionKeyCheck.readStoredCheck(checkValue)).toEqual({
          verdict: EncryptionKeyCheckVerdict.DoesNotMatch,
        });
      }
    });

    test("is read with the secret given, when one is", () => {
      const checkValue: string = encryptWith(
        ENCRYPTION_KEY_CHECK_TEXT,
        OTHER_KEY,
      );

      expect(
        EncryptionKeyCheck.readStoredCheck(checkValue, OTHER_KEY).verdict,
      ).toBe(EncryptionKeyCheckVerdict.Matches);
    });
  });

  describe("a sample of stored values, with no check stored", () => {
    test("matches when every value reads, and when there is none", async () => {
      const values: Array<string> = [
        await Encryption.encrypt("smtp-password"),
        await Encryption.encrypt("a".repeat(400)),
      ];

      expect(EncryptionKeyCheck.judgeSample(values)).toEqual({
        verdict: EncryptionKeyCheckVerdict.SampleMatches,
        sample: { read: 2, unread: 0 },
      });
      expect(EncryptionKeyCheck.judgeSample([])).toEqual({
        verdict: EncryptionKeyCheckVerdict.SampleMatches,
        sample: { read: 0, unread: 0 },
      });
    });

    test("does not match when one value does not read, or reads as empty", async () => {
      const result: EncryptionKeyCheckResult = EncryptionKeyCheck.judgeSample([
        await Encryption.encrypt("smtp-password"),
        encryptWith("twilio-token", OTHER_KEY),
        // OneUptime never stores a ciphertext of "": a wrong key's answer.
        SaltedAES.encrypt("", SaltedAES.passphraseOf("secret")),
      ]);

      expect(result).toEqual({
        verdict: EncryptionKeyCheckVerdict.SampleDoesNotMatch,
        sample: { read: 1, unread: 2 },
      });
      expect(EncryptionKeyCheck.isMismatch(result)).toBe(true);
    });
  });

  test("the Health page reads a check or a sample that does not decrypt as a mismatch", () => {
    const answers: Array<[EncryptionKeyCheckVerdict, string]> = [
      [EncryptionKeyCheckVerdict.Matches, "matches"],
      [EncryptionKeyCheckVerdict.SampleMatches, "matches"],
      [EncryptionKeyCheckVerdict.DoesNotMatch, "mismatch"],
      [EncryptionKeyCheckVerdict.SampleDoesNotMatch, "mismatch"],
      [EncryptionKeyCheckVerdict.Unknown, "unknown"],
    ];

    for (const [verdict, answer] of answers) {
      expect(EncryptionKeyCheck.toHealthAnswer({ verdict })).toBe(answer);
    }
  });

  describe("what a boot does", () => {
    function actionOf(
      result: EncryptionKeyCheckResult,
      allowMismatch: boolean = false,
    ): EncryptionKeyCheckBootAction {
      return EncryptionKeyCheck.getBootAction({ result, allowMismatch });
    }

    test("goes on and says nothing when the key matches: no line for a right key", () => {
      expect(actionOf({ verdict: EncryptionKeyCheckVerdict.Matches })).toEqual({
        refusesToStart: false,
        log: null,
      });
      expect(
        actionOf({
          verdict: EncryptionKeyCheckVerdict.SampleMatches,
          sample: { read: 4, unread: 0 },
        }),
      ).toEqual({ refusesToStart: false, log: null });
    });

    test("stops on a stored check the key does not read, with one error line naming ENCRYPTION_SECRET and the override", () => {
      const action: EncryptionKeyCheckBootAction = actionOf({
        verdict: EncryptionKeyCheckVerdict.DoesNotMatch,
      });

      expect(action.refusesToStart).toBe(true);
      expect(action.log?.level).toBe("error");
      expect(action.log?.message.startsWith(ISSUE_WORDS)).toBe(true);
      expect(action.log?.message).toContain("OneUptime did not start");
      expect(action.log?.message).toContain(ALLOW_ENCRYPTION_SECRET_MISMATCH);
    });

    test("starts anyway with ALLOW_ENCRYPTION_SECRET_MISMATCH, and says so on the same line", () => {
      const action: EncryptionKeyCheckBootAction = actionOf(
        { verdict: EncryptionKeyCheckVerdict.DoesNotMatch },
        true,
      );

      expect(action.refusesToStart).toBe(false);
      expect(action.log?.level).toBe("error");
      expect(action.log?.message.startsWith(ISSUE_WORDS)).toBe(true);
      expect(action.log?.message).toContain("starts anyway");
    });

    test("with ALLOW_ENCRYPTION_SECRET_MISMATCH, names the step that ends it when the old key is lost for good (#13026)", () => {
      const message: string =
        actionOf({ verdict: EncryptionKeyCheckVerdict.DoesNotMatch }, true).log
          ?.message || "";

      expect(message).toContain(
        "if the key the data was written with is lost for good, once this key is adopted as the database's (npm run adopt-encryption-secret on Docker Compose, or Adopt ENCRYPTION_SECRET on OneUptime Health)",
      );
      // Still one line, and the setting named, never written as NAME=value.
      expect(message).not.toContain("\n");
      expect(message).not.toMatch(/SECRET\w*\s*[=:]/);
    });

    test("a sample that does not read is said, with how much did not, and the boot goes on", () => {
      const action: EncryptionKeyCheckBootAction = actionOf({
        verdict: EncryptionKeyCheckVerdict.SampleDoesNotMatch,
        sample: { read: 9, unread: 3 },
      });

      expect(action.refusesToStart).toBe(false);
      expect(action.log?.level).toBe("error");
      expect(action.log?.message.startsWith(ISSUE_WORDS)).toBe(true);
      expect(action.log?.message).toContain(
        "(3 of 12 stored values sampled do not decrypt with it.)",
      );
    });

    test("a check that could not be read is a warning with the reason, never a match or a refusal", () => {
      expect(
        actionOf({
          verdict: EncryptionKeyCheckVerdict.Unknown,
          reason: "PostgreSQL is not connected",
        }),
      ).toEqual({
        refusesToStart: false,
        log: {
          level: "warn",
          message:
            "OneUptime could not check whether ENCRYPTION_SECRET is the key this database was encrypted with: PostgreSQL is not connected.",
        },
      });
    });

    test("every line is one line, and the log's redaction leaves it whole", () => {
      const results: Array<[EncryptionKeyCheckResult, boolean]> = [
        [{ verdict: EncryptionKeyCheckVerdict.DoesNotMatch }, false],
        [{ verdict: EncryptionKeyCheckVerdict.DoesNotMatch }, true],
        [
          {
            verdict: EncryptionKeyCheckVerdict.SampleDoesNotMatch,
            sample: { read: 1, unread: 1 },
          },
          false,
        ],
        [{ verdict: EncryptionKeyCheckVerdict.Unknown, reason: "why" }, false],
      ];

      for (const [result, allowMismatch] of results) {
        const message: string = actionOf(result, allowMismatch).log!.message;

        expect(message).not.toContain("\n");
        // A NAME=value with SECRET in the name is taken for a secret.
        expect(redactLogString(message)).toBe(message);
      }
    });
  });
});
