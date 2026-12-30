//! Built-in command binding and structured host records.
use super::*;
use crate::data::Argument as _;

#[derive(Debug)]
pub enum Event {
    Success(Retained),
    Error(Error),
    Warning(String),
    Verbose(String),
    Debug(String),
    Information(Retained),
    Progress(Progress),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Progress {
    pub activity: Option<String>,
    pub activity_id: i32,
    pub parent_id: i32,
    pub completed: bool,
    pub current_operation: Option<String>,
    pub seconds_remaining: i32,
    pub status: String,
    pub percent: i32,
}

fn switch(value: Option<Value>, span: Span) -> Result<bool, Error> {
    match value {
        None | Some(Value::Null | Value::AutomationNull) => Ok(false),
        Some(Value::Boolean(flag)) => Ok(flag),
        Some(Value::Int32(n)) => Ok(n != 0),
        _ => Err(Error::Unsupported(span)),
    }
}

fn progress_error(id: &str, message: impl Into<String>) -> Event {
    Event::Error(Error::WriteError {
        id: format!("{id},Microsoft.PowerShell.Commands.WriteProgressCommand"),
        message: message.into(),
    })
}

fn argument_text(
    frame: &Frame<'_>,
    value: &Value,
    span: Span,
    rendered: &mut usize,
) -> Result<String, Error> {
    if let Value::BigInteger(n) = value {
        let projected = frame
            .execution_limits()
            .heap_bytes
            .map(|_| frame.heap_bytes().saturating_add(*rendered));
        data::preflight_decimal(frame, n, span, projected)?;
    }
    let text = match value {
        Value::Metadata(m) if m.closed_owner.is_some() => {
            Some(crate::members::metadata_text(frame, m, span)?)
        }
        Value::TypeSignature(s) => crate::members::types::signature_text(frame, s, span)?,
        _ => data::scalar_string(value),
    }
    .ok_or(Error::Unsupported(span))?;
    crate::limits::text(frame, &text, span)?;
    // Converted fields live together until the whole event is handed off.
    // The decimal preflight is a lower bound. Charge the exact result here.
    if frame.execution_limits().heap_bytes.is_some()
        && (matches!(value, Value::BigInteger(_) | Value::TypeSignature(_))
            || matches!(value, Value::Metadata(m) if m.closed_owner.is_some()))
    {
        *rendered = rendered.saturating_add(
            limits::text_bytes(text.encode_utf16().count())
                .max(text.len().saturating_add(2 * size_of::<usize>())),
        );
        limits::heap(frame, *rendered, span)?;
    }
    Ok(text)
}

fn progress(
    frame: &Frame<'_>,
    params: &mut HashMap<String, Value>,
    span: Span,
) -> Result<Event, Error> {
    let unsupported = || Error::Unsupported(span);
    let mut rendered = 0;
    let mut string = |key: &str| {
        params
            .remove(key)
            .map(|v| argument_text(frame, &v, span, &mut rendered))
            .transpose()
    };
    let activity = string("ACTIVITY")?.filter(|s| !s.is_empty());
    let status = string("STATUS")?.unwrap_or_else(|| "Processing".into());
    let current_operation = params
        .remove("CURRENTOPERATION")
        .filter(|v| !matches!(v, Value::Null | Value::AutomationNull))
        .map(|v| argument_text(frame, &v, span, &mut rendered))
        .transpose()?;
    let completed = switch(params.remove("COMPLETED"), span)?;
    let mut number = |key: &str, default| match params.remove(key) {
        Some(v) => v.integer_as::<i32>().ok_or_else(unsupported),
        None => Ok(default),
    };
    let activity_id = number("ID", 0)?;
    let parent_id = number("PARENTID", -1)?;
    let percent = number("PERCENTCOMPLETE", -1)?;
    // SecondsRemaining is an unrestricted Int32, including negative values.
    let seconds_remaining = number("SECONDSREMAINING", -1)?;
    for (param, n, min, max) in [
        ("Id", activity_id, 0, i32::MAX),
        ("ParentId", parent_id, -1, i32::MAX),
        ("PercentComplete", percent, -1, 100),
    ] {
        let (relation, limit, bound, correction) = if n < min {
            ("less", "minimum", min, "greater")
        } else if n > max {
            ("greater", "maximum", max, "less")
        } else {
            continue;
        };
        return Ok(progress_error(
            "ParameterArgumentValidationError",
            format!(
                "Cannot validate argument on parameter '{param}'. The {n} argument is {relation} than the {limit} allowed range of {bound}. Supply an argument that is {correction} than or equal to {bound} and then try the command again."
            ),
        ));
    }
    if status.is_empty() {
        return Ok(progress_error(
            "ParameterArgumentValidationError",
            "Cannot validate argument on parameter 'Status'. The argument is null or empty. Provide an argument that is not null or empty, and then try the command again.",
        ));
    }
    if activity.is_none() && !completed {
        return Ok(progress_error(
            "MissingActivity",
            "Missing value for mandatory parameter. (Parameter 'Activity')",
        ));
    }
    if activity_id == parent_id {
        return Ok(progress_error(
            "Argument",
            "ParentActivityId cannot be the same as the ActivityId.",
        ));
    }
    Ok(Event::Progress(Progress {
        activity,
        activity_id,
        parent_id,
        completed,
        current_operation,
        seconds_remaining,
        status,
        percent,
    }))
}

use pwsh_runtime::enums::ActionPreference;
use pwsh_runtime::enums::NativeEnum;
const ACTION_TYPE: &str = ActionPreference::NAME;
const ACTION_NAMES: &[&str] = ActionPreference::NAMES;

// Valid bound actions exclude Suspend. It is legal as an enum value.
#[derive(Clone, Copy, PartialEq)]
enum Action {
    SilentlyContinue,
    Stop,
    Continue,
    Inquire,
    Ignore,
    Break,
}

impl From<Action> for ActionPreference {
    fn from(action: Action) -> Self {
        match action {
            Action::SilentlyContinue => Self::SilentlyContinue,
            Action::Stop => Self::Stop,
            Action::Continue => Self::Continue,
            Action::Inquire => Self::Inquire,
            Action::Ignore => Self::Ignore,
            Action::Break => Self::Break,
        }
    }
}

fn default_action(name: &str) -> Option<Action> {
    match name {
        "DEBUGPREFERENCE" | "VERBOSEPREFERENCE" | "INFORMATIONPREFERENCE" => {
            Some(Action::SilentlyContinue)
        }
        "ERRORACTIONPREFERENCE" | "WARNINGPREFERENCE" | "PROGRESSPREFERENCE" => {
            Some(Action::Continue)
        }
        _ => None,
    }
}

pub(super) fn default_preference(name: &str) -> Option<Value> {
    default_action(name).map(|a| Value::from(ActionPreference::from(a)))
}

enum InvalidAction {
    Conversion(String),
    Assignment(String),
}

fn action_code(value: &Value) -> Result<ActionPreference, (&'static str, String)> {
    if let Value::Enum(pwsh_runtime::EnumValue::ActionPreference(code)) = value {
        return Ok(*code);
    }
    let text = data::scalar_string(value).unwrap_or_default();
    let invalid_number = || {
        let subject = if matches!(value, Value::Null | Value::AutomationNull) {
            "null".into()
        } else {
            format!(r#"value "{text}""#)
        };
        format!(
            r#"Cannot convert {subject} to type "{ACTION_TYPE}" due to enumeration values that are not valid. Specify one of the following enumeration values and try again. The possible enumeration values are "{}"."#,
            ACTION_NAMES.join(",")
        )
    };
    let invalid = |reason: String| {
        let id = if matches!(value, Value::Boolean(_)) {
            "InvalidCastIConvertible"
        } else {
            "SubstringDisambiguationEnumParseThrewAnException"
        };
        (
            id,
            format!(r#"Cannot convert value "{text}" to type "{ACTION_TYPE}". Error: "{reason}""#),
        )
    };
    if matches!(value, Value::Null | Value::AutomationNull) {
        return Err(("nullToEnumInvalidCast", invalid_number()));
    }
    if matches!(value, Value::Boolean(_)) {
        return Err(invalid(format!(
            "Invalid cast from 'System.Boolean' to '{ACTION_TYPE}'."
        )));
    }
    let mut code = 0;
    for part in text.split(',').map(str::trim) {
        if let Ok(n) = part.parse::<i32>() {
            code |= n;
            continue;
        }
        let matches: Vec<_> = ActionPreference::MEMBERS
            .iter()
            .copied()
            .filter(|(name, _)| {
                name.get(..part.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(part))
            })
            .collect();
        match matches.as_slice() {
            [(_, n)] => code |= *n,
            [] => {
                return Err(invalid(format!(
                    "Unable to match the identifier name {part} to a valid enumerator name. Specify one of the following enumerator names and try again:\n{}",
                    ACTION_NAMES.join(", ")
                )));
            }
            _ => {
                let names = matches
                    .iter()
                    .map(|(n, _)| *n)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(invalid(format!(
                    "The identifier name {part} cannot be processed because it is either too similar or identical to the following enumerator names: {names}. Use a more specific identifier name."
                )));
            }
        }
    }
    ActionPreference::try_from(code).map_err(|_| {
        let id = if matches!(value, Value::String(_)) {
            "EnumParseUndefined"
        } else {
            "UndefinedIntegerToEnum"
        };
        (id, invalid_number())
    })
}

// Suspend is a named enum value. Only preference assignment and common
// parameter binding reject it.
pub(super) fn cast_action(value: &Value, span: Span) -> Result<Value, Error> {
    action_code(value)
        .map(Value::from)
        .map_err(|(id, message)| Error::Invocation { span, id, message })
}

fn parse_action(value: &Value) -> Result<Action, InvalidAction> {
    let code = action_code(value).map_err(|(id, message)| match id {
        "nullToEnumInvalidCast" => InvalidAction::Assignment(message),
        _ => InvalidAction::Conversion(message),
    })?;
    Ok(match code {
        ActionPreference::SilentlyContinue => Action::SilentlyContinue,
        ActionPreference::Stop => Action::Stop,
        ActionPreference::Continue => Action::Continue,
        ActionPreference::Inquire => Action::Inquire,
        ActionPreference::Ignore => Action::Ignore,
        ActionPreference::Suspend => return Err(InvalidAction::Assignment(concat!(
            "The Suspend ActionPreference value is reserved for future use and is not supported at this time. ",
            r#"For more information about preference variables, see the Help topic, "about_Preference_Variables.""#,
        ).into())),
        ActionPreference::Break => Action::Break,
    })
}

// Only the built-in variables in the root scope are type-constrained.
// A function can shadow one with an ordinary string variable.
pub(super) fn bind_preference(key: &str, value: Value, span: Span) -> Result<Value, Error> {
    if default_action(key).is_none() {
        return Ok(value);
    }
    match parse_action(&value) {
        Ok(a) => Ok(Value::from(ActionPreference::from(a))),
        Err(InvalidAction::Conversion(message) | InvalidAction::Assignment(message)) => {
            Err(Error::Invocation {
                span,
                id: "RuntimeException",
                message,
            })
        }
    }
}

fn action(scopes: &[Scope<'_>], frame: &Frame<'_>, name: &str) -> Action {
    lookup(scopes, frame, name)
        .and_then(|v| parse_action(v).ok())
        .unwrap_or_else(|| default_action(name).unwrap())
}

fn no_prompt(message: &str) -> String {
    format!(
        "A command that prompts the user failed because the host program or the command type does not support user interaction. The host was attempting to request confirmation with the following message: {message}"
    )
}

// Binding happens before the command's common parameters take effect.
fn command_error(
    scopes: &mut [Scope<'_>],
    frame: &Frame<'_>,
    error: Error,
) -> Result<Option<Event>, Error> {
    scopes.last_mut().unwrap().assignment = None;
    match action(scopes, frame, "ERRORACTIONPREFERENCE") {
        Action::Continue => Ok(Some(Event::Error(error))),
        Action::Stop | Action::Break => Err(error),
        Action::SilentlyContinue | Action::Ignore => Ok(None),
        Action::Inquire => Err(Error::WriteError {
            id: "HostFunctionNotImplemented".into(),
            message: no_prompt(match &error {
                Error::WriteError { message, .. } => message,
                _ => "",
            }),
        }),
    }
}

fn action_parameter(key: &str) -> Option<&'static str> {
    match key {
        "EA" | "ERRORACTION" => Some("ErrorAction"),
        "WA" | "WARNINGACTION" => Some("WarningAction"),
        "INFA" | "INFORMATIONACTION" => Some("InformationAction"),
        "PROGA" | "PROGRESSACTION" => Some("ProgressAction"),
        _ => None,
    }
}

// Apply the caller's preference to errors raised outside command binding.
pub(super) fn runtime_error(
    scopes: &[Scope<'_>],
    frame: &Frame<'_>,
    error: Error,
) -> Result<Option<Event>, Error> {
    let Some((id, message)) = error.stream_record() else {
        return Err(error);
    };
    match action(scopes, frame, "ERRORACTIONPREFERENCE") {
        Action::Continue => Ok(Some(Event::Error(error))),
        Action::Inquire => Err(Error::WriteError {
            id: "HostFunctionNotImplemented".into(),
            message: no_prompt(&message),
        }),
        Action::Stop | Action::Break => Err(Error::WriteError {
            id: id.into(),
            message,
        }),
        Action::SilentlyContinue | Action::Ignore => Ok(None),
    }
}

pub(super) fn builtin(
    ast: &Program,
    scopes: &mut [Scope<'_>],
    frame: &mut Frame<'_>,
    id: NodeId,
    cmd: &str,
    args: &[NodeId],
) -> Result<Option<Event>, Error> {
    let unsupported = || Error::Unsupported(ast.span(id));
    let positional: &[&str] = match cmd {
        "WRITE-INFORMATION" => &["MESSAGEDATA"],
        "WRITE-PROGRESS" => &["ACTIVITY", "STATUS", "ID"],
        "WRITE-ERROR" | "WRITE-WARNING" | "WRITE-VERBOSE" | "WRITE-DEBUG" => &["MESSAGE"],
        _ => return Err(unsupported()),
    };
    let stream = match cmd {
        "WRITE-ERROR" => "Error",
        "WRITE-WARNING" => "Warning",
        "WRITE-INFORMATION" => "Information",
        "WRITE-PROGRESS" => "Progress",
        "WRITE-VERBOSE" => "Verbose",
        "WRITE-DEBUG" => "Debug",
        _ => return Err(unsupported()),
    };
    let pref = if stream == "Error" {
        "ERRORACTIONPREFERENCE"
    } else {
        &identifier(&format!("{stream}Preference"))
    };
    let param = if matches!(stream, "Verbose" | "Debug") {
        identifier(stream)
    } else {
        identifier(&format!("{stream}Action"))
    };
    let mut explicit_action = None;
    let mut params = HashMap::new();
    let mut unnamed = vec![];
    let mut iter = args.iter();
    while let Some(&arg) = iter.next() {
        if let Node::CommandParameter {
            parameter_name,
            argument,
            ..
        } = &ast[arg]
        {
            let key = identifier(parameter_name);
            let switch = matches!(key.as_str(), "VERBOSE" | "DEBUG" | "COMPLETED");
            let value = match argument {
                Some(n) => read(ast, scopes, frame, *n)?,
                None if switch => Value::Boolean(true),
                None => read(ast, scopes, frame, *iter.next().ok_or_else(unsupported)?)?,
            };
            if let Some(parameter) = action_parameter(&key) {
                match parse_action(&value) {
                    Ok(action) if parameter.eq_ignore_ascii_case(&param) => {
                        explicit_action = Some(action)
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let (kind, message) = match error {
                            InvalidAction::Conversion(message) => (
                                "CannotConvertArgumentNoMessage",
                                format!("Cannot bind parameter '{parameter}'. {message}"),
                            ),
                            InvalidAction::Assignment(message) => (
                                "ParameterBindingFailed",
                                format!(
                                    r#"Cannot bind parameter '{parameter}' to the target. Exception setting "{parameter}": "{message}""#
                                ),
                            ),
                        };
                        return command_error(
                            scopes,
                            frame,
                            Error::WriteError {
                                id: format!(
                                    "{kind},Microsoft.PowerShell.Commands.Write{stream}Command"
                                ),
                                message,
                            },
                        );
                    }
                }
                continue;
            }
            if frame.execution_limits().heap_bytes.is_some() {
                frame.account_operand(&value);
                limits::heap(frame, 0, ast.span(arg))?;
            }
            if params.insert(key, value).is_some() {
                return Err(unsupported());
            }
        } else {
            let value = read(ast, scopes, frame, arg)?;
            if frame.execution_limits().heap_bytes.is_some() {
                frame.account_operand(&value);
                limits::heap(frame, 0, ast.span(arg))?;
            }
            unnamed.push(value)
        }
    }
    for value in unnamed {
        let key = positional
            .iter()
            .find(|k| !params.contains_key(**k))
            .ok_or_else(unsupported)?;
        params.insert((*key).to_owned(), value);
    }
    let mut stream_action = action(scopes, frame, pref);
    if matches!(param.as_str(), "VERBOSE" | "DEBUG")
        && let Some(explicit) = params.remove(&param)
    {
        stream_action = if switch(Some(explicit), ast.span(id))? {
            Action::Continue
        } else {
            Action::SilentlyContinue
        };
    } else if let Some(explicit) = explicit_action {
        stream_action = explicit;
    }
    let mut take = |key: &str| params.remove(key);
    let mut rendered = 0;
    let mut text = |v: &Value| argument_text(frame, v, ast.span(id), &mut rendered);
    let quiet = stream_action == Action::Ignore
        || (stream_action == Action::SilentlyContinue && cmd != "WRITE-INFORMATION");
    let event = match cmd {
        "WRITE-INFORMATION" => {
            let value = take("MESSAGEDATA").ok_or_else(unsupported)?;
            Event::Information(frame.retain(value).map_err(|_| unsupported())?)
        }
        "WRITE-PROGRESS" => {
            let event = progress(frame, &mut params, ast.span(id))?;
            if let Event::Error(error) = event {
                return command_error(scopes, frame, error);
            }
            event
        }
        _ => {
            let message = text(&take("MESSAGE").ok_or_else(unsupported)?)?;
            match cmd {
                "WRITE-WARNING" => Event::Warning(message),
                "WRITE-ERROR" => {
                    let mut id = take("ERRORID")
                        .as_ref()
                        .map(text)
                        .transpose()?
                        .filter(|id| !id.is_empty())
                        .unwrap_or_else(|| {
                            "Microsoft.PowerShell.Commands.WriteErrorException".into()
                        });
                    if let Some(function) = ancestors(scopes).find_map(|s| s.function) {
                        id.push(',');
                        id.push_str(function);
                    }
                    Event::Error(Error::WriteError { id, message })
                }
                "WRITE-VERBOSE" | "WRITE-DEBUG" => {
                    let verbose = cmd == "WRITE-VERBOSE";
                    if verbose {
                        Event::Verbose(message)
                    } else {
                        Event::Debug(message)
                    }
                }
                _ => return Err(unsupported()),
            }
        }
    };
    if !params.is_empty() {
        return Err(unsupported());
    }
    if stream_action == Action::Break {
        return command_error(
            scopes,
            frame,
            Error::WriteError {
                id: format!("NotImplemented,Microsoft.PowerShell.Commands.Write{stream}Command"),
                message: "The method or operation is not implemented.".into(),
            },
        );
    }
    if stream_action == Action::Inquire && stream != "Debug" {
        let detail = match &event {
            Event::Error(Error::WriteError { message, .. }) => message.as_str(),
            _ => "Continue with this operation?",
        };
        let error = Error::WriteError {
            id: format!(
                "HostFunctionNotImplemented,Microsoft.PowerShell.Commands.Write{stream}Command"
            ),
            message: no_prompt(detail),
        };
        let next = command_error(scopes, frame, error);
        if matches!(event, Event::Error(_)) {
            return next;
        }
        scopes.last_mut().unwrap().deferred_event = next.transpose();
    }
    if stream_action == Action::Stop {
        // Non-error streams emit their record before terminating. Keep
        // cancellation possible between the record and the deferred error.
        let detail = match &event {
            Event::Warning(s) | Event::Verbose(s) | Event::Debug(s) => s.clone(),
            Event::Information(value) => match value.value() {
                Value::Null | Value::AutomationNull => {
                    "System.Management.Automation.InformationRecord".into()
                }
                value => {
                    match members::invoke(frame, value.clone(), "ToString", &[], ast.span(id))? {
                        Some(Value::String(s)) => s.to_string(),
                        _ => return Err(unsupported()),
                    }
                }
            },
            Event::Progress(p) => p.activity.clone().unwrap_or_default(),
            _ => {
                if let Event::Error(error) = event {
                    return Err(error);
                } else {
                    return Err(unsupported());
                }
            }
        };
        scopes.last_mut().unwrap().deferred_event = Some(Err(Error::WriteError {
            id: format!("ActionPreferenceStop,Microsoft.PowerShell.Commands.Write{stream}Command"),
            message: format!(
                r#"The running command stopped because the preference variable "{stream}Preference" or common parameter is set to Stop: {detail}"#
            ),
        }));
    }
    Ok((!quiet).then_some(event))
}
