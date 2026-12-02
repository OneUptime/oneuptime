import "@testing-library/jest-dom";
import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import React from "react";
import OtpCodeInput, {
  sanitizeOtpDigits,
} from "../../../UI/Components/OtpCodeInput/OtpCodeInput";

describe("OtpCodeInput", () => {
  test("sanitizeOtpDigits strips spaces, hyphens, and letters and truncates to length", () => {
    expect(sanitizeOtpDigits("123 456", 6)).toBe("123456");
    expect(sanitizeOtpDigits("123-456", 6)).toBe("123456");
    expect(sanitizeOtpDigits("ab12-34 56cd78", 6)).toBe("123456");
  });

  test("renders accessible numeric one-time-code input with 6 visual slots and autofocuses", () => {
    render(
      <OtpCodeInput
        dataTestId="otp"
        autoFocus={true}
        ariaLabel="Authentication code"
      />,
    );

    const input: HTMLElement = screen.getByTestId("otp");
    expect(input).toHaveAttribute("autocomplete", "one-time-code");
    expect(input).toHaveAttribute("inputmode", "numeric");
    expect(input).toHaveAttribute("pattern", "[0-9]*");
    expect(input).toHaveFocus();

    const slots: HTMLElement = screen.getByTestId("otp-slots");
    expect(slots.children).toHaveLength(6);
  });

  test("strips spaces and hyphens on paste and auto-submits once on the 6th digit", () => {
    const onChange: Mock = jest.fn();
    const onComplete: Mock = jest.fn();

    render(
      <OtpCodeInput
        dataTestId="otp"
        onChange={onChange}
        onComplete={onComplete}
      />,
    );

    const input: HTMLInputElement = screen.getByTestId(
      "otp",
    ) as HTMLInputElement;

    fireEvent.paste(input, {
      clipboardData: {
        getData: () => {
          return " 123-456 ";
        },
      },
    });

    expect(input.value).toBe("123456");
    expect(onChange).toHaveBeenCalledWith("123456");
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(onComplete).toHaveBeenCalledWith("123456");

    // Re-pasting the exact same 6-digit code does not double-submit.
    fireEvent.paste(input, {
      clipboardData: {
        getData: () => {
          return "123 456";
        },
      },
    });
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  test("supports typing, backspace, arrow navigation, and clean re-completion without double submit", async () => {
    const user: ReturnType<typeof userEvent.setup> = userEvent.setup();
    const onComplete: Mock = jest.fn();
    const onEnterPress: Mock = jest.fn();

    render(
      <OtpCodeInput
        dataTestId="otp"
        autoFocus={true}
        onComplete={onComplete}
        onEnterPress={onEnterPress}
      />,
    );

    const input: HTMLInputElement = screen.getByTestId(
      "otp",
    ) as HTMLInputElement;

    await user.type(input, "12a345");
    expect(input.value).toBe("12345");
    expect(onComplete).not.toHaveBeenCalled();

    // Typing the 6th digit triggers onComplete exactly once.
    await user.type(input, "6");
    expect(input.value).toBe("123456");
    expect(onComplete).toHaveBeenCalledTimes(1);
    expect(onComplete).toHaveBeenLastCalledWith("123456");

    // Backspace deletes the last digit and re-entering triggers onComplete cleanly again.
    await user.keyboard("{ArrowLeft}{ArrowRight}{Backspace}");
    expect(input.value).toBe("12345");

    await user.type(input, "9");
    expect(input.value).toBe("123459");
    expect(onComplete).toHaveBeenCalledTimes(2);
    expect(onComplete).toHaveBeenLastCalledWith("123459");

    // Enter invokes onEnterPress for explicit retry.
    await user.keyboard("{Enter}");
    expect(onEnterPress).toHaveBeenCalledTimes(1);
  });

  test("does not invoke onComplete when disabled", () => {
    const onComplete: Mock = jest.fn();

    render(
      <OtpCodeInput dataTestId="otp" disabled={true} onComplete={onComplete} />,
    );

    const input: HTMLInputElement = screen.getByTestId(
      "otp",
    ) as HTMLInputElement;

    fireEvent.paste(input, {
      clipboardData: {
        getData: () => {
          return "654321";
        },
      },
    });

    expect(onComplete).not.toHaveBeenCalled();
  });

  test("renders field errors through FieldError with alert semantics", () => {
    render(
      <OtpCodeInput dataTestId="otp" error="Invalid authentication code." />,
    );

    const errorEl: HTMLElement = screen.getByTestId("error-message");
    expect(errorEl).toHaveAttribute("role", "alert");
    expect(errorEl).toHaveTextContent("Invalid authentication code.");
    expect(errorEl.className).toContain("text-red-700");
  });
});
