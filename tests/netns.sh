#!/usr/bin/env bash
# Two Linux nodes behind separate stateful input filters. Run as root.
set -euo pipefail
bin=$(realpath "${1:-target/debug/veilmesh}")
if [[ ${VM_TEST_NAMESPACE:-0} != 1 ]]; then
    exec unshare --mount --net --pid --fork --mount-proc --propagation private env VM_TEST_NAMESPACE=1 bash "$0" "$bin"
fi
mkdir -p /run/netns
mount -t tmpfs tmpfs /run/netns
work=$(mktemp -d)
cleanup() {
    local code=$?
    if ((code)); then cat "$work"/*.log >&2 || true; fi
    jobs -pr | xargs -r kill 2>/dev/null || true
    wait || true
    rm -rf "$work"
}
trap cleanup EXIT
runner=("$bin")
if [[ -n ${VM_TEST_FFI:-} ]]; then
    export VM_TEST_FFI=$(realpath "$VM_TEST_FFI")
    runner=(python3 "$(realpath "$(dirname "$0")/ffi_node.py")")
fi
cd "$work"
ip netns add nodeb
ip link add wire-a type veth peer name wire-b
ip link set wire-b netns nodeb
ip link set lo up
ip link set wire-a up
ip addr add 192.0.2.1/24 dev wire-a
ip -6 addr add 2001:db8::1/64 dev wire-a nodad
ip route add default dev wire-a
ip -6 route add default dev wire-a
ip -n nodeb link set lo up
ip -n nodeb link set wire-b up
ip -n nodeb addr add 192.0.2.2/24 dev wire-b
ip -n nodeb -6 addr add 2001:db8::2/64 dev wire-b nodad
ip -n nodeb route add default dev wire-b
ip -n nodeb -6 route add default dev wire-b
for node in a b; do
    rules='table inet test { chain input { type filter hook input priority 0; policy accept; meta l4proto udp ct state != established counter drop; }; }'
    if [[ $node == a ]]; then nft -f - <<< "$rules"; else ip netns exec nodeb nft -f - <<< "$rules"; fi
done

mode=${VM_TEST_TRANSPORT:-tcp}
mosquitto_passwd -b -c passwords vm 'test@pwd'
# The broker drops privileges before reading its keys.
chown mosquitto passwords
chmod 711 "$work"
url="$mode://vm:test%40pwd@192.0.2.1:1883"
cat > broker.conf <<CONF
listener 1883 192.0.2.1
allow_anonymous false
password_file $work/passwords
CONF
if [[ $mode != tcp ]]; then
    openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=TestCA -keyout ca.key -out ca.crt 2>/dev/null
    openssl req -newkey rsa:2048 -nodes -subj /CN=broker -keyout server.key -out server.csr 2>/dev/null
    openssl x509 -req -days 1 -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -extfile <(echo 'subjectAltName=IP:192.0.2.1') -out server.crt 2>/dev/null
    chown mosquitto server.key
    cat >> broker.conf <<CONF
certfile $work/server.crt
keyfile $work/server.key
CONF
    if [[ $mode == wss ]]; then
        # Some Mosquitto builds require at least one non-WebSocket listener.
        echo -e 'protocol websockets\nlistener 1884 127.0.0.1' >> broker.conf
        url="$url/mqtt"
    fi
fi
mosquitto -c broker.conf >broker.log 2>&1 &
broker=$!
a_ip=${VM_TEST_A:-10.100.0.2/24}
b_ip=${VM_TEST_B:-10.100.0.3/24}
"$bin" -c a.toml init --address "$a_ip" --url "$url"
if [[ $mode != tcp ]]; then sed -i "/^\[signal\]/a ca_file = \"$work/ca.crt\"" a.toml; fi
"$bin" -c b.toml init --address "$b_ip" --join a.toml
sed -i 's/^sni = ""$/sni = "Node-A.Example."/' a.toml
sed -i 's/^sni = ""$/sni = "Node-B.Example."/' b.toml
if [[ $mode != tcp ]]; then
    echo 'advertise_ipv6 = "2001:db8::1"' >>a.toml
    echo 'advertise_ipv6 = "2001:db8::2"' >>b.toml
fi
export RUST_LOG=veilmesh=debug
"$bin" -c a.toml >a.log 2>&1 &
apid=$!
start_b() { ip netns exec nodeb "${runner[@]}" -c b.toml >>b.log 2>&1 & bpid=$!; }
start_b
dst=${b_ip%/*}
src=${a_ip%/*}
wait_route() {
    for ((i=0;i<100;i++)); do
        if ip route get "$dst" 2>/dev/null | grep -Eq 'dev tun[0-9]'; then return; fi
        sleep .1
    done
    return 1
}
wait_route
bypass=10.100.0.99
[[ $dst != *:* ]] || bypass=fd10:100::99
ip route get "$bypass" | grep -q 'dev wire-a'
ping -c 2 -w 10 -s "$([[ $dst == *:* ]] && echo 1232 || echo 1252)" "$dst"
ip netns exec nodeb ping -c 1 -w 5 "$src"
# Exercise TCP over the IP datagram path and check every byte after reassembly.
ip netns exec nodeb python3 - "$dst" "$mode" <<'SERVER' &
import hashlib, socket, subprocess, sys
with socket.create_server((sys.argv[1], 9010), family=socket.AF_INET6 if ":" in sys.argv[1] else socket.AF_INET) as listener:
    open("listening", "w").close()
    conn, _ = listener.accept()
    with conn:
        digest = hashlib.sha256()
        first = conn.recv(65536)
        assert first
        digest.update(first)
        if sys.argv[2] == "tcp":
            subprocess.run(["ip", "-6", "addr", "add", "2001:db8::22/64", "dev", "wire-b", "nodad"], check=True)
            subprocess.run(["ip", "-6", "addr", "del", "2001:db8::2/64", "dev", "wire-b"], check=True)
        conn.sendall(b"R")
        while chunk := conn.recv(131072):
            digest.update(chunk)
        conn.sendall(digest.digest())
SERVER
server=$!
for ((i=0; i<50; i++)); do [[ ! -e listening ]] || break; sleep .1; done
python3 - "$dst" <<'CLIENT'
import hashlib, socket, sys, time
chunk = bytes(range(256)) * 256
digest = hashlib.sha256()
start = time.monotonic()
with socket.create_connection((sys.argv[1], 9010), timeout=60) as conn:
    conn.sendall(chunk)
    digest.update(chunk)
    assert conn.recv(1) == b"R"
    for _ in range(127):
        conn.sendall(chunk)
        digest.update(chunk)
    conn.shutdown(socket.SHUT_WR)
    with conn.makefile("rb") as result:
        assert result.read() == digest.digest()
print(f"Verified 8 MiB TCP payload in {time.monotonic()-start:.3f} s")
CLIENT
wait "$server"
kill -9 "$bpid"
wait "$bpid" 2>/dev/null || true
for ((i=0;i<100;i++)); do
    if ! ip route get "$dst" 2>/dev/null | grep -Eq 'dev tun[0-9]'; then break; fi
    sleep .1
done
if ip route get "$dst" 2>/dev/null | grep -Eq 'dev tun[0-9]'; then exit 1; fi
start_b
wait_route
ping -c 1 -w 8 "$dst"
kill -9 "$broker"
wait "$broker" || true
ping -c 1 -w 5 "$dst"
mosquitto -c broker.conf >>broker.log 2>&1 &
for ((i=0;i<100;i++)); do
    if [[ $(grep -c 'MQTT room subscribed' a.log) -ge 2 ]]; then break; fi
    sleep .1
done
[[ $(grep -c 'MQTT room subscribed' a.log) -ge 2 ]]
wait_route
ping -c 2 -w 10 "$dst"
kill "$apid" "$bpid"
wait "$apid" "$bpid"
if ip link show type tun | grep -q 'tun[0-9]'; then exit 1; fi
echo "PASS: endpoint routes, full MTU, bidirectional traffic, LWT, restart, broker recovery and cleanup"
