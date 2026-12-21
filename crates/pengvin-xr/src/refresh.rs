//! `XR_FB_display_refresh_rate`: enumerate the rates the headset supports and
//! request 120 Hz (the Steam Frame's target, see the task's project context) when
//! the runtime offers it. Without this extension the headset runs at its fixed
//! default rate and this module is simply not called (callers check
//! `openxr::Instance::exts().fb_display_refresh_rate` first, same as every other
//! optional extension in this crate).

use crate::error::XrError;

/// `xrEnumerateDisplayRefreshRatesFB`.
pub fn supported_rates<G>(session: &openxr::Session<G>) -> Result<Vec<f32>, XrError> {
    session
        .enumerate_display_refresh_rates()
        .map_err(|r| XrError::from_call("xrEnumerateDisplayRefreshRatesFB", r))
}

/// `xrGetDisplayRefreshRateFB`: the rate actually in effect right now.
pub fn current_rate<G>(session: &openxr::Session<G>) -> Result<f32, XrError> {
    session
        .get_display_refresh_rate()
        .map_err(|r| XrError::from_call("xrGetDisplayRefreshRateFB", r))
}

/// `xrRequestDisplayRefreshRateFB(0.0)` is "no preference"; any other value asks
/// for that exact rate. Picks 120 Hz if offered, else the highest rate offered,
/// and actually requests it (`xrRequestDisplayRefreshRateFB`).
pub fn request_highest_up_to_120<G>(session: &openxr::Session<G>, offered: &[f32]) -> Result<f32, XrError> {
    const TARGET: f32 = 120.0;
    let chosen = offered
        .iter()
        .copied()
        .find(|&r| (r - TARGET).abs() < 0.01)
        .or_else(|| offered.iter().copied().fold(None, |acc, r| match acc {
            Some(best) if best >= r => Some(best),
            _ => Some(r),
        }))
        .unwrap_or(0.0);
    session
        .request_display_refresh_rate(chosen)
        .map_err(|r| XrError::from_call("xrRequestDisplayRefreshRateFB", r))?;
    Ok(chosen)
}
