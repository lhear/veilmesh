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
    export VM_TEST_BIN="$bin"
    export VM_TEST_FFI=$(realpath "$VM_TEST_FFI")
    runner=(python3 "$(realpath "$(dirname "$0")/ffi_node.py")")
fi
test_dir=$(realpath "$(dirname "$0")")
cd "$work"
ip netns add nodeb
if [[ -n ${VM_TEST_LOSS_PCT:-} ]]; then
    # Apply loss after UDP segmentation so each datagram can be lost independently.
    ip netns add router
    ip -n router link add br0 type bridge stp_state 0 forward_delay 0
    for side in a b; do
        ip link add "wire-$side" type veth peer name "router-$side"
        ethtool -K "wire-$side" gso off tso off gro off tx-udp-segmentation off >/dev/null
        ip link set "router-$side" netns router
        ip netns exec router ethtool -K "router-$side" gso off tso off gro off tx-udp-segmentation off >/dev/null
        ip -n router link set "router-$side" master br0 up
    done
    ip -n router link set br0 up
else
    ip link add wire-a type veth peer name wire-b
fi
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
    rules="table inet test { chain input { type filter hook input priority 0; policy accept; iifname \"wire-$node\" meta l4proto udp ct state != established counter drop; }; }"
    if [[ $node == a ]]; then nft -f - <<< "$rules"; else ip netns exec nodeb nft -f - <<< "$rules"; fi
done

mode=${VM_TEST_TRANSPORT:-tcp}
mosquitto_passwd -b -c passwords vm 'test@pwd'
# The broker drops privileges before reading its keys.
chown mosquitto passwords
chmod 711 "$work"
# The connector must preserve the DNS name for TLS/WSS after selecting an IP.
cp /etc/hosts hosts
echo '192.0.2.1 broker.veilmesh.test' >> hosts
mount --bind "$work/hosts" /etc/hosts
url="$mode://vm:test%40pwd@broker.veilmesh.test:1883"
cat > broker.conf <<CONF
listener 1883 192.0.2.1
allow_anonymous false
password_file $work/passwords
CONF
if [[ $mode != tcp ]]; then
    openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=TestCA -keyout ca.key -out ca.crt 2>/dev/null
    openssl req -newkey rsa:2048 -nodes -subj /CN=broker -keyout server.key -out server.csr 2>/dev/null
    openssl x509 -req -days 1 -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -extfile <(echo 'subjectAltName=DNS:broker.veilmesh.test') -out server.crt 2>/dev/null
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
"$bin" -c a.toml export-room room.toml
"$bin" -c b.toml init --address "$b_ip" --join room.toml
sed -i 's/^sni = ""$/sni = "Node-A.Example."/' a.toml
sed -i 's/^sni = ""$/sni = "Node-B.Example."/' b.toml
if [[ $mode != tcp ]]; then
    echo 'advertise_ipv6 = "2001:db8::1"' >>a.toml
    echo 'advertise_ipv6 = "2001:db8::2"' >>b.toml
fi
if [[ -n ${VM_TEST_IDLE_SECS:-} ]]; then
    sed -i 's/^keepalive_secs = 15$/keepalive_secs = 0/' a.toml b.toml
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
# Let TCP trigger the first handshake. A closed port must refuse the connect.
python3 - "$dst" <<'REFUSED'
import socket, sys
try:
    with socket.create_connection((sys.argv[1], 9009), timeout=18):
        raise AssertionError("closed port accepted a connection")
except ConnectionRefusedError:
    pass
REFUSED
ping -c 2 -w 10 -s "$([[ $dst == *:* ]] && echo 1232 || echo 1252)" "$dst"
ip netns exec nodeb ping -c 1 -w 5 "$src"
if [[ -n ${VM_TEST_LOSS_PCT:-} ]]; then
    for side in a b; do
        ip netns exec router tc qdisc add dev "router-$side" root netem delay 25ms rate 250mbit loss "${VM_TEST_LOSS_PCT}%"
    done
fi
# Keep the same application socket across an underlay change, then verify EOF in both directions.
ip netns exec nodeb python3 - "$dst" "$mode" "$src" "$bpid" <<'SERVER' &
import hashlib, os, signal, socket, subprocess, sys, time
with socket.create_server((sys.argv[1], 9010), family=socket.AF_INET6 if ":" in sys.argv[1] else socket.AF_INET) as listener:
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
    open("listening", "w").close()
    conn, source = listener.accept()
    assert source[:2] == (sys.argv[3], 49100), source
    with conn:
        digest = hashlib.sha256()
        first = conn.recv(65536)
        assert first
        digest.update(first)
        if sys.argv[2] == "tcp":
            # Pause reading while the sender fills its window, then switch paths.
            time.sleep(0.3)
            subprocess.run(["ip", "-6", "addr", "add", "2001:db8::22/64", "dev", "wire-b", "nodad"], check=True)
            subprocess.run(["ip", "-6", "addr", "del", "2001:db8::2/64", "dev", "wire-b"], check=True)
            if os.environ.get("VM_TEST_FFI"):
                os.kill(int(sys.argv[4]), signal.SIGUSR1)
        while chunk := conn.recv(131072):
            digest.update(chunk)
        conn.sendall(digest.digest())
SERVER
server=$!
for ((i=0; i<50; i++)); do [[ ! -e listening ]] || break; sleep .1; done
python3 - "$dst" "$src" <<'CLIENT'
import hashlib, os, socket, sys, time
digest = hashlib.sha256()
start = time.monotonic()
with socket.create_connection((sys.argv[1], 9010), timeout=60, source_address=(sys.argv[2], 49100)) as conn:
    for _ in range(128):
        chunk = os.urandom(65536)
        conn.sendall(chunk)
        digest.update(chunk)
    conn.shutdown(socket.SHUT_WR)
    with conn.makefile("rb") as result:
        assert result.read() == digest.digest()
print(f"Verified 8 MiB TCP payload in {time.monotonic()-start:.3f} s")
CLIENT
wait "$server"
if [[ -n ${VM_TEST_LOSS_PCT:-} ]]; then
    for side in a b; do
        ip netns exec router tc qdisc del dev "router-$side" root
    done
fi
grep -q 'opening TCP stream' a.log
if [[ $mode == tcp ]]; then grep -q 'resuming TCP stream' a.log; fi

ip netns exec nodeb python3 "$test_dir/tcp_echo.py" server "$dst" &
server=$!
for ((i=0; i<50; i++)); do [[ ! -e echo-ready ]] || break; sleep .1; done
python3 "$test_dir/tcp_echo.py" client "$dst"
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
# Keep the same TCP stream open while the broker loses its retained database.
ip netns exec nodeb python3 - "$dst" <<'ECHO' &
import socket, sys
from pathlib import Path
host = sys.argv[1]
with socket.create_server((host, 9012), family=socket.AF_INET6 if ":" in host else socket.AF_INET) as s:
    Path("broker-echo-ready").touch()
    conn, _ = s.accept()
    with conn, conn.makefile("rb") as requests:
        for _ in range(2):
            conn.sendall(requests.readline())
ECHO
echo_pid=$!
for ((i=0; i<50; i++)); do [[ ! -e broker-echo-ready ]] || break; sleep .1; done
exec 8<>"/dev/tcp/$dst/9012"
check_echo() {
    echo "$1" >&8
    IFS= read -r -t 10 reply <&8
    [[ $reply == "$1" ]]
}
check_echo before-restart
sessions=$(grep -c "QUIC session established" a.log)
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
check_echo after-restart
exec 8>&-
wait "$echo_pid"
[[ $(grep -c "QUIC session established" a.log) == "$sessions" ]]
kill "$apid" "$bpid"
wait "$apid" "$bpid"
if ip link show type tun | grep -q 'tun[0-9]'; then exit 1; fi
echo "PASS: endpoint routes, full MTU, bidirectional traffic, LWT, restart, broker recovery and cleanup"
