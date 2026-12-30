import React, { useCallback, useEffect, useRef, useState } from "react";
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
import { useScreenTop } from "../layout/appTop";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { countTypingAsActivity } from "../auth/userActivity";
import {
  createIncident,
  DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS,
  fetchIncidentSeverities,
  fetchIncidentTemplates,
  fetchProjectDeclareIncidentSettings,
  fetchProjectOnCallPolicies,
  isForbiddenError,
  linkAlertToIncident,
  type CreatedIncidentRef,
  type IncidentTemplateItem,
  type OnCallDutyPolicySummary,
  type ProjectDeclareIncidentSettings,
  type SeverityOption,
} from "../api/incidentCommander";
import {
  fetchMonitorOptions,
  type MonitorOptionItem,
} from "../api/recordFilters";
import type { ProjectItem } from "../api/types";
import type {
  InboxStackParamList,
  IncidentsStackParamList,
} from "../navigation/types";
import AppText from "../components/AppText";
import Banner from "../components/Banner";
import Card from "../components/Card";
import EmptyState from "../components/EmptyState";
import GradientButton from "../components/GradientButton";
import SearchField from "../components/SearchField";
import StatusPill from "../components/StatusPill";
import { CaseSheetOption } from "../components/security/CaseSheet";

function formatPlural(count: number, singular: string, plural: string): string {
  return `${count} ${count === 1 ? singular : plural}`;
}

type Props =
  | NativeStackScreenProps<IncidentsStackParamList, "CreateIncident">
  | NativeStackScreenProps<InboxStackParamList, "CreateIncident">;

export default function CreateIncidentScreen({
  route,
  navigation,
}: Props): React.JSX.Element {
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const screenTop: number = useScreenTop();
  const gutters: ContentGutters = useContentGutters();
  const queryClient: QueryClient = useQueryClient();
  const { projectList: projects, activeProject: selectedProject } =
    useProject();
  const { successFeedback, errorFeedback } = useHaptics();

  const initialProjectId: string =
    route.params?.projectId || selectedProject?._id || projects[0]?._id || "";
  const prefillTitle: string = route.params?.prefillTitle ?? "";
  const prefillDescription: string = route.params?.prefillDescription ?? "";
  const prefillMonitorIds: string[] = route.params?.prefillMonitorIds ?? [];
  const sourceAlertId: string | undefined = route.params?.sourceAlertId;

  const [projectId, setProjectId] = useState<string>(initialProjectId);
  const [title, setTitle] = useState<string>(prefillTitle);
  const [description, setDescription] = useState<string>(prefillDescription);
  const [templates, setTemplates] = useState<IncidentTemplateItem[]>([]);
  const [appliedTemplateId, setAppliedTemplateId] = useState<string | null>(
    null,
  );
  const [severities, setSeverities] = useState<SeverityOption[]>([]);
  const [selectedSeverityId, setSelectedSeverityId] = useState<string>("");
  const [loadingSeverities, setLoadingSeverities] = useState<boolean>(true);
  const [severitiesError, setSeveritiesError] = useState<string | null>(null);

  const [declareSettings, setDeclareSettings] =
    useState<ProjectDeclareIncidentSettings>(
      DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS,
    );
  const [loadingDeclareSettings, setLoadingDeclareSettings] =
    useState<boolean>(true);

  // Advanced / optional links folded by default unless pre-filled with monitors.
  const [showMoreOptions, setShowMoreOptions] = useState<boolean>(
    prefillMonitorIds.length > 0,
  );
  const [monitors, setMonitors] = useState<MonitorOptionItem[]>([]);
  const [monitorSearch, setMonitorSearch] = useState<string>("");
  const [loadingMonitors, setLoadingMonitors] = useState<boolean>(false);
  const [monitorsError, setMonitorsError] = useState<string | null>(null);
  const [monitorsLoadedForProject, setMonitorsLoadedForProject] =
    useState<string>("");

  const [policies, setPolicies] = useState<OnCallDutyPolicySummary[]>([]);
  const [loadingPolicies, setLoadingPolicies] = useState<boolean>(false);
  const [policiesLoadedForProject, setPoliciesLoadedForProject] =
    useState<string>("");
  const [policiesError, setPoliciesError] = useState<string | null>(null);
  const [policiesForbidden, setPoliciesForbidden] = useState<boolean>(false);

  const [selectedMonitorIds, setSelectedMonitorIds] =
    useState<string[]>(prefillMonitorIds);
  const [selectedPolicyIds, setSelectedPolicyIds] = useState<string[]>([]);

  const [submitting, setSubmitting] = useState<boolean>(false);
  const [focusedField, setFocusedField] = useState<
    "title" | "description" | null
  >(null);

  const descriptionInputRef: React.RefObject<TextInput | null> =
    useRef<TextInput>(null);

  // Guard async loads against stale answers after switching projects.
  const severitiesLoadIdRef: React.MutableRefObject<number> = useRef<number>(0);
  const settingsLoadIdRef: React.MutableRefObject<number> = useRef<number>(0);
  const policiesLoadIdRef: React.MutableRefObject<number> = useRef<number>(0);
  const monitorsLoadIdRef: React.MutableRefObject<number> = useRef<number>(0);
  const templatesLoadIdRef: React.MutableRefObject<number> = useRef<number>(0);
  const initialProjectRef: React.MutableRefObject<string> =
    useRef<string>(initialProjectId);

  useEffect(() => {
    if (!projectId && initialProjectId) {
      setProjectId(initialProjectId);
    }
  }, [initialProjectId, projectId]);

  const loadSeverities: () => Promise<void> = useCallback(async () => {
    const loadId: number = severitiesLoadIdRef.current + 1;
    severitiesLoadIdRef.current = loadId;

    if (!projectId) {
      setLoadingSeverities(false);
      return;
    }

    setLoadingSeverities(true);
    setSeveritiesError(null);
    try {
      const list: SeverityOption[] = await fetchIncidentSeverities(projectId);
      if (severitiesLoadIdRef.current !== loadId) {
        return;
      }
      setSeverities(list);
      setSelectedSeverityId(list[0]?._id ?? "");
    } catch (err: unknown) {
      if (severitiesLoadIdRef.current !== loadId) {
        return;
      }
      setSeveritiesError(getFriendlyErrorMessage(err));
    } finally {
      if (severitiesLoadIdRef.current === loadId) {
        setLoadingSeverities(false);
      }
    }
  }, [projectId]);

  const loadDeclareSettings: () => Promise<void> = useCallback(async () => {
    const loadId: number = settingsLoadIdRef.current + 1;
    settingsLoadIdRef.current = loadId;

    if (!projectId) {
      setDeclareSettings(DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS);
      setLoadingDeclareSettings(false);
      return;
    }

    setLoadingDeclareSettings(true);
    try {
      const settings: ProjectDeclareIncidentSettings =
        await fetchProjectDeclareIncidentSettings(projectId);
      if (settingsLoadIdRef.current !== loadId) {
        return;
      }
      setDeclareSettings(settings);
    } catch {
      if (settingsLoadIdRef.current !== loadId) {
        return;
      }
      setDeclareSettings(DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS);
    } finally {
      if (settingsLoadIdRef.current === loadId) {
        setLoadingDeclareSettings(false);
      }
    }
  }, [projectId]);

  const loadPolicies: (options?: { force?: boolean }) => Promise<void> =
    useCallback(
      async (options?: { force?: boolean }) => {
        if (
          !projectId ||
          (!options?.force && policiesLoadedForProject === projectId)
        ) {
          return;
        }

        const loadId: number = policiesLoadIdRef.current + 1;
        policiesLoadIdRef.current = loadId;

        setLoadingPolicies(true);
        setPoliciesError(null);
        setPoliciesForbidden(false);
        try {
          const policyList: OnCallDutyPolicySummary[] =
            await fetchProjectOnCallPolicies(projectId);
          if (policiesLoadIdRef.current !== loadId) {
            return;
          }
          setPolicies(policyList);
          setPoliciesLoadedForProject(projectId);
        } catch (err: unknown) {
          if (policiesLoadIdRef.current !== loadId) {
            return;
          }
          setPolicies([]);
          if (isForbiddenError(err)) {
            setPoliciesForbidden(true);
            setPoliciesLoadedForProject(projectId);
          } else {
            setPoliciesError(getFriendlyErrorMessage(err));
          }
        } finally {
          if (policiesLoadIdRef.current === loadId) {
            setLoadingPolicies(false);
          }
        }
      },
      [projectId, policiesLoadedForProject],
    );

  const loadTemplates: () => Promise<void> = useCallback(async () => {
    const loadId: number = templatesLoadIdRef.current + 1;
    templatesLoadIdRef.current = loadId;

    if (!projectId) {
      setTemplates([]);
      return;
    }

    const list: IncidentTemplateItem[] =
      await fetchIncidentTemplates(projectId);
    if (templatesLoadIdRef.current === loadId) {
      setTemplates(list);
    }
  }, [projectId]);

  const loadMonitors: (options?: { force?: boolean }) => Promise<void> =
    useCallback(
      async (options?: { force?: boolean }) => {
        if (
          !projectId ||
          (!options?.force && monitorsLoadedForProject === projectId)
        ) {
          return;
        }

        const loadId: number = monitorsLoadIdRef.current + 1;
        monitorsLoadIdRef.current = loadId;

        setLoadingMonitors(true);
        setMonitorsError(null);
        try {
          const list: MonitorOptionItem[] =
            await fetchMonitorOptions(projectId);
          if (monitorsLoadIdRef.current !== loadId) {
            return;
          }
          setMonitors(list);
          setMonitorsLoadedForProject(projectId);
        } catch (err: unknown) {
          if (monitorsLoadIdRef.current === loadId) {
            setMonitors([]);
            setMonitorsError(getFriendlyErrorMessage(err));
          }
        } finally {
          if (monitorsLoadIdRef.current === loadId) {
            setLoadingMonitors(false);
          }
        }
      },
      [projectId, monitorsLoadedForProject],
    );

  useEffect(() => {
    // Invalidate any in-flight option loads from the previous project.
    policiesLoadIdRef.current += 1;
    monitorsLoadIdRef.current += 1;
    templatesLoadIdRef.current += 1;
    const isProjectSwitch: boolean =
      Boolean(initialProjectRef.current) &&
      initialProjectRef.current !== projectId;
    initialProjectRef.current = projectId;
    if (isProjectSwitch) {
      setSelectedMonitorIds([]);
    }
    setSelectedPolicyIds([]);
    setSelectedSeverityId("");
    setSeverities([]);
    setTemplates([]);
    setAppliedTemplateId(null);
    setMonitors([]);
    setMonitorSearch("");
    setMonitorsError(null);
    setPolicies([]);
    setMonitorsLoadedForProject("");
    setPoliciesLoadedForProject("");
    setPoliciesError(null);
    setPoliciesForbidden(false);
    setLoadingPolicies(false);
    setLoadingMonitors(false);
    setDeclareSettings(DEFAULT_PROJECT_DECLARE_INCIDENT_SETTINGS);
    void loadSeverities();
    void loadDeclareSettings();
    void loadTemplates();
  }, [projectId, loadSeverities, loadDeclareSettings, loadTemplates]);

  const isOnCallPolicyRequired: boolean =
    declareSettings.isOnCallPolicyRequired;
  /*
   * Requiring an on-call policy overrides "start incidents declared by hand
   * acknowledged" for open declarations because every incident declared here
   * pages an on-call policy.
   */
  const isDeclaredByHandAcknowledgedActive: boolean =
    declareSettings.isDeclaredByHandAcknowledged && !isOnCallPolicyRequired;

  // Load policies immediately once we know this project requires one.
  useEffect(() => {
    if (isOnCallPolicyRequired) {
      void loadPolicies();
    }
  }, [isOnCallPolicyRequired, loadPolicies]);

  // Load optional folded resources when the user expands More options.
  useEffect(() => {
    if (!showMoreOptions) {
      return;
    }

    if (!monitorsError) {
      void loadMonitors();
    }
    if (!isOnCallPolicyRequired && !policiesError) {
      void loadPolicies();
    }
  }, [
    showMoreOptions,
    isOnCallPolicyRequired,
    monitorsError,
    policiesError,
    loadMonitors,
    loadPolicies,
  ]);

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
    !loadingDeclareSettings &&
    (!isOnCallPolicyRequired || selectedPolicyIds.length > 0) &&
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

      if (created._id && sourceAlertId) {
        try {
          await linkAlertToIncident(projectId, created._id, sourceAlertId);
        } catch {
          // Linking the originating alert is best-effort; never fail after incident creation.
        }
      }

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

  const renderPolicyChips: () => React.JSX.Element = (): React.JSX.Element => {
    return (
      <View
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          gap: spacing.sm,
        }}
      >
        {policies.map((policy: OnCallDutyPolicySummary) => {
          const selected: boolean = selectedPolicyIds.includes(policy._id);
          return (
            <Pressable
              key={policy._id}
              testID={`create-incident-policy-${policy._id}`}
              accessibilityRole="checkbox"
              accessibilityState={{ checked: selected }}
              disabled={submitting}
              onPress={() => {
                toggleId(selectedPolicyIds, setSelectedPolicyIds, policy._id);
              }}
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.xs,
                minHeight: 40,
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
    );
  };

  const getMoreOptionsSubtitle: () => string = (): string => {
    const monitorCountLabel: string = formatPlural(
      selectedMonitorIds.length,
      "monitor",
      "monitors",
    );
    const policyCountLabel: string = formatPlural(
      selectedPolicyIds.length,
      "on-call policy",
      "on-call policies",
    );

    if (isOnCallPolicyRequired) {
      return selectedMonitorIds.length > 0
        ? `${monitorCountLabel} selected`
        : "Optional: attach affected monitors";
    }

    if (selectedPolicyIds.length + selectedMonitorIds.length > 0) {
      const parts: string[] = [];
      if (selectedMonitorIds.length > 0) {
        parts.push(monitorCountLabel);
      }
      if (selectedPolicyIds.length > 0) {
        parts.push(policyCountLabel);
      }
      const base: string = `${parts.join(", ")} selected`;
      return isDeclaredByHandAcknowledgedActive &&
        selectedPolicyIds.length === 0
        ? `${base} · Starts acknowledged (no one paged)`
        : base;
    }

    if (isDeclaredByHandAcknowledgedActive) {
      return "Leave empty to start acknowledged — no one will be paged.";
    }

    return "Optional: attach affected monitors or page an on-call policy";
  };

  const handleApplyTemplate: (template: IncidentTemplateItem) => void = (
    template: IncidentTemplateItem,
  ): void => {
    setAppliedTemplateId(template._id);
    if (template.title) {
      setTitle(template.title);
    }
    if (template.description) {
      setDescription(template.description);
    }
    if (
      template.incidentSeverityId &&
      severities.some((sev: SeverityOption) => {
        return sev._id === template.incidentSeverityId;
      })
    ) {
      setSelectedSeverityId(template.incidentSeverityId);
    }
    if (template.monitorIds.length > 0) {
      setSelectedMonitorIds(template.monitorIds);
      setShowMoreOptions(true);
    }
    if (template.onCallDutyPolicyIds.length > 0) {
      setSelectedPolicyIds(template.onCallDutyPolicyIds);
      if (!isOnCallPolicyRequired) {
        setShowMoreOptions(true);
      }
    }
  };

  const activeProjectName: string | undefined =
    selectedProject?.name ||
    projects.find((p: ProjectItem) => {
      return p._id === projectId;
    })?.name;
  const normalizedMonitorSearch: string = monitorSearch.trim().toLowerCase();
  const visibleMonitors: MonitorOptionItem[] = normalizedMonitorSearch
    ? monitors.filter((m: MonitorOptionItem) => {
        return m.name.toLowerCase().includes(normalizedMonitorSearch);
      })
    : monitors;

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
      keyboardVerticalOffset={screenTop}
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

        {activeProjectName && (selectedProject || projects.length === 1) ? (
          <View
            testID="create-incident-active-project"
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.xs + 2,
              alignSelf: "flex-start",
              paddingHorizontal: spacing.md,
              paddingVertical: spacing.xs + 2,
              borderRadius: radius.pill,
              borderWidth: 1,
              borderColor: theme.colors.borderSubtle,
              backgroundColor: theme.colors.backgroundElevated,
            }}
          >
            <Ionicons
              name="folder-outline"
              size={14}
              color={theme.colors.actionPrimary}
            />
            <AppText variant="footnote" weight="600">
              {activeProjectName}
            </AppText>
          </View>
        ) : null}

        {sourceAlertId ? (
          <Banner
            testID="create-incident-source-alert-banner"
            tone="info"
            icon="link-outline"
            message="Pre-filled from alert. The new incident will be linked to this alert."
          />
        ) : null}

        {templates.length > 0 ? (
          <Card
            testID="create-incident-templates-card"
            style={{ gap: spacing.sm }}
          >
            <AppText variant="headline">Start from a template</AppText>
            <ScrollView
              horizontal
              showsHorizontalScrollIndicator={false}
              keyboardShouldPersistTaps="handled"
              contentContainerStyle={{ gap: spacing.sm }}
            >
              {templates.map((tpl: IncidentTemplateItem) => {
                const selected: boolean = appliedTemplateId === tpl._id;
                return (
                  <Pressable
                    key={tpl._id}
                    testID={`create-incident-template-${tpl._id}`}
                    accessibilityRole="button"
                    accessibilityLabel={`Apply template ${tpl.templateName}`}
                    disabled={submitting}
                    onPress={() => {
                      handleApplyTemplate(tpl);
                    }}
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      gap: spacing.xs + 2,
                      minHeight: 40,
                      paddingHorizontal: spacing.md,
                      paddingVertical: spacing.xs + 2,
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
                      name={
                        selected ? "checkmark-circle" : "document-text-outline"
                      }
                      size={15}
                      color={theme.colors.actionPrimary}
                    />
                    <Text
                      style={{
                        ...typography.footnote,
                        fontWeight: selected ? "700" : "600",
                        color: theme.colors.textPrimary,
                      }}
                    >
                      {tpl.templateName}
                    </Text>
                  </Pressable>
                );
              })}
            </ScrollView>
          </Card>
        ) : null}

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
              onSubmitEditing={() => {
                descriptionInputRef.current?.focus();
              }}
              style={{
                fontSize: typography.body.fontSize,
                minHeight: 48,
                paddingHorizontal:
                  spacing.md - (focusedField === "title" ? 1 : 0),
                paddingVertical:
                  spacing.sm - (focusedField === "title" ? 1 : 0),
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
              ref={descriptionInputRef}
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
                paddingHorizontal:
                  spacing.md - (focusedField === "description" ? 1 : 0),
                paddingVertical:
                  spacing.md - (focusedField === "description" ? 1 : 0),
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

        {isOnCallPolicyRequired ? (
          <Card
            testID="create-incident-required-policy-card"
            style={{ gap: spacing.sm }}
          >
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "space-between",
                gap: spacing.sm,
              }}
            >
              <AppText variant="headline">On-Call Policy</AppText>
              <StatusPill
                testID="create-incident-policy-required-pill"
                label="Required"
                tone="accent"
                size="sm"
              />
            </View>
            <AppText variant="footnote" tone="secondary">
              Choose at least one on-call policy to page when this incident is
              declared.
            </AppText>
            {loadingPolicies ? (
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
                  Loading on-call policies…
                </AppText>
              </View>
            ) : policiesForbidden ? (
              <Banner
                testID="create-incident-policy-permission-banner"
                tone="warning"
                message="This project requires an on-call policy when declaring an incident, but your role cannot view on-call policies. Ask a Project Owner or Project Admin for On-Call Viewer access."
              />
            ) : policiesError ? (
              <View style={{ gap: spacing.sm }}>
                <AppText variant="subhead" color={theme.colors.statusError}>
                  {policiesError}
                </AppText>
                <GradientButton
                  testID="create-incident-policy-retry"
                  label="Retry"
                  variant="secondary"
                  size="sm"
                  onPress={() => {
                    void loadPolicies({ force: true });
                  }}
                />
              </View>
            ) : policies.length === 0 ? (
              <Banner
                testID="create-incident-policy-empty-banner"
                tone="warning"
                message="This project requires an on-call policy when declaring an incident, but no active on-call policies are available to your account."
              />
            ) : (
              <View style={{ gap: spacing.sm }}>
                {renderPolicyChips()}
                {selectedPolicyIds.length === 0 ? (
                  <AppText
                    testID="create-incident-policy-required-hint"
                    variant="footnote"
                    tone="secondary"
                  >
                    Select at least one on-call policy to declare this incident.
                  </AppText>
                ) : null}
              </View>
            )}
          </Card>
        ) : null}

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
                {isOnCallPolicyRequired
                  ? "More options (Monitors)"
                  : "More options (On-Call & Monitors)"}
              </AppText>
              <AppText variant="footnote" tone="secondary">
                {getMoreOptionsSubtitle()}
              </AppText>
            </View>
            <Ionicons
              name={showMoreOptions ? "chevron-up" : "chevron-down"}
              size={20}
              color={theme.colors.textSecondary}
            />
          </Pressable>

          {showMoreOptions ? (
            loadingMonitors || (!isOnCallPolicyRequired && loadingPolicies) ? (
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
                  {isOnCallPolicyRequired
                    ? "Loading monitors…"
                    : "Loading monitors and policies…"}
                </AppText>
              </View>
            ) : (
              <View style={{ gap: spacing.lg }}>
                {!isOnCallPolicyRequired ? (
                  <View style={{ gap: spacing.sm }}>
                    <AppText variant="subhead" weight="600">
                      Page On-Call Policies
                    </AppText>
                    {isDeclaredByHandAcknowledgedActive ? (
                      <AppText
                        testID="create-incident-policy-acknowledged-hint"
                        variant="footnote"
                        tone="secondary"
                      >
                        Leave empty and this incident starts acknowledged, so no
                        one is paged. Pick a policy to page on-call instead.
                      </AppText>
                    ) : null}
                    {policiesForbidden ? (
                      <AppText variant="footnote" tone="secondary">
                        Your role cannot view on-call policies in this project.
                      </AppText>
                    ) : policiesError ? (
                      <View style={{ gap: spacing.sm }}>
                        <AppText
                          variant="subhead"
                          color={theme.colors.statusError}
                        >
                          {policiesError}
                        </AppText>
                        <GradientButton
                          testID="create-incident-optional-policy-retry"
                          label="Retry"
                          variant="secondary"
                          size="sm"
                          onPress={() => {
                            void loadPolicies({ force: true });
                          }}
                        />
                      </View>
                    ) : policies.length === 0 ? (
                      <AppText variant="footnote" tone="secondary">
                        No active on-call policies in this project.
                      </AppText>
                    ) : (
                      renderPolicyChips()
                    )}
                  </View>
                ) : null}

                <View style={{ gap: spacing.sm }}>
                  <AppText variant="subhead" weight="600">
                    Affected Monitors
                  </AppText>
                  {monitorsError ? (
                    <View style={{ gap: spacing.sm }}>
                      <AppText
                        variant="subhead"
                        color={theme.colors.statusError}
                      >
                        {monitorsError}
                      </AppText>
                      <GradientButton
                        testID="create-incident-monitors-retry"
                        label="Retry"
                        variant="secondary"
                        size="sm"
                        onPress={() => {
                          void loadMonitors({ force: true });
                        }}
                      />
                    </View>
                  ) : monitors.length === 0 ? (
                    <AppText variant="footnote" tone="secondary">
                      No monitors found in this project.
                    </AppText>
                  ) : (
                    <View style={{ gap: spacing.sm }}>
                      {monitors.length > 6 ? (
                        <SearchField
                          testID="create-incident-monitor-search"
                          placeholder="Search monitors"
                          value={monitorSearch}
                          onChangeText={setMonitorSearch}
                        />
                      ) : null}
                      {visibleMonitors.length === 0 ? (
                        <AppText variant="footnote" tone="secondary">
                          No monitors match “{monitorSearch.trim()}”.
                        </AppText>
                      ) : (
                        <View
                          style={{
                            flexDirection: "row",
                            flexWrap: "wrap",
                            gap: spacing.sm,
                          }}
                        >
                          {visibleMonitors.map((monitor: MonitorOptionItem) => {
                            const selected: boolean =
                              selectedMonitorIds.includes(monitor._id);
                            return (
                              <Pressable
                                key={monitor._id}
                                testID={`create-incident-monitor-${monitor._id}`}
                                accessibilityRole="checkbox"
                                accessibilityState={{ checked: selected }}
                                disabled={submitting}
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
                                  minHeight: 40,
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
                                  name={
                                    selected ? "checkbox" : "square-outline"
                                  }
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
                  )}
                </View>
              </View>
            )
          ) : null}
        </Card>

        {isDeclaredByHandAcknowledgedActive &&
        selectedPolicyIds.length === 0 ? (
          <Banner
            testID="create-incident-starts-acknowledged-banner"
            tone="info"
            message="Starts acknowledged, so no one is paged. Pick an on-call policy above to page instead."
          />
        ) : null}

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
