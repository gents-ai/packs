//! AT-SPI2 backend of `gents-desktop` (design §8, M4 observe half).
//!
//! - [`A11y`]: one connection to the accessibility bus plus the session bus
//!   (for `org.a11y.Status`). Cheap to clone; all methods are async (tokio).
//! - [`apps`](A11y::apps): registered applications with their pid.
//! - [`frame`]: matching a compositor window to its top-level accessible.
//! - [`walk`]: a bounded, moderately parallel tree walk producing
//!   desktop-core [`Element`](desktop_core::protocol::Element)s in desktop
//!   coordinates, with a `#N` → object map for later actions.
//! - [`actions`]: background element actions with typed `Unsupported` errors.
//! - [`inspect`]: read-only prompt context (the focused text line, selected items).
//! - [`model`]: the pure mapping rules (coordinates, states, verbs, masking).
//!
//! The crate uses the a11y bus daemon only (no `p2p` feature).

pub mod actions;
pub mod apps;
pub mod frame;
pub mod inspect;
pub mod model;
pub mod walk;

use thiserror::Error;
use zbus::proxy::CacheProperties;

pub use actions::ActionKind;
pub use apps::AppInfo;
pub use frame::{FrameCandidate, FrameMatch, MatchReason, WindowHint};
pub use model::NodeRef;
pub use walk::{Node, Walk, WalkOpts, WalkStats, WindowCtx};

/// AT-SPI failure.
#[derive(Debug, Error)]
pub enum A11yError {
    /// AT-SPI library error (bus discovery, null references).
    #[error("AT-SPI: {0}")]
    Atspi(#[from] atspi::AtspiError),
    /// D-Bus call failed (application gone, method unknown, ...).
    #[error("D-Bus: {0}")]
    Dbus(#[from] zbus::Error),
    /// D-Bus daemon call failed.
    #[error("D-Bus: {0}")]
    Fdo(#[from] zbus::fdo::Error),
    /// The element lacks the interface the action needs. The daemon answers
    /// `failed: needs_pilot` for these (e.g. Chromium has no `EditableText`).
    #[error("element does not support {iface}")]
    Unsupported {
        /// Missing interface (or action kind), e.g. `EditableText`.
        iface: &'static str,
    },
    /// The application returned `false` for the request.
    #[error("the application refused {op}")]
    Rejected {
        /// Operation, e.g. `DoAction`.
        op: &'static str,
    },
    /// The element has no parent (needed for `select`).
    #[error("element has no parent")]
    NoParent,
    /// The walk did not reach the frame.
    #[error("frame {0} is not accessible")]
    FrameUnavailable(String),
}

impl A11yError {
    /// True when the only way to do this is pilot input.
    pub fn needs_pilot(&self) -> bool {
        matches!(self, Self::Unsupported { .. })
    }
}

/// Result alias.
pub type Result<T, E = A11yError> = std::result::Result<T, E>;

/// Connection to the accessibility bus.
#[derive(Debug, Clone)]
pub struct A11y {
    conn: zbus::Connection,
    session: zbus::Connection,
}

impl A11y {
    /// Connects to the session bus and, through `org.a11y.Bus.GetAddress`, to the a11y bus.
    pub async fn connect() -> Result<Self> {
        let a11y = atspi::AccessibilityConnection::new().await?;
        let session = zbus::Connection::session().await?;
        Ok(Self {
            conn: a11y.connection().clone(),
            session,
        })
    }

    /// The a11y bus connection.
    pub fn connection(&self) -> &zbus::Connection {
        &self.conn
    }

    async fn status(&self) -> Result<atspi::proxy::bus::StatusProxy<'static>> {
        Ok(atspi::proxy::bus::StatusProxy::builder(&self.session)
            .cache_properties(CacheProperties::No)
            .build()
            .await?)
    }

    /// `org.a11y.Status.IsEnabled`: whether toolkits expose their trees.
    pub async fn is_enabled(&self) -> Result<bool> {
        Ok(self.status().await?.is_enabled().await?)
    }

    /// Sets `org.a11y.Status.IsEnabled`. Only apps started afterwards register.
    pub async fn set_enabled(&self, enabled: bool) -> Result<()> {
        Ok(self.status().await?.set_is_enabled(enabled).await?)
    }

    /// Builds an uncached proxy of type `T` for `node`.
    pub(crate) async fn proxy<T>(&self, node: &NodeRef) -> Result<T>
    where
        T: From<zbus::Proxy<'static>> + zbus::proxy::Defaults,
    {
        Ok(zbus::proxy::Builder::<T>::new(&self.conn)
            .destination(node.bus.clone())?
            .path(node.path.clone())?
            .cache_properties(CacheProperties::No)
            .build()
            .await?)
    }
}

/// Compile-time check that the async API can be `tokio::spawn`ed.
#[cfg(test)]
#[allow(dead_code)]
fn futures_are_send(a: &A11y, n: &NodeRef, node: &Node, w: &WindowCtx, o: &WalkOpts) {
    fn is_send<T: Send>(_: &T) {}
    is_send(&a.apps());
    is_send(&a.find_frame(&WindowHint::default()));
    is_send(&a.walk(n, w, o));
    is_send(&a.press(node));
    is_send(&a.set_text(node, ""));
    is_send(&a.select(node));
    is_send(&a.identity(node, w));
}
