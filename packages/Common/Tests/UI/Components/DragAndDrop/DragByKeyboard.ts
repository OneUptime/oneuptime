import { act, fireEvent } from "@testing-library/react";

/*
 * Moves a row of a list by its grip as a person does from the keyboard:
 * Space lifts it, the arrows move it, Space drops it. It goes through the
 * real react-beautiful-dnd, so load that first (loadDragAndDrop).
 */

interface Key {
  key: string;
  // What react-beautiful-dnd reads.
  keyCode: number;
}

const SPACE: Key = { key: " ", keyCode: 32 };
const ARROW_UP: Key = { key: "ArrowUp", keyCode: 38 };
const ARROW_DOWN: Key = { key: "ArrowDown", keyCode: 40 };

// Long enough for a frame, which a lift and each step take.
const FRAME_IN_MS: number = 30;
// Longer than a drop's animation.
const DROP_IN_MS: number = 400;

async function wait(milliseconds: number): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, milliseconds);
    });
  });
}

async function press(grip: HTMLElement, key: Key): Promise<void> {
  await act(async () => {
    fireEvent.keyDown(grip, key);
  });
  await wait(FRAME_IN_MS);
}

// `places` is how many places down the row goes; up is a negative number.
export async function dragRowByKeyboard(
  grip: HTMLElement,
  places: number,
): Promise<void> {
  grip.focus();
  await press(grip, SPACE);

  for (let step: number = 0; step < Math.abs(places); step++) {
    await press(grip, places < 0 ? ARROW_UP : ARROW_DOWN);
  }

  await press(grip, SPACE);
  await wait(DROP_IN_MS);
}
