// SPDX-License-Identifier: LGPL-3.0-or-later

//! The `device_state` a player reports, parsed leniently: unknown fields are ignored and
//! missing optional ones get defaults.

use serde_json::Value;

const MAX_ITEMS: usize = 64;

/// The complete device state a player reported with `device_state`.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct DeviceState {
    /// The player's outputs (devices), at most 64.
    pub outputs: Vec<DeviceOutput>,
    /// Every axis the player knows, at most 64.
    pub axes: Vec<DeviceAxis>,
    /// What the player plays, if it said.
    pub playback: Option<PlaybackState>,
}

/// One output (device) of a player.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct DeviceOutput {
    /// Stable for the session, such as `serial:0`. Use it with [`OfsServer::set_range`](super::OfsServer::set_range).
    pub id: String,
    /// Display text for the device type.
    pub kind: String,
    /// Display text for the device address.
    pub detail: String,
    /// `connected`, `connecting`, `disconnecting`, `disconnected`, `failed`, or a newer value.
    /// `disconnected` when missing.
    pub status: String,
    /// Display text while `failed`.
    pub error: Option<String>,
    /// Update rate in Hz.
    pub rate: Option<f64>,
    /// The TCode axes of this output and their travel ranges.
    pub axes: Vec<DeviceOutputAxis>,
}

/// A TCode axis of one output.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct DeviceOutputAxis {
    /// TCode axis such as `L0`.
    pub axis: String,
    /// Whether the output drives this axis.
    pub enabled: bool,
    /// Lower travel bound, a fraction from 0 to 1.
    pub minimum: f64,
    /// Upper travel bound, a fraction from 0 to 1.
    pub maximum: f64,
}

/// An axis the player knows, across outputs.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct DeviceAxis {
    /// TCode axis such as `L0`.
    pub axis: String,
    /// Display name such as `Up/Down`; the axis code when missing.
    pub name: String,
    /// The script that drives it.
    pub script: Option<String>,
    /// A motion provider name.
    pub motion_provider: Option<String>,
    /// The axis it follows.
    pub link: Option<String>,
    /// Whether it blends back to its script after a seek or media change.
    pub syncing: bool,
}

/// What a player plays, in seconds.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct PlaybackState {
    /// The media name or path.
    pub media: Option<String>,
    /// Whether it plays.
    pub playing: bool,
    /// Position in seconds.
    pub position: f64,
    /// Duration in seconds.
    pub duration: Option<f64>,
    /// Playback speed.
    pub speed: f64,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn items<'a, T>(value: &'a Value, key: &str, parse: impl Fn(&'a Value) -> Option<T>) -> Vec<T> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse).take(MAX_ITEMS).collect())
        .unwrap_or_default()
}

impl DeviceState {
    /// Parses the `data` of a `device_state` command. `None` when it is not an object.
    pub(crate) fn parse(data: &Value) -> Option<Self> {
        data.as_object()?;
        Some(Self {
            outputs: items(data, "outputs", |output| {
                Some(DeviceOutput {
                    id: text(output, "id")?,
                    kind: text(output, "kind").unwrap_or_default(),
                    detail: text(output, "detail").unwrap_or_default(),
                    status: text(output, "status").unwrap_or_else(|| "disconnected".into()),
                    error: text(output, "error"),
                    rate: number(output, "rate"),
                    axes: items(output, "axes", |axis| {
                        Some(DeviceOutputAxis {
                            axis: text(axis, "axis")?,
                            enabled: flag(axis, "enabled"),
                            minimum: number(axis, "minimum").unwrap_or(0.0),
                            maximum: number(axis, "maximum").unwrap_or(1.0),
                        })
                    }),
                })
            }),
            axes: items(data, "axes", |axis| {
                let code = text(axis, "axis")?;
                Some(DeviceAxis {
                    name: text(axis, "name").unwrap_or_else(|| code.clone()),
                    axis: code,
                    script: text(axis, "script"),
                    motion_provider: text(axis, "motionProvider"),
                    link: text(axis, "link"),
                    syncing: flag(axis, "syncing"),
                })
            }),
            playback: data
                .get("playback")
                .filter(|playback| playback.is_object())
                .map(|playback| PlaybackState {
                    media: text(playback, "media"),
                    playing: flag(playback, "playing"),
                    position: number(playback, "position").unwrap_or(0.0),
                    duration: number(playback, "duration"),
                    speed: number(playback, "speed").unwrap_or(1.0),
                }),
        })
    }
}
