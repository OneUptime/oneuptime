import { afterEach, describe, expect, test } from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * SendTestPageButton wraps Button and SendTestPageModal. ButtonStyleType.PRIMARY
 * is enum value 0 (falsy in JavaScript), so a `props.buttonStyle || ...`
 * fallback silently downgraded PRIMARY buttons to NORMAL white buttons in
 * WebsiteDownGuidedSetup step 3 and OnCallGuidedSetup step 4.
 */

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/SendTestPageModal",
  () => {
    return {
      __esModule: true,
      default: (props: {
        target: { kind: string };
        onClose: () => void;
        onSent?: (id: string) => void;
      }): React.ReactElement => {
        return (
          <div
            data-testid="send-test-page-modal"
            data-target={props.target.kind}
          >
            <button
              type="button"
              data-testid="mock-send"
              onClick={() => {
                props.onSent?.("exec-123");
              }}
            >
              send
            </button>
            <button
              type="button"
              data-testid="mock-close"
              onClick={props.onClose}
            >
              close
            </button>
          </div>
        );
      },
    };
  },
);

import SendTestPageButton from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/SendTestPageButton";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";

afterEach(() => {
  cleanup();
});

describe("SendTestPageButton", () => {
  test("preserves ButtonStyleType.PRIMARY (enum value 0) instead of falling back to NORMAL", () => {
    render(
      <SendTestPageButton
        target={{ kind: "self" }}
        buttonStyle={ButtonStyleType.PRIMARY}
      />,
    );

    const button: HTMLElement = screen.getByTestId("send-test-page");

    expect(button).toHaveTextContent("Send me a test page");
    expect(button.className).toContain("bg-indigo-600");
    expect(button.className).not.toContain("bg-white");
  });

  test("defaults to ButtonStyleType.NORMAL when buttonStyle is omitted", () => {
    render(<SendTestPageButton target={{ kind: "self" }} />);

    const button: HTMLElement = screen.getByTestId("send-test-page");

    expect(button.className).toContain("bg-white");
    expect(button.className).not.toContain("bg-indigo-600");
  });

  test("opens the modal and forwards onSent and onClose callbacks", () => {
    const onSent: MockFunction = getJestMockFunction();
    const onClose: MockFunction = getJestMockFunction();

    render(
      <SendTestPageButton
        target={{ kind: "policy", policyId: "pol-1", policyName: "Primary" }}
        buttonStyle={ButtonStyleType.PRIMARY}
        onSent={(id: string) => {
          onSent(id);
        }}
        onClose={() => {
          onClose();
        }}
      />,
    );

    expect(screen.queryByTestId("send-test-page-modal")).toBeNull();

    fireEvent.click(screen.getByTestId("send-test-page"));

    expect(screen.getByTestId("send-test-page-modal")).toHaveAttribute(
      "data-target",
      "policy",
    );

    fireEvent.click(screen.getByTestId("mock-send"));
    expect(onSent).toHaveBeenCalledWith("exec-123");

    fireEvent.click(screen.getByTestId("mock-close"));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("send-test-page-modal")).toBeNull();
  });
});
