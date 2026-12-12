import SSRFProtection, {
  ValidatedWebhookTarget,
  WebhookTargetValidationOptions,
} from "Common/Server/Utils/SSRFProtection";
import URL from "Common/Types/API/URL";
import { jest } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

export const LOOPBACK_HOST_TARGET: string = "127.0.0.1";

/*
 * The fake WinRM and Redfish servers these suites start listen on 127.0.0.1.
 * In production a host collection target that is, or resolves to, a loopback
 * address is refused (resolvePinnedAddresses asks SSRFProtection, #13821), as
 * the storage poller's suites note too. So a suite that talks to its own fake
 * server approves exactly that address, pinned as the real check would pin it,
 * and leaves every other target to the real check.
 */
export function approveLoopbackHostTargets(): SpyInstance<
  typeof SSRFProtection.validateAndResolveWebhookTarget
> {
  const validate: typeof SSRFProtection.validateAndResolveWebhookTarget =
    SSRFProtection.validateAndResolveWebhookTarget.bind(SSRFProtection);

  return jest
    .spyOn(SSRFProtection, "validateAndResolveWebhookTarget")
    .mockImplementation(
      async (
        rawUrl: string | URL,
        options?: WebhookTargetValidationOptions,
      ): Promise<ValidatedWebhookTarget> => {
        const url: globalThis.URL = new globalThis.URL(rawUrl.toString());

        if (url.hostname !== LOOPBACK_HOST_TARGET) {
          return validate(rawUrl, options);
        }

        return {
          url: url,
          addresses: [{ address: LOOPBACK_HOST_TARGET, family: 4 }],
        };
      },
    );
}
