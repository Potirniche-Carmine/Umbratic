//! The icon in the system tray (StatusNotifierItem over D-Bus, which Waybar, KDE, Omarchy's bar and GNOME's extension
//! show). While it is there, closing the window only hides it and Umbratic goes on; its menu opens the window or quits.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::StandardItem;
use tao::event_loop::EventLoopProxy;

use crate::window::Asked;

/// How long a desktop's bar has to come up at login, or to come back, before a hidden window is shown instead.
const BAR: Duration = Duration::from_secs(20);
const ICON: &[u8] = include_bytes!("../../../packages/app/assets/icon.png");
const ICON_SIZE: i32 = 64;

struct Icon {
    window: EventLoopProxy<Asked>,
    shown: Arc<AtomicBool>,
    picture: Vec<ksni::Icon>,
}

impl ksni::Tray for Icon {
    fn id(&self) -> String {
        "umbratic".to_owned()
    }

    fn title(&self) -> String {
        "Umbratic".to_owned()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.picture.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.window.send_event(Asked::Focus);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let item = |label: &str, asks: fn() -> Asked| {
            StandardItem {
                label: label.to_owned(),
                activate: Box::new(move |icon: &mut Icon| {
                    let _ = icon.window.send_event(asks());
                }),
                ..Default::default()
            }
            .into()
        };
        vec![item("Open Umbratic", || Asked::Focus), ksni::MenuItem::Separator, item("Quit", || Asked::Quit)]
    }

    fn watcher_online(&self) {
        self.shown.store(true, Ordering::SeqCst);
    }

    /// The bar went away (it may be starting again): the icon comes back with it.
    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        self.shown.store(false, Ordering::SeqCst);
        look_later(self.window.clone());
        true
    }
}

/// Has the window look, once a bar had time to come up, whether it can still be reached.
fn look_later(window: EventLoopProxy<Asked>) {
    std::thread::spawn(move || {
        std::thread::sleep(BAR);
        let _ = window.send_event(Asked::LookForTray);
    });
}

pub struct Tray {
    shown: Arc<AtomicBool>,
    _icon: Option<Handle<Icon>>,
}

impl Tray {
    pub fn new(window: EventLoopProxy<Asked>) -> Tray {
        let shown = Arc::new(AtomicBool::new(true));
        let icon = Icon { window: window.clone(), shown: shown.clone(), picture: picture().into_iter().collect() };
        let icon = icon.assume_sni_available(true).spawn().map_err(|error| eprintln!("Umbratic: no tray icon: {error}.")).ok();
        if icon.is_none() {
            shown.store(false, Ordering::SeqCst);
            look_later(window);
        }
        Tray { shown, _icon: icon }
    }

    /// Whether a bar shows the icon now, so a hidden window can be opened again from it.
    pub fn shown(&self) -> bool {
        self.shown.load(Ordering::SeqCst)
    }
}

/// The app's icon as the tray takes one: ARGB, the most significant byte first.
fn picture() -> Option<ksni::Icon> {
    use gtk::gdk_pixbuf::{InterpType, Pixbuf};
    let whole = Pixbuf::from_read(ICON).ok()?.add_alpha(false, 0, 0, 0).ok()?;
    let small = whole.scale_simple(ICON_SIZE, ICON_SIZE, InterpType::Bilinear)?;
    let bytes = small.read_pixel_bytes();
    let row = small.rowstride() as usize;
    let mut data = Vec::with_capacity((ICON_SIZE * ICON_SIZE * 4) as usize);
    for y in 0..ICON_SIZE as usize {
        for pixel in bytes[y * row..][..ICON_SIZE as usize * 4].chunks_exact(4) {
            data.extend([pixel[3], pixel[0], pixel[1], pixel[2]]);
        }
    }
    Some(ksni::Icon { width: ICON_SIZE, height: ICON_SIZE, data })
}
