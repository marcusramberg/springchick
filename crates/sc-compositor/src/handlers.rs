//! smithay protocol handlers and dispatch glue.

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::desktop::{PopupKind, PopupManager};
use smithay::input::dnd::{DnDGrab, DndGrabHandler, DndTarget, GrabType, Source};
use smithay::input::pointer::{Focus, PointerHandle};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::{ResizeEdge, XdgToplevel};
use smithay::reexports::wayland_server::protocol::wl_buffer;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::{IsAlive, Logical, Point, Rectangle, Serial};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    with_states, CompositorClientState, CompositorHandler, CompositorState,
};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::fractional_scale::{with_fractional_scale, FractionalScaleHandler};
use smithay::wayland::image_capture_source::{
    ImageCaptureSource, ImageCaptureSourceHandler, OutputCaptureSourceHandler,
    OutputCaptureSourceState,
};
use smithay::wayland::image_copy_capture::{
    BufferConstraints, Frame as CaptureFrame, ImageCopyCaptureHandler, ImageCopyCaptureState,
    Session as CaptureSession, SessionRef as CaptureSessionRef,
};
use smithay::wayland::input_method::{InputMethodHandler, PopupSurface as ImePopupSurface};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::data_device::{
    set_data_device_focus, DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler,
};
use smithay::wayland::selection::primary_selection::{
    set_primary_focus, PrimarySelectionHandler, PrimarySelectionState,
};
use smithay::wayland::selection::wlr_data_control::{
    DataControlHandler as WlrDataControlHandler, DataControlState as WlrDataControlState,
};
use smithay::wayland::selection::ext_data_control::{DataControlHandler, DataControlState};
use smithay::wayland::selection::{SelectionHandler, SelectionTarget};
use smithay::wayland::shell::xdg::dialog::{ToplevelDialogHint, XdgDialogHandler};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::xdg_toplevel_tag::XdgToplevelTagHandler;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::wayland::pointer_constraints::{ConstraintRemove, PointerConstraintsHandler};

use tracing::{debug, info, warn};

use crate::opening::{heard, Opening};
use crate::provenance::Origin;
use crate::state::{ClientState, State};

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.join_on_first_buffer(surface);

        // Frame callbacks are only sent during a render, so an idle screen must be
        // woken or the client stalls.
        if self.commit_affects_frame(surface) {
            self.needs_render = true;
        }

        self.popups.commit(surface);

        if self.layers.handle_commit(surface) {
            self.recompute_layers();
        }

        self.log_toplevel_size(surface);
        self.pip_commit(surface);

        // A new wp_content_type tag drives the auto-landscape hint.
        if self.app_focus_surface().as_ref() == Some(surface) {
            self.refresh_landscape_hint();
            // The first commit at the turned size ends the rotation fade.
            self.note_rotation_commit(surface);
        }
    }
}

impl XdgToplevelTagHandler for State {
    fn set_tag(&mut self, toplevel: XdgToplevel, _: String) {
        let Some(surface) = self.xdg_shell_state.get_toplevel(&toplevel) else {
            return;
        };
        if self.is_from_term(surface.wl_surface())
            && self.toplevel_id(surface.wl_surface()).is_none()
        {
            // From a list sent before the block stopped being waited for.
            if self.is_stray_of_term(surface.wl_surface()) {
                info!("termxy opened a window for a block no longer waited for");
                surface.send_close();
                return;
            }
            self.register_toplevel(surface.clone());
            self.configure_maximized(&surface);
        }
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // Its tag, which says what it is, comes next.
        if self.is_from_term(surface.wl_surface()) {
            return;
        }
        if self.park_page_window(&surface) {
            return;
        }
        // Registered first, so the configure knows the window's column.
        self.register_toplevel(surface.clone());
        self.configure_maximized(&surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        // The real app_id arrives after map; retag and record frecency now.
        self.resolve_app_id(&surface);
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        // There is no protocol for picture-in-picture; the title says.
        self.release_pip(&surface);
        self.sync_pip(&surface);
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, serial: Serial) {
        // Only a picture-in-picture panel moves.
        self.pip_grab_request(&surface, serial, None);
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        edges: ResizeEdge,
    ) {
        let has = |sides: &[ResizeEdge]| sides.contains(&edges);
        let edges = sc_layout::pip::Edges {
            left: has(&[
                ResizeEdge::Left,
                ResizeEdge::TopLeft,
                ResizeEdge::BottomLeft,
            ]),
            right: has(&[
                ResizeEdge::Right,
                ResizeEdge::TopRight,
                ResizeEdge::BottomRight,
            ]),
            top: has(&[ResizeEdge::Top, ResizeEdge::TopLeft, ResizeEdge::TopRight]),
            bottom: has(&[
                ResizeEdge::Bottom,
                ResizeEdge::BottomLeft,
                ResizeEdge::BottomRight,
            ]),
        };
        if edges != sc_layout::pip::Edges::default() {
            self.pip_grab_request(&surface, serial, Some(edges));
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.unregister_toplevel(surface.wl_surface());
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        self.dialog_changed(&surface);
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        _output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        // Covers the whole output, which is the only way to hide the OSK's
        // exclusive zone. The size is the rotated one, but `self.rotation` waits
        // for a landscape buffer; see [`crate::rotation`].
        // A web block's window stays in its column under its band, whatever
        // its page asks for. And the rest of a password that is being typed
        // would go to a window that covers the drawer.
        if self.is_web_window(surface.wl_surface()) || self.drawer.asks_typing(false) {
            self.configure_maximized(&surface);
            return;
        }
        self.configure_fullscreen(&surface);
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        // `refresh_rotation` turns back once the portrait size is committed.
        self.configure_maximized(&surface);
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        // wvkbd ignores all input until its popup is configured. Unconstrain
        // against the on-screen area so low menus flip instead of being clamped
        // over the app's chrome.
        let target = self.popup_target(&PopupKind::Xdg(surface.clone()));
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_unconstrained_geometry(target);
        });
        if let Err(e) = surface.send_configure() {
            warn!(?e, "failed to configure popup");
        }
        if let Err(e) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            warn!(?e, "failed to track popup");
        }
        self.needs_render = true;
    }

    fn grab(&mut self, surface: PopupSurface, _seat: WlSeat, _serial: Serial) {
        self.popup_grabs.insert(surface.wl_surface().clone());
        // Don't cancel the press that opened the grab: its `up` belongs to the
        // surface that got its `down`, and cancelling made Firefox menus flicker
        // shut. Dismissal waits for the next outside press (`popup_press`).
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let target = self.popup_target(&PopupKind::Xdg(surface.clone()));
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_unconstrained_geometry(target);
        });
        surface.send_repositioned(token);
        if let Err(e) = surface.send_configure() {
            warn!(?e, "failed to configure repositioned popup");
        }
        self.needs_render = true;
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.popup_grabs.remove(surface.wl_surface());
        self.needs_render = true;
    }
}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    /// Without this no client gets a `wl_data_offer` and copy/paste does nothing.
    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = self.dh.clone();
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(&dh, seat, client.clone());
        set_primary_focus(&dh, seat, client);
    }
    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        _image: smithay::input::pointer::CursorImageStatus,
    ) {
    }
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        _dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        // Formats come from the renderer's importable set; import happens lazily.
        let _ = notifier.successful::<State>();
    }
}

impl SelectionHandler for State {
    /// A screenshot, or a copy the ledger put back: each type's bytes.
    type SelectionUserData = crate::kept::Clip;

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<smithay::wayland::selection::SelectionSource>,
        _seat: Seat<Self>,
    ) {
        if ty != SelectionTarget::Clipboard {
            return;
        }
        // Smithay doesn't say whose a source is. An app copies with the focus;
        // only a program that uses data-control can do so without.
        let owner = self.seat.get_keyboard().unwrap().current_focus();
        self.clipboard_unit = source
            .as_ref()
            .and(owner)
            .and_then(|surface| self.client_unit(&surface));
        if let Some(source) = source {
            self.clipboard_offered(source.mime_types());
        }
    }

    fn send_selection(
        &mut self,
        _ty: SelectionTarget,
        mime_type: String,
        fd: std::os::fd::OwnedFd,
        _seat: Seat<Self>,
        data: &Self::SelectionUserData,
    ) {
        crate::screenshot::serve(fd, data.clone(), mime_type);
    }
}

impl DataDeviceHandler for State {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

impl DataControlHandler for State {
    fn data_control_state(&mut self) -> &mut DataControlState {
        &mut self.data_control_state
    }
}

impl WlrDataControlHandler for State {
    fn data_control_state(&mut self) -> &mut WlrDataControlState {
        &mut self.wlr_data_control_state
    }
}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary_selection_state
    }
}

impl WaylandDndGrabHandler for State {
    // shortcut: the drag's icon is not drawn, and a finger drags nothing.
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        _icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        by: GrabType,
    ) {
        let pointer = seat.get_pointer().filter(|_| by == GrabType::Pointer);
        let press = pointer.and_then(|p| Some((p.grab_start_data()?, p)));
        let Some((press, pointer)) = press.filter(|_| !self.session_lock.is_locked()) else {
            source.cancel();
            return;
        };
        self.dragging = true;
        let drag = DnDGrab::new_pointer(&self.dh, press, source, seat);
        pointer.set_grab(self, drag, serial, Focus::Keep);
        // The pointer may be where it is let go already, and smithay offers it
        // to a window on motion only. GTK 3 takes it at the second one.
        crate::touch::pointer_again(self);
        crate::touch::pointer_again(self);
    }
}

impl DndGrabHandler for State {
    fn dropped(
        &mut self,
        _: Option<DndTarget<'_, Self>>,
        _: bool,
        _: Seat<Self>,
        _: Point<f64, Logical>,
    ) {
        self.dragging = false;
    }

    fn cancelled(&mut self, _: Seat<Self>, _: Point<f64, Logical>) {
        self.dragging = false;
    }
}

impl OutputHandler for State {}

impl FractionalScaleHandler for State {
    /// Single output, so one send at creation suffices.
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let scale = self.dpi;
        with_states(&surface, |states| {
            with_fractional_scale(states, |fractional| {
                fractional.set_preferred_scale(scale);
            });
        });
    }
}

impl XdgDecorationHandler for State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        // The decoration VM test greps this line.
        debug!(target: "springchick::debug", "xdg-decoration negotiated");
        self.apply_decoration(&toplevel, None);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecorationMode) {
        self.apply_decoration(&toplevel, Some(mode));
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.apply_decoration(&toplevel, None);
    }
}

impl XdgDialogHandler for State {
    fn dialog_hint_changed(&mut self, toplevel: ToplevelSurface, _hint: ToplevelDialogHint) {
        self.dialog_changed(&toplevel);
    }
}

/// How long a press on a panel lets its app ask to raise a window.
const PIP_PRESS_GRANTS: std::time::Duration = std::time::Duration::from_secs(2);

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    /// Not judged by the token's serial: GTK sends none for a touch already
    /// lifted. A picture-in-picture panel never has the focus, so a press on
    /// it (its "back to tab") counts instead.
    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        let focused = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|s| s.client())
            .map(|c| c.id());
        let pip_pressed = self
            .pip_pressed
            .as_ref()
            .filter(|(_, at)| at.elapsed() < PIP_PRESS_GRANTS)
            .map(|(c, _)| c.clone());
        let in_use = data.client_id.is_some()
            && (focused == data.client_id || pip_pressed == data.client_id);
        let made_in = data.surface.as_ref().and_then(|s| self.toplevel_id(s));
        if let Some(id) = made_in {
            // A serial says the person pressed there for it, not a program.
            let opening = self.opening_by(Origin::Window(id), data.serial.is_some());
            data.user_data.insert_if_missing_threadsafe(|| opening);
        }
        let ok = heard(made_in.filter(|id| !self.pip(*id)), in_use);
        if !ok {
            debug!(target: "springchick::debug", "activation token refused: not the focused app");
        }
        ok
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        _: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        if self.page_token_came(&surface, token.as_str()) {
            return;
        }
        // The surface may not be registered yet, which is when the token
        // says where it opens.
        let Some(id) = self.toplevel_id(&surface) else {
            let token = token.as_str().to_string();
            self.pending_activation.insert(surface, token);
            return;
        };
        let opening = self.spend(token.as_str());
        let mut launches = self.launching.iter();
        if let Some(i) = launches.position(|l| l.token == token.as_str()) {
            self.end_launch(i);
        }
        if let Some(Opening::Asked(asked)) = opening {
            let (_, forward) = self.judged(&asked);
            if self.reopen(id, asked) || !forward {
                return;
            }
        }
        // A picture-in-picture panel is already over everything.
        if !self.is_pip(&surface) {
            self.raise_toplevel_activated(id);
        }
    }
}

impl ImageCaptureSourceHandler for State {}

impl OutputCaptureSourceHandler for State {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.output_capture_source
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        source.user_data().insert_if_missing(|| output.downgrade());
    }
}

impl ImageCopyCaptureHandler for State {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.image_copy_capture
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        let output = source
            .user_data()
            .get::<smithay::output::WeakOutput>()?
            .upgrade()?;
        let mode = output.current_mode()?;
        // The output's transform is the view rotation, and capture hands out
        // view-space pixels, so the constraint has to be the turned size.
        let size = output
            .current_transform()
            .transform_size(mode.size)
            .to_logical(1)
            .to_buffer(1, smithay::utils::Transform::Normal);
        // dmabuf when the DRM backend supplied formats, shm always.
        let dma = self.capture_formats.as_ref().map(|(node, formats)| {
            smithay::wayland::image_copy_capture::DmabufConstraints {
                node: *node,
                formats: formats.clone(),
            }
        });
        Some(BufferConstraints {
            size,
            shm: vec![
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Xrgb8888,
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Argb8888,
            ],
            dma,
        })
    }

    fn new_session(&mut self, session: CaptureSession) {
        self.capture_sessions.retain(|s| s.alive());
        self.capture_sessions.push(session);
    }

    fn frame(&mut self, _session: &CaptureSessionRef, frame: CaptureFrame) {
        // The render loop owns the renderer and does `success`/`fail`.
        self.pending_captures.push(frame);
        self.needs_render = true;
    }
}

impl smithay::wayland::virtual_keyboard::VirtualKeyboardHandler for State {
    fn process_virtual_keyboard_event(
        &mut self,
        event: smithay::backend::input::InputEvent<
            smithay::wayland::virtual_keyboard::VirtualKeyboardBackend,
        >,
    ) {
        crate::keybinds::on_virtual_keyboard_event(self, event);
    }
}

impl smithay::wayland::text_input::TextInputActivation for State {}

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: ImePopupSurface) {
        // Parented to the focused app surface, so `app_popups()` finds it.
        if let Err(e) = self.popups.track_popup(PopupKind::from(surface)) {
            warn!(?e, "failed to track input-method popup");
        }
        self.needs_render = true;
    }

    fn dismiss_popup(&mut self, surface: ImePopupSurface) {
        if let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) {
            let _ = PopupManager::dismiss_popup(&parent, &PopupKind::from(surface));
        }
        self.needs_render = true;
    }

    fn popup_repositioned(&mut self, _surface: ImePopupSurface) {}

    fn parent_geometry(&self, _parent: &WlSurface) -> Rectangle<i32, smithay::utils::Logical> {
        // Logical coords, so the IME can place its popup over the field.
        let u = self.layers.usable(self.dpi);
        Rectangle::from_size(
            (
                (u.w as f64 / self.dpi).round() as i32,
                (u.h as f64 / self.dpi).round() as i32,
            )
                .into(),
        )
    }
}

impl smithay::wayland::shell::wlr_layer::WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut smithay::wayland::shell::wlr_layer::WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: smithay::wayland::shell::wlr_layer::LayerSurface,
        _output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
        layer: smithay::wayland::shell::wlr_layer::Layer,
        namespace: String,
    ) {
        info!(%namespace, ?layer, "new layer surface");
        // Holds the last buffer before a null commit resets it, so the OSK
        // dismissal can animate.
        smithay::wayland::compositor::add_pre_commit_hook::<State, _>(
            surface.wl_surface(),
            |state, _dh, surface| {
                state.layers.note_hide(surface, state.dpi);
            },
        );
        self.layers.new_surface(surface, namespace);
    }

    fn layer_destroyed(&mut self, surface: smithay::wayland::shell::wlr_layer::LayerSurface) {
        if self.layers.destroyed(&surface, self.dpi) {
            self.recompute_layers();
        }
        // A destroy is not a commit; the OSK slide-out needs a frame.
        self.needs_render = true;
    }
}

impl PointerConstraintsHandler for State {
    fn new_constraint(&mut self, _surface: &WlSurface, _pointer: &PointerHandle<Self>) {
        crate::touch::lock_pointer(self);
    }

    fn remove_constraint(
        &mut self,
        _surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        remove: ConstraintRemove,
    ) {
        let was_active = match remove {
            ConstraintRemove::PointerLeave(_) => true,
            ConstraintRemove::Destroyed(constraint) => constraint.is_active(),
        };
        if was_active {
            info!("pointer unlocked");
            self.needs_render = true;
        }
    }
}

// Hand-rolled `Dispatch for State` modules (gamma_control, wlr_screencopy,
// idle_notify) use disjoint interfaces and don't overlap this.
smithay::delegate_dispatch2!(State);
