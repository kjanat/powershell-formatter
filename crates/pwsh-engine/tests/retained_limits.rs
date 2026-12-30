//! A host may lower its limits after retaining a method, then invoke it
//! repeatedly in the same session.
use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::invoke_bound;
use pwsh_engine::run;
use pwsh_runtime::Retained;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn clone_at_limit(source: &str) -> (Session, Retained) {
    let mut session = Session::default();
    let mut method = None;
    let flow = run(&mut session, source, |record| {
        assert!(method.replace(record).is_none());
        Continue(())
    })
    .unwrap();
    assert_eq!(flow, Continue(()));
    let method = method.unwrap();
    let slots = session.slot_count();
    let live = session.live_objects();
    let limits = |n| ExecutionLimits {
        collection_items: Some(n),
        ..Default::default()
    };
    for limit in [1, 2] {
        session.set_execution_limits(limits(limit));
        let result = invoke_bound(&mut session, &method, &[]);
        let Err(Error::ResourceLimit {
            resource,
            limit: actual,
            ..
        }) = result
        else {
            panic!("{source}: {result:?}");
        };
        assert_eq!(resource, Resource::CollectionItems, "{source}");
        assert_eq!(actual, limit as u64, "{source}");
        assert_eq!(session.live_objects(), live, "{source}");
        assert_eq!(session.slot_count(), slots, "{source}");
    }
    session.set_execution_limits(limits(3));
    let clone = invoke_bound(&mut session, &method, &[]).unwrap().unwrap();
    (session, clone)
}

#[test]
fn retained_collection_clones_preflight_the_new_policy() {
    for source in [
        "(1,2,3).Clone",
        "@{A=1;B=2;C=3}.Clone",
        "([ordered]@{A=1;B=2;C=3}).Keys.SyncRoot.Clone",
        "(1,2,3).Clone.Invoke",
    ] {
        let (_session, cloned) = clone_at_limit(source);
        assert!(matches!(cloned.value(), Value::Object(_)));
    }
}

#[test]
fn retained_range_clone_charges_the_full_backing_list() {
    for source in [
        "$a=([ordered]@{A=1;B=2;C=3}).Keys.SyncRoot; $a.GetRange(1,1).Clone",
        "$a=([ordered]@{A=1;B=2;C=3}).Keys.SyncRoot.Clone(); $a.GetRange(1,2).GetRange(0,1).Clone",
    ] {
        let (mut session, cloned) = clone_at_limit(source);
        let Value::Object(range) = *cloned.value() else {
            panic!()
        };
        let frame = session.frame();
        assert_eq!(frame.list_count(range), Ok(1));
        assert_eq!(frame.list_count(frame.list_root(range).unwrap()), Ok(3));
    }
}

#[test]
fn open_self_constraints_include_the_other_type_arguments() {
    // Reusing TSelf with two aliases used to build successively doubled
    // names for a type that PowerShell rejects on the first substitution.
    let prefix = r#"
        $d=[int].GetInterface('System.Numerics.IAdditionOperators`3').GetGenericTypeDefinition()
        $p=$d.GetGenericArguments()
    "#;
    let mut session = Session::default();
    let mut output = Vec::new();
    let flow = run(
        &mut session,
        &format!("{prefix}$d.MakeGenericType($p).Equals($d)"),
        |record| {
            output.push(record.value().clone());
            Continue(())
        },
    )
    .unwrap();
    assert_eq!(flow, Continue(()));
    assert_eq!(output, [Value::Boolean(true)]);
    for siblings in ["[string],[string]", "$p[1],$p[1]", "$p[2],$p[1]"] {
        let source = format!("{prefix}$d.MakeGenericType($p[0],{siblings})");
        let err = run(&mut session, &source, |_| panic!("{source}")).unwrap_err();
        let (id, message) = err.stream_record().unwrap();
        assert_eq!(id, "ArgumentException");
        assert!(message.contains("GenericArguments[0]"), "{message}");
    }
}

#[test]
fn shared_members_expand_signatures_only_when_rendered() {
    let source = r#"
        $a=[Collections.Generic.IAlternateEqualityComparer[string,string]]
        $m=$a.GetMethods()[0]
        $m.ToString()
        $m.DeclaringType.Equals($a)
        $m.ReflectedType.Equals($a)
        $a.DeclaredMethods[0].ToString()
        $a.GetMethod('Create').ReturnType.Equals([string])
        $a.GetMemberWithSameMetadataDefinitionAs($m).DeclaringType.Equals($a)
    "#;
    let mut session = Session::default();
    let mut output = Vec::new();
    let flow = run(&mut session, source, |record| {
        output.push(record.value().clone());
        Continue(())
    })
    .unwrap();
    assert_eq!(flow, Continue(()));
    let signature = Value::String("Boolean Equals(System.String, System.String)".into());
    let yes = Value::Boolean(true);
    assert_eq!(
        output,
        [
            signature.clone(),
            yes.clone(),
            yes.clone(),
            signature,
            yes.clone(),
            yes
        ]
    );
    session.set_execution_limits(ExecutionLimits {
        string_units: Some(100),
        ..Default::default()
    });
    let shared = format!(
        "$d=[Collections.Generic.IAlternateEqualityComparer[string,string]].GetGenericTypeDefinition(); $a=[string]; {} ",
        "$a=$d.MakeGenericType($a,$a);".repeat(64)
    );
    let mut counts = Vec::new();
    let err = run(
        &mut session,
        &format!(
            "{shared}$a.GetGenericArguments().Length; $m=$a.GetMethods()[0]; \
             $m.DeclaringType.Equals($a); $m.ToString()"
        ),
        |record| {
            counts.push(record.value().clone());
            Continue(())
        },
    )
    .unwrap_err();
    assert_eq!(counts, [Value::Int32(2), Value::Boolean(true)]);
    assert!(matches!(
        err,
        Error::ResourceLimit {
            resource: Resource::StringUnits,
            limit: 100,
            ..
        }
    ));
}
