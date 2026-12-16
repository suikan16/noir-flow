use interprocess::local_socket::{
    GenericNamespaced, ListenerOptions,
    tokio::{Listener, Stream, prelude::*},
};
use noir_domain::{Request, Snapshot};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    hash::{Hash, Hasher},
    io::{self, Read, Write},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
pub const MAX_FRAME: usize = 1024 * 1024;
pub const VERSION: u32 = 1;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Некорректное сообщение Noir Flow",
    )
}
fn payload<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let data = serde_json::to_vec(value).map_err(|_| invalid())?;
    if data.is_empty() || data.len() > MAX_FRAME {
        return Err(invalid());
    }
    Ok(data)
}
fn frame_len(header: [u8; 8]) -> io::Result<usize> {
    let version = u32::from_le_bytes(header[..4].try_into().unwrap());
    let len = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
    if version != VERSION || len == 0 || len > MAX_FRAME {
        Err(invalid())
    } else {
        Ok(len)
    }
}
pub fn write_frame<T: Serialize>(mut out: impl Write, value: &T) -> io::Result<()> {
    let data = payload(value)?;
    out.write_all(&VERSION.to_le_bytes())?;
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(&data)
}
pub fn read_frame<T: DeserializeOwned>(mut input: impl Read) -> io::Result<T> {
    let mut header = [0; 8];
    input.read_exact(&mut header)?;
    let mut data = vec![0; frame_len(header)?];
    input.read_exact(&mut data)?;
    serde_json::from_slice(&data).map_err(|_| invalid())
}
pub async fn receive<T: DeserializeOwned>(mut input: impl AsyncRead + Unpin) -> io::Result<T> {
    let mut header = [0; 8];
    input.read_exact(&mut header).await?;
    let mut data = vec![0; frame_len(header)?];
    input.read_exact(&mut data).await?;
    serde_json::from_slice(&data).map_err(|_| invalid())
}
pub async fn send<T: Serialize>(mut output: impl AsyncWrite + Unpin, value: &T) -> io::Result<()> {
    let data = payload(value)?;
    output.write_all(&VERSION.to_le_bytes()).await?;
    output.write_all(&(data.len() as u32).to_le_bytes()).await?;
    output.write_all(&data).await
}

static DEMO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static EMBEDDED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// A local app instance must not attach to an older standalone Core.
pub fn use_embedded_pipe() {
    let _ = EMBEDDED.set(true);
}
pub fn is_embedded() -> bool {
    EMBEDDED.get().copied().unwrap_or(false)
}

/// Select before any IPC operation. A demo must never attach to a signed-in Core.
pub fn use_demo_pipe() {
    let _ = DEMO.set(true);
}

fn pipe_name() -> String {
    let mut hash = std::hash::DefaultHasher::new();
    for key in ["USERDOMAIN", "USERNAME", "USERPROFILE"] {
        std::env::var_os(key).hash(&mut hash);
    }
    let identity = hash.finish();
    if is_embedded() {
        format!("NoirFlow.v1.app-{}.{identity:016x}", std::process::id())
    } else if cfg!(test) {
        format!("NoirFlow.v1.test-{}.{identity:016x}", std::process::id())
    } else if *DEMO.get_or_init(|| false) {
        format!("NoirFlow.v1.demo.{identity:016x}")
    } else {
        format!("NoirFlow.v1.{identity:016x}")
    }
}
pub fn listen() -> io::Result<Listener> {
    use interprocess::os::windows::{
        local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
    };
    // OW is the actual kernel object owner, with no inherited or world ACEs.
    let acl = widestring::U16CString::from_str("D:P(A;;GA;;;OW)").map_err(|_| invalid())?;
    let descriptor = SecurityDescriptor::deserialize(&acl)?;
    ListenerOptions::new()
        .name(pipe_name().to_ns_name::<GenericNamespaced>()?)
        .security_descriptor(descriptor)
        .create_tokio()
}
#[derive(Debug)]
pub enum RequestError {
    Connect(io::Error),
    Exchange(io::Error),
}
impl RequestError {
    pub fn into_io(self) -> io::Error {
        match self {
            Self::Connect(error) | Self::Exchange(error) => error,
        }
    }
}
pub fn request(value: &Request) -> io::Result<Snapshot> {
    request_with_stage(value).map_err(RequestError::into_io)
}
async fn connect_and_request<S: AsyncRead + AsyncWrite + Unpin>(
    connect: impl std::future::Future<Output = io::Result<S>>,
    value: &Request,
) -> Result<Snapshot, RequestError> {
    let mut stream = connect.await.map_err(RequestError::Connect)?;
    send(&mut stream, value)
        .await
        .map_err(RequestError::Exchange)?;
    receive(&mut stream).await.map_err(RequestError::Exchange)
}
pub fn request_with_stage(value: &Request) -> Result<Snapshot, RequestError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(RequestError::Exchange)?;
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(50), async {
            let name = pipe_name()
                .to_ns_name::<GenericNamespaced>()
                .map_err(RequestError::Exchange)?;
            connect_and_request(Stream::connect(name), value).await
        })
        .await
        .map_err(|_| {
            RequestError::Exchange(io::Error::new(
                io::ErrorKind::TimedOut,
                "Core не ответил вовремя",
            ))
        })?
    })
}

// The fast lane carries only four bounded levels; it never asks the audio owner
// for a queue snapshot. Dropping the last reader disables the band filters.
pub type MeterSource = std::sync::Weak<std::sync::atomic::AtomicU32>;
pub type SpectrumSource = std::sync::Weak<std::sync::atomic::AtomicU64>;

/// Eight bounded bytes: amplitude, bass, mid, treble, beat, three reserved zeros.
pub async fn serve_wave_spectrum(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    mut source: tokio::sync::watch::Receiver<SpectrumSource>,
) -> io::Result<()> {
    let mut meter = source.borrow_and_update().upgrade();
    // Compact 30 Hz band updates; the UI interpolates them to display rate.
    let mut tick = tokio::time::interval(Duration::from_millis(33));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut byte = [0];
    loop {
        tokio::select! {
            _=stream.read(&mut byte)=>return Ok(()),
            changed=source.changed()=>{ if changed.is_err(){return Ok(())} meter=source.borrow_and_update().upgrade(); },
            _=tick.tick()=>{
                let values=meter.as_ref().map_or([0;8],|value|value.load(std::sync::atomic::Ordering::Relaxed).to_le_bytes());
                tokio::time::timeout(Duration::from_millis(250),send(&mut stream,&values)).await??;
            }
        }
    }
}
pub fn watch_wave_spectrum(mut update: impl FnMut([u8; 8]) -> bool) -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let name = pipe_name().to_ns_name::<GenericNamespaced>()?;
            let mut stream =
                tokio::time::timeout(Duration::from_secs(1), Stream::connect(name)).await??;
            send(&mut stream, &Request::WatchWaveSpectrum).await?;
            loop {
                let values =
                    tokio::time::timeout(Duration::from_secs(1), receive::<[u8; 8]>(&mut stream))
                        .await??;
                if values[..5].iter().any(|v| *v > 100) || values[5..] != [0; 3] {
                    return Err(invalid());
                }
                if !update(values) {
                    return Ok(());
                }
            }
        })
}

pub async fn serve_wave_meter(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    mut source: tokio::sync::watch::Receiver<MeterSource>,
) -> io::Result<()> {
    let mut meter = source.borrow_and_update().upgrade();
    let mut tick = tokio::time::interval(Duration::from_millis(25));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut byte = [0];
    loop {
        tokio::select! {
            _ = stream.read(&mut byte) => return Ok(()),
            changed = source.changed() => {
                if changed.is_err(){return Ok(())}
                meter = source.borrow_and_update().upgrade();
            },
            _ = tick.tick() => {
                let levels = meter.as_ref().map_or([0;4],|sample| sample.load(std::sync::atomic::Ordering::Relaxed).to_le_bytes());
                tokio::time::timeout(Duration::from_millis(250),send(&mut stream,&levels)).await??;
            }
        }
    }
}

async fn read_meter(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    mut update: impl FnMut([u8; 4]) -> bool,
) -> io::Result<()> {
    tokio::time::timeout(
        Duration::from_secs(1),
        send(&mut stream, &Request::WatchWaveMeter),
    )
    .await??;
    loop {
        let levels =
            tokio::time::timeout(Duration::from_secs(1), receive::<[u8; 4]>(&mut stream)).await??;
        if levels.iter().any(|v| *v > 100) {
            return Err(invalid());
        }
        if !update(levels) {
            return Ok(());
        }
    }
}

pub fn watch_wave_meter(update: impl FnMut([u8; 4]) -> bool) -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let name = pipe_name().to_ns_name::<GenericNamespaced>()?;
            let stream =
                tokio::time::timeout(Duration::from_secs(1), Stream::connect(name)).await??;
            read_meter(stream, update).await
        })
}

// Notifications carry only a revision and a meter value. The command worker obtains a fresh
// snapshot in the same order as seeks, volume changes and queue edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum PlaybackEvent {
    Ready,
    Changed(u64, u8),
    Heartbeat,
}

pub async fn serve_playback_events(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    mut updates: tokio::sync::watch::Receiver<(u64, u8)>,
) -> io::Result<()> {
    let mut event = PlaybackEvent::Ready;
    let mut byte = [0; 1];
    loop {
        tokio::time::timeout(Duration::from_secs(3), send(&mut stream, &event)).await??;
        event = tokio::select! {
            _ = stream.read(&mut byte) => return Ok(()),
            changed = updates.changed() => {
                if changed.is_err() {return Ok(());}
                let (revision,level)=*updates.borrow_and_update();
                PlaybackEvent::Changed(revision,level)
            }
            _ = tokio::time::sleep(Duration::from_secs(12)) => PlaybackEvent::Heartbeat
        };
    }
}

async fn read_playback_events(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    mut notify: impl FnMut(bool, u8) -> bool,
) -> io::Result<()> {
    tokio::time::timeout(
        Duration::from_secs(3),
        send(&mut stream, &Request::WatchPlayback),
    )
    .await??;
    let mut ready = false;
    let mut last = None;
    loop {
        let timeout = Duration::from_secs(if ready { 18 } else { 4 });
        let (refresh, level) =
            match tokio::time::timeout(timeout, receive::<PlaybackEvent>(&mut stream)).await?? {
                PlaybackEvent::Ready if !ready => {
                    ready = true;
                    (true, 0)
                }
                PlaybackEvent::Changed(revision, level) if ready && level <= 100 => {
                    (last.replace(revision) != Some(revision), level)
                }
                PlaybackEvent::Heartbeat if ready => continue,
                _ => return Err(invalid()),
            };
        if !notify(refresh, level) {
            return Ok(());
        }
    }
}

pub fn watch_playback(notify: impl FnMut(bool, u8) -> bool) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let name = pipe_name().to_ns_name::<GenericNamespaced>()?;
        let stream = tokio::time::timeout(Duration::from_secs(3), Stream::connect(name)).await??;
        read_playback_events(stream, notify).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn spectrum_lane_sends_only_compact_bands_and_beat_then_releases_source() {
        use std::sync::{Arc, atomic::AtomicU64};
        let value = Arc::new(AtomicU64::new(u64::from_le_bytes([
            35, 70, 20, 5, 90, 0, 0, 0,
        ])));
        let (_source, rx) = tokio::sync::watch::channel(Arc::downgrade(&value));
        let (mut client, server) = tokio::io::duplex(128);
        let task = tokio::spawn(serve_wave_spectrum(server, rx));
        let data = tokio::time::timeout(Duration::from_secs(1), receive::<[u8; 8]>(&mut client))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(data, [35, 70, 20, 5, 90, 0, 0, 0]);
        drop(client);
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(Arc::strong_count(&value), 1);
    }
    #[tokio::test]
    async fn meter_switches_sources_and_releases_filters_on_disconnect() {
        use std::sync::{Arc, atomic::AtomicU32};
        let sample = Arc::new(AtomicU32::new(u32::from_le_bytes([75, 91, 36, 8])));
        let (source, rx) = tokio::sync::watch::channel(Arc::downgrade(&sample));
        let (client, mut server) = tokio::io::duplex(128);
        let task = tokio::spawn(async move {
            let mut heard = false;
            read_meter(client, |bands| {
                if !heard {
                    assert_eq!(bands, [75, 91, 36, 8]);
                    heard = true;
                    source.send_replace(MeterSource::new());
                    true
                } else {
                    bands != [0; 4]
                }
            })
            .await
            .unwrap();
        });
        assert!(matches!(
            receive::<Request>(&mut server).await.unwrap(),
            Request::WatchWaveMeter
        ));
        tokio::time::timeout(Duration::from_secs(2), serve_wave_meter(server, rx))
            .await
            .unwrap()
            .unwrap();
        task.await.unwrap();
        assert_eq!(Arc::strong_count(&sample), 1);
    }

    #[tokio::test]
    async fn invalid_meter_frame_never_reaches_ui() {
        let (client, mut server) = tokio::io::duplex(128);
        send(&mut server, &[0u8, 101, 0, 0]).await.unwrap();
        assert!(read_meter(client, |_| panic!()).await.is_err());
    }

    #[tokio::test]
    async fn playback_events_coalesce_and_close_with_the_reader() {
        let (client, mut server) = tokio::io::duplex(128);
        let (changes, subscription) = tokio::sync::watch::channel((0, 0));
        changes.send_replace((1, 50));
        changes.send_replace((1, 50));
        let client = tokio::spawn(async move {
            let mut n = 0;
            read_playback_events(client, |refresh, level| {
                assert!(refresh);
                assert_eq!(level, if n == 0 { 0 } else { 50 });
                n += 1;
                n < 2
            })
            .await
            .unwrap();
            n
        });
        assert!(matches!(
            receive::<Request>(&mut server).await.unwrap(),
            Request::WatchPlayback
        ));
        tokio::time::timeout(
            Duration::from_secs(2),
            serve_playback_events(server, subscription),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(client.await.unwrap(), 2);
    }

    #[tokio::test]
    async fn meter_updates_never_replay_commands_or_request_duplicate_snapshots() {
        let (client, mut server) = tokio::io::duplex(512);
        for event in [
            PlaybackEvent::Ready,
            PlaybackEvent::Changed(8, 10),
            PlaybackEvent::Changed(8, 78),
            PlaybackEvent::Heartbeat,
            PlaybackEvent::Changed(9, 11),
            PlaybackEvent::Changed(9, 255),
        ] {
            send(&mut server, &event).await.unwrap();
        }
        let mut observed = vec![];
        let result = read_playback_events(client, |refresh, level| {
            observed.push((refresh, level));
            true
        })
        .await;
        assert!(result.is_err());
        assert_eq!(observed, [(true, 0), (true, 10), (false, 78), (true, 11)]);
    }

    #[tokio::test]
    async fn playback_events_require_a_valid_initial_frame() {
        let (client, mut server) = tokio::io::duplex(128);
        send(&mut server, &PlaybackEvent::Changed(1, 0))
            .await
            .unwrap();
        assert!(read_playback_events(client, |_, _| panic!()).await.is_err());
    }

    #[tokio::test]
    async fn native_pipe_rejects_duplicate_and_roundtrips() {
        let listener = listen().unwrap();
        assert!(listen().is_err());
        let client = tokio::spawn(async {
            let mut stream =
                Stream::connect(pipe_name().to_ns_name::<GenericNamespaced>().unwrap())
                    .await
                    .unwrap();
            send(&mut stream, &Request::Snapshot).await.unwrap();
            receive::<Snapshot>(&mut stream).await.unwrap()
        });
        let mut connection = tokio::time::timeout(Duration::from_secs(3), listener.accept())
            .await
            .expect("test pipe connection timed out")
            .unwrap();
        assert!(matches!(
            receive::<Request>(&mut connection).await.unwrap(),
            Request::Snapshot
        ));
        send(
            &mut connection,
            &Snapshot {
                theme: "ruby".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(client.await.unwrap().theme, "ruby");
    }
    #[tokio::test]
    async fn request_distinguishes_connect_and_exchange_failures() {
        let missing =
            async { Err::<tokio::io::DuplexStream, _>(io::Error::from(io::ErrorKind::NotFound)) };
        assert!(
            matches!(connect_and_request(missing,&Request::Snapshot).await,Err(RequestError::Connect(error)) if error.kind()==io::ErrorKind::NotFound)
        );
        let (client, server) = tokio::io::duplex(128);
        drop(server);
        assert!(matches!(
            connect_and_request(async { Ok(client) }, &Request::Snapshot).await,
            Err(RequestError::Exchange(_))
        ));
    }
    #[test]
    fn bounded_versioned_roundtrip() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &noir_domain::Request::Snapshot).unwrap();
        let _: noir_domain::Request = read_frame(&bytes[..]).unwrap();
        bytes[0] = 2;
        assert!(read_frame::<noir_domain::Request>(&bytes[..]).is_err());
    }
    #[test]
    fn rejects_oversized_and_truncated_frames() {
        let mut bytes = VERSION.to_le_bytes().to_vec();
        bytes.extend_from_slice(&((MAX_FRAME + 1) as u32).to_le_bytes());
        assert!(read_frame::<String>(&bytes[..]).is_err());
        assert!(read_frame::<String>(&[1, 0, 0][..]).is_err());
        assert!(write_frame(Vec::new(), &"x".repeat(MAX_FRAME)).is_err());
    }
}
