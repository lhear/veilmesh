// UTF-8 JSON envelopes for the native client interfaces. Configuration is parsed by the desktop parser.
use crate::{
    config::{self, Config, Room},
    ffi::Handle,
};
use serde_json::{json, Value};
use std::ffi::{c_char, CStr, CString};

fn response(f: impl FnOnce() -> anyhow::Result<Value>) -> *mut c_char {
    let message = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(Ok(value)) => json!({"value":value}),
        Ok(Err(e)) => json!({"error":format!("{e:#}")}),
        Err(_) => json!({"error":"native bridge error"}),
    };
    CString::new(message.to_string()).unwrap().into_raw()
}

#[cfg_attr(target_os = "android", export_name = "veilmesh_android_identity")]
#[cfg_attr(windows, export_name = "veilmesh_windows_identity")]
pub extern "C" fn profile_identity() -> *mut c_char {
    response(|| Ok(json!(config::new_identity()?)))
}
#[cfg_attr(target_os = "android", export_name = "veilmesh_android_config")]
#[cfg_attr(windows, export_name = "veilmesh_windows_config")]
pub unsafe extern "C" fn profile_config(raw: *const c_char, from_json: bool) -> *mut c_char {
    response(|| {
        anyhow::ensure!(!raw.is_null(), "missing configuration");
        let text = unsafe { CStr::from_ptr(raw) }.to_str()?;
        if from_json {
            let cfg: Config = serde_json::from_str(text)?;
            cfg.validate()?;
            Ok(json!(toml::to_string_pretty(&cfg)?))
        } else {
            Ok(serde_json::to_value(Config::parse(text)?)?)
        }
    })
}
// A null room exports the saved profile. Import returns the merged profile as JSON.
#[cfg_attr(target_os = "android", export_name = "veilmesh_android_room")]
#[cfg_attr(windows, export_name = "veilmesh_windows_room")]
pub unsafe extern "C" fn profile_room(local: *const c_char, room: *const c_char) -> *mut c_char {
    response(|| {
        anyhow::ensure!(!local.is_null(), "missing local profile");
        let local: Config = serde_json::from_slice(unsafe { CStr::from_ptr(local) }.to_bytes())?;
        if room.is_null() {
            Ok(json!(Room::export(&local)?))
        } else {
            let room = Room::parse(unsafe { CStr::from_ptr(room) }.to_str()?)?;
            Ok(serde_json::to_value(room.join(local.interface, None)?)?)
        }
    })
}
#[cfg_attr(target_os = "android", export_name = "veilmesh_android_status")]
#[cfg_attr(windows, export_name = "veilmesh_windows_status")]
pub unsafe extern "C" fn profile_status(handle: *const Handle) -> *mut c_char {
    response(|| {
        let h = unsafe { handle.as_ref() }.ok_or_else(|| anyhow::anyhow!("missing session"))?;
        let peer = h.status.1.borrow();
        Ok(
            json!({"signal":*h.status.0.borrow(),"endpoint":peer.endpoint.map(|p|p.to_string()),
            "key":config::encode(&peer.public_key),"sni":peer.sni,"peers":&*h.peers.borrow()}),
        )
    })
}
#[cfg_attr(target_os = "android", export_name = "veilmesh_android_free")]
#[cfg_attr(windows, export_name = "veilmesh_windows_free")]
pub unsafe extern "C" fn profile_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) });
    }
}
