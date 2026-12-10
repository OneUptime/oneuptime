import "@testing-library/jest-dom";
import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React from "react";
import FlappingSettingField, {
  FlappingSettingValue,
} from "../../../../App/FeatureSet/Dashboard/src/Components/GroupingRule/FlappingSettingField";

describe("FlappingSettingField (#13248)", () => {
  test("hides threshold, window, and cooldown inputs while toggled off", () => {
    const onChange: Mock<(value: FlappingSettingValue) => void> =
      jest.fn<(value: FlappingSettingValue) => void>();

    render(
      <FlappingSettingField
        enabled={false}
        alertCountThreshold={3}
        windowMinutes={15}
        cooldownMinutes={15}
        onChange={onChange}
        dataTestId="flapping-setting"
      />,
    );

    expect(screen.getByTestId("flapping-setting")).toBeInTheDocument();
    expect(screen.queryByTestId("flapping-setting-trigger-row")).toBeNull();
    expect(screen.queryByTestId("flapping-setting-cooldown-row")).toBeNull();

    // Toggling on emits defaults cleanly
    fireEvent.click(screen.getByRole("switch"));
    expect(onChange).toHaveBeenCalledWith({
      enabled: true,
      alertCountThreshold: 3,
      windowMinutes: 15,
      cooldownMinutes: 15,
    });

    cleanup();
  });

  test("renders inline count, window, and cooldown inputs while toggled on and reports edits", () => {
    const onChange: Mock<(value: FlappingSettingValue) => void> =
      jest.fn<(value: FlappingSettingValue) => void>();

    render(
      <FlappingSettingField
        enabled={true}
        alertCountThreshold={3}
        windowMinutes={15}
        cooldownMinutes={20}
        onChange={onChange}
        dataTestId="flapping-setting"
      />,
    );

    expect(
      screen.getByTestId("flapping-setting-trigger-row"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("flapping-setting-cooldown-row"),
    ).toBeInTheDocument();

    const countInput: HTMLElement = screen.getByLabelText(
      "Flapping Alert Threshold",
    );
    const windowInput: HTMLElement = screen.getByLabelText(
      "Flapping Window (minutes)",
    );
    const cooldownInput: HTMLElement = screen.getByLabelText(
      "Flapping Cooldown (minutes)",
    );

    expect(countInput).toHaveValue(3);
    expect(windowInput).toHaveValue(15);
    expect(cooldownInput).toHaveValue(20);

    fireEvent.change(countInput, { target: { value: "5" } });
    expect(onChange).toHaveBeenLastCalledWith({
      enabled: true,
      alertCountThreshold: 5,
      windowMinutes: 15,
      cooldownMinutes: 20,
    });

    fireEvent.change(windowInput, { target: { value: "25" } });
    expect(onChange).toHaveBeenLastCalledWith({
      enabled: true,
      alertCountThreshold: 3,
      windowMinutes: 25,
      cooldownMinutes: 20,
    });

    fireEvent.change(cooldownInput, { target: { value: "30" } });
    expect(onChange).toHaveBeenLastCalledWith({
      enabled: true,
      alertCountThreshold: 3,
      windowMinutes: 15,
      cooldownMinutes: 30,
    });

    cleanup();
  });

  test("displays validation error message when enabled and error is passed", () => {
    render(
      <FlappingSettingField
        enabled={true}
        alertCountThreshold={1}
        windowMinutes={15}
        cooldownMinutes={15}
        error="Enter a whole number between 2 and 100."
        onChange={jest.fn()}
        dataTestId="flapping-setting"
      />,
    );

    expect(screen.getByTestId("flapping-setting-error")).toHaveTextContent(
      "Enter a whole number between 2 and 100.",
    );

    cleanup();
  });
});
