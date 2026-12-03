use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Deadline {
    DateOnly(NaiveDate),
    DateTime(DateTime<Utc>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubmissionTarget {
    /// The submission destination has not been determined.
    Unknown,
    /// It is known that no submission destination or action is required.
    None,
    Moodle,
    WebClass,
    External,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_only_deadline_keeps_a_calendar_date() {
        let date = NaiveDate::from_ymd_opt(2026, 10, 2).unwrap();
        let deadline = Deadline::DateOnly(date);

        assert!(matches!(deadline, Deadline::DateOnly(value) if value == date));
    }

    #[test]
    fn datetime_deadline_keeps_an_exact_utc_instant() {
        let instant = DateTime::parse_from_rfc3339("2026-10-02T23:59:00+09:00")
            .unwrap()
            .with_timezone(&Utc);
        let deadline = Deadline::DateTime(instant);

        assert!(matches!(deadline, Deadline::DateTime(value) if value == instant));
        assert_eq!(instant.to_rfc3339(), "2026-10-02T14:59:00+00:00");
    }

    #[test]
    fn unknown_and_no_submission_are_distinct() {
        assert_ne!(SubmissionTarget::Unknown, SubmissionTarget::None);
    }
}
