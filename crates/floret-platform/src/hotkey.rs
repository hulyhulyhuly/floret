//! System-wide keyboard shortcuts.
//!
//! Platform notes for consumers:
//! - Linux: `global-hotkey` uses X11 key grabs. Under Wayland it only works
//!   for XWayland-focused apps; a portal (`GlobalShortcuts`) backend is future work.
//! - `GlobalHotKeyEvent::set_event_handler` can be installed only once per
//!   process (it is backed by a `OnceCell`); install it once at startup and
//!   route events through [`HotkeyActionMap`], or skip the handler entirely
//!   and drain the channel with [`poll_hotkey_events`] from a GPUI timer.

use std::collections::HashMap;
use std::sync::Arc;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use parking_lot::RwLock;

use crate::{PlatformError, Result};

/// Application commands reachable through global shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    /// Create a note and focus it.
    NewNote,
    /// Show or hide the main (note list) window.
    ToggleMain,
    /// Show or hide every note window.
    ToggleNotes,
}

impl HotkeyAction {
    pub const ALL: [Self; 3] = [Self::NewNote, Self::ToggleMain, Self::ToggleNotes];
}

/// A resolved shortcut activation. Only key-down activations are reported;
/// key-up events carry no meaning for Floret's commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub action: HotkeyAction,
}

/// Parses accelerators such as `CmdOrCtrl+Shift+N` or `Alt+Space`.
pub fn parse_accelerator(accelerator: &str) -> Result<HotKey> {
    accelerator
        .parse::<HotKey>()
        .map_err(|e| PlatformError::InvalidAccelerator {
            accelerator: accelerator.to_owned(),
            reason: e.to_string(),
        })
}

/// Drains pending shortcut activations without blocking.
///
/// Call it from the GPUI main loop (e.g. a short repeating timer). Events
/// for ids `map` does not know, and key-up events, are discarded. Receives
/// nothing if `GlobalHotKeyEvent::set_event_handler` installed a handler.
pub fn poll_hotkey_events(map: &HotkeyActionMap) -> Vec<HotkeyEvent> {
    resolve_all(map, GlobalHotKeyEvent::receiver().try_iter())
}

fn resolve_all(
    map: &HotkeyActionMap,
    events: impl IntoIterator<Item = GlobalHotKeyEvent>,
) -> Vec<HotkeyEvent> {
    events
        .into_iter()
        .filter_map(|event| map.resolve(&event))
        .collect()
}

/// Thread-safe map from OS hotkey ids to actions.
///
/// Cheap to clone; hand a clone to the event handler thread so it can resolve
/// raw events without touching the (main-thread-only) manager.
#[derive(Debug, Clone, Default)]
pub struct HotkeyActionMap {
    inner: Arc<RwLock<HashMap<u32, HotkeyAction>>>,
}

impl HotkeyActionMap {
    pub fn resolve(&self, event: &GlobalHotKeyEvent) -> Option<HotkeyEvent> {
        if event.state != HotKeyState::Pressed {
            return None;
        }
        self.inner
            .read()
            .get(&event.id)
            .map(|&action| HotkeyEvent { action })
    }

    fn insert(&self, id: u32, action: HotkeyAction) {
        self.inner.write().insert(id, action);
    }

    fn remove(&self, id: u32) {
        self.inner.write().remove(&id);
    }
}

/// The part of [`GlobalHotKeyManager`] the registry needs. It is a seam so
/// the rebind/rollback logic is tested without grabbing real system shortcuts.
trait HotkeyBackend {
    fn register(&self, hotkey: HotKey) -> global_hotkey::Result<()>;
    fn unregister(&self, hotkey: HotKey) -> global_hotkey::Result<()>;
}

impl HotkeyBackend for GlobalHotKeyManager {
    fn register(&self, hotkey: HotKey) -> global_hotkey::Result<()> {
        Self::register(self, hotkey)
    }

    fn unregister(&self, hotkey: HotKey) -> global_hotkey::Result<()> {
        Self::unregister(self, hotkey)
    }
}

/// Owns the OS registrations. Create and use it on the main thread.
pub struct HotkeyRegistry {
    backend: Box<dyn HotkeyBackend>,
    registered: HashMap<HotkeyAction, HotKey>,
    actions: HotkeyActionMap,
}

impl HotkeyRegistry {
    pub fn new() -> Result<Self> {
        Ok(Self::with_backend(Box::new(GlobalHotKeyManager::new()?)))
    }

    fn with_backend(backend: Box<dyn HotkeyBackend>) -> Self {
        Self {
            backend,
            registered: HashMap::new(),
            actions: HotkeyActionMap::default(),
        }
    }

    /// Shared resolver for the event handler.
    pub fn action_map(&self) -> HotkeyActionMap {
        self.actions.clone()
    }

    /// The accelerator currently bound to `action`, if any.
    pub fn binding(&self, action: HotkeyAction) -> Option<HotKey> {
        self.registered.get(&action).copied()
    }

    /// Binds `action` to `accelerator`, replacing any previous binding of the
    /// same action. On failure the previous binding stays unregistered so the
    /// caller can report the conflict and fall back to "disabled".
    ///
    /// Prefer [`Self::try_rebind`] when applying user edits: it keeps the
    /// working shortcut if the new one is rejected.
    pub fn bind(&mut self, action: HotkeyAction, accelerator: &str) -> Result<()> {
        let hotkey = parse_accelerator(accelerator)?;
        self.ensure_not_bound_elsewhere(action, hotkey, accelerator)?;
        self.unbind(action)?;
        self.backend.register(hotkey)?;
        self.actions.insert(hotkey.id(), action);
        self.registered.insert(action, hotkey);
        tracing::debug!(?action, accelerator, "registered global hotkey");
        Ok(())
    }

    /// Applies a user's shortcut edit transactionally: `Some` binds (or
    /// rebinds) `action`, `None` unbinds it.
    ///
    /// If `accelerator` fails to parse, is already used by another action, or
    /// the OS refuses it (e.g. another app owns the combination), the error is
    /// returned and the previous binding stays registered and resolvable, so a
    /// bad shortcut never silently wipes a working one.
    pub fn try_rebind(&mut self, action: HotkeyAction, accelerator: Option<&str>) -> Result<()> {
        let Some(accelerator) = accelerator else {
            return self.unbind(action);
        };
        let hotkey = parse_accelerator(accelerator)?;
        let previous = self.binding(action);
        if previous == Some(hotkey) {
            return Ok(());
        }
        self.ensure_not_bound_elsewhere(action, hotkey, accelerator)?;

        // Register the replacement first: if the OS refuses it, the working
        // binding has not been touched yet.
        self.backend.register(hotkey)?;
        if let Some(previous) = previous {
            if let Err(err) = self.backend.unregister(previous) {
                // Roll back so exactly the previous binding stays active.
                if let Err(rollback) = self.backend.unregister(hotkey) {
                    tracing::error!(
                        ?action,
                        accelerator,
                        %rollback,
                        "failed to roll back hotkey registration; both shortcuts stay registered"
                    );
                }
                return Err(err.into());
            }
            self.actions.remove(previous.id());
        }
        self.actions.insert(hotkey.id(), action);
        self.registered.insert(action, hotkey);
        tracing::debug!(?action, accelerator, "rebound global hotkey");
        Ok(())
    }

    pub fn unbind(&mut self, action: HotkeyAction) -> Result<()> {
        if let Some(hotkey) = self.registered.remove(&action) {
            self.actions.remove(hotkey.id());
            self.backend.unregister(hotkey)?;
        }
        Ok(())
    }

    /// A platform-independent conflict check: the OS-level error for a
    /// duplicate registration differs per backend (and may not exist at all).
    fn ensure_not_bound_elsewhere(
        &self,
        action: HotkeyAction,
        hotkey: HotKey,
        accelerator: &str,
    ) -> Result<()> {
        match self
            .registered
            .iter()
            .find(|&(&other, &bound)| other != action && bound == hotkey)
        {
            Some((&other, _)) => Err(PlatformError::HotkeyInUse {
                accelerator: accelerator.to_owned(),
                action: other,
            }),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn parses_cross_platform_accelerators() {
        let a = parse_accelerator("CmdOrCtrl+Alt+N").expect("valid");
        let b = parse_accelerator("cmdorctrl+alt+n").expect("case-insensitive");
        assert_eq!(a.id(), b.id());
    }

    #[test]
    fn rejects_invalid_accelerators() {
        let err = parse_accelerator("Ctrl+NotAKey").expect_err("invalid");
        assert!(matches!(err, PlatformError::InvalidAccelerator { .. }));
    }

    #[test]
    fn action_map_reports_presses_only() {
        let map = HotkeyActionMap::default();
        let hotkey = parse_accelerator("CmdOrCtrl+Alt+N").expect("valid");
        map.insert(hotkey.id(), HotkeyAction::NewNote);

        let pressed = GlobalHotKeyEvent {
            id: hotkey.id(),
            state: HotKeyState::Pressed,
        };
        let released = GlobalHotKeyEvent {
            state: HotKeyState::Released,
            ..pressed
        };
        assert_eq!(
            map.resolve(&pressed),
            Some(HotkeyEvent {
                action: HotkeyAction::NewNote
            })
        );
        assert_eq!(map.resolve(&released), None);

        map.remove(hotkey.id());
        assert_eq!(map.resolve(&pressed), None);
    }

    #[test]
    fn resolve_all_keeps_known_presses_in_order() {
        let map = HotkeyActionMap::default();
        let new_note = parse_accelerator("CmdOrCtrl+Alt+N").expect("valid");
        let toggle = parse_accelerator("CmdOrCtrl+Alt+M").expect("valid");
        map.insert(new_note.id(), HotkeyAction::NewNote);
        map.insert(toggle.id(), HotkeyAction::ToggleMain);

        let press = |id| GlobalHotKeyEvent {
            id,
            state: HotKeyState::Pressed,
        };
        let events = [
            press(toggle.id()),
            GlobalHotKeyEvent {
                id: toggle.id(),
                state: HotKeyState::Released,
            },
            press(12345),
            press(new_note.id()),
        ];
        let actions: Vec<_> = resolve_all(&map, events)
            .into_iter()
            .map(|event| event.action)
            .collect();
        assert_eq!(actions, [HotkeyAction::ToggleMain, HotkeyAction::NewNote]);
    }

    #[test]
    fn polling_an_idle_channel_returns_nothing() {
        // Nothing registers hotkeys in this process, so the global channel is
        // empty; polling must return immediately instead of blocking.
        assert!(poll_hotkey_events(&HotkeyActionMap::default()).is_empty());
    }

    #[test]
    fn all_actions_are_listed_once() {
        let unique: HashSet<_> = HotkeyAction::ALL.into_iter().collect();
        assert_eq!(unique.len(), HotkeyAction::ALL.len());
    }

    /// Records OS registrations and fails on demand.
    #[derive(Default)]
    struct FakeState {
        registered: HashSet<u32>,
        refuse_register: HashSet<u32>,
        refuse_unregister: HashSet<u32>,
    }

    #[derive(Clone, Default)]
    struct FakeBackend(Rc<RefCell<FakeState>>);

    impl HotkeyBackend for FakeBackend {
        fn register(&self, hotkey: HotKey) -> global_hotkey::Result<()> {
            let mut state = self.0.borrow_mut();
            if state.refuse_register.contains(&hotkey.id()) {
                return Err(global_hotkey::Error::FailedToRegister(
                    "taken by another app".into(),
                ));
            }
            if !state.registered.insert(hotkey.id()) {
                return Err(global_hotkey::Error::AlreadyRegistered(hotkey));
            }
            Ok(())
        }

        fn unregister(&self, hotkey: HotKey) -> global_hotkey::Result<()> {
            let mut state = self.0.borrow_mut();
            if state.refuse_unregister.contains(&hotkey.id())
                || !state.registered.remove(&hotkey.id())
            {
                return Err(global_hotkey::Error::FailedToUnRegister(hotkey));
            }
            Ok(())
        }
    }

    fn registry() -> (HotkeyRegistry, FakeBackend) {
        let backend = FakeBackend::default();
        (
            HotkeyRegistry::with_backend(Box::new(backend.clone())),
            backend,
        )
    }

    fn id(accelerator: &str) -> u32 {
        parse_accelerator(accelerator).expect("valid").id()
    }

    fn pressed(accelerator: &str) -> GlobalHotKeyEvent {
        GlobalHotKeyEvent {
            id: id(accelerator),
            state: HotKeyState::Pressed,
        }
    }

    fn resolves_to(registry: &HotkeyRegistry, accelerator: &str) -> Option<HotkeyAction> {
        registry
            .action_map()
            .resolve(&pressed(accelerator))
            .map(|event| event.action)
    }

    #[test]
    fn try_rebind_binds_replaces_and_unbinds() {
        let (mut registry, backend) = registry();

        registry
            .try_rebind(HotkeyAction::NewNote, Some("CmdOrCtrl+Alt+N"))
            .expect("bind");
        assert_eq!(
            resolves_to(&registry, "CmdOrCtrl+Alt+N"),
            Some(HotkeyAction::NewNote)
        );

        registry
            .try_rebind(HotkeyAction::NewNote, Some("CmdOrCtrl+Shift+N"))
            .expect("rebind");
        assert_eq!(resolves_to(&registry, "CmdOrCtrl+Alt+N"), None);
        assert_eq!(
            resolves_to(&registry, "CmdOrCtrl+Shift+N"),
            Some(HotkeyAction::NewNote)
        );
        assert_eq!(
            backend.0.borrow().registered,
            HashSet::from([id("CmdOrCtrl+Shift+N")])
        );

        registry
            .try_rebind(HotkeyAction::NewNote, None)
            .expect("unbind");
        assert_eq!(registry.binding(HotkeyAction::NewNote), None);
        assert_eq!(resolves_to(&registry, "CmdOrCtrl+Shift+N"), None);
        assert!(backend.0.borrow().registered.is_empty());
    }

    #[test]
    fn try_rebind_to_the_same_accelerator_is_a_no_op() {
        let (mut registry, backend) = registry();
        registry
            .try_rebind(HotkeyAction::ToggleMain, Some("Alt+Space"))
            .expect("bind");
        // A second registration would fail in the fake (and on real OSes).
        registry
            .try_rebind(HotkeyAction::ToggleMain, Some("alt+space"))
            .expect("same shortcut, different spelling");
        assert_eq!(backend.0.borrow().registered.len(), 1);
    }

    #[test]
    fn try_rebind_keeps_previous_binding_on_parse_error() {
        let (mut registry, _backend) = registry();
        registry
            .try_rebind(HotkeyAction::NewNote, Some("CmdOrCtrl+Alt+N"))
            .expect("bind");

        let err = registry
            .try_rebind(HotkeyAction::NewNote, Some("CmdOrCtrl+Bogus"))
            .expect_err("invalid accelerator");
        assert!(matches!(err, PlatformError::InvalidAccelerator { .. }));
        assert_eq!(
            resolves_to(&registry, "CmdOrCtrl+Alt+N"),
            Some(HotkeyAction::NewNote)
        );
    }

    #[test]
    fn try_rebind_keeps_previous_binding_when_os_refuses() {
        let (mut registry, backend) = registry();
        registry
            .try_rebind(HotkeyAction::NewNote, Some("CmdOrCtrl+Alt+N"))
            .expect("bind");
        backend
            .0
            .borrow_mut()
            .refuse_register
            .insert(id("CmdOrCtrl+Alt+K"));

        let err = registry
            .try_rebind(HotkeyAction::NewNote, Some("CmdOrCtrl+Alt+K"))
            .expect_err("refused");
        assert!(matches!(err, PlatformError::Hotkey(_)));
        assert_eq!(
            resolves_to(&registry, "CmdOrCtrl+Alt+N"),
            Some(HotkeyAction::NewNote)
        );
        assert_eq!(
            backend.0.borrow().registered,
            HashSet::from([id("CmdOrCtrl+Alt+N")])
        );
    }

    #[test]
    fn try_rebind_rolls_back_when_old_binding_cannot_be_released() {
        let (mut registry, backend) = registry();
        registry
            .try_rebind(HotkeyAction::NewNote, Some("CmdOrCtrl+Alt+N"))
            .expect("bind");
        backend
            .0
            .borrow_mut()
            .refuse_unregister
            .insert(id("CmdOrCtrl+Alt+N"));

        registry
            .try_rebind(HotkeyAction::NewNote, Some("CmdOrCtrl+Alt+K"))
            .expect_err("old binding stuck");
        assert_eq!(
            resolves_to(&registry, "CmdOrCtrl+Alt+N"),
            Some(HotkeyAction::NewNote)
        );
        assert_eq!(resolves_to(&registry, "CmdOrCtrl+Alt+K"), None);
        assert_eq!(
            backend.0.borrow().registered,
            HashSet::from([id("CmdOrCtrl+Alt+N")]),
            "the new registration must be rolled back"
        );
    }

    #[test]
    fn shortcuts_cannot_be_shared_between_actions() {
        let (mut registry, _backend) = registry();
        registry
            .try_rebind(HotkeyAction::NewNote, Some("CmdOrCtrl+Alt+N"))
            .expect("bind");

        for result in [
            registry.try_rebind(HotkeyAction::ToggleNotes, Some("CmdOrCtrl+Alt+N")),
            registry.bind(HotkeyAction::ToggleNotes, "CmdOrCtrl+Alt+N"),
        ] {
            assert!(matches!(
                result,
                Err(PlatformError::HotkeyInUse {
                    action: HotkeyAction::NewNote,
                    ..
                })
            ));
        }
        assert_eq!(
            resolves_to(&registry, "CmdOrCtrl+Alt+N"),
            Some(HotkeyAction::NewNote)
        );
    }

    #[test]
    fn bind_replaces_previous_binding() {
        let (mut registry, backend) = registry();
        registry
            .bind(HotkeyAction::ToggleNotes, "CmdOrCtrl+Alt+T")
            .expect("bind");
        registry
            .bind(HotkeyAction::ToggleNotes, "CmdOrCtrl+Alt+Y")
            .expect("rebind");
        assert_eq!(resolves_to(&registry, "CmdOrCtrl+Alt+T"), None);
        assert_eq!(
            resolves_to(&registry, "CmdOrCtrl+Alt+Y"),
            Some(HotkeyAction::ToggleNotes)
        );
        assert_eq!(
            backend.0.borrow().registered,
            HashSet::from([id("CmdOrCtrl+Alt+Y")])
        );
    }
}
