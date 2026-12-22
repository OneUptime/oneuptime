use super::*;

// ============================================================================
// Document <-> Yjs (`DocumentYjs.ts`)
// ============================================================================

/// Strips a hashed overlapping-mark suffix (`"comment--AbCdEfGh"` -> `"comment"`).
pub fn mark_name_from_attribute(attribute: &str) -> &str {
    if let Some(separator) = attribute.rfind("--") {
        if separator > 0 && attribute.len() - separator == HASHED_MARK_SUFFIX_LENGTH {
            return &attribute[..separator];
        }
    }
    attribute
}

pub(super) fn yrs_any_to_json(any: &Any) -> Option<Value> {
    match any {
        Any::Null | Any::Undefined => None,
        Any::Bool(b) => Some(Value::Bool(*b)),
        Any::Number(YrsNumber::Int(i)) => Some(Value::Number(JsonNumber::from(*i))),
        Any::Number(YrsNumber::Float(f)) => JsonNumber::from_f64(*f).map(Value::Number),
        Any::String(s) => Some(Value::String(s.to_string())),
        Any::Array(arr) => Some(Value::Array(
            arr.iter()
                .map(|v| yrs_any_to_json(v).unwrap_or(Value::Null))
                .collect(),
        )),
        Any::Map(map) => {
            let mut sorted: BTreeMap<&str, Value> = BTreeMap::new();
            for (k, v) in map.iter() {
                if let Some(json_v) = yrs_any_to_json(v) {
                    sorted.insert(k.as_str(), json_v);
                }
            }
            let out: Map<String, Value> = sorted
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect();
            Some(Value::Object(out))
        }
        Any::Buffer(_) => None,
    }
}

pub(super) fn json_to_yrs_any(value: &Value) -> Option<Any> {
    match value {
        Value::Null => None,
        Value::Bool(b) => Some(Any::Bool(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(Any::Number(YrsNumber::Int(i)))
            } else if let Some(u) = n.as_u64() {
                match i64::try_from(u) {
                    Ok(i) => Some(Any::Number(YrsNumber::Int(i))),
                    Err(_) => Some(Any::Number(YrsNumber::Float(u as f64))),
                }
            } else {
                n.as_f64().map(|f| Any::Number(YrsNumber::Float(f)))
            }
        }
        Value::String(s) => Some(Any::String(Arc::from(s.as_str()))),
        Value::Array(arr) => Some(Any::Array(Arc::from(
            arr.iter()
                .map(|v| json_to_yrs_any(v).unwrap_or(Any::Null))
                .collect::<Vec<_>>(),
        ))),
        Value::Object(map) => {
            let mut out = HashMap::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), json_to_yrs_any(v).unwrap_or(Any::Null));
            }
            Some(Any::Map(Arc::new(out)))
        }
    }
}

pub(super) fn attributes_to_marks(attributes: Option<&Attrs>) -> Vec<DocumentMark> {
    let Some(attributes) = attributes else {
        return Vec::new();
    };
    let mut keys: Vec<&str> = attributes.keys().map(AsRef::as_ref).collect();
    keys.sort_unstable();

    let mut marks = Vec::new();
    for key in keys {
        let Some(value) = attributes.get(key) else {
            continue;
        };
        if matches!(value, Any::Null | Any::Undefined | Any::Bool(false)) {
            continue;
        }
        let kind = mark_name_from_attribute(key).to_string();
        let attrs = match value {
            Any::Map(map) => {
                let mut sorted: BTreeMap<&str, Value> = BTreeMap::new();
                for (k, v) in map.iter() {
                    if let Some(json_v) = yrs_any_to_json(v) {
                        sorted.insert(k.as_str(), json_v);
                    }
                }
                sorted
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect()
            }
            _ => Map::new(),
        };
        marks.push(DocumentMark { kind, attrs });
    }
    marks.sort_by_key(mark_rank);
    marks
}

pub(super) fn marks_to_yrs_attrs(marks: &[DocumentMark]) -> Option<Box<Attrs>> {
    if marks.is_empty() {
        return None;
    }
    let mut attrs = Attrs::with_capacity(marks.len());
    for mark in marks {
        let mut inner = HashMap::with_capacity(mark.attrs.len());
        for (k, v) in &mark.attrs {
            if let Some(any) = json_to_yrs_any(v) {
                inner.insert(k.clone(), any);
            }
        }
        attrs.insert(Arc::from(mark.kind.as_str()), Any::Map(Arc::new(inner)));
    }
    Some(Box::new(attrs))
}

pub(super) fn read_y_text<T: ReadTxn>(text: &XmlTextRef, txn: &T) -> Vec<DocumentNode> {
    let mut nodes = Vec::new();
    for diff in text.diff(txn, YChange::identity) {
        let Out::Any(Any::String(s)) = diff.insert else {
            continue;
        };
        if s.is_empty() {
            continue;
        }
        nodes.push(create_text_node(
            s.as_ref(),
            attributes_to_marks(diff.attributes.as_deref()),
        ));
    }
    nodes
}

pub(super) fn read_y_element<T: ReadTxn>(element: &XmlElementRef, txn: &T) -> DocumentNode {
    let mut sorted_attrs: BTreeMap<String, Value> = BTreeMap::new();
    for (key, value) in element.attributes(txn) {
        if key == "ychange" {
            continue;
        }
        if let Out::Any(any) = value {
            if let Some(json_val) = yrs_any_to_json(&any) {
                sorted_attrs.insert(key.to_string(), json_val);
            }
        }
    }
    let attrs: Map<String, Value> = sorted_attrs.into_iter().collect();
    let content = read_y_children(element, txn);
    DocumentNode::with_attrs_and_content(element.tag().as_ref(), attrs, content)
}

pub(super) fn read_y_children<F: yrs::XmlFragment, T: ReadTxn>(
    parent: &F,
    txn: &T,
) -> Vec<DocumentNode> {
    let mut nodes = Vec::new();
    for child in parent.children(txn) {
        match child {
            XmlOut::Element(el) => nodes.push(read_y_element(&el, txn)),
            XmlOut::Text(text) => nodes.extend(read_y_text(&text, txn)),
            XmlOut::Fragment(_) => {}
        }
    }
    nodes
}

pub(super) fn read_top_level_child<T: ReadTxn>(child: XmlOut, txn: &T) -> DocumentNode {
    match child {
        XmlOut::Element(el) => read_y_element(&el, txn),
        XmlOut::Text(text) => paragraph_node(read_y_text(&text, txn)),
        XmlOut::Fragment(_) => paragraph_node(Vec::new()),
    }
}

/// Reads the shared XML fragment as a [`DocumentNode`] (`yFragmentToDocument`).
pub fn yfragment_to_document<T: ReadTxn>(fragment: &XmlFragmentRef, txn: &T) -> DocumentNode {
    let content = fragment
        .children(txn)
        .map(|child| read_top_level_child(child, txn))
        .collect();
    DocumentNode::with_content(node_type::DOC, content)
}

/// Reads the collaborative postmortem field (`"default"`) of a Yjs `Doc` as a [`DocumentNode`]
/// (`yDocToDocument`).
pub fn ydoc_to_document(doc: &Doc) -> DocumentNode {
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let txn = doc.transact();
    yfragment_to_document(&fragment, &txn)
}

/// Serializes a Yjs `Doc` to its published Markdown (`yDocToMarkdown`).
pub fn ydoc_to_markdown(doc: &Doc) -> String {
    document_to_markdown(&ydoc_to_document(doc))
}

/// Creates a Yjs `Doc` initialized from a v1 state update (`createYDocFromState`).
pub fn create_ydoc_from_state(state: &[u8]) -> Result<Doc, PostmortemDocumentRefusal> {
    let doc = Doc::new();
    if !state.is_empty() {
        let update = Update::decode_v1(state).map_err(|_| PostmortemDocumentRefusal::Failed)?;
        doc.transact_mut()
            .apply_update(update)
            .map_err(|_| PostmortemDocumentRefusal::Failed)?;
    }
    Ok(doc)
}

/// Encodes a Yjs `Doc`'s full state as a v1 update (`encodeYDocState` bytes).
pub fn encode_ydoc_state(doc: &Doc) -> Vec<u8> {
    doc.transact()
        .encode_state_as_update_v1(&StateVector::default())
}

pub(super) fn write_y_text_run<F: yrs::XmlFragment>(
    parent: &F,
    txn: &mut TransactionMut<'_>,
    index: u32,
    run: &[&DocumentNode],
) {
    let text_ref = parent.insert(txn, index, XmlTextPrelim::new(""));
    let deltas: Vec<Delta<Any>> = run
        .iter()
        .map(|node| {
            let s = node.text.as_deref().unwrap_or_default();
            Delta::Inserted(Any::String(Arc::from(s)), marks_to_yrs_attrs(&node.marks))
        })
        .collect();
    text_ref.apply_delta(txn, deltas);
}

pub(super) fn write_y_children<F: yrs::XmlFragment>(
    parent: &F,
    txn: &mut TransactionMut<'_>,
    nodes: &[DocumentNode],
) {
    let mut child_idx = 0u32;
    let mut text_run: Vec<&DocumentNode> = Vec::new();

    for node in nodes {
        if node.kind == node_type::TEXT {
            if node.text.as_deref().is_some_and(|t| !t.is_empty()) {
                text_run.push(node);
            }
            continue;
        }
        if !text_run.is_empty() {
            write_y_text_run(parent, txn, child_idx, &text_run);
            child_idx += 1;
            text_run.clear();
        }
        write_y_element(parent, txn, child_idx, node);
        child_idx += 1;
    }

    if !text_run.is_empty() {
        write_y_text_run(parent, txn, child_idx, &text_run);
    }
}

pub(super) fn write_y_element<F: yrs::XmlFragment>(
    parent: &F,
    txn: &mut TransactionMut<'_>,
    index: u32,
    node: &DocumentNode,
) {
    let element = parent.insert(txn, index, XmlElementPrelim::empty(node.kind.as_str()));
    for (key, value) in &node.attrs {
        if let Some(any) = json_to_yrs_any(value) {
            element.insert_attribute(txn, key.as_str(), any);
        }
    }
    write_y_children(&element, txn, &node.content);
}

pub(super) fn block_key(block: &DocumentNode) -> String {
    let md = document_to_markdown(&create_document(vec![block.clone()]));
    format!("{}\0{md}", block.kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockChange {
    Keep,
    Delete,
    Insert,
}

pub(super) struct BlockStep<'a> {
    pub(super) change: BlockChange,
    pub(super) block: Option<&'a DocumentNode>,
}

/// Computes minimal edit steps (LCS) transforming `current` keys into `target` blocks.
/// Returns `None` if `(rows + 1) * (cols + 1) > MAX_BLOCK_COMPARISONS`.
pub(super) fn get_block_steps<'a>(
    current: &[String],
    target: &'a [DocumentNode],
    target_keys: &[String],
) -> Option<Vec<BlockStep<'a>>> {
    let rows = current.len();
    let cols = target.len();
    let table_len = rows.checked_add(1)?.checked_mul(cols.checked_add(1)?)?;
    if table_len > MAX_BLOCK_COMPARISONS {
        return None;
    }

    let width = cols + 1;
    let mut lengths = vec![0u32; table_len];

    for row in (0..rows).rev() {
        for col in (0..cols).rev() {
            lengths[row * width + col] = if current[row] == target_keys[col] {
                lengths[(row + 1) * width + col + 1] + 1
            } else {
                lengths[(row + 1) * width + col].max(lengths[row * width + col + 1])
            };
        }
    }

    let mut steps = Vec::new();
    let mut row = 0usize;
    let mut col = 0usize;
    while row < rows && col < cols {
        if current[row] == target_keys[col] {
            steps.push(BlockStep {
                change: BlockChange::Keep,
                block: None,
            });
            row += 1;
            col += 1;
        } else if lengths[(row + 1) * width + col] >= lengths[row * width + col + 1] {
            steps.push(BlockStep {
                change: BlockChange::Delete,
                block: None,
            });
            row += 1;
        } else {
            steps.push(BlockStep {
                change: BlockChange::Insert,
                block: Some(&target[col]),
            });
            col += 1;
        }
    }
    while row < rows {
        steps.push(BlockStep {
            change: BlockChange::Delete,
            block: None,
        });
        row += 1;
    }
    while col < cols {
        steps.push(BlockStep {
            change: BlockChange::Insert,
            block: Some(&target[col]),
        });
        col += 1;
    }

    Some(steps)
}

/// Applies `document` to `doc`'s collaborative fragment, touching only top-level blocks that
/// read differently (`applyDocumentToYFragment`). Returns whether anything changed.
pub fn apply_document_to_y_fragment(doc: &Doc, document: &DocumentNode) -> bool {
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let empty_fallback = vec![DocumentNode::new(node_type::PARAGRAPH)];
    let target_blocks: &[DocumentNode] = if document.kind == node_type::DOC {
        if document.content.is_empty() {
            &empty_fallback
        } else {
            &document.content
        }
    } else {
        std::slice::from_ref(document)
    };

    let current_keys: Vec<String> = {
        let txn = doc.transact();
        fragment
            .children(&txn)
            .map(|child| block_key(&read_top_level_child(child, &txn)))
            .collect()
    };
    let target_keys: Vec<String> = target_blocks.iter().map(block_key).collect();

    let steps = get_block_steps(&current_keys, target_blocks, &target_keys);
    let is_unchanged = steps
        .as_ref()
        .is_some_and(|s| s.iter().all(|step| step.change == BlockChange::Keep));
    if is_unchanged {
        return false;
    }

    let mut txn = doc.transact_mut();
    match steps {
        None => {
            let len = fragment.len(&txn);
            if len > 0 {
                fragment.remove_range(&mut txn, 0, len);
            }
            for (idx, block) in target_blocks.iter().enumerate() {
                if let Ok(pos) = u32::try_from(idx) {
                    write_y_element(&fragment, &mut txn, pos, block);
                }
            }
        }
        Some(steps) => {
            let mut position = 0u32;
            for step in steps {
                match step.change {
                    BlockChange::Keep => {
                        position += 1;
                    }
                    BlockChange::Delete => {
                        fragment.remove_range(&mut txn, position, 1);
                    }
                    BlockChange::Insert => {
                        if let Some(block) = step.block {
                            write_y_element(&fragment, &mut txn, position, block);
                            position += 1;
                        }
                    }
                }
            }
        }
    }

    true
}

pub(super) fn top_level_blocks(document: &DocumentNode) -> Vec<DocumentNode> {
    let empty_para_key = block_key(&DocumentNode::new(node_type::PARAGRAPH));
    let source: &[DocumentNode] = if document.kind == node_type::DOC {
        &document.content
    } else {
        std::slice::from_ref(document)
    };
    source
        .iter()
        .filter(|block| block_key(block) != empty_para_key)
        .cloned()
        .collect()
}

/// Three-way block-level merge of an external Markdown edit (`base` -> `theirs`) into `doc`'s
/// collaborative fragment (`mergeMarkdownIntoYFragment`). Preserves concurrent unsaved edits
/// and comment marks on untouched blocks. Returns whether the fragment changed.
pub fn merge_markdown_into_y_fragment(doc: &Doc, base: Option<&str>, theirs: Option<&str>) -> bool {
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let base_blocks = top_level_blocks(&markdown_to_document(base.unwrap_or_default()));
    let their_blocks = top_level_blocks(&markdown_to_document(theirs.unwrap_or_default()));
    let base_keys: Vec<String> = base_blocks.iter().map(block_key).collect();
    let their_keys: Vec<String> = their_blocks.iter().map(block_key).collect();
    let current_keys: Vec<String> = {
        let txn = doc.transact();
        fragment
            .children(&txn)
            .map(|child| block_key(&read_top_level_child(child, &txn)))
            .collect()
    };

    let placeholder_current: Vec<DocumentNode> = current_keys
        .iter()
        .map(|key| DocumentNode::new(key.as_str()))
        .collect();

    let Some(their_steps) = get_block_steps(&base_keys, &their_blocks, &their_keys) else {
        return apply_document_to_y_fragment(doc, &create_document(their_blocks));
    };
    let Some(our_steps) = get_block_steps(&base_keys, &placeholder_current, &current_keys) else {
        return apply_document_to_y_fragment(doc, &create_document(their_blocks));
    };

    let mut base_to_current: Vec<Option<usize>> = vec![None; base_blocks.len()];
    let mut base_index = 0usize;
    let mut current_index = 0usize;
    for step in our_steps {
        match step.change {
            BlockChange::Keep => {
                if base_index < base_to_current.len() {
                    base_to_current[base_index] = Some(current_index);
                }
                base_index += 1;
                current_index += 1;
            }
            BlockChange::Delete => {
                base_index += 1;
            }
            BlockChange::Insert => {
                current_index += 1;
            }
        }
    }

    let mut deleted: HashSet<usize> = HashSet::new();
    let mut inserted_after: HashMap<isize, Vec<&DocumentNode>> = HashMap::new();
    let mut anchor: isize = -1;
    base_index = 0;

    for step in their_steps {
        match step.change {
            BlockChange::Keep => {
                if let Some(Some(here)) = base_to_current.get(base_index) {
                    anchor = isize::try_from(*here).unwrap_or(anchor);
                }
                base_index += 1;
            }
            BlockChange::Delete => {
                if let Some(Some(here)) = base_to_current.get(base_index) {
                    deleted.insert(*here);
                    anchor = isize::try_from(*here).unwrap_or(anchor);
                } else {
                    let mut next_kept = isize::try_from(current_keys.len()).unwrap_or(0);
                    for mapped in base_to_current.iter().flatten() {
                        let mapped_i = isize::try_from(*mapped).unwrap_or(0);
                        if mapped_i > anchor && mapped_i < next_kept {
                            next_kept = mapped_i;
                        }
                    }
                    anchor = anchor.max(next_kept - 1);
                }
                base_index += 1;
            }
            BlockChange::Insert => {
                if let Some(block) = step.block {
                    inserted_after.entry(anchor).or_default().push(block);
                }
            }
        }
    }

    if deleted.is_empty() && inserted_after.is_empty() {
        return false;
    }

    let mut txn = doc.transact_mut();
    let len_isize = isize::try_from(current_keys.len()).unwrap_or(0);
    for index in (-1..len_isize).rev() {
        if let Some(to_insert) = inserted_after.get(&index) {
            if let Ok(base_pos) = u32::try_from(index + 1) {
                for (offset, block) in to_insert.iter().enumerate() {
                    if let Ok(offset_u32) = u32::try_from(offset) {
                        write_y_element(&fragment, &mut txn, base_pos + offset_u32, block);
                    }
                }
            }
        }
        if index >= 0 {
            if let Ok(idx_usize) = usize::try_from(index) {
                if deleted.contains(&idx_usize) {
                    if let Ok(idx_u32) = u32::try_from(idx_usize) {
                        fragment.remove_range(&mut txn, idx_u32, 1);
                    }
                }
            }
        }
    }

    if fragment.len(&txn) == 0 {
        let empty = DocumentNode::new(node_type::PARAGRAPH);
        write_y_element(&fragment, &mut txn, 0, &empty);
    }

    true
}

/// Builds a fresh Yjs `Doc` holding `markdown` (`createYDocFromMarkdown`).
pub fn create_ydoc_from_markdown(markdown: &str) -> Doc {
    let doc = Doc::new();
    apply_document_to_y_fragment(&doc, &markdown_to_document(markdown));
    doc
}

/// Applies `markdown` to an existing Yjs `Doc`, returning whether anything changed
/// (`applyMarkdownToYDoc`).
pub fn apply_markdown_to_ydoc(doc: &Doc, markdown: &str) -> bool {
    apply_document_to_y_fragment(doc, &markdown_to_document(markdown))
}

/// Result of merging an external note into an existing Yjs state (`MergedPostmortemNote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPostmortemNote {
    /// Full compacted Yjs v1 state after merging.
    pub state: Vec<u8>,
    /// Incremental Yjs v1 update emitted by the merge, or `None` if nothing changed.
    pub update: Option<Vec<u8>>,
}

/// Merges `note` (written elsewhere) into `state` when `note != written_markdown.unwrap_or("")`
/// (`mergeNoteIntoState`). Returns `Ok(None)` when `note` already matches `written_markdown`.
pub fn merge_note_into_state(
    state: &[u8],
    written_markdown: Option<&str>,
    note: &str,
) -> Result<Option<MergedPostmortemNote>, PostmortemDocumentRefusal> {
    if written_markdown.unwrap_or_default() == note {
        return Ok(None);
    }

    let doc = create_ydoc_from_state(state)?;
    let updates: Arc<StdMutex<Vec<Vec<u8>>>> = Arc::new(StdMutex::new(Vec::new()));
    let captured = updates.clone();
    doc.observe_update_v1("merge-note", move |_, event| {
        if let Ok(mut list) = captured.lock() {
            list.push(event.update.clone());
        }
    })
    .map_err(|_| PostmortemDocumentRefusal::Failed)?;

    merge_markdown_into_y_fragment(&doc, written_markdown, Some(note));
    let _ = doc.unobserve_update_v1("merge-note");

    let captured_updates = updates
        .lock()
        .map(|mut list| std::mem::take(&mut *list))
        .unwrap_or_default();

    let update = if captured_updates.is_empty() {
        None
    } else if captured_updates.len() == 1 {
        captured_updates.into_iter().next()
    } else {
        Some(
            merge_updates_v1(captured_updates.iter().map(Vec::as_slice))
                .map_err(|_| PostmortemDocumentRefusal::Failed)?,
        )
    };

    Ok(Some(MergedPostmortemNote {
        state: encode_ydoc_state(&doc),
        update,
    }))
}

/// Rebases `editing_started_markdown` when an external note change (`written_markdown` -> `note`)
/// lands during an open editing session (`rebaseEditingStartedMarkdown`).
pub fn rebase_editing_started_markdown(
    editing_started_markdown: Option<&str>,
    written_markdown: Option<&str>,
    note: &str,
) -> Option<String> {
    let started = editing_started_markdown?;
    let doc = create_ydoc_from_markdown(started);
    merge_markdown_into_y_fragment(&doc, written_markdown, Some(note));
    Some(ydoc_to_markdown(&doc))
}

// ============================================================================
// Mentions extraction & attribution (`DocumentYjs.ts` + `PostmortemCollaboration.ts`)
// ============================================================================

/// Returns distinct lowercased UUIDs of people mentioned in `document`, in order of first
/// appearance (`getMentionedIds`). Non-UUIDs are ignored.
pub fn get_mentioned_ids(document: &DocumentNode) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    walk_document(document, |node, _| {
        if node.kind != node_type::MENTION {
            return;
        }
        let Some(raw_id) = node.attrs.get("id").and_then(Value::as_str) else {
            return;
        };
        let trimmed = raw_id.trim();
        if !is_object_id(trimmed) {
            return;
        }
        let normalized = trimmed.to_ascii_lowercase();
        if seen.insert(normalized.clone()) {
            ids.push(normalized);
        }
    });

    ids
}

/// Returns distinct lowercased UUIDs of people mentioned in a Yjs v1 `state`.
pub fn get_mentioned_ids_from_state(
    state: &[u8],
) -> Result<Vec<String>, PostmortemDocumentRefusal> {
    let doc = create_ydoc_from_state(state)?;
    Ok(get_mentioned_ids(&ydoc_to_document(&doc)))
}

pub(super) struct DecodedUpdateItem {
    pub(super) id: ID,
    pub(super) parent_id: Option<ID>,
    pub(super) parent_sub: Option<Arc<str>>,
    pub(super) content: ItemContent,
}

/// Extracts the lowercased UUIDs of people newly mentioned by a single Yjs v1 `update` alone,
/// without needing the document (`getMentionedIdsInsertedBy`, #13703 / #14116).
///
/// Matches Node's exact rules:
/// - Finds live (not deleted in `update`'s delete set) `XmlElement("mention")` items inserted
///   by this update.
/// - Finds live `ItemContent::Any` items in the same update whose `parent` is one of those
///   mention element IDs and whose `parent_sub == Some("id")`, taking the first string value
///   if it is a valid UUID.
/// - Returns each unique lowercased UUID once in order; returns empty for malformed bytes.
pub fn get_mentioned_ids_inserted_by(update: &[u8]) -> Vec<String> {
    let Ok((items, delete_set)) = decode_update_v1_items(update) else {
        return Vec::new();
    };

    let mut mention_elements: HashSet<ID> = HashSet::new();
    for item in &items {
        if let ItemContent::Type(branch) = &item.content {
            if matches!(branch.type_ref(), TypeRef::XmlElement(name) if name.as_ref() == node_type::MENTION)
                && !delete_set.contains(&item.id)
            {
                mention_elements.insert(item.id);
            }
        }
    }

    if mention_elements.is_empty() {
        return Vec::new();
    }

    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for item in &items {
        if item.parent_sub.as_deref() != Some("id") {
            continue;
        }
        let Some(parent_id) = item.parent_id else {
            continue;
        };
        if !mention_elements.contains(&parent_id) || delete_set.contains(&item.id) {
            continue;
        }
        let ItemContent::Any(values) = &item.content else {
            continue;
        };
        let Some(Any::String(raw_id)) = values.first() else {
            continue;
        };
        let trimmed = raw_id.trim();
        if !is_object_id(trimmed) {
            continue;
        }
        let normalized = trimmed.to_ascii_lowercase();
        if seen.insert(normalized.clone()) {
            ids.push(normalized);
        }
    }

    ids
}

pub(super) fn decode_update_v1_items(
    data: &[u8],
) -> Result<(Vec<DecodedUpdateItem>, IdSet), yrs::encoding::read::Error> {
    let mut decoder = DecoderV1::from(data);
    let clients_len: u32 = decoder.read_var()?;
    let mut items = Vec::new();

    for _ in 0..clients_len {
        let blocks_len: u32 = decoder.read_var()?;
        let client = decoder.read_client()?;
        let mut clock: u32 = decoder.read_var()?;

        for _ in 0..blocks_len {
            let id = ID::new(client, clock);
            let info = decoder.read_info()?;
            match info {
                BLOCK_SKIP_REF_NUMBER => {
                    let len: u32 = decoder.read_var()?;
                    if len == 0 {
                        return Err(yrs::encoding::read::Error::UnexpectedValue);
                    }
                    clock = clock.saturating_add(len);
                }
                BLOCK_GC_REF_NUMBER => {
                    let len: u32 = decoder.read_len()?;
                    if len == 0 {
                        return Err(yrs::encoding::read::Error::UnexpectedValue);
                    }
                    clock = clock.saturating_add(len);
                }
                info => {
                    let cant_copy_parent_info = info & (HAS_ORIGIN | HAS_RIGHT_ORIGIN) == 0;
                    if info & HAS_ORIGIN != 0 {
                        let _ = decoder.read_left_id()?;
                    }
                    if info & HAS_RIGHT_ORIGIN != 0 {
                        let _ = decoder.read_right_id()?;
                    }
                    let parent_id = if cant_copy_parent_info {
                        if decoder.read_parent_info()? {
                            let _ = decoder.read_string()?;
                            None
                        } else {
                            Some(decoder.read_left_id()?)
                        }
                    } else {
                        None
                    };
                    let parent_sub = if cant_copy_parent_info && (info & HAS_PARENT_SUB != 0) {
                        Some(Arc::from(decoder.read_string()?))
                    } else {
                        None
                    };
                    let content = ItemContent::decode(&mut decoder, info)?;
                    let len = content.len_utf16();
                    if len > 0 {
                        clock = clock.saturating_add(len);
                        items.push(DecodedUpdateItem {
                            id,
                            parent_id,
                            parent_sub,
                            content,
                        });
                    }
                }
            }
        }
    }

    let delete_set = IdSet::decode(&mut decoder)?;
    Ok((items, delete_set))
}

/// Builds the JSONB payload mapping `{ mentionedUserId: editorUserId }` for an edit's newly
/// introduced mentions (`toMentionedByUserIdsJson`), or `None` if there is no editor or no
/// mentions.
pub fn to_mentioned_by_user_ids_json(
    mentioned_user_ids: &[String],
    editor_user_id: Option<Uuid>,
) -> Option<String> {
    let editor = editor_user_id?.to_string().to_ascii_lowercase();
    if mentioned_user_ids.is_empty() {
        return None;
    }
    let mut map: Map<String, Value> = Map::with_capacity(mentioned_user_ids.len());
    for id in mentioned_user_ids {
        map.insert(id.to_ascii_lowercase(), Value::String(editor.clone()));
    }
    serde_json::to_string(&Value::Object(map)).ok()
}

/// A group of newly mentioned users attributed to a single author (`PostmortemMentionsByAuthor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmortemMentionsByAuthor {
    /// Who mentioned them, or `None` when no single author can be named.
    pub mentioned_by_user_id: Option<String>,
    /// Mentioned user IDs in the order they appeared.
    pub user_ids: Vec<String>,
}

/// Groups newly mentioned users by the editor who first mentioned them (`groupMentionsByAuthor`).
///
/// Only credits a `mentioned_by_user_ids` entry if that user actually edited in the session;
/// falls back to the session's sole editor if there was only one, or `None` otherwise.
pub fn group_mentions_by_author(
    user_ids: &[String],
    mentioned_by_user_ids: &HashMap<String, String>,
    editor_user_ids: &[String],
) -> Vec<PostmortemMentionsByAuthor> {
    let editors: HashSet<String> = editor_user_ids
        .iter()
        .map(|id| id.to_ascii_lowercase())
        .collect();
    let sole_editor: Option<String> = if editors.len() == 1 {
        editors.iter().next().cloned()
    } else {
        None
    };

    let mut groups: Vec<PostmortemMentionsByAuthor> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for user_id in user_ids {
        let lower = user_id.to_ascii_lowercase();
        let said = mentioned_by_user_ids
            .get(&lower)
            .map(|s| s.to_ascii_lowercase());
        let author = match said {
            Some(ref s) if editors.contains(s) => Some(s.clone()),
            _ => sole_editor.clone(),
        };
        let key = author.clone().unwrap_or_default();
        if let Some(&idx) = index_by_key.get(&key) {
            groups[idx].user_ids.push(user_id.clone());
        } else {
            let idx = groups.len();
            index_by_key.insert(key, idx);
            groups.push(PostmortemMentionsByAuthor {
                mentioned_by_user_id: author,
                user_ids: vec![user_id.clone()],
            });
        }
    }

    groups
}

/// Extracts plain-text context around the first block mentioning any of `user_ids`
/// (`getMentionContext`).
pub fn get_mention_context(state: &[u8], user_ids: &[String]) -> String {
    let Ok(doc) = create_ydoc_from_state(state) else {
        return String::new();
    };
    let document = ydoc_to_document(&doc);
    let wanted: HashSet<String> = user_ids.iter().map(|id| id.to_ascii_lowercase()).collect();

    for block in &document.content {
        let mentions = get_mentioned_ids(&DocumentNode::with_content(
            node_type::DOC,
            vec![block.clone()],
        ));
        if mentions.iter().any(|id| wanted.contains(id)) {
            return get_document_plain_text(block);
        }
    }

    String::new()
}
