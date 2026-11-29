import React, { useCallback, useEffect, useState } from "react";
import {
  ActivityIndicator,
  Alert,
  KeyboardAvoidingView,
  Platform,
  Pressable,
  ScrollView,
  Text,
  TextInput,
  View,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import type {
  NativeStackNavigationProp,
  NativeStackScreenProps,
} from "@react-navigation/native-stack";
import { QueryClient, useQueryClient } from "@tanstack/react-query";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { rgbToHex, withAlpha } from "../utils/color";
import { getFriendlyErrorMessage } from "../utils/error";
import { useProject } from "../hooks/useProject";
import { useHaptics } from "../hooks/useHaptics";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { countTypingAsActivity } from "../auth/userActivity";
import {
  createIncident,
  fetchIncidentSeverities,
  fetchProjectOnCallPolicies,
  type CreatedIncidentRef,
  type OnCallDutyPolicySummary,
  type SeverityOption,
} from "../api/incidentCommander";
import { fetchMonitors } from "../api/monitors";
import type { MonitorItem, ProjectItem } from "../api/types";
import type {
  InboxStackParamList,
  IncidentsStackParamList,
} from "../navigation/types";
import AppText from "../components/AppText";
import Card from "../components/Card";
import EmptyState from "../components/EmptyState";
import GradientButton from "../components/GradientButton";
import { CaseSheetOption } from "../components/security/CaseSheet";

type Props =
  | NativeStackScreenProps<IncidentsStackParamList, "CreateIncident">
  | NativeStackScreenProps<InboxStackParamList, "CreateIncident">;

export default function CreateIncidentScreen({
  route,
  navigation,
}: Props): React.JSX.Element {
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const queryClient: QueryClient = useQueryClient();
  const { projectList: projects, activeProject: selectedProject } =
    useProject();
  const { successFeedback, errorFeedback } = useHaptics();

  const initialProjectId: string =
    route.params?.projectId || selectedProject?._id || projects[0]?._id || "";

  const [projectId, setProjectId] = useState<string>(initialProjectId);
  const [title, setTitle] = useState<string>("");
  const [description, setDescription] = useState<string>("");
  const [severities, setSeverities] = useState<SeverityOption[]>([]);
  const [selectedSeverityId, setSelectedSeverityId] = useState<string>("");
  const [loadingSeverities, setLoadingSeverities] = useState<boolean>(true);
  const [severitiesError, setSeveritiesError] = useState<string | null>(null);

  // Advanced / optional links folded by default to keep declaration fast.
  const [showMoreOptions, setShowMoreOptions] = useState<boolean>(false);
  const [monitors, setMonitors] = useState<MonitorItem[]>([]);
  const [policies, setPolicies] = useState<OnCallDutyPolicySummary[]>([]);
  const [loadingOptions, setLoadingOptions] = useState<boolean>(false);
  const [optionsLoadedForProject, setOptionsLoadedForProject] =
    useState<string>("");
  const [selectedMonitorIds, setSelectedMonitorIds] = useState<string[]>([]);
  const [selectedPolicyIds, setSelectedPolicyIds] = useState<string[]>([]);

  const [submitting, setSubmitting] = useState<boolean>(false);
  const [focusedField, setFocusedField] = useState<
    "title" | "description" | null
  >(null);

  useEffect(() => {
    if (!projectId && initialProjectId) {
      setProjectId(initialProjectId);
    }
  }, [initialProjectId, projectId]);

  const loadSeverities: () => Promise<void> = useCallback(async () => {
    if (!projectId) {
      setLoadingSeverities(false);
      return;
    }
    setLoadingSeverities(true);
    setSeveritiesError(null);
    try {
      const list: SeverityOption[] = await fetchIncidentSeverities(projectId);
      setSeverities(list);
      setSelectedSeverityId(list[0]?._id ?? "");
    } catch (err: unknown) {
      setSeveritiesError(getFriendlyErrorMessage(err));
    } finally {
      setLoadingSeverities(false);
    }
  }, [projectId]);

  useEffect(() => {
    setSelectedMonitorIds([]);
    setSelectedPolicyIds([]);
    setOptionsLoadedForProject("");
    void loadSeverities();
  }, [loadSeverities]);

  const loadOptionalResources: () => Promise<void> = useCallback(async () => {
    if (!projectId || optionsLoadedForProject === projectId) {
      return;
    }
    setLoadingOptions(true);
    try {
      const [monitorRes, policyList]: [
        { data: MonitorItem[] },
        OnCallDutyPolicySummary[],
      ] = await Promise.all([
        fetchMonitors(projectId, { skip: 0, limit: 50 }),
        fetchProjectOnCallPolicies(projectId),
      ]);
      setMonitors(monitorRes.data ?? []);
      setPolicies(policyList);
      setOptionsLoadedForProject(projectId);
    } catch {
      // Optional resources failing should never block declaring an incident.
    } finally {
      setLoadingOptions(false);
    }
  }, [projectId, optionsLoadedForProject]);

  useEffect(() => {
    if (showMoreOptions) {
      void loadOptionalResources();
    }
  }, [showMoreOptions, loadOptionalResources]);

  const toggleId: (
    list: string[],
    setter: React.Dispatch<React.SetStateAction<string[]>>,
    id: string,
  ) => void = (
    list: string[],
    setter: React.Dispatch<React.SetStateAction<string[]>>,
    id: string,
  ): void => {
    if (list.includes(id)) {
      setter(
        list.filter((item: string) => {
          return item !== id;
        }),
      );
    } else {
      setter([...list, id]);
    }
  };

  const canSubmit: boolean =
    Boolean(projectId) &&
    title.trim().length > 0 &&
    Boolean(selectedSeverityId) &&
    !submitting;

  const handleSubmit: () => Promise<void> = async (): Promise<void> => {
    if (!canSubmit) {
      return;
    }

    setSubmitting(true);
    try {
      const created: CreatedIncidentRef = await createIncident(projectId, {
        title: title.trim(),
        description: description.trim(),
        incidentSeverityId: selectedSeverityId,
        monitorIds: selectedMonitorIds,
        onCallDutyPolicyIds: selectedPolicyIds,
      });

      await successFeedback();
      await queryClient.invalidateQueries({ queryKey: ["incidents"] });

      if (created._id) {
        const nav: NativeStackNavigationProp<
          IncidentsStackParamList,
          "CreateIncident"
        > = navigation as NativeStackNavigationProp<
          IncidentsStackParamList,
          "CreateIncident"
        >;
        nav.replace("IncidentDetail", {
          incidentId: created._id,
          projectId,
        });
      } else {
        navigation.goBack();
      }
    } catch (err: unknown) {
      await errorFeedback();
      Alert.alert("Could not declare incident", getFriendlyErrorMessage(err));
    } finally {
      setSubmitting(false);
    }
  };

  if (!projectId && projects.length === 0) {
    return (
      <View
        style={{
          flex: 1,
          backgroundColor: theme.colors.backgroundPrimary,
          padding: spacing.xl,
          ...gutters,
        }}
      >
        <EmptyState
          title="No project available"
          subtitle="Join or select a project before declaring an incident."
          icon="incidents"
        />
      </View>
    );
  }

  return (
    <KeyboardAvoidingView
      style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
      behavior={Platform.OS === "ios" ? "padding" : "height"}
    >
      <ScrollView
        testID="create-incident-scroll"
        keyboardShouldPersistTaps="handled"
        contentInsetAdjustmentBehavior="automatic"
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom: bottomPadding,
          gap: spacing.lg,
        }}
      >
        <AppText variant="callout" tone="secondary">
          Declare a new incident and alert the right team straight from your
          phone.
        </AppText>

        {projects.length > 1 && !selectedProject ? (
          <Card style={{ gap: spacing.sm }}>
            <AppText variant="headline">Project</AppText>
            <View
              style={{
                flexDirection: "row",
                flexWrap: "wrap",
                gap: spacing.sm,
              }}
            >
              {projects.map((project: ProjectItem) => {
                const selected: boolean = project._id === projectId;
                return (
                  <Pressable
                    key={project._id}
                    testID={`create-incident-project-${project._id}`}
                    accessibilityRole="radio"
                    accessibilityState={{ selected }}
                    onPress={() => {
                      setProjectId(project._id);
                    }}
                    style={{
                      paddingHorizontal: spacing.md,
                      paddingVertical: spacing.sm,
                      borderRadius: radius.pill,
                      borderWidth: 1,
                      borderColor: selected
                        ? theme.colors.actionPrimary
                        : theme.colors.borderDefault,
                      backgroundColor: selected
                        ? withAlpha(
                            theme.colors.actionPrimary,
                            theme.dark ? 0.22 : 0.1,
                          )
                        : theme.colors.backgroundPrimary,
                    }}
                  >
                    <Text
                      style={{
                        ...typography.footnote,
                        fontWeight: selected ? "700" : "500",
                        color: selected
                          ? theme.colors.actionPrimary
                          : theme.colors.textPrimary,
                      }}
                    >
                      {project.name}
                    </Text>
                  </Pressable>
                );
              })}
            </View>
          </Card>
        ) : null}

        <Card style={{ gap: spacing.md }}>
          <View style={{ gap: spacing.xs }}>
            <AppText variant="headline">Title</AppText>
            <TextInput
              testID="create-incident-title"
              accessibilityLabel="Incident title"
              placeholder="e.g., Checkout API returning 503 errors"
              placeholderTextColor={theme.colors.textTertiary}
              value={title}
              onChangeText={countTypingAsActivity(setTitle)}
              onFocus={() => {
                setFocusedField("title");
              }}
              onBlur={() => {
                setFocusedField(null);
              }}
              editable={!submitting}
              returnKeyType="next"
              style={{
                fontSize: typography.body.fontSize,
                minHeight: 48,
                paddingHorizontal: spacing.md,
                paddingVertical: spacing.sm,
                borderRadius: radius.md,
                backgroundColor: theme.colors.backgroundPrimary,
                borderWidth: focusedField === "title" ? 2 : 1,
                borderColor:
                  focusedField === "title"
                    ? theme.colors.actionPrimary
                    : theme.colors.borderDefault,
                color: theme.colors.textPrimary,
              }}
            />
          </View>

          <View style={{ gap: spacing.xs }}>
            <AppText variant="headline">Description</AppText>
            <TextInput
              testID="create-incident-description"
              accessibilityLabel="Incident description"
              placeholder="What is impacted and what have you seen so far? (Optional)"
              placeholderTextColor={theme.colors.textTertiary}
              value={description}
              onChangeText={countTypingAsActivity(setDescription)}
              onFocus={() => {
                setFocusedField("description");
              }}
              onBlur={() => {
                setFocusedField(null);
              }}
              editable={!submitting}
              multiline
              textAlignVertical="top"
              style={{
                fontSize: typography.body.fontSize,
                minHeight: 104,
                maxHeight: 200,
                paddingHorizontal: spacing.md,
                paddingVertical: spacing.md,
                borderRadius: radius.md,
                backgroundColor: theme.colors.backgroundPrimary,
                borderWidth: focusedField === "description" ? 2 : 1,
                borderColor:
                  focusedField === "description"
                    ? theme.colors.actionPrimary
                    : theme.colors.borderDefault,
                color: theme.colors.textPrimary,
              }}
            />
          </View>
        </Card>

        <Card style={{ gap: spacing.sm }}>
          <AppText variant="headline">Severity</AppText>
          {loadingSeverities ? (
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.sm,
                paddingVertical: spacing.md,
              }}
            >
              <ActivityIndicator
                size="small"
                color={theme.colors.actionPrimary}
              />
              <AppText variant="subhead" tone="secondary">
                Loading severities…
              </AppText>
            </View>
          ) : severitiesError ? (
            <View style={{ gap: spacing.sm }}>
              <AppText variant="subhead" color={theme.colors.statusError}>
                {severitiesError}
              </AppText>
              <GradientButton
                label="Retry"
                variant="secondary"
                size="sm"
                onPress={() => {
                  void loadSeverities();
                }}
              />
            </View>
          ) : severities.length === 0 ? (
            <AppText variant="subhead" tone="secondary">
              No incident severities configured in this project.
            </AppText>
          ) : (
            <View>
              {severities.map((sev: SeverityOption) => {
                return (
                  <CaseSheetOption
                    key={sev._id}
                    testID={`create-incident-severity-${sev._id}`}
                    label={sev.name}
                    dotColor={
                      sev.color
                        ? rgbToHex(sev.color)
                        : theme.colors.textTertiary
                    }
                    selected={selectedSeverityId === sev._id}
                    disabled={submitting}
                    onPress={() => {
                      setSelectedSeverityId(sev._id);
                    }}
                  />
                );
              })}
            </View>
          )}
        </Card>

        <Card style={{ gap: spacing.md }}>
          <Pressable
            testID="create-incident-more-options"
            accessibilityRole="button"
            accessibilityState={{ expanded: showMoreOptions }}
            onPress={() => {
              setShowMoreOptions((prev: boolean) => {
                return !prev;
              });
            }}
            style={{
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
              minHeight: 36,
            }}
          >
            <View style={{ flex: 1, gap: 2 }}>
              <AppText variant="headline">
                More options (On-Call & Monitors)
              </AppText>
              <AppText variant="footnote" tone="secondary">
                {selectedPolicyIds.length + selectedMonitorIds.length > 0
                  ? `${selectedMonitorIds.length} monitor(s), ${selectedPolicyIds.length} on-call policy(ies) selected`
                  : "Optional: attach affected monitors or page an on-call policy"}
              </AppText>
            </View>
            <Ionicons
              name={showMoreOptions ? "chevron-up" : "chevron-down"}
              size={20}
              color={theme.colors.textSecondary}
            />
          </Pressable>

          {showMoreOptions ? (
            loadingOptions ? (
              <View
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  gap: spacing.sm,
                  paddingVertical: spacing.sm,
                }}
              >
                <ActivityIndicator
                  size="small"
                  color={theme.colors.actionPrimary}
                />
                <AppText variant="subhead" tone="secondary">
                  Loading monitors and policies…
                </AppText>
              </View>
            ) : (
              <View style={{ gap: spacing.lg }}>
                <View style={{ gap: spacing.sm }}>
                  <AppText variant="subhead" weight="600">
                    Page On-Call Policies
                  </AppText>
                  {policies.length === 0 ? (
                    <AppText variant="footnote" tone="secondary">
                      No active on-call policies in this project.
                    </AppText>
                  ) : (
                    <View
                      style={{
                        flexDirection: "row",
                        flexWrap: "wrap",
                        gap: spacing.sm,
                      }}
                    >
                      {policies.map((policy: OnCallDutyPolicySummary) => {
                        const selected: boolean = selectedPolicyIds.includes(
                          policy._id,
                        );
                        return (
                          <Pressable
                            key={policy._id}
                            testID={`create-incident-policy-${policy._id}`}
                            accessibilityRole="checkbox"
                            accessibilityState={{ checked: selected }}
                            onPress={() => {
                              toggleId(
                                selectedPolicyIds,
                                setSelectedPolicyIds,
                                policy._id,
                              );
                            }}
                            style={{
                              flexDirection: "row",
                              alignItems: "center",
                              gap: spacing.xs,
                              paddingHorizontal: spacing.md,
                              paddingVertical: spacing.sm,
                              borderRadius: radius.pill,
                              borderWidth: 1,
                              borderColor: selected
                                ? theme.colors.actionPrimary
                                : theme.colors.borderDefault,
                              backgroundColor: selected
                                ? withAlpha(
                                    theme.colors.actionPrimary,
                                    theme.dark ? 0.22 : 0.1,
                                  )
                                : theme.colors.backgroundPrimary,
                            }}
                          >
                            <Ionicons
                              name={selected ? "checkbox" : "square-outline"}
                              size={16}
                              color={
                                selected
                                  ? theme.colors.actionPrimary
                                  : theme.colors.textTertiary
                              }
                            />
                            <Text
                              style={{
                                ...typography.footnote,
                                fontWeight: selected ? "600" : "400",
                                color: theme.colors.textPrimary,
                              }}
                            >
                              {policy.name}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  )}
                </View>

                <View style={{ gap: spacing.sm }}>
                  <AppText variant="subhead" weight="600">
                    Affected Monitors
                  </AppText>
                  {monitors.length === 0 ? (
                    <AppText variant="footnote" tone="secondary">
                      No monitors found in this project.
                    </AppText>
                  ) : (
                    <View
                      style={{
                        flexDirection: "row",
                        flexWrap: "wrap",
                        gap: spacing.sm,
                      }}
                    >
                      {monitors.map((monitor: MonitorItem) => {
                        const selected: boolean = selectedMonitorIds.includes(
                          monitor._id,
                        );
                        return (
                          <Pressable
                            key={monitor._id}
                            testID={`create-incident-monitor-${monitor._id}`}
                            accessibilityRole="checkbox"
                            accessibilityState={{ checked: selected }}
                            onPress={() => {
                              toggleId(
                                selectedMonitorIds,
                                setSelectedMonitorIds,
                                monitor._id,
                              );
                            }}
                            style={{
                              flexDirection: "row",
                              alignItems: "center",
                              gap: spacing.xs,
                              paddingHorizontal: spacing.md,
                              paddingVertical: spacing.sm,
                              borderRadius: radius.pill,
                              borderWidth: 1,
                              borderColor: selected
                                ? theme.colors.actionPrimary
                                : theme.colors.borderDefault,
                              backgroundColor: selected
                                ? withAlpha(
                                    theme.colors.actionPrimary,
                                    theme.dark ? 0.22 : 0.1,
                                  )
                                : theme.colors.backgroundPrimary,
                            }}
                          >
                            <Ionicons
                              name={selected ? "checkbox" : "square-outline"}
                              size={16}
                              color={
                                selected
                                  ? theme.colors.actionPrimary
                                  : theme.colors.textTertiary
                              }
                            />
                            <Text
                              style={{
                                ...typography.footnote,
                                fontWeight: selected ? "600" : "400",
                                color: theme.colors.textPrimary,
                              }}
                            >
                              {monitor.name}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  )}
                </View>
              </View>
            )
          ) : null}
        </Card>

        <GradientButton
          testID="create-incident-submit"
          label="Declare Incident"
          icon="alert-circle-outline"
          loading={submitting}
          disabled={!canSubmit}
          onPress={() => {
            void handleSubmit();
          }}
          style={{ minHeight: 54 }}
        />
      </ScrollView>
    </KeyboardAvoidingView>
  );
}
