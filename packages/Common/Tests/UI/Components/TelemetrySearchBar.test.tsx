import TelemetrySearchBar from "../../../UI/Components/TelemetryViewer/components/TelemetrySearchBar";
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

describe("TelemetrySearchBar", () => {
  afterEach(() => {
    cleanup();
  });

  test("shows the results loader inside the search box while loading", () => {
    const { rerender } = render(
      <TelemetrySearchBar
        value="service:api"
        onChange={jest.fn()}
        onSubmit={jest.fn()}
        isLoading={false}
      />,
    );

    expect(
      screen.queryByRole("status", { name: "Loading results" }),
    ).toBeNull();

    rerender(
      <TelemetrySearchBar
        value="service:api"
        onChange={jest.fn()}
        onSubmit={jest.fn()}
        isLoading={true}
      />,
    );

    const input: HTMLElement = screen.getByRole("textbox");
    const loader: HTMLElement = screen.getByRole("status", {
      name: "Loading results",
    });

    expect(input.parentElement?.contains(loader)).toBe(true);
    expect(input.parentElement?.getAttribute("aria-busy")).toBe("true");
  });

  test("Enter submits and keeps the token when onFieldValueSelect returns false", () => {
    const onChange: (value: string) => void = jest.fn();
    const onSubmit: () => void = jest.fn();
    const onFieldValueSelect: (fieldKey: string, value: string) => boolean =
      jest.fn((_fieldKey: string, _value: string): boolean => {
        return false;
      });

    render(
      <TelemetrySearchBar
        value="name:process"
        onChange={onChange}
        onSubmit={onSubmit}
        onFieldValueSelect={onFieldValueSelect}
      />,
    );

    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" });

    expect(onFieldValueSelect).toHaveBeenCalledWith("name", "process");
    expect(onSubmit).toHaveBeenCalledTimes(1);
    // The token must stay in the input — clearing it would drop the filter.
    expect(onChange).not.toHaveBeenCalled();
  });

  test("Enter clears the token when onFieldValueSelect consumes it as a chip", () => {
    const onChange: (value: string) => void = jest.fn();
    const onSubmit: () => void = jest.fn();
    const onFieldValueSelect: (fieldKey: string, value: string) => void =
      jest.fn();

    render(
      <TelemetrySearchBar
        value="@http.method:GET"
        onChange={onChange}
        onSubmit={onSubmit}
        onFieldValueSelect={onFieldValueSelect}
      />,
    );

    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" });

    expect(onFieldValueSelect).toHaveBeenCalledWith("http.method", "GET");
    expect(onChange).toHaveBeenCalledWith("");
    expect(onSubmit).not.toHaveBeenCalled();
  });

  test("Enter submits what stands before the filter it makes a chip of", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    const onSubmit: Mock<(search?: string) => void> = jest.fn();
    const onFieldValueSelect: Mock<(fieldKey: string, value: string) => void> =
      jest.fn();

    render(
      <TelemetrySearchBar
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

  test("scores attribute and value suggestions with prefix > token-boundary > substring and highlights matches", () => {
    const onChange: (value: string) => void = jest.fn();

    const { rerender } = render(
      <TelemetrySearchBar
        value="@status"
        onChange={onChange}
        onSubmit={jest.fn()}
        attributeSuggestions={[
          "custom_mystatus_label",
          "http.status_code",
          "status_bucket",
        ]}
      />,
    );

    const input: HTMLElement = screen.getByRole("textbox");
    fireEvent.focus(input);

    const optionTexts: Array<string> = suggestionButtons().map(
      (option: HTMLElement): string => {
        return option.textContent || "";
      },
    );

    // Prefix ("status_bucket") ranks ahead of boundary ("http.status_code") ahead of substring ("custom_mystatus_label")
    expect(optionTexts[0]).toContain("status_bucket");
    expect(optionTexts[1]).toContain("http.status_code");
    expect(optionTexts[2]).toContain("custom_mystatus_label");

    // Highlighted match is wrapped in <mark>
    const marks: NodeListOf<HTMLElement> = document.querySelectorAll("mark");
    expect(marks.length).toBeGreaterThanOrEqual(3);
    expect(marks[0]?.textContent?.toLowerCase()).toBe("status");

    // `@pod` finds `k8s.pod.name`
    rerender(
      <TelemetrySearchBar
        value="@pod"
        onChange={onChange}
        onSubmit={jest.fn()}
        attributeSuggestions={["k8s.pod.name", "http.method"]}
      />,
    );
    expect(suggestionButtons()).toHaveLength(1);
    expect(suggestionButtons()[0]!.textContent).toContain("k8s.pod.name");

    // `service:pay` finds `acme-payments-api`
    rerender(
      <TelemetrySearchBar
        value="service:pay"
        onChange={onChange}
        onSubmit={jest.fn()}
        valueSuggestions={{
          service: ["billing-worker", "acme-payments-api", "payments-edge"],
        }}
      />,
    );
    const serviceOptions: Array<string> = suggestionButtons().map(
      (option: HTMLElement): string => {
        return option.textContent || "";
      },
    );
    expect(serviceOptions).toHaveLength(2);
    expect(serviceOptions[0]).toContain("payments-edge");
    expect(serviceOptions[1]).toContain("acme-payments-api");
  });

  test("preserves leading negation when selecting negated attribute and routes negated values to exclude", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    const onSubmit: Mock<() => void> = jest.fn();
    const onFieldValueSelect: Mock<(fieldKey: string, value: string) => void> =
      jest.fn();
    const onFieldValueExclude: Mock<(fieldKey: string, value: string) => void> =
      jest.fn();

    const { rerender } = render(
      <TelemetrySearchBar
        value="-@status"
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

    // Picking attribute suggestion for `-@status` MUST preserve `-@`
    expect(onChange).toHaveBeenCalledWith("-@http.status_code:");

    // Picking a value suggestion for `-severity:` MUST route to onFieldValueExclude, NEVER onFieldValueSelect
    onChange.mockClear();
    rerender(
      <TelemetrySearchBar
        value="-severity:err"
        onChange={onChange}
        onSubmit={onSubmit}
        valueSuggestions={{ severity: ["Error", "Warning"] }}
        onFieldValueSelect={onFieldValueSelect}
        onFieldValueExclude={onFieldValueExclude}
      />,
    );

    fireEvent.mouseDown(suggestionButtons()[0]!);
    expect(onFieldValueExclude).toHaveBeenCalledWith("severity", "Error");
    expect(onFieldValueSelect).not.toHaveBeenCalled();
    expect(onChange).toHaveBeenCalledWith("");

    // Pressing Enter on `-severity:Error` without onFieldValueExclude keeps `-severity:Error` intact and submits
    onChange.mockClear();
    onSubmit.mockClear();
    onFieldValueSelect.mockClear();
    rerender(
      <TelemetrySearchBar
        value="-severity:Error"
        onChange={onChange}
        onSubmit={onSubmit}
        onFieldValueSelect={onFieldValueSelect}
      />,
    );
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onFieldValueSelect).not.toHaveBeenCalled();
    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onChange).not.toHaveBeenCalled();
  });

  test("clamps ArrowDown/ArrowUp navigation strictly to visible rendered suggestions", () => {
    const onChange: (value: string) => void = jest.fn();
    const manyAttrs: Array<string> = Array.from(
      { length: 20 },
      (_unused: unknown, i: number): string => {
        return `attr.item_${String(i).padStart(2, "0")}`;
      },
    );

    render(
      <TelemetrySearchBar
        value="@attr"
        onChange={onChange}
        onSubmit={jest.fn()}
        attributeSuggestions={manyAttrs}
      />,
    );

    const input: HTMLElement = screen.getByRole("textbox");
    fireEvent.focus(input);

    const options: Array<HTMLElement> = suggestionButtons();
    expect(options).toHaveLength(MAX_VISIBLE_SUGGESTIONS);

    // Pressing ArrowDown far past MAX_VISIBLE_SUGGESTIONS clamps at the last visible option
    for (let i: number = 0; i < 25; i++) {
      fireEvent.keyDown(input, { key: "ArrowDown" });
    }
    const lastOption: HTMLElement = options[MAX_VISIBLE_SUGGESTIONS - 1]!;
    expect(lastOption).toHaveAttribute("aria-selected", "true");

    // Pressing Enter applies that visible last option (never an off-screen suggestion)
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onChange).toHaveBeenCalledWith(
      `@${manyAttrs[MAX_VISIBLE_SUGGESTIONS - 1]!}:`,
    );
  });

  test("Cmd/Ctrl+Enter submits and unfocused empty search bar shows / hint", () => {
    const onSubmit: () => void = jest.fn();
    const { rerender } = render(
      <TelemetrySearchBar value="" onChange={jest.fn()} onSubmit={onSubmit} />,
    );

    expect(screen.getByText("/")).toBeInTheDocument();

    const input: HTMLElement = screen.getByRole("textbox");
    fireEvent.focus(input);
    expect(screen.queryByText("/")).not.toBeInTheDocument();

    rerender(
      <TelemetrySearchBar
        value="timeout"
        onChange={jest.fn()}
        onSubmit={onSubmit}
      />,
    );
    fireEvent.keyDown(input, { key: "Enter", ctrlKey: true });
    expect(onSubmit).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(input, { key: "Enter", metaKey: true });
    expect(onSubmit).toHaveBeenCalledTimes(2);
  });

  test("highlighted and negated suggestions keep unbroken accessible names", () => {
    const { rerender } = render(
      <TelemetrySearchBar
        value="se"
        onChange={jest.fn()}
        onSubmit={jest.fn()}
        suggestions={["service", "severity"]}
      />,
    );

    const input: HTMLElement = screen.getByRole("textbox");
    fireEvent.focus(input);

    const popup: HTMLElement = screen.getByTestId(SEARCH_SUGGESTIONS_TEST_ID);
    expect(
      within(popup).getByRole("button", { name: /^service$/ }),
    ).toBeInTheDocument();
    expect(
      within(popup).getByRole("button", { name: /^severity$/ }),
    ).toBeInTheDocument();

    rerender(
      <TelemetrySearchBar
        value="-se"
        onChange={jest.fn()}
        onSubmit={jest.fn()}
        suggestions={["service", "severity"]}
      />,
    );

    expect(
      within(screen.getByTestId(SEARCH_SUGGESTIONS_TEST_ID)).getByRole(
        "button",
        { name: /^-service$/ },
      ),
    ).toBeInTheDocument();
  });
});
