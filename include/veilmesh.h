#ifndef VEILMESH_H
#define VEILMESH_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct veilmesh_handle veilmesh_handle;
/* Called serially on the worker thread, first with an empty list, then on route changes.
 * peers contains newline-separated IP literals; add each as /32 or /128.
 * Return a fresh, owned TUN fd (e.g. VpnService's detachFd()), or -1 on error.
 * The library closes every accepted fd. The string is valid only inside the call.
 * Keep context and callback valid until stop returns. Never call stop inside the callback. */
typedef int32_t (*veilmesh_tun_factory)(uintptr_t context, const char *peers);
/* UTF-8 TOML, explicit base64url P-384 PKCS#8 key. NULL factory selects native desktop TUN management.
 * Returns NULL on local startup failure. Broker connectivity is asynchronous.
 * error may be NULL; otherwise supply its writable capacity (includes NUL). */
veilmesh_handle *veilmesh_start(const char *config, veilmesh_tun_factory factory,
                              uintptr_t context, char *error, size_t capacity);
/* Notify a live node after a default-network change. May coalesce repeated notifications. */
void veilmesh_network_changed(const veilmesh_handle *handle);
int32_t veilmesh_running(const veilmesh_handle *handle);
/* Signals shutdown, joins the worker, consumes handle. No other call may overlap stop.
 * Returns 0 on success, -1 on a runtime/argument error. */
int32_t veilmesh_stop(veilmesh_handle *handle, char *error, size_t capacity);
#ifdef __cplusplus
}
#endif
#endif
