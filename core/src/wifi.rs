//! What the Wi-Fi needs to know to connect.

use std::{fmt, net::Ipv4Addr};

#[derive(Clone, PartialEq, Eq)]
pub struct WifiConfig {
    pub ssid: String,
    /// Empty for an open network
    pub password: String,
    pub hostname: String,
    pub address: Address,
}

/// Leaves out the password, so it cannot end up in a log.
impl fmt::Debug for WifiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WifiConfig")
            .field("ssid", &self.ssid)
            .field("hostname", &self.hostname)
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Address {
    /// From the router
    Automatic,
    Fixed {
        ip: Ipv4Addr,
        /// Size of the network, 24 means 255.255.255.0
        prefix: u8,
        gateway: Option<Ipv4Addr>,
        dns: Option<Ipv4Addr>,
    },
}
