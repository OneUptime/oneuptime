import type { ReactElement } from "react";
import {
  Keyboard,
  Platform,
  StyleSheet,
  type StyleProp,
  type ViewStyle,
} from "react-native";
import { act, fireEvent, render, screen } from "@testing-library/react-native";
import { jest } from "@jest/globals";

type KeyboardListener = (event: unknown) => void;

/**
 * Draws a form, then brings the keyboard up. The form is `height` tall, the
 * keys begin `keysTop` below the window's top, and `scrollId` is the list in
 * the form's KeyboardAvoidingView. Returns how that makes room for the keys.
 */
export async function styleAboveKeyboard(
  form: ReactElement,
  scrollId: string,
  { height, keysTop }: { height: number; keysTop: number },
): Promise<ViewStyle> {
  const event: string =
    Platform.OS === "ios" ? "keyboardWillShow" : "keyboardDidShow";
  const listeners: Array<KeyboardListener> = [];
  const addListener: jest.SpiedFunction<typeof Keyboard.addListener> = jest
    .spyOn(Keyboard, "addListener")
    .mockImplementation(((name: string, listener: KeyboardListener) => {
      if (name === event) {
        listeners.push(listener);
      }
      return { remove: jest.fn() };
    }) as unknown as typeof Keyboard.addListener);
  await render(form);
  addListener.mockRestore();

  await fireEvent(screen.getByTestId(scrollId).parent!, "layout", {
    persist: jest.fn(),
    nativeEvent: { layout: { x: 0, y: 0, width: 360, height } },
  });
  await act(async () => {
    for (const listener of listeners) {
      listener({
        endCoordinates: {
          screenX: 0,
          screenY: keysTop,
          width: 360,
          height: 300,
        },
      });
    }
  });

  return StyleSheet.flatten(
    screen.getByTestId(scrollId).parent!.props.style as StyleProp<ViewStyle>,
  );
}
