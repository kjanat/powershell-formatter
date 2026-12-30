//! Exercise the production builder and visitor separately. Dropping a Node
//! explores destructors across all variants and lies outside these bounds.
use super::*;
use std::mem::ManuallyDrop;

fn leaf(b: &mut Builder) -> NodeId {
    b.add(Span::default(), Node::ErrorExpression { nested_ast: None })
        .unwrap()
}

fn index(target: NodeId, index: NodeId) -> Node {
    Node::IndexExpression {
        target,
        index,
        null_conditional: false,
    }
}

#[kani::proof]
#[kani::unwind(3)]
fn insertion_rolls_back() {
    let mut b = ManuallyDrop::new(Builder::default());
    let free = leaf(&mut b);
    let unknown = NodeId(NonZeroUsize::new(2).unwrap());
    let bad = if kani::any() { free } else { unknown };
    let result = b.add(Span::default(), index(free, bad));
    let expected = if bad == free {
        BuildError::AlreadyParented(free)
    } else {
        BuildError::UnknownNode(unknown)
    };
    assert!(result == Err(expected));
    assert!(b.entries.len() == 1 && b.edges.is_empty());
    assert!(b.entries[free.index()].parent.is_none());
}

#[kani::proof]
#[kani::unwind(2)]
fn unique_parents() {
    let mut b = ManuallyDrop::new(Builder::default());
    let child = leaf(&mut b);
    let node = || Node::UsingExpression {
        sub_expression: child,
    };
    let owner = b.add(Span::default(), node()).unwrap();
    let error = b.add(Span::default(), node());
    assert!(error == Err(BuildError::AlreadyParented(child)));
    assert!(b.entries.len() == 2 && b.edges.as_slice() == [child]);
    assert!(b.entries[owner.index()].parent.is_none());
    assert!(b.entries[child.index()].parent == Some(owner));
}

#[kani::proof]
#[kani::unwind(3)]
fn traversal() {
    let leaf = NodeId(NonZeroUsize::new(1).unwrap());
    let root = NodeId(NonZeroUsize::new(2).unwrap());
    let span = Span::default();
    let child = Entry {
        node: Node::ErrorExpression { nested_ast: None },
        span,
        parent: Some(root),
        children: 0..0,
    };
    let parent = Entry {
        node: Node::UsingExpression {
            sub_expression: leaf,
        },
        span,
        parent: None,
        children: 0..1,
    };
    let tree = ManuallyDrop::new(Ast {
        source: Default::default(),
        tokens: vec![],
        lines: crate::LineIndex::new(""),
        entries: vec![child, parent],
        edges: vec![leaf],
        root,
    });
    let order = [root, leaf];
    let mut count = 0;
    let skip: bool = kani::any();
    let result = tree.visit(root, Nested::Enter, |id, _| {
        assert!(id == order[count]);
        count += 1;
        if skip { Visit::Skip } else { Visit::Continue }
    });
    assert!(result.is_continue() && count == if skip { 1 } else { 2 });
}
