//! Standard host cursor identities. Unknown/custom shapes stay unknown.
pub const RESOURCES: [u16; 14] = [
    32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649, 32650,
    32651,
];
pub fn resource(shape: Option<u8>) -> Option<u16> {
    match shape {
        Some(0) => None,
        Some(n) => RESOURCES.get(usize::from(n - 1)).copied().or(Some(32512)),
        None => Some(32512),
    }
}
#[cfg(windows)]
pub fn sample() -> Option<u8> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let mut info = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        GetCursorInfo(&mut info).ok()?;
        if info.flags != CURSOR_SHOWING {
            return Some(0);
        }
        for (i, id) in RESOURCES.iter().enumerate() {
            if LoadCursorW(None, windows::core::PCWSTR(usize::from(*id) as *const u16)).ok()
                == Some(info.hCursor)
            {
                return Some(i as u8 + 1);
            }
        }
        None
    }
}
#[cfg(not(windows))]
pub fn sample() -> Option<u8> {
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursor_identities_preserve_visibility_resize_and_unknown_fallback() {
        assert_eq!(resource(Some(0)), None);
        for (i, id) in RESOURCES.iter().enumerate() {
            assert_eq!(resource(Some(i as u8 + 1)), Some(*id));
        }
        assert_eq!(resource(None), Some(32512));
        assert_eq!(resource(Some(255)), Some(32512));
        assert_eq!(resource(Some(8)), Some(32644));
    }
}
