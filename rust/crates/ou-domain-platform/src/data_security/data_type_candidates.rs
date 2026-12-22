//! Grouping unplaced fields across stores into candidate custom data types (Node's
//! `Utils/DataSecurity/DataTypeCandidates.ts`, #10371, at `9d77202ce4e`). Pure.

use super::ai::facts::sha256_hex;
use ou_data_classifier::field_name_hints::field_name_words;
use ou_data_classifier::js::JsString;
use ou_data_classifier::unplaced_fields::{UnplacedField, UnplacedValueShape, MAX_FIELD_SHAPES};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Minimum fields in a candidate group (`MIN_CANDIDATE_FIELDS`).
pub const MIN_CANDIDATE_FIELDS: usize = 3;
/// Minimum distinct stores in a candidate group (`MIN_CANDIDATE_STORES`).
pub const MIN_CANDIDATE_STORES: usize = 2;
/// Share of values one skeleton must have (`DOMINANT_SKELETON_SHARE`).
pub const DOMINANT_SKELETON_SHARE: f64 = 0.6;
/// Max input fields read (`MAX_CANDIDATE_INPUT_FIELDS`).
pub const MAX_CANDIDATE_INPUT_FIELDS: usize = 20_000;
/// Max fields kept in one candidate (`MAX_CANDIDATE_FIELDS`).
pub const MAX_CANDIDATE_FIELDS: usize = 50;

const OPTIONAL_SEPARATORS: &[char] = &['-', '_', ' ', '.', '/'];

const GENERIC_NAME_WORDS: &[&str] = &[
    "no",
    "nr",
    "num",
    "nbr",
    "number",
    "numero",
    "nummer",
    "id",
    "ids",
    "ident",
    "identifier",
    "ref",
    "refs",
    "reference",
    "code",
    "key",
    "value",
    "val",
    "data",
    "info",
    "field",
    "col",
    "column",
    "attr",
    "attribute",
    "attributes",
    "txt",
    "text",
    "str",
    "string",
    "the",
    "of",
    "and",
    "de",
    "du",
    "la",
    "le",
    "el",
    "der",
    "die",
    "das",
    "und",
    "resource",
];

/// Input unplaced field from one store (`CandidateInputField`).
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateInputField {
    /// Store id.
    pub data_store_id: String,
    /// Store name.
    pub store_name: String,
    /// Store kind.
    pub store_kind: String,
    /// Service id (for telemetry stores).
    pub service_id: Option<String>,
    /// Unplaced field description.
    pub field: UnplacedField,
}

/// Candidate field annotated with its own name words (`DataTypeCandidateField`).
#[derive(Debug, Clone, PartialEq)]
pub struct DataTypeCandidateField {
    /// Store id.
    pub data_store_id: String,
    /// Store name.
    pub store_name: String,
    /// Store kind.
    pub store_kind: String,
    /// Service id (for telemetry stores).
    pub service_id: Option<String>,
    /// Unplaced field description.
    pub field: UnplacedField,
    /// Own name words.
    pub name_words: Vec<String>,
}

/// Grouped candidate custom data type (`DataTypeCandidate`).
#[derive(Debug, Clone, PartialEq)]
pub struct DataTypeCandidate {
    /// Stable group key (`data-type:<16 hex>`).
    pub key: String,
    /// Value skeleton (`"A9"`, etc.).
    pub skeleton: String,
    /// Most-shared significant words (up to 10).
    pub words: Vec<String>,
    /// Fields in the group (up to [`MAX_CANDIDATE_FIELDS`]).
    pub fields: Vec<DataTypeCandidateField>,
    /// Distinct stores count.
    pub stores: usize,
    /// Merged shapes across all fields in the group.
    pub shapes: Vec<UnplacedValueShape>,
    /// Total values across all fields in the group.
    pub values: usize,
}

/// `shapeSkeleton`: collapses runs of `A`, `a`, `9` and strips optional separators.
pub fn shape_skeleton(shape: &str) -> String {
    let mut skeleton = String::new();
    let mut previous: Option<char> = None;
    for ch in shape.chars() {
        if OPTIONAL_SEPARATORS.contains(&ch) {
            continue;
        }
        let is_run = matches!(ch, 'A' | 'a' | '9');
        if !is_run || previous != Some(ch) {
            skeleton.push(ch);
        }
        previous = is_run.then_some(ch);
    }
    skeleton
}

fn is_not_an_identifier_shape(shape: &str) -> bool {
    // 2026-11-23, 2026-11-23T12:00:00
    if shape.starts_with("9999-99-99") {
        return true;
    }
    // 12:00, 12:00:00.000
    if shape.starts_with("9:99") || shape.starts_with("99:99") {
        return true;
    }
    // 23.11.2026, 11/23/26
    let bytes = shape.as_bytes();
    if let Some(sep) = bytes
        .iter()
        .copied()
        .find(|b| matches!(b, b'.' | b'/' | b'-'))
    {
        let parts: Vec<&str> = shape.split(sep as char).collect();
        if parts.len() == 3
            && (1..=2).contains(&parts[0].len())
            && parts[0].bytes().all(|b| b == b'9')
            && (1..=2).contains(&parts[1].len())
            && parts[1].bytes().all(|b| b == b'9')
            && (2..=4).contains(&parts[2].len())
            && parts[2].bytes().all(|b| b == b'9')
        {
            return true;
        }
    }
    // 3.14, -12,50
    let body = shape.strip_prefix('-').unwrap_or(shape);
    if let Some((left, right)) = body.split_once('.').or_else(|| body.split_once(',')) {
        if !left.is_empty()
            && !right.is_empty()
            && left.bytes().all(|b| b == b'9')
            && right.bytes().all(|b| b == b'9')
        {
            return true;
        }
    }
    false
}

/// `getFieldSkeleton`: dominant skeleton of a field, or `None` if mixed or non-identifier.
pub fn get_field_skeleton(field: &UnplacedField) -> Option<String> {
    let mut shares: HashMap<String, f64> = HashMap::new();
    let mut top_shape: Option<&UnplacedValueShape> = None;
    for shape in &field.shapes {
        let skel = shape_skeleton(&shape.shape);
        *shares.entry(skel).or_default() += shape.share;
        if top_shape.is_none_or(|top| shape.share > top.share) {
            top_shape = Some(shape);
        }
    }
    let mut best: Option<(String, f64)> = None;
    for (skeleton, share) in shares {
        let better = match &best {
            None => true,
            Some((best_skel, best_share)) => {
                share > *best_share || ((share - *best_share).abs() == 0.0 && skeleton < *best_skel)
            }
        };
        if better {
            best = Some((skeleton, share));
        }
    }
    let (best_skel, best_share) = best?;
    if best_share + 1e-9 < DOMINANT_SKELETON_SHARE || !best_skel.contains('9') {
        return None;
    }
    if top_shape.is_some_and(|top| is_not_an_identifier_shape(&top.shape)) {
        return None;
    }
    Some(best_skel)
}

fn normalize_word(word: &str) -> String {
    let lower = word.to_lowercase();
    if lower.len() > 4 && lower.ends_with("ies") {
        return format!("{}y", &lower[..lower.len() - 3]);
    }
    if lower.len() > 4 && lower.ends_with('s') && !lower.ends_with("ss") {
        return lower[..lower.len() - 1].to_string();
    }
    lower
}

/// `isSignificantWord`: not generic, at least 3 chars, not digits-only.
pub fn is_significant_word(word: &str) -> bool {
    word.len() >= 3
        && !GENERIC_NAME_WORDS.contains(&word)
        && !word.bytes().all(|b| b.is_ascii_digit())
}

/// `getOwnNameWords`: last dotted segment's normalized words, plus the segment before if the last
/// has no significant word.
pub fn get_own_name_words(location: &str) -> Vec<String> {
    let parts: Vec<&str> = location.split('.').filter(|p| !p.is_empty()).collect();
    let mut words: Vec<String> = Vec::new();
    let len = parts.len();
    for offset in 0..len {
        let index = len - 1 - offset;
        let part_js = JsString::from(parts[index]);
        let part_words: Vec<String> = field_name_words(part_js.as_js())
            .into_iter()
            .map(|w| normalize_word(&w))
            .collect();
        let has_significant = part_words.iter().any(|w| is_significant_word(w));
        let mut combined = part_words;
        combined.extend(words);
        words = combined;
        if has_significant || offset >= 1 {
            break;
        }
    }
    words
}

fn edit_distance_at_most_one(a: &str, b: &str) -> bool {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.len().abs_diff(bc.len()) > 1 {
        return false;
    }
    let mut index = 0usize;
    while index < ac.len() && index < bc.len() && ac[index] == bc[index] {
        index += 1;
    }
    if ac.len() == bc.len() {
        return ac.get(index + 1..) == bc.get(index + 1..);
    }
    if ac.len() > bc.len() {
        ac.get(index + 1..) == bc.get(index..)
    } else {
        ac.get(index..) == bc.get(index + 1..)
    }
}

/// `isSameNameWord`: identical, prefix match (both >= 4), or edit distance <= 1 (both >= 5).
pub fn is_same_name_word(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a.len() >= 4 && b.len() >= 4 && (a.starts_with(b) || b.starts_with(a)) {
        return true;
    }
    a.len() >= 5 && b.len() >= 5 && edit_distance_at_most_one(a, b)
}

struct UnionFind {
    parents: Vec<usize>,
}

impl UnionFind {
    fn new(size: usize) -> Self {
        Self {
            parents: (0..size).collect(),
        }
    }

    fn find(&mut self, index: usize) -> usize {
        let mut root = index;
        while self.parents[root] != root {
            root = self.parents[root];
        }
        let mut step = index;
        while self.parents[step] != root {
            let next = self.parents[step];
            self.parents[step] = root;
            step = next;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            let hi = ra.max(rb);
            let lo = ra.min(rb);
            self.parents[hi] = lo;
        }
    }
}

/// `getDataTypeCandidateKey`.
pub fn get_data_type_candidate_key(skeleton: &str, word: &str) -> String {
    let digest = sha256_hex(&format!("{skeleton}\n{word}"));
    format!("data-type:{}", &digest[..16])
}

fn merge_shapes(fields: &[DataTypeCandidateField]) -> Vec<UnplacedValueShape> {
    let mut weights: HashMap<String, f64> = HashMap::new();
    let mut total = 0.0_f64;
    for entry in fields {
        #[allow(clippy::cast_precision_loss)]
        let values = entry.field.value_count.max(1) as f64;
        total += values;
        for shape in &entry.field.shapes {
            *weights.entry(shape.shape.clone()).or_default() += shape.share * values;
        }
    }
    let mut entries: Vec<(String, f64)> = weights.into_iter().collect();
    entries.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries
        .into_iter()
        .take(MAX_FIELD_SHAPES)
        .map(|(shape, weight)| UnplacedValueShape {
            shape,
            share: if total > 0.0 {
                ((weight / total) * 100.0).round() / 100.0
            } else {
                0.0
            },
        })
        .collect()
}

fn rank_words(fields: &[DataTypeCandidateField]) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for entry in fields {
        let unique: HashSet<&String> = entry
            .name_words
            .iter()
            .filter(|w| is_significant_word(w))
            .collect();
        for word in unique {
            *counts.entry(word.clone()).or_default() += 1;
        }
    }
    let mut ranked: Vec<(String, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.len().cmp(&b.0.len()))
            .then_with(|| a.0.cmp(&b.0))
    });
    if !ranked.is_empty() {
        return ranked.into_iter().map(|(w, _)| w).collect();
    }
    fields
        .first()
        .map(|f| vec![f.name_words.join(" ")])
        .unwrap_or_default()
}

/// `findDataTypeCandidates`: groups unplaced fields into candidate custom data types.
pub fn find_data_type_candidates(input: &[CandidateInputField]) -> Vec<DataTypeCandidate> {
    struct Annotated {
        field: DataTypeCandidateField,
        skeleton: String,
    }
    let mut fields: Vec<Annotated> = Vec::new();
    for entry in input.iter().take(MAX_CANDIDATE_INPUT_FIELDS) {
        let Some(skeleton) = get_field_skeleton(&entry.field) else {
            continue;
        };
        let name_words = get_own_name_words(&entry.field.location);
        if name_words.is_empty() {
            continue;
        }
        fields.push(Annotated {
            field: DataTypeCandidateField {
                data_store_id: entry.data_store_id.clone(),
                store_name: entry.store_name.clone(),
                store_kind: entry.store_kind.clone(),
                service_id: entry.service_id.clone(),
                field: entry.field.clone(),
                name_words,
            },
            skeleton,
        });
    }

    let mut unions = UnionFind::new(fields.len());
    let mut by_skeleton: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, item) in fields.iter().enumerate() {
        by_skeleton
            .entry(item.skeleton.as_str())
            .or_default()
            .push(index);
    }

    for indexes in by_skeleton.values() {
        let mut fields_by_word: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut fields_by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for &index in indexes {
            let sig_words: Vec<String> = fields[index]
                .field
                .name_words
                .iter()
                .filter(|w| is_significant_word(w))
                .cloned()
                .collect();
            if sig_words.is_empty() {
                let name = fields[index].field.name_words.join(" ");
                fields_by_name.entry(name).or_default().push(index);
                continue;
            }
            let unique: HashSet<String> = sig_words.into_iter().collect();
            for word in unique {
                fields_by_word.entry(word).or_default().push(index);
            }
        }
        for group in fields_by_word.values().chain(fields_by_name.values()) {
            if let Some(&first) = group.first() {
                for &other in &group[1..] {
                    unions.union(first, other);
                }
            }
        }
        let words: Vec<String> = fields_by_word.keys().cloned().collect();
        for a in 0..words.len() {
            for b in (a + 1)..words.len() {
                if is_same_name_word(&words[a], &words[b]) {
                    if let (Some(fa), Some(fb)) = (
                        fields_by_word.get(&words[a]).and_then(|v| v.first()),
                        fields_by_word.get(&words[b]).and_then(|v| v.first()),
                    ) {
                        unions.union(*fa, *fb);
                    }
                }
            }
        }
    }

    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for index in 0..fields.len() {
        let root = unions.find(index);
        groups.entry(root).or_default().push(index);
    }

    let mut candidates: Vec<DataTypeCandidate> = Vec::new();
    for indexes in groups.into_values() {
        let stores: HashSet<&str> = indexes
            .iter()
            .map(|&idx| fields[idx].field.data_store_id.as_str())
            .collect();
        if indexes.len() < MIN_CANDIDATE_FIELDS || stores.len() < MIN_CANDIDATE_STORES {
            continue;
        }
        let skeleton = fields[indexes[0]].skeleton.clone();
        let mut ordered: Vec<DataTypeCandidateField> = indexes
            .into_iter()
            .map(|idx| fields[idx].field.clone())
            .collect();
        ordered.sort_by(|a, b| {
            b.field
                .value_count
                .cmp(&a.field.value_count)
                .then_with(|| a.data_store_id.cmp(&b.data_store_id))
                .then_with(|| a.field.location.cmp(&b.field.location))
        });
        let words = rank_words(&ordered);
        let top_word = words.first().map(String::as_str).unwrap_or_default();
        let key = get_data_type_candidate_key(&skeleton, top_word);
        let shapes = merge_shapes(&ordered);
        let values: usize = ordered.iter().map(|e| e.field.value_count).sum();
        let store_count = stores.len();
        candidates.push(DataTypeCandidate {
            key,
            skeleton,
            words: words.into_iter().take(10).collect(),
            fields: ordered.into_iter().take(MAX_CANDIDATE_FIELDS).collect(),
            stores: store_count,
            shapes,
            values,
        });
    }

    candidates.sort_by(|a, b| {
        b.fields
            .len()
            .cmp(&a.fields.len())
            .then_with(|| b.stores.cmp(&a.stores))
            .then_with(|| a.key.cmp(&b.key))
    });
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_field(store: &str, loc: &str, shape: &str) -> CandidateInputField {
        CandidateInputField {
            data_store_id: store.to_string(),
            store_name: store.to_string(),
            store_kind: "PostgreSQL".to_string(),
            service_id: None,
            field: UnplacedField {
                location: loc.to_string(),
                location_kind: "Column".to_string(),
                neighbours: vec![],
                shapes: vec![UnplacedValueShape {
                    shape: shape.to_string(),
                    share: 0.95,
                }],
                value_count: 50,
                average_length: 10.0,
            },
        }
    }

    #[test]
    fn groups_fields_by_skeleton_and_similar_name_words() {
        assert_eq!(shape_skeleton("AA-9999999"), "A9");
        assert_eq!(shape_skeleton("AA9999999"), "A9");
        assert!(is_same_name_word("policy", "police"));
        assert!(is_same_name_word("cust", "customer"));

        let candidates = find_data_type_candidates(&[
            mk_field("s1", "public.claims.policy_no", "AA-9999999"),
            mk_field("s2", "public.users.policyNumber", "AA9999999"),
            mk_field("s3", "public.billing.police_nr", "AA-9999999"),
        ]);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].stores, 3);
        assert_eq!(candidates[0].fields.len(), 3);
        assert_eq!(candidates[0].skeleton, "A9");
    }
}
