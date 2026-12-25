use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat, StreamConfig};

use super::denoise::Denoiser;
use super::device::{devices_with_default, find_input_device, AudioDeviceInfo};
use super::dsp::{downmix_to_mono, LinearResampler, RmsLeveler};
use super::WIRE_SAMPLE_RATE;

pub(crate) type CaptureListener = Box<dyn FnMut(&[f32]) + Send + 'static>;

/// Input
/// Holds
///     - Device Selection
///     - Mute State
///     - Noise Suppression State
pub struct Input {
    muted: Arc<AtomicBool>,
    noise_suppression: Arc<AtomicBool>,
    state: Mutex<InputState>
}

impl Input {
    pub(super) fn new() -> Self {
        Self {
            muted: Arc::new(AtomicBool::new(false)),
            noise_suppression: Arc::new(AtomicBool::new(true)),
            state: Mutex::new(InputState::default()),
        }
    }

    // get all input devices
    pub(super) fn list_devices() -> Result<Vec<AudioDeviceInfo>> {
        let host = cpal::default_host();
        let default = host.default_input_device().and_then(|d| d.name().ok());
        Ok(devices_with_default(host.input_devices()?, default))
    }

    pub(super) fn device(&self) -> Option<String> {
        self.state.lock().unwrap().device.clone()
    }

    pub(super) fn set_device(&self, name: Option<String>) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        state.device = name.clone();
        if let Some(engine) = &state.engine {
            engine.set_device(name)?;
        }
        Ok(())
    }
    
    /// set the mic muted state
    pub(super) fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }
    
    /// get the mic muted state
    pub(super) fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }
    
    /// turn noise suppression on or off, also works mid-call
    pub(super) fn set_noise_suppression(&self, enabled: bool) {
        self.noise_suppression.store(enabled, Ordering::Relaxed);
    }

    /// get the noise suppression state
    pub(super) fn noise_suppression(&self) -> bool {
        self.noise_suppression.load(Ordering::Relaxed)
    }

    /// start the capture
    pub(super) fn start_capture(&self, listener: CaptureListener) -> Result<u64> {
        let mut state = self.state.lock().unwrap();
        if state.engine.is_none() {
            state.engine = Some(InputEngine::start(
                self.muted.clone(),
                self.noise_suppression.clone(),
                state.device.clone(),
            )?);
        }
        state.engine.as_ref().unwrap().set_listener(Some(listener))?;
        let id = state.next_id;
        state.next_id += 1;
        state.owner = Some(id);
        Ok(id)
    }

    /// stop the capture
    pub(super) fn stop_capture(&self, id: u64) {
        let mut state = self.state.lock().unwrap();
        if state.owner == Some(id) {
            state.owner = None;
            state.engine = None;
        }
    }
}

#[derive(Default)]
struct InputState {
    device: Option<String>,
    engine: Option<InputEngine>,
    owner: Option<u64>, // which currently is using the mic
    next_id: u64, // give each capture its own number
}

enum InputCommand {
    SetDevice(Option<String>),
    SetListener(Option<CaptureListener>),
    Shutdown,
}


struct InputEngine {
    cmd_tx: std::sync::mpsc::Sender<InputCommand>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl InputEngine {
    fn start(muted: Arc<AtomicBool>, noise_suppression: Arc<AtomicBool>, initial_device: Option<String>) -> Result<Self> {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        // start the input thread
        let join = std::thread::spawn(move || {
            input_thread_main(muted, noise_suppression, initial_device, cmd_rx, ready_tx);
        });
        
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { cmd_tx, join: Some(join) }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(anyhow!("input audio thread exited before starting")),
        }
    }

    fn set_device(&self, name: Option<String>) -> Result<()> {
        self.cmd_tx
            .send(InputCommand::SetDevice(name))
            .map_err(|_| anyhow!("input audio thread is not running"))
    }
 
    fn set_listener(&self, listener: Option<CaptureListener>) -> Result<()> {
        self.cmd_tx
            .send(InputCommand::SetListener(listener))
            .map_err(|_| anyhow!("input audio thread is not running"))
    }
    
}

impl Drop for InputEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(InputCommand::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn input_thread_main(
    muted: Arc<AtomicBool>,
    noise_suppression: Arc<AtomicBool>,
    initial_device: Option<String>,
    cmd_rx: std::sync::mpsc::Receiver<InputCommand>,
    ready_tx: std::sync::mpsc::Sender<Result<()>>,
) {
    let listener: Arc<Mutex<Option<CaptureListener>>> = Arc::new(Mutex::new(None));
    let mut device = initial_device;
    let mut stream = match build_input_stream_for(&device, listener.clone(), muted.clone(), noise_suppression.clone()) {
        Ok(s) => {
            let _ = ready_tx.send(Ok(()));
            Some(s)
        }
        Err(e) => {
            let _ = ready_tx.send(Err(anyhow!("{e:#}")));
            None
        }
    };
 
    loop {
        match cmd_rx.recv() {
            Ok(InputCommand::SetDevice(name)) => {
                device = name;
                stream = match build_input_stream_for(&device, listener.clone(), muted.clone(), noise_suppression.clone()) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        eprintln!("failed to switch input device: {e:#}");
                        None
                    }
                };
            }
            Ok(InputCommand::SetListener(l)) => {
                *listener.lock().unwrap() = l;
            }
            Ok(InputCommand::Shutdown) | Err(_) => break,
        }
    }
    drop(stream);
}

fn build_input_stream_for(
    device_name: &Option<String>,
    listener: Arc<Mutex<Option<CaptureListener>>>,
    muted: Arc<AtomicBool>,
    noise_suppression: Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    let host = cpal::default_host();
    let device = find_input_device(&host, device_name)?;
    let supported_config = device.default_input_config().context("no supported input config")?;
    let native_rate = supported_config.sample_rate().0;
    let channels = supported_config.channels();
 
    let mut resampler = LinearResampler::new(native_rate, WIRE_SAMPLE_RATE);
    let mut denoiser = Denoiser::new(noise_suppression);
    let mut leveler = RmsLeveler::new();
    let stream = open_input_stream(
        &device,
        supported_config,
        move |data: &[f32]| {
            if muted.load(Ordering::Relaxed) {
                return;
            }
            let mono = downmix_to_mono(data, channels);
            let resampled = resampler.process(&mono);
            // denoise before leveling, so the leveler doesn't turn the noise up
            denoiser.push(&resampled, |frame| {
                let leveled = leveler.process(frame, WIRE_SAMPLE_RATE);
                if let Some(cb) = listener.lock().unwrap().as_mut() {
                    cb(&leveled);
                }
            });
        },
        |err| eprintln!("audio capture error: {err}"),
    )?;
    stream.play().context("failed to start capture stream")?;
    Ok(stream)
}

fn open_input_stream(
    device: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    mut process: impl FnMut(&[f32]) + Send + 'static,
    err_fn: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream> {
    let format = config.sample_format();
    let stream_config: StreamConfig = config.into();
 
    macro_rules! build {
        ($sample_ty:ty) => {
            device.build_input_stream(
                &stream_config,
                move |data: &[$sample_ty], _: &cpal::InputCallbackInfo| {
                    let converted: Vec<f32> = data.iter().map(|&s| s.to_sample::<f32>()).collect();
                    process(&converted);
                },
                err_fn,
                None,
            )
        };
    }
 
    let stream = match format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        SampleFormat::I8 => build!(i8),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        SampleFormat::U8 => build!(u8),
        SampleFormat::U16 => build!(u16),
        SampleFormat::U32 => build!(u32),
        other => return Err(anyhow!("unsupported input sample format: {other}")),
    }
    .context("failed to build input stream")?;
 
    Ok(stream)
}

#[cfg(test)]
#[path = "../unit_tests/sound/input.rs"]
mod tests;
