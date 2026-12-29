//! Microphone capture for Music Assistant room correction sessions.
//!
//! Streams one channel of an audio input to the server's capture route as
//! s24le mono frames, for as long as the session wants audio.

use crate::http_client::connect_websocket;
use crate::sendspin::devices::device_identity;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Message as WsMessage};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const CAPTURE_ROUTE: &str = "/room_correction/capture";
const MAX_SAMPLE_RATE: u32 = 48000;
/// Error the web matches when the input runs above `MAX_SAMPLE_RATE`.
const RATE_TOO_HIGH: &str = "sample_rate_too_high";
/// Error the web matches when the system refuses the microphone.
const MICROPHONE_DENIED: &str = "microphone_permission_denied";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// Callback buffers waiting for the socket. When it is full, buffers are dropped.
/// With capture times the server fills the gap with silence, and without them the capture ends.
const FRAME_QUEUE: usize = 1024;
/// ALSA plugin inputs time a buffer by when its callback runs, not by when it was recorded.
const CAPTURE_TIMES: bool = !cfg!(target_os = "linux");
const FULL_SCALE: f32 = 8_388_608.0;
/// cpal lists this many channels for an ALSA plugin input, which converts to any channel count.
const PLUGIN_CHANNELS: u16 = 64;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioInput {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub channels: u16,
}

struct Capture {
    session_id: String,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

struct Connection<S, I> {
    ws: WebSocketStream<S>,
    input: I,
    frames: mpsc::Receiver<Vec<u8>>,
    errors: mpsc::UnboundedReceiver<String>,
}

static CAPTURE: tokio::sync::Mutex<Option<Capture>> = tokio::sync::Mutex::const_new(None);
/// Counts the calls to `stop`, so a start that one of them overtook does not run.
static STOPS: AtomicU64 = AtomicU64::new(0);

/// List the audio inputs, the system default first.
pub fn list_inputs() -> Result<Vec<AudioInput>, String> {
    let host = cpal::default_host();
    let default_id = host
        .default_input_device()
        .and_then(|device| device_identity(&device));
    let devices = host
        .input_devices()
        .map_err(|e| format!("Failed to enumerate audio inputs: {e}"))?;
    let mut inputs: Vec<AudioInput> = devices
        .filter_map(|device| {
            let id = device_identity(&device)?;
            let name = device.description().ok()?.name().to_string();
            let default = device.default_input_config().ok()?;
            let configs: Vec<_> = device.supported_input_configs().ok()?.collect();
            let channels = channel_count(&default, &configs);
            (channels > 0).then_some(AudioInput {
                is_default: default_id.as_deref() == Some(id.as_str()),
                id,
                name,
                channels,
            })
        })
        .collect();
    inputs.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(inputs)
}

/// The number of stops so far, for a caller of `start` to read when its request comes in.
pub fn stops() -> u64 {
    STOPS.load(Ordering::SeqCst)
}

/// Start capturing for a session, replacing a running capture, and resolve once the server accepts it.
pub async fn start(
    session_id: String,
    device_id: String,
    channel: u16,
    stops_seen: u64,
) -> Result<(), String> {
    let (ready_tx, ready_rx) = oneshot::channel();
    {
        let mut current = CAPTURE.lock().await;
        if stops() != stops_seen {
            return Err("Capture stopped".to_string());
        }
        let session = crate::ma_api::current_session()
            .ok_or_else(|| "No active Music Assistant session".to_string())?;
        let url = crate::server_ws_url(&session.server_base_url, CAPTURE_ROUTE);
        stop_capture(&mut current, None).await;
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let capture_session_id = session_id.clone();
        let task = tokio::spawn(async move {
            let connected = tokio::select! {
                result = connect(&url, &session.auth_token, &session_id, device_id, channel) => result,
                _ = &mut stop_rx => Err("Capture stopped".to_string()),
            };
            match connected {
                Ok(connection) => {
                    let _ = ready_tx.send(Ok(()));
                    stream(connection, stop_rx).await;
                }
                Err(error) => {
                    log::warn!("[RoomCorrection] Capture did not start: {error}");
                    let _ = ready_tx.send(Err(error));
                }
            }
        });
        *current = Some(Capture {
            session_id: capture_session_id,
            stop: stop_tx,
            task,
        });
    }
    ready_rx
        .await
        .unwrap_or_else(|_| Err("Capture stopped".to_string()))
}

pub async fn stop() {
    STOPS.fetch_add(1, Ordering::SeqCst);
    stop_capture(&mut *CAPTURE.lock().await, None).await;
}

/// Stop the capture of this session, leaving the capture of another session running.
pub async fn stop_session(session_id: &str) {
    stop_capture(&mut *CAPTURE.lock().await, Some(session_id)).await;
}

async fn stop_capture(current: &mut Option<Capture>, session_id: Option<&str>) {
    let other_session = current
        .as_ref()
        .zip(session_id)
        .is_some_and(|(capture, id)| capture.session_id != id);
    if other_session {
        return;
    }
    let Some(Capture { stop, mut task, .. }) = current.take() else {
        return;
    };
    let _ = stop.send(());
    if tokio::time::timeout(STOP_TIMEOUT, &mut task).await.is_err() {
        task.abort();
    }
}

async fn connect(
    url: &str,
    token: &str,
    session_id: &str,
    device_id: String,
    channel: u16,
) -> Result<Connection<MaybeTlsStream<TcpStream>, cpal::Stream>, String> {
    #[cfg(target_os = "macos")]
    if !microphone_allowed().await.unwrap_or(false) {
        return Err(MICROPHONE_DENIED.to_string());
    }
    let (frames_tx, frames) = mpsc::channel(FRAME_QUEUE);
    let (errors_tx, errors) = mpsc::unbounded_channel();
    let (input, sample_rate, model) =
        tokio::task::spawn_blocking(move || build_input(&device_id, channel, frames_tx, errors_tx))
            .await
            .map_err(|e| format!("Could not open the audio input: {e}"))??;
    let mut ws = tokio::time::timeout(HANDSHAKE_TIMEOUT, connect_websocket(url))
        .await
        .map_err(|_| "Timed out connecting to the server".to_string())?
        .map_err(|e| format!("Could not connect to the server: {e}"))?;
    let auth = json!({ "type": "auth", "token": token });
    let hello = json!({
        "type": "hello",
        "session_id": session_id,
        "sample_rate": sample_rate,
        "channels": 1,
        "format": "s24le",
        "platform": "desktop",
        "device": { "model": model },
        "timestamps": CAPTURE_TIMES,
    });
    for message in [auth, hello] {
        ws.send(WsMessage::Text(message.to_string().into()))
            .await
            .map_err(|e| format!("Could not send to the server: {e}"))?;
    }
    tokio::time::timeout(HANDSHAKE_TIMEOUT, wait_for_ready(&mut ws))
        .await
        .map_err(|_| "Timed out waiting for the server".to_string())??;
    input
        .play()
        .map_err(|e| input_error(&format!("Could not start {model}"), &e))?;
    log::info!(
        "[RoomCorrection] Capturing channel {} of {model} at {sample_rate} Hz",
        channel + 1
    );
    Ok(Connection {
        ws,
        input,
        frames,
        errors,
    })
}

async fn wait_for_ready<S>(ws: &mut WebSocketStream<S>) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    while let Some(message) = ws.next().await {
        match message.map_err(|e| format!("Connection to the server failed: {e}"))? {
            WsMessage::Text(text) if message_type(&text).as_deref() == Some("ready") => {
                return Ok(());
            }
            WsMessage::Text(text) => {
                return Err(format!("Unexpected message from the server: {text}"));
            }
            WsMessage::Close(frame) => return Err(close_reason(frame.as_ref())),
            _ => {}
        }
    }
    Err(close_reason(None))
}

async fn stream<S, I>(connection: Connection<S, I>, mut stop: oneshot::Receiver<()>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Connection {
        ws,
        input,
        mut frames,
        mut errors,
    } = connection;
    let (mut ws_tx, mut ws_rx) = ws.split();
    let reason = loop {
        tokio::select! {
            _ = &mut stop => break "stopped".to_string(),
            Some(frame) = frames.recv() => {
                match tokio::time::timeout(SEND_TIMEOUT, ws_tx.send(WsMessage::Binary(frame.into()))).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => break format!("send failed: {e}"),
                    Err(_) => break "send timed out".to_string(),
                }
            }
            Some(error) = errors.recv() => {
                let report = json!({ "type": "error", "code": "audio_input_failed" });
                let report = ws_tx.send(WsMessage::Text(report.to_string().into()));
                let _ = tokio::time::timeout(SEND_TIMEOUT, report).await;
                break format!("audio input failed: {error}");
            }
            message = ws_rx.next() => match message {
                Some(Ok(WsMessage::Text(text))) => match message_type(&text).as_deref() {
                    Some("done") => break "session done".to_string(),
                    Some("error") => break format!("server reported {text}"),
                    _ => {}
                },
                Some(Ok(WsMessage::Close(frame))) => break close_reason(frame.as_ref()),
                Some(Ok(_)) => {}
                Some(Err(e)) => break format!("connection failed: {e}"),
                None => break close_reason(None),
            },
        }
    };
    drop(input);
    log::info!("[RoomCorrection] Capture ended: {reason}");
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, ws_tx.close()).await;
}

/// Build the input stream for `channel` at the input's default rate, without starting it.
fn build_input(
    device_id: &str,
    channel: u16,
    frames: mpsc::Sender<Vec<u8>>,
    errors: mpsc::UnboundedSender<String>,
) -> Result<(cpal::Stream, u32, String), String> {
    let device = cpal::default_host()
        .input_devices()
        .map_err(|e| format!("Failed to enumerate audio inputs: {e}"))?
        .find(|device| device_identity(device).as_deref() == Some(device_id))
        .ok_or_else(|| format!("Audio input {device_id} was not found"))?;
    let model = device
        .description()
        .map_or_else(|_| device_id.to_string(), |desc| desc.name().to_string());
    let default = device
        .default_input_config()
        .map_err(|e| input_error("Could not read the input config", &e))?;
    let configs: Vec<_> = device
        .supported_input_configs()
        .map_err(|e| input_error("Could not read the input configs", &e))?
        .collect();
    let config = input_config(default, &configs, channel)?;
    let sample_rate = config.sample_rate();
    let sample_format = config.sample_format();
    let config = config.config();
    let channel = usize::from(channel);
    let stream = match sample_format {
        SampleFormat::F32 => build_stream::<f32>(&device, config, channel, frames, errors),
        SampleFormat::F64 => build_stream::<f64>(&device, config, channel, frames, errors),
        SampleFormat::I16 => build_stream::<i16>(&device, config, channel, frames, errors),
        SampleFormat::I24 => build_stream::<cpal::I24>(&device, config, channel, frames, errors),
        SampleFormat::I32 => build_stream::<i32>(&device, config, channel, frames, errors),
        SampleFormat::U16 => build_stream::<u16>(&device, config, channel, frames, errors),
        other => return Err(format!("Unsupported input sample format: {other}")),
    }
    .map_err(|e| input_error(&format!("Could not open {model}"), &e))?;
    Ok((stream, sample_rate, model))
}

/// The channels an input offers to a capture, which opens it at its default rate.
fn channel_count(
    default: &cpal::SupportedStreamConfig,
    configs: &[cpal::SupportedStreamConfigRange],
) -> u16 {
    let channels = capture_configs(default, configs)
        .map(|config| config.channels())
        .max()
        .unwrap_or(0);
    if channels >= PLUGIN_CHANNELS {
        default.channels()
    } else {
        channels
    }
}

/// The default input config, or the one at the default rate with the fewest channels that hold `channel`.
fn input_config(
    default: cpal::SupportedStreamConfig,
    configs: &[cpal::SupportedStreamConfigRange],
    channel: u16,
) -> Result<cpal::SupportedStreamConfig, String> {
    // On macOS, opening the input at another rate changes it for every app that uses the device
    if default.sample_rate() > MAX_SAMPLE_RATE {
        return Err(RATE_TOO_HIGH.to_string());
    }
    if readable(default.sample_format()) && default.channels() > channel {
        return Ok(default);
    }
    capture_configs(&default, configs)
        .filter(|config| config.channels() > channel)
        .min_by_key(|config| {
            (
                config.sample_format() != default.sample_format(),
                config.channels(),
            )
        })
        .map(|config| config.with_sample_rate(default.sample_rate()))
        .ok_or_else(|| format!("The audio input has no channel {}", channel + 1))
}

fn capture_configs<'a>(
    default: &cpal::SupportedStreamConfig,
    configs: &'a [cpal::SupportedStreamConfigRange],
) -> impl Iterator<Item = &'a cpal::SupportedStreamConfigRange> {
    let rate = default.sample_rate();
    configs.iter().filter(move |config| {
        readable(config.sample_format())
            && config.min_sample_rate() <= rate
            && rate <= config.max_sample_rate()
    })
}

fn readable(format: SampleFormat) -> bool {
    matches!(
        format,
        SampleFormat::F32
            | SampleFormat::F64
            | SampleFormat::I16
            | SampleFormat::I24
            | SampleFormat::I32
            | SampleFormat::U16
    )
}

fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channel: usize,
    frames: mpsc::Sender<Vec<u8>>,
    errors: mpsc::UnboundedSender<String>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let dropped = errors.clone();
    device.build_input_stream(
        config,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let capture_time =
                CAPTURE_TIMES.then(|| info.timestamp().capture.as_nanos() as f64 / 1e9);
            let frame = encode_frame(capture_time, data, channels, channel);
            if frames.try_send(frame).is_err() && !CAPTURE_TIMES {
                let _ = dropped.send("audio was dropped while the connection was slow".to_string());
            }
        },
        move |error| {
            if ends_capture(&error) {
                let _ = errors.send(error.to_string());
            }
        },
        None,
    )
}

/// The error of an input that failed to open, or the code the web names when the system refused it.
fn input_error(context: &str, error: &cpal::Error) -> String {
    if error.kind() == cpal::ErrorKind::PermissionDenied {
        MICROPHONE_DENIED.to_string()
    } else {
        format!("{context}: {error}")
    }
}

/// Whether the system allows the app to record, asking the user the first time.
// Returns a channel so the request block, which is not `Send`, is dropped before the caller awaits.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)] // AVFoundation calls through objc2 are `unsafe`, lift the crate deny.
fn microphone_allowed() -> oneshot::Receiver<bool> {
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    let (answer_tx, answer_rx) = oneshot::channel();
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        let _ = answer_tx.send(true);
        return answer_rx;
    };
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::NotDetermined => {
            let answer_tx = std::sync::Mutex::new(Some(answer_tx));
            let handler = block2::RcBlock::new(move |granted: objc2::runtime::Bool| {
                if let Some(answer_tx) = answer_tx.lock().ok().and_then(|mut tx| tx.take()) {
                    let _ = answer_tx.send(granted.as_bool());
                }
            });
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &handler);
            };
        }
        status => {
            let _ = answer_tx.send(status == AVAuthorizationStatus::Authorized);
        }
    }
    answer_rx
}

fn ends_capture(error: &cpal::Error) -> bool {
    match error.kind() {
        cpal::ErrorKind::RealtimeDenied => false,
        cpal::ErrorKind::Xrun => !CAPTURE_TIMES,
        _ => true,
    }
}

/// A capture frame: the capture time as f64le when given, then `channel` of the interleaved samples as s24le.
fn encode_frame<T>(
    capture_time: Option<f64>,
    interleaved: &[T],
    channels: usize,
    channel: usize,
) -> Vec<u8>
where
    T: Copy,
    f32: FromSample<T>,
{
    let mut frame = Vec::with_capacity(8 + interleaved.len() / channels * 3);
    if let Some(time) = capture_time {
        frame.extend_from_slice(&time.to_le_bytes());
    }
    for sample in interleaved.iter().skip(channel).step_by(channels) {
        let value = (f32::from_sample_(*sample) * FULL_SCALE)
            .round()
            .clamp(-FULL_SCALE, FULL_SCALE - 1.0) as i32;
        frame.extend_from_slice(&value.to_le_bytes()[..3]);
    }
    frame
}

fn message_type(text: &str) -> Option<String> {
    let message: Value = serde_json::from_str(text).ok()?;
    message.get("type")?.as_str().map(str::to_string)
}

fn close_reason(frame: Option<&CloseFrame>) -> String {
    frame
        .map(|frame| frame.reason.as_str().to_string())
        .filter(|reason| !reason.is_empty())
        .unwrap_or_else(|| "The server closed the connection".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::Role;

    fn samples(bytes: &[u8]) -> Vec<i32> {
        bytes
            .as_chunks::<3>()
            .0
            .iter()
            .map(|[a, b, c]| i32::from_le_bytes([0, *a, *b, *c]) >> 8)
            .collect()
    }

    #[test]
    fn frame_holds_capture_time_and_the_picked_channel() {
        let interleaved: [i16; 6] = [0, 16384, 0, -16384, 0, 0];
        let frame = encode_frame(Some(12.5), &interleaved, 2, 1);
        assert_eq!(frame.len(), 8 + 3 * 3);
        assert_eq!(f64::from_le_bytes(frame[..8].try_into().unwrap()), 12.5);
        assert_eq!(samples(&frame[8..]), [4_194_304, -4_194_304, 0]);
    }

    #[test]
    fn frame_without_capture_time_keeps_full_scale_in_24_bits() {
        let interleaved: [f32; 4] = [1.0, 0.0, -1.0, 0.0];
        let frame = encode_frame(None, &interleaved, 2, 0);
        assert_eq!(samples(&frame), [8_388_607, -8_388_608]);
    }

    #[test]
    fn a_refused_input_gets_the_code_the_web_names() {
        let refused = input_error(
            "Could not open Mic",
            &cpal::ErrorKind::PermissionDenied.into(),
        );
        assert_eq!(refused, "microphone_permission_denied");
        let missing = input_error(
            "Could not open Mic",
            &cpal::ErrorKind::DeviceNotAvailable.into(),
        );
        assert!(missing.starts_with("Could not open Mic: "));
    }

    fn config(
        channels: u16,
        rates: (u32, u32),
        format: SampleFormat,
    ) -> cpal::SupportedStreamConfigRange {
        cpal::SupportedStreamConfigRange::new(
            channels,
            rates.0,
            rates.1,
            cpal::SupportedBufferSize::Unknown,
            format,
        )
    }

    fn stereo_default() -> cpal::SupportedStreamConfig {
        cpal::SupportedStreamConfig::new(
            2,
            48000,
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::F32,
        )
    }

    #[test]
    fn lists_only_the_channels_the_default_rate_offers() {
        let configs = [
            config(2, (44100, 48000), SampleFormat::F32),
            config(8, (96000, 96000), SampleFormat::F32),
        ];
        assert_eq!(channel_count(&stereo_default(), &configs), 2);
    }

    #[test]
    fn lists_a_plugin_input_with_the_channels_of_its_default() {
        let configs: Vec<_> = (1..=PLUGIN_CHANNELS)
            .map(|channels| config(channels, (8000, 192000), SampleFormat::F32))
            .collect();
        assert_eq!(channel_count(&stereo_default(), &configs), 2);
    }

    #[test]
    fn opens_the_fewest_channels_that_hold_the_channel_in_a_readable_format() {
        let default = cpal::SupportedStreamConfig::new(
            2,
            48000,
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::U32,
        );
        let configs = [
            config(2, (48000, 48000), SampleFormat::U32),
            config(4, (48000, 48000), SampleFormat::U32),
            config(4, (48000, 48000), SampleFormat::I16),
            config(8, (48000, 48000), SampleFormat::I16),
        ];
        let opened = input_config(default, &configs, 1).unwrap();
        assert_eq!(opened.channels(), 4);
        assert_eq!(opened.sample_format(), SampleFormat::I16);
    }

    #[test]
    fn refuses_an_input_above_48_khz_with_the_code_the_web_names() {
        let default = cpal::SupportedStreamConfig::new(
            2,
            96000,
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::F32,
        );
        let configs = [config(2, (44100, 96000), SampleFormat::F32)];
        assert_eq!(
            input_config(default, &configs, 0).unwrap_err(),
            "sample_rate_too_high"
        );
    }

    #[test]
    fn an_overrun_ends_the_capture_only_without_capture_times() {
        assert_eq!(CAPTURE_TIMES, cfg!(any(windows, target_os = "macos")));
        assert_eq!(ends_capture(&cpal::ErrorKind::Xrun.into()), !CAPTURE_TIMES);
        assert!(!ends_capture(&cpal::ErrorKind::RealtimeDenied.into()));
        assert!(ends_capture(&cpal::ErrorKind::DeviceNotAvailable.into()));
    }

    /// Tests that use `CAPTURE` or `STOPS` hold this.
    static LIFECYCLE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn stop_ends_the_capture_of_its_own_session_only() {
        let _lifecycle = LIFECYCLE.lock().await;
        let (stop, stopped) = oneshot::channel();
        let (ended_tx, mut ended) = oneshot::channel();
        let task = tokio::spawn(async move {
            stopped.await.unwrap();
            ended_tx.send(()).unwrap();
        });
        *CAPTURE.lock().await = Some(Capture {
            session_id: "abc".to_string(),
            stop,
            task,
        });

        stop_session("other").await;
        assert!(CAPTURE.lock().await.is_some());
        assert!(ended.try_recv().is_err());
        stop_session("abc").await;
        assert!(CAPTURE.lock().await.is_none());
        assert!(ended.try_recv().is_ok());
    }

    #[tokio::test]
    async fn a_start_that_a_stop_overtook_does_not_run() {
        let _lifecycle = LIFECYCLE.lock().await;
        let stops_seen = stops();
        stop().await;
        let started = start("abc".to_string(), "mic".to_string(), 0, stops_seen).await;
        assert_eq!(started.unwrap_err(), "Capture stopped");
        assert!(CAPTURE.lock().await.is_none());
    }

    type Socket = WebSocketStream<tokio::io::DuplexStream>;

    /// The two ends of a connection that holds `buffer` bytes in flight.
    async fn sockets(buffer: usize) -> (Socket, Socket) {
        let (app, server) = tokio::io::duplex(buffer);
        (
            WebSocketStream::from_raw_socket(app, Role::Client, None).await,
            WebSocketStream::from_raw_socket(server, Role::Server, None).await,
        )
    }

    /// A running capture, with the senders of its audio callback and a receiver that fails once its input is gone.
    struct Running {
        stop: oneshot::Sender<()>,
        frames: mpsc::Sender<Vec<u8>>,
        errors: mpsc::UnboundedSender<String>,
        input: oneshot::Receiver<()>,
        task: tokio::task::JoinHandle<()>,
    }

    fn run(ws: Socket) -> Running {
        let (stop, stop_rx) = oneshot::channel();
        let (frames, frames_rx) = mpsc::channel(FRAME_QUEUE);
        let (errors, errors_rx) = mpsc::unbounded_channel();
        let (input_tx, input) = oneshot::channel();
        let connection = Connection {
            ws,
            input: input_tx,
            frames: frames_rx,
            errors: errors_rx,
        };
        let task = tokio::spawn(stream(connection, stop_rx));
        Running {
            stop,
            frames,
            errors,
            input,
            task,
        }
    }

    #[tokio::test]
    async fn a_capture_sends_audio_until_the_server_is_done() {
        let (app, mut server) = sockets(4096).await;
        let capture = run(app);
        capture.frames.send(vec![1, 2, 3]).await.unwrap();
        let audio = server.next().await.unwrap().unwrap();
        assert_eq!(audio, WsMessage::Binary(vec![1, 2, 3].into()));

        for message in [r#"{"type":"level"}"#, r#"{"type":"done"}"#] {
            server.send(WsMessage::Text(message.into())).await.unwrap();
        }
        let closing = server.next().await.unwrap().unwrap();
        assert!(matches!(closing, WsMessage::Close(_)));
        capture.task.await.unwrap();
        assert!(capture.input.await.is_err());
    }

    #[tokio::test]
    async fn an_input_that_fails_is_reported_and_ends_the_capture() {
        let (app, mut server) = sockets(4096).await;
        let capture = run(app);
        capture.errors.send("unplugged".to_string()).unwrap();
        let report = server.next().await.unwrap().unwrap().into_text().unwrap();
        let report: Value = serde_json::from_str(&report).unwrap();
        assert_eq!(
            report,
            json!({ "type": "error", "code": "audio_input_failed" })
        );
        capture.task.await.unwrap();
    }

    #[tokio::test]
    async fn stop_releases_the_input_before_a_stalled_connection_closes() {
        let (app, _server) = sockets(1).await;
        let capture = run(app);
        capture.stop.send(()).unwrap();
        let released = tokio::time::timeout(CLOSE_TIMEOUT / 2, capture.input).await;
        assert!(released.unwrap().is_err());
        assert!(!capture.task.is_finished());
        capture.task.abort();
    }

    #[tokio::test]
    async fn a_refused_capture_gets_the_reason_of_the_server() {
        let (mut app, mut server) = sockets(4096).await;
        let refusal = CloseFrame {
            code: 4001.into(),
            reason: "unknown_session".into(),
        };
        server.close(Some(refusal)).await.unwrap();
        assert_eq!(
            wait_for_ready(&mut app).await.unwrap_err(),
            "unknown_session"
        );
    }
}
