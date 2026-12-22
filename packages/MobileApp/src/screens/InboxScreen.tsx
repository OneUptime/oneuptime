import React, { useEffect, useRef } from "react";
import {
  Pressable,
  Text,
  View,
  type ViewStyle,
  type PressableStateCallbackType,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import {
  useNavigation,
  useNavigationState,
  useRoute,
  type RouteProp,
  type NavigationState,
} from "@react-navigation/native";
import type { NativeStackNavigationProp } from "@react-navigation/native-stack";
import type { InboxStackParamList, InboxView } from "../navigation/types";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { withAlpha } from "../utils/color";
import ScreenIntro from "../components/ScreenIntro";
import GradientButton from "../components/GradientButton";
import {
  useContentGutters,
  usePane,
  type ResolvedPaneLayout,
} from "../layout/WindowLayoutProvider";
import { getHeightClass, type ContentGutters } from "../layout/windowLayout";
import { useSecurityCasesAvailability } from "../hooks/useSecurityCases";
import {
  formatInboxBadge,
  useInboxCategoryCounts,
  type InboxCategoryCounts,
} from "../hooks/useInboxBadgeCount";
import {
  useProductsOffOnServer,
  type ProductsOffOnServer,
} from "../hooks/useProductsOffOnServer";
import { AppProduct } from "../api/serverProducts";
import IncidentsScreen from "./IncidentsScreen";
import AlertsScreen from "./AlertsScreen";
import SecurityCasesScreen from "./SecurityCasesScreen";
type InboxNavigation = NativeStackNavigationProp<
  InboxStackParamList,
  "InboxList"
>;

interface InboxCategory {
  key: InboxView;
  label: string;
  icon: keyof typeof Ionicons.glyphMap;
  selectedIcon: keyof typeof Ionicons.glyphMap;
}

const categories: Array<InboxCategory> = [
  {
    key: "incidents",
    label: "Incidents",
    icon: "warning-outline",
    selectedIcon: "warning",
  },
  {
    key: "alerts",
    label: "Alerts",
    icon: "notifications-outline",
    selectedIcon: "notifications",
  },
  {
    key: "security",
    label: "Security",
    icon: "shield-outline",
    selectedIcon: "shield",
  },
];

/*
 * The narrowest a category tab may be with its icon beside its label:
 * "Incidents" in bold and an 18-point icon take about 96 points. Three tabs
 * on a 320-point phone get 90 each, so there the labels stand alone.
 */
export const CATEGORY_TAB_MIN_WIDTH_WITH_ICON: number = 104;

/*
 * Whether the Inbox shows a category: Incidents and Alerts while their
 * product is on (#7478), Security for those who can read the project's
 * cases - and the one on screen, a case opened from a push - while Security
 * Events is on.
 */
export function isInboxCategoryShown(data: {
  view: InboxView;
  requestedView: InboxView;
  isSecurityAvailable: boolean;
  productsOff: Pick<ProductsOffOnServer, "isOff">;
}): boolean {
  switch (data.view) {
    case "incidents":
      return !data.productsOff.isOff(AppProduct.Incidents);
    case "alerts":
      return !data.productsOff.isOff(AppProduct.Alerts);
    case "security":
      return (
        !data.productsOff.isOff(AppProduct.SecurityEvents) &&
        (data.isSecurityAvailable || data.requestedView === "security")
      );
  }
}

// The category a detail screen belongs to, by its route's name.
export function getInboxViewOfRoute(routeName: string): InboxView | null {
  if (routeName.startsWith("SecurityCase")) {
    return "security";
  }
  if (routeName.startsWith("Incident") || routeName === "CreateIncident") {
    return "incidents";
  }
  if (routeName.startsWith("Alert")) {
    return "alerts";
  }
  return null;
}

/** Incidents and alerts are adjacent views, not competing top-level destinations. */
export default function InboxScreen(): React.JSX.Element {
  const { theme } = useTheme();
  const gutters: ContentGutters = useContentGutters();
  const pane: ResolvedPaneLayout = usePane();
  /*
   * On a short pane - a phone on its side, or the list below a tabletop
   * fold - the page title gives its height to the list: the tab or rail
   * beside it already says Inbox.
   */
  const showTitle: boolean = getHeightClass(pane.height) !== "compact";
  const navigation: InboxNavigation = useNavigation<InboxNavigation>();
  const route: RouteProp<InboxStackParamList, "InboxList"> =
    useRoute<RouteProp<InboxStackParamList, "InboxList">>();
  const requestedView: InboxView = route.params?.initialView ?? "incidents";
  /*
   * Security is a category only for the people who can read the project's
   * cases, in a project that has had one; everybody else's Inbox keeps its
   * two. Once it is the category on screen - a case opened from a push -
   * it stays, whatever the check says.
   */
  const security: ReturnType<typeof useSecurityCasesAvailability> =
    useSecurityCasesAvailability();
  const categoryCounts: InboxCategoryCounts = useInboxCategoryCounts();
  /*
   * A product the server's admin switched off is no category (#7478), the
   * one on screen included: its records are not the app's to list then.
   */
  const productsOff: ProductsOffOnServer = useProductsOffOnServer();
  const visibleCategories: Array<InboxCategory> = categories.filter(
    (category: InboxCategory): boolean => {
      return isInboxCategoryShown({
        view: category.key,
        requestedView: requestedView,
        isSecurityAvailable: security.isAvailable,
        productsOff: productsOff,
      });
    },
  );
  const selectedView: InboxView = visibleCategories.some(
    (category: InboxCategory): boolean => {
      return category.key === requestedView;
    },
  )
    ? requestedView
    : visibleCategories[0]?.key ?? requestedView;
  const tabWidth: number =
    (pane.width -
      gutters.paddingLeft -
      gutters.paddingRight -
      spacing.xs * (visibleCategories.length - 1)) /
    visibleCategories.length;
  const showIcons: boolean = tabWidth >= CATEGORY_TAB_MIN_WIDTH_WITH_ICON;
  const focusedRoute: string = useNavigationState(
    (state: NavigationState): string => {
      return state.routes[state.index]?.name ?? "InboxList";
    },
  );

  /*
   * The category follows a record when one is OPENED, not afterwards. On a
   * phone the list is hidden behind an open record, so nothing can change
   * the category meanwhile; beside a detail pane it is on screen, and the
   * reader must be able to look at Alerts while an incident stays open on
   * the right. Following the open record on every render undid that tap.
   */
  const lastFollowedRoute: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);

  useEffect((): void => {
    if (lastFollowedRoute.current === focusedRoute) {
      return;
    }
    lastFollowedRoute.current = focusedRoute;

    const detailView: InboxView | null = getInboxViewOfRoute(focusedRoute);

    // A page may open a different category from the one last read. Keep Back useful.
    if (detailView && detailView !== selectedView) {
      navigation.setParams(
        detailView === "security"
          ? { initialView: "security", initialCaseFilter: "open" }
          : {
              initialView: detailView,
              initialSegment: focusedRoute.includes("Episode")
                ? "episodes"
                : detailView,
              initialFilter: "all",
            },
      );
    }
  }, [focusedRoute, navigation, selectedView]);

  const showCategoryTabs: boolean = visibleCategories.length > 1;
  const declareButton: React.JSX.Element | null =
    selectedView === "incidents" ? (
      <GradientButton
        testID="declare-incident-button"
        label="Declare"
        accessibilityLabel="Declare incident"
        icon="add"
        variant="tonal"
        size="sm"
        onPress={(): void => {
          navigation.navigate("CreateIncident");
        }}
      />
    ) : null;

  return (
    <View style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}>
      <View
        style={{
          paddingTop: showTitle ? spacing.md : spacing.xs,
          ...gutters,
        }}
      >
        {showTitle ? (
          <ScreenIntro
            title="Inbox"
            compact
            action={declareButton ?? undefined}
            style={{ marginBottom: showCategoryTabs ? spacing.xs : spacing.sm }}
          />
        ) : null}
        {/*
         * The category switch is the page's own navigation, so it reads as
         * tabs: a hairline the width of the page with a rounded indicator
         * under the selected label. Hide the tab strip when only a single
         * category is available on this server so it does not waste a row.
         */}
        {showCategoryTabs ? (
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.sm,
            }}
          >
            <View
              accessibilityRole="tablist"
              accessibilityLabel="Inbox categories"
              style={{
                flex: 1,
                flexDirection: "row",
                gap: spacing.xs,
                borderBottomWidth: 1,
                borderBottomColor: theme.colors.borderSubtle,
              }}
            >
              {visibleCategories.map(
                (category: InboxCategory): React.JSX.Element => {
                  const selected: boolean = category.key === selectedView;
                  const contentColor: string = selected
                    ? theme.colors.actionPrimary
                    : theme.colors.textSecondary;
                  const badgeValue: string | number | undefined =
                    formatInboxBadge(categoryCounts[category.key]);
                  return (
                    <Pressable
                      key={category.key}
                      accessibilityRole="tab"
                      accessibilityLabel={category.label}
                      accessibilityState={{ selected }}
                      aria-selected={selected}
                      testID={`inbox-category-${category.key}`}
                      onPress={(): void => {
                        if (!selected) {
                          navigation.setParams({
                            initialView: category.key,
                            initialSegment: undefined,
                            initialFilter: undefined,
                            initialCaseFilter: undefined,
                          });
                        }
                      }}
                      style={({
                        pressed,
                      }: PressableStateCallbackType): ViewStyle => {
                        return {
                          flex: 1,
                          minHeight: 48,
                          flexDirection: "row",
                          gap: spacing.xs + 2,
                          alignItems: "center",
                          justifyContent: "center",
                          borderTopLeftRadius: radius.md,
                          borderTopRightRadius: radius.md,
                          backgroundColor: pressed
                            ? withAlpha(
                                theme.colors.actionPrimary,
                                theme.dark ? 0.16 : 0.08,
                              )
                            : "transparent",
                        };
                      }}
                    >
                      {showIcons ? (
                        <Ionicons
                          name={
                            selected ? category.selectedIcon : category.icon
                          }
                          size={16}
                          color={contentColor}
                        />
                      ) : null}
                      <Text
                        style={{
                          ...typography.callout,
                          fontWeight: selected ? "600" : "500",
                          color: contentColor,
                        }}
                      >
                        {category.label}
                      </Text>
                      {badgeValue !== undefined ? (
                        <View
                          testID={`inbox-category-${category.key}-count`}
                          style={{
                            minWidth: 20,
                            paddingHorizontal: spacing.xs + 2,
                            paddingVertical: 1,
                            borderRadius: radius.pill,
                            alignItems: "center",
                            backgroundColor: selected
                              ? theme.colors.cardAccent
                              : theme.colors.backgroundTertiary,
                          }}
                        >
                          <Text
                            style={{
                              ...typography.caption,
                              fontWeight: "600",
                              fontVariant: ["tabular-nums"],
                              color: selected
                                ? theme.colors.actionPrimary
                                : theme.colors.textSecondary,
                            }}
                          >
                            {badgeValue}
                          </Text>
                        </View>
                      ) : null}
                      <View
                        testID={`inbox-category-${category.key}-indicator`}
                        style={{
                          position: "absolute",
                          left: spacing.md,
                          right: spacing.md,
                          bottom: -1,
                          height: 2,
                          borderTopLeftRadius: 2,
                          borderTopRightRadius: 2,
                          backgroundColor: selected
                            ? theme.colors.actionPrimary
                            : "transparent",
                        }}
                      />
                    </Pressable>
                  );
                },
              )}
            </View>
            {!showTitle && declareButton ? (
              <View style={{ paddingBottom: spacing.xs }}>{declareButton}</View>
            ) : null}
          </View>
        ) : !showTitle && declareButton ? (
          <View
            style={{
              flexDirection: "row",
              justifyContent: "flex-end",
              paddingBottom: spacing.xs,
            }}
          >
            {declareButton}
          </View>
        ) : null}
      </View>
      {selectedView === "security" ? (
        <SecurityCasesScreen />
      ) : selectedView === "alerts" ? (
        <AlertsScreen embedded />
      ) : (
        <IncidentsScreen embedded />
      )}
    </View>
  );
}
