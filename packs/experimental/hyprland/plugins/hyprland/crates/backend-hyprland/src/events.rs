//! The `.socket2.sock` event stream: `EVENT>>DATA` lines, parsed into
//! [`Event`], with automatic reconnect (Hyprland restarts change the
//! instance signature, so each reconnect re-runs discovery).
//!
//! Only the `v2` forms of events are structured (they carry addresses and ids);
//! the legacy forms Hyprland sends alongside them are kept as [`Event::Other`]
//! so consumers do not see duplicates.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::net::UnixStream;

use crate::ipc::Locator;
use crate::lua::Address;

/// One compositor event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The stream (re)connected; consumers should resync their state.
    Connected {
        /// Instance signature now followed.
        signature: String,
    },
    /// `openwindow>>ADDRESS,WORKSPACENAME,CLASS,TITLE`.
    OpenWindow {
        /// Window.
        address: Address,
        /// Workspace name.
        workspace: String,
        /// Class.
        class: String,
        /// Title.
        title: String,
    },
    /// `closewindow>>ADDRESS`.
    CloseWindow {
        /// Window.
        address: Address,
    },
    /// `activewindowv2>>ADDRESS` (empty when nothing is focused).
    ActiveWindow {
        /// Focused window, if any.
        address: Option<Address>,
    },
    /// `workspacev2>>ID,NAME`.
    Workspace {
        /// Id.
        id: i64,
        /// Name.
        name: String,
    },
    /// `activespecialv2>>ID,NAME,MONITOR` (id and name empty when closed).
    ActiveSpecial {
        /// Id, `None` when the special workspace was hidden.
        id: Option<i64>,
        /// Name (`special:x`), empty when hidden.
        name: String,
        /// Monitor.
        monitor: String,
    },
    /// `movewindowv2>>ADDRESS,WORKSPACEID,WORKSPACENAME`.
    MoveWindow {
        /// Window.
        address: Address,
        /// Workspace id.
        workspace_id: i64,
        /// Workspace name.
        workspace: String,
    },
    /// `windowtitlev2>>ADDRESS,TITLE`.
    WindowTitle {
        /// Window.
        address: Address,
        /// New title.
        title: String,
    },
    /// `monitoraddedv2>>ID,NAME,DESCRIPTION`.
    MonitorAdded {
        /// Id.
        id: i64,
        /// Connector name.
        name: String,
        /// Description.
        description: String,
    },
    /// `monitorremovedv2>>ID,NAME,DESCRIPTION`.
    MonitorRemoved {
        /// Id.
        id: i64,
        /// Connector name.
        name: String,
        /// Description.
        description: String,
    },
    /// `configreloaded>>`.
    ConfigReloaded,
    /// Any other (or malformed) event, kept verbatim.
    Other {
        /// Event name.
        name: String,
        /// Raw data.
        data: String,
    },
}

impl Event {
    /// Parses one line (without the trailing newline). Never fails: anything
    /// unrecognised or malformed becomes [`Event::Other`].
    pub fn parse(line: &str) -> Self {
        let (name, data) = line.split_once(">>").unwrap_or((line, ""));
        Self::parse_known(name, data).unwrap_or_else(|| Self::Other {
            name: name.to_owned(),
            data: data.to_owned(),
        })
    }

    fn parse_known(name: &str, data: &str) -> Option<Self> {
        let addr = |s: &str| Address::from_event(s).ok();
        let int = |s: &str| s.parse::<i64>().ok();
        Some(match name {
            "openwindow" => {
                let mut p = data.splitn(4, ',');
                Self::OpenWindow {
                    address: addr(p.next()?)?,
                    workspace: p.next()?.to_owned(),
                    class: p.next()?.to_owned(),
                    title: p.next().unwrap_or_default().to_owned(),
                }
            }
            "closewindow" => Self::CloseWindow {
                address: addr(data)?,
            },
            "activewindowv2" => Self::ActiveWindow {
                address: match data.trim_matches(',') {
                    "" => None,
                    a => Some(addr(a)?),
                },
            },
            "workspacev2" => {
                let (id, name) = data.split_once(',')?;
                Self::Workspace {
                    id: int(id)?,
                    name: name.to_owned(),
                }
            }
            "activespecialv2" => {
                let mut p = data.splitn(3, ',');
                let id = p.next()?;
                Self::ActiveSpecial {
                    id: if id.is_empty() { None } else { Some(int(id)?) },
                    name: p.next()?.to_owned(),
                    monitor: p.next().unwrap_or_default().to_owned(),
                }
            }
            "movewindowv2" => {
                let mut p = data.splitn(3, ',');
                Self::MoveWindow {
                    address: addr(p.next()?)?,
                    workspace_id: int(p.next()?)?,
                    workspace: p.next()?.to_owned(),
                }
            }
            "windowtitlev2" => {
                let (a, title) = data.split_once(',')?;
                Self::WindowTitle {
                    address: addr(a)?,
                    title: title.to_owned(),
                }
            }
            "monitoraddedv2" | "monitorremovedv2" => {
                let mut p = data.splitn(3, ',');
                let (id, mon) = (int(p.next()?)?, p.next()?.to_owned());
                let description = p.next().unwrap_or_default().to_owned();
                if name == "monitoraddedv2" {
                    Self::MonitorAdded {
                        id,
                        name: mon,
                        description,
                    }
                } else {
                    Self::MonitorRemoved {
                        id,
                        name: mon,
                        description,
                    }
                }
            }
            "configreloaded" => Self::ConfigReloaded,
            _ => return None,
        })
    }
}

/// Reconnecting reader over `.socket2.sock`.
pub struct EventStream {
    locator: Arc<Locator>,
    lines: Option<Lines<BufReader<UnixStream>>>,
    backoff: Duration,
    max_backoff: Duration,
}

impl EventStream {
    /// A stream that connects lazily on the first [`EventStream::next`].
    pub fn new(locator: Arc<Locator>) -> Self {
        Self {
            locator,
            lines: None,
            backoff: Duration::from_millis(250),
            max_backoff: Duration::from_secs(5),
        }
    }

    /// Overrides the reconnect backoff bounds (tests use short ones).
    pub fn with_backoff(mut self, initial: Duration, max: Duration) -> Self {
        self.backoff = initial;
        self.max_backoff = max;
        self
    }

    /// Next event. Waits (with exponential backoff) while Hyprland is away
    /// and emits [`Event::Connected`] after every (re)connect.
    pub async fn next(&mut self) -> Event {
        let mut delay = self.backoff;
        loop {
            if let Some(lines) = self.lines.as_mut() {
                match lines.next_line().await {
                    Ok(Some(line)) if line.is_empty() => continue,
                    Ok(Some(line)) => return Event::parse(&line),
                    // EOF or read error: the instance went away.
                    _ => {
                        self.lines = None;
                        self.locator.forget().await;
                    }
                }
            }
            match self.connect().await {
                Some(signature) => return Event::Connected { signature },
                None => {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(self.max_backoff);
                }
            }
        }
    }

    async fn connect(&mut self) -> Option<String> {
        let inst = self.locator.instance().await.ok()?;
        match UnixStream::connect(inst.event_socket()).await {
            Ok(s) => {
                self.lines = Some(BufReader::new(s).lines());
                Some(inst.signature)
            }
            Err(_) => {
                self.locator.forget().await;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::{EVENT_SOCKET, REQUEST_SOCKET};
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixListener;

    fn a(s: &str) -> Address {
        s.parse().unwrap()
    }

    #[test]
    fn parses_fixture_events() {
        let fixture = include_str!("../tests/fixtures/events.txt");
        let events: Vec<Event> = fixture.lines().map(Event::parse).collect();
        assert_eq!(
            events[0],
            Event::OpenWindow {
                address: a("0xaaab40df87b0"),
                workspace: "special:gents".into(),
                class: "org.gnome.Papers".into(),
                title: "Document, Viewer >> x".into()
            }
        );
        assert!(events.contains(&Event::CloseWindow {
            address: a("0xaaab40df87b0")
        }));
        assert!(events.contains(&Event::ActiveWindow { address: None }));
        assert!(events.contains(&Event::ActiveWindow {
            address: Some(a("0xaaab40d68810"))
        }));
        assert!(events.contains(&Event::Workspace {
            id: 4,
            name: "4".into()
        }));
        assert!(events.contains(&Event::ActiveSpecial {
            id: Some(-97),
            name: "special:gents".into(),
            monitor: "eDP-1".into()
        }));
        assert!(events.contains(&Event::ActiveSpecial {
            id: None,
            name: String::new(),
            monitor: "eDP-1".into()
        }));
        assert!(events.contains(&Event::MoveWindow {
            address: a("0xaaab40c4dd20"),
            workspace_id: -97,
            workspace: "special:gents".into()
        }));
        assert!(events.contains(&Event::WindowTitle {
            address: a("0xaaab40c4dd20"),
            title: "New Tab, with comma - Chromium".into()
        }));
        assert!(events.contains(&Event::MonitorAdded {
            id: 1,
            name: "HDMI-A-1".into(),
            description: "Dell Inc. U2720Q".into()
        }));
        assert!(events.contains(&Event::MonitorRemoved {
            id: 1,
            name: "HDMI-A-1".into(),
            description: "Dell Inc. U2720Q".into()
        }));
        assert!(events.contains(&Event::ConfigReloaded));
        // Legacy forms and unknown events are kept verbatim.
        assert!(events.contains(&Event::Other {
            name: "activewindow".into(),
            data: "foot,~/projects".into()
        }));
        assert!(events.contains(&Event::Other {
            name: "futureevent".into(),
            data: "a,b".into()
        }));
    }

    #[test]
    fn malformed_events_become_other() {
        for line in [
            "openwindow>>nothex,1,c,t",
            "closewindow>>",
            "workspacev2>>x,1",
            "garbage",
        ] {
            assert!(matches!(Event::parse(line), Event::Other { .. }), "{line}");
        }
    }

    #[tokio::test]
    async fn reconnects_after_the_socket_closes() {
        let rt = tempfile::tempdir().unwrap();
        let dir = rt.path().join("hypr/sig_a");
        std::fs::create_dir_all(&dir).unwrap();
        let _req = UnixListener::bind(dir.join(REQUEST_SOCKET)).unwrap();
        let ev = UnixListener::bind(dir.join(EVENT_SOCKET)).unwrap();
        let server = tokio::spawn(async move {
            for line in ["openwindow>>abc,1,foot,t\n", "closewindow>>abc\n"] {
                let (mut s, _) = ev.accept().await.unwrap();
                s.write_all(line.as_bytes()).await.unwrap();
                // Dropping the connection simulates a compositor restart.
            }
        });
        let locator = Arc::new(Locator::new(rt.path().to_path_buf()));
        let mut stream = EventStream::new(locator)
            .with_backoff(Duration::from_millis(5), Duration::from_millis(20));
        let connected = Event::Connected {
            signature: "sig_a".into(),
        };
        assert_eq!(stream.next().await, connected);
        assert!(matches!(stream.next().await, Event::OpenWindow { .. }));
        assert_eq!(stream.next().await, connected);
        assert_eq!(
            stream.next().await,
            Event::CloseWindow {
                address: a("0xabc")
            }
        );
        server.await.unwrap();
    }
}
