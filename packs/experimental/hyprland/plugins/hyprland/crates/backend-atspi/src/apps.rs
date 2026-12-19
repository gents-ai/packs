//! Registered accessible applications.

use atspi::proxy::accessible::AccessibleProxy;
use atspi::proxy::application::ApplicationProxy;
use futures_util::future::join_all;

use crate::model::NodeRef;
use crate::{A11y, Result};

/// The registry's well-known name.
pub const REGISTRY_BUS: &str = "org.a11y.atspi.Registry";
/// The root accessible path (registry root and every application root).
pub const ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";

/// An application registered on the a11y bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    /// Unique bus name, e.g. `:1.42`.
    pub bus_name: String,
    /// Accessible name, e.g. `Papers` or `Chromium`.
    pub name: String,
    /// Process id of the bus connection (`GetConnectionUnixProcessID`).
    pub pid: Option<u32>,
    /// Toolkit, e.g. `GTK`, `Chromium`, `Qt`.
    pub toolkit: String,
    /// The application's root accessible.
    pub root: NodeRef,
}

impl A11y {
    /// Lists registered applications (concurrently).
    pub async fn apps(&self) -> Result<Vec<AppInfo>> {
        let registry = self
            .proxy::<AccessibleProxy<'static>>(&NodeRef::new(REGISTRY_BUS, ROOT_PATH))
            .await?;
        let roots: Vec<NodeRef> = registry
            .get_children()
            .await?
            .iter()
            .filter_map(NodeRef::from_object)
            .collect();
        let infos = join_all(roots.into_iter().map(|root| self.app_info(root))).await;
        Ok(infos.into_iter().flatten().collect())
    }

    async fn app_info(&self, root: NodeRef) -> Option<AppInfo> {
        let acc = self.proxy::<AccessibleProxy<'static>>(&root).await.ok()?;
        let app = self.proxy::<ApplicationProxy<'static>>(&root).await.ok()?;
        let dbus = zbus::fdo::DBusProxy::new(&self.conn).await.ok()?;
        let bus: zbus::names::BusName<'_> = root.bus.as_str().try_into().ok()?;
        let (name, toolkit, pid) = tokio::join!(
            acc.name(),
            app.toolkit_name(),
            dbus.get_connection_unix_process_id(bus)
        );
        // An app that died between listing and querying has no name; drop it.
        let name = name.ok()?;
        Some(AppInfo {
            bus_name: root.bus.clone(),
            name,
            pid: pid.ok(),
            toolkit: toolkit.unwrap_or_default(),
            root,
        })
    }
}
