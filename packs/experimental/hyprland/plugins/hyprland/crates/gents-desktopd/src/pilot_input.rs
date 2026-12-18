//! [`PilotInput`] over `backend_wayland::input` (virtual pointer and
//! keyboard with the seat keymap). The blocking `SeatInput` API runs on the
//! blocking pool; each pilot lease opens its own `SeatInput` and drops it at
//! the end of the lease (which releases and destroys the devices).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use backend_wayland::{
    ChordMods, InputError, InputOptions, KeyStroke as WlStroke, KeymapIndex, LayoutBox,
    PointerButton, SeatInput, VirtualKeyboard, VirtualPointer,
};
use desktop_backend::{BackendError, InputSession, KeyStroke, PilotInput};
use desktop_core::grammar::{Button, Chord, Mods};
use desktop_core::{DesktopPoint, Rect};

/// Opens one [`WaylandInputSession`] per pilot lease.
#[derive(Debug, Default, Clone, Copy)]
pub struct WaylandPilotInput {
    opts: InputOptions,
}

impl WaylandPilotInput {
    /// With explicit options (key delay, idle timeout).
    pub fn new(opts: InputOptions) -> Self {
        Self { opts }
    }
}

/// Input options from the environment (for the operator's live tests):
/// `GENTS_DESKTOP_KEY_DELAY_MS` (default 8) and `GENTS_DESKTOP_PILOT_IDLE_MS`
/// (input-idle timeout for operator-activity detection, default 1; `0` turns
/// that signal off and leaves the cursor check).
pub fn options_from_env(get: impl Fn(&str) -> Option<String>) -> InputOptions {
    let ms = |k: &str| get(k).and_then(|v| v.trim().parse::<u32>().ok());
    let mut o = InputOptions::default();
    if let Some(d) = ms("GENTS_DESKTOP_KEY_DELAY_MS") {
        o.key_delay = std::time::Duration::from_millis(u64::from(d.min(1000)));
    }
    if let Some(t) = ms("GENTS_DESKTOP_PILOT_IDLE_MS") {
        o.idle_timeout_ms = (t > 0).then_some(t);
    }
    o
}

/// Maps a virtual-input failure onto the backend seam.
pub fn input_error(e: InputError) -> BackendError {
    match e {
        InputError::Invalid(m) => BackendError::Invalid(m),
        InputError::Gone => BackendError::NotFound("the virtual device is gone".into()),
        InputError::Io(e) => BackendError::Compositor(format!("virtual input: {e}")),
        e => BackendError::Unavailable(format!("virtual input: {e}")),
    }
}

#[async_trait]
impl PilotInput for WaylandPilotInput {
    async fn open(&self) -> Result<Box<dyn InputSession>, BackendError> {
        let opts = self.opts;
        let seat = tokio::task::spawn_blocking(move || SeatInput::connect(opts))
            .await
            .map_err(|e| BackendError::Unavailable(format!("virtual input task: {e}")))?
            .map_err(input_error)?;
        let index = seat.keymap().index.clone();
        let seat = Arc::new(seat);
        Ok(Box::new(WaylandInputSession {
            index,
            seat: Some(seat.clone()),
            devices: Some(Arc::new(Mutex::new(Devices {
                seat,
                pointer: None,
                keyboard: None,
            }))),
        }))
    }
}

struct Devices {
    seat: Arc<SeatInput>,
    pointer: Option<VirtualPointer>,
    keyboard: Option<VirtualKeyboard>,
}

impl Devices {
    fn pointer(&mut self) -> Result<&VirtualPointer, InputError> {
        if self.pointer.is_none() {
            self.pointer = Some(self.seat.pointer()?);
        }
        self.pointer.as_ref().ok_or(InputError::Gone)
    }

    fn keyboard(&mut self) -> Result<&VirtualKeyboard, InputError> {
        if self.keyboard.is_none() {
            self.keyboard = Some(self.seat.keyboard()?);
        }
        self.keyboard.as_ref().ok_or(InputError::Gone)
    }
}

/// The devices of one lease; created on first use.
pub struct WaylandInputSession {
    index: KeymapIndex,
    /// For the lock-free activity counter.
    seat: Option<Arc<SeatInput>>,
    devices: Option<Arc<Mutex<Devices>>>,
}

impl WaylandInputSession {
    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Devices) -> Result<T, InputError> + Send + 'static,
    ) -> Result<T, BackendError> {
        let devices = self
            .devices
            .clone()
            .ok_or_else(|| BackendError::Unavailable("input session closed".into()))?;
        tokio::task::spawn_blocking(move || {
            let mut d = devices.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut d)
        })
        .await
        .map_err(|e| BackendError::Unavailable(format!("virtual input task: {e}")))?
        .map_err(input_error)
    }
}

impl Drop for WaylandInputSession {
    fn drop(&mut self) {
        // Destroying devices joins the input thread: keep that off the async workers.
        let parts = (self.devices.take(), self.seat.take());
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn_blocking(move || drop(parts));
            }
            Err(_) => drop(parts),
        }
    }
}

fn stroke(s: WlStroke) -> KeyStroke {
    KeyStroke {
        keycode: s.keycode,
        mods: s.mods,
        group: s.group,
    }
}

fn chord_mods(m: Mods) -> ChordMods {
    ChordMods {
        ctrl: m.contains(Mods::CTRL),
        alt: m.contains(Mods::ALT),
        shift: m.contains(Mods::SHIFT),
        super_: m.contains(Mods::SUPER),
    }
}

#[async_trait]
impl InputSession for WaylandInputSession {
    fn layouts(&self) -> Vec<String> {
        self.index.layouts().to_vec()
    }

    fn plan_text(&self, text: &str) -> Result<Vec<KeyStroke>, BackendError> {
        self.index
            .text(text)
            .map(|v| v.into_iter().map(stroke).collect())
            .map_err(|e| BackendError::Unreachable(e.to_string()))
    }

    fn plan_chord(&self, chord: &Chord) -> Result<KeyStroke, BackendError> {
        self.index
            .chord(chord_mods(chord.mods), &chord.key)
            .map(stroke)
            .map_err(|e| BackendError::Unreachable(e.to_string()))
    }

    async fn key(&self, s: KeyStroke) -> Result<(), BackendError> {
        let s = WlStroke {
            keycode: s.keycode,
            mods: s.mods,
            group: s.group,
        };
        self.run(move |d| d.keyboard()?.stroke(s)).await
    }

    async fn pointer_move(&self, to: DesktopPoint, layout: Rect) -> Result<(), BackendError> {
        let b = LayoutBox {
            x: layout.x,
            y: layout.y,
            w: layout.w,
            h: layout.h,
        };
        self.run(move |d| d.pointer()?.motion_absolute(to.x, to.y, b))
            .await
    }

    async fn pointer_button(&self, button: Button, pressed: bool) -> Result<(), BackendError> {
        let b = match button {
            Button::Left => PointerButton::Left,
            Button::Right => PointerButton::Right,
            Button::Middle => PointerButton::Middle,
        };
        self.run(move |d| d.pointer()?.button(b, pressed)).await
    }

    async fn wheel(&self, steps: i32) -> Result<(), BackendError> {
        self.run(move |d| d.pointer()?.wheel(steps)).await
    }

    fn take_foreign_activity(&self) -> Option<u32> {
        self.seat.as_ref()?.take_foreign_activity()
    }

    async fn release_all(&self) -> Result<(), BackendError> {
        self.run(|d| {
            let p = d.pointer.as_ref().map(VirtualPointer::release_all);
            let k = d.keyboard.as_ref().map(VirtualKeyboard::release_all);
            p.transpose()?;
            k.transpose()?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chord_modifiers_map_one_to_one() {
        let m = chord_mods(Mods::CTRL.with(Mods::SUPER));
        assert!(m.ctrl && m.super_ && !m.alt && !m.shift);
        assert_eq!(chord_mods(Mods::NONE), ChordMods::default());
    }

    #[test]
    fn options_come_from_the_environment() {
        let none = options_from_env(|_| None);
        assert_eq!(none, InputOptions::default());
        let o = options_from_env(|k| match k {
            "GENTS_DESKTOP_KEY_DELAY_MS" => Some("20".into()),
            "GENTS_DESKTOP_PILOT_IDLE_MS" => Some("0".into()),
            _ => None,
        });
        assert_eq!(o.key_delay, std::time::Duration::from_millis(20));
        assert_eq!(o.idle_timeout_ms, None);
        let o = options_from_env(|k| (k == "GENTS_DESKTOP_PILOT_IDLE_MS").then(|| "junk".into()));
        assert_eq!(o.idle_timeout_ms, InputOptions::default().idle_timeout_ms);
    }

    #[test]
    fn errors_map_to_backend_errors() {
        assert!(matches!(
            input_error(InputError::NoKeyboard),
            BackendError::Unavailable(_)
        ));
        assert!(matches!(
            input_error(InputError::Invalid("x".into())),
            BackendError::Invalid(_)
        ));
        assert!(matches!(
            input_error(InputError::Gone),
            BackendError::NotFound(_)
        ));
    }
}
