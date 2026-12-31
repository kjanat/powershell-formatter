//! Date and culture storage. A session can override the system time zone.
use crate::DateTime;
use crate::DateTimeKind;
use crate::Frame;
use crate::Session;
use std::cell::OnceCell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::ops::Deref;
use std::rc::Rc;
use std::rc::Weak;

/// A civil offset in whole minutes east of UTC, including seasonal changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZoneOffset {
    minutes: i16,
    daylight: bool,
}

impl ZoneOffset {
    pub fn new(minutes: i16, daylight: bool) -> Option<Self> {
        (-840..=840)
            .contains(&minutes)
            .then_some(Self { minutes, daylight })
    }
    pub fn minutes(self) -> i16 {
        self.minutes
    }
    pub fn ticks(self) -> i64 {
        i64::from(self.minutes) * 600_000_000
    }
    pub fn is_daylight(self) -> bool {
        self.daylight
    }
}

/// Ordered UTC transitions. The initial offset applies before the first
/// transition, including to instants just before 0001-01-01. Default is UTC.
#[derive(Clone, Debug, Default)]
pub struct TimeZone {
    initial: ZoneOffset,
    transitions: Box<[(i64, ZoneOffset)]>,
    #[cfg(unix)]
    system: Option<std::sync::Arc<tz::TimeZone>>,
    #[cfg(windows)]
    system: Option<std::sync::Arc<windows::Zone>>,
}

impl TimeZone {
    pub fn fixed(minutes: i16) -> Option<Self> {
        Some(Self {
            initial: ZoneOffset::new(minutes, false)?,
            ..Self::default()
        })
    }

    pub fn new(initial: ZoneOffset, transitions: Vec<(i64, ZoneOffset)>) -> Option<Self> {
        if transitions
            .iter()
            .any(|(t, _)| !(0..=DateTime::MAX_TICKS).contains(t))
            || transitions.windows(2).any(|p| p[0].0 >= p[1].0)
        {
            return None;
        }
        Some(Self {
            initial,
            transitions: transitions.into_boxed_slice(),
            #[cfg(any(unix, windows))]
            system: None,
        })
    }

    /// Load Unix zoneinfo or Windows dynamic zone rules for the local machine.
    /// Capture it once so later changes cannot affect an existing session.
    pub fn local() -> &'static Self {
        static LOCAL: std::sync::LazyLock<TimeZone> = std::sync::LazyLock::new(|| {
            #[cfg(unix)]
            if let Some(zone) = TimeZone::unix_local() {
                return zone;
            }
            #[cfg(windows)]
            if let Some(zone) = windows::Zone::local() {
                return TimeZone {
                    system: Some(std::sync::Arc::new(zone)),
                    ..TimeZone::default()
                };
            }
            TimeZone::default()
        });
        &LOCAL
    }

    #[cfg(unix)]
    fn unix_local() -> Option<Self> {
        let root = std::env::var_os("TZDIR")
            .filter(|dir| !dir.is_empty())
            .map_or_else(
                || std::path::PathBuf::from("/usr/share/zoneinfo"),
                Into::into,
            );
        let load = |file| tz::TimeZone::from_tz_data(&std::fs::read(file).ok()?).ok();
        let zone = match std::env::var_os("TZ") {
            None => load("/etc/localtime".into()).or_else(|| load(root.join("localtime")))?,
            Some(name) if name.is_empty() => return None,
            Some(name) => {
                let name = name.to_str()?;
                // PowerShell resolves a file under TZDIR. It never treats TZ as
                // a POSIX offset expression or searches outside an explicit root.
                load(root.join(name.strip_prefix(':').unwrap_or(name)))?
            }
        };
        let now = zone.find_current_local_time_type().ok()?;
        let standard = if now.is_dst() {
            // Prefer the standard offset closest to the current season.
            let seconds = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs() as i64;
            (1..=12)
                .flat_map(|n| [-n, n])
                .filter_map(|n| zone.find_local_time_type(seconds + n * 30 * 86400).ok())
                .find(|ty| !ty.is_dst())
                .unwrap_or(now)
        } else {
            now
        };
        Some(Self {
            initial: ZoneOffset::new((standard.ut_offset() / 60).try_into().ok()?, false)?,
            transitions: Box::default(),
            system: Some(std::sync::Arc::new(zone)),
        })
    }

    pub fn at_utc(&self, ticks: i64) -> ZoneOffset {
        #[cfg(unix)]
        if let Some(zone) = &self.system {
            let seconds = ticks.div_euclid(10_000_000) - 62_135_596_800;
            let Ok(ty) = zone.find_local_time_type(seconds) else {
                return self.initial;
            };
            // TimeZoneInfo keeps whole-minute deltas intact. For a delta
            // containing seconds it rebuilds the interval from the signed
            // Hours and Minutes components, dropping days as well as seconds.
            // Kiritimati's historic -24:29:20 therefore contributes -00:29.
            let base = i64::from(self.initial.minutes);
            let delta = i64::from(ty.ut_offset()) - base * 60;
            let minutes = base
                + if delta % 60 == 0 {
                    delta / 60
                } else {
                    (delta % 86_400) / 60
                };
            return ZoneOffset::new(minutes.clamp(-840, 840) as i16, ty.is_dst()).unwrap();
        }
        #[cfg(windows)]
        if let Some(zone) = &self.system {
            return zone.at_utc(ticks);
        }
        let n = self
            .transitions
            .partition_point(|(start, _)| *start <= ticks);
        n.checked_sub(1)
            .map_or(self.initial, |i| self.transitions[i].1)
    }

    /// Resolve an unqualified wall clock using standard time in a gap or
    /// overlap. A converted instant can identify its exact occurrence.
    pub fn at_local(&self, date: DateTime) -> ZoneOffset {
        let ticks = date.ticks();
        // Arithmetic can move a local date out of an overlap. A timestamp
        // can also be inspected after the host changes zones.
        if let Some(offset) = date.occurrence
            && self.at_utc(ticks - offset.ticks()) == offset
        {
            return offset;
        }
        #[cfg(windows)]
        if let Some(zone) = &self.system {
            return zone.at_local(ticks);
        }
        let limit = 840 * 600_000_000i64;
        let mut current = self.at_utc(ticks - limit);
        #[cfg(unix)]
        if self.system.is_some() {
            let after = self.at_utc(ticks + limit);
            // Test each candidate against the UTC rules. Overlaps prefer
            // standard time and keep the first of two standard offsets.
            return match (
                self.at_utc(ticks - current.ticks()) == current,
                self.at_utc(ticks - after.ticks()) == after,
            ) {
                (true, false) => current,
                (false, true) => after,
                (true, true) if current.daylight => after,
                (true, true) => current,
                // A skipped wall time belongs to the incoming adjustment
                // rule. The standard offset can change even without DST.
                (false, false) if !after.daylight => after,
                (false, false) => {
                    // TimeZoneInfo separates a daylight rule's total offset
                    // into a standard component and a delta in [-12h, 12h].
                    // Moving the excess day into the standard component
                    // preserves the local side of a historical date-line move.
                    let delta = after.minutes - self.initial.minutes;
                    let adjustment = if delta > 720 {
                        1440
                    } else if delta < -720 {
                        -1440
                    } else {
                        0
                    };
                    ZoneOffset::new((self.initial.minutes + adjustment).clamp(-840, 840), false)
                        .unwrap()
                }
            };
        }
        let start = self
            .transitions
            .partition_point(|(t, _)| *t <= ticks - limit);
        for &(instant, next) in &self.transitions[start..] {
            if instant > ticks + limit {
                break;
            }
            let before = instant + current.ticks();
            let after = instant + next.ticks();
            if ticks < before.min(after) {
                break;
            }
            if ticks < before.max(after) {
                return if current.daylight { next } else { current };
            }
            current = next;
        }
        current
    }

    /// Convert a signed instant into a representable local wall clock.
    /// Save an offset when the default interpretation would lose the
    /// instant, including when both sides use standard time.
    pub fn local_date(&self, utc_ticks: i64) -> Option<DateTime> {
        let offset = self.at_utc(utc_ticks);
        let mut local = DateTime::new(utc_ticks.checked_add(offset.ticks())?, DateTimeKind::Local)?;
        if self.at_local(local) != offset {
            local.occurrence = Some(offset);
        }
        Some(local)
    }
}

impl Session {
    /// Pin the instant used to fill in missing calendar fields. Passing
    /// None restores the system clock. Full dates never read the clock.
    pub fn set_clock(&mut self, instant: Option<std::time::SystemTime>) {
        self.clock = instant;
    }

    pub fn set_time_zone(&mut self, zone: TimeZone) {
        self.time_zone = Some(zone);
    }
    pub fn time_zone(&self) -> &TimeZone {
        self.time_zone.as_ref().unwrap_or_else(|| TimeZone::local())
    }
}

impl Frame<'_> {
    pub(super) fn utc_ticks(&self) -> Option<i64> {
        use std::time::SystemTime;
        use std::time::UNIX_EPOCH;
        let now = self.session.clock.unwrap_or_else(SystemTime::now);
        let ticks = match now.duration_since(UNIX_EPOCH) {
            Ok(delta) => i64::try_from(delta.as_nanos() / 100).ok()?,
            Err(e) => -i64::try_from(e.duration().as_nanos().div_ceil(100)).ok()?,
        };
        ticks.checked_add(621_355_968_000_000_000)
    }

    /// The session's current day, counted from January 1 of year 1.
    pub fn local_day(&self) -> Option<i64> {
        let local = self.time_zone().local_date(self.utc_ticks()?)?;
        Some(local.ticks() / 864_000_000_000)
    }

    pub fn time_zone(&self) -> &TimeZone {
        self.session.time_zone()
    }
}

/// Calendar, format and comparison objects returned by a CultureInfo. These
/// are leaf values and cannot introduce cycles into the session heap.
#[derive(Clone, Debug)]
pub struct CultureComponent {
    pub name: Rc<str>,
    pub type_name: &'static str,
    pub read_only: bool,
    pub use_user_override: bool,
}

impl PartialEq for CultureComponent {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || (self.type_name == other.type_name
                && matches!(self.type_name, "CompareInfo" | "TextInfo")
                && self.name == other.name)
    }
}

impl Hash for CultureComponent {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.type_name.hash(state);
        if matches!(self.type_name, "CompareInfo" | "TextInfo") {
            self.name.hash(state)
        } else {
            std::ptr::hash(self, state)
        }
    }
}

#[derive(Debug)]
struct CultureData {
    name: Rc<str>,
    read_only: bool,
    overrides: bool,
    components: RefCell<Vec<Rc<CultureComponent>>>,
    parent: OnceCell<CultureInfo>,
    fallback: OnceCell<CultureInfo>,
}

/// Cloning this Rust value retains the CLR object. CultureInfo.Clone uses
/// [`Self::writable_copy`] for an independent writable set of format objects.
#[derive(Clone, Debug)]
pub struct CultureInfo(Rc<CultureData>);

/// A copied evaluator snapshot can outlive a getter that initializes a new
/// parent, fallback, or component. Keep weak roots and visit their current
/// contents when measuring, alongside the immutable payload identities.
#[derive(Clone, Default)]
pub(super) struct CultureRoots(HashMap<*const (), Weak<CultureData>>);

impl CultureRoots {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn account(&self, usage: &mut crate::HeapUsage) {
        for root in self.0.values().filter_map(Weak::upgrade) {
            CultureInfo(root).account_current(usage);
        }
    }
}

impl CultureInfo {
    pub(super) fn allocation_id(&self) -> *const () {
        Rc::as_ptr(&self.0).cast()
    }

    pub(crate) fn account(&self, usage: &mut crate::HeapUsage) {
        usage
            .cultures
            .0
            .entry(self.allocation_id())
            .or_insert_with(|| Rc::downgrade(&self.0));
    }

    fn account_current(&self, usage: &mut crate::HeapUsage) {
        // Culture parents and fallback results are initialized lazily and
        // repeated getters can share the same child.
        let mut work = vec![self];
        while let Some(culture) = work.pop() {
            if !usage.unique(&culture.0) {
                continue;
            }
            let data = &culture.0;
            usage.text(&data.name);
            let components = data.components.borrow();
            usage.add_items::<Rc<CultureComponent>>(components.capacity());
            for component in components.iter() {
                if usage.unique(component) {
                    usage.text(&component.name);
                }
            }
            work.extend(data.parent.get());
            work.extend(data.fallback.get());
        }
    }

    pub fn name(&self) -> Rc<str> {
        self.0.name.clone()
    }
    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn new(name: impl Into<Rc<str>>, read_only: bool, overrides: bool) -> Self {
        let name = name.into();
        Self(Rc::new(CultureData {
            overrides: overrides && !name.is_empty(),
            name,
            read_only,
            components: RefCell::default(),
            parent: OnceCell::new(),
            fallback: OnceCell::new(),
        }))
    }
    pub fn is_read_only(&self) -> bool {
        self.0.read_only
    }
    pub fn use_user_override(&self) -> bool {
        self.0.overrides
    }
    /// Additional storage needed to memoize the requested parent.
    pub fn parent_growth(&self, name: &str) -> usize {
        if self.0.parent.get().is_some() || (self.is_empty() && self.is_read_only()) {
            return 0;
        }
        Self::new_instance_bytes(name)
    }

    /// Additional storage needed for the first console fallback lookup.
    pub fn console_fallback_growth(&self, name: &str) -> usize {
        if self.0.fallback.get().is_some() {
            return 0;
        }
        Self::new_instance_bytes(name)
    }

    fn new_instance_bytes(name: &str) -> usize {
        let mut usage = crate::HeapUsage::default();
        Self::new(name, true, false).account_current(&mut usage);
        usage.bytes()
    }

    /// A format setter receives an existing component. Only its slot can grow.
    pub fn set_format_growth(&self, kind: &str) -> usize {
        if self.is_read_only() {
            return 0;
        }
        self.component_slot_growth(kind).unwrap_or_default()
    }

    fn component_slot_growth(&self, kind: &str) -> Option<usize> {
        let items = self.0.components.borrow();
        if items.iter().any(|c| c.type_name == kind) {
            return None;
        }
        Some(crate::HeapUsage::vec_growth::<Rc<CultureComponent>>(
            items.capacity(),
            items.len() + 1,
        ))
    }

    /// A first getter creates a component sharing this culture's name.
    pub fn component_growth(&self, kind: &str) -> usize {
        self.component_slot_growth(kind).map_or(0, |slot| {
            slot + size_of::<CultureComponent>() + 2 * size_of::<usize>()
        })
    }

    /// Clone initializes CompareInfo on the source and shares that one
    /// immutable component. Other materialized components get new identities.
    pub fn writable_copy_growth(&self) -> usize {
        let mut bytes = self.component_growth("CompareInfo");
        let copied = self
            .0
            .components
            .borrow()
            .iter()
            .filter(|c| c.type_name != "CompareInfo")
            .count();
        bytes += size_of::<CultureData>() + 2 * size_of::<usize>();
        bytes += crate::HeapUsage::vec_growth::<Rc<CultureComponent>>(0, copied + 1);
        bytes.saturating_add(
            copied.saturating_mul(size_of::<CultureComponent>() + 2 * size_of::<usize>()),
        )
    }

    /// Lazily materialize the parent selected by the engine's culture data.
    pub fn parent(&self, name: &str) -> Self {
        if self.is_empty() && self.is_read_only() {
            return self.clone();
        }
        self.0
            .parent
            .get_or_init(|| Self::new(name, name.is_empty(), self.use_user_override()))
            .clone()
    }
    pub fn console_fallback(&self, name: &str) -> Self {
        self.0
            .fallback
            .get_or_init(|| Self::new(name, true, true))
            .clone()
    }
    pub fn writable_copy(&self) -> Self {
        let copy = Self::new(self.0.name.clone(), false, self.0.overrides);
        // Clone shares the immutable comparison service even when neither
        // culture has requested it yet. The other components are writable.
        self.component("CompareInfo");
        copy.0
            .components
            .borrow_mut()
            .extend(self.0.components.borrow().iter().map(|value| {
                if value.type_name == "CompareInfo" {
                    Rc::clone(value)
                } else {
                    Rc::new(CultureComponent {
                        read_only: false,
                        ..value.as_ref().clone()
                    })
                }
            }));
        copy
    }
    pub fn component(&self, kind: &'static str) -> Rc<CultureComponent> {
        let mut components = self.0.components.borrow_mut();
        if let Some(item) = components.iter().find(|c| c.type_name == kind) {
            return item.clone();
        }
        let item = Rc::new(CultureComponent {
            name: self.0.name.clone(),
            type_name: kind,
            read_only: self.is_read_only(),
            use_user_override: self.use_user_override(),
        });
        components.push(item.clone());
        item
    }
    pub fn set_format(&self, new: Rc<CultureComponent>) -> bool {
        if self.is_read_only()
            || !matches!(new.type_name, "DateTimeFormatInfo" | "NumberFormatInfo")
        {
            return false;
        }
        let mut components = self.0.components.borrow_mut();
        if let Some(slot) = components.iter_mut().find(|c| c.type_name == new.type_name) {
            *slot = new;
        } else {
            components.push(new)
        }
        true
    }
    pub fn format_name(&self, date: bool) -> Rc<str> {
        self.format_settings(date).0
    }
    /// A replaced format retains the override policy of its source culture.
    pub fn format_settings(&self, date: bool) -> (Rc<str>, bool) {
        let kind = if date {
            "DateTimeFormatInfo"
        } else {
            "NumberFormatInfo"
        };
        self.0
            .components
            .borrow()
            .iter()
            .find(|c| c.type_name == kind)
            .map_or_else(
                || (self.0.name.clone(), self.use_user_override()),
                |c| (c.name.clone(), c.use_user_override),
            )
    }
}
impl Deref for CultureInfo {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0.name
    }
}
impl AsRef<str> for CultureInfo {
    fn as_ref(&self) -> &str {
        self
    }
}
impl From<&str> for CultureInfo {
    fn from(name: &str) -> Self {
        Self::new(name, false, true)
    }
}
impl From<String> for CultureInfo {
    fn from(name: String) -> Self {
        Self::new(name, false, true)
    }
}
impl PartialEq for CultureInfo {
    fn eq(&self, other: &Self) -> bool {
        self.0.name == other.0.name
    }
}
impl Eq for CultureInfo {}
impl Hash for CultureInfo {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.name.hash(state)
    }
}

impl TimeZone {
    /// DateTime.ToUniversalTime interprets unspecified timestamps as local
    /// and saturates at the representable limits.
    pub fn to_utc(&self, date: DateTime) -> DateTime {
        if date.kind() == DateTimeKind::Utc {
            return date;
        }
        let ticks = date.ticks() - self.at_local(date).ticks();
        DateTime::new(ticks.clamp(0, DateTime::MAX_TICKS), DateTimeKind::Utc).unwrap()
    }
    /// DateTime.ToLocalTime interprets unspecified timestamps as UTC.
    pub fn to_local(&self, date: DateTime) -> DateTime {
        if date.kind() == DateTimeKind::Local {
            return date;
        }
        self.local_date(date.ticks()).unwrap_or_else(|| {
            let ticks = if date.ticks() < DateTime::MAX_TICKS / 2 {
                0
            } else {
                DateTime::MAX_TICKS
            };
            DateTime::new(ticks, DateTimeKind::Local).unwrap()
        })
    }
}

impl Frame<'_> {
    /// Project the cost before committing a new cache entry. A failed
    /// lookup must not consume space needed by the next execution.
    pub fn cached_culture_growth(&self, name: &str) -> usize {
        if self.session.cached_cultures.contains_key(name) {
            return 0;
        }
        let mut usage = crate::HeapUsage::default();
        usage.add_bytes(size_of::<(String, CultureInfo)>() + name.len());
        CultureInfo::new(name, true, false).account_current(&mut usage);
        usage.bytes()
    }

    /// GetCultureInfo returns a shared read-only instance until ClearCachedData.
    pub fn cached_culture(&mut self, name: &str) -> CultureInfo {
        self.session
            .cached_cultures
            .entry(name.to_owned())
            .or_insert_with(|| CultureInfo::new(name, true, false))
            .clone()
    }
    pub fn clear_culture_cache(&mut self) {
        self.session.cached_cultures.clear();
    }
}

// Keep the Gregorian rule arithmetic portable so every host can exercise
// Windows transitions, including the range before Windows' FILETIME epoch.
#[cfg(any(windows, test))]
mod windows {
    use super::DateTime;
    use super::ZoneOffset;

    const DAY: i64 = 864_000_000_000;

    #[derive(Debug)]
    pub(super) struct Zone {
        base: ZoneOffset,
        first: i32,
        years: Box<[Year]>,
    }

    #[derive(Debug)]
    struct Year {
        standard: ZoneOffset,
        season: Option<Season>,
    }

    #[derive(Debug)]
    struct Season {
        daylight: ZoneOffset,
        start: Transition,
        end: Transition,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Transition {
        month: u16,
        day: RuleDay,
        time: i64,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum RuleDay {
        Fixed(u16),
        Weekday { week: u16, weekday: u16 },
    }

    fn first_day(year: i32) -> i64 {
        let n = i64::from(year - 1);
        365 * n + n / 4 - n / 100 + n / 400
    }

    fn year_of(ticks: i64) -> i32 {
        let mut days = (ticks.clamp(0, DateTime::MAX_TICKS) / DAY) as i32;
        let cycles = days / 146_097;
        days %= 146_097;
        let centuries = (days / 36_524).min(3);
        days -= centuries * 36_524;
        let quads = days / 1461;
        days %= 1461;
        1 + 400 * cycles + 100 * centuries + 4 * quads + (days / 365).min(3)
    }

    impl Transition {
        // A January 1 transition within the first second marks an open
        // end of the daylight interval in Windows dynamic adjustment rules.
        fn year_marker(&self) -> bool {
            // TransitionTime.Day is 1 for floating weekday rules.
            self.month == 1
                && self.time < 10_000_000
                && matches!(self.day, RuleDay::Fixed(1) | RuleDay::Weekday { .. })
        }

        fn ticks(&self, year: i32) -> i64 {
            let mut months = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365];
            let jan = first_day(year);
            if first_day(year + 1) - jan == 366 {
                for d in &mut months[2..] {
                    *d += 1;
                }
            }
            let i = usize::from(self.month - 1);
            let start = jan + months[i];
            let count = months[i + 1] - months[i];
            let day = match self.day {
                RuleDay::Fixed(day) => i64::from(day).min(count) - 1,
                RuleDay::Weekday { week, weekday } => {
                    // 0001-01-01 was Monday. SYSTEMTIME numbers Sunday 0.
                    // Week five means last, even in a four-week month.
                    let n =
                        (i64::from(weekday) - start - 1).rem_euclid(7) + 7 * i64::from(week - 1);
                    if n >= count { n - 7 } else { n }
                }
            };
            (start + day) * DAY + self.time
        }
    }

    impl Zone {
        #[cfg(windows)]
        pub(super) fn local() -> Option<Self> {
            fn offset(bias: i32, adjustment: i32, dst: bool) -> Option<ZoneOffset> {
                let minutes = bias.checked_add(adjustment)?.checked_neg()?;
                ZoneOffset::new(minutes.try_into().ok()?, dst)
            }
            let zone = pwsh_icu::windows_zone::local()?;
            let mut years = Vec::with_capacity(zone.rules.len());
            for rule in zone.rules {
                // TimeZoneInfo applies Bias for standard time and
                // DaylightBias as the delta, ignoring StandardBias.
                let standard = offset(rule.Bias, 0, false)?;
                let season = if rule.StandardDate.wMonth == 0 || rule.DaylightDate.wMonth == 0 {
                    None
                } else {
                    let [start, end] = [rule.DaylightDate, rule.StandardDate].map(|date| {
                        let month = date.wMonth;
                        let day = date.wDay;
                        if !(1..=12).contains(&month)
                            || date.wHour >= 24
                            || date.wMinute >= 60
                            || date.wSecond >= 60
                            || date.wMilliseconds >= 1000
                        {
                            return None;
                        }
                        let day = if date.wYear != 0 && (1..=31).contains(&day) {
                            RuleDay::Fixed(day)
                        } else if date.wYear == 0 && (1..=5).contains(&day) && date.wDayOfWeek < 7 {
                            RuleDay::Weekday {
                                week: day,
                                weekday: date.wDayOfWeek,
                            }
                        } else {
                            return None;
                        };
                        let seconds = i64::from(date.wHour) * 3600
                            + i64::from(date.wMinute) * 60
                            + i64::from(date.wSecond);
                        Some(Transition {
                            month,
                            day,
                            time: (seconds * 1000 + i64::from(date.wMilliseconds)) * 10_000,
                        })
                    });
                    let (start, end) = (start?, end?);
                    // Windows may return matching transitions when the
                    // clock change has been disabled.
                    (start != end).then_some(Season {
                        daylight: offset(rule.Bias, rule.DaylightBias, true)?,
                        start,
                        end,
                    })
                };
                years.push(Year { standard, season });
            }
            Some(Self {
                base: offset(zone.bias, 0, false)?,
                first: i32::from(zone.first_year),
                years: years.into_boxed_slice(),
            })
        }

        fn rule(&self, year: i32) -> &Year {
            // Windows extends its earliest and latest effective rules over
            // years outside the dynamic range.
            let i = (year - self.first).clamp(0, self.years.len() as i32 - 1) as usize;
            &self.years[i]
        }

        pub(super) fn at_local(&self, ticks: i64) -> ZoneOffset {
            // For wall-clock input, use the wall year even if a historical
            // change in standard bias means this instant has no UTC inverse.
            let year = year_of(ticks);
            let rule = self.rule(year);
            let Some(season) = &rule.season else {
                return rule.standard;
            };
            // Exclude the gap and overlap from the daylight interval. For
            // a negative delta the ambiguous interval precedes the start.
            let delta = (season.daylight.ticks() - rule.standard.ticks()).max(0);
            let start = if season.start.year_marker() {
                first_day(year) * DAY
            } else {
                season.start.ticks(year) + delta
            };
            let end = if season.end.year_marker() {
                first_day(year + 1) * DAY
            } else {
                season.end.ticks(year) - delta
            };
            if in_season(ticks, start, end) {
                season.daylight
            } else {
                rule.standard
            }
        }

        pub(super) fn at_utc(&self, ticks: i64) -> ZoneOffset {
            let year = year_of(ticks.saturating_add(self.base.ticks()));
            let rule = self.rule(year);
            let Some(season) = &rule.season else {
                return rule.standard;
            };
            let mut start = season.start.ticks(year) - rule.standard.ticks();
            let mut end = season.end.ticks(year) - season.daylight.ticks();
            // When daylight time crosses into another dynamic rule, consult
            // that rule before converting the local Jan 1 boundary to UTC.
            // Otherwise the last daylight hour can be mistaken for standard
            // time (e.g. Moscow at 20:00 UTC on 2011-12-31).
            if season.start.year_marker() {
                start = first_day(year) * DAY - rule.standard.ticks();
                if year > 1 {
                    let previous = self.rule(year - 1);
                    if let Some(prev) = &previous.season
                        && (prev.end.year_marker()
                            || prev.start.ticks(year - 1) > prev.end.ticks(year - 1))
                    {
                        start = prev.start.ticks(year - 1) - previous.standard.ticks();
                    }
                }
            }
            if season.end.year_marker() {
                end = first_day(year + 1) * DAY - season.daylight.ticks();
                if year < 9999
                    && let Some(next) = &self.rule(year + 1).season
                    && (next.start.year_marker()
                        || (!next.end.year_marker()
                            && next.start.ticks(year + 1) > next.end.ticks(year + 1)))
                {
                    let wall = if next.end.year_marker() {
                        first_day(year + 2) * DAY
                    } else {
                        next.end.ticks(year + 1)
                    };
                    end = wall - next.daylight.ticks();
                }
            }
            if in_season(ticks, start, end) {
                season.daylight
            } else {
                rule.standard
            }
        }
    }

    fn in_season(ticks: i64, start: i64, end: i64) -> bool {
        if start <= end {
            (start..end).contains(&ticks)
        } else {
            ticks >= start || ticks < end
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const HOUR: i64 = 36_000_000_000;

        fn sunday(month: u16, week: u16, hour: i64) -> Transition {
            Transition {
                month,
                day: RuleDay::Weekday { week, weekday: 0 },
                time: hour * HOUR,
            }
        }

        #[test]
        fn windows_historical_offsets_and_last_sunday_boundaries() {
            let standard = ZoneOffset::new(60, false).unwrap();
            let old = ZoneOffset::new(30, false).unwrap();
            let daylight = ZoneOffset::new(120, true).unwrap();
            let zone = Zone {
                base: standard,
                first: 2024,
                years: Box::new([
                    Year {
                        standard: old,
                        season: None,
                    },
                    Year {
                        standard,
                        season: Some(Season {
                            daylight,
                            start: sunday(3, 5, 2),
                            end: sunday(10, 5, 3),
                        }),
                    },
                ]),
            };
            assert_eq!(zone.at_utc(-HOUR), old);
            assert_eq!(zone.at_local(first_day(2025) * DAY - 1), old);
            assert_eq!(zone.at_local(first_day(2025) * DAY), standard);
            assert_eq!(zone.at_utc(first_day(2025) * DAY - HOUR - 1), old);
            assert_eq!(zone.at_utc(first_day(2025) * DAY - HOUR), standard);
            // Last Sundays of March and October 2026, both at 01:00 UTC.
            let spring = (first_day(2026) + 87) * DAY + HOUR;
            let autumn = (first_day(2026) + 297) * DAY + HOUR;
            assert_eq!(zone.at_local(spring + HOUR), standard);
            assert_eq!(zone.at_local(spring + 2 * HOUR), daylight);
            assert_eq!(zone.at_local(autumn + HOUR - 1), daylight);
            assert_eq!(zone.at_local(autumn + HOUR), standard);
            assert_eq!(zone.at_utc(spring - 1), standard);
            assert_eq!(zone.at_utc(spring), daylight);
            assert_eq!(zone.at_utc(autumn - 1), daylight);
            assert_eq!(zone.at_utc(autumn), standard);
            assert_eq!(zone.at_utc(DateTime::MAX_TICKS), standard);
        }

        #[test]
        fn windows_daylight_markers_continue_across_years() {
            let standard = ZoneOffset::new(180, false).unwrap();
            let daylight = ZoneOffset::new(240, true).unwrap();
            let marker = || Transition {
                month: 1,
                day: RuleDay::Fixed(1),
                time: 0,
            };
            let zone = Zone {
                base: standard,
                first: 2011,
                years: Box::new([
                    Year {
                        standard,
                        season: Some(Season {
                            daylight,
                            start: sunday(3, 5, 2),
                            end: marker(),
                        }),
                    },
                    Year {
                        standard,
                        season: Some(Season {
                            daylight,
                            start: marker(),
                            end: sunday(10, 5, 3),
                        }),
                    },
                ]),
            };
            let jan = first_day(2012) * DAY;
            assert_eq!(zone.at_utc(jan - 4 * HOUR), daylight);
            assert_eq!(zone.at_utc(jan - 3 * HOUR), daylight);
            assert_eq!(zone.at_local(jan - 1), daylight);
            assert_eq!(zone.at_local(jan), daylight);
            assert_eq!(zone.at_local(jan + 340 * DAY), standard);
        }

        #[test]
        fn windows_southern_season_and_fixed_date_in_leap_year() {
            let standard = ZoneOffset::new(600, false).unwrap();
            let daylight = ZoneOffset::new(660, true).unwrap();
            let zone = Zone {
                base: standard,
                first: 2000,
                years: Box::new([Year {
                    standard,
                    season: Some(Season {
                        daylight,
                        start: sunday(10, 1, 2),
                        end: Transition {
                            month: 2,
                            day: RuleDay::Fixed(29),
                            time: 3 * HOUR,
                        },
                    }),
                }]),
            };
            assert_eq!(zone.at_utc(0), daylight);
            for (year, day) in [(2000, 59), (2100, 58), (2024, 59)] {
                let end = (first_day(year) + day) * DAY - 8 * HOUR;
                assert_eq!(zone.at_utc(end - 1), daylight);
                assert_eq!(zone.at_utc(end), standard);
            }
        }
    }
}
