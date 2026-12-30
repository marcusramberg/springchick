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
//! name, so a restarted locker can let the user back in, and one that held
//! the lock a while is started again when it dies.
//!
//! The locker is `sc-lock`, or `[main] locker`: the `lock` action, logind and
//! `lock_on_blank` start one, and it leaves when it has unlocked.
//!
//! `locked` may only be sent after a frame drawn under the lock is presented,
//! so [`SessionLock::tick`] holds the confirmation one frame.

use std::path::{Path, PathBuf};
use std::process::Command;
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

/// The locker without a `[main] locker`.
const LOCKER: &str = "sc-lock";
/// A locker that has not locked this long after it was started is not going
/// to, and one that dies sooner after locking would only do it again.
const SETTLE: Duration = Duration::from_secs(2);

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

/// Whether a lock request starts a locker: not while one holds the lock, nor
/// while one started `starting` ago is still on its way to it. The lock of a
/// dead one is there to take over.
pub fn wants_locker(locked: bool, owner_alive: bool, starting: Option<Duration>) -> bool {
    !(locked && owner_alive) && starting.is_none_or(|since| since >= SETTLE)
}

/// Whether the locker is started again: when it died having held the lock
/// for `held`. One that dies at once would be started for ever.
pub fn revives(locked: bool, owner_alive: bool, held: Duration) -> bool {
    locked && !owner_alive && held >= SETTLE
}

/// What to draw: black while locked without a surface.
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
    /// When a locker was started, until one has the lock.
    started: Option<Instant>,
    /// When the owner took the lock, until its death has been looked at.
    engaged: Option<Instant>,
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
            started: None,
            engaged: None,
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
        self.started = None;
        self.engaged = Some(Instant::now());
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
        self.engaged = None;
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
    /// The `lock` action, logind's lock requests and `lock_on_blank`: starts
    /// the locker, unless one has the lock or is about to.
    pub fn run_locker(&mut self) {
        let now = Instant::now();
        let lock = &mut self.session_lock;
        let starting = lock.started.map(|at| now.saturating_duration_since(at));
        if !wants_locker(lock.locked, lock.owner_alive(), starting) {
            return;
        }
        lock.started = Some(now);
        let spawned = if self.locker.is_empty() {
            Command::new(crate::launcher::beside(LOCKER)).spawn()
        } else {
            Command::new("sh").arg("-c").arg(&self.locker).spawn()
        };
        match spawned {
            Ok(child) => {
                info!(locker = self.locker, "locking the session");
                self.keys.children.push(child);
            }
            Err(e) => warn!(%e, locker = self.locker, "could not start the locker"),
        }
    }

    /// Starts the locker again when it died with the lock, which nothing else
    /// would: the screen stays black for as long as nothing takes the lock over.
    pub fn revive_locker(&mut self) {
        let lock = &mut self.session_lock;
        let (locked, alive) = (lock.locked, lock.owner_alive());
        if !locked || alive {
            return;
        }
        // Taken: each death is looked at once.
        let Some(engaged) = lock.engaged.take() else {
            return;
        };
        if revives(locked, alive, engaged.elapsed()) {
            warn!("the locker died with the session locked; starting it again");
            self.run_locker();
        }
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
        crate::sleep::hint_locked(true);
        self.close_omnibar();
        // A half-finished gesture must not resume after unlock.
        self.cancel_gestures();
        self.needs_render = true;
    }

    fn unlock(&mut self) {
        info!("session unlocked");
        self.session_lock.release();
        crate::sleep::hint_locked(false);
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
        self.configure_lock_surface();
        self.needs_render = true;
    }
}

impl State {
    /// The lock surface's logical size: the view's, which turns with it.
    pub(crate) fn lock_size(&self) -> (i32, i32) {
        let (w, h) = self.output_size();
        (
            (w as f64 / self.dpi).round() as i32,
            (h as f64 / self.dpi).round() as i32,
        )
    }

    pub(crate) fn configure_lock_surface(&mut self) {
        let (w, h) = self.lock_size();
        let Some(surface) = self.session_lock.surface.as_ref().filter(|s| s.alive()) else {
            return;
        };
        surface.with_pending_state(|state| {
            state.size = Some((w as u32, h as u32).into());
        });
        surface.send_configure();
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
    fn a_locker_starts_unless_one_has_the_lock_or_is_on_its_way() {
        assert!(wants_locker(false, false, None));
        assert!(!wants_locker(true, true, None));
        // A dead locker's lock is taken over.
        assert!(wants_locker(true, false, None));
        // Asked twice, as by the blanking and by logind after it.
        assert!(!wants_locker(false, false, Some(Duration::from_millis(50))));
        assert!(!wants_locker(true, false, Some(Duration::from_millis(50))));
        assert!(wants_locker(false, false, Some(SETTLE)));
    }

    #[test]
    fn a_locker_that_died_is_started_again_unless_it_died_at_once() {
        assert!(revives(true, false, SETTLE));
        assert!(!revives(true, false, Duration::from_millis(300)));
        assert!(!revives(true, true, SETTLE));
        assert!(!revives(false, false, SETTLE));
    }

    #[test]
    fn locked_with_surface_draws_it() {
        assert_eq!(lock_view(true, true), LockView::Surface);
    }

    #[test]
    fn only_the_dead_owners_program_takes_a_lock_over() {
        let (lock, other) = (Path::new("/bin/sc-lock"), Path::new("/bin/other"));
        assert!(may_lock(false, false, None, Some(other)));
        assert!(!may_lock(true, true, Some(lock), Some(lock)));
        assert!(may_lock(true, false, Some(lock), Some(lock)));
        assert!(!may_lock(true, false, Some(lock), Some(other)));
        assert!(!may_lock(true, false, None, None));
        let upgraded = Path::new("/nix/store/new/bin/sc-lock");
        assert!(may_lock(true, false, Some(lock), Some(upgraded)));
    }

    #[test]
    fn locked_without_surface_draws_black() {
        assert_eq!(lock_view(true, false), LockView::Blank);
    }
}
