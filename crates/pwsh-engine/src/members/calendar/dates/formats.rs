use super::*;
use crate::members::calendar::culture;

impl Call<'_> {
    pub(in crate::members::calendar) fn format(
        &self,
        frame: &mut Frame<'_>,
        d: DateTime,
        format: &str,
        provider: &Value,
    ) -> Result<Value, Error> {
        scalars::invoke(
            frame,
            &Value::DateTime(d),
            crate::members::catalog::Operation::ToString,
            &[string(format), provider.clone()],
            self.span,
            self.exception,
            self.bound,
        )?
        .ok_or_else(|| self.missing())
    }
    pub(super) fn formats(&self, frame: &mut Frame<'_>, date: DateTime) -> Result<Output, Error> {
        let (format, provider) = match self.args {
            [] => (None, &Value::Null),
            [p @ (Value::Null | Value::Culture(_) | Value::CultureComponent(_))] => (None, p),
            [Value::Boolean(_) | Value::Object(_)] => return Err(self.missing()),
            [f] => (Some(f), &Value::Null),
            [f, p] => (Some(f), p),
            _ => return Err(self.missing()),
        };
        let (name, overrides) = match provider {
            Value::Null => pwsh_runtime::current_culture_info().format_settings(true),
            Value::Culture(c) => c.format_settings(true),
            Value::CultureComponent(c) if c.type_name == "DateTimeFormatInfo" => {
                (c.name.clone(), c.use_user_override)
            }
            Value::CultureComponent(c) if c.type_name == "NumberFormatInfo" => {
                pwsh_runtime::current_culture_info().format_settings(true)
            }
            _ => return Err(self.missing()),
        };
        let p = culture::profile(&name).ok_or_else(|| self.missing())?;
        let invalid = || {
            self.fail(
                "FormatException",
                "Input string was not in a correct format.",
            )
        };
        const ALL: &str = "dDfFgGmMoOrRstTuUyY";
        let requested = if let Some(v) = format {
            let unit = match v {
                Value::String(s) if s.encode_utf16().count() == 1 => s.encode_utf16().next(),
                Value::String(_) => None,
                Value::Utf16(s) if s.len() == 1 => Some(s[0]),
                _ => v.integer_as::<u16>(),
            }
            .ok_or_else(|| self.conversion(v, "Char", "format"))?;
            Some(
                char::from_u32(u32::from(unit))
                    .filter(|&ch| ALL.contains(ch))
                    .ok_or_else(invalid)?,
            )
        } else {
            None
        };
        let mut items = Vec::new();
        for f in ALL.chars().filter(|&f| requested.is_none_or(|ch| ch == f)) {
            match f {
                'd' | 'D' | 't' | 'T' | 'm' | 'M' | 'y' | 'Y' => {
                    for pattern in p.patterns(f, overrides) {
                        items.push(self.format(frame, date, pattern, provider)?)
                    }
                }
                'f' | 'F' | 'g' | 'G' | 'U' => {
                    let d = if f == 'U' {
                        frame.time_zone().to_utc(date)
                    } else {
                        date
                    };
                    let date_fmt = if matches!(f, 'g' | 'G') { 'd' } else { 'D' };
                    for day in p.patterns(date_fmt, overrides) {
                        for time in
                            p.patterns(if matches!(f, 'f' | 'g') { 't' } else { 'T' }, overrides)
                        {
                            items.push(self.format(frame, d, &format!("{day} {time}"), provider)?)
                        }
                    }
                }
                _ => items.push(self.format(frame, date, &f.to_string(), provider)?),
            }
        }
        let h = frame
            .typed_array("String", vec![items.len()], items)
            .map_err(|_| Error::Unsupported(self.span))?;
        Ok(Some(Value::Object(h)))
    }
}
