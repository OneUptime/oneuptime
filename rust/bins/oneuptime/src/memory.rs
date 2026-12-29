//! What the server's memory comes from: jemalloc instead of the C library's `malloc`.
//!
//! A burst of telemetry is millions of small pieces, made on one thread and let go of on another.
//! glibc can give memory back only from the end of a heap, and there is nearly always something
//! left there, so the server stayed as large as its worst burst had made it. jemalloc gives back
//! every page that nothing is on any longer, one second later (`.cargo/config.toml`), on a thread
//! of its own, so that it does so in a server nobody asks for anything too.

use tikv_jemallocator::Jemalloc;

#[global_allocator]
static ALLOCATOR: Jemalloc = Jemalloc;

#[cfg(test)]
mod tests {
    use ou_runtime::read_process_rss_bytes;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    /// Pieces of all sizes up to 2 KiB, 1 KiB in the middle.
    const PIECES: usize = 300_000;

    #[test]
    fn a_burst_gives_its_memory_back() -> Result<(), Box<dyn std::error::Error>> {
        let before = read_process_rss_bytes();
        let (made, taken) = mpsc::channel();
        let makers: Vec<_> = (0..4)
            .map(|maker| {
                let made = made.clone();
                thread::spawn(move || {
                    let size = |n: usize| 1 + (n * 7_919 + maker) % 2_048;
                    let pieces = (0..PIECES / 4).map(|n| vec![1_u8; size(n)]);
                    made.send(pieces.collect::<Vec<_>>())
                })
            })
            .collect();
        drop(made);
        let mut burst: Vec<Vec<u8>> = taken.iter().flatten().collect();
        for maker in makers {
            maker.join().map_err(|_| "a thread panicked")??;
        }
        let needed = read_process_rss_bytes().saturating_sub(before);
        assert!(needed > 250 << 20, "a burst of {needed} bytes");

        // One piece of a thousand is kept, as the server keeps something of most requests.
        let mut at = 0..;
        burst.retain(|_| at.next().is_some_and(|n| n % 1_000 == 0));
        let end = Instant::now() + Duration::from_secs(60);
        let held = || read_process_rss_bytes().saturating_sub(before);
        while held() > needed / 4 && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(held() <= needed / 4, "{} of {needed} bytes", held());
        assert_eq!(burst.len(), PIECES / 1_000);
        Ok(())
    }
}
