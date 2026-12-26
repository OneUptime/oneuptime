//! What `npm start` ends with (`Tests/Scripts/status-check.sh`): it asks each
//! part of OneUptime until it answers, then the server five times in a row
//! whether it is ready, and says which does not and why.

use std::time::Duration;

use crate::console::{Console, OK, STOP};
use crate::doctor::server::answer_of;
use crate::doctor::{not_ready_reason_of, READY_PATH};
use crate::http::{ask, Asked, Request};
use crate::ingress::ingress_of;
use crate::install::{Context, Install};

/// The parts of OneUptime, and where each answers.
const PARTS: [(&str, &str); 8] = [
    ("The app", "/"),
    ("The app's status", "/status"),
    ("The app", READY_PATH),
    ("The dashboard", "/dashboard"),
    ("The admin dashboard", "/admin/env.js"),
    ("The public dashboards", "/public-dashboard"),
    ("The accounts pages", "/accounts"),
    ("The status pages", "/status-page/"),
];

/// How often each part is asked, and how long between.
const TRIES: usize = 20;
const BETWEEN_TRIES: Duration = Duration::from_secs(15);

/// How often in a row the server has to be ready, and how often it is asked at most.
const READY_IN_A_ROW: usize = 5;
const READY_CHECKS: usize = 60;
const BETWEEN_READY_CHECKS: Duration = Duration::from_secs(5);

fn is_answer(asked: &Asked) -> bool {
    matches!(asked, Ok(answer) if (200..400).contains(&answer.status))
}

/// What was answered instead, in words, with what the ready check says is missing.
fn why(asked: &Asked) -> String {
    let answer = answer_of(Some(asked));
    match not_ready_reason_of(asked) {
        Some(reason) => format!("{answer}: {reason}"),
        None => answer,
    }
}

/// Waits until OneUptime is up; `false` once it has said what is not.
pub(crate) async fn is_up(
    install: &Install,
    context: &Context<'_>,
    console: &mut Console<'_>,
) -> bool {
    let ingress = ingress_of(install.env.config());
    let request = |path: &str| Request {
        method: reqwest::Method::GET,
        url: format!("{}{path}", ingress.url),
        host: ingress.host.clone(),
        headers: Vec::new(),
        body: None,
        limit: 64 * 1024,
        timeout: crate::http::REQUEST_TIMEOUT,
        ca: None,
    };
    let doctor = "Run oneuptime doctor to see why, and how to fix it.";
    console.say(&format!(
        "  {OK} Waiting for OneUptime to answer at {}. The first start of a release takes a few minutes, while OneUptime sets up its databases.",
        ingress.url
    ));
    for (part, path) in PARTS {
        let mut asked = ask(&request(path)).await;
        for _ in 1..TRIES {
            if is_answer(&asked) {
                break;
            }
            (context.pause)(BETWEEN_TRIES);
            asked = ask(&request(path)).await;
        }
        if !is_answer(&asked) {
            console.say(&format!(
                "  {STOP} {part} does not answer at {}{path} ({}). {doctor}",
                ingress.url,
                why(&asked)
            ));
            return false;
        }
    }
    // One answer is less than it looks: a server that is still starting can answer once.
    let mut in_a_row = 0;
    let mut last = String::new();
    for _ in 0..READY_CHECKS {
        let asked = ask(&request(READY_PATH)).await;
        if is_answer(&asked) {
            in_a_row += 1;
        } else {
            in_a_row = 0;
            last = why(&asked);
        }
        if in_a_row == READY_IN_A_ROW {
            console.say(&format!(
                "  {OK} OneUptime is up: every part of it answers at {}.",
                ingress.url
            ));
            return true;
        }
        (context.pause)(BETWEEN_READY_CHECKS);
    }
    console.say(&format!(
        "  {STOP} OneUptime answers at {}, but does not stay ready ({last}). {doctor}",
        ingress.url
    ));
    false
}
