import React from "react";
import { Pressable, Text, View, type ViewStyle } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { getReadableIndicatorColor, rgbToHex, withAlpha } from "../utils/color";
import { ResponseSection } from "./ResponseDetailLayout";
import type { EpisodeMemberSummary } from "../api/incidentCommander";

interface EpisodeMembersSectionProps {
  title: string;
  members: EpisodeMemberSummary[];
  onPressMember: (recordId: string) => void;
  testID?: string;
}

/**
 * Tappable list of grouped incidents or alerts inside an episode detail screen.
 * Gives on-call responders immediate visibility into every member record that
 * will be affected by an episode-level state change.
 */
export default function EpisodeMembersSection({
  title,
  members,
  onPressMember,
  testID = "episode-members-section",
}: EpisodeMembersSectionProps): React.JSX.Element | null {
  const { theme } = useTheme();

  if (members.length === 0) {
    return null;
  }

  return (
    <ResponseSection
      title={title}
      iconName="layers-outline"
      count={members.length}
      testID={testID}
    >
      {members.map((member: EpisodeMemberSummary): React.JSX.Element => {
        const rawStateColor: string = member.stateColor
          ? rgbToHex(member.stateColor)
          : theme.colors.textTertiary;
        const dotColor: string = getReadableIndicatorColor(
          rawStateColor,
          theme.colors.backgroundElevated,
          theme.dark,
        );
        const severityColor: string | undefined = member.severityColor
          ? rgbToHex(member.severityColor)
          : undefined;
        const subtitleParts: string[] = [];
        if (member.number) {
          subtitleParts.push(member.number);
        }
        if (member.stateName) {
          subtitleParts.push(member.stateName);
        }
        if (member.severityName) {
          subtitleParts.push(member.severityName);
        }
        const subtitle: string = subtitleParts.join(" · ");

        return (
          <Pressable
            key={member._id}
            testID={`episode-member-${member.recordId}`}
            accessibilityRole="button"
            accessibilityLabel={
              subtitle ? `${member.title}, ${subtitle}` : member.title
            }
            onPress={(): void => {
              onPressMember(member.recordId);
            }}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.md,
                minHeight: 52,
                paddingVertical: spacing.sm + 2,
                opacity: pressed ? 0.65 : 1,
              };
            }}
          >
            <View
              style={{
                width: 10,
                height: 10,
                borderRadius: 5,
                backgroundColor: dotColor,
                borderWidth: 1,
                borderColor: withAlpha(
                  theme.colors.textPrimary,
                  theme.dark ? 0.16 : 0.1,
                ),
                flexShrink: 0,
              }}
            />
            <View style={{ flex: 1, gap: 2 }}>
              <Text
                numberOfLines={2}
                style={{
                  ...typography.subhead,
                  fontWeight: "600",
                  color: theme.colors.textPrimary,
                }}
              >
                {member.title}
              </Text>
              {subtitle ? (
                <View
                  style={{
                    flexDirection: "row",
                    flexWrap: "wrap",
                    alignItems: "center",
                    gap: spacing.xs + 2,
                  }}
                >
                  {member.number ? (
                    <Text
                      style={{
                        ...typography.caption,
                        fontWeight: "600",
                        color: theme.colors.textSecondary,
                        fontVariant: ["tabular-nums"],
                      }}
                    >
                      {member.number}
                    </Text>
                  ) : null}
                  {member.stateName ? (
                    <Text
                      style={{
                        ...typography.caption,
                        color: theme.colors.textSecondary,
                      }}
                    >
                      {member.number
                        ? `· ${member.stateName}`
                        : member.stateName}
                    </Text>
                  ) : null}
                  {member.severityName ? (
                    <View
                      style={{
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 3,
                        paddingHorizontal: spacing.xs + 2,
                        paddingVertical: 1,
                        borderRadius: radius.pill,
                        backgroundColor: theme.colors.backgroundTertiary,
                      }}
                    >
                      <Ionicons
                        name="flag"
                        size={10}
                        color={severityColor ?? theme.colors.textSecondary}
                      />
                      <Text
                        style={{
                          ...typography.caption,
                          fontWeight: "600",
                          color: theme.colors.textSecondary,
                        }}
                      >
                        {member.severityName}
                      </Text>
                    </View>
                  ) : null}
                </View>
              ) : null}
            </View>
            <Ionicons
              name="chevron-forward"
              size={16}
              color={theme.colors.textTertiary}
            />
          </Pressable>
        );
      })}
    </ResponseSection>
  );
}
