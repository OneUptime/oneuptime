//! A postmortem note or document that nests without end, as Markdown or as an edit's bytes: read as
//! deep as people nest, and past that flattened or refused, not followed a step of the thread's
//! stack for every level.

use ou_realtime::{
    create_ydoc_from_markdown, create_ydoc_from_state, document_to_markdown, encode_ydoc_state,
    get_document_plain_text, markdown_to_document, ydoc_to_markdown,
    InMemoryPostmortemDocumentStore, PostmortemDocumentRefusal, PostmortemDocumentStore as _,
};
use ou_testkit::{block_on_a_server_thread, on_a_server_thread};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Far more levels than a thread's stack has room for.
const DEEP: usize = 100_000;

const INCIDENT: &str = "11111111-1111-4111-8111-111111111111";
const PROJECT: &str = "22222222-2222-4222-8222-222222222222";

/// Bytes of an edit, as Yjs writes them (`encodeStateAsUpdate`).
#[derive(Default)]
struct Bytes(Vec<u8>);

impl Bytes {
    fn number(&mut self, mut value: usize) {
        while value > 0x7f {
            self.0.push(0x80 | (value & 0x7f) as u8);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn text(&mut self, text: &str) {
        self.number(text.len());
        self.0.extend_from_slice(text.as_bytes());
    }

    /// The start of an edit of `items` items by one page, the first its item number `first`.
    fn edit(page: usize, first: usize, items: usize) -> Self {
        let mut bytes = Self::default();
        for number in [1, items, page, first] {
            bytes.number(number);
        }
        bytes
    }
}

/// The page whose edits these are.
const PAGE: usize = 7;

impl Bytes {
    /// An element, in the one that is item `around` or at the top of the document.
    fn element(&mut self, name: &str, around: Option<usize>) {
        self.0.push(7);
        match around {
            None => {
                self.number(1);
                self.text("default");
            }
            Some(around) => {
                self.number(0);
                self.number(PAGE);
                self.number(around);
            }
        }
        self.0.push(3);
        self.text(name);
    }

    /// The start of an item that is the value of an attribute of the element that is item
    /// `element`: `kind` says what follows.
    fn attribute(&mut self, kind: u8, element: usize, name: &str) {
        self.0.push(0x20 | kind);
        self.number(0);
        self.number(PAGE);
        self.number(element);
        self.text(name);
    }

    /// The end of an edit that deletes nothing.
    fn end(mut self) -> Vec<u8> {
        self.number(0);
        self.0
    }
}

/// An edit that puts `levels` quotes in each other: its items from number `first` on, each in the
/// one before it, item 0 at the top of the document.
fn quotes_in_quotes(first: usize, levels: usize) -> Vec<u8> {
    let mut edit = Bytes::edit(PAGE, first, levels);
    for item in first..first + levels {
        edit.element("blockquote", item.checked_sub(1));
    }
    edit.end()
}

/// An edit that brings a paragraph with an attribute of `levels` lists in each other.
fn lists_in_lists(levels: usize) -> Vec<u8> {
    let mut edit = Bytes::edit(PAGE, 0, 2);
    edit.element("paragraph", None);
    edit.attribute(8, 0, "class");
    edit.number(1);
    for _ in 0..levels {
        edit.0.push(117);
        edit.number(1);
    }
    edit.0.push(126);
    edit.end()
}

/// An edit that brings a paragraph with `count` attributes, a mark where each has its value.
fn attributes_without_value(count: usize) -> Vec<u8> {
    let mut edit = Bytes::edit(PAGE, 0, count + 1);
    edit.element("paragraph", None);
    for attribute in 0..count {
        edit.attribute(6, 0, &format!("a{attribute}"));
        edit.text("bold");
        edit.text("true");
    }
    edit.end()
}

/// An edit that says of `count` items after each other that they are missing, then brings a
/// paragraph.
fn gaps_after_gaps(count: usize) -> Vec<u8> {
    let mut edit = Bytes::edit(PAGE, 0, count + 1);
    for _ in 0..count {
        edit.0.push(10);
        edit.number(1);
    }
    edit.element("paragraph", None);
    edit.end()
}

/// Whether the document keeps `edits`, one after another, each on a server's thread.
fn kept(edits: Vec<Vec<u8>>) -> std::io::Result<Result<(), PostmortemDocumentRefusal>> {
    block_on_a_server_thread(move || async move {
        let store = InMemoryPostmortemDocumentStore::default();
        store.open_document(PROJECT, INCIDENT, &[]).await?;
        for edit in edits {
            store.apply_update(PROJECT, INCIDENT, &edit, None).await?;
        }
        // What the server does with a document a while after its last edit, and once its note is
        // replaced: what was in it is deleted.
        store.write_back(INCIDENT).await?;
        store
            .merge_note_written_elsewhere(INCIDENT, "The disk was full.")
            .await?;
        store.write_back(INCIDENT).await?;
        Ok(())
    })
}

/// `note` as the document made of it writes it, read from the state it is stored as.
fn written(note: String) -> std::io::Result<Result<String, PostmortemDocumentRefusal>> {
    on_a_server_thread(move || {
        let state = encode_ydoc_state(&create_ydoc_from_markdown(&note));
        Ok(ydoc_to_markdown(&create_ydoc_from_state(&state)?))
    })
}

#[test]
fn a_note_of_quotes_in_quotes_without_end_keeps_its_words() -> TestResult {
    let note = format!("{} The disk was full.", ">".repeat(DEEP));
    let document = note.clone();
    let [markdown, text] = on_a_server_thread(move || {
        let document = markdown_to_document(&document);
        [
            document_to_markdown(&document),
            get_document_plain_text(&document),
        ]
    })?;
    for words in [markdown, text, written(note)??] {
        assert!(
            words.contains("The disk was full."),
            "{} bytes",
            words.len()
        );
    }
    Ok(())
}

#[test]
fn a_note_of_lists_in_lists_without_end_keeps_its_words() -> TestResult {
    let words = written(format!("{}[x] The disk was full.", "- ".repeat(DEEP)))??;
    assert!(
        words.contains("[x] The disk was full."),
        "{} bytes",
        words.len()
    );
    Ok(())
}

/// What stands in the innermost list a note keeps nests a little further.
#[test]
fn a_table_in_lists_nested_as_deep_as_a_note_keeps_them_is_stored() -> TestResult {
    for levels in 85..95 {
        let around = "- ".repeat(levels);
        let below = "  ".repeat(levels);
        let words = written(format!(
            "{around}| Disk | Free |\n{below}| --- | --- |\n{below}| /data | 0 % |\n"
        ))??;
        assert!(words.contains("/data"), "{levels} lists: {words}");
    }
    Ok(())
}

#[test]
fn an_edit_of_quotes_in_quotes_without_end_is_refused() -> TestResult {
    assert_eq!(
        kept(vec![quotes_in_quotes(0, DEEP)])?,
        Err(PostmortemDocumentRefusal::InvalidRequest)
    );
    Ok(())
}

#[test]
fn an_edit_of_lists_in_lists_without_end_is_refused() -> TestResult {
    assert_eq!(
        kept(vec![lists_in_lists(DEEP)])?,
        Err(PostmortemDocumentRefusal::InvalidRequest)
    );
    Ok(())
}

#[test]
fn edits_that_go_on_in_the_quotes_of_the_ones_before_are_refused_in_the_end() -> TestResult {
    let edits = (0..1_000).map(|edit| quotes_in_quotes(edit * 50, 50));
    assert!(kept(edits.collect())?.is_err());
    Ok(())
}

#[test]
fn a_stored_document_nested_without_end_is_refused() -> TestResult {
    for state in [quotes_in_quotes(0, DEEP), lists_in_lists(DEEP)] {
        let refused = on_a_server_thread(move || create_ydoc_from_state(&state).err())?;
        assert_eq!(refused, Some(PostmortemDocumentRefusal::Failed));
    }
    Ok(())
}

/// As deep as is kept: every step the server takes over it has room on its stack.
#[test]
fn what_nests_as_deep_as_is_kept_is_read_written_and_deleted() -> TestResult {
    assert_eq!(kept(vec![quotes_in_quotes(0, 200)])?, Ok(()));
    assert_eq!(kept(vec![lists_in_lists(64)])?, Ok(()));
    for one_more in [quotes_in_quotes(0, 201), lists_in_lists(65)] {
        assert_eq!(
            kept(vec![one_more])?,
            Err(PostmortemDocumentRefusal::InvalidRequest)
        );
    }
    Ok(())
}

#[test]
fn an_element_of_a_hundred_thousand_attributes_without_a_value_is_read() -> TestResult {
    assert_eq!(kept(vec![attributes_without_value(DEEP)])?, Ok(()));
    Ok(())
}

#[test]
fn an_edit_of_gaps_after_gaps_without_end_is_refused() -> TestResult {
    assert_eq!(
        kept(vec![gaps_after_gaps(DEEP)])?,
        Err(PostmortemDocumentRefusal::InvalidRequest)
    );
    // A few, as an edit may have that comes before others.
    assert_eq!(kept(vec![gaps_after_gaps(3)])?, Ok(()));
    Ok(())
}
