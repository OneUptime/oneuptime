import { afterEach, describe, expect, test } from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import {
  SecuritySetupTestButton,
  SecuritySetupTestState,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityOverview/SecuritySetupTest";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * SecuritySetupTestButton wraps Button for "Send a test attack" (#11694).
 * ButtonStyleType.PRIMARY is enum value 0 (falsy in JavaScript), so a
 * `props.buttonStyle || ...` fallback silently downgraded PRIMARY buttons to
 * NORMAL white buttons in SecurityGettingStarted.
 */

function makeTestState(
  overrides?: Partial<SecuritySetupTestState>,
): SecuritySetupTestState {
  return {
    gate: { isAllowed: true },
    isTesting: false,
    result: null,
    error: "",
    run: async (): Promise<void> => {
      return;
    },
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
});

describe("SecuritySetupTestButton", () => {
  test("preserves ButtonStyleType.PRIMARY (enum value 0) instead of falling back to NORMAL", () => {
    render(
      <SecuritySetupTestButton
        test={makeTestState()}
        buttonStyle={ButtonStyleType.PRIMARY}
      />,
    );

    const button: HTMLElement = screen.getByTestId("security-run-setup-test");

    expect(button).toHaveTextContent("Send a test attack");
    expect(button.className).toContain("bg-indigo-600");
    expect(button.className).not.toContain("bg-white");
  });

  test("defaults to ButtonStyleType.NORMAL when buttonStyle is omitted", () => {
    render(<SecuritySetupTestButton test={makeTestState()} />);

    const button: HTMLElement = screen.getByTestId("security-run-setup-test");

    expect(button.className).toContain("bg-white");
    expect(button.className).not.toContain("bg-indigo-600");
  });

  test("preserves other explicit button styles such as OUTLINE", () => {
    render(
      <SecuritySetupTestButton
        test={makeTestState()}
        buttonStyle={ButtonStyleType.OUTLINE}
      />,
    );

    const button: HTMLElement = screen.getByTestId("security-run-setup-test");

    expect(button.className).not.toContain("bg-indigo-600");
  });

  test("runs the test when clicked and disables when not permitted", () => {
    const runMock: MockFunction = getJestMockFunction();

    render(
      <SecuritySetupTestButton
        test={makeTestState({
          run: async (): Promise<void> => {
            runMock();
          },
        })}
        buttonStyle={ButtonStyleType.PRIMARY}
      />,
    );

    fireEvent.click(screen.getByTestId("security-run-setup-test"));
    expect(runMock).toHaveBeenCalledTimes(1);

    cleanup();

    render(
      <SecuritySetupTestButton
        test={makeTestState({
          gate: {
            isAllowed: false,
            disabledReason: "Needs permission to create detection rules.",
          },
        })}
        buttonStyle={ButtonStyleType.PRIMARY}
      />,
    );

    expect(screen.getByTestId("security-run-setup-test")).toBeDisabled();
  });
});
