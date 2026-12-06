//! The address phones open. When the server listens on every interface it is the PC's LAN address, looked up
//! again on every use: a service that started before Wi-Fi or DHCP was up (cold boot, a Steam Deck waking from
//! sleep on another network) must not keep showing `127.0.0.1`.

use std::net::{IpAddr, UdpSocket};
use std::sync::Mutex;

/// The address other devices on the LAN reach this PC at (no packet is sent).
pub fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

fn http_url(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}/"),
        IpAddr::V4(v4) => format!("http://{v4}:{port}/"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicUrl {
    /// Always this address (a server bound to one address, tests).
    Fixed(String),
    /// The LAN address as it is now (a server bound to every interface), `127.0.0.1` while there is none.
    Lan { port: u16 },
}

impl PublicUrl {
    /// For a server listening on `bind`:`port`.
    pub fn for_bind(bind: IpAddr, port: u16) -> Self {
        if bind.is_unspecified() { Self::Lan { port } } else { Self::Fixed(http_url(bind, port)) }
    }

    pub fn get(&self) -> String {
        match self {
            Self::Fixed(u) => u.clone(),
            Self::Lan { port } => http_url(lan_ip().unwrap_or(IpAddr::from([127, 0, 0, 1])), *port),
        }
    }
}

impl From<String> for PublicUrl {
    fn from(u: String) -> Self {
        Self::Fixed(u)
    }
}

impl From<&str> for PublicUrl {
    fn from(u: &str) -> Self {
        Self::Fixed(u.to_string())
    }
}

/// The QR picture of the current address, drawn again only when the address changes.
#[derive(Default)]
pub struct QrCache(Mutex<Option<(String, String)>>);

impl QrCache {
    /// The SVG for `url` (empty if it can't be drawn).
    pub fn svg(&self, url: &str) -> String {
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((u, svg)) = c.as_ref()
            && u == url
        {
            return svg.clone();
        }
        let svg = qr_svg(url);
        *c = Some((url.to_string(), svg.clone()));
        svg
    }
}

fn qr_svg(url: &str) -> String {
    use qrcode::{QrCode, render::svg};
    match QrCode::new(url.as_bytes()) {
        Ok(code) => code
            .render::<svg::Color>()
            .min_dimensions(320, 320)
            .dark_color(svg::Color("#000000"))
            .light_color(svg::Color("#ffffff"))
            .quiet_zone(true)
            .build(),
        Err(e) => {
            tracing::warn!("QR code: {e}");
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_and_lan_addresses() {
        assert_eq!(PublicUrl::for_bind(IpAddr::from([192, 168, 1, 5]), 8791).get(), "http://192.168.1.5:8791/");
        let lan = PublicUrl::for_bind(IpAddr::from([0, 0, 0, 0]), 8791);
        assert_eq!(lan, PublicUrl::Lan { port: 8791 });
        // Whatever the network looks like now, it is an http address on that port.
        let u = lan.get();
        assert!(u.starts_with("http://") && u.ends_with(":8791/"), "{u}");
    }

    #[test]
    fn qr_is_drawn_again_only_for_a_new_address() {
        let c = QrCache::default();
        let a = c.svg("http://192.0.2.7:8791/");
        assert!(a.contains("<svg"));
        assert_eq!(c.svg("http://192.0.2.7:8791/"), a);
        assert_ne!(c.svg("http://192.0.2.8:8791/"), a);
    }
}
