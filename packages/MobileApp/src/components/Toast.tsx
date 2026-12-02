import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Animated, Pressable, View } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import {
  SafeAreaInsetsContext,
  type EdgeInsets,
} from "react-native-safe-area-context";
import { useTheme } from "../theme";
import { elevation, radius, spacing } from "../theme/tokens";
import { useReduceMotion } from "../hooks/useReduceMotion";
import AppText from "./AppText";

export type ToastTone = "success" | "info" | "warning" | "error";

export interface ShowToastOptions {
  message: string;
  tone?: ToastTone;
  durationMs?: number;
  actionLabel?: string;
  onAction?: () => void;
}

export interface ToastContextValue {
  showToast: (options: string | ShowToastOptions) => void;
  dismissToast: () => void;
}

interface ActiveToast {
  id: number;
  message: string;
  tone: ToastTone;
  durationMs: number;
  actionLabel?: string;
  onAction?: () => void;
}

const DEFAULT_DURATION_MS: number = 3200;
const BOTTOM_TAB_CLEARANCE: number = 84;
const MAX_TOAST_WIDTH: number = 460;

const NOOP_TOAST_CONTEXT: ToastContextValue = {
  showToast: (): void => {
    return undefined;
  },
  dismissToast: (): void => {
    return undefined;
  },
};

const ToastContext: React.Context<ToastContextValue> =
  createContext<ToastContextValue>(NOOP_TOAST_CONTEXT);

export function useToast(): ToastContextValue {
  return useContext(ToastContext);
}

function getToneVisuals(
  tone: ToastTone,
  colors: ReturnType<typeof useTheme>["theme"]["colors"],
): { color: string; icon: keyof typeof Ionicons.glyphMap } {
  switch (tone) {
    case "success":
      return { color: colors.statusSuccess, icon: "checkmark-circle" };
    case "warning":
      return { color: colors.statusWarning, icon: "warning" };
    case "error":
      return { color: colors.statusError, icon: "alert-circle" };
    case "info":
    default:
      return { color: colors.statusInfo, icon: "information-circle" };
  }
}

export function ToastProvider({
  children,
}: {
  children: React.ReactNode;
}): React.JSX.Element {
  const [toast, setToast] = useState<ActiveToast | null>(null);
  const nextIdRef: React.MutableRefObject<number> = useRef(0);
  const timerRef: React.MutableRefObject<ReturnType<typeof setTimeout> | null> =
    useRef(null);

  const clearTimer: () => void = useCallback((): void => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const dismissToast: () => void = useCallback((): void => {
    clearTimer();
    setToast(null);
  }, [clearTimer]);

  const showToast: (options: string | ShowToastOptions) => void = useCallback(
    (options: string | ShowToastOptions): void => {
      const normalized: ShowToastOptions =
        typeof options === "string" ? { message: options } : options;
      const trimmed: string = normalized.message.trim();
      if (!trimmed) {
        return;
      }

      clearTimer();
      nextIdRef.current += 1;
      const id: number = nextIdRef.current;
      const durationMs: number = normalized.durationMs ?? DEFAULT_DURATION_MS;

      setToast({
        id,
        message: trimmed,
        tone: normalized.tone ?? "info",
        durationMs,
        actionLabel: normalized.actionLabel,
        onAction: normalized.onAction,
      });

      if (durationMs > 0) {
        timerRef.current = setTimeout((): void => {
          timerRef.current = null;
          setToast((current: ActiveToast | null): ActiveToast | null => {
            return current?.id === id ? null : current;
          });
        }, durationMs);
      }
    },
    [clearTimer],
  );

  useEffect((): (() => void) => {
    return (): void => {
      clearTimer();
    };
  }, [clearTimer]);

  const contextValue: ToastContextValue = useMemo((): ToastContextValue => {
    return { showToast, dismissToast };
  }, [showToast, dismissToast]);

  return (
    <ToastContext.Provider value={contextValue}>
      {children}
      <ToastViewport toast={toast} onDismiss={dismissToast} />
    </ToastContext.Provider>
  );
}

function ToastViewport({
  toast,
  onDismiss,
}: {
  toast: ActiveToast | null;
  onDismiss: () => void;
}): React.JSX.Element | null {
  const { theme } = useTheme();
  const reduceMotion: boolean = Boolean(useReduceMotion());
  const insets: EdgeInsets | null = useContext(SafeAreaInsetsContext);
  const progress: Animated.Value = useRef(new Animated.Value(0)).current;

  useEffect((): void => {
    if (!toast) {
      progress.setValue(0);
      return;
    }
    if (reduceMotion) {
      progress.setValue(1);
      return;
    }
    progress.setValue(0);
    Animated.spring(progress, {
      toValue: 1,
      useNativeDriver: true,
      tension: 95,
      friction: 13,
    }).start();
  }, [toast, reduceMotion, progress]);

  if (!toast) {
    return null;
  }

  const visuals: { color: string; icon: keyof typeof Ionicons.glyphMap } =
    getToneVisuals(toast.tone, theme.colors);
  const bottomOffset: number = (insets?.bottom ?? 0) + BOTTOM_TAB_CLEARANCE;
  const translateY: Animated.AnimatedInterpolation<number> =
    progress.interpolate({
      inputRange: [0, 1],
      outputRange: [18, 0],
    });

  return (
    <View
      pointerEvents="box-none"
      style={{
        position: "absolute",
        left: spacing.lg,
        right: spacing.lg,
        bottom: bottomOffset,
        alignItems: "center",
        zIndex: 90,
      }}
    >
      <Animated.View
        testID="app-toast"
        accessibilityRole="alert"
        accessibilityLiveRegion="polite"
        style={{
          width: "100%",
          maxWidth: MAX_TOAST_WIDTH,
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.sm + 2,
          paddingVertical: spacing.md,
          paddingLeft: spacing.md,
          paddingRight: spacing.sm,
          borderRadius: radius.md,
          borderWidth: 1,
          borderColor: theme.colors.borderDefault,
          borderLeftWidth: 4,
          borderLeftColor: visuals.color,
          backgroundColor: theme.colors.backgroundElevated,
          opacity: progress,
          transform: [{ translateY }],
          ...elevation("raised", theme.dark),
        }}
      >
        <Ionicons name={visuals.icon} size={20} color={visuals.color} />
        <AppText
          variant="subhead"
          weight="600"
          style={{ flex: 1, flexShrink: 1 }}
          numberOfLines={3}
        >
          {toast.message}
        </AppText>
        {toast.actionLabel && toast.onAction ? (
          <Pressable
            testID="app-toast-action"
            accessibilityRole="button"
            accessibilityLabel={toast.actionLabel}
            onPress={() => {
              const handler: (() => void) | undefined = toast.onAction;
              onDismiss();
              handler?.();
            }}
            style={({ pressed }: { pressed: boolean }) => {
              return {
                minHeight: 36,
                justifyContent: "center",
                paddingHorizontal: spacing.sm,
                borderRadius: radius.sm,
                opacity: pressed ? 0.6 : 1,
              };
            }}
          >
            <AppText variant="subhead" weight="700" tone="accent">
              {toast.actionLabel}
            </AppText>
          </Pressable>
        ) : null}
        <Pressable
          testID="app-toast-dismiss"
          accessibilityRole="button"
          accessibilityLabel="Dismiss notification"
          onPress={onDismiss}
          hitSlop={8}
          style={({ pressed }: { pressed: boolean }) => {
            return {
              width: 32,
              height: 32,
              alignItems: "center",
              justifyContent: "center",
              borderRadius: radius.pill,
              opacity: pressed ? 0.5 : 1,
            };
          }}
        >
          <Ionicons name="close" size={16} color={theme.colors.textSecondary} />
        </Pressable>
      </Animated.View>
    </View>
  );
}
