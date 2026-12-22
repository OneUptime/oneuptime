use crate::external_mcp::error::FailureKind;

use super::SseParser;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn sse_parser_handles_crlf_split_chunks_comments_custom_events_and_limits() -> TestResult {
    let mut parser = SseParser::new(64);
    // Split \r\n across two chunks, comment line, unknown id/retry fields, custom event + multiline data
    let ev1 = parser.push(b": keepalive\r")?;
    assert!(ev1.is_empty());
    let ev2 = parser.push(b"\nevent: endpoint\r\nid: 7\r\ndata: line1\rdata:line2\n\n")?;
    assert_eq!(
        ev2,
        vec![("endpoint".to_string(), "line1\nline2".to_string())]
    );

    // Default event name "message" + empty blank line ignored + field with no colon
    let ev3 = parser.push(b"\nignoredfield\ndata: hello\n\n")?;
    assert_eq!(ev3, vec![("message".to_string(), "hello".to_string())]);

    // Pending buffer overflow triggers TooLarge
    let mut small_pending = SseParser::new(5);
    let err = small_pending.push(b"data: 123456");
    assert!(err.is_err());
    if let Err(e) = err {
        assert_eq!(e.kind, FailureKind::TooLarge);
    }

    // Accumulated data overflow across multiple lines triggers TooLarge
    let mut small_data = SseParser::new(8);
    assert!(small_data.push(b"data: 1234\n")?.is_empty());
    let err2 = small_data.push(b"data: 5678\n");
    assert!(err2.is_err());
    if let Err(e) = err2 {
        assert_eq!(e.kind, FailureKind::TooLarge);
    }
    Ok(())
}
