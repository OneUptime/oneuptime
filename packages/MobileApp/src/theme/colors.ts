export interface ColorTokens {
  // Background
  /** The canvas behind every screen. */
  backgroundPrimary: string;
  /** Headers, sheets, the tab bar and inputs. */
  backgroundSecondary: string;
  /** Muted fills: pressed rows, tracks, skeletons. */
  backgroundTertiary: string;
  /** Cards and grouped lists. */
  backgroundElevated: string;

  // Accent
  /** A soft tint of the action colour, for selected and highlighted surfaces. */
  cardAccent: string;
  /** A second, cooler accent for charts and calendar-like content. */
  accentCyan: string;
  accentCyanBg: string;

  // Border
  /** Inputs and outlined buttons. */
  borderDefault: string;
  /** Hairlines: card edges and separators. */
  borderSubtle: string;

  // Text
  textPrimary: string;
  textSecondary: string;
  textTertiary: string;
  /** Labels on filled action, success, warning and error controls. */
  textInverse: string;

  // Severity
  severityCritical: string;
  severityCriticalBg: string;
  severityMajor: string;
  severityMajorBg: string;
  severityMinor: string;
  severityMinorBg: string;
  severityWarning: string;
  severityWarningBg: string;
  severityInfo: string;
  severityInfoBg: string;

  // State
  stateAcknowledged: string;
  stateResolved: string;

  // On-Call
  oncallActive: string;
  oncallActiveBg: string;
  oncallInactive: string;
  oncallInactiveBg: string;

  // Action
  actionPrimary: string;
  actionPrimaryPressed: string;
  actionDestructive: string;
  actionDestructivePressed: string;

  // Status
  statusSuccess: string;
  statusSuccessBg: string;
  statusError: string;
  statusErrorBg: string;
  statusWarning: string;
  statusWarningBg: string;
  statusInfo: string;
  statusInfoBg: string;

  /** Scrim behind sheets and dialogs. */
  overlay: string;
}

/*
 * Quiet and precise. Surfaces are neutral greys with no hue of their own, so
 * the only colour on a screen is the colour that means something: OneUptime
 * indigo for what can be pressed, and red, amber and green for how a service
 * is doing. Cards are separated from the canvas by a hairline rather than a
 * tint or a glow, the way the system's own grouped lists are.
 */
export const lightColors: ColorTokens = {
  backgroundPrimary: "#F5F5F7",
  backgroundSecondary: "#FFFFFF",
  backgroundTertiary: "#EDEDF1",
  backgroundElevated: "#FFFFFF",

  cardAccent: "#EFEFFD",
  accentCyan: "#0E7490",
  accentCyanBg: "#E6F4F7",

  borderDefault: "#D3D3DA",
  borderSubtle: "#E6E6EB",

  textPrimary: "#0E0E12",
  textSecondary: "#54545F",
  textTertiary: "#686873",
  textInverse: "#FFFFFF",

  severityCritical: "#C0261C",
  severityCriticalBg: "#FEF1F0",
  severityMajor: "#B0470A",
  severityMajorBg: "#FEF3EA",
  severityMinor: "#875800",
  severityMinorBg: "#FCF5DC",
  severityWarning: "#935900",
  severityWarningBg: "#FDF5E2",
  severityInfo: "#4338CA",
  severityInfoBg: "#EFEFFD",

  stateAcknowledged: "#935F00",
  stateResolved: "#087A4A",

  oncallActive: "#087A4A",
  oncallActiveBg: "#EAF6EF",
  oncallInactive: "#585863",
  oncallInactiveBg: "#EEEEF2",

  actionPrimary: "#4F46E5",
  actionPrimaryPressed: "#4338CA",
  actionDestructive: "#C0261C",
  actionDestructivePressed: "#9E1F17",

  statusSuccess: "#087A4A",
  statusSuccessBg: "#EAF6EF",
  statusError: "#C0261C",
  statusErrorBg: "#FEF1F0",
  statusWarning: "#A14A06",
  statusWarningBg: "#FEF5E8",
  statusInfo: "#4338CA",
  statusInfoBg: "#EFEFFD",

  overlay: "rgba(14, 14, 18, 0.4)",
};

/*
 * Night pages are the ones an on-call app exists for, so dark mode follows the
 * system. The canvas is close to black and cards step up from it in neutral
 * greys, never navy. Filled controls use light, saturated colours with dark
 * labels, which keeps every label above 4.5:1 without dimming the action
 * colour into mud.
 */
export const darkColors: ColorTokens = {
  backgroundPrimary: "#0A0A0C",
  backgroundSecondary: "#121215",
  backgroundTertiary: "#232328",
  backgroundElevated: "#17171A",

  cardAccent: "#1D1E3B",
  accentCyan: "#5CD3E6",
  accentCyanBg: "#10292F",

  borderDefault: "#3A3A42",
  borderSubtle: "#26262C",

  textPrimary: "#F2F2F4",
  textSecondary: "#ABABB5",
  textTertiary: "#8E8E99",
  textInverse: "#0A0A0C",

  severityCritical: "#FF8F86",
  severityCriticalBg: "#331716",
  severityMajor: "#FDB022",
  severityMajorBg: "#33250E",
  severityMinor: "#F5D162",
  severityMinorBg: "#2E2810",
  severityWarning: "#F5B36B",
  severityWarningBg: "#33240F",
  severityInfo: "#A8ACFC",
  severityInfoBg: "#1F2041",

  stateAcknowledged: "#F5B36B",
  stateResolved: "#4ADE9A",

  oncallActive: "#4ADE9A",
  oncallActiveBg: "#0F2B1E",
  oncallInactive: "#A0A0AA",
  oncallInactiveBg: "#1E1E23",

  actionPrimary: "#9196FB",
  actionPrimaryPressed: "#A8ACFC",
  actionDestructive: "#FF8F86",
  actionDestructivePressed: "#FFA9A2",

  statusSuccess: "#4ADE9A",
  statusSuccessBg: "#0F2B1E",
  statusError: "#FF8F86",
  statusErrorBg: "#331716",
  statusWarning: "#F5B36B",
  statusWarningBg: "#33240F",
  statusInfo: "#A8ACFC",
  statusInfoBg: "#1F2041",

  overlay: "rgba(0, 0, 0, 0.6)",
};
