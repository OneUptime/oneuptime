//! The trees of calls the profile routes answer with: a window's stacks laid over one another, as
//! Node's `ProfileAggregationService` nests them.
//!
//! A program that calls itself again and again sends stacks of tens of thousands of frames. So a
//! tree is kept as a list whose nodes name their children by place, and is written by a loop: to
//! follow it a step of the thread's stack for every frame could end the process.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// A frame of a stack: its function, file, line and type.
pub(crate) type Frame = (String, String, i64, String);

/// The most frames below a root that are written for who reads the answer as a [`Value`]: each is
/// two levels of JSON, of which `serde_json` reads 127.
pub(crate) const READABLE_FRAMES: usize = 60;

/// What a tree counts at each of its frames.
pub(crate) trait Weight: Default {
    /// What the heaviest of a frame's children has most of.
    fn size(&self) -> u64;

    /// What a node says of it.
    fn fields(&self) -> Map<String, Value>;
}

/// The time of the stacks that go through a frame, and of those that end there.
#[derive(Debug, Default)]
pub(crate) struct Time {
    own: u64,
    total: u64,
}

impl Time {
    /// Counts a stack of `value`, which ends at this frame or goes on below it.
    pub(crate) fn add(&mut self, value: u64, ends_here: bool) {
        self.total = self.total.saturating_add(value);
        if ends_here {
            self.own = self.own.saturating_add(value);
        }
    }
}

impl Weight for Time {
    fn size(&self) -> u64 {
        self.total
    }

    fn fields(&self) -> Map<String, Value> {
        Map::from_iter([
            ("selfValue".to_owned(), json!(self.own)),
            ("totalValue".to_owned(), json!(self.total)),
        ])
    }
}

/// A frame's time in the window before and in the one it is compared with.
#[derive(Debug, Default)]
pub(crate) struct TimeInBoth {
    pub(crate) baseline: Time,
    pub(crate) comparison: Time,
}

impl Weight for TimeInBoth {
    fn size(&self) -> u64 {
        self.comparison.total.max(self.baseline.total)
    }

    fn fields(&self) -> Map<String, Value> {
        let change = |of: fn(&Time) -> u64| of(&self.comparison) as i64 - of(&self.baseline) as i64;
        let delta = change(|time| time.total);
        let delta_percent = match (self.baseline.total, self.comparison.total) {
            (0, 0) => 0.0,
            (0, _) => 100.0,
            (baseline, _) => ((delta as f64) / (baseline as f64)) * 100.0,
        };
        Map::from_iter([
            ("baselineValue".to_owned(), json!(self.baseline.total)),
            ("comparisonValue".to_owned(), json!(self.comparison.total)),
            ("delta".to_owned(), json!(delta)),
            (
                "deltaPercent".to_owned(),
                json!((delta_percent * 100.0).round() / 100.0),
            ),
            ("selfBaselineValue".to_owned(), json!(self.baseline.own)),
            ("selfComparisonValue".to_owned(), json!(self.comparison.own)),
            ("selfDelta".to_owned(), json!(change(|time| time.own))),
        ])
    }
}

/// A frame's function, file and line, by which the stacks through it are laid over one another.
type Place = (String, String, i64);

#[derive(Debug, Default)]
struct Node<W> {
    frame_type: String,
    weight: W,
    /// Where each child is in the tree's list.
    children: BTreeMap<Place, usize>,
}

/// A tree of calls.
#[derive(Debug)]
pub(crate) struct CallTree<W> {
    /// The root, then every frame after the one it is below.
    nodes: Vec<Node<W>>,
}

impl<W: Weight> CallTree<W> {
    pub(crate) fn new() -> Self {
        Self {
            nodes: vec![Node::default()],
        }
    }

    /// Lays a stack, the frame nearest the root first, over those there are: `count` counts it at
    /// the root and at each frame, told whether the stack ends there.
    pub(crate) fn add_stack(&mut self, frames: &[Frame], count: impl Fn(&mut W, bool)) {
        let mut at = 0;
        if let Some(root) = self.nodes.first_mut() {
            count(&mut root.weight, frames.is_empty());
        }
        for (depth, (function, file, line, frame_type)) in frames.iter().enumerate() {
            let place = (function.clone(), file.clone(), *line);
            let next = self.nodes.len();
            let child = *self.nodes[at].children.entry(place).or_insert(next);
            if child == next {
                self.nodes.push(Node {
                    frame_type: frame_type.clone(),
                    ..Node::default()
                });
            }
            count(&mut self.nodes[child].weight, depth + 1 == frames.len());
            at = child;
        }
    }

    /// The tree as JSON: each node holds its children, the heaviest first.
    pub(crate) fn to_json(&self) -> String {
        let root = ("root".to_owned(), String::new(), 0);
        let mut out = String::new();
        // The children still to write of the node being written and of each it is in.
        let mut open = vec![self.open_node(&mut out, &root, 0)];
        while let Some(children) = open.last_mut() {
            let Some((place, child)) = children.next() else {
                out.push_str("]}");
                open.pop();
                continue;
            };
            if !out.ends_with('[') {
                out.push(',');
            }
            let below = self.open_node(&mut out, place, child);
            open.push(below);
        }
        out
    }

    /// Writes a node up to its first child, and answers with its children, the heaviest first.
    fn open_node(
        &self,
        out: &mut String,
        (function, file, line): &Place,
        at: usize,
    ) -> std::vec::IntoIter<(&Place, usize)> {
        let node = &self.nodes[at];
        let mut fields = Map::from_iter([
            ("functionName".to_owned(), json!(function)),
            ("fileName".to_owned(), json!(file)),
            ("lineNumber".to_owned(), json!(line)),
            ("frameType".to_owned(), json!(node.frame_type)),
        ]);
        fields.extend(node.weight.fields());
        push_open_object(out, fields);
        out.push_str(r#","children":["#);

        let mut children: Vec<(&Place, usize)> = node
            .children
            .iter()
            .map(|(place, child)| (place, *child))
            .collect();
        children.sort_by_key(|(_, child)| std::cmp::Reverse(self.nodes[*child].weight.size()));
        children.into_iter()
    }
}

/// Writes an object that has `fields` without its closing brace, for more to follow.
fn push_open_object(out: &mut String, fields: Map<String, Value>) {
    let text = Value::Object(fields).to_string();
    out.push_str(text.strip_suffix('}').unwrap_or(&text));
}

/// An answer as JSON: its `fields`, of which it has some, and its trees by name, each written by
/// [`CallTree::to_json`].
pub(crate) fn answer_with_trees(fields: Map<String, Value>, trees: &[(&str, &str)]) -> String {
    let mut out = String::new();
    push_open_object(&mut out, fields);
    for (name, tree) in trees {
        out.push_str(&format!(r#","{name}":{tree}"#));
    }
    out.push('}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn frame(function: &str, line: i64) -> Frame {
        (
            function.to_owned(),
            format!("{function}.rs"),
            line,
            "app".to_owned(),
        )
    }

    #[test]
    fn stacks_laid_over_one_another_are_written_heaviest_first() -> TestResult {
        let mut tree = CallTree::<Time>::new();
        for (frames, value) in [
            (vec![frame("main", 1), frame("read", 2)], 10),
            (vec![frame("main", 1), frame("write", 3)], 30),
            (vec![frame("main", 1)], 5),
            (vec![frame("idle", 9)], 5),
            (vec![], 2),
        ] {
            tree.add_stack(&frames, |time, ends_here| time.add(value, ends_here));
        }
        let written: Value = serde_json::from_str(&tree.to_json())?;
        let node = |function: &str, line: i64, own: u64, total: u64, children: Value| {
            json!({
                "functionName": function, "fileName": format!("{function}.rs"),
                "lineNumber": line, "selfValue": own, "totalValue": total,
                "children": children, "frameType": "app",
            })
        };
        assert_eq!(
            written,
            json!({
                "functionName": "root", "fileName": "", "lineNumber": 0, "selfValue": 2,
                "totalValue": 52, "frameType": "", "children": [
                    node("main", 1, 5, 45, json!([
                        node("write", 3, 30, 30, json!([])),
                        node("read", 2, 10, 10, json!([])),
                    ])),
                    node("idle", 9, 5, 5, json!([])),
                ],
            })
        );
        Ok(())
    }

    #[test]
    fn two_windows_are_written_with_what_changed_between_them() -> TestResult {
        let mut tree = CallTree::<TimeInBoth>::new();
        let work = [frame("main", 10), frame("work", 20)];
        tree.add_stack(&[], |time, ends_here| time.baseline.add(10, ends_here));
        tree.add_stack(&[], |time, ends_here| time.comparison.add(25, ends_here));
        tree.add_stack(&work, |time, ends_here| time.baseline.add(100, ends_here));
        tree.add_stack(&work, |time, ends_here| time.comparison.add(150, ends_here));
        tree.add_stack(&[frame("new_fn", 5)], |time, ends_here| {
            time.comparison.add(40, ends_here);
        });
        let written: Value = serde_json::from_str(&tree.to_json())?;
        assert_eq!(written["baselineValue"], 110);
        assert_eq!(written["comparisonValue"], 215);
        assert_eq!(written["delta"], 105);
        assert_eq!(written["deltaPercent"], 95.45);
        assert_eq!(written["selfDelta"], 15);
        assert_eq!(written["children"][0]["functionName"], "main");
        assert_eq!(written["children"][0]["children"][0]["selfDelta"], 50);
        assert_eq!(written["children"][1]["deltaPercent"], 100.0);
        assert_eq!(TimeInBoth::default().fields()["deltaPercent"], 0.0);
        Ok(())
    }

    #[test]
    fn a_tree_of_readable_frames_is_read_back() -> TestResult {
        let mut tree = CallTree::<Time>::new();
        let frames: Vec<Frame> = (0..READABLE_FRAMES)
            .map(|line| frame("again", line as i64))
            .collect();
        tree.add_stack(&frames, |time, ends_here| time.add(1, ends_here));
        let fields = Map::from_iter([("truncated".to_owned(), json!(false))]);
        let answer = answer_with_trees(fields, &[("callers", &tree.to_json())]);
        let read: Value = serde_json::from_str(&answer)?;
        assert_eq!(read["truncated"], false);
        assert_eq!(read["callers"]["children"][0]["functionName"], "again");
        Ok(())
    }
}
