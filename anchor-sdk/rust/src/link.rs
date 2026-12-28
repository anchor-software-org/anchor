//! Works out which kind of link a connection uses from the network interface
//! that holds its local address.

use std::{fs, net::IpAddr, path::Path};

use crate::LinkKind;

/// Drivers for phones and tablets that share their connection over USB.
const USB_TETHER_DRIVERS: [&str; 4] = ["rndis_host", "cdc_ncm", "cdc_ether", "ipheth"];

/// `None` if the address isn't on a known interface, or is this computer's own.
pub(crate) fn link_kind(local: IpAddr) -> Option<LinkKind> {
    let local = local.to_canonical();
    if local.is_loopback() {
        return None;
    }
    let interface = if_addrs::get_if_addrs()
        .ok()?
        .into_iter()
        .find(|i| i.ip() == local)?;
    let sys = Path::new("/sys/class/net").join(&interface.name);
    let driver = fs::read_link(sys.join("device/driver")).ok();
    let driver = driver.as_deref().and_then(Path::file_name);
    let tunnel = sys.join("tun_flags").exists()
        || fs::read_to_string(sys.join("uevent")).is_ok_and(|e| e.contains("DEVTYPE=wireguard"));
    Some(classify(
        &interface.name,
        driver.and_then(|d| d.to_str()),
        tunnel,
    ))
}

fn classify(name: &str, driver: Option<&str>, tunnel: bool) -> LinkKind {
    if tunnel || name.starts_with("utun") {
        LinkKind::Overlay
    } else if driver.is_some_and(|d| USB_TETHER_DRIVERS.contains(&d)) {
        LinkKind::UsbTether
    } else {
        LinkKind::LanWifi
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interfaces_are_told_apart() {
        let usb = LinkKind::UsbTether;
        assert_eq!(classify("enp14s0u2u3", Some("rndis_host"), false), usb);
        assert_eq!(classify("usb0", Some("cdc_ncm"), false), usb);
        assert_eq!(classify("enxaabb", Some("ipheth"), false), usb);
        assert_eq!(classify("tailscale0", None, true), LinkKind::Overlay);
        assert_eq!(classify("utun4", None, false), LinkKind::Overlay);
        assert_eq!(classify("wlp4s0", Some("iwlwifi"), false), LinkKind::LanWifi);
        let usb_network_card = classify("enp0s20u1", Some("r8152"), false);
        assert_eq!(usb_network_card, LinkKind::LanWifi);
    }

    #[test]
    fn unknown_addresses_have_no_link() {
        assert_eq!(link_kind("127.0.0.1".parse().unwrap()), None);
        assert_eq!(link_kind("192.0.2.1".parse().unwrap()), None);
    }
}
