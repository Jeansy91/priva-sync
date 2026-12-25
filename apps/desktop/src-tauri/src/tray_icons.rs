//! Tray and context-menu icons, pre-rendered from the SVG masters at native
//! sizes so the OS does not have to scale them down (ADR-0100). Regenerate
//! with `node scripts/render-icons.mjs`.

use tauri::image::Image;

/// The PNGs of one state as `(edge length, bytes)`, ascending by size.
type Sizes = &'static [(u32, &'static [u8])];

macro_rules! sizes {
    ($name:literal) => {
        &[
            (
                16,
                include_bytes!(concat!("../icons/tray/", $name, "-16.png")) as &[u8],
            ),
            (
                20,
                include_bytes!(concat!("../icons/tray/", $name, "-20.png")) as &[u8],
            ),
            (
                24,
                include_bytes!(concat!("../icons/tray/", $name, "-24.png")) as &[u8],
            ),
            (
                32,
                include_bytes!(concat!("../icons/tray/", $name, "-32.png")) as &[u8],
            ),
            (
                48,
                include_bytes!(concat!("../icons/tray/", $name, "-48.png")) as &[u8],
            ),
        ]
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayState {
    /// Neutral logo: not signed in or no sync root.
    Logo,
    Idle,
    Syncing,
    Conflict,
    Offline,
}

impl TrayState {
    fn sizes(self) -> Sizes {
        match self {
            TrayState::Logo => sizes!("logo"),
            TrayState::Idle => sizes!("icon"),
            TrayState::Syncing => sizes!("syncing"),
            TrayState::Conflict => sizes!("conflict"),
            TrayState::Offline => sizes!("offline"),
        }
    }

    /// The icon for this state, sized for the tray of this system.
    pub(crate) fn image(self) -> tauri::Result<Image<'static>> {
        Image::from_bytes(pick(self.sizes(), requested_size()))
    }
}

/// The smallest embedded size that is at least `requested`, else the largest.
fn pick(sizes: Sizes, requested: u32) -> &'static [u8] {
    sizes
        .iter()
        .find(|(size, _)| *size >= requested)
        .or_else(|| sizes.last())
        .map_or(&[], |(_, bytes)| bytes)
}

/// Edge length of a small icon at the current DPI.
#[cfg(target_os = "windows")]
fn requested_size() -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
    // SAFETY: takes no pointers and has no preconditions; returns 0 on failure.
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
    // On failure take the largest rather than the smallest icon.
    u32::try_from(size).ok().filter(|s| *s > 0).unwrap_or(48)
}

#[cfg(not(target_os = "windows"))]
fn requested_size() -> u32 {
    48
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [TrayState; 5] = [
        TrayState::Logo,
        TrayState::Idle,
        TrayState::Syncing,
        TrayState::Conflict,
        TrayState::Offline,
    ];

    #[test]
    fn pick_takes_the_smallest_sufficient_size_else_the_largest() {
        const SIZES: Sizes = &[(16, b"16"), (24, b"24"), (48, b"48")];
        for (requested, expected) in [
            (0, b"16"),
            (16, b"16"),
            (17, b"24"),
            (24, b"24"),
            (40, b"48"),
            (48, b"48"),
            (64, b"48"),
        ] {
            assert_eq!(pick(SIZES, requested), expected, "requested {requested}");
        }
    }

    #[test]
    fn every_embedded_png_has_its_declared_dimensions() {
        for state in ALL {
            for (size, bytes) in state.sizes() {
                let image = Image::from_bytes(bytes).expect("embedded PNG decodes");
                assert_eq!((image.width(), image.height()), (*size, *size), "{state:?}");
            }
        }
    }
}
