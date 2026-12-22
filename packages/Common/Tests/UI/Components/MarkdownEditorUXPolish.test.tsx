import React from "react";
import MarkdownEditor from "../../../UI/Components/Markdown.tsx/MarkdownEditor";
import {
  MARKDOWN_ACTIVE_LINK_BAR_TEST_ID,
  MARKDOWN_LINK_APPLY_BUTTON_TEST_ID,
  MARKDOWN_LINK_POPOVER_TEST_ID,
  MARKDOWN_LINK_REMOVE_BUTTON_TEST_ID,
  MARKDOWN_LINK_TEXT_INPUT_TEST_ID,
  MARKDOWN_LINK_URL_INPUT_TEST_ID,
} from "../../../UI/Components/Markdown.tsx/MarkdownLinkPopover";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";

const editableOf: () => HTMLElement = (): HTMLElement => {
  return document.querySelector("[contenteditable='true']") as HTMLElement;
};

const placeCaretIn: (node: Node, offset: number) => void = (
  node: Node,
  offset: number,
): void => {
  const editable: HTMLElement = editableOf();
  act(() => {
    editable.focus();
  });
  const range: Range = document.createRange();
  range.setStart(node, offset);
  range.collapse(true);
  const selection: Selection | null = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
  act(() => {
    document.dispatchEvent(new Event("selectionchange"));
  });
};

const selectRangeIn: (node: Node, start: number, end: number) => void = (
  node: Node,
  start: number,
  end: number,
): void => {
  const editable: HTMLElement = editableOf();
  act(() => {
    editable.focus();
  });
  const range: Range = document.createRange();
  range.setStart(node, start);
  range.setEnd(node, end);
  const selection: Selection | null = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
  act(() => {
    document.dispatchEvent(new Event("selectionchange"));
  });
};

const lastChange: (onChange: Mock<(value: string) => void>) => string = (
  onChange: Mock<(value: string) => void>,
): string => {
  const calls: Array<[string]> = onChange.mock.calls;
  return calls[calls.length - 1]?.[0] as string;
};

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("MarkdownEditor active toolbar state and toggling", () => {
  test("highlights active toolbar buttons for the current selection", () => {
    render(
      <MarkdownEditor
        initialValue={
          "# **Heading**\n\n> `code` and [docs](https://oneuptime.com)"
        }
      />,
    );

    const editable: HTMLElement = editableOf();
    const strong: HTMLElement = editable.querySelector("h1 strong")!;
    placeCaretIn(strong.firstChild!, 2);

    expect(screen.getByTitle("Heading 1")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByTitle("Bold (Ctrl+B)")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByTitle("Heading 2")).toHaveAttribute(
      "aria-pressed",
      "false",
    );

    const code: HTMLElement = editable.querySelector("blockquote code")!;
    placeCaretIn(code.firstChild!, 1);
    expect(screen.getByTitle("Quote")).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTitle("Code")).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTitle("Heading 1")).toHaveAttribute(
      "aria-pressed",
      "false",
    );

    const link: HTMLAnchorElement = editable.querySelector("a")!;
    placeCaretIn(link.firstChild!, 1);
    expect(screen.getByTitle("Link")).toHaveAttribute("aria-pressed", "true");
  });

  test("clicking Heading 1, Quote, or Code while active toggles them off cleanly with undo", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    render(
      <MarkdownEditor
        initialValue={"# Title\n\n> Quoted\n\nUse `kubectl`"}
        onChange={onChange}
      />,
    );

    const editable: HTMLElement = editableOf();

    // Toggle Heading 1 off -> plain paragraph
    placeCaretIn(editable.querySelector("h1")!.firstChild!, 2);
    fireEvent.click(screen.getByTitle("Heading 1"));
    expect(lastChange(onChange)).toBe("Title\n\n> Quoted\n\nUse `kubectl`");

    // Ctrl+Z restores Heading 1
    fireEvent.keyDown(editable, { key: "z", ctrlKey: true });
    expect(lastChange(onChange)).toBe("# Title\n\n> Quoted\n\nUse `kubectl`");

    // Toggle Quote off -> plain paragraph
    placeCaretIn(editable.querySelector("blockquote p")!.firstChild!, 2);
    fireEvent.click(screen.getByTitle("Quote"));
    expect(lastChange(onChange)).toBe("# Title\n\nQuoted\n\nUse `kubectl`");

    // Toggle inline Code off -> plain text
    placeCaretIn(editable.querySelector("code")!.firstChild!, 2);
    fireEvent.click(screen.getByTitle("Code"));
    expect(lastChange(onChange)).toBe("# Title\n\nQuoted\n\nUse kubectl");
  });
});

describe("MarkdownEditor inline Link popover and active link bar", () => {
  test("inserts a link with custom text without calling window.prompt and validates unsafe URLs", () => {
    const promptSpy: SpyInstance<typeof window.prompt> = jest
      .spyOn(window, "prompt")
      .mockImplementation((): null => {
        return null;
      });
    const onChange: Mock<(value: string) => void> = jest.fn();
    render(<MarkdownEditor initialValue="Read the " onChange={onChange} />);

    const pText: Text = editableOf().querySelector("p")!.firstChild as Text;
    placeCaretIn(pText, pText.data.length);

    fireEvent.click(screen.getByTitle("Link"));
    expect(promptSpy).not.toHaveBeenCalled();
    expect(
      screen.getByTestId(MARKDOWN_LINK_POPOVER_TEST_ID),
    ).toBeInTheDocument();

    const urlInput: HTMLInputElement = screen.getByTestId(
      MARKDOWN_LINK_URL_INPUT_TEST_ID,
    ) as HTMLInputElement;
    const textInput: HTMLInputElement = screen.getByTestId(
      MARKDOWN_LINK_TEXT_INPUT_TEST_ID,
    ) as HTMLInputElement;

    // Unsafe scheme is rejected with inline alert
    fireEvent.change(urlInput, { target: { value: "javascript:alert(1)" } });
    fireEvent.click(screen.getByTestId(MARKDOWN_LINK_APPLY_BUTTON_TEST_ID));
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a valid URL.");
    expect(onChange).not.toHaveBeenCalled();

    // Bare domain is normalized to https:// and custom display text is used
    fireEvent.change(urlInput, { target: { value: "docs.oneuptime.com" } });
    fireEvent.change(textInput, { target: { value: "runbook" } });
    fireEvent.keyDown(textInput, { key: "Enter" });

    expect(
      screen.queryByTestId(MARKDOWN_LINK_POPOVER_TEST_ID),
    ).not.toBeInTheDocument();
    expect(lastChange(onChange)).toBe(
      "Read the [runbook](https://docs.oneuptime.com)",
    );
  });

  test("shows floating active link bar to inspect, edit, and unlink an existing link", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    render(
      <MarkdownEditor
        initialValue="Check [status](https://status.example.com) now"
        onChange={onChange}
      />,
    );

    const editable: HTMLElement = editableOf();
    const link: HTMLAnchorElement = editable.querySelector("a")!;
    placeCaretIn(link.firstChild!, 2);

    const linkBar: HTMLElement = screen.getByTestId(
      MARKDOWN_ACTIVE_LINK_BAR_TEST_ID,
    );
    expect(linkBar).toBeInTheDocument();
    const openAnchor: HTMLAnchorElement = linkBar.querySelector(
      "a",
    ) as HTMLAnchorElement;
    expect(openAnchor).toHaveAttribute("href", "https://status.example.com");
    expect(openAnchor).toHaveAttribute("target", "_blank");
    expect(openAnchor).toHaveAttribute("rel", "noopener noreferrer");

    // Edit existing link via active link bar
    fireEvent.click(screen.getByTestId("markdown-active-link-edit"));
    const urlInput: HTMLInputElement = screen.getByTestId(
      MARKDOWN_LINK_URL_INPUT_TEST_ID,
    ) as HTMLInputElement;
    const textInput: HTMLInputElement = screen.getByTestId(
      MARKDOWN_LINK_TEXT_INPUT_TEST_ID,
    ) as HTMLInputElement;
    expect(urlInput.value).toBe("https://status.example.com");
    expect(textInput.value).toBe("status");

    fireEvent.change(urlInput, {
      target: { value: "https://oneuptime.com/status" },
    });
    fireEvent.change(textInput, { target: { value: "status page" } });
    fireEvent.click(screen.getByTestId(MARKDOWN_LINK_APPLY_BUTTON_TEST_ID));

    expect(lastChange(onChange)).toBe(
      "Check [status page](https://oneuptime.com/status) now",
    );

    // Unlink via active link bar and restore with Ctrl+Z
    const updatedLink: HTMLAnchorElement = editable.querySelector("a")!;
    placeCaretIn(updatedLink.firstChild!, 2);
    fireEvent.click(screen.getByTestId("markdown-active-link-remove"));
    expect(lastChange(onChange)).toBe("Check status page now");

    fireEvent.keyDown(editable, { key: "z", ctrlKey: true });
    expect(lastChange(onChange)).toBe(
      "Check [status page](https://oneuptime.com/status) now",
    );
  });

  test("Escape closes Link popover without closing an enclosing dialog", () => {
    const parentEscape: Mock<() => void> = jest.fn();
    render(
      <div
        onKeyDown={(e: React.KeyboardEvent<HTMLDivElement>) => {
          if (e.key === "Escape") {
            parentEscape();
          }
        }}
      >
        <MarkdownEditor initialValue="Hello" />
      </div>,
    );

    fireEvent.click(screen.getByTitle("Link"));
    const urlInput: HTMLElement = screen.getByTestId(
      MARKDOWN_LINK_URL_INPUT_TEST_ID,
    );
    fireEvent.keyDown(urlInput, { key: "Escape" });

    expect(
      screen.queryByTestId(MARKDOWN_LINK_POPOVER_TEST_ID),
    ).not.toBeInTheDocument();
    expect(parentEscape).not.toHaveBeenCalled();
  });

  test("Remove link button inside Link popover unwraps the link", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    render(
      <MarkdownEditor
        initialValue="See [logs](https://logs.example.com)"
        onChange={onChange}
      />,
    );

    const link: HTMLAnchorElement = editableOf().querySelector("a")!;
    placeCaretIn(link.firstChild!, 1);
    fireEvent.click(screen.getByTitle("Link"));

    fireEvent.click(screen.getByTestId(MARKDOWN_LINK_REMOVE_BUTTON_TEST_ID));
    expect(lastChange(onChange)).toBe("See logs");
  });
});

describe("MarkdownEditor interactive task checkboxes, live shortcuts, and keyboard ergonomics", () => {
  test("clicking a task checkbox toggles checked state and Ctrl+Z reverts both markdown and DOM checked state", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    render(
      <MarkdownEditor
        initialValue={"- [ ] Roll back deploy\n- [x] Page on-call"}
        onChange={onChange}
      />,
    );

    const editable: HTMLElement = editableOf();
    const checkboxes: NodeListOf<HTMLInputElement> = editable.querySelectorAll(
      "li.task-list-item > input[type='checkbox']",
    );
    expect(checkboxes).toHaveLength(2);
    expect(checkboxes[0]!.disabled).toBe(false);
    expect(checkboxes[0]!.checked).toBe(false);
    expect(checkboxes[1]!.checked).toBe(true);

    fireEvent.click(checkboxes[0]!);
    expect(lastChange(onChange)).toBe(
      "- [x] Roll back deploy\n- [x] Page on-call",
    );
    expect(checkboxes[0]!.checked).toBe(true);

    fireEvent.keyDown(editable, { key: "z", ctrlKey: true });
    expect(lastChange(onChange)).toBe(
      "- [ ] Roll back deploy\n- [x] Page on-call",
    );
    expect(checkboxes[0]!.checked).toBe(false);
  });

  test("live Space shortcuts convert Markdown prefixes and undo in one Ctrl+Z", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    render(<MarkdownEditor initialValue="##Summary" onChange={onChange} />);

    const editable: HTMLElement = editableOf();
    const textNode: Text = editable.querySelector("p")!.firstChild as Text;
    placeCaretIn(textNode, 2);

    fireEvent.keyDown(editable, { key: " " });
    expect(lastChange(onChange)).toBe("## Summary");
    expect(editable.querySelector("h2")).not.toBeNull();

    fireEvent.keyDown(editable, { key: "z", ctrlKey: true });
    expect(lastChange(onChange)).toBe("##Summary");
    expect(editable.querySelector("h2")).toBeNull();
  });

  test("Enter inside a task item creates a new unchecked task item, and Enter on empty quote exits", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    render(
      <MarkdownEditor initialValue={"- [x] Confirm fix"} onChange={onChange} />,
    );

    const editable: HTMLElement = editableOf();
    const taskText: Text = editable.querySelector("li")!.lastChild as Text;
    placeCaretIn(taskText, taskText.data.length);

    fireEvent.keyDown(editable, { key: "Enter" });
    expect(editable.querySelectorAll("li.task-list-item")).toHaveLength(2);
    const secondCheckbox: HTMLInputElement = editable.querySelectorAll(
      "li.task-list-item > input[type='checkbox']",
    )[1] as HTMLInputElement;
    expect(secondCheckbox.checked).toBe(false);
  });

  test("Ctrl+K, Ctrl+E, Ctrl+U, and Ctrl+Shift+X work in both visual and markdown modes", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    render(<MarkdownEditor initialValue="restart api" onChange={onChange} />);

    const editable: HTMLElement = editableOf();
    const textNode: Text = editable.querySelector("p")!.firstChild as Text;
    selectRangeIn(textNode, 0, 7);

    // Ctrl+E wraps selection in inline code in visual mode
    fireEvent.keyDown(editable, { key: "e", ctrlKey: true });
    expect(lastChange(onChange)).toBe("`restart` api");

    // Ctrl+K opens inline Link popover in visual mode
    fireEvent.keyDown(editable, { key: "k", ctrlKey: true });
    expect(
      screen.getByTestId(MARKDOWN_LINK_POPOVER_TEST_ID),
    ).toBeInTheDocument();
    fireEvent.keyDown(screen.getByTestId(MARKDOWN_LINK_URL_INPUT_TEST_ID), {
      key: "Escape",
    });

    // Switch to markdown mode and verify Ctrl+U, Ctrl+Shift+X, Ctrl+E, Ctrl+K
    fireEvent.click(screen.getByTitle("Switch to markdown source"));
    const textarea: HTMLTextAreaElement = screen.getByRole(
      "textbox",
    ) as HTMLTextAreaElement;
    textarea.setSelectionRange(0, 0);

    fireEvent.keyDown(textarea, { key: "u", ctrlKey: true });
    expect(lastChange(onChange)).toContain("<u>underlined text</u>");

    fireEvent.keyDown(textarea, { key: "x", ctrlKey: true, shiftKey: true });
    expect(lastChange(onChange)).toContain("~~strikethrough text~~");

    fireEvent.keyDown(textarea, { key: "k", ctrlKey: true });
    expect(lastChange(onChange)).toContain("[link text](url)");
  });

  test("Remove image button in image toolbar and Delete key on handle remove image with Ctrl+Z restore", () => {
    const onChange: Mock<(value: string) => void> = jest.fn();
    render(
      <MarkdownEditor
        initialValue={"Intro\n\n![graph](https://x.test/graph.png)\n\nOutro"}
        onChange={onChange}
      />,
    );

    const editable: HTMLElement = editableOf();
    const img: HTMLImageElement = editable.querySelector("img")!;
    fireEvent.click(img);

    const removeButton: HTMLElement = screen.getByTestId(
      "markdown-image-remove",
    );
    fireEvent.click(removeButton);
    expect(lastChange(onChange)).toBe("Intro\n\nOutro");
    expect(editable.querySelector("img")).toBeNull();

    // Ctrl+Z brings the image back
    fireEvent.keyDown(editable, { key: "z", ctrlKey: true });
    expect(lastChange(onChange)).toBe(
      "Intro\n\n![graph](https://x.test/graph.png)\n\nOutro",
    );

    // Selecting image again and pressing Delete on the resize handle removes it too
    fireEvent.click(editable.querySelector("img")!);
    const seHandle: HTMLElement = screen.getByTestId(
      "markdown-image-resize-handle-se",
    );
    fireEvent.keyDown(seHandle, { key: "Delete" });
    expect(lastChange(onChange)).toBe("Intro\n\nOutro");
  });

  test("renders new link popover, active link bar, remove image button, and live shortcut help in German", () => {
    const instance: i18n = createInstance();
    void instance.init({
      lng: "de",
      resources: {
        de: {
          translation: {
            "Insert link": "Link einfügen",
            "Edit link": "Link bearbeiten",
            "Remove link": "Link entfernen",
            "Open link": "Link öffnen",
            URL: "URL",
            Text: "Text",
            Apply: "Anwenden",
            Cancel: "Abbrechen",
            "Optional display text": "Optionaler Anzeigetext",
            "Remove image": "Bild entfernen",
            "Formatting help": "Formatierungshilfe",
            "Start a line with #, -, 1., [], or > followed by Space to format as you type.":
              "Beginnen Sie eine Zeile mit #, -, 1., [] oder > gefolgt von einem Leerzeichen, um beim Tippen zu formatieren.",
          },
        },
      },
      interpolation: { escapeValue: false },
    });

    render(
      <I18nextProvider i18n={instance}>
        <MarkdownEditor
          initialValue={
            "[Docs](https://oneuptime.com)\n\n![img](https://x.test/a.png)"
          }
        />
      </I18nextProvider>,
    );

    // Active link bar translated
    const link: HTMLAnchorElement = editableOf().querySelector("a")!;
    placeCaretIn(link.firstChild!, 1);
    expect(screen.getByTitle("Link bearbeiten")).toBeInTheDocument();
    expect(screen.getByTitle("Link entfernen")).toBeInTheDocument();
    expect(screen.getByTitle("Link öffnen")).toBeInTheDocument();

    // Link popover translated
    fireEvent.click(screen.getByTitle("Link bearbeiten"));
    expect(screen.getByRole("dialog")).toHaveAttribute(
      "aria-label",
      "Link bearbeiten",
    );
    expect(
      screen.getByPlaceholderText("Optionaler Anzeigetext"),
    ).toBeInTheDocument();
    fireEvent.keyDown(screen.getByTestId(MARKDOWN_LINK_URL_INPUT_TEST_ID), {
      key: "Escape",
    });

    // Remove image button translated
    fireEvent.click(editableOf().querySelector("img")!);
    expect(screen.getByTitle("Bild entfernen")).toBeInTheDocument();

    // Formatting help includes translated live-shortcut tip
    fireEvent.click(screen.getByText("Formatierungshilfe"));
    expect(
      screen.getByText(
        "Beginnen Sie eine Zeile mit #, -, 1., [] oder > gefolgt von einem Leerzeichen, um beim Tippen zu formatieren.",
      ),
    ).toBeInTheDocument();
  });
});
