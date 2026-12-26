//! The hooks of the calendars from outside a project drawn on its maintenance calendar
//! (`ScheduledMaintenanceExternalCalendarService`): public holidays, another team's change
//! freeze, each an iCalendar link OneUptime reads on a schedule.
//!
//! - A link is checked, and kept the one way it is read: `webcal://` as `https://`, with its
//!   host beside it to show.
//! - A calendar added without a colour gets one the project's others do not use, and an
//!   interval that is not one of the choices is the nearest longer one.
//! - A new link forgets what the old one held, and is read at once - as a calendar turned on,
//!   or given another interval, is.

use super::{columns, object, IncidentsHookDeps};
use crate::live_notifications::normalize_external_calendar_link;
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const CALENDARS: &str = "ScheduledMaintenanceExternalCalendar";

/// How many calendars one project may show (`EXTERNAL_CALENDARS_PER_PROJECT`).
const CALENDARS_PER_PROJECT: usize = 20;

/// One calendar too many (`EXTERNAL_CALENDAR_LIMIT_MESSAGE`).
pub const EXTERNAL_CALENDAR_LIMIT_MESSAGE: &str =
    "A project can show up to 20 calendars on its maintenance calendar. Delete one to add another.";

/// How often a link can be read, in minutes
/// (`EXTERNAL_CALENDAR_REFRESH_INTERVALS_IN_MINUTES`), and how often without a choice.
const REFRESH_INTERVALS: [u32; 5] = [15, 30, 60, 360, 1440];
const DEFAULT_REFRESH_INTERVAL: u32 = 60;

/// The colours a new record is given (`DISTINCT_COLORS`), in the order they are: indigo, amber,
/// teal, pink, lime, sky, red, purple, green, fuchsia.
const DISTINCT_COLORS: [&str; 10] = [
    "#6366f1", "#d97706", "#0d9488", "#ec4899", "#65a30d", "#0284c7", "#ef4444", "#a855f7",
    "#16a34a", "#d946ef",
];

/// Two hues closer than this read as the same colour (`SIMILAR_HUE_DEGREES`).
const SIMILAR_HUE_DEGREES: f64 = 20.0;
/// A colour whose channels differ by less of their range is a grey (`NEUTRAL_CHROMA`).
const NEUTRAL_CHROMA: f64 = 0.16;

/// The hue of `#rrggbb` in degrees; `None` for a grey, or for what is not a colour
/// (`getColorHue`).
fn hue(color: &str) -> Option<f64> {
    let digits = color
        .trim()
        .strip_prefix('#')
        .filter(|digits| digits.len() == 6 && digits.is_ascii())?;
    let channel = |at: usize| {
        u8::from_str_radix(&digits[at..at + 2], 16)
            .ok()
            .map(|value| f64::from(value) / 255.0)
    };
    let (red, green, blue) = (channel(0)?, channel(2)?, channel(4)?);
    let max = red.max(green).max(blue);
    let chroma = max - red.min(green).min(blue);
    if chroma < NEUTRAL_CHROMA {
        return None;
    }
    let sixth = if max <= red {
        ((green - blue) / chroma) % 6.0
    } else if max <= green {
        (blue - red) / chroma + 2.0
    } else {
        (red - green) / chroma + 4.0
    };
    Some((sixth * 60.0 + 360.0) % 360.0)
}

/// The first colour none of `in_use` looks like or, with every one taken, the one the fewest of
/// them do (`pickDistinctColor`).
fn distinct_color<'a>(in_use: impl Iterator<Item = &'a str>) -> &'static str {
    let used: Vec<f64> = in_use.filter_map(hue).collect();
    let taken = |color: &str| {
        let own = hue(color).unwrap_or_default();
        used.iter()
            .filter(|other| {
                let apart = (own - **other).abs() % 360.0;
                apart.min(360.0 - apart) < SIMILAR_HUE_DEGREES
            })
            .count()
    };
    DISTINCT_COLORS
        .into_iter()
        .min_by_key(|color| taken(color))
        .unwrap_or(DISTINCT_COLORS[0])
}

/// An interval as one of the choices (`getExternalCalendarRefreshInterval`): the nearest longer
/// one, or the longest.
fn refresh_interval(value: &Value) -> u32 {
    let Some(minutes) = value.as_f64() else {
        return DEFAULT_REFRESH_INTERVAL;
    };
    REFRESH_INTERVALS
        .into_iter()
        .find(|choice| minutes <= f64::from(*choice))
        .unwrap_or(REFRESH_INTERVALS[REFRESH_INTERVALS.len() - 1])
}

/// What a write sends of a calendar, as it is kept; its link's host when it sends one.
fn normalise(data: &mut PgRow) -> Result<Option<String>, DbError> {
    if let Some(name) = data.get("name").and_then(Value::as_str) {
        let name = json!(name.trim());
        data.insert("name".to_string(), name);
    }
    if let Some(interval) = data.get("refreshIntervalInMinutes") {
        let interval = json!(refresh_interval(interval));
        data.insert("refreshIntervalInMinutes".to_string(), interval);
    }
    let Some(link) = data.get("calendarUrl") else {
        return Ok(None);
    };
    let (url, host) = normalize_external_calendar_link(link.as_str().unwrap_or_default())
        .map_err(|problem| DbError::BadData(problem.to_string()))?;
    data.insert("calendarUrl".to_string(), json!(url));
    Ok(Some(host))
}

/// The colour `value` holds, as it was sent or as it is stored.
fn color_of(value: Option<&Value>) -> Option<&str> {
    let value = value?;
    value
        .as_str()
        .or_else(|| value.get("value")?.as_str())
        .filter(|color| !color.is_empty())
}

/// Registers the hooks of the calendars from outside a project.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register(
        CALENDARS,
        Arc::new(ExternalCalendarHooks {
            pool: deps.postgres.clone(),
        }),
    )
}

#[derive(Debug)]
struct ExternalCalendarHooks {
    pool: Option<PgPool>,
}

/// What an update means for when its calendars are read next.
#[derive(Debug, Clone)]
enum ReadAgain {
    /// Its link was replaced: nothing the old one held still applies.
    NewLink { host: String },
    /// Turned on, or read at another interval.
    AtOnce,
}

impl ExternalCalendarHooks {
    /// Writes when a calendar is read next, and forgets an old link's events and status: the
    /// columns are OneUptime's own, so they are written straight to the table.
    async fn read_again(&self, calendar_id: Uuid, read: &ReadAgain) -> Result<(), sqlx::Error> {
        let Some(pool) = &self.pool else {
            return Ok(());
        };
        let ReadAgain::NewLink { host } = read else {
            sqlx::query(
                r#"UPDATE "ScheduledMaintenanceExternalCalendar" SET "nextReadAt" = now()
                   WHERE "_id" = $1"#,
            )
            .bind(calendar_id)
            .execute(pool)
            .await?;
            return Ok(());
        };
        // The events go first: the new link can be read from the moment it is due, and what that
        // read finds stays.
        sqlx::query(
            r#"DELETE FROM "ScheduledMaintenanceExternalCalendarEvent"
               WHERE "scheduledMaintenanceExternalCalendarId" = $1"#,
        )
        .bind(calendar_id)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceExternalCalendar"
               SET "calendarHost" = $2, "nextReadAt" = now(), "lastReadAt" = NULL,
                   "lastReadAttemptAt" = NULL, "lastReadError" = NULL, "lastReadHttpStatus" = NULL,
                   "eventCount" = 0, "hasMoreEvents" = false, "contentDigest" = NULL
               WHERE "_id" = $1"#,
        )
        .bind(calendar_id)
        .bind(host)
        .execute(pool)
        .await?;
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for ExternalCalendarHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let project_id = data
            .get("projectId")
            .and_then(read_id)
            .or_else(|| create_by.props.tenant_id.clone())
            .ok_or_else(|| DbError::BadData("projectId is required".to_string()))?;
        data.insert("projectId".to_string(), json!(project_id));
        let others = ctx
            .service
            .find_by(
                ctx.table,
                object([("projectId", json!(project_id))]),
                Some(&columns(&["color"])),
                None,
                0,
                super::LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        if others.len() >= CALENDARS_PER_PROJECT {
            return Err(DbError::BadData(
                EXTERNAL_CALENDAR_LIMIT_MESSAGE.to_string(),
            ));
        }
        // A link is required: without one there is nothing to read.
        data.entry("calendarUrl").or_insert(Value::Null);
        let host = normalise(data)?;
        if color_of(data.get("color")).is_none() {
            let in_use = others.iter().filter_map(|row| color_of(row.get("color")));
            data.insert("color".to_string(), json!(distinct_color(in_use)));
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(host),
        ))
    }

    /// The link's host and when it is read first - the next run of the workers' job - are
    /// OneUptime's to write, so they are written once the caller's own record is let through.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let host = on_create.carry_forward.take::<Option<String>>().flatten();
        let data = &mut on_create.create_by.data;
        data.insert("calendarHost".to_string(), json!(host));
        data.insert(
            "nextReadAt".to_string(),
            json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        Ok(())
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        let reads_at_once = data.get("isEnabled") == Some(&Value::Bool(true))
            || data.contains_key("refreshIntervalInMinutes");
        let read = match normalise(data)? {
            Some(host) => Some(ReadAgain::NewLink { host }),
            None => reads_at_once.then_some(ReadAgain::AtOnce),
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(read),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(Some(read)) = on_update.carry_forward.take::<Option<ReadAgain>>() else {
            return Ok(());
        };
        for id in updated_ids {
            self.read_again(*id, &read)
                .await
                .map_err(|err| DbError::Database(err.to_string()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_calendar_gets_a_colour_the_others_do_not_use() {
        assert_eq!(distinct_color(std::iter::empty()), "#6366f1");
        // An indigo, an amber of another shade, and a grey, which is like nothing.
        let in_use = ["#4f46e5", "#f59e0b", "#6b7280", "not a colour"];
        assert_eq!(distinct_color(in_use.into_iter()), "#0d9488");
        // With every one taken, the one the fewest look like.
        let all = DISTINCT_COLORS
            .into_iter()
            .chain(std::iter::once("#6366f1"));
        assert_eq!(distinct_color(all), "#d97706");
    }

    #[test]
    fn an_interval_is_one_of_the_choices() {
        for (sent, kept) in [
            (json!(1), 15),
            (json!(60), 60),
            (json!(61), 360),
            (json!(9_999), 1440),
            (Value::Null, 60),
        ] {
            assert_eq!(refresh_interval(&sent), kept, "{sent}");
        }
    }

    #[test]
    fn a_link_is_kept_as_it_is_read() {
        let mut data = PgRow::new();
        data.insert(
            "calendarUrl".to_string(),
            json!(" webcal://Cal.example.com/a.ics#x "),
        );
        assert_eq!(
            normalise(&mut data),
            Ok(Some("cal.example.com".to_string()))
        );
        assert_eq!(data["calendarUrl"], json!("https://cal.example.com/a.ics"));
        data.insert("calendarUrl".to_string(), json!("ftp://example.com/a.ics"));
        assert_eq!(
            normalise(&mut data),
            Err(DbError::BadData(
                "The link must start with https://, http:// or webcal://.".to_string()
            ))
        );
    }
}
