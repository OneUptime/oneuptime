import Modal from "../../../UI/Components/Modal/Modal";
import SideOver, {
  ComponentProps,
} from "../../../UI/Components/SideOver/SideOver";
import { passEscapeOn } from "../../../UI/Components/Dropdown/DropdownEscape";
import { LAYERED_POPOVER_CLASS_NAME } from "../../../UI/Components/Tooltip/LayeredPopover";
import { resetPageScrollLockForTesting } from "../../../UI/Utils/PageScrollLock";
import getJestMockFunction, { MockFunction } from "../../MockType";
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

describe("SideOver parity with Modal", () => {
  const makeProps: (overrides?: Partial<ComponentProps>) => ComponentProps = (
    overrides: Partial<ComponentProps> = {},
  ): ComponentProps => {
    return {
      title: "Edit rule",
      description: "Update routing settings for this rule.",
      onClose: getJestMockFunction(),
      onSubmit: getJestMockFunction(),
      children: <div key="body">Drawer body</div>,
      ...overrides,
    };
  };

  beforeEach(() => {
    resetPageScrollLockForTesting();
    document.body.style.overflow = "";
    document.body.style.paddingRight = "";
  });

  afterEach(() => {
    cleanup();
    resetPageScrollLockForTesting();
    document.body.style.overflow = "";
    document.body.style.paddingRight = "";
  });

  describe("Escape key dismissal", () => {
    test("dismisses the panel on Escape", () => {
      const onClose: MockFunction = getJestMockFunction();
      render(<SideOver {...makeProps({ onClose })} />);

      fireEvent.keyDown(document, { key: "Escape" });

      expect(onClose).toHaveBeenCalledTimes(1);
    });

    test("ignores Escape when defaultPrevented unless passed on by a closed Dropdown", () => {
      const onClose: MockFunction = getJestMockFunction();
      render(<SideOver {...makeProps({ onClose })} />);

      const prevented: KeyboardEvent = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      prevented.preventDefault();
      document.dispatchEvent(prevented);

      expect(onClose).not.toHaveBeenCalled();

      const passedOn: KeyboardEvent = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      passedOn.preventDefault();
      passEscapeOn(passedOn);
      document.dispatchEvent(passedOn);

      expect(onClose).toHaveBeenCalledTimes(1);
    });

    test("does not dismiss on Escape while a Modal dialog is open", () => {
      const onSideOverClose: MockFunction = getJestMockFunction();
      const onModalClose: MockFunction = getJestMockFunction();

      render(<SideOver {...makeProps({ onClose: onSideOverClose })} />);
      render(
        <Modal title="Confirm" onClose={onModalClose}>
          <div>Modal body</div>
        </Modal>,
      );

      fireEvent.keyDown(document, { key: "Escape" });

      expect(onModalClose).toHaveBeenCalledTimes(1);
      expect(onSideOverClose).not.toHaveBeenCalled();
    });

    test("does not dismiss on Escape while a layered popover is open above it", () => {
      const onClose: MockFunction = getJestMockFunction();
      render(<SideOver {...makeProps({ onClose })} />);

      const popover: HTMLDivElement = document.createElement("div");
      popover.className = LAYERED_POPOVER_CLASS_NAME;
      document.body.appendChild(popover);

      try {
        fireEvent.keyDown(document, { key: "Escape" });
        expect(onClose).not.toHaveBeenCalled();
      } finally {
        popover.remove();
      }
    });

    test("only closes the topmost SideOver when two drawers are open", () => {
      const onFirstClose: MockFunction = getJestMockFunction();
      const onSecondClose: MockFunction = getJestMockFunction();

      render(
        <SideOver {...makeProps({ title: "First", onClose: onFirstClose })} />,
      );
      render(
        <SideOver
          {...makeProps({ title: "Second", onClose: onSecondClose })}
        />,
      );

      fireEvent.keyDown(document, { key: "Escape" });

      expect(onSecondClose).toHaveBeenCalledTimes(1);
      expect(onFirstClose).not.toHaveBeenCalled();
    });
  });

  describe("focus management and restoration", () => {
    test("focuses the first changeable control in the body and restores focus to the opener on close", () => {
      const opener: HTMLButtonElement = document.createElement("button");
      opener.textContent = "Open drawer";
      document.body.appendChild(opener);
      opener.focus();

      const rendered: RenderResult = render(
        <SideOver {...makeProps()}>
          <div>
            <a href="/docs">Read docs</a>
            <input aria-label="Read-only id" readOnly value="abc" />
            <input aria-label="Rule name" />
          </div>
        </SideOver>,
      );

      expect(screen.getByLabelText("Rule name")).toHaveFocus();

      rendered.unmount();

      expect(opener).toHaveFocus();
      opener.remove();
    });

    test("focuses the panel surface when the body has no focusable control and restores focus on close", () => {
      const opener: HTMLButtonElement = document.createElement("button");
      opener.textContent = "Open drawer";
      document.body.appendChild(opener);
      opener.focus();

      const rendered: RenderResult = render(<SideOver {...makeProps()} />);

      const root: HTMLElement = screen.getByTestId("side-over");
      expect(root.contains(document.activeElement)).toBe(true);

      rendered.unmount();

      expect(opener).toHaveFocus();
      opener.remove();
    });

    test("does not yank focus away when the user focused a control outside the non-modal drawer", () => {
      const opener: HTMLButtonElement = document.createElement("button");
      const externalButton: HTMLButtonElement =
        document.createElement("button");
      document.body.append(opener, externalButton);
      opener.focus();

      const rendered: RenderResult = render(<SideOver {...makeProps()} />);
      externalButton.focus();
      expect(externalButton).toHaveFocus();

      rendered.unmount();

      expect(externalButton).toHaveFocus();
      opener.remove();
      externalButton.remove();
    });

    test("leaves initial focus untouched when disableInitialFocus is set", () => {
      const opener: HTMLButtonElement = document.createElement("button");
      opener.textContent = "Map node";
      document.body.appendChild(opener);
      opener.focus();

      const rendered: RenderResult = render(
        <SideOver {...makeProps({ disableInitialFocus: true })}>
          <div>
            <button type="button">Inspect details</button>
          </div>
        </SideOver>,
      );

      expect(opener).toHaveFocus();

      // If the user moves focus into the drawer themselves, closing restores it.
      screen.getByRole("button", { name: "Inspect details" }).focus();
      expect(
        screen.getByRole("button", { name: "Inspect details" }),
      ).toHaveFocus();

      rendered.unmount();
      expect(opener).toHaveFocus();
      opener.remove();
    });

    test("skips focus restoration on close when shouldRestoreFocusOnClose returns false", () => {
      const opener: HTMLButtonElement = document.createElement("button");
      opener.textContent = "Add Component";
      document.body.appendChild(opener);
      opener.focus();

      let didPick: boolean = false;

      const rendered: RenderResult = render(
        <SideOver
          {...makeProps({
            shouldRestoreFocusOnClose: (): boolean => {
              return !didPick;
            },
          })}
        >
          <div>
            <button
              type="button"
              onClick={() => {
                didPick = true;
              }}
            >
              Log
            </button>
          </div>
        </SideOver>,
      );

      fireEvent.click(screen.getByRole("button", { name: "Log" }));
      rendered.unmount();

      expect(opener).not.toHaveFocus();
      opener.remove();
    });

    test("restores focus on close when shouldRestoreFocusOnClose returns true", () => {
      const opener: HTMLButtonElement = document.createElement("button");
      opener.textContent = "Add Component";
      document.body.appendChild(opener);
      opener.focus();

      const rendered: RenderResult = render(
        <SideOver
          {...makeProps({
            shouldRestoreFocusOnClose: (): boolean => {
              return true;
            },
          })}
        >
          <div>
            <button type="button">Log</button>
          </div>
        </SideOver>,
      );

      rendered.unmount();

      expect(opener).toHaveFocus();
      opener.remove();
    });
  });

  describe("visual parity", () => {
    test("shows sticky header and footer scroll shadows only on the side where content is hidden", () => {
      render(<SideOver {...makeProps()} />);

      const content: HTMLElement = screen.getByTestId("side-over-content");
      const header: HTMLElement = screen.getByTestId("side-over-header");
      const footer: HTMLElement = screen.getByTestId("side-over-footer");

      Object.defineProperty(content, "scrollHeight", {
        configurable: true,
        value: 600,
      });
      Object.defineProperty(content, "clientHeight", {
        configurable: true,
        value: 200,
      });
      Object.defineProperty(content, "scrollTop", {
        configurable: true,
        value: 0,
      });

      fireEvent.scroll(content);

      expect(header.className).not.toMatch(/shadow-\[/);
      expect(footer.className).toMatch(/shadow-\[0_-6px/);

      Object.defineProperty(content, "scrollTop", {
        configurable: true,
        value: 400,
      });

      fireEvent.scroll(content);

      expect(header.className).toMatch(/shadow-\[0_6px/);
      expect(footer.className).not.toMatch(/shadow-\[/);
    });

    test("renders a hairline border-s border-gray-200 edge divider and a 44px touch-friendly close button", () => {
      render(<SideOver {...makeProps()} />);

      const panelSurface: HTMLElement = screen.getByTestId("side-over-header")
        .parentElement as HTMLElement;
      expect(panelSurface).toHaveClass("border-s", "border-gray-200");

      const closeButton: HTMLElement = screen.getByTestId("close-button");
      expect(closeButton).toHaveClass(
        "hover:bg-gray-100",
        "hover:text-gray-700",
        "focus-visible:ring-2",
        "[@media(pointer:coarse)]:min-h-11",
        "[@media(pointer:coarse)]:min-w-11",
      );
    });
  });

  describe("Cmd/Ctrl+Enter submit", () => {
    test("submits on Cmd+Enter and Ctrl+Enter and shows a visual-only keycap hint on the primary Save button", () => {
      const onSubmit: MockFunction = getJestMockFunction();
      const body: ReactElement = <textarea aria-label="Notes" />;

      render(<SideOver {...makeProps({ onSubmit, children: body })} />);

      const saveButton: HTMLElement = within(
        screen.getByTestId("side-over-footer"),
      ).getByRole("button", { name: "Save" });
      expect(saveButton.textContent).toBe("Save");
      expect(saveButton).toHaveAttribute("aria-keyshortcuts");
      const kbd: HTMLElement | null = saveButton.querySelector("kbd");
      expect(kbd).not.toBeNull();
      expect(kbd).toHaveAttribute("data-shortcut-hint");
      expect(kbd).toHaveClass("max-sm:hidden", "ou-shortcut-hint");

      const notes: HTMLElement = screen.getByLabelText("Notes");
      fireEvent.keyDown(notes, { key: "Enter", metaKey: true });
      fireEvent.keyDown(notes, { key: "Enter", ctrlKey: true });

      expect(onSubmit).toHaveBeenCalledTimes(2);
    });

    test("never submits on Cmd/Ctrl+Enter when disabled, loading, or covered by a Modal", () => {
      const onDisabledSubmit: MockFunction = getJestMockFunction();
      const disabledView: RenderResult = render(
        <SideOver
          {...makeProps({
            onSubmit: onDisabledSubmit,
            submitButtonDisabled: true,
          })}
        />,
      );
      fireEvent.keyDown(document, { key: "Enter", metaKey: true });
      expect(onDisabledSubmit).not.toHaveBeenCalled();
      expect(
        within(screen.getByTestId("side-over-footer"))
          .getByRole("button", { name: "Save" })
          .querySelector("kbd"),
      ).toBeNull();
      disabledView.unmount();

      const onLoadingSubmit: MockFunction = getJestMockFunction();
      const loadingView: RenderResult = render(
        <SideOver
          {...makeProps({
            onSubmit: onLoadingSubmit,
            submitButtonIsLoading: true,
          })}
        />,
      );
      fireEvent.keyDown(document, { key: "Enter", ctrlKey: true });
      expect(onLoadingSubmit).not.toHaveBeenCalled();
      loadingView.unmount();

      const onSideOverSubmit: MockFunction = getJestMockFunction();
      const onModalSubmit: MockFunction = getJestMockFunction();
      render(<SideOver {...makeProps({ onSubmit: onSideOverSubmit })} />);
      render(
        <Modal
          title="Delete rule?"
          onClose={getJestMockFunction()}
          onSubmit={onModalSubmit}
          submitButtonStyleType={undefined}
        >
          <div>Confirm</div>
        </Modal>,
      );

      fireEvent.keyDown(document, { key: "Enter", metaKey: true });
      expect(onModalSubmit).toHaveBeenCalledTimes(1);
      expect(onSideOverSubmit).not.toHaveBeenCalled();
    });
  });
});
