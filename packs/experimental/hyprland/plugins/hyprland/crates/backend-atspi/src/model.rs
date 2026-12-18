//! Pure mapping from raw AT-SPI data to desktop-core's element model:
//! coordinates, states, grammar verbs, values, masking and inclusion rules.

use atspi::{Interface, InterfaceSet, Role, State, StateSet};
use desktop_core::Rect;
use desktop_core::protocol::MASK;

/// An owned reference to an accessible object: unique bus name plus object path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeRef {
    /// Unique bus name on the a11y bus, e.g. `:1.42`.
    pub bus: String,
    /// Object path, e.g. `/org/a11y/atspi/accessible/123`.
    pub path: String,
}

impl NodeRef {
    /// Builds a reference.
    pub fn new(bus: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            bus: bus.into(),
            path: path.into(),
        }
    }

    /// Converts an `ObjectRefOwned`; `None` for the null reference.
    pub fn from_object(o: &atspi::ObjectRefOwned) -> Option<Self> {
        if o.is_null() {
            return None;
        }
        Some(Self::new(o.name_as_str()?, o.path_as_str()))
    }
}

impl std::fmt::Display for NodeRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.bus, self.path)
    }
}

/// Desktop bounds of a node: Hyprland window `at` plus `CoordType::Window` extents.
///
/// `CoordType::Screen` is meaningless on Wayland (clients do not know where
/// their surface is), so the compositor's window position is the only anchor.
/// Negative sizes (seen from some toolkits for unrealised widgets) become 0.
pub fn compose_bounds(window_at: (i32, i32), extents: (i32, i32, i32, i32)) -> Rect {
    let (x, y, w, h) = extents;
    Rect::new(
        window_at.0.saturating_add(x),
        window_at.1.saturating_add(y),
        u32::try_from(w).unwrap_or(0),
        u32::try_from(h).unwrap_or(0),
    )
}

/// Desktop bounds for extents reported in device pixels (`scale` > 1), see
/// [`device_pixel_scale`]: window-relative extents are divided by `scale` first.
pub fn compose_bounds_scaled(
    window_at: (i32, i32),
    extents: (i32, i32, i32, i32),
    scale: f64,
) -> Rect {
    if !(scale.is_finite() && scale > 1.0) {
        return compose_bounds(window_at, extents);
    }
    // Rounded and clamped, so the casts cannot overflow.
    let f = |v: i32| {
        (f64::from(v) / scale)
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    };
    let (x, y, w, h) = extents;
    compose_bounds(window_at, (f(x), f(y), f(w), f(h)))
}

/// Detects a web document whose extents are in device pixels.
///
/// Chromium on Wayland with fractional scaling reports `CoordType::Window`
/// extents of web content (`document web` and below) in **device** pixels
/// while its own UI uses logical pixels (seen live at scale 1.6: a document
/// of 1250×1431 inside its 781×894 container). The document normally fills
/// its container, so a uniform ratio between the two (1.05..=4, width and
/// height agreeing within 1 %) is taken as the scale; `None` otherwise.
pub fn device_pixel_scale(
    role: Role,
    extents: (i32, i32, i32, i32),
    parent: (i32, i32, i32, i32),
) -> Option<f64> {
    if role != Role::DocumentWeb {
        return None;
    }
    let (w, h, pw, ph) = (
        f64::from(extents.2),
        f64::from(extents.3),
        f64::from(parent.2),
        f64::from(parent.3),
    );
    if pw < 16.0 || ph < 16.0 {
        return None;
    }
    let (rw, rh) = (w / pw, h / ph);
    ((1.05..=4.0).contains(&rw) && (rw - rh).abs() <= rw * 0.01).then_some(rw)
}

/// States worth showing to the model, in output order. `showing`/`visible`
/// are implied by being listed and `enabled`/`sensitive` by the absence of
/// `disabled`, so they are omitted to save tokens.
const REPORTED_STATES: &[State] = &[
    State::Focused,
    State::Focusable,
    State::Editable,
    State::ReadOnly,
    State::MultiLine,
    State::Checked,
    State::Indeterminate,
    State::Pressed,
    State::Selected,
    State::Expanded,
    State::Collapsed,
    State::HasPopup,
    State::Required,
    State::InvalidEntry,
    State::Modal,
    State::Busy,
];

/// State names for an element (atspi spelling), plus a synthetic `disabled`.
pub fn state_names(states: StateSet) -> Vec<String> {
    let mut out: Vec<String> = REPORTED_STATES
        .iter()
        .filter(|s| states.contains(**s))
        .map(|s| s.to_static_str().to_owned())
        .collect();
    if !states.contains(State::Enabled) && !states.contains(State::Sensitive) {
        out.push("disabled".into());
    }
    out
}

/// Role name as used in elements and identities, e.g. `push button`.
pub fn role_name(role: Role) -> String {
    role.name().to_owned()
}

/// Roles whose default action toggles a state.
pub fn is_toggle_role(role: Role) -> bool {
    matches!(
        role,
        Role::CheckBox
            | Role::CheckMenuItem
            | Role::RadioButton
            | Role::RadioMenuItem
            | Role::ToggleButton
    )
}

/// Action names that mean "activate", most preferred first (GTK `Click`,
/// Chromium `press`/`click`/`jump`/…, Qt `Press`).
pub const PRESS_ACTIONS: &[&str] = &[
    "click",
    "press",
    "activate",
    "jump",
    "open",
    "invoke",
    "select",
    "toggle",
    "check",
    "uncheck",
    "clickancestor",
];
/// Action names that mean "toggle", most preferred first.
pub const TOGGLE_ACTIONS: &[&str] = &["toggle", "check", "uncheck", "switch"];

/// Index of the first action whose name matches `preferred` (case-insensitive, in preference order).
pub fn pick_action(names: &[String], preferred: &[&str]) -> Option<usize> {
    preferred
        .iter()
        .find_map(|p| names.iter().position(|n| n.trim().eq_ignore_ascii_case(p)))
}

/// Actions that are not an activation: empty names, Chromium's `doDefault`
/// (no default verb) and context-menu actions, and GTK's namespaced context
/// actions such as `clipboard.copy` or `win.close`.
pub fn is_context_action(name: &str) -> bool {
    let n = name.trim().to_lowercase();
    n.is_empty()
        || n.contains('.')
        || ["dodefault", "showcontextmenu", "contextmenu", "menu"].contains(&n.as_str())
}

/// Index of the action `press` runs: a preferred name, else the default
/// (first) action unless it is a context action.
pub fn press_action(names: &[String]) -> Option<usize> {
    pick_action(names, PRESS_ACTIONS)
        .or_else(|| names.first().filter(|n| !is_context_action(n)).map(|_| 0))
}

/// Grammar verbs (`act.lines`) that make sense for an element.
pub fn verbs(
    role: Role,
    states: StateSet,
    ifaces: InterfaceSet,
    actions: &[String],
    parent_selectable: bool,
) -> Vec<String> {
    let mut v = Vec::new();
    let pressable = press_action(actions).is_some();
    if pressable {
        v.push("press");
    }
    if (is_toggle_role(role) && pressable) || pick_action(actions, TOGGLE_ACTIONS).is_some() {
        v.push("check");
    }
    if states.contains(State::Focusable) {
        v.push("focus");
    }
    if ifaces.contains(Interface::EditableText) {
        v.push("set");
        v.push("insert");
    }
    if ifaces.contains(Interface::Value) {
        v.push("value");
    }
    if parent_selectable && states.contains(State::Selectable) {
        v.push("select");
    }
    v.into_iter().map(str::to_owned).collect()
}

/// Whether a text value is worth reading: editable text fields and text-ish roles.
pub fn wants_text_value(role: Role, states: StateSet, ifaces: InterfaceSet) -> bool {
    ifaces.contains(Interface::Text)
        && (states.contains(State::Editable)
            || ifaces.contains(Interface::EditableText)
            || matches!(
                role,
                Role::Entry | Role::PasswordText | Role::SpinButton | Role::ComboBox
            ))
}

/// Maximum characters of a text value.
pub const MAX_VALUE_CHARS: i32 = 256;

/// Formats a `Value.CurrentValue`.
pub fn format_number(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{v:.0}")
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Never read secrets: values of password roles are masked without fetching.
pub fn must_mask_without_reading(role: Role) -> bool {
    role == Role::PasswordText
}

/// Placeholder value for a masked field.
pub fn mask() -> String {
    MASK.to_owned()
}

/// Whether a node goes into the element table when structural nodes are skipped:
/// it has a name, a value or something to act on.
pub fn is_interesting(name: &str, value: Option<&str>, verbs: &[String]) -> bool {
    !name.trim().is_empty() || value.is_some_and(|v| !v.is_empty()) || !verbs.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_core::protocol::{Element, ElementRef};

    #[test]
    fn bounds_are_window_at_plus_window_extents() {
        assert_eq!(
            compose_bounds((363, 238), (811, 6, 34, 34)),
            Rect::new(1174, 244, 34, 34)
        );
        assert_eq!(
            compose_bounds((-10, 5), (0, 0, -1, 20)),
            Rect::new(-10, 5, 0, 20)
        );
        assert_eq!(compose_bounds((i32::MAX, 0), (5, 0, 1, 1)).x, i32::MAX);
    }

    #[test]
    fn chromium_device_pixel_documents_are_detected_and_scaled() {
        // Live values (scale 1.6): document 1250x1431 inside its 781x894 container.
        let s =
            device_pixel_scale(Role::DocumentWeb, (0, 139, 1250, 1431), (0, 87, 781, 894)).unwrap();
        assert!((s - 1.6).abs() < 0.01, "{s}");
        // "Send" button at window-relative device pixels (659, 192, 76, 35).
        assert_eq!(
            compose_bounds_scaled((807, 47), (659, 192, 76, 35), s),
            Rect::new(1219, 167, 47, 22)
        );
        // Logical documents and other roles are left alone.
        assert_eq!(
            device_pixel_scale(Role::DocumentWeb, (0, 87, 781, 894), (0, 87, 781, 894)),
            None
        );
        assert_eq!(
            device_pixel_scale(Role::Panel, (0, 0, 1250, 1431), (0, 0, 781, 894)),
            None
        );
        // Non-uniform ratios are not a scale.
        assert_eq!(
            device_pixel_scale(Role::DocumentWeb, (0, 0, 1250, 900), (0, 0, 781, 894)),
            None
        );
        assert_eq!(
            compose_bounds_scaled((1, 2), (3, 4, 5, 6), 1.0),
            Rect::new(4, 6, 5, 6)
        );
    }

    #[test]
    fn states_are_curated() {
        let s = StateSet::new(
            State::Enabled | State::Sensitive | State::Showing | State::Visible | State::Focusable,
        );
        assert_eq!(state_names(s), vec!["focusable"]);
        let s = StateSet::new(State::Showing | State::Checked);
        assert_eq!(state_names(s), vec!["checked", "disabled"]);
    }

    #[test]
    fn press_prefers_known_names_then_default() {
        let names = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(press_action(&names(&["showMenu", "Press"])), Some(1));
        assert_eq!(press_action(&names(&["activate", "click"])), Some(1));
        assert_eq!(press_action(&names(&["custom"])), Some(0));
        assert_eq!(press_action(&[]), None);
        // GTK label context actions and Chromium containers are not pressable.
        assert_eq!(
            press_action(&names(&["clipboard.copy", "menu.popup"])),
            None
        );
        assert_eq!(
            press_action(&names(&["doDefault", "showContextMenu"])),
            None
        );
        assert_eq!(press_action(&names(&["", ""])), None);
        assert_eq!(press_action(&names(&["showContextMenu", "press"])), Some(1));
        assert_eq!(
            pick_action(&names(&["click", "toggle"]), TOGGLE_ACTIONS),
            Some(1)
        );
    }

    #[test]
    fn verbs_follow_interfaces() {
        let acts = vec!["click".to_owned()];
        let focusable = StateSet::new(State::Focusable);
        assert_eq!(
            verbs(
                Role::Button,
                focusable,
                InterfaceSet::new(Interface::Action),
                &acts,
                false
            ),
            vec!["press", "focus"]
        );
        assert_eq!(
            verbs(
                Role::CheckBox,
                StateSet::empty(),
                InterfaceSet::new(Interface::Action),
                &acts,
                false
            ),
            vec!["press", "check"]
        );
        let editable = InterfaceSet::new(Interface::Text | Interface::EditableText);
        assert_eq!(
            verbs(Role::Entry, StateSet::empty(), editable, &[], false),
            vec!["set", "insert"]
        );
        // Chromium entries: Text without EditableText, so no set/insert (needs pilot).
        assert!(
            verbs(
                Role::Entry,
                focusable,
                InterfaceSet::new(Interface::Text),
                &[],
                false
            ) == vec!["focus"]
        );
        assert_eq!(
            verbs(
                Role::ListItem,
                StateSet::new(State::Selectable),
                InterfaceSet::empty(),
                &[],
                true
            ),
            vec!["select"]
        );
    }

    #[test]
    fn numbers_format_compactly() {
        assert_eq!(format_number(42.0), "42");
        assert_eq!(format_number(0.5), "0.5");
        assert_eq!(format_number(1.0 / 3.0), "0.3333");
        assert_eq!(format_number(f64::NAN), "NaN");
    }

    #[test]
    fn text_values_only_for_fields() {
        let text = InterfaceSet::new(Interface::Text);
        assert!(!wants_text_value(Role::Label, StateSet::empty(), text));
        assert!(wants_text_value(Role::Entry, StateSet::empty(), text));
        assert!(wants_text_value(
            Role::Section,
            StateSet::new(State::Editable),
            text
        ));
        assert!(!wants_text_value(
            Role::Entry,
            StateSet::empty(),
            InterfaceSet::empty()
        ));
    }

    fn element(role: Role, name: &str, value: &str) -> Element {
        Element {
            id: ElementRef::new(1).unwrap(),
            role: role_name(role),
            name: name.into(),
            value: Some(value.into()),
            states: vec![],
            bounds: Rect::default(),
            actions: vec![],
        }
    }

    #[test]
    fn masking_uses_desktop_core_rules() {
        assert!(must_mask_without_reading(Role::PasswordText));
        assert_eq!(role_name(Role::PasswordText), "password text");
        let mut e = element(Role::PasswordText, "Account", "hunter2");
        e.mask_sensitive();
        assert_eq!(e.value.as_deref(), Some(MASK));
        let mut e = element(Role::Entry, "One-time PIN", "123456");
        e.mask_sensitive();
        assert_eq!(e.value.as_deref(), Some(MASK));
        let mut e = element(Role::Entry, "Search", "rust");
        e.mask_sensitive();
        assert_eq!(e.value.as_deref(), Some("rust"));
    }

    #[test]
    fn structural_nodes_are_skipped() {
        assert!(!is_interesting("", None, &[]));
        assert!(!is_interesting("  ", Some(""), &[]));
        assert!(is_interesting("Main Menu", None, &[]));
        assert!(is_interesting("", Some("x"), &[]));
        assert!(is_interesting("", None, &["focus".into()]));
    }
}
