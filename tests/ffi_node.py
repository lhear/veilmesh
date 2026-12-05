"""Linux test host for the same TUN callback used by an Android VpnService."""
import argparse
import base64
import ctypes as c
import fcntl
import os
import signal
import struct
import subprocess
import threading
import tomllib
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("-c", "--config", type=Path, required=True)
args = parser.parse_args()
raw = args.config.read_text()
config = tomllib.loads(raw)["interface"]
secret = base64.urlsafe_b64encode(os.urandom(32)).decode().rstrip("=")
key_path = Path(str(args.config) + ".key")
if not key_path.exists():
    key_path.write_text(secret)
raw = raw.replace('private_key = ""', f'private_key = "{key_path.read_text().strip()}"')
library = c.CDLL(os.environ["VM_TEST_FFI"])
factory_type = c.CFUNCTYPE(c.c_int32, c.c_size_t, c.c_char_p)
library.veilmesh_start.argtypes = [c.c_char_p, factory_type, c.c_size_t, c.c_char_p, c.c_size_t]
library.veilmesh_start.restype = c.c_void_p
library.veilmesh_stop.argtypes = [c.c_void_p, c.c_char_p, c.c_size_t]
library.veilmesh_network_changed.argtypes = [c.c_void_p]
library.veilmesh_network_changed.restype = None
library.veilmesh_running.argtypes = [c.c_void_p]
fd = os.open("/dev/net/tun", os.O_RDWR)
ifr = fcntl.ioctl(fd, 0x400454CA, struct.pack("16sH", b"tun%d", 0x1001))
name = ifr[:16].split(b"\0")[0].decode()
local = config["address"].split("/")[0]


def ip(*args):
    subprocess.run(["ip", *args], check=True)


def host(addr):
    return addr + ("/128" if ":" in addr else "/32")


ip("addr", "add", host(local), "dev", name)
ip("link", "set", name, "mtu", str(config["mtu"]), "up")
installed = set()


@factory_type
def establish(context, encoded_peers):
    try:
        desired = set(encoded_peers.decode().splitlines())
        for addr in installed - desired:
            ip("route", "del", host(addr), "dev", name)
            installed.remove(addr)
        for addr in desired - installed:
            ip("route", "add", host(addr), "dev", name)
            installed.add(addr)
        return os.dup(fd)
    except OSError:
        return -1
    except subprocess.CalledProcessError:
        return -1


error = c.create_string_buffer(512)
handle = library.veilmesh_start(raw.encode(), establish, 0, error, len(error))
if not handle:
    raise RuntimeError(error.value.decode())
quit_event = threading.Event()
signal.signal(signal.SIGUSR1, lambda *_: library.veilmesh_network_changed(handle))
signal.signal(signal.SIGTERM, lambda *_: quit_event.set())
while library.veilmesh_running(handle) and not quit_event.wait(0.2):
    pass
status = library.veilmesh_stop(handle, error, len(error))
os.close(fd)
if status:
    raise RuntimeError(error.value.decode())
