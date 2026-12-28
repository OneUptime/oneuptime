//! Links that name their address, for the chats that know only links that hold it.

use ou_markdown::with_addresses_in_place;

#[track_caller]
fn assert_in_place(markdown: &str, expected: &str) {
    assert_eq!(with_addresses_in_place(markdown), expected, "{markdown}");
}

#[test]
fn a_link_holds_the_address_that_it_named() {
    assert_in_place(
        "Follow [the **runbook**][1], page [Ops][] and watch [status].\n\n\
         [1]: https://example.com/runbook\n\
         [ops]: <https://example.com/ops> \"Who is on call\"\n  \
         [Status]: mailto:status@example.com",
        "Follow [the **runbook**](https://example.com/runbook), page \
         [Ops](https://example.com/ops) and watch [status](mailto:status@example.com).",
    );
}

#[test]
fn a_name_has_escaped_brackets_and_an_address_any_character() {
    assert_in_place(
        "[the \\[old\\] page][a \\[b\\]]\n\n[a \\[b\\]]: https://example.com/a_(b)",
        "[the \\[old\\] page](https://example.com/a_%28b%29)",
    );
    assert_in_place(
        "| Where | State |\n| --- | --- |\n| [board][b] | up |\n\n[b]: https://example.com/?a|b",
        "| Where | State |\n| --- | --- |\n| [board](https://example.com/?a%7Cb) | up |",
    );
}

#[test]
fn a_picture_in_a_link_has_an_address_of_its_own() {
    assert_in_place(
        "[![Graph][g]][1]\n\n[g]: https://example.com/g.png\n[1]: https://example.com/board",
        "[![Graph](https://example.com/g.png)](https://example.com/board)",
    );
}

#[test]
fn the_line_with_an_address_goes_once_and_leaves_no_hole() {
    assert_in_place(
        "[a][1] and [b][1]\n\n[1]: https://example.com/a\n\nAfter\n\n> [c][2]\n>\n> [2]: https://example.com/c",
        "[a](https://example.com/a) and [b](https://example.com/a)\n\nAfter\n\n> [c](https://example.com/c)\n>\n>",
    );
}

#[test]
fn what_is_no_link_stays_as_it_was_typed() {
    for markdown in [
        "`[a][1]` is code\n\n[1]: https://example.com/a",
        "```\n[a][1]\n\n[1]: https://example.com/a\n```",
        "[a][1] has no address\n\n[2]: https://example.com/a",
        "[the file][f] and [x][js]\n\n[f]: docs/readme.md\n[js]: javascript:alert(1)",
        "![shot][s]\n\n[s]: data:image/png;base64,aGk=",
        "[a](https://example.com/a) holds its own\n\n[note]: https://example.com/b",
        "\\[a\\]: https://example.com/a",
        "No name at all",
    ] {
        assert_in_place(markdown, markdown);
    }
}
