import { Platform } from "react-native";

const IOS_MODAL_DISMISS_MS: number = 320;

/**
 * Coordinates swapping from one React Native `<Modal>` to another.
 *
 * On iOS, UIKit rejects presenting a second modal while the first modal's
 * dismiss transition is still running, silently dropping the incoming sheet.
 * Deferring presentation slightly on real iOS devices lets UIKit finish
 * dismissing cleanly while keeping Android, Web, and Jest immediate.
 */
export function scheduleModalSwap(
  callback: () => void,
): ReturnType<typeof setTimeout> | null {
  if (
    Platform.OS === "ios" &&
    !(typeof process !== "undefined" && Boolean(process.env?.JEST_WORKER_ID))
  ) {
    return setTimeout(callback, IOS_MODAL_DISMISS_MS);
  }
  callback();
  return null;
}
