//! The ways a text is read, and where each position of a reading is written.

use crate::{expect_none_differ, fixture, js, list, text};
use ou_data_classifier::percent_decoded_text::PercentDecodedText;
use ou_data_classifier::plus_as_space_text::PlusAsSpaceText;
use ou_data_classifier::text_readings::{ReadingNeeds, TextReadings};
use serde_json::{json, Value};

/// What the fixture's readings were asked for, in its order.
fn needs() -> [ReadingNeeds; 6] {
    let none = ReadingNeeds::default();
    [
        ReadingNeeds::EVERY,
        ReadingNeeds {
            plus_as_its_own: true,
            ..ReadingNeeds::EVERY
        },
        ReadingNeeds {
            percent_encoded: true,
            ..none
        },
        ReadingNeeds {
            digits_of_every_script: true,
            fullwidth_forms: true,
            ..none
        },
        ReadingNeeds {
            plus_as_space: true,
            ..none
        },
        ReadingNeeds {
            percent_encoded: true,
            digits_of_every_script: true,
            plus_as_space: true,
            ..none
        },
    ]
}

/// A case is a text; its readings beside the text as written for each of [`needs`] - the first need's
/// with where each position is written, as the steps from one to the next (0 for one character for
/// one), and the others' as the place among the first's of the reading they share, or its text - and
/// the text with its escapes read and as a query string reads it, 0 for the same again.
#[test]
fn a_text_is_read_as_node_reads_it() {
    let expected = fixture("readings.json");
    let mut different = Vec::new();
    for case in list(&expected) {
        let written = js(&case[0]);
        let readings = TextReadings::new(written.as_js());
        let mut first: Vec<String> = Vec::new();
        let mut rows: Vec<Value> = Vec::new();
        for (index, needs) in needs().into_iter().enumerate() {
            let mut row = Vec::new();
            for reading in readings.detector_readings_for(needs).iter().skip(1) {
                let readable = reading.text().to_string();
                if index > 0 {
                    let shared = first.iter().position(|known| *known == readable);
                    row.push(shared.map_or_else(|| json!(readable), |place| json!(place)));
                    continue;
                }
                let places: Vec<usize> = (0..=reading.text().len())
                    .map(|position| reading.to_written(position))
                    .collect();
                let is_one_for_one = places.iter().enumerate().all(|(at, place)| at == *place);
                let steps: Vec<usize> = places
                    .iter()
                    .scan(0, |before, place| {
                        let step = place - *before;
                        *before = *place;
                        Some(step)
                    })
                    .collect();
                row.push(json!([
                    readable,
                    if is_one_for_one {
                        json!(0)
                    } else {
                        json!(steps)
                    }
                ]));
                first.push(readable);
            }
            rows.push(Value::Array(row));
        }
        let decoded = PercentDecodedText::readable_of(written.as_js()).to_string();
        let plus = PlusAsSpaceText::readable_of(written.as_js()).to_string();
        let same_or = |text: &str, same: &str| if text == same { json!(0) } else { json!(text) };
        let found = json!([
            case[0],
            rows,
            same_or(&decoded, text(&case[0])),
            same_or(&plus, &decoded)
        ]);
        if found != *case {
            different.push(format!("read {found}\nnode {case}"));
        }
    }
    expect_none_differ("readings", list(&expected).len(), &different);
}
