import React from "react";
import { fireEvent, render, screen } from "@testing-library/react-native";
import StatePickerSheet, { type StatePickerItem } from "./StatePickerSheet";
import { makeColor } from "../__tests__/testSupport";

/*
 * The sheet lists the state a record is in and the ones it is handed to move
 * it into. Which those are is utils/offeredStates' to say.
 */

const ACKNOWLEDGED: StatePickerItem = {
  _id: "st-ack",
  name: "Acknowledged",
  color: makeColor({ r: 245, g: 158, b: 11 }),
};
const INVESTIGATING: StatePickerItem = {
  _id: "st-investigating",
  name: "Investigating",
  color: makeColor({ r: 59, g: 130, b: 246 }),
  order: 3,
};
const MONITORING: StatePickerItem = {
  _id: "st-monitoring",
  name: "Monitoring",
  color: makeColor({ r: 16, g: 185, b: 129 }),
  order: 4,
};
const RESOLVED: StatePickerItem = {
  _id: "st-resolved",
  name: "Resolved",
  color: makeColor({ r: 34, g: 197, b: 94 }),
  order: 5,
};

const onSelectState: jest.Mock = jest.fn();
const onClose: jest.Mock = jest.fn();

type SheetProps = React.ComponentProps<typeof StatePickerSheet>;

function sheet(overrides: Partial<SheetProps> = {}): React.JSX.Element {
  return (
    <StatePickerSheet
      visible={true}
      recordLabel="incident"
      states={[INVESTIGATING, MONITORING, RESOLVED]}
      currentState={ACKNOWLEDGED}
      isSubmitting={false}
      onSelectState={onSelectState}
      onClose={onClose}
      {...overrides}
    />
  );
}

type Row = ReturnType<typeof screen.getByTestId>;

function row(state: StatePickerItem): Row {
  return screen.getByTestId(`state-option-${state._id}`);
}

function confirmButton(): Row {
  return screen.getByTestId("state-picker-confirm");
}

function listedNames(): Array<string> {
  return screen.getAllByTestId(/^state-option-/).map((listed: Row): string => {
    return String(listed.props["accessibilityLabel"]);
  });
}

describe("StatePickerSheet", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("lists where the record is, then where it may go, in the project's order", async () => {
    await render(sheet({ states: [RESOLVED, INVESTIGATING, MONITORING] }));

    expect(listedNames()).toEqual([
      "Acknowledged, Current",
      "Investigating",
      "Monitoring",
      "Resolved",
    ]);
    expect(row(ACKNOWLEDGED)).toBeSelected();
    expect(screen.getByText("Change incident state")).toBeTruthy();
    expect(
      screen.getByText("Move this incident to a later state."),
    ).toBeTruthy();
  });

  test("moves the record into the state picked, once one is", async () => {
    await render(sheet());

    expect(confirmButton()).toBeDisabled();

    await fireEvent.press(row(MONITORING));

    expect(row(MONITORING)).toBeSelected();
    expect(row(ACKNOWLEDGED)).not.toBeSelected();
    expect(confirmButton()).toBeEnabled();

    await fireEvent.press(confirmButton());

    expect(onSelectState).toHaveBeenCalledTimes(1);
    expect(onSelectState).toHaveBeenCalledWith("st-monitoring", "Monitoring");
  });

  test("picking the state it is in again changes nothing", async () => {
    await render(sheet());

    await fireEvent.press(row(MONITORING));
    await fireEvent.press(row(ACKNOWLEDGED));

    expect(row(ACKNOWLEDGED)).toBeSelected();
    expect(confirmButton()).toBeDisabled();
  });

  test("every opening starts on the state the record is in", async () => {
    const { rerender } = await render(sheet());

    await fireEvent.press(row(MONITORING));
    await rerender(sheet({ visible: false }));
    await rerender(sheet());

    expect(row(ACKNOWLEDGED)).toBeSelected();
    expect(confirmButton()).toBeDisabled();
  });

  test("keeps what was picked while the list changes, as long as it is in it", async () => {
    const { rerender } = await render(sheet());

    await fireEvent.press(row(MONITORING));

    // Its labels are read: a state for others alone leaves the list.
    await rerender(sheet({ states: [MONITORING, RESOLVED] }));
    expect(row(MONITORING)).toBeSelected();
    expect(confirmButton()).toBeEnabled();

    // A teammate moved it past the state that was picked.
    await rerender(sheet({ states: [RESOLVED], currentState: MONITORING }));
    expect(row(MONITORING)).toBeSelected();
    expect(confirmButton()).toBeDisabled();
    expect(onClose).not.toHaveBeenCalled();
  });

  test("closes when the record reaches its last state under it", async () => {
    const { rerender } = await render(sheet());

    await rerender(sheet({ states: [], currentState: RESOLVED }));

    expect(onClose).toHaveBeenCalledTimes(1);
  });

  test("while the change is sent, nothing else can be picked or sent", async () => {
    const { rerender } = await render(sheet());

    await fireEvent.press(row(MONITORING));
    await rerender(sheet({ isSubmitting: true }));

    expect(row(RESOLVED)).toBeDisabled();
    expect(confirmButton()).toBeDisabled();
    expect(screen.getByTestId("state-picker-cancel")).toBeDisabled();
  });
});
