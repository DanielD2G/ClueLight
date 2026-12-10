//! Display modes, refresh rates, and DPI scaling.

use super::*;

const SCALES: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];
#[repr(C)]
struct DpiGet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min: i32,
    current: i32,
    max: i32,
}
#[repr(C)]
struct DpiSet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    relative: i32,
}
fn dpi_query(monitor: &Monitor) -> Result<DpiGet> {
    let mut value = DpiGet {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_TYPE(-3),
            size_of::<DpiGet>(),
            monitor.adapter,
            monitor.source,
        ),
        min: 0,
        current: 0,
        max: 0,
    };
    // SAFETY: DpiGet has the expected C layout and its header carries the matching type and size.
    unsafe {
        check(DisplayConfigGetDeviceInfo(&mut value.header))?;
    }
    Ok(value)
}
pub fn dpi_scale(monitor: &Monitor) -> Result<u32> {
    let value = dpi_query(monitor)?;
    let index = i64::from(value.current) - i64::from(value.min);
    SCALES
        .get(usize::try_from(index)?)
        .copied()
        .context("Windows reports an unknown DPI scale")
}
pub fn set_dpi_scale(monitor: &Monitor, percent: u32) -> Result<()> {
    let value = dpi_query(monitor)?;
    let desired = SCALES
        .iter()
        .position(|p| *p == percent)
        .context("unsupported Windows DPI scale")? as i64
        + i64::from(value.min);
    if desired < i64::from(value.min) || desired > i64::from(value.max) {
        bail!("requested DPI scale is outside this display's range");
    }
    if desired == i64::from(value.current) {
        return Ok(());
    }
    let set = DpiSet {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_TYPE(-4),
            size_of::<DpiSet>(),
            monitor.adapter,
            monitor.source,
        ),
        relative: desired as i32,
    };
    // SAFETY: DpiSet has the expected C layout and its header carries the matching type and size.
    unsafe { check(DisplayConfigSetDeviceInfo(&set.header)) }?;
    super::end_trace::committed("scale", false);
    Ok(())
}
/// The largest Windows scale, in percent, a display offers at its current mode:
/// Windows caps the scale by resolution.
pub fn largest_scale(output: &str) -> Result<u32> {
    let monitors = monitors()?;
    let monitor = monitors
        .iter()
        .find(|m| m.display_name == output)
        .context("display is unavailable for reading its scale range")?;
    let value = dpi_query(monitor)?;
    largest_percent(value.min, value.max)
}
/// The largest scale in a range Windows reports in steps relative to the recommended scale:
/// `min` is the step of 100 %, so `max` is `max - min` steps up [`SCALES`]. A range past
/// 500 % is held to 500 %.
fn largest_percent(min: i32, max: i32) -> Result<u32> {
    let index = usize::try_from(i64::from(max) - i64::from(min))
        .context("Windows reports a scale range that ends below its start")?;
    Ok(SCALES[index.min(SCALES.len() - 1)])
}
/// The Windows scale, in percent, a display shows now.
pub fn output_scale(output: &str) -> Result<u32> {
    let monitors = monitors()?;
    let monitor = monitors
        .iter()
        .find(|m| m.display_name == output)
        .context("display is unavailable for reading its scale")?;
    dpi_scale(monitor)
}
/// The scale a virtual display is put on: the configured percent, or, when
/// none is configured (0), Windows' recommended scale for this size (the
/// negative-configuration nearest-step rule), so a fresh virtual display
/// starts from the default instead of a scale Windows recalled for it.
fn virtual_scale_target(configured: i64, width: u32, height: u32) -> Result<u32> {
    if configured == 0 {
        scale_percent(-1, width, height)
    } else {
        scale_percent(configured, width, height)
    }
}

/// Journal and apply `percent` on a virtual display, as a physical stream
/// leases its scale: the requested value before the set, the landed one
/// after, keyed by the virtual device id, so crash recovery can put the
/// original back. Already at the scale: nothing to journal or restore.
fn journaled_virtual_scale(monitor: &Monitor, percent: u32) -> Result<()> {
    let current = dpi_scale(monitor)?;
    if current == percent {
        return Ok(());
    }
    crate::display_recovery::scale_requested(
        &monitor.device_id,
        &monitor.display_name,
        current,
        percent,
    )?;
    set_dpi_scale(monitor, percent)?;
    let landed = dpi_scale(monitor).unwrap_or(percent);
    crate::display_recovery::scale(&monitor.device_id, &monitor.display_name, current, landed)?;
    crate::display_recovery::mark_virtual(&monitor.device_id)?;
    Ok(())
}

pub fn virtual_scale(output: &str, configured: i64, width: u32, height: u32) -> Result<()> {
    let percent = virtual_scale_target(configured, width, height)?;
    let apply = |output: &str| -> Result<()> {
        let monitors = monitors()?;
        let monitor = monitors
            .iter()
            .find(|m| m.display_name == output)
            .context("virtual display is unavailable for scaling")?;
        journaled_virtual_scale(monitor, percent)
    };
    if configured == 0 {
        // The reset to Windows' default is best-effort: a display whose
        // scale cannot be read keeps the scale Windows shows, as before,
        // rather than failing every unconfigured virtual stream.
        if let Err(error) = apply(output) {
            tracing::warn!(error = %format!("{error:#}"), "the virtual display's scale was not reset to the Windows default");
        }
        Ok(())
    } else {
        apply(output)
    }
}
/// The percent `dd_virtual_display_scale` asks of a display of this size: the
/// value itself, or for a negative one the scale nearest to what Windows
/// recommends.
pub fn scale_percent(configured: i64, width: u32, height: u32) -> Result<u32> {
    Ok(if configured < 0 {
        let ideal = f64::from(width.min(height)) * 100.0 / 864.0;
        *SCALES
            .iter()
            .min_by(|a, b| {
                (f64::from(**a) - ideal)
                    .abs()
                    .total_cmp(&(f64::from(**b) - ideal).abs())
            })
            .unwrap()
    } else {
        u32::try_from(configured)?
    })
}

pub fn mode(name: &str) -> Result<DEVMODEW> {
    // SAFETY: The display name is terminated and the writable DEVMODEW has its required size initialized.
    unsafe {
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !EnumDisplaySettingsExW(
            PCWSTR(name.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode,
            ENUM_DISPLAY_SETTINGS_FLAGS(0),
        )
        .as_bool()
        {
            bail!("cannot read display mode");
        }
        Ok(mode)
    }
}
pub fn set_mode(name: &str, width: u32, height: u32, fps: u32) -> Result<()> {
    let mut next = mode(name)?;
    next.dmPelsWidth = width;
    next.dmPelsHeight = height;
    next.dmDisplayFrequency = fps;
    next.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
    apply_mode(name, &next)
}
fn apply_mode(name: &str, mode: &DEVMODEW) -> Result<()> {
    apply_mode_with(name, mode, CDS_FULLSCREEN)
}
pub(super) fn apply_mode_with(name: &str, mode: &DEVMODEW, flags: CDS_TYPE) -> Result<()> {
    // SAFETY: The display name is terminated and the borrowed display mode remains valid throughout the call.
    unsafe {
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let result = ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(mode), None, flags, None);
        if result != DISP_CHANGE_SUCCESSFUL {
            bail!("Windows refused the requested display mode ({})", result.0);
        }
        Ok(())
    }
}
/// Map a Windows CCD `DISPLAYCONFIG_ROTATION` (`1..=4`, clockwise) to a GDI
/// `DEVMODE_DISPLAY_ORIENTATION` (`DMDO_*`, counter-clockwise).
pub(super) fn ccd_to_devmode_orientation(rotation: u32) -> Option<DEVMODE_DISPLAY_ORIENTATION> {
    match rotation {
        1 => Some(DMDO_DEFAULT),
        2 => Some(DMDO_270),
        3 => Some(DMDO_180),
        4 => Some(DMDO_90),
        _ => None,
    }
}
/// Re-commit the active display mode and GDI orientation (`CDS_RESET`) so WDDM
/// drivers update hardware cursor rotation and input bounds after a
/// `SetDisplayConfig` rotation change.
pub(super) fn commit_rotated_mode(display_name: &str, ccd_rotation: u32) -> Result<()> {
    let orientation = ccd_to_devmode_orientation(ccd_rotation)
        .with_context(|| format!("invalid display rotation {ccd_rotation}"))?;
    let mut next = mode(display_name)?;
    next.Anonymous1.Anonymous2.dmDisplayOrientation = orientation;
    next.dmFields |= DM_DISPLAYORIENTATION | DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
    apply_mode_with(display_name, &next, CDS_RESET)
}
/// Width, height and refresh in millihertz.
pub(super) type Timing = (u32, u32, u32);
/// Whether a display shows a mode: the same size, and a refresh within half a
/// hertz, as Windows reports rational rates such as 59.94 Hz.
pub fn timing_matches(requested: (u32, u32, u32), actual: (u32, u32, u32)) -> bool {
    (requested.0, requested.1) == (actual.0, actual.1) && requested.2.abs_diff(actual.2) <= 500
}
pub(super) fn format_timing((width, height, rate): Timing) -> String {
    format!("{width}x{height}@{:.3}", f64::from(rate) / 1000.)
}
/// The mode a display shows now.
pub(super) fn current_timing(output: &str) -> Result<Timing> {
    let topology = Topology::query()?;
    let monitor = topology
        .monitors()
        .into_iter()
        .find(|m| m.matches(output))
        .context("display unavailable")?;
    let current = mode(&monitor.display_name)?;
    Ok((
        current.dmPelsWidth,
        current.dmPelsHeight,
        topology.refresh(&monitor.device_id)?.0,
    ))
}
/// What became of a request for a virtual display's mode. Windows choosing
/// another mode is not an error: the stream continues and reports it.
#[derive(Debug, PartialEq)]
pub(super) enum ModeOutcome {
    Applied,
    /// Windows shows another mode, or refused the request.
    Kept(Timing),
    /// The display's mode could not be read back.
    Unknown,
}
pub(super) fn mode_outcome(requested: Timing, actual: Option<Timing>) -> ModeOutcome {
    match actual {
        Some(actual) if timing_matches(requested, actual) => ModeOutcome::Applied,
        Some(actual) => ModeOutcome::Kept(actual),
        None => ModeOutcome::Unknown,
    }
}
/// The refresh rates, in hertz, a display offers at a resolution.
pub(super) fn offered_rates(modes: &[(u32, u32, u32)], width: u32, height: u32) -> Vec<u32> {
    let mut rates: Vec<_> = modes
        .iter()
        .filter(|mode| (mode.0, mode.1) == (width, height))
        .map(|mode| mode.2)
        .collect();
    rates.sort_unstable();
    rates.dedup();
    rates
}
/// Whether the refreshes (whole hertz) a display lists at a size include
/// `rate` (millihertz): Windows truncates or rounds a rational rate such as
/// 59.94 Hz to a whole one.
pub(super) fn lists_rate(offered_hz: &[u32], rate: u32) -> bool {
    offered_hz
        .iter()
        .any(|hz| hz.saturating_mul(1000).abs_diff(rate) < 1000)
}
/// The refresh (millihertz) to retry a refused mode's resolution at: the fastest offered
/// rate below the refused one, else the slowest offered. None when the resolution is not
/// offered at all.
pub(super) fn fallback_rate(offered_hz: &[u32], refused_mhz: u32) -> Option<u32> {
    let below = offered_hz
        .iter()
        .copied()
        .filter(|hz| hz.saturating_mul(1000) < refused_mhz)
        .max();
    below
        .or_else(|| offered_hz.iter().copied().min())
        .map(|hz| hz.saturating_mul(1000))
}
/// The refresh (millihertz) to ask for again after Windows refused `requested`: the
/// fallback rate when Windows changed the resolution, or when it kept the resolution at a
/// slower refresh than that fallback (a 1000 Hz refresh refused, the display left at
/// 60 Hz). None when the mode applied, could not be read, or the display already runs at
/// the fallback or faster.
pub(super) fn refresh_retry(
    requested: Timing,
    outcome: &ModeOutcome,
    offered_hz: &[u32],
) -> Option<u32> {
    let ModeOutcome::Kept(actual) = outcome else {
        return None;
    };
    let fallback = fallback_rate(offered_hz, requested.2)?;
    let same_size = (actual.0, actual.1) == (requested.0, requested.1);
    (!same_size || fallback > actual.2.saturating_add(500)).then_some(fallback)
}
/// Every mode a display reports as (width, height, refresh Hz).
pub(super) fn supported_modes(output: &str) -> Vec<(u32, u32, u32)> {
    let name: Vec<_> = output.encode_utf16().chain(Some(0)).collect();
    let mut modes = Vec::new();
    for index in 0..4096 {
        let mut candidate = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: The display name is terminated and the initialized DEVMODEW remains writable throughout enumeration.
        if !unsafe {
            EnumDisplaySettingsW(
                PCWSTR(name.as_ptr()),
                ENUM_DISPLAY_SETTINGS_MODE(index),
                &mut candidate,
            )
        }
        .as_bool()
        {
            break;
        }
        modes.push((
            candidate.dmPelsWidth,
            candidate.dmPelsHeight,
            candidate.dmDisplayFrequency,
        ));
    }
    modes
}
fn highest_refresh_in(
    modes: &[(u32, u32, u32)],
    requested: Option<(u32, u32)>,
    current: (u32, u32),
) -> Result<butterpollo_media_policy::framegen::Rate> {
    let best_for = |w, h| {
        modes
            .iter()
            .filter(|&&(mw, mh, _)| mw == w && mh == h)
            .map(|&(_, _, hz)| hz)
            .max()
            .unwrap_or(0)
    };
    let best = requested
        .map(|(w, h)| best_for(w, h))
        .filter(|&hz| hz > 0)
        .unwrap_or_else(|| best_for(current.0, current.1));
    if best == 0 {
        let (width, height) = requested.unwrap_or(current);
        bail!("selected display has no mode for {width}x{height}");
    }
    Ok(butterpollo_media_policy::framegen::Rate(
        best.saturating_mul(1000),
    ))
}
pub fn highest_refresh(
    output: &str,
    resolution: Option<(u32, u32)>,
) -> Result<butterpollo_media_policy::framegen::Rate> {
    let monitors = basic_monitors()?;
    let monitor = monitors
        .iter()
        .find(|m| m.matches(output))
        .or_else(|| {
            if output.is_empty() {
                monitors
                    .iter()
                    .find(|m| m.primary)
                    .or_else(|| monitors.first())
            } else {
                None
            }
        })
        .context("selected display unavailable")?;
    let current = mode(&monitor.display_name)?;
    let enumerated = supported_modes(&monitor.display_name);
    highest_refresh_in(
        &enumerated,
        resolution,
        (current.dmPelsWidth, current.dmPelsHeight),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_largest_scale_is_the_ranges_top_step_from_100_percent() {
        // 1920x1080: recommended 125 % (min -1), up to 175 % (max +2).
        assert_eq!(largest_percent(-1, 2).unwrap(), 175);
        // 3840x2160: recommended 150 % (min -2), up to 350 % (max +6).
        assert_eq!(largest_percent(-2, 6).unwrap(), 350);
        // Only 100 %.
        assert_eq!(largest_percent(0, 0).unwrap(), 100);
        // The top of the table, and a range Windows reports beyond it.
        assert_eq!(largest_percent(-3, 8).unwrap(), 500);
        assert_eq!(largest_percent(-3, 20).unwrap(), 500);
        assert!(largest_percent(2, 1).is_err());
    }
    #[test]
    fn a_virtual_display_mode_is_applied_only_at_its_size_and_rate() {
        let requested = (3840, 2160, 1_000_000);
        assert_eq!(
            mode_outcome(requested, Some((3840, 2160, 1_000_000))),
            ModeOutcome::Applied
        );
        assert_eq!(
            mode_outcome(requested, Some((3840, 2160, 999_600))),
            ModeOutcome::Applied
        );
        // The report: Windows recalled a 60 Hz mode for the display.
        assert_eq!(
            mode_outcome(requested, Some((3840, 2160, 60_000))),
            ModeOutcome::Kept((3840, 2160, 60_000))
        );
        assert_eq!(
            mode_outcome(requested, Some((2560, 1440, 1_000_000))),
            ModeOutcome::Kept((2560, 1440, 1_000_000))
        );
        assert_eq!(mode_outcome(requested, None), ModeOutcome::Unknown);
        assert!(timing_matches((1920, 1080, 60_000), (1920, 1080, 59_940)));
        assert!(!timing_matches(
            (1920, 1080, 116_000),
            (1920, 1080, 120_000)
        ));
        assert_eq!(format_timing((3840, 2160, 59_940)), "3840x2160@59.940");
    }
    #[test]
    fn offered_rates_list_each_refresh_of_the_requested_size_once() {
        let modes = [
            (3840, 2160, 60),
            (3840, 2160, 2000),
            (2560, 1440, 1000),
            (3840, 2160, 1000),
            (3840, 2160, 60),
        ];
        assert_eq!(offered_rates(&modes, 3840, 2160), [60, 1000, 2000]);
        assert!(offered_rates(&modes, 1920, 1080).is_empty());
    }
    #[test]
    fn a_rate_is_listed_only_at_its_whole_hertz_value() {
        let rates = [59, 120];
        assert!(lists_rate(&rates, 120_000));
        assert!(lists_rate(&rates, 59_940));
        // The shared display before the driver published the VRR stream's rate.
        assert!(!lists_rate(&rates, 1_000_000));
        assert!(!lists_rate(&rates, 121_000));
        assert!(!lists_rate(&[], 120_000));
    }
    #[test]
    fn a_refused_rate_falls_back_to_the_fastest_slower_one() {
        // Issue #40: 4K at 1000 Hz refused; keep 4K at 240 Hz instead of 1440p.
        assert_eq!(fallback_rate(&[60, 120, 240], 1_000_000), Some(240_000));
        assert_eq!(fallback_rate(&[60, 120, 240], 120_000), Some(60_000));
        assert_eq!(fallback_rate(&[144, 240], 120_000), Some(144_000));
        assert_eq!(fallback_rate(&[], 1_000_000), None);
    }
    #[test]
    fn a_refused_refresh_is_retried_when_it_left_the_display_slower_or_smaller() {
        let requested = (3840, 2160, 1_000_000);
        let offered = [60, 120, 240, 1000];
        // Issue #40: Windows fell back to 1440p.
        assert_eq!(
            refresh_retry(
                requested,
                &ModeOutcome::Kept((2560, 1440, 60_000)),
                &offered
            ),
            Some(240_000)
        );
        // A 1000 Hz refresh refused at 4K, the display kept at 60 Hz.
        assert_eq!(
            refresh_retry(
                requested,
                &ModeOutcome::Kept((3840, 2160, 60_000)),
                &offered
            ),
            Some(240_000)
        );
        // Already at the fallback, or faster: nothing to gain.
        assert_eq!(
            refresh_retry(
                requested,
                &ModeOutcome::Kept((3840, 2160, 240_000)),
                &offered
            ),
            None
        );
        assert_eq!(
            refresh_retry(
                requested,
                &ModeOutcome::Kept((3840, 2160, 239_760)),
                &offered
            ),
            None
        );
        assert_eq!(
            refresh_retry(requested, &ModeOutcome::Applied, &offered),
            None
        );
        assert_eq!(
            refresh_retry(requested, &ModeOutcome::Unknown, &offered),
            None
        );
        // A resolution the display does not offer has no rate to retry.
        assert_eq!(
            refresh_retry(requested, &ModeOutcome::Kept((3840, 2160, 60_000)), &[]),
            None
        );
    }
    #[test]
    fn highest_refresh_falls_back_to_current_resolution_when_requested_is_not_native() {
        let modes = [(1920, 1080, 60), (1920, 1080, 144), (2560, 1440, 165)];
        // Native requested resolution uses its highest refresh.
        assert_eq!(
            highest_refresh_in(&modes, Some((1920, 1080)), (2560, 1440))
                .unwrap()
                .0,
            144_000
        );
        // Non-native client resolution (e.g. tablet 2560x1600) falls back to current resolution.
        assert_eq!(
            highest_refresh_in(&modes, Some((2560, 1600)), (2560, 1440))
                .unwrap()
                .0,
            165_000
        );
        // No matching mode at all still bails.
        assert!(highest_refresh_in(&modes, Some((2560, 1600)), (3840, 2160)).is_err());
    }
    #[test]
    fn an_unconfigured_virtual_display_resets_to_the_windows_default_scale() {
        // 1080p: recommended 125 %; 4K: 250 % (nearest step to min-side/864).
        assert_eq!(virtual_scale_target(0, 1920, 1080).unwrap(), 125);
        assert_eq!(virtual_scale_target(0, 3840, 2160).unwrap(), 250);
        // An explicit configuration is untouched by the reset rule.
        assert_eq!(virtual_scale_target(150, 1920, 1080).unwrap(), 150);
        assert_eq!(virtual_scale_target(-1, 1920, 1080).unwrap(), 125);
    }
    #[test]
    fn ccd_rotation_maps_to_inverse_gdi_devmode_orientation() {
        assert_eq!(ccd_to_devmode_orientation(1), Some(DMDO_DEFAULT));
        assert_eq!(ccd_to_devmode_orientation(2), Some(DMDO_270));
        assert_eq!(ccd_to_devmode_orientation(3), Some(DMDO_180));
        assert_eq!(ccd_to_devmode_orientation(4), Some(DMDO_90));
        assert_eq!(ccd_to_devmode_orientation(0), None);
        assert_eq!(ccd_to_devmode_orientation(5), None);
    }
}
