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
