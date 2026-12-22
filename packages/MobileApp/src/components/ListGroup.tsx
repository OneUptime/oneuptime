import React from "react";
import {
  Pressable,
  StyleSheet,
  View,
  type StyleProp,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { elevation, radius, spacing, touchTarget } from "../theme/tokens";
import AppText from "./AppText";

/*
 * Where a row's text starts inside the group: the row's own padding, plus
 * the icon column and its gap when the row has an icon. Separators start
 * here, so a hairline runs under the words it divides rather than under the
 * icons, as the system's grouped lists draw it.
 */
export const LIST_ROW_ICON_SIZE: number = 20;
const LIST_ROW_ICON_COLUMN: number = 24;

interface ListGroupProps {
  title?: string;
  /** Short help text shown under the group. */
  footer?: string;
  children: React.ReactNode;
  style?: StyleProp<ViewStyle>;
  /**
   * How far in from the group's edge each separator starts. By default a
   * separator lines up with the text of the row below it: under the title of
   * a ListItem with an icon, at the rows' padding otherwise.
   */
  separatorInset?: number;
  testID?: string;
}

export const LIST_SEPARATOR_INSET: number = spacing.lg;
export const LIST_SEPARATOR_INSET_WITH_ICON: number =
  spacing.lg + LIST_ROW_ICON_COLUMN + spacing.md;

function defaultSeparatorInset(row: React.ReactNode): number {
  if (
    React.isValidElement<{ icon?: unknown }>(row) &&
    row.type === ListItem &&
    row.props.icon
  ) {
    return LIST_SEPARATOR_INSET_WITH_ICON;
  }
  return LIST_SEPARATOR_INSET;
}

/**
 * An inset, rounded group of rows with hairline separators - the settings-list
 * pattern people know from both iOS and Android. A separator is inset to the
 * rows' text (`insetSeparators`, on by default) so the group reads as one
 * surface rather than a stack of boxes.
 */
export function ListGroup({
  title,
  footer,
  children,
  style,
  separatorInset,
  testID,
}: ListGroupProps): React.JSX.Element {
  const { theme } = useTheme();
  const rows: React.ReactNode[] =
    React.Children.toArray(children).filter(Boolean);

  return (
    <View testID={testID} style={[{ gap: spacing.sm }, style]}>
      {title ? (
        <AppText
          variant="overline"
          tone="secondary"
          accessibilityRole="header"
          style={{ marginLeft: spacing.lg, marginBottom: -spacing.xxs }}
        >
          {title}
        </AppText>
      ) : null}
      <View
        style={{
          borderRadius: radius.lg,
          backgroundColor: theme.colors.backgroundElevated,
          borderWidth: 1,
          borderColor: theme.colors.borderSubtle,
          overflow: "hidden",
          ...elevation("card", theme.dark),
        }}
      >
        {rows.map((row: React.ReactNode, index: number) => {
          /*
           * Children.toArray gives every element a key from its original
           * slot, so a row keeps its identity (and its state) when a
           * conditional row before it is hidden. Keying by position instead
           * remounted every row after the one that disappeared.
           */
          const rowKey: React.Key =
            React.isValidElement(row) && row.key !== null ? row.key : index;
          return (
            <View key={rowKey}>
              {row}
              {index > 0 ? (
                <View
                  testID="list-group-separator"
                  pointerEvents="none"
                  style={{
                    position: "absolute",
                    top: 0,
                    left: separatorInset ?? defaultSeparatorInset(row),
                    right: 0,
                    height: StyleSheet.hairlineWidth,
                    backgroundColor: theme.colors.borderSubtle,
                  }}
                />
              ) : null}
            </View>
          );
        })}
      </View>
      {footer ? (
        <AppText
          variant="footnote"
          tone="secondary"
          style={{ marginHorizontal: spacing.lg }}
        >
          {footer}
        </AppText>
      ) : null}
    </View>
  );
}

export interface ListItemProps {
  title: string;
  subtitle?: string;
  /** A secondary value, e.g. the connected server address. */
  value?: string;
  icon?: keyof typeof Ionicons.glyphMap;
  iconColor?: string;
  leading?: React.ReactNode;
  trailing?: React.ReactNode;
  destructive?: boolean;
  onPress?: () => void;
  showChevron?: boolean;
  /**
   * What the row opens is showing in the detail pane beside this list, on a
   * window wide enough for both. Drawn on the soft accent fill.
   */
  selected?: boolean;
  accessibilityLabel?: string;
  accessibilityHint?: string;
  selectableValue?: boolean;
  /**
   * When false, the outer Pressable stays tappable for sighted users while
   * letting an interactive trailing child (such as a Switch) remain the sole
   * screen-reader control without duplicate labels.
   */
  accessibleContainer?: boolean;
  disabled?: boolean;
  testID?: string;
}

/** One row inside a ListGroup. */
export function ListItem({
  title,
  subtitle,
  value,
  icon,
  iconColor,
  leading,
  trailing,
  destructive = false,
  onPress,
  showChevron,
  selected = false,
  accessibilityLabel,
  accessibilityHint,
  selectableValue,
  accessibleContainer = true,
  disabled = false,
  testID,
}: ListItemProps): React.JSX.Element {
  const { theme } = useTheme();
  /*
   * A row's icon is a quiet marker of what the row is, drawn bare in the
   * secondary ink. Colour is kept for what it means: a destructive row, or a
   * caller's status colour.
   */
  const tint: string = destructive
    ? theme.colors.actionDestructive
    : iconColor ?? theme.colors.textSecondary;
  const chevron: boolean = showChevron ?? Boolean(onPress && !trailing);

  const content: React.JSX.Element = (
    <View
      style={{
        minHeight: touchTarget + 4,
        paddingHorizontal: spacing.lg,
        paddingVertical: spacing.md - 1,
        flexDirection: "row",
        alignItems: "center",
        gap: spacing.md,
      }}
    >
      {leading ??
        (icon ? (
          <View
            testID={testID ? `${testID}-icon` : undefined}
            style={{
              width: LIST_ROW_ICON_COLUMN,
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <Ionicons name={icon} size={LIST_ROW_ICON_SIZE} color={tint} />
          </View>
        ) : null)}
      <View style={{ flex: 1, gap: 1 }}>
        <AppText
          variant="body"
          weight="500"
          color={destructive ? theme.colors.actionDestructive : undefined}
        >
          {title}
        </AppText>
        {subtitle ? (
          <AppText variant="footnote" tone="secondary">
            {subtitle}
          </AppText>
        ) : null}
        {value ? (
          <AppText
            variant="subhead"
            tone="secondary"
            selectable={selectableValue}
          >
            {value}
          </AppText>
        ) : null}
      </View>
      {trailing}
      {chevron ? (
        <Ionicons
          name="chevron-forward"
          size={17}
          color={theme.colors.textTertiary}
          style={{ marginRight: -spacing.xs }}
        />
      ) : null}
    </View>
  );

  if (!onPress) {
    return (
      <View testID={testID} accessible={false}>
        {content}
      </View>
    );
  }

  return (
    <Pressable
      testID={testID}
      accessible={accessibleContainer}
      accessibilityRole={accessibleContainer ? "button" : undefined}
      accessibilityLabel={
        accessibleContainer ? accessibilityLabel ?? title : undefined
      }
      accessibilityHint={
        accessibleContainer ? accessibilityHint ?? subtitle : undefined
      }
      /*
       * The label replaces the row's text for screen readers, so without this
       * the current setting ("System", a server address) is never read out.
       */
      accessibilityValue={
        accessibleContainer && value ? { text: value } : undefined
      }
      accessibilityState={
        accessibleContainer ? { selected, disabled } : undefined
      }
      aria-selected={accessibleContainer ? selected : undefined}
      disabled={disabled}
      onPress={onPress}
      style={({ pressed }: { pressed: boolean }): ViewStyle => {
        return {
          backgroundColor: selected
            ? theme.colors.cardAccent
            : pressed
              ? theme.colors.backgroundTertiary
              : "transparent",
          opacity: disabled ? 0.6 : 1,
        };
      }}
    >
      {content}
    </Pressable>
  );
}
