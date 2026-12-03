import React, { useEffect, useState } from "react";
import { TextInput } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { countTypingAsActivity } from "../auth/userActivity";
import CaseSheet from "./security/CaseSheet";
import GradientButton from "./GradientButton";

interface MarkdownEditorSheetProps {
  visible: boolean;
  title: string;
  description: string;
  placeholder: string;
  icon: keyof typeof Ionicons.glyphMap;
  initialValue: string;
  saving: boolean;
  onSave: (value: string) => Promise<void> | void;
  onClose: () => void;
  testID: string;
}

/**
 * Reusable markdown editor bottom sheet for editing Root Cause or Remediation
 * Notes. Preserves unsaved edits if the save request fails.
 */
export default function MarkdownEditorSheet({
  visible,
  title,
  description,
  placeholder,
  icon,
  initialValue,
  saving,
  onSave,
  onClose,
  testID,
}: MarkdownEditorSheetProps): React.JSX.Element {
  const { theme } = useTheme();
  const [draft, setDraft] = useState<string>(initialValue);
  const [focused, setFocused] = useState<boolean>(false);

  useEffect((): void => {
    if (visible) {
      setDraft(initialValue);
    }
  }, [visible, initialValue]);

  const hasChanged: boolean = draft.trim() !== initialValue.trim();

  return (
    <CaseSheet
      visible={visible}
      title={title}
      description={description}
      icon={icon}
      dismissible={!saving && !hasChanged}
      onClose={onClose}
      testID={testID}
      footer={
        <>
          <GradientButton
            testID={`${testID}-cancel`}
            label="Cancel"
            variant="secondary"
            disabled={saving}
            onPress={onClose}
            style={{ flex: 1, minHeight: 50 }}
          />
          <GradientButton
            testID={`${testID}-save`}
            label="Save"
            icon="checkmark-outline"
            loading={saving}
            disabled={saving || !hasChanged}
            onPress={(): void => {
              void onSave(draft.trim());
            }}
            style={{ flex: 1, minHeight: 50 }}
          />
        </>
      }
    >
      <TextInput
        testID={`${testID}-input`}
        accessibilityLabel={title}
        value={draft}
        onChangeText={countTypingAsActivity(setDraft)}
        placeholder={placeholder}
        placeholderTextColor={theme.colors.textTertiary}
        selectionColor={theme.colors.actionPrimary}
        cursorColor={theme.colors.actionPrimary}
        keyboardAppearance={theme.dark ? "dark" : "light"}
        onFocus={(): void => {
          setFocused(true);
        }}
        onBlur={(): void => {
          setFocused(false);
        }}
        multiline
        scrollEnabled
        textAlignVertical="top"
        editable={!saving}
        style={{
          fontSize: typography.body.fontSize,
          minHeight: 148,
          maxHeight: 280,
          borderRadius: radius.md,
          paddingHorizontal: spacing.lg - (focused ? 1 : 0),
          paddingVertical: spacing.md - (focused ? 1 : 0),
          backgroundColor: theme.colors.backgroundPrimary,
          borderWidth: focused ? 2 : 1,
          borderColor: focused
            ? theme.colors.actionPrimary
            : theme.colors.borderDefault,
          color: theme.colors.textPrimary,
          opacity: saving ? 0.6 : 1,
        }}
      />
    </CaseSheet>
  );
}
