use super::ui;
use async_io::Async;
use nix::sys::socket::{
    self, AddressFamily, MsgFlags, NetlinkAddr, SockFlag, SockProtocol, SockType,
};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::time::Duration;
use tokio::sync::watch;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Link {
    pub interface: String,
    pub ip_cidr: String,
    pub wireless: bool,
}

pub(super) async fn observe(tx: watch::Sender<Option<Link>>) {
    loop {
        // Bind before the snapshot. A full rescan also handles missed messages.
        let socket = route_socket();
        ui::publish(&tx, current());
        if let Ok(socket) = socket {
            loop {
                tokio::select! {
                    _ = tx.closed() => return,
                    result = changed(&socket) => {
                        if result.is_err() { break }
                        ui::publish(&tx, current());
                    }
                }
            }
        }
        // If a system denies netlink access, retain a low-rate fallback and retry.
        tokio::time::sleep(Duration::from_secs(30)).await;
        if tx.is_closed() {
            return;
        }
    }
}

fn route_socket() -> io::Result<Async<OwnedFd>> {
    let fd = socket::socket(
        AddressFamily::Netlink,
        SockType::Raw,
        SockFlag::SOCK_CLOEXEC | SockFlag::SOCK_NONBLOCK,
        SockProtocol::NetlinkRoute,
    )?;
    let groups =
        nix::libc::RTMGRP_LINK | nix::libc::RTMGRP_IPV4_IFADDR | nix::libc::RTMGRP_IPV4_ROUTE;
    socket::bind(fd.as_raw_fd(), &NetlinkAddr::new(0, groups as u32))?;
    Async::new_nonblocking(fd)
}

async fn changed(socket: &Async<OwnedFd>) -> io::Result<()> {
    // Each datagram invalidates the snapshot. Drain a burst before one rescan.
    socket
        .read_with(|fd| {
            for n in 0..64 {
                match socket::recv(fd.as_raw_fd(), &mut [0u8; 1], MsgFlags::MSG_TRUNC) {
                    Ok(_) => {}
                    Err(nix::errno::Errno::EAGAIN) if n > 0 => break,
                    Err(nix::errno::Errno::ENOBUFS) => break,
                    Err(err) => return Err(err.into()),
                }
            }
            Ok(())
        })
        .await
}

fn current() -> Option<Link> {
    let routes = fs::read_to_string("/proc/net/route").ok()?;
    let iface = best_route(&routes, is_virtual_interface)?;
    let wireless = ["wireless", "phy80211"]
        .iter()
        .any(|name| fs::metadata(format!("/sys/class/net/{iface}/{name}")).is_ok());
    Some(Link {
        interface: iface.to_owned(),
        ip_cidr: ipv4(iface).unwrap_or_else(|| "0.0.0.0/0".into()),
        wireless,
    })
}

fn ipv4(iface: &str) -> Option<String> {
    nix::ifaddrs::getifaddrs()
        .ok()?
        .filter(|entry| entry.interface_name == iface)
        .find_map(|entry| {
            let address = entry.address?.as_sockaddr_in()?.ip();
            let mask = entry.netmask?.as_sockaddr_in()?.ip();
            Some(format!("{address}/{}", u32::from(mask).count_ones()))
        })
}

fn best_route(routes: &str, exclude: impl Fn(&str) -> bool) -> Option<&str> {
    routes
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let iface = fields.next()?;
            let dest = fields.next()?;
            let flags = u32::from_str_radix(fields.nth(1)?, 16).ok()?;
            let metric = fields.nth(2)?.parse::<u32>().ok()?;
            let mask = fields.next()?;
            // A zero gateway alone also occurs on directly connected subnets.
            (dest == "00000000" && mask == "00000000" && flags & 1 != 0 && !exclude(iface))
                .then_some((iface, metric))
        })
        .min_by_key(|(_, metric)| *metric)
        .map(|(iface, _)| iface)
}

fn is_virtual_interface(iface: &str) -> bool {
    iface == "lo"
        || [
            "veth", "docker", "br-", "virbr", "cni", "lxc", "tun0", "tap",
        ]
        .iter()
        .any(|prefix| iface.starts_with(prefix))
        || fs::read_to_string(format!("/sys/class/net/{iface}/type")).is_ok_and(|s| s.trim() == "3")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_only_up_default_routes() {
        for (line, expected) in [
            ("eth0 00000000 0101A8C0 0003 0 0 100 00000000", true),
            ("eth0 0001A8C0 00000000 0001 0 0 0 00FFFFFF", false),
            ("eth0 00000000 0101A8C0 0002 0 0 100 00000000", false),
            ("eth0 00000000 00000000 0001 0 0 100 00000000", true),
            ("eth0 00000000", false),
        ] {
            assert_eq!(
                best_route(&format!("header\n{line}"), |_| false).is_some(),
                expected
            );
        }
    }

    #[test]
    fn picks_lowest_physical_metric() {
        let table = "header\ntun0 00000000 0 3 0 0 1 00000000\nwlan0 00000000 0 3 0 0 300 00000000\neth0 00000000 0 3 0 0 42 00000000";
        assert_eq!(best_route(table, |s| s == "tun0"), Some("eth0"));
    }
}
