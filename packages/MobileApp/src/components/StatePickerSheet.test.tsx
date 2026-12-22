import React from "react";
import { fireEvent, render, screen } from "@testing-library/react-native";
import StatePickerSheet, { type StatePickerItem } from "./StatePickerSheet";
import { makeColor } from "../__tests__/testSupport";

const STATES: StatePickerItem[] = [
  {
    _id: "st-created",
    name: "Created",
    color: makeColor({ r: 239, g: 68, b: 68 }),
    order: 1,
    isCreatedState: true,
  },
  {
    _id: "st-ack",
    name: "Acknowledged",
    color: makeColor({ r: 245, g: 158, b: 11 }),
    order: 2,
    isAcknowledgedState: true,
  },
  {
    _id: "st-investigating",
    name: "Investigating",
    color: makeColor({ r: 59, g: 130, b: 246 }),
    order: 3,
  },
  {
    _id: "st-monitoring",
    name: "Monitoring",
    color: makeColor({ r: 16, g: 185, b: 129 }),
    order: 4,
  },
  {
    _id: "st-resolved",
    name: "Resolved",
    color: makeColor({ r: 34, g: 197, b: 94 }),
    order: 5,
    isResolvedState: true,
  },
];

describe("StatePickerSheet", () => {
  test("allows transitioning to any intermediate project state", async () => {
    const onSelectState: jest.Mock = jest.fn();

    await render(
      <StatePickerSheet
        visible={true}
        recordLabel="incident"
        states={STATES}
        currentStateId="st-ack"
        isSubmitting={false}
        onSelectState={onSelectState}
        onClose={jest.fn()}
      />,
    );

    expect(screen.getByTestId("state-picker-confirm")).toBeDisabled();
    expect(screen.getByText("Investigating")).toBeTruthy();
    expect(screen.getByText("Monitoring")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("state-option-st-investigating"));
    expect(screen.getByTestId("state-picker-confirm")).toBeEnabled();

    await fireEvent.press(screen.getByTestId("state-picker-confirm"));
    expect(onSelectState).toHaveBeenCalledWith(
      "st-investigating",
      "Investigating",
    );
  });

  test("offers Reopen when moving a resolved incident back to an active state", async () => {
    const onSelectState: jest.Mock = jest.fn();

    await render(
      <StatePickerSheet
        visible={true}
        recordLabel="incident"
        states={STATES}
        currentStateId="st-resolved"
        isSubmitting={false}
        onSelectState={onSelectState}
        onClose={jest.fn()}
      />,
    );

    await fireEvent.press(screen.getByTestId("state-option-st-investigating"));
    expect(screen.getByText("Reopen")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("state-picker-confirm"));
    expect(onSelectState).toHaveBeenCalledWith(
      "st-investigating",
      "Investigating",
    );
  });
});
