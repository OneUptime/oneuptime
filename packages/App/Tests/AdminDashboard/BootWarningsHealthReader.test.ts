import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { DEFAULT_INSTALLATION_HEALTH_READERS } from "../../API/AdminHealth";
import InstanceEncryptionKeyCheckService from "Common/Server/Services/InstanceEncryptionKeyCheckService";
import { EncryptionKeyCheckVerdict } from "Common/Server/Utils/EncryptionKeyCheck";
import {
  BootWarningFacts,
  readBootWarningFacts,
} from "Common/Server/Utils/InstanceHealth/BootWarningFacts";
import { InstallationHealthRuntimeConfig } from "Common/Types/InstallationHealth/InstallationHealth";

/*
 * What the Health page reads of the settings the app warns about once at
 * boot (#12774): REGISTER_PROBE_KEY and ONEUPTIME_SECRET refused, datastore
 * passwords still public, incoming email with no webhook secret. The
 * runtime config carries this process's own, as BootWarningFacts reads
 * them, beside what it read before; InstallationHealth (and its tests)
 * turns them into findings.
 */

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the Health page's runtime config", () => {
  test("carries what the app says at boot of its secrets and incoming email", async () => {
    jest
      .spyOn(InstanceEncryptionKeyCheckService, "readForHealth")
      .mockResolvedValue({ verdict: EncryptionKeyCheckVerdict.Matches });

    const config: InstallationHealthRuntimeConfig | null =
      await DEFAULT_INSTALLATION_HEALTH_READERS.runtimeConfig!();
    const facts: BootWarningFacts = readBootWarningFacts();

    expect(Object.keys(facts).sort()).toEqual([
      "isClusterKeyShipped",
      "isInboundEmailSecretMissing",
      "isRegisterProbeKeyShipped",
      "shippedDatastorePasswords",
    ]);
    expect(config).toEqual(expect.objectContaining(facts));
    // And what it read before, as it read it.
    expect(config?.encryptionKeyCheck).toBe("matches");
  });
});
