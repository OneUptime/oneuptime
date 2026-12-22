import React from "react";
import { Pressable, Text, View } from "react-native";
import { act, fireEvent, render, screen } from "@testing-library/react-native";
import { describe, expect, jest, test } from "@jest/globals";
import {
  usePasskeyAuthSession,
  type PasskeyRunContext,
  type PasskeySessionProgress,
} from "./usePasskeyAuthSession";

function Harness({
  onRun,
  blocked = false,
}: {
  onRun: (ctx: {
    signal: AbortSignal;
    onProgress: (p: PasskeySessionProgress) => void;
    isActive: () => boolean;
  }) => Promise<void>;
  blocked?: boolean;
}): React.JSX.Element {
  const session: ReturnType<
    typeof usePasskeyAuthSession<PasskeySessionProgress>
  > = usePasskeyAuthSession<PasskeySessionProgress>({
    canceledNotice: "Passkey canceled.",
  });

  return (
    <View>
      <Text testID="progress">{session.progress ?? "idle"}</Text>
      <Text testID="notice">{session.notice ?? ""}</Text>
      <Text testID="error">{session.error ?? ""}</Text>
      <Pressable
        testID="start"
        onPress={() => {
          void session.start(onRun, { blocked });
        }}
      />
      <Pressable testID="cancel" onPress={session.cancel} />
    </View>
  );
}

describe("usePasskeyAuthSession", () => {
  test("tracks progress transitions and prevents cancelling once verifying", async () => {
    let pushProgress: ((p: PasskeySessionProgress) => void) | null = null;
    let finishRun: (() => void) | null = null;
    const captured: { signal: AbortSignal | null } = { signal: null };

    await render(
      <Harness
        onRun={({
          signal,
          onProgress,
        }: PasskeyRunContext<PasskeySessionProgress>) => {
          captured.signal = signal;
          pushProgress = onProgress;
          return new Promise<void>((resolve: () => void) => {
            finishRun = resolve;
          });
        }}
      />,
    );

    await fireEvent.press(screen.getByTestId("start"));
    expect(screen.getByTestId("progress").props.children).toBe("preparing");

    await act(async () => {
      pushProgress?.("browser");
    });
    expect(screen.getByTestId("progress").props.children).toBe("browser");

    await act(async () => {
      pushProgress?.("verifying");
    });
    expect(screen.getByTestId("progress").props.children).toBe("verifying");

    // Cancel during verifying is ignored.
    await fireEvent.press(screen.getByTestId("cancel"));
    expect(captured.signal?.aborted).toBe(false);
    expect(screen.getByTestId("progress").props.children).toBe("verifying");

    await act(async () => {
      finishRun?.();
    });
    expect(screen.getByTestId("progress").props.children).toBe("idle");
  });

  test("aborts the attempt and shows canceled notice when cancelled before verifying", async () => {
    const captured: { signal: AbortSignal | null } = { signal: null };

    await render(
      <Harness
        onRun={({ signal }: PasskeyRunContext<PasskeySessionProgress>) => {
          captured.signal = signal;
          return new Promise<void>(() => {
            // stays pending until aborted
          });
        }}
      />,
    );

    await fireEvent.press(screen.getByTestId("start"));
    await fireEvent.press(screen.getByTestId("cancel"));

    expect(captured.signal?.aborted).toBe(true);
    expect(screen.getByTestId("progress").props.children).toBe("idle");
    expect(screen.getByTestId("notice").props.children).toBe(
      "Passkey canceled.",
    );
  });

  test("aborts in-flight attempt on unmount and ignores blocked starts", async () => {
    const onRun: jest.Mock = jest.fn();

    const blockedView: Awaited<ReturnType<typeof render>> = await render(
      <Harness onRun={onRun as never} blocked />,
    );
    await fireEvent.press(screen.getByTestId("start"));
    expect(onRun).not.toHaveBeenCalled();
    await blockedView.unmount();

    const captured: { signal: AbortSignal | null } = { signal: null };
    const activeView: Awaited<ReturnType<typeof render>> = await render(
      <Harness
        onRun={({ signal }: PasskeyRunContext<PasskeySessionProgress>) => {
          captured.signal = signal;
          return new Promise<void>(() => {
            // stays pending
          });
        }}
      />,
    );
    await fireEvent.press(screen.getByTestId("start"));
    expect(captured.signal?.aborted).toBe(false);
    await activeView.unmount();
    expect(captured.signal?.aborted).toBe(true);
  });
});
