//! A report that is longer than what is kept of one, made shorter: the thread that crashed or hung,
//! as many of the others as fit, and the images of the binaries that are left in it, whose UUIDs
//! say which dSYM names a frame.

use super::{
    get_attributed_apple_thread, parse_apple_crash_report, read_apple_image_line, thread_heading,
    AppleBinaryImage, AppleCrashReport, ImagesOfFrames,
};
use crate::swift_demangle::js_trim;
use ou_config::js::utf16_len;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

const IMAGES_HEADING: &str = "Binary Images:";

/// Enough for the heading of the images and for what is said of the lines that are left out.
const ROOM_BESIDES: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Thread,
    Images,
    /// The header, what threw an uncaught exception, the registers.
    Other,
}

/// Some lines of a report, from a blank one or a heading to the next.
#[derive(Debug)]
struct Part {
    kind: Kind,
    lines: Range<usize>,
}

/// The report within `limit` UTF-16 code units, `None` when it is no report. The threads keep
/// their order, and how many are left out is said before the images.
pub(crate) fn shorten_apple_report(text: &str, limit: usize) -> Option<String> {
    let report = parse_apple_crash_report(text)?;
    let first_frame = get_attributed_apple_thread(&report)?.frames.first()?;
    let first_frame = first_frame.line_index;
    let parts = parts_of(&report.lines);
    let about = parts
        .iter()
        .find(|part| part.lines.contains(&first_frame))?;

    // What the report says besides its threads takes half of the room at most.
    let half = limit / 2;
    let mut kept = Kept::nothing_of(&report, &parts, half);
    for part in parts.iter().filter(|part| part.kind == Kind::Other) {
        kept.keep(part.lines.clone());
    }
    kept.room += (limit - half).checked_sub(ROOM_BESIDES)?;
    if !kept.keep(about.lines.clone()) {
        kept.keep_both_ends(about.lines.clone(), first_frame);
    }
    if !kept.lines.contains(&first_frame) {
        return None;
    }
    let mut threads_left_out = 0;
    for part in &parts {
        let is_other_thread = part.kind == Kind::Thread && part.lines != about.lines;
        if is_other_thread && !kept.keep(part.lines.clone()) {
            threads_left_out += 1;
        }
    }

    let mut texts: Vec<String> = Vec::new();
    let mut said = (threads_left_out > 0).then(|| format!("Threads left out: {threads_left_out}"));
    for part in &parts {
        if part.kind == Kind::Images {
            texts.extend(said.take());
        }
        texts.extend(kept.text_of(part));
    }
    texts.extend(said);
    Some(texts.join("\n\n"))
}

fn parts_of(lines: &[String]) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let mut last = "";
    for (at, line) in lines.iter().enumerate() {
        let line = js_trim(line);
        let before = std::mem::replace(&mut last, line);
        if line.is_empty() {
            continue;
        }
        let kind = if thread_heading(line).is_some() {
            Kind::Thread
        } else if line == IMAGES_HEADING {
            Kind::Images
        } else {
            Kind::Other
        };
        let goes_on =
            !before.is_empty() && kind == Kind::Other && line != "Last Exception Backtrace:";
        // KSCrash names a thread's queue in the line before its heading.
        let is_named =
            kind == Kind::Thread && before.starts_with("Thread ") && before.contains(" name:");
        if let Some(part) = parts.last_mut() {
            if goes_on {
                part.lines.end = at + 1;
                continue;
            }
            if is_named {
                part.lines.end = at - 1;
            }
        }
        let start = if is_named { at - 1 } else { at };
        parts.push(Part {
            kind,
            lines: start..at + 1,
        });
    }
    parts
}

/// What is kept of a report.
struct Kept<'a> {
    report: &'a AppleCrashReport,
    /// The line of the image of a frame's binary, by the frame's own.
    image_of: HashMap<usize, usize>,
    lines: HashSet<usize>,
    /// How much more may be.
    room: usize,
}

impl<'a> Kept<'a> {
    fn nothing_of(report: &'a AppleCrashReport, parts: &[Part], room: usize) -> Self {
        let images: Vec<(usize, AppleBinaryImage)> = parts
            .iter()
            .filter(|part| part.kind == Kind::Images)
            .flat_map(|part| part.lines.clone())
            .filter_map(|at| Some((at, read_apple_image_line(report.lines.get(at)?)?)))
            .collect();
        let of_frames = ImagesOfFrames::new(images.iter().map(|(_, image)| image));
        let image_of = report
            .frames()
            .filter_map(|frame| {
                let (at, _) = images.get(of_frames.position_of(frame)?)?;
                Some((frame.line_index, *at))
            })
            .collect();
        Self {
            report,
            image_of,
            lines: HashSet::new(),
            room,
        }
    }

    /// Keeps these lines and the images of the binaries in them, when all of that fits.
    fn keep(&mut self, lines: Range<usize>) -> bool {
        let images = lines.clone().filter_map(|at| self.image_of.get(&at));
        let mut new: HashSet<usize> = images.copied().collect();
        new.extend(lines);
        new.retain(|at| !self.lines.contains(at));
        let lengths = new.iter().filter_map(|at| self.report.lines.get(*at));
        let needed: usize = lengths.map(|line| utf16_len(line) + 1).sum();
        // And a blank line.
        let Some(room) = self.room.checked_sub(needed + 1) else {
            return false;
        };
        self.room = room;
        self.lines.extend(new);
        true
    }

    /// Keeps as much as fits of a thread that is too long by itself, one in a deep recursion: the
    /// frames that it was in last, and those that it began with.
    fn keep_both_ends(&mut self, thread: Range<usize>, first_frame: usize) {
        if !self.keep(thread.start..first_frame) {
            return;
        }
        let mut left = first_frame..thread.end;
        while !left.is_empty() && self.keep(left.start..left.start + 1) {
            left.start += 1;
            if !left.is_empty() && self.keep(left.end - 1..left.end) {
                left.end -= 1;
            }
        }
    }

    /// What is kept of a part, with how many frames of a thread are not.
    fn text_of(&self, part: &Part) -> Option<String> {
        let all = self.report.lines.get(part.lines.clone());
        let mut lines: Vec<&str> = Vec::new();
        let mut left_out: Option<(usize, usize)> = None;
        for (at, line) in part.lines.clone().zip(all.unwrap_or_default()) {
            if self.lines.contains(&at) {
                lines.push(line);
            } else {
                let (_, count) = left_out.get_or_insert((lines.len(), 0));
                *count += 1;
            }
        }
        if lines.is_empty() {
            return None;
        }
        let said = left_out.map(|(at, count)| (at, format!("Frames left out: {count}")));
        match (part.kind, &said) {
            (Kind::Images, _) => lines.insert(0, IMAGES_HEADING),
            (Kind::Thread, Some((at, said))) => lines.insert(*at, said),
            _ => {}
        }
        Some(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exception::apple_grouping_parts;

    const APP: &str = "MyApp arm64  <70b89f2716343580a69557cdb41d7743> /private/var/containers/Bundle/Application/1C2D/MyApp.app/MyApp";
    const KERNEL: &str = "libsystem_kernel.dylib arm64e  <3c4d5e6f70814293a4b5c6d7e8f90a12> /usr/lib/system/libsystem_kernel.dylib";
    const SYNC: &str = "Sync arm64  <5790f82ec1d34cff8a3af4d46b0a18e8> /private/var/containers/Bundle/Application/1C2D/MyApp.app/Frameworks/Sync.framework/Sync";

    fn frame(index: usize, binary: &str, load_address: u64, offset: u64) -> String {
        let address = load_address + offset;
        format!("{index:<4}{binary:<30}\t0x{address:016x} 0x{load_address:x} + {offset}")
    }

    /// A thread that waits, `frames` frames of it.
    fn waiting(number: usize, binary: &str, load_address: u64, frames: usize) -> String {
        let frames = (0..frames).map(|index| frame(index, binary, load_address, 8660));
        let lines: Vec<String> = [format!("Thread {number}:")]
            .into_iter()
            .chain(frames)
            .collect();
        lines.join("\n")
    }

    /// KSCrash's report of a crash on the third thread of the app.
    fn report(crashed: &[String]) -> Vec<String> {
        vec![
            "Exception Type:  EXC_CRASH (SIGABRT)\nTriggered by Thread:  2".to_string(),
            format!("Last Exception Backtrace:\n{}", frame(0, "MyApp", 0x1_0000_4000, 150_240)),
            waiting(0, "libsystem_kernel.dylib", 0x1_e9c0_c000, 3),
            waiting(1, "Sync", 0x1_0100_4000, 20),
            format!("Thread 2 name:  Dispatch queue: com.example.cart\nThread 2 Crashed:\n{}", crashed.join("\n")),
            waiting(3, "libsystem_kernel.dylib", 0x1_e9c0_c000, 2),
            "Thread 2 crashed with ARM Thread State (64-bit):\n    x0: 0x0000000000000000".to_string(),
            format!("Binary Images:\n0x100004000 - 0x100167fff {APP}\n0x101004000 - 0x101013fff {SYNC}\n0x1e9c0c000 - 0x1e9c4bfff {KERNEL}"),
            "EOF".to_string(),
        ]
    }

    #[test]
    fn a_long_report_keeps_the_thread_that_crashed_and_what_fits_of_the_others() {
        let crashed = [
            frame(0, "libsystem_kernel.dylib", 0x1_e9c0_c000, 31452),
            frame(1, "MyApp", 0x1_0000_4000, 229_796),
            frame(2, "MyApp", 0x1_0000_4000, 20320),
        ];
        let mut parts = report(&crashed);
        let whole = parts.join("\n\n");
        let short = shorten_apple_report(&whole, 1_900).unwrap_or_default();

        // The second thread is left out, and with it the only binary that no other one names.
        parts.remove(3);
        parts[6] = format!("Threads left out: 1\n\nBinary Images:\n0x100004000 - 0x100167fff {APP}\n0x1e9c0c000 - 0x1e9c4bfff {KERNEL}");
        assert_eq!(short, parts.join("\n\n"));
        let grouping = |text: &str| {
            parse_apple_crash_report(text)
                .as_ref()
                .and_then(apple_grouping_parts)
        };
        assert_eq!(grouping(&short), grouping(&whole));
        assert!(grouping(&whole).is_some());
    }

    #[test]
    fn a_deep_recursion_keeps_the_frames_at_both_of_its_ends() {
        let mut crashed: Vec<String> = (0..300)
            .map(|index| frame(index, "MyApp", 0x1_0000_4000, 229_796))
            .collect();
        crashed.push(frame(300, "MyApp", 0x1_0000_4000, 20320));
        let whole = report(&crashed).join("\n\n");
        let short = shorten_apple_report(&whole, 4_000).unwrap_or_default();

        assert!(short.len() <= 4_000, "{}", short.len());
        assert!(
            short.contains(&crashed[0]) && short.contains(&crashed[300]),
            "{short}"
        );
        let kept = crashed
            .iter()
            .filter(|line| short.contains(line.as_str()))
            .count();
        assert!(kept > 20, "{short}");
        assert!(
            short.contains(&format!("\nFrames left out: {}\n", crashed.len() - kept)),
            "{short}"
        );
        assert!(
            short.contains("\n\nThreads left out: 3\n\nBinary Images:\n"),
            "{short}"
        );
    }

    #[test]
    fn what_is_no_report_is_not_shortened() {
        assert_eq!(shorten_apple_report(&"a line\n".repeat(100), 200), None);
        assert_eq!(
            shorten_apple_report("Thread 0 Crashed:\nno frame", 200),
            None
        );
    }
}
