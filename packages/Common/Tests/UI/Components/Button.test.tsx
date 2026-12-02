import Button, {
  BUTTON_KEY_HINT_CLASS_NAMES,
  ButtonSize,
  ButtonStyleType,
  ComponentProps,
} from "../../../UI/Components/Button/Button";
import ButtonType from "../../../UI/Components/Button/ButtonTypes";
import ShortcutKey from "../../../UI/Components/ShortcutKey/ShortcutKey";
import "@testing-library/jest-dom";
import { fireEvent, render, screen } from "@testing-library/react";
import IconProp from "../../../Types/Icon/IconProp";
import React from "react";
import { afterEach, describe, expect, jest } from "@jest/globals";

describe("Button", () => {
  test("it should render correctly with title and icon", () => {
    const { container } = render(
      <Button
        dataTestId="test-id"
        title="sample title"
        disabled={true}
        type={ButtonType.Button}
        icon={IconProp.Add}
      />,
    );
    const title: HTMLElement = screen.getByText("sample title");
    const testId: HTMLElement = screen.getByTestId("test-id");

    expect(title).toBeInTheDocument();
    expect(testId).toBeInTheDocument();
    expect(testId).toHaveAttribute("type", "button");
    expect(testId).toHaveAttribute("disabled");
    // The icon renders an inline <svg> (no invalid role="icon"; WCAG 4.1.2).
    expect(container.querySelector("svg")).not.toBeNull();
  });

  test("it should have shortcutKey Setting", () => {
    render(<Button dataTestId="test-id" shortcutKey={ShortcutKey.Settings} />);
    const testId: HTMLElement = screen.getByTestId("test-id");

    expect(testId).toHaveTextContent(ShortcutKey.Settings);
  });

  /*
   * Every boxed style is one frame - the same border width, corners, words,
   * alignment and focus ring - with its own colours, its hover and the
   * size's padding (#9128). None carries a width or a margin: no w-full
   * below md, no md:ml-3, no larger words on a phone.
   */
  const BOXED_STYLES: Array<[string, ButtonStyleType, string]> = [
    [
      "NORMAL",
      ButtonStyleType.NORMAL,
      "border-gray-300 bg-white text-gray-700 hover:bg-gray-50 focus-visible:ring-indigo-500",
    ],
    [
      "OUTLINE",
      ButtonStyleType.OUTLINE,
      "border-gray-300 bg-white text-gray-700 hover:bg-gray-50 focus-visible:ring-indigo-500",
    ],
    [
      "PRIMARY",
      ButtonStyleType.PRIMARY,
      "border-transparent bg-indigo-600 text-white hover:bg-indigo-700 focus-visible:ring-indigo-500",
    ],
    [
      "DANGER",
      ButtonStyleType.DANGER,
      "border-transparent bg-red-600 text-white hover:bg-red-700 focus-visible:ring-red-500",
    ],
    [
      "DANGER_OUTLINE",
      ButtonStyleType.DANGER_OUTLINE,
      "border-red-700 bg-white text-red-700 hover:bg-red-50 focus-visible:ring-red-500",
    ],
    [
      "SUCCESS_OUTLINE",
      ButtonStyleType.SUCCESS_OUTLINE,
      "border-green-700 bg-white text-green-700 hover:bg-green-50 focus-visible:ring-green-500",
    ],
  ];

  const FRAME: string =
    "inline-flex items-center justify-center rounded-md border text-sm font-medium shadow-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-offset-2";

  test.each(BOXED_STYLES)(
    "it should have buttonStyle %s: the one frame, its own colours",
    (_name: string, buttonStyle: ButtonStyleType, look: string) => {
      render(<Button dataTestId="test-id" buttonStyle={buttonStyle} />);
      const testId: HTMLElement = screen.getByTestId("test-id");

      expect(testId).toHaveClass(`${FRAME} ${look} px-3 py-2`);
    },
  );

  test.each(BOXED_STYLES)(
    "%s carries no width and no margin of its own, at any width",
    (_name: string, buttonStyle: ButtonStyleType) => {
      render(<Button dataTestId="test-id" buttonStyle={buttonStyle} />);
      const classes: Array<string> = screen
        .getByTestId("test-id")
        .className.split(/\s+/u);

      for (const cssClass of classes) {
        const utility: string = cssClass.split(":").pop() || "";

        expect(utility).not.toMatch(/^!?-?(m[lrxs]?|ms|me|w)-/u);
        expect(utility).not.toBe("text-base");
      }
    },
  );

  test("NORMAL and OUTLINE draw the same button", () => {
    render(
      <>
        <Button dataTestId="normal" buttonStyle={ButtonStyleType.NORMAL} />
        <Button dataTestId="outline" buttonStyle={ButtonStyleType.OUTLINE} />
      </>,
    );

    expect(screen.getByTestId("normal").className).toBe(
      screen.getByTestId("outline").className,
    );
  });

  test.each([
    ["Normal", ButtonSize.Normal, "px-3 py-2"],
    ["Small", ButtonSize.Small, "px-2 py-1"],
    ["Large", ButtonSize.Large, "px-4 py-2"],
  ])(
    "it should have buttonSize %s",
    (_name: string, buttonSize: ButtonSize, padding: string) => {
      render(<Button dataTestId="test-id" buttonSize={buttonSize} />);
      const testId: HTMLElement = screen.getByTestId("test-id");

      expect(testId).toHaveClass(
        `${FRAME} border-gray-300 bg-white text-gray-700 hover:bg-gray-50 ${padding}`,
      );
    },
  );

  test("it should be enabled", () => {
    render(<Button dataTestId="test-id" disabled={false} />);
    const testId: HTMLElement = screen.getByTestId("test-id");

    expect(testId).not.toBeDisabled();
  });

  test("it should handle onClick event", () => {
    const handleClick: undefined | (() => void) = jest.fn();
    render(<Button dataTestId="test-id" onClick={handleClick} />);
    const testId: HTMLElement = screen.getByTestId("test-id");
    fireEvent.click(testId);
    expect(handleClick).toBeCalled();
  });
});

type RenderButtonFunction = (props: Partial<ComponentProps>) => HTMLElement;

const renderButton: RenderButtonFunction = (
  props: Partial<ComponentProps>,
): HTMLElement => {
  const { unmount } = render(<Button dataTestId="test-id" {...props} />);
  const button: HTMLElement = screen.getByTestId("test-id");
  // Clone so assertions survive the unmount and each case starts from a clean DOM.
  const clone: HTMLElement = button.cloneNode(true) as HTMLElement;
  unmount();
  return clone;
};

type ClassesOfFunction = (element: HTMLElement) => Array<string>;

const classesOf: ClassesOfFunction = (element: HTMLElement): Array<string> => {
  return element.className.split(/\s+/).filter((cssClass: string) => {
    return cssClass.length > 0;
  });
};

/*
 * Every ButtonStyleType, so new styles are covered by the invariants below
 * without anyone having to remember to add them here.
 */
const ALL_BUTTON_STYLES: Array<[string, ButtonStyleType]> = Object.keys(
  ButtonStyleType,
)
  .filter((key: string) => {
    return isNaN(Number(key));
  })
  .map((key: string) => {
    return [key, ButtonStyleType[key as keyof typeof ButtonStyleType]] as [
      string,
      ButtonStyleType,
    ];
  });

describe("Button disabled styling", () => {
  /*
   * A locked button keeps its own fill and fades as a whole. The filled
   * styles used to swap their fill for a paler one (bg-indigo-300,
   * bg-red-300) - appended beside the enabled one at first, where Tailwind's
   * order let the enabled colour win - and in the dark theme that paler fill
   * was a bright block, brighter than the button it stood for.
   */
  test("disabled PRIMARY keeps its own fill, once, and fades", () => {
    const button: HTMLElement = renderButton({
      buttonStyle: ButtonStyleType.PRIMARY,
      disabled: true,
    });

    expect(button).toHaveClass("bg-indigo-600", "opacity-50");
    expect(button).not.toHaveClass("bg-indigo-300");
    expect(button).not.toHaveClass("hover:bg-indigo-700");
  });

  test("enabled PRIMARY keeps its fill and its hover, and does not fade", () => {
    const button: HTMLElement = renderButton({
      buttonStyle: ButtonStyleType.PRIMARY,
      disabled: false,
    });

    expect(button).toHaveClass("bg-indigo-600", "hover:bg-indigo-700");
    expect(button).not.toHaveClass("opacity-50");
  });

  test("an omitted disabled prop styles PRIMARY as enabled", () => {
    const button: HTMLElement = renderButton({
      buttonStyle: ButtonStyleType.PRIMARY,
    });

    expect(button).toHaveClass("bg-indigo-600");
    expect(button).not.toHaveClass("opacity-50");
  });

  test.each(ALL_BUTTON_STYLES)(
    "%s emits at most one background utility when disabled",
    (_name: string, buttonStyle: ButtonStyleType) => {
      const button: HTMLElement = renderButton({ buttonStyle, disabled: true });

      const backgrounds: Array<string> = classesOf(button).filter(
        (cssClass: string) => {
          return cssClass.startsWith("bg-");
        },
      );

      expect(backgrounds.length).toBeLessThanOrEqual(1);
    },
  );

  test.each(ALL_BUTTON_STYLES)(
    "%s emits at most one background utility when enabled",
    (_name: string, buttonStyle: ButtonStyleType) => {
      const button: HTMLElement = renderButton({
        buttonStyle,
        disabled: false,
      });

      const backgrounds: Array<string> = classesOf(button).filter(
        (cssClass: string) => {
          return cssClass.startsWith("bg-");
        },
      );

      expect(backgrounds.length).toBeLessThanOrEqual(1);
    },
  );

  const FILLED_STYLES: Array<[string, ButtonStyleType]> = [
    ["PRIMARY", ButtonStyleType.PRIMARY],
    // A Delete still waiting to know what it would change.
    ["DANGER", ButtonStyleType.DANGER],
  ];

  test.each(FILLED_STYLES)(
    "%s keeps the same fill when disabled, and fades instead",
    (_name: string, buttonStyle: ButtonStyleType) => {
      type BackgroundOfFunction = (disabled: boolean) => string | undefined;

      const backgroundOf: BackgroundOfFunction = (
        disabled: boolean,
      ): string | undefined => {
        return classesOf(renderButton({ buttonStyle, disabled })).find(
          (cssClass: string) => {
            return cssClass.startsWith("bg-");
          },
        );
      };

      const enabled: string | undefined = backgroundOf(false);
      const disabled: string | undefined = backgroundOf(true);

      expect(enabled).toBeDefined();
      expect(disabled).toBe(enabled);
      expect(renderButton({ buttonStyle, disabled: true })).toHaveClass(
        "opacity-50",
        "cursor-not-allowed",
      );
    },
  );
});

describe("Button hover styling", () => {
  /*
   * Hover affordances are gated on `disabled`; the ternary used to be inverted,
   * so hover styles applied to exactly the buttons that could not be clicked.
   */
  const HOVER_GATED_STYLES: Array<[string, ButtonStyleType, string]> = [
    ["PRIMARY", ButtonStyleType.PRIMARY, "hover:bg-indigo-700"],
    ["DANGER", ButtonStyleType.DANGER, "hover:bg-red-700"],
    ["DANGER_OUTLINE", ButtonStyleType.DANGER_OUTLINE, "hover:bg-red-50"],
    ["SUCCESS_OUTLINE", ButtonStyleType.SUCCESS_OUTLINE, "hover:bg-green-50"],
    ["ICON", ButtonStyleType.ICON, "hover:text-gray-900"],
  ];

  test.each(HOVER_GATED_STYLES)(
    "%s applies its hover class only when enabled",
    (_name: string, buttonStyle: ButtonStyleType, hoverClass: string) => {
      expect(renderButton({ buttonStyle, disabled: false })).toHaveClass(
        hoverClass,
      );
      expect(renderButton({ buttonStyle, disabled: true })).not.toHaveClass(
        hoverClass,
      );
    },
  );
});

describe("Button class list composition", () => {
  test("the size class is appended for every style", () => {
    ALL_BUTTON_STYLES.forEach(([, buttonStyle]: [string, ButtonStyleType]) => {
      expect(
        renderButton({ buttonStyle, buttonSize: ButtonSize.Small }),
      ).toHaveClass("px-2", "py-1");
    });
  });

  test("a caller-supplied className is appended alongside the style classes", () => {
    const button: HTMLElement = renderButton({
      buttonStyle: ButtonStyleType.PRIMARY,
      className: "my-custom-class",
      disabled: true,
    });

    expect(button).toHaveClass("my-custom-class");
    expect(button).toHaveClass("bg-indigo-600", "opacity-50");
  });

  test("every style resolves to a non-empty class list in both states", () => {
    ALL_BUTTON_STYLES.forEach(([, buttonStyle]: [string, ButtonStyleType]) => {
      [true, false].forEach((disabled: boolean) => {
        expect(
          classesOf(renderButton({ buttonStyle, disabled })).length,
        ).toBeGreaterThan(0);
      });
    });
  });

  test("no style emits a class twice", () => {
    ALL_BUTTON_STYLES.forEach(([, buttonStyle]: [string, ButtonStyleType]) => {
      [true, false].forEach((disabled: boolean) => {
        const classes: Array<string> = classesOf(
          renderButton({ buttonStyle, disabled }),
        );

        expect(classes).toHaveLength(new Set(classes).size);
      });
    });
  });
});

describe("Button disabled behaviour", () => {
  test("a disabled button is marked disabled to assistive technology", () => {
    const button: HTMLElement = renderButton({
      buttonStyle: ButtonStyleType.PRIMARY,
      disabled: true,
    });

    expect(button).toHaveAttribute("disabled");
    expect(button).toHaveAttribute("aria-disabled", "true");
  });

  test("a loading button is disabled", () => {
    const button: HTMLElement = renderButton({
      buttonStyle: ButtonStyleType.PRIMARY,
      isLoading: true,
    });

    expect(button).toHaveAttribute("disabled");
    expect(button).toHaveAttribute("aria-disabled", "true");
  });

  test("a disabled button does not fire onClick", () => {
    const handleClick: () => void = jest.fn();
    render(
      <Button
        dataTestId="test-id"
        buttonStyle={ButtonStyleType.PRIMARY}
        disabled={true}
        onClick={handleClick}
      />,
    );

    fireEvent.click(screen.getByTestId("test-id"));

    expect(handleClick).not.toBeCalled();
  });
});

describe("Button motion", () => {
  /*
   * Hover/focus colour changes ease in instead of snapping. The classes are
   * appended once at the shared point every variant funnels through, so every
   * style must carry them.
   */
  test.each(ALL_BUTTON_STYLES)(
    "%s carries the shared colour-transition classes",
    (_name: string, buttonStyle: ButtonStyleType) => {
      expect(renderButton({ buttonStyle })).toHaveClass(
        "transition-colors",
        "duration-150",
        "ease-out",
      );
    },
  );
});

describe("Button focus rings", () => {
  /*
   * Every button rings on keyboard focus only. A ring on plain :focus also
   * drew round whatever a script focused - a dialog opened with a click put its
   * initial focus on Cancel, and the ring made Cancel look like the main
   * action of the dialog.
   */
  const RINGED_STYLES: Array<[string, ButtonStyleType]> = [
    ["NORMAL", ButtonStyleType.NORMAL],
    ["PRIMARY", ButtonStyleType.PRIMARY],
    ["DANGER", ButtonStyleType.DANGER],
    ["DANGER_OUTLINE", ButtonStyleType.DANGER_OUTLINE],
    ["SUCCESS_OUTLINE", ButtonStyleType.SUCCESS_OUTLINE],
    ["ICON", ButtonStyleType.ICON],
    ["LINK", ButtonStyleType.LINK],
    ["SECONDARY_LINK", ButtonStyleType.SECONDARY_LINK],
  ];

  test.each(RINGED_STYLES)(
    "%s rings on keyboard focus and not on a click or a script's focus",
    (_name: string, buttonStyle: ButtonStyleType) => {
      const button: HTMLElement = renderButton({ buttonStyle });
      const classes: Array<string> = Array.from(button.classList);

      expect(button).toHaveClass("focus:outline-none", "focus-visible:ring-2");
      expect(
        classes.filter((className: string) => {
          return className.startsWith("focus:ring");
        }),
      ).toEqual([]);
    },
  );
});

describe("Button link focus rings", () => {
  /*
   * LINK and SECONDARY_LINK used to have no ring at all, leaving keyboard
   * users with no focus indicator on text links. focus-visible (rather than
   * focus:) so mouse clicks do not flash a ring.
   */
  const LINK_STYLES: Array<[string, ButtonStyleType]> = [
    ["LINK", ButtonStyleType.LINK],
    ["SECONDARY_LINK", ButtonStyleType.SECONDARY_LINK],
  ];

  test.each(LINK_STYLES)(
    "%s carries a focus-visible ring",
    (_name: string, buttonStyle: ButtonStyleType) => {
      expect(renderButton({ buttonStyle })).toHaveClass(
        "focus:outline-none",
        "focus-visible:ring-2",
        "focus-visible:ring-indigo-500",
        "focus-visible:ring-offset-2",
      );
    },
  );
});

interface ListenerCall {
  handler: unknown;
}

type FindKeydownCallsFunction = (
  spy: ReturnType<typeof jest.spyOn>,
) => Array<ListenerCall>;

const findKeydownCalls: FindKeydownCallsFunction = (
  spy: ReturnType<typeof jest.spyOn>,
): Array<ListenerCall> => {
  const calls: Array<Array<unknown>> = spy.mock.calls as unknown as Array<
    Array<unknown>
  >;

  return calls
    .filter((call: Array<unknown>): boolean => {
      return call[0] === "keydown";
    })
    .map((call: Array<unknown>): ListenerCall => {
      return { handler: call[1] };
    });
};

describe("Button shortcut listener lifecycle", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * The regression this suite exists for: the shortcut effect had no
   * dependency array and its cleanup passed a NEW arrow function to
   * removeEventListener, which therefore never matched the one that was
   * added — every render leaked a live window keydown listener.
   */
  test("unmount removes the same keydown handler that was added", () => {
    const addSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      window,
      "addEventListener",
    );
    const removeSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      window,
      "removeEventListener",
    );

    const { unmount } = render(
      <Button dataTestId="test-id" shortcutKey={ShortcutKey.Settings} />,
    );

    const adds: Array<ListenerCall> = findKeydownCalls(addSpy);

    expect(adds).toHaveLength(1);
    expect(findKeydownCalls(removeSpy)).toHaveLength(0);

    unmount();

    const removes: Array<ListenerCall> = findKeydownCalls(removeSpy);

    expect(removes).toHaveLength(1);
    /*
     * removeEventListener only detaches when the handler identity matches the
     * add; counting calls alone would let the old always-leaking cleanup pass.
     */
    expect(removes[0]?.handler).toBe(adds[0]?.handler);
  });

  test("re-rendering with the same props does not stack extra listeners", () => {
    const addSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      window,
      "addEventListener",
    );

    const { rerender } = render(
      <Button dataTestId="test-id" shortcutKey={ShortcutKey.Settings} />,
    );

    rerender(
      <Button dataTestId="test-id" shortcutKey={ShortcutKey.Settings} />,
    );
    rerender(
      <Button dataTestId="test-id" shortcutKey={ShortcutKey.Settings} />,
    );

    expect(findKeydownCalls(addSpy)).toHaveLength(1);
  });

  test("a button without a shortcut registers no keydown listener", () => {
    const addSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      window,
      "addEventListener",
    );

    render(<Button dataTestId="test-id" />);

    expect(findKeydownCalls(addSpy)).toHaveLength(0);
  });

  test("the shortcut key pressed on the page body fires onClick", () => {
    const handleClick: () => void = jest.fn();

    render(
      <Button
        dataTestId="test-id"
        shortcutKey={ShortcutKey.Settings}
        onClick={handleClick}
      />,
    );

    fireEvent.keyDown(document.body, { key: "s" });

    expect(handleClick).toHaveBeenCalledTimes(1);
  });

  test("the shortcut stops firing after unmount", () => {
    const handleClick: () => void = jest.fn();

    const { unmount } = render(
      <Button
        dataTestId="test-id"
        shortcutKey={ShortcutKey.Settings}
        onClick={handleClick}
      />,
    );

    unmount();

    fireEvent.keyDown(document.body, { key: "s" });

    expect(handleClick).not.toBeCalled();
  });

  test("does not fire shortcutKey when disabled or loading", () => {
    const onDisabledClick: () => void = jest.fn();
    const onLoadingClick: () => void = jest.fn();

    render(
      <>
        <Button
          dataTestId="disabled-btn"
          shortcutKey={ShortcutKey.Settings}
          disabled={true}
          onClick={onDisabledClick}
        />
        <Button
          dataTestId="loading-btn"
          shortcutKey={ShortcutKey.New}
          isLoading={true}
          onClick={onLoadingClick}
        />
      </>,
    );

    fireEvent.keyDown(document.body, { key: "s" });
    fireEvent.keyDown(document.body, { key: "n" });

    expect(onDisabledClick).not.toHaveBeenCalled();
    expect(onLoadingClick).not.toHaveBeenCalled();
  });

  test("ignores shortcutKey when modifier keys, defaultPrevented, or text inputs are active", () => {
    const handleClick: () => void = jest.fn();

    render(
      <div>
        <input data-testid="text-input" />
        <textarea data-testid="text-area" />
        <div data-testid="editable" contentEditable={true} />
        <Button
          dataTestId="test-id"
          shortcutKey={ShortcutKey.Settings}
          onClick={handleClick}
        />
      </div>,
    );

    fireEvent.keyDown(document.body, { key: "s", metaKey: true });
    fireEvent.keyDown(document.body, { key: "s", ctrlKey: true });
    fireEvent.keyDown(document.body, { key: "s", altKey: true });
    fireEvent.keyDown(screen.getByTestId("text-input"), { key: "s" });
    fireEvent.keyDown(screen.getByTestId("text-area"), { key: "s" });
    fireEvent.keyDown(screen.getByTestId("editable"), { key: "s" });

    const prevented: KeyboardEvent = new KeyboardEvent("keydown", {
      key: "s",
      cancelable: true,
    });
    prevented.preventDefault();
    window.dispatchEvent(prevented);

    expect(handleClick).not.toHaveBeenCalled();
  });

  test("fires shortcutKey when focus is on a non-editable element", () => {
    const handleClick: () => void = jest.fn();

    render(
      <div>
        <div data-testid="panel" tabIndex={0}>
          Content
        </div>
        <Button
          dataTestId="test-id"
          shortcutKey={ShortcutKey.Settings}
          onClick={handleClick}
        />
      </div>,
    );

    fireEvent.keyDown(screen.getByTestId("panel"), { key: "s" });

    expect(handleClick).toHaveBeenCalledTimes(1);
  });

  test("stands down behind an open modal dialog, but still fires when inside the topmost modal", () => {
    const onBehindClick: () => void = jest.fn();
    const onInsideClick: () => void = jest.fn();

    render(
      <div>
        <Button
          dataTestId="behind-modal"
          shortcutKey={ShortcutKey.Settings}
          onClick={onBehindClick}
        />
        <div role="dialog" aria-modal="true">
          <Button
            dataTestId="inside-modal"
            shortcutKey={ShortcutKey.New}
            onClick={onInsideClick}
          />
        </div>
      </div>,
    );

    fireEvent.keyDown(document.body, { key: "s" });
    fireEvent.keyDown(document.body, { key: "n" });

    expect(onBehindClick).not.toHaveBeenCalled();
    expect(onInsideClick).toHaveBeenCalledTimes(1);
  });

  test("unifies shortcutKey keycap styling with BUTTON_KEY_HINT_CLASS_NAMES across filled and plain styles", () => {
    render(
      <>
        <Button
          dataTestId="primary-btn"
          title="New"
          buttonStyle={ButtonStyleType.PRIMARY}
          shortcutKey={ShortcutKey.New}
        />
        <Button
          dataTestId="danger-btn"
          title="Delete"
          buttonStyle={ButtonStyleType.DANGER}
          shortcutKey={ShortcutKey.Settings}
        />
        <Button
          dataTestId="plain-btn"
          title="Settings"
          buttonStyle={ButtonStyleType.NORMAL}
          shortcutKey={ShortcutKey.Settings}
        />
      </>,
    );

    const primaryKbd: HTMLElement | null = screen
      .getByTestId("primary-btn")
      .querySelector("kbd");
    const dangerKbd: HTMLElement | null = screen
      .getByTestId("danger-btn")
      .querySelector("kbd");
    const plainKbd: HTMLElement | null = screen
      .getByTestId("plain-btn")
      .querySelector("kbd");

    expect(primaryKbd?.className).toBe(BUTTON_KEY_HINT_CLASS_NAMES.filled);
    expect(dangerKbd?.className).toBe(BUTTON_KEY_HINT_CLASS_NAMES.filled);
    expect(plainKbd?.className).toBe(BUTTON_KEY_HINT_CLASS_NAMES.plain);
    expect(primaryKbd).toHaveClass("max-sm:hidden");
    expect(primaryKbd).toHaveAttribute("aria-hidden", "true");
  });

  test("visual-only shortcutHint paints via data-shortcut-hint without altering textContent or accessible name", () => {
    render(
      <Button
        dataTestId="save-btn"
        title="Save"
        buttonStyle={ButtonStyleType.PRIMARY}
        shortcutHint="⌘↵"
        isShortcutHintVisualOnly={true}
        ariaKeyShortcuts="Meta+Enter"
      />,
    );

    const button: HTMLElement = screen.getByRole("button", { name: "Save" });
    expect(button.textContent).toBe("Save");
    expect(button).toHaveAttribute("aria-keyshortcuts", "Meta+Enter");

    const kbd: HTMLElement | null = button.querySelector("kbd");
    expect(kbd).not.toBeNull();
    expect(kbd).toHaveAttribute("data-shortcut-hint", "⌘↵");
    expect(kbd).toHaveAttribute("aria-hidden", "true");
    expect(kbd).toHaveClass("ou-shortcut-hint", "max-sm:hidden");
  });
});
