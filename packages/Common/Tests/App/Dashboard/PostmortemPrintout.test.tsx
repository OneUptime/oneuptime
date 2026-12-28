import "@testing-library/jest-dom";
import { act, cleanup, render } from "@testing-library/react";
import React, { ReactElement, useState } from "react";
import {
  buildPostmortemPrintout,
  getPrintableUrl,
  getPrintedPictures,
  POSTMORTEM_PRINTING_CLASS_NAME,
  POSTMORTEM_PRINTOUT_CLASS_NAME,
  PostmortemPrintout,
  renderDocumentForPrint,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemPrintout";
import usePostmortemPrinting, {
  afterPicturesCome,
  PICTURES_WAIT_MS,
  PostmortemPrinting,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/usePostmortemPrinting";
import {
  createDocument,
  DocumentNode,
} from "../../../Utils/CollaborativeDocument/DocumentJson";
import { markdownToDocument } from "../../../Utils/CollaborativeDocument/MarkdownToDocument";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";

/*
 * An incident's postmortem printed, or saved as a PDF from the print dialog
 * (#13585): the document as it is printed, the printout around it, and the
 * page's part - the printout in the page only while the browser prints.
 */

// The document as it is printed, in a box of its own to read it from.
function printed(document: DocumentNode): HTMLElement {
  const box: HTMLElement = window.document.createElement("div");
  box.append(renderDocumentForPrint(document, window.document));
  return box;
}

function text(value: string, marks?: DocumentNode["marks"]): DocumentNode {
  return marks
    ? { type: "text", text: value, marks: marks }
    : { type: "text", text: value };
}

function paragraph(...content: Array<DocumentNode>): DocumentNode {
  return { type: "paragraph", content: content };
}

const PRINTOUT: PostmortemPrintout = {
  eyebrow: "Postmortem · INC-42",
  title: "Checkout returned errors",
  facts: [
    { id: "severity", label: "Severity", value: "SEV-1", color: "#dc2626" },
    { id: "started", label: "Started", value: "30 Nov 2026, 09:00" },
    { id: "time-to-acknowledge", label: "Time to acknowledge", value: "" },
    { id: "time-to-resolve", label: "Time to resolve", value: "1 hour" },
  ],
  document: markdownToDocument(
    "## Summary\n\nThe primary node ran out of disk.",
  ),
  emptyText: "No postmortem yet",
  documentTitle: "Postmortem · INC-42 · Checkout returned errors",
};

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
});

/*
 * Pictures as jsdom cannot fetch them: every one here already, or every one
 * on its way, until a test says it came (load) or failed (error).
 */
function picturesAreHere(isHere: boolean): void {
  jest
    .spyOn(HTMLImageElement.prototype, "complete", "get")
    .mockReturnValue(isHere);
}

// The pictures fetched before a print, as they are made.
function catchPictures(): Array<HTMLImageElement> {
  const pictures: Array<HTMLImageElement> = [];
  const createElement: Document["createElement"] =
    document.createElement.bind(document);

  jest.spyOn(document, "createElement").mockImplementation(((
    tagName: string,
    options?: ElementCreationOptions,
  ): HTMLElement => {
    const element: HTMLElement = createElement(tagName, options);

    if (element instanceof HTMLImageElement) {
      pictures.push(element);
    }

    return element;
  }) as Document["createElement"]);

  return pictures;
}

describe("what the postmortem says, as it is printed", () => {
  test("every block the editor writes prints as its own element, in order", () => {
    const box: HTMLElement = printed(
      markdownToDocument(
        [
          "# Checkout outage",
          "## What happened",
          "### At 09:12",
          "Writes failed for 41 minutes.",
          "> The pager stayed quiet.",
          "- Disk filled up\n- WAL was not archived\n  - nested item",
          "3. Alert at 80%\n4. Archive WAL",
          "```\ndf -h /var/lib/postgresql\n```",
          "---",
        ].join("\n\n"),
      ),
    );

    expect(
      Array.from(box.children).map((element: Element): string => {
        return element.tagName.toLowerCase();
      }),
    ).toEqual(["h1", "h2", "h3", "p", "blockquote", "ul", "ol", "pre", "hr"]);
    expect(box.querySelector("h1")).toHaveTextContent("Checkout outage");
    expect(box.querySelector("blockquote > p")).toHaveTextContent(
      "The pager stayed quiet.",
    );
    expect(box.querySelectorAll("ul > li")).toHaveLength(3);
    expect(box.querySelector("ul > li > ul > li")).toHaveTextContent(
      "nested item",
    );
    // An ordered list keeps the number it starts at.
    expect(box.querySelector("ol")).toHaveAttribute("start", "3");
    expect(box.querySelectorAll("ol > li")).toHaveLength(2);
    expect(box.querySelector("pre > code")!.textContent).toBe(
      "df -h /var/lib/postgresql",
    );
  });

  test("an ordered list starting at one says nothing of where it starts", () => {
    const box: HTMLElement = printed(markdownToDocument("1. One\n2. Two"));

    expect(box.querySelector("ol")).not.toHaveAttribute("start");
  });

  test("bold, italic, underlined, struck and code words keep their marks", () => {
    const box: HTMLElement = printed(
      createDocument([
        paragraph(
          text("bold", [{ type: "bold" }]),
          text(" "),
          text("italic", [{ type: "italic" }]),
          text(" "),
          text("under", [{ type: "underline" }]),
          text(" "),
          text("gone", [{ type: "strike" }]),
          text(" "),
          text("df -h", [{ type: "code" }]),
          text(" "),
          text("all", [
            { type: "code" },
            { type: "bold" },
            { type: "strike" },
            { type: "italic" },
          ]),
        ),
      ]),
    );

    expect(box.querySelector("strong")).toHaveTextContent("bold");
    expect(box.querySelector("em")).toHaveTextContent("italic");
    expect(box.querySelector("u")).toHaveTextContent("under");
    expect(box.querySelector("s")).toHaveTextContent("gone");
    expect(box.querySelector("p > code")).toHaveTextContent("df -h");
    // Several marks nest in one order, whatever order they were stored in.
    expect(box.querySelector("p > strong > em > s > code")).toHaveTextContent(
      "all",
    );
    expect(box.querySelector("p")!.textContent).toBe(
      "bold italic under gone df -h all",
    );
  });

  test("a link goes round its words, marks and all", () => {
    const box: HTMLElement = printed(
      createDocument([
        paragraph(
          text("the runbook", [
            { type: "bold" },
            {
              type: "link",
              attrs: { href: "https://example.com/runbook" },
            },
          ]),
        ),
      ]),
    );

    const link: HTMLAnchorElement = box.querySelector("a")!;
    expect(link).toHaveAttribute("href", "https://example.com/runbook");
    expect(link.querySelector("strong")).toHaveTextContent("the runbook");
    // Nothing the editor adds for the screen: no new tab on paper.
    expect(link).not.toHaveAttribute("target");
  });

  test("a comment's highlight is never printed: its words are, as they are", () => {
    const box: HTMLElement = printed(
      createDocument([
        paragraph(
          text("ran out of "),
          text("disk space", [
            { type: "comment", attrs: { threadId: "thread-1" } },
            { type: "bold" },
          ]),
          text(" at 09:12", [
            { type: "comment", attrs: { threadId: "thread-2" } },
          ]),
        ),
      ]),
    );

    expect(box.querySelector("[data-comment-thread]")).toBeNull();
    expect(box.querySelector(".collaborative-editor-comment")).toBeNull();
    expect(box.innerHTML).not.toContain("thread-");
    expect(box.querySelector("p")!.textContent).toBe(
      "ran out of disk space at 09:12",
    );
    expect(box.querySelector("strong")).toHaveTextContent("disk space");
  });

  test("a person mentioned prints as @ and their name, or their id without one", () => {
    const box: HTMLElement = printed(
      createDocument([
        paragraph(
          text("Paged "),
          { type: "mention", attrs: { id: "user-1", label: "Morgan Lee" } },
          text(" and "),
          { type: "mention", attrs: { id: "user-2" } },
        ),
      ]),
    );

    const mentions: Array<Element> = Array.from(
      box.querySelectorAll(".postmortem-printout-mention"),
    );
    expect(
      mentions.map((mention: Element): string => {
        return mention.textContent || "";
      }),
    ).toEqual(["@Morgan Lee", "@user-2"]);
  });

  test("a task prints with its box, ticked when it is done", () => {
    const box: HTMLElement = printed(
      markdownToDocument("- [x] Alert at 80%\n- [ ] Archive WAL"),
    );

    const tasks: Array<Element> = Array.from(
      box.querySelectorAll("ul.postmortem-printout-tasks > li"),
    );
    expect(tasks).toHaveLength(2);
    expect(tasks[0]).toHaveAttribute("data-checked", "true");
    expect(
      tasks[0]!.querySelector(".postmortem-printout-box")!.textContent,
    ).toBe("✓");
    expect(tasks[0]).toHaveTextContent("Alert at 80%");
    expect(tasks[1]).toHaveAttribute("data-checked", "false");
    expect(
      tasks[1]!.querySelector(".postmortem-printout-box")!.textContent,
    ).toBe("");
    // The box is drawn, not read out.
    expect(tasks[1]!.querySelector(".postmortem-printout-box")).toHaveAttribute(
      "aria-hidden",
      "true",
    );
    expect(box.querySelector("input")).toBeNull();
  });

  test("a table's heading row goes in its head, which each sheet it runs onto repeats", () => {
    const box: HTMLElement = printed(
      markdownToDocument(
        "| Time | Event |\n| --- | --- |\n| 09:12 | Disk full |\n| 09:53 | Resolved |",
      ),
    );

    const table: HTMLTableElement = box.querySelector("table")!;
    expect(
      Array.from(table.querySelectorAll("thead th")).map(
        (cell: Element): string => {
          return cell.textContent || "";
        },
      ),
    ).toEqual(["Time", "Event"]);
    expect(table.querySelectorAll("tbody tr")).toHaveLength(2);
    expect(table.querySelector("tbody tr td")).toHaveTextContent("09:12");
  });

  test("a table with no heading row has no head, and a cell keeps its span", () => {
    const cell: (
      words: string,
      attrs?: DocumentNode["attrs"],
    ) => DocumentNode = (
      words: string,
      attrs?: DocumentNode["attrs"],
    ): DocumentNode => {
      return {
        type: "tableCell",
        ...(attrs ? { attrs: attrs } : {}),
        content: [paragraph(text(words))],
      };
    };
    const box: HTMLElement = printed(
      createDocument([
        {
          type: "table",
          content: [
            {
              type: "tableRow",
              content: [
                cell("wide", { colspan: 2, rowspan: 1 }),
                cell("tall", { colspan: 1, rowspan: 2 }),
              ],
            },
            { type: "tableRow", content: [cell("a"), cell("b")] },
          ],
        },
      ]),
    );

    expect(box.querySelector("thead")).toBeNull();
    const cells: Array<Element> = Array.from(box.querySelectorAll("td"));
    expect(cells[0]).toHaveAttribute("colspan", "2");
    expect(cells[0]).not.toHaveAttribute("rowspan");
    expect(cells[1]).toHaveAttribute("rowspan", "2");
    expect(cells[1]).not.toHaveAttribute("colspan");
  });

  test("a picture prints from where it is kept, at the width it was given", () => {
    const box: HTMLElement = printed(
      markdownToDocument(
        '![Disk graph](https://example.com/disk.png#width=320 "Disk use")\n\n![Upload](/file/abc123)',
      ),
    );

    const pictures: Array<HTMLImageElement> = Array.from(
      box.querySelectorAll("img"),
    );
    expect(pictures).toHaveLength(2);
    expect(pictures[0]).toHaveAttribute("src", "https://example.com/disk.png");
    expect(pictures[0]).toHaveAttribute("width", "320");
    expect(pictures[0]).toHaveAttribute("alt", "Disk graph");
    expect(pictures[0]).toHaveAttribute("title", "Disk use");
    // A file uploaded to OneUptime, from the page's own server.
    expect(pictures[1]).toHaveAttribute("src", "/file/abc123");
    expect(pictures[1]).not.toHaveAttribute("width");
    // Printed as soon as asked: none waits to be scrolled to.
    expect(pictures[0]).not.toHaveAttribute("loading");
  });

  test("a link or a picture to anywhere but the web, or the page's server, prints as its words", () => {
    const box: HTMLElement = printed(
      createDocument([
        paragraph(
          text("run me", [
            { type: "link", attrs: { href: "javascript:alert(1)" } },
          ]),
          text(" "),
          text("hidden", [
            { type: "link", attrs: { href: " java\tscript:alert(1)" } },
          ]),
          text(" "),
          text("shouted", [
            { type: "link", attrs: { href: "JAVASCRIPT:alert(1)" } },
          ]),
          text(" "),
          text("inline", [
            {
              type: "link",
              attrs: { href: "data:text/html,<script>alert(1)</script>" },
            },
          ]),
          text(" "),
          {
            type: "image",
            attrs: { src: "data:image/png;base64,AAAA", alt: "embedded" },
          },
          text(" "),
          {
            type: "image",
            attrs: { src: "javascript:alert(1)", alt: "scripted" },
          },
        ),
      ]),
    );

    expect(box.querySelector("a")).toBeNull();
    expect(box.querySelector("img")).toBeNull();
    expect(box.querySelector("p")!.textContent).toBe(
      "run me hidden shouted inline embedded scripted",
    );
  });

  test("a mail or phone link prints as a link", () => {
    const box: HTMLElement = printed(
      createDocument([
        paragraph(
          text("on-call", [
            { type: "link", attrs: { href: "mailto:oncall@example.com" } },
          ]),
          text(" "),
          text("bridge", [{ type: "link", attrs: { href: "tel:+15550100" } }]),
        ),
      ]),
    );

    expect(
      Array.from(box.querySelectorAll("a")).map(
        (link: HTMLAnchorElement): string | null => {
          return link.getAttribute("href");
        },
      ),
    ).toEqual(["mailto:oncall@example.com", "tel:+15550100"]);
  });

  test("words are never read as markup", () => {
    const words: string =
      '<img src=x onerror="alert(1)"><script>alert(2)</script>';
    const box: HTMLElement = printed(
      createDocument([
        { type: "heading", attrs: { level: 2 }, content: [text(words)] },
        paragraph(text(words, [{ type: "bold" }])),
        {
          type: "codeBlock",
          content: [text(words)],
        },
        paragraph({ type: "mention", attrs: { id: "x", label: words } }),
      ]),
    );

    expect(box.querySelector("img")).toBeNull();
    expect(box.querySelector("script")).toBeNull();
    expect(box.querySelector("h2")!.textContent).toBe(words);
    expect(box.querySelector("strong")!.textContent).toBe(words);
    expect(box.querySelector("pre code")!.textContent).toBe(words);
    expect(box.querySelector(".postmortem-printout-mention")!.textContent).toBe(
      `@${words}`,
    );
  });

  test("a line break prints as one, and an empty paragraph keeps its line", () => {
    const box: HTMLElement = printed(
      createDocument([
        paragraph(text("first"), { type: "hardBreak" }, text("second")),
        paragraph(),
        paragraph(text("a stray\nbreak is a space")),
      ]),
    );

    const paragraphs: Array<Element> = Array.from(box.querySelectorAll("p"));
    expect(paragraphs[0]!.innerHTML).toBe("first<br>second");
    expect(paragraphs[1]!.innerHTML).toBe("<br>");
    expect(paragraphs[2]!.textContent).toBe("a stray break is a space");
  });

  test("a heading's level is kept between one and six", () => {
    const box: HTMLElement = printed(
      createDocument([
        { type: "heading", attrs: { level: 9 }, content: [text("deep")] },
        { type: "heading", attrs: { level: 0 }, content: [text("top")] },
        { type: "heading", content: [text("none")] },
        { type: "heading", attrs: { level: 4 }, content: [text("four")] },
      ]),
    );

    expect(
      Array.from(box.children).map((element: Element): string => {
        return element.tagName.toLowerCase();
      }),
    ).toEqual(["h6", "h1", "h1", "h4"]);
  });

  test("what a newer editor writes prints as the words it holds", () => {
    const box: HTMLElement = printed(
      createDocument([
        {
          type: "callout",
          content: [paragraph(text("Inside a callout"))],
        },
        paragraph(text("Status: "), {
          type: "statusChip",
          content: [text("Resolved")],
        }),
        { type: "details", content: [text("Words in a block")] },
        { type: "divider" },
      ]),
    );

    expect(box.querySelector("div > p")).toHaveTextContent("Inside a callout");
    expect(box.textContent).toContain("Status: Resolved");
    expect(box.textContent).toContain("Words in a block");
  });

  test("words where a block belongs print as a paragraph of them", () => {
    const box: HTMLElement = printed(
      createDocument([
        text("loose words"),
        { type: "image", attrs: { src: "https://example.com/a.png", alt: "" } },
      ]),
    );

    expect(
      Array.from(box.children).map((element: Element): string => {
        return element.tagName.toLowerCase();
      }),
    ).toEqual(["p", "p"]);
    expect(box.querySelector("p")).toHaveTextContent("loose words");
    expect(box.querySelector("p > img")).not.toBeNull();
  });
});

describe("an address, as it may be printed", () => {
  test.each([
    ["https://example.com/a", "https://example.com/a"],
    ["http://example.com/a", "http://example.com/a"],
    ["  https://example.com/a  ", "https://example.com/a"],
    ["/file/abc", "/file/abc"],
    ["//cdn.example.com/a.png", "//cdn.example.com/a.png"],
    ["#summary", "#summary"],
    ["runbooks/db.md", "runbooks/db.md"],
    ["mailto:oncall@example.com", "mailto:oncall@example.com"],
    ["javascript:alert(1)", null],
    ["JavaScript:alert(1)", null],
    ["java\nscript:alert(1)", null],
    ["\u0001javascript:alert(1)", null],
    ["vbscript:msgbox", null],
    ["data:text/html,hi", null],
    ["file:///etc/passwd", null],
    ["", null],
    ["   ", null],
  ])("a link to %j prints as %j", (url: string, expected: string | null) => {
    expect(getPrintableUrl(url, ["http", "https", "mailto", "tel"])).toBe(
      expected,
    );
  });

  test("a picture is read from the web or the page's own server alone", () => {
    expect(getPrintableUrl("mailto:a@b.c", ["http", "https"])).toBeNull();
    expect(getPrintableUrl("blob:https://x/y", ["http", "https"])).toBeNull();
    expect(getPrintableUrl("https://x/y.png", ["http", "https"])).toBe(
      "https://x/y.png",
    );
    expect(getPrintableUrl(null, ["http", "https"])).toBeNull();
    expect(getPrintableUrl(undefined, ["http", "https"])).toBeNull();
  });
});

describe("the pictures a printout draws, fetched before it prints", () => {
  test("are those it prints, wherever they sit, each once, without the width kept in their address", () => {
    expect(
      getPrintedPictures(
        markdownToDocument(
          [
            "![Disk graph](https://example.com/disk.png#width=320)",
            "| Before | After |\n| --- | --- |\n| ![Before](/file/before) | ![After](/file/after) |",
            "- A step, ![Icon](https://example.com/icon.png) beside it",
            "> ![Quoted again](/file/before)",
            "![Again, wider](https://example.com/disk.png#width=640)",
          ].join("\n\n"),
        ),
      ),
    ).toEqual([
      "https://example.com/disk.png",
      "/file/before",
      "/file/after",
      "https://example.com/icon.png",
    ]);
  });

  test("a picture that is not printed is not fetched for it", () => {
    const picture: (src: string) => DocumentNode = (
      src: string,
    ): DocumentNode => {
      return paragraph({ type: "image", attrs: { src: src, alt: "A" } });
    };

    expect(
      getPrintedPictures(
        createDocument([
          picture("javascript:alert(1)"),
          picture("data:image/png;base64,AAAA"),
          picture(""),
          picture("https://example.com/kept.png"),
        ]),
      ),
    ).toEqual(["https://example.com/kept.png"]);
  });

  test("a postmortem with no pictures has none to fetch", () => {
    expect(
      getPrintedPictures(markdownToDocument("## Summary\n\nNo pictures.")),
    ).toEqual([]);
    expect(getPrintedPictures(createDocument([]))).toEqual([]);
  });
});

describe("the dialog opens once the postmortem's pictures are here", () => {
  function wait(addresses: Array<string>): Mock<() => void> {
    const then: Mock<() => void> = jest.fn<() => void>();

    afterPicturesCome({
      addresses: addresses,
      page: document,
      waitMs: PICTURES_WAIT_MS,
      then: then,
    });

    return then;
  }

  test("at once with no pictures to wait for", () => {
    expect(wait([])).toHaveBeenCalledTimes(1);
  });

  test("at once when every one is here already, as once the editor has drawn it", () => {
    picturesAreHere(true);

    expect(wait(["/file/a", "/file/b"])).toHaveBeenCalledTimes(1);
  });

  test("when the last picture on its way has come, or failed to", () => {
    picturesAreHere(false);
    const pictures: Array<HTMLImageElement> = catchPictures();

    const then: Mock<() => void> = wait(["/file/a", "/file/b"]);

    // Each fetched from where the printout's own will be drawn from.
    expect(
      pictures.map((picture: HTMLImageElement): string | null => {
        return picture.getAttribute("src");
      }),
    ).toEqual(["/file/a", "/file/b"]);
    expect(then).not.toHaveBeenCalled();

    pictures[0]!.dispatchEvent(new Event("load"));
    expect(then).not.toHaveBeenCalled();

    // One that cannot be fetched prints as it would have anyway.
    pictures[1]!.dispatchEvent(new Event("error"));
    expect(then).toHaveBeenCalledTimes(1);
  });

  test("a picture that never comes holds the dialog only so long", () => {
    jest.useFakeTimers();
    picturesAreHere(false);
    const pictures: Array<HTMLImageElement> = catchPictures();

    const then: Mock<() => void> = wait(["/file/slow"]);

    jest.advanceTimersByTime(PICTURES_WAIT_MS - 1);
    expect(then).not.toHaveBeenCalled();

    jest.advanceTimersByTime(1);
    expect(then).toHaveBeenCalledTimes(1);

    // Coming late, it opens no second dialog.
    pictures[0]!.dispatchEvent(new Event("load"));
    expect(then).toHaveBeenCalledTimes(1);
  });

  test("once they have all come, the end of the wait opens no second dialog", () => {
    jest.useFakeTimers();
    picturesAreHere(false);
    const pictures: Array<HTMLImageElement> = catchPictures();

    const then: Mock<() => void> = wait(["/file/a"]);

    pictures[0]!.dispatchEvent(new Event("load"));
    jest.advanceTimersByTime(PICTURES_WAIT_MS);

    expect(then).toHaveBeenCalledTimes(1);
  });

  test("waits three seconds at most", () => {
    expect(PICTURES_WAIT_MS).toBe(3000);
  });
});

describe("the printout", () => {
  test("names the incident over the facts it was written from, then what the postmortem says", () => {
    const printout: HTMLElement = buildPostmortemPrintout(
      PRINTOUT,
      window.document,
    );

    expect(printout.tagName).toBe("ARTICLE");
    expect(printout).toHaveClass(POSTMORTEM_PRINTOUT_CLASS_NAME);
    expect(printout).toHaveAttribute("data-testid", "postmortem-printout");
    expect(
      printout.querySelector(".postmortem-printout-eyebrow"),
    ).toHaveTextContent("Postmortem · INC-42");
    expect(printout.querySelector("header h1")).toHaveTextContent(
      "Checkout returned errors",
    );

    // A fact not known yet is left out, not printed blank.
    const facts: Array<Element> = Array.from(
      printout.querySelectorAll(".postmortem-printout-facts > div"),
    );
    expect(
      facts.map((fact: Element): Array<string> => {
        return [
          fact.getAttribute("data-fact") || "",
          fact.querySelector("dt")!.textContent || "",
          fact.querySelector("dd")!.textContent || "",
        ];
      }),
    ).toEqual([
      ["severity", "Severity", "SEV-1"],
      ["started", "Started", "30 Nov 2026, 09:00"],
      ["time-to-resolve", "Time to resolve", "1 hour"],
    ]);

    // The severity's colour, as a dot before its name.
    const dot: HTMLElement = printout.querySelector(
      ".postmortem-printout-dot",
    )!;
    expect(dot.style.backgroundColor).toBe("rgb(220, 38, 38)");
    expect(dot).toHaveAttribute("aria-hidden", "true");
    expect(dot.closest("[data-fact]")).toHaveAttribute("data-fact", "severity");

    const body: HTMLElement = printout.querySelector(
      ".postmortem-printout-body",
    )!;
    expect(body.querySelector("h2")).toHaveTextContent("Summary");
    expect(body.querySelector("p")).toHaveTextContent(
      "The primary node ran out of disk.",
    );
    expect(body.querySelector(".postmortem-printout-empty")).toBeNull();
  });

  test("an incident's own words are printed as words: its title and its severity", () => {
    const words: string = "<b onmouseover=alert(1)>Outage</b>";
    const printout: HTMLElement = buildPostmortemPrintout(
      {
        ...PRINTOUT,
        title: words,
        facts: [{ id: "severity", label: "Severity", value: words }],
      },
      window.document,
    );

    expect(printout.querySelector("b")).toBeNull();
    expect(printout.querySelector("header h1")!.textContent).toBe(words);
    expect(printout.querySelector("dd")!.textContent).toBe(words);
  });

  test("a severity's colour is a colour alone: it adds no other style", () => {
    const printout: HTMLElement = buildPostmortemPrintout(
      {
        ...PRINTOUT,
        facts: [
          {
            id: "severity",
            label: "Severity",
            value: "SEV-1",
            color: "red; background-image: url(https://example.com/x)",
          },
        ],
      },
      window.document,
    );

    const dot: HTMLElement = printout.querySelector<HTMLElement>(
      ".postmortem-printout-dot",
    )!;
    expect(dot.style.backgroundImage).toBe("");
    expect(dot.getAttribute("style") || "").not.toContain("url(");
  });

  test("with no facts known it has no facts line", () => {
    const printout: HTMLElement = buildPostmortemPrintout(
      {
        ...PRINTOUT,
        facts: [{ id: "severity", label: "Severity", value: "  " }],
      },
      window.document,
    );

    expect(printout.querySelector(".postmortem-printout-facts")).toBeNull();
  });

  test("a postmortem with nothing written says so", () => {
    const printout: HTMLElement = buildPostmortemPrintout(
      { ...PRINTOUT, document: markdownToDocument("\n\n   \n") },
      window.document,
    );

    expect(
      printout.querySelector(".postmortem-printout-body")!.textContent,
    ).toBe("No postmortem yet");
    expect(printout.querySelector(".postmortem-printout-empty")).not.toBeNull();
  });
});

describe("printing while the postmortem's page is open", () => {
  let printoutsRead: number = 0;

  // A page with the hook: its postmortem says what the box says when it prints.
  function PrintingPage(props: {
    onPrinting: (printing: PostmortemPrinting) => void;
    onSay: (say: (words: string) => void) => void;
  }): ReactElement {
    const [words, setWords] = useState<string>("First draft.");
    props.onSay(setWords);
    props.onPrinting(
      usePostmortemPrinting((): PostmortemPrintout => {
        printoutsRead++;
        return { ...PRINTOUT, document: markdownToDocument(words) };
      }),
    );
    return <p>The postmortem page</p>;
  }

  function renderPage(): {
    printing: () => PostmortemPrinting;
    say: (words: string) => void;
    unmount: () => void;
  } {
    let printing: PostmortemPrinting | null = null;
    let say: ((words: string) => void) | null = null;
    const result: { unmount: () => void } = render(
      <PrintingPage
        onPrinting={(value: PostmortemPrinting): void => {
          printing = value;
        }}
        onSay={(value: (words: string) => void): void => {
          say = value;
        }}
      />,
    );

    return {
      printing: (): PostmortemPrinting => {
        return printing!;
      },
      say: (words: string): void => {
        act(() => {
          say!(words);
        });
      },
      unmount: result.unmount,
    };
  }

  function printoutsInPage(): Array<Element> {
    return Array.from(
      document.querySelectorAll(`.${POSTMORTEM_PRINTOUT_CLASS_NAME}`),
    );
  }

  function browserPrints(when: string): void {
    act(() => {
      window.dispatchEvent(new Event(when));
    });
  }

  test("the printout is in the page only while the browser prints, named for the PDF, and the page is as it was after", () => {
    document.title = "Postmortem - Incident 42 - OneUptime";
    renderPage();
    printoutsRead = 0;

    // Nothing is built for a page no one prints.
    expect(printoutsInPage()).toHaveLength(0);
    expect(printoutsRead).toBe(0);

    browserPrints("beforeprint");

    expect(printoutsInPage()).toHaveLength(1);
    // Beside the page, not in it: everything else in the body stays off the paper.
    expect(printoutsInPage()[0]!.parentElement).toBe(document.body);
    expect(document.documentElement).toHaveClass(
      POSTMORTEM_PRINTING_CLASS_NAME,
    );
    expect(document.title).toBe(
      "Postmortem · INC-42 · Checkout returned errors",
    );

    browserPrints("afterprint");

    expect(printoutsInPage()).toHaveLength(0);
    expect(document.documentElement).not.toHaveClass(
      POSTMORTEM_PRINTING_CLASS_NAME,
    );
    expect(document.title).toBe("Postmortem - Incident 42 - OneUptime");
  });

  test("it prints what the postmortem says when it prints, not when the page opened", () => {
    const page: ReturnType<typeof renderPage> = renderPage();
    page.say("Second draft, with the root cause.");

    browserPrints("beforeprint");

    expect(printoutsInPage()[0]).toHaveTextContent(
      "Second draft, with the root cause.",
    );
    expect(printoutsInPage()[0]).not.toHaveTextContent("First draft.");
    browserPrints("afterprint");
  });

  test("a second print before the first is over prints the postmortem once, and the page's own title comes back", () => {
    document.title = "The page";
    const page: ReturnType<typeof renderPage> = renderPage();

    browserPrints("beforeprint");
    page.say("Edited while the dialog was open.");
    browserPrints("beforeprint");

    expect(printoutsInPage()).toHaveLength(1);
    expect(printoutsInPage()[0]).toHaveTextContent(
      "Edited while the dialog was open.",
    );

    browserPrints("afterprint");
    expect(printoutsInPage()).toHaveLength(0);
    expect(document.title).toBe("The page");
  });

  test("a page renamed while it printed keeps its new name", () => {
    document.title = "The page";
    renderPage();

    browserPrints("beforeprint");
    document.title = "Another page";
    browserPrints("afterprint");

    expect(document.title).toBe("Another page");
  });

  test("leaving the page takes the printout away, and printing elsewhere prints nothing of it", () => {
    document.title = "The page";
    const page: ReturnType<typeof renderPage> = renderPage();

    browserPrints("beforeprint");
    expect(printoutsInPage()).toHaveLength(1);

    page.unmount();

    expect(printoutsInPage()).toHaveLength(0);
    expect(document.documentElement).not.toHaveClass(
      POSTMORTEM_PRINTING_CLASS_NAME,
    );
    expect(document.title).toBe("The page");

    browserPrints("beforeprint");
    expect(printoutsInPage()).toHaveLength(0);
    expect(document.documentElement).not.toHaveClass(
      POSTMORTEM_PRINTING_CLASS_NAME,
    );
  });

  test("Print opens the browser's print dialog", () => {
    const print: SpyInstance<typeof window.print> = jest
      .spyOn(window, "print")
      .mockImplementation((): void => {});
    const page: ReturnType<typeof renderPage> = renderPage();

    page.printing().print();

    expect(print).toHaveBeenCalledTimes(1);
  });

  test("Print opens it once the postmortem's pictures have come, once for a second press while it waits", () => {
    picturesAreHere(false);
    const pictures: Array<HTMLImageElement> = catchPictures();
    const print: SpyInstance<typeof window.print> = jest
      .spyOn(window, "print")
      .mockImplementation((): void => {});
    const page: ReturnType<typeof renderPage> = renderPage();
    page.say("## Disk\n\n![Disk graph](/file/disk)");

    page.printing().print();
    page.printing().print();

    expect(print).not.toHaveBeenCalled();
    expect(pictures).toHaveLength(1);
    expect(pictures[0]).toHaveAttribute("src", "/file/disk");

    pictures[0]!.dispatchEvent(new Event("load"));

    expect(print).toHaveBeenCalledTimes(1);

    // Done waiting: the next press prints again.
    picturesAreHere(true);
    page.printing().print();

    expect(print).toHaveBeenCalledTimes(2);
  });

  test("a page left while its pictures come prints nothing", () => {
    picturesAreHere(false);
    const pictures: Array<HTMLImageElement> = catchPictures();
    const print: SpyInstance<typeof window.print> = jest
      .spyOn(window, "print")
      .mockImplementation((): void => {});
    const page: ReturnType<typeof renderPage> = renderPage();
    page.say("![Disk graph](/file/disk)");

    page.printing().print();
    page.unmount();
    pictures[0]!.dispatchEvent(new Event("load"));

    expect(print).not.toHaveBeenCalled();
  });
});
