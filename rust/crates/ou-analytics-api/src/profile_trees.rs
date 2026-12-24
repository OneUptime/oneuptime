//! The trees of calls the profile routes answer with: a window's stacks laid over one another, as
//! Node's `ProfileAggregationService` nests them. A function is under its caller once, whatever
//! lines it was sampled at, and has the line of the first stack through it, the heaviest.
//!
//! A program that calls itself again and again sends stacks of tens of thousands of frames. So a
//! tree is kept as a list whose nodes name their children by place, and is written by a loop: to
//! follow it a step of the thread's stack for every frame could end the process.

use ou_telemetry::profile_frames::ProfileFrame;
use serde_json::{json, Map, Value};
use std::cmp::Reverse;
use std::collections::HashMap;

/// The most frames below a root that are written for who reads the answer as a [`Value`]: each is
/// two levels of JSON, of which `serde_json` reads 127.
pub(crate) const READABLE_FRAMES: usize = 60;

/// What a tree counts at each of its frames.
pub(crate) trait Weight: Default {
    /// What the heaviest of a frame's children has most of.
    fn size(&self) -> u64;

    /// What a node says of it, as the fields of an object.
    fn fields(&self) -> String;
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

    /// Makes `total` the time of the stacks through a frame that not all of them were laid over.
    pub(crate) fn set_total(&mut self, total: u64) {
        self.total = total;
    }
}

impl Weight for Time {
    fn size(&self) -> u64 {
        self.total
    }

    fn fields(&self) -> String {
        format!(r#""selfValue":{},"totalValue":{}"#, self.own, self.total)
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

    fn fields(&self) -> String {
        let (baseline, comparison) = (&self.baseline, &self.comparison);
        let change = |of: fn(&Time) -> u64| of(comparison) as i64 - of(baseline) as i64;
        let delta = change(|time| time.total);
        let delta_percent = match (baseline.total, comparison.total) {
            (0, 0) => 0.0,
            (0, _) => 100.0,
            (baseline, _) => ((delta as f64) / (baseline as f64)) * 100.0,
        };
        format!(
            r#""baselineValue":{},"comparisonValue":{},"delta":{delta},"deltaPercent":{},"selfBaselineValue":{},"selfComparisonValue":{},"selfDelta":{}"#,
            baseline.total,
            comparison.total,
            json!((delta_percent * 100.0).round() / 100.0),
            baseline.own,
            comparison.own,
            change(|time| time.own),
        )
    }
}

/// Texts that a tree says again and again, each kept once, as the fields of a node.
#[derive(Debug, Default)]
struct Texts {
    at: HashMap<Box<str>, usize>,
    fields: Vec<String>,
}

impl Texts {
    /// The place of `text`, whose `fields` are written when it is new.
    fn place_of(&mut self, text: &str, fields: impl FnOnce() -> String) -> usize {
        if let Some(at) = self.at.get(text) {
            return *at;
        }
        let at = self.fields.len();
        self.at.insert(text.into(), at);
        self.fields.push(fields());
        at
    }
}

fn function_fields(function: &str, file: &str) -> String {
    format!(
        r#""functionName":{},"fileName":{}"#,
        json!(function),
        json!(file)
    )
}

fn type_field(frame_type: &str) -> String {
    format!(r#""frameType":{}"#, json!(frame_type))
}

#[derive(Debug, Default)]
struct Node<W> {
    /// The places of its function and its type among the tree's texts.
    function: usize,
    frame_type: usize,
    line: u32,
    weight: W,
    /// The places of its children in the tree's list, as they were met.
    children: Vec<usize>,
}

/// What a tree begins with: the function its stacks were split at, or none of the program's.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Root<'a> {
    pub(crate) function: &'a str,
    pub(crate) file: &'a str,
    pub(crate) frame_type: &'a str,
}

impl Root<'_> {
    /// What the whole stacks of a window begin with. The pages know it by this name.
    pub(crate) const ALL: Self = Self {
        function: "(root)",
        file: "",
        frame_type: "",
    };
}

/// A tree of calls.
#[derive(Debug)]
pub(crate) struct CallTree<W> {
    /// The root, then every function after the one that calls it.
    nodes: Vec<Node<W>>,
    /// Where a function is under its caller, by the places of the caller's node and its own text.
    calls: HashMap<(usize, usize), usize>,
    functions: Texts,
    types: Texts,
}

impl<W: Weight> CallTree<W> {
    pub(crate) fn new() -> Self {
        Self {
            nodes: vec![Node::default()],
            calls: HashMap::new(),
            functions: Texts::default(),
            types: Texts::default(),
        }
    }

    /// Lays a stack, the frame nearest the root first and each with its type, over those there
    /// are: `count` counts it at the root and at each frame, told whether the stack ends there.
    pub(crate) fn add_stack<'a>(
        &mut self,
        frames: impl Iterator<Item = (ProfileFrame<'a>, &'a str)>,
        count: impl Fn(&mut W, bool),
    ) {
        let mut frames = frames.peekable();
        let mut at = 0;
        self.count_at_root(|root| count(root, frames.peek().is_none()));
        while let Some((frame, frame_type)) = frames.next() {
            at = self.called_by(at, &frame, frame_type);
            count(&mut self.nodes[at].weight, frames.peek().is_none());
        }
    }

    /// Counts at the root what is counted at no frame below it.
    pub(crate) fn count_at_root(&mut self, count: impl FnOnce(&mut W)) {
        if let Some(root) = self.nodes.first_mut() {
            count(&mut root.weight);
        }
    }

    /// The node of `frame`'s function under the node `caller`, made when it is new there.
    fn called_by(&mut self, caller: usize, frame: &ProfileFrame<'_>, frame_type: &str) -> usize {
        let function = self
            .functions
            .place_of(frame.place, || function_fields(frame.function, frame.file));
        let next = self.nodes.len();
        let node = *self.calls.entry((caller, function)).or_insert(next);
        if node == next {
            let frame_type = self.types.place_of(frame_type, || type_field(frame_type));
            self.nodes.push(Node {
                function,
                frame_type,
                line: frame.line,
                ..Node::default()
            });
            self.nodes[caller].children.push(node);
        }
        node
    }

    /// The tree as JSON: each node holds its children, the heaviest first.
    pub(crate) fn to_json(&self, root: Root<'_>) -> String {
        let function = function_fields(root.function, root.file);
        let mut out = String::new();
        // The children still to write of the node being written and of each it is in.
        let mut open = vec![self.open_node(&mut out, 0, &function, &type_field(root.frame_type))];
        while let Some(children) = open.last_mut() {
            let Some(child) = children.next() else {
                out.push_str("]}");
                open.pop();
                continue;
            };
            if !out.ends_with('[') {
                out.push(',');
            }
            let node = &self.nodes[child];
            let function = &self.functions.fields[node.function];
            let frame_type = &self.types.fields[node.frame_type];
            let below = self.open_node(&mut out, child, function, frame_type);
            open.push(below);
        }
        out
    }

    /// Writes a node up to its first child, and answers with its children, the heaviest first.
    fn open_node(
        &self,
        out: &mut String,
        at: usize,
        function: &str,
        frame_type: &str,
    ) -> std::vec::IntoIter<usize> {
        let node = &self.nodes[at];
        out.push_str(&format!(
            r#"{{{function},"lineNumber":{},{frame_type},{},"children":["#,
            node.line,
            node.weight.fields(),
        ));
        let mut children = node.children.clone();
        children.sort_by_key(|child| Reverse(self.nodes[*child].weight.size()));
        children.into_iter()
    }
}

/// An answer as JSON: its `fields`, of which it has some, and its trees by name, each written by
/// [`CallTree::to_json`].
pub(crate) fn answer_with_trees(fields: Map<String, Value>, trees: &[(&str, &str)]) -> String {
    let fields = Value::Object(fields).to_string();
    let mut out = fields.strip_suffix('}').unwrap_or(&fields).to_owned();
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

    /// Lays a stack of stored frames, the one nearest the root first.
    fn lay<W: Weight>(tree: &mut CallTree<W>, frames: &[&str], count: impl Fn(&mut W, bool)) {
        let frames = frames
            .iter()
            .map(|stored| (ProfileFrame::read(stored), "app"));
        tree.add_stack(frames, count);
    }

    #[test]
    fn stacks_laid_over_one_another_are_written_heaviest_first() -> TestResult {
        let mut tree = CallTree::<Time>::new();
        for (frames, value) in [
            // `main` at two lines, and `read` too: each is one function under its caller.
            (vec!["main@main.rs:1", "read@read.rs:2"], 10),
            (vec!["main@main.rs:7", "read@read.rs:3"], 8),
            (vec!["main@main.rs:1", "write@write.rs:3"], 30),
            (vec!["main@main.rs:1"], 5),
            (vec!["idle \"now\"@idle.rs"], 5),
            // One of the same name in another file is another function.
            (vec!["main@other.rs:1"], 1),
            (vec![], 2),
        ] {
            lay(&mut tree, &frames, |time, ends_here| {
                time.add(value, ends_here);
            });
        }
        let node = |function: &str, file: &str, line: u32, times: [u64; 2], children: Value| {
            json!({
                "functionName": function, "fileName": file, "lineNumber": line,
                "selfValue": times[0], "totalValue": times[1],
                "children": children, "frameType": "app",
            })
        };
        let written =
            |tree: &CallTree<Time>| serde_json::from_str::<Value>(&tree.to_json(Root::ALL));
        let mut expected = json!({
            "functionName": "(root)", "fileName": "", "lineNumber": 0, "selfValue": 2,
            "totalValue": 61, "frameType": "", "children": [
                node("main", "main.rs", 1, [5, 53], json!([
                    node("write", "write.rs", 3, [30, 30], json!([])),
                    node("read", "read.rs", 2, [18, 18], json!([])),
                ])),
                node("idle \"now\"", "idle.rs", 0, [5, 5], json!([])),
                node("main", "other.rs", 1, [1, 1], json!([])),
            ],
        });
        assert_eq!(written(&tree)?, expected);

        // Of a window with more stacks than are drawn, a share is one of all its time.
        tree.count_at_root(|time| time.set_total(100));
        expected["totalValue"] = json!(100);
        assert_eq!(written(&tree)?, expected);
        Ok(())
    }

    #[test]
    fn two_windows_are_written_with_what_changed_between_them() -> TestResult {
        let mut tree = CallTree::<TimeInBoth>::new();
        // Every line moved by one between the two.
        let later = ["main@main.rs:11", "work@work.rs:21"];
        let earlier = ["main@main.rs:10", "work@work.rs:20"];
        lay(&mut tree, &later, |time, ends_here| {
            time.comparison.add(150, ends_here);
        });
        lay(&mut tree, &["new_fn@new.rs:5"], |time, ends_here| {
            time.comparison.add(40, ends_here);
        });
        lay(&mut tree, &[], |time, ends_here| {
            time.comparison.add(25, ends_here);
        });
        lay(&mut tree, &earlier, |time, ends_here| {
            time.baseline.add(100, ends_here);
        });
        lay(&mut tree, &[], |time, ends_here| {
            time.baseline.add(10, ends_here);
        });
        let written: Value = serde_json::from_str(&tree.to_json(Root::ALL))?;
        assert_eq!(written["baselineValue"], 110);
        assert_eq!(written["comparisonValue"], 215);
        assert_eq!(written["delta"], 105);
        assert_eq!(written["deltaPercent"], 95.45);
        assert_eq!(written["selfDelta"], 15);
        let below = |node: &Value| node["children"].as_array().map_or(0, Vec::len);
        assert_eq!((below(&written), below(&written["children"][0])), (2, 1));
        assert_eq!(written["children"][0]["functionName"], "main");
        assert_eq!(written["children"][0]["lineNumber"], 11);
        assert_eq!(written["children"][0]["children"][0]["selfDelta"], 50);
        assert_eq!(written["children"][1]["deltaPercent"], 100.0);
        assert!(TimeInBoth::default()
            .fields()
            .contains(r#""deltaPercent":0.0,"#));
        Ok(())
    }

    #[test]
    fn a_tree_of_readable_frames_is_read_back() -> TestResult {
        let mut tree = CallTree::<Time>::new();
        let frames = vec!["again@again.rs:1"; READABLE_FRAMES];
        lay(&mut tree, &frames, |time, ends_here| time.add(1, ends_here));
        let root = Root {
            function: "again",
            file: "again.rs",
            frame_type: "app",
        };
        let fields = Map::from_iter([("truncated".to_owned(), json!(false))]);
        let answer = answer_with_trees(fields, &[("callers", &tree.to_json(root))]);
        let read: Value = serde_json::from_str(&answer)?;
        assert_eq!(read["truncated"], false);
        assert_eq!(read["callers"]["functionName"], "again");
        assert_eq!(read["callers"]["fileName"], "again.rs");
        assert_eq!(read["callers"]["frameType"], "app");
        assert_eq!(read["callers"]["children"][0]["functionName"], "again");
        Ok(())
    }
}
