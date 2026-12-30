//! The events of an iCalendar file (RFC 5545) from outside OneUptime, worked out from its text:
//! every repeating event (RRULE, RDATE, EXDATE, and the occurrences a RECURRENCE-ID moves or
//! calls off) once for each time it happens in a window of time, in its own time zone
//! (VTIMEZONE, or an IANA name), all-day events as dates.
//!
//! The text comes from wherever a link points, so it is untrusted, and the work is fenced:
//!
//! - [`text`] drops every line this never reads, and any too long to be a title, a time or a
//!   rule, in one linear pass, before anything is parsed;
//! - a repeating event takes a bounded number of steps, as does the calendar as a whole
//!   ([`Limits`]), so a rule written never to match costs no more than one that does;
//! - one event that cannot be read is left out, and the rest still are read.
//!
//! It reads what Node's server read with ical.js, the same way: an EXDATE takes away the
//! occurrence at its time, or every one of its day when it is a date; a RECURRENCE-ID override
//! replaces the occurrence at its time, and one whose event is not in the file is an event of its
//! own. A rule is expanded as RFC 5545 says where ical.js did not: BYSETPOS in every rule,
//! BYWEEKNO, the twentieth Friday of a year, and a date a month does not have, which is none. An
//! event whose rule is malformed is left out, where ical.js refused the whole calendar.

mod component;
pub mod expand;
mod recurrence;
mod series;
pub mod text;
mod time;
mod zone;

pub use expand::{read_events, CalendarError, CalendarEvent, CalendarEvents, Limits, Window};
