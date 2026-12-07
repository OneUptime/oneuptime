/*
 * Rewrites the base status callback URL prepared by SmsService/CallService
 * (which carries the per-log ID and unguessable statusCallbackToken) to a
 * provider-specific callback path and strips Twilio-only #retry fragments.
 */
export function buildProviderStatusCallbackUrl(
  baseCallbackUrl: string | undefined,
  channel: "sms" | "call",
  providerSegment: string,
): string | undefined {
  if (!baseCallbackUrl) {
    return undefined;
  }

  // Strip Twilio's "#rc=..." retry fragment and query params not needed by other providers.
  const withoutHash: string = baseCallbackUrl.split("#")[0] || "";
  const withoutQuery: string = withoutHash.split("?")[0] || "";

  const defaultMarker: string = `/notification/${channel}/status-callback/`;
  const providerMarker: string = `/notification/${channel}/${providerSegment}/`;

  if (withoutQuery.includes(defaultMarker)) {
    return withoutQuery.replace(defaultMarker, providerMarker);
  }

  return withoutQuery || undefined;
}
