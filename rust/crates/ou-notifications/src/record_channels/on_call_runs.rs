//! The message that follows an on-call run (Node's `OnCallPolicyRunMessage`): in the channels its
//! record's updates go to, and where somebody paged from a chat. It is posted once in each place
//! and edited as the run goes; an alarm is a new message, posted once.
//!
//! What it says is read by the on-call domain ([`OnCallRunReader`]), while the messages are held.

use ou_db_pg::workspace_messaging::{
    OnCallRunAlarm, OnCallRunEnding, OnCallRunMessage, OnCallRunReader, WorkspaceMessage,
    WorkspaceRecord, WorkspaceType, WorkspaceUpdateKind,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::held;
use super::live::{self, Kept};
use super::post::LivePost;
use super::reads::{Connection, Unread, WAITING};
use super::RecordChannels;
use crate::workspace_bot_posts::{BotPost, PostBlock};

/// A channel or a chat, by its id.
type Place = (WorkspaceType, String);

/// Where the run's updates go: to the channels of the rules that ask for them.
const KINDS: [WorkspaceUpdateKind; 1] = [WorkspaceUpdateKind::Paging];

fn place_of(kept: &Kept) -> Place {
    (kept.workspace_type, kept.channel_id.clone())
}

/// Whether a kept message is where somebody paged from a chat.
fn is_where_paged(kept: &Kept) -> bool {
    kept.data.get("isPageRequestPlace") == Some(&Value::Bool(true))
}

/// How a kept message told that its run ended.
fn ending_of(kept: &Kept) -> Option<OnCallRunEnding> {
    let ending = kept.data.get("endedAs")?;
    let text = |key: &str| Some(ending.get(key)?.as_str()?.to_string());
    Some(OnCallRunEnding {
        outcome: text("outcome")?,
        detail: text("detail"),
    })
}

/// The alarms some kept messages of a run raised already.
fn raised_by<'a>(kept: impl IntoIterator<Item = &'a Kept>) -> Vec<String> {
    let mut raised: Vec<String> = Vec::new();
    for message in kept {
        let alarms = message.data.get("alarms").and_then(Value::as_array);
        for alarm in alarms.into_iter().flatten().filter_map(Value::as_str) {
            if !raised.iter().any(|known| known == alarm) {
                raised.push(alarm.to_owned());
            }
        }
    }
    raised
}

/// A run's messages, held while they are brought up to date.
struct Drawing<'a> {
    channels: &'a RecordChannels,
    project_id: Uuid,
    key: &'a str,
    connections: &'a [Connection],
    run: &'a OnCallRunMessage,
}

impl RecordChannels {
    /// Brings the message of the run `run_id` up to date wherever it is.
    pub(crate) async fn draw_on_call_run(
        &self,
        project_id: &str,
        run_id: &str,
        reader: &dyn OnCallRunReader,
    ) -> Result<(), String> {
        let (Ok(id), Ok(run_id)) = (Uuid::try_parse(project_id), Uuid::try_parse(run_id)) else {
            return Ok(());
        };
        let connections = self.connections(project_id).await;
        let connections = connections.map_err(|why| why.to_string())?;
        if connections.is_empty() {
            return Ok(());
        }
        let key = live::on_call_run_key(run_id);
        let Some(_lock) = self.lock_run(project_id, &key).await else {
            return Err("another change of its messages takes too long".to_string());
        };
        let kept = live::find(&self.pool, id, &key, None)
            .await
            .map_err(|error| error.to_string())?;
        let told_as = kept.iter().find_map(ending_of);
        let Some(run) = reader.read_run(told_as.as_ref()).await? else {
            return Ok(());
        };
        let drawing = Drawing {
            channels: self,
            project_id: id,
            key: &key,
            connections: &connections,
            run: &run,
        };
        let drawn = match &run.record {
            Some(record) => drawing.draw(record, kept).await,
            None => drawing.edit(&kept).await.map_err(Unread::from),
        };
        drawn.map_err(|error| error.to_string())
    }
}

impl Drawing<'_> {
    async fn draw(&self, record: &WorkspaceRecord, kept: Vec<Kept>) -> Result<(), Unread> {
        let (where_paged, announced): (Vec<Kept>, Vec<Kept>) =
            kept.into_iter().partition(is_where_paged);
        let mut shown_in: Vec<Place> = where_paged.iter().chain(&announced).map(place_of).collect();
        if announced.is_empty() {
            shown_in.extend(self.announce(record).await?);
        } else {
            self.update_announced(record, &announced).await?;
        }
        self.draw_where_paged(record, &where_paged, shown_in)
            .await?;
        Ok(())
    }

    /// Brings the messages that are there up to date, and posts nothing.
    async fn edit(&self, kept: &[Kept]) -> Result<(), sqlx::Error> {
        let run = self.run;
        for message in kept {
            let (markdown, text) = if is_where_paged(message) {
                (&run.markdown_where_paged, &run.text_where_paged)
            } else {
                (&run.markdown, &run.text)
            };
            let blocks = [PostBlock::Markdown(markdown.clone())];
            self.update(message, &blocks, text, &raised_by([message]))
                .await?;
        }
        Ok(())
    }

    /// Posts the message where the record's updates go. The record's Created card is there first:
    /// until then the message waits, and is drawn with what the run came to by then.
    async fn announce(&self, record: &WorkspaceRecord) -> Result<Vec<Place>, Unread> {
        let run = self.run;
        let is_waiting = held::is_waiting(&self.channels.pool, record).await;
        if is_waiting.map_err(Unread::of(WAITING))? {
            return Ok(Vec::new());
        }
        // A first message says already what an alarm would, so it is seen as one is.
        let is_alarming = !run.alarms.is_empty();
        self.channels
            .post_everywhere(
                record,
                &KINDS,
                is_alarming,
                &LivePost {
                    key: self.key,
                    blocks: &[PostBlock::Markdown(run.markdown.clone())],
                    text: Some(&run.text),
                    data: self.remembered(&Value::Null, &self.alarm_keys()),
                },
            )
            .await
    }

    async fn update_announced(
        &self,
        record: &WorkspaceRecord,
        kept: &[Kept],
    ) -> Result<(), sqlx::Error> {
        let mut raised = raised_by(kept);
        for alarm in self.not_raised(&raised) {
            let mut message = WorkspaceMessage::new(record.clone(), &alarm.markdown);
            message.notification_text = Some(alarm.text.clone());
            message.update_kinds = Some(KINDS.to_vec());
            message.broadcast_in_thread = true;
            self.channels.post_message(&message).await;
            raised.push(alarm.key.clone());
        }
        let blocks = [PostBlock::Markdown(self.run.markdown.clone())];
        for message in kept {
            self.update(message, &blocks, &self.run.text, &raised)
                .await?;
        }
        Ok(())
    }

    /// Each place somebody paged from has the message too, and raises the alarms on its own - but
    /// for one where the record's updates go.
    async fn draw_where_paged(
        &self,
        record: &WorkspaceRecord,
        kept: &[Kept],
        mut shown_in: Vec<Place>,
    ) -> Result<(), sqlx::Error> {
        let places = match live::page_request_key(record) {
            Some(key) => live::find(&self.channels.pool, self.project_id, &key, None).await?,
            None => Vec::new(),
        };
        let blocks = [PostBlock::Markdown(self.run.markdown_where_paged.clone())];
        let text = &self.run.text_where_paged;
        for message in kept {
            let mut raised = raised_by([message]);
            for alarm in self.not_raised(&raised) {
                let alarm_blocks = [PostBlock::Markdown(alarm.markdown.clone())];
                self.post_there(record, message, &alarm_blocks, &alarm.text, None)
                    .await;
                raised.push(alarm.key.clone());
            }
            self.update(message, &blocks, text, &raised).await?;
        }
        for place in &places {
            if place.channel_id.is_empty() || shown_in.contains(&place_of(place)) {
                continue;
            }
            let mut data = self.remembered(&Value::Null, &self.alarm_keys());
            data["isPageRequestPlace"] = json!(true);
            let posted = self.post_there(record, place, &blocks, text, Some(data));
            shown_in.extend(posted.await);
        }
        Ok(())
    }

    /// Posts a message in one place, and keeps it with `kept_with` to edit it later.
    async fn post_there(
        &self,
        record: &WorkspaceRecord,
        place: &Kept,
        blocks: &[PostBlock],
        text: &str,
        kept_with: Option<Value>,
    ) -> Vec<Place> {
        let Some(connection) = self.connection_to(place) else {
            return Vec::new();
        };
        let id = [place.channel_id.clone()];
        let mut post = BotPost::new(place.workspace_type, blocks);
        if place.is_chat {
            post.chat_ids = &id;
        } else {
            post.channel_ids = &id;
        }
        post.team_id = place.team_id.as_deref();
        post.text = Some(text);
        let Some(data) = kept_with else {
            self.channels.send(record, connection, &post, None).await;
            return Vec::new();
        };
        let live = LivePost {
            key: self.key,
            blocks,
            text: Some(text),
            data,
        };
        self.channels
            .post_and_keep(record, connection, &post, &live)
            .await
    }

    async fn update(
        &self,
        kept: &Kept,
        blocks: &[PostBlock],
        text: &str,
        raised: &[String],
    ) -> Result<(), sqlx::Error> {
        let data = self.remembered(&kept.data, raised);
        // The alarms are out, whether or not the message can be edited: they are not raised again.
        if data != kept.data {
            live::remember(&self.channels.pool, kept, &data).await?;
        }
        let Some(connection) = self.connection_to(kept) else {
            return Ok(());
        };
        self.channels
            .update_kept(self.project_id, connection, kept, blocks, Some(text), &data)
            .await
    }

    fn connection_to(&self, kept: &Kept) -> Option<&Connection> {
        self.connections
            .iter()
            .find(|connection| connection.workspace_type == kept.workspace_type)
    }

    fn alarm_keys(&self) -> Vec<String> {
        let alarms = self.run.alarms.iter();
        alarms.map(|alarm| alarm.key.clone()).collect()
    }

    fn not_raised(&self, raised: &[String]) -> Vec<&OnCallRunAlarm> {
        let alarms = self.run.alarms.iter();
        alarms
            .filter(|alarm| !raised.contains(&alarm.key))
            .collect()
    }

    /// What a message remembers from now on (`WorkspaceLiveMessageData`), beside what it did.
    fn remembered(&self, data: &Value, raised: &[String]) -> Value {
        let mut data: Map<String, Value> = data.as_object().cloned().unwrap_or_default();
        data.insert("alarms".to_string(), json!(raised));
        if let Some(OnCallRunEnding { outcome, detail }) = &self.run.ending {
            let mut ended_as = json!({ "outcome": outcome });
            if let Some(detail) = detail {
                ended_as["detail"] = json!(detail);
            }
            data.insert("endedAs".to_string(), ended_as);
        }
        Value::Object(data)
    }
}
