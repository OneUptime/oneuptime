import React, { useState } from "react";
import {
  View,
  Pressable,
  ActivityIndicator,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, touchTarget } from "../theme/tokens";
import { withAlpha } from "../utils/color";
import {
  formatShiftTime,
  formatShiftWindow,
  formatTimeUntil,
} from "../utils/duration";
import type { OnCallUserRef, ProjectOnCallScheduleItem } from "../api/types";
import AppText from "./AppText";
import Card from "./Card";
import StatusPill from "./StatusPill";

interface RosterScheduleCardProps {
  entry: ProjectOnCallScheduleItem;
  currentUserId: string | null;
  now: number;
  onShareCalendar?: (entry: ProjectOnCallScheduleItem) => void;
  isSharingCalendar?: boolean;
  onArrangeCover?: (
    entry: ProjectOnCallScheduleItem,
    direction: "cover-me" | "take-over",
  ) => void;
}

export function displayNameForUser(user: OnCallUserRef | null): string {
  return user ? user.name || user.email || "Unnamed user" : "Nobody";
}

/**
 * One or two letters for an avatar: the first letters of the first two words
 * of a name, or the first character of an email address.
 */
export function getInitials(label: string): string {
  const trimmed: string = label.trim();

  if (!trimmed) {
    return "?";
  }

  if (trimmed.includes("@") && !trimmed.includes(" ")) {
    return trimmed.charAt(0).toUpperCase();
  }

  const words: string[] = trimmed.split(/\s+/).filter(Boolean);
  return words
    .slice(0, 2)
    .map((word: string) => {
      return word.charAt(0);
    })
    .join("")
    .toUpperCase();
}

/** Current coverage and the next handoff remain separate, explicit facts. */
export default function RosterScheduleCard({
  entry,
  currentUserId,
  now,
  onShareCalendar,
  isSharingCalendar = false,
  onArrangeCover,
}: RosterScheduleCardProps): React.JSX.Element {
  const { theme } = useTheme();
  const { colors } = theme;
  const [isExpanded, setIsExpanded] = useState<boolean>(false);
  const schedule: ProjectOnCallScheduleItem["item"] = entry.item;
  const isCovered: boolean = Boolean(schedule.currentUserOnRoster);
  const isMe: boolean = Boolean(
    currentUserId && schedule.currentUserOnRoster?._id === currentUserId,
  );
  const currentName: string = displayNameForUser(schedule.currentUserOnRoster);
  const handoffLabel: string | null = formatTimeUntil(
    schedule.rosterHandoffAt,
    now,
  );
  const handoffExactLabel: string | null = formatShiftTime(
    schedule.rosterHandoffAt,
    now,
  );
  // From when until when. A turn whose end isn't worked out says only its start.
  const nextWindow: string | null = formatShiftWindow(
    schedule.rosterNextStartAt,
    schedule.rosterNextHandoffAt,
    now,
  );
  const coverDirection: "cover-me" | "take-over" = isMe
    ? "cover-me"
    : "take-over";
  const coverLabel: string = !isCovered
    ? "Cover gap"
    : isMe
      ? "Cover for me"
      : "Take over";

  return (
    /*
     * A gap is said once, in the coverage panel under the title: the card
     * around it stays a plain card, so a roster with several gaps does not
     * turn into a wall of orange.
     */
    <Card testID={`roster-card-${schedule._id}`}>
      <View
        style={{ flexDirection: "row", alignItems: "center", gap: spacing.md }}
      >
        <AppText variant="headline" style={{ flex: 1 }}>
          {schedule.name}
        </AppText>
        {onShareCalendar ? (
          <Pressable
            testID={`roster-share-${schedule._id}`}
            accessibilityRole="button"
            accessibilityLabel={`Share team calendar link for ${schedule.name}`}
            disabled={isSharingCalendar}
            accessibilityState={{
              disabled: isSharingCalendar,
              busy: isSharingCalendar,
            }}
            aria-disabled={isSharingCalendar}
            aria-busy={isSharingCalendar}
            onPress={(): void => {
              onShareCalendar(entry);
            }}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                width: touchTarget,
                height: touchTarget,
                borderRadius: radius.md,
                alignItems: "center",
                justifyContent: "center",
                backgroundColor: pressed
                  ? colors.backgroundTertiary
                  : colors.cardAccent,
                opacity: isSharingCalendar ? 0.6 : 1,
              };
            }}
          >
            {isSharingCalendar ? (
              <ActivityIndicator size="small" color={colors.actionPrimary} />
            ) : (
              <Ionicons
                name="share-outline"
                size={19}
                color={colors.actionPrimary}
              />
            )}
          </Pressable>
        ) : null}
      </View>

      <View
        testID={`roster-coverage-${schedule._id}`}
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.md,
          marginTop: spacing.md,
          padding: spacing.md,
          borderRadius: radius.md,
          backgroundColor: isCovered
            ? colors.backgroundTertiary
            : colors.statusWarningBg,
        }}
      >
        <View
          style={{
            width: 40,
            height: 40,
            borderRadius: 20,
            alignItems: "center",
            justifyContent: "center",
            backgroundColor: isCovered
              ? colors.oncallActiveBg
              : withAlpha(colors.statusWarning, theme.dark ? 0.2 : 0.14),
          }}
        >
          {isCovered ? (
            <AppText
              variant="subhead"
              weight="600"
              color={colors.oncallActive}
              accessible={false}
            >
              {getInitials(currentName)}
            </AppText>
          ) : (
            <Ionicons
              name="person-remove-outline"
              size={18}
              color={colors.statusWarning}
            />
          )}
        </View>
        <View style={{ flex: 1, gap: spacing.xxs }}>
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.xs + 2,
            }}
          >
            <View
              style={{
                width: 7,
                height: 7,
                borderRadius: 4,
                backgroundColor: isCovered
                  ? colors.oncallActive
                  : colors.statusWarning,
              }}
            />
            <AppText
              variant="caption"
              color={isCovered ? colors.textSecondary : colors.statusWarning}
            >
              {isCovered ? "On call now" : "Coverage gap"}
            </AppText>
          </View>
          <AppText
            variant="headline"
            color={isCovered ? colors.textPrimary : colors.statusWarning}
          >
            {isCovered ? currentName : "Nobody on call"}
          </AppText>
        </View>
        {isMe ? <StatusPill label="You" tone="success" size="sm" /> : null}
      </View>

      {handoffLabel || schedule.nextUserOnRoster ? (
        <View style={{ marginTop: spacing.md, gap: spacing.sm }}>
          {handoffLabel ? (
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.xs + 2,
              }}
            >
              <Ionicons
                name="log-out-outline"
                size={15}
                color={colors.textTertiary}
              />
              <AppText variant="footnote" tone="secondary" style={{ flex: 1 }}>
                Handoff
              </AppText>
              <AppText
                variant="footnote"
                weight="600"
                style={{ fontVariant: ["tabular-nums"] }}
              >
                {handoffLabel}
              </AppText>
            </View>
          ) : null}
          {schedule.nextUserOnRoster ? (
            <View
              testID={`roster-next-${schedule._id}`}
              style={{
                flexDirection: "row",
                alignItems: "flex-start",
                gap: spacing.xs + 2,
              }}
            >
              <Ionicons
                name="arrow-forward-circle-outline"
                size={15}
                color={colors.textTertiary}
                style={{ marginTop: 1 }}
              />
              <View style={{ flex: 1, gap: spacing.xxs }}>
                <AppText variant="footnote" tone="secondary">
                  {`Next: ${displayNameForUser(schedule.nextUserOnRoster)}`}
                </AppText>
                {nextWindow ? (
                  <AppText variant="footnote" tone="secondary">
                    {nextWindow}
                  </AppText>
                ) : null}
              </View>
            </View>
          ) : null}
        </View>
      ) : null}

      {isExpanded ? (
        <View
          testID={`roster-details-${schedule._id}`}
          style={{
            marginTop: spacing.md,
            paddingTop: spacing.md,
            borderTopWidth: 1,
            borderTopColor: colors.borderSubtle,
            gap: spacing.xs + 2,
          }}
        >
          <View
            style={{
              flexDirection: "row",
              justifyContent: "space-between",
              gap: spacing.sm,
            }}
          >
            <AppText variant="footnote" tone="secondary">
              Project
            </AppText>
            <AppText variant="footnote" weight="600">
              {entry.projectName}
            </AppText>
          </View>
          {schedule.currentUserOnRoster?.email ? (
            <View
              style={{
                flexDirection: "row",
                justifyContent: "space-between",
                gap: spacing.sm,
              }}
            >
              <AppText variant="footnote" tone="secondary">
                Current responder
              </AppText>
              <AppText
                variant="footnote"
                weight="600"
                numberOfLines={1}
                style={{ flexShrink: 1 }}
              >
                {schedule.currentUserOnRoster.email}
              </AppText>
            </View>
          ) : null}
          {handoffExactLabel ? (
            <View
              style={{
                flexDirection: "row",
                justifyContent: "space-between",
                gap: spacing.sm,
              }}
            >
              <AppText variant="footnote" tone="secondary">
                Handoff time
              </AppText>
              <AppText variant="footnote" weight="600">
                {handoffExactLabel}
              </AppText>
            </View>
          ) : null}
          {schedule.nextUserOnRoster?.email ? (
            <View
              style={{
                flexDirection: "row",
                justifyContent: "space-between",
                gap: spacing.sm,
              }}
            >
              <AppText variant="footnote" tone="secondary">
                Next responder
              </AppText>
              <AppText
                variant="footnote"
                weight="600"
                numberOfLines={1}
                style={{ flexShrink: 1 }}
              >
                {schedule.nextUserOnRoster.email}
              </AppText>
            </View>
          ) : null}
        </View>
      ) : null}

      <View
        style={{
          marginTop: spacing.md,
          paddingTop: spacing.md,
          borderTopWidth: 1,
          borderTopColor: colors.borderSubtle,
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: spacing.sm,
          flexWrap: "wrap",
        }}
      >
        <Pressable
          testID={`roster-details-toggle-${schedule._id}`}
          accessibilityRole="button"
          accessibilityLabel={
            isExpanded
              ? `Hide schedule details for ${schedule.name}`
              : `Show schedule details for ${schedule.name}`
          }
          accessibilityState={{ expanded: isExpanded }}
          aria-expanded={isExpanded}
          onPress={(): void => {
            setIsExpanded((prev: boolean) => {
              return !prev;
            });
          }}
          style={({ pressed }: { pressed: boolean }): ViewStyle => {
            return {
              minHeight: touchTarget,
              paddingHorizontal: spacing.md,
              borderRadius: radius.md,
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.xs,
              backgroundColor: pressed
                ? colors.backgroundTertiary
                : "transparent",
            };
          }}
        >
          <Ionicons
            name={isExpanded ? "chevron-up" : "chevron-down"}
            size={16}
            color={colors.textSecondary}
          />
          <AppText variant="subhead" weight="600" tone="secondary">
            {isExpanded ? "Hide details" : "Details"}
          </AppText>
        </Pressable>

        {onArrangeCover ? (
          <Pressable
            testID={`roster-cover-${schedule._id}`}
            accessibilityRole="button"
            accessibilityLabel={`${coverLabel} for ${schedule.name}`}
            onPress={(): void => {
              onArrangeCover(entry, coverDirection);
            }}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                minHeight: touchTarget,
                paddingHorizontal: spacing.md,
                borderRadius: radius.md,
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "center",
                gap: spacing.xs + 2,
                flexGrow: isCovered ? 0 : 1,
                // The fix for a gap is an action like any other: accent, not alarm.
                backgroundColor: pressed
                  ? withAlpha(colors.actionPrimary, theme.dark ? 0.24 : 0.14)
                  : colors.cardAccent,
              };
            }}
          >
            <Ionicons
              name={isCovered ? "swap-horizontal-outline" : "shield-outline"}
              size={16}
              color={colors.actionPrimary}
            />
            <AppText
              variant="subhead"
              weight="600"
              color={colors.actionPrimary}
            >
              {coverLabel}
            </AppText>
          </Pressable>
        ) : null}
      </View>
    </Card>
  );
}
