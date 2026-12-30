//! A value in a poisoned context: a branch of an `if` or a `match`, and a value of a `break`, adds
//! no error that follows only from the failed part. A true error stays.

use super::*;
use crate::check::join::{SETTLED, VALUE_STEPS};

/// GIVEN `v1 ?? (if c { NEST } else { 8 })`, where `NEST` is the same `if` again, so that the
///   right side of `??` is a poisoned context
/// WHEN the checker ranks or joins the nested branches at three depths
/// THEN the steps above those of depth 0 grow with the depth, and grow linearly
/// AND the depths are 10, 20 and 30, because 60 levels overflow the stack of a debug test thread
#[test]
fn nested_branches_in_a_failed_context_should_join_in_linear_steps() {
    crate::on_compiler_stack(|| {
        with_prelude();
        let steps = |depth: usize| {
            let (open, close) = ("if c { ", " } else { 8 }");
            let src = format!(
                "fn main() {{\n    let c = true\n    let _x = v1 ?? ({}8{})\n}}\n",
                open.repeat(depth),
                close.repeat(depth)
            );
            // The nested branches are members of one join (ADR 0052): its walk counts too.
            generic::RANK_STEPS.set(0);
            VALUE_STEPS.set(0);
            SETTLED.set(0);
            diags(&src);
            generic::RANK_STEPS.get() + VALUE_STEPS.get() + SETTLED.get()
        };
        // The prelude's own steps, about 20, are the same at each depth.
        let base = steps(0);
        let (ten, twenty, thirty) = (steps(10) - base, steps(20) - base, steps(30) - base);
        assert!(
            ten > 0 && twenty > ten && thirty > twenty,
            "the steps should grow with the depth: {ten}, {twenty}, {thirty}"
        );
        assert_near_linear(ten, twenty, thirty);
    });
}
