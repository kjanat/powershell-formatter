//! Read literal script requirements from comment tokens. Never resolve a
//! module, expand a variable or evaluate a command to obtain a value.
use super::Cursor;
use super::K;
use super::Mode;
use super::Parser;
use crate::ModuleSpecification;
use crate::ScriptRequirements;
use crate::Token;

impl Parser<'_> {
    pub(super) fn requirements(&self) -> Option<Box<ScriptRequirements>> {
        let mut result = None;
        for token in self
            .input
            .tokens()
            .iter()
            .filter(|t| t.kind == K::LineComment)
        {
            let line = token.text(self.source);
            let Some((name, args)) = line.split_once(char::is_whitespace) else {
                continue;
            };
            if !name.eq_ignore_ascii_case("#requires") {
                continue;
            }
            let req = result.get_or_insert_with(Box::<ScriptRequirements>::default);
            let mut input = Cursor::new(args);
            let mut option = "";
            loop {
                input.set_mode(Mode::CommandArgs);
                let Some(t) = input.advance() else { break };
                if t.kind == K::Parameter {
                    option = super::option_name(
                        t.text(args).trim_end_matches(':'),
                        &[
                            "-version",
                            "-pssnapin",
                            "-psedition",
                            "-assembly",
                            "-modules",
                            "-shellid",
                            "-runasadministrator",
                        ],
                    )
                    .unwrap_or("");
                    if option == "-runasadministrator" {
                        req.elevation_required = true
                    }
                    continue;
                }
                if t.kind == K::Comma {
                    continue;
                }
                if t.kind == K::AtCurly && option == "-modules" {
                    let Some(spec) = module(&mut input, args) else {
                        break;
                    };
                    req.modules.push(spec);
                    continue;
                }
                let Some(value) = literal(t, args) else { break };
                match option {
                    "-version" => req.ps_version = Some(value),
                    "-psedition" => req.ps_editions.push(value),
                    "-assembly" => req.assemblies.push(value),
                    "-modules" => req.modules.push(module_named(value)),
                    "-pssnapin" => break,
                    "-shellid" => req.application_id = Some(value),
                    _ => break,
                }
            }
        }
        result
    }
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

fn module_named(name: String) -> ModuleSpecification {
    ModuleSpecification {
        name,
        guid: None,
        minimum_version: None,
        maximum_version: None,
        required_version: None,
    }
}

fn module(input: &mut Cursor<'_>, source: &str) -> Option<ModuleSpecification> {
    let mut spec = module_named(String::new());
    loop {
        input.set_mode(Mode::HashKey);
        let key = input.advance()?;
        if key.kind == K::RCurly {
            return (!spec.name.is_empty()).then_some(spec);
        }
        if key.kind == K::Semicolon {
            continue;
        }
        let key = literal(key, source)?;
        input.set_mode(Mode::ExprOperator);
        if input.advance()?.text(source) != "=" {
            return None;
        }
        input.set_mode(Mode::ExprOperand);
        let value = literal(input.advance()?, source)?;
        match key.to_ascii_lowercase().as_str() {
            "modulename" => spec.name = value,
            "moduleversion" => spec.minimum_version = Some(value),
            "maximumversion" => spec.maximum_version = Some(value),
            "requiredversion" => spec.required_version = Some(value),
            "guid" => spec.guid = Some(value),
            _ => return None,
        }
    }
}
