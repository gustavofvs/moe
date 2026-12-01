use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;

/// Queries the active Windows user locale (BCP-47 tag such as `"pt-BR"`).
#[allow(unsafe_code)]
pub fn preferred_locale() -> Option<String> {
    // LOCALE_NAME_MAX_LENGTH = 85
    let mut buf = [0u16; 85];
    // SAFETY: `buf` is a writable stack buffer of length 85 UTF-16 code units.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 1 {
        return None;
    }
    let slice = &buf[..usize::try_from(len - 1).ok()?];
    Some(String::from_utf16_lossy(slice))
}
