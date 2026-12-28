use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use webkit::prelude::*;

use crate::chrome;

/// springchick, like others, knows such a window by this title alone.
pub const TITLE: &str = "Picture-in-Picture";
/// The engine tells an app the address of a window a script opens, not its name.
const ADDRESS: &str = "about:blank#webxy-pip";
const WORLD: &str = "webxy";
const SCRIPT: &str = include_str!("pip.js");
/// `play` and its like stop at a shadow root, so a video in one goes unseen.
/// An app can ask a page's top frame only, so a frame tells that one.
const WATCH: &str = "(() => {
  const played = () => {
    globalThis.webxyPlayed = true;
    window.webkit.messageHandlers.webxy.postMessage('');
  };
  addEventListener('playing', (event) => {
    if (!(event.target instanceof HTMLVideoElement)) return;
    if (top === window) played();
    else top.postMessage('webxy-played', '*');
  }, true);
  if (top === window) addEventListener('message', (event) => {
    if (event.data !== 'webxy-played') return;
    event.stopImmediatePropagation();
    played();
  }, true);
})()";
const PLAYED: &str = "globalThis.webxyPlayed === true";
/// The engine takes a script an app runs for a click, and hands the click on
/// with a message. A page's own script gets no window by sending one.
const ASK: &str = "postMessage('webxy-pip', '*')";

/// `seen` is run each time a video starts in a page that this serves.
pub fn content(seen: impl Fn(&webkit::UserContentManager) + 'static) -> webkit::UserContentManager {
    let content = webkit::UserContentManager::new();
    let frames = webkit::UserContentInjectedFrames::AllFrames;
    let start = webkit::UserScriptInjectionTime::Start;
    content.add_script(&webkit::UserScript::new(SCRIPT, frames, start, &[], &[]));
    // Sites take a page that can see a message handler for one in an app.
    let watch = webkit::UserScript::for_world(WATCH, frames, start, WORLD, &[], &[]);
    content.add_script(&watch);
    content.connect_script_message_received(Some("webxy"), move |content, _| seen(content));
    content.register_script_message_handler("webxy", Some(WORLD));
    content
}

pub fn asked(address: &str) -> bool {
    address == ADDRESS
}

pub fn ask(view: &webkit::WebView) {
    run(view, ASK, |_| ());
}

pub fn has_played(view: &webkit::WebView, then: impl FnOnce(bool) + 'static) {
    run_in(view, Some(WORLD), PLAYED, then);
}

fn run(view: &webkit::WebView, script: &str, then: impl FnOnce(bool) + 'static) {
    run_in(view, None, script, then);
}

fn run_in(
    view: &webkit::WebView,
    world: Option<&str>,
    script: &str,
    then: impl FnOnce(bool) + 'static,
) {
    let nothing = None::<&gtk::gio::Cancellable>;
    view.evaluate_javascript(script, world, None, nothing, |said| {
        then(said.is_ok_and(|said| said.to_boolean()));
    });
}

fn video(does: &str) -> String {
    format!("(() => {{ const v = document.querySelector('video'); {does} }})()")
}

/// The engine tells a page nothing when an app closes its window, and the
/// video would be gone with it.
const CLOSE: &str = "dispatchEvent(new Event('webxy-pip-close'))";

/// The window a page's video moves to.
pub fn window(
    app: &gtk::Application,
    opener: &webkit::WebView,
    back: impl Fn() + 'static,
) -> (gtk::Window, webkit::WebView) {
    let view = webkit::WebView::builder().related_view(opener).build();
    view.set_background_color(&gdk::RGBA::BLACK);
    // The press is the window's: it drags the panel.
    view.set_can_target(false);
    view.set_focusable(false);

    let play = chrome::button(chrome::Icon::Pause, "Play or pause");
    let home = chrome::button(chrome::Icon::Float, "Back to the page");
    let close = chrome::button(chrome::Icon::Close, "Close");
    play.set_halign(gtk::Align::Center);
    let corner = gtk::Box::new(gtk::Orientation::Horizontal, chrome::GAP);
    corner.set_halign(gtk::Align::End);
    corner.set_valign(gtk::Align::Start);
    corner.append(&home);
    corner.append(&close);

    let over = gtk::Overlay::builder().child(&view).build();
    over.add_overlay(&play);
    over.add_overlay(&corner);
    let handle = gtk::WindowHandle::builder().child(&over).build();
    let window = gtk::Window::builder()
        .application(app)
        .title(TITLE)
        .decorated(false)
        .css_classes(["webxy", "webxy-pip"])
        .child(&handle)
        .build();

    let shown = Rc::new(Cell::new(true));
    let show = Rc::new(glib::clone!(
        #[weak]
        view,
        #[weak]
        play,
        #[weak]
        corner,
        #[strong]
        shown,
        move |on: bool| {
            shown.set(on);
            play.set_visible(on);
            corner.set_visible(on);
            if on {
                run(&view, &video("return !!v && v.paused;"), move |paused| {
                    chrome::set_icon(&play, playing(paused));
                });
            }
        }
    ));
    show(false);
    let motion = gtk::EventControllerMotion::new();
    let mouse = Rc::new(Cell::new(false));
    let hover = glib::clone!(
        #[strong]
        show,
        #[strong]
        mouse,
        move |motion: &gtk::EventControllerMotion, _: f64, _: f64| {
            if by_mouse(motion) && !mouse.replace(true) {
                show(true);
            }
        }
    );
    motion.connect_enter(hover.clone());
    motion.connect_motion(hover);
    motion.connect_leave(glib::clone!(
        #[strong]
        show,
        move |_| {
            if mouse.replace(false) {
                show(false);
            }
        }
    ));
    window.add_controller(motion);
    let tap = gtk::GestureClick::builder().touch_only(true).build();
    tap.connect_released(move |_, _, _, _| show(!shown.get()));
    over.add_controller(tap);

    play.connect_clicked(glib::clone!(
        #[weak]
        view,
        move |play| {
            let turn =
                video("if (!v) return true; v.paused ? v.play() : v.pause(); return v.paused;");
            let play = play.clone();
            run(&view, &turn, move |paused| {
                chrome::set_icon(&play, playing(paused))
            });
        }
    ));
    home.connect_clicked(glib::clone!(
        #[weak]
        window,
        move |_| {
            back();
            window.close();
        }
    ));
    close.connect_clicked(glib::clone!(
        #[weak]
        view,
        #[weak]
        window,
        move |_| run(&view, &video("v?.pause(); return true;"), move |_| window
            .close())
    ));

    // It has no address to show, so it goes nowhere.
    view.connect_decide_policy(|_, decision, _| {
        let to = decision
            .downcast_ref::<webkit::NavigationPolicyDecision>()
            .and_then(|decision| decision.navigation_action())
            .and_then(|mut action| action.request()?.uri());
        if to.is_some_and(|to| to != ADDRESS) {
            decision.ignore();
            return true;
        }
        false
    });
    view.connect_ready_to_show(glib::clone!(
        #[weak]
        window,
        move |view| {
            if let Some(asked) = view.window_properties() {
                let size = asked.geometry();
                window.set_default_size(size.width(), size.height());
            }
            window.present();
        }
    ));
    let asked = Cell::new(false);
    window.connect_close_request(glib::clone!(
        #[weak]
        view,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |window| {
            // A page that hangs does not answer: the second time it closes.
            if asked.replace(true) {
                return glib::Propagation::Proceed;
            }
            let window = window.downgrade();
            run(&view, CLOSE, move |_| {
                if let Some(window) = window.upgrade() {
                    window.destroy();
                }
            });
            glib::Propagation::Stop
        }
    ));
    view.connect_close(glib::clone!(
        #[weak]
        window,
        move |_| window.destroy()
    ));
    view.connect_web_process_terminated(glib::clone!(
        #[weak]
        window,
        move |_, _| window.destroy()
    ));
    (window, view)
}

/// A finger enters as it lands, at times with no device named, and is a tap
/// too. A mouse that leaves names none either.
fn by_mouse(motion: &gtk::EventControllerMotion) -> bool {
    let device = motion.current_event_device();
    device.is_some_and(|device| device.source() != gdk::InputSource::Touchscreen)
}

fn playing(paused: bool) -> chrome::Icon {
    if paused {
        chrome::Icon::Play
    } else {
        chrome::Icon::Pause
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_and_the_app_say_the_same_words() {
        assert!(asked(ADDRESS));
        assert!(!asked("about:blank"));
        assert!(SCRIPT.contains(&format!("window.open(\"{ADDRESS}\"")));
        assert!(SCRIPT.contains("event.data !== \"webxy-pip\""));
        assert!(ASK.contains("'webxy-pip'"));
        assert!(SCRIPT.contains("\"webxy-pip-close\""));
        assert!(CLOSE.contains("'webxy-pip-close'"));
        assert!(WATCH.contains("globalThis.webxyPlayed = true"));
        assert!(PLAYED.contains("globalThis.webxyPlayed"));
    }
}
