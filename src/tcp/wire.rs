//! TCP stream framing. The opener always uses the same flow ID
//! and ports when attaching a new stream to a surviving pair of TCP sockets.
//! The 21-byte header contains the flow ID, source and destination ports, and
//! a resume flag. Each direction then sends a 16-bit length in network order.
//! A zero length introduces the cumulative byte acknowledgement (u64), flags
//! (u8), and receive window (u32). Length 65535 signals the sender's TCP FIN.
//! Other valid lengths carry payload. QUIC EOF follows both FIN confirmations.
use super::{FlowKey, Id};
use anyhow::{ensure, Context, Result};
use bytes::{BufMut, Bytes, BytesMut};
use quinn::{Connection, RecvStream, SendStream};
use std::time::Duration;
use tokio::{sync::mpsc, task::JoinSet, time::timeout};

pub(super) const CHUNK: usize = 16 * 1024;
pub(super) const READY: u8 = 1;
pub(super) const FIN_ACK: u8 = 2;
pub(super) type Pair = (SendStream, RecvStream);
pub(super) type Tag = (FlowKey, Id, usize);
pub(crate) enum Event {
    Attach {
        key: FlowKey,
        id: Id,
        link: usize,
        resume: bool,
        pair: Pair,
        incoming: bool,
    },
    Read(Tag, Frame),
    Writable(Tag),
    Finished(Tag),
    Failed(Tag),
}
#[derive(Debug)]
pub(crate) enum Frame {
    State(u64, u8, u32),
    Data(Bytes),
    Fin,
    End,
}

pub(super) async fn accept(conn: Connection, peer: crate::tls::Key, events: mpsc::Sender<Event>) {
    let link = conn.stable_id();
    let mut headers = JoinSet::new();
    loop {
        tokio::select! {
            pair = conn.accept_bi(), if headers.len() < super::PER_PEER as usize => {
                let Ok(pair) = pair else { break };
                headers.spawn(read_header(pair, peer, link, events.clone()));
            }
            _ = headers.join_next(), if !headers.is_empty() => (),
        }
    }
}

async fn read_header(
    (send, mut recv): Pair,
    peer: crate::tls::Key,
    link: usize,
    events: mpsc::Sender<Event>,
) {
    let mut header = [0u8; 21];
    if !matches!(
        timeout(Duration::from_secs(5), recv.read_exact(&mut header)).await,
        Ok(Ok(()))
    ) {
        return;
    }
    let remote = u16::from_be_bytes([header[16], header[17]]);
    let local = u16::from_be_bytes([header[18], header[19]]);
    if local == 0 || remote == 0 || header[20] > 1 {
        return;
    }
    let key = FlowKey {
        peer,
        local,
        remote,
    };
    let event = Event::Attach {
        key,
        id: header[..16].try_into().unwrap(),
        link,
        resume: header[20] == 1,
        pair: (send, recv),
        incoming: true,
    };
    let _ = events.send(event).await;
}

pub(super) async fn open(
    conn: Connection,
    key: FlowKey,
    id: Id,
    resume: bool,
    events: mpsc::Sender<Event>,
) {
    let link = conn.stable_id();
    let mut header = Vec::with_capacity(21);
    header.extend_from_slice(&id);
    header.put_u16(key.local);
    header.put_u16(key.remote);
    header.put_u8(resume.into());
    let connect = async {
        let (mut send, recv) = conn.open_bi().await?;
        send.write_all(&header).await?;
        Ok::<_, anyhow::Error>((send, recv))
    };
    let event = match timeout(Duration::from_secs(8), connect).await {
        Ok(Ok(pair)) => Event::Attach {
            key,
            id,
            link,
            resume,
            pair,
            incoming: false,
        },
        Err(_) if resume => {
            conn.close(0u8.into(), b"TCP resume timed out");
            Event::Failed((key, id, link))
        }
        _ => Event::Failed((key, id, link)),
    };
    let _ = events.send(event).await;
}

async fn read_frame(recv: &mut RecvStream) -> Result<Frame> {
    let mut hdr = [0; 2];
    let Some(n) = recv.read(&mut hdr).await? else {
        return Ok(Frame::End);
    };
    recv.read_exact(&mut hdr[n..]).await?;
    let size = u16::from_be_bytes(hdr);
    Ok(match size {
        0 => {
            let mut buf = [0; 13];
            recv.read_exact(&mut buf).await?;
            ensure!(buf[8] & !(READY | FIN_ACK) == 0, "invalid stream state");
            Frame::State(
                u64::from_be_bytes(buf[..8].try_into()?),
                buf[8],
                u32::from_be_bytes(buf[9..].try_into()?),
            )
        }
        u16::MAX => Frame::Fin,
        n if usize::from(n) <= CHUNK => {
            let mut bytes = vec![0; usize::from(n)];
            recv.read_exact(&mut bytes).await?;
            Frame::Data(bytes.into())
        }
        _ => anyhow::bail!("invalid stream frame length"),
    })
}

async fn read(
    recv: &mut RecvStream,
    tag: Tag,
    events: &mpsc::Sender<Event>,
    conn: &Connection,
) -> Result<()> {
    // Only synchronization has a per-attempt timeout. An established stream can
    // stay silent until its QUIC transport expires or an application writes.
    let mut frame = match timeout(Duration::from_secs(20), read_frame(recv)).await {
        Ok(frame) => frame?,
        Err(_) => {
            conn.close(0u8.into(), b"TCP stream synchronization timed out");
            anyhow::bail!("TCP stream synchronization timed out");
        }
    };
    loop {
        let end = matches!(frame, Frame::End);
        events.send(Event::Read(tag, frame)).await?;
        if end {
            return Ok(());
        }
        frame = read_frame(recv).await?;
    }
}

async fn write(
    send: &mut SendStream,
    mut queue: mpsc::Receiver<Frame>,
    tag: Tag,
    events: &mpsc::Sender<Event>,
) -> Result<()> {
    let mut frames = Vec::with_capacity(8);
    let mut bytes = BytesMut::new();
    while queue.recv_many(&mut frames, 8).await > 0 {
        let mut finish = false;
        for frame in frames.drain(..) {
            match frame {
                Frame::Data(data) => {
                    bytes.put_u16(data.len() as u16);
                    bytes.extend_from_slice(&data);
                }
                Frame::State(offset, flags, window) => {
                    bytes.put_u16(0);
                    bytes.put_u64(offset);
                    bytes.put_u8(flags);
                    bytes.put_u32(window);
                }
                Frame::Fin => bytes.put_u16(u16::MAX),
                Frame::End => finish = true,
            }
        }
        send.write_all(&bytes).await?;
        bytes.clear();
        if finish {
            send.finish()?;
            ensure!(
                send.stopped().await?.is_none(),
                "peer stopped reading TCP stream"
            );
            events.send(Event::Finished(tag)).await?;
            return Ok(());
        }
        events.send(Event::Writable(tag)).await?;
    }
    anyhow::bail!("TCP flow removed")
}

pub(super) struct Transport {
    pub queue: mpsc::Sender<Frame>,
    _workers: JoinSet<()>,
}
impl Transport {
    pub fn new(pair: Pair, tag: Tag, events: mpsc::Sender<Event>, conn: Connection) -> Self {
        let (queue, rx) = mpsc::channel(8);
        let (mut send, mut recv) = pair;
        let mut workers = JoinSet::new();
        workers.spawn(async move {
            // Dropping the peer's read half or an invalid frame resets both halves.
            let result = tokio::try_join!(
                read(&mut recv, tag, &events, &conn),
                write(&mut send, rx, tag, &events)
            );
            if let Err(e) = result.context("TCP stream stopped") {
                tracing::debug!("{e:#}");
                let _ = send.reset(1u8.into());
                let _ = recv.stop(1u8.into());
                let _ = events.send(Event::Failed(tag)).await;
            }
        });
        Self {
            queue,
            _workers: workers,
        }
    }
}
