//! Finding base64 data after `;base64,`, as Node's `getBase64Runs`
//! (Utils/Markdown/Base64Data.ts) does. The expected runs are what the Node
//! function returns.

use ou_markdown::{get_base64_runs, Base64Run};

#[test]
fn semicolon_too_near_the_end_starts_no_data() {
    assert_eq!(get_base64_runs("abc;base64", 1), Vec::<Base64Run>::new());
}

#[test]
fn data_shorter_than_the_minimum_is_passed_over() {
    assert_eq!(
        get_base64_runs(";base64,AA ;base64,AAAAAAAA", 8),
        vec![Base64Run { start: 19, end: 27 }]
    );
}
