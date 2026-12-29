import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import OptionName from "../../../../UI/Components/Dropdown/OptionName";

/*
 * THE NAME OF SOMETHING TO PICK IS WHOLE (#14304).
 *
 * jsdom lays nothing out, so the classes that do it are read here. The
 * browser suite (SharedUi/PickerNames) measures them.
 */

afterEach(() => {
  cleanup();
});

const NAME: string = "Alpha Service - Team X - Primary";

function draw(element: ReactElement): HTMLElement {
  render(element);

  return screen.getByTestId("name");
}

// Pretend the name has more lines than are shown.
function hideItsLastLine(element: HTMLElement): void {
  Object.defineProperty(element, "scrollHeight", {
    value: 100,
    configurable: true,
  });
  Object.defineProperty(element, "clientHeight", {
    value: 80,
    configurable: true,
  });
}

describe("OptionName", () => {
  test("goes on to the next line, never cut at the end of its first", () => {
    const name: HTMLElement = draw(
      <OptionName text={NAME} dataTestId="name" />,
    );

    expect(name).toHaveTextContent(NAME);
    expect(name).toHaveClass("whitespace-normal", "min-w-0");
    expect(name).not.toHaveClass("truncate");
    expect(name.className).not.toContain("text-ellipsis");
  });

  test("breaks a word only where the word alone is wider than the list", () => {
    // "anywhere", not "break-all": "Primary" is not cut in two to fill a line.
    expect(draw(<OptionName text={NAME} dataTestId="name" />)).toHaveClass(
      "[overflow-wrap:anywhere]",
    );
  });

  test("has room for the longest name of a record, and ends an incident's long title after that", () => {
    expect(draw(<OptionName text={NAME} dataTestId="name" />)).toHaveClass(
      "line-clamp-4",
    );
  });

  test("keeps its caller's own look", () => {
    const name: HTMLElement = draw(
      <OptionName text={NAME} className="font-medium" dataTestId="name" />,
    );

    expect(name).toHaveClass("font-medium", "whitespace-normal");
  });

  test("shows all of a title that is still too long under the pointer, and repeats nothing that fits", () => {
    const name: HTMLElement = draw(
      <OptionName text={NAME} dataTestId="name" />,
    );

    fireEvent.mouseEnter(name);
    expect(name).not.toHaveAttribute("title");

    hideItsLastLine(name);
    fireEvent.mouseEnter(name);
    expect(name).toHaveAttribute("title", NAME);
  });

  test("a name in a right-to-left script reads its own way in an English list", () => {
    const name: HTMLElement = draw(
      <OptionName text="شیفت شب - تیم آلفا" dataTestId="name" />,
    );

    expect(name).toHaveAttribute("dir", "rtl");
  });

  test("a name in the page's own script says nothing about its direction", () => {
    expect(
      draw(<OptionName text={NAME} dataTestId="name" />),
    ).not.toHaveAttribute("dir", "rtl");
  });
});
