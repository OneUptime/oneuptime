import Input, {
  ComponentProps,
  INPUT_REFUSED_CLASS_NAME,
  InputType,
} from "../../../UI/Components/Input/Input";
import { TYPED_TEXT_READS_ITS_OWN_WAY_CLASS_NAME } from "../../../UI/Utils/TypedTextDirection";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React, {
  FunctionComponent,
  ReactElement,
  useLayoutEffect,
  useRef,
} from "react";
import { describe, expect, afterEach, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../../Tests/MockType";

type ReadValueAtMountFunction = (input: ReactElement) => Array<string>;

/*
 * What the <input> holds at the end of the commit that inserts it, before any
 * passive effect has run. A parent's layout effect runs after its children's,
 * in that same commit, and nothing the browser does (paint, a click, a
 * keystroke, an automation tool's fill) can land before it. An empty string
 * here is a field someone can see and type into while it is still blank.
 */
const readValueAtMount: ReadValueAtMountFunction = (
  input: ReactElement,
): Array<string> => {
  const seen: Array<string> = [];

  const Probe: FunctionComponent = (): ReactElement => {
    const container: React.MutableRefObject<HTMLDivElement | null> =
      useRef<HTMLDivElement | null>(null);

    useLayoutEffect(() => {
      seen.push(
        container.current?.querySelector("input")?.value ?? "<no input>",
      );
    }, []);

    return <div ref={container}>{input}</div>;
  };

  render(<Probe />);

  return seen;
};

describe("Input", () => {
  afterEach(() => {
    cleanup();
  });

  test("renders input element with no props", () => {
    const { getByRole } = render(<Input />);
    const input: HTMLElement = getByRole("textbox");

    expect(input).toBeInTheDocument();
  });

  test("renders input element with all props set", () => {
    const props: ComponentProps = {
      initialValue: "initial value",
      onClick: () => {},
      placeholder: "placeholder",
      className: "className",
      onChange: () => {},
      value: "value",
      readOnly: true,
      disabled: true,
      type: InputType.TEXT,
      onFocus: () => {},
      onBlur: () => {},
      dataTestId: "testid",
      tabIndex: 0,
      onEnterPress: () => {},
      error: "error",
      outerDivClassName: "outerDivClassName",
      autoFocus: true,
      disableSpellCheck: false,
    };

    const { getByRole } = render(<Input {...props} />);
    const input: HTMLElement = getByRole("textbox");

    expect(input).toBeInTheDocument();
  });

  test("calls onChange when input value changes", () => {
    const onChange: MockFunction = getJestMockFunction();
    const newValue: string = "new value";

    const { getByRole } = render(<Input {...{ onChange }} />);
    const input: HTMLElement = getByRole("textbox");
    fireEvent.change(input, { target: { value: newValue } });

    expect(onChange).toHaveBeenCalledWith(newValue);
  });

  test("changes input value on input", () => {
    const newValue: string = "new value";

    const { getByRole } = render(<Input />);
    const input: HTMLElement = getByRole("textbox");
    fireEvent.change(input, { target: { value: newValue } });

    expect(screen.getByDisplayValue(newValue)).toBeInTheDocument();
  });

  test("calls onClick when input is clicked", () => {
    const onClick: MockFunction = getJestMockFunction();

    const { getByRole } = render(<Input {...{ onClick }} />);
    const input: HTMLElement = getByRole("textbox");
    fireEvent.click(input);

    expect(onClick).toHaveBeenCalled();
  });

  test("calls onFocus when input is focused", () => {
    const onFocus: MockFunction = getJestMockFunction();

    const { getByRole } = render(<Input {...{ onFocus }} />);
    const input: HTMLElement = getByRole("textbox");
    fireEvent.focus(input);

    expect(onFocus).toHaveBeenCalled();
  });

  test("calls onBlur when input loses focus", () => {
    const onBlur: MockFunction = getJestMockFunction();

    const { getByRole } = render(<Input {...{ onBlur }} />);
    const input: HTMLElement = getByRole("textbox");
    fireEvent.blur(input);

    expect(onBlur).toHaveBeenCalled();
  });

  test("calls onEnterPress when Enter key is pressed", () => {
    const onEnterPress: MockFunction = getJestMockFunction();

    const { getByRole } = render(<Input {...{ onEnterPress }} />);
    const input: HTMLElement = getByRole("textbox");
    fireEvent.keyDown(input, { key: "Enter", code: "Enter" });

    expect(onEnterPress).toHaveBeenCalled();
  });

  test("sets initialValue", () => {
    const initialValue: string = "initial value";
    render(<Input {...{ initialValue }} />);

    expect(screen.getByDisplayValue(initialValue)).toBeInTheDocument();
  });

  test("sets value", () => {
    const value: string = "value";
    render(<Input {...{ value }} />);

    expect(screen.getByDisplayValue(value)).toBeInTheDocument();
  });

  test("value overrides initialValue", () => {
    const value: string = "value";
    const initialValue: string = "initial value";

    render(<Input {...{ value, initialValue }} />);

    expect(screen.getByDisplayValue(value)).toBeInTheDocument();
  });

  test("updates input when value changes", () => {
    const value: string = "value";
    const { rerender } = render(<Input {...{ value }} />);

    const newValue: string = "new value";
    rerender(<Input {...{ value: newValue }} />);

    expect(screen.getByDisplayValue(newValue)).toBeInTheDocument();
  });

  /*
   * The SLO burn rate form's Incident Title mounted blank and filled its
   * default template in a task later. A fill that selected the blank field and
   * then inserted its text on either side of that task put the text after the
   * default: "SLO burn rate: {{sloName}} — {{ruleName}}Coordinate response
   * for {{sloName}}". A person clicking into the field as the step appeared
   * got the same.
   */
  test("shows initialValue in the commit that mounts it", () => {
    expect(
      readValueAtMount(
        <Input initialValue="SLO burn rate: {{sloName}} — {{ruleName}}" />,
      ),
    ).toEqual(["SLO burn rate: {{sloName}} — {{ruleName}}"]);
  });

  test("shows value over initialValue in the commit that mounts it", () => {
    expect(
      readValueAtMount(<Input value="value" initialValue="initial value" />),
    ).toEqual(["value"]);
  });

  test("shows a date in the commit that mounts it", () => {
    expect(
      readValueAtMount(
        <Input type={InputType.DATE} initialValue="2023-04-22T00:00:00" />,
      ),
    ).toEqual(["2023-04-22"]);
  });

  test("mounts empty when it has no value", () => {
    expect(readValueAtMount(<Input placeholder="placeholder" />)).toEqual([""]);
  });

  test("follows an initialValue that arrives after mounting", () => {
    const { rerender } = render(<Input initialValue="" />);

    rerender(<Input initialValue="loaded later" />);

    expect(screen.getByDisplayValue("loaded later")).toBeInTheDocument();
  });

  test("resets input to initialValue when value changes to empty string", () => {
    const value: string = "value";
    const initialValue: string = "initial value";

    const { rerender } = render(<Input {...{ value, initialValue }} />);

    const newValue: string = "";
    rerender(<Input {...{ value: newValue, initialValue }} />);

    expect(screen.getByDisplayValue(initialValue)).toBeInTheDocument();
  });

  test("sets placeholder attribute", () => {
    const placeholder: string = "placeholder";
    render(<Input {...{ placeholder }} />);

    expect(screen.getByPlaceholderText(placeholder)).toBeInTheDocument();
  });

  test("sets className", () => {
    const className: string = "className";
    const { getByRole } = render(<Input {...{ className }} />);
    const input: HTMLElement = getByRole("textbox");

    // What is typed still reads the way it is written (TypedTextDirection).
    expect(Array.from(input.classList.values())).toEqual([
      className,
      ...TYPED_TEXT_READS_ITS_OWN_WAY_CLASS_NAME.split(" "),
    ]);
  });

  test("sets default className", () => {
    const { getByRole } = render(<Input />);
    const input: HTMLElement = getByRole("textbox");

    expect(input.classList.length).toBeGreaterThan(0);
  });

  test("sets readonly attribute when readOnly is true", () => {
    const { getByRole } = render(<Input readOnly={true} />);
    const input: HTMLElement = getByRole("textbox");

    expect(input).toHaveAttribute("readonly");
  });

  test("sets readonly attribute when disabled is true", () => {
    const { getByRole } = render(<Input disabled={true} />);
    const input: HTMLElement = getByRole("textbox");

    expect(input).toHaveAttribute("readonly");
  });

  test("uses local date time string for datetime-local type", () => {
    const dateTime: string = "2023-04-22";
    const dataTestId: string = "testid";

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={dateTime}
        dataTestId={dataTestId}
      />,
    );

    expect(screen.getByTestId<HTMLInputElement>(dataTestId).value).toBe(
      "2023-04-22T00:00",
    );
  });

  test("sets step attribute to 1 for datetime-local when showSecondsForDateTime is true", () => {
    const dataTestId: string = "testid";

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        showSecondsForDateTime={true}
        dataTestId={dataTestId}
      />,
    );

    expect(screen.getByTestId<HTMLInputElement>(dataTestId)).toHaveAttribute(
      "step",
      "1",
    );
  });

  test("does not set step attribute for datetime-local when showSecondsForDateTime is false", () => {
    const dataTestId: string = "testid";

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        showSecondsForDateTime={false}
        dataTestId={dataTestId}
      />,
    );

    expect(
      screen.getByTestId<HTMLInputElement>(dataTestId),
    ).not.toHaveAttribute("step");
  });

  test("uses YYYY-MM-DD for date type", () => {
    const date: string = "2023-04-22T00:00:00";
    const dataTestId: string = "testid";

    render(
      <Input type={InputType.DATE} value={date} dataTestId={dataTestId} />,
    );

    expect(screen.getByTestId<HTMLInputElement>(dataTestId).value).toBe(
      "2023-04-22",
    );
  });

  test("sets dataTestId", () => {
    const dataTestId: string = "testid";
    const { getByTestId } = render(<Input {...{ dataTestId }} />);

    expect(getByTestId(dataTestId)).toBeInTheDocument();
  });

  test("asks a phone for the keyboard its inputMode names, and for none unless asked", () => {
    const { getByRole, unmount } = render(<Input inputMode="numeric" />);
    const input: HTMLElement = getByRole("textbox");

    // A number typed as text: the keys of a number, and what is typed kept.
    expect(input).toHaveAttribute("inputmode", "numeric");
    expect(input).toHaveAttribute("type", "text");

    unmount();
    render(<Input />);
    expect(screen.getByRole("textbox")).not.toHaveAttribute("inputmode");
  });

  test("sets tabIndex", () => {
    const tabIndex: number = 0;
    const { getByRole } = render(<Input {...{ tabIndex }} />);
    const input: HTMLElement = getByRole("textbox");

    expect(input).toHaveAttribute("tabindex", tabIndex.toString());
  });

  test("displays error message", () => {
    const error: string = "error";
    const errorTestId: string = "error-message";

    render(<Input {...{ error }} />);

    expect(screen.getByTestId(errorTestId)).toBeInTheDocument();
    expect(screen.getByText(error)).toBeInTheDocument();
  });

  /*
   * Every Input's error message had the same fixed id, so on a form with
   * several fields in error each field was described by the first one's
   * message -- "Your Email" read out as "Title is required.".
   */
  test("describes each input by its own error message", () => {
    render(
      <>
        <Input error="Title is required." dataTestId="title" />
        <Input error="Your Email is required." dataTestId="email" />
      </>,
    );
    const title: HTMLElement = screen.getByTestId("title");
    const email: HTMLElement = screen.getByTestId("email");

    expect(title).toHaveAccessibleDescription("Title is required.");
    expect(email).toHaveAccessibleDescription("Your Email is required.");
    expect(title.getAttribute("aria-describedby")).not.toBe(
      email.getAttribute("aria-describedby"),
    );
    expect(screen.getAllByRole("alert")).toHaveLength(2);
  });

  test("keeps the caller's own description when it has no error", () => {
    render(<Input ariaDescribedby="picker-message" dataTestId="field" />);

    expect(screen.getByTestId("field").getAttribute("aria-describedby")).toBe(
      "picker-message",
    );
  });

  test("displays error icon", () => {
    const error: string = "error";

    const { container } = render(<Input {...{ error }} />);

    // The error icon renders an inline <svg> (no role="icon"; WCAG 4.1.2).
    expect(container.querySelector("svg")).not.toBeNull();
  });

  test("sets error style if error exists", () => {
    const error: string = "error";

    const { getByRole } = render(<Input {...{ error }} />);
    const input: HTMLElement = getByRole("textbox");

    const errorInputClass: string = "border-red-300";
    expect(input).toHaveClass(errorInputClass);
  });

  /*
   * A number whose unit sits beside it says why it was refused under both,
   * so it hands the Input ariaInvalid alone. Its box stayed grey, and a
   * reader of three numbers side by side had to read the line under them
   * to find the refused one (#6520): the box is drawn refused, as with
   * error, without the error's icon and line, which the field draws
   * elsewhere.
   */
  describe("ariaInvalid alone", () => {
    test("draws the refused box: the red border, words and focus ring an error has", () => {
      render(<Input ariaInvalid={true} dataTestId="days" />);
      const input: HTMLElement = screen.getByTestId("days");

      expect(input).toHaveClass(...INPUT_REFUSED_CLASS_NAME.split(" "));
      expect(input).toHaveAttribute("aria-invalid", "true");
    });

    test("is the same box an error draws", () => {
      render(
        <>
          <Input ariaInvalid={true} dataTestId="refused" />
          <Input error="Enter a number." dataTestId="explained" />
        </>,
      );
      const refused: Array<string> = Array.from(
        screen.getByTestId("refused").classList,
      );
      const explained: Array<string> = Array.from(
        screen.getByTestId("explained").classList,
      );

      for (const className of INPUT_REFUSED_CLASS_NAME.split(" ")) {
        expect(refused).toContain(className);
        expect(explained).toContain(className);
      }
    });

    test("adds no message and no icon: the field draws its own", () => {
      const { container } = render(
        <Input ariaInvalid={true} ariaDescribedby="days-error" />,
      );
      const input: HTMLElement = screen.getByRole("textbox");

      expect(screen.queryByRole("alert")).toBeNull();
      expect(screen.queryByTestId("error-message")).toBeNull();
      expect(container.querySelector("svg")).toBeNull();
      // No room kept at the end for an icon that is not drawn.
      expect(input).toHaveClass("pr-3");
      expect(input).not.toHaveClass("pr-10");
      // A screen reader hears the field's own message, and only it.
      expect(input.getAttribute("aria-describedby")).toBe("days-error");
    });

    test("keeps a caller's own classes, and draws the refused box over them", () => {
      render(
        <Input
          ariaInvalid={true}
          className="block w-full rounded-md border"
          dataTestId="custom"
        />,
      );
      const input: HTMLElement = screen.getByTestId("custom");

      expect(input).toHaveClass("block", "w-full", "rounded-md", "border");
      expect(input).toHaveClass(...INPUT_REFUSED_CLASS_NAME.split(" "));
      expect(input).not.toHaveClass("pr-10");
    });

    test("a value with nothing wrong keeps the grey box", () => {
      render(<Input ariaInvalid={false} dataTestId="fine" />);
      const input: HTMLElement = screen.getByTestId("fine");

      expect(input).toHaveClass("border-gray-300");
      for (const className of INPUT_REFUSED_CLASS_NAME.split(" ")) {
        if (className !== "focus:outline-none") {
          expect(input).not.toHaveClass(className);
        }
      }
      expect(input).not.toHaveAttribute("aria-invalid");
    });
  });

  test("sets outerDivClassName", () => {
    const outerDivClassName: string = "outerDivClassName";

    const { getByRole } = render(<Input {...{ outerDivClassName }} />);

    expect(getByRole("textbox").closest("div")).toHaveClass(outerDivClassName);
  });

  test("sets default outerDivClassName", () => {
    const { getByRole } = render(<Input />);

    expect(
      getByRole("textbox").closest("div")?.classList.length,
    ).toBeGreaterThan(0);
  });

  test("sets autofocus", () => {
    const { getByRole } = render(<Input autoFocus={true} />);

    expect(getByRole("textbox")).toHaveFocus();
  });

  test("moves focus into the input when autoFocus is set even if a trigger button currently holds focus", () => {
    const trigger: HTMLButtonElement = document.createElement("button");
    trigger.textContent = "Open search";
    document.body.appendChild(trigger);
    trigger.focus();

    try {
      expect(trigger).toHaveFocus();
      const { getByRole } = render(<Input autoFocus={true} />);
      expect(getByRole("textbox")).toHaveFocus();
    } finally {
      trigger.remove();
    }
  });

  test("enables spellcheck by default", () => {
    const { getByRole } = render(<Input />);
    const input: HTMLElement = getByRole("textbox");

    expect(input).toHaveAttribute("spellcheck", "true");
  });

  test("disables spellcheck when disableSpellCheck is true", () => {
    const { getByRole } = render(<Input disableSpellCheck={true} />);
    const input: HTMLElement = getByRole("textbox");

    expect(input).toHaveAttribute("spellcheck", "false");
  });

  test("enables spellcheck when disableSpellCheck is false", () => {
    const { getByRole } = render(<Input disableSpellCheck={false} />);
    const input: HTMLElement = getByRole("textbox");

    expect(input).toHaveAttribute("spellcheck", "true");
  });

  /*
   * A box that fills a column of limited length takes no more than it keeps
   * (a security case's new task: 500 characters), so the browser stops the
   * typing rather than the save refusing it.
   */
  test("takes at most maxLength characters when given one, and has no limit otherwise", () => {
    const { getByRole, rerender } = render(<Input maxLength={500} />);

    expect(getByRole("textbox")).toHaveAttribute("maxLength", "500");

    rerender(<Input />);

    expect(getByRole("textbox")).not.toHaveAttribute("maxLength");
  });
});
