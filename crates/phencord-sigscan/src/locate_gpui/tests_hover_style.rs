use crate::func_decode::{Step, StepOp};

use super::{hover_style_off_in, RSI};

const SELF: u8 = 15;
const HELD: u8 = 3;
const REFINE: u64 = 0x1000;

fn steps(ops: &[StepOp]) -> Vec<Step> {
    ops.iter()
        .map(|&op| Step { va: 0, len: 1, op })
        .collect()
}

fn load(reg: u8, base: u8, offset: i64) -> StepOp {
    StepOp::Load {
        reg,
        base,
        offset,
        size: 8,
    }
}

fn refine() -> StepOp {
    StepOp::Call { target: REFINE }
}

#[test]
fn hover_style_is_the_refinement_after_the_group_hover_one() {
    let found = hover_style_off_in(
        &steps(&[
            load(RSI, RSI, 0x448),
            refine(),
            load(HELD, SELF, 0x488),
            StepOp::MovReg { rd: RSI, rm: HELD },
            refine(),
            load(RSI, SELF, 0x420),
            StepOp::Other,
            refine(),
            load(HELD, SELF, 0x498),
            StepOp::CondBranch,
            StepOp::MovReg { rd: RSI, rm: HELD },
            refine(),
        ]),
        0x448,
    );
    assert_eq!(found, Some(0x498));
}

#[test]
fn hover_style_is_unknown_without_a_group_hover_refinement() {
    let found = hover_style_off_in(
        &steps(&[
            load(RSI, RSI, 0x448),
            refine(),
            load(HELD, SELF, 0x498),
            StepOp::MovReg { rd: RSI, rm: HELD },
            refine(),
        ]),
        0x448,
    );
    assert_eq!(found, None);
}
