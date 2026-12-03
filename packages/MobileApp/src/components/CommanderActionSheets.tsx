import React, { useCallback, useEffect, useRef, useState } from "react";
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
import { rgbToHex, withAlpha } from "../utils/color";
import { getFriendlyErrorMessage } from "../utils/error";
import { scheduleModalSwap } from "../utils/modalSwap";
import {
  addRecordTeamOwner,
  addRecordUserOwner,
  executeOnCallPolicyForRecord,
  fetchAlertSeverities,
  fetchIncidentSeverities,
  fetchProjectOnCallPolicies,
  fetchRecordTeamOwnerRows,
  fetchRecordUserOwnerRows,
  isForbiddenError,
  removeRecordTeamOwner,
  removeRecordUserOwner,
  updateAlertSeverity,
  updateIncidentSeverity,
  updateRecordLabels,
  updateRecordSeverity,
  type CommanderRecordKind,
  type OnCallDutyPolicySummary,
  type RecordTeamOwnerRow,
  type RecordUserOwnerRow,
  type SeverityOption,
} from "../api/incidentCommander";
import type { FilterableList } from "../filters/recordFilters";
import {
  fetchLabels,
  fetchTeams,
  type LabelOptionItem,
  type TeamOptionItem,
} from "../api/recordFilters";
import { fetchRecordLabels, type RecordLabel } from "../api/recordPeople";
import { fetchProjectUsers } from "../api/projectUsers";
import type { ProjectUserItem } from "../api/types";
import CaseSheet, {
  CaseSheetOption,
  type CaseSheetOptionTag,
} from "./security/CaseSheet";
import GradientButton from "./GradientButton";
import SearchField from "./SearchField";
import UserPickerModal from "./UserPickerModal";

function getRecordDisplayLabel(kind: CommanderRecordKind): string {
  switch (kind) {
    case "incident":
      return "incident";
    case "alert":
      return "alert";
    case "incident-episode":
      return "incident episode";
    case "alert-episode":
      return "alert episode";
  }
}

function getFilterableListForKind(kind: CommanderRecordKind): FilterableList {
  switch (kind) {
    case "incident":
      return "incidents";
    case "alert":
      return "alerts";
    case "incident-episode":
      return "incidentEpisodes";
    case "alert-episode":
      return "alertEpisodes";
  }
}

/*
 * ---------------------------------------------------------------------------
 * Severity Picker Sheet
 * ---------------------------------------------------------------------------
 */

interface SeverityPickerSheetProps {
  visible: boolean;
  kind: CommanderRecordKind;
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
        kind === "incident" || kind === "incident-episode"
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
      } else if (kind === "alert") {
        await updateAlertSeverity(projectId, recordId, selectedId);
      } else {
        await updateRecordSeverity(projectId, kind, recordId, selectedId);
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
      description={`Select the severity level for this ${getRecordDisplayLabel(kind)}.`}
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
  kind: CommanderRecordKind;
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
  const [teamOwnerRows, setTeamOwnerRows] = useState<RecordTeamOwnerRow[]>([]);
  const [projectUsers, setProjectUsers] = useState<ProjectUserItem[]>([]);
  const [projectTeams, setProjectTeams] = useState<TeamOptionItem[]>([]);
  const [usersError, setUsersError] = useState<string | null>(null);
  const [hasLoadedOnce, setHasLoadedOnce] = useState(false);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [mutatingId, setMutatingId] = useState<string | null>(null);
  const [pickerVisible, setPickerVisible] = useState(false);
  const [showTeamPicker, setShowTeamPicker] = useState(false);
  const [sheetTemporarilyHidden, setSheetTemporarilyHidden] = useState(false);
  const swapTimerRef: React.MutableRefObject<ReturnType<
    typeof setTimeout
  > | null> = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearSwapTimer: () => void = useCallback((): void => {
    if (swapTimerRef.current) {
      clearTimeout(swapTimerRef.current);
      swapTimerRef.current = null;
    }
  }, []);

  useEffect(() => {
    return clearSwapTimer;
  }, [clearSwapTimer]);

  const loadData: (options?: { silent?: boolean }) => Promise<void> =
    useCallback(
      async (options?: { silent?: boolean }) => {
        if (!options?.silent) {
          setLoading(true);
        }
        setLoadError(null);
        setUsersError(null);

        const [userOwnersRes, teamOwnersRes, usersRes, teamsRes] =
          await Promise.allSettled([
            fetchRecordUserOwnerRows(projectId, kind, recordId),
            fetchRecordTeamOwnerRows(projectId, kind, recordId),
            fetchProjectUsers(projectId),
            fetchTeams(projectId),
          ]);

        if (userOwnersRes.status === "fulfilled") {
          setOwnerRows(userOwnersRes.value);
        }
        if (teamOwnersRes.status === "fulfilled") {
          setTeamOwnerRows(teamOwnersRes.value);
        }
        if (usersRes.status === "fulfilled") {
          setProjectUsers(usersRes.value);
        } else {
          setUsersError(getFriendlyErrorMessage(usersRes.reason));
        }
        if (teamsRes.status === "fulfilled") {
          setProjectTeams(teamsRes.value);
        }

        // Only surface a blocking sheet error if reading the record's own owners failed.
        if (
          userOwnersRes.status === "rejected" &&
          teamOwnersRes.status === "rejected"
        ) {
          setLoadError(getFriendlyErrorMessage(userOwnersRes.reason));
        } else {
          setHasLoadedOnce(true);
        }
        setLoading(false);
      },
      [projectId, kind, recordId],
    );

  useEffect(() => {
    if (visible) {
      setShowTeamPicker(false);
      setSheetTemporarilyHidden(false);
      void loadData({ silent: hasLoadedOnce });
    }
  }, [visible, loadData]);

  const openUserPicker: () => void = (): void => {
    clearSwapTimer();
    setSheetTemporarilyHidden(true);
    swapTimerRef.current = scheduleModalSwap((): void => {
      setPickerVisible(true);
    });
  };

  const closeUserPicker: () => void = (): void => {
    clearSwapTimer();
    setPickerVisible(false);
    swapTimerRef.current = scheduleModalSwap((): void => {
      setSheetTemporarilyHidden(false);
    });
  };

  const handleAddUser: (user: ProjectUserItem) => Promise<void> = async (
    user: ProjectUserItem,
  ): Promise<void> => {
    closeUserPicker();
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
      await loadData({ silent: true });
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
      await loadData({ silent: true });
      await onUpdated();
    } catch (err: unknown) {
      Alert.alert("Could not remove owner", getFriendlyErrorMessage(err));
    } finally {
      setMutatingId(null);
    }
  };

  const handleAddTeam: (team: TeamOptionItem) => Promise<void> = async (
    team: TeamOptionItem,
  ): Promise<void> => {
    if (
      teamOwnerRows.some((row: RecordTeamOwnerRow) => {
        return row.teamId === team._id;
      })
    ) {
      return;
    }

    setMutatingId(`team-${team._id}`);
    try {
      await addRecordTeamOwner(projectId, kind, recordId, team._id);
      setShowTeamPicker(false);
      await loadData({ silent: true });
      await onUpdated();
    } catch (err: unknown) {
      Alert.alert("Could not add team owner", getFriendlyErrorMessage(err));
    } finally {
      setMutatingId(null);
    }
  };

  const handleRemoveTeamOwner: (
    row: RecordTeamOwnerRow,
  ) => Promise<void> = async (row: RecordTeamOwnerRow): Promise<void> => {
    setMutatingId(row.ownerRowId);
    try {
      await removeRecordTeamOwner(projectId, kind, row.ownerRowId);
      await loadData({ silent: true });
      await onUpdated();
    } catch (err: unknown) {
      Alert.alert("Could not remove team owner", getFriendlyErrorMessage(err));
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

  const availableTeams: TeamOptionItem[] = projectTeams.filter(
    (team: TeamOptionItem) => {
      return !teamOwnerRows.some((row: RecordTeamOwnerRow) => {
        return row.teamId === team._id;
      });
    },
  );

  const hasAnyOwners: boolean =
    ownerRows.length > 0 || teamOwnerRows.length > 0;

  return (
    <>
      <CaseSheet
        visible={visible && !pickerVisible && !sheetTemporarilyHidden}
        title="Manage Owners"
        description={`Assign responders and teams responsible for this ${getRecordDisplayLabel(kind)}.`}
        icon="people-outline"
        iconColor={theme.colors.actionPrimary}
        dismissible={mutatingId === null}
        onClose={onClose}
        testID="owners-manager-sheet"
        footer={
          <>
            <GradientButton
              testID="owners-add-button"
              label="Add Person"
              icon="person-add-outline"
              variant="tonal"
              disabled={loading || mutatingId !== null}
              onPress={openUserPicker}
              style={{ flex: 1, minHeight: 48 }}
            />
            {availableTeams.length > 0 ? (
              <GradientButton
                testID="owners-add-team-button"
                label={showTeamPicker ? "Hide Teams" : "Add Team"}
                icon="people-outline"
                variant="tonal"
                disabled={loading || mutatingId !== null}
                onPress={() => {
                  setShowTeamPicker((prev: boolean): boolean => {
                    return !prev;
                  });
                }}
                style={{ flex: 1, minHeight: 48 }}
              />
            ) : null}
            <GradientButton
              testID="owners-done-button"
              label="Done"
              variant="secondary"
              disabled={mutatingId !== null}
              onPress={onClose}
              style={{ flex: 1, minHeight: 48 }}
            />
          </>
        }
      >
        {loading && !hasLoadedOnce ? (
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
        ) : (
          <View style={{ gap: spacing.md }}>
            {showTeamPicker && availableTeams.length > 0 ? (
              <View
                testID="owners-team-picker"
                style={{
                  gap: spacing.sm,
                  padding: spacing.md,
                  borderRadius: radius.md,
                  borderWidth: 1,
                  borderColor: theme.colors.borderSubtle,
                  backgroundColor: theme.colors.backgroundElevated,
                }}
              >
                <Text
                  style={{
                    ...typography.footnote,
                    fontWeight: "600",
                    color: theme.colors.textSecondary,
                  }}
                >
                  Tap a team to add as owner
                </Text>
                <View
                  style={{
                    flexDirection: "row",
                    flexWrap: "wrap",
                    gap: spacing.xs + 2,
                  }}
                >
                  {availableTeams.map((team: TeamOptionItem) => {
                    const adding: boolean = mutatingId === `team-${team._id}`;
                    return (
                      <Pressable
                        key={team._id}
                        testID={`add-team-owner-${team._id}`}
                        accessibilityRole="button"
                        accessibilityLabel={`Add team ${team.name}`}
                        disabled={mutatingId !== null}
                        onPress={() => {
                          void handleAddTeam(team);
                        }}
                        style={{
                          flexDirection: "row",
                          alignItems: "center",
                          gap: spacing.xs,
                          minHeight: 40,
                          paddingHorizontal: spacing.md,
                          borderRadius: radius.pill,
                          borderWidth: 1,
                          borderColor: theme.colors.borderDefault,
                          backgroundColor: theme.colors.backgroundPrimary,
                        }}
                      >
                        {adding ? (
                          <ActivityIndicator
                            size="small"
                            color={theme.colors.actionPrimary}
                          />
                        ) : (
                          <Ionicons
                            name="add"
                            size={15}
                            color={theme.colors.actionPrimary}
                          />
                        )}
                        <Text
                          style={{
                            ...typography.footnote,
                            fontWeight: "600",
                            color: theme.colors.textPrimary,
                          }}
                        >
                          {team.name}
                        </Text>
                      </Pressable>
                    );
                  })}
                </View>
              </View>
            ) : null}

            {!hasAnyOwners ? (
              <Text
                style={{
                  ...typography.subhead,
                  color: theme.colors.textSecondary,
                  paddingVertical: spacing.md,
                }}
              >
                No owners assigned yet. Tap Add Person or Add Team to assign
                responders.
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
                      <Ionicons
                        name="person-outline"
                        size={18}
                        color={theme.colors.textSecondary}
                      />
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
                          minWidth: 44,
                          minHeight: 44,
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
                {teamOwnerRows.map((row: RecordTeamOwnerRow) => {
                  const busy: boolean = mutatingId === row.ownerRowId;
                  return (
                    <View
                      key={row.ownerRowId}
                      testID={`team-owner-row-${row.teamId}`}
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
                      <Ionicons
                        name="people-outline"
                        size={18}
                        color={theme.colors.actionPrimary}
                      />
                      <View style={{ flex: 1 }}>
                        <Text
                          style={{
                            ...typography.headline,
                            color: theme.colors.textPrimary,
                          }}
                        >
                          {row.name}
                        </Text>
                        <Text
                          style={{
                            ...typography.footnote,
                            color: theme.colors.textSecondary,
                          }}
                        >
                          Team
                        </Text>
                      </View>
                      <Pressable
                        testID={`remove-team-owner-${row.teamId}`}
                        accessibilityRole="button"
                        accessibilityLabel={`Remove team ${row.name}`}
                        disabled={mutatingId !== null}
                        onPress={() => {
                          void handleRemoveTeamOwner(row);
                        }}
                        style={{
                          minWidth: 44,
                          minHeight: 44,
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
          </View>
        )}
      </CaseSheet>

      <UserPickerModal
        visible={pickerVisible}
        title="Add Owner"
        users={availableUsers}
        isLoading={loading && !hasLoadedOnce}
        error={usersError}
        onRetry={() => {
          void loadData({ silent: true });
        }}
        selectedUserId={null}
        emptyText="All project members are already owners."
        onSelect={(user: ProjectUserItem) => {
          void handleAddUser(user);
        }}
        onClose={closeUserPicker}
      />
    </>
  );
}

/*
 * ---------------------------------------------------------------------------
 * Labels Manager Sheet
 * ---------------------------------------------------------------------------
 */

interface LabelsManagerSheetProps {
  visible: boolean;
  kind: CommanderRecordKind;
  projectId: string;
  recordId: string;
  onUpdated: () => Promise<void> | void;
  onClose: () => void;
}

export function LabelsManagerSheet({
  visible,
  kind,
  projectId,
  recordId,
  onUpdated,
  onClose,
}: LabelsManagerSheetProps): React.JSX.Element {
  const { theme } = useTheme();
  const [allLabels, setAllLabels] = useState<LabelOptionItem[]>([]);
  const [initialSelectedIds, setInitialSelectedIds] = useState<string[]>([]);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [search, setSearch] = useState<string>("");
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const loadLabels: () => Promise<void> = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const listKey: FilterableList = getFilterableListForKind(kind);
      const [projectLabels, currentLabels]: [LabelOptionItem[], RecordLabel[]] =
        await Promise.all([
          fetchLabels(projectId),
          fetchRecordLabels(projectId, listKey, recordId),
        ]);
      setAllLabels(projectLabels);
      const ids: string[] = currentLabels.map((l: RecordLabel) => {
        return l.id;
      });
      setInitialSelectedIds(ids);
      setSelectedIds(ids);
    } catch (err: unknown) {
      setLoadError(getFriendlyErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, [projectId, kind, recordId]);

  useEffect(() => {
    if (visible) {
      setSearch("");
      void loadLabels();
    }
  }, [visible, loadLabels]);

  const toggleLabel: (id: string) => void = (id: string): void => {
    setSelectedIds((prev: string[]): string[] => {
      if (prev.includes(id)) {
        return prev.filter((item: string): boolean => {
          return item !== id;
        });
      }
      return [...prev, id];
    });
  };

  const hasChanges: boolean =
    [...selectedIds].sort().join(",") !==
    [...initialSelectedIds].sort().join(",");

  const handleSave: () => Promise<void> = async (): Promise<void> => {
    if (!hasChanges || saving) {
      return;
    }
    setSaving(true);
    try {
      await updateRecordLabels(projectId, kind, recordId, selectedIds);
      await onUpdated();
      onClose();
    } catch (err: unknown) {
      Alert.alert("Could not update labels", getFriendlyErrorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const normalizedSearch: string = search.trim().toLowerCase();
  const filteredLabels: LabelOptionItem[] = normalizedSearch
    ? allLabels.filter((label: LabelOptionItem): boolean => {
        return label.name.toLowerCase().includes(normalizedSearch);
      })
    : allLabels;

  return (
    <CaseSheet
      visible={visible}
      title="Manage Labels"
      description={`Organize this ${getRecordDisplayLabel(kind)} with project labels.`}
      icon="pricetags-outline"
      iconColor={theme.colors.actionPrimary}
      dismissible={!saving}
      onClose={onClose}
      testID="labels-manager-sheet"
      footer={
        <>
          <GradientButton
            testID="labels-manager-cancel"
            label="Cancel"
            variant="secondary"
            disabled={saving}
            onPress={onClose}
            style={{ flex: 1, minHeight: 50 }}
          />
          <GradientButton
            testID="labels-manager-save"
            label="Save Labels"
            icon="checkmark-outline"
            loading={saving}
            disabled={!hasChanges || saving}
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
            Loading labels…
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
              void loadLabels();
            }}
          />
        </View>
      ) : allLabels.length === 0 ? (
        <Text
          style={{
            ...typography.subhead,
            color: theme.colors.textSecondary,
            paddingVertical: spacing.md,
          }}
        >
          No labels have been created in this project yet.
        </Text>
      ) : (
        <View style={{ gap: spacing.md }}>
          {allLabels.length > 8 ? (
            <SearchField
              testID="labels-manager-search"
              placeholder="Search labels"
              value={search}
              onChangeText={setSearch}
            />
          ) : null}
          <View
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              gap: spacing.sm,
            }}
          >
            {filteredLabels.map((label: LabelOptionItem) => {
              const selected: boolean = selectedIds.includes(label._id);
              const dotColor: string | undefined = label.color
                ? rgbToHex(label.color)
                : undefined;

              return (
                <Pressable
                  key={label._id}
                  testID={`label-option-${label._id}`}
                  accessibilityRole="checkbox"
                  accessibilityState={{ checked: selected, disabled: saving }}
                  disabled={saving}
                  onPress={() => {
                    toggleLabel(label._id);
                  }}
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    gap: spacing.xs + 2,
                    minHeight: 44,
                    paddingHorizontal: spacing.md,
                    paddingVertical: spacing.xs + 2,
                    borderRadius: radius.pill,
                    borderWidth: selected ? 2 : 1,
                    borderColor: selected
                      ? theme.colors.actionPrimary
                      : theme.colors.borderDefault,
                    backgroundColor: selected
                      ? withAlpha(
                          theme.colors.actionPrimary,
                          theme.dark ? 0.22 : 0.1,
                        )
                      : theme.colors.backgroundElevated,
                  }}
                >
                  {dotColor ? (
                    <View
                      style={{
                        width: 8,
                        height: 8,
                        borderRadius: 4,
                        backgroundColor: dotColor,
                      }}
                    />
                  ) : null}
                  <Text
                    style={{
                      ...typography.subhead,
                      fontWeight: selected ? "700" : "500",
                      color: theme.colors.textPrimary,
                    }}
                  >
                    {label.name}
                  </Text>
                  {selected ? (
                    <Ionicons
                      name="checkmark"
                      size={15}
                      color={theme.colors.actionPrimary}
                    />
                  ) : null}
                </Pressable>
              );
            })}
          </View>
          {normalizedSearch && filteredLabels.length === 0 ? (
            <Text
              style={{
                ...typography.footnote,
                color: theme.colors.textTertiary,
              }}
            >
              No labels match “{search.trim()}”.
            </Text>
          ) : null}
        </View>
      )}
    </CaseSheet>
  );
}

/*
 * ---------------------------------------------------------------------------
 * Page On-Call Policy Sheet
 * ---------------------------------------------------------------------------
 */

interface PageOnCallSheetProps {
  visible: boolean;
  kind: CommanderRecordKind;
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
      // Require an explicit tap so responders never accidentally page the first policy.
      setSelectedId("");
    } catch (err: unknown) {
      setLoadError(
        isForbiddenError(err)
          ? "Your role does not have permission to view on-call policies in this project."
          : getFriendlyErrorMessage(err),
      );
    } finally {
      setLoading(false);
    }
  }, [projectId]);

  useEffect(() => {
    if (visible) {
      setSelectedId("");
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
        `Triggered "${selectedPolicy.name}" for this ${getRecordDisplayLabel(kind)}.`,
      );
    } catch (err: unknown) {
      Alert.alert(
        "Could not page on-call policy",
        isForbiddenError(err)
          ? "Your role does not have permission to trigger on-call policies in this project."
          : getFriendlyErrorMessage(err),
      );
    } finally {
      setPaging(false);
    }
  };

  return (
    <CaseSheet
      visible={visible}
      title="Page On-Call Policy"
      description={`Bring in another responder team by triggering an on-call policy for this ${getRecordDisplayLabel(kind)}.`}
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
          No active on-call policies found in this project.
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
