import { afterEach, describe, expect, test } from "@jest/globals";
import {
  ActiveMarkdownFormats,
  EMPTY_ACTIVE_MARKDOWN_FORMATS,
  applyLiveMarkdownShortcut,
  enableTaskCheckboxesInHtml,
  getActiveMarkdownFormats,
  getAnchorAtSelection,
  getInlineCodeAtSelection,
  handleEditableBackspaceKey,
  handleEditableEnterKey,
  isSafePreviewHref,
  isSameActiveMarkdownFormats,
  normalizeLinkUrl,
  removeImageInEditable,
  toggleOffActiveBlockInEditable,
  toggleTaskCheckboxElement,
  unwrapElementInEditable,
} from "../../../UI/Components/Markdown.tsx/MarkdownEditorEnhancements";
import MarkdownEditorHistory from "../../../UI/Components/Markdown.tsx/MarkdownEditorHistory";
import { htmlToMarkdown } from "../../../UI/Components/Markdown.tsx/MarkdownConverters";

const mountEditable: (html: string) => HTMLDivElement = (
  html: string,
): HTMLDivElement => {
  const div: HTMLDivElement = document.createElement("div");
  div.contentEditable = "true";
  div.innerHTML = html;
  document.body.appendChild(div);
  return div;
};

const setCaret: (node: Node, offset: number) => void = (
  node: Node,
  offset: number,
): void => {
  const range: Range = document.createRange();
  range.setStart(node, offset);
  range.collapse(true);
  const selection: Selection | null = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
};

afterEach(() => {
  document.body.innerHTML = "";
  window.getSelection()?.removeAllRanges();
});

describe("normalizeLinkUrl and isSafePreviewHref", () => {
  test("accepts standard safe URLs verbatim", () => {
    expect(normalizeLinkUrl("https://oneuptime.com/docs")).toBe(
      "https://oneuptime.com/docs",
    );
    expect(normalizeLinkUrl("  http://example.test/path?q=1#top  ")).toBe(
      "http://example.test/path?q=1#top",
    );
    expect(normalizeLinkUrl("mailto:oncall@example.com")).toBe(
      "mailto:oncall@example.com",
    );
    expect(normalizeLinkUrl("tel:+15551234567")).toBe("tel:+15551234567");
    expect(normalizeLinkUrl("/dashboard/incidents")).toBe(
      "/dashboard/incidents",
    );
    expect(normalizeLinkUrl("#timeline")).toBe("#timeline");
  });

  test("prepends https:// to bare domains", () => {
    expect(normalizeLinkUrl("oneuptime.com")).toBe("https://oneuptime.com");
    expect(normalizeLinkUrl("docs.oneuptime.com/guides")).toBe(
      "https://docs.oneuptime.com/guides",
    );
    expect(normalizeLinkUrl("www.example.org")).toBe("https://www.example.org");
  });

  test("rejects empty strings and dangerous schemes", () => {
    expect(normalizeLinkUrl("")).toBeNull();
    expect(normalizeLinkUrl("   ")).toBeNull();
    expect(normalizeLinkUrl("javascript:alert(1)")).toBeNull();
    expect(normalizeLinkUrl("JaVaScRiPt:alert(1)")).toBeNull();
    expect(normalizeLinkUrl("java\tscript:alert(1)")).toBeNull();
    expect(normalizeLinkUrl("vbscript:msgbox(1)")).toBeNull();
    expect(
      normalizeLinkUrl("data:text/html,<script>alert(1)</script>"),
    ).toBeNull();
  });

  test("isSafePreviewHref matches safe external/relative links only", () => {
    expect(isSafePreviewHref("https://oneuptime.com")).toBe(true);
    expect(isSafePreviewHref("http://localhost:3000")).toBe(true);
    expect(isSafePreviewHref("mailto:team@example.com")).toBe(true);
    expect(isSafePreviewHref("/incidents/1")).toBe(true);
    expect(isSafePreviewHref("#summary")).toBe(true);
    expect(isSafePreviewHref("javascript:alert(1)")).toBe(false);
    expect(isSafePreviewHref("data:text/html,hi")).toBe(false);
    expect(isSafePreviewHref("")).toBe(false);
  });
});

describe("getActiveMarkdownFormats and getAnchorAtSelection", () => {
  test("detects nested inline and block formatting at the caret", () => {
    const editable: HTMLDivElement = mountEditable(
      '<h1><strong><em>Title</em></strong></h1><blockquote><p><a href="https://x.test">link</a> and <code>inline</code></p></blockquote><pre><code>const x = 1;</code></pre>',
    );

    const titleText: Node = editable.querySelector("em")!.firstChild!;
    setCaret(titleText, 2);
    const headingFormats: ActiveMarkdownFormats =
      getActiveMarkdownFormats(editable);
    expect(headingFormats.heading1).toBe(true);
    expect(headingFormats.bold).toBe(true);
    expect(headingFormats.italic).toBe(true);
    expect(headingFormats.heading2).toBe(false);

    const linkEl: HTMLAnchorElement = editable.querySelector("a")!;
    setCaret(linkEl.firstChild!, 1);
    const linkFormats: ActiveMarkdownFormats =
      getActiveMarkdownFormats(editable);
    expect(linkFormats.quote).toBe(true);
    expect(linkFormats.link).toBe(true);
    expect(linkFormats.code).toBe(false);
    expect(getAnchorAtSelection(editable)).toBe(linkEl);

    const inlineCode: HTMLElement = editable.querySelector("p code")!;
    setCaret(inlineCode.firstChild!, 2);
    const codeFormats: ActiveMarkdownFormats =
      getActiveMarkdownFormats(editable);
    expect(codeFormats.code).toBe(true);
    expect(codeFormats.codeBlock).toBe(false);
    expect(getInlineCodeAtSelection(editable)).toBe(inlineCode);

    const preCode: HTMLElement = editable.querySelector("pre code")!;
    setCaret(preCode.firstChild!, 3);
    const preFormats: ActiveMarkdownFormats =
      getActiveMarkdownFormats(editable);
    expect(preFormats.codeBlock).toBe(true);
    expect(preFormats.code).toBe(false);
    expect(getInlineCodeAtSelection(editable)).toBeNull();
  });

  test("distinguishes task lists from unordered and ordered lists", () => {
    const editable: HTMLDivElement = mountEditable(
      '<ul class="task-list"><li class="task-list-item"><input type="checkbox"> Ship</li></ul><ul><li>Bullet</li></ul><ol><li>First</li></ol>',
    );

    const taskText: Node =
      editable.querySelector(".task-list-item")!.lastChild!;
    setCaret(taskText, 2);
    const taskFormats: ActiveMarkdownFormats =
      getActiveMarkdownFormats(editable);
    expect(taskFormats.taskList).toBe(true);
    expect(taskFormats.unorderedList).toBe(false);
    expect(taskFormats.orderedList).toBe(false);

    const bulletText: Node = editable
      .querySelectorAll("ul")[1]!
      .querySelector("li")!.firstChild!;
    setCaret(bulletText, 1);
    const bulletFormats: ActiveMarkdownFormats =
      getActiveMarkdownFormats(editable);
    expect(bulletFormats.unorderedList).toBe(true);
    expect(bulletFormats.taskList).toBe(false);

    const orderedText: Node = editable.querySelector("ol li")!.firstChild!;
    setCaret(orderedText, 1);
    const orderedFormats: ActiveMarkdownFormats =
      getActiveMarkdownFormats(editable);
    expect(orderedFormats.orderedList).toBe(true);
    expect(orderedFormats.unorderedList).toBe(false);
  });

  test("returns empty formats when selection is outside the editor", () => {
    const editable: HTMLDivElement = mountEditable(
      "<p><strong>Inside</strong></p>",
    );
    const outside: HTMLParagraphElement = document.createElement("p");
    outside.textContent = "Outside";
    document.body.appendChild(outside);
    setCaret(outside.firstChild!, 1);

    expect(
      isSameActiveMarkdownFormats(
        getActiveMarkdownFormats(editable),
        EMPTY_ACTIVE_MARKDOWN_FORMATS,
      ),
    ).toBe(true);
    expect(getAnchorAtSelection(editable)).toBeNull();
  });
});

describe("toggleOffActiveBlockInEditable and unwrapElementInEditable", () => {
  test("toggles H1 back to a normal paragraph and undoes cleanly", () => {
    const editable: HTMLDivElement = mountEditable("<h1>Postmortem</h1>");
    const history: MarkdownEditorHistory = new MarkdownEditorHistory();
    setCaret(editable.querySelector("h1")!.firstChild!, 4);

    const changed: boolean = history.record(editable, (): boolean => {
      return toggleOffActiveBlockInEditable(editable, "h1");
    });
    expect(changed).toBe(true);
    expect(editable.innerHTML).toBe("<p>Postmortem</p>");

    expect(history.undo(editable)).toBe(true);
    expect(editable.innerHTML).toBe("<h1>Postmortem</h1>");
  });

  test("unwraps blockquote back to paragraph and undoes cleanly", () => {
    const editable: HTMLDivElement = mountEditable(
      "<blockquote><p>Root cause identified</p></blockquote>",
    );
    const history: MarkdownEditorHistory = new MarkdownEditorHistory();
    setCaret(editable.querySelector("p")!.firstChild!, 3);

    const changed: boolean = history.record(editable, (): boolean => {
      return toggleOffActiveBlockInEditable(editable, "blockquote");
    });
    expect(changed).toBe(true);
    expect(editable.innerHTML).toBe("<p>Root cause identified</p>");

    expect(history.undo(editable)).toBe(true);
    expect(editable.innerHTML).toBe(
      "<blockquote><p>Root cause identified</p></blockquote>",
    );
  });

  test("unwraps inline code or anchor element and undoes cleanly", () => {
    const editable: HTMLDivElement = mountEditable(
      '<p>See <a href="https://x.test">runbook</a> now</p>',
    );
    const history: MarkdownEditorHistory = new MarkdownEditorHistory();
    const link: HTMLAnchorElement = editable.querySelector("a")!;

    const changed: boolean = history.record(editable, (): boolean => {
      return unwrapElementInEditable(editable, link);
    });
    expect(changed).toBe(true);
    expect(editable.innerHTML).toBe("<p>See runbook now</p>");

    expect(history.undo(editable)).toBe(true);
    expect(editable.innerHTML).toBe(
      '<p>See <a href="https://x.test">runbook</a> now</p>',
    );
  });
});

describe("applyLiveMarkdownShortcut", () => {
  test.each([
    {
      prefix: "#",
      expectedTag: "h1",
      expectedMd: "# Summary",
      trailing: "Summary",
    },
    {
      prefix: "##",
      expectedTag: "h2",
      expectedMd: "## Timeline",
      trailing: "Timeline",
    },
    {
      prefix: "###",
      expectedTag: "h3",
      expectedMd: "### Next steps",
      trailing: "Next steps",
    },
    {
      prefix: "-",
      expectedTag: "ul",
      expectedMd: "- Check logs",
      trailing: "Check logs",
    },
    {
      prefix: "*",
      expectedTag: "ul",
      expectedMd: "- Restart pod",
      trailing: "Restart pod",
    },
    {
      prefix: "1.",
      expectedTag: "ol",
      expectedMd: "1. First step",
      trailing: "First step",
    },
    {
      prefix: ">",
      expectedTag: "blockquote",
      expectedMd: "> Customer impact",
      trailing: "Customer impact",
    },
  ])(
    "converts $prefix + Space into <$expectedTag> preserving trailing text and undoes cleanly",
    ({
      prefix,
      expectedTag,
      expectedMd,
      trailing,
    }: {
      prefix: string;
      expectedTag: string;
      expectedMd: string;
      trailing: string;
    }) => {
      const editable: HTMLDivElement = mountEditable(
        `<p>${prefix}${trailing}</p>`,
      );
      const history: MarkdownEditorHistory = new MarkdownEditorHistory();
      const textNode: Text = editable.querySelector("p")!.firstChild as Text;
      setCaret(textNode, prefix.length);

      const applied: boolean = history.record(editable, (): boolean => {
        return applyLiveMarkdownShortcut(editable, " ");
      });
      expect(applied).toBe(true);
      expect(editable.querySelector(expectedTag)).not.toBeNull();
      expect(htmlToMarkdown(editable.innerHTML)).toBe(expectedMd);

      expect(history.undo(editable)).toBe(true);
      expect(editable.querySelector("p")?.textContent).toBe(
        `${prefix}${trailing}`,
      );
      expect(history.redo(editable)).toBe(true);
      expect(htmlToMarkdown(editable.innerHTML)).toBe(expectedMd);
    },
  );

  test("converts [], [ ], and [x] + Space into interactive task list items", () => {
    for (const [prefix, checked] of [
      ["[]", false],
      ["[ ]", false],
      ["[x]", true],
      ["[X]", true],
    ] as Array<[string, boolean]>) {
      document.body.innerHTML = "";
      const editable: HTMLDivElement = mountEditable(`<p>${prefix}Deploy</p>`);
      const history: MarkdownEditorHistory = new MarkdownEditorHistory();
      const textNode: Text = editable.querySelector("p")!.firstChild as Text;
      setCaret(textNode, prefix.length);

      const applied: boolean = history.record(editable, (): boolean => {
        return applyLiveMarkdownShortcut(editable, " ");
      });
      expect(applied).toBe(true);
      const checkbox: HTMLInputElement | null = editable.querySelector(
        "li.task-list-item > input[type='checkbox']",
      );
      expect(checkbox).not.toBeNull();
      expect(checkbox?.disabled).toBe(false);
      expect(checkbox?.checked).toBe(checked);
      expect(htmlToMarkdown(editable.innerHTML)).toBe(
        checked ? "- [x] Deploy" : "- [ ] Deploy",
      );

      expect(history.undo(editable)).toBe(true);
      expect(editable.innerHTML).toBe(`<p>${prefix}Deploy</p>`);
    }
  });

  test("converts --- and ```ts on Space or Enter into HR and fenced code block", () => {
    const editableHr: HTMLDivElement = mountEditable("<p>---</p>");
    const historyHr: MarkdownEditorHistory = new MarkdownEditorHistory();
    setCaret(editableHr.querySelector("p")!.firstChild!, 3);
    expect(
      historyHr.record(editableHr, (): boolean => {
        return applyLiveMarkdownShortcut(editableHr, "Enter");
      }),
    ).toBe(true);
    expect(editableHr.querySelector("hr")).not.toBeNull();
    expect(historyHr.undo(editableHr)).toBe(true);
    expect(editableHr.innerHTML).toBe("<p>---</p>");

    const editableCode: HTMLDivElement = mountEditable("<p>```ts</p>");
    const historyCode: MarkdownEditorHistory = new MarkdownEditorHistory();
    setCaret(editableCode.querySelector("p")!.firstChild!, 5);
    expect(
      historyCode.record(editableCode, (): boolean => {
        return applyLiveMarkdownShortcut(editableCode, "Enter");
      }),
    ).toBe(true);
    const code: HTMLElement | null = editableCode.querySelector("pre > code");
    expect(code).not.toBeNull();
    expect(code?.className).toBe("language-ts");
    expect(historyCode.undo(editableCode)).toBe(true);
    expect(editableCode.innerHTML).toBe("<p>```ts</p>");
  });

  test("does not trigger inside code blocks, headings, lists, or mid-line", () => {
    const cases: Array<{ html: string; selector: string; offset: number }> = [
      {
        html: "<pre><code># comment</code></pre>",
        selector: "code",
        offset: 1,
      },
      { html: "<h1># title</h1>", selector: "h1", offset: 1 },
      { html: "<ul><li>- nested</li></ul>", selector: "li", offset: 1 },
      {
        html: "<blockquote><p>&gt; quote</p></blockquote>",
        selector: "p",
        offset: 1,
      },
      { html: "<p>hello #</p>", selector: "p", offset: 7 },
    ];

    for (const item of cases) {
      document.body.innerHTML = "";
      const editable: HTMLDivElement = mountEditable(item.html);
      const target: Node = editable.querySelector(item.selector)!.firstChild!;
      setCaret(target, item.offset);
      expect(applyLiveMarkdownShortcut(editable, " ")).toBe(false);
    }
  });
});

describe("handleEditableEnterKey and handleEditableBackspaceKey", () => {
  test("Enter splits a non-empty task item into a fresh unchecked task and undoes cleanly", () => {
    const editable: HTMLDivElement = mountEditable(
      '<ul class="task-list"><li class="task-list-item"><input type="checkbox" checked> Check metrics</li></ul>',
    );
    const history: MarkdownEditorHistory = new MarkdownEditorHistory();
    const textNode: Text = editable.querySelector("li")!.lastChild as Text;
    setCaret(textNode, textNode.data.length);

    expect(
      history.record(editable, (): boolean => {
        return handleEditableEnterKey(editable);
      }),
    ).toBe(true);

    const items: NodeListOf<HTMLLIElement> =
      editable.querySelectorAll("li.task-list-item");
    expect(items).toHaveLength(2);
    const secondCheckbox: HTMLInputElement = items[1]!.querySelector(
      "input[type='checkbox']",
    ) as HTMLInputElement;
    expect(secondCheckbox).not.toBeNull();
    expect(secondCheckbox.checked).toBe(false);

    expect(history.undo(editable)).toBe(true);
    expect(editable.querySelectorAll("li.task-list-item")).toHaveLength(1);
  });

  test("Enter on an empty task item exits the task list into a paragraph", () => {
    const editable: HTMLDivElement = mountEditable(
      '<ul class="task-list"><li class="task-list-item"><input type="checkbox"> First</li><li class="task-list-item"><input type="checkbox"> </li></ul>',
    );
    const history: MarkdownEditorHistory = new MarkdownEditorHistory();
    const emptyItem: HTMLLIElement =
      editable.querySelectorAll<HTMLLIElement>("li.task-list-item")[1]!;
    setCaret(emptyItem.lastChild!, 1);

    expect(
      history.record(editable, (): boolean => {
        return handleEditableEnterKey(editable);
      }),
    ).toBe(true);
    expect(editable.querySelectorAll("li.task-list-item")).toHaveLength(1);
    expect(editable.querySelector("p")).not.toBeNull();

    expect(history.undo(editable)).toBe(true);
    expect(editable.querySelectorAll("li.task-list-item")).toHaveLength(2);
  });

  test("Enter on an empty line inside a blockquote exits the blockquote cleanly", () => {
    const editable: HTMLDivElement = mountEditable(
      "<blockquote><p>Quoted text</p><p><br></p></blockquote>",
    );
    const history: MarkdownEditorHistory = new MarkdownEditorHistory();
    const emptyLine: HTMLParagraphElement = editable.querySelectorAll("p")[1]!;
    setCaret(emptyLine, 0);

    expect(
      history.record(editable, (): boolean => {
        return handleEditableEnterKey(editable);
      }),
    ).toBe(true);
    expect(editable.innerHTML).toBe(
      "<blockquote><p>Quoted text</p></blockquote><p><br></p>",
    );

    expect(history.undo(editable)).toBe(true);
    expect(editable.innerHTML).toBe(
      "<blockquote><p>Quoted text</p><p><br></p></blockquote>",
    );
  });

  test("Backspace at offset 0 turns a heading or empty task/quote back into a paragraph", () => {
    const headingEd: HTMLDivElement = mountEditable("<h2>Section</h2>");
    setCaret(headingEd.querySelector("h2")!.firstChild!, 0);
    expect(handleEditableBackspaceKey(headingEd)).toBe(true);
    expect(headingEd.innerHTML).toBe("<p>Section</p>");

    const quoteEd: HTMLDivElement = mountEditable(
      "<blockquote><p><br></p></blockquote>",
    );
    setCaret(quoteEd.querySelector("p")!, 0);
    expect(handleEditableBackspaceKey(quoteEd)).toBe(true);
    expect(quoteEd.innerHTML).toBe("<p><br></p>");

    const taskEd: HTMLDivElement = mountEditable(
      '<ul class="task-list"><li class="task-list-item"><input type="checkbox"> </li></ul>',
    );
    setCaret(taskEd.querySelector("li")!.lastChild!, 1);
    expect(handleEditableBackspaceKey(taskEd)).toBe(true);
    expect(taskEd.innerHTML).toBe("<p><br></p>");
  });
});

describe("task checkbox and image removal helpers", () => {
  test("enableTaskCheckboxesInHtml removes disabled attribute from task checkboxes only", () => {
    const html: string =
      '<ul class="task-list"><li class="task-list-item"><input type="checkbox" disabled aria-label="Deploy"> Deploy</li></ul>';
    const enabled: string = enableTaskCheckboxesInHtml(html);
    expect(enabled).not.toContain("disabled");
    expect(enabled).toContain('aria-label="Deploy"');
  });

  test("toggleTaskCheckboxElement syncs both property and HTML attribute", () => {
    const editable: HTMLDivElement = mountEditable(
      '<ul class="task-list"><li class="task-list-item"><input type="checkbox"> Check</li></ul>',
    );
    const cb: HTMLInputElement = editable.querySelector(
      "input[type='checkbox']",
    ) as HTMLInputElement;
    toggleTaskCheckboxElement(cb);
    expect(cb.checked).toBe(true);
    expect(cb.hasAttribute("checked")).toBe(true);
    expect(htmlToMarkdown(editable.innerHTML)).toBe("- [x] Check");

    toggleTaskCheckboxElement(cb);
    expect(cb.checked).toBe(false);
    expect(cb.hasAttribute("checked")).toBe(false);
    expect(htmlToMarkdown(editable.innerHTML)).toBe("- [ ] Check");
  });

  test("removeImageInEditable deletes an image cleanly and supports undo", () => {
    const editable: HTMLDivElement = mountEditable(
      '<p>Before</p><p><img alt="shot" src="https://x.test/shot.png"></p><p>After</p>',
    );
    const history: MarkdownEditorHistory = new MarkdownEditorHistory();
    const img: HTMLImageElement = editable.querySelector("img")!;

    expect(
      history.record(editable, (): boolean => {
        return removeImageInEditable(editable, img);
      }),
    ).toBe(true);
    expect(editable.querySelector("img")).toBeNull();
    expect(htmlToMarkdown(editable.innerHTML)).toBe("Before\n\nAfter");

    expect(history.undo(editable)).toBe(true);
    expect(editable.querySelector("img")).toBe(img);
    expect(htmlToMarkdown(editable.innerHTML)).toBe(
      "Before\n\n![shot](https://x.test/shot.png)\n\nAfter",
    );
  });
});
