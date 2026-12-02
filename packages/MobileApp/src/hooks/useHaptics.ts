import * as Haptics from "expo-haptics";

interface HapticsResult {
  successFeedback: () => Promise<void>;
  errorFeedback: () => Promise<void>;
  lightImpact: () => Promise<void>;
  mediumImpact: () => Promise<void>;
  selectionFeedback: () => Promise<void>;
}

async function playFeedback(feedback: () => Promise<void>): Promise<void> {
  try {
    await feedback();
  } catch {
    /*
     * Optional device feedback must never change the result of an API request
     * or prevent navigation on devices where haptics are unavailable.
     */
  }
}

const HAPTICS_RESULT: HapticsResult = Object.freeze({
  successFeedback: async (): Promise<void> => {
    await playFeedback(() => {
      return Haptics.notificationAsync(
        Haptics.NotificationFeedbackType.Success,
      );
    });
  },
  errorFeedback: async (): Promise<void> => {
    await playFeedback(() => {
      return Haptics.notificationAsync(Haptics.NotificationFeedbackType.Error);
    });
  },
  lightImpact: async (): Promise<void> => {
    await playFeedback(() => {
      return Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
    });
  },
  mediumImpact: async (): Promise<void> => {
    await playFeedback(() => {
      return Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Medium);
    });
  },
  selectionFeedback: async (): Promise<void> => {
    await playFeedback(() => {
      return Haptics.selectionAsync();
    });
  },
});

export function useHaptics(): HapticsResult {
  return HAPTICS_RESULT;
}
