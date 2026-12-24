//! Locking, idle timers, the lid, the battery, and returning to a graphical program that was
//! left because of one of these.
use super::{Desktop, Request};
use crate::{
    apps::Launch,
    auth,
    config::LidAction,
    input::Event,
    lock::{self, Lock},
    platform::PowerOp,
    power,
};
use std::{
    path::Path,
    process::Child,
    time::{Duration, Instant},
};

pub struct Guard {
    pub(super) lock: Option<Lock>,
    blanked: bool,
    last_input: Instant,
    asleep: Duration,
    lid_was_closed: bool,
    warned_low: bool,
    suspended_low: bool,
    /// Graphical program to go back to once nothing on the desktop needs attention.
    pub(super) return_to: Option<u64>,
    /// Sleeping takes a moment to start; nothing may take the screen until then.
    hold_until: Instant,
    /// Set on the console, where the screen and the power settings are ours to manage.
    console: bool,
    inhibitor: Option<Child>,
}

impl Guard {
    pub(super) fn new() -> Guard {
        Guard {
            lock: lock::was_locked().then(Lock::new),
            blanked: false,
            last_input: Instant::now(),
            asleep: power::time_asleep(),
            lid_was_closed: false,
            warned_low: false,
            suspended_low: false,
            return_to: None,
            hold_until: Instant::now(),
            console: false,
            inhibitor: None,
        }
    }
}

impl Desktop {
    pub fn start_power(&mut self, console: bool) {
        self.guard.console = console;
        if console && power::lid_closed().is_some() && Path::new("/run/systemd/system").exists() {
            self.guard.inhibitor = power::inhibit_lid();
        }
    }

    pub fn locked(&self) -> bool {
        self.guard.lock.is_some()
    }

    pub fn blanked(&self) -> bool {
        self.guard.blanked
    }

    pub fn lock(&mut self) {
        if self.locked() {
            return;
        }
        match auth::can_lock() {
            Ok(()) => {
                self.guard.lock = Some(Lock::new());
                self.menu = None;
                self.grab = None;
                self.toast = None;
            }
            Err(e) => self.notify(format!("Cannot lock: {e:#}")),
        }
    }

    /// Counts as the user being there.
    pub fn touch(&mut self) {
        self.guard.last_input = Instant::now();
        self.guard.blanked = false;
    }

    pub(super) fn suspend(&mut self) {
        if self.cfg.power.lock_on_suspend {
            self.lock();
        }
        self.guard.hold_until = Instant::now() + Duration::from_secs(5);
        self.requests.push(Request::Suspend);
    }

    /// Called once the screen shows what should be there after waking.
    pub fn suspend_now(&mut self) {
        if let Err(e) = self.platform.power(PowerOp::Suspend) {
            self.notify(format!("{e:#}"));
        }
    }

    /// A graphical program gave up the screen; `reason` is empty when the user just left it.
    pub fn came_back(&mut self, id: u64, reason: &str) {
        self.touch();
        self.guard.return_to = (!reason.is_empty()).then_some(id);
        match reason {
            "lock" => self.lock(),
            "clipboard" => self.launch(Launch::Clipboard),
            // The time without input has already passed.
            "idle" => {
                if let Some(limit) = power::idle_limit(&self.cfg.power) {
                    self.guard.last_input = Instant::now().checked_sub(limit).unwrap_or(self.guard.last_input);
                }
            }
            "lid" => self.guard.lid_was_closed = false,
            _ => {}
        }
    }

    /// Takes input meant to wake the screen or unlock it. Returns whether it was used.
    pub(super) fn guard_event(&mut self, ev: &Event) -> bool {
        if !matches!(ev, Event::Key(_) | Event::Mouse(_) | Event::Paste(_)) {
            return false;
        }
        let was_blanked = self.guard.blanked;
        self.touch();
        match &mut self.guard.lock {
            Some(lock) => {
                if let Event::Key(k) = ev
                    && !was_blanked
                {
                    lock.key(k, &self.waker);
                }
                true
            }
            None => was_blanked,
        }
    }

    pub(super) fn guard_tick(&mut self) {
        if self.guard.lock.as_mut().is_some_and(Lock::poll) {
            self.guard.lock = None;
            self.touch();
        }

        let asleep = power::time_asleep();
        if asleep > self.guard.asleep + Duration::from_secs(2) {
            // The machine has just woken, however it was put to sleep.
            if self.cfg.power.lock_on_suspend {
                self.lock();
            }
            self.touch();
            self.guard.hold_until = Instant::now();
        }
        self.guard.asleep = asleep;

        if self.guard.console {
            self.idle_timers();
            self.lid();
            self.battery();
        }

        let g = &mut self.guard;
        if g.return_to.is_some()
            && g.lock.is_none()
            && !g.blanked
            && Instant::now() >= g.hold_until
            && !self.windows.iter().any(|w| w.app.name() == "Clipboard")
            && power::lid_closed() != Some(true)
            && let Some(id) = g.return_to.take()
        {
            self.requests.push(Request::GuiRestore(id));
        }
    }

    fn idle_timers(&mut self) {
        let p = self.cfg.power;
        let idle = self.guard.last_input.elapsed();
        let due = |minutes: u32| minutes > 0 && idle >= Duration::from_secs(minutes as u64 * 60);
        if !self.guard.blanked && due(p.screen_off) {
            self.guard.blanked = true;
            if p.lock_on_blank {
                self.lock();
            }
        }
        let sleep = if power::on_battery() { p.suspend_battery } else { p.suspend_ac };
        if due(sleep) && !power::audio_playing() {
            self.guard.last_input = Instant::now();
            self.suspend();
        }
    }

    fn lid(&mut self) {
        let closed = power::lid_closed() == Some(true);
        if closed == self.guard.lid_was_closed {
            return;
        }
        self.guard.lid_was_closed = closed;
        if !closed {
            return self.touch();
        }
        // Without the inhibitor logind still handles the lid itself.
        let ours = self.guard.inhibitor.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if !ours || power::docked() {
            return;
        }
        match self.cfg.power.lid {
            LidAction::Suspend => self.suspend(),
            LidAction::Lock => {
                self.lock();
                self.guard.blanked = true;
            }
            LidAction::Nothing => {}
        }
    }

    fn battery(&mut self) {
        let Some((percent, charging)) = self.stats.battery else { return };
        if charging {
            (self.guard.warned_low, self.guard.suspended_low) = (false, false);
            if self.alert.as_ref().is_some_and(|a| a.starts_with("Battery")) {
                self.alert = None;
            }
        } else if self.cfg.power.low_battery {
            if percent <= 5 && !self.guard.suspended_low {
                self.guard.suspended_low = true;
                self.alert(format!("Battery at {percent}%: going to sleep"));
                self.suspend();
            } else if percent <= 15 && !self.guard.warned_low {
                self.guard.warned_low = true;
                self.alert(format!("Battery is low: {percent}%. Plug in the charger."));
            }
        }
    }
}
