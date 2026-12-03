import {
  addsContent,
  isSameDocumentState,
  rebaseEditingStartedMarkdown,
} from "../../../Server/Services/IncidentPostmortemDocumentService";
import {
  applyMarkdownToYDoc,
  createYDocFromMarkdown,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
import { describe, expect, test } from "@jest/globals";
import * as Y from "yjs";

/*
 * What counts as an edit of a postmortem written together, and what an
 * editing session changed (#12071):
 *
 *   - an update that leaves the document holding what it held is no edit:
 *     a page joining sends back deletions the server has, and must not be
 *     named the postmortem's last editor for it;
 *   - a note written elsewhere during a session moves where the session
 *     started, so a session that changed nothing reports nothing.
 */

const state: (document: Y.Doc) => Uint8Array = (
  document: Y.Doc,
): Uint8Array => {
  return Y.encodeStateAsUpdate(document);
};

describe("an update that changes nothing", () => {
  test("the document's own state, sent back, changes nothing", () => {
    const document: Y.Doc = createYDocFromMarkdown(
      "## Summary\n\nThe disk filled up.",
    );
    const stored: Uint8Array = state(document);

    expect(isSameDocumentState(stored, Y.mergeUpdates([stored, stored]))).toBe(
      true,
    );
  });

  test("deletions the server holds already, sent back by a page that joined, change nothing", () => {
    const server: Y.Doc = createYDocFromMarkdown("One line.\n\nAnother line.");
    applyMarkdownToYDoc({ document: server, markdown: "One line." });
    const stored: Uint8Array = state(server);

    // A page that loaded the document and typed nothing: what it holds, against the server.
    const page: Y.Doc = new Y.Doc();
    Y.applyUpdate(page, stored);
    const missing: Uint8Array = Y.encodeStateAsUpdate(
      page,
      Y.encodeStateVector(server),
    );

    // Not empty: the deletions travel with it.
    expect(missing.byteLength).toBeGreaterThan(2);
    expect(isSameDocumentState(stored, Y.mergeUpdates([stored, missing]))).toBe(
      true,
    );
  });

  test("words typed are a change", () => {
    const server: Y.Doc = createYDocFromMarkdown("One line.");
    const stored: Uint8Array = state(server);
    const page: Y.Doc = new Y.Doc();
    Y.applyUpdate(page, stored);
    applyMarkdownToYDoc({ document: page, markdown: "One line.\n\nMore." });

    const update: Uint8Array = Y.encodeStateAsUpdate(
      page,
      Y.encodeStateVector(server),
    );

    expect(isSameDocumentState(stored, Y.mergeUpdates([stored, update]))).toBe(
      false,
    );
  });

  test("words deleted are a change, though nothing new is written", () => {
    const server: Y.Doc = createYDocFromMarkdown("One line.\n\nAnother line.");
    const stored: Uint8Array = state(server);
    const page: Y.Doc = new Y.Doc();
    Y.applyUpdate(page, stored);
    const before: Uint8Array = Y.encodeStateVector(page);
    applyMarkdownToYDoc({ document: page, markdown: "One line." });

    const update: Uint8Array = Y.encodeStateAsUpdate(page, before);

    expect(isSameDocumentState(stored, Y.mergeUpdates([stored, update]))).toBe(
      false,
    );
  });
});

describe("an update whose earlier edits never arrived", () => {
  test("brings content: it is kept, waiting for them, never dropped as no change", () => {
    const server: Y.Doc = createYDocFromMarkdown("One line.");
    const stored: Uint8Array = Y.encodeStateAsUpdate(server);

    // A page types twice; only its second edit reaches the server.
    const page: Y.Doc = new Y.Doc();
    Y.applyUpdate(page, stored);
    const updates: Array<Uint8Array> = [];
    page.on("update", (update: Uint8Array): void => {
      updates.push(update);
    });
    applyMarkdownToYDoc({ document: page, markdown: "One line.\n\nTwo." });
    applyMarkdownToYDoc({
      document: page,
      markdown: "One line.\n\nTwo.\n\nThree.",
    });

    const second: Uint8Array = updates[updates.length - 1]!;

    expect(addsContent(second, stored)).toBe(true);
  });

  test("a join's update of what the server holds brings none", () => {
    const server: Y.Doc = createYDocFromMarkdown("One line.\n\nAnother line.");
    applyMarkdownToYDoc({ document: server, markdown: "One line." });
    const stored: Uint8Array = Y.encodeStateAsUpdate(server);
    const page: Y.Doc = new Y.Doc();
    Y.applyUpdate(page, stored);

    expect(
      addsContent(
        Y.encodeStateAsUpdate(page, Y.encodeStateVector(server)),
        stored,
      ),
    ).toBe(false);
  });
});

describe("where an editing session started, as a note is written elsewhere", () => {
  test("no session open: nothing to move", () => {
    expect(
      rebaseEditingStartedMarkdown({
        editingStartedMarkdown: null,
        writtenMarkdown: "Before.",
        note: "After.",
      }),
    ).toBeNull();
  });

  test("a session that changed nothing starts where the note now is: it has nothing to report", () => {
    const started: string | null = rebaseEditingStartedMarkdown({
      editingStartedMarkdown: "## Summary\n\nThe disk filled up.",
      writtenMarkdown: "## Summary\n\nThe disk filled up.",
      note: "## Summary\n\nThe disk filled up.\n\n## Impact\n\nCheckouts failed.",
    });

    expect(started).toBe(
      "## Summary\n\nThe disk filled up.\n\n## Impact\n\nCheckouts failed.",
    );
  });

  test("the note's change is moved into the start; the session's own change still tells it apart", () => {
    // The session added a timeline; the API, meanwhile, added the impact.
    const start: string | null = rebaseEditingStartedMarkdown({
      editingStartedMarkdown: "## Summary\n\nThe disk filled up.",
      writtenMarkdown:
        "## Summary\n\nThe disk filled up.\n\n## Timeline\n\n09:12 the disk filled.",
      note: "## Summary\n\nThe disk filled up.\n\n## Timeline\n\n09:12 the disk filled.\n\n## Impact\n\nCheckouts failed.",
    });

    expect(start).toContain("## Impact");
    expect(start).not.toContain("## Timeline");
  });
});
