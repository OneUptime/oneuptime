import EncryptionKeyCheck, {
  ADOPT_ENCRYPTION_SECRET_STEP,
  ALLOW_ENCRYPTION_SECRET_MISMATCH,
  ENCRYPTION_KEY_CHECK_TEXT,
  ENCRYPTION_SECRET_MISMATCH_FIX,
  ENCRYPTION_SECRET_MISMATCH_FIX_ON,
  ENCRYPTION_SECRET_MISMATCH_MESSAGE,
  ENCRYPTION_SECRET_MISMATCH_PROBLEM,
  EncryptionKeyCheckBootAction,
  EncryptionKeyCheckResult,
  EncryptionKeyCheckVerdict,
  getEncryptionSecretMismatchMessage,
} from "../../../Server/Utils/EncryptionKeyCheck";
import Encryption from "../../../Server/Utils/Encryption";
import { redactLogString } from "../../../Server/Utils/LogRedaction";
import SaltedAES from "../../../Server/Utils/SaltedAES";
import InstallationHealthUtil, {
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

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

/*
 * The standalone quickstart (compose.quickstart.yml) has no config.env and
 * no Secret (#13059): its init-secrets keeps the key in the server-secrets
 * volume, a value its .env sets overrides it, and its backup is
 * oneuptime-secrets.tar. The boot log and the Health page say so there.
 */
describe("EncryptionKeyCheck on the standalone quickstart", () => {
  // <repo>/packages/Common/Tests/Server/Utils -> <repo>
  const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");
  const QUICKSTART: string = (
    ENCRYPTION_SECRET_MISMATCH_FIX_ON as Readonly<
      Partial<Record<ServerInstallKind, string>>
    >
  )[ServerInstallKind.DockerComposeQuickstart]!;

  function read(relativePath: string): string {
    return fs.readFileSync(path.join(REPOSITORY_ROOT, relativePath), "utf8");
  }

  test("its fix names the server-secrets volume, oneuptime-secrets.tar and .env, and no config.env, npm or Secret", () => {
    const message: string = getEncryptionSecretMismatchMessage(
      ServerInstallKind.DockerComposeQuickstart,
    );

    // What npm run doctor and diagnose.sh look for in a stopped container's log.
    expect(message).toBe(`${ENCRYPTION_SECRET_MISMATCH_PROBLEM} ${QUICKSTART}`);

    for (const step of [
      "server-secrets volume",
      "oneuptime-secrets.tar",
      "tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET",
      "ENCRYPTION_SECRET in .env beside compose.quickstart.yml",
      "docker compose -f compose.quickstart.yml up -d",
    ]) {
      expect({ step, named: QUICKSTART.includes(step) }).toEqual({
        step,
        named: true,
      });
    }

    // A Kubernetes Secret, not the setting ENCRYPTION_SECRET.
    expect(QUICKSTART).not.toMatch(
      /config\.env|\bnpm\b|\bSecret\b|\b[Hh]elm\b|kubectl/,
    );
  });

  test("every other install, and a boot that was not told, says the issue's words", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      undefined,
      null,
    ]) {
      expect({
        installKind,
        message: getEncryptionSecretMismatchMessage(installKind),
      }).toEqual({ installKind, message: ISSUE_WORDS });
    }
  });

  test("a boot on the quickstart stops with its words, on one line the log's redaction leaves whole", () => {
    for (const [result, allowMismatch] of [
      [{ verdict: EncryptionKeyCheckVerdict.DoesNotMatch }, false],
      [{ verdict: EncryptionKeyCheckVerdict.DoesNotMatch }, true],
      [
        {
          verdict: EncryptionKeyCheckVerdict.SampleDoesNotMatch,
          sample: { read: 1, unread: 1 },
        },
        false,
      ],
    ] as Array<[EncryptionKeyCheckResult, boolean]>) {
      const message: string = EncryptionKeyCheck.getBootAction({
        result,
        allowMismatch,
        installKind: ServerInstallKind.DockerComposeQuickstart,
      }).log!.message;

      expect(
        message.startsWith(
          getEncryptionSecretMismatchMessage(
            ServerInstallKind.DockerComposeQuickstart,
          ),
        ),
      ).toBe(true);
      expect(message).not.toContain("\n");
      expect(redactLogString(message)).toBe(message);
      expect(message).not.toMatch(/config\.env|\bnpm\b|\b[Hh]elm\b|kubectl/);
    }

    /*
     * The step that ends a start with this key when the old one is lost for
     * good (#13026): OneUptime Health's button, as the quickstart has no npm
     * scripts. Every other install reads the step for both.
     */
    expect(
      EncryptionKeyCheck.getBootAction({
        result: { verdict: EncryptionKeyCheckVerdict.DoesNotMatch },
        allowMismatch: true,
        installKind: ServerInstallKind.DockerComposeQuickstart,
      }).log!.message,
    ).toContain(
      "once this key is adopted as the database's (Adopt ENCRYPTION_SECRET on OneUptime Health)",
    );

    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      undefined,
    ]) {
      expect(
        EncryptionKeyCheck.getBootAction({
          result: { verdict: EncryptionKeyCheckVerdict.DoesNotMatch },
          allowMismatch: true,
          installKind: installKind,
        }).log!.message,
      ).toContain(`(${ADOPT_ENCRYPTION_SECRET_STEP})`);
    }
  });

  test("the steps it names are the quickstart's: init-secrets writes .env's ENCRYPTION_SECRET into server-secrets, which the backup tars", () => {
    const compose: string = read("compose.quickstart.yml");
    const guide: string = read(
      "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
    );

    expect(compose).toContain("- server-secrets:/run/oneuptime-secrets\n");
    expect(compose).toContain(
      'ensure_secret /run/oneuptime-secrets ENCRYPTION_SECRET "$${ENCRYPTION_SECRET:-}"',
    );
    // The archive holds oneuptime-secrets/ENCRYPTION_SECRET, as the fix reads it.
    expect(guide).toContain(
      "tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar",
    );
  });

  test("the Health page says the same words: the quickstart's there, the issue's everywhere else", () => {
    expect(
      InstallationHealthUtil.getFix(
        InstallationHealthFindingId.EncryptionSecretMismatch,
        ServerInstallKind.DockerComposeQuickstart,
      ),
    ).toBe(QUICKSTART);

    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
    ]) {
      expect(
        InstallationHealthUtil.getFix(
          InstallationHealthFindingId.EncryptionSecretMismatch,
          installKind,
        ),
      ).toBe(ENCRYPTION_SECRET_MISMATCH_FIX);
    }
  });
});
