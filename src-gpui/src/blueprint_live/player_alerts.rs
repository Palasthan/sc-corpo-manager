use std::time::{Duration, Instant};

use corpo_core::presence::PlayerAlert;
use gpui_kit::{AppContext, Context};
use jiff::Timestamp;
use uuid::Uuid;

use super::LiveBlueprints;
use crate::backend::PlayerAlertReport;

#[derive(Default)]
pub(super) struct AlertFilter {
    last_incapacitation: Option<i64>,
    last_death: Option<i64>,
}

impl AlertFilter {
    // Rebuild the guard from startup hints without ever publishing them. The game
    // can repeat the hint about two minutes later, even after a respawn.
    fn accept(
        &mut self,
        kind: PlayerAlert,
        time: i64,
        now: i64,
        telemetry: bool,
        historical: bool,
    ) -> bool {
        let (last_ms, cooldown) = match kind {
            PlayerAlert::Death => (&mut self.last_death, 3_000),
            PlayerAlert::Incapacitation => (
                &mut self.last_incapacitation,
                if telemetry { 3_000 } else { 180_000 },
            ),
        };
        if time > now + 5_000 || last_ms.is_some_and(|last| time - last < cooldown) {
            return false;
        }
        *last_ms = Some(time);
        !historical && now - time < 15_000
    }
}

impl LiveBlueprints {
    pub(super) fn player_alert(
        &mut self,
        kind: PlayerAlert,
        time: Timestamp,
        telemetry: bool,
        historical: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.account.upgrade() else {
            return;
        };
        let session = account.read(cx);
        if !self.current_session(cx) {
            return;
        }
        if !telemetry && !historical && session.watching_telemetry() {
            return;
        }
        let now = Timestamp::now().as_millisecond();
        if !self
            .alert_filter
            .accept(kind, time.as_millisecond(), now, telemetry, historical)
            || !session.shares_alert(kind)
        {
            return;
        }

        let report = PlayerAlertReport {
            kind,
            request_id: Uuid::new_v4().to_string(),
            occurred_at: time.to_string(),
            telemetry,
        };
        let link = self.corporation.read(cx).presence_link.clone();
        let api = self.api.clone();
        let age = (now - time.as_millisecond()).max(0) as u64;
        let deadline = Instant::now() + Duration::from_millis(15_000 - age);
        // Keep delivery ordered even when both events occur in the same frame.
        let previous = self.alert_task.take();
        self.alert_task = Some(cx.background_spawn(async move {
            if let Some(task) = previous {
                task.await;
            }
            let remaining = || deadline.saturating_duration_since(Instant::now());
            let wait = remaining().min(Duration::from_secs(3));
            if !wait.is_zero() && !link.send_player_alert(&report, wait) {
                let timeout = remaining();
                if !timeout.is_zero() {
                    let _ = api.report_player_alert(&report, timeout);
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlayerAlert::{Death, Incapacitation};

    #[test]
    fn deaths_and_incapacitations_are_independent_across_sources() {
        let mut filter = AlertFilter::default();
        assert!(filter.accept(Incapacitation, 0, 0, true, false));
        assert!(filter.accept(Death, 0, 0, true, false));
        assert!(!filter.accept(Death, 500, 500, false, false));
        assert!(filter.accept(Death, 124_000, 124_000, false, false));
        assert!(!filter.accept(Incapacitation, 125_000, 125_000, false, false));
        assert!(!filter.accept(Death, 130_000, 131_000, false, true));
        assert!(!filter.accept(Death, 140_000, 156_000, false, false));
    }

    #[test]
    fn hud_reminders_are_suppressed_but_new_telemetry_events_are_allowed() {
        let mut filter = AlertFilter::default();
        assert!(filter.accept(Incapacitation, 0, 0, true, false));
        assert!(!filter.accept(Incapacitation, 100, 100, false, false));
        assert!(!filter.accept(Incapacitation, 121_000, 121_000, false, false));
        assert!(filter.accept(Incapacitation, 125_000, 125_000, true, false));
        assert!(!filter.accept(Incapacitation, 126_000, 126_000, true, false));
        assert!(filter.accept(Incapacitation, 305_000, 305_000, false, false));
    }

    #[test]
    fn startup_hints_only_seed_the_cooldown_and_old_alerts_expire() {
        let mut filter = AlertFilter::default();
        assert!(!filter.accept(Incapacitation, 0, 70_000, false, true));
        assert!(!filter.accept(Incapacitation, 128_000, 128_000, false, false));
        assert!(!filter.accept(Incapacitation, 180_000, 196_000, false, false));
        assert!(filter.accept(Incapacitation, 360_000, 360_010, false, false));
    }
}
