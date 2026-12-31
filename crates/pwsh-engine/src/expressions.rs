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
            Ok(Object::Array(a)) => {
                limits::collection(frame, a.len(), span)?;
                return Ok(a.to_vec());
            }
            Ok(Object::StringCollection(items)) => {
                limits::collection(frame, items.len(), span)?;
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
        limits::collection(frame, items.len() + 1, span)?;
        items.push(item);
    }
    Ok(items)
}

pub(super) fn read(
    ast: &Program,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    id: NodeId,
) -> Result<Value, Error> {
    Ok(eval(ast, scopes, frame, id)?.unwrap_or(Value::Null))
}

// Allocate a cell only for a variable whose reference or boxed identity
// escapes. Typed [ref] wrappers share this cell across assignments.
fn variable_cell(
    ast: &Program,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    id: NodeId,
    value: &Value,
) -> Option<(pwsh_runtime::Handle, pwsh_runtime::VariableKind)> {
    let Op::Load(key) = ast.op(id) else {
        return None;
    };
    let scope = ancestors(scopes).find(|s| s.variables.contains_key(key.as_ref()))?;
    let mut cells = scope.references.borrow_mut();
    let cell = *cells
        .entry(key.to_string())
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

fn binary(
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    op: Binary,
    l: Value,
    r: Value,
    span: Span,
) -> Result<Value, Error> {
    if matches!(l, Value::Null | Value::AutomationNull) {
        match op {
            Binary::Add => return Ok(r),
            Binary::Multiply => return Ok(Value::Null),
            _ => {}
        }
    }
    if op == Binary::Multiply && matches!(l, Value::String(_) | Value::Utf16(_)) {
        return operators::repeat(frame, &l, &r, span);
    }
    if op == Binary::Add && matches!(l, Value::String(_) | Value::Utf16(_) | Value::Char(_)) {
        if matches!(r, Value::Object(_)) {
            refresh_separator(scopes, frame, span)?;
        }
        let left = data::bind_string(frame, &l, span)?.ok_or(Error::Unsupported(span))?;
        let right = data::bind_string(frame, &r, span)?.ok_or(Error::Unsupported(span))?;
        let units = |part: &ClrString| match part {
            ClrString::Null => 0,
            ClrString::Text(s) => s.encode_utf16().count(),
            ClrString::Utf16(s) => s.len(),
        };
        limits::materialized_string(frame, units(&left).saturating_add(units(&right)), span)?;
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
    if let Binary::Compare(relation, ignore_case) = op {
        if matches!(r, Value::Object(_)) {
            refresh_separator(scopes, frame, span)?;
        }
        return operators::compare(frame, relation, ignore_case, &l, &r, span);
    }
    if op == Binary::Range {
        let range = range::Range::new(frame, &l, &r, span)?;
        let values = range.materialize(frame, span)?;
        return Ok(array(frame, values));
    }
    operators::arithmetic(frame, op, &l, &r, span)
}

enum Work {
    Visit(NodeId),
    Unary(compile::Unary, Span),
    Binary(Binary, Span),
    Drain(Span, usize),
    Insert(pwsh_runtime::Handle, Span),
    Apply(NodeId, usize),
}

fn schedule(
    ast: &Program,
    frame: &mut Frame<'_>,
    id: NodeId,
    work: &mut Vec<Work>,
    values: &mut Vec<Option<Value>>,
) -> Result<(), Error> {
    let start = values.len();
    work.push(Work::Apply(id, start));
    let mut visit = |n| work.push(Work::Visit(n));
    match &ast[id] {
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
        Node::ConvertExpression { child, .. } => visit(*child),
        Node::ArrayLiteral { elements } => {
            limits::array::<Value>(frame, elements.len(), ast.span(id))?;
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
                work.push(Work::Drain(ast.span(*n), start));
                work.push(Work::Visit(*n));
            }
        }
        Node::Hashtable { key_value_pairs } => {
            // Insert immediately after each pair. A duplicate
            // prevents later expressions from running.
            work.pop();
            let hint = frame
                .execution_limits()
                .collection_items
                .unwrap_or(usize::MAX);
            limits::heap_slot(frame, ast.span(id))?;
            let h = frame.dictionary(Order::Unordered);
            frame
                .set_initial_capacity(h, key_value_pairs.len().min(hint))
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
    Ok(())
}

// Postorder evaluation keeps long chains off the native call stack. A void
// method emits nothing as a statement and yields null in a value context.
pub(super) fn eval(
    ast: &Program,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    root: NodeId,
) -> Result<Option<Value>, Error> {
    if frame.execution_limits().heap_bytes.is_none() {
        return evaluate(ast, scopes, frame, root, None);
    }
    let base = frame.replace_execution_heap(Default::default());
    frame.replace_execution_heap(base.clone());
    let result = evaluate(ast, scopes, frame, root, Some(&base));
    frame.replace_execution_heap(base);
    result
}

fn evaluate(
    ast: &Program,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    root: NodeId,
    base: Option<&pwsh_runtime::HeapUsage>,
) -> Result<Option<Value>, Error> {
    let mut work = vec![Work::Visit(root)];
    let mut values: Vec<Option<Value>> = Vec::new();
    let push =
        |values: &mut Vec<Option<Value>>, frame: &Frame<'_>, result: Option<Value>, span: Span| {
            if let Some(value) = &result {
                limits::value(frame, value, span)?;
            }
            values.push(result);
            Ok::<(), Error>(())
        };
    let mut consumed = false;
    while let Some(task) = work.pop() {
        // Consumers need the combined cost of all operands. Drop that
        // snapshot before visiting the next sibling so dead temporaries
        // cannot be charged against its literals.
        let consuming = !matches!(task, Work::Visit(_));
        if let Some(base) = base
            && (consumed || consuming)
        {
            let mut active = base.clone();
            for v in values.iter().flatten() {
                active.value(v);
            }
            frame.replace_execution_heap(active);
            limits::heap(frame, 0, ast.span(root))?;
        }
        consumed = consuming;
        let id = match task {
            Work::Visit(id) => {
                match ast.op(id) {
                    Op::Constant(slot) => push(
                        &mut values,
                        frame,
                        Some(ast.constants[*slot].clone()),
                        ast.span(id),
                    )?,
                    Op::Load(key) => {
                        let value = match key.as_ref() {
                            "NULL" => Value::Null,
                            "TRUE" => Value::Boolean(true),
                            "FALSE" => Value::Boolean(false),
                            _ => lookup(scopes, frame, key)
                                .cloned()
                                .or_else(|| crate::commands::default_preference(key))
                                .unwrap_or(Value::Null),
                        };
                        push(&mut values, frame, Some(value), ast.span(id))?;
                    }
                    Op::Forward(child) => work.push(Work::Visit(*child)),
                    Op::Unary(op, child) => {
                        work.push(Work::Unary(*op, ast.span(id)));
                        work.push(Work::Visit(*child));
                    }
                    Op::Binary(op, left, right) => {
                        work.push(Work::Binary(*op, ast.span(id)));
                        work.push(Work::Visit(*right));
                        work.push(Work::Visit(*left));
                    }
                    Op::Unsupported(span) => return Err(Error::Unsupported(*span)),
                    Op::Adapter => {
                        schedule(ast, frame, id, &mut work, &mut values)?;
                    }
                    _ => return Err(Error::Unsupported(ast.span(id))),
                }
                continue;
            }
            Work::Unary(op, span) => {
                let value = values.pop().unwrap().unwrap_or(Value::Null);
                let result = operators::unary(frame, op, value, span)?;
                push(&mut values, frame, Some(result), span)?;
                continue;
            }
            Work::Binary(op, span) => {
                let right = values.pop().unwrap().unwrap_or(Value::Null);
                let left = values.pop().unwrap().unwrap_or(Value::Null);
                let result = binary(scopes, frame, op, left, right, span)?;
                push(&mut values, frame, Some(result), span)?;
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
                if let Ok(Object::Dictionary(d)) = frame.inspect(h) {
                    limits::dictionary_key_insert(frame, d, &key, span)?;
                }
                frame
                    .set_key(h, key, value)
                    .map_err(|_| Error::Unsupported(span))?;
                continue;
            }
            Work::Drain(span, start) => {
                // Capture before the next statement moves a cursor. Charge
                // only this expression's portion of the evaluation stack.
                if let Some(value) = values.pop().unwrap()
                    && value != Value::AutomationNull
                {
                    if let Some(mut stream) = Stream::collection(frame, &value, span)? {
                        let allowance = limits::remaining_heap(frame);
                        while let Some(item) = stream.next(frame)? {
                            let count = values.len() - start + 1;
                            limits::collection(frame, count, span)?;
                            if let Some(available) = allowance
                                && (matches!(stream, Stream::Cursor(..))
                                    || count > available / size_of::<Value>())
                            {
                                limits::items::<Value>(frame, count, span)?;
                            }
                            limits::per_value(frame, &item, span)?;
                            values.push(Some(item));
                        }
                    } else {
                        limits::materialized_items::<Value>(frame, values.len() - start + 1, span)?;
                        values.push(Some(value));
                    }
                }
                continue;
            }
            Work::Apply(id, start) => (id, start),
        };
        let (id, start) = id;
        let span = ast.span(id);
        let unsupported = || Error::Unsupported(span);
        let args = values.split_off(start);
        if matches!(&ast[id], Node::ArrayExpression { .. }) {
            limits::array::<Value>(frame, args.len(), span)?;
            let items = args.into_iter().flatten().collect();
            values.push(Some(array(frame, items)));
            continue;
        }
        let mut args = args.into_iter().map(|v| v.unwrap_or(Value::Null));
        let result = match &ast[id] {
            Node::ArrayLiteral { .. } => {
                limits::array::<Value>(frame, args.len(), span)?;
                array(frame, args.collect())
            }
            Node::TypeExpression { type_name } => {
                if let Some(declared) = frame
                    .try_managed_type_name(&type_name.full_name)
                    .map_err(|e| members::managed_error(span, e))?
                {
                    Value::Type(declared.into())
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
                    let count = map.entries().len();
                    limits::heap_slot(frame, span)?;
                    let ordered = frame.dictionary(Order::Ordered);
                    frame
                        .set_initial_capacity(ordered, count)
                        .map_err(|_| unsupported())?;
                    // Copy handles one at a time instead of staging another table.
                    let mut remaining = limits::remaining_heap(frame);
                    for i in 0..count {
                        let Object::Dictionary(source) =
                            frame.inspect(h).map_err(|_| unsupported())?
                        else {
                            unreachable!()
                        };
                        let (k, v) = source
                            .entries()
                            .nth(i)
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .unwrap();
                        if let Some(left) = &mut remaining {
                            let Object::Dictionary(dest) =
                                frame.inspect(ordered).map_err(|_| unsupported())?
                            else {
                                unreachable!()
                            };
                            let bytes =
                                dest.key_insertion_heap_growth(matches!(k, Value::Object(_)));
                            if *left < bytes {
                                limits::heap(frame, bytes, span)?;
                            }
                            *left = left.saturating_sub(bytes);
                        }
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
                            data::bind_string(frame, &value, span)?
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
                    if frame
                        .try_has_managed_type(&type_name.full_name)
                        .map_err(|e| members::managed_error(span, e))?
                    {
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
                    if frame
                        .try_has_managed_type(&type_name.full_name)
                        .map_err(|e| members::managed_error(span, e))?
                    {
                        let types = generic_type_arguments
                            .iter()
                            .flatten()
                            .map(|t| t.full_name.as_str())
                            .collect::<Vec<_>>();
                        let result = members::managed_call(
                            frame,
                            &Value::Type(type_name.full_name.as_str().into()),
                            key,
                            &types,
                            &args.collect::<Vec<_>>(),
                            span,
                            arguments.as_deref().map(|ids| (&**ast, ids)),
                        )?;
                        push(&mut values, frame, result, span)?;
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
                        let result = members::managed_call(
                            frame,
                            &receiver,
                            key,
                            &types,
                            &args.collect::<Vec<_>>(),
                            span,
                            arguments.as_deref().map(|ids| (&**ast, ids)),
                        )?;
                        push(&mut values, frame, result, span)?;
                        continue;
                    }
                    let result = members::invoke_expression(
                        frame,
                        receiver,
                        key,
                        &args.collect::<Vec<_>>(),
                        span,
                        arguments.as_deref().map(|ids| (&**ast, ids)),
                    )?;
                    push(&mut values, frame, result, span)?;
                    continue;
                }
            }
            _ => return Err(unsupported()),
        };
        push(&mut values, frame, Some(result), span)?;
    }
    Ok(values.pop().unwrap())
}
