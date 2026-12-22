export type TelemetryPrivacyTab = "logs" | "traces" | "metrics";

export const TELEMETRY_PRIVACY_TAB_QUERY_PARAM: string = "tab";

export function parseTelemetryPrivacyTab(
  raw: string | null | undefined,
): TelemetryPrivacyTab {
  const normalized: string = (raw || "").trim().toLowerCase();

  if (normalized === "traces" || normalized === "trace") {
    return "traces";
  }

  if (normalized === "metrics" || normalized === "metric") {
    return "metrics";
  }

  return "logs";
}
