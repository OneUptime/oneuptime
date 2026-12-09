import { afterEach, describe, expect, jest, test } from "@jest/globals";
import ObjectID from "../../../../Types/ObjectID";
import crypto from "crypto";

/*
 * A OneUptime process started with ENCRYPTION_SECRET_PREVIOUS (#12875):
 * while ENCRYPTION_SECRET is rotated it reads what either key encrypted,
 * finds a hash either key made, and writes with the current key only - and
 * without it, it reads with ENCRYPTION_SECRET alone, as before.
 */

jest.mock("../../../../Server/Utils/Logger");

const NEW_KEY: string = "the-new-key-1f0c9a7e5b3d2c4a6e8f";
const OLD_KEY: string = "the-old-key-9d8c7b6a5f4e3d2c1b0a";

const originalSecret: string | undefined = process.env["ENCRYPTION_SECRET"];
const originalPrevious: string | undefined =
  process.env["ENCRYPTION_SECRET_PREVIOUS"];

function setSetting(name: string, value: string | undefined): void {
  if (value === undefined) {
    delete process.env[name];
  } else {
    process.env[name] = value;
  }
}

interface AppProcess {
  Encryption: typeof import("../../../../Server/Utils/Encryption").default;
  EncryptionKeyCheck: typeof import("../../../../Server/Utils/EncryptionKeyCheck").default;
  Verdict: typeof import("../../../../Server/Utils/EncryptionKeyCheck").EncryptionKeyCheckVerdict;
  HashedApiKey: typeof import("../../../../Server/Utils/APIKey/HashedApiKey").default;
  PresentedKey: typeof import("../../../../Server/Utils/PresentedKey/PresentedKey").default;
  PasswordHash: typeof import("../../../../Server/Utils/PasswordHash").default;
  RehashOnUse: typeof import("../../../../Server/Utils/EncryptionSecretRotation/RehashOnUse").default;
}

// A process of this installation, started with these settings.
async function startProcess(settings: {
  current: string | undefined;
  previous?: string | undefined;
}): Promise<AppProcess> {
  setSetting("ENCRYPTION_SECRET", settings.current);
  setSetting("ENCRYPTION_SECRET_PREVIOUS", settings.previous);
  jest.resetModules();

  const keyCheck: typeof import("../../../../Server/Utils/EncryptionKeyCheck") =
    await import("../../../../Server/Utils/EncryptionKeyCheck");

  return {
    Encryption: (await import("../../../../Server/Utils/Encryption")).default,
    EncryptionKeyCheck: keyCheck.default,
    Verdict: keyCheck.EncryptionKeyCheckVerdict,
    HashedApiKey: (await import("../../../../Server/Utils/APIKey/HashedApiKey"))
      .default,
    PresentedKey: (
      await import("../../../../Server/Utils/PresentedKey/PresentedKey")
    ).default,
    PasswordHash: (await import("../../../../Server/Utils/PasswordHash"))
      .default,
    RehashOnUse: (
      await import(
        "../../../../Server/Utils/EncryptionSecretRotation/RehashOnUse"
      )
    ).default,
  };
}

async function readsAs(
  appProcess: AppProcess,
  ciphertext: string,
): Promise<string | null> {
  try {
    return await appProcess.Encryption.decrypt(ciphertext);
  } catch {
    return null;
  }
}

describe("ENCRYPTION_SECRET_PREVIOUS", () => {
  afterEach(() => {
    setSetting("ENCRYPTION_SECRET", originalSecret);
    setSetting("ENCRYPTION_SECRET_PREVIOUS", originalPrevious);
    jest.restoreAllMocks();
    jest.resetModules();
  });

  test("set, a process reads what either key encrypted, and encrypts with ENCRYPTION_SECRET only", async () => {
    const before: AppProcess = await startProcess({ current: OLD_KEY });
    const oldValues: Array<string> = [];

    for (const value of ["smtp-password", "a".repeat(2000), "ünïcodé 🚀"]) {
      oldValues.push(await before.Encryption.encrypt(value));
    }

    const rotating: AppProcess = await startProcess({
      current: NEW_KEY,
      previous: OLD_KEY,
    });

    expect(
      await Promise.all(
        oldValues.map((value: string): Promise<string | null> => {
          return readsAs(rotating, value);
        }),
      ),
    ).toEqual(["smtp-password", "a".repeat(2000), "ünïcodé 🚀"]);

    const written: string = await rotating.Encryption.encrypt("sso-secret");

    expect(await readsAs(rotating, written)).toBe("sso-secret");
    expect(rotating.Encryption.readsWith(written, NEW_KEY)).toBe("sso-secret");
    expect(rotating.Encryption.readsWith(written, OLD_KEY)).toBeNull();

    const after: AppProcess = await startProcess({ current: NEW_KEY });
    expect(await readsAs(after, written)).toBe("sso-secret");
  });

  test("not set, a process reads with ENCRYPTION_SECRET alone, as before", async () => {
    const before: AppProcess = await startProcess({ current: OLD_KEY });
    const oldValue: string = await before.Encryption.encrypt("smtp-password");

    const after: AppProcess = await startProcess({ current: NEW_KEY });

    expect(after.Encryption.getPreviousSecret()).toBeNull();
    expect(await readsAs(after, oldValue)).not.toBe("smtp-password");
  });

  test("empty, or the same as ENCRYPTION_SECRET, is no previous key", async () => {
    for (const previous of ["", NEW_KEY]) {
      const appProcess: AppProcess = await startProcess({
        current: NEW_KEY,
        previous,
      });

      expect(appProcess.Encryption.getPreviousSecret()).toBeNull();
      expect(appProcess.RehashOnUse.getPreviousSecret()).toBeNull();
    }

    const rotating: AppProcess = await startProcess({
      current: NEW_KEY,
      previous: OLD_KEY,
    });

    expect(rotating.Encryption.getPreviousSecret()).toBe(OLD_KEY);
    expect(rotating.RehashOnUse.getPreviousSecret()?.toString()).toBe(OLD_KEY);
  });

  test("set, the database's key check written with it still matches, so the process starts", async () => {
    const before: AppProcess = await startProcess({ current: OLD_KEY });
    const checkValue: string = await before.EncryptionKeyCheck.makeCheckValue();
    const sample: Array<string> = [
      await before.Encryption.encrypt("smtp-password"),
      await before.Encryption.encrypt("sso-secret"),
    ];

    const rotating: AppProcess = await startProcess({
      current: NEW_KEY,
      previous: OLD_KEY,
    });

    expect(
      rotating.EncryptionKeyCheck.readStoredCheck(checkValue).verdict,
    ).toBe(rotating.Verdict.Matches);
    expect(rotating.EncryptionKeyCheck.judgeSample(sample).verdict).toBe(
      rotating.Verdict.SampleMatches,
    );

    const withoutIt: AppProcess = await startProcess({ current: NEW_KEY });

    expect(
      withoutIt.EncryptionKeyCheck.readStoredCheck(checkValue).verdict,
    ).toBe(withoutIt.Verdict.DoesNotMatch);
    expect(withoutIt.EncryptionKeyCheck.judgeSample(sample).verdict).toBe(
      withoutIt.Verdict.SampleDoesNotMatch,
    );

    const wrongPrevious: AppProcess = await startProcess({
      current: NEW_KEY,
      previous: "neither-of-them",
    });

    expect(
      wrongPrevious.EncryptionKeyCheck.readStoredCheck(checkValue).verdict,
    ).toBe(wrongPrevious.Verdict.DoesNotMatch);
  });

  test("an API key's and a presented key's hash under a given secret is the hash a process with that secret makes", async () => {
    const apiKey: string = "5b9d6f4e-2c1a-4e8b-9f7d-3a6c5e4b2d1f";
    const scimToken: string = "a".repeat(64);
    const ingestionKey: string = "6C1E2B3A-4D5F-4A6B-8C7D-9E0F1A2B3C4D";

    const before: AppProcess = await startProcess({ current: OLD_KEY });
    const rotating: AppProcess = await startProcess({
      current: NEW_KEY,
      previous: OLD_KEY,
    });
    const oldSecret: ObjectID = new ObjectID(OLD_KEY);

    expect(rotating.HashedApiKey.hashUnder(apiKey, oldSecret)).toBe(
      before.HashedApiKey.hash(apiKey),
    );
    expect(rotating.HashedApiKey.hash(apiKey)).not.toBe(
      before.HashedApiKey.hash(apiKey),
    );
    expect(rotating.PresentedKey.toStoredHashUnder(scimToken, oldSecret)).toBe(
      before.PresentedKey.toStoredHash(scimToken),
    );

    const { default: TableColumnType } = await import(
      "../../../../Types/Database/TableColumnType"
    );

    expect(
      rotating.PresentedKey.hashUnder(
        ingestionKey,
        TableColumnType.ObjectID,
        oldSecret,
      ),
    ).toBe(before.PresentedKey.hash(ingestionKey, TableColumnType.ObjectID));
  });

  test("set, a password hashed with the previous secret verifies with it, and only with it", async () => {
    const before: AppProcess = await startProcess({ current: OLD_KEY });
    const salt: string = before.PasswordHash.generateSalt();
    const storedValue: string = await before.PasswordHash.hash({
      plainValue: "correct horse battery staple",
      salt,
    });

    const rotating: AppProcess = await startProcess({
      current: NEW_KEY,
      previous: OLD_KEY,
    });

    expect(
      await rotating.PasswordHash.verify({
        plainValue: "correct horse battery staple",
        storedValue,
        salt,
      }),
    ).toBe(false);
    expect(
      await rotating.PasswordHash.verifyUnderPreviousSecret({
        plainValue: "correct horse battery staple",
        storedValue,
        salt,
      }),
    ).toBe(true);
    expect(
      await rotating.PasswordHash.verifyUnderPreviousSecret({
        plainValue: "a wrong password",
        storedValue,
        salt,
      }),
    ).toBe(false);

    const after: AppProcess = await startProcess({ current: NEW_KEY });

    expect(
      await after.PasswordHash.verifyUnderPreviousSecret({
        plainValue: "correct horse battery staple",
        storedValue,
        salt,
      }),
    ).toBe(false);
  });

  test("set, checking no password costs what checking a wrong one does: two derivations", async () => {
    const rotating: AppProcess = await startProcess({
      current: NEW_KEY,
      previous: OLD_KEY,
    });
    const scrypt: ReturnType<typeof jest.spyOn> = jest.spyOn(crypto, "scrypt");

    await rotating.PasswordHash.spendVerificationTime("anything");
    expect(scrypt).toHaveBeenCalledTimes(2);

    scrypt.mockClear();

    const after: AppProcess = await startProcess({ current: NEW_KEY });

    await after.PasswordHash.spendVerificationTime("anything");
    expect(scrypt).toHaveBeenCalledTimes(1);
  });
});
