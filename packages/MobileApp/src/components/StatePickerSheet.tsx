import React, { useEffect, useMemo, useState } from "react";
import { View } from "react-native";
import { useTheme } from "../theme";
import { getReadableIndicatorColor, rgbToHex } from "../utils/color";
import CaseSheet, { CaseSheetOption } from "./security/CaseSheet";
import GradientButton from "./GradientButton";
import type { ColorField } from "../api/types";

export interface StatePickerItem {
  _id: string;
  name: string;
  color: ColorField | string | null;
  order?: number;
}

interface StatePickerSheetProps {
  visible: boolean;
  recordLabel: string;
  // The states the record may be moved into (utils/offeredStates).
  states: StatePickerItem[];
  // The one it is in, listed first to show where it moves from.
  currentState?: StatePickerItem;
  isSubmitting: boolean;
  onSelectState: (stateId: string, stateName: string) => void;
  onClose: () => void;
}

export default function StatePickerSheet({
  visible,
  recordLabel,
  states,
  currentState,
  isSubmitting,
  onSelectState,
  onClose,
}: StatePickerSheetProps): React.JSX.Element {
  const { theme } = useTheme();
  const rows: StatePickerItem[] = useMemo(() => {
    const sortedStates: StatePickerItem[] = [...states].sort(
      (a: StatePickerItem, b: StatePickerItem) => {
        return (a.order ?? 0) - (b.order ?? 0);
      },
    );
    return currentState ? [currentState, ...sortedStates] : sortedStates;
  }, [states, currentState]);

  const [pickedId, setPickedId] = useState<string | null>(null);

  // Every opening starts on the state the record is in.
  useEffect(() => {
    if (visible) {
      setPickedId(null);
    }
  }, [visible]);

  /*
   * A teammate moved the record into its last state while the sheet was
   * open: there is nothing left to pick, so it closes.
   */
  const hasNothingToPick: boolean = states.length === 0;
  useEffect(() => {
    if (visible && hasNothingToPick) {
      onClose();
    }
  }, [visible, hasNothingToPick, onClose]);

  const pickedState: StatePickerItem | undefined = states.find(
    (state: StatePickerItem) => {
      return state._id === pickedId;
    },
  );
  const selectedId: string | undefined = (pickedState ?? currentState)?._id;

  return (
    <CaseSheet
      visible={visible}
      title={`Change ${recordLabel} state`}
      description={`Move this ${recordLabel} to a later state.`}
      icon="swap-horizontal-outline"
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
            label="Update State"
            icon="checkmark-outline"
            loading={isSubmitting}
            disabled={!pickedState || isSubmitting}
            onPress={() => {
              if (pickedState && !isSubmitting) {
                onSelectState(pickedState._id, pickedState.name);
              }
            }}
            style={{ flex: 1, minHeight: 50 }}
          />
        </>
      }
    >
      <View>
        {rows.map((state: StatePickerItem) => {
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
              tags={
                state === currentState
                  ? [{ label: "Current", tone: "neutral" }]
                  : []
              }
              selected={state._id === selectedId}
              disabled={isSubmitting}
              onPress={() => {
                setPickedId(state._id);
              }}
            />
          );
        })}
      </View>
    </CaseSheet>
  );
}
