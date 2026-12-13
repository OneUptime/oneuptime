import {
  base64ToBytes,
  createYDocFromState,
  encodeYDocState,
  getDocumentFragment,
  yDocToMarkdown,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
import { describe, expect, test } from "@jest/globals";
import * as Y from "yjs";

/*
 * A POSTMORTEM'S DOCUMENT AS THE RUST RELEASE WRITES IT (#14022).
 *
 * The Rust realtime server (rust/crates/ou-realtime, PgPostmortemDocumentStore)
 * keeps a postmortem's document in the rows Node keeps it in, and folds the
 * document's edit log into its state with yrs, Yjs's Rust port. The state
 * below is one it folded: the document Node made of NOTE, with a page's edit
 * that Node kept in the log. The Rust crate's tests/postmortem.rs makes the
 * same state from the same rows; here Node reads it, as its write-back and
 * its pages do.
 */

const NOTE: string = "## Impact\n\nCustomers could not sign in.";

const RUST_FOLDED_STATE: string =
  "AgffnMWoDgAHAQdkZWZhdWx0AwdoZWFkaW5nBwDfnMWoDgAGBADfnMWoDgEGSW1wYWN0KADfnMWoDgAFbGV2ZWwBfQKH35zFqA4AAwlwYXJhZ3JhcGgHAN+cxagOCQYEAN+cxagOChxDdXN0b21lcnMgY291bGQgbm90IHNpZ24gaW4uAYG5hKAIAITfnMWoDiYVIFNpZ24taW5zIHdvcmsgYWdhaW4uAA==";

describe("a postmortem document the Rust release folded", () => {
  test("is the document Node made, with the edit", () => {
    const document: Y.Doc = createYDocFromState(
      base64ToBytes(RUST_FOLDED_STATE),
    );

    expect(getDocumentFragment(document).toString()).toBe(
      '<heading level="2">Impact</heading><paragraph>Customers could not sign in. Sign-ins work again.</paragraph>',
    );
    expect(yDocToMarkdown(document)).toBe(`${NOTE} Sign-ins work again.`);
  });

  test("takes a page's next edit as one Node folded would", () => {
    const document: Y.Doc = createYDocFromState(
      base64ToBytes(RUST_FOLDED_STATE),
    );
    const page: Y.Doc = new Y.Doc();
    Y.applyUpdate(page, base64ToBytes(encodeYDocState(document)));
    const before: Uint8Array = Y.encodeStateVector(page);
    const paragraph: Y.XmlElement = getDocumentFragment(page).get(
      1,
    ) as Y.XmlElement;
    const text: Y.XmlText = paragraph.get(0) as Y.XmlText;
    text.insert(text.length, " Alerts were added.");

    Y.applyUpdate(document, Y.encodeStateAsUpdate(page, before));

    expect(yDocToMarkdown(document)).toBe(
      `${NOTE} Sign-ins work again. Alerts were added.`,
    );
  });
});
