// UTF-8 JSON envelopes for the native client interfaces. Configuration is parsed by the desktop parser.
use crate::{
    config::{self, Config},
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
            let toml = toml::to_string_pretty(&cfg)?;
            Config::parse(&toml)?;
            Ok(json!(toml))
        } else {
            Ok(serde_json::to_value(Config::parse(text)?)?)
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
