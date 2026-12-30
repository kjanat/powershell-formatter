use libloading::Library;
use std::ffi::CString;
use std::ffi::c_void;
use std::sync::LazyLock;

type Case = unsafe extern "C" fn(i32) -> i32;
type Version = unsafe extern "C" fn(*mut u8);
type Open = unsafe extern "C" fn(
    i32,
    i32,
    *const std::ffi::c_char,
    *const u16,
    i32,
    *const u16,
    i32,
    *mut i32,
) -> *mut c_void;
type Pattern = unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32;
type GeneratorOpen = unsafe extern "C" fn(*const std::ffi::c_char, *mut i32) -> *mut c_void;
type BestPattern =
    unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32;
type Close = unsafe extern "C" fn(*mut c_void);

type CollatorOpen = unsafe extern "C" fn(*const std::ffi::c_char, *mut i32) -> *mut c_void;
type GetRules = unsafe extern "C" fn(*const c_void, *mut i32) -> *const u16;
type OpenRules =
    unsafe extern "C" fn(*const u16, i32, i32, i32, *mut c_void, *mut i32) -> *mut c_void;
type SetAttribute = unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32);
type SetMaxVariable = unsafe extern "C" fn(*mut c_void, i32, *mut i32);
type Compare = unsafe extern "C" fn(*const c_void, *const u16, i32, *const u16, i32) -> i32;
type SortKey = unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u8, i32) -> i32;

struct Icu {
    get_rules: GetRules,
    open_rules: OpenRules,
    collator_open: CollatorOpen,
    collator_close: Close,
    attribute: SetAttribute,
    max_variable: SetMaxVariable,
    compare: Compare,
    sort_key: SortKey,
    _common: Library,
    _i18n: Library,
    version: [u8; 4],
    locale: unsafe extern "C" fn() -> *const std::ffi::c_char,
    upper: Case,
    lower: Case,
    generator_open: GeneratorOpen,
    generator_close: Close,
    best_pattern: BestPattern,
    open: Open,
    pattern: Pattern,
    close: Close,
}
static ICU: LazyLock<Option<Icu>> = LazyLock::new(load);

fn suffixes(soname: &str) -> impl Iterator<Item = String> + '_ {
    let components = soname
        .trim_start_matches("suse")
        .split('.')
        .filter(|s| !s.is_empty());
    std::iter::once(String::new()).chain(components.scan(String::new(), |suffix, part| {
        suffix.push('_');
        suffix.push_str(part);
        Some(suffix.clone())
    }))
}

// The two handles may refer to one shared library. Keep both references
// alive for as long as any function pointer can be called.
fn bind(common: Library, i18n: Library, soname: &str, major: Option<u8>) -> Option<Icu> {
    for suffix in suffixes(soname) {
        // SAFETY: These signatures are the stable C ABI in uversion.h,
        // uchar.h, ucol.h, udatpg.h and udat.h. Both libraries live as long as the function
        // pointers. The version probe writes exactly four bytes.
        unsafe {
            let Ok(get_version) = common.get::<Version>(format!("u_getVersion{suffix}").as_bytes())
            else {
                continue;
            };
            let mut version = [0; 4];
            get_version(version.as_mut_ptr());
            if major.is_some_and(|m| version[0] != m) {
                return None;
            }
            return Some(Icu {
                version,
                locale: *common
                    .get(format!("uloc_getDefault{suffix}").as_bytes())
                    .ok()?,
                get_rules: *i18n
                    .get::<GetRules>(format!("ucol_getRules{suffix}").as_bytes())
                    .ok()?,
                open_rules: *i18n
                    .get::<OpenRules>(format!("ucol_openRules{suffix}").as_bytes())
                    .ok()?,
                collator_open: *i18n
                    .get::<CollatorOpen>(format!("ucol_open{suffix}").as_bytes())
                    .ok()?,
                collator_close: *i18n
                    .get::<Close>(format!("ucol_close{suffix}").as_bytes())
                    .ok()?,
                attribute: *i18n
                    .get::<SetAttribute>(format!("ucol_setAttribute{suffix}").as_bytes())
                    .ok()?,
                max_variable: *i18n
                    .get::<SetMaxVariable>(format!("ucol_setMaxVariable{suffix}").as_bytes())
                    .ok()?,
                compare: *i18n
                    .get::<Compare>(format!("ucol_strcoll{suffix}").as_bytes())
                    .ok()?,
                sort_key: *i18n
                    .get::<SortKey>(format!("ucol_getSortKey{suffix}").as_bytes())
                    .ok()?,
                upper: *common
                    .get::<Case>(format!("u_toupper{suffix}").as_bytes())
                    .ok()?,
                lower: *common
                    .get::<Case>(format!("u_tolower{suffix}").as_bytes())
                    .ok()?,
                generator_open: *i18n
                    .get::<GeneratorOpen>(format!("udatpg_open{suffix}").as_bytes())
                    .ok()?,
                generator_close: *i18n
                    .get::<Close>(format!("udatpg_close{suffix}").as_bytes())
                    .ok()?,
                best_pattern: *i18n
                    .get::<BestPattern>(format!("udatpg_getBestPattern{suffix}").as_bytes())
                    .ok()?,
                open: *i18n
                    .get::<Open>(format!("udat_open{suffix}").as_bytes())
                    .ok()?,
                pattern: *i18n
                    .get::<Pattern>(format!("udat_toPattern{suffix}").as_bytes())
                    .ok()?,
                close: *i18n
                    .get::<Close>(format!("udat_close{suffix}").as_bytes())
                    .ok()?,
                _common: common,
                _i18n: i18n,
            });
        }
    }
    None
}

#[cfg(windows)]
fn load() -> Option<Icu> {
    if std::env::var("DOTNET_SYSTEM_GLOBALIZATION_USENLS")
        .is_ok_and(|s| s == "1" || s.eq_ignore_ascii_case("true"))
    {
        return None;
    }
    fn system(name: &str) -> Option<Library> {
        use libloading::os::windows::LOAD_LIBRARY_SEARCH_SYSTEM32;
        use libloading::os::windows::Library as WinLibrary;
        // SAFETY: Only the fixed system ICU names below are passed. Restrict
        // both the DLL and its dependencies to System32, as the CLR does.
        unsafe { WinLibrary::load_with_flags(name, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .ok()
            .map(Into::into)
    }
    if let Some(icu) = system("icu.dll") {
        bind(icu, system("icu.dll")?, "", None)
    } else {
        bind(system("icuuc.dll")?, system("icuin.dll")?, "", None)
    }
}

#[cfg(all(unix, target_vendor = "apple"))]
fn load() -> Option<Icu> {
    // SAFETY: Apple's ICU implementation is in the system dyld cache.
    // Use an absolute install name, including when no file exists on disk.
    let open = || unsafe { Library::new("/usr/lib/libicucore.dylib") }.ok();
    bind(open()?, open()?, "", None)
}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn load() -> Option<Icu> {
    // SAFETY: Load ICU from the configured Unix loader path. Version suffixes
    // are restricted to numbers, dots and the fixed SUSE prefix below.
    fn open(soname: &str, major: u8) -> Option<Icu> {
        // SAFETY: Both names use the same validated version, checked again
        // against u_getVersion before accepting the function table.
        let (common, i18n) = unsafe {
            (
                Library::new(format!("libicuuc.so.{soname}")).ok()?,
                Library::new(format!("libicui18n.so.{soname}")).ok()?,
            )
        };
        bind(common, i18n, soname, Some(major))
    }

    // Some platforms, notably OpenBSD, use an independent ABI number.
    // Discover the symbol suffix on the unversioned pair there.
    fn unversioned() -> Option<Icu> {
        // SAFETY: Fixed names loaded via the system loader.
        let common = unsafe { Library::new("libicuuc.so") }.ok()?;
        let mut suffix = String::new();
        for major in (50..=u8::MAX).rev() {
            // SAFETY: Probe the stable version symbol without calling it.
            if unsafe { common.get::<Version>(format!("u_getVersion_{major}").as_bytes()) }.is_ok()
            {
                suffix = major.to_string();
                break;
            }
        }
        // SAFETY: Companion library from the same loader search path.
        let i18n = unsafe { Library::new("libicui18n.so") }.ok()?;
        bind(common, i18n, &suffix, suffix.parse().ok())
    }
    if cfg!(any(target_os = "openbsd", target_os = "android")) {
        return unversioned();
    }

    // Follow the .NET Unix ICU shim's override, major, major.minor and
    // major.minor.patch search order, including SUSE package names.
    let requested = std::env::var("DOTNET_ICU_VERSION_OVERRIDE").ok();
    for prefix in ["", "suse"] {
        if let Some(name) = requested.as_deref()
            && name.split('.').count() <= 3
            && name.split('.').all(|part| part.parse::<u8>().is_ok())
            && let Some(icu) = open(
                &format!("{prefix}{name}"),
                name.split('.').next()?.parse().ok()?,
            )
        {
            return Some(icu);
        }
        for depth in 0..=2 {
            for major in (60..=100).rev() {
                let parts = if depth == 0 { 1 } else { 5 };
                for minor in (1..=parts).rev() {
                    let parts = if depth < 2 { 1 } else { 5 };
                    for patch in (1..=parts).rev() {
                        let name = match depth {
                            0 => format!("{prefix}{major}"),
                            1 => format!("{prefix}{major}.{minor}"),
                            _ => format!("{prefix}{major}.{minor}.{patch}"),
                        };
                        if let Some(icu) = open(&name, major) {
                            return Some(icu);
                        }
                    }
                }
            }
        }
    }
    unversioned()
}

pub fn version() -> Option<[u8; 4]> {
    Some(ICU.as_ref()?.version)
}
/// ICU owns the nul-terminated locale name. Copy it before returning.
pub fn default_locale() -> Option<String> {
    // SAFETY: This call takes no parameters and the library stays loaded.
    let ptr = unsafe { (ICU.as_ref()?.locale)() };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: uloc_getDefault returns a nul-terminated ICU locale identifier.
    Some(
        unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_str()
            .ok()?
            .to_owned(),
    )
}

pub fn upper(c: char) -> Option<char> {
    #[cfg(windows)]
    if ICU.is_none() {
        return crate::nls::upper(c);
    }
    // SAFETY: Every Rust char is a valid ICU UChar32.
    char::from_u32(unsafe { (ICU.as_ref()?.upper)(c as i32) } as u32)
}
pub fn lower(c: char) -> Option<char> {
    #[cfg(windows)]
    if ICU.is_none() {
        return crate::nls::lower(c);
    }
    // SAFETY: Every Rust char is a valid ICU UChar32.
    char::from_u32(unsafe { (ICU.as_ref()?.lower)(c as i32) } as u32)
}

/// ICU date patterns in the order used by the .NET globalization adapter.
/// The medium style and numeric skeleton can differ even when the short
/// pattern is unchanged between ICU releases.
pub fn short_dates(locale: &str) -> Option<[String; 3]> {
    const UDAT_NONE: i32 = -1;
    const UDAT_SHORT: i32 = 3;
    const UDAT_MEDIUM: i32 = 2;
    const SKELETON: [u16; 3] = [b'y' as u16, b'M' as u16, b'd' as u16];
    let icu = ICU.as_ref()?;
    let name = CString::new(locale).ok()?;
    let style = |format| {
        let mut status = 0;
        // SAFETY: Locale is nul terminated. No custom zone or pattern is
        // supplied. The formatter is exclusively owned until udat_close.
        let date = unsafe {
            (icu.open)(
                UDAT_NONE,
                format,
                name.as_ptr(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut status,
            )
        };
        if date.is_null() {
            return None;
        }
        let result = read_pattern(status, |data, error| {
            // SAFETY: This handle is live and the reported capacity counts
            // writable UChars, including any space for the terminator.
            unsafe { (icu.pattern)(date, 0, data.as_mut_ptr(), length(data.len()), error) }
        });
        // SAFETY: This is the unique matching close for a non-null formatter.
        unsafe { (icu.close)(date) };
        result
    };
    let mut status = 0;
    // SAFETY: This locale is nul terminated. No generator escapes this call.
    let generator = unsafe { (icu.generator_open)(name.as_ptr(), &mut status) };
    if generator.is_null() {
        return None;
    }
    let numeric = read_pattern(status, |data, error| {
        // SAFETY: The generator is live, the skeleton is fully initialized
        // and the output buffer is writable for the stated number of UChars.
        unsafe {
            (icu.best_pattern)(
                generator,
                SKELETON.as_ptr(),
                length(SKELETON.len()),
                data.as_mut_ptr(),
                length(data.len()),
                error,
            )
        }
    });
    // SAFETY: This is the unique matching close for a non-null generator.
    unsafe { (icu.generator_close)(generator) };
    Some([style(UDAT_SHORT)?, style(UDAT_MEDIUM)?, numeric?])
}

fn read_pattern(
    mut status: i32,
    mut get: impl FnMut(&mut [u16], &mut i32) -> i32,
) -> Option<String> {
    const U_BUFFER_OVERFLOW_ERROR: i32 = 15;
    if status > 0 {
        return None;
    }
    let mut data = vec![0u16; 64];
    loop {
        status = 0;
        let n = usize::try_from(get(&mut data, &mut status)).ok()?;
        if status == U_BUFFER_OVERFLOW_ERROR && n > data.len() {
            data.resize(n, 0);
            continue;
        }
        if status > 0 || n == 0 {
            return None;
        }
        return String::from_utf16(data.get(..n)?).ok();
    }
}

/// Owns one immutable UCollator. All functions come from the same loaded library.
pub struct Collator {
    icu: &'static Icu,
    handle: std::ptr::NonNull<c_void>,
}

fn length(n: usize) -> i32 {
    n.try_into().expect("ICU inputs must fit a CLR string")
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum Strength {
    Primary = 0,
    Secondary = 1,
    Tertiary = 2,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Options {
    pub ignore_width: bool,
    pub ignore_kana: bool,
    pub strength: Strength,
    pub case_level: bool,
    pub ignore_symbols: bool,
    pub numeric: bool,
    pub string_sort: bool,
}

impl Collator {
    /// Keep a bounded per-thread cache. A dictionary retains its own reference
    /// even if later calls evict the collator from the cache.
    pub fn new(locale: &str, options: Options) -> Option<std::rc::Rc<Self>> {
        type Entry = (String, Options, std::rc::Rc<Collator>);
        thread_local! {
            static CACHE: std::cell::RefCell<std::collections::VecDeque<Entry>> = const {
                std::cell::RefCell::new(std::collections::VecDeque::new())
            };
        }
        CACHE.with_borrow_mut(|cache| {
            if let Some((_, _, c)) = cache
                .iter()
                .find(|(name, opts, _)| name == locale && *opts == options)
            {
                return Some(c.clone());
            }
            let c = std::rc::Rc::new(Self::open(locale, options)?);
            if cache.len() == 16 {
                cache.pop_front();
            }
            cache.push_back((locale.to_owned(), options, c.clone()));
            Some(c)
        })
    }

    fn open(locale: &str, options: Options) -> Option<Self> {
        let icu = ICU.as_ref()?;
        let name = CString::new(locale).ok()?;
        let mut status = 0;
        // SAFETY: The locale is nul-terminated and ICU initializes status.
        let ptr = unsafe { (icu.collator_open)(name.as_ptr(), &mut status) };
        let mut result = Self {
            icu,
            handle: std::ptr::NonNull::new(ptr)?,
        };
        if status > 0 {
            return None;
        }
        let extra = crate::rules::tailoring(&options);
        if !extra.is_empty() {
            let mut count = 0;
            // SAFETY: getRules borrows UTF-16 from the live locale collator.
            // Copy the slice before replacing it. Empty rules may return null.
            let base = unsafe { (icu.get_rules)(ptr, &mut count) };
            let mut rules = if count == 0 {
                Vec::new()
            } else {
                let count = usize::try_from(count).ok()?;
                if base.is_null() {
                    return None;
                }
                // SAFETY: ICU reports count initialized units owned by result.
                unsafe { std::slice::from_raw_parts(base, count) }.to_vec()
            };
            rules.extend(extra);
            status = 0;
            // SAFETY: ICU reads the given number of UTF-16 units during this
            // call. Normalization uses UCOL_DEFAULT and parse details are optional.
            let tailored = unsafe {
                (icu.open_rules)(
                    rules.as_ptr(),
                    length(rules.len()),
                    -1,
                    options.strength as i32,
                    std::ptr::null_mut(),
                    &mut status,
                )
            };
            result = Self {
                icu,
                handle: std::ptr::NonNull::new(tailored)?,
            };
            if status > 0 {
                return None;
            }
        }
        let ptr = result.handle.as_ptr();
        // Attribute indices and values are part of ICU's stable ucol.h ABI.
        const ALTERNATE_HANDLING: i32 = 1;
        const CASE_LEVEL: i32 = 3;
        const STRENGTH: i32 = 5;
        const NUMERIC_COLLATION: i32 = 7;
        const ON: i32 = 17;
        const SHIFTED: i32 = 20;
        const CURRENCY: i32 = 0x1003;
        // SAFETY: The freshly opened collator is exclusively owned and
        // each attribute takes the indicated UColAttributeValue.
        unsafe {
            (icu.attribute)(ptr, STRENGTH, options.strength as i32, &mut status);
            if options.case_level {
                (icu.attribute)(ptr, CASE_LEVEL, ON, &mut status);
            }
            if options.numeric {
                (icu.attribute)(ptr, NUMERIC_COLLATION, ON, &mut status);
            }
            if options.ignore_symbols {
                (icu.attribute)(ptr, ALTERNATE_HANDLING, SHIFTED, &mut status);
                (icu.max_variable)(ptr, CURRENCY, &mut status);
            }
        }
        (status <= 0).then_some(result)
    }

    pub fn compare(&self, left: &[u16], right: &[u16]) -> std::cmp::Ordering {
        // SAFETY: Both lengths count initialized UChar elements. The
        // collator stays alive and is never reconfigured.
        let order = unsafe {
            (self.icu.compare)(
                self.handle.as_ptr(),
                left.as_ptr(),
                length(left.len()),
                right.as_ptr(),
                length(right.len()),
            )
        };
        order.cmp(&0)
    }

    pub fn sort_key(&self, text: &[u16]) -> Vec<u8> {
        let mut data = vec![0; text.len().saturating_add(16).min(i32::MAX as usize)];
        loop {
            // SAFETY: ICU reports required capacity including its terminator
            // and never writes beyond the supplied byte count.
            let n = unsafe {
                (self.icu.sort_key)(
                    self.handle.as_ptr(),
                    text.as_ptr(),
                    length(text.len()),
                    data.as_mut_ptr(),
                    length(data.len()),
                )
            };
            let n = usize::try_from(n).expect("ICU sort key length");
            if n <= data.len() {
                data.truncate(n);
                return data;
            }
            data.resize(n, 0);
        }
    }
}

impl Drop for Collator {
    fn drop(&mut self) {
        // SAFETY: Exactly one owner closes the pointer returned by ucol_open.
        unsafe { (self.icu.collator_close)(self.handle.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn variable_length_patterns_retry_without_losing_utf16_units() {
        let input = "y𐐀M".repeat(128).encode_utf16().collect::<Vec<_>>();
        let result = super::read_pattern(0, |data, status| {
            if data.len() < input.len() {
                *status = 15;
            } else {
                data.copy_from_slice(&input);
            }
            input.len() as i32
        });
        assert_eq!(result, String::from_utf16(&input).ok());
        assert!(super::short_dates("en-US\0xx").is_none());
    }

    #[test]
    fn symbols_follow_the_icu_shim_probe_order() {
        assert_eq!(
            super::suffixes("suse81.2.3").collect::<Vec<_>>(),
            ["", "_81", "_81_2", "_81_2_3"]
        );
        assert_eq!(super::suffixes("81").collect::<Vec<_>>(), ["", "_81"]);
    }
}
