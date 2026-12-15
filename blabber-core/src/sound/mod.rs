mod device;
mod dsp;
mod handler;
mod input;
mod output;
mod denoise;

pub use device::AudioDeviceInfo;
pub use handler::{decode_mp3_to_wire_rate, DecodedSound, SoundHandler};
pub use output::{MixSource, VoiceHandle};

/// Sample rate of everything between the devices: mixing, codec and network.
const WIRE_SAMPLE_RATE: u32 = 48000;
