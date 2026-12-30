//! Read literal script requirements from comment tokens. Never resolve a
//! module, expand a variable or evaluate a command to obtain a value.
use super::Cursor;
use super::K;
use super::Mode;
use super::Parser;
use crate::ModuleSpecification;
use crate::ScriptRequirements;
use crate::Span;
use crate::Token;

impl Parser<'_> {
    pub(super) fn requirements(&mut self) -> Option<Box<ScriptRequirements>> {
        let mut result = None;
        for i in 0..self.input.tokens().len() {
            let token = self.input.tokens()[i];
            if token.kind != K::LineComment {
                continue;
            }
            let line = token.text(self.source);
            let name = line
                .split_once(char::is_whitespace)
                .map_or(line, |(name, _)| name);
            if !name.eq_ignore_ascii_case("#requires") {
                continue;
            }
            let req = result.get_or_insert_with(Box::<ScriptRequirements>::default);
            // Keep the original byte offsets while limiting argument scanning to this comment.
            let args = Span::new(token.span.start + name.len(), token.span.end);
            self.requirement_line(self.input.nested(args).expect("comment arguments"), req);
        }
        result
    }

    fn requirement_line(&mut self, mut input: Cursor<'_>, req: &mut ScriptRequirements) {
        // -Version on a snap-in line describes that snap-in, even when
        // it precedes -PSSnapin. Only script versions enter the AST.
        let mut snapin_line = false;
        let mut snapin_bound = false;
        let mut line_version = None;
        loop {
            input.set_mode(Mode::CommandArgs);
            let Some(param) = input.advance() else { break };
            if param.kind == K::Semicolon {
                break;
            }
            if param.kind != K::Parameter {
                self.error("ScriptRequiresInvalidFormat", param.span);
                continue;
            }
            let raw = param.text(self.source);
            let option = super::option_name(
                raw.trim_end_matches(':'),
                &[
                    "-version",
                    "-pssnapin",
                    "-psedition",
                    "-assembly",
                    "-modules",
                    "-shellid",
                    "-runasadministrator",
                ],
            );
            snapin_line |= option == Some("-pssnapin");
            // An argumentless elevation switch leaves a following parameter
            // or terminator for the loop (docs/powershell-quirks.md).
            if option == Some("-runasadministrator")
                && !raw.ends_with(':')
                && input
                    .peek()
                    .is_some_and(|t| matches!(t.kind, K::Parameter | K::Semicolon))
            {
                req.elevation_required = true;
                continue;
            }
            let argument = input.advance().filter(|t| t.kind != K::Semicolon);
            let mut parameter = param.span;
            if raw.ends_with(':') {
                if let Some(t) = argument {
                    parameter.end = t.span.end;
                } else {
                    self.error(
                        "ParameterRequiresArgument",
                        Span::new(parameter.end, parameter.end),
                    );
                }
            }
            if option == Some("-runasadministrator") {
                req.elevation_required = true;
                if argument.is_some() {
                    self.error("ParameterCannotHaveArgument", parameter);
                }
                continue;
            }
            let Some(mut item) = argument else {
                self.error("ParameterRequiresArgument", parameter);
                break;
            };
            let mut values = Vec::new();
            let start = item.span.start;
            let modules_before = req.modules.len();
            let mut constant = true;
            let mut invalid_module = false;
            loop {
                if item.kind == K::AtCurly && option == Some("-modules") {
                    match module(&mut input, self.source) {
                        Ok(spec) if !invalid_module => req.modules.push(spec),
                        Ok(_) => {}
                        Err(id) => {
                            while let Some(t) = input.advance() {
                                if t.kind == K::RCurly {
                                    break;
                                }
                            }
                            if id == "RequiresArgumentMustBeConstant" {
                                constant = false;
                            } else {
                                invalid_module = true;
                            }
                        }
                    }
                } else if let Some(value) = literal(item, self.source) {
                    if option == Some("-modules") {
                        // Names and specification tables can alternate in one list.
                        if item.kind == K::Number {
                            // Bare values must convert to ModuleSpecification.
                            // BigInteger only converts inside a specification.
                            match module_number(&value, false) {
                                Some(name) if !invalid_module => {
                                    req.modules.push(module_named(name))
                                }
                                Some(_) => {}
                                None => invalid_module = true,
                            }
                        } else if !invalid_module {
                            req.modules.push(module_named(value));
                        }
                    } else {
                        values.push(value);
                    }
                } else {
                    constant = false;
                }
                input.set_mode(Mode::CommandArgs);
                if !input.peek().is_some_and(|t| t.kind == K::Comma) {
                    break;
                }
                input.advance();
                input.set_mode(Mode::CommandArgs);
                let Some(next) = input.advance() else {
                    self.missing("MissingExpression", input.position());
                    self.errors.last_mut().unwrap().incomplete_input = true;
                    constant = false;
                    break;
                };
                item = next;
            }
            let span = Span::new(start, input.position());
            if !constant {
                req.modules.truncate(modules_before);
                self.error("RequiresArgumentMustBeConstant", span);
                continue;
            }
            if invalid_module {
                self.error("RequiresModuleInvalid", span);
            }
            if values.is_empty() {
                continue;
            }
            match option {
                Some("-version") => {
                    let Some(version) = version(&values) else {
                        self.error("RequiresVersionInvalid", span);
                        continue;
                    };
                    if line_version.as_ref().is_some_and(|(_, v)| v != &version) {
                        self.error("ParameterAlreadyBound", parameter);
                    } else {
                        line_version = Some((parameter, version));
                    }
                }
                Some("-psedition") if !req.ps_editions.is_empty() => {
                    self.error("ParameterAlreadyBound", parameter)
                }
                Some("-psedition") => {
                    if values.iter().any(|v| {
                        !v.eq_ignore_ascii_case("Core") && !v.eq_ignore_ascii_case("Desktop")
                    }) {
                        self.error("RequiresPSEditionInvalid", span);
                    }
                    req.ps_editions = values;
                }
                Some("-assembly") => req.assemblies.extend(values),
                Some("-pssnapin") => {
                    if values.len() != 1 || item.kind == K::Number {
                        self.error("RequiresInvalidStringArgument", span);
                    } else if snapin_bound {
                        self.error("ParameterAlreadyBound", parameter);
                    } else {
                        snapin_bound = true;
                    }
                }
                Some("-shellid") if req.application_id.is_some() => {
                    self.error("ParameterAlreadyBound", parameter)
                }
                Some("-shellid") => req.application_id = values.pop(),
                _ => self.error("ScriptRequiresInvalidFormat", parameter),
            }
        }
        if !snapin_line && let Some((parameter, version)) = line_version {
            if req.ps_version.as_ref().is_some_and(|v| v != &version) {
                self.error("ParameterAlreadyBound", parameter);
            } else {
                req.ps_version = Some(version);
            }
        }
    }
}

// System.Version uses nonnegative Int32 components. PowerShell supplies a
// missing minor version and compares repeated declarations after normalization.
fn version(values: &[String]) -> Option<String> {
    let [value] = values else { return None };
    let mut parts = Vec::new();
    for piece in value.split('.') {
        let number = piece.trim().parse::<i32>().ok()?;
        if number < 0 || parts.len() == 4 {
            return None;
        }
        parts.push(number.to_string());
    }
    if parts.len() == 1 {
        parts.push("0".into());
    }
    Some(parts.join("."))
}

fn literal(t: Token, source: &str) -> Option<String> {
    let raw = t.text(source);
    match t.kind {
        K::StringLiteral | K::StringExpandable
            if !t.flags.contains(crate::TokenFlags::UNTERMINATED) =>
        {
            let single = t.kind == K::StringLiteral;
            if !single && raw.contains(['$', '`']) {
                return None;
            }
            let mut chars = raw.chars();
            chars.next()?;
            chars.next_back()?;
            Some(super::expression::decode_quotes(chars.as_str(), single))
        }
        K::Number | K::Generic | K::Identifier if !raw.contains(['$', '`']) => Some(raw.into()),
        _ => None,
    }
}

// PowerShell converts the typed constant to a string. Only Double
// uses general format with 15 significant digits. Decimal retains scale.
fn module_number(raw: &str, in_table: bool) -> Option<String> {
    let n = super::number::parse(raw)?;
    match n.type_name.as_str() {
        "System.Numerics.BigInteger" if !in_table => None,
        "System.Double" => {
            let value = n.value.parse::<f64>().ok()?;
            if !value.is_finite() {
                return Some(n.value);
            }
            let text = format!("{value:.14E}");
            let (mantissa, exponent) = text.split_once('E')?;
            let exponent: i32 = exponent.parse().ok()?;
            if !(-4..15).contains(&exponent) {
                let digits = mantissa.trim_end_matches('0').trim_end_matches('.');
                return Some(format!("{digits}E{exponent:+03}"));
            }
            let places = (14 - exponent) as usize;
            let fixed = format!("{value:.places$}");
            Some(if places == 0 {
                fixed
            } else {
                fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
            })
        }
        _ => Some(n.value),
    }
}

fn module_named(name: String) -> ModuleSpecification {
    ModuleSpecification {
        name,
        guid: None,
        minimum_version: None,
        maximum_version: None,
        required_version: None,
    }
}

fn module(input: &mut Cursor<'_>, source: &str) -> Result<ModuleSpecification, &'static str> {
    const INVALID: &str = "RequiresModuleInvalid";
    const DYNAMIC: &str = "RequiresArgumentMustBeConstant";
    let mut spec = module_named(String::new());
    loop {
        input.set_mode(Mode::HashKey);
        let key = input.peek().ok_or(INVALID)?;
        if key.kind == K::RCurly {
            let range = spec.minimum_version.is_some() || spec.maximum_version.is_some();
            if spec.name.is_empty() || range == spec.required_version.is_some() {
                return Err(INVALID);
            }
            input.advance();
            return Ok(spec);
        }
        input.advance();
        if key.kind == K::Semicolon {
            continue;
        }
        let key = literal(key, source).ok_or(DYNAMIC)?;
        input.set_mode(Mode::ExprOperator);
        if input.advance().ok_or(INVALID)?.text(source) != "=" {
            return Err(INVALID);
        }
        input.set_mode(Mode::ExprOperand);
        let token = input.advance().ok_or(INVALID)?;
        if !matches!(
            token.kind,
            K::StringLiteral | K::StringExpandable | K::Number
        ) {
            return Err(DYNAMIC);
        }
        let value = if token.kind == K::Number {
            module_number(token.text(source), true).ok_or(INVALID)?
        } else {
            literal(token, source).ok_or(DYNAMIC)?
        };
        match key.to_ascii_lowercase().as_str() {
            "modulename" => spec.name = value,
            "moduleversion" | "requiredversion" => {
                if !value.contains('.') {
                    return Err(INVALID);
                }
                let normalized = version(&[value]).ok_or(INVALID)?;
                if key.eq_ignore_ascii_case("moduleversion") {
                    spec.minimum_version = Some(normalized);
                } else {
                    spec.required_version = Some(normalized);
                }
            }
            "maximumversion" => {
                // GetMaximumVersion replaces a trailing '*' with nine
                // nines before parsing. Additional padded components are
                // always valid and the AST keeps the unexpanded spelling.
                if let Some(prefix) = value.strip_suffix('*') {
                    version(&[format!("{prefix}999999999")]).ok_or(INVALID)?;
                } else if !value.contains('.') || version(std::slice::from_ref(&value)).is_none() {
                    return Err(INVALID);
                }
                spec.maximum_version = Some(value);
            }
            "guid" => spec.guid = Some(module_guid(&value).ok_or(INVALID)?),
            _ => return Err(INVALID),
        }
    }
}

fn module_guid(value: &str) -> Option<String> {
    let value = value.trim();
    let hex = if value.starts_with('{') && value.contains(',') {
        hexadecimal_guid(value)?
    } else if value.len() == 32 {
        value.to_ascii_lowercase()
    } else {
        let dashed = value
            .strip_prefix('{')
            .and_then(|v| v.strip_suffix('}'))
            .or_else(|| value.strip_prefix('(').and_then(|v| v.strip_suffix(')')))
            .unwrap_or(value);
        if !dashed.split('-').map(str::len).eq([8, 4, 4, 4, 12]) {
            return None;
        }
        dashed.replace('-', "").to_ascii_lowercase()
    };
    if hex.len() != 32 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

// System.Guid's X format uses three integer fields and a nested list of
// eight bytes. Leading zeros, whitespace and the case of 0x are immaterial.
fn hexadecimal_guid(value: &str) -> Option<String> {
    use std::fmt::Write;

    fn field(text: &str) -> Option<u32> {
        let digits = text
            .strip_prefix("0x")
            .or_else(|| text.strip_prefix("0X"))?;
        u32::from_str_radix(digits, 16).ok()
    }

    let compact: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    let mut fields = compact.strip_prefix('{')?.strip_suffix('}')?.splitn(4, ',');
    let first = field(fields.next()?)?;
    // The CLR reads these two fields as UInt32 before narrowing to UInt16.
    let second = field(fields.next()?)? as u16;
    let third = field(fields.next()?)? as u16;
    let bytes = fields.next()?.strip_prefix('{')?.strip_suffix('}')?;
    let mut bytes = bytes.split(',');
    let mut hex = format!("{first:08x}{second:04x}{third:04x}");
    for _ in 0..8 {
        let byte = u8::try_from(field(bytes.next()?)?).ok()?;
        write!(hex, "{byte:02x}").unwrap();
    }
    bytes.next().is_none().then_some(hex)
}
