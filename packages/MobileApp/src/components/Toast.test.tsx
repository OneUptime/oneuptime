import React from "react";
import { Pressable, Text } from "react-native";
import { act, fireEvent, render, screen } from "@testing-library/react-native";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { ToastProvider, useToast, type ShowToastOptions } from "./Toast";
import { ThemeProvider } from "../theme";

function Trigger({
  options,
  label = "Show toast",
}: {
  options: string | ShowToastOptions;
  label?: string;
}): React.JSX.Element {
  const { showToast, dismissToast } = useToast();
  return (
    <>
      <Pressable
        onPress={() => {
          showToast(options);
        }}
      >
        <Text>{label}</Text>
      </Pressable>
      <Pressable onPress={dismissToast}>
        <Text>Clear toast</Text>
      </Pressable>
    </>
  );
}

describe("ToastProvider and useToast", () => {
  beforeEach(() => {
    jest.useFakeTimers();
  });

  afterEach(() => {
    jest.useRealTimers();
  });

  test("shows a non-blocking toast message and auto-dismisses it", async () => {
    await render(
      <ThemeProvider>
        <ToastProvider>
          <Trigger
            options={{
              message: "Incident acknowledged",
              tone: "success",
              durationMs: 2500,
            }}
          />
        </ToastProvider>
      </ThemeProvider>,
    );

    expect(screen.queryByTestId("app-toast")).toBeNull();

    await fireEvent.press(screen.getByText("Show toast"));
    expect(screen.getByTestId("app-toast")).toBeTruthy();
    expect(screen.getByText("Incident acknowledged")).toBeTruthy();

    await act(async () => {
      jest.advanceTimersByTime(2500);
    });
    expect(screen.queryByTestId("app-toast")).toBeNull();
  });

  test("supports dismissing early and firing an optional action", async () => {
    const onAction: jest.Mock = jest.fn();
    await render(
      <ThemeProvider>
        <ToastProvider>
          <Trigger
            options={{
              message: "Queued — will sync when online",
              tone: "warning",
              actionLabel: "View",
              onAction,
            }}
          />
        </ToastProvider>
      </ThemeProvider>,
    );

    await fireEvent.press(screen.getByText("Show toast"));
    expect(screen.getByText("Queued — will sync when online")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("app-toast-action"));
    expect(onAction).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("app-toast")).toBeNull();
  });

  test("dismiss button closes the toast immediately", async () => {
    await render(
      <ThemeProvider>
        <ToastProvider>
          <Trigger options="Note added" />
        </ToastProvider>
      </ThemeProvider>,
    );

    await fireEvent.press(screen.getByText("Show toast"));
    expect(screen.getByText("Note added")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("app-toast-dismiss"));
    expect(screen.queryByTestId("app-toast")).toBeNull();
  });

  test("useToast is a safe no-op when rendered outside ToastProvider", async () => {
    await render(<Trigger options="Standalone" />);

    await fireEvent.press(screen.getByText("Show toast"));
    await fireEvent.press(screen.getByText("Clear toast"));
    expect(screen.queryByTestId("app-toast")).toBeNull();
  });
});
