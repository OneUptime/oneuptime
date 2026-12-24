//! The logos that emails carry: a status page's, and the installation's own.
//!
//! A logo is uploaded as a PNG, JPEG, GIF, WebP or SVG of any size. Gmail and Outlook draw no SVG,
//! Outlook draws no WebP, and every reader of a status page gets the picture with every email. So
//! a logo that is not a small PNG, JPEG or GIF is drawn again as one (`draw`), with three pixels
//! for each one that the email's header gives it.
//!
//! An uploaded file can make the program that draws it use any amount of memory and time, or end
//! it. So a process of its own does it, the server's own binary with [`DRAW_LOGO_FLAG`], which
//! gets none of the server's settings and is ended after ten seconds. A logo that is not drawn
//! goes as it was uploaded, if it can, and else the email shows it from its address.

mod draw;
#[cfg(test)]
mod tests;

use ou_db_pg::DbError;
use ou_markdown::{to_carried_logo, CarriedLogo};
use parking_lot::Mutex;
use std::error::Error;
use std::ffi::OsString;
use std::future::Future;
use std::io::{self, Read as _, Write as _};
use std::process::{ExitCode, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use thiserror::Error;
use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;
use tokio::sync::{OnceCell, Semaphore};
use tokio::time::{timeout, Instant};

/// The argument that makes the server's binary draw one logo and nothing else.
pub const DRAW_LOGO_FLAG: &str = "--draw-logo";

/// The largest file a logo is read from: the largest that can be uploaded.
pub(crate) const MAX_LOGO_FILE_BYTES: usize = 50 * 1024 * 1024;

/// How long an email waits for its logo to be drawn.
const TIME_LIMIT: Duration = Duration::from_secs(10);

/// How many logos are drawn at once.
const DRAWN_AT_ONCE: usize = 2;

/// The most memory the process that draws a logo may use.
#[cfg(unix)]
const MAX_MEMORY_BYTES: u64 = 512 * 1024 * 1024;

/// How long the next emails get the same logo. A new one is carried a minute after its upload.
const KEPT_FOR: Duration = Duration::from_secs(60);

/// The same after its file could not be read.
const READ_AGAIN_AFTER: Duration = Duration::from_secs(5);

/// How many logos are kept at once.
const MOST_KEPT: usize = 16;

/// What draws the logos of this server, once it has said so.
static PAINTER: OnceLock<LogoPainter> = OnceLock::new();

/// Has this program draw the logos of the emails it sends, by starting itself with
/// [`DRAW_LOGO_FLAG`]. Only the server's own binary knows the flag: a test's does not.
pub fn draw_logos_with_this_program() {
    if let Ok(program) = std::env::current_exe() {
        let _ = PAINTER.set(LogoPainter::new(program, &[DRAW_LOGO_FLAG]));
    }
}

/// What the process started with [`DRAW_LOGO_FLAG`], a width and a height does: it reads a logo's
/// file from its standard input and writes the image that an email carries for it, or nothing
/// where the file can go as it is. Why there is none goes to its standard error.
pub fn draw_logo() -> ExitCode {
    #[cfg(unix)]
    limit_this_process();
    match read_and_draw() {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            let _ = write!(io::stderr(), "{why}");
            ExitCode::FAILURE
        }
    }
}

fn read_and_draw() -> Result<(), Box<dyn Error>> {
    let mut sides = std::env::args().skip(2).map(|side| side.parse::<u32>());
    let mut side = || sides.next().ok_or("it was not said how large");
    let (width, height) = (side()??, side()??);
    let mut file = Vec::new();
    io::stdin().lock().read_to_end(&mut file)?;
    if let Some(image) = draw::draw(&file, width, height)? {
        io::stdout().lock().write_all(&image)?;
    }
    Ok(())
}

/// Keeps a file that needs more memory than there is from taking the server's.
#[cfg(unix)]
fn limit_this_process() {
    use rustix::process::{setrlimit, Resource, Rlimit};

    for (resource, most) in [(Resource::Data, MAX_MEMORY_BYTES), (Resource::Core, 0)] {
        let limit = Rlimit {
            current: Some(most),
            maximum: Some(most),
        };
        // It is refused only where a lower limit holds already.
        let _ = setrlimit(resource, limit);
    }
    // Where memory runs out all the same, Linux ends this process and not the server.
    let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
}

/// Draws logos, each in a process of its own.
#[derive(Debug, Clone)]
pub struct LogoPainter {
    program: OsString,
    arguments: Vec<OsString>,
    time_limit: Duration,
}

/// Why a logo was not drawn.
#[derive(Debug, Error)]
enum NotDrawn {
    /// The process says that it cannot be.
    #[error("{0}")]
    Refused(String),
    #[error("the process that draws it could not be started: {0}")]
    NotStarted(io::Error),
    #[error("the process that draws it was gone before it was done: {0}")]
    Ended(String),
    #[error("it took too long")]
    TooSlow,
}

impl LogoPainter {
    /// Draws with `program`, which gets `arguments` and the most pixels in width and height.
    pub fn new(program: impl Into<OsString>, arguments: &[&str]) -> Self {
        Self {
            program: program.into(),
            arguments: arguments.iter().map(OsString::from).collect(),
            time_limit: TIME_LIMIT,
        }
    }

    /// The same with another time limit.
    #[cfg(test)]
    fn within(self, time_limit: Duration) -> Self {
        Self { time_limit, ..self }
    }

    /// The image an email carries for the logo `file`, or nothing where the file can go as it is.
    async fn draw(&self, file: &[u8], sides: [u32; 2]) -> Result<Option<Vec<u8>>, NotDrawn> {
        timeout(self.time_limit, self.start_and_wait(file, sides))
            .await
            .unwrap_or(Err(NotDrawn::TooSlow))
    }

    async fn start_and_wait(
        &self,
        file: &[u8],
        sides: [u32; 2],
    ) -> Result<Option<Vec<u8>>, NotDrawn> {
        static TURNS: Semaphore = Semaphore::const_new(DRAWN_AT_ONCE);

        let _turn = TURNS.acquire().await;
        let mut process = Command::new(&self.program)
            .args(&self.arguments)
            .args(sides.map(|side| side.to_string()))
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(NotDrawn::NotStarted)?;
        if let Some(mut stdin) = process.stdin.take() {
            // A process that ends before it has read everything says why.
            let _ = stdin.write_all(file).await;
        }
        let ended = process.wait_with_output().await;
        let ended = ended.map_err(|error| NotDrawn::Ended(error.to_string()))?;
        match ended.status.code() {
            Some(0) => Ok(Some(ended.stdout).filter(|image| !image.is_empty())),
            Some(1) => Err(NotDrawn::Refused(
                String::from_utf8_lossy(&ended.stderr).into_owned(),
            )),
            _ => Err(NotDrawn::Ended(ended.status.to_string())),
        }
    }
}

/// Which logo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Logo {
    /// A status page's, by the page's id.
    StatusPage(String),
    /// The installation's own, by the `data:` address it is saved as.
    Installation(String),
}

impl Logo {
    /// The most pixels in width and height that an email needs it in: three for each one that the
    /// header gives it (`Partials/CustomLogo.hbs`, `Partials/Logo.hbs`).
    fn sides(&self) -> [u32; 2] {
        match self {
            Self::StatusPage(_) => [3 * 200, 3 * 48],
            Self::Installation(_) => [3 * 200, 3 * 32],
        }
    }

    /// What its attachment is called, without the ending.
    fn name(&self) -> &'static str {
        match self {
            Self::StatusPage(_) => "status-page-logo",
            Self::Installation(_) => "logo",
        }
    }

    /// What the server's log calls it.
    fn words(&self) -> String {
        match self {
            Self::StatusPage(id) => format!("The logo of status page {id}"),
            Self::Installation(_) => "The installation's own logo".to_string(),
        }
    }
}

/// The logos that the emails of the last minute carried.
#[derive(Debug, Default)]
pub(crate) struct EmailLogos {
    kept: Mutex<Vec<KeptLogo>>,
    painter: Option<LogoPainter>,
}

#[derive(Debug)]
struct KeptLogo {
    of: Logo,
    until: Instant,
    logo: Arc<OnceCell<Option<CarriedLogo>>>,
}

impl EmailLogos {
    /// Logos drawn by `painter`, or by nobody: then only one that can go as it is does.
    pub(crate) fn drawn_by(painter: Option<LogoPainter>) -> Self {
        Self {
            kept: Mutex::default(),
            painter,
        }
    }

    /// Logos drawn by this server ([`draw_logos_with_this_program`]).
    pub(crate) fn of_this_server() -> Self {
        Self::drawn_by(PAINTER.get().cloned())
    }

    /// `of` as an email carries it, from the file that `read` gives. The emails of a minute share
    /// it, and those that ask while it is made wait for it.
    pub(crate) async fn get(
        &self,
        of: &Logo,
        read: impl Future<Output = Result<Option<Vec<u8>>, DbError>>,
    ) -> Option<CarriedLogo> {
        let made = self.kept(of);
        made.get_or_init(|| async {
            match read.await {
                Ok(file) => self.made(of, &file?).await,
                Err(error) => {
                    tracing::warn!(%error, "{} could not be read for an email", of.words());
                    self.keep_for(of, READ_AGAIN_AFTER);
                    None
                }
            }
        })
        .await
        .clone()
    }

    fn kept(&self, of: &Logo) -> Arc<OnceCell<Option<CarriedLogo>>> {
        let now = Instant::now();
        let mut kept = self.kept.lock();
        kept.retain(|logo| logo.until > now);
        if let Some(found) = kept.iter().find(|logo| logo.of == *of) {
            return Arc::clone(&found.logo);
        }
        if kept.len() >= MOST_KEPT {
            kept.remove(0);
        }
        let logo = Arc::default();
        kept.push(KeptLogo {
            of: of.clone(),
            until: now + KEPT_FOR,
            logo: Arc::clone(&logo),
        });
        logo
    }

    fn keep_for(&self, of: &Logo, time: Duration) {
        for logo in self.kept.lock().iter_mut().filter(|logo| logo.of == *of) {
            logo.until = Instant::now() + time;
        }
    }

    async fn made(&self, of: &Logo, file: &[u8]) -> Option<CarriedLogo> {
        let drawn = match &self.painter {
            Some(painter) => painter.draw(file, of.sides()).await,
            None => Ok(None),
        };
        let image = drawn.unwrap_or_else(|why| {
            let logo = of.words();
            match why {
                NotDrawn::Refused(why) => {
                    tracing::debug!("{logo} could not be made into an image for emails: {why}");
                }
                why => tracing::warn!("{logo} was not made into an image for emails: {why}"),
            }
            None
        });
        image
            .and_then(|image| to_carried_logo(&image, of.name()))
            .or_else(|| to_carried_logo(file, of.name()))
    }
}
