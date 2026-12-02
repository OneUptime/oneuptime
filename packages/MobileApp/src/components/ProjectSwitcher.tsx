import React, { createContext, useContext, useMemo, useState } from "react";
import {
  ActivityIndicator,
  FlatList,
  KeyboardAvoidingView,
  Modal,
  Platform,
  Pressable,
  StyleSheet,
  View,
  useWindowDimensions,
  type ListRenderItemInfo,
  type StyleProp,
  type ViewStyle,
} from "react-native";
import { LinearGradient } from "expo-linear-gradient";
import { Ionicons } from "@expo/vector-icons";
import {
  SafeAreaInsetsContext,
  type EdgeInsets,
} from "react-native-safe-area-context";
import { useProject } from "../hooks/useProject";
import { useTheme } from "../theme";
import type { ProjectItem } from "../api/types";
import { elevation, radius, spacing } from "../theme/tokens";
import {
  usePane,
  useWindowLayout,
  type ResolvedPaneLayout,
} from "../layout/WindowLayoutProvider";
import { SHEET_MAX_WIDTH, type WindowLayout } from "../layout/windowLayout";
import {
  getSheetBackdropLayout,
  getSheetCorners,
  type SheetPlacement,
} from "../layout/sheetPlacement";
import { useSheetPlacement } from "../layout/useSheetPlacement";
import AppText from "./AppText";
import Banner from "./Banner";
import GradientButton from "./GradientButton";
import IconBadge from "./IconBadge";
import SearchField from "./SearchField";
import { getInitials } from "../utils/text";

/** The project sheet: open or closed, and what has been typed into its search. */
interface ProjectSheetState {
  visible: boolean;
  search: string;
  setSearch: (value: string) => void;
  open: () => void;
  close: () => void;
}

function useProjectSheetState(): ProjectSheetState {
  const [visible, setVisible] = useState(false);
  const [search, setSearch] = useState("");
  return useMemo((): ProjectSheetState => {
    return {
      visible,
      search,
      setSearch,
      open: (): void => {
        setSearch("");
        setVisible(true);
      },
      close: (): void => {
        setVisible(false);
        setSearch("");
      },
    };
  }, [visible, search]);
}

const ProjectSheetContext: React.Context<ProjectSheetState | null> =
  createContext<ProjectSheetState | null>(null);

/*
 * One project sheet for the whole app.
 *
 * The switcher lives in a header, and on a foldable headers move: the list's
 * header belongs to the stack on a narrow window and to the list pane on a
 * wide one, and a detail screen shows the switcher only on a narrow window.
 * A sheet owned by the button closed the moment its header moved - halfway
 * through a search, or a choice. Owned here, above the navigation, the sheet
 * stays open through a fold, and every header's button opens this one.
 */
export function ProjectSwitcherHost({
  children,
}: {
  children: React.ReactNode;
}): React.JSX.Element {
  const sheet: ProjectSheetState = useProjectSheetState();
  return (
    <ProjectSheetContext.Provider value={sheet}>
      {children}
      <ProjectSheet sheet={sheet} />
    </ProjectSheetContext.Provider>
  );
}

/** Available in every workspace header; never offers an aggregate project. */
export default function ProjectSwitcher(): React.JSX.Element {
  const { theme } = useTheme();
  const { activeProject, isLoadingProjects } = useProject();
  const hostSheet: ProjectSheetState | null = useContext(ProjectSheetContext);
  const ownSheet: ProjectSheetState = useProjectSheetState();
  // Drawn outside the app's host (on its own in a test), it keeps a sheet of its own.
  const sheet: ProjectSheetState = hostSheet ?? ownSheet;
  const pane: ResolvedPaneLayout = usePane();
  const windowLayout: WindowLayout = useWindowLayout();
  const width: number = pane.width;
  /*
   * A phone on its side has a short navigation bar - iOS draws it 32 points
   * tall in a compact height - and the 44-point pill is taller than that
   * bar. On a short window the pill is slimmer: the project's name on a
   * smaller avatar, without the "Project" caption, and the touch area is
   * still 44 points tall.
   */
  const slim: boolean = windowLayout.heightClass === "compact";
  const avatarSize: number = slim ? 24 : 32;
  const activeInitials: string = getInitials(activeProject?.name);

  return (
    <>
      <Pressable
        testID="project-switcher"
        accessibilityRole="button"
        accessibilityLabel={
          activeProject
            ? `Switch project, current project ${activeProject.name}`
            : "Choose project"
        }
        accessibilityHint="Select the project shown across the app."
        accessibilityState={{ expanded: sheet.visible }}
        aria-expanded={sheet.visible}
        hitSlop={slim ? { top: 8, bottom: 8, left: 4, right: 4 } : 4}
        onPress={sheet.open}
        style={({ pressed }: { pressed: boolean }): StyleProp<ViewStyle> => {
          return {
            minHeight: slim ? 30 : 44,
            maxWidth: Math.min(300, Math.max(160, width - 128)),
            flexDirection: "row",
            alignItems: "center",
            gap: spacing.sm,
            paddingLeft: slim ? 3 : 6,
            paddingRight: spacing.md - 2,
            paddingVertical: slim ? 2 : 5,
            borderRadius: radius.pill,
            backgroundColor: pressed
              ? theme.colors.backgroundTertiary
              : theme.colors.backgroundElevated,
            borderWidth: 1,
            borderColor: theme.colors.borderSubtle,
            ...elevation("card", theme.dark),
          };
        }}
      >
        <View
          testID="project-switcher-avatar"
          style={{
            width: avatarSize,
            height: avatarSize,
            borderRadius: avatarSize / 2,
            overflow: "hidden",
            backgroundColor: theme.colors.actionPrimary,
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <LinearGradient
            pointerEvents="none"
            colors={["rgba(255, 255, 255, 0.2)", "rgba(0, 0, 0, 0.1)"]}
            start={{ x: 0, y: 0 }}
            end={{ x: 1, y: 1 }}
            style={StyleSheet.absoluteFill}
          />
          {activeInitials ? (
            <AppText
              variant={slim ? "caption" : "footnote"}
              weight="800"
              tone="inverse"
              maxFontSizeMultiplier={slim ? 1.2 : 1.3}
            >
              {activeInitials}
            </AppText>
          ) : (
            <Ionicons
              name="layers-outline"
              size={slim ? 14 : 15}
              color={theme.colors.textInverse}
            />
          )}
        </View>
        <View style={{ flexShrink: 1, minWidth: 0, gap: 0 }}>
          {slim ? null : (
            <AppText
              variant="caption"
              tone="secondary"
              weight="700"
              numberOfLines={1}
              maxFontSizeMultiplier={1.3}
              style={{
                fontSize: 10,
                lineHeight: 12,
                letterSpacing: 0.5,
                textTransform: "uppercase",
              }}
            >
              Project
            </AppText>
          )}
          <AppText
            variant="subhead"
            weight="700"
            numberOfLines={1}
            maxFontSizeMultiplier={1.3}
            style={{ lineHeight: 18, letterSpacing: -0.15 }}
          >
            {activeProject?.name ||
              (isLoadingProjects ? "Loading project…" : "Choose project")}
          </AppText>
        </View>
        <Ionicons
          name="chevron-down"
          size={15}
          color={theme.colors.textTertiary}
        />
      </Pressable>
      {hostSheet ? null : <ProjectSheet sheet={ownSheet} />}
    </>
  );
}

function ProjectSheet({
  sheet,
}: {
  sheet: ProjectSheetState;
}): React.JSX.Element {
  const { theme } = useTheme();
  const {
    activeProject,
    projectList,
    selectProject,
    isLoadingProjects,
    projectLoadError,
    refreshProjects,
  } = useProject();
  const { visible, search, setSearch, close } = sheet;
  const insets: EdgeInsets | null = useContext(SafeAreaInsetsContext);
  const { height } = useWindowDimensions();
  // Clear of a tabletop fold: over the half on the table, or above the fold while typing.
  const placement: SheetPlacement = useSheetPlacement();
  const paddingBottom: number = placement.paddingBottom;
  const filtered: ProjectItem[] = projectList.filter(
    (project: ProjectItem): boolean => {
      return project.name.toLowerCase().includes(search.trim().toLowerCase());
    },
  );

  const estimatedSheetHeight: number = Math.min(
    660,
    Math.max(300, 190 + Math.min(Math.max(projectList.length, 1), 7) * 68),
  );

  return (
    <Modal
      visible={visible}
      transparent
      animationType="slide"
      presentationStyle="overFullScreen"
      onRequestClose={close}
    >
      <KeyboardAvoidingView
        behavior={Platform.OS === "ios" ? "padding" : "height"}
        enabled={placement.avoidsKeyboard}
        style={{
          flex: 1,
          ...getSheetBackdropLayout(placement),
          backgroundColor: theme.colors.overlay,
        }}
      >
        <Pressable
          accessibilityRole="button"
          accessibilityLabel="Dismiss project switcher"
          onPress={close}
          style={{
            position: "absolute",
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
          }}
        />
        <View
          testID="project-switcher-sheet"
          accessibilityViewIsModal
          style={{
            height: Math.min(
              estimatedSheetHeight,
              placement.maxHeight ?? height - (insets?.top ?? 0) - 32,
            ),
            flexShrink: 1,
            width: "100%",
            maxWidth: SHEET_MAX_WIDTH,
            alignSelf: "center",
            backgroundColor: theme.colors.backgroundSecondary,
            ...getSheetCorners(placement, radius.xl),
            borderWidth: theme.dark ? 1 : 0,
            borderBottomWidth: placement.anchor === "top" && theme.dark ? 1 : 0,
            borderColor: theme.colors.borderSubtle,
            paddingTop: spacing.md,
            overflow: "hidden",
            ...elevation("overlay", theme.dark),
          }}
        >
          <View
            style={{
              width: 36,
              height: 5,
              borderRadius: radius.pill,
              backgroundColor: theme.colors.borderDefault,
              alignSelf: "center",
              marginBottom: spacing.sm,
            }}
          />
          <View
            style={{
              paddingHorizontal: spacing.xl,
              paddingBottom: spacing.lg,
              gap: spacing.md,
            }}
          >
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.md,
              }}
            >
              <AppText
                accessibilityRole="header"
                variant="title2"
                style={{ flex: 1 }}
              >
                Switch project
              </AppText>
              <Pressable
                accessibilityRole="button"
                accessibilityLabel="Close project switcher"
                onPress={close}
                style={({
                  pressed,
                }: {
                  pressed: boolean;
                }): StyleProp<ViewStyle> => {
                  return {
                    minWidth: 48,
                    minHeight: 48,
                    marginRight: -spacing.sm,
                    alignItems: "center",
                    justifyContent: "center",
                    opacity: pressed ? 0.6 : 1,
                  };
                }}
              >
                <View
                  style={{
                    width: 32,
                    height: 32,
                    borderRadius: 16,
                    alignItems: "center",
                    justifyContent: "center",
                    backgroundColor: theme.colors.backgroundTertiary,
                  }}
                >
                  <Ionicons
                    name="close"
                    size={18}
                    color={theme.colors.textSecondary}
                  />
                </View>
              </Pressable>
            </View>
            <AppText variant="subhead" tone="secondary">
              One project at a time. Your selection stays with you when you
              reopen the app.
            </AppText>
            <SearchField
              value={search}
              onChangeText={setSearch}
              placeholder="Search projects"
              accessibilityLabel="Search projects to switch"
            />
          </View>
          {projectLoadError ? (
            <View
              testID="project-switcher-error"
              style={{
                paddingHorizontal: spacing.xl,
                paddingBottom: spacing.lg,
                gap: spacing.md,
              }}
            >
              <Banner
                tone="danger"
                message="Could not load projects. Check your connection and try again."
              />
              <GradientButton
                label="Retry loading projects"
                variant="secondary"
                icon="refresh"
                onPress={refreshProjects}
                loading={isLoadingProjects}
              />
            </View>
          ) : null}
          <FlatList
            testID="project-switcher-list"
            data={filtered}
            keyExtractor={(project: ProjectItem): string => {
              return project._id;
            }}
            extraData={activeProject?._id}
            keyboardShouldPersistTaps="handled"
            keyboardDismissMode="on-drag"
            contentContainerStyle={{
              paddingHorizontal: spacing.xl,
              paddingBottom,
              gap: spacing.sm + 2,
            }}
            ListEmptyComponent={
              isLoadingProjects ? (
                <ActivityIndicator
                  accessibilityLabel="Loading projects"
                  color={theme.colors.actionPrimary}
                  style={{ marginTop: spacing.xxl }}
                />
              ) : (
                <View
                  testID="project-switcher-empty"
                  style={{
                    alignItems: "center",
                    gap: spacing.sm,
                    paddingVertical: spacing.xxl,
                    paddingHorizontal: spacing.lg,
                  }}
                >
                  <IconBadge
                    name={
                      projectList.length === 0
                        ? "folder-open-outline"
                        : "search-outline"
                    }
                    size="lg"
                    shape="circle"
                  />
                  <AppText
                    variant="headline"
                    align="center"
                    style={{ marginTop: spacing.xs }}
                  >
                    {projectList.length === 0
                      ? "No projects available"
                      : "No matching projects"}
                  </AppText>
                  <AppText variant="subhead" tone="secondary" align="center">
                    {projectList.length === 0
                      ? "Ask your team to invite you to a project."
                      : "Try another name or clear the search."}
                  </AppText>
                </View>
              )
            }
            renderItem={({
              item,
            }: ListRenderItemInfo<ProjectItem>): React.JSX.Element => {
              const selected: boolean = item._id === activeProject?._id;
              const initials: string = getInitials(item.name);
              return (
                <Pressable
                  testID={`project-switcher-option-${item._id}`}
                  accessibilityRole="radio"
                  accessibilityLabel={item.name}
                  accessibilityState={{ checked: selected }}
                  aria-checked={selected}
                  accessibilityHint="Show only this project's services and on-call work."
                  onPress={() => {
                    selectProject(item._id);
                    close();
                  }}
                  style={({
                    pressed,
                  }: {
                    pressed: boolean;
                  }): StyleProp<ViewStyle> => {
                    return {
                      minHeight: 72,
                      // The thicker selected border must not shift the row.
                      paddingHorizontal: spacing.lg - (selected ? 1 : 0),
                      paddingVertical: spacing.md - (selected ? 1 : 0),
                      borderWidth: selected ? 2 : 1,
                      borderColor: selected
                        ? theme.colors.actionPrimary
                        : theme.colors.borderSubtle,
                      borderRadius: radius.lg,
                      backgroundColor: selected
                        ? theme.colors.cardAccent
                        : pressed
                          ? theme.colors.backgroundTertiary
                          : theme.colors.backgroundElevated,
                      flexDirection: "row",
                      alignItems: "center",
                      gap: spacing.md,
                    };
                  }}
                >
                  <View
                    testID={`project-switcher-option-avatar-${item._id}`}
                    style={{
                      width: 40,
                      height: 40,
                      borderRadius: radius.md,
                      alignItems: "center",
                      justifyContent: "center",
                      backgroundColor: selected
                        ? theme.colors.actionPrimary
                        : theme.colors.cardAccent,
                    }}
                  >
                    {initials ? (
                      <AppText
                        variant="subhead"
                        weight="700"
                        color={
                          selected
                            ? theme.colors.textInverse
                            : theme.colors.actionPrimary
                        }
                        maxFontSizeMultiplier={1.3}
                      >
                        {initials}
                      </AppText>
                    ) : (
                      <Ionicons
                        name="folder-outline"
                        size={18}
                        color={
                          selected
                            ? theme.colors.textInverse
                            : theme.colors.actionPrimary
                        }
                      />
                    )}
                  </View>
                  <View style={{ flex: 1, minWidth: 0, gap: spacing.xxs }}>
                    <AppText variant="headline" numberOfLines={2}>
                      {item.name}
                    </AppText>
                    {selected ? (
                      <AppText variant="footnote" weight="600" tone="accent">
                        Current project
                      </AppText>
                    ) : null}
                  </View>
                  <Ionicons
                    name={selected ? "checkmark-circle" : "ellipse-outline"}
                    size={24}
                    color={
                      selected
                        ? theme.colors.actionPrimary
                        : theme.colors.textTertiary
                    }
                  />
                </Pressable>
              );
            }}
          />
        </View>
      </KeyboardAvoidingView>
    </Modal>
  );
}
