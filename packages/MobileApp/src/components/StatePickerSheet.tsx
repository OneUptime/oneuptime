import React, { useEffect, useMemo, useState } from "react";
import { View } from "react-native";
import { useTheme } from "../theme";
import { getReadableIndicatorColor, rgbToHex } from "../utils/color";
import { isResolvedStateId } from "../utils/resolvedState";
import CaseSheet, {
  CaseSheetOption,
  type CaseSheetOptionTag,
} from "./security/CaseSheet";
import GradientButton from "./GradientButton";
import type { ColorField } from "../api/types";

export interface StatePickerItem {
  _id: string;
  name: string;
  color: ColorField | string | null;
  order: number;
  isCreatedState?: boolean;
  isAcknowledgedState?: boolean;
  isResolvedState?: boolean;
}

interface StatePickerSheetProps {
  visible: boolean;
  recordLabel: "incident" | "alert";
  states: StatePickerItem[];
  currentStateId?: string;
  isSubmitting: boolean;
  onSelectState: (stateId: string, stateName: string) => void;
  onClose: () => void;
}

export default function StatePickerSheet({
  visible,
  recordLabel,
  states,
  currentStateId,
  isSubmitting,
  onSelectState,
  onClose,
}: StatePickerSheetProps): React.JSX.Element {
  const { theme } = useTheme();
  const sortedStates: StatePickerItem[] = useMemo(() => {
    return [...states].sort((a: StatePickerItem, b: StatePickerItem) => {
      return (a.order ?? 0) - (b.order ?? 0);
    });
  }, [states]);

  const [selectedId, setSelectedId] = useState<string>(currentStateId ?? "");

  useEffect(() => {
    if (visible) {
      setSelectedId(currentStateId ?? sortedStates[0]?._id ?? "");
    }
  }, [visible, currentStateId, sortedStates]);

  const currentlyResolved: boolean = isResolvedStateId(states, currentStateId);
  const targetIsResolved: boolean = isResolvedStateId(states, selectedId);
  const isReopenAction: boolean =
    currentlyResolved && Boolean(selectedId) && !targetIsResolved;

  const selectedState: StatePickerItem | undefined = sortedStates.find(
    (s: StatePickerItem) => {
      return s._id === selectedId;
    },
  );
  const canSubmit: boolean =
    Boolean(selectedState) && selectedId !== currentStateId && !isSubmitting;

  const title: string = currentlyResolved
    ? `Reopen or change ${recordLabel} state`
    : `Change ${recordLabel} state`;

  const description: string = currentlyResolved
    ? `Select any active state to reopen this ${recordLabel}, or move it to another workflow state.`
    : `Move this ${recordLabel} to any state in your project's workflow.`;

  return (
    <CaseSheet
      visible={visible}
      title={title}
      description={description}
      icon={currentlyResolved ? "refresh-outline" : "swap-horizontal-outline"}
      iconColor={theme.colors.actionPrimary}
      dismissible={!isSubmitting}
      onClose={onClose}
      testID="state-picker-sheet"
      footer={
        <>
          <GradientButton
            testID="state-picker-cancel"
            label="Cancel"
            variant="secondary"
            disabled={isSubmitting}
            onPress={onClose}
            style={{ flex: 1, minHeight: 50 }}
          />
          <GradientButton
            testID="state-picker-confirm"
            label={isReopenAction ? "Reopen" : "Update State"}
            icon={isReopenAction ? "refresh-outline" : "checkmark-outline"}
            loading={isSubmitting}
            disabled={!canSubmit}
            onPress={() => {
              if (selectedState && canSubmit) {
                onSelectState(selectedState._id, selectedState.name);
              }
            }}
            style={{ flex: 1, minHeight: 50 }}
          />
        </>
      }
    >
      <View>
        {sortedStates.map((state: StatePickerItem) => {
          const isCurrent: boolean = state._id === currentStateId;
          const tags: CaseSheetOptionTag[] = [];
          if (isCurrent) {
            tags.push({ label: "Current", tone: "neutral" });
          }

          return (
            <CaseSheetOption
              key={state._id}
              testID={`state-option-${state._id}`}
              label={state.name}
              dotColor={getReadableIndicatorColor(
                state.color ? rgbToHex(state.color) : theme.colors.textTertiary,
                theme.colors.backgroundElevated,
                theme.dark,
              )}
              tags={tags}
              selected={selectedId === state._id}
              disabled={isSubmitting}
              onPress={() => {
                setSelectedId(state._id);
              }}
            />
          );
        })}
      </View>
    </CaseSheet>
  );
}
