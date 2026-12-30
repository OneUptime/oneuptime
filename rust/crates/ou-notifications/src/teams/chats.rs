//! The group chats and the personal chats of Microsoft Teams that the OneUptime app was added to,
//! as a project's connection keeps them (`availableChats`), and what each is called where
//! somebody picks one. Most group chats have no name in Teams, which shows the people in them
//! instead, and so does OneUptime.

use ou_markdown::fit_text_to_length;
use serde_json::{json, Map, Value};

use super::TeamsMember;

/// By how many of its people a chat is called (`MICROSOFT_TEAMS_CHAT_NAME_MEMBERS_SHOWN`).
const PEOPLE_IN_A_NAME: usize = 3;

/// The longest name of a chat (`MICROSOFT_TEAMS_CHAT_NAME_MAX_LENGTH`).
const LONGEST_NAME: usize = 80;

/// What Teams says a chat is named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatTopic {
    /// Its name.
    Named(String),
    /// It has none.
    Unnamed,
    /// Teams was not asked, or did not tell.
    NotRead,
}

/// The people in a chat: everybody but the bot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatPeople {
    /// The names of those who have one.
    names: Vec<String>,
    /// Their ids in Microsoft Entra, by which a direct message finds the chat with somebody.
    aad_object_ids: Vec<String>,
}

impl ChatPeople {
    /// Those of `members`, each with their id in the chat, who are not `bot`.
    pub fn of(members: Vec<(String, TeamsMember)>, bot: Option<&str>) -> Self {
        let mut people = Self::default();
        for (id, member) in members {
            if Some(id.as_str()) == bot {
                continue;
            }
            people.names.extend(member.name);
            people.aad_object_ids.extend(member.aad_object_id);
        }
        people
    }
}

/// A chat the bot has just heard from.
#[derive(Debug, Clone)]
pub struct HeardChat<'a> {
    /// Its id.
    pub id: &'a str,
    /// Whether it is the chat of one person with the bot, not a group's.
    pub is_personal: bool,
    /// Where the bot answers.
    pub service_url: Option<&'a str>,
    /// Its name in Teams.
    pub topic: ChatTopic,
    /// Who is in it; none when Teams did not tell.
    pub people: Option<ChatPeople>,
    /// Who the bot heard from.
    pub sender: Option<&'a str>,
}

impl HeardChat<'_> {
    /// What is kept of the chat from now on (`MicrosoftTeamsUtil.buildCapturedChat`): what was
    /// read now, and what `stored` has of the rest. A name or people that could not be read never
    /// take away those that are known.
    pub fn on_top_of(&self, stored: Option<&Map<String, Value>>, now: &str) -> Map<String, Value> {
        let stored_text = |key: &str| stored.and_then(|chat| text(chat, key));
        let topic = match &self.topic {
            ChatTopic::Named(name) => Some(name.as_str()),
            ChatTopic::Unnamed => None,
            ChatTopic::NotRead => stored_text("topic"),
        };
        let (names, count, aad_object_ids) = match &self.people {
            Some(people) => (
                Some(people.names.iter().map(String::as_str).collect()),
                Some(people.names.len()),
                people.aad_object_ids.iter().map(String::as_str).collect(),
            ),
            None => (
                stored
                    .filter(|chat| chat.contains_key("memberNames"))
                    .map(|chat| texts(chat, "memberNames")),
                stored.and_then(member_count),
                stored.map_or_else(Vec::new, |chat| texts(chat, "memberAadObjectIds")),
            ),
        };
        let shown = names.as_deref().unwrap_or_default();
        let name = if topic.is_some() || !shown.is_empty() {
            display_name(self.is_personal, topic, shown, count)
        } else if let Some(sender) = self.sender.filter(|_| self.is_personal) {
            display_name(true, None, &[sender], None)
        } else {
            name_without_people(self.is_personal, stored, self.topic == ChatTopic::Unnamed)
        };

        let mut chat = Map::new();
        chat.insert("id".into(), json!(self.id));
        chat.insert("name".into(), json!(name));
        let chat_type = if self.is_personal {
            "personal"
        } else {
            "groupChat"
        };
        chat.insert("chatType".into(), json!(chat_type));
        if let Some(url) = self.service_url.or_else(|| stored_text("serviceUrl")) {
            chat.insert("serviceUrl".into(), json!(url));
        }
        // When the app was added; to hear from the chat again is not that.
        let added_at = stored_text("addedAt").unwrap_or(now);
        chat.insert("addedAt".into(), json!(added_at));
        chat.insert("memberAadObjectIds".into(), json!(aad_object_ids));
        if let Some(topic) = topic {
            chat.insert("topic".into(), json!(topic));
        }
        if let Some(names) = names {
            let kept: Vec<&str> = names.into_iter().take(PEOPLE_IN_A_NAME).collect();
            chat.insert("memberNames".into(), json!(kept));
        }
        if let Some(count) = count {
            chat.insert("memberCount".into(), json!(count));
        }
        chat
    }
}

/// Whether the chat needs no other look when somebody writes in it
/// (`MicrosoftTeamsUtil.isChatCapturedForTenant`): the bot answers where it did, and it is known
/// who is in the chat.
pub fn is_known(chat: &Map<String, Value>, service_url: Option<&str>) -> bool {
    if service_url.is_some_and(|url| text(chat, "serviceUrl") != Some(url)) {
        return false;
    }
    match text(chat, "chatType") {
        Some("personal") => !texts(chat, "memberAadObjectIds").is_empty(),
        Some("groupChat") => member_count(chat).is_some(),
        _ => true,
    }
}

/// What a stored group chat is called now that Teams told its name there, `topic`, or that it has
/// none (`MicrosoftTeamsUtil.getChatNameUpdate`).
pub fn group_chat_name(chat: &Map<String, Value>, topic: Option<&str>) -> String {
    let names = texts(chat, "memberNames");
    if topic.is_some() || !names.is_empty() {
        display_name(false, topic, &names, member_count(chat))
    } else {
        name_without_people(false, Some(chat), true)
    }
}

/// The name of a chat of which neither a name nor the people are known: the stored one, unless it
/// is the name that the chat had in Teams and has no more.
fn name_without_people(
    is_personal: bool,
    stored: Option<&Map<String, Value>>,
    is_unnamed: bool,
) -> String {
    stored
        .filter(|chat| !(is_unnamed && text(chat, "topic").is_some()))
        .and_then(|chat| text(chat, "name"))
        .map_or_else(|| display_name(is_personal, None, &[], None), str::to_owned)
}

/// What a chat is called (`MicrosoftTeamsUtil.getChatDisplayName`): its name in Teams, else the
/// person's, else "Ann Lopez, Ben Kim, Carla Diaz + 4 more". `count` is how many people have a
/// name, of whom `names` may be only the first.
fn display_name(
    is_personal: bool,
    topic: Option<&str>,
    names: &[&str],
    count: Option<usize>,
) -> String {
    let name = match (topic, names) {
        (Some(topic), _) => topic.to_owned(),
        (None, []) if is_personal => "Personal chat".to_owned(),
        (None, []) => "Group chat".to_owned(),
        (None, [person, ..]) if is_personal => (*person).to_owned(),
        (None, names) => {
            let shown: Vec<&str> = names.iter().copied().take(PEOPLE_IN_A_NAME).collect();
            let more = names.len().max(count.unwrap_or_default()) - shown.len();
            let shown = shown.join(", ");
            if more == 0 {
                shown
            } else {
                format!("{shown} + {more} more")
            }
        }
    };
    fit_text_to_length(&name, LONGEST_NAME, "…")
}

fn text<'a>(chat: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let text = chat.get(key)?.as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

fn texts<'a>(chat: &'a Map<String, Value>, key: &str) -> Vec<&'a str> {
    let all = chat
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    all.filter_map(|text| Some(text.as_str()?.trim()))
        .filter(|text| !text.is_empty())
        .collect()
}

fn member_count(chat: &Map<String, Value>) -> Option<usize> {
    usize::try_from(chat.get("memberCount")?.as_u64()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2027-01-05T10:00:00.000Z";

    fn member(name: &str) -> (String, TeamsMember) {
        let member = TeamsMember {
            aad_object_id: Some(format!("aad-{name}")),
            email: None,
            name: Some(name.to_owned()).filter(|name| !name.is_empty()),
        };
        (format!("29:{name}"), member)
    }

    fn people(names: &[&str]) -> Option<ChatPeople> {
        let mut members: Vec<(String, TeamsMember)> =
            names.iter().map(|name| member(name)).collect();
        members.push(("28:bot".to_owned(), member("OneUptime").1));
        Some(ChatPeople::of(members, Some("28:bot")))
    }

    fn group(topic: ChatTopic, people: Option<ChatPeople>) -> HeardChat<'static> {
        HeardChat {
            id: "19:ops@thread.v2",
            is_personal: false,
            service_url: Some("https://smba.example.com/teams"),
            topic,
            people,
            sender: Some("Ann Lopez"),
        }
    }

    fn personal(people: Option<ChatPeople>, sender: Option<&'static str>) -> HeardChat<'static> {
        HeardChat {
            id: "a:ann",
            is_personal: true,
            sender,
            ..group(ChatTopic::NotRead, people)
        }
    }

    fn stored(chat: &Value) -> Option<&Map<String, Value>> {
        chat.as_object()
    }

    #[test]
    fn a_group_chat_without_a_name_is_called_by_its_people() {
        let seven = [
            "Ann Lopez",
            "Ben Kim",
            "Carla Diaz",
            "Dan Roth",
            "Eve",
            "Finn",
            "Gil",
        ];
        for (names, called, kept, count) in [
            (
                &["Ben Kim", "Dan Roth"][..],
                "Ben Kim, Dan Roth",
                json!(["Ben Kim", "Dan Roth"]),
                2,
            ),
            (
                &seven[..3],
                "Ann Lopez, Ben Kim, Carla Diaz",
                json!(["Ann Lopez", "Ben Kim", "Carla Diaz"]),
                3,
            ),
            (
                &seven[..],
                "Ann Lopez, Ben Kim, Carla Diaz + 4 more",
                json!(["Ann Lopez", "Ben Kim", "Carla Diaz"]),
                7,
            ),
            // Somebody Teams has no name for is in the chat, but not in its name.
            (&["", "Ben Kim", ""][..], "Ben Kim", json!(["Ben Kim"]), 1),
            (&["", ""][..], "Group chat", json!([]), 0),
        ] {
            let chat = group(ChatTopic::Unnamed, people(names)).on_top_of(None, NOW);
            assert_eq!(chat["name"], called);
            assert_eq!(chat["memberNames"], kept, "{called}");
            assert_eq!(chat["memberCount"], count, "{called}");
            let ids: Vec<String> = names.iter().map(|name| format!("aad-{name}")).collect();
            assert_eq!(chat["memberAadObjectIds"], json!(ids), "{called}");
            assert!(is_known(&chat, Some("https://smba.example.com/teams")));
        }
    }

    #[test]
    fn a_name_is_cut_at_eighty_characters() {
        let long = "Name ".repeat(20);
        let chat = group(ChatTopic::Named(long), None).on_top_of(None, NOW);
        let name = chat["name"].as_str().unwrap_or_default();
        assert_eq!(name.chars().count(), 80, "{name}");
        assert!(name.ends_with("Name…"), "{name}");
        // An emoji is never cut in two.
        let faces = "😀".repeat(50);
        let chat = group(ChatTopic::Unnamed, people(&[&faces])).on_top_of(None, NOW);
        assert_eq!(chat["name"], format!("{}…", "😀".repeat(39)));
    }

    #[test]
    fn a_personal_chat_is_called_by_the_person() {
        let chat = personal(people(&["Ann Lopez"]), None).on_top_of(None, NOW);
        assert_eq!(chat["name"], "Ann Lopez");
        assert_eq!(chat["chatType"], "personal");
        assert_eq!(chat["memberAadObjectIds"], json!(["aad-Ann Lopez"]));
        assert!(is_known(&chat, None));

        // Teams did not say who is in it, but who wrote.
        let chat = personal(None, Some("Ann Lopez")).on_top_of(None, NOW);
        assert_eq!(chat["name"], "Ann Lopez");
        assert!(!is_known(&chat, None), "it is asked again");
        let chat = personal(None, None).on_top_of(None, NOW);
        assert_eq!(chat["name"], "Personal chat");
    }

    /// A chat as Node stored it.
    fn chat_of_seven() -> Value {
        json!({
            "id": "19:ops@thread.v2",
            "name": "Ann Lopez, Ben Kim, Carla Diaz + 4 more",
            "chatType": "groupChat",
            "serviceUrl": "https://smba.example.com/old",
            "addedAt": "2026-01-01T00:00:00.000Z",
            "memberAadObjectIds": ["1", "2", "3", "4", "5", "6", "7"],
            "memberNames": ["Ann Lopez", "Ben Kim", "Carla Diaz"],
            "memberCount": 7
        })
    }

    #[test]
    fn what_could_not_be_read_stays_as_it_was() {
        let before = chat_of_seven();
        for topic in [ChatTopic::Unnamed, ChatTopic::NotRead] {
            let mut expected = before.clone();
            expected["serviceUrl"] = json!("https://smba.example.com/teams");
            let chat = group(topic, None).on_top_of(stored(&before), NOW);
            assert_eq!(Value::Object(chat), expected);
        }

        // A name from Teams stays while Teams does not say otherwise.
        let mut named = before.clone();
        named["name"] = json!("Ops");
        named["topic"] = json!("Ops");
        let chat = group(ChatTopic::NotRead, people(&["Ben Kim"])).on_top_of(stored(&named), NOW);
        assert_eq!(
            (&chat["name"], &chat["topic"]),
            (&json!("Ops"), &json!("Ops"))
        );
        assert_eq!(chat["memberCount"], 1);
        let chat = group(ChatTopic::Unnamed, None).on_top_of(stored(&named), NOW);
        assert_eq!(chat["name"], before["name"]);
        assert!(!chat.contains_key("topic"));
    }

    #[test]
    fn a_chat_without_its_people_is_looked_at_again() {
        let kept = json!({ "id": "19:ops@thread.v2", "name": "Payments", "chatType": "groupChat" });
        assert!(stored(&kept).is_some_and(|chat| !is_known(chat, None)));
        let chat = group(ChatTopic::NotRead, None).on_top_of(stored(&kept), NOW);
        assert_eq!(chat["name"], "Payments");
        assert!(
            !is_known(&chat, None),
            "Teams did not tell, so it is asked again"
        );

        let seven = chat_of_seven();
        assert!(stored(&seven).is_some_and(|chat| is_known(chat, None)));
        let elsewhere = Some("https://smba.example.com/teams");
        assert!(stored(&seven).is_some_and(|chat| !is_known(chat, elsewhere)));
    }

    #[test]
    fn a_chat_whose_name_was_taken_away_is_called_by_its_people_again() {
        let mut chat = chat_of_seven();
        chat["name"] = json!("Ops");
        chat["topic"] = json!("Ops");
        let called = |chat: &Value, topic: Option<&str>| {
            stored(chat)
                .map(|chat| group_chat_name(chat, topic))
                .unwrap_or_default()
        };
        assert_eq!(
            called(&chat, None),
            "Ann Lopez, Ben Kim, Carla Diaz + 4 more"
        );
        assert_eq!(called(&chat, Some("Payments")), "Payments");

        // Of these two, nobody knows who is in them.
        let named = json!({ "name": "Ops", "topic": "Ops" });
        assert_eq!(called(&named, None), "Group chat");
        let unnamed = json!({ "name": "Ann Lopez, Ben Kim" });
        assert_eq!(called(&unnamed, None), "Ann Lopez, Ben Kim");
    }
}
