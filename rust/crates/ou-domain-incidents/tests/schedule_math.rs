//! Behaviour tests of `schedule_math`: rotations, restrictions, holidays,
//! overrides, the layer merge, the schedule-layers version and the minutes
//! on call by person. Where the Rust ports Node (Types/OnCallDutyPolicy), the
//! expected values are what the Node code gives for the same input.

use ou_domain_incidents::schedule_math::{
    ScheduleLayersSaveUtil, ScheduleLayersState, ScheduleLayersStateLayer,
    ScheduleLayersStateLayerUser,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

// ---------------------------------------------------------------------------
// The schedule-layers version (ScheduleLayersSave.ts getVersion)
// ---------------------------------------------------------------------------

const LAYER_A: &str = "0d750000-0000-4000-8000-00000000000a";
const LAYER_B: &str = "0d750000-0000-4000-8000-00000000000b";
const LAYER_C: &str = "0d750000-0000-4000-8000-00000000000c";
const ALICE: &str = "0d750000-0000-4000-8000-0000000000a1";
const BOB: &str = "0d750000-0000-4000-8000-0000000000b1";
const CAROL: &str = "0d750000-0000-4000-8000-0000000000c1";
const DANA: &str = "0d750000-0000-4000-8000-0000000000d1";
const ERIN: &str = "0d750000-0000-4000-8000-0000000000e1";

fn layer(id: &str, order: i32) -> ScheduleLayersStateLayer {
    ScheduleLayersStateLayer {
        id: id.to_string(),
        order,
    }
}

fn row(id: &str, layer_id: &str, user_id: &str, order: i32) -> ScheduleLayersStateLayerUser {
    ScheduleLayersStateLayerUser {
        id: id.to_string(),
        layer_id: layer_id.to_string(),
        user_id: user_id.to_string(),
        order,
    }
}

/// The row of a person in a layer, as the Node test names it (`rowId`).
fn row_id(layer_id: &str, turn: u32) -> String {
    let head = layer_id
        .get(..layer_id.len().saturating_sub(3))
        .unwrap_or_default();
    let tail = layer_id
        .get(layer_id.len().saturating_sub(1)..)
        .unwrap_or_default();
    format!("{head}{tail}{turn:02}")
}

/// Layer A: Alice, Bob, Carol. Layer B: Dana. Layer C: Erin, Alice - the
/// `savedState` of ScheduleLayersSave.test.ts.
fn saved_state() -> ScheduleLayersState {
    ScheduleLayersState {
        layers: vec![layer(LAYER_A, 1), layer(LAYER_B, 2), layer(LAYER_C, 3)],
        layer_users: vec![
            row(&row_id(LAYER_A, 1), LAYER_A, ALICE, 1),
            row(&row_id(LAYER_A, 2), LAYER_A, BOB, 2),
            row(&row_id(LAYER_A, 3), LAYER_A, CAROL, 3),
            row(&row_id(LAYER_B, 1), LAYER_B, DANA, 1),
            row(&row_id(LAYER_C, 1), LAYER_C, ERIN, 1),
            row(&row_id(LAYER_C, 2), LAYER_C, ALICE, 2),
        ],
    }
}

#[test]
fn version_is_the_one_node_gives_for_the_same_rows() -> TestResult {
    // The server compares the version a save is based on as a string: the
    // dashboard and Terraform send what Node's getVersion gave them.
    assert_eq!(row_id(LAYER_A, 2), "0d750000-0000-4000-8000-000000000a02");
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&ScheduleLayersState {
            layers: Vec::new(),
            layer_users: Vec::new(),
        }),
        "1-0-0-1kpm3s8qvjn-2f0m7b06f06"
    );
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&saved_state()),
        "1-3-6-1pif8y94udv-1ky1pwn50s0"
    );

    // However the rows are listed.
    let mut shuffled = saved_state();
    shuffled.layers.reverse();
    shuffled.layer_users.rotate_left(4);
    shuffled.layer_users.swap(1, 3);
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&shuffled),
        "1-3-6-1pif8y94udv-1ky1pwn50s0"
    );

    // Twins (two layers with one order) by id, orders padded to ten places
    // as text, so 10 sorts before 9, and a negative order padded before its sign.
    let twins = ScheduleLayersState {
        layers: vec![layer(LAYER_C, 1), layer(LAYER_B, 1), layer(LAYER_A, -2)],
        layer_users: vec![
            row(&row_id(LAYER_A, 1), LAYER_A, ALICE, 10),
            row(&row_id(LAYER_A, 2), LAYER_A, BOB, 9),
            row(&row_id(LAYER_A, 3), LAYER_A, CAROL, -5),
        ],
    };
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&twins),
        "1-3-3-2f84essp24x-1cajy3roavt"
    );

    // Ids are read trimmed and lower-cased, as JavaScript trims them (a
    // tab, a new line, a no-break space).
    let plain = ScheduleLayersState {
        layers: vec![layer(LAYER_A, 1)],
        layer_users: vec![row(&row_id(LAYER_A, 1), LAYER_A, ALICE, 1)],
    };
    let shouted = ScheduleLayersState {
        layers: vec![layer(&format!(" {}\t", LAYER_A.to_uppercase()), 1)],
        layer_users: vec![row(
            &row_id(LAYER_A, 1).to_uppercase(),
            &format!("\n{}", LAYER_A.to_uppercase()),
            &format!("{}\u{a0}", ALICE.to_uppercase()),
            1,
        )],
    };
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&plain),
        "1-1-1-1ceco6uw2ee-2zb5bt6rfm"
    );
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&shouted),
        "1-1-1-1ceco6uw2ee-2zb5bt6rfm"
    );

    // Text as JavaScript reads it: a byte-order mark is trimmed and a next
    // line (U+0085) is not, ids sort by UTF-16 code unit (an emoji before a
    // full-width letter), and the hash runs over UTF-16 code units.
    let unicode = ScheduleLayersState {
        layers: vec![
            layer("\u{feff}é-layer\u{85}", 1),
            layer("\u{1F600}", 1),
            layer("\u{FF21}", 1),
        ],
        layer_users: vec![
            row("r\u{1F600}", "x", "ÄÖ", 1),
            row("r\u{FF21}", "x", "ΣΑΣ", 1),
        ],
    };
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&unicode),
        "1-3-2-1fc52lz27t6-2e3xj8wkd53"
    );

    // Orders at the ends of their range: ten digits and a sign.
    let big = ScheduleLayersState {
        layers: vec![layer("l", i32::MAX), layer("m", i32::MIN)],
        layer_users: vec![row("r", "l", "u", i32::MIN), row("s", "l", "u", i32::MAX)],
    };
    assert_eq!(
        ScheduleLayersSaveUtil::get_version(&big),
        "1-2-2-1goenh8g8la-3z6pxm9ql5"
    );
    Ok(())
}
