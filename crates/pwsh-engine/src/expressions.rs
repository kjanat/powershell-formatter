use super::*;

pub(super) fn enumerable(frame: &mut Frame<'_>, value: Value) -> Vec<Value> {
    if value == Value::AutomationNull {
        return Vec::new();
    }
    if let Value::Object(h) = value {
        match frame.inspect(h) {
            Ok(Object::Array(a)) => return a.to_vec(),
            Ok(Object::StringCollection(items)) => return items.clone(),
            Ok(Object::List(_)) => return frame.list_items(h).unwrap_or_default(),
            Ok(Object::View(view)) => return members::enumerate_view(frame, *view),
            _ => {}
        }
    }
    vec![value]
}

pub(super) fn read(
    ast: &Ast,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    id: NodeId,
) -> Result<Value, Error> {
    Ok(eval(ast, scopes, frame, id)?.unwrap_or(Value::Null))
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

fn binary(frame: &mut Frame<'_>, op: &str, l: Value, r: Value, span: Span) -> Result<Value, Error> {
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
                        is_static: false,
                        ..
                    } => visit(*expression),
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
                            visit(*n)
                        }
                    }
                    Node::Hashtable { key_value_pairs } => {
                        for pair in key_value_pairs.iter().rev() {
                            visit(pair.value);
                            visit(pair.key)
                        }
                    }
                    _ => {}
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
            let items = args
                .into_iter()
                .flatten()
                .flat_map(|v| enumerable(frame, v))
                .collect();
            values.push(Some(array(frame, items)));
            continue;
        }
        let mut args = args.into_iter().map(|v| v.unwrap_or(Value::Null));
        let result = match &ast[id] {
            Node::VariableExpression { .. } => {
                let key = identifier(variable(ast, id)?);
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
            Node::Hashtable { .. } => {
                let h = frame.dictionary(Order::Unordered);
                frame
                    .set_initial_capacity(h, args.len() / 2)
                    .map_err(|_| unsupported())?;
                while let Some(key) = args.next() {
                    frame
                        .set_key(h, key, args.next().unwrap())
                        .map_err(|_| unsupported())?;
                }
                Value::Object(h)
            }
            Node::TypeExpression { type_name } => {
                members::types::literal(&type_name.full_name, span)?
            }
            Node::ConvertExpression {
                type_constraint,
                child,
            } => {
                let Node::TypeConstraint { type_name } = &ast[*type_constraint] else {
                    return Err(unsupported());
                };
                let value = args.next().unwrap();
                if type_name.full_name.eq_ignore_ascii_case("ref") {
                    let ty = members::reference_type(frame, &value, span)?;
                    if let Node::VariableExpression { .. } = ast[*child] {
                        let key = identifier(variable(ast, *child)?);
                        let scope = ancestors(scopes)
                            .find(|s| s.variables.contains_key(&key))
                            .ok_or_else(|| Error::Invocation {
                                span,
                                id: "NonExistingVariableReference",
                                message:
                                    "[ref] cannot be applied to a variable that does not exist."
                                        .into(),
                            })?;
                        let mut cells = scope.references.borrow_mut();
                        let cell = *cells.entry(key.clone()).or_insert_with(|| {
                            frame.typed_reference(value, Some(ty)).expect("live value")
                        });
                        if matches!(key.as_str(), "_" | "PSITEM") {
                            cells.insert("_".into(), cell);
                            cells.insert("PSITEM".into(), cell);
                        }
                        Value::Object(cell)
                    } else {
                        Value::Object(
                            frame
                                .typed_reference(value, Some(ty))
                                .map_err(|_| unsupported())?,
                        )
                    }
                } else if let Some(result) =
                    members::types::cast(&type_name.full_name, &value, span)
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
                        if let Value::Utf16(_) = value {
                            value
                        } else if let Value::Char(c @ 0xd800..=0xdfff) = value {
                            Value::Utf16(vec![c].into())
                        } else if value == Value::AutomationNull {
                            Value::Null
                        } else {
                            Value::String(
                                data::join_string(frame, &value, span, &separator(scopes, frame)?)
                                    .ok_or_else(unsupported)?
                                    .into(),
                            )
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
                let key = name(ast, *member)?;
                if *is_static {
                    let Node::TypeExpression { type_name } = &ast[*expression] else {
                        return Err(unsupported());
                    };
                    members::types::static_value(&type_name.full_name, key, span)?
                } else {
                    members::read(frame, args.next().unwrap(), key, span)?
                }
            }
            Node::InvokeMemberExpression {
                expression,
                member,
                is_static,
                null_conditional: false,
                generic_type_arguments: None,
                ..
            } => {
                let key = name(ast, *member)?;
                if *is_static {
                    let Node::TypeExpression { type_name } = &ast[*expression] else {
                        return Err(unsupported());
                    };
                    members::types::construct(
                        frame,
                        &type_name.full_name,
                        key,
                        &args.collect::<Vec<_>>(),
                        span,
                    )?
                } else {
                    let receiver = args.next().unwrap();
                    values.push(members::invoke(
                        frame,
                        receiver,
                        key,
                        &args.collect::<Vec<_>>(),
                        span,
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
