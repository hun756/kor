//! `O(V + E)` structural, linearity, secret non-interference, and capability
//! verifier for `KIR-High` (`docs/contracts/kir.md` `KIR-VERIFY-008`).

use std::collections::{BTreeMap, BTreeSet};

use kor_diag::DiagCode;

use super::ir::{
    BlockTarget, EXEC_GRAPHICS, EXEC_KERNEL, HighBlockId, HighFunc, HighFuncId, HighInstId,
    HighModule, HighOp, HighTerminator, HighValId,
};
use super::types::{HighType, HighTypeId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighVerifyError {
    pub code: DiagCode,
    pub message: String,
    pub func: Option<HighFuncId>,
    pub block: Option<HighBlockId>,
    pub inst: Option<HighInstId>,
}

impl HighVerifyError {
    fn module(code: DiagCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            func: None,
            block: None,
            inst: None,
        }
    }

    fn func_block(
        code: DiagCode,
        message: impl Into<String>,
        func: HighFuncId,
        block: HighBlockId,
        inst: Option<HighInstId>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            func: Some(func),
            block: Some(block),
            inst,
        }
    }
}

/// Verifies a `KIR-High` module in `O(V + E)` time against `KIR-VERIFY-008`.
pub fn verify_high_module(
    module: &HighModule,
    allowed_cap_mask: u64,
) -> Result<(), Vec<HighVerifyError>> {
    let mut errors = Vec::new();

    if module.target_abi_id == 0 {
        errors.push(HighVerifyError::module(
            DiagCode::KbcMalformedHeader,
            "KBC4/KIR-High requires a non-zero target_abi_id",
        ));
    }

    if module.cap_mask & !allowed_cap_mask != 0 {
        errors.push(HighVerifyError::module(
            DiagCode::KbcChecksumOrCapMismatch,
            "module capabilities exceed the allowed ceiling",
        ));
    }

    for (func_id, func) in module.funcs.iter() {
        verify_func(module, func_id, func, &mut errors);
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn verify_func(
    module: &HighModule,
    func_id: HighFuncId,
    func: &HighFunc,
    errors: &mut Vec<HighVerifyError>,
) {
    let Some(entry_block) = func.blocks.get(func.entry) else {
        errors.push(HighVerifyError::module(
            DiagCode::KirPortTypeMismatch,
            "function entry block is missing",
        ));
        return;
    };

    if entry_block.params.len() != func.params.len()
        || !entry_block
            .params
            .iter()
            .zip(&func.params)
            .all(|(val, expected)| func.value_type(*val) == Some(*expected))
    {
        errors.push(HighVerifyError::func_block(
            DiagCode::KirPortTypeMismatch,
            "entry block parameters do not match function signature",
            func_id,
            func.entry,
            None,
        ));
    }

    let is_gpu = func.exec_model_mask & (EXEC_KERNEL | EXEC_GRAPHICS) != 0;
    let mut ctx = FuncVerifyCtx {
        module,
        func_id,
        func,
        is_gpu,
        errors,
    };

    // 1. Per-block structural, FreezeAny, secret non-interference, and GPU checks.
    for (block_id, block) in func.blocks.iter() {
        for &inst_id in &block.insts {
            let Some(inst) = func.insts.get(inst_id) else {
                ctx.errors.push(HighVerifyError::func_block(
                    DiagCode::KirPortTypeMismatch,
                    "block references unknown instruction",
                    func_id,
                    block_id,
                    Some(inst_id),
                ));
                continue;
            };
            check_inst(&mut ctx, block_id, inst_id, &inst.op);
        }
        check_terminator(&mut ctx, block_id, &block.terminator);
    }

    // 2. CFG linear q=1 consumption & active YieldFrame ForbidsMask check.
    check_cfg_linearity(module, func_id, func, errors);
}

struct FuncVerifyCtx<'a> {
    module: &'a HighModule,
    func_id: HighFuncId,
    func: &'a HighFunc,
    is_gpu: bool,
    errors: &'a mut Vec<HighVerifyError>,
}

fn check_inst(
    ctx: &mut FuncVerifyCtx<'_>,
    block_id: HighBlockId,
    inst_id: HighInstId,
    op: &HighOp,
) {
    match op {
        HighOp::FreezeAny { ty } if !is_valid_freeze_type(ctx.module, *ty) => {
            ctx.errors.push(HighVerifyError::func_block(
                DiagCode::KirPortTypeMismatch,
                "freeze.any<T> is only valid for [u8; N] and T: Pod",
                ctx.func_id,
                block_id,
                Some(inst_id),
            ));
        }
        HighOp::ElemPtr { index, .. } | HighOp::BoundsCheck { index, .. }
            if is_secret_val(ctx.module, ctx.func, *index) =>
        {
            ctx.errors.push(HighVerifyError::func_block(
                DiagCode::KirPortTypeMismatch,
                "secret<T> value cannot be used as an array/slice index",
                ctx.func_id,
                block_id,
                Some(inst_id),
            ));
        }
        HighOp::CtxPush { .. }
        | HighOp::CtxGet { .. }
        | HighOp::CtxPop { .. }
        | HighOp::CallIndirect { .. }
        | HighOp::DynCall { .. }
            if ctx.is_gpu =>
        {
            ctx.errors.push(HighVerifyError::func_block(
                DiagCode::KirGpuProfileViolation,
                "GPU @kernel/@graphics forbids `with` context, dyn calls, and indirect function pointers",
                ctx.func_id,
                block_id,
                Some(inst_id),
            ));
        }
        _ => {}
    }
}

fn check_terminator(ctx: &mut FuncVerifyCtx<'_>, block_id: HighBlockId, term: &HighTerminator) {
    match term {
        HighTerminator::CondBr { cond, .. } if is_secret_val(ctx.module, ctx.func, *cond) => {
            ctx.errors.push(HighVerifyError::func_block(
                DiagCode::KirPortTypeMismatch,
                "secret<T> value cannot be used as a branch condition",
                ctx.func_id,
                block_id,
                None,
            ));
        }
        HighTerminator::Switch { scrutinee, .. }
            if is_secret_val(ctx.module, ctx.func, *scrutinee) =>
        {
            ctx.errors.push(HighVerifyError::func_block(
                DiagCode::KirPortTypeMismatch,
                "secret<T> value cannot be used as a switch scrutinee",
                ctx.func_id,
                block_id,
                None,
            ));
        }
        _ => {}
    }

    term.for_each_target(|target| {
        check_target_edge(ctx.func_id, ctx.func, block_id, target, ctx.errors);
    });
}

fn check_target_edge(
    func_id: HighFuncId,
    func: &HighFunc,
    from_block: HighBlockId,
    target: &BlockTarget,
    errors: &mut Vec<HighVerifyError>,
) {
    let Some(dst) = func.blocks.get(target.block) else {
        errors.push(HighVerifyError::func_block(
            DiagCode::KirPortTypeMismatch,
            "terminator branches to an unknown basic block",
            func_id,
            from_block,
            None,
        ));
        return;
    };
    if target.args.len() != dst.params.len() {
        errors.push(HighVerifyError::func_block(
            DiagCode::KirPortTypeMismatch,
            "branch edge argument arity does not match target block parameters",
            func_id,
            from_block,
            None,
        ));
        return;
    }
    for (&arg, &param) in target.args.iter().zip(&dst.params) {
        if func.value_type(arg) != func.value_type(param) {
            errors.push(HighVerifyError::func_block(
                DiagCode::KirPortTypeMismatch,
                "branch edge argument type does not match target block parameter",
                func_id,
                from_block,
                None,
            ));
        }
    }
}

/// Verifies `q = 1` linear resource consumption and active `YieldFrame` `ForbidsMask`
/// across the CFG via a single deterministic worklist walk.
fn check_cfg_linearity(
    module: &HighModule,
    func_id: HighFuncId,
    func: &HighFunc,
    errors: &mut Vec<HighVerifyError>,
) {
    let Some(entry_block) = func.blocks.get(func.entry) else {
        return;
    };

    let mut entry_live = BTreeSet::new();
    for &param in &entry_block.params {
        if is_linear_val(module, func, param) {
            entry_live.insert(param);
        }
    }

    let mut incoming_live: BTreeMap<HighBlockId, BTreeSet<HighValId>> = BTreeMap::new();
    incoming_live.insert(func.entry, entry_live);
    let mut worklist = vec![func.entry];

    while let Some(block_id) = worklist.pop() {
        let Some(block) = func.blocks.get(block_id) else {
            continue;
        };
        let Some(mut live) = incoming_live.get(&block_id).cloned() else {
            continue;
        };

        for &inst_id in &block.insts {
            let Some(inst) = func.insts.get(inst_id) else {
                continue;
            };

            if inst.uses_mask != 0 {
                let active_forbids = active_yield_forbids(module, func, &live);
                if inst.uses_mask & active_forbids != 0 {
                    errors.push(HighVerifyError::func_block(
                        DiagCode::KirLinearEdgeViolation,
                        "instruction violates active YieldFrame forbids mask",
                        func_id,
                        block_id,
                        Some(inst_id),
                    ));
                }
            }

            inst.op.for_each_operand(|val| {
                if is_linear_val(module, func, val) && !live.remove(&val) {
                    errors.push(HighVerifyError::func_block(
                        DiagCode::KirLinearEdgeViolation,
                        "linear value used after consumption or before definition",
                        func_id,
                        block_id,
                        Some(inst_id),
                    ));
                }
            });

            for &res in &inst.results {
                if is_linear_val(module, func, res) {
                    live.insert(res);
                }
            }
        }

        block.terminator.for_each_direct_operand(|val| {
            if is_linear_val(module, func, val) && !live.remove(&val) {
                errors.push(HighVerifyError::func_block(
                    DiagCode::KirLinearEdgeViolation,
                    "linear value consumed more than once in terminator",
                    func_id,
                    block_id,
                    None,
                ));
            }
        });

        match &block.terminator {
            HighTerminator::Ret(_) | HighTerminator::TailCall { .. } => {
                if !live.is_empty() {
                    errors.push(HighVerifyError::func_block(
                        DiagCode::KirLinearEdgeViolation,
                        "linear value leaked at function return/tail_call",
                        func_id,
                        block_id,
                        None,
                    ));
                }
            }
            HighTerminator::Trap { .. } | HighTerminator::Unreachable => {}
            _ => {
                block.terminator.for_each_target(|target| {
                    let mut edge_live = live.clone();
                    for &arg in &target.args {
                        if is_linear_val(module, func, arg) && !edge_live.remove(&arg) {
                            errors.push(HighVerifyError::func_block(
                                DiagCode::KirLinearEdgeViolation,
                                "linear value passed to branch edge after consumption",
                                func_id,
                                block_id,
                                None,
                            ));
                        }
                    }
                    if let Some(dst) = func.blocks.get(target.block) {
                        for &param in &dst.params {
                            if is_linear_val(module, func, param) {
                                edge_live.insert(param);
                            }
                        }
                    }
                    match incoming_live.get(&target.block) {
                        None => {
                            incoming_live.insert(target.block, edge_live);
                            worklist.push(target.block);
                        }
                        Some(existing) if existing != &edge_live => {
                            errors.push(HighVerifyError::func_block(
                                DiagCode::KirLinearEdgeViolation,
                                "inconsistent live linear resource set across CFG join edges",
                                func_id,
                                target.block,
                                None,
                            ));
                        }
                        Some(_) => {}
                    }
                });
            }
        }
    }
}

fn active_yield_forbids(module: &HighModule, func: &HighFunc, live: &BTreeSet<HighValId>) -> u64 {
    let mut mask = 0u64;
    for &val in live {
        if let Some(ty_id) = func.value_type(val)
            && let Some(ty) = module.types.get(ty_id)
            && let Some(forbids) = ty.yield_forbids_mask()
        {
            mask |= forbids;
        }
    }
    mask
}

fn is_linear_val(module: &HighModule, func: &HighFunc, val: HighValId) -> bool {
    func.value_type(val)
        .and_then(|ty| module.types.get(ty))
        .is_some_and(HighType::is_linear)
}

fn is_secret_val(module: &HighModule, func: &HighFunc, val: HighValId) -> bool {
    func.value_type(val)
        .and_then(|ty| module.types.get(ty))
        .is_some_and(HighType::is_secret)
}

/// `freeze.any<T>` is valid ONLY for `[u8; N]` and `T: Pod`.
fn is_valid_freeze_type(module: &HighModule, ty_id: HighTypeId) -> bool {
    let Some(ty) = module.types.get(ty_id) else {
        return false;
    };
    match ty {
        HighType::I8
        | HighType::I16
        | HighType::I32
        | HighType::I64
        | HighType::I128
        | HighType::Isize
        | HighType::U8
        | HighType::U16
        | HighType::U32
        | HighType::U64
        | HighType::U128
        | HighType::Usize
        | HighType::F16
        | HighType::Bf16
        | HighType::F32
        | HighType::F64 => true,
        HighType::Array { elem, .. } => matches!(module.types.get(*elem), Some(HighType::U8)),
        HighType::Struct { is_pod, .. } => *is_pod,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use kor_base::Arena;

    use super::*;
    use crate::high::ir::{EXEC_ENTRY, HighBlock, HighInst, HighValue};
    use crate::high::types::{AliasDomain, HighCallingConv, MemEffect};

    fn make_inst(op: HighOp, results: Vec<HighValId>, uses_mask: u64) -> HighInst {
        HighInst {
            op,
            results,
            domain: AliasDomain::Pure,
            effect: MemEffect::Pure,
            uses_mask,
        }
    }

    #[test]
    fn alias_domain_lattice_respects_raw_top_and_local_slot() {
        assert!(!AliasDomain::LocalSlot(1).may_alias(AliasDomain::LocalSlot(2)));
        assert!(AliasDomain::LocalSlot(1).may_alias(AliasDomain::LocalSlot(1)));
        assert!(!AliasDomain::LocalSlot(1).may_alias(AliasDomain::RawUnknown));
        let f0 = AliasDomain::DisjointField {
            type_id: 7,
            field_mask: 0b01,
        };
        let f1 = AliasDomain::DisjointField {
            type_id: 7,
            field_mask: 0b10,
        };
        assert!(!f0.may_alias(f1));
        assert!(f0.may_alias(AliasDomain::RawUnknown));
        assert!(AliasDomain::HeapUnknown.may_alias(AliasDomain::RawUnknown));
    }

    #[test]
    fn rejects_zero_target_abi_id() {
        let module = HighModule::new("bad_target", 0);
        let errs = verify_high_module(&module, u64::MAX).unwrap_err();
        assert_eq!(errs[0].code, DiagCode::KbcMalformedHeader);
    }

    #[test]
    fn verifies_slot_explode_seal_and_partial_drop_error_path() {
        let mut module = HighModule::new("build_pair", 0xCAFE_BABE_1234_5678);
        let i32_ty = module.types.alloc(HighType::I32);
        let bool_ty = module.types.alloc(HighType::Bool);
        let pair_ty = module.types.alloc(HighType::Struct {
            name: "Pair".into(),
            fields: vec![i32_ty, i32_ty],
            is_pod: true,
        });
        let slot_pair = module.types.alloc(HighType::Slot(pair_ty));
        let slot_i32 = module.types.alloc(HighType::Slot(i32_ty));
        let init_i32 = module.types.alloc(HighType::InitTok(i32_ty));
        let init_pair = module.types.alloc(HighType::InitTok(pair_ty));

        let mut values = Arena::new();
        let dst = values.alloc(HighValue { ty: slot_pair });
        let sa = values.alloc(HighValue { ty: slot_i32 });
        let sb = values.alloc(HighValue { ty: slot_i32 });
        let c1 = values.alloc(HighValue { ty: i32_ty });
        let ta = values.alloc(HighValue { ty: init_i32 });
        let flag = values.alloc(HighValue { ty: bool_ty });
        let c2 = values.alloc(HighValue { ty: i32_ty });
        let tb = values.alloc(HighValue { ty: init_i32 });
        let tpair = values.alloc(HighValue { ty: init_pair });

        let mut insts = Arena::new();
        let i_explode = insts.alloc(make_inst(
            HighOp::SlotExplode { slot: dst },
            vec![sa, sb],
            0,
        ));
        let i_c1 = insts.alloc(make_inst(
            HighOp::ConstInt {
                ty: i32_ty,
                value: 1,
            },
            vec![c1],
            0,
        ));
        let i_wa = insts.alloc(make_inst(
            HighOp::SlotWrite {
                slot: sa,
                value: c1,
            },
            vec![ta],
            0,
        ));
        let i_flag = insts.alloc(make_inst(HighOp::ConstBool(true), vec![flag], 0));

        let i_c2 = insts.alloc(make_inst(
            HighOp::ConstInt {
                ty: i32_ty,
                value: 2,
            },
            vec![c2],
            0,
        ));
        let i_wb = insts.alloc(make_inst(
            HighOp::SlotWrite {
                slot: sb,
                value: c2,
            },
            vec![tb],
            0,
        ));
        let i_seal = insts.alloc(make_inst(
            HighOp::SlotSeal {
                tokens: vec![ta, tb],
                dst_ty: pair_ty,
            },
            vec![tpair],
            0,
        ));

        let i_drop_a = insts.alloc(make_inst(HighOp::SlotDrop { token: ta }, vec![], 0));
        let i_abandon_b = insts.alloc(make_inst(HighOp::SlotAbandon { slot: sb }, vec![], 0));

        let mut blocks = Arena::new();
        let bb_ok = blocks.alloc(HighBlock {
            params: vec![],
            insts: vec![i_c2, i_wb, i_seal],
            terminator: HighTerminator::Ret(Some(tpair)),
            loop_hint: None,
            is_cold: false,
        });
        let bb_err = blocks.alloc(HighBlock {
            params: vec![],
            insts: vec![i_drop_a, i_abandon_b],
            terminator: HighTerminator::Ret(None),
            loop_hint: None,
            is_cold: true,
        });
        let bb0 = blocks.alloc(HighBlock {
            params: vec![dst],
            insts: vec![i_explode, i_c1, i_wa, i_flag],
            terminator: HighTerminator::CondBr {
                cond: flag,
                then_target: BlockTarget {
                    block: bb_ok,
                    args: vec![],
                },
                else_target: BlockTarget {
                    block: bb_err,
                    args: vec![],
                },
            },
            loop_hint: None,
            is_cold: false,
        });

        module.funcs.alloc(HighFunc {
            name: "buildPair".into(),
            params: vec![slot_pair],
            result: init_pair,
            calling_conv: HighCallingConv::Kor,
            exec_model_mask: EXEC_ENTRY,
            uses_mask: 0,
            forbids_mask: 0,
            values,
            insts,
            blocks,
            entry: bb0,
        });

        assert_eq!(verify_high_module(&module, u64::MAX), Ok(()));
    }

    #[test]
    fn rejects_secret_branch_and_invalid_freeze_and_yield_forbids() {
        let mut module = HighModule::new("security", 0x1234);
        let bool_ty = module.types.alloc(HighType::Bool);
        let secret_bool = module.types.alloc(HighType::Secret(bool_ty));
        let frame_ty = module.types.alloc(HighType::YieldFrame {
            frame_id: 1,
            forbids_mask: 0b10,
        });

        let mut values = Arena::new();
        let sec = values.alloc(HighValue { ty: secret_bool });
        let frame = values.alloc(HighValue { ty: frame_ty });
        let bad_freeze = values.alloc(HighValue { ty: bool_ty });

        let mut insts = Arena::new();
        let i_freeze = insts.alloc(make_inst(
            HighOp::FreezeAny { ty: bool_ty },
            vec![bad_freeze],
            0b10,
        ));
        let i_exit = insts.alloc(make_inst(HighOp::CallYieldExit { frame }, vec![], 0));

        let mut blocks = Arena::new();
        let bb_end = blocks.alloc(HighBlock {
            params: vec![],
            insts: vec![],
            terminator: HighTerminator::Ret(None),
            loop_hint: None,
            is_cold: false,
        });
        let bb0 = blocks.alloc(HighBlock {
            params: vec![sec, frame],
            insts: vec![i_freeze, i_exit],
            terminator: HighTerminator::CondBr {
                cond: sec,
                then_target: BlockTarget {
                    block: bb_end,
                    args: vec![],
                },
                else_target: BlockTarget {
                    block: bb_end,
                    args: vec![],
                },
            },
            loop_hint: None,
            is_cold: false,
        });

        module.funcs.alloc(HighFunc {
            name: "bad".into(),
            params: vec![secret_bool, frame_ty],
            result: bool_ty,
            calling_conv: HighCallingConv::Kor,
            exec_model_mask: EXEC_ENTRY,
            uses_mask: 0,
            forbids_mask: 0,
            values,
            insts,
            blocks,
            entry: bb0,
        });

        let errs = verify_high_module(&module, u64::MAX).unwrap_err();
        let codes: Vec<DiagCode> = errs.iter().map(|e| e.code).collect();
        assert!(codes.contains(&DiagCode::KirPortTypeMismatch));
        assert!(codes.contains(&DiagCode::KirLinearEdgeViolation));
    }
}
