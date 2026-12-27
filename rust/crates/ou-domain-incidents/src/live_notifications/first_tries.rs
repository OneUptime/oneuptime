//! How the first try of each notification of a page ended, for whoever tells of the page
//! afterwards. The page waits for none of them.

use super::DispatchChannel;
use tokio::sync::oneshot::{self, Receiver, Sender};

/// What a try answers: `None` once its channel took the notification, else what the log says of
/// it.
type Answer = Option<String>;

/// The notifications of a page that were just handed over, each with its first try.
#[derive(Debug, Default)]
pub(super) struct FirstTries(Vec<(DispatchChannel, Receiver<Answer>)>);

/// How the first tries of a page's notifications ended.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Tried {
    /// The channels that took one.
    pub(super) taken_by: Vec<DispatchChannel>,
    /// The channels that did not take one, each with what the log says of it.
    pub(super) not_taken: Vec<(DispatchChannel, String)>,
}

impl FirstTries {
    /// Another notification that goes through `channel`. Its try is answered to what this gives.
    pub(super) fn add(&mut self, channel: DispatchChannel) -> Sender<Answer> {
        let (answer, first_try) = oneshot::channel();
        self.0.push((channel, first_try));
        answer
    }

    /// Waits until every one was tried. One whose send broke off counts as neither: the job that
    /// sends it again finds out.
    pub(super) async fn ended(self) -> Tried {
        let mut tried = Tried::default();
        for (channel, first_try) in self.0 {
            match first_try.await {
                Ok(None) => tried.taken_by.push(channel),
                Ok(Some(line)) => tried.not_taken.push((channel, line)),
                Err(_) => {}
            }
        }
        tried
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn each_channel_is_known_once_its_try_ended() {
        let mut tries = FirstTries::default();
        let refused = "550 No such user".to_string();
        let [email, sms, push, telegram] = [
            DispatchChannel::Email,
            DispatchChannel::Sms,
            DispatchChannel::Push,
            DispatchChannel::Telegram,
        ]
        .map(|channel| tries.add(channel));
        // They end in any order, and one breaks off.
        drop(push);
        assert_eq!(telegram.send(None), Ok(()));
        assert_eq!(email.send(Some(refused.clone())), Ok(()));
        let mut ended = Box::pin(tries.ended());
        assert!(futures::poll!(&mut ended).is_pending(), "one is on its way");
        assert_eq!(sms.send(None), Ok(()));
        assert_eq!(
            ended.await,
            Tried {
                taken_by: vec![DispatchChannel::Sms, DispatchChannel::Telegram],
                not_taken: vec![(DispatchChannel::Email, refused)],
            }
        );
        assert_eq!(FirstTries::default().ended().await, Tried::default());
    }
}
