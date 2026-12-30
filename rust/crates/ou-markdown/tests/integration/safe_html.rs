//! HTML of our own: what people typed stands in it as text.

use ou_markdown::{EmailPlainText, SafeHtml};

#[track_caller]
fn assert_with_links(typed: &str, expected: &str) {
    let html = SafeHtml::new().text_with_links(typed);
    assert_eq!(html.as_str(), expected, "{typed}");
}

#[test]
fn what_people_typed_is_text_between_our_own_markup() {
    let html = SafeHtml::new()
        .lit("<strong>Moved:</strong> ")
        .text("Shop <EU> & \"Sons\"")
        .lit("<br/>")
        .lines("First <b>\r\nsecond\nthird\rfourth");
    assert_eq!(
        html.as_str(),
        "<strong>Moved:</strong> Shop &lt;EU&gt; &amp; &quot;Sons&quot;<br/>\
         First &lt;b&gt;<br/>second<br/>third<br/>fourth"
    );
    assert_eq!(
        EmailPlainText::from_html(&html.into_string(), None),
        "Moved: Shop <EU> & \"Sons\"\nFirst <b>\nsecond\nthird\nfourth"
    );
}

#[test]
fn a_typed_link_stays_a_link() {
    assert_with_links(
        "Questions? <a href=\"https://example.com/help?a=1&b=2\">Ask us</a> or\n\
         <a href=\"mailto:help@example.com\">write</a>.",
        "Questions? <a href=\"https://example.com/help?a=1&amp;b=2\">Ask us</a> or<br/>\
         <a href=\"mailto:help@example.com\">write</a>.",
    );
    // With more attributes, in capitals and other quotes, its address escaped already.
    assert_with_links(
        "<A class=x HREF='https://example.com/?a=1&amp;b=2' target=_blank>Us & them</A >",
        "<a href=\"https://example.com/?a=1&amp;b=2\">Us &amp; them</a>",
    );
    assert_with_links(
        "<a href=http://example.com><b>Shop</b></a>",
        "<a href=\"http://example.com\">&lt;b&gt;Shop&lt;/b&gt;</a>",
    );
}

#[test]
fn all_but_the_links_is_shown_as_it_was_typed() {
    assert_with_links("Shop & Co. <Berlin>", "Shop &amp; Co. &lt;Berlin&gt;");
    assert_with_links("<b>Shop</b>", "&lt;b&gt;Shop&lt;/b&gt;");
    // A link to no web or mail address, without an address, without words, and without an end.
    assert_with_links(
        "<a href=\"ftp://example.com\">Files</a>",
        "&lt;a href=&quot;ftp://example.com&quot;&gt;Files&lt;/a&gt;",
    );
    assert_with_links("<a>Top</a>", "&lt;a&gt;Top&lt;/a&gt;");
    assert_with_links(
        "<a href='https://example.com'> </a>",
        "&lt;a href=&#39;https://example.com&#39;&gt; &lt;/a&gt;",
    );
    assert_with_links(
        "<a href=https://example.com>Open",
        "&lt;a href=https://example.com&gt;Open",
    );
    assert_with_links("<abbr>Ltd</abbr></a", "&lt;abbr&gt;Ltd&lt;/abbr&gt;&lt;/a");
}

#[test]
fn a_text_with_links_keeps_its_lines() {
    assert_with_links(
        "\nShop\r\nMain Street 1\n\nBerlin\n",
        "Shop<br/>Main Street 1<br/><br/>Berlin",
    );
    // Whoever wrote the break as HTML has one, not two.
    assert_with_links(
        "Shop<br>Main Street 1<br />\nBerlin<BR/>\r\n<a href='https://example.com'>Our<br>site</a>",
        "Shop<br/>Main Street 1<br/>Berlin<br/><a href=\"https://example.com\">Our<br/>site</a>",
    );
}

#[test]
fn links_markdown_custom_breaks_and_joins_escape_people_text() {
    let first = SafeHtml::new()
        .lines_with("A <b>\r\nB & \"C\"", "<br>\n")
        .lit(" ")
        .link("https://example.com/?a=1&b=\"2\"", "Open <here>");
    assert_eq!(
        first,
        "A &lt;b&gt;<br>\nB &amp; &quot;C&quot; <a href=\"https://example.com/?a=1&amp;b=&quot;2&quot;\">Open &lt;here&gt;</a>"
    );

    let second = SafeHtml::new().markdown("Hello **<world>**");
    assert!(second.contains("<strong>"));
    assert!(second.contains("&lt;world&gt;"));

    let joined = SafeHtml::join(&[first.clone(), SafeHtml::new().push(&second)], " <br/> ");
    assert!(joined.starts_with(first.as_str()));
    assert!(joined.contains(" <br/> "));
    assert!(joined.ends_with(second.as_str()));
}
