pub mod config;
pub mod device;
mod ffi;
pub mod mesh;
mod net;
mod packet;
#[cfg(any(target_os = "android", windows))]
mod profile_api;
mod signal;
mod socket;
mod tcp;
mod tls;

const PROTOCOL: &str = "veilmesh";
