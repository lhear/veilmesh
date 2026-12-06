pub(crate) mod packets;
use crate::config::Interface;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use anyhow::Context;
use anyhow::Result;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use std::io;
use std::{collections::BTreeSet, net::IpAddr};
use tun_rs::AsyncDevice;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use route_manager::{Route, RouteManager};

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn duplicate_route_error(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::AlreadyExists
        || cfg!(windows) && error.raw_os_error() == Some(5010)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn route_exists(manager: &mut RouteManager, route: &Route, error: &io::Error) -> bool {
    if !duplicate_route_error(error) {
        return false;
    }
    manager
        .list()
        .is_ok_and(|routes| routes.iter().any(|existing| same_route(existing, route)))
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn same_route(existing: &Route, desired: &Route) -> bool {
    existing.destination() == desired.destination()
        && existing.prefix() == desired.prefix()
        && existing.if_index() == desired.if_index()
        && normalized_gateway(existing) == normalized_gateway(desired)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn normalized_gateway(route: &Route) -> IpAddr {
    route.gateway().unwrap_or(match route.destination() {
        IpAddr::V4(_) => IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
    })
}

pub type TunFactory = extern "C" fn(usize, *const std::ffi::c_char) -> i32;
#[derive(Clone, Copy, Default)]
pub enum Platform {
    #[default]
    Desktop,
    #[cfg(unix)]
    Managed(TunFactory, usize),
}
enum Routes {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    System { manager: RouteManager, index: u32 },
    #[cfg(unix)]
    Managed(TunFactory, usize),
}

pub struct Device {
    pub tun: AsyncDevice,
    #[cfg(target_os = "linux")]
    pub(crate) writes: Option<Box<packets::WriteBatch>>,
    routes: Routes,
    installed: BTreeSet<IpAddr>,
}

#[cfg(unix)]
fn build_managed(factory: TunFactory, ctx: usize, peers: &BTreeSet<IpAddr>) -> Result<AsyncDevice> {
    let routes = peers
        .iter()
        .map(IpAddr::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let routes = std::ffi::CString::new(routes)?;
    let fd = factory(ctx, routes.as_ptr());
    anyhow::ensure!(fd >= 0, "host could not establish TUN");
    // The C ABI transfers a fresh owned fd to the library for each successful callback.
    Ok(unsafe { AsyncDevice::from_fd(fd) }?)
}

#[cfg(windows)]
fn windows_tun_builder(address: IpAddr) -> tun_rs::DeviceBuilder {
    use sha2::{Digest, Sha256};

    // Keep the Wintun GUID stable across reconnects so Windows can reuse its network profile.
    let hash = Sha256::new().chain_update(b"veilmesh/wintun/");
    let hash = match address {
        IpAddr::V4(ip) => hash.chain_update(ip.octets()),
        IpAddr::V6(ip) => hash.chain_update(ip.octets()),
    }
    .finalize();
    let mut guid = [0; 16];
    guid.copy_from_slice(&hash[..16]);
    guid[6] = (guid[6] & 0x0f) | 0x80;
    guid[8] = (guid[8] & 0x3f) | 0x80;
    tun_rs::DeviceBuilder::new()
        .name(format!(
            "Veilmesh {}",
            address.to_string().replace(':', "-")
        ))
        .device_guid(u128::from_be_bytes(guid))
}

impl Device {
    pub fn open(cfg: &Interface, platform: Platform) -> Result<Self> {
        let installed = BTreeSet::new();
        let (tun, routes) = match platform {
            #[cfg(unix)]
            Platform::Managed(f, ctx) => {
                (build_managed(f, ctx, &installed)?, Routes::Managed(f, ctx))
            }
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            Platform::Desktop => {
                let address = cfg.address.addr();
                #[cfg(windows)]
                let tun = windows_tun_builder(address).build_async();
                #[cfg(not(windows))]
                let builder = || {
                    let b = tun_rs::DeviceBuilder::new().mtu(cfg.mtu);
                    #[cfg(target_os = "macos")]
                    let b = b.associate_route(false);
                    match address {
                        IpAddr::V4(a) => b.ipv4(a, 32, None),
                        IpAddr::V6(a) => b.ipv6(a, 128),
                    }
                };
                #[cfg(target_os = "macos")]
                let tun = builder().build_async();
                #[cfg(target_os = "linux")]
                let tun = builder().offload(true).build_async().or_else(|e| {
                    tracing::debug!(%e, "retrying TUN creation without offload");
                    builder().build_async()
                });
                let tun =
                    tun.context("create TUN (administrator/root or CAP_NET_ADMIN required)")?;
                #[cfg(windows)]
                {
                    // Acquire the Wintun session before changing a potentially shared adapter.
                    tun.set_mtu(cfg.mtu)?;
                    match address {
                        IpAddr::V4(a) => tun.set_network_address(a, 32, None)?,
                        IpAddr::V6(a) => tun.add_address_v6(a, 128)?,
                    }
                }
                let index = tun.if_index()?;
                tracing::info!(interface=%tun.name()?, %address, "TUN up");
                (
                    tun,
                    Routes::System {
                        manager: RouteManager::new()?,
                        index,
                    },
                )
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            Platform::Desktop => {
                let _ = cfg;
                anyhow::bail!("this platform requires a host TUN callback")
            }
        };
        Ok(Self {
            #[cfg(target_os = "linux")]
            writes: tun.tcp_gso().then(Box::default),
            tun,
            routes,
            installed,
        })
    }
    pub(crate) fn has_route(&self, ip: &IpAddr) -> bool {
        self.installed.contains(ip)
    }

    pub fn sync(&mut self, desired: BTreeSet<IpAddr>) -> Result<()> {
        if self.installed == desired {
            return Ok(());
        }
        match &mut self.routes {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            Routes::System { manager, index } => {
                let route = |ip: IpAddr| {
                    Route::new(ip, if ip.is_ipv4() { 32 } else { 128 }).with_if_index(*index)
                };
                let mut error = None;
                for ip in self
                    .installed
                    .difference(&desired)
                    .copied()
                    .collect::<Vec<_>>()
                {
                    match manager.delete(&route(ip)) {
                        Ok(()) => {
                            self.installed.remove(&ip);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            self.installed.remove(&ip);
                        }
                        Err(e) => {
                            error = Some(
                                anyhow::Error::new(e).context(format!("remove route to {ip}")),
                            );
                        }
                    }
                }
                for ip in desired
                    .difference(&self.installed)
                    .copied()
                    .collect::<Vec<_>>()
                {
                    match manager.add(&route(ip)) {
                        Ok(()) => {
                            self.installed.insert(ip);
                        }
                        Err(e) if route_exists(manager, &route(ip), &e) => {
                            // Windows keeps Wintun adapters after a process crash. Adopt an
                            // identical host route left on that adapter, then clean it on drop.
                            self.installed.insert(ip);
                        }
                        Err(e) => {
                            error =
                                Some(anyhow::Error::new(e).context(format!("add route to {ip}")));
                        }
                    }
                }
                if let Some(e) = error {
                    return Err(e);
                }
            }
            #[cfg(unix)]
            Routes::Managed(f, ctx) => {
                self.tun = build_managed(*f, *ctx, &desired)?;
                self.installed = desired;
            }
        }
        Ok(())
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;

    #[test]
    fn duplicate_routes_are_only_recoverable_on_the_same_interface() {
        assert!(duplicate_route_error(&io::Error::from(
            io::ErrorKind::AlreadyExists
        )));
        assert!(!duplicate_route_error(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
        #[cfg(windows)]
        assert!(duplicate_route_error(&io::Error::from_raw_os_error(5010)));

        let desired = Route::new("10.0.0.2".parse().unwrap(), 32).with_if_index(3);
        assert!(same_route(&desired, &desired));
        assert!(!same_route(
            &Route::new(desired.destination(), desired.prefix()).with_if_index(4),
            &desired
        ));
        assert!(same_route(
            &Route::new(desired.destination(), desired.prefix())
                .with_if_index(3)
                .with_gateway(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)),
            &desired
        ));
        assert!(!same_route(
            &Route::new(desired.destination(), desired.prefix())
                .with_if_index(3)
                .with_gateway("10.0.0.1".parse().unwrap()),
            &desired
        ));
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if matches!(self.routes, Routes::System { .. }) {
            if let Err(e) = self.sync(BTreeSet::new()) {
                tracing::warn!("route cleanup: {e:#}");
            }
        }
    }
}
