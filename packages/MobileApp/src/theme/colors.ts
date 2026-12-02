export interface ColorTokens {
  // Background
  /** The canvas behind every screen. */
  backgroundPrimary: string;
  /** Headers, sheets and inputs. */
  backgroundSecondary: string;
  /** Muted fills: pressed rows, tracks, skeletons. */
  backgroundTertiary: string;
  /** Cards and grouped lists. */
  backgroundElevated: string;

  // Accent
  /** A soft tint of the action colour, for selected and highlighted surfaces. */
  cardAccent: string;
  backgroundGlass: string;
  iconBackground: string;

  // Gradient
  accentGradientStart: string;
  accentGradientMid: string;
  accentGradientEnd: string;
  accentCyan: string;
  accentCyanBg: string;
  surfaceGlow: string;
  headerGradient: string;
  gradientStart: string;
  gradientEnd: string;

  // Border
  borderDefault: string;
  borderSubtle: string;
  borderGlass: string;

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
  stateCreated: string;
  stateAcknowledged: string;
  stateResolved: string;
  stateInvestigating: string;
  stateMuted: string;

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

export const lightColors: ColorTokens = {
  // Crisp alabaster-slate canvas keeps pure white cards luminous without heavy borders.
  backgroundPrimary: "#F5F6FA",
  backgroundSecondary: "#FFFFFF",
  backgroundTertiary: "#ECEEF5",
  backgroundElevated: "#FFFFFF",

  // Accent
  cardAccent: "#EEF0FF",
  backgroundGlass: "#FFFFFF",
  iconBackground: "#EEF0FF",

  // OneUptime royal indigo identifies interactive controls and rich hero gradients.
  accentGradientStart: "#5B52F0",
  accentGradientMid: "#4F46E5",
  accentGradientEnd: "#3730A3",
  accentCyan: "#0E7490",
  accentCyanBg: "#E3F4F7",
  surfaceGlow: "rgba(79, 70, 229, 0.08)",
  headerGradient: "rgba(79, 70, 229, 0.06)",
  gradientStart: "rgba(79, 70, 229, 0.07)",
  gradientEnd: "transparent",

  // Border
  borderDefault: "#D0D5E2",
  borderSubtle: "#E4E7F0",
  borderGlass: "#E4E7F0",

  // Text
  textPrimary: "#0B1220",
  textSecondary: "#475467",
  textTertiary: "#586477",
  textInverse: "#FFFFFF",

  // Severity
  severityCritical: "#B42318",
  severityCriticalBg: "#FEF0EF",
  severityMajor: "#B54708",
  severityMajorBg: "#FEF4E6",
  severityMinor: "#8A5A00",
  severityMinorBg: "#FEF7DA",
  severityWarning: "#935F00",
  severityWarningBg: "#FEF6E3",
  severityInfo: "#4F46E5",
  severityInfoBg: "#EEF0FF",

  // State
  stateCreated: "#B42318",
  stateAcknowledged: "#935F00",
  stateResolved: "#067647",
  stateInvestigating: "#B54708",
  stateMuted: "#5B6576",

  // On-Call
  oncallActive: "#067647",
  oncallActiveBg: "#E7F6EE",
  oncallInactive: "#5B6576",
  oncallInactiveBg: "#ECEEF2",

  // Action
  actionPrimary: "#4F46E5",
  actionPrimaryPressed: "#4338CA",
  actionDestructive: "#B42318",
  actionDestructivePressed: "#912018",

  // Status
  statusSuccess: "#067647",
  statusSuccessBg: "#E7F6EE",
  statusError: "#B42318",
  statusErrorBg: "#FEF0EF",
  statusWarning: "#935F00",
  statusWarningBg: "#FEF6E3",
  statusInfo: "#4F46E5",
  statusInfoBg: "#EEF0FF",

  overlay: "rgba(16, 24, 40, 0.45)",
};

/*
 * Night pages are the ones an on-call app exists for, so dark mode follows the
 * system. Filled controls use light, saturated colours with dark labels, which
 * keeps every label above 4.5:1 without dimming the action colour into mud.
 */
export const darkColors: ColorTokens = {
  backgroundPrimary: "#080A10",
  backgroundSecondary: "#10131C",
  backgroundTertiary: "#202636",
  backgroundElevated: "#161A26",

  cardAccent: "#1F244A",
  backgroundGlass: "#161A26",
  iconBackground: "#1F244A",

  // Deep midnight-indigo hero gradients keep 3 AM night views calm and legible with light text.
  accentGradientStart: "#2E2A78",
  accentGradientMid: "#352F96",
  accentGradientEnd: "#1E1B4B",
  accentCyan: "#5CD3E6",
  accentCyanBg: "#12303A",
  surfaceGlow: "rgba(129, 140, 248, 0.14)",
  headerGradient: "rgba(99, 102, 241, 0.14)",
  gradientStart: "rgba(99, 102, 241, 0.12)",
  gradientEnd: "transparent",

  borderDefault: "#333B52",
  borderSubtle: "#232838",
  borderGlass: "#232838",

  textPrimary: "#F5F7FA",
  textSecondary: "#B4BED0",
  textTertiary: "#9CA7BC",
  textInverse: "#080A10",

  severityCritical: "#FF8A80",
  severityCriticalBg: "#3A1A1A",
  severityMajor: "#FDB022",
  severityMajorBg: "#3A2A12",
  severityMinor: "#F5D162",
  severityMinorBg: "#352E12",
  severityWarning: "#FDB872",
  severityWarningBg: "#3A2A16",
  severityInfo: "#A5ABFF",
  severityInfoBg: "#23264A",

  stateCreated: "#FF8A80",
  stateAcknowledged: "#FDB872",
  stateResolved: "#4ADE9A",
  stateInvestigating: "#FDB022",
  stateMuted: "#98A1B0",

  oncallActive: "#4ADE9A",
  oncallActiveBg: "#123325",
  oncallInactive: "#98A1B0",
  oncallInactiveBg: "#1F232E",

  actionPrimary: "#8E95FB",
  actionPrimaryPressed: "#A5ABFF",
  actionDestructive: "#FF8A80",
  actionDestructivePressed: "#FFA39B",

  statusSuccess: "#4ADE9A",
  statusSuccessBg: "#123325",
  statusError: "#FF8A80",
  statusErrorBg: "#3A1A1A",
  statusWarning: "#FDB872",
  statusWarningBg: "#3A2A16",
  statusInfo: "#A5ABFF",
  statusInfoBg: "#23264A",

  overlay: "rgba(0, 0, 0, 0.6)",
};
