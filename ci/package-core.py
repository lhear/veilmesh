"""Build the downloadable CLI/FFI archive and check each binary's machine type."""
import argparse
import struct
import tarfile
import zipfile
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument("platform", choices=["darwin", "windows", "linux", "android"])
p.add_argument("arch", choices=["x64", "arm64"])
p.add_argument("build", type=Path, help="Rust target's release output directory")
p.add_argument("--linux-cli", type=Path, help="statically linked musl CLI")
args = p.parse_args()
platform, arch, build = args.platform, args.arch, args.build
files = {p.name: p for p in map(Path, ["LICENSE", "README.md", "CONFIGURATION.md", "include/veilmesh.h"])}
if platform == "android":
    abi = "x86_64" if arch == "x64" else "arm64-v8a"
    binaries = {f"jniLibs/{abi}/libveilmesh.so": build / "libveilmesh.so"}
elif platform == "windows":
    binaries = {name: build / name for name in ["veilmesh.exe", "veilmesh.dll"]}
    files.update({"Wintun.txt": Path("licenses/Wintun.txt"), "veilmesh.dll.lib": build / "veilmesh.dll.lib"})
else:
    library = "libveilmesh.dylib" if platform == "darwin" else "libveilmesh.so"
    if platform == "linux" and not args.linux_cli:
        p.error("Linux packages require --linux-cli")
    binaries = {library: build / library, "veilmesh": args.linux_cli or build / "veilmesh"}

for filename, path in binaries.items():
    data = path.read_bytes()
    if platform == "windows":
        offset = struct.unpack_from("<I", data, 0x3c)[0]
        signature = data[:2] == b"MZ" and data[offset:offset + 4] == b"PE\0\0"
        machine = struct.unpack_from("<H", data, offset + 4)[0]
        expected = {"x64": 0x8664, "arm64": 0xaa64}
    elif platform == "darwin":
        signature = data[:4] == b"\xcf\xfa\xed\xfe"
        machine = struct.unpack_from("<I", data, 4)[0]
        expected = {"x64": 0x01000007, "arm64": 0x0100000c}
    else:
        signature = data[:6] == b"\x7fELF\x02\x01"
        machine = struct.unpack_from("<H", data, 18)[0]
        expected = {"x64": 62, "arm64": 183}
    if not signature or machine != expected[arch]:
        raise SystemExit(f"{filename} is not a {platform}/{arch} binary")
files.update(binaries)
base = Path("dist") / f"veilmesh-{platform}-{arch}"
base.parent.mkdir(exist_ok=True)
if platform in ["darwin", "linux"]:
    with tarfile.open(base.with_suffix(".tar.gz"), "w:gz") as archive:
        for name, path in files.items():
            archive.add(path, "veilmesh/" + name)
else:
    with zipfile.ZipFile(base.with_suffix(".zip"), "w", zipfile.ZIP_DEFLATED) as archive:
        for name, path in files.items():
            archive.write(path, "veilmesh/" + name)
