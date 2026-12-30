//! Same-scope shadowing: a `let` or `let mut` may redeclare a name, and the new binding replaces
//! the old one from its declaration onwards.

use super::*;

/// The error's secondary span is the shadowing `let`'s name, and its safe fix makes that
/// `let` a `let mut`, which leaves only the shadowed binding's warning. The shadowed `let mut` has
/// a warning of its own, so `diagnostic`, which takes one diagnostic, does not fit.
#[test]
fn shadowing_let_should_be_cited_when_a_variable_is_assigned_in_the_same_scope() {
    let src = "fn main() {\n    let mut total = 0\n    let total = total\n    total += 1\n}";
    codes(
        src,
        &[
            (Code::NeverReassigned, (2, 13)),
            (Code::AssignToImmutable, (4, 5)),
        ],
    );
    assert_eq!(found(src)[1].2, [(3, 9)]);
    let ds = diags(src);
    let d = ds
        .iter()
        .find(|d| d.code() == Code::AssignToImmutable)
        .expect("the assignment should be reported");
    assert_eq!(
        fixes(src, d),
        [(true, vec![(3, 9, "", "mut ".to_string())])]
    );
    codes(&applied(src, d), &[(Code::NeverReassigned, (2, 13))]);
}

#[test]
fn shadowing_let_should_be_cited_when_a_variable_is_assigned_in_an_inner_scope() {
    let src = "fn main() {\n    let mut total = 0\n    total = 1\n    if true {\n        let total = total\n        total += 1\n    }\n}";
    let d = diagnostic(
        src,
        Code::AssignToImmutable,
        (6, 9, "total += 1"),
        &[(5, 13)],
    );
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(5, 13, "", "mut ".to_string())])]
    );
    clean(&applied(src, &d));
}
