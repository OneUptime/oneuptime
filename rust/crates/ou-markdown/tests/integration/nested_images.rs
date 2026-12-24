//! Images in the alt texts of images without end, in a message that holds an inline image: read,
//! and shown with their words, not a step of the thread's stack for every level.

use ou_markdown::ChatInlineImages;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// What Rust gives the threads Tokio answers requests on.
const SERVER_STACK_BYTES: usize = 2 * 1024 * 1024;

const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==";

/// A message as a chat app gets it, made on a server's thread.
fn to_text(markdown: String) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let made = std::thread::Builder::new()
        .stack_size(SERVER_STACK_BYTES)
        .spawn(move || ChatInlineImages::to_text(&markdown))?;
    match made.join() {
        Ok(text) => Ok(text),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// `inner` within the alt texts of `levels` images.
fn in_images(levels: usize, inner: &str) -> String {
    format!("{}{inner}{}", "![".repeat(levels), "](a)".repeat(levels))
}

#[test]
fn images_in_images_without_end_are_shown_with_their_words() -> TestResult {
    let shown = to_text(format!(
        "{}\n\n![Disk usage]({PNG})",
        in_images(100_000, "queue length")
    ))?;
    assert!(shown.contains("queue length"), "{} characters", shown.len());
    Ok(())
}

#[test]
fn an_inline_image_around_images_without_end_is_shown_with_the_words_beside_them() -> TestResult {
    let nest = in_images(100_000, "queue length");
    let shown = to_text(format!("![Disk usage {nest}]({PNG})"))?;
    assert!(shown.contains("Disk usage"), "{} characters", shown.len());
    Ok(())
}

#[test]
fn an_inline_image_is_shown_with_the_words_of_ten_images_in_each_other() -> TestResult {
    let shown = to_text(format!("![{}]({PNG})", in_images(10, "queue length")))?;
    assert!(shown.contains("queue length"), "{shown}");
    Ok(())
}
