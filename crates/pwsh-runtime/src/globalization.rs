//! Session settings are scoped to calls. A nested or panicking host callback
//! restores the caller's culture on return. Comparers capture their culture when they are created.
use crate::CultureInfo;
use crate::Session;
use crate::enums::CompareOptions;
use crate::enums::StringComparison;
use std::cell::RefCell;
use std::rc::Rc;

pub use pwsh_icu::version as icu_version;

/// PowerShell uses OrdinalIgnoreCase for names. The .NET ordinal table
/// preserves dotless i and long s even though ICU maps them to ASCII.
pub fn ordinal_uppercase(c: char) -> char {
    match c {
        'ı' | 'ſ' => c,
        c if c.is_ascii() => c.to_ascii_uppercase(),
        c => pwsh_icu::upper(c).unwrap_or_else(|| crate::ordinal::ordinal_uppercase(c)),
    }
}

#[derive(Clone)]
pub(crate) struct Culture(CultureInfo);

fn canonical_name(name: &str) -> String {
    name.parse::<icu_locale::Locale>()
        .map_or_else(|_| name.to_owned(), |locale| locale.to_string())
}

pub fn host_culture() -> &'static str {
    static DEFAULT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        #[cfg(target_os = "linux")]
        {
            let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .filter_map(|key| std::env::var(key).ok())
                .find(|s| !s.is_empty())
                .unwrap_or_default();
            let name = locale.split(['.', '@']).next().unwrap_or_default();
            if matches!(name, "" | "C" | "POSIX") {
                return String::new();
            }
            let mut culture = canonical_name(&name.replace('_', "-"));
            if let Some((_, modifier)) = locale.split_once('@')
                && !modifier.is_empty()
                && modifier.bytes().all(|c| c.is_ascii_alphanumeric())
            {
                culture.push('-');
                culture.push_str(&modifier.to_ascii_uppercase());
            }
            culture
        }
        #[cfg(not(target_os = "linux"))]
        "en-US".into()
    });
    &DEFAULT
}
impl Default for Culture {
    fn default() -> Self {
        HOST.with(Clone::clone)
    }
}

thread_local! {
    static INVARIANT: CultureInfo = CultureInfo::new("", true, false);
    static HOST: Culture = Culture::new(host_culture());
    static ACTIVE: RefCell<Culture> = RefCell::new(Culture::default());
}

impl Culture {
    fn new(name: &str) -> Self {
        Self(if name.is_empty() {
            invariant_culture_info()
        } else {
            CultureInfo::new(name, true, true)
        })
    }

    fn scope<R>(self, run: impl FnOnce() -> R) -> R {
        struct Restore(Culture);
        impl Drop for Restore {
            fn drop(&mut self) {
                ACTIVE.replace(self.0.clone());
            }
        }
        let _restore = Restore(ACTIVE.replace(self));
        run()
    }
}

pub fn current_culture() -> Rc<str> {
    ACTIVE.with_borrow(|c| c.0.name())
}

pub fn current_culture_info() -> CultureInfo {
    ACTIVE.with_borrow(|c| c.0.clone())
}

pub fn invariant_culture_info() -> CultureInfo {
    INVARIANT.with(Clone::clone)
}

/// A StringComparer captures the culture selected when the static property
/// is read. StringComparison::CurrentCulture resolves at invocation instead.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct StringComparer(Rc<ComparerData>);

#[derive(Debug, Eq, PartialEq, Hash)]
struct ComparerData {
    mode: StringComparison,
    options: CompareOptions,
    culture: CultureInfo,
}

impl StringComparer {
    pub fn new(mode: StringComparison) -> Self {
        use StringComparison::*;
        // CurrentCulture creates a new object per read. The other four
        // properties each return a distinct read-only singleton.
        thread_local! {
            static ORDINAL: StringComparer = StringComparer::singleton(Ordinal);
            static FOLDED: StringComparer = StringComparer::singleton(OrdinalIgnoreCase);
            static INVARIANT: StringComparer = StringComparer::singleton(InvariantCulture);
            static INVARIANT_FOLDED: StringComparer = StringComparer::singleton(InvariantCultureIgnoreCase);
        }
        match mode {
            Ordinal => ORDINAL.with(Clone::clone),
            OrdinalIgnoreCase => FOLDED.with(Clone::clone),
            InvariantCulture => INVARIANT.with(Clone::clone),
            InvariantCultureIgnoreCase => INVARIANT_FOLDED.with(Clone::clone),
            CurrentCulture | CurrentCultureIgnoreCase => Self::from_info(
                current_culture_info(),
                Self::case_options(mode.ignore_case()),
            ),
        }
    }

    fn singleton(mode: StringComparison) -> Self {
        Self(Rc::new(ComparerData {
            mode,
            options: Self::case_options(mode.ignore_case()),
            culture: invariant_culture_info(),
        }))
    }

    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub fn for_culture(name: &str, ignore_case: bool) -> Self {
        Self::from_info(Culture::new(name).0, Self::case_options(ignore_case))
    }

    fn case_options(ignore_case: bool) -> CompareOptions {
        if ignore_case {
            CompareOptions::IGNORE_CASE
        } else {
            CompareOptions::NONE
        }
    }

    /// Culture-aware comparison rejects the two ordinal options.
    pub fn with_options(name: &str, options: CompareOptions) -> Option<Self> {
        if options.intersects(CompareOptions::ORDINAL | CompareOptions::ORDINAL_IGNORE_CASE) {
            return None;
        }
        Some(Self::from_info(Culture::new(name).0, options))
    }

    pub fn options(&self) -> CompareOptions {
        self.0.options
    }

    fn from_info(culture: CultureInfo, options: CompareOptions) -> Self {
        let mode = match (
            culture.is_empty(),
            options.contains(CompareOptions::IGNORE_CASE),
        ) {
            (false, false) => StringComparison::CurrentCulture,
            (false, true) => StringComparison::CurrentCultureIgnoreCase,
            (true, false) => StringComparison::InvariantCulture,
            (true, true) => StringComparison::InvariantCultureIgnoreCase,
        };
        Self(Rc::new(ComparerData {
            mode,
            options,
            culture,
        }))
    }

    pub fn mode(&self) -> StringComparison {
        self.0.mode
    }
    pub fn culture(&self) -> &str {
        &self.0.culture
    }
}

impl From<StringComparison> for StringComparer {
    fn from(mode: StringComparison) -> Self {
        Self::new(mode)
    }
}

impl Session {
    /// Set the default formatting and comparison culture. An empty name selects invariant.
    pub fn set_culture(&mut self, name: &str) {
        self.culture = Culture::new(&canonical_name(name));
    }

    pub fn culture(&self) -> &str {
        &self.culture.0
    }

    pub fn with_culture<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        self.culture.clone().scope(|| run(self))
    }
}
