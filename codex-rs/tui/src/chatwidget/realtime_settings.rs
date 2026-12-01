//! Voice settings hierarchy with parent navigation; selections apply to subsequent conversations.

use super::*;
use crate::bottom_pane::MultiSelectItem;
use crate::bottom_pane::MultiSelectPicker;
use codex_config::config_toml::MicrophoneChannels;
use codex_protocol::protocol::RealtimeVoice;
use codex_protocol::protocol::RealtimeVoicesList;
use codex_realtime_webrtc::AudioDevice;
use codex_realtime_webrtc::AudioDeviceKind;

fn back_item(parent: fn() -> AppEvent) -> SelectionItem {
    SelectionItem {
        name: "返回".to_string(),
        actions: vec![Box::new(move |tx| tx.send(parent()))],
        dismiss_on_select: true,
        ..Default::default()
    }
}

impl ChatWidget {
    pub(super) fn realtime_audio_settings(
        &mut self,
    ) -> Option<codex_config::config_toml::RealtimeAudioToml> {
        match self.local_settings.audio.clone() {
            Ok(audio) => Some(audio),
            Err(error) => {
                self.add_error_message(error);
                None
            }
        }
    }

    pub(crate) fn open_realtime_settings(&mut self) {
        self.bottom_pane.show_selection_view(SelectionViewParams {
            title: Some("语音设置".to_string()),
            items: vec![
                SelectionItem {
                    name: "设置音频设备".to_string(),
                    actions: vec![Box::new(|tx| tx.send(AppEvent::OpenRealtimeSoundDevices))],
                    dismiss_on_select: true,
                    ..Default::default()
                },
                SelectionItem {
                    name: "选择音色".to_string(),
                    actions: vec![Box::new(|tx| tx.send(AppEvent::OpenRealtimeVoices))],
                    dismiss_on_select: true,
                    ..Default::default()
                },
            ],
            footer_hint: Some(standard_popup_hint_line()),
            ..SelectionViewParams::picker()
        });
    }

    pub(crate) fn open_realtime_voices(
        &mut self,
        current: Option<RealtimeVoice>,
        voices: RealtimeVoicesList,
    ) {
        let mut items: Vec<SelectionItem> = voices
            .v3
            .into_iter()
            .map(|voice| SelectionItem {
                name: voice.wire_name().to_string(),
                is_current: Some(voice) == current,
                actions: vec![Box::new(move |tx| {
                    tx.send(AppEvent::PersistRealtimeVoiceSelection { voice });
                })],
                dismiss_on_select: true,
                ..Default::default()
            })
            .collect();
        items.push(back_item(|| AppEvent::OpenRealtimeSettings));
        self.bottom_pane.show_selection_view(SelectionViewParams {
            title: Some("选择音色".to_string()),
            subtitle: Some("将在下一次语音对话中生效。".to_string()),
            footer_hint: Some(standard_popup_hint_line()),
            items,
            on_cancel: Some(Box::new(|tx| tx.send(AppEvent::OpenRealtimeSettings))),
            ..SelectionViewParams::picker()
        });
    }

    pub(crate) fn open_realtime_sound_devices(&mut self) {
        let Some(audio) = self.realtime_audio_settings() else {
            return;
        };
        let mut items = Vec::new();
        for (kind, label, selected) in [
            (AudioDeviceKind::Input, "输入设备", audio.microphone),
            (AudioDeviceKind::Output, "输出设备", audio.speaker),
        ] {
            items.push(SelectionItem {
                name: label.into(),
                description: Some(selected.unwrap_or_else(|| "系统默认".into())),
                actions: vec![Box::new(move |tx| {
                    tx.send(AppEvent::OpenRealtimeDevicePicker { kind })
                })],
                dismiss_on_select: true,
                ..Default::default()
            });
        }
        items.push(back_item(|| AppEvent::OpenRealtimeSettings));
        self.bottom_pane.show_selection_view(SelectionViewParams {
            title: Some("音频设备".to_string()),
            subtitle: Some("将在下一次语音对话中生效。".into()),
            footer_hint: Some(standard_popup_hint_line()),
            items,
            on_cancel: Some(Box::new(|tx| tx.send(AppEvent::OpenRealtimeSettings))),
            ..SelectionViewParams::picker()
        });
    }

    pub(crate) fn open_realtime_device_picker(
        &mut self,
        kind: AudioDeviceKind,
        devices: Vec<AudioDevice>,
    ) {
        let Some(audio) = self.realtime_audio_settings() else {
            return;
        };
        let (title, current) = match kind {
            AudioDeviceKind::Input => ("输入设备", audio.microphone),
            AudioDeviceKind::Output => ("输出设备", audio.speaker),
        };
        let selected = devices
            .iter()
            .find(|device| {
                current
                    .as_ref()
                    .map_or(device.is_default, |name| *name == device.name)
            })
            .cloned();
        let ambiguous: std::collections::HashSet<_> = devices
            .iter()
            .filter(|device| {
                devices
                    .iter()
                    .filter(|other| other.name == device.name)
                    .count()
                    > 1
            })
            .map(|device| device.name.clone())
            .collect();
        let mut items: Vec<SelectionItem> = std::iter::once(/*value*/ None)
            .chain(devices.into_iter().map(Some))
            .map(|device| {
                let name = device.map(|device| device.name);
                let is_current = name == current;
                let disabled_reason = name
                    .as_ref()
                    .filter(|name| ambiguous.contains(*name))
                    .map(|_| "存在同名设备，请使用系统默认。".into());
                SelectionItem {
                    name: name.clone().unwrap_or_else(|| "系统默认".into()),
                    is_current,
                    disabled_reason,
                    actions: vec![Box::new(move |tx| {
                        tx.send(AppEvent::PersistRealtimeDevice {
                            kind,
                            name: name.clone(),
                        })
                    })],
                    dismiss_on_select: true,
                    ..Default::default()
                }
            })
            .collect();
        if kind == AudioDeviceKind::Input
            && let Some(device) = selected.filter(|device| device.channels >= 3)
        {
            let parent = items.iter().position(|item| item.is_current).unwrap_or(0);
            items.insert(
                parent + 1,
                SelectionItem {
                    name: "输入声道".into(),
                    child_label: Some('a'),
                    description: Some(audio.microphone_channel.as_ref().map_or_else(
                        || "全部声道（混合）".into(),
                        |channels| {
                            format!(
                                "输入 {}",
                                channels
                                    .as_slice()
                                    .iter()
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        },
                    )),
                    actions: vec![Box::new(move |tx| {
                        tx.send(AppEvent::OpenRealtimeInputChannels {
                            device: device.clone(),
                        })
                    })],
                    dismiss_on_select: true,
                    ..Default::default()
                },
            );
        }
        items.push(back_item(|| AppEvent::OpenRealtimeSoundDevices));
        self.bottom_pane.show_selection_view(SelectionViewParams {
            title: Some(title.into()),
            subtitle: Some("将在下一次语音对话中生效。".into()),
            items,
            footer_hint: Some(standard_popup_hint_line()),
            on_cancel: Some(Box::new(|tx| tx.send(AppEvent::OpenRealtimeSoundDevices))),
            ..SelectionViewParams::picker()
        });
    }

    pub(crate) fn open_realtime_input_channels(&mut self, microphone: AudioDevice) {
        let Some(audio) = self.realtime_audio_settings() else {
            return;
        };
        let current = audio.microphone_channel;
        let count = microphone.channels;
        let picker = MultiSelectPicker::builder(
            format!("麦克风：{}", microphone.name),
            Some("选择要混合的输入声道，至少选择一个。".into()),
            self.app_event_tx.clone(),
        )
        .list_keymap(self.bottom_pane.list_keymap())
        .items(
            (1..=count)
                .map(|number| MultiSelectItem {
                    id: number.to_string(),
                    name: format!("输入 {number}"),
                    enabled: current.as_ref().is_none_or(|channels| {
                        channels
                            .as_slice()
                            .iter()
                            .any(|channel| channel.get() == number)
                    }),
                    ..Default::default()
                })
                .collect(),
        )
        .require_selection()
        .on_preview(|items| {
            items
                .iter()
                .all(|item| !item.enabled)
                .then(|| "请至少选择一个输入声道。".red().into())
        })
        .on_confirm(move |ids, tx| {
            let selected: Vec<_> = (1..=count)
                .filter(|number| ids.contains(&number.to_string()))
                .filter_map(std::num::NonZeroU16::new)
                .collect();
            let channel = if selected.len() == usize::from(count) {
                None
            } else if selected.len() == 1 {
                selected.first().copied().map(MicrophoneChannels::Single)
            } else {
                Some(MicrophoneChannels::Multiple(selected))
            };
            tx.send(AppEvent::PersistRealtimeInputChannel { channel });
        })
        .on_cancel(|tx| {
            tx.send(AppEvent::OpenRealtimeDevicePicker {
                kind: AudioDeviceKind::Input,
            })
        })
        .build();
        self.bottom_pane.show_view(Box::new(picker));
    }

    pub(crate) fn set_realtime_voice(&mut self, voice: Option<RealtimeVoice>) {
        self.config.realtime.voice = voice;
    }

    pub(crate) fn on_realtime_voice_saved(&mut self, voice: RealtimeVoice) {
        self.set_realtime_voice(Some(voice));
        self.add_info_message(
            format!(
                "音色已设为 {}，将在下一次语音对话中生效。",
                voice.wire_name()
            ),
            /*hint*/ None,
        );
    }
}

#[cfg(test)]
#[path = "realtime_settings_tests.rs"]
mod tests;
