use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait};

#[derive(Debug, Clone, serde::Serialize)]
pub struct AudioDeviceInfo{
    pub name: String,
    pub is_default: bool,
}

 
pub fn devices_with_default(devices: impl Iterator<Item = cpal::Device>, default: Option<String>) -> Vec<AudioDeviceInfo> {
    devices
        .filter_map(|d| d.name().ok())
        .map(|name| {
            let is_default = default.as_deref() == Some(name.as_str());
            AudioDeviceInfo { name, is_default }
        })
        .collect()
}
 
pub fn find_output_device(host: &cpal::Host, name: &Option<String>) -> Result<cpal::Device> {
    match name {
        Some(wanted) => host
            .output_devices()?
            .find(|d| d.name().ok().as_deref() == Some(wanted.as_str()))
            .ok_or_else(|| anyhow!("output device '{wanted}' not found")),
        None => host
            .default_output_device()
            .ok_or_else(|| anyhow!("no default output device available")),
    }
}

pub fn find_input_device(host: &cpal::Host, name: &Option<String>) -> Result<cpal::Device> {
    match name {
        Some(wanted) => host
            .input_devices()?
            .find(|d| d.name().ok().as_deref() == Some(wanted.as_str()))
            .ok_or_else(|| anyhow!("input device '{wanted}' not found")),
        None => host
            .default_input_device()
            .ok_or_else(|| anyhow!("no default input device available")),
    }
}

#[cfg(test)]
#[path = "../unit_tests/sound/device.rs"]
mod tests;
