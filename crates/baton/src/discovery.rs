//! mDNS announce + browse (`_baton._udp.local.`).

use anyhow::Result;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::net::SocketAddr;
use tokio::sync::mpsc;

const SERVICE: &str = "_baton._udp.local.";

#[derive(Debug, Clone)]
pub struct Found {
    pub name: String,
    pub fingerprint: String,
    pub addrs: Vec<SocketAddr>,
    pub pairing: bool,
}

pub struct Discovery {
    daemon: ServiceDaemon,
    name: String,
    fingerprint: String,
    port: u16,
    registered: Option<String>,
}

impl Discovery {
    pub fn start(name: &str, fingerprint: &str, port: u16, tx: mpsc::UnboundedSender<Found>) -> Result<Self> {
        let daemon = ServiceDaemon::new()?;
        let rx = daemon.browse(SERVICE)?;
        let own = fingerprint.to_string();
        std::thread::Builder::new().name("baton-mdns".into()).spawn(move || {
            while let Ok(ev) = rx.recv() {
                if let ServiceEvent::ServiceResolved(info) = ev {
                    let Some(fp) = info.get_property_val_str("fp").map(str::to_string) else { continue };
                    if fp == own {
                        continue;
                    }
                    let name = info.get_property_val_str("name").unwrap_or("?").to_string();
                    let pairing = info.get_property_val_str("pair") == Some("1");
                    let port = info.get_port();
                    let mut addrs: Vec<SocketAddr> =
                        info.get_addresses().iter().map(|ip| SocketAddr::new(*ip, port)).collect();
                    addrs.sort_by_key(|a| !a.is_ipv4());
                    if tx.send(Found { name, fingerprint: fp, addrs, pairing }).is_err() {
                        break;
                    }
                }
            }
        })?;
        let mut d = Discovery { daemon, name: name.into(), fingerprint: fingerprint.into(), port, registered: None };
        d.announce(false)?;
        Ok(d)
    }

    /// (Re-)announce; `pairing` tells other machines we are waiting to pair.
    pub fn announce(&mut self, pairing: bool) -> Result<()> {
        if let Some(full) = self.registered.take() {
            let _ = self.daemon.unregister(&full);
        }
        let instance = format!("{}-{}", self.name, &self.fingerprint[..8]);
        let host = format!("{}.local.", self.name);
        let props = [
            ("fp", self.fingerprint.as_str()),
            ("name", self.name.as_str()),
            ("pair", if pairing { "1" } else { "0" }),
            ("v", "1"),
        ];
        let info = ServiceInfo::new(SERVICE, &instance, &host, "", self.port, &props[..])?.enable_addr_auto();
        self.registered = Some(info.get_fullname().to_string());
        self.daemon.register(info)?;
        Ok(())
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        if let Some(full) = self.registered.take() {
            let _ = self.daemon.unregister(&full);
        }
        let _ = self.daemon.shutdown();
    }
}
