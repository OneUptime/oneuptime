//! Whose turn it is in a content scan of a store (Node's `Model/ModelTurns.ts`).
//!
//! A scan that reaches one of its limits leaves tables, and the next one goes on with them. The
//! names-and-addresses model has less time than the scan, so it has a place of its own: a scan
//! begins with the tables whose free text the model has not read yet, and once the model's time is
//! over it goes on with those it has not read itself. Each table is read once.

use super::budget::ModelStoreBudget;
use super::scan::{ModelScanContext, CONTENT_STORE_KEY};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Key of the model's turn inside a store's `contentScanState` JSON object.
const MODEL_TURN_STATE_KEY: &str = "model";

/// Key of a place: the scan's in the state itself, the model's in its turn.
const RESUME_AT_KEY: &str = "resumeAt";

/// Key of how much of its store the last scan got around.
const PART_KEY: &str = "part";

/// How much of a name a place keeps, in bytes. A longer one is found again by its start.
const MAX_RESUME_NAME_LENGTH: usize = 512;

/// How much of a store one scan got around: of its tables, indices, containers or path patterns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanPart {
    /// How many it went on by; where the names-and-addresses model went on by fewer, those.
    pub passed: usize,
    /// How many there are.
    pub all: usize,
}

impl ScanPart {
    /// Takes that of the last scan out of a store's state; none when the scan got around all.
    pub fn take_from(state: &mut Map<String, Value>) -> Option<Self> {
        state
            .remove(PART_KEY)
            .and_then(|part| serde_json::from_value(part).ok())
    }
}

/// Where a store's next content scan goes on, by the name of a table, an index, a container or a
/// path pattern.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanPlaces {
    /// The first one that the last scan left; none when it read all of them.
    pub scan: Option<String>,
    /// The first one whose free text the names-and-addresses model has not read whole.
    pub model: Option<String>,
    /// How much of the store the last scan got around, when that was not all of it.
    pub part: Option<ScanPart>,
}

fn is_place(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_RESUME_NAME_LENGTH
}

/// What a state keeps of the name of a place.
fn kept_name(name: &Option<String>) -> Option<&str> {
    name.as_deref()
        .map(|name| &name[..name.floor_char_boundary(MAX_RESUME_NAME_LENGTH)])
        .filter(|name| !name.is_empty())
}

fn place_in(turn: Option<&Map<String, Value>>) -> Option<String> {
    let name = turn?.get(RESUME_AT_KEY)?.as_str()?;
    is_place(name).then(|| name.to_string())
}

impl ScanPlaces {
    /// The places that a store's state keeps.
    pub fn read(state: Option<&Map<String, Value>>) -> Self {
        let models_turn = state
            .and_then(|state| state.get(MODEL_TURN_STATE_KEY))
            .and_then(Value::as_object);
        Self {
            scan: place_in(state),
            model: place_in(models_turn),
            part: state
                .and_then(|state| state.get(PART_KEY))
                .and_then(|part| ScanPart::deserialize(part).ok()),
        }
    }

    /// Those of a scan that read nothing: the next one goes on where it would have.
    pub fn unmoved(self) -> Self {
        Self {
            part: Some(ScanPart::default()),
            ..self
        }
    }

    /// The number of the one of `names` with which the next scan begins.
    pub fn start_in(&self, names: &[String]) -> usize {
        position_of(names, self.scan.as_deref())
    }

    /// Puts them into a store's state, instead of those it had.
    pub fn write_to(&self, state: &mut Map<String, Value>) {
        state.remove(RESUME_AT_KEY);
        state.remove(MODEL_TURN_STATE_KEY);
        state.remove(PART_KEY);
        if let Some(name) = kept_name(&self.scan) {
            state.insert(RESUME_AT_KEY.to_string(), json!(name));
        }
        if let Some(name) = kept_name(&self.model) {
            state.insert(
                MODEL_TURN_STATE_KEY.to_string(),
                json!({ RESUME_AT_KEY: name }),
            );
        }
        if let Some(part) = &self.part {
            state.insert(PART_KEY.to_string(), json!(part));
        }
    }
}

/// Where `names` go on at `place`: at the one of that name or, when it is gone, at the first one
/// that sorts after it.
fn position_of(names: &[String], place: Option<&str>) -> usize {
    let Some(place) = place else {
        return 0;
    };
    names
        .iter()
        .position(|name| name == place)
        .or_else(|| names.iter().position(|name| name.as_str() > place))
        .unwrap_or(0)
}

/// The order in which one content scan reads a store's tables, indices or containers, and where
/// the next one goes on.
#[derive(Debug)]
pub struct ScanTurns {
    names: Vec<String>,
    is_read: Vec<bool>,
    /// The one whose turn it is.
    current: Option<usize>,
    last: ScanPlaces,
    scan_at: usize,
    model_at: usize,
    budget: Option<ModelStoreBudget>,
    /// Whether the scan is still where the model goes on.
    is_models_turn: bool,
    /// Whether the model was given free text in this scan.
    has_model_begun: bool,
    /// The first one the model leaves for the next scan.
    model_left: Option<usize>,
    read_before: usize,
    to_read_before: usize,
}

impl ScanTurns {
    /// The turns of `names` in a scan that goes on at the places `last` of the one before it.
    pub fn new(names: Vec<String>, model: Option<&ModelScanContext>, last: ScanPlaces) -> Self {
        let scan_at = last.start_in(&names);
        let model_at = position_of(&names, last.model.as_deref().or(last.scan.as_deref()));
        Self {
            is_read: vec![false; names.len()],
            names,
            current: None,
            last,
            scan_at,
            model_at,
            budget: model.map(|model| model.budget.for_store(CONTENT_STORE_KEY)),
            is_models_turn: model.is_some(),
            has_model_begun: false,
            model_left: None,
            read_before: 0,
            to_read_before: 0,
        }
    }

    /// Which one to read now, by its number among the names; none when all were read. The one
    /// before it counts as read: a scan that stops asks no more, and leaves the one it was given
    /// last to the next scan.
    pub fn next_turn(&mut self) -> Option<usize> {
        self.end_turn();
        if self.is_models_turn && !self.has_model_time() {
            self.is_models_turn = false;
            if self.model_left.is_none() {
                self.model_left = self.unread_from(self.model_at);
            }
        }
        self.current = self.unread_from(if self.is_models_turn {
            self.model_at
        } else {
            self.scan_at
        });
        if let Some(budget) = &self.budget {
            self.read_before = budget.values_read();
            self.to_read_before = budget.values_to_read();
        }
        self.current
    }

    /// Where the next scan goes on, once this one is over.
    pub fn places(&self) -> ScanPlaces {
        let name_of = |at: Option<usize>| at.and_then(|at| self.names.get(at)).cloned();
        let left = self.unread_from(self.scan_at);
        let scan = name_of(left);
        let mut passed = self.passed(self.scan_at, left);
        let model = match &self.budget {
            None => None,
            // It read nothing, so its place stays: except in a scan that was cut short, or each
            // scan would begin with the same tables again.
            Some(budget) if budget.unavailable_reason().is_some() => {
                self.last.model.clone().filter(|_| scan.is_none())
            }
            Some(_) => {
                let waiting = self.current.filter(|_| self.is_models_turn);
                let left = self.model_left.or(waiting);
                // Back where it began, it had all of them.
                let is_round = self.has_model_begun && left == Some(self.model_at);
                passed = passed.min(self.passed(self.model_at, left.filter(|_| !is_round)));
                name_of(left)
            }
        };
        let all = self.names.len();
        let part = (passed < all).then_some(ScanPart { passed, all });
        ScanPlaces { scan, model, part }
    }

    /// How many a turn that began with number `start` went on by, when it left number `left`.
    fn passed(&self, start: usize, left: Option<usize>) -> usize {
        let all = self.names.len();
        left.map_or(all, |left| (left + all - start) % all)
    }

    /// Notes that the one whose turn it was is read, and whether the model read all of its text.
    fn end_turn(&mut self) {
        let Some(current) = self.current.take() else {
            return;
        };
        self.is_read[current] = true;
        let Some(budget) = self.budget.as_ref().filter(|_| self.is_models_turn) else {
            return;
        };
        let handed = budget.values_to_read().saturating_sub(self.to_read_before);
        let read = budget.values_read().saturating_sub(self.read_before);
        if handed == 0 {
            return;
        }
        let is_first = !std::mem::replace(&mut self.has_model_begun, true);
        if read < handed && self.model_left.is_none() {
            // The first one had all of the model's time: the others have their turn before it.
            self.model_left = Some(if is_first {
                (current + 1) % self.names.len()
            } else {
                current
            });
        }
    }

    fn has_model_time(&self) -> bool {
        self.budget.as_ref().is_some_and(|budget| {
            budget.remaining_ms() > 0.0 && budget.unavailable_reason().is_none()
        })
    }

    /// The first one from number `start` on, and round to it again, that this scan has not read.
    fn unread_from(&self, start: usize) -> Option<usize> {
        let all = self.names.len();
        (0..all)
            .map(|step| (start + step) % all)
            .find(|at| !self.is_read[*at])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ner_model::budget::{BudgetScope, ModelBudget};
    use crate::ner_model::recognizer::UnavailableRecognizer;
    use std::sync::Arc;

    fn model_of(budget: ModelBudget) -> ModelScanContext {
        ModelScanContext {
            recognizer: Arc::new(UnavailableRecognizer::new("unused")),
            budget,
        }
    }

    fn names(all: &[&str]) -> Vec<String> {
        all.iter().map(ToString::to_string).collect()
    }

    fn at(scan: Option<&str>, model: Option<&str>) -> ScanPlaces {
        ScanPlaces {
            scan: scan.map(str::to_string),
            model: model.map(str::to_string),
            part: None,
        }
    }

    /// `places` after a scan that got around `passed` of `all`.
    fn after(passed: usize, all: usize, places: ScanPlaces) -> ScanPlaces {
        ScanPlaces {
            part: Some(ScanPart { passed, all }),
            ..places
        }
    }

    /// The names a scan reads, in its order, for as long as `read` goes on.
    fn read_in_turn(turns: &mut ScanTurns, mut read: impl FnMut(&str) -> bool) -> Vec<String> {
        let mut order = Vec::new();
        while let Some(at) = turns.next_turn() {
            let name = turns.names[at].clone();
            if !read(&name) {
                break;
            }
            order.push(name);
        }
        order
    }

    #[test]
    fn the_places_of_a_store_are_kept_in_its_state() {
        let mut state = Map::from_iter([("etags".to_string(), json!({ "a.csv": "1" }))]);
        let places = after(3, 40, at(Some("public.orders"), Some("public.users")));
        places.write_to(&mut state);
        assert_eq!(
            Value::Object(state.clone()),
            json!({
                "etags": { "a.csv": "1" },
                "resumeAt": "public.orders",
                "model": { "resumeAt": "public.users" },
                "part": { "passed": 3, "all": 40 }
            })
        );
        assert_eq!(ScanPlaces::read(Some(&state)), places);
        assert_eq!(ScanPart::take_from(&mut state), places.part);
        assert_eq!(ScanPart::take_from(&mut state), None);
        let unmoved = after(0, 0, at(Some("public.orders"), Some("public.users")));
        assert_eq!(places.unmoved(), unmoved);
        unmoved.write_to(&mut state);
        ScanPlaces::default().write_to(&mut state);
        assert_eq!(
            Value::Object(state),
            json!({ "etags": { "a.csv": "1" } }),
            "a scan that left nothing leaves no place"
        );
        assert_eq!(ScanPlaces::read(None), ScanPlaces::default());

        // Of a long name as much is kept as finds it again, and never a part of a character.
        let too_long = "x".repeat(MAX_RESUME_NAME_LENGTH + 1);
        let start = "x".repeat(MAX_RESUME_NAME_LENGTH - 1);
        let mut state = Map::new();
        at(Some(&too_long), Some(&format!("{start}é"))).write_to(&mut state);
        let kept = at(Some(&too_long[1..]), Some(&start));
        assert_eq!(ScanPlaces::read(Some(&state)), kept);
        assert_eq!(kept.start_in(&names(&["a", &too_long, "y"])), 1);

        for bad in [
            json!({ "resumeAt": 42, "model": "public.orders" }),
            json!({ "resumeAt": "", "model": ["public.orders"] }),
            json!({ "resumeAt": too_long, "model": { "resumeAt": 42 } }),
            json!({ "resumeAt": null, "model": { "resumeAt": "" } }),
            json!({ "resumeAt": {}, "model": { "resumeAt": too_long } }),
            json!({ "part": 4 }),
            json!({ "part": { "passed": -1, "all": "40" } }),
        ] {
            assert_eq!(
                ScanPlaces::read(bad.as_object()),
                ScanPlaces::default(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_scan_goes_on_at_its_place_or_after_one_that_is_gone() {
        let tables = ["a.one", "a.two", "b.one", "b.two", "c.one"];
        for (place, order) in [
            (None, tables),
            (Some("a.one"), tables),
            (Some("b.one"), ["b.one", "b.two", "c.one", "a.one", "a.two"]),
            (Some("c.one"), ["c.one", "a.one", "a.two", "b.one", "b.two"]),
            // One that is gone.
            (Some("a.u"), ["b.one", "b.two", "c.one", "a.one", "a.two"]),
            (Some("zz.last"), tables),
        ] {
            let mut turns = ScanTurns::new(names(&tables), None, at(place, None));
            assert_eq!(read_in_turn(&mut turns, |_| true), order, "{place:?}");
            assert_eq!(turns.places(), ScanPlaces::default(), "{place:?}");
        }
        let mut none = ScanTurns::new(Vec::new(), None, at(Some("a.one"), Some("a.one")));
        assert_eq!(none.next_turn(), None);
        assert_eq!(none.places(), ScanPlaces::default());
    }

    #[test]
    fn scans_that_reach_a_limit_read_every_table_in_turn() {
        let tables = names(&["a", "b", "c", "d", "e"]);
        let mut places = ScanPlaces::default();
        let mut scans = Vec::new();
        for _ in 0..3 {
            let mut turns = ScanTurns::new(tables.clone(), None, places);
            let mut left = 2;
            scans.push(read_in_turn(&mut turns, |_| {
                left -= 1;
                left >= 0
            }));
            places = turns.places();
        }
        assert_eq!(scans, [["a", "b"], ["c", "d"], ["e", "a"]]);
        assert_eq!(places, after(2, 5, at(Some("b"), None)));
    }

    #[test]
    fn the_model_goes_on_with_the_first_table_it_did_not_finish() {
        // One it could not finish, after one it had.
        let budget = ModelBudget::for_scope(BudgetScope::Content);
        let model = model_of(budget.clone());
        let store = budget.for_store(CONTENT_STORE_KEY);
        let tables = names(&["a", "empty", "b", "c"]);
        let mut turns = ScanTurns::new(tables, Some(&model), ScanPlaces::default());
        read_in_turn(&mut turns, |name| {
            match name {
                "a" => store.note_values(4, 4),
                "b" => store.note_values(5, 2),
                "c" => store.note_values(3, 0),
                _ => {}
            }
            true
        });
        assert_eq!(turns.places(), after(2, 4, at(None, Some("b"))));

        // The first with text that takes all of its time passes the turn on.
        let budget = ModelBudget::for_scope(BudgetScope::Content);
        let model = model_of(budget.clone());
        let store = budget.for_store(CONTENT_STORE_KEY);
        let tables = names(&["big", "next", "ids"]);
        let mut turns = ScanTurns::new(tables, Some(&model), at(None, Some("ids")));
        let read = read_in_turn(&mut turns, |name| {
            if name == "big" {
                store.note_values(100, 40);
            }
            true
        });
        assert_eq!(read, ["ids", "big", "next"]);
        assert_eq!(turns.places(), after(2, 3, at(None, Some("next"))));

        // Where it is the only one, the model got around all there is.
        let budget = ModelBudget::for_scope(BudgetScope::Content);
        let model = model_of(budget.clone());
        let store = budget.for_store(CONTENT_STORE_KEY);
        let mut turns = ScanTurns::new(names(&["big"]), Some(&model), ScanPlaces::default());
        read_in_turn(&mut turns, |_| {
            store.note_values(100, 40);
            true
        });
        assert_eq!(turns.places(), at(None, Some("big")));
    }

    #[test]
    fn a_scan_goes_on_at_its_own_place_once_the_models_time_is_over() {
        let tables = names(&["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"]);
        // The model has time for two tables of a scan, and the scan for four.
        let scan = |places: ScanPlaces| {
            let budget = ModelBudget::new(100.0, 100.0);
            let model = model_of(budget.clone());
            let store = budget.for_store(CONTENT_STORE_KEY);
            let mut turns = ScanTurns::new(tables.clone(), Some(&model), places);
            let mut left = 4;
            let read = read_in_turn(&mut turns, |_| {
                left -= 1;
                if left < 0 {
                    return false;
                }
                store.note_values(5, if store.can_spend() { 5 } else { 0 });
                store.charge(50.0);
                true
            });
            (read, turns.places())
        };

        let (read, places) = scan(at(Some("t7"), Some("t2")));
        assert_eq!(read, ["t2", "t3", "t7", "t8"]);
        assert_eq!(places, after(2, 9, at(Some("t9"), Some("t4"))));

        let mut places = ScanPlaces::default();
        let mut scans = Vec::new();
        for _ in 0..5 {
            let (read, next) = scan(places);
            scans.push(read.join(" "));
            places = next;
        }
        assert_eq!(
            scans,
            [
                "t1 t2 t3 t4",
                "t3 t4 t5 t6",
                "t5 t6 t7 t8",
                "t7 t8 t9 t1",
                "t9 t1 t2 t3"
            ]
        );
        assert_eq!(places, after(2, 9, at(Some("t4"), Some("t2"))));
    }

    #[test]
    fn a_model_that_cannot_run_keeps_its_place_and_holds_no_scan_up() {
        let tables = names(&["a", "b", "c", "d"]);
        let scan = |places: ScanPlaces, reads: usize| {
            let budget = ModelBudget::for_scope(BudgetScope::Content);
            let model = model_of(budget.clone());
            let store = budget.for_store(CONTENT_STORE_KEY);
            let mut turns = ScanTurns::new(tables.clone(), Some(&model), places);
            let mut left = reads;
            let read = read_in_turn(&mut turns, |_| {
                if left == 0 {
                    return false;
                }
                left -= 1;
                store.note_unavailable("the model could not start on this server", 3);
                true
            });
            (read, turns.places())
        };
        let (read, places) = scan(at(None, Some("c")), 4);
        assert_eq!(read, ["c", "a", "b", "d"]);
        assert_eq!(places, at(None, Some("c")));

        let (read, places) = scan(at(Some("b"), Some("c")), 1);
        assert_eq!(read, ["c"]);
        assert_eq!(places, after(0, 4, at(Some("b"), None)));
        let (read, places) = scan(places, 1);
        assert_eq!(read, ["b"]);
        assert_eq!(places, after(1, 4, at(Some("c"), None)));
    }

    #[test]
    fn without_the_model_its_place_is_not_kept() {
        let tables = names(&["a", "b"]);
        let mut turns = ScanTurns::new(tables, None, at(None, Some("b")));
        // Where the model stopped says nothing about a scan without it.
        assert_eq!(read_in_turn(&mut turns, |_| true).len(), 2);
        assert_eq!(turns.places(), ScanPlaces::default());
    }
}
