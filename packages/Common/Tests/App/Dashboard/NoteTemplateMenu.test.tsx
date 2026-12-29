import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import NoteTemplateMenu, {
  NoteTemplateOption,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/NoteTemplateMenu";

/*
 * "Templates" in the note composer: a menu drawn over the page, so no card
 * the composer is in cuts it off, on the side of its button that has room,
 * and worked from the keyboard as well as with the mouse. What it says when
 * its templates do not load is in NoteTemplateMenuFailure.test.tsx.
 */

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

const TEMPLATES: Array<NoteTemplateOption> = [
  { id: "1", name: "Identified", note: "**Identified.** We know why." },
  { id: "2", name: "Resolved", note: "**Resolved.** All good." },
];

function placeTriggerAt(top: number): void {
  jest
    .spyOn(HTMLElement.prototype, "getBoundingClientRect")
    .mockImplementation((): DOMRect => {
      return {
        top,
        bottom: top + 32,
        left: 40,
        right: 140,
        width: 100,
        height: 32,
        x: 40,
        y: top,
        toJSON: () => {
          return {};
        },
      } as DOMRect;
    });
}

describe("NoteTemplateMenu", () => {
  function renderMenu(options: {
    isOpeningUpwards?: boolean;
    onPick?: (template: NoteTemplateOption) => void;
    onKeyDown?: () => void;
  }): MockFunction {
    const loadTemplates: MockFunction = getJestMockFunction();
    loadTemplates.mockResolvedValue(TEMPLATES as never);

    render(
      <div data-testid="menu-host" onKeyDown={options.onKeyDown}>
        <NoteTemplateMenu
          loadTemplates={() => {
            return loadTemplates() as Promise<Array<NoteTemplateOption>>;
          }}
          isOpeningUpwards={options.isOpeningUpwards}
          onPick={options.onPick || (() => {})}
        />
      </div>,
    );

    return loadTemplates;
  }

  test("is drawn over the page, outside the trigger's container", async () => {
    renderMenu({});

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    const menu: HTMLElement = await screen.findByTestId("note-template-menu");

    expect(screen.getByTestId("menu-host").contains(menu)).toBe(false);
    expect(menu.parentElement).toBe(document.body);
    expect(menu.style.position || "fixed").toBe("fixed");
  });

  test("at the foot of a composer it opens above its trigger when there is room", async () => {
    placeTriggerAt(600);
    renderMenu({ isOpeningUpwards: true });

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    const menu: HTMLElement = await screen.findByTestId("note-template-menu");

    expect(menu.style.bottom).not.toBe("");
    expect(menu.style.top).toBe("");
  });

  test("it opens below when there is no room above", async () => {
    placeTriggerAt(40);
    renderMenu({ isOpeningUpwards: true });

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    const menu: HTMLElement = await screen.findByTestId("note-template-menu");

    expect(menu.style.top).not.toBe("");
    expect(menu.style.bottom).toBe("");
  });

  test("its height is held to the room it has", async () => {
    placeTriggerAt(300);
    renderMenu({ isOpeningUpwards: true });

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    const menu: HTMLElement = await screen.findByTestId("note-template-menu");

    expect(menu.style.maxHeight).toBe(`${300 - 4 - 8}px`);
  });

  test("loads its templates once, and a pick closes it", async () => {
    const onPick: MockFunction = getJestMockFunction();
    const loadTemplates: MockFunction = renderMenu({
      onPick: (template: NoteTemplateOption) => {
        onPick(template);
      },
    });

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    const menu: HTMLElement = await screen.findByTestId("note-template-menu");
    fireEvent.click(
      (await within(menu).findAllByText("Resolved"))[0]!.closest("button")!,
    );

    expect(onPick).toHaveBeenCalledWith(TEMPLATES[1]);
    expect(screen.queryByTestId("note-template-menu")).toBeNull();

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    await screen.findByTestId("note-template-menu");
    expect(loadTemplates).toHaveBeenCalledTimes(1);
  });

  test("opens from the keyboard into the menu, and Escape puts the focus back", async () => {
    renderMenu({});
    const trigger: HTMLElement = screen.getByTestId(
      "note-template-menu-button",
    );

    trigger.focus();
    fireEvent.keyDown(trigger, { key: "Enter" });

    const menu: HTMLElement = await screen.findByTestId("note-template-menu");
    const firstTemplate: HTMLElement = (
      await within(menu).findAllByText("Identified")
    )[0]!.closest("button")!;

    // Past the loading list, onto the first template.
    await waitFor(() => {
      expect(document.activeElement).toBe(firstTemplate);
    });

    fireEvent.keyDown(document.activeElement!, { key: "Escape" });

    expect(screen.queryByTestId("note-template-menu")).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  test("Escape closes the menu alone, not the note it was opened from", async () => {
    const onKeyDown: MockFunction = getJestMockFunction();
    renderMenu({
      onKeyDown: () => {
        onKeyDown();
      },
    });

    const trigger: HTMLElement = screen.getByTestId(
      "note-template-menu-button",
    );
    trigger.focus();
    fireEvent.click(trigger);
    const menu: HTMLElement = await screen.findByTestId("note-template-menu");
    await within(menu).findAllByText("Identified");

    // The composer hears the keys pressed on its button.
    fireEvent.keyDown(trigger, { key: "Shift" });
    expect(onKeyDown).toHaveBeenCalledTimes(1);

    // It would close an empty note on an Escape it heard.
    fireEvent.keyDown(trigger, { key: "Escape" });
    expect(screen.queryByTestId("note-template-menu")).toBeNull();
    expect(onKeyDown).toHaveBeenCalledTimes(1);
  });

  test("a press outside closes it", async () => {
    renderMenu({});

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    await screen.findByTestId("note-template-menu");
    fireEvent.mouseDown(document.body);

    expect(screen.queryByTestId("note-template-menu")).toBeNull();
  });

  /*
   * A template's name and first line are what someone wrote: each reads the
   * way it is written, in an isolate of its own (IsolatedText), so an
   * English one in a Persian menu keeps its full stop and colon at its end
   * (":Contained" was what a case's menu showed, #5577).
   */
  test("draws each template's name and first line the way they are written", async () => {
    renderMenu({});

    fireEvent.click(screen.getByTestId("note-template-menu-button"));
    const menu: HTMLElement = await screen.findByTestId("note-template-menu");
    const name: HTMLElement = (
      await within(menu).findAllByText("Identified")
    )[0]!;
    const preview: HTMLElement = within(menu).getByText(
      "Identified. We know why.",
    );

    /*
     * Each is a line of its own, read the way it is written (IsolatedLine):
     * on this English page an English template reads the page's way, drawn
     * with no dir of its own. An Arabic or Persian menu is in
     * Tests/App/Dashboard/IncidentPageNamesReadingDirection.test.tsx.
     */
    expect(name).toHaveAttribute("data-testid", "note-template-name");
    expect(preview).toHaveAttribute("data-testid", "note-template-preview");

    for (const written of [name, preview]) {
      expect(written.tagName).toBe("SPAN");
      expect(written).not.toHaveAttribute("dir");
      expect(written).toHaveClass("w-full", "truncate");
    }
  });
});
