import React, { useEffect, useRef, useState } from "react";
import {
  AccessibilityInfo,
  ActivityIndicator,
  Animated,
  Pressable,
  StyleSheet,
  Text,
  View,
  type DimensionValue,
  type StyleProp,
  type ViewStyle,
} from "react-native";
import { LinearGradient } from "expo-linear-gradient";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { elevation, radius, spacing, typography } from "../theme/tokens";
import { getReadableIndicatorColor, withAlpha } from "../utils/color";
import { formatDateTime, formatRelativeTime } from "../utils/date";
import { OBSERVER_PAGE_TEXT } from "../oncall/observerPage";
import IconBadge from "./IconBadge";
import SectionHeader from "./SectionHeader";
import { getToneColors, type StatusTone } from "./StatusPill";

type IconName = keyof typeof Ionicons.glyphMap;

/** What `formatDateTime` and `formatRelativeTime` print for a missing time. */
const UNKNOWN_TIME: string = "—";

/**
 * "2h ago · 30 Aug 2026, 10:07" for a note or feed entry.
 *
 * The relative half is what a responder scans for; the absolute half is what
 * goes into a post-mortem. A timestamp the server did not send stays a single
 * em dash, so nothing reads as a time that was never recorded.
 */
export function formatResponseTimestamp(dateString: string): string {
  const absolute: string = formatDateTime(dateString);
  if (absolute === UNKNOWN_TIME) {
    return UNKNOWN_TIME;
  }
  return `${formatRelativeTime(dateString)} · ${absolute}`;
}

/**
 * "Declared 2h ago" for the header, or nothing when the server sent no usable
 * time - a header line that says "Declared —" helps nobody.
 */
export function describeResponseAge(
  verb: string,
  dateString: string | undefined,
): string | undefined {
  const relative: string = formatRelativeTime(dateString ?? "");
  return relative === UNKNOWN_TIME ? undefined : `${verb} ${relative}`;
}

/*
 * Where a record stands for the reader. "pagedAgain": it is acknowledged and
 * still not resolved, and its policy is paging the reader again about it
 * (the acknowledgement timeout) - the reader has a page to answer.
 * "pagedToHelp": it is acknowledged and still not resolved, and somebody
 * asked for the reader by hand - a page sent from a chat, a policy started
 * by hand - so the reader has a page to answer about a record somebody else
 * is on: paged, not paged again.
 * "observer": the reader is paged about it only as an observer
 * (oncall/observerPage.ts) and has not said they have seen it yet - they
 * are kept informed while others respond, whatever state it is in.
 */
export type ResponseStage =
  | "open"
  | "acknowledged"
  | "pagedAgain"
  | "pagedToHelp"
  | "observer"
  | "resolved";

export function getResponseStage(
  isResolved: boolean,
  isAcknowledged: boolean,
  isPagedAgain: boolean = false,
  isObserver: boolean = false,
  isPagedToHelp: boolean = false,
): ResponseStage {
  if (isResolved) {
    return "resolved";
  }
  if (isAcknowledged && isPagedAgain) {
    return isPagedToHelp ? "pagedToHelp" : "pagedAgain";
  }
  if (isObserver) {
    return "observer";
  }
  return isAcknowledged ? "acknowledged" : "open";
}

/*
 * The titles deliberately avoid the words servers use for state names
 * ("Acknowledged", "Resolved"): the state pill already says those, and the
 * guidance is about what to do next.
 */
const stageAppearance: Record<
  ResponseStage,
  { tone: StatusTone; icon: IconName; title: string }
> = {
  open: {
    tone: "warning",
    icon: "alert-circle-outline",
    title: "Needs a responder",
  },
  acknowledged: {
    tone: "info",
    icon: "construct-outline",
    title: "Response in progress",
  },
  pagedAgain: {
    tone: "warning",
    icon: "alarm-outline",
    title: "You're being paged again",
  },
  pagedToHelp: {
    tone: "warning",
    icon: "alarm-outline",
    title: "You're being paged",
  },
  // The server's own words for an observer's page (oncall/observerPage.ts).
  observer: {
    tone: "info",
    icon: "eye-outline",
    title: OBSERVER_PAGE_TEXT.label,
  },
  resolved: {
    tone: "success",
    icon: "checkmark-circle-outline",
    title: "Response complete",
  },
};

export function getResponseStageAppearance(stage: ResponseStage): {
  tone: StatusTone;
  icon: IconName;
  title: string;
} {
  return stageAppearance[stage];
}

/*
 * The narrowest a response action may be before the actions wrap onto rows
 * of their own. Its icon and "Acknowledge" in bold take about 130 points, so
 * at 128 points the two actions shared a row down to a 342-point window: on
 * a 344-point foldable cover screen the label reached the button's border,
 * and on a 360-point phone it came within 4 points of it. From 148 they
 * stack, each the card's width, on windows narrower than about 382 points.
 *
 * The label keeps its natural width and never shrinks: "Acknowledge" is one
 * word, and a label shrunk to fit on iOS or Android breaks it across two
 * lines, "Acknowledg" above "e", on 390-point iPhones where it otherwise
 * only uses some of the padding. (Browsers never shrink a word below its
 * own width, so the web suite cannot see this.)
 */
export const RESPONSE_ACTION_MIN_WIDTH: number = 148;

/*
 * Paged again, the first action is "Acknowledge again": two words, which a
 * row too narrow for them breaks across two lines - in a browser too. Its
 * icon and words in bold take about 176 points, 208 with the button's
 * padding, so that one action asks for 224 (ResponseAction.minWidth) while
 * Resolve and Escalate keep RESPONSE_ACTION_MIN_WIDTH. On a phone it takes
 * the card's first row, filled, and the two others share the row under it
 * wherever two fit (a 308-point card, from a 382-point window), each on a
 * row of its own below that; on a tablet all three sit in one row.
 */
export const PAGE_AGAIN_ACTION_MIN_WIDTH: number = 224;

/** Icons for the two response actions, shared by every detail screen. */
export const responseActionIcons: Readonly<{
  acknowledge: IconName;
  resolve: IconName;
}> = {
  acknowledge: "eye-outline",
  resolve: "checkmark-circle-outline",
};

interface DetailHeaderIconButtonProps {
  icon: IconName;
  accessibilityLabel: string;
  onPress: () => void;
  testID?: string;
}

/**
 * Compact 44pt utility icon button placed in the top-right corner of a detail
 * screen header (e.g. Open in Web, Share) so utility links never crowd
 * commander action rows or squeeze the navigation bar's project switcher.
 */
export function DetailHeaderIconButton({
  icon,
  accessibilityLabel,
  onPress,
  testID,
}: DetailHeaderIconButtonProps): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <Pressable
      testID={testID}
      accessibilityRole="button"
      accessibilityLabel={accessibilityLabel}
      onPress={onPress}
      style={({ pressed }: { pressed: boolean }): ViewStyle => {
        return {
          width: 44,
          height: 44,
          borderRadius: radius.md,
          alignItems: "center",
          justifyContent: "center",
          borderWidth: 1,
          borderColor: theme.colors.borderSubtle,
          backgroundColor: pressed
            ? theme.colors.backgroundTertiary
            : theme.colors.backgroundElevated,
          transform: pressed ? [{ scale: 0.95 }] : undefined,
          ...elevation("card", theme.dark),
        };
      }}
    >
      <Ionicons name={icon} size={19} color={theme.colors.textSecondary} />
    </Pressable>
  );
}

interface ResponseDetailHeaderProps {
  title: string;
  kind: string;
  number?: string;
  state?: string;
  stateColor: string;
  severity?: string;
  /** Server colour for the severity flag; the word always carries the meaning. */
  severityColor?: string;
  /** One short line under the pills, e.g. "Declared 2h ago". */
  meta?: string;
  /** Utility icon actions aligned to the top-right of the header. */
  headerActions?: React.ReactNode;
}

function getDetailSeverityPalette(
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

/** The resource at the top of a detail page: what it is, and where it stands. */
export function ResponseDetailHeader({
  title,
  kind,
  number,
  state,
  stateColor,
  severity,
  severityColor,
  meta,
  headerActions,
}: ResponseDetailHeaderProps): React.JSX.Element {
  const { theme } = useTheme();
  const severityPalette: { text: string; background: string } | null = severity
    ? getDetailSeverityPalette(severity, theme.colors)
    : null;
  const useSemanticSeverity: boolean = Boolean(
    severityPalette &&
      severityPalette.background !== theme.colors.backgroundTertiary,
  );
  return (
    <View
      testID="response-detail-header"
      style={{
        paddingTop: spacing.xs,
        marginBottom: spacing.xl,
        gap: spacing.sm,
      }}
    >
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: spacing.sm,
        }}
      >
        <View
          style={{
            flex: 1,
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: spacing.sm,
          }}
        >
          <Text
            style={{
              ...typography.overline,
              color: theme.colors.actionPrimary,
            }}
          >
            {kind}
          </Text>
          {number ? (
            <View
              style={{
                paddingHorizontal: spacing.sm,
                paddingVertical: 2,
                borderRadius: radius.sm,
                backgroundColor: theme.colors.backgroundTertiary,
                borderWidth: 1,
                borderColor: theme.colors.borderSubtle,
              }}
            >
              <Text
                style={{
                  ...typography.caption,
                  fontWeight: "700",
                  color: theme.colors.textSecondary,
                  fontVariant: ["tabular-nums"],
                }}
              >
                {number}
              </Text>
            </View>
          ) : null}
        </View>
        {headerActions ? (
          <View
            testID="detail-header-actions"
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.xs + 2,
              flexShrink: 0,
            }}
          >
            {headerActions}
          </View>
        ) : null}
      </View>
      <Text
        accessibilityRole="header"
        style={{
          ...typography.title,
          color: theme.colors.textPrimary,
        }}
      >
        {title}
      </Text>
      {state || severity ? (
        <View
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: spacing.sm,
            marginTop: spacing.xs,
          }}
        >
          {state ? (
            <View
              testID="detail-state-pill"
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.sm,
                minHeight: 32,
                paddingHorizontal: spacing.md,
                paddingVertical: spacing.xs + 2,
                borderRadius: radius.pill,
                backgroundColor: theme.colors.backgroundElevated,
                borderWidth: 1,
                borderColor: theme.colors.borderSubtle,
              }}
            >
              <View
                testID="detail-state-dot"
                style={{
                  height: 10,
                  width: 10,
                  borderRadius: 5,
                  backgroundColor: getReadableIndicatorColor(
                    stateColor,
                    theme.colors.backgroundElevated,
                    theme.dark,
                  ),
                  borderWidth: 1,
                  borderColor: withAlpha(
                    theme.colors.textPrimary,
                    theme.dark ? 0.16 : 0.1,
                  ),
                }}
              />
              <Text
                style={{
                  ...typography.subhead,
                  fontWeight: "700",
                  color: theme.colors.textPrimary,
                }}
              >
                {state}
              </Text>
            </View>
          ) : null}
          {severity && severityPalette ? (
            <View
              testID="detail-severity-pill"
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.xs + 2,
                minHeight: 32,
                paddingHorizontal: spacing.md,
                paddingVertical: spacing.xs + 2,
                borderRadius: radius.pill,
                backgroundColor: severityPalette.background,
                borderWidth: 1,
                borderColor: useSemanticSeverity
                  ? withAlpha(severityPalette.text, theme.dark ? 0.3 : 0.2)
                  : theme.colors.borderSubtle,
              }}
            >
              <Ionicons
                name="flag"
                size={13}
                color={
                  useSemanticSeverity
                    ? severityPalette.text
                    : severityColor ?? theme.colors.textSecondary
                }
              />
              <Text
                style={{
                  ...typography.subhead,
                  fontWeight: "700",
                  color: severityPalette.text,
                }}
              >
                {severity}
              </Text>
            </View>
          ) : null}
        </View>
      ) : null}
      {meta ? (
        <View
          style={{
            flexDirection: "row",
            alignItems: "center",
            gap: spacing.xs + 2,
          }}
        >
          <Ionicons
            name="time-outline"
            size={14}
            color={theme.colors.textTertiary}
          />
          <Text
            style={{
              ...typography.footnote,
              color: theme.colors.textTertiary,
            }}
          >
            {meta}
          </Text>
        </View>
      ) : null}
    </View>
  );
}

interface ResponseGuidanceProps {
  tone: StatusTone;
  icon: IconName;
  title: string;
  message: string;
  /** Usually the response actions, so the next step sits beside its buttons. */
  children?: React.ReactNode;
  testID?: string;
}

/**
 * Where the response stands and what to do next, in one card.
 *
 * The text is a polite live region: when a responder acknowledges or resolves,
 * the new guidance is announced without stealing focus from the button.
 */
export function ResponseGuidance({
  tone,
  icon,
  title,
  message,
  children,
  testID = "response-guidance",
}: ResponseGuidanceProps): React.JSX.Element {
  const { theme } = useTheme();
  const toneColors: { text: string; background: string } = getToneColors(
    theme,
    tone,
  );
  const hasChildren: boolean = React.Children.toArray(children).length > 0;

  return (
    <View
      testID={testID}
      style={{
        marginBottom: spacing.xl,
        padding: spacing.lg,
        gap: spacing.lg,
        borderRadius: radius.lg,
        overflow: "hidden",
        backgroundColor: theme.colors.backgroundElevated,
        borderWidth: 1,
        borderColor: theme.colors.borderSubtle,
        ...elevation("card", theme.dark),
      }}
    >
      <LinearGradient
        pointerEvents="none"
        colors={[
          withAlpha(toneColors.text, theme.dark ? 0.12 : 0.06),
          "transparent",
        ]}
        start={{ x: 0.5, y: 0 }}
        end={{ x: 0.5, y: 0.7 }}
        style={StyleSheet.absoluteFill}
      />
      <View
        pointerEvents="none"
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          height: 3,
          backgroundColor: toneColors.text,
        }}
      />
      <View
        style={{
          flexDirection: "row",
          alignItems: "flex-start",
          gap: spacing.md,
        }}
      >
        <IconBadge
          testID={`${testID}-icon`}
          name={icon}
          color={toneColors.text}
          background={toneColors.background}
        />
        <View
          testID={`${testID}-content`}
          accessibilityLiveRegion="polite"
          style={{ flex: 1, gap: spacing.xxs }}
        >
          <Text
            style={{
              ...typography.headline,
              color: theme.colors.textPrimary,
            }}
          >
            {title}
          </Text>
          <Text
            style={{
              ...typography.subhead,
              color: theme.colors.textSecondary,
            }}
          >
            {message}
          </Text>
        </View>
      </View>
      {hasChildren ? children : null}
    </View>
  );
}

export interface ResponseAction {
  key?: string;
  label: string;
  accessibilityLabel: string;
  busyAccessibilityLabel?: string;
  onPress: () => void | Promise<void>;
  primary?: boolean;
  icon?: IconName;
  /*
   * The narrowest this one action may be before the row wraps, where its
   * label needs more than the row's own minimum: "Acknowledge again"
   * (PAGE_AGAIN_ACTION_MIN_WIDTH). The wider of the two applies.
   */
  minWidth?: number;
}

export function ResponseActions({
  actions,
  busy,
  busyActionKey,
  style,
  minWidth = RESPONSE_ACTION_MIN_WIDTH,
}: {
  actions: ResponseAction[];
  busy: boolean;
  /** When set alongside `busy`, only the matching button renders a spinner. */
  busyActionKey?: string | null;
  style?: StyleProp<ViewStyle>;
  /*
   * The narrowest each action may be before they stack: a screen whose labels
   * are longer than "Acknowledge" ("Assign to me") asks for more, so a label
   * never breaks across two lines inside its button.
   */
  minWidth?: number;
}): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <View
      testID="response-actions"
      style={[
        {
          flexDirection: "row",
          flexWrap: "wrap",
          gap: spacing.md,
          marginBottom: spacing.xxl,
        },
        style,
      ]}
    >
      {actions.map((action: ResponseAction) => {
        const actionKey: string = action.key ?? action.accessibilityLabel;
        const isActionSpinning: boolean =
          busy && (!busyActionKey || busyActionKey === actionKey);
        const contentColor: string = action.primary
          ? theme.colors.textInverse
          : theme.colors.textPrimary;
        return (
          <Pressable
            key={action.accessibilityLabel}
            onPress={action.onPress}
            disabled={busy}
            accessibilityRole="button"
            accessibilityLabel={
              busy
                ? action.busyAccessibilityLabel ?? action.accessibilityLabel
                : action.accessibilityLabel
            }
            accessibilityState={{ disabled: busy, busy: isActionSpinning }}
            aria-disabled={busy}
            aria-busy={isActionSpinning}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                flex: 1,
                flexDirection: "row",
                gap: spacing.sm,
                minWidth: Math.max(minWidth, action.minWidth ?? 0),
                minHeight: 54,
                paddingVertical: spacing.md,
                paddingHorizontal: spacing.lg,
                borderRadius: radius.md,
                overflow: "hidden",
                justifyContent: "center",
                alignItems: "center",
                borderWidth: action.primary ? 0 : 1,
                borderColor: theme.colors.borderDefault,
                backgroundColor: action.primary
                  ? pressed
                    ? theme.colors.actionPrimaryPressed
                    : theme.colors.actionPrimary
                  : pressed
                    ? theme.colors.backgroundTertiary
                    : theme.colors.backgroundElevated,
                opacity: busy ? 0.65 : 1,
                transform: [{ scale: pressed && !busy ? 0.98 : 1 }],
                ...(action.primary && !busy
                  ? {
                      boxShadow: theme.dark
                        ? "0px 4px 14px rgba(142, 149, 251, 0.22)"
                        : "0px 4px 14px rgba(79, 70, 229, 0.28), 0px 1px 2px rgba(79, 70, 229, 0.16)",
                    }
                  : {}),
              };
            }}
          >
            {action.primary && !busy ? (
              <LinearGradient
                pointerEvents="none"
                colors={["rgba(255, 255, 255, 0.16)", "rgba(0, 0, 0, 0.08)"]}
                start={{ x: 0.5, y: 0 }}
                end={{ x: 0.5, y: 1 }}
                style={StyleSheet.absoluteFill}
              />
            ) : null}
            {isActionSpinning ? (
              <ActivityIndicator size="small" color={contentColor} />
            ) : (
              <>
                {action.icon ? (
                  <Ionicons name={action.icon} size={20} color={contentColor} />
                ) : null}
                <Text
                  style={{
                    ...typography.headline,
                    fontWeight: "700",
                    color: contentColor,
                  }}
                >
                  {action.label}
                </Text>
              </>
            )}
          </Pressable>
        );
      })}
    </View>
  );
}

export interface CommanderActionItem {
  testID?: string;
  label: string;
  accessibilityLabel: string;
  icon: IconName;
  iconColor?: string;
  emphasized?: boolean;
  disabled?: boolean;
  onPress: () => void;
}

/**
 * Symmetrical quick-action tile grid for incident, alert, and episode
 * commander controls — eliminates ragged multi-row pill clouds while keeping
 * every target comfortable (>= 48pt tall) across phones and tablets.
 */
export function CommanderActionGrid({
  items,
  testID,
}: {
  items: CommanderActionItem[];
  testID?: string;
}): React.JSX.Element | null {
  const { theme } = useTheme();
  if (items.length === 0) {
    return null;
  }

  return (
    <View
      testID={testID}
      style={{
        flexDirection: "row",
        flexWrap: "wrap",
        gap: spacing.sm,
        marginBottom: spacing.xl,
      }}
    >
      {items.map((item: CommanderActionItem) => {
        const tint: string = item.iconColor ?? theme.colors.actionPrimary;
        return (
          <Pressable
            key={item.testID ?? item.label}
            testID={item.testID}
            accessibilityRole="button"
            accessibilityLabel={item.accessibilityLabel}
            accessibilityState={item.disabled ? { disabled: true } : undefined}
            disabled={item.disabled}
            onPress={item.onPress}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                flexBasis: "30%",
                flexGrow: 1,
                minWidth: 96,
                minHeight: 72,
                paddingHorizontal: spacing.sm,
                paddingVertical: spacing.sm + 2,
                borderRadius: radius.md + 2,
                alignItems: "center",
                justifyContent: "center",
                gap: spacing.xs + 2,
                borderWidth: 1,
                borderColor: item.emphasized
                  ? withAlpha(tint, theme.dark ? 0.4 : 0.28)
                  : theme.colors.borderSubtle,
                backgroundColor: item.emphasized
                  ? pressed
                    ? withAlpha(tint, theme.dark ? 0.24 : 0.16)
                    : withAlpha(tint, theme.dark ? 0.14 : 0.08)
                  : pressed
                    ? theme.colors.backgroundTertiary
                    : theme.colors.backgroundElevated,
                opacity: item.disabled ? 0.55 : 1,
                transform:
                  pressed && !item.disabled ? [{ scale: 0.97 }] : undefined,
                ...elevation("card", theme.dark),
              };
            }}
          >
            <IconBadge name={item.icon} color={tint} size="sm" />
            <Text
              numberOfLines={1}
              style={{
                ...typography.caption,
                fontWeight: "600",
                color: item.emphasized ? tint : theme.colors.textPrimary,
                textAlign: "center",
              }}
            >
              {item.label}
            </Text>
          </Pressable>
        );
      })}
    </View>
  );
}

/**
 * A titled card. Direct children are separated by hairlines, so a list of
 * info rows reads as one group without each row drawing its own border.
 */
export function ResponseSection({
  title,
  children,
  iconName,
  count,
  actionLabel,
  onAction,
  testID,
}: {
  title: string;
  children: React.ReactNode;
  iconName?: IconName;
  count?: number;
  actionLabel?: string;
  onAction?: () => void;
  testID?: string;
}): React.JSX.Element {
  const { theme } = useTheme();
  const items: React.ReactNode[] = React.Children.toArray(children);
  return (
    <View testID={testID} style={{ marginBottom: spacing.xxl }}>
      <SectionHeader
        title={title}
        iconName={iconName}
        count={count}
        actionLabel={actionLabel}
        onAction={onAction}
      />
      <View
        testID="response-section-card"
        style={{
          borderRadius: radius.lg,
          paddingHorizontal: spacing.lg,
          paddingVertical: spacing.xs,
          backgroundColor: theme.colors.backgroundElevated,
          borderWidth: 1,
          borderColor: theme.colors.borderSubtle,
          ...elevation("card", theme.dark),
        }}
      >
        {items.map((item: React.ReactNode, index: number) => {
          return (
            <View
              key={index}
              style={{
                paddingVertical: items.length > 1 ? 0 : spacing.md,
                borderTopWidth: index > 0 ? 1 : 0,
                borderTopColor: theme.colors.borderSubtle,
              }}
            >
              {item}
            </View>
          );
        })}
      </View>
    </View>
  );
}

export function ResponseInfoRow({
  label,
  value,
}: {
  label: string;
  value: string | number;
}): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "flex-start",
        gap: spacing.lg,
        minHeight: 44,
        paddingVertical: spacing.md,
      }}
    >
      <Text
        style={{
          ...typography.subhead,
          width: 96,
          flexShrink: 0,
          color: theme.colors.textSecondary,
        }}
      >
        {label}
      </Text>
      <Text
        selectable
        style={{
          ...typography.subhead,
          flex: 1,
          fontWeight: "500",
          color: theme.colors.textPrimary,
        }}
      >
        {value}
      </Text>
    </View>
  );
}

export function ResponseMonitorsRow({
  label,
  monitors,
  onPressMonitor,
}: {
  label: string;
  monitors: Array<{ _id: string; name: string }>;
  onPressMonitor: (monitorId: string) => void;
}): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "flex-start",
        gap: spacing.lg,
        minHeight: 44,
        paddingVertical: spacing.md,
      }}
    >
      <Text
        style={{
          ...typography.subhead,
          width: 96,
          flexShrink: 0,
          paddingTop: 2,
          color: theme.colors.textSecondary,
        }}
      >
        {label}
      </Text>
      <View
        style={{
          flex: 1,
          flexDirection: "row",
          flexWrap: "wrap",
          gap: spacing.xs,
        }}
      >
        {monitors.map((monitor: { _id: string; name: string }) => {
          if (!monitor._id) {
            return (
              <Text
                key={monitor.name}
                selectable
                style={{
                  ...typography.subhead,
                  fontWeight: "500",
                  color: theme.colors.textPrimary,
                }}
              >
                {monitor.name}
              </Text>
            );
          }

          return (
            <Pressable
              key={monitor._id}
              testID={`monitor-link-${monitor._id}`}
              accessibilityRole="button"
              accessibilityLabel={`Open monitor ${monitor.name}`}
              onPress={() => {
                onPressMonitor(monitor._id);
              }}
              style={({ pressed }: { pressed: boolean }): ViewStyle => {
                return {
                  flexDirection: "row",
                  alignItems: "center",
                  gap: 4,
                  paddingHorizontal: spacing.sm,
                  paddingVertical: spacing.xs,
                  borderRadius: radius.sm,
                  borderWidth: 1,
                  borderColor: theme.colors.borderDefault,
                  backgroundColor: pressed
                    ? theme.colors.backgroundTertiary
                    : theme.colors.backgroundPrimary,
                };
              }}
            >
              <Text
                style={{
                  ...typography.subhead,
                  fontWeight: "600",
                  color: theme.colors.actionPrimary,
                }}
              >
                {monitor.name}
              </Text>
              <Ionicons
                name="chevron-forward"
                size={14}
                color={theme.colors.actionPrimary}
              />
            </Pressable>
          );
        })}
      </View>
    </View>
  );
}

/**
 * The shape of a detail page while it loads: header, guidance card with its
 * two buttons, and a section card, so nothing jumps when the data lands.
 *
 * The pulse waits for the reduce-motion answer and never starts if the person
 * asked for stillness, or if the question itself fails.
 */
export function ResponseDetailSkeleton(): React.JSX.Element {
  const { theme } = useTheme();
  const opacity: Animated.Value = useRef(new Animated.Value(1)).current;
  const [reduceMotion, setReduceMotion] = useState<boolean | null>(null);

  useEffect((): (() => void) => {
    let active: boolean = true;
    AccessibilityInfo.isReduceMotionEnabled()
      .then((enabled: boolean): void => {
        if (active) {
          setReduceMotion(enabled);
        }
      })
      .catch((): void => {
        if (active) {
          setReduceMotion(true);
        }
      });
    return (): void => {
      active = false;
    };
  }, []);

  useEffect((): (() => void) | undefined => {
    if (reduceMotion !== false) {
      return undefined;
    }
    const animation: Animated.CompositeAnimation = Animated.loop(
      Animated.sequence([
        Animated.timing(opacity, {
          toValue: 0.55,
          duration: 850,
          useNativeDriver: true,
        }),
        Animated.timing(opacity, {
          toValue: 1,
          duration: 850,
          useNativeDriver: true,
        }),
      ]),
    );
    animation.start();
    return (): void => {
      animation.stop();
    };
  }, [opacity, reduceMotion]);

  const block: (
    width: DimensionValue | undefined,
    height: number,
    extra?: ViewStyle,
  ) => React.JSX.Element = (
    width: DimensionValue | undefined,
    height: number,
    extra?: ViewStyle,
  ): React.JSX.Element => {
    return (
      <View
        style={{
          width,
          height,
          borderRadius: radius.sm,
          backgroundColor: theme.colors.backgroundTertiary,
          ...extra,
        }}
      />
    );
  };

  const surface: ViewStyle = {
    borderRadius: radius.lg,
    backgroundColor: theme.colors.backgroundElevated,
    borderWidth: 1,
    borderColor: theme.colors.borderSubtle,
    ...elevation("card", theme.dark),
  };

  return (
    <Animated.View
      testID="response-detail-skeleton"
      accessible
      accessibilityRole="progressbar"
      accessibilityLabel="Loading content"
      style={{ opacity }}
    >
      <View style={{ gap: spacing.sm, marginBottom: spacing.xl }}>
        {block(88, 12)}
        {block("88%", 26, { marginTop: spacing.xs })}
        {block("56%", 26)}
        <View
          style={{
            flexDirection: "row",
            gap: spacing.sm,
            marginTop: spacing.xs,
          }}
        >
          {block(104, 32, { borderRadius: radius.pill })}
          {block(80, 32, { borderRadius: radius.pill })}
        </View>
      </View>
      <View
        style={{
          ...surface,
          padding: spacing.lg,
          gap: spacing.lg,
          marginBottom: spacing.xxl,
        }}
      >
        <View style={{ flexDirection: "row", gap: spacing.md }}>
          {block(38, 38, { borderRadius: radius.md })}
          <View style={{ flex: 1, gap: spacing.sm, paddingTop: 2 }}>
            {block("48%", 14)}
            {block("92%", 12)}
            {block("70%", 12)}
          </View>
        </View>
        <View style={{ flexDirection: "row", gap: spacing.md }}>
          {block(undefined, 54, { flex: 1, borderRadius: radius.md })}
          {block(undefined, 54, { flex: 1, borderRadius: radius.md })}
        </View>
      </View>
      {block(96, 18, { marginBottom: spacing.md })}
      <View
        style={{
          ...surface,
          paddingHorizontal: spacing.lg,
          paddingVertical: spacing.xs,
        }}
      >
        {[0, 1, 2].map((index: number) => {
          return (
            <View
              key={index}
              style={{
                flexDirection: "row",
                gap: spacing.lg,
                paddingVertical: spacing.md + 2,
                borderTopWidth: index > 0 ? 1 : 0,
                borderTopColor: theme.colors.borderSubtle,
              }}
            >
              {block(72, 14)}
              {block(index === 1 ? "40%" : "55%", 14)}
            </View>
          );
        })}
      </View>
    </Animated.View>
  );
}
