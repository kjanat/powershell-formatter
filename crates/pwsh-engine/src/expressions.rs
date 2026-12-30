use super::*;

pub(super) fn enumerable(
    frame: &mut Frame<'_>,
    value: Value,
    span: Span,
) -> Result<Vec<Value>, Error> {
    if value == Value::AutomationNull {
        return Ok(Vec::new());
    }
    if let Value::Object(h) = value {
        match frame.inspect(h) {
            Ok(Object::Array(a)) => return Ok(a.to_vec()),
            Ok(Object::StringCollection(items)) => {
                return Ok(items.iter().cloned().map(Value::from).collect());
            }
            Ok(Object::List(_) | Object::View(_)) => {
                let cursor = members::cursors::start(frame, &value, span)?;
                return drain(frame, cursor, span);
            }
            _ => {}
        }
    }
    Ok(vec![value])
}

fn drain(
    frame: &mut Frame<'_>,
    cursor: pwsh_runtime::Handle,
    span: Span,
) -> Result<Vec<Value>, Error> {
    let mut items = Vec::new();
    while let Some(item) = members::cursors::next(frame, cursor, span)? {
        items.push(item);
    }
    Ok(items)
}

pub(super) fn read(
    ast: &Ast,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    id: NodeId,
) -> Result<Value, Error> {
    Ok(eval(ast, scopes, frame, id)?.unwrap_or(Value::Null))
}

// Allocate a cell only for a variable whose reference or boxed identity
// escapes. Typed [ref] wrappers share this cell across assignments.
fn variable_cell(
    ast: &Ast,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    id: NodeId,
    value: &Value,
) -> Option<(pwsh_runtime::Handle, pwsh_runtime::VariableKind)> {
    let key = super::variable_key(variable(ast, id).ok()?);
    let scope = ancestors(scopes).find(|s| s.variables.contains_key(&key))?;
    let mut cells = scope.references.borrow_mut();
    let cell = *cells
        .entry(key)
        .or_insert_with(|| frame.reference(value.clone()).expect("live variable"));
    let kind = if scope.caller.is_none() {
        pwsh_runtime::VariableKind::Session
    } else {
        pwsh_runtime::VariableKind::Local
    };
    Some((cell, kind))
}

fn array(frame: &mut Frame<'_>, values: Vec<Value>) -> Value {
    Value::Object(
        frame
            .array(values)
            .expect("all expression operands belong to the session"),
    )
}

pub(super) fn range(a: i32, b: i32) -> impl Iterator<Item = i32> {
    let step = if a <= b { 1i64 } else { -1 };
    (0..=a.abs_diff(b)).map(move |i| (i64::from(a) + step * i64::from(i)) as i32)
}

fn binary(
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    op: &str,
    l: Value,
    r: Value,
    span: Span,
) -> Result<Value, Error> {
    if op == "+" && matches!(l, Value::String(_) | Value::Utf16(_) | Value::Char(_)) {
        if matches!(r, Value::Object(_)) {
            refresh_separator(scopes, frame, span)?;
        }
        let left = data::bind_string(frame, &l, span).ok_or(Error::Unsupported(span))?;
        let right = data::bind_string(frame, &r, span).ok_or(Error::Unsupported(span))?;
        if let (ClrString::Text(a), ClrString::Text(b)) = (&left, &right) {
            return Ok(Value::String(format!("{a}{b}").into()));
        }
        // Unpaired surrogates can form a valid scalar across the join.
        let mut units = Vec::new();
        for part in [left, right] {
            match part {
                ClrString::Null => {}
                ClrString::Text(s) => units.extend(s.encode_utf16()),
                ClrString::Utf16(s) => units.extend_from_slice(&s),
            }
        }
        return Ok(Value::from_utf16(&units));
    }
    let (Value::Int32(a), Value::Int32(b)) = (l, r) else {
        return Err(Error::Unsupported(span));
    };
    let n = match op {
        ".." => {
            if a.abs_diff(b) as usize >= data::MAX_ARRAY_ITEMS {
                return Err(Error::Unsupported(span));
            }
            return Ok(array(frame, range(a, b).map(Value::Int32).collect()));
        }
        "*" => i64::from(a) * i64::from(b),
        "+" => i64::from(a) + i64::from(b),
        "-" => i64::from(a) - i64::from(b),
        _ => return Err(Error::Unsupported(span)),
    };
    Ok(i32::try_from(n).map_or(Value::Double(n as f64), Value::Int32))
}

// Postorder evaluation keeps long chains off the native call stack. A void
// method emits nothing as a statement and yields null in a value context.
pub(super) fn eval(
    ast: &Ast,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    root: NodeId,
) -> Result<Option<Value>, Error> {
    enum Work {
        Visit(NodeId),
        Drain(Span),
        Insert(pwsh_runtime::Handle, Span),
        Apply(NodeId, usize),
    }
    let mut work = vec![Work::Visit(root)];
    let mut values: Vec<Option<Value>> = Vec::new();
    while let Some(task) = work.pop() {
        let id = match task {
            Work::Visit(id) => {
                let start = values.len();
                work.push(Work::Apply(id, start));
                let mut visit = |n| work.push(Work::Visit(n));
                match &ast[id] {
                    Node::Pipeline { .. } => visit(single(ast, id)?),
                    Node::CommandExpression {
                        expression,
                        redirections,
                    } if redirections.is_empty() => visit(*expression),
                    Node::ParenExpression { pipeline } => visit(*pipeline),
                    Node::MemberExpression {
                        expression,
                        member,
                        is_static: false,
                        ..
                    } => {
                        if name(ast, *member).is_err() {
                            visit(*member);
                        }
                        visit(*expression);
                    }
                    Node::InvokeMemberExpression {
                        expression,
                        arguments,
                        is_static,
                        ..
                    } => {
                        for n in arguments.iter().flatten().rev() {
                            visit(*n)
                        }
                        if !is_static {
                            visit(*expression)
                        }
                    }
                    Node::IndexExpression { target, index, .. } => {
                        visit(*index);
                        visit(*target)
                    }
                    Node::BinaryExpression { left, right, .. } => {
                        visit(*right);
                        visit(*left)
                    }
                    Node::ConvertExpression { child, .. } | Node::UnaryExpression { child, .. } => {
                        visit(*child)
                    }
                    Node::ArrayLiteral { elements } => {
                        for n in elements.iter().rev() {
                            visit(*n)
                        }
                    }
                    Node::ArrayExpression { sub_expression } => {
                        let Node::StatementBlock {
                            statements,
                            traps: None,
                        } = &ast[*sub_expression]
                        else {
                            return Err(Error::Unsupported(ast.span(id)));
                        };
                        for n in statements.iter().rev() {
                            work.push(Work::Drain(ast.span(*n)));
                            work.push(Work::Visit(*n));
                        }
                    }
                    Node::Hashtable { key_value_pairs } => {
                        // Insert immediately after each pair. A duplicate
                        // prevents later expressions from running.
                        work.pop();
                        let h = frame.dictionary(Order::Unordered);
                        frame
                            .set_initial_capacity(h, key_value_pairs.len())
                            .map_err(|_| Error::Unsupported(ast.span(id)))?;
                        values.push(Some(Value::Object(h)));
                        for pair in key_value_pairs.iter().rev() {
                            work.push(Work::Insert(h, ast.span(pair.key)));
                            work.push(Work::Visit(pair.value));
                            work.push(Work::Visit(pair.key));
                        }
                    }
                    _ => {}
                }
                continue;
            }
            Work::Insert(h, span) => {
                let value = values.pop().unwrap().unwrap_or(Value::Null);
                let key = values.pop().unwrap().unwrap_or(Value::Null);
                if matches!(key, Value::Null | Value::AutomationNull) {
                    return Err(Error::Invocation {
                        span,
                        id: "InvalidNullKey",
                        message: "A null key is not allowed in a hash literal.".into(),
                    });
                }
                if let Ok(Object::Dictionary(d)) = frame.inspect(h)
                    && d.get_key(frame.key(&key)).is_some()
                {
                    let key = members::diagnostic_text(frame, &key, span);
                    return Err(Error::Invocation {
                        span,
                        id: "DuplicateKeyInHashLiteral",
                        message: format!(
                            "Duplicate keys '{key}' are not allowed in hash literals."
                        ),
                    });
                }
                frame
                    .set_key(h, key, value)
                    .map_err(|_| Error::Unsupported(span))?;
                continue;
            }
            Work::Drain(span) => {
                // Capture each statement before a later one moves the same
                // cursor or mutates a collection it returned.
                if let Some(value) = values.pop().unwrap() {
                    let items = if let Value::Object(h) = value
                        && matches!(
                            frame.inspect(h),
                            Ok(Object::Enumerator(_) | Object::FieldCursor(_))
                        ) {
                        drain(frame, h, span)?
                    } else {
                        enumerable(frame, value, span)?
                    };
                    values.extend(items.into_iter().map(Some));
                }
                continue;
            }
            Work::Apply(id, start) => (id, start),
        };
        let (id, start) = id;
        let span = ast.span(id);
        let unsupported = || Error::Unsupported(span);
        match &ast[id] {
            Node::Pipeline { .. } | Node::ParenExpression { .. } => continue,
            Node::CommandExpression { redirections, .. } if redirections.is_empty() => continue,
            _ => {}
        }
        let args = values.split_off(start);
        if matches!(&ast[id], Node::ArrayExpression { .. }) {
            let items = args.into_iter().flatten().collect();
            values.push(Some(array(frame, items)));
            continue;
        }
        let mut args = args.into_iter().map(|v| v.unwrap_or(Value::Null));
        let result = match &ast[id] {
            Node::VariableExpression { .. } => {
                let key = super::variable_key(variable(ast, id)?);
                match key.as_str() {
                    "NULL" => Value::Null,
                    "TRUE" => Value::Boolean(true),
                    "FALSE" => Value::Boolean(false),
                    _ => lookup(scopes, frame, &key)
                        .cloned()
                        .or_else(|| crate::commands::default_preference(&key))
                        .unwrap_or(Value::Null),
                }
            }
            Node::ConstantExpression { value } => data::constant(value, span)?,
            Node::StringConstantExpression { value, .. } => Value::String(value.as_str().into()),
            Node::ArrayLiteral { .. } => array(frame, args.collect()),
            Node::TypeExpression { type_name } => {
                if frame.has_managed_type(&type_name.full_name) {
                    Value::Type(type_name.full_name.as_str().into())
                } else {
                    members::types::literal(&type_name.full_name, span)?
                }
            }
            Node::ConvertExpression {
                type_constraint,
                child,
            } => {
                refresh_separator(scopes, frame, span)?;
                let Node::TypeConstraint { type_name } = &ast[*type_constraint] else {
                    return Err(unsupported());
                };
                let value = args.next().unwrap();
                if type_name.full_name.eq_ignore_ascii_case("ref") {
                    let ty = members::reference_type(frame, &value, span)?;
                    if let Node::VariableExpression { .. } = ast[*child] {
                        let (cell, kind) = variable_cell(ast, scopes, frame, *child, &value)
                            .ok_or_else(|| Error::Invocation {
                                span,
                                id: "NonExistingVariableReference",
                                message:
                                    "[ref] cannot be applied to a variable that does not exist."
                                        .into(),
                            })?;
                        Value::Object(
                            frame
                                .capture_reference(cell, kind, ty)
                                .expect("live variable cell"),
                        )
                    } else {
                        Value::Object(
                            frame
                                .typed_reference(value, Some(ty))
                                .map_err(|_| unsupported())?,
                        )
                    }
                } else if let Some(result) =
                    members::types::cast(frame, &type_name.full_name, &value, span)
                {
                    result?
                } else if type_name.full_name.eq_ignore_ascii_case("ordered") {
                    let Value::Object(h) = value else {
                        return Err(unsupported());
                    };
                    let Object::Dictionary(map) = frame.inspect(h).map_err(|_| unsupported())?
                    else {
                        return Err(unsupported());
                    };
                    let entries: Vec<_> = map
                        .entries()
                        .map(|(k, v)| (k.to_owned(), v.clone()))
                        .collect();
                    let ordered = frame.dictionary(Order::Ordered);
                    frame
                        .set_initial_capacity(ordered, entries.len())
                        .map_err(|_| unsupported())?;
                    for (k, v) in entries {
                        frame.set_key(ordered, k, v).map_err(|_| unsupported())?;
                    }
                    Value::Object(ordered)
                } else {
                    if matches!(
                        identifier(&type_name.full_name).as_str(),
                        "STRING" | "SYSTEM.STRING"
                    ) {
                        if value == Value::AutomationNull {
                            Value::Null
                        } else {
                            data::bind_string(frame, &value, span)
                                .ok_or_else(|| Error::Invocation {
                                    span,
                                    id: "InvalidCastFromAnyTypeToString",
                                    message: "Cannot convert value to type System.String.".into(),
                                })?
                                .into()
                        }
                    } else {
                        data::convert(frame, &type_name.full_name, value, span)?
                    }
                }
            }
            Node::IndexExpression {
                null_conditional: false,
                ..
            } => {
                let target = args.next().unwrap();
                let keys = args.next().unwrap();
                data::index(frame, &target, keys, span)?
            }
            Node::BinaryExpression { operator, .. } => binary(
                scopes,
                frame,
                operator.extent.text(ast.source()),
                args.next().unwrap(),
                args.next().unwrap(),
                span,
            )?,
            Node::UnaryExpression { operator, .. } if operator.kind == "Minus" => {
                match args.next().unwrap() {
                    Value::Int32(n) => Value::Int32(n.checked_neg().ok_or_else(unsupported)?),
                    _ => return Err(unsupported()),
                }
            }
            Node::MemberExpression {
                expression,
                member,
                is_static,
                null_conditional: false,
            } => {
                if *is_static {
                    let Node::TypeExpression { type_name } = &ast[*expression] else {
                        return Err(unsupported());
                    };
                    if frame.has_managed_type(&type_name.full_name) {
                        frame
                            .managed_member(
                                Value::Type(type_name.full_name.as_str().into()),
                                name(ast, *member)?,
                            )
                            .map_err(|e| members::managed_error(span, e))?
                    } else {
                        members::types::static_field(
                            frame,
                            &type_name.full_name,
                            name(ast, *member)?,
                            span,
                        )?
                    }
                } else {
                    let receiver = args.next().unwrap();
                    match args.next() {
                        None => members::read(frame, receiver, name(ast, *member)?, span)?,
                        Some(Value::String(key)) => members::read(frame, receiver, &key, span)?,
                        Some(key)
                            if let Value::Object(h) = receiver
                                && let Ok(Object::Dictionary(d)) = frame.inspect(h) =>
                        {
                            d.get_key(frame.key(&key)).cloned().unwrap_or(Value::Null)
                        }
                        Some(key) => members::read(
                            frame,
                            receiver,
                            &data::scalar_string(&key).ok_or_else(unsupported)?,
                            span,
                        )?,
                    }
                }
            }
            Node::InvokeMemberExpression {
                expression,
                member,
                is_static,
                null_conditional: false,
                generic_type_arguments,
                arguments,
            } => {
                refresh_separator(scopes, frame, span)?;
                let key = name(ast, *member)?;
                if *is_static {
                    let Node::TypeExpression { type_name } = &ast[*expression] else {
                        return Err(unsupported());
                    };
                    if frame.has_managed_type(&type_name.full_name) {
                        let types = generic_type_arguments
                            .iter()
                            .flatten()
                            .map(|t| t.full_name.as_str())
                            .collect::<Vec<_>>();
                        values.push(members::managed_call(
                            frame,
                            &Value::Type(type_name.full_name.as_str().into()),
                            key,
                            &types,
                            &args.collect::<Vec<_>>(),
                            span,
                            arguments.as_deref().map(|ids| (ast, ids)),
                        )?);
                        continue;
                    }
                    if generic_type_arguments.is_some() {
                        return Err(unsupported());
                    }
                    members::types::construct_with_capture(
                        frame,
                        &type_name.full_name,
                        key,
                        &args.collect::<Vec<_>>(),
                        span,
                        |frame, index, value| {
                            let arg = *arguments.as_ref()?.get(index)?;
                            variable_cell(ast, scopes, frame, arg, value).map(|(h, _)| h)
                        },
                    )?
                } else {
                    let receiver = args.next().unwrap();
                    if let Some(generic) = generic_type_arguments {
                        if !frame.is_managed(&receiver) {
                            return Err(unsupported());
                        }
                        let types = generic
                            .iter()
                            .map(|t| t.full_name.as_str())
                            .collect::<Vec<_>>();
                        values.push(members::managed_call(
                            frame,
                            &receiver,
                            key,
                            &types,
                            &args.collect::<Vec<_>>(),
                            span,
                            arguments.as_deref().map(|ids| (ast, ids)),
                        )?);
                        continue;
                    }
                    values.push(members::invoke_expression(
                        frame,
                        receiver,
                        key,
                        &args.collect::<Vec<_>>(),
                        span,
                        arguments.as_deref().map(|ids| (ast, ids)),
                    )?);
                    continue;
                }
            }
            _ => return Err(unsupported()),
        };
        values.push(Some(result));
    }
    Ok(values.pop().unwrap())
}
