import React, { useCallback, useEffect, useState } from "react";
import {
  ActivityIndicator,
  Alert,
  Pressable,
  Switch,
  Text,
  View,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { rgbToHex } from "../utils/color";
import { getFriendlyErrorMessage } from "../utils/error";
import {
  addRecordUserOwner,
  executeOnCallPolicyForRecord,
  fetchAlertSeverities,
  fetchIncidentSeverities,
  fetchProjectOnCallPolicies,
  fetchRecordUserOwnerRows,
  removeRecordUserOwner,
  updateAlertSeverity,
  updateIncidentSeverity,
  type OnCallDutyPolicySummary,
  type RecordUserOwnerRow,
  type SeverityOption,
} from "../api/incidentCommander";
import { fetchProjectUsers } from "../api/projectUsers";
import type { ProjectUserItem } from "../api/types";
import CaseSheet, {
  CaseSheetOption,
  type CaseSheetOptionTag,
} from "./security/CaseSheet";
import GradientButton from "./GradientButton";
import UserPickerModal from "./UserPickerModal";

/*
 * ---------------------------------------------------------------------------
 * Severity Picker Sheet
 * ---------------------------------------------------------------------------
 */

interface SeverityPickerSheetProps {
  visible: boolean;
  kind: "incident" | "alert";
  projectId: string;
  recordId: string;
  currentSeverityId?: string;
  onUpdated: () => Promise<void> | void;
  onClose: () => void;
}

export function SeverityPickerSheet({
  visible,
  kind,
  projectId,
  recordId,
  currentSeverityId,
  onUpdated,
  onClose,
}: SeverityPickerSheetProps): React.JSX.Element {
  const { theme } = useTheme();
  const [options, setOptions] = useState<SeverityOption[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string>(currentSeverityId ?? "");
  const [saving, setSaving] = useState(false);

  const loadSeverities: () => Promise<void> = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const list: SeverityOption[] =
        kind === "incident"
          ? await fetchIncidentSeverities(projectId)
          : await fetchAlertSeverities(projectId);
      setOptions(list);
      setSelectedId(currentSeverityId ?? list[0]?._id ?? "");
    } catch (err: unknown) {
      setLoadError(getFriendlyErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, [kind, projectId, currentSeverityId]);

  useEffect(() => {
    if (visible) {
      void loadSeverities();
    }
  }, [visible, loadSeverities]);

  const canSave: boolean =
    Boolean(selectedId) && selectedId !== currentSeverityId && !saving;

  const handleSave: () => Promise<void> = async (): Promise<void> => {
    if (!canSave) {
      return;
    }
    setSaving(true);
    try {
      if (kind === "incident") {
        await updateIncidentSeverity(projectId, recordId, selectedId);
      } else {
        await updateAlertSeverity(projectId, recordId, selectedId);
      }
      await onUpdated();
      onClose();
    } catch (err: unknown) {
      Alert.alert("Could not update severity", getFriendlyErrorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <CaseSheet
      visible={visible}
      title="Change Severity"
      description={`Select the severity level for this ${kind}.`}
      icon="flame-outline"
      iconColor={theme.colors.statusWarning}
      dismissible={!saving}
      onClose={onClose}
      testID="severity-picker-sheet"
      footer={
        <>
          <GradientButton
            testID="severity-picker-cancel"
            label="Cancel"
            variant="secondary"
            disabled={saving}
            onPress={onClose}
            style={{ flex: 1, minHeight: 50 }}
          />
          <GradientButton
            testID="severity-picker-save"
            label="Save Severity"
            icon="checkmark-outline"
            loading={saving}
            disabled={!canSave}
            onPress={() => {
              void handleSave();
            }}
            style={{ flex: 1, minHeight: 50 }}
          />
        </>
      }
    >
      {loading ? (
        <View
          style={{
            paddingVertical: spacing.xxl,
            alignItems: "center",
            gap: spacing.sm,
          }}
        >
          <ActivityIndicator color={theme.colors.actionPrimary} />
          <Text
            style={{
              ...typography.subhead,
              color: theme.colors.textSecondary,
            }}
          >
            Loading severities…
          </Text>
        </View>
      ) : loadError ? (
        <View style={{ gap: spacing.md, paddingVertical: spacing.md }}>
          <Text
            style={{
              ...typography.subhead,
              color: theme.colors.statusError,
            }}
          >
            {loadError}
          </Text>
          <GradientButton
            label="Retry"
            variant="secondary"
            size="sm"
            onPress={() => {
              void loadSeverities();
            }}
          />
        </View>
      ) : (
        <View>
          {options.map((sev: SeverityOption) => {
            const isCurrent: boolean = sev._id === currentSeverityId;
            const tags: CaseSheetOptionTag[] = isCurrent
              ? [{ label: "Current", tone: "neutral" }]
              : [];

            return (
              <CaseSheetOption
                key={sev._id}
                testID={`severity-option-${sev._id}`}
                label={sev.name}
                dotColor={
                  sev.color ? rgbToHex(sev.color) : theme.colors.textTertiary
                }
                tags={tags}
                selected={selectedId === sev._id}
                disabled={saving}
                onPress={() => {
                  setSelectedId(sev._id);
                }}
              />
            );
          })}
        </View>
      )}
    </CaseSheet>
  );
}

/*
 * ---------------------------------------------------------------------------
 * Owners Manager Sheet
 * ---------------------------------------------------------------------------
 */

interface OwnersManagerSheetProps {
  visible: boolean;
  kind: "incident" | "alert";
  projectId: string;
  recordId: string;
  onUpdated: () => Promise<void> | void;
  onClose: () => void;
}

export function OwnersManagerSheet({
  visible,
  kind,
  projectId,
  recordId,
  onUpdated,
  onClose,
}: OwnersManagerSheetProps): React.JSX.Element {
  const { theme } = useTheme();
  const [ownerRows, setOwnerRows] = useState<RecordUserOwnerRow[]>([]);
  const [projectUsers, setProjectUsers] = useState<ProjectUserItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [mutatingId, setMutatingId] = useState<string | null>(null);
  const [pickerVisible, setPickerVisible] = useState(false);

  const loadData: () => Promise<void> = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const [rows, users]: [RecordUserOwnerRow[], ProjectUserItem[]] =
        await Promise.all([
          fetchRecordUserOwnerRows(projectId, kind, recordId),
          fetchProjectUsers(projectId),
        ]);
      setOwnerRows(rows);
      setProjectUsers(users);
    } catch (err: unknown) {
      setLoadError(getFriendlyErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, [projectId, kind, recordId]);

  useEffect(() => {
    if (visible) {
      void loadData();
    }
  }, [visible, loadData]);

  const handleAddUser: (user: ProjectUserItem) => Promise<void> = async (
    user: ProjectUserItem,
  ): Promise<void> => {
    setPickerVisible(false);
    if (
      ownerRows.some((row: RecordUserOwnerRow) => {
        return row.userId === user.userId;
      })
    ) {
      return;
    }

    setMutatingId(user.userId);
    try {
      await addRecordUserOwner(projectId, kind, recordId, user.userId);
      await loadData();
      await onUpdated();
    } catch (err: unknown) {
      Alert.alert("Could not add owner", getFriendlyErrorMessage(err));
    } finally {
      setMutatingId(null);
    }
  };

  const handleRemoveOwner: (row: RecordUserOwnerRow) => Promise<void> = async (
    row: RecordUserOwnerRow,
  ): Promise<void> => {
    setMutatingId(row.ownerRowId);
    try {
      await removeRecordUserOwner(projectId, kind, row.ownerRowId);
      await loadData();
      await onUpdated();
    } catch (err: unknown) {
      Alert.alert("Could not remove owner", getFriendlyErrorMessage(err));
    } finally {
      setMutatingId(null);
    }
  };

  const availableUsers: ProjectUserItem[] = projectUsers.filter(
    (user: ProjectUserItem) => {
      return !ownerRows.some((row: RecordUserOwnerRow) => {
        return row.userId === user.userId;
      });
    },
  );

  return (
    <>
      <CaseSheet
        visible={visible && !pickerVisible}
        title="Manage Owners"
        description={`Assign responders responsible for this ${kind}.`}
        icon="people-outline"
        iconColor={theme.colors.actionPrimary}
        dismissible={mutatingId === null}
        onClose={onClose}
        testID="owners-manager-sheet"
        footer={
          <>
            <GradientButton
              testID="owners-add-button"
              label="Add Owner"
              icon="person-add-outline"
              variant="tonal"
              disabled={loading || mutatingId !== null}
              onPress={() => {
                setPickerVisible(true);
              }}
              style={{ flex: 1, minHeight: 50 }}
            />
            <GradientButton
              testID="owners-done-button"
              label="Done"
              variant="secondary"
              disabled={mutatingId !== null}
              onPress={onClose}
              style={{ flex: 1, minHeight: 50 }}
            />
          </>
        }
      >
        {loading ? (
          <View
            style={{
              paddingVertical: spacing.xxl,
              alignItems: "center",
              gap: spacing.sm,
            }}
          >
            <ActivityIndicator color={theme.colors.actionPrimary} />
            <Text
              style={{
                ...typography.subhead,
                color: theme.colors.textSecondary,
              }}
            >
              Loading owners…
            </Text>
          </View>
        ) : loadError ? (
          <View style={{ gap: spacing.md, paddingVertical: spacing.md }}>
            <Text
              style={{
                ...typography.subhead,
                color: theme.colors.statusError,
              }}
            >
              {loadError}
            </Text>
            <GradientButton
              label="Retry"
              variant="secondary"
              size="sm"
              onPress={() => {
                void loadData();
              }}
            />
          </View>
        ) : ownerRows.length === 0 ? (
          <Text
            style={{
              ...typography.subhead,
              color: theme.colors.textSecondary,
              paddingVertical: spacing.md,
            }}
          >
            No individual owners assigned yet. Tap Add Owner to assign a
            responder.
          </Text>
        ) : (
          <View style={{ gap: spacing.sm }}>
            {ownerRows.map((row: RecordUserOwnerRow) => {
              const busy: boolean = mutatingId === row.ownerRowId;
              return (
                <View
                  key={row.ownerRowId}
                  testID={`owner-row-${row.userId}`}
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: spacing.md,
                    paddingVertical: spacing.sm,
                    paddingHorizontal: spacing.md,
                    borderRadius: radius.md,
                    borderWidth: 1,
                    borderColor: theme.colors.borderSubtle,
                    backgroundColor: theme.colors.backgroundElevated,
                  }}
                >
                  <View style={{ flex: 1 }}>
                    <Text
                      style={{
                        ...typography.headline,
                        color: theme.colors.textPrimary,
                      }}
                    >
                      {row.name}
                    </Text>
                    {row.email && row.email !== row.name ? (
                      <Text
                        style={{
                          ...typography.footnote,
                          color: theme.colors.textSecondary,
                        }}
                      >
                        {row.email}
                      </Text>
                    ) : null}
                  </View>
                  <Pressable
                    testID={`remove-owner-${row.userId}`}
                    accessibilityRole="button"
                    accessibilityLabel={`Remove ${row.name}`}
                    disabled={mutatingId !== null}
                    onPress={() => {
                      void handleRemoveOwner(row);
                    }}
                    style={{
                      minWidth: 40,
                      minHeight: 40,
                      alignItems: "center",
                      justifyContent: "center",
                    }}
                  >
                    {busy ? (
                      <ActivityIndicator
                        size="small"
                        color={theme.colors.textSecondary}
                      />
                    ) : (
                      <Ionicons
                        name="close-circle-outline"
                        size={22}
                        color={theme.colors.textSecondary}
                      />
                    )}
                  </Pressable>
                </View>
              );
            })}
          </View>
        )}
      </CaseSheet>

      <UserPickerModal
        visible={pickerVisible}
        title="Add Owner"
        users={availableUsers}
        isLoading={loading}
        selectedUserId={null}
        emptyText="All project members are already owners."
        onSelect={(user: ProjectUserItem) => {
          void handleAddUser(user);
        }}
        onClose={() => {
          setPickerVisible(false);
        }}
      />
    </>
  );
}

/*
 * ---------------------------------------------------------------------------
 * Page On-Call Policy Sheet
 * ---------------------------------------------------------------------------
 */

interface PageOnCallSheetProps {
  visible: boolean;
  kind: "incident" | "alert";
  projectId: string;
  recordId: string;
  onPaged: () => Promise<void> | void;
  onClose: () => void;
}

export function PageOnCallSheet({
  visible,
  kind,
  projectId,
  recordId,
  onPaged,
  onClose,
}: PageOnCallSheetProps): React.JSX.Element {
  const { theme } = useTheme();
  const [policies, setPolicies] = useState<OnCallDutyPolicySummary[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string>("");
  const [isObserverPage, setIsObserverPage] = useState(false);
  const [paging, setPaging] = useState(false);

  const loadPolicies: () => Promise<void> = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const list: OnCallDutyPolicySummary[] =
        await fetchProjectOnCallPolicies(projectId);
      setPolicies(list);
      setSelectedId(list[0]?._id ?? "");
    } catch (err: unknown) {
      setLoadError(getFriendlyErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, [projectId]);

  useEffect(() => {
    if (visible) {
      setIsObserverPage(false);
      void loadPolicies();
    }
  }, [visible, loadPolicies]);

  const selectedPolicy: OnCallDutyPolicySummary | undefined = policies.find(
    (p: OnCallDutyPolicySummary) => {
      return p._id === selectedId;
    },
  );
  const canPage: boolean = Boolean(selectedPolicy) && !paging;

  const handlePage: () => Promise<void> = async (): Promise<void> => {
    if (!selectedPolicy || paging) {
      return;
    }
    setPaging(true);
    try {
      await executeOnCallPolicyForRecord(projectId, {
        kind,
        recordId,
        onCallDutyPolicyId: selectedPolicy._id,
        isObserverPage,
      });
      await onPaged();
      onClose();
      Alert.alert(
        "On-Call Paged",
        `Triggered "${selectedPolicy.name}" for this ${kind}.`,
      );
    } catch (err: unknown) {
      Alert.alert(
        "Could not page on-call policy",
        getFriendlyErrorMessage(err),
      );
    } finally {
      setPaging(false);
    }
  };

  return (
    <CaseSheet
      visible={visible}
      title="Page On-Call Policy"
      description={`Bring in another responder team by triggering an on-call duty policy for this ${kind}.`}
      icon="megaphone-outline"
      iconColor={theme.colors.actionPrimary}
      dismissible={!paging}
      onClose={onClose}
      testID="page-oncall-sheet"
      footer={
        <>
          <GradientButton
            testID="page-oncall-cancel"
            label="Cancel"
            variant="secondary"
            disabled={paging}
            onPress={onClose}
            style={{ flex: 1, minHeight: 50 }}
          />
          <GradientButton
            testID="page-oncall-confirm"
            label="Page Policy"
            icon="notifications-outline"
            loading={paging}
            disabled={!canPage}
            onPress={() => {
              void handlePage();
            }}
            style={{ flex: 1, minHeight: 50 }}
          />
        </>
      }
    >
      {loading ? (
        <View
          style={{
            paddingVertical: spacing.xxl,
            alignItems: "center",
            gap: spacing.sm,
          }}
        >
          <ActivityIndicator color={theme.colors.actionPrimary} />
          <Text
            style={{
              ...typography.subhead,
              color: theme.colors.textSecondary,
            }}
          >
            Loading on-call policies…
          </Text>
        </View>
      ) : loadError ? (
        <View style={{ gap: spacing.md, paddingVertical: spacing.md }}>
          <Text
            style={{
              ...typography.subhead,
              color: theme.colors.statusError,
            }}
          >
            {loadError}
          </Text>
          <GradientButton
            label="Retry"
            variant="secondary"
            size="sm"
            onPress={() => {
              void loadPolicies();
            }}
          />
        </View>
      ) : policies.length === 0 ? (
        <Text
          style={{
            ...typography.subhead,
            color: theme.colors.textSecondary,
            paddingVertical: spacing.md,
          }}
        >
          No active on-call duty policies found in this project.
        </Text>
      ) : (
        <View>
          {policies.map((policy: OnCallDutyPolicySummary) => {
            return (
              <CaseSheetOption
                key={policy._id}
                testID={`policy-option-${policy._id}`}
                label={policy.name}
                description={policy.description}
                selected={selectedId === policy._id}
                disabled={paging}
                onPress={() => {
                  setSelectedId(policy._id);
                }}
              />
            );
          })}

          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
              gap: spacing.md,
              marginTop: spacing.md,
              padding: spacing.md,
              borderRadius: radius.md,
              borderWidth: 1,
              borderColor: theme.colors.borderSubtle,
              backgroundColor: theme.colors.backgroundElevated,
            }}
          >
            <View style={{ flex: 1, gap: 2 }}>
              <Text
                style={{
                  ...typography.subhead,
                  fontWeight: "600",
                  color: theme.colors.textPrimary,
                }}
              >
                Page as observer
              </Text>
              <Text
                style={{
                  ...typography.footnote,
                  color: theme.colors.textSecondary,
                }}
              >
                Keep recipients informed without escalating if not acknowledged.
              </Text>
            </View>
            <Switch
              testID="page-oncall-observer-switch"
              accessibilityLabel="Page as observer"
              value={isObserverPage}
              onValueChange={setIsObserverPage}
              disabled={paging}
              trackColor={{
                false: theme.colors.borderDefault,
                true: theme.colors.actionPrimary,
              }}
            />
          </View>
        </View>
      )}
    </CaseSheet>
  );
}
