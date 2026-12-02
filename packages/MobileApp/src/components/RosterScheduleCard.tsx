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
import { formatShiftTime, formatTimeUntil } from "../utils/duration";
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
  const nextStartLabel: string | null = formatShiftTime(
    schedule.rosterNextStartAt,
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
    <Card
      testID={`roster-card-${schedule._id}`}
      style={[
        { overflow: "hidden" },
        isCovered
          ? null
          : { borderColor: withAlpha(colors.statusWarning, 0.45) },
      ]}
    >
      <View
        pointerEvents="none"
        style={{
          position: "absolute",
          left: 0,
          top: 0,
          bottom: 0,
          width: 3.5,
          backgroundColor: isCovered
            ? colors.oncallActive
            : colors.statusWarning,
        }}
      />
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
              weight="700"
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
        {isMe ? <StatusPill label="YOU" tone="success" size="sm" /> : null}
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
              <AppText
                variant="footnote"
                tone="secondary"
                style={{ flex: 1 }}
              >{`Next: ${displayNameForUser(schedule.nextUserOnRoster)}${nextStartLabel ? ` · ${nextStartLabel}` : ""}`}</AppText>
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
                borderWidth: 1,
                borderColor: isCovered
                  ? colors.borderDefault
                  : withAlpha(colors.statusWarning, 0.45),
                backgroundColor: isCovered
                  ? pressed
                    ? colors.backgroundTertiary
                    : colors.cardAccent
                  : pressed
                    ? withAlpha(colors.statusWarning, 0.24)
                    : colors.statusWarningBg,
              };
            }}
          >
            <Ionicons
              name={isCovered ? "swap-horizontal-outline" : "shield-outline"}
              size={16}
              color={isCovered ? colors.actionPrimary : colors.statusWarning}
            />
            <AppText
              variant="subhead"
              weight="600"
              color={isCovered ? colors.actionPrimary : colors.statusWarning}
            >
              {coverLabel}
            </AppText>
          </Pressable>
        ) : null}
      </View>
    </Card>
  );
}
