import { invoke } from '@tauri-apps/api/core';

export interface AudioDeviceInfo {
  name: string;
  is_default: boolean;
}

export interface AudioDevicesResponse {
  inputs: AudioDeviceInfo[];
  outputs: AudioDeviceInfo[];
  selected_input: string | null;
  selected_output: string | null;
}

export type SoundEffect =
  | 'message-send'
  | 'message-receive'
  | 'call-join'
  | 'call-leave'
  | 'mute'
  | 'unmute'
  | 'click'
  | 'test';

export interface SoundEffectSetting {
  effect: SoundEffect;
  enabled: boolean;
}

export const api = {
  createIdentity: (displayName: string, password: string) =>
    invoke<string>('create_identity', { displayName, password }),
  login: (displayName: string, password: string) =>
    invoke<string>('login', { displayName, password }),
  logout: () => invoke<void>('logout'),
  myEndpointId: () => invoke<string>('my_endpoint_id'),
  deleteIdentity: (displayName: string) => invoke<void>('delete_identity', { displayName }),
  listIdentities: () => invoke<string[]>('list_identities'),
  listAudioDevices: () => invoke<AudioDevicesResponse>('list_audio_devices'),
  setInputDevice: (deviceName: string | null) => invoke<void>('set_input_device', { deviceName }),
  setOutputDevice: (deviceName: string | null) => invoke<void>('set_output_device', { deviceName }),
  playSoundEffect: (effect: SoundEffect) => invoke<void>('play_sound_effect', { effect }),
  soundEffects: () => invoke<SoundEffectSetting[]>('sound_effects'),
  setSoundEffectEnabled: (effect: SoundEffect, enabled: boolean) =>
    invoke<SoundEffectSetting[]>('set_sound_effect_enabled', { effect, enabled }),
};
