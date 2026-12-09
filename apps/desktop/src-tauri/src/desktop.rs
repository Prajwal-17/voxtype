//! Ubuntu adapters. All subprocess arguments are separate: no shell or interpolated commands.
use crate::{
    environment,
    model::{Diagnostic, ShortcutOption},
};
use gio::prelude::*;
use serde::Deserialize;
use std::time::Duration;
use tokio::{process::Command, time::timeout};

const MEDIA_KEYS: &str = "org.gnome.settings-daemon.plugins.media-keys";
const CUSTOM_KEY: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
// Linux KEY_RIGHTALT (100) plus XKB's offset (8). Bind the physical right Alt key.
const RIGHT_ALT: &str = "0x6c";

fn gnome_settings() -> Result<(gio::Settings, gio::Settings), String> {
    let source =
        gio::SettingsSchemaSource::default().ok_or("GNOME keyboard settings are unavailable.")?;
    if source.lookup(MEDIA_KEYS, true).is_none() || source.lookup(CUSTOM_KEY, true).is_none() {
        return Err("Use your desktop's keyboard settings to bind VoxType's command.".into());
    }
    Ok((
        gio::Settings::new(MEDIA_KEYS),
        gio::Settings::with_path(CUSTOM_KEY, environment::shortcut_path()),
    ))
}
pub struct ShortcutSpec {
    pub id: String,
    pub label: String,
    binding: String,
}

const SHORTCUTS: [(&str, &str, &str); 6] = [
    ("right-alt", "Right Alt", RIGHT_ALT),
    ("ctrl-alt-space", "Ctrl Alt Space", "<Control><Alt>space"),
    (
        "ctrl-shift-space",
        "Ctrl Shift Space",
        "<Control><Shift>space",
    ),
    (
        "super-shift-space",
        "Super Shift Space",
        "<Super><Shift>space",
    ),
    ("ctrl-alt-d", "Ctrl Alt D", "<Control><Alt>d"),
    ("f8", "F8", "F8"),
];

pub fn shortcut(shortcut_id: &str) -> Option<ShortcutSpec> {
    if let Some((id, label, binding)) = SHORTCUTS.iter().find(|(id, _, _)| *id == shortcut_id) {
        return Some(ShortcutSpec {
            id: (*id).into(),
            label: (*label).into(),
            binding: (*binding).into(),
        });
    }
    let binding = shortcut_id.strip_prefix("custom:")?;
    if binding.is_empty() || binding.len() > 96 || !binding.is_ascii() {
        return None;
    }
    let mut remainder = binding;
    let mut labels = Vec::new();
    for (token, label) in [
        ("<Control>", "Ctrl"),
        ("<Alt>", "Alt"),
        ("<Shift>", "Shift"),
        ("<Super>", "Super"),
    ] {
        if let Some(rest) = remainder.strip_prefix(token) {
            labels.push(label);
            remainder = rest;
        }
    }
    if remainder.is_empty()
        || !remainder
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        || gtk::gdk::keys::Key::from_name(remainder) == gtk::gdk::keys::constants::VoidSymbol
        || (labels.is_empty() && !is_function_key(remainder))
    {
        return None;
    }
    let key_label = match remainder {
        "space" => "Space".into(),
        "Return" => "Enter".into(),
        "BackSpace" => "Backspace".into(),
        "Page_Up" => "Page Up".into(),
        "Page_Down" => "Page Down".into(),
        "Escape" => "Esc".into(),
        "comma" => ",".into(),
        "period" => ".".into(),
        "slash" => "/".into(),
        "semicolon" => ";".into(),
        "apostrophe" => "'".into(),
        "bracketleft" => "[".into(),
        "bracketright" => "]".into(),
        "backslash" => "\\".into(),
        "minus" => "-".into(),
        "equal" => "=".into(),
        "grave" => "`".into(),
        other => other.replace('_', " ").to_uppercase(),
    };
    labels.push(&key_label);
    Some(ShortcutSpec {
        id: shortcut_id.into(),
        label: labels.join(" "),
        binding: binding.into(),
    })
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('F')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number))
}

pub fn default_shortcut() -> ShortcutSpec {
    shortcut(environment::default_shortcut_id()).expect("default shortcut must be supported")
}

pub fn shortcut_options() -> Vec<ShortcutOption> {
    SHORTCUTS
        .iter()
        .map(|(id, label, _)| ShortcutOption {
            id: (*id).into(),
            label: (*label).into(),
        })
        .collect()
}

// A conflicting entry is stale when its command points at an executable that no
// longer exists (for example, left behind by a renamed or uninstalled app).
// Stale entries are evicted so they neither hijack the key nor block registration.
fn command_executable_missing(binding: &gio::Settings) -> bool {
    let command = binding.string("command");
    if command.is_empty() {
        return false;
    }
    match glib::shell_parse_argv(&command) {
        Ok(argv) => argv
            .first()
            .map(|exe| !std::path::Path::new(exe).exists())
            .unwrap_or(false),
        Err(_) => false,
    }
}

pub fn install_shortcut(shortcut_id: &str) -> Result<(), String> {
    let shortcut = shortcut(shortcut_id).ok_or("Choose a supported recording shortcut.")?;
    let accelerator = &shortcut.binding;
    let (settings, binding) = gnome_settings()?;
    let paths: Vec<String> = settings
        .strv("custom-keybindings")
        .iter()
        .map(|p| p.to_string())
        .collect();
    let mut kept: Vec<String> = Vec::with_capacity(paths.len());
    for path in &paths {
        if path == environment::shortcut_path() {
            kept.push(path.clone());
            continue;
        }
        let existing = gio::Settings::with_path(CUSTOM_KEY, path);
        let existing_binding = existing.string("binding");
        let conflicts = existing_binding.eq_ignore_ascii_case(accelerator)
            || (shortcut.id == "right-alt"
                && matches!(existing_binding.as_str(), "Alt_R" | "ISO_Level3_Shift"));
        if conflicts {
            if command_executable_missing(&existing) {
                continue;
            }
            return Err(format!(
                "{} is already assigned to {}. Remove that binding in Ubuntu Settings, then enable {}’s shortcut again.",
                shortcut.label,
                existing.string("name"),
                environment::app_name(),
            ));
        }
        kept.push(path.clone());
    }
    let executable =
        std::env::current_exe().map_err(|_| "Could not locate the VoxType executable.")?;
    let command = format!(
        "{} toggle",
        glib::shell_quote(executable.as_os_str()).to_string_lossy()
    );
    binding
        .set_string("name", &format!("{} dictation", environment::app_name()))
        .map_err(|e| e.to_string())?;
    binding
        .set_string("command", &command)
        .map_err(|e| e.to_string())?;
    binding
        .set_string("binding", accelerator)
        .map_err(|e| e.to_string())?;
    if !kept.iter().any(|p| p == environment::shortcut_path()) {
        kept.push(environment::shortcut_path().into());
    }
    settings
        .set_strv("custom-keybindings", kept)
        .map_err(|e| e.to_string())?;
    gio::Settings::sync();
    Ok(())
}

pub fn wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE").unwrap_or_default() == "wayland"
}

pub async fn output(program: &str, args: &[&str]) -> Result<std::process::Output, String> {
    timeout(
        Duration::from_secs(4),
        Command::new(program).args(args).kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| format!("{program} took too long to respond."))?
    .map_err(|_| format!("{program} is unavailable. Check desktop setup in Settings."))
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct AudioSource {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub active_port: Option<String>,
    #[serde(default)]
    pub ports: Vec<AudioPort>,
    #[serde(default)]
    pub properties: serde_json::Value,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct AudioPort {
    name: String,
    #[serde(default)]
    availability: String,
    #[serde(default)]
    priority: u32,
}

fn port_unavailable(port: &AudioPort) -> bool {
    matches!(port.availability.as_str(), "not available" | "no")
}

fn external_port(source: &AudioSource) -> Option<&AudioPort> {
    source
        .ports
        .iter()
        .filter(|port| {
            (matches!(port.availability.as_str(), "available" | "yes")
                || (!port_unavailable(port)
                    && source.active_port.as_deref() == Some(port.name.as_str())))
                && (port.name.contains("headset")
                    || port.name.contains("headphone")
                    || port.name.contains("external")
                    || (port.name.starts_with("analog-input-")
                        && port.name.contains("mic")
                        && !port.name.contains("internal")))
        })
        .max_by_key(|port| port.priority)
}

fn preferred_port(source: &AudioSource) -> Option<&str> {
    external_port(source)
        .or_else(|| {
            source
                .ports
                .iter()
                .filter(|port| !port_unavailable(port) && port.name.contains("internal-mic"))
                .max_by_key(|port| port.priority)
        })
        .map(|port| port.name.as_str())
}

fn usable_source(source: &AudioSource) -> bool {
    !source.name.ends_with(".monitor")
        && source.properties["device.class"].as_str() != Some("monitor")
        && !source.name.contains("snd_aloop")
        && !source.description.starts_with("Loopback")
        && (source.ports.is_empty() || source.ports.iter().any(|port| !port_unavailable(port)))
}

fn parse_sources(bytes: &[u8]) -> Result<Vec<AudioSource>, String> {
    let sources: Vec<AudioSource> =
        serde_json::from_slice(bytes).map_err(|_| "Could not read the microphone list.")?;
    Ok(sources.into_iter().filter(usable_source).collect())
}

pub async fn audio_sources() -> Result<Vec<AudioSource>, String> {
    let out = output("pactl", &["--format=json", "list", "sources"]).await?;
    if !out.status.success() {
        return Err("Cannot reach the desktop audio service. Check Sound settings.".into());
    }
    parse_sources(&out.stdout)
}

async fn pactl_text(args: &[&str]) -> Option<String> {
    let out = output("pactl", args).await.ok()?;
    if !out.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!value.is_empty()).then_some(value)
}

async fn default_source() -> Option<String> {
    pactl_text(&["get-default-source"]).await
}

async fn default_sink() -> Option<String> {
    pactl_text(&["get-default-sink"]).await
}

async fn bluetooth_cards() -> Result<Vec<serde_json::Value>, String> {
    let out = output("pactl", &["--format=json", "list", "cards"]).await?;
    if !out.status.success() {
        return Err("Cannot reach the desktop audio service. Check Sound settings.".into());
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|_| "Could not read the Bluetooth device list.".into())
}

// Keep the compatible CVSD codec first: some adapters corrupt mSBC SCO packets.
// Profile switching and capture teardown are automatic; playback is restored afterward.
const HEADSET_PROFILES: [&str; 5] = [
    "headset-head-unit-cvsd",
    "headset-head-unit-msbc",
    "headset-head-unit",
    "headset_head_unit",
    "handsfree_head_unit",
];

fn is_headset_profile(profile: &str) -> bool {
    profile.starts_with("headset-head-unit")
        || matches!(profile, "headset_head_unit" | "handsfree_head_unit")
}

fn headset_profile(card: &serde_json::Value) -> Option<&str> {
    let profiles = card["profiles"].as_object()?;
    HEADSET_PROFILES.iter().copied().find(|candidate| {
        profiles.get(*candidate).is_some_and(|profile| {
            profile["sources"].as_u64().unwrap_or(0) > 0
                && profile["available"].as_bool().unwrap_or(false)
        })
    })
}

fn bluez_identity(name: &str, prefix: &str) -> Option<String> {
    let identity = name.strip_prefix(prefix)?.split('.').next()?;
    if identity.is_empty() {
        None
    } else {
        Some(identity.to_ascii_lowercase())
    }
}

fn bluetooth_source_identity(name: &str) -> Option<String> {
    bluez_identity(name, "bluez_input.").or_else(|| bluez_identity(name, "bluez_source."))
}

fn is_bluetooth_source(source: &AudioSource) -> bool {
    bluetooth_source_identity(&source.name).is_some()
}

fn is_headset_source(source: &AudioSource) -> bool {
    let description = source.description.to_ascii_lowercase();
    is_bluetooth_source(source)
        || source.name.starts_with("alsa_input.usb-")
        || source.properties["device.bus"].as_str() == Some("usb")
        || external_port(source).is_some()
        || [
            "headset",
            "headphone",
            "earbud",
            "buds",
            "airpods",
            "handsfree",
            "hands-free",
        ]
        .iter()
        .any(|word| description.contains(word))
}

fn bluetooth_sink_identity(name: &str) -> Option<String> {
    bluez_identity(name, "bluez_output.").or_else(|| bluez_identity(name, "bluez_sink."))
}

fn matches_output(source: &AudioSource, sink: &str) -> bool {
    source
        .name
        .strip_prefix("alsa_input.")
        .zip(sink.strip_prefix("alsa_output."))
        .is_some_and(|(input, output)| input.split('.').next() == output.split('.').next())
}

pub fn preferred_source(
    sources: &[AudioSource],
    default_source: Option<&str>,
    default_sink: Option<&str>,
) -> Option<String> {
    let sources: Vec<&AudioSource> = sources
        .iter()
        .filter(|source| usable_source(source))
        .collect();
    if let Some(identity) = default_sink.and_then(bluetooth_sink_identity) {
        if let Some(source) = sources.iter().find(|source| {
            bluetooth_source_identity(&source.name).as_deref() == Some(identity.as_str())
        }) {
            return Some(source.name.clone());
        }
    }
    let external: Vec<_> = sources
        .iter()
        .copied()
        .filter(|source| is_headset_source(source))
        .collect();
    let selected = external
        .iter()
        .find(|source| default_sink.is_some_and(|sink| matches_output(source, sink)))
        .or_else(|| {
            external
                .iter()
                .find(|source| Some(source.name.as_str()) == default_source)
        })
        .or_else(|| external.iter().find(|source| !is_bluetooth_source(source)))
        .or_else(|| external.first())
        .copied()
        .or_else(|| {
            sources
                .iter()
                .find(|source| Some(source.name.as_str()) == default_source)
                .copied()
        })
        .or_else(|| sources.first().copied());
    selected.map(|source| source.name.clone())
}

#[derive(Clone, Debug, PartialEq)]
pub struct BluetoothSwitch {
    pub card: String,
    pub profile: String,
    pub previous_profile: String,
}

pub fn find_bluetooth_switch(
    cards: &[serde_json::Value],
    identity: Option<&str>,
) -> Option<BluetoothSwitch> {
    let mut fallback = None;
    for card in cards {
        let Some(name) = card["name"].as_str() else {
            continue;
        };
        if !name.starts_with("bluez_card.") {
            continue;
        }
        let active = card["active_profile"].as_str().unwrap_or_default();
        // Do not wake cards the user has turned off.
        if active.is_empty() || active == "off" || is_headset_profile(active) {
            continue;
        }
        let Some(profile) = headset_profile(card) else {
            continue;
        };
        let switch = BluetoothSwitch {
            card: name.to_string(),
            profile: profile.to_string(),
            previous_profile: active.to_string(),
        };
        if identity
            .is_some_and(|identity| name.eq_ignore_ascii_case(&format!("bluez_card.{identity}")))
        {
            return Some(switch);
        }
        // A request for the playback device must not switch a different headset.
        if identity.is_none() && fallback.is_none() {
            fallback = Some(switch);
        }
    }
    fallback
}

fn bluetooth_source(sources: &[AudioSource], identity: &str) -> Option<String> {
    sources
        .iter()
        .find(|source| {
            usable_source(source)
                && bluetooth_source_identity(&source.name).as_deref() == Some(identity)
        })
        .map(|source| source.name.clone())
}

#[derive(Clone, Debug, PartialEq)]
pub enum InputPlan {
    Use(String),
    Switch {
        identity: String,
        switch: BluetoothSwitch,
    },
    Unavailable,
}

pub fn plan_input(
    sources: &[AudioSource],
    cards: &[serde_json::Value],
    default_source: Option<&str>,
    default_sink: Option<&str>,
) -> InputPlan {
    // The headset used for playback wins even when its mic is hidden by A2DP.
    if let Some(identity) = default_sink.and_then(bluetooth_sink_identity) {
        if let Some(source) = bluetooth_source(sources, &identity) {
            return InputPlan::Use(source);
        }
        // HFP may already be active while PipeWire is still exposing its source.
        // Wait for that headset instead of opening the laptop during the transition.
        if let Some(card) = cards.iter().find(|card| {
            card["name"].as_str().is_some_and(|name| {
                bluez_identity(name, "bluez_card.").as_deref() == Some(identity.as_str())
            })
        }) {
            if let Some(active) = card["active_profile"]
                .as_str()
                .filter(|active| is_headset_profile(active))
            {
                return InputPlan::Switch {
                    identity,
                    switch: BluetoothSwitch {
                        card: card["name"].as_str().unwrap().into(),
                        profile: active.into(),
                        previous_profile: active.into(),
                    },
                };
            }
        }
        if let Some(switch) = find_bluetooth_switch(cards, Some(&identity)) {
            return InputPlan::Switch { identity, switch };
        }
    }
    let source = preferred_source(sources, default_source, default_sink);
    if let Some(source) = source
        .as_ref()
        .and_then(|name| sources.iter().find(|source| &source.name == name))
    {
        if is_headset_source(source) {
            return InputPlan::Use(source.name.clone());
        }
    }
    // A connected Bluetooth headset is still preferable to the built-in mic
    // when Linux has not made it the default output yet.
    if let Some(switch) = find_bluetooth_switch(cards, None) {
        if let Some(identity) = bluez_identity(&switch.card, "bluez_card.") {
            return InputPlan::Switch { identity, switch };
        }
    }
    source.map(InputPlan::Use).unwrap_or(InputPlan::Unavailable)
}

async fn switch_card_profile(card: &str, profile: &str) -> Result<(), String> {
    let out = output("pactl", &["set-card-profile", card, profile]).await?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "pactl set-card-profile {card} {profile} exited with {}",
            out.status
        ))
    }
}

/// A source node appearing in `pactl list sources` is not proof that the new
/// HFP transport has settled. Wait for the card to report a headset profile
/// and keep the same source visible for a short quiet period before opening
/// parec. Otherwise the first seconds can be captured during codec setup.
fn bluetooth_profile_active(cards: &[serde_json::Value], card: &str, profile: &str) -> bool {
    cards.iter().any(|candidate| {
        candidate["name"].as_str() == Some(card)
            && candidate["active_profile"]
                .as_str()
                .is_some_and(|active| active == profile || is_headset_profile(active))
    })
}

const BLUETOOTH_READY_BUDGET: Duration = Duration::from_secs(4);
const BLUETOOTH_READY_STABLE: Duration = Duration::from_millis(250);
const BLUETOOTH_READY_POLL: Duration = Duration::from_millis(100);

async fn probe_bluetooth_ready(
    card: &str,
    profile: &str,
    identity: &str,
) -> (bool, Option<String>) {
    let cards = bluetooth_cards().await.unwrap_or_default();
    let profile_ready = bluetooth_profile_active(&cards, card, profile);
    let source = audio_sources()
        .await
        .ok()
        .and_then(|sources| bluetooth_source(&sources, identity));
    (profile_ready, source)
}

async fn wait_for_bluetooth_ready(card: &str, profile: &str, identity: &str) -> Option<String> {
    wait_for_bluetooth_ready_with(BLUETOOTH_READY_BUDGET, || {
        probe_bluetooth_ready(card, profile, identity)
    })
    .await
}

/// Both probes are bounded by one overall budget. Sequential per-command timeouts
/// must not turn a slow audio service into minutes of waiting before a take.
async fn wait_for_bluetooth_ready_with<F, Fut>(budget: Duration, mut probe: F) -> Option<String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = (bool, Option<String>)>,
{
    let deadline = tokio::time::Instant::now() + budget;
    let mut ready_since: Option<tokio::time::Instant> = None;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return None;
        }
        // Dropping a timed-out probe also kills its bounded pactl child.
        let (profile_ready, source) = match timeout(deadline - now, probe()).await {
            Ok(result) => result,
            Err(_) => return None,
        };
        if profile_ready && source.is_some() {
            match ready_since {
                Some(since) if since.elapsed() >= BLUETOOTH_READY_STABLE => return source,
                Some(_) => {}
                None => ready_since = Some(tokio::time::Instant::now()),
            }
        } else {
            ready_since = None;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return None;
        }
        tokio::time::sleep(BLUETOOTH_READY_POLL.min(deadline - now)).await;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedInput {
    pub device: Option<String>,
    pub restore_profile: Option<(String, String)>,
    pub bluetooth: bool,
}

fn prepared(device: Option<String>, restore_profile: Option<(String, String)>) -> PreparedInput {
    let bluetooth = device
        .as_deref()
        .is_some_and(|device| bluetooth_source_identity(device).is_some());
    PreparedInput {
        device,
        restore_profile,
        bluetooth,
    }
}

fn bluetooth_switch_failed() -> String {
    "The headset microphone could not be opened. Reconnect your headset and try again.".into()
}

pub(crate) async fn restore_card_profile(restore: Option<(String, String)>) -> Option<String> {
    let (card, profile) = restore?;
    for attempt in 0..2 {
        match tokio::time::timeout(
            Duration::from_secs(1),
            output("pactl", &["set-card-profile", &card, &profile]),
        )
        .await
        {
            Ok(Ok(out)) if out.status.success() => return None,
            Ok(Ok(out)) => eprintln!(
                "pactl set-card-profile {card} {profile} exited with {}",
                out.status
            ),
            Ok(Err(error)) => eprintln!("pactl set-card-profile {card} {profile} failed: {error}"),
            Err(_) => eprintln!("pactl set-card-profile {card} {profile} timed out"),
        }
        if attempt == 0 {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }
    Some("Could not restore the Bluetooth headset's playback profile. Reconnect it or set it in Sound settings.".into())
}

pub async fn prepare_input() -> Result<PreparedInput, String> {
    let (sources, default, sink, cards) = tokio::join!(
        audio_sources(),
        default_source(),
        default_sink(),
        bluetooth_cards()
    );
    let sources = sources?;
    let cards = cards.unwrap_or_default();

    match plan_input(&sources, &cards, default.as_deref(), sink.as_deref()) {
        InputPlan::Use(device) => {
            if let Some(source) = sources.iter().find(|source| source.name == device) {
                if let Some(port) = preferred_port(source)
                    .filter(|port| Some(*port) != source.active_port.as_deref())
                {
                    let out = output("pactl", &["set-source-port", &device, port]).await?;
                    if !out.status.success() {
                        return Err("Could not activate the connected microphone. Reconnect your headset and try again.".into());
                    }
                }
            }
            Ok(prepared(Some(device), None))
        }
        InputPlan::Unavailable => {
            Err("No microphone is available. Check that one is connected, then try again.".into())
        }
        InputPlan::Switch { identity, switch } => {
            if switch_card_profile(&switch.card, &switch.profile)
                .await
                .is_ok()
            {
                if let Some(source) =
                    wait_for_bluetooth_ready(&switch.card, &switch.profile, &identity).await
                {
                    return Ok(prepared(
                        Some(source),
                        Some((switch.card, switch.previous_profile)),
                    ));
                }
                let restore = restore_card_profile(Some((
                    switch.card.clone(),
                    switch.previous_profile.clone(),
                )))
                .await;
                let mut message = bluetooth_switch_failed();
                if let Some(warning) = restore {
                    message.push(' ');
                    message.push_str(&warning);
                }
                return Err(message);
            }
            Err(bluetooth_switch_failed())
        }
    }
}
pub async fn focused_window() -> Option<String> {
    if wayland() {
        return None;
    }
    let out = output("xdotool", &["getwindowfocus"]).await.ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Use the application's existing GTK display; clipboard helpers can briefly map
/// a Wayland surface, steal focus and flicker the dock on compositors without data control.
pub async fn copy(app: &tauri::AppHandle, text: &str) -> Result<(), String> {
    let text = text.to_owned();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = sender.send(set_clipboard(&text));
    })
    .map_err(|_| "Could not reach the desktop clipboard.".to_string())?;
    receiver.await.map_err(|_| {
        "Could not copy the transcript. It remains available in VoxType.".to_string()
    })?
}

fn set_clipboard(text: &str) -> Result<(), String> {
    let display = gtk::gdk::Display::default().ok_or("Desktop display is unavailable.")?;
    let clipboard = gtk::Clipboard::default(&display).ok_or("Desktop clipboard is unavailable.")?;
    clipboard.set_text(text);
    // GTK keeps serving text through the app's event loop, including when the
    // main window is hidden to the tray. No helper process or focus change.
    Ok(())
}

#[derive(Debug, PartialEq)]
pub enum KeySyntax {
    Raw,
    Symbolic,
}
pub fn key_syntax(help: &str) -> Result<KeySyntax, String> {
    let s = help.to_lowercase();
    if s.contains("keycode") {
        Ok(KeySyntax::Raw)
    } else if s.contains("key sequence") || s.contains("separated by plus") {
        Ok(KeySyntax::Symbolic)
    } else {
        Err("Unrecognized ydotool version. Text was copied; paste it manually.".into())
    }
}
pub async fn paste(target: Option<&str>) -> Result<(), String> {
    if wayland() {
        let help = output("ydotool", &["key", "--help"]).await?;
        let syntax = key_syntax(&format!(
            "{}{}",
            String::from_utf8_lossy(&help.stdout),
            String::from_utf8_lossy(&help.stderr)
        ))?;
        let args = match syntax {
            KeySyntax::Raw => vec!["key", "29:1", "47:1", "47:0", "29:0"],
            KeySyntax::Symbolic => vec!["key", "ctrl+v"],
        };
        let result = output("ydotool", &args).await?;
        let message = String::from_utf8_lossy(&result.stderr).to_lowercase();
        if !result.status.success()
            || message.contains("backend unavailable")
            || message.contains("failed")
        {
            return Err("Text copied. Automatic paste needs ydotoold and access to /dev/uinput. See Settings → Desktop setup.".into());
        }
    } else {
        let current = focused_window().await;
        if target.is_none() || current.as_deref() != target {
            return Err(
                "The focused window changed. Your text is copied; paste it where you want it."
                    .into(),
            );
        }
        let result = output("xdotool", &["key", "--clearmodifiers", "ctrl+v"]).await?;
        if !result.status.success() {
            return Err("Automatic paste failed. Your transcript is on the clipboard.".into());
        }
    }
    Ok(())
}
pub async fn diagnostics(shortcut_registered: bool, shortcut: &str) -> Vec<Diagnostic> {
    let mut checks = vec![Diagnostic {
        name: "Desktop session".into(),
        status: "ok".into(),
        detail: if wayland() {
            format!("Wayland · GNOME handles the {shortcut} toggle.")
        } else {
            format!("X11 · GNOME handles the {shortcut} toggle.")
        },
    }];
    for (program, args, name, detail) in [
        (
            "pactl",
            vec!["info"],
            "Audio service",
            "PulseAudio / PipeWire connection",
        ),
        (
            "parec",
            vec!["--version"],
            "Microphone capture",
            "Native audio capture is available",
        ),
        (
            if wayland() { "ydotool" } else { "xdotool" },
            if wayland() {
                vec!["key", "--help"]
            } else {
                vec!["--help"]
            },
            "Text insertion",
            "Input helper installed; test in your target app",
        ),
    ] {
        let available = output(program, &args)
            .await
            .is_ok_and(|o| o.status.success());
        checks.push(Diagnostic {
            name: name.into(),
            status: if available { "ok" } else { "error" }.into(),
            detail: if available {
                detail.into()
            } else {
                format!("Install {program}, then check again.")
            },
        });
    }
    if wayland() {
        let daemon = output("pgrep", &["-x", "ydotoold"])
            .await
            .is_ok_and(|o| o.status.success());
        checks.push(Diagnostic {
            name: "Paste service".into(),
            status: if daemon { "ok" } else { "warning" }.into(),
            detail: if daemon {
                "ydotoold is running; input permissions must also allow pasting."
            } else {
                "ydotoold is not running. Copy still works; enable the paste service."
            }
            .into(),
        });
    }
    checks.push(Diagnostic {
        name: "Global shortcut".into(),
        status: if shortcut_registered { "ok" } else { "warning" }.into(),
        detail: if shortcut_registered {
            format!("{shortcut} is configured to start and stop dictation.")
        } else {
            format!("Enable {shortcut} in the shortcut section above.")
        },
    });
    checks
}

#[cfg(test)]
mod microphone_tests {
    use super::*;
    const INTERNAL: &str = "alsa_input.pci-0000_00_1f.3.analog-stereo";
    const HEADSET: &str = "bluez_input.AA_BB_CC_DD_EE_FF.0";
    const SINK: &str = "bluez_output.AA_BB_CC_DD_EE_FF.1";

    fn source(name: &str, description: &str) -> AudioSource {
        AudioSource {
            name: name.into(),
            description: description.into(),
            ..Default::default()
        }
    }
    fn laptop() -> AudioSource {
        source(INTERNAL, "Built-in Audio Analog Stereo")
    }
    fn a2dp_card() -> serde_json::Value {
        serde_json::json!({
            "name": "bluez_card.AA_BB_CC_DD_EE_FF",
            "active_profile": "a2dp-sink",
            "profiles": {
                "a2dp-sink": { "sources": 0, "available": true },
                "headset-head-unit-cvsd": { "sources": 1, "available": true },
                "headset-head-unit-msbc": { "sources": 1, "available": true }
            }
        })
    }
    fn wired(connected: bool) -> AudioSource {
        serde_json::from_value(serde_json::json!({
            "name": INTERNAL, "description": "Built-in Audio Analog Stereo",
            "active_port": "analog-input-internal-mic",
            "ports": [
                { "name": "analog-input-internal-mic", "priority": 8900, "availability": "availability unknown" },
                { "name": "analog-input-mic", "priority": 8700,
                  "availability": if connected { "available" } else { "not available" } }
            ]
        })).unwrap()
    }

    #[test]
    fn automatic_uses_bluetooth_even_when_linux_defaults_to_the_laptop() {
        let sources = [laptop(), source(HEADSET, "OPPO Enco Buds2")];
        assert_eq!(
            plan_input(&sources, &[a2dp_card()], Some(INTERNAL), Some(SINK)),
            InputPlan::Use(HEADSET.into())
        );
    }
    #[test]
    fn automatic_opens_the_active_a2dp_headsets_hidden_microphone() {
        assert_eq!(
            plan_input(&[laptop()], &[a2dp_card()], Some(INTERNAL), Some(SINK)),
            InputPlan::Switch {
                identity: "aa_bb_cc_dd_ee_ff".into(),
                switch: BluetoothSwitch {
                    card: "bluez_card.AA_BB_CC_DD_EE_FF".into(),
                    profile: "headset-head-unit-cvsd".into(),
                    previous_profile: "a2dp-sink".into()
                }
            }
        );
    }
    #[test]
    fn automatic_handles_pulseaudio_bluetooth_names_and_multiple_headsets() {
        let first = source(HEADSET, "First headset");
        let second = source(
            "bluez_source.11_22_33_44_55_66.headset_head_unit",
            "Second headset",
        );
        assert_eq!(
            plan_input(
                &[laptop(), first, second.clone()],
                &[],
                Some(INTERNAL),
                Some("bluez_sink.11_22_33_44_55_66.a2dp_sink")
            ),
            InputPlan::Use(second.name)
        );
    }
    #[test]
    fn active_a2dp_headset_wins_over_another_headsets_existing_source() {
        assert!(
            matches!(plan_input(&[source("bluez_input.11_22_33_44_55_66.0", "Other headset")], &[a2dp_card()], None, Some(SINK)), InputPlan::Switch { identity, .. } if identity == "aa_bb_cc_dd_ee_ff")
        );
    }
    #[test]
    fn connected_headset_is_found_before_linux_updates_its_defaults() {
        assert!(matches!(
            plan_input(&[laptop()], &[a2dp_card()], Some(INTERNAL), None),
            InputPlan::Switch { .. }
        ));
    }
    #[test]
    fn usb_and_wired_headsets_win_over_the_laptop_default() {
        let usb = source("alsa_input.usb-Jabra-00.analog-stereo", "Jabra");
        assert_eq!(
            plan_input(&[laptop(), usb.clone()], &[], Some(INTERNAL), None),
            InputPlan::Use(usb.name)
        );
        let wired = wired(true);
        assert!(is_headset_source(&wired));
        assert_eq!(preferred_port(&wired), Some("analog-input-mic"));
        assert_eq!(
            plan_input(&[wired], &[], Some(INTERNAL), None),
            InputPlan::Use(INTERNAL.into())
        );
    }
    #[test]
    fn unplugging_wired_headsets_restores_the_internal_mic_port() {
        let mut input = wired(false);
        input.active_port = Some("analog-input-mic".into());
        assert!(!is_headset_source(&input));
        assert_eq!(preferred_port(&input), Some("analog-input-internal-mic"));
    }
    #[test]
    fn an_active_external_jack_without_availability_reporting_is_preserved() {
        let mut input = wired(true);
        input.ports[1].name = "analog-input-headphone-mic".into();
        input.ports[1].availability = "availability unknown".into();
        input.active_port = Some("analog-input-headphone-mic".into());
        assert_eq!(preferred_port(&input), Some("analog-input-headphone-mic"));
        assert!(is_headset_source(&input));
    }
    #[test]
    fn pulseaudio_profile_names_are_activated_and_recognized() {
        let mut card = a2dp_card();
        card["active_profile"] = serde_json::json!("a2dp_sink");
        card["profiles"] = serde_json::json!({
            "headset_head_unit": { "sources": 1, "available": true }
        });
        let switch = find_bluetooth_switch(&[card.clone()], None).unwrap();
        assert_eq!(switch.profile, "headset_head_unit");
        card["active_profile"] = serde_json::json!("headset_head_unit");
        assert!(bluetooth_profile_active(
            &[card],
            &switch.card,
            &switch.profile
        ));
    }
    #[test]
    fn unplugging_headsets_falls_back_to_the_laptop_not_loopback_or_monitors() {
        let sources = [
            source(
                "alsa_input.platform-snd_aloop.0.analog-stereo",
                "Loopback Analog Stereo",
            ),
            source(
                "bluez_output.AA_BB_CC_DD_EE_FF.1.monitor",
                "Headset monitor",
            ),
            laptop(),
        ];
        assert_eq!(
            plan_input(
                &sources,
                &[],
                Some("bluez_input.disconnected.0"),
                Some(SINK)
            ),
            InputPlan::Use(INTERNAL.into())
        );
    }
    #[test]
    fn unavailable_ports_and_playback_only_headphones_do_not_block_the_laptop() {
        let mut card = a2dp_card();
        card["profiles"] = serde_json::json!({ "a2dp-sink": { "sources": 0, "available": true } });
        let unavailable: AudioSource = serde_json::from_value(serde_json::json!({"name":"alsa_input.usb-missing", "ports":[{"name":"mic", "availability":"not available"}]})).unwrap();
        assert_eq!(
            plan_input(
                &[unavailable, laptop()],
                &[card],
                Some(INTERNAL),
                Some(SINK)
            ),
            InputPlan::Use(INTERNAL.into())
        );
    }
    #[test]
    fn off_cards_are_not_automatically_woken_and_missing_cards_do_not_match() {
        let mut card = a2dp_card();
        assert!(find_bluetooth_switch(&[card.clone()], Some("00_11_22_33_44_55")).is_none());
        card["active_profile"] = serde_json::json!("off");
        assert_eq!(
            plan_input(&[laptop()], &[card], Some(INTERNAL), None),
            InputPlan::Use(INTERNAL.into())
        );
    }
    #[test]
    fn existing_call_mode_is_preserved_and_empty_input_is_reported() {
        let mut card = a2dp_card();
        card["active_profile"] = serde_json::json!("headset-head-unit-msbc");
        assert!(find_bluetooth_switch(&[card.clone()], None).is_none());
        assert!(bluetooth_profile_active(
            &[card],
            "bluez_card.AA_BB_CC_DD_EE_FF",
            "headset-head-unit-cvsd"
        ));
        assert_eq!(plan_input(&[], &[], None, None), InputPlan::Unavailable);
    }
    #[test]
    fn an_existing_headset_profile_waits_for_its_source_instead_of_using_the_laptop() {
        let mut card = a2dp_card();
        card["active_profile"] = serde_json::json!("headset-head-unit-msbc");
        assert!(matches!(
            plan_input(&[laptop()], &[card], Some(INTERNAL), Some(SINK)),
            InputPlan::Switch { switch, .. }
                if switch.profile == "headset-head-unit-msbc"
                    && switch.previous_profile == "headset-head-unit-msbc"
        ));
    }
    #[test]
    fn active_usb_output_and_default_external_input_break_ties() {
        let first = source("alsa_input.usb-First.analog-stereo", "First");
        let second = source("alsa_input.usb-Second.analog-stereo", "Second");
        let sources = [first.clone(), second.clone(), laptop()];
        assert_eq!(
            preferred_source(
                &sources,
                Some(&first.name),
                Some("alsa_output.usb-Second.analog-stereo")
            ),
            Some(second.name.clone())
        );
        assert_eq!(
            preferred_source(&sources, Some(&second.name), None),
            Some(second.name)
        );
    }
    #[tokio::test]
    async fn bluetooth_readiness_returns_once_stable_within_the_budget() {
        let started = std::time::Instant::now();
        let source = wait_for_bluetooth_ready_with(Duration::from_secs(2), || async {
            (true, Some("bluez_input.AA_BB_CC_DD_EE_FF.0".into()))
        })
        .await;
        assert_eq!(source.as_deref(), Some("bluez_input.AA_BB_CC_DD_EE_FF.0"));
        assert!(started.elapsed() >= Duration::from_millis(250));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn bluetooth_readiness_has_one_overall_deadline() {
        let started = std::time::Instant::now();
        let source = wait_for_bluetooth_ready_with(Duration::from_millis(120), || async {
            (true, Some("bluez_input.AA_BB_CC_DD_EE_FF.0".into()))
        })
        .await;
        assert!(source.is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn bluetooth_readiness_cancels_a_stalled_probe_at_the_deadline() {
        let started = std::time::Instant::now();
        let source = wait_for_bluetooth_ready_with(Duration::from_millis(80), || async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            (true, Some("bluez_input.AA_BB_CC_DD_EE_FF.0".into()))
        })
        .await;
        assert!(source.is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    // Run explicitly on a desktop with a connected headset; no audio is recorded.
    #[tokio::test]
    #[ignore = "requires the desktop audio service and changes the headset profile temporarily"]
    async fn real_headset_route_is_prepared_and_playback_is_restored() {
        let sink = default_sink().await.expect("default output");
        let identity = bluetooth_sink_identity(&sink).expect("Bluetooth output must be connected");
        let input = prepare_input()
            .await
            .expect("automatic headset preparation");
        let selected = input.device.as_deref().and_then(bluetooth_source_identity);
        let restore = restore_card_profile(input.restore_profile).await;
        assert_eq!(
            selected.as_deref(),
            Some(identity.as_str()),
            "must route to the active headset"
        );
        assert!(restore.is_none(), "{restore:?}");
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::set_clipboard;
    use gtk::prelude::*;
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    // CI runs this explicitly under Xvfb. Ordinary headless unit tests skip it.
    #[test]
    #[ignore = "requires an X11 display and xclip; run with xvfb-run"]
    fn clipboard_round_trip_without_extra_windows() {
        gtk::init().expect("GTK display");
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("VoxType clipboard test");
        window.show_all();
        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        let visible_windows = || {
            gtk::Window::list_toplevels()
                .iter()
                .filter(|window| window.is_visible())
                .count()
        };
        let before = visible_windows();
        for text in [
            "First transcript",
            "नमस्ते — C++\nSecond line 🟢",
            "Replacement",
        ] {
            set_clipboard(text).expect("copy");
            let mut reader = Command::new("xclip")
                .args(["-selection", "clipboard", "-out"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("external clipboard reader");
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                while context.pending() {
                    context.iteration(false);
                }
                if reader.try_wait().expect("reader status").is_some() {
                    break;
                }
                if Instant::now() > deadline {
                    let _ = reader.kill();
                    let _ = reader.wait();
                    panic!("external clipboard reader timed out");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let output = reader.wait_with_output().expect("clipboard output");
            assert!(output.status.success());
            assert_eq!(String::from_utf8(output.stdout).unwrap(), text);
            assert_eq!(
                visible_windows(),
                before,
                "copy must not map a helper window"
            );
            assert!(window.is_visible(), "copy must not hide the app");
        }
        window.close();
    }
}
