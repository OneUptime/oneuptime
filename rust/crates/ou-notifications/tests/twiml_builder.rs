//! The TwiML a call is placed with: what Twilio is told to say and do, in the XML
//! Twilio's own builder writes, fitted to Twilio's 4,000 characters as Node's
//! `CallService.generateFittedTwiml` fits it.

use ou_markdown::{utf16_len, MAX_CALL_TWIML_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN};
use ou_notifications::{build_twiml_for_call, resolve_spoken_voice, TwimlStep};

const DOC_START: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#;
const SAY: &str = r#"<Say voice="Polly.Joanna" language="en-US">"#;

fn say(message: &str) -> TwimlStep {
    TwimlStep::Say {
        message: message.to_owned(),
    }
}

fn gather(timeout_seconds: u32, no_input_message: Option<&str>) -> TwimlStep {
    TwimlStep::Gather {
        action_url: "https://oneuptime.example/notification/keypad?t=1&a=ack".to_owned(),
        num_digits: 1,
        timeout_seconds,
        intro_message: "Press 1 to acknowledge.".to_owned(),
        no_input_message: no_input_message.map(str::to_owned),
    }
}

fn twiml(steps: &[TwimlStep]) -> String {
    build_twiml_for_call(steps, "en-US", None)
}

#[test]
fn says_and_hangs_up_in_twilio_builder_xml() {
    assert_eq!(
        twiml(&[say("Monitor API is down."), TwimlStep::Hangup]),
        format!("{DOC_START}{SAY}Monitor API is down.</Say><Hangup/></Response>")
    );
}

#[test]
fn prompt_listens_for_one_key_and_no_key_ends_it_early() {
    // Node CallKeypad.ts: CALL_KEYPAD_FINISH_ON_KEY is "", where Twilio's default "#"
    // ended the prompt without a key: the call said its no-input words and hung up.
    let xml = twiml(&[gather(0, Some("We did not get a key. Goodbye."))]);
    assert_eq!(
        xml,
        format!(
            "{DOC_START}<Gather input=\"dtmf\" numDigits=\"1\" timeout=\"5\" action=\"https://oneuptime.example/notification/keypad?t=1&amp;a=ack\" method=\"POST\" finishOnKey=\"\">{SAY}Press 1 to acknowledge.</Say></Gather>{SAY}We did not get a key. Goodbye.</Say></Response>"
        )
    );
}

#[test]
fn prompt_timeout_is_its_steps_at_most_a_minute_or_five_seconds() {
    assert!(twiml(&[gather(0, None)]).contains(r#" timeout="5" "#));
    assert!(twiml(&[gather(12, None)]).contains(r#" timeout="12" "#));
    assert!(twiml(&[gather(600, None)]).contains(r#" timeout="60" "#));
}

#[test]
fn prompt_waits_for_at_least_one_digit() {
    let xml = twiml(&[TwimlStep::Gather {
        action_url: "https://x.example/k".to_owned(),
        num_digits: 0,
        timeout_seconds: 5,
        intro_message: "Press a key.".to_owned(),
        no_input_message: None,
    }]);
    assert!(xml.contains(r#"numDigits="1""#));
}

#[test]
fn prompt_without_no_input_words_says_nothing_after_it() {
    let none = twiml(&[gather(5, None)]);
    let blank = twiml(&[gather(5, Some("   "))]);
    assert!(none.ends_with("</Gather></Response>"));
    assert_eq!(blank, none);
}

#[test]
fn text_without_words_is_no_say_at_all() {
    // Node CallTwimlSpeech.ts sayInto: `if (!text.trim()) return;`.
    assert_eq!(
        twiml(&[say(" \n\t "), say(""), TwimlStep::Hangup]),
        format!("{DOC_START}<Hangup/></Response>")
    );
}

#[test]
fn text_escapes_markup_but_keeps_quotes_as_twilios_builder_does() {
    let xml = twiml(&[say(r#"5 < 6 & 7 > 3, "quoted" 'single'"#)]);
    assert_eq!(
        xml,
        format!("{DOC_START}{SAY}5 &lt; 6 &amp; 7 &gt; 3, \"quoted\" 'single'</Say></Response>")
    );
}

#[test]
fn line_breaks_are_kept_and_carriage_returns_escaped() {
    let xml = twiml(&[say("line one\r\nline\ttwo")]);
    assert!(xml.contains(">line one&#xD;\nline\ttwo</Say>"));
}

#[test]
fn terminal_colour_codes_are_dropped_from_spoken_text() {
    // Node CallSpeech.ts TERMINAL_CODE: ESC [ parameters intermediates final.
    let xml = twiml(&[say("\u{1b}[1;31mDB down\u{1b}[0m since \u{1b}[ q10:00")]);
    assert!(xml.contains(">DB down since 10:00</Say>"));
}

#[test]
fn characters_xml_cannot_carry_become_spaces() {
    // A NUL or a C1 control in a title copied from a log line made the TwiML unreadable
    // to Twilio, and the call was not made (Node CallSpeech.ts isSpeakable).
    let xml = twiml(&[say(
        "a\u{0}b\u{8}c\u{b}d\u{1f}e\u{7f}f\u{85}g\u{fffe}h\u{ffff}i",
    )]);
    assert!(xml.contains(">a b c d e f g h i</Say>"));
}

#[test]
fn an_escape_that_starts_no_terminal_code_becomes_a_space() {
    // ESC alone, ESC [ with no final character, ESC [ ending in a control.
    let xml = twiml(&[say("x\u{1b}y \u{1b}[12\u{1} \u{1b}[")]);
    assert!(xml.contains(">x y  [12   [</Say>"));
}

#[test]
fn attributes_escape_quotes_and_whitespace() {
    let xml = twiml(&[TwimlStep::Gather {
        action_url: "https://x.example/k?q=\"a\"&b=<c>\t\n\r".to_owned(),
        num_digits: 1,
        timeout_seconds: 5,
        intro_message: "Press 1.".to_owned(),
        no_input_message: None,
    }]);
    assert!(
        xml.contains(r#"action="https://x.example/k?q=&quot;a&quot;&amp;b=&lt;c>&#x9;&#xA;&#xD;""#)
    );
}

#[test]
fn voice_attribute_is_escaped() {
    let xml = build_twiml_for_call(&[say("Hi")], "en", Some("Polly.\"Joey\""));
    assert!(xml.contains(r#"<Say voice="Polly.&quot;Joey&quot;" language="en-US">Hi</Say>"#));
}

#[test]
fn dial_forwards_with_and_without_caller_id() {
    let with_caller_id = twiml(&[TwimlStep::Dial {
        phone_number: "+15550001111".to_owned(),
        caller_id: Some("+1555\"0002222".to_owned()),
    }]);
    assert_eq!(
        with_caller_id,
        format!(
            "{DOC_START}<Dial callerId=\"+1555&quot;0002222\"><Number>+15550001111</Number></Dial></Response>"
        )
    );
    for caller_id in [None, Some(String::new())] {
        let xml = twiml(&[TwimlStep::Dial {
            phone_number: "+1555<1>".to_owned(),
            caller_id,
        }]);
        assert!(xml.contains("<Dial><Number>+1555&lt;1&gt;</Number></Dial>"));
    }
}

#[test]
fn pause_lasts_one_second_to_a_minute() {
    let xml = twiml(&[
        TwimlStep::Pause { seconds: 0 },
        TwimlStep::Pause { seconds: 3 },
        TwimlStep::Pause { seconds: 3_600 },
    ]);
    assert!(xml.contains(r#"<Pause length="1"/><Pause length="3"/><Pause length="60"/>"#));
}

#[test]
fn twiml_within_the_limit_is_not_cut() {
    let text = "a".repeat(3_000);
    let xml = twiml(&[say(&text)]);
    assert!(xml.contains(&text));
    assert!(!xml.contains(TRUNCATED_TEXT_NOTE_PLAIN));
}

#[test]
fn long_texts_are_cut_to_fit_4000_characters() {
    let xml = twiml(&[
        say(&"Incident details. ".repeat(300)),
        gather(5, Some(&"No key was pressed. ".repeat(100))),
    ]);
    assert!(utf16_len(&xml) <= MAX_CALL_TWIML_LENGTH);
    assert!(xml.contains(TRUNCATED_TEXT_NOTE_PLAIN));
    assert!(xml.starts_with(DOC_START) && xml.ends_with("</Say></Response>"));
    assert!(xml.contains("finishOnKey=\"\">"));
}

#[test]
fn quote_heavy_text_fits_as_quotes_are_not_escaped_in_text() {
    // Quotes were escaped as &quot; while the fit counted one character each: the
    // TwiML stayed over 4,000 characters, and Twilio refused the call.
    let xml = twiml(&[say(&"\"".repeat(6_000))]);
    assert!(utf16_len(&xml) <= MAX_CALL_TWIML_LENGTH);
    assert!(xml.contains(TRUNCATED_TEXT_NOTE_PLAIN));
}

#[test]
fn ampersands_are_counted_as_escaped() {
    let xml = twiml(&[say(&"R&D ".repeat(2_000))]);
    assert!(utf16_len(&xml) <= MAX_CALL_TWIML_LENGTH);
    assert!(xml.contains("R&amp;D"));
}

#[test]
fn angle_brackets_are_counted_as_escaped() {
    let xml = twiml(&[say(&"<db-1> ".repeat(1_500))]);
    assert!(utf16_len(&xml) <= MAX_CALL_TWIML_LENGTH);
    assert!(xml.contains("&lt;db-1&gt;"));
    assert!(xml.contains(TRUNCATED_TEXT_NOTE_PLAIN));
}

#[test]
fn twiml_still_over_after_a_cut_is_cut_again_by_what_it_is_over() {
    // A carriage return counts one character where it is written as five (&#xD;), so the
    // first cut leaves the TwiML over the limit; the next is shorter by the overage.
    let xml = twiml(&[say(&"Disk full\r".repeat(800))]);
    assert!(utf16_len(&xml) <= MAX_CALL_TWIML_LENGTH);
    assert!(xml.contains("Disk full&#xD;"));
    assert!(xml.contains(TRUNCATED_TEXT_NOTE_PLAIN));
}

#[test]
fn twiml_whose_markup_alone_is_over_the_limit_is_left_as_it_is() {
    let steps = [TwimlStep::Gather {
        action_url: format!("https://x.example/{}", "k".repeat(4_100)),
        num_digits: 1,
        timeout_seconds: 5,
        intro_message: "Press 1.".to_owned(),
        no_input_message: None,
    }];
    let xml = twiml(&steps);
    assert!(utf16_len(&xml) > MAX_CALL_TWIML_LENGTH);
    assert!(xml.contains(">Press 1.</Say>"));
}

#[test]
fn spoken_voice_follows_the_language_and_falls_back_to_english() {
    let cases = [
        ("", "Polly.Joanna", "en-US"),
        ("EN-us", "Polly.Joanna", "en-US"),
        ("en-gb", "Polly.Amy", "en-GB"),
        ("de", "Polly.Vicki", "de-DE"),
        ("fr-FR", "Polly.Lea", "fr-FR"),
        ("es", "Polly.Lucia", "es-ES"),
        ("pt-br", "Polly.Camila", "pt-BR"),
        ("ja", "Polly.Mizuki", "ja-JP"),
        (" zh ", "Polly.Zhiyu", "cmn-CN"),
    ];
    for (language, voice, tag) in cases {
        let spoken = resolve_spoken_voice(language, None);
        assert_eq!(
            (spoken.voice.as_str(), spoken.language.as_str()),
            (voice, tag)
        );
        assert!(!spoken.fell_back_to_english);
    }
    let persian = resolve_spoken_voice("fa", Some("Polly.Dora"));
    assert_eq!(persian.voice, "Polly.Joanna");
    assert_eq!(persian.language, "en-US");
    assert!(persian.fell_back_to_english);
}

#[test]
fn preferred_voice_is_used_unless_blank() {
    assert_eq!(
        resolve_spoken_voice("de", Some(" Polly.Hans ")).voice,
        "Polly.Hans"
    );
    assert_eq!(resolve_spoken_voice("de", Some("  ")).voice, "Polly.Vicki");
}
