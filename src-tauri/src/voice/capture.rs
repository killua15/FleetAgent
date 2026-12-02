//! Microphone capture on its own thread.
//!
//! `cpal::Stream` is not `Send` on macOS, so it is created, played and dropped
//! on one dedicated thread; the rest of the app holds a [`Recording`] — a stop
//! signal and the thread's handle — which is.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Past this the buffer stops growing. The frontend stops the recording at the
/// same mark, so this only matters if it doesn't.
pub const MAX_SECONDS: u32 = 120;

/// How often the level meter hears from us.
const LEVEL_EVERY: Duration = Duration::from_millis(50);

pub struct Captured {
    /// Mono, `[-1, 1]`.
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

impl Captured {
    pub fn seconds(&self) -> f32 {
        self.samples.len() as f32 / self.sample_rate.max(1) as f32
    }

    /// Loudest absolute sample. Exactly zero across a whole recording is what
    /// macOS delivers when the app has no microphone permission — the stream
    /// opens fine and plays silence.
    pub fn peak(&self) -> f32 {
        self.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    }
}

pub struct Recording {
    stop: mpsc::Sender<()>,
    handle: JoinHandle<Captured>,
}

impl Recording {
    /// Stops the stream and hands back everything captured.
    pub fn finish(self) -> Result<Captured, String> {
        let _ = self.stop.send(());
        self.handle.join().map_err(|_| "the recording thread crashed".to_string())
    }
}

/// Opens the default input device and starts recording. Returns once the
/// stream is actually playing, or with the reason it couldn't.
///
/// `on_level` gets the RMS of the most recent audio every ~50 ms, from the
/// recording thread.
pub fn start(on_level: impl Fn(f32) + Send + 'static) -> Result<Recording, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();

    let handle = std::thread::Builder::new()
        .name("voice-capture".into())
        .spawn(move || {
            let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
            let level = Arc::new(AtomicU32::new(0));
            let (stream, sample_rate) = match open_stream(samples.clone(), level.clone()) {
                Ok(ok) => ok,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return Captured { samples: Vec::new(), sample_rate: 16_000 };
                }
            };
            let _ = ready_tx.send(Ok(()));

            loop {
                match stop_rx.recv_timeout(LEVEL_EVERY) {
                    Err(mpsc::RecvTimeoutError::Timeout) => on_level(f32::from_bits(level.load(Ordering::Relaxed))),
                    // A stop, or the `Recording` was dropped without one.
                    _ => break,
                }
            }
            drop(stream);
            let samples = std::mem::take(&mut *samples.lock().unwrap_or_else(|p| p.into_inner()));
            Captured { samples, sample_rate }
        })
        .map_err(|e| format!("could not start the recording thread: {e}"))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Recording { stop: stop_tx, handle }),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err("the recording thread exited before opening the microphone".to_string()),
    }
}

fn open_stream(samples: Arc<Mutex<Vec<f32>>>, level: Arc<AtomicU32>) -> Result<(cpal::Stream, u32), String> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or("no microphone found — is an input device connected?")?;
    let supported = device.default_input_config().map_err(|e| format!("the microphone can't be opened: {e}"))?;
    let config = supported.config();
    let sample_rate = config.sample_rate;
    let channels = usize::from(config.channels.max(1));
    let max_samples = (sample_rate * MAX_SECONDS) as usize;

    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&device, config, channels, max_samples, samples, level),
        cpal::SampleFormat::I16 => build::<i16>(&device, config, channels, max_samples, samples, level),
        cpal::SampleFormat::U16 => build::<u16>(&device, config, channels, max_samples, samples, level),
        cpal::SampleFormat::I32 => build::<i32>(&device, config, channels, max_samples, samples, level),
        cpal::SampleFormat::F64 => build::<f64>(&device, config, channels, max_samples, samples, level),
        other => return Err(format!("the microphone uses a sample format dictation doesn't handle ({other:?})")),
    }?;
    stream.play().map_err(|e| format!("the microphone can't start recording: {e}"))?;
    Ok((stream, sample_rate))
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    max_samples: usize,
    samples: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _| {
                let mono = downmix(data, channels);
                level.store(rms(&mono).to_bits(), Ordering::Relaxed);
                if let Ok(mut buf) = samples.lock() {
                    let room = max_samples.saturating_sub(buf.len());
                    buf.extend(mono.into_iter().take(room));
                }
            },
            |e| log::warn!("voice: microphone stream error: {e}"),
            None,
        )
        .map_err(|e| format!("the microphone can't be opened: {e}"))
}

/// The microphone left open for the wake phrase: nothing is kept, every chunk
/// goes to `on_chunk` (mono, at `rate`) and is forgotten.
pub struct Listening {
    stop: mpsc::Sender<()>,
    handle: Option<JoinHandle<()>>,
    pub rate: u32,
}

impl Listening {
    /// For the self-test: a thread that plays a recording instead of the
    /// microphone, stopped the same way.
    #[cfg(all(target_os = "macos", debug_assertions))]
    pub(crate) fn from_thread(stop: mpsc::Sender<()>, handle: JoinHandle<()>, rate: u32) -> Self {
        Self { stop, handle: Some(handle), rate }
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Opens the default microphone and streams it to `on_chunk` until dropped.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn listen(on_chunk: impl FnMut(&[f32]) + Send + 'static) -> Result<Listening, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let sink = Arc::new(Mutex::new(on_chunk));
    let handle = std::thread::Builder::new()
        .name("voice-wake-capture".into())
        .spawn(move || {
            let opened = (|| {
                let host = cpal::default_host();
                let device = host.default_input_device().ok_or("no microphone found — is an input device connected?")?;
                let supported = device.default_input_config().map_err(|e| format!("the microphone can't be opened: {e}"))?;
                let config = supported.config();
                let rate = config.sample_rate;
                let channels = usize::from(config.channels.max(1));
                let stream = match supported.sample_format() {
                    cpal::SampleFormat::F32 => stream_to::<f32>(&device, config, channels, sink),
                    cpal::SampleFormat::I16 => stream_to::<i16>(&device, config, channels, sink),
                    cpal::SampleFormat::U16 => stream_to::<u16>(&device, config, channels, sink),
                    cpal::SampleFormat::I32 => stream_to::<i32>(&device, config, channels, sink),
                    cpal::SampleFormat::F64 => stream_to::<f64>(&device, config, channels, sink),
                    other => return Err(format!("the microphone uses a sample format dictation doesn't handle ({other:?})")),
                }?;
                stream.play().map_err(|e| format!("the microphone can't start recording: {e}"))?;
                Ok::<_, String>((stream, rate))
            })();
            match opened {
                Ok((stream, rate)) => {
                    let _ = ready_tx.send(Ok(rate));
                    let _ = stop_rx.recv();
                    drop(stream);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
        })
        .map_err(|e| format!("could not start the listening thread: {e}"))?;
    match ready_rx.recv() {
        Ok(Ok(rate)) => Ok(Listening { stop: stop_tx, handle: Some(handle), rate }),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err("the listening thread exited before opening the microphone".to_string()),
    }
}

fn stream_to<T>(device: &cpal::Device, config: cpal::StreamConfig, channels: usize, sink: Arc<Mutex<impl FnMut(&[f32]) + Send + 'static>>) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _| {
                let mono = downmix(data, channels);
                if let Ok(mut f) = sink.lock() {
                    f(&mono);
                }
            },
            |e| log::warn!("voice: listening stream error: {e}"),
            None,
        )
        .map_err(|e| format!("the microphone can't be opened: {e}"))
}

/// Interleaved frames to mono by averaging channels.
fn downmix<T>(data: &[T], channels: usize) -> Vec<f32>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    data.chunks(channels).map(|frame| frame.iter().map(|s| <f32 as FromSample<T>>::from_sample_(*s)).sum::<f32>() / frame.len() as f32).collect()
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_frames_are_averaged_into_one_channel() {
        assert_eq!(downmix(&[1.0f32, 0.0, 0.5, 0.5, -1.0, 1.0], 2), vec![0.5, 0.5, 0.0]);
    }

    #[test]
    fn integer_samples_are_scaled_to_unit_range() {
        let mono = downmix(&[i16::MAX, i16::MIN], 1);
        assert!((mono[0] - 1.0).abs() < 1e-3 && (mono[1] + 1.0).abs() < 1e-3, "got {mono:?}");
    }

    #[test]
    fn rms_of_a_constant_is_its_magnitude() {
        assert!((rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-6);
        assert_eq!(rms(&[]), 0.0);
    }

    #[test]
    fn a_silent_recording_has_zero_peak() {
        let c = Captured { samples: vec![0.0; 16_000], sample_rate: 16_000 };
        assert_eq!(c.peak(), 0.0);
        assert!((c.seconds() - 1.0).abs() < 1e-6);
    }
}
