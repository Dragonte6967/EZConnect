use std::time::Duration;

use chrono::{Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};

use crate::ui::Event;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Fullscreen,
    Capsule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reminder {
    pub enabled: bool,
    pub time: NaiveTime,
    pub mode: Mode,
}

impl Default for Reminder {
    fn default() -> Self {
        Self {
            enabled: false,
            time: NaiveTime::from_hms_opt(23, 25, 0).unwrap(),
            mode: Mode::Fullscreen,
        }
    }
}

#[derive(Default)]
struct Schedule {
    last_shown: Option<(NaiveDate, u32, u32)>,
}

impl Schedule {
    fn take_due(&mut self, reminder: Reminder, now: NaiveDateTime) -> bool {
        let slot = (now.date(), now.hour(), now.minute());
        if !reminder.enabled
            || now.hour() != reminder.time.hour()
            || now.minute() != reminder.time.minute()
            || self.last_shown == Some(slot)
        {
            return false;
        }
        self.last_shown = Some(slot);
        true
    }
}

pub async fn run(mut settings: watch::Receiver<Reminder>, ui: mpsc::UnboundedSender<Event>) {
    let mut schedule = Schedule::default();
    loop {
        let reminder = *settings.borrow_and_update();
        if !reminder.enabled {
            if settings.changed().await.is_err() {
                break;
            }
            continue;
        }
        // Re-read local wall time after every wake, including resume and time-zone changes.
        let now = Local::now().naive_local();
        if schedule.take_due(reminder, now) && ui.send(Event::Reminder(reminder)).is_err() {
            break;
        }
        let elapsed = Duration::new(now.second().into(), now.nanosecond());
        let until_minute = Duration::from_secs(60).saturating_sub(elapsed);
        tokio::select! {
            result = settings.changed() => {
                if result.is_err() { break; }
            }
            _ = tokio::time::sleep(until_minute.min(Duration::from_secs(15))) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_once_per_scheduled_minute_and_rearms_tomorrow() {
        let mut schedule = Schedule::default();
        let mut reminder = Reminder::default();
        let day = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let due = day.and_time(reminder.time);
        assert!(!schedule.take_due(reminder, due));
        reminder.enabled = true;
        assert!(!schedule.take_due(reminder, due - Duration::from_secs(1)));
        assert!(schedule.take_due(reminder, due));
        reminder.mode = Mode::Capsule;
        assert!(!schedule.take_due(reminder, due + Duration::from_secs(35)));
        assert!(!schedule.take_due(reminder, due + Duration::from_secs(60)));
        assert!(schedule.take_due(reminder, due + Duration::from_secs(86400)));
        reminder.time = NaiveTime::MIN;
        assert!(schedule.take_due(reminder, day.succ_opt().unwrap().and_time(NaiveTime::MIN)));
    }
}
