//! How long an on-call policy waits between its pages when some steps of the
//! tool's policy page nobody who comes over. Such a step is left out, the time
//! it waited is not: everybody after it is paged as long after the first page
//! as in the tool.

use super::types::{note_with, NoteCode, NoteValue, ToolImportNote};

/// What the steps that stay wait, in minutes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StepWaits {
    /// What the steps waited that are left out before the first one that stays.
    pub before_first: f64,
    /// For every step, how long after its page the next page goes out; none
    /// for a step that is left out.
    pub of_steps: Vec<Option<f64>>,
}

impl StepWaits {
    /// `steps`: how long each step waits in the tool, and whether it pages
    /// somebody who comes over. `is_repeated`: the policy starts again when
    /// nobody has answered.
    pub fn new(steps: &[(f64, bool)], is_repeated: bool) -> Self {
        let mut left_out: f64 = 0.0;
        let mut of_steps: Vec<Option<f64>> = steps
            .iter()
            .rev()
            .map(|(minutes, pages_somebody)| {
                if *pages_somebody {
                    return Some(minutes + std::mem::take(&mut left_out));
                }
                left_out += minutes;
                None
            })
            .collect();
        of_steps.reverse();
        // The steps before the first page wait again each time the policy starts again.
        if is_repeated {
            if let Some(last) = of_steps.iter_mut().rev().flatten().next() {
                *last += left_out;
            }
        }
        Self {
            before_first: left_out,
            of_steps,
        }
    }
}

/// A wait as an escalation rule has it: whole minutes, at least one.
pub fn whole_minutes(wait: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let minutes = wait.round() as i64;
    minutes.max(1)
}

/// Whether an import had step `index` wait `minutes`, and nobody has changed
/// it since, when only some steps have a rule (`steps`: how long each waits in
/// the tool, and whether it has one). What comes after the last rule was left
/// out then, or the import stopped before it. The wait of the step alone counts
/// as well: earlier versions lost what the steps they left out waited.
pub fn is_wait_of_an_import(
    steps: &[(f64, bool)],
    is_repeated: bool,
    index: usize,
    minutes: i64,
) -> bool {
    let rules_end = (steps.iter())
        .rposition(|(_, has_rule)| *has_rule)
        .map_or(0, |last| last + 1);
    let own = steps.get(index).map(|(wait, _)| *wait);
    let with_what_was_left_out = (rules_end..=steps.len()).filter_map(|stopped_at| {
        let steps: Vec<(f64, bool)> = steps
            .iter()
            .enumerate()
            .map(|(step, (wait, has_rule))| (*wait, *has_rule || step >= stopped_at))
            .collect();
        let waits = StepWaits::new(&steps, is_repeated).of_steps;
        waits.get(index).copied().flatten()
    });
    own.into_iter()
        .chain(with_what_was_left_out)
        .any(|wait| whole_minutes(wait) == minutes)
}

/// How many minutes the notes say that the first step waits in the tool.
pub fn noted_first_wait(notes: &[ToolImportNote]) -> f64 {
    notes
        .iter()
        .find(|note| note.code == NoteCode::PolicyFirstStepWaits)
        .and_then(|note| note.values.as_ref()?.get("minutes")?.as_f64())
        .unwrap_or(0.0)
}

/// Has the notes say once that the first step waits `minutes` in the tool, if it waits.
pub fn note_first_wait(notes: &mut Vec<ToolImportNote>, minutes: f64) {
    if minutes <= 0.0 {
        return;
    }
    let said = note_with(
        NoteCode::PolicyFirstStepWaits,
        [("minutes", NoteValue::from(minutes))],
    );
    match notes.iter_mut().find(|note| note.code == said.code) {
        Some(note) => *note = said,
        None => notes.push(said),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::types::note;

    #[test]
    fn the_time_of_a_step_that_is_left_out_goes_to_the_one_before_it() {
        // Ann, two steps nobody is on, the manager, and a last step that posts to a channel.
        let steps = [
            (5.0, true),
            (10.0, false),
            (2.5, false),
            (7.0, true),
            (1.0, false),
        ];
        assert_eq!(
            StepWaits::new(&steps, false),
            StepWaits {
                before_first: 0.0,
                of_steps: vec![Some(17.5), None, None, Some(8.0), None],
            }
        );
        assert_eq!(StepWaits::new(&[], true), StepWaits::default());
    }

    #[test]
    fn the_time_of_the_first_steps_passes_again_when_the_policy_repeats() {
        let steps = [(5.0, false), (10.0, false), (3.0, true), (4.0, true)];
        assert_eq!(
            StepWaits::new(&steps, false),
            StepWaits {
                before_first: 15.0,
                of_steps: vec![None, None, Some(3.0), Some(4.0)],
            }
        );
        assert_eq!(
            StepWaits::new(&steps, true).of_steps,
            vec![None, None, Some(3.0), Some(19.0)]
        );
    }

    #[test]
    fn a_wait_that_an_import_gave_is_told_from_one_somebody_chose() {
        let given = |steps: &[(f64, bool)], is_repeated: bool, index: usize| -> Vec<i64> {
            (1..=60)
                .filter(|minutes| is_wait_of_an_import(steps, is_repeated, index, *minutes))
                .collect()
        };
        // The step in the middle was left out: its time went to the first, or was lost.
        let steps = [(5.0, true), (10.0, false), (20.0, true)];
        assert_eq!(given(&steps, false, 0), vec![5, 15]);
        assert_eq!(given(&steps, false, 2), vec![20]);
        // Nothing has a rule after the first: the import stopped there, or left some of it out.
        let steps = [(5.0, true), (10.0, false), (20.0, false)];
        assert_eq!(given(&steps, false, 0), vec![5, 15, 35]);
        // The time of the first steps is waited again before the policy repeats.
        let steps = [(3.0, false), (5.0, true), (10.0, false)];
        assert_eq!(given(&steps, true, 1), vec![5, 18]);
        assert_eq!(given(&steps, true, 0), vec![3]);
        assert_eq!(given(&[], true, 0), Vec::<i64>::new());
    }

    #[test]
    fn a_rule_waits_whole_minutes() {
        assert_eq!([0.0, 0.4, 2.5, 7.4].map(whole_minutes), [1, 1, 3, 7]);
    }

    #[test]
    fn how_long_the_first_step_waits_is_said_once() {
        let mut notes = vec![note(NoteCode::PolicyWebhookStep)];
        note_first_wait(&mut notes, 0.0);
        assert_eq!(notes, vec![note(NoteCode::PolicyWebhookStep)]);
        assert!(noted_first_wait(&notes).abs() < f64::EPSILON);
        for minutes in [5.0, 15.0] {
            note_first_wait(&mut notes, minutes);
            let waits = [("minutes", NoteValue::from(minutes))];
            assert_eq!(
                notes,
                vec![
                    note(NoteCode::PolicyWebhookStep),
                    note_with(NoteCode::PolicyFirstStepWaits, waits),
                ]
            );
            assert!((noted_first_wait(&notes) - minutes).abs() < f64::EPSILON);
        }
    }
}
