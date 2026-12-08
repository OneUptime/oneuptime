import { NotificationProviderConfig } from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import {
  getProviderConfigOfCallback,
  withProviderConfig,
} from "./StatusCallbackProviderConfig";

/*
 * Rewrites the base status callback URL prepared by SmsService/CallService
 * (which carries the per-log ID and unguessable statusCallbackToken) to a
 * provider-specific callback path. Twilio's "#rc=..." retry fragment is
 * Twilio's alone, and so is every query parameter but one: whose account
 * the message went out on (?providerConfig=project, StatusCallbackProviderConfig).
 * The provider's callback reads that back as Twilio's does, so the final
 * status of a message sent through a project's own provider is counted as
 * the project's, not the installation's.
 */
export function buildProviderStatusCallbackUrl(
  baseCallbackUrl: string | undefined,
  channel: "sms" | "call",
  providerSegment: string,
): string | undefined {
  if (!baseCallbackUrl) {
    return undefined;
  }

  const withoutHash: string = baseCallbackUrl.split("#")[0] || "";
  const queryStart: number = withoutHash.indexOf("?");
  const withoutQuery: string =
    queryStart === -1 ? withoutHash : withoutHash.slice(0, queryStart);
  const providerConfig: NotificationProviderConfig =
    getProviderConfigOfCallback(
      Object.fromEntries(
        new URLSearchParams(
          queryStart === -1 ? "" : withoutHash.slice(queryStart + 1),
        ),
      ),
    );

  const defaultMarker: string = `/notification/${channel}/status-callback/`;
  const providerMarker: string = `/notification/${channel}/${providerSegment}/`;

  const providerUrl: string = withoutQuery.includes(defaultMarker)
    ? withoutQuery.replace(defaultMarker, providerMarker)
    : withoutQuery;

  return providerUrl
    ? withProviderConfig(providerUrl, providerConfig)
    : undefined;
}
