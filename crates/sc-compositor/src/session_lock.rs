//! `ext-session-lock-v1`. Once locked, no client content but the lock surface
//! may be shown, even if the lock client crashes: render, touch, keyboard and
//! keybinds all gate on [`SessionLock::is_locked`], and a dead lock client
//! leaves [`LockView::Blank`]. Only `unlock_and_destroy` from the owning lock
//! clears it.
//!
//! smithay reports every `lock` request and treats whichever `SessionLocker`
//! we confirm as the owner, so a second `lock` is refused and lock surfaces
//! are only adopted from the owner. Otherwise any client could take over a
//! locked session. A lock whose owner died goes only to a program of the same
//! name, so a restarted locker can let the user back in.
//!
//! `locked` may only be sent after a frame drawn under the lock is presented,
//! so [`SessionLock::tick`] holds the confirmation one frame.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::wayland::session_lock::{
    LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
};

use tracing::{info, warn};

use crate::state::State;

const ARRIVE: Duration = Duration::from_millis(450);
const ARRIVE_ZOOM: f32 = 0.12;

/// Home coming in over the wallpaper after an unlock: its scale and alpha,
/// `None` once it is there.
pub fn arrival(unlocked: Option<Instant>, now: Instant) -> Option<(f32, f32)> {
    let t = now.saturating_duration_since(unlocked?).as_secs_f32() / ARRIVE.as_secs_f32();
    (t < 1.0).then(|| {
        let p = sc_anim::ease_out_cubic(t);
        (1.0 + ARRIVE_ZOOM * (1.0 - p), (p / 0.6).min(1.0))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockView {
    Unlocked,
    Surface,
    /// No surface yet, or the lock client died. Draw black.
    Blank,
}

/// Whether a client may take the lock: when nothing holds it, or when its
/// owner died and the asker is the program the owner was. Compared by file
/// name: an upgrade moves the executable (a new nix store path).
pub fn may_lock(
    locked: bool,
    owner_alive: bool,
    owner: Option<&Path>,
    asker: Option<&Path>,
) -> bool {
    let (owner, asker) = (
        owner.and_then(Path::file_name),
        asker.and_then(Path::file_name),
    );
    !locked || (!owner_alive && owner.is_some() && owner == asker)
}

/// The `[main] locker` command to run for a lock request, if any: none when
/// unset (sc-bar answers logind) or while a live locker holds the lock. A
/// locker that died leaves the session locked and black; running it again is
/// the way back in, as [`may_lock`] lets the same program take the lock up.
pub fn locker_to_run(locker: &str, locked: bool, owner_alive: bool) -> Option<&str> {
    (!locker.is_empty() && (!locked || !owner_alive)).then_some(locker)
}

/// Split out so the locked-without-surface rule is testable.
pub fn lock_view(locked: bool, has_surface: bool) -> LockView {
    match (locked, has_surface) {
        (false, _) => LockView::Unlocked,
        (true, true) => LockView::Surface,
        (true, false) => LockView::Blank,
    }
}

pub struct SessionLock {
    pub manager: SessionLockManagerState,
    /// Set when the request arrives; cleared only by `unlock_and_destroy`.
    locked: bool,
    /// Held until a locked frame has been presented.
    pending: Option<SessionLocker>,
    frames: u32,
    surface: Option<LockSurface>,
    /// The `ext_session_lock_v1` that owns the lock; see [`SessionLock::owns`].
    owner: Option<ExtSessionLockV1>,
    /// What the owner runs, read while it lives.
    owner_exe: Option<PathBuf>,
    /// Starts [`arrival`].
    pub unlocked_at: Option<Instant>,
}

impl SessionLock {
    pub fn new(dh: &DisplayHandle) -> Self {
        SessionLock {
            manager: SessionLockManagerState::new::<State, _>(dh, |_client| true),
            locked: false,
            pending: None,
            frames: 0,
            surface: None,
            owner: None,
            owner_exe: None,
            unlocked_at: None,
        }
    }

    /// False for every other instance, including one from the same client.
    fn owns(&self, lock: &ExtSessionLockV1) -> bool {
        self.owner.as_ref() == Some(lock)
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    fn owner_alive(&self) -> bool {
        self.owner.as_ref().is_some_and(Resource::is_alive)
    }

    /// A destroyed surface reads as absent.
    pub fn wl_surface(&self) -> Option<&WlSurface> {
        self.surface
            .as_ref()
            .filter(|s| s.alive())
            .map(|s| s.wl_surface())
    }

    pub fn view(&self) -> LockView {
        lock_view(self.locked, self.wl_surface().is_some())
    }

    /// Keeps the frame loops drawing until the confirmation is sent.
    pub fn needs_frame(&self) -> bool {
        self.pending.is_some()
    }

    fn engage(&mut self, confirmation: SessionLocker, exe: Option<PathBuf>) {
        self.locked = true;
        self.owner = Some(confirmation.ext_session_lock().clone());
        self.owner_exe = exe;
        self.pending = Some(confirmation);
        self.frames = 0;
        self.unlocked_at = None;
    }

    fn release(&mut self) {
        self.locked = false;
        self.pending = None;
        self.frames = 0;
        self.surface = None;
        self.owner = None;
        self.owner_exe = None;
        self.unlocked_at = Some(Instant::now());
    }

    fn set_surface(&mut self, surface: LockSurface) {
        self.surface = Some(surface);
    }

    fn forget_surface(&mut self) {
        self.surface = None;
    }

    /// Dropping the [`SessionLocker`] would tell the client locking failed, so
    /// it is only taken to confirm.
    pub fn tick(&mut self) {
        if self.pending.is_none() {
            return;
        }
        if self.frames >= 1 {
            if let Some(confirmation) = self.pending.take() {
                confirmation.lock();
                info!("session locked");
            }
        } else {
            self.frames += 1;
        }
    }

    /// Confirm without a frame. Only valid with the panel dark: `tick` doesn't
    /// run while blanked, and the lock would stay pending until wake (measured
    /// 63s with the loop pinned awake).
    pub fn confirm_dark(&mut self) {
        if let Some(confirmation) = self.pending.take() {
            confirmation.lock();
            info!("session locked (panel dark)");
        }
    }
}

impl State {
    /// The `lock` action and logind's lock requests: run `[main] locker`, or
    /// without one ask logind, which sc-bar's lock screen answers.
    pub fn lock_session(&mut self) {
        if self.locker.is_empty() {
            crate::sleep::lock_session();
            return;
        }
        self.run_locker();
    }

    /// Runs `[main] locker` unless the session is already locked.
    pub fn run_locker(&mut self) {
        let lock = &self.session_lock;
        let Some(command) = locker_to_run(&self.locker, lock.is_locked(), lock.owner_alive())
        else {
            return;
        };
        info!(command, "locking the session");
        crate::keybinds::spawn_command(command, &mut self.keys.children);
    }
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock.manager
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // Confirming a second locker would hand the session to whoever asked last.
        // Dropping it sends `finished`.
        let exe = confirmation
            .ext_session_lock()
            .client()
            .and_then(|c| c.get_credentials(&self.dh).ok())
            .and_then(|c| std::fs::read_link(format!("/proc/{}/exe", c.pid)).ok());
        let lock = &self.session_lock;
        if !may_lock(
            lock.locked,
            lock.owner_alive(),
            lock.owner_exe.as_deref(),
            exe.as_deref(),
        ) {
            warn!("refusing session lock: already locked by another client");
            drop(confirmation);
            return;
        }
        info!("session lock requested");
        self.session_lock.engage(confirmation, exe);
        self.close_omnibar();
        // A half-finished gesture must not resume after unlock.
        self.cancel_gestures();
        self.needs_render = true;
    }

    fn unlock(&mut self) {
        info!("session unlocked");
        self.session_lock.release();
        // The lock never touched the app's commit cursor; force a full repaint or
        // the lock's pixels stay on scanout.
        self.last_present = None;
        self.needs_render = true;
    }

    fn new_surface(&mut self, surface: LockSurface, _output: WlOutput) {
        // A refused lock's object stays alive (`finished` isn't a destructor) and
        // can still make lock surfaces: a fake password prompt.
        if !self.session_lock.owns(surface.ext_session_lock()) {
            warn!("ignoring lock surface from a lock we did not grant");
            return;
        }
        // So the client learns the scale and renders HiDPI.
        self.output.enter(surface.wl_surface());
        // Logical size; the client scales by `dpi`.
        let (w, h) = (self.panel_size.0 as f64, self.panel_size.1 as f64);
        let size = ((w / self.dpi).round() as u32, (h / self.dpi).round() as u32);
        surface.with_pending_state(|state| {
            state.size = Some(size.into());
        });
        surface.send_configure();
        // Nothing else will redraw after a lock client dies; without this its last
        // frame stays on screen.
        smithay::wayland::compositor::add_destruction_hook(
            surface.wl_surface(),
            |state: &mut State, _surface| {
                state.session_lock.forget_surface();
                state.needs_render = true;
            },
        );
        self.session_lock.set_surface(surface);
        self.needs_render = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlocked_draws_the_shell() {
        assert_eq!(lock_view(false, false), LockView::Unlocked);
        assert_eq!(lock_view(false, true), LockView::Unlocked);
    }

    #[test]
    fn home_arrives_zoomed_and_clear_and_ends_at_rest() {
        let t0 = Instant::now();
        assert_eq!(arrival(None, t0), None);
        assert_eq!(arrival(Some(t0), t0), Some((1.0 + ARRIVE_ZOOM, 0.0)));
        let (scale, alpha) = arrival(Some(t0), t0 + ARRIVE / 2).unwrap();
        assert!(scale > 1.0 && scale < 1.0 + ARRIVE_ZOOM / 2.0);
        assert_eq!(alpha, 1.0);
        assert_eq!(arrival(Some(t0), t0 + ARRIVE), None);
    }

    #[test]
    fn locker_runs_only_when_set_and_unlocked() {
        assert_eq!(
            locker_to_run("swaylock -f", false, false),
            Some("swaylock -f")
        );
        assert_eq!(locker_to_run("swaylock -f", true, true), None);
        assert_eq!(locker_to_run("", false, false), None);
    }

    #[test]
    fn a_dead_locker_is_run_again() {
        assert_eq!(
            locker_to_run("swaylock -f", true, false),
            Some("swaylock -f")
        );
        assert_eq!(locker_to_run("", true, false), None);
    }

    #[test]
    fn locked_with_surface_draws_it() {
        assert_eq!(lock_view(true, true), LockView::Surface);
    }

    #[test]
    fn only_the_dead_owners_program_takes_a_lock_over() {
        let (bar, other) = (Path::new("/bin/sc-bar"), Path::new("/bin/other"));
        assert!(may_lock(false, false, None, Some(other)));
        assert!(!may_lock(true, true, Some(bar), Some(bar)));
        assert!(may_lock(true, false, Some(bar), Some(bar)));
        assert!(!may_lock(true, false, Some(bar), Some(other)));
        assert!(!may_lock(true, false, None, None));
        let upgraded = Path::new("/nix/store/new/bin/sc-bar");
        assert!(may_lock(true, false, Some(bar), Some(upgraded)));
    }

    #[test]
    fn locked_without_surface_draws_black() {
        assert_eq!(lock_view(true, false), LockView::Blank);
    }
}
