use std::io;
use tun_rs::AsyncDevice;

#[cfg(target_os = "linux")]
use tun_rs::{DeviceImpl, GROTable, VirtioNetHdr, IDEAL_BATCH_SIZE, VIRTIO_NET_HDR_LEN};

#[cfg(target_os = "linux")]
const VIRTIO_NET_HDR_F_NEEDS_CSUM: u8 = 1;

pub(crate) struct PacketReader {
    pub buffer: Vec<u8>,
    #[cfg(target_os = "linux")]
    segments: Option<Segments>,
}

impl PacketReader {
    pub fn new(_device: &super::Device, mtu: u16) -> Self {
        let capacity = usize::from(mtu) + 1;
        #[cfg(target_os = "linux")]
        if _device.tun.tcp_gso() {
            return Self {
                buffer: vec![0; VIRTIO_NET_HDR_LEN + usize::from(u16::MAX)],
                segments: Some(Segments {
                    packets: vec![vec![0; capacity]; IDEAL_BATCH_SIZE],
                    sizes: vec![0; IDEAL_BATCH_SIZE],
                }),
            };
        }
        Self {
            buffer: vec![0; capacity],
            #[cfg(target_os = "linux")]
            segments: None,
        }
    }

    pub fn dispatch(&mut self, len: usize, mut send: impl FnMut(&[u8])) -> usize {
        let bytes = &mut self.buffer[..len];
        #[cfg(target_os = "linux")]
        if let Some(segments) = &mut self.segments {
            return match segments.split(bytes) {
                Ok(count) => {
                    for (packet, &size) in segments.packets.iter().zip(&segments.sizes).take(count)
                    {
                        send(&packet[..size]);
                    }
                    count
                }
                Err(e) => {
                    tracing::debug!(%e, "dropped invalid TUN offload packet");
                    1
                }
            };
        }
        send(bytes);
        1
    }
}

#[cfg(target_os = "linux")]
struct Segments {
    packets: Vec<Vec<u8>>,
    sizes: Vec<usize>,
}

#[cfg(target_os = "linux")]
impl Segments {
    fn split(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let hdr = VirtioNetHdr::decode(bytes)?;
        let data = &mut bytes[VIRTIO_NET_HDR_LEN..];
        if hdr.flags & VIRTIO_NET_HDR_F_NEEDS_CSUM != 0
            && usize::from(hdr.csum_start) + usize::from(hdr.csum_offset) + 2 > data.len()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid TUN checksum offset",
            ));
        }
        // A small MSS can produce more segments than the normal batch size.
        // Size the extra slots for that MSS plus the IP and transport headers.
        if hdr.gso_type != 0 && hdr.gso_size != 0 {
            let size = usize::from(hdr.gso_size);
            let count = data.len().div_ceil(size);
            if count > IDEAL_BATCH_SIZE {
                let capacity = (size + 120).min(self.packets[0].len());
                self.packets.resize_with(count, Vec::new);
                self.sizes.resize(count, 0);
                for packet in &mut self.packets[IDEAL_BATCH_SIZE..] {
                    packet.resize(capacity, 0);
                }
            }
        }
        DeviceImpl::handle_virtio_read(hdr, data, &mut self.packets, &mut self.sizes, 0)
    }
}

pub(crate) fn send_packet(tun: &AsyncDevice, packet: &[u8]) -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    if tun.tcp_gso() {
        let header = [0; VIRTIO_NET_HDR_LEN];
        return tun.try_send_vectored(&[io::IoSlice::new(&header), io::IoSlice::new(packet)]);
    }
    tun.try_send(packet)
}

// One batch per offload-enabled interface. A poll produces at most one bounded
// burst for a single socket, so no queued data survives a flow or device change.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub(crate) struct WriteBatch {
    table: GROTable,
    packets: Vec<Vec<u8>>,
    used: usize,
}

#[cfg(target_os = "linux")]
impl WriteBatch {
    pub fn packet(&mut self, size: usize) -> &mut [u8] {
        if self.used == self.packets.len() {
            // GRO only merges into buffers with enough spare capacity.
            let capacity = if self.used.is_multiple_of(8) {
                65536
            } else {
                size + VIRTIO_NET_HDR_LEN
            };
            self.packets.push(Vec::with_capacity(capacity));
        }
        let packet = &mut self.packets[self.used];
        self.used += 1;
        packet.resize(VIRTIO_NET_HDR_LEN + size, 0);
        &mut packet[VIRTIO_NET_HDR_LEN..]
    }

    pub fn flush(&mut self, tun: &AsyncDevice) -> io::Result<()> {
        let count = std::mem::take(&mut self.used);
        match count {
            0 => Ok(()),
            1 => send_packet(tun, &self.packets[0][VIRTIO_NET_HDR_LEN..]).map(|_| ()),
            // The underlying TUN descriptor is nonblocking.
            _ => DeviceImpl::send_multiple(
                tun,
                &mut self.table,
                &mut self.packets[..count],
                VIRTIO_NET_HDR_LEN,
            )
            .map(|_| ()),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn invalid_offload_metadata_does_not_break_the_next_read() {
        let mut reader = PacketReader {
            buffer: vec![0; VIRTIO_NET_HDR_LEN + 40],
            segments: Some(Segments {
                packets: vec![vec![0; 1281]],
                sizes: vec![0],
            }),
        };
        let len = reader.buffer.len();
        let bad = VirtioNetHdr {
            flags: VIRTIO_NET_HDR_F_NEEDS_CSUM,
            csum_start: u16::MAX,
            csum_offset: 16,
            ..Default::default()
        };
        bad.encode(&mut reader.buffer).unwrap();
        reader.dispatch(len, |_| panic!("invalid offload packet was forwarded"));
        VirtioNetHdr::default().encode(&mut reader.buffer).unwrap();
        let mut forwarded = 0;
        reader.dispatch(len, |packet| forwarded += packet.len());
        assert_eq!(forwarded, 40);
    }
}
