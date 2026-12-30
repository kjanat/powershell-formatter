//! Date and culture storage. A session can override the system time zone.
use crate::DateTime;
use crate::DateTimeKind;
use crate::Frame;
use crate::Session;
use std::cell::OnceCell;
use std::cell::RefCell;
use std::hash::Hash;
use std::ops::Deref;
use std::rc::Rc;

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
    #[cfg(target_os = "linux")]
    system: Option<std::sync::Arc<tz::TimeZone>>,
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
            #[cfg(target_os = "linux")]
            system: None,
        })
    }

    /// Load Linux zoneinfo, including the POSIX rule for future transitions.
    /// Capture it once so later changes cannot affect an existing session.
    pub fn local() -> &'static Self {
        static LOCAL: std::sync::LazyLock<TimeZone> = std::sync::LazyLock::new(|| {
            #[cfg(target_os = "linux")]
            if let Some(zone) = TimeZone::linux_local() {
                return zone;
            }
            TimeZone::default()
        });
        &LOCAL
    }

    #[cfg(target_os = "linux")]
    fn linux_local() -> Option<Self> {
        let zone = match std::env::var("TZ") {
            Err(_) => tz::TimeZone::local().ok()?,
            Ok(name) if name.is_empty() => return None,
            Ok(name) => {
                let name = name.strip_prefix(':').unwrap_or(&name);
                let root =
                    std::env::var_os("TZDIR").unwrap_or_else(|| "/usr/share/zoneinfo".into());
                // TimeZoneInfo resolves TZ as a zoneinfo file, never as a
                // POSIX offset expression. A missing or invalid file means UTC.
                let bytes = std::fs::read(std::path::Path::new(&root).join(name)).ok()?;
                tz::TimeZone::from_tz_data(&bytes).ok()?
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
        #[cfg(target_os = "linux")]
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
        let limit = 840 * 600_000_000i64;
        let mut current = self.at_utc(ticks - limit);
        #[cfg(target_os = "linux")]
        if self.system.is_some() {
            let after = self.at_utc(ticks + limit);
            // Test each candidate against the UTC rules. Gaps and overlaps
            // both choose standard time unless the occurrence is explicit.
            return match (
                self.at_utc(ticks - current.ticks()) == current,
                self.at_utc(ticks - after.ticks()) == after,
            ) {
                (true, false) => current,
                (false, true) => after,
                _ if current.daylight => after,
                _ => current,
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

impl CultureInfo {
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
            .map_or_else(|| self.0.name.clone(), |c| c.name.clone())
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
