import React from "react";
import { Pressable, Text, View, type ViewStyle } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { elevation, radius, spacing, typography } from "../theme/tokens";
import { getReadableIndicatorColor, withAlpha } from "../utils/color";
import StatusPill, { type StatusTone } from "./StatusPill";

interface ResponseRowProps {
  title: string;
  kind: string;
  number?: string;
  time: string;
  state?: string;
  stateColor: string;
  severity?: string;
  severityColor?: string;
  context?: string;
  contextLabel?: string;
  /** The icon beside the context line; a monitor's pulse unless a row says otherwise. */
  contextIcon?: keyof typeof Ionicons.glyphMap;
  /** Optional second context line (e.g. detection count on security cases). */
  secondaryContext?: string;
  secondaryContextIcon?: keyof typeof Ionicons.glyphMap;
  /**
   * One short word or two that this row needs a decision ("Approval needed"),
   * drawn as a pill under the title. The words carry the meaning.
   */
  badge?: { label: string; tone: StatusTone };
  projectName?: string;
  muted?: boolean;
  /**
   * The row whose record is open in the detail pane beside the list, on a
   * window wide enough for both. Drawn the way the project sheet marks the
   * current project: an accent border on a soft accent fill.
   */
  selected?: boolean;
  /**
   * The forward chevron says "this opens a new screen". Beside a detail pane
   * a row opens on the right instead, so the list leaves it out.
   */
  showChevron?: boolean;
  accessibilityLabel: string;
  accessibilityHint: string;
  onPress: () => void;
  /** Optional inline footer bar (e.g. Quick Ack / Quick Resolve) rendered inside the card. */
  footer?: React.ReactNode;
  /** Suppress default bottom margin when an attached quick-action sits beneath. */
  noBottomMargin?: boolean;
}

function getSeverityBadgePalette(
  severity: string,
  colors: ReturnType<typeof useTheme>["theme"]["colors"],
): { text: string; background: string } {
  const lower: string = severity.trim().toLowerCase();
  if (
    lower.includes("critical") ||
    lower.includes("sev 0") ||
    lower.includes("sev0") ||
    lower.includes("p0") ||
    lower.includes("urgent")
  ) {
    return {
      text: colors.severityCritical,
      background: colors.severityCriticalBg,
    };
  }
  if (
    lower.includes("major") ||
    lower.includes("high") ||
    lower.includes("sev 1") ||
    lower.includes("sev1") ||
    lower.includes("p1")
  ) {
    return {
      text: colors.severityMajor,
      background: colors.severityMajorBg,
    };
  }
  if (
    lower.includes("warning") ||
    lower.includes("medium") ||
    lower.includes("sev 2") ||
    lower.includes("sev2") ||
    lower.includes("p2")
  ) {
    return {
      text: colors.severityWarning,
      background: colors.severityWarningBg,
    };
  }
  if (
    lower.includes("minor") ||
    lower.includes("low") ||
    lower.includes("sev 3") ||
    lower.includes("sev3") ||
    lower.includes("p3")
  ) {
    return {
      text: colors.severityMinor,
      background: colors.severityMinorBg,
    };
  }
  if (lower.includes("info")) {
    return {
      text: colors.severityInfo,
      background: colors.severityInfoBg,
    };
  }
  return {
    text: colors.textSecondary,
    background: colors.backgroundTertiary,
  };
}

/**
 * A scan-friendly response card: status first, then the problem, then where
 * it came from. State is always spelled out; the coloured dot only repeats it.
 */
export default function ResponseRow({
  title,
  kind,
  number,
  time,
  state,
  stateColor,
  severity,
  severityColor,
  context,
  contextLabel,
  contextIcon = "pulse-outline",
  secondaryContext,
  secondaryContextIcon = "pulse-outline",
  badge,
  projectName,
  muted,
  selected = false,
  showChevron = true,
  accessibilityLabel,
  accessibilityHint,
  onPress,
  footer,
  noBottomMargin = false,
}: ResponseRowProps): React.JSX.Element {
  const { theme } = useTheme();
  const meta: string = [number, kind].filter(Boolean).join(" · ");
  const readableStateColor: string = getReadableIndicatorColor(
    stateColor,
    selected ? theme.colors.cardAccent : theme.colors.backgroundElevated,
    theme.dark,
  );
  const severityPalette: { text: string; background: string } | null = severity
    ? getSeverityBadgePalette(severity, theme.colors)
    : null;
  const readableSeverityDot: string | null =
    severityColor &&
    severityPalette?.background === theme.colors.backgroundTertiary
      ? getReadableIndicatorColor(
          severityColor,
          theme.colors.backgroundTertiary,
          theme.dark,
        )
      : null;

  const accentRailColor: string | null = muted
    ? null
    : severityPalette && severityPalette.text !== theme.colors.textSecondary
      ? severityPalette.text
      : readableStateColor;

  return (
    <Pressable
      onPress={onPress}
      accessibilityRole="button"
      accessibilityLabel={accessibilityLabel}
      accessibilityHint={accessibilityHint}
      accessibilityState={{ selected }}
      aria-selected={selected}
      style={({ pressed }: { pressed: boolean }): ViewStyle => {
        return {
          // The thicker selected border must not shift the row's content.
          padding: spacing.lg - (selected ? 1 : 0),
          marginBottom: noBottomMargin ? 0 : spacing.md,
          borderRadius: radius.lg,
          overflow: "hidden",
          borderWidth: selected ? 2 : 1,
          borderColor: selected
            ? theme.colors.actionPrimary
            : theme.colors.borderSubtle,
          backgroundColor: selected
            ? theme.colors.cardAccent
            : pressed
              ? theme.colors.backgroundTertiary
              : theme.colors.backgroundElevated,
          transform: pressed && !selected ? [{ scale: 0.992 }] : undefined,
          ...elevation(muted ? "none" : "card", theme.dark),
        };
      }}
    >
      {accentRailColor ? (
        <View
          testID="response-accent-rail"
          pointerEvents="none"
          style={{
            position: "absolute",
            left: 0,
            top: 0,
            bottom: 0,
            width: 3.5,
            backgroundColor: accentRailColor,
          }}
        />
      ) : null}
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.sm,
        }}
      >
        <View
          style={{
            flex: 1,
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            columnGap: spacing.sm,
            rowGap: spacing.xs,
          }}
        >
          <View
            testID="response-status-marker"
            style={{
              width: 10,
              height: 10,
              borderRadius: 5,
              backgroundColor: readableStateColor,
              borderWidth: 1,
              borderColor: withAlpha(
                theme.colors.textPrimary,
                theme.dark ? 0.16 : 0.1,
              ),
              opacity: muted ? 0.6 : 1,
            }}
          />
          {state ? (
            <Text
              style={{
                ...typography.footnote,
                fontWeight: "700",
                color: theme.colors.textPrimary,
              }}
            >
              {state}
            </Text>
          ) : null}
          {severity && severityPalette ? (
            <View
              testID="response-severity-badge"
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.xs,
                paddingHorizontal: spacing.sm,
                paddingVertical: 2,
                borderRadius: radius.pill,
                backgroundColor: severityPalette.background,
                borderWidth: 1,
                borderColor: withAlpha(
                  severityPalette.text,
                  theme.dark ? 0.28 : 0.18,
                ),
              }}
            >
              {readableSeverityDot ? (
                <View
                  style={{
                    width: 6,
                    height: 6,
                    borderRadius: 3,
                    backgroundColor: readableSeverityDot,
                  }}
                />
              ) : null}
              <Text
                style={{
                  ...typography.caption,
                  fontWeight: "700",
                  color: severityPalette.text,
                }}
              >
                {severity}
              </Text>
            </View>
          ) : null}
        </View>
        <Text
          style={{
            ...typography.footnote,
            color: theme.colors.textTertiary,
            fontVariant: ["tabular-nums"],
          }}
        >
          {time}
        </Text>
      </View>

      <View
        style={{
          flexDirection: "row",
          alignItems: "flex-start",
          gap: spacing.sm,
          marginTop: spacing.sm,
        }}
      >
        <Text
          numberOfLines={3}
          style={{
            ...typography.headline,
            fontSize: 16,
            lineHeight: 22,
            letterSpacing: -0.2,
            flex: 1,
            minWidth: 0,
            color: muted
              ? theme.colors.textSecondary
              : theme.colors.textPrimary,
          }}
        >
          {title}
        </Text>
        {showChevron ? (
          <Ionicons
            testID="response-row-chevron"
            name="chevron-forward"
            size={18}
            color={theme.colors.textTertiary}
            style={{ marginTop: 2 }}
          />
        ) : null}
      </View>

      {badge ? (
        <StatusPill
          testID="response-row-badge"
          label={badge.label}
          tone={badge.tone}
          size="sm"
          style={{ marginTop: spacing.sm }}
        />
      ) : null}

      <View
        style={{
          marginTop: spacing.sm,
          flexDirection: footer ? "row" : "column",
          alignItems: footer ? "flex-end" : "stretch",
          justifyContent: footer ? "space-between" : "flex-start",
          gap: spacing.sm,
        }}
      >
        <View style={{ flex: footer ? 1 : undefined, minWidth: 0, gap: 3 }}>
          <Text
            numberOfLines={1}
            style={{
              ...typography.footnote,
              color: theme.colors.textSecondary,
              fontVariant: ["tabular-nums"],
            }}
          >
            {meta}
          </Text>
          {context ? (
            <View
              style={{
                flexDirection: "row",
                alignItems: "flex-start",
                gap: spacing.xs + 2,
              }}
            >
              <Ionicons
                name={contextIcon}
                size={13}
                color={theme.colors.textTertiary}
                style={{ marginTop: 2 }}
              />
              <Text
                numberOfLines={2}
                style={{
                  ...typography.footnote,
                  flex: 1,
                  color: theme.colors.textSecondary,
                }}
              >
                {contextLabel ? `${contextLabel}: ${context}` : context}
              </Text>
            </View>
          ) : null}
          {secondaryContext ? (
            <View
              style={{
                flexDirection: "row",
                alignItems: "flex-start",
                gap: spacing.xs + 2,
              }}
            >
              <Ionicons
                name={secondaryContextIcon}
                size={13}
                color={theme.colors.textTertiary}
                style={{ marginTop: 2 }}
              />
              <Text
                numberOfLines={1}
                style={{
                  ...typography.footnote,
                  flex: 1,
                  color: theme.colors.textSecondary,
                }}
              >
                {secondaryContext}
              </Text>
            </View>
          ) : null}
          {projectName ? (
            <Text
              numberOfLines={1}
              style={{
                ...typography.footnote,
                color: theme.colors.textSecondary,
              }}
            >
              {projectName}
            </Text>
          ) : null}
        </View>
        {footer ? <View style={{ flexShrink: 0 }}>{footer}</View> : null}
      </View>
    </Pressable>
  );
}
