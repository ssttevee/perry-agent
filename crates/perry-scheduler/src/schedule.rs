//! A validated schedule: a cron rule, a time zone and the run policies.
//!
//! Cron fields use the local wall time of the schedule time zone.
//! The expression has five fields (minute, hour, day of month, month, day of week).
//! Seconds are not allowed.
//!
//! DST rules (these follow the `croner` crate, and the tests check them):
//!
//! - A local time that does not exist (spring forward) runs at the first valid time after
//!   the gap. For example, `30 2 * * *` in New York runs at 03:00 on the change day.
//! - A local time that happens twice (fall back) runs once, at the first instant.

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use croner::Cron;
use croner::parser::{CronParser, Seconds};

use crate::decision::{CatchUp, Overlap};
use crate::error::Error;

/// A schedule that passed validation.
#[derive(Debug, Clone)]
pub struct Schedule {
    id: String,
    cron_text: String,
    cron: Cron,
    timezone: Tz,
    /// Overlap rule.
    pub overlap: Overlap,
    /// Catch-up rule.
    pub catch_up: CatchUp,
    /// A disabled schedule never starts a run.
    pub enabled: bool,
}

impl Schedule {
    /// Validate a cron expression and an IANA time zone name.
    pub fn new(
        id: impl Into<String>,
        cron: &str,
        timezone: &str,
        overlap: Overlap,
        catch_up: CatchUp,
        enabled: bool,
    ) -> Result<Self, Error> {
        let timezone: Tz = timezone
            .parse()
            .map_err(|_| Error::InvalidTimeZone(timezone.to_owned()))?;
        let parsed = CronParser::builder()
            .seconds(Seconds::Disallowed)
            .build()
            .parse(cron)
            .map_err(|e| Error::InvalidCron {
                expr: cron.to_owned(),
                reason: e.to_string(),
            })?;
        Ok(Self {
            id: id.into(),
            cron_text: cron.to_owned(),
            cron: parsed,
            timezone,
            overlap,
            catch_up,
            enabled,
        })
    }

    /// The schedule ID.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The cron expression text.
    pub fn cron(&self) -> &str {
        &self.cron_text
    }

    /// The time zone.
    pub fn timezone(&self) -> Tz {
        self.timezone
    }

    /// Return the first occurrence strictly after `instant`, or `None` if the rule never matches.
    pub fn next_run_after(&self, instant: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.occurrence(instant, false)
    }

    /// Return the first occurrence at or after `instant`.
    pub(crate) fn next_run_at_or_after(&self, instant: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.occurrence(instant, true)
    }

    fn occurrence(&self, instant: DateTime<Utc>, inclusive: bool) -> Option<DateTime<Utc>> {
        let local = instant.with_timezone(&self.timezone);
        self.cron
            .find_next_occurrence(&local, inclusive)
            .ok()
            .map(|t| t.with_timezone(&Utc))
    }
}
