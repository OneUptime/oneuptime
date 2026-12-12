//! A video file's MIME type, as Node's `resolveVideoMimeType`
//! (Utils/Markdown/MarkdownVideo.ts) resolves it. The expected types are what
//! the Node function returns.

use ou_markdown::resolve_video_mime_type;

#[test]
fn supported_types_are_kept() {
    assert_eq!(
        resolve_video_mime_type(Some("video/quicktime"), None),
        Some("video/quicktime")
    );
    assert_eq!(
        resolve_video_mime_type(Some("video/ogg"), None),
        Some("video/ogg")
    );
}

#[test]
fn empty_type_is_resolved_from_the_file_name() {
    assert_eq!(
        resolve_video_mime_type(Some(""), Some("a.webm")),
        Some("video/webm")
    );
}

#[test]
fn no_type_is_resolved_from_the_file_name() {
    assert_eq!(
        resolve_video_mime_type(None, Some("clip.webm")),
        Some("video/webm")
    );
}

#[test]
fn file_name_with_no_extension_resolves_to_no_type() {
    assert_eq!(resolve_video_mime_type(None, Some("clip")), None);
}
