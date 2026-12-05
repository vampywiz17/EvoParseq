//! Shared Windows adapter detection, used by the app and lowlat Winsock backend.
//! An absent Wine export always preserves native Windows behavior.
use std::sync::OnceLock;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

pub(crate) fn is_wine() -> bool {
    static WINE: OnceLock<bool> = OnceLock::new();
    *WINE.get_or_init(|| {
        // SAFETY: ntdll is process-resident; both names are static and NUL
        // terminated. Only export presence is inspected, never called.
        unsafe {
            let module =
                GetModuleHandleW([110u16, 116, 100, 108, 108, 46, 100, 108, 108, 0].as_ptr());
            !module.is_null()
                && GetProcAddress(module, c"wine_get_version".as_ptr().cast()).is_some()
        }
    })
}
