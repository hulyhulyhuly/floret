//! System tray (Windows notification area, macOS menu bar, Linux SNI).
//!
//! On Linux the workspace enables tray-icon's `ksni` backend: it speaks the
//! StatusNotifierItem D-Bus protocol on its own worker thread, whereas the
//! default libappindicator backend needs a running GTK main loop, which GPUI
//! does not provide.
//!
//! Interactions arrive on tray-icon's process-global channels. GPUI owns the
//! event loop, so the app drains them with [`poll_menu_commands`] and
//! [`poll_tray_clicks`] from a short repeating timer on the main thread; both
//! return immediately and never block it.
//!
//! Creating an icon does not mean anyone shows it: stock GNOME has no
//! StatusNotifierItem host, and the ksni backend succeeds anyway (it registers
//! once a host appears). Ask [`host_available`] before relying on the tray.

use std::f32::consts::{FRAC_PI_2, TAU};

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::{PlatformError, Result};

/// Commands exposed through the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayCommand {
    /// Show and focus the main (note list) window.
    OpenMain,
    NewNote,
    ShowAll,
    HideAll,
    Settings,
    Quit,
}

impl TrayCommand {
    pub const ALL: [Self; 6] = [
        Self::OpenMain,
        Self::NewNote,
        Self::ShowAll,
        Self::HideAll,
        Self::Settings,
        Self::Quit,
    ];

    /// Stable menu id; namespaced so it cannot collide with other menus that
    /// share muda's process-global event channel.
    pub const fn menu_id(self) -> &'static str {
        match self {
            Self::OpenMain => "floret.tray.open_main",
            Self::NewNote => "floret.tray.new_note",
            Self::ShowAll => "floret.tray.show_all",
            Self::HideAll => "floret.tray.hide_all",
            Self::Settings => "floret.tray.settings",
            Self::Quit => "floret.tray.quit",
        }
    }

    pub fn from_menu_id(id: &MenuId) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|command| id == command.menu_id())
    }

    /// Maps a raw muda event to a tray command, ignoring foreign menus.
    pub fn from_menu_event(event: &MenuEvent) -> Option<Self> {
        Self::from_menu_id(event.id())
    }
}

/// Drains pending tray menu selections without blocking.
///
/// The channel is shared by every muda menu in the process, so events of
/// other menus are consumed and dropped here; Floret's only muda menu is the
/// tray's. Receives nothing if `MenuEvent::set_event_handler` installed a
/// handler.
pub fn poll_menu_commands() -> Vec<TrayCommand> {
    MenuEvent::receiver()
        .try_iter()
        .filter_map(|event| TrayCommand::from_menu_event(&event))
        .collect()
}

/// Drains pending tray icon events without blocking and reports whether any
/// of them asked to activate the app (left click or double click).
///
/// Hover and right-click events are discarded: right click opens the menu.
pub fn poll_tray_clicks() -> bool {
    // Drain everything (no short-circuit) so stale clicks cannot fire later.
    TrayIconEvent::receiver()
        .try_iter()
        .fold(false, |activated, event| activated | is_activation(&event))
}

/// Left button release, or a left double click (Windows only). Press events
/// are ignored so one click activates once.
fn is_activation(event: &TrayIconEvent) -> bool {
    matches!(
        event,
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } | TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        }
    )
}

/// One row of the tray menu. Labels come from the app so they can be localized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayMenuEntry {
    Command { command: TrayCommand, label: String },
    Separator,
}

/// Straight RGBA8 pixels for the tray icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
}

impl IconImage {
    /// Decodes PNG/JPEG/WebP bytes (e.g. from `include_bytes!`).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let image = image::load_from_memory(bytes)?.into_rgba8();
        let (width, height) = image.dimensions();
        Ok(Self {
            rgba: image.into_raw(),
            width,
            height,
        })
    }

    /// Wraps straight (non-premultiplied) RGBA8 pixels, row-major.
    pub fn from_rgba(rgba: Vec<u8>, width: u32, height: u32) -> Result<Self> {
        let expected = u64::from(width) * u64::from(height) * 4;
        if width == 0 || height == 0 || rgba.len() as u64 != expected {
            return Err(PlatformError::InvalidArgument {
                what: "icon pixel buffer",
                value: format!("{} bytes for {width}x{height}", rgba.len()),
                reason: "must hold exactly width * height RGBA8 pixels",
            });
        }
        Ok(Self {
            rgba,
            width,
            height,
        })
    }

    pub const fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Straight RGBA8 pixels, row-major.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    fn to_icon(&self) -> Result<Icon> {
        Ok(Icon::from_rgba(self.rgba.clone(), self.width, self.height)?)
    }
}

/// Floret's built-in tray icon: a five-petal golden-amber blossom with a soft
/// honey center, rendered procedurally so the crate ships no binary assets.
///
/// 32×32 is native on 2× displays and stays crisp when the shell downsamples
/// it to 16–24 px slots; 4×4 supersampling anti-aliases the edges.
pub fn default_floret_icon() -> IconImage {
    const SIZE: u32 = 32;
    const SAMPLES: u32 = 4;
    const SAMPLE_COUNT: f32 = (SAMPLES * SAMPLES) as f32;
    let half = SIZE as f32 / 2.0;

    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut color_sum = [0.0_f32; 3];
            let mut covered = 0.0_f32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32 - half;
                    let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32 - half;
                    if let Some(color) = blossom_color(px, py) {
                        for (sum, channel) in color_sum.iter_mut().zip(color) {
                            *sum += channel;
                        }
                        covered += 1.0;
                    }
                }
            }
            if covered == 0.0 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                // Average only the covered samples: the result is straight
                // (non-premultiplied) color, as tray icons expect.
                let [r, g, b] = color_sum.map(|sum| unit_to_byte(sum / covered));
                rgba.extend_from_slice(&[r, g, b, unit_to_byte(covered / SAMPLE_COUNT)]);
            }
        }
    }
    IconImage {
        rgba,
        width: SIZE,
        height: SIZE,
    }
}

type Rgb = [f32; 3];

const fn rgb(hex: u32) -> Rgb {
    [
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
    ]
}

const GOLD_TIP: Rgb = rgb(0xFFC83D);
const AMBER_HEART: Rgb = rgb(0xF0961C);
const AMBER_RIM: Rgb = rgb(0xC46A0A);
const HONEY_CORE: Rgb = rgb(0xFFF3C4);
const HONEY_EDGE: Rgb = rgb(0xB8661C);

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

fn unit_to_byte(value: f32) -> u8 {
    // Clamped to 0..=255 first, so the cast cannot truncate.
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Color at `(x, y)` (pixels from the icon center, y down), or `None` if the
/// point lies outside the blossom.
fn blossom_color(x: f32, y: f32) -> Option<Rgb> {
    const PETALS: usize = 5;
    const CENTER_RADIUS: f32 = 4.6;
    /// Distance from the flower center to each petal's center.
    const PETAL_OFFSET: f32 = 8.0;
    /// Petal semi-axes along and across its direction; tips reach 15.4 px.
    const PETAL_LENGTH: f32 = 7.4;
    const PETAL_WIDTH: f32 = 5.0;
    /// Normalized ellipse distance where the darker rim starts.
    const RIM_START: f32 = 0.7;

    let radius = x.hypot(y);
    if radius <= CENTER_RADIUS {
        let t = radius / CENTER_RADIUS;
        return Some(mix(HONEY_CORE, HONEY_EDGE, t * t));
    }

    // Normalized distance (<= 1 inside) to the two closest petals: the
    // nearest sets the shading, a second one marks an overlap.
    let mut nearest = f32::INFINITY;
    let mut second = f32::INFINITY;
    for petal in 0..PETALS {
        // First petal points straight up; the rest follow clockwise.
        let angle = -FRAC_PI_2 + petal as f32 * TAU / PETALS as f32;
        let (sin, cos) = angle.sin_cos();
        let along = x * cos + y * sin - PETAL_OFFSET;
        let across = -x * sin + y * cos;
        let distance = (along / PETAL_LENGTH).powi(2) + (across / PETAL_WIDTH).powi(2);
        if distance < nearest {
            second = nearest;
            nearest = distance;
        } else if distance < second {
            second = distance;
        }
    }
    if nearest > 1.0 {
        return None;
    }

    // Deep amber near the heart brightening to gold at the tips.
    let reach = PETAL_OFFSET + PETAL_LENGTH - CENTER_RADIUS;
    let mut color = mix(AMBER_HEART, GOLD_TIP, (radius - CENTER_RADIUS) / reach);
    // A darker rim keeps the silhouette readable on light taskbars and at 16 px.
    color = mix(color, AMBER_RIM, (nearest - RIM_START) / (1.0 - RIM_START));
    if second <= 1.0 {
        // Overlapping petals: a slight shade separates them.
        color = color.map(|channel| channel * 0.9);
    }
    Some(color)
}

/// Whether something on this desktop shows tray icons right now, so that a
/// [`TrayHandle`] is a way back into the app.
///
/// Always true on Windows and macOS. On Linux it asks the session bus for a
/// StatusNotifierItem host, which may start after Floret or go away, so call
/// it when the answer is needed. The answer is cached for a second, the call
/// gives up after 200 ms, and no answer counts as no host: a window too many
/// is better than an unreachable process.
pub fn host_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        sni_host::available()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// Whether the surface tray icons sit on is dark, which decides the icon
/// variant. It belongs to the shell, not to Floret's theme.
///
/// `system_is_dark` is the OS app appearance, the answer wherever the shell
/// has no setting of its own.
///
/// - Windows: the taskbar follows `SystemUsesLightTheme`, which the "Custom"
///   color mode sets independently of the app appearance.
/// - macOS: the menu bar follows the system appearance.
/// - Linux: GNOME's top bar is dark in both appearances; other desktops
///   follow the system appearance.
pub fn surface_is_dark(system_is_dark: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_surface::is_dark(windows_surface::PERSONALIZE_KEY, system_is_dark)
    }
    #[cfg(target_os = "macos")]
    {
        system_is_dark
    }
    #[cfg(target_os = "linux")]
    {
        linux_surface_is_dark(
            std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
            system_is_dark,
        )
    }
}

/// `desktop` is `$XDG_CURRENT_DESKTOP`, a colon-separated list such as
/// `ubuntu:GNOME`.
#[cfg(any(target_os = "linux", test))]
fn linux_surface_is_dark(desktop: Option<&str>, system_is_dark: bool) -> bool {
    let gnome = desktop.is_some_and(|names| {
        names
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("GNOME"))
    });
    gnome || system_is_dark
}

#[cfg(target_os = "windows")]
mod windows_surface {
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

    use crate::win32::to_wide;

    pub(super) const PERSONALIZE_KEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    pub(super) const VALUE_NAME: &str = "SystemUsesLightTheme";

    /// `key` is `HKCU`-relative; tests pass a scratch key.
    pub(super) fn is_dark(key: &str, system_is_dark: bool) -> bool {
        let key = to_wide(key);
        let name = to_wide(VALUE_NAME);
        let mut value = 0u32;
        let mut size = 4u32;
        // SAFETY: both strings are NUL-terminated, and `value` provides the
        // `size` bytes a REG_DWORD needs; other types are refused by the flag.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                ptr::null_mut(),
                (&raw mut value).cast(),
                &mut size,
            )
        };
        if status == ERROR_SUCCESS {
            value == 0
        } else {
            system_is_dark
        }
    }
}

#[cfg(target_os = "linux")]
mod sni_host {
    use std::sync::{Mutex, PoisonError, mpsc};
    use std::time::{Duration, Instant};

    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    const WATCHER_PATH: &str = "/StatusNotifierWatcher";

    /// Longest the caller (often the UI thread) waits; a healthy bus answers
    /// in a few milliseconds.
    const QUERY_TIMEOUT: Duration = Duration::from_millis(200);
    /// Views ask on every frame; the bus need not be asked that often.
    const CACHE_TTL: Duration = Duration::from_secs(1);

    pub(super) fn available() -> bool {
        static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
        // Held across the query, so concurrent callers share one.
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((asked, answer)) = *cache
            && asked.elapsed() < CACHE_TTL
        {
            return answer;
        }
        let answer = query_within(None, QUERY_TIMEOUT);
        *cache = Some((Instant::now(), answer));
        answer
    }

    /// Queries the bus at `address` (the session bus when `None`) on a helper
    /// thread, so that even a bus that never completes the handshake cannot
    /// hold the caller longer than `timeout`.
    fn query_within(address: Option<String>, timeout: Duration) -> bool {
        let (sender, receiver) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new()
            .name("floret-tray-host".to_owned())
            .spawn(move || {
                // The receiver is gone if this took too long.
                let _ = sender.send(zbus::block_on(query(address, timeout)));
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not look for a tray host");
            return false;
        }
        match receiver.recv_timeout(timeout) {
            Ok(Ok(registered)) => registered,
            Ok(Err(error)) => {
                tracing::debug!(%error, "no tray host");
                false
            }
            Err(_) => {
                tracing::warn!("the session bus did not answer in time; assuming no tray");
                false
            }
        }
    }

    async fn query(address: Option<String>, timeout: Duration) -> zbus::Result<bool> {
        let builder = match address {
            Some(address) => zbus::connection::Builder::address(address.as_str())?,
            None => zbus::connection::Builder::session()?,
        };
        let connection = builder.method_timeout(timeout).build().await?;
        // Asked first: a property read on an unowned name could activate a
        // service instead of just saying that nothing is there.
        let owned: bool = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &(WATCHER,),
            )
            .await?
            .body()
            .deserialize()?;
        if !owned {
            return Ok(false);
        }
        let value: zbus::zvariant::OwnedValue = connection
            .call_method(
                Some(WATCHER),
                WATCHER_PATH,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(WATCHER, "IsStatusNotifierHostRegistered"),
            )
            .await?
            .body()
            .deserialize()?;
        Ok(bool::try_from(value)?)
    }

    #[cfg(test)]
    mod tests {
        use std::io::{BufRead as _, BufReader};
        use std::process::{Child, Command, Stdio};

        use super::*;

        const PATIENCE: Duration = Duration::from_secs(5);

        /// A private bus, so the user's session is never touched.
        struct PrivateBus {
            daemon: Child,
            address: String,
        }

        impl PrivateBus {
            /// `None` where `dbus-daemon` is not installed.
            fn start() -> Option<Self> {
                let mut daemon = Command::new("dbus-daemon")
                    .args(["--session", "--nofork", "--print-address"])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()?;
                let mut address = String::new();
                BufReader::new(daemon.stdout.take()?)
                    .read_line(&mut address)
                    .ok()?;
                Some(Self {
                    daemon,
                    address: address.trim().to_owned(),
                })
            }
        }

        impl Drop for PrivateBus {
            fn drop(&mut self) {
                let _ = self.daemon.kill();
                let _ = self.daemon.wait();
            }
        }

        struct Watcher {
            host_registered: bool,
        }

        #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
        impl Watcher {
            #[zbus(property)]
            fn is_status_notifier_host_registered(&self) -> bool {
                self.host_registered
            }
        }

        fn serve(address: &str, host_registered: bool) -> zbus::Connection {
            zbus::block_on(async {
                zbus::connection::Builder::address(address)?
                    .serve_at(WATCHER_PATH, Watcher { host_registered })?
                    .name(WATCHER)?
                    .build()
                    .await
            })
            .expect("serve a fake watcher")
        }

        #[test]
        fn a_host_needs_an_owned_watcher_that_says_so() {
            let Some(bus) = PrivateBus::start() else {
                tracing::warn!("dbus-daemon unavailable; skipping");
                return;
            };
            let ask = || query_within(Some(bus.address.clone()), PATIENCE);
            assert!(!ask(), "no watcher");

            let without_host = serve(&bus.address, false);
            assert!(!ask(), "watcher without a host");
            zbus::block_on(without_host.close()).expect("close");

            let with_host = serve(&bus.address, true);
            assert!(ask(), "watcher with a host");
            zbus::block_on(with_host.close()).expect("close");
            assert!(!ask(), "the watcher went away");
        }

        #[test]
        fn an_unreachable_or_silent_bus_means_no_host() {
            assert!(!query_within(
                Some("unix:path=/nonexistent/floret-test-bus".to_owned()),
                PATIENCE
            ));

            // Accepts connections but never answers the handshake.
            let dir = tempfile::tempdir().expect("temp dir");
            let path = dir.path().join("bus");
            let _listener = std::os::unix::net::UnixListener::bind(&path).expect("bind");
            let started = Instant::now();
            assert!(!query_within(
                Some(format!("unix:path={}", path.display())),
                QUERY_TIMEOUT
            ));
            assert!(started.elapsed() < PATIENCE);
        }
    }
}

/// Everything needed to build the tray icon.
#[derive(Debug, Clone)]
pub struct TraySpec {
    pub tooltip: String,
    pub icon: IconImage,
    pub entries: Vec<TrayMenuEntry>,
}

/// Live tray icon. Dropping it removes the icon from the system tray.
///
/// Not `Send`: create it on the main thread once the event loop is running.
pub struct TrayHandle {
    icon: TrayIcon,
    // The tray keeps its own reference on most platforms, but owning the menu
    // makes its lifetime explicit and lets a later change rebuild items.
    _menu: Menu,
}

impl TrayHandle {
    /// Builds the tray. Left click is reserved for activation (see
    /// [`poll_tray_clicks`]) and the menu opens on right click; on Linux the
    /// host decides, and SNI hosts send left clicks as activation too.
    pub fn build(spec: &TraySpec) -> Result<Self> {
        let menu = Menu::new();
        for entry in &spec.entries {
            match entry {
                TrayMenuEntry::Command { command, label } => {
                    menu.append(&MenuItem::with_id(command.menu_id(), label, true, None))?;
                }
                TrayMenuEntry::Separator => menu.append(&PredefinedMenuItem::separator())?,
            }
        }

        let icon = TrayIconBuilder::new()
            .with_tooltip(&spec.tooltip)
            .with_icon(spec.icon.to_icon()?)
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self { icon, _menu: menu })
    }

    pub fn set_icon(&self, icon: &IconImage) -> Result<()> {
        Ok(self.icon.set_icon(Some(icon.to_icon()?))?)
    }

    pub fn set_tooltip(&self, tooltip: &str) -> Result<()> {
        Ok(self.icon.set_tooltip(Some(tooltip))?)
    }

    pub fn set_visible(&self, visible: bool) -> Result<()> {
        Ok(self.icon.set_visible(visible)?)
    }
}

#[cfg(test)]
mod tests {
    use tray_icon::dpi::PhysicalPosition;
    use tray_icon::{Rect, TrayIconId};

    use super::*;

    #[test]
    fn menu_ids_round_trip_and_are_unique() {
        for command in TrayCommand::ALL {
            let id = MenuId::new(command.menu_id());
            assert_eq!(TrayCommand::from_menu_id(&id), Some(command));
        }
        let mut ids: Vec<_> = TrayCommand::ALL.iter().map(|c| c.menu_id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), TrayCommand::ALL.len());
    }

    #[test]
    fn open_main_has_a_stable_id() {
        assert_eq!(TrayCommand::OpenMain.menu_id(), "floret.tray.open_main");
        let event = MenuEvent {
            id: MenuId::new("floret.tray.open_main"),
        };
        assert_eq!(
            TrayCommand::from_menu_event(&event),
            Some(TrayCommand::OpenMain)
        );
    }

    #[test]
    fn foreign_menu_ids_are_ignored() {
        assert_eq!(TrayCommand::from_menu_id(&MenuId::new("other.quit")), None);
    }

    #[test]
    fn decodes_png_icons() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 2, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode");

        let icon = IconImage::decode(&png).expect("decode");
        assert_eq!(icon.size(), (4, 2));
        icon.to_icon().expect("valid tray icon");
    }

    #[test]
    fn from_rgba_validates_buffer_length() {
        IconImage::from_rgba(vec![0; 2 * 3 * 4], 2, 3).expect("exact size");
        for (len, width, height) in [(23, 2, 3), (25, 2, 3), (0, 0, 0)] {
            assert!(matches!(
                IconImage::from_rgba(vec![0; len], width, height),
                Err(PlatformError::InvalidArgument { .. })
            ));
        }
    }

    fn pixel(icon: &IconImage, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * icon.width + x) * 4) as usize;
        icon.rgba()[offset..offset + 4]
            .try_into()
            .expect("4 channels")
    }

    #[test]
    fn default_icon_is_a_valid_32px_tray_icon() {
        let icon = default_floret_icon();
        assert_eq!(icon.size(), (32, 32));
        assert_eq!(icon.rgba().len(), 32 * 32 * 4);
        icon.to_icon().expect("tray-icon accepts it");
        assert_eq!(icon, default_floret_icon(), "rendering is deterministic");
    }

    #[test]
    fn default_icon_has_transparent_corners_and_an_opaque_center() {
        let icon = default_floret_icon();
        for (x, y) in [(0, 0), (31, 0), (0, 31), (31, 31)] {
            assert_eq!(pixel(&icon, x, y)[3], 0, "corner ({x}, {y})");
        }
        let [r, g, b, a] = pixel(&icon, 16, 16);
        assert_eq!(a, 255);
        assert!(r > 200 && g > 200, "pale honey center, got {r} {g} {b}");
    }

    #[test]
    fn default_icon_is_anti_aliased_warm_and_mostly_filled() {
        let icon = default_floret_icon();
        let (pixels, rest) = icon.rgba().as_chunks::<4>();
        assert!(rest.is_empty());

        let partial = pixels.iter().filter(|p| p[3] > 0 && p[3] < 255).count();
        assert!(
            partial > 20,
            "edges should be anti-aliased, got {partial} partial pixels"
        );

        let visible: Vec<_> = pixels.iter().filter(|p| p[3] > 0).collect();
        assert!(
            visible.len() > pixels.len() / 3,
            "blossom should fill a good part of the icon"
        );
        for &&[r, g, b, _] in &visible {
            assert!(
                r >= g && g >= b,
                "warm palette expected, got rgb({r}, {g}, {b})"
            );
        }
    }

    #[test]
    fn default_icon_is_mirror_symmetric() {
        // One petal points straight up, so the blossom mirrors across the
        // vertical axis; allow one supersample of difference for float noise.
        let icon = default_floret_icon();
        for y in 0..32 {
            for x in 0..16 {
                let left = pixel(&icon, x, y)[3];
                let right = pixel(&icon, 31 - x, y)[3];
                assert!(left.abs_diff(right) <= 16, "({x}, {y}): {left} vs {right}");
            }
        }
    }

    fn click(button: MouseButton, button_state: MouseButtonState) -> TrayIconEvent {
        TrayIconEvent::Click {
            id: TrayIconId::new("floret"),
            position: PhysicalPosition::new(0.0, 0.0),
            rect: Rect::default(),
            button,
            button_state,
        }
    }

    #[test]
    fn left_release_and_double_click_activate() {
        assert!(is_activation(&click(
            MouseButton::Left,
            MouseButtonState::Up
        )));
        assert!(is_activation(&TrayIconEvent::DoubleClick {
            id: TrayIconId::new("floret"),
            position: PhysicalPosition::new(0.0, 0.0),
            rect: Rect::default(),
            button: MouseButton::Left,
        }));
    }

    #[test]
    fn presses_other_buttons_and_hover_do_not_activate() {
        assert!(!is_activation(&click(
            MouseButton::Left,
            MouseButtonState::Down
        )));
        assert!(!is_activation(&click(
            MouseButton::Right,
            MouseButtonState::Up
        )));
        assert!(!is_activation(&click(
            MouseButton::Middle,
            MouseButtonState::Up
        )));
        assert!(!is_activation(&TrayIconEvent::Enter {
            id: TrayIconId::new("floret"),
            position: PhysicalPosition::new(0.0, 0.0),
            rect: Rect::default(),
        }));
    }

    #[test]
    fn gnome_top_bar_is_dark_in_either_appearance() {
        for gnome in ["GNOME", "ubuntu:GNOME", "pop:gnome"] {
            assert!(linux_surface_is_dark(Some(gnome), false), "{gnome}");
        }
        for other in [None, Some(""), Some("KDE"), Some("X-Cinnamon")] {
            assert!(!linux_surface_is_dark(other, false), "{other:?}");
            assert!(linux_surface_is_dark(other, true), "{other:?}");
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn taskbar_surface_follows_its_own_registry_value() {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            HKEY_CURRENT_USER, REG_DWORD, RegDeleteTreeW, RegSetKeyValueW,
        };

        use super::windows_surface::{VALUE_NAME, is_dark};
        use crate::win32::to_wide;

        let scratch = format!(r"Software\floret-test-{}", uuid::Uuid::now_v7().simple());
        // Missing value: the app appearance decides.
        assert!(is_dark(&scratch, true));
        assert!(!is_dark(&scratch, false));

        let (key, name) = (to_wide(&scratch), to_wide(VALUE_NAME));
        for (light_theme, dark) in [(0u32, true), (1, false)] {
            // SAFETY: NUL-terminated strings and a four byte REG_DWORD.
            let status = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_DWORD,
                    (&raw const light_theme).cast(),
                    4,
                )
            };
            assert_eq!(status, ERROR_SUCCESS);
            for system_is_dark in [false, true] {
                assert_eq!(is_dark(&scratch, system_is_dark), dark);
            }
        }
        // SAFETY: deletes only the scratch key created above.
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
    }

    #[test]
    fn polling_idle_channels_returns_immediately() {
        // No tray exists in the test process, so both channels are empty.
        assert!(poll_menu_commands().is_empty());
        assert!(!poll_tray_clicks());
    }
}
