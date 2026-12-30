//! PowerShell follows the runtime's user default locale, not the machine's
//! time zone. Only Windows queries a separate list of preferred UI languages.

/// The second element is None when the UI culture shares the first object.
#[cfg(windows)]
pub fn host() -> (String, Option<String>) {
    (
        windows::locale().unwrap_or_default(),
        windows::preferred_ui_language(),
    )
}

#[cfg(not(windows))]
pub fn host() -> (String, Option<String>) {
    #[cfg(unix)]
    let raw = crate::default_locale();
    #[cfg(not(unix))]
    let raw: Option<String> = None;

    let raw = raw.unwrap_or_else(|| {
        // ICU uses the messages locale, independent of LC_TIME and LANGUAGE.
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|key| std::env::var(key).ok())
            .unwrap_or_default()
    });
    let name = posix_name(&raw);
    // The Apple runtime falls back to the user's system locale for POSIX.
    #[cfg(target_vendor = "apple")]
    if name.is_empty() {
        return (
            apple::current_locale().map_or_else(String::new, |s| posix_name(&s)),
            None,
        );
    }
    (name, None)
}

#[cfg(any(not(windows), test))]
fn posix_name(raw: &str) -> String {
    // uloc_getDefault normally returns a normalized ICU ID. Also accept
    // codesets and modifiers when the system library is unavailable.
    let (base, modifier) = raw.split_once('@').unwrap_or((raw, ""));
    let mut parts = base.split('.').next().unwrap_or_default().split(['_', '-']);
    let mut name = parts.next().unwrap_or_default().to_ascii_lowercase();
    if matches!(name.as_str(), "" | "c" | "posix") {
        return String::new();
    }
    for (i, part) in parts.take_while(|p| !p.contains('=')).enumerate() {
        if part.is_empty() {
            continue;
        }
        name.push('-');
        if i == 0 && part.len() == 4 && part.bytes().all(|c| c.is_ascii_alphabetic()) {
            name.push(char::from(part.as_bytes()[0]).to_ascii_uppercase());
            name.push_str(&part[1..].to_ascii_lowercase());
        } else {
            name.push_str(&part.to_ascii_uppercase());
        }
    }
    if !modifier.is_empty() && modifier.bytes().all(|c| c.is_ascii_alphanumeric()) {
        name.push('-');
        name.push_str(&modifier.to_ascii_uppercase());
    }
    // CLR maps the POSIX locale to invariant for ordinal and culture-aware
    // operations. This applies to an explicit en_US_POSIX as well as C.
    if name == "en-US-POSIX" {
        String::new()
    } else {
        name
    }
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::Globalization::GetSystemDefaultLocaleName;
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    use windows_sys::Win32::Globalization::GetUserPreferredUILanguages;
    use windows_sys::Win32::Globalization::MUI_LANGUAGE_NAME;

    pub(super) fn locale() -> Option<String> {
        // LOCALE_NAME_MAX_LENGTH from WinNT.h includes the terminating NUL.
        let mut buffer = [0u16; 85];
        for get in [GetUserDefaultLocaleName, GetSystemDefaultLocaleName] {
            // SAFETY: The length is in UTF-16 units and exactly matches the
            // writable buffer, whose storage remains valid throughout the call.
            let count = unsafe { get(buffer.as_mut_ptr(), buffer.len() as i32) };
            if count > 0 {
                return String::from_utf16(buffer.get(..count as usize - 1)?).ok();
            }
        }
        None
    }

    pub(super) fn preferred_ui_language() -> Option<String> {
        let (mut count, mut size) = (0, 0);
        // SAFETY: The null buffer and zero initial size request the required
        // capacity. Both output pointers are valid writable u32 locations.
        if unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &mut count,
                std::ptr::null_mut(),
                &mut size,
            )
        } == 0
            || size == 0
        {
            return None;
        }
        let mut buffer = vec![0u16; size as usize];
        // SAFETY: size describes all writable UTF-16 units in buffer. A list
        // size change between calls is handled as an API failure.
        if unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &mut count,
                buffer.as_mut_ptr(),
                &mut size,
            )
        } == 0
            || count == 0
        {
            return None;
        }
        let end = buffer.iter().position(|&unit| unit == 0)?;
        String::from_utf16(&buffer[..end])
            .ok()
            .filter(|name| !name.is_empty())
    }
}

#[cfg(target_vendor = "apple")]
mod apple {
    use std::ffi::c_char;
    use std::ffi::c_void;
    type Ref = *const c_void;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyCurrent() -> Ref;
        fn CFLocaleGetIdentifier(locale: Ref) -> Ref;
        fn CFLocaleGetValue(locale: Ref, key: Ref) -> Ref;
        static kCFLocaleLanguageCode: Ref;
        static kCFLocaleCountryCode: Ref;
        fn CFStringGetCString(s: Ref, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFRelease(object: Ref);
    }

    unsafe fn copy_string(value: Ref) -> Option<String> {
        if value.is_null() {
            return None;
        }
        const UTF8: u32 = 0x0800_0100;
        let mut buffer = [0u8; 1024];
        // SAFETY: Caller supplies a live CFStringRef. The buffer is writable
        // for its full advertised byte length, including the terminating NUL.
        if unsafe {
            CFStringGetCString(
                value,
                buffer.as_mut_ptr().cast(),
                buffer.len() as isize,
                UTF8,
            )
        } == 0
        {
            return None;
        }
        let end = buffer.iter().position(|&b| b == 0)?;
        std::str::from_utf8(&buffer[..end])
            .ok()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    pub(super) fn current_locale() -> Option<String> {
        // SAFETY: This returns an owned reference or null. All string
        // values below are borrowed from this reference until CFRelease.
        let locale = unsafe { CFLocaleCopyCurrent() };
        if locale.is_null() {
            return None;
        }
        // SAFETY: CFLocale keys for language and country and the locale
        // identifier return CFStringRefs. Copy each before releasing locale.
        unsafe {
            let language = copy_string(CFLocaleGetValue(locale, kCFLocaleLanguageCode));
            let country = copy_string(CFLocaleGetValue(locale, kCFLocaleCountryCode));
            let name = match (language, country) {
                (Some(language), Some(country)) => Some(format!("{language}-{country}")),
                _ => copy_string(CFLocaleGetIdentifier(locale)),
            };
            CFRelease(locale);
            name
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_environment_and_icu_locale_ids_agree() {
        for (raw, expected) in [
            ("", ""),
            ("C.UTF-8", ""),
            ("POSIX", ""),
            ("en_US_POSIX", ""),
            ("en-US-posix", ""),
            ("nl_be.UTF-8", "nl-BE"),
            ("zh_hans_cn", "zh-Hans-CN"),
            ("sr_RS@latin", "sr-RS-LATIN"),
            ("sr_RS_LATIN", "sr-RS-LATIN"),
            ("de_DE.UTF-8@collation=phonebook", "de-DE"),
            ("de_DE_COLLATION=PHONEBOOK", "de-DE"),
        ] {
            assert_eq!(posix_name(raw), expected, "{raw}");
        }
    }
}
