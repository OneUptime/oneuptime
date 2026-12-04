import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { DEFAULT_INSTALLATION_HEALTH_READERS } from "../../API/AdminHealth";
import InstanceEncryptionKeyCheckService from "Common/Server/Services/InstanceEncryptionKeyCheckService";
import {
  EncryptionKeyCheckResult,
  EncryptionKeyCheckVerdict,
} from "Common/Server/Utils/EncryptionKeyCheck";
import { InstallationHealthRuntimeConfig } from "Common/Types/InstallationHealth/InstallationHealth";

/*
 * What the Health page reads of ENCRYPTION_SECRET (#12874): the key check,
 * read live by InstanceEncryptionKeyCheckService.readForHealth, as
 * "matches", "mismatch" or "unknown" - which InstallationHealth turns into
 * the EncryptionSecretMismatch finding, or EncryptionSecretUnchecked.
 */

async function answerFor(
  result: EncryptionKeyCheckResult,
): Promise<InstallationHealthRuntimeConfig["encryptionKeyCheck"]> {
  jest
    .spyOn(InstanceEncryptionKeyCheckService, "readForHealth")
    .mockResolvedValue(result);

  const config: InstallationHealthRuntimeConfig | null =
    await DEFAULT_INSTALLATION_HEALTH_READERS.runtimeConfig!();

  return config?.encryptionKeyCheck;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the Health page's runtime config", () => {
  test("says whether ENCRYPTION_SECRET reads the key check", async () => {
    expect(
      await answerFor({ verdict: EncryptionKeyCheckVerdict.Matches }),
    ).toBe("matches");
    expect(
      await answerFor({ verdict: EncryptionKeyCheckVerdict.DoesNotMatch }),
    ).toBe("mismatch");
    expect(
      await answerFor({
        verdict: EncryptionKeyCheckVerdict.SampleDoesNotMatch,
        sample: { read: 2, unread: 1 },
      }),
    ).toBe("mismatch");
    expect(
      await answerFor({
        verdict: EncryptionKeyCheckVerdict.Unknown,
        reason: "PostgreSQL is not connected",
      }),
    ).toBe("unknown");
  });
});
