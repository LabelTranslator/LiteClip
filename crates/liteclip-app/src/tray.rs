use std::collections::HashMap;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use liteclip_core::{ClipKey, Config};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::recorder::format_length_short;

fn parse_hex_rgb(hex: &str) -> (u8, u8, u8) {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        )
    {
        return (r, g, b);
    }
    (229, 72, 77)
}

#[derive(Debug, Clone)]
pub enum TrayAction {
    OpenWindow,
    OpenSettings,
    TogglePause,
    SaveHotkey(usize),
    Exit,
}

pub struct TrayController {
    tray: Option<TrayIcon>,
    menu_actions: HashMap<MenuId, TrayAction>,
    status_item: Option<MenuItem>,
    pause_item: Option<MenuItem>,
    last_accent: String,
    last_paused: bool,
}

impl TrayController {
    pub fn new(cfg: &Config, paused: bool) -> Self {
        let mut ctrl = Self {
            tray: None,
            menu_actions: HashMap::new(),
            status_item: None,
            pause_item: None,
            last_accent: cfg.accent.clone(),
            last_paused: paused,
        };
        ctrl.rebuild(cfg, paused, "Starting...");
        ctrl
    }

    pub fn rebuild(&mut self, cfg: &Config, paused: bool, status_text: &str) {
        let menu = Menu::new();
        let mut actions = HashMap::new();

        let status = MenuItem::new(status_text, false, None);
        let _ = menu.append(&status);
        let _ = menu.append(&PredefinedMenuItem::separator());

        let open = MenuItem::new("Open LiteClip", true, None);
        actions.insert(open.id().clone(), TrayAction::OpenWindow);
        let _ = menu.append(&open);

        for (i, k) in cfg.hotkeys.iter().enumerate() {
            let label = format!(
                "Save {} clip ({})   [{}]",
                format_length_short(k.seconds),
                if k.full { "full" } else { "720p" },
                k.key
            );
            let item = MenuItem::new(label, true, None);
            actions.insert(item.id().clone(), TrayAction::SaveHotkey(i));
            let _ = menu.append(&item);
        }

        let _ = menu.append(&PredefinedMenuItem::separator());

        let pause = MenuItem::new(
            if paused {
                "Resume recording"
            } else {
                "Pause recording"
            },
            true,
            None,
        );
        actions.insert(pause.id().clone(), TrayAction::TogglePause);
        let _ = menu.append(&pause);

        let settings = MenuItem::new("Settings", true, None);
        actions.insert(settings.id().clone(), TrayAction::OpenSettings);
        let _ = menu.append(&settings);

        let exit = MenuItem::new("Exit LiteClip", true, None);
        actions.insert(exit.id().clone(), TrayAction::Exit);
        let _ = menu.append(&exit);

        self.menu_actions = actions;
        self.status_item = Some(status);
        self.pause_item = Some(pause);
        self.last_accent = cfg.accent.clone();
        self.last_paused = paused;

        let icon = make_tray_icon(if paused { "#8c8c8c" } else { &cfg.accent });

        if let Some(ref tray) = self.tray {
            tray.set_menu(Some(Box::new(menu)));
            if let Some(ic) = icon {
                let _ = tray.set_icon(Some(ic));
            }
            let _ = tray.set_tooltip(Some(format!("LiteClip - {status_text}")));
        } else {
            let mut builder = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip(format!("LiteClip - {status_text}"));
            if let Some(ic) = icon {
                builder = builder.with_icon(ic);
            }
            match builder.build() {
                Ok(t) => self.tray = Some(t),
                Err(e) => tracing::warn!("Could not initialize system tray icon: {e}"),
            }
        }
    }

    pub fn update_status(&mut self, cfg: &Config, paused: bool, status_text: &str) {
        if let Some(ref item) = self.status_item {
            item.set_text(status_text);
        }
        if let Some(ref item) = self.pause_item {
            item.set_text(if paused {
                "Resume recording"
            } else {
                "Pause recording"
            });
        }
        if let Some(ref tray) = self.tray {
            let _ = tray.set_tooltip(Some(format!("LiteClip - {status_text}")));
            if self.last_paused != paused || !self.last_accent.eq_ignore_ascii_case(&cfg.accent) {
                self.last_paused = paused;
                self.last_accent = cfg.accent.clone();
                if let Some(ic) = make_tray_icon(if paused { "#8c8c8c" } else { &cfg.accent }) {
                    let _ = tray.set_icon(Some(ic));
                }
            }
        }
    }

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut out = Vec::new();
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if let Some(action) = self.menu_actions.get(&ev.id) {
                out.push(action.clone());
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                out.push(TrayAction::OpenWindow);
            }
        }
        out
    }
}

/// Renders the signature LiteClip ring-and-dot 32x32 RGBA icon dynamically tinted to `accent_hex`.
pub fn make_tray_icon(accent_hex: &str) -> Option<Icon> {
    let (cr, cg, cb) = parse_hex_rgb(accent_hex);
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];
    let cx = 15.5f32;
    let cy = 15.5f32;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            // Outer ring [11.5..14.8] + inner dot [0..6.8] with 1px smooth anti-aliasing.
            let ring_outer = (14.8 - d).clamp(0.0, 1.0);
            let ring_inner = (d - 11.4).clamp(0.0, 1.0);
            let ring = (ring_outer * ring_inner).clamp(0.0, 1.0);
            let dot = (7.2 - d).clamp(0.0, 1.0);
            let alpha = ring.max(dot);
            if alpha > 0.01 {
                let idx = (y * size + x) * 4;
                rgba[idx] = cr;
                rgba[idx + 1] = cg;
                rgba[idx + 2] = cb;
                rgba[idx + 3] = (alpha * 255.0).round() as u8;
            }
        }
    }
    Icon::from_rgba(rgba, size as u32, size as u32).ok()
}

/// Global Windows hotkey manager for instant background clip capture.
pub struct HotkeyController {
    manager: Option<GlobalHotKeyManager>,
    registered: Vec<HotKey>,
    id_to_index: HashMap<u32, usize>,
}

impl HotkeyController {
    pub fn new(hotkeys: &[ClipKey]) -> (Self, Vec<String>) {
        let manager = GlobalHotKeyManager::new().ok();
        let mut ctrl = Self {
            manager,
            registered: Vec::new(),
            id_to_index: HashMap::new(),
        };
        let errors = ctrl.register_all(hotkeys);
        (ctrl, errors)
    }

    pub fn unregister_all(&mut self) {
        if let Some(ref mgr) = self.manager {
            for hk in self.registered.drain(..) {
                let _ = mgr.unregister(hk);
            }
        }
        self.id_to_index.clear();
    }

    pub fn register_all(&mut self, hotkeys: &[ClipKey]) -> Vec<String> {
        self.unregister_all();
        let mut errors = Vec::new();
        let Some(ref mgr) = self.manager else {
            return errors;
        };
        for (i, ck) in hotkeys.iter().enumerate() {
            match parse_global_hotkey(&ck.key) {
                Some(hk) => match mgr.register(hk) {
                    Ok(()) => {
                        self.id_to_index.insert(hk.id(), i);
                        self.registered.push(hk);
                    }
                    Err(e) => {
                        errors.push(format!("{} is already used by another app ({e})", ck.key));
                    }
                },
                None => {
                    errors.push(format!("Can't use \"{}\" as a hotkey.", ck.key));
                }
            }
        }
        errors
    }

    pub fn poll_triggered(&self) -> Vec<usize> {
        let mut out = Vec::new();
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.state == HotKeyState::Pressed
                && let Some(&idx) = self.id_to_index.get(&ev.id)
            {
                out.push(idx);
            }
        }
        out
    }
}

impl Drop for HotkeyController {
    fn drop(&mut self) {
        self.unregister_all();
    }
}

pub fn parse_global_hotkey(s: &str) -> Option<HotKey> {
    let mut mods = Modifiers::empty();
    let mut code: Option<Code> = None;
    for part in s.split('+') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "alt" => mods |= Modifiers::ALT,
            "shift" => mods |= Modifiers::SHIFT,
            "win" | "super" | "meta" => mods |= Modifiers::META,
            other => {
                if code.is_some() {
                    return None;
                }
                code = parse_key_code(other);
            }
        }
    }
    let c = code?;
    Some(HotKey::new(
        if mods.is_empty() { None } else { Some(mods) },
        c,
    ))
}

fn parse_key_code(key: &str) -> Option<Code> {
    match key {
        "f1" => Some(Code::F1),
        "f2" => Some(Code::F2),
        "f3" => Some(Code::F3),
        "f4" => Some(Code::F4),
        "f5" => Some(Code::F5),
        "f6" => Some(Code::F6),
        "f7" => Some(Code::F7),
        "f8" => Some(Code::F8),
        "f9" => Some(Code::F9),
        "f10" => Some(Code::F10),
        "f11" => Some(Code::F11),
        "f12" => Some(Code::F12),
        "a" => Some(Code::KeyA),
        "b" => Some(Code::KeyB),
        "c" => Some(Code::KeyC),
        "d" => Some(Code::KeyD),
        "e" => Some(Code::KeyE),
        "f" => Some(Code::KeyF),
        "g" => Some(Code::KeyG),
        "h" => Some(Code::KeyH),
        "i" => Some(Code::KeyI),
        "j" => Some(Code::KeyJ),
        "k" => Some(Code::KeyK),
        "l" => Some(Code::KeyL),
        "m" => Some(Code::KeyM),
        "n" => Some(Code::KeyN),
        "o" => Some(Code::KeyO),
        "p" => Some(Code::KeyP),
        "q" => Some(Code::KeyQ),
        "r" => Some(Code::KeyR),
        "s" => Some(Code::KeyS),
        "t" => Some(Code::KeyT),
        "u" => Some(Code::KeyU),
        "v" => Some(Code::KeyV),
        "w" => Some(Code::KeyW),
        "x" => Some(Code::KeyX),
        "y" => Some(Code::KeyY),
        "z" => Some(Code::KeyZ),
        "0" | "d0" => Some(Code::Digit0),
        "1" | "d1" => Some(Code::Digit1),
        "2" | "d2" => Some(Code::Digit2),
        "3" | "d3" => Some(Code::Digit3),
        "4" | "d4" => Some(Code::Digit4),
        "5" | "d5" => Some(Code::Digit5),
        "6" | "d6" => Some(Code::Digit6),
        "7" | "d7" => Some(Code::Digit7),
        "8" | "d8" => Some(Code::Digit8),
        "9" | "d9" => Some(Code::Digit9),
        "insert" | "ins" => Some(Code::Insert),
        "delete" | "del" => Some(Code::Delete),
        "home" => Some(Code::Home),
        "end" => Some(Code::End),
        "pageup" | "pgup" => Some(Code::PageUp),
        "pagedown" | "pgdn" => Some(Code::PageDown),
        "pause" => Some(Code::Pause),
        "scroll" | "scrolllock" => Some(Code::ScrollLock),
        "printscreen" | "prtsc" => Some(Code::PrintScreen),
        "numpad0" => Some(Code::Numpad0),
        "numpad1" => Some(Code::Numpad1),
        "numpad2" => Some(Code::Numpad2),
        "numpad3" => Some(Code::Numpad3),
        "numpad4" => Some(Code::Numpad4),
        "numpad5" => Some(Code::Numpad5),
        "numpad6" => Some(Code::Numpad6),
        "numpad7" => Some(Code::Numpad7),
        "numpad8" => Some(Code::Numpad8),
        "numpad9" => Some(Code::Numpad9),
        "space" => Some(Code::Space),
        "tab" => Some(Code::Tab),
        "backquote" | "oemtilde" | "`" => Some(Code::Backquote),
        _ => None,
    }
}
