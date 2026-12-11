// SPDX-License-Identifier: AGPL-3.0-or-later
//! The side barrel switch, classified here.
//!
//! The top button decides single, double and long in the pen and
//! reports the answer (shortcut.rs). The barrel does not: it is one
//! bit on the digitizer's report 7 (Barrel Switch, 0x04), present
//! only while the pen is in range (findings/006 §3). A press that
//! ends because the pen left range is a release.

use std::path::Path;
use std::time::{Duration, Instant};

/// `quickdraw --open` holds this file while a pen wheel is up, so a
/// barrel press confirms the wheel instead of starting another gesture.
pub const WHEEL_FLAG: &str = "/tmp/quickdraw-pen.active";

/// Second press inside this window after a release is a double.
/// A single is the release that survives it.
const DOUBLE_GAP: Duration = Duration::from_millis(350);
/// Held this long, the press is a long press and the release is nothing.
const LONG_HOLD: Duration = Duration::from_millis(500);

/// Report 7: pen in range.
const IN_RANGE: u8 = 0x01;
/// Report 7: barrel switch.
const BARREL: u8 = 0x04;

/// A gesture this classifier decided. Names match the settings rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    Single,
    Double,
    Long,
}

/// True while a pen wheel is on screen. A dead pid leaves the file
/// behind and must not swallow the button forever.
/// `Some` when `frame` is a pen report: whether the barrel switch is down.
pub fn switch_down(frame: &[u8]) -> Option<bool> {
    if frame.first() != Some(&0x07) || frame.len() < 2 {
        return None;
    }
    Some(frame[1] & IN_RANGE != 0 && frame[1] & BARREL != 0)
}

pub fn wheel_open() -> bool {
    let Ok(text) = std::fs::read_to_string(WHEEL_FLAG) else {
        return false;
    };
    match text.trim().parse::<u32>() {
        Ok(pid) => Path::new(&format!("/proc/{pid}")).exists(),
        Err(_) => true,
    }
}

#[derive(Debug, Default)]
pub struct Classifier {
    down: bool,
    down_at: Option<Instant>,
    /// Release time of a press that might still become a double.
    pending_since: Option<Instant>,
    /// The second press already became a double; its release is not a single.
    ate_release: bool,
    long_fired: bool,
}

impl Classifier {
    /// This press already did its job (it closed the wheel). The release
    /// must not become a single, and a later frame must not look like a
    /// new press while the button is still held.
    pub fn consume_hold(&mut self) {
        self.down = true;
        self.down_at = Some(Instant::now());
        self.pending_since = None;
        self.ate_release = true;
        self.long_fired = false;
    }

    /// One digitizer frame. Reports other than 7 are ignored.
    pub fn on_frame(&mut self, frame: &[u8], now: Instant) -> Option<Gesture> {
        if frame.first() != Some(&0x07) || frame.len() < 2 {
            return None;
        }
        let down = frame[1] & IN_RANGE != 0 && frame[1] & BARREL != 0;
        self.sample(down, now)
    }

    /// The service tick, for a single whose gap expires with no new frame.
    pub fn tick(&mut self, now: Instant) -> Option<Gesture> {
        self.sample(self.down, now)
    }

    fn sample(&mut self, down: bool, now: Instant) -> Option<Gesture> {
        if down && !self.down {
            self.down = true;
            self.down_at = Some(now);
            self.long_fired = false;
            self.ate_release = false;
            if self.pending_since.take().is_some() {
                self.ate_release = true;
                return Some(Gesture::Double);
            }
            return None;
        }
        if !down && self.down {
            let held = self
                .down_at
                .map(|start| now.saturating_duration_since(start))
                .unwrap_or_default();
            self.down = false;
            self.down_at = None;
            let ate = self.ate_release || self.long_fired;
            self.ate_release = false;
            self.long_fired = false;
            if ate {
                return None;
            }
            if held >= LONG_HOLD {
                return Some(Gesture::Long);
            }
            self.pending_since = Some(now);
            return None;
        }
        if down && !self.long_fired && !self.ate_release {
            if let Some(start) = self.down_at {
                if now.saturating_duration_since(start) >= LONG_HOLD {
                    self.long_fired = true;
                    self.pending_since = None;
                    return Some(Gesture::Long);
                }
            }
        }
        if let Some(released) = self.pending_since {
            if now.saturating_duration_since(released) >= DOUBLE_GAP {
                self.pending_since = None;
                return Some(Gesture::Single);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    const HOVER: u8 = IN_RANGE;
    const HELD: u8 = IN_RANGE | BARREL;

    #[test]
    fn a_short_press_becomes_a_single_once_a_double_can_no_longer_arrive() {
        let mut barrel = Classifier::default();
        let t0 = Instant::now();
        assert_eq!(barrel.on_frame(&[0x07, HELD], t0), None);
        assert_eq!(
            barrel.on_frame(&[0x07, HOVER], t0 + Duration::from_millis(40)),
            None
        );
        assert_eq!(barrel.tick(t0 + Duration::from_millis(340)), None);
        assert_eq!(
            barrel.tick(t0 + Duration::from_millis(400)),
            Some(Gesture::Single)
        );
        assert_eq!(barrel.tick(t0 + Duration::from_millis(800)), None);
    }

    #[test]
    fn a_second_press_inside_the_gap_is_a_double_and_its_release_is_not_a_single() {
        let mut barrel = Classifier::default();
        let t0 = Instant::now();
        barrel.on_frame(&[0x07, HELD], t0);
        barrel.on_frame(&[0x07, HOVER], t0 + Duration::from_millis(30));
        assert_eq!(
            barrel.on_frame(&[0x07, HELD], t0 + Duration::from_millis(200)),
            Some(Gesture::Double)
        );
        assert_eq!(
            barrel.on_frame(&[0x07, HOVER], t0 + Duration::from_millis(260)),
            None
        );
        assert_eq!(barrel.tick(t0 + Duration::from_millis(900)), None);
    }

    #[test]
    fn holding_half_a_second_is_a_long_press_once() {
        let mut barrel = Classifier::default();
        let t0 = Instant::now();
        assert_eq!(barrel.on_frame(&[0x07, HELD], t0), None);
        assert_eq!(barrel.tick(t0 + Duration::from_millis(499)), None);
        assert_eq!(
            barrel.tick(t0 + Duration::from_millis(500)),
            Some(Gesture::Long)
        );
        assert_eq!(barrel.tick(t0 + Duration::from_millis(800)), None);
        assert_eq!(
            barrel.on_frame(&[0x07, HOVER], t0 + Duration::from_millis(900)),
            None
        );
    }

    #[test]
    fn leaving_range_while_held_is_a_release() {
        let mut barrel = Classifier::default();
        let t0 = Instant::now();
        barrel.on_frame(&[0x07, HELD], t0);
        assert_eq!(
            barrel.on_frame(&[0x07, 0x00], t0 + Duration::from_millis(20)),
            None
        );
        assert_eq!(
            barrel.tick(t0 + Duration::from_millis(400)),
            Some(Gesture::Single)
        );
    }

    #[test]
    fn other_reports_are_not_the_barrel() {
        let mut barrel = Classifier::default();
        assert_eq!(barrel.on_frame(&[0x01, HELD], at(0)), None);
        assert_eq!(barrel.on_frame(&[], at(0)), None);
    }

    #[test]
    fn a_press_used_to_close_the_wheel_does_not_come_back_as_a_single() {
        let mut barrel = Classifier::default();
        let t0 = Instant::now();
        barrel.consume_hold();
        assert_eq!(
            barrel.on_frame(&[0x07, HELD], t0 + Duration::from_millis(30)),
            None
        );
        assert_eq!(barrel.tick(t0 + Duration::from_millis(600)), None);
        assert_eq!(
            barrel.on_frame(&[0x07, HOVER], t0 + Duration::from_millis(700)),
            None
        );
        assert_eq!(barrel.tick(t0 + Duration::from_millis(1200)), None);
    }

}
