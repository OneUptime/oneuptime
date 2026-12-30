//! A PostgreSQL table with a column of each kind of type whose value is no number, no date and no
//! plain text: the driver has it in a binary form, and psql shows its text.

use crate::{execute_admin, TestPgDatabase, TestkitError};

/// A shop's table `deliveries`, which has one row. Its id, its lists, its times and its addresses
/// all hold zero bytes in their binary form.
#[derive(Debug)]
pub struct Deliveries;

impl Deliveries {
    const CREATE: &'static str = r#"
CREATE EXTENSION hstore;
CREATE TYPE delivery_state AS ENUM ('on the way', 'delivered');
CREATE TYPE parcel AS (height int, width int);
CREATE DOMAIN week_days AS int[];
CREATE TABLE deliveries (
    id uuid, parts int[], labels text[], opens_at time, closes_at timetz, took interval,
    host inet, subnet cidr, adapter macaddr, price money, detail json, facts jsonb,
    state delivery_state, valid daterange, place point, flags bit(3), size parcel,
    days week_days, settings hstore, file bytea, weight real, until timestamptz
);
INSERT INTO deliveries VALUES (
    '0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b0000', '{10, 20}', '{"two words", one}', '08:05',
    '18:30+02', '1 day 02:03:04', '10.0.0.7', '10.0.0.0/24', '08:00:2b:01:02:03', '1234.5',
    '{"size": 2}', '{"size": 2}', 'on the way', '[2026-01-01, 2026-02-01)', '(1, 2)', B'101',
    '(2,3)', '{1, 5}', 'color => red', '\x00ff', 0.1, 'infinity'
);"#;

    /// Each column, and its value as PostgreSQL writes it.
    pub const WRITTEN: [(&'static str, &'static str); 22] = [
        ("id", "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b0000"),
        ("parts", "{10,20}"),
        ("labels", r#"{"two words",one}"#),
        ("opens_at", "08:05:00"),
        ("closes_at", "18:30:00+02"),
        ("took", "1 day 02:03:04"),
        ("host", "10.0.0.7"),
        ("subnet", "10.0.0.0/24"),
        ("adapter", "08:00:2b:01:02:03"),
        ("price", "$1,234.50"),
        ("detail", r#"{"size": 2}"#),
        ("facts", r#"{"size": 2}"#),
        ("state", "on the way"),
        ("valid", "[2026-01-01,2026-02-01)"),
        ("place", "(1,2)"),
        ("flags", "101"),
        ("size", "(2,3)"),
        ("days", "{1,5}"),
        ("settings", r#""color"=>"red""#),
        ("file", r"\x00ff"),
        ("weight", "0.1"),
        ("until", "infinity"),
    ];

    /// Makes the table in `database`.
    pub async fn create_in(database: &TestPgDatabase) -> Result<(), TestkitError> {
        execute_admin(database.url(), Self::CREATE).await
    }
}
