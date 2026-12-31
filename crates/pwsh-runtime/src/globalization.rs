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
pub(crate) struct Culture {
    formatting: CultureInfo,
    ui: CultureInfo,
}

fn canonical_name(name: &str) -> String {
    name.parse::<icu_locale::Locale>()
        .map_or_else(|_| name.to_owned(), |locale| locale.to_string())
}

static DEFAULTS: std::sync::LazyLock<(String, Option<String>)> =
    std::sync::LazyLock::new(pwsh_icu::locale::host);

pub fn host_culture() -> &'static str {
    &DEFAULTS.0
}

pub fn host_ui_culture() -> &'static str {
    DEFAULTS.1.as_deref().unwrap_or_else(host_culture)
}

impl Default for Culture {
    fn default() -> Self {
        HOST.with(Clone::clone)
    }
}

thread_local! {
    static INVARIANT: CultureInfo = CultureInfo::new("", true, false);
    static HOST: Culture = {
        let mut culture = Culture::new(host_culture());
        if let Some(ui) = DEFAULTS.1.as_deref() {
            culture.ui = culture_info(ui);
        }
        culture
    };
    static ACTIVE: RefCell<Culture> = RefCell::new(Culture::default());
}

fn culture_info(name: &str) -> CultureInfo {
    if name.is_empty() {
        invariant_culture_info()
    } else {
        CultureInfo::new(name, true, true)
    }
}

impl Culture {
    fn new(name: &str) -> Self {
        let formatting = culture_info(name);
        Self {
            ui: formatting.clone(),
            formatting,
        }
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
    ACTIVE.with_borrow(|c| c.formatting.name())
}

pub fn current_culture_info() -> CultureInfo {
    ACTIVE.with_borrow(|c| c.formatting.clone())
}

pub fn current_ui_culture_info() -> CultureInfo {
    ACTIVE.with_borrow(|c| c.ui.clone())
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
    pub(super) fn allocation_id(&self) -> *const () {
        Rc::as_ptr(&self.0).cast()
    }

    pub(crate) fn account(&self, usage: &mut crate::HeapUsage) {
        if usage.unique(&self.0) {
            self.0.culture.account(usage);
        }
    }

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
        Self::from_info(culture_info(name), Self::case_options(ignore_case))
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
        Some(Self::from_info(culture_info(name), options))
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
    /// Set both formatting and UI culture. An empty name selects invariant.
    pub fn set_culture(&mut self, name: &str) {
        self.culture = Culture::new(&canonical_name(name));
    }

    pub fn culture(&self) -> &str {
        &self.culture.formatting
    }

    /// Override UI resource selection independently of formatting and comparison.
    pub fn set_ui_culture(&mut self, name: &str) {
        self.culture.ui = culture_info(&canonical_name(name));
    }

    pub fn ui_culture(&self) -> &str {
        &self.culture.ui
    }

    pub fn with_culture<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        self.culture.clone().scope(|| run(self))
    }
}
