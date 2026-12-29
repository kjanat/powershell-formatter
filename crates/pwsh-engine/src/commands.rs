//! Built-in command binding and structured host records.
use super::*;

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

fn progress(params: &mut HashMap<String, Value>, span: Span) -> Result<Event, Error> {
    let unsupported = || Error::Unsupported(span);
    let mut string = |key: &str| {
        params
            .remove(key)
            .map(|v| data::scalar_string(&v).ok_or_else(unsupported))
            .transpose()
    };
    let activity = string("ACTIVITY")?.filter(|s| !s.is_empty());
    let status = string("STATUS")?.unwrap_or_else(|| "Processing".into());
    let current_operation = params
        .remove("CURRENTOPERATION")
        .filter(|v| !matches!(v, Value::Null | Value::AutomationNull))
        .map(|v| data::scalar_string(&v).ok_or_else(unsupported))
        .transpose()?;
    let completed = switch(params.remove("COMPLETED"), span)?;
    let mut number = |key: &str, default| match params.remove(key) {
        Some(v) => data::integer(&v)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(unsupported),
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

pub(super) fn builtin(
    ast: &Ast,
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
            if params.insert(key, value).is_some() {
                return Err(unsupported());
            }
        } else {
            unnamed.push(read(ast, scopes, frame, arg)?)
        }
    }
    for value in unnamed {
        let key = positional
            .iter()
            .find(|k| !params.contains_key(**k))
            .ok_or_else(unsupported)?;
        params.insert((*key).to_owned(), value);
    }
    let mut take = |key: &str| params.remove(key);
    let text = |v: &Value| data::scalar_string(v).ok_or_else(unsupported);
    let action = match cmd {
        "WRITE-ERROR" => take("ERRORACTION"),
        "WRITE-WARNING" => take("WARNINGACTION"),
        "WRITE-INFORMATION" => take("INFORMATIONACTION"),
        "WRITE-PROGRESS" => take("PROGRESSACTION"),
        _ => None,
    };
    let action = action
        .as_ref()
        .map(text)
        .transpose()?
        .map(|s| identifier(&s));
    let mut quiet = match action.as_deref() {
        Some("IGNORE") => true,
        Some("SILENTLYCONTINUE") => cmd != "WRITE-INFORMATION",
        None | Some("CONTINUE" | "STOP") => false,
        _ => return Err(unsupported()),
    };
    let event = match cmd {
        "WRITE-INFORMATION" => {
            let value = take("MESSAGEDATA").ok_or_else(unsupported)?;
            Event::Information(frame.retain(value).map_err(|_| unsupported())?)
        }
        "WRITE-PROGRESS" => {
            let event = progress(&mut params, ast.span(id))?;
            if matches!(event, Event::Error(_)) {
                scopes.last_mut().unwrap().assignment = None;
                quiet = false;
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
                    quiet = !switch(
                        take(if verbose { "VERBOSE" } else { "DEBUG" }),
                        ast.span(id),
                    )?;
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
    if action.as_deref() == Some("STOP") {
        // Warning, information and progress records arrive before the throw.
        // Defer termination so a sink can still cancel on that last record.
        let (stream, detail) = match event {
            Event::Warning(ref message) => ("Warning", message.clone()),
            Event::Information(ref value) => ("Information", text(value.value())?),
            Event::Progress(ref p) => ("Progress", p.activity.clone().unwrap_or_default()),
            Event::Error(_) if cmd == "WRITE-PROGRESS" => return Ok(Some(event)),
            Event::Error(error) => return Err(error),
            _ => return Err(unsupported()),
        };
        scopes.last_mut().unwrap().deferred_error = Some(Error::WriteError {
            id: format!("ActionPreferenceStop,Microsoft.PowerShell.Commands.Write{stream}Command"),
            message: format!(
                r#"The running command stopped because the preference variable "{stream}Preference" or common parameter is set to Stop: {detail}"#
            ),
        });
    }
    Ok((!quiet).then_some(event))
}
