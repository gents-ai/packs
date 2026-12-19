//! Background element actions (design §0.1: assist mode is strictly background).
//!
//! Every action re-reads the element's interfaces first and fails with
//! [`A11yError::Unsupported`] when the needed one is missing, so the daemon
//! can answer `failed: needs_pilot` (Chromium and Electron expose no
//! `EditableText`, verified in M0). None of these move the pointer, change
//! keyboard focus between windows or switch workspaces; `focus` only moves
//! focus *inside* the application.

use atspi::proxy::accessible::AccessibleProxy;
use atspi::proxy::action::ActionProxy;
use atspi::proxy::component::ComponentProxy;
use atspi::proxy::editable_text::EditableTextProxy;
use atspi::proxy::selection::SelectionProxy;
use atspi::proxy::text::TextProxy;
use atspi::proxy::value::ValueProxy;
use atspi::{CoordType, Interface, InterfaceSet, ScrollType, State};
use desktop_core::snapshot::ElementIdentity;

use crate::model::{self, NodeRef};
use crate::walk::{Node, WindowCtx};
use crate::{A11y, A11yError, Result};

/// Background action kinds, for feasibility checks without a D-Bus call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionKind {
    /// `press`: an activation action.
    Press,
    /// `check`: a toggle action.
    Toggle,
    /// `focus`: `Component.GrabFocus`.
    Focus,
    /// `scroll`: `Component.ScrollTo`.
    Scroll,
    /// `value`: `Value`.
    SetValue,
    /// `set` / `insert`: `EditableText`.
    EditText,
    /// `select`: `Selection` on the parent (not checkable from the node).
    Select,
}

impl Node {
    /// The interface `kind` needs that this node lacked at walk time, if any
    /// (`press` also needs an activation action). `select` is never refused
    /// here because it depends on the parent.
    pub fn missing_interface(&self, kind: ActionKind) -> Option<&'static str> {
        let need = |iface: Interface, name: &'static str| {
            (!self.interfaces.contains(iface)).then_some(name)
        };
        match kind {
            ActionKind::Press => need(Interface::Action, "Action").or_else(|| {
                model::press_action(&self.raw_actions)
                    .is_none()
                    .then_some("Action")
            }),
            ActionKind::Toggle => need(Interface::Action, "Action"),
            ActionKind::Focus | ActionKind::Scroll => need(Interface::Component, "Component"),
            ActionKind::SetValue => need(Interface::Value, "Value"),
            ActionKind::EditText => need(Interface::EditableText, "EditableText"),
            ActionKind::Select => None,
        }
    }
}

fn ok_or_rejected(ok: bool, op: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(A11yError::Rejected { op })
    }
}

impl A11y {
    async fn interfaces(&self, obj: &NodeRef) -> Result<InterfaceSet> {
        Ok(self
            .proxy::<AccessibleProxy<'static>>(obj)
            .await?
            .get_interfaces()
            .await?)
    }

    async fn require(&self, obj: &NodeRef, iface: Interface, name: &'static str) -> Result<()> {
        if self.interfaces(obj).await?.contains(iface) {
            Ok(())
        } else {
            Err(A11yError::Unsupported { iface: name })
        }
    }

    async fn action_names(&self, obj: &NodeRef) -> Result<(ActionProxy<'static>, Vec<String>)> {
        self.require(obj, Interface::Action, "Action").await?;
        let p = self.proxy::<ActionProxy<'static>>(obj).await?;
        let names = crate::walk::action_names(&p).await;
        Ok((p, names))
    }

    async fn run_action(&self, p: &ActionProxy<'static>, index: usize) -> Result<()> {
        let index = i32::try_from(index).map_err(|_| A11yError::Unsupported { iface: "Action" })?;
        ok_or_rejected(p.do_action(index).await?, "DoAction")
    }

    /// Activates the element: a `click`/`press`/`activate`/`jump`/… action,
    /// else the default (first) action. Returns the action name used.
    pub async fn press(&self, node: &Node) -> Result<String> {
        let (p, names) = self.action_names(&node.obj).await?;
        let i = model::press_action(&names).ok_or(A11yError::Unsupported { iface: "Action" })?;
        self.run_action(&p, i).await?;
        Ok(names[i].clone())
    }

    /// Toggles a check box, toggle button, radio or switch. Returns the action name used.
    pub async fn toggle(&self, node: &Node) -> Result<String> {
        let (p, names) = self.action_names(&node.obj).await?;
        let toggle_role = self
            .proxy::<AccessibleProxy<'static>>(&node.obj)
            .await?
            .get_role()
            .await
            .is_ok_and(model::is_toggle_role);
        let i = model::pick_action(&names, model::TOGGLE_ACTIONS)
            .or_else(|| toggle_role.then(|| model::press_action(&names)).flatten())
            .ok_or(A11yError::Unsupported {
                iface: "Action(toggle)",
            })?;
        self.run_action(&p, i).await?;
        Ok(names[i].clone())
    }

    /// `Component.GrabFocus`: focus inside the application only.
    pub async fn focus(&self, node: &Node) -> Result<()> {
        self.require(&node.obj, Interface::Component, "Component")
            .await?;
        let c = self.proxy::<ComponentProxy<'static>>(&node.obj).await?;
        ok_or_rejected(c.grab_focus().await?, "GrabFocus")
    }

    /// `EditableText.SetTextContents` (replace).
    pub async fn set_text(&self, node: &Node, text: &str) -> Result<()> {
        self.require(&node.obj, Interface::EditableText, "EditableText")
            .await?;
        let e = self.proxy::<EditableTextProxy<'static>>(&node.obj).await?;
        ok_or_rejected(e.set_text_contents(text).await?, "SetTextContents")
    }

    /// `EditableText.InsertText` at the caret (end of text when the caret is unknown).
    pub async fn insert_text(&self, node: &Node, text: &str) -> Result<()> {
        let ifaces = self.interfaces(&node.obj).await?;
        if !ifaces.contains(Interface::EditableText) {
            return Err(A11yError::Unsupported {
                iface: "EditableText",
            });
        }
        let mut pos = 0;
        if ifaces.contains(Interface::Text) {
            let t = self.proxy::<TextProxy<'static>>(&node.obj).await?;
            pos = match t.caret_offset().await {
                Ok(c) if c >= 0 => c,
                _ => t.character_count().await.unwrap_or(0),
            };
        }
        let e = self.proxy::<EditableTextProxy<'static>>(&node.obj).await?;
        // ATK/GTK take the length in bytes; -1 would also mean "whole string".
        let len = i32::try_from(text.len()).unwrap_or(-1);
        ok_or_rejected(e.insert_text(pos, text, len).await?, "InsertText")
    }

    /// `Value.CurrentValue = value`.
    pub async fn set_value(&self, node: &Node, value: f64) -> Result<()> {
        self.require(&node.obj, Interface::Value, "Value").await?;
        let v = self.proxy::<ValueProxy<'static>>(&node.obj).await?;
        Ok(v.set_current_value(value).await?)
    }

    /// `Selection.SelectChild(index)` on the element's parent.
    pub async fn select(&self, node: &Node) -> Result<()> {
        let acc = self.proxy::<AccessibleProxy<'static>>(&node.obj).await?;
        let parent = match &node.parent {
            Some(p) => p.clone(),
            None => NodeRef::from_object(&acc.parent().await?).ok_or(A11yError::NoParent)?,
        };
        self.require(&parent, Interface::Selection, "Selection")
            .await?;
        // Re-read the index: siblings may have changed since the walk.
        let index = match acc.get_index_in_parent().await {
            Ok(i) if i >= 0 => i,
            _ => node.index_in_parent.ok_or(A11yError::NoParent)?,
        };
        let s = self.proxy::<SelectionProxy<'static>>(&parent).await?;
        ok_or_rejected(s.select_child(index).await?, "SelectChild")
    }

    /// `Component.ScrollTo(anywhere)`: scrolls the element into view.
    pub async fn scroll_to(&self, node: &Node) -> Result<()> {
        self.require(&node.obj, Interface::Component, "Component")
            .await?;
        let c = self.proxy::<ComponentProxy<'static>>(&node.obj).await?;
        ok_or_rejected(c.scroll_to(ScrollType::Anywhere).await?, "ScrollTo")
    }

    /// Live identity of `node` for desktop-core's `verify_target`
    /// (role, name, focus state and desktop bounds re-read now; `window`
    /// gives the current `at`).
    pub async fn identity(&self, node: &Node, window: &WindowCtx) -> Result<ElementIdentity> {
        let acc = self.proxy::<AccessibleProxy<'static>>(&node.obj).await?;
        let (role, name, ifaces, states) = tokio::join!(
            acc.get_role(),
            acc.name(),
            acc.get_interfaces(),
            acc.get_state()
        );
        let extents = if ifaces?.contains(Interface::Component) {
            self.proxy::<ComponentProxy<'static>>(&node.obj)
                .await?
                .get_extents(CoordType::Window)
                .await?
        } else {
            (0, 0, 0, 0)
        };
        Ok(ElementIdentity {
            window_address: window.address.clone(),
            pid: window.pid,
            role: model::role_name(role?),
            name: name?,
            bounds: model::compose_bounds_scaled(window.at, extents, node.coord_scale),
            focused: states?.contains(State::Focused),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_core::ElementRef;

    fn node(ifaces: InterfaceSet, actions: &[&str]) -> Node {
        Node {
            id: ElementRef::new(1).unwrap(),
            obj: NodeRef::new(":1.1", "/a"),
            parent: None,
            index_in_parent: None,
            role: "push button".into(),
            name: "x".into(),
            raw_actions: actions.iter().map(|s| (*s).to_owned()).collect(),
            interfaces: ifaces,
            coord_scale: 1.0,
        }
    }

    #[test]
    fn missing_interfaces_from_the_walk() {
        let button = node(
            InterfaceSet::new(Interface::Accessible | Interface::Action | Interface::Component),
            &["click"],
        );
        assert_eq!(button.missing_interface(ActionKind::Press), None);
        assert_eq!(button.missing_interface(ActionKind::Focus), None);
        assert_eq!(
            button.missing_interface(ActionKind::EditText),
            Some("EditableText")
        );
        assert_eq!(
            button.missing_interface(ActionKind::SetValue),
            Some("Value")
        );
        assert_eq!(button.missing_interface(ActionKind::Select), None);
        // Chromium web fields: Text but no EditableText.
        let field = node(
            InterfaceSet::new(Interface::Accessible | Interface::Text | Interface::Component),
            &[],
        );
        assert_eq!(
            field.missing_interface(ActionKind::EditText),
            Some("EditableText")
        );
        assert_eq!(field.missing_interface(ActionKind::Press), Some("Action"));
        let menu_only = node(
            InterfaceSet::new(Interface::Accessible | Interface::Action),
            &["showcontextmenu"],
        );
        assert_eq!(
            menu_only.missing_interface(ActionKind::Press),
            Some("Action")
        );
    }
}
