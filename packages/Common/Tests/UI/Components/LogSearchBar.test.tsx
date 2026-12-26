import LogSearchBar from "../../../UI/Components/LogsViewer/components/LogSearchBar";
import {
  MAX_VISIBLE_SUGGESTIONS,
  SEARCH_SUGGESTIONS_TEST_ID,
} from "../../../UI/Components/TelemetryViewer/components/TelemetrySearchSuggestions";
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

function suggestionButtons(): Array<HTMLElement> {
  return within(screen.getByTestId(SEARCH_SUGGESTIONS_TEST_ID)).getAllByRole(
    "button",
  );
}

describe("LogSearchBar", () => {
  afterEach(() => {
    cleanup();
  });

  test("ranks suggestions by prefix > token-boundary > substring and wraps matches in <mark>", () => {
    const onChange: (value: string) => void = jest.fn();

    const { rerender } = render(
      <LogSearchBar
        value="@status"
        onChange={onChange}
        onSubmit={jest.fn()}
        attributeSuggestions={[
          "custom_mystatus_label",
          "http.status_code",
          "status_code",
        ]}
      />,
    );

    const input: HTMLElement = screen.getByRole("textbox");
    fireEvent.focus(input);

    const options: Array<string> = suggestionButtons().map(
      (el: HTMLElement): string => {
        return el.textContent || "";
      },
    );
    expect(options[0]).toContain("status_code");
    expect(options[1]).toContain("http.status_code");
    expect(options[2]).toContain("custom_mystatus_label");
    expect(document.querySelectorAll("mark").length).toBeGreaterThanOrEqual(3);

    rerender(
      <LogSearchBar
        value="@pod"
        onChange={onChange}
        onSubmit={jest.fn()}
        attributeSuggestions={["k8s.pod.name", "http.method"]}
      />,
    );
    expect(suggestionButtons()).toHaveLength(1);
    expect(suggestionButtons()[0]!.textContent).toContain("k8s.pod.name");

    rerender(
      <LogSearchBar
        value="service:pay"
        onChange={onChange}
        onSubmit={jest.fn()}
        valueSuggestions={{
          primaryEntityId: [
            "billing-worker",
            "acme-payments-api",
            "payments-core",
          ],
        }}
      />,
    );
    const serviceOptions: Array<string> = suggestionButtons().map(
      (el: HTMLElement): string => {
        return el.textContent || "";
      },
    );
    expect(serviceOptions).toHaveLength(2);
    expect(serviceOptions[0]).toContain("payments-core");
    expect(serviceOptions[1]).toContain("acme-payments-api");
  });

  test("preserves negation on attribute pick and routes negated value pick to onFieldValueExclude", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    const onSubmit: Mock<() => void> = jest.fn();
    const onFieldValueSelect: Mock<(fieldKey: string, value: string) => void> =
      jest.fn();
    const onFieldValueExclude: Mock<(fieldKey: string, value: string) => void> =
      jest.fn();

    const { rerender } = render(
      <LogSearchBar
        value="-@http"
        onChange={onChange}
        onSubmit={onSubmit}
        attributeSuggestions={["http.status_code"]}
        onFieldValueSelect={onFieldValueSelect}
        onFieldValueExclude={onFieldValueExclude}
      />,
    );

    const input: HTMLElement = screen.getByRole("textbox");
    fireEvent.focus(input);
    fireEvent.mouseDown(suggestionButtons()[0]!);
    expect(onChange).toHaveBeenCalledWith("-@http.status_code:");

    // Selecting a value for `-severity:` routes to exclude and never flips to include
    onChange.mockClear();
    rerender(
      <LogSearchBar
        value="-severity:err"
        onChange={onChange}
        onSubmit={onSubmit}
        valueSuggestions={{ severityText: ["Error", "Warning"] }}
        onFieldValueSelect={onFieldValueSelect}
        onFieldValueExclude={onFieldValueExclude}
      />,
    );
    fireEvent.focus(input);

    fireEvent.mouseDown(suggestionButtons()[0]!);
    expect(onFieldValueExclude).toHaveBeenCalledWith("severity", "Error");
    expect(onFieldValueSelect).not.toHaveBeenCalled();
    expect(onChange).toHaveBeenCalledWith("");

    // Without onFieldValueExclude, keeps `-severity:Error` intact and never calls onFieldValueSelect
    onChange.mockClear();
    onSubmit.mockClear();
    rerender(
      <LogSearchBar
        value="-severity:err"
        onChange={onChange}
        onSubmit={onSubmit}
        valueSuggestions={{ severityText: ["Error"] }}
        onFieldValueSelect={onFieldValueSelect}
      />,
    );
    fireEvent.focus(input);
    fireEvent.mouseDown(suggestionButtons()[0]!);
    expect(onFieldValueSelect).not.toHaveBeenCalled();
    expect(onChange).toHaveBeenCalledWith("-severity:Error");
  });

  test("Enter submits what stands before the filter it makes a chip of", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    const onSubmit: Mock<(search?: string) => void> = jest.fn();
    const onFieldValueSelect: Mock<(fieldKey: string, value: string) => void> =
      jest.fn();

    render(
      <LogSearchBar
        value="@http.status_code:>=500 @http.method:GET"
        onChange={onChange}
        onSubmit={onSubmit}
        onFieldValueSelect={onFieldValueSelect}
      />,
    );

    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" });

    expect(onFieldValueSelect).toHaveBeenCalledWith("http.method", "GET");
    expect(onChange).toHaveBeenCalledWith("@http.status_code:>=500 ");
    expect(onSubmit.mock.calls).toEqual([["@http.status_code:>=500"]]);
  });

  test("clamps ArrowDown navigation to MAX_VISIBLE_SUGGESTIONS and supports Cmd/Ctrl+Enter and / hint", () => {
    const onChange: (value: string) => void = jest.fn();
    const onSubmit: () => void = jest.fn();
    const attrs: Array<string> = Array.from(
      { length: 16 },
      (_unused: unknown, i: number): string => {
        return `log.field_${String(i).padStart(2, "0")}`;
      },
    );

    const { rerender } = render(
      <LogSearchBar value="" onChange={onChange} onSubmit={onSubmit} />,
    );
    expect(screen.getByText("/")).toBeInTheDocument();

    rerender(
      <LogSearchBar
        value="@log"
        onChange={onChange}
        onSubmit={onSubmit}
        attributeSuggestions={attrs}
      />,
    );

    const input: HTMLElement = screen.getByRole("textbox");
    fireEvent.focus(input);
    expect(screen.queryByText("/")).not.toBeInTheDocument();

    const options: Array<HTMLElement> = suggestionButtons();
    expect(options).toHaveLength(MAX_VISIBLE_SUGGESTIONS);

    for (let i: number = 0; i < 20; i++) {
      fireEvent.keyDown(input, { key: "ArrowDown" });
    }
    expect(options[MAX_VISIBLE_SUGGESTIONS - 1]).toHaveAttribute(
      "aria-selected",
      "true",
    );

    fireEvent.keyDown(input, { key: "Enter", metaKey: true });
    expect(onSubmit).toHaveBeenCalledTimes(1);
  });
});
