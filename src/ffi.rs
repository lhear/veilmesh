use crate::{
    config::Config,
    device::{Platform, TunFactory},
    mesh::Mesh,
};
use anyhow::{anyhow, ensure, Context, Result};
use std::{
    ffi::{c_char, CStr},
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
    sync::mpsc,
    thread,
};
use tokio::sync::watch;

pub struct Handle {
    #[cfg(any(target_os = "android", windows))]
    pub(crate) status: (watch::Receiver<bool>, watch::Receiver<crate::signal::Peer>),
    #[cfg(any(windows, target_os = "android"))]
    pub(crate) peers: watch::Receiver<Vec<crate::mesh::PeerStatus>>,
    network_change: std::sync::Arc<tokio::sync::Notify>,
    stop: watch::Sender<bool>,
    worker: thread::JoinHandle<Result<()>>,
}

unsafe fn write_error(buf: *mut c_char, cap: usize, text: &str) {
    if cap == 0 || buf.is_null() {
        return;
    }
    let mut n = (cap - 1).min(text.len());
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    unsafe {
        ptr::copy_nonoverlapping(text.as_ptr(), buf.cast::<u8>(), n);
        *buf.add(n) = 0;
    }
}

fn start(config: &str, factory: Option<TunFactory>, ctx: usize) -> Result<Handle> {
    let cfg = Config::parse(config)?;
    ensure!(
        !cfg.interface.private_key.is_empty(),
        "FFI requires a persistent interface.private_key"
    );
    #[cfg(unix)]
    let platform = factory
        .map(|f| Platform::Managed(f, ctx))
        .unwrap_or_default();
    #[cfg(not(unix))]
    let platform = {
        let _ = ctx;
        ensure!(factory.is_none(), "host fd callback requires Unix");
        Platform::Desktop
    };
    let (stop, rx) = watch::channel(false);
    let (ready, started) = mpsc::sync_channel(1);
    #[cfg(any(windows, target_os = "android"))]
    let (list, peers) = watch::channel(Vec::new());
    let worker = thread::Builder::new()
        .name("veilmesh".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?;
            runtime.block_on(async move {
                let mesh = Mesh::open(cfg, platform)?;
                #[cfg(any(windows, target_os = "android"))]
                let mesh = mesh.with_directory(list);
                ready
                    .send((mesh.observe(), mesh.network_change()))
                    .map_err(|_| anyhow!("startup cancelled"))?;
                mesh.run(rx).await
            })
        })?;
    let status = started.recv();
    if status.is_err() {
        worker.join().map_err(|_| anyhow!("worker panicked"))??;
        anyhow::bail!("worker exited during startup");
    }
    let (status, network_change) = status?;
    #[cfg(not(any(target_os = "android", windows)))]
    let _ = status;
    Ok(Handle {
        network_change,
        #[cfg(any(target_os = "android", windows))]
        status,
        #[cfg(any(windows, target_os = "android"))]
        peers,
        stop,
        worker,
    })
}
/// Start a node. See include/veilmesh.h for buffer and callback lifetimes.
///
/// # Safety
/// config must be a valid C string. A non-null error buffer must be writable for cap bytes.
#[no_mangle]
pub unsafe extern "C" fn veilmesh_start(
    config: *const c_char,
    factory: Option<TunFactory>,
    ctx: usize,
    error: *mut c_char,
    cap: usize,
) -> *mut Handle {
    let result = catch_unwind(AssertUnwindSafe(|| {
        ensure!(!config.is_null(), "missing configuration");
        let toml = unsafe { CStr::from_ptr(config) }
            .to_str()
            .context("config requires UTF-8")?;
        start(toml, factory, ctx)
    }))
    .unwrap_or_else(|_| Err(anyhow!("panic during startup")));
    match result {
        Ok(h) => {
            unsafe { write_error(error, cap, "") };
            Box::into_raw(Box::new(h))
        }
        Err(e) => {
            unsafe { write_error(error, cap, &format!("{e:#}")) };
            ptr::null_mut()
        }
    }
}
/// # Safety
/// h must be a live handle, with no concurrent stop operation.
#[no_mangle]
pub unsafe extern "C" fn veilmesh_running(h: *const Handle) -> i32 {
    unsafe { h.as_ref() }.is_some_and(|h| !h.worker.is_finished()) as i32
}
/// # Safety
/// h must come from veilmesh_start and be consumed exactly once.
/// A non-null error buffer must be writable for cap bytes.
#[no_mangle]
pub unsafe extern "C" fn veilmesh_stop(h: *mut Handle, error: *mut c_char, cap: usize) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        ensure!(!h.is_null(), "missing handle");
        let handle = unsafe { Box::from_raw(h) };
        handle.stop.send_replace(true);
        handle
            .worker
            .join()
            .map_err(|_| anyhow!("worker panicked"))?
    }))
    .unwrap_or_else(|_| Err(anyhow!("panic during shutdown")));
    match result {
        Ok(()) => {
            unsafe { write_error(error, cap, "") };
            0
        }
        Err(e) => {
            unsafe { write_error(error, cap, &format!("{e:#}")) };
            -1
        }
    }
}

/// Recheck the default network while retaining local TCP state.
///
/// # Safety
/// The handle must be live and must not be stopped concurrently.
#[no_mangle]
pub unsafe extern "C" fn veilmesh_network_changed(h: *const Handle) {
    if let Some(handle) = unsafe { h.as_ref() } {
        handle.network_change.notify_one();
    }
}
