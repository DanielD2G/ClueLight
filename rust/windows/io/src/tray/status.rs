//! What state the host is in and how the tray shows it: the status, its 7.0
//! badge colour (mirroring `rust/web/src/styles/tokens.css`), the badge
//! composited onto the brand icon as pure RGBA, the menu's header line and the
//! status-first menu. Win32 stays in `tray.rs` and `tray/icon.rs`.
use super::Action;
use butterpollo_session::tray::Icon;

/// `--brand`, the ruby of the Rubylight mark.
pub const BRAND: [u8; 3] = [0xc4, 0x12, 0x42];
/// `--media-ok`.
pub const MEDIA_OK: [u8; 3] = [0x45, 0xe0, 0xa0];
/// `--media-warn`.
pub const MEDIA_WARN: [u8; 3] = [0xf5, 0xb0, 0x41];
/// `--media-danger`.
pub const MEDIA_DANGER: [u8; 3] = [0xff, 0x70, 0x70];
/// The badge's outer hairline: reads on dark taskbars.
pub const RING_LIGHT: [u8; 3] = [0xff, 0xff, 0xff];
/// The badge's inner ring: reads on light taskbars and gives the fill a crisp edge.
pub const RING_DARK: [u8; 3] = [0x0b, 0x0d, 0x12];

/// What the host is doing, as the tray shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Nothing runs: the plain brand icon.
    Idle,
    /// An app runs and a client streams it.
    Streaming,
    /// The app runs without a client (paused).
    Attention,
    /// The app closed right after it started.
    Error,
}

impl Status {
    pub const ALL: [Status; 4] = [
        Status::Idle,
        Status::Streaming,
        Status::Attention,
        Status::Error,
    ];

    /// The tray's status from the running app's icon state, and whether that
    /// app's launch failed.
    pub fn from_icon(icon: Icon, launch_failed: bool) -> Self {
        match icon {
            Icon::Idle => Status::Idle,
            _ if launch_failed => Status::Error,
            Icon::Streaming => Status::Streaming,
            Icon::Paused => Status::Attention,
        }
    }

    /// The status's 7.0 colour.
    pub fn color(self) -> [u8; 3] {
        match self {
            Status::Idle => BRAND,
            Status::Streaming => MEDIA_OK,
            Status::Attention => MEDIA_WARN,
            Status::Error => MEDIA_DANGER,
        }
    }

    /// Position in [`Status::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    /// Whether the icon carries a badge: Idle keeps the plain brand icon, as before 7.0.
    pub fn badged(self) -> bool {
        self != Status::Idle
    }
}

/// The badge's circle in a `size` px icon: diameter, outer hairline and dark ring widths.
/// About 45% of the icon, at least 8 px so the colour still reads at 16 px, and a whole
/// number of pixels so its centre sits on the pixel grid.
pub fn badge_geometry(size: usize) -> (f32, f32, f32) {
    let diameter = ((size as f32 * 0.45).round()).max(8.0).min(size as f32);
    let light = (size as f32 / 32.0).max(0.75);
    let dark = (size as f32 / 20.0).max(1.0);
    (diameter, light, dark)
}

/// Draw the status's badge in the bottom-right corner of a `width`×`height`
/// icon image: BGRA rows with straight alpha. False, leaving the image as is,
/// for Idle or an image without alpha (it then shows as is).
pub fn composite(pixels: &mut [u8], width: usize, height: usize, status: Status) -> bool {
    if !status.badged()
        || width == 0
        || height == 0
        || pixels.len() < width * height * 4
        || !pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 0)
    {
        return false;
    }
    let size = width.min(height);
    let (diameter, light, dark) = badge_geometry(size);
    let radius = diameter / 2.0;
    let (cx, cy) = (width as f32 - radius, height as f32 - radius);
    let fill = status.color();
    // The badge's shape differs per status, so colour is not the only
    // signal: Streaming a circle, Attention a triangle, Error a diamond.
    // `signed` is the distance to the shape's edge, negative inside.
    let signed = |px: f32, py: f32| -> f32 {
        let (dx, dy) = (px - cx, py - cy);
        match status {
            Status::Streaming => dx.hypot(dy) - radius,
            Status::Error => (dx.abs() + dy.abs()) * std::f32::consts::FRAC_1_SQRT_2 - radius,
            _ => {
                // Triangle: apex up, base below the centre.
                let apex = [cx, cy - radius];
                let left = [cx - radius * 0.9, cy + radius * 0.8];
                let right = [cx + radius * 0.9, cy + radius * 0.8];
                let edge = |a: [f32; 2], b: [f32; 2]| {
                    let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
                    let t = (((px - a[0]) * vx + (py - a[1]) * vy) / (vx * vx + vy * vy))
                        .clamp(0.0, 1.0);
                    ((px - (a[0] + t * vx)).powi(2) + (py - (a[1] + t * vy)).powi(2)).sqrt()
                };
                let inside = {
                    let sign = |a: [f32; 2], b: [f32; 2]| {
                        (px - b[0]) * (a[1] - b[1]) - (a[0] - b[0]) * (py - b[1])
                    };
                    let (d1, d2, d3) = (sign(apex, left), sign(left, right), sign(right, apex));
                    (d1 >= 0.0) == (d2 >= 0.0) && (d2 >= 0.0) == (d3 >= 0.0)
                };
                let nearest = edge(apex, left)
                    .min(edge(left, right))
                    .min(edge(right, apex));
                if inside { -nearest } else { nearest }
            }
        }
    };
    // Fraction of the pixel at signed distance `s` from the edge: a
    // one-pixel ramp. `offset` walks in from the edge for each ring band.
    let within = |offset: f32, s: f32| (0.5 - (s + offset)).clamp(0.0, 1.0);
    for y in 0..height {
        for x in 0..width {
            let s = signed(x as f32 + 0.5, y as f32 + 0.5);
            let coverage = within(0.0, s);
            if coverage == 0.0 {
                continue;
            }
            let in_dark = within(light, s);
            let in_fill = within(light + dark, s);
            let mut color = [0f32; 3];
            for (c, value) in color.iter_mut().enumerate() {
                *value = f32::from(RING_LIGHT[c]) * (1.0 - in_dark)
                    + f32::from(RING_DARK[c]) * (in_dark - in_fill)
                    + f32::from(fill[c]) * in_fill;
            }
            let pixel = &mut pixels[(y * width + x) * 4..][..4];
            let below = f32::from(pixel[3]) / 255.0 * (1.0 - coverage);
            let alpha = coverage + below;
            // BGRA: the colour is RGB.
            for (c, rgb) in [2usize, 1, 0].into_iter().enumerate() {
                pixel[c] =
                    ((color[rgb] * coverage + f32::from(pixel[c]) * below) / alpha).round() as u8;
            }
            pixel[3] = (alpha * 255.0).round() as u8;
        }
    }
    true
}

/// The menu's first, disabled line: what is happening.
pub fn header(status: Status, app: Option<&str>) -> String {
    match (status, app) {
        (Status::Streaming, Some(app)) => format!("Streaming {app}"),
        (Status::Streaming, None) => "Streaming Desktop".to_owned(),
        (Status::Attention, Some(app)) => format!("Needs attention: {app} is paused"),
        (Status::Attention, None) => "Needs attention: stream is paused".to_owned(),
        (Status::Error, Some(app)) => {
            format!("Needs attention: {app} closed right after it started")
        }
        (Status::Error, None) => "Needs attention: launch failed".to_owned(),
        (Status::Idle, _) => "Ready".to_owned(),
    }
}

/// Minimum bitrate offered by the tray quick-control menu (2 Mbps).
pub const MIN_BITRATE_KBPS: u32 = 2_000;

/// Preset steps (in kbps) offered in the tray's live bitrate submenu, filtered by the stream's cap.
pub const BITRATE_PRESETS_KBPS: &[u32] = &[
    5_000, 10_000, 20_000, 35_000, 50_000, 75_000, 100_000, 150_000, 200_000, 300_000, 500_000,
];

/// Tolerance (in kbps) when matching the live stream bitrate to a preset checkmark.
const ACTIVE_PRESET_TOLERANCE_KBPS: u32 = 250;

/// Live stream bitrate snapshot shown in the tray menu while a stream is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveBitrate {
    pub current_kbps: u32,
    pub ceiling_kbps: u32,
}

/// Format a bitrate in kbps for concise tray menu labels ("500 kbps", "2.5 Mbps", "50 Mbps").
pub fn format_bitrate(kbps: u32) -> String {
    if kbps < 1_000 {
        return format!("{kbps} kbps");
    }
    let mbps = kbps / 1_000;
    let tenths = (kbps % 1_000) / 100;
    if tenths == 0 {
        format!("{mbps} Mbps")
    } else {
        format!("{mbps}.{tenths} Mbps")
    }
}

/// Clamp `kbps` to the tray control bounds `[min_floor, ceiling]`.
pub fn clamp_bitrate_kbps(kbps: u32, ceiling_kbps: u32) -> u32 {
    let ceiling = ceiling_kbps.max(1);
    let floor = MIN_BITRATE_KBPS.min(ceiling);
    kbps.clamp(floor, ceiling)
}

/// Apply a signed quick-adjust delta (in kbps) to `current_kbps`, clamped to valid bounds.
pub fn adjust_bitrate_kbps(current_kbps: u32, delta_kbps: i32, ceiling_kbps: u32) -> u32 {
    let next = if delta_kbps >= 0 {
        current_kbps.saturating_add(delta_kbps as u32)
    } else {
        current_kbps.saturating_sub(delta_kbps.unsigned_abs())
    };
    clamp_bitrate_kbps(next, ceiling_kbps)
}

/// Preset bitrates available up to `ceiling_kbps` (ascending, deduplicated).
pub fn bitrate_presets(ceiling_kbps: u32) -> Vec<u32> {
    let ceiling = ceiling_kbps.max(1);
    let mut list: Vec<u32> = BITRATE_PRESETS_KBPS
        .iter()
        .copied()
        .filter(|&kbps| kbps <= ceiling)
        .collect();
    if (ceiling >= MIN_BITRATE_KBPS && list.last().copied() != Some(ceiling)) || list.is_empty() {
        list.push(ceiling);
    }
    list
}

/// Whether `current_kbps` matches `preset_kbps` closely enough to display the active checkmark.
pub fn is_active_bitrate(current_kbps: u32, preset_kbps: u32) -> bool {
    current_kbps.abs_diff(preset_kbps) <= ACTIVE_PRESET_TOLERANCE_KBPS
}

/// A line of the tray's menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// What is happening; never clickable.
    Header(String),
    Separator,
    Entry {
        action: Action,
        label: String,
        enabled: bool,
        checked: bool,
    },
    /// Nested popup submenu (such as live bitrate quick control during active streaming).
    Submenu {
        label: String,
        items: Vec<Item>,
    },
}

fn entry(action: Action, label: impl Into<String>) -> Item {
    Item::Entry {
        action,
        label: label.into(),
        enabled: true,
        checked: false,
    }
}

/// Build the live stream bitrate quick-adjust + preset submenu.
pub fn bitrate_submenu(live: LiveBitrate) -> Item {
    let ceiling = live.ceiling_kbps.max(1);
    let floor = MIN_BITRATE_KBPS.min(ceiling);
    let presets = bitrate_presets(ceiling);
    let matched_preset = presets
        .iter()
        .any(|&p| is_active_bitrate(live.current_kbps, p));

    let mut sub = Vec::new();
    if !matched_preset {
        sub.push(Item::Header(format!(
            "Current: {}",
            format_bitrate(live.current_kbps)
        )));
        sub.push(Item::Separator);
    }
    sub.extend([
        Item::Entry {
            action: Action::AdjustBitrateKbps(10_000),
            label: "+10 Mbps".to_owned(),
            enabled: live.current_kbps < ceiling,
            checked: false,
        },
        Item::Entry {
            action: Action::AdjustBitrateKbps(5_000),
            label: "+5 Mbps".to_owned(),
            enabled: live.current_kbps < ceiling,
            checked: false,
        },
        Item::Entry {
            action: Action::AdjustBitrateKbps(-5_000),
            label: "-5 Mbps".to_owned(),
            enabled: live.current_kbps > floor,
            checked: false,
        },
        Item::Entry {
            action: Action::AdjustBitrateKbps(-10_000),
            label: "-10 Mbps".to_owned(),
            enabled: live.current_kbps > floor,
            checked: false,
        },
        Item::Separator,
    ]);
    for preset in presets {
        sub.push(Item::Entry {
            action: Action::SetBitrateKbps(preset),
            label: format_bitrate(preset),
            enabled: true,
            checked: is_active_bitrate(live.current_kbps, preset),
        });
    }
    Item::Submenu {
        label: format!("Live bitrate ({})", format_bitrate(live.current_kbps)),
        items: sub,
    }
}

/// The status-first menu. `hide_controls` leaves out what changes the host
/// or ends a stream, as before.
pub fn menu(status: Status, app: Option<&str>, hide_controls: bool) -> Vec<Item> {
    menu_with_bitrate(status, app, hide_controls, None)
}

/// The status-first menu with optional live bitrate control while streaming.
/// Has zero extra items when idle or when `hide_controls` is enabled.
pub fn menu_with_bitrate(
    status: Status,
    app: Option<&str>,
    hide_controls: bool,
    bitrate: Option<LiveBitrate>,
) -> Vec<Item> {
    let mut items = vec![
        Item::Header(header(status, app)),
        Item::Separator,
        entry(Action::Open, "Open Rubylight"),
        entry(Action::PairDevice, "Pair a device"),
        entry(Action::EnterPin, "Enter PIN"),
    ];
    if !hide_controls {
        items.push(Item::Separator);
        if status == Status::Streaming
            && let Some(live) = bitrate
        {
            items.push(bitrate_submenu(live));
        }
        // Quit the app first, then the streams: a separator keeps the
        // destructive app quit away from the stream stop under it.
        items.extend([
            Item::Entry {
                action: Action::QuitApp,
                label: match app {
                    Some(app) => format!("Quit {app}"),
                    None => "No app running".to_owned(),
                },
                enabled: app.is_some(),
                checked: false,
            },
            Item::Separator,
            Item::Entry {
                action: Action::StopSessions,
                label: "Stop streams and restore displays".to_owned(),
                // Nothing to stop while idle: grey it, like Quit app.
                enabled: status != Status::Idle,
                checked: false,
            },
        ]);
    }
    items.extend([
        Item::Separator,
        entry(Action::CheckUpdates, "Check for updates"),
    ]);
    if !hide_controls {
        items.extend([
            entry(Action::BackupSettings, "Back up settings"),
            entry(Action::RestoreSettings, "Restore settings..."),
            Item::Separator,
            entry(Action::Restart, "Restart Rubylight"),
            entry(Action::Quit, "Quit Rubylight"),
        ]);
    }
    items
}

/// A label as a menu shows it: an ampersand would underline the next letter.
pub fn menu_label(label: &str) -> String {
    label.replace('&', "&&")
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
