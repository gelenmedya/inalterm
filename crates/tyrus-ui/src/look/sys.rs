//! What the look reads from the system: Windows' accent palette and build number. Only the look watcher's thread calls
//! these, never the UI thread. Other systems get `None` (no accent, no Mica).

#[cfg(windows)]
mod imp {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::core::HSTRING;

    fn read(root: HKEY, subkey: &str, value: &str, flags: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
        let (subkey, value) = (HSTRING::from(subkey), HSTRING::from(value));
        let mut len = 0u32;
        // SAFETY: the strings outlive the calls; the first call asks for the size, the second writes at most `len`
        // bytes into a buffer of exactly that size.
        unsafe {
            RegGetValueW(root, &subkey, &value, flags, None, None, Some(&mut len)).ok().ok()?;
            let mut buf = vec![0u8; len as usize];
            RegGetValueW(root, &subkey, &value, flags, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
                .ok()
                .ok()?;
            buf.truncate(len as usize);
            Some(buf)
        }
    }

    pub fn accent_palette() -> Option<Vec<u8>> {
        read(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent",
            "AccentPalette",
            RRF_RT_REG_BINARY,
        )
    }

    pub fn build_number() -> Option<String> {
        let raw = read(
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "CurrentBuildNumber",
            RRF_RT_REG_SZ,
        )?;
        let wide: Vec<u16> =
            raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0).collect();
        Some(String::from_utf16_lossy(&wide))
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn accent_palette() -> Option<Vec<u8>> {
        None
    }

    pub fn build_number() -> Option<String> {
        None
    }
}

pub use imp::{accent_palette, build_number};

/// Mica, and the transparent window HyperGlass needs, from Windows 11 22H2 (build 22621): the GPUI fork ignores the
/// request below that and a translucent window would show black.
pub fn mica_build(build: &str) -> bool {
    build.trim().parse::<u32>().is_ok_and(|b| b >= 22621)
}

pub fn mica_supported() -> bool {
    build_number().is_some_and(|b| mica_build(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_number_decides_mica() {
        assert!(!mica_build("22000"));
        assert!(mica_build("22621"));
        assert!(mica_build(" 26100 "));
        assert!(!mica_build("garbage"));
    }
}
