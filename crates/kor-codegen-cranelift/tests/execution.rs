#![allow(clippy::unwrap_used, unsafe_code)]

use kor_codegen_cranelift::{CodegenError, compile_jit, emit_object};
use kor_kir::{CallingConv, KirBuilder, KirOp, KirRegionId, KirType, KirTypeId, KirValId, Omega};

fn finish_lambda(mut builder: KirBuilder, name: &str, sig: KirTypeId, root: KirRegionId) -> Omega {
    let draft = builder.begin_lambda(name, sig, CallingConv::Kor);
    builder.finish_lambda(draft, root);
    builder.finish()
}

fn binary_module(name: &str, kind: BinaryKind) -> Omega {
    let mut builder = KirBuilder::new(name);
    let i32_ty = builder.ty_i32();
    let lhs = builder.alloc_value(i32_ty);
    let rhs = builder.alloc_value(i32_ty);
    let root = builder.begin_region(vec![lhs, rhs]).unwrap();
    let result = match kind {
        BinaryKind::Exact => builder.emit_add_exact(i32_ty, lhs, rhs).unwrap(),
        BinaryKind::Wrap => builder.emit_add_wrap(i32_ty, lhs, rhs).unwrap(),
        BinaryKind::Sat => builder.emit_add_sat(i32_ty, lhs, rhs).unwrap(),
    };
    builder.finish_region(root, vec![result]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty, i32_ty], vec![i32_ty]);
    finish_lambda(builder, name, sig, root)
}

#[derive(Copy, Clone)]
enum BinaryKind {
    Exact,
    Wrap,
    Sat,
}

fn abs_module() -> Omega {
    let mut builder = KirBuilder::new("abs");
    let i32_ty = builder.ty_i32();
    let bool_ty = builder.ty_bool();
    let x = builder.alloc_value(i32_ty);
    let root = builder.begin_region(vec![x]).unwrap();
    let zero = builder.emit_const_int(i32_ty, 0).unwrap();
    let cond = builder
        .emit_op(KirOp::CmpSlt(x, zero), vec![bool_ty])
        .unwrap()[0];

    let then_x = builder.alloc_value(i32_ty);
    let then_region = builder.begin_region(vec![then_x]).unwrap();
    let negated = builder
        .emit_op(KirOp::SubWrap(zero, then_x), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(then_region, vec![negated]).unwrap();

    let else_x = builder.alloc_value(i32_ty);
    let else_region = builder.begin_region(vec![else_x]).unwrap();
    builder.finish_region(else_region, vec![else_x]).unwrap();

    let gamma = builder
        .emit_gamma(cond, vec![x], vec![then_region, else_region], vec![i32_ty])
        .unwrap();
    builder.finish_region(root, vec![gamma[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    finish_lambda(builder, "abs", sig, root)
}

fn factorial_module() -> Omega {
    let mut builder = KirBuilder::new("factorial");
    let i64_ty = builder.ty(KirType::I64);
    let bool_ty = builder.ty_bool();
    let n = builder.alloc_value(i64_ty);
    let root = builder.begin_region(vec![n]).unwrap();
    let one = builder.emit_const_int(i64_ty, 1).unwrap();
    let zero = builder.emit_const_int(i64_ty, 0).unwrap();

    let body_n = builder.alloc_value(i64_ty);
    let body_acc = builder.alloc_value(i64_ty);
    let body = builder.begin_region(vec![body_n, body_acc]).unwrap();
    let condition = builder
        .emit_op(KirOp::CmpSgt(body_n, zero), vec![bool_ty])
        .unwrap()[0];

    let then_n = builder.alloc_value(i64_ty);
    let then_acc = builder.alloc_value(i64_ty);
    let then_region = builder.begin_region(vec![then_n, then_acc]).unwrap();
    let n_next = builder
        .emit_op(KirOp::SubWrap(then_n, one), vec![i64_ty])
        .unwrap()[0];
    let acc_next = builder
        .emit_op(KirOp::MulWrap(then_acc, then_n), vec![i64_ty])
        .unwrap()[0];
    builder
        .finish_region(then_region, vec![n_next, acc_next])
        .unwrap();

    let else_n = builder.alloc_value(i64_ty);
    let else_acc = builder.alloc_value(i64_ty);
    let else_region = builder.begin_region(vec![else_n, else_acc]).unwrap();
    builder
        .finish_region(else_region, vec![else_n, else_acc])
        .unwrap();

    let gamma = builder
        .emit_gamma(
            condition,
            vec![body_n, body_acc],
            vec![then_region, else_region],
            vec![i64_ty, i64_ty],
        )
        .unwrap();
    builder
        .finish_region(body, vec![gamma[0], gamma[1], condition])
        .unwrap();

    let theta = builder
        .emit_theta(vec![n, one], body, 2, vec![i64_ty, i64_ty])
        .unwrap();
    builder.finish_region(root, vec![theta[1]]).unwrap();
    let sig = builder.ty_fn_sig(vec![i64_ty], vec![i64_ty]);
    finish_lambda(builder, "factorial", sig, root)
}

fn call_module() -> Omega {
    let mut builder = KirBuilder::new("call");
    let i32_ty = builder.ty_i32();

    let inc_x = builder.alloc_value(i32_ty);
    let inc_root = builder.begin_region(vec![inc_x]).unwrap();
    let one = builder.emit_const_int(i32_ty, 1).unwrap();
    let inc_result = builder
        .emit_op(KirOp::AddWrap(inc_x, one), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(inc_root, vec![inc_result]).unwrap();
    let inc_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let inc_draft = builder.begin_lambda("inc", inc_sig, CallingConv::Kor);
    let inc = builder.finish_lambda(inc_draft, inc_root);

    let main_x = builder.alloc_value(i32_ty);
    let main_root = builder.begin_region(vec![main_x]).unwrap();
    let called = builder.emit_call(inc, vec![main_x], vec![i32_ty]).unwrap();
    builder.finish_region(main_root, vec![called[0]]).unwrap();
    let main_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let main_draft = builder.begin_lambda("call_main", main_sig, CallingConv::Kor);
    builder.finish_lambda(main_draft, main_root);
    builder.finish()
}

fn array_slice_module() -> Omega {
    let mut builder = KirBuilder::new("array_slice");
    let i64_ty = builder.ty(KirType::I64);
    let usize_ty = builder.ty(KirType::Usize);
    let state_ty = builder.ty_state_mem();
    let array_ty = builder.ty(KirType::Array {
        elem: i64_ty,
        len: 4,
        stride: 8,
        align: 8,
    });
    let array_ptr_ty = builder.ty(KirType::Ptr {
        pointee: array_ty,
        mutable: true,
    });
    let slice_ty = builder.ty(KirType::Slice {
        elem: i64_ty,
        mutable: false,
    });
    let slice_ptr_ty = builder.ty(KirType::Ptr {
        pointee: i64_ty,
        mutable: false,
    });
    let elem_mut_ty = builder.ty(KirType::Ptr {
        pointee: i64_ty,
        mutable: true,
    });
    let x = builder.alloc_value(i64_ty);
    let memory = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![x, memory]).unwrap();
    let slot = builder
        .emit_op(KirOp::StackSlot { elem_ty: array_ty }, vec![array_ptr_ty])
        .unwrap()[0];
    let mut mem = memory;
    for index in 0..4 {
        let idx = builder.emit_const_int(usize_ty, index).unwrap();
        let ptr = builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr: slot,
                    index: idx,
                    elem_stride: 8,
                },
                vec![elem_mut_ty],
            )
            .unwrap()[0];
        mem = builder
            .emit_op(KirOp::MemStore { mem, ptr, value: x }, vec![state_ty])
            .unwrap()[0];
    }
    let len = builder.emit_const_int(usize_ty, 4).unwrap();
    let slice = builder
        .emit_op(
            KirOp::SliceMake {
                ptr: slot,
                len,
                slice_ty,
            },
            vec![slice_ty],
        )
        .unwrap()[0];
    let data = builder
        .emit_op(KirOp::SlicePtr(slice), vec![slice_ptr_ty])
        .unwrap()[0];
    let length = builder
        .emit_op(KirOp::SliceLen(slice), vec![usize_ty])
        .unwrap()[0];
    let mut sum = builder.emit_const_int(i64_ty, 0).unwrap();
    for index in 0..4 {
        let idx = builder.emit_const_int(usize_ty, index).unwrap();
        builder
            .emit_op(
                KirOp::BoundsCheck {
                    index: idx,
                    len: length,
                },
                Vec::new(),
            )
            .unwrap();
        let ptr = builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr: data,
                    index: idx,
                    elem_stride: 8,
                },
                vec![slice_ptr_ty],
            )
            .unwrap()[0];
        let loaded = builder
            .emit_op(KirOp::MemLoad { mem, ptr }, vec![i64_ty, state_ty])
            .unwrap();
        mem = loaded[1];
        sum = builder
            .emit_op(KirOp::AddWrap(sum, loaded[0]), vec![i64_ty])
            .unwrap()[0];
    }
    builder.emit_op(KirOp::Consume(mem), Vec::new()).unwrap();
    builder.finish_region(root, vec![sum]).unwrap();
    let sig = builder.ty_fn_sig(vec![i64_ty, state_ty], vec![i64_ty]);
    finish_lambda(builder, "array_slice_sum", sig, root)
}

#[test]
fn jit_array_and_slice_sum() {
    let module = compile_jit(&array_slice_module()).unwrap();
    assert_eq!(module.call_i64("array_slice_sum", 3).unwrap(), 12);
}

fn float_module() -> Omega {
    let mut builder = KirBuilder::new("float");
    let f64_ty = builder.ty(KirType::F64);
    let i32_ty = builder.ty_i32();

    let root = builder.begin_region(vec![]).unwrap();
    let twelve = builder.emit_const_float(f64_ty, 12.5f64.to_bits()).unwrap();
    let three = builder.emit_const_float(f64_ty, 3.0f64.to_bits()).unwrap();
    let four_half = builder.emit_const_float(f64_ty, 4.5f64.to_bits()).unwrap();
    let two = builder.emit_const_float(f64_ty, 2.0f64.to_bits()).unwrap();
    let product = builder
        .emit_op(KirOp::FMul(twelve, three), vec![f64_ty])
        .unwrap()[0];
    let sum = builder
        .emit_op(KirOp::FAdd(product, four_half), vec![f64_ty])
        .unwrap()[0];
    let halved = builder
        .emit_op(KirOp::FDiv(sum, two), vec![f64_ty])
        .unwrap()[0];
    builder.finish_region(root, vec![halved]).unwrap();
    let sig = builder.ty_fn_sig(vec![], vec![f64_ty]);
    let draft = builder.begin_lambda("entropy", sig, CallingConv::Kor);
    builder.finish_lambda(draft, root);

    let trunc_root = builder.begin_region(vec![]).unwrap();
    let pi = builder.emit_const_float(f64_ty, 3.75f64.to_bits()).unwrap();
    let neg = builder.emit_op(KirOp::FNeg(pi), vec![f64_ty]).unwrap()[0];
    let truncated = builder
        .emit_op(KirOp::FloatToI32Sat(neg), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(trunc_root, vec![truncated]).unwrap();
    let trunc_sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    let draft = builder.begin_lambda("truncate", trunc_sig, CallingConv::Kor);
    builder.finish_lambda(draft, trunc_root);

    let f32_ty = builder.ty(KirType::F32);
    let f32_root = builder.begin_region(vec![]).unwrap();
    let nine = builder
        .emit_const_float(f32_ty, u64::from(9.75f32.to_bits()))
        .unwrap();
    let three_f32 = builder
        .emit_const_float(f32_ty, u64::from(3.0f32.to_bits()))
        .unwrap();
    let product32 = builder
        .emit_op(KirOp::FMul(nine, three_f32), vec![f32_ty])
        .unwrap()[0];
    let truncated32 = builder
        .emit_op(KirOp::FloatToI32Sat(product32), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(f32_root, vec![truncated32]).unwrap();
    let f32_sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    let draft = builder.begin_lambda("f32path", f32_sig, CallingConv::Kor);
    builder.finish_lambda(draft, f32_root);
    builder.finish()
}

#[test]
fn jit_float_arithmetic_and_saturating_trunc() {
    let module = compile_jit(&float_module()).unwrap();
    assert_eq!(module.call_f64_0("entropy").unwrap(), 21.0);
    assert_eq!(module.call_i32_0("truncate").unwrap(), -3);
    assert_eq!(module.call_i32_0("f32path").unwrap(), 29);
}

fn memory_module() -> Omega {
    let mut builder = KirBuilder::new("memory");
    let i64_ty = builder.ty(KirType::I64);
    let state_ty = builder.ty_state_mem();
    let ptr_ty = builder.ty(KirType::Ptr {
        pointee: i64_ty,
        mutable: true,
    });
    let x = builder.alloc_value(i64_ty);
    let memory = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![x, memory]).unwrap();
    let five = builder.emit_const_int(i64_ty, 5).unwrap();
    let sum = builder
        .emit_op(KirOp::AddWrap(x, five), vec![i64_ty])
        .unwrap()[0];
    let ptr = builder
        .emit_op(KirOp::StackSlot { elem_ty: i64_ty }, vec![ptr_ty])
        .unwrap()[0];
    let next_memory = builder
        .emit_op(
            KirOp::MemStore {
                mem: memory,
                ptr,
                value: sum,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoad {
                mem: next_memory,
                ptr,
            },
            vec![i64_ty, state_ty],
        )
        .unwrap();
    builder
        .emit_op(KirOp::Consume(loaded[1]), Vec::new())
        .unwrap();
    builder.finish_region(root, vec![loaded[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![i64_ty, state_ty], vec![i64_ty]);
    finish_lambda(builder, "roundtrip", sig, root)
}

fn leaky_module() -> Omega {
    let mut builder = KirBuilder::new("leak");
    let i32_ty = builder.ty_i32();
    let linear_ty = builder.ty_linear(i32_ty);
    let linear = builder.alloc_value(linear_ty);
    let root = builder.begin_region(vec![linear]).unwrap();
    builder.finish_region(root, Vec::new()).unwrap();
    builder.finish()
}

#[test]
fn jit_add_exact_and_wrap() {
    let exact = compile_jit(&binary_module("add_exact", BinaryKind::Exact)).unwrap();
    assert_eq!(exact.call_i32_i32("add_exact", 20, 22).unwrap(), 42);

    let wrap = compile_jit(&binary_module("add_wrap", BinaryKind::Wrap)).unwrap();
    assert_eq!(
        wrap.call_i32_i32("add_wrap", i32::MAX, 1).unwrap(),
        i32::MIN
    );
}

#[test]
fn jit_add_sat_clamps() {
    let sat = compile_jit(&binary_module("add_sat", BinaryKind::Sat)).unwrap();
    assert_eq!(sat.call_i32_i32("add_sat", i32::MAX, 10).unwrap(), i32::MAX);
    assert_eq!(
        sat.call_i32_i32("add_sat", i32::MIN, -10).unwrap(),
        i32::MIN
    );
}

#[test]
fn jit_gamma_abs() {
    let module = compile_jit(&abs_module()).unwrap();
    assert_eq!(module.call_i32("abs", -42).unwrap(), 42);
    assert_eq!(module.call_i32("abs", 17).unwrap(), 17);
}

#[test]
fn jit_theta_factorial() {
    let module = compile_jit(&factorial_module()).unwrap();
    assert_eq!(module.call_i64("factorial", 0).unwrap(), 1);
    assert_eq!(module.call_i64("factorial", 6).unwrap(), 720);
    assert_eq!(module.call_i64("factorial", 10).unwrap(), 3_628_800);
}

#[test]
fn jit_call_between_lambdas() {
    let module = compile_jit(&call_module()).unwrap();
    assert_eq!(module.call_i32("call_main", 41).unwrap(), 42);
}

#[test]
fn jit_stack_load_store_with_linear_mem_state() {
    let module = compile_jit(&memory_module()).unwrap();
    assert_eq!(module.call_i64("roundtrip", 37).unwrap(), 42);
}

fn result_roundtrip_module() -> Omega {
    let mut builder = KirBuilder::new("result");
    let i32_ty = builder.ty_i32();
    let u8_ty = builder.ty(KirType::U8);
    let bool_ty = builder.ty_bool();
    let result_ty = builder.ty(KirType::Result {
        ok: i32_ty,
        err: u8_ty,
    });

    let x = builder.alloc_value(i32_ty);
    let root = builder.begin_region(vec![x]).unwrap();
    let zero = builder.emit_const_int(i32_ty, 0).unwrap();
    let cond = builder
        .emit_op(KirOp::CmpSge(x, zero), vec![bool_ty])
        .unwrap()[0];

    let then_param = builder.alloc_value(i32_ty);
    let then_region = builder.begin_region(vec![then_param]).unwrap();
    let ok_result = builder
        .emit_op(
            KirOp::ResultOk {
                ok_val: Some(then_param),
                result_ty,
            },
            vec![result_ty],
        )
        .unwrap()[0];
    builder.finish_region(then_region, vec![ok_result]).unwrap();

    let else_param = builder.alloc_value(i32_ty);
    let else_region = builder.begin_region(vec![else_param]).unwrap();
    let err_seven = builder.emit_const_int(u8_ty, 7).unwrap();
    let err_result = builder
        .emit_op(
            KirOp::ResultErr {
                err_val: err_seven,
                result_ty,
            },
            vec![result_ty],
        )
        .unwrap()[0];
    builder
        .finish_region(else_region, vec![err_result])
        .unwrap();

    let make_gamma = builder
        .emit_gamma(
            cond,
            vec![x],
            vec![then_region, else_region],
            vec![result_ty],
        )
        .unwrap();
    builder.finish_region(root, vec![make_gamma[0]]).unwrap();
    let make_sig = builder.ty_fn_sig(vec![i32_ty], vec![result_ty]);
    let make_draft = builder.begin_lambda("make_result", make_sig, CallingConv::Kor);
    let make_result = builder.finish_lambda(make_draft, root);

    let probe_x = builder.alloc_value(i32_ty);
    let probe_root = builder.begin_region(vec![probe_x]).unwrap();
    let called = builder
        .emit_call(make_result, vec![probe_x], vec![result_ty])
        .unwrap();
    let is_ok = builder
        .emit_op(KirOp::ResultIsOk(called[0]), vec![bool_ty])
        .unwrap()[0];

    let ok_param = builder.alloc_value(result_ty);
    let ok_region = builder.begin_region(vec![ok_param]).unwrap();
    let ok_val = builder
        .emit_op(KirOp::ResultUnwrapOk(ok_param), vec![i32_ty])
        .unwrap()[0];
    let hundred = builder.emit_const_int(i32_ty, 100).unwrap();
    let sum = builder
        .emit_op(KirOp::AddWrap(ok_val, hundred), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(ok_region, vec![sum]).unwrap();

    let err_param = builder.alloc_value(result_ty);
    let err_region = builder.begin_region(vec![err_param]).unwrap();
    let err_val = builder
        .emit_op(KirOp::ResultUnwrapErr(err_param), vec![u8_ty])
        .unwrap()[0];
    let seven = builder.emit_const_int(u8_ty, 7).unwrap();
    let is_seven = builder
        .emit_op(KirOp::CmpEq(err_val, seven), vec![bool_ty])
        .unwrap()[0];

    let match_region = builder.begin_region(Vec::new()).unwrap();
    let v201 = builder.emit_const_int(i32_ty, 201).unwrap();
    builder.finish_region(match_region, vec![v201]).unwrap();
    let other_region = builder.begin_region(Vec::new()).unwrap();
    let v202 = builder.emit_const_int(i32_ty, 202).unwrap();
    builder.finish_region(other_region, vec![v202]).unwrap();
    let inner_gamma = builder
        .emit_gamma(
            is_seven,
            Vec::new(),
            vec![match_region, other_region],
            vec![i32_ty],
        )
        .unwrap();
    builder
        .finish_region(err_region, vec![inner_gamma[0]])
        .unwrap();

    let probe_gamma = builder
        .emit_gamma(
            is_ok,
            vec![called[0]],
            vec![ok_region, err_region],
            vec![i32_ty],
        )
        .unwrap();
    builder
        .finish_region(probe_root, vec![probe_gamma[0]])
        .unwrap();
    let probe_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let probe_draft = builder.begin_lambda("result_probe", probe_sig, CallingConv::Kor);
    builder.finish_lambda(probe_draft, probe_root);
    builder.finish()
}

#[test]
fn jit_result_ok_err_roundtrip() {
    let module = compile_jit(&result_roundtrip_module()).unwrap();
    assert_eq!(module.call_i32("result_probe", 5).unwrap(), 105);
    assert_eq!(module.call_i32("result_probe", 0).unwrap(), 100);
    assert_eq!(module.call_i32("result_probe", -1).unwrap(), 201);
}

#[derive(Copy, Clone)]
enum CheckedKind {
    Add,
    Sub,
    Mul,
    Div,
}

fn checked_probe_module(kind: CheckedKind) -> Omega {
    let mut builder = KirBuilder::new("checked");
    let i32_ty = builder.ty_i32();
    let bool_ty = builder.ty_bool();
    let option_ty = builder.ty(KirType::Option(i32_ty));
    let lhs = builder.alloc_value(i32_ty);
    let rhs = builder.alloc_value(i32_ty);
    let root = builder.begin_region(vec![lhs, rhs]).unwrap();
    let op = match kind {
        CheckedKind::Add => KirOp::AddChecked(lhs, rhs),
        CheckedKind::Sub => KirOp::SubChecked(lhs, rhs),
        CheckedKind::Mul => KirOp::MulChecked(lhs, rhs),
        CheckedKind::Div => KirOp::DivChecked(lhs, rhs),
    };
    let checked = builder.emit_op(op, vec![option_ty]).unwrap()[0];
    let cond = builder
        .emit_op(KirOp::OptionIsSome(checked), vec![bool_ty])
        .unwrap()[0];

    let then_region = builder.begin_region(vec![]).unwrap();
    let payload = builder
        .emit_op(KirOp::OptionUnwrap(checked), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(then_region, vec![payload]).unwrap();

    let else_region = builder.begin_region(vec![]).unwrap();
    let none = builder.emit_const_int(i32_ty, -1).unwrap();
    builder.finish_region(else_region, vec![none]).unwrap();

    let gamma = builder
        .emit_gamma(cond, vec![], vec![then_region, else_region], vec![i32_ty])
        .unwrap();
    builder.finish_region(root, vec![gamma[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty, i32_ty], vec![i32_ty]);
    finish_lambda(builder, "checked_probe", sig, root)
}

#[test]
fn jit_checked_arithmetic_and_option() {
    let add = compile_jit(&checked_probe_module(CheckedKind::Add)).unwrap();
    assert_eq!(add.call_i32_i32("checked_probe", i32::MAX, 1).unwrap(), -1);
    assert_eq!(add.call_i32_i32("checked_probe", 20, 22).unwrap(), 42);

    let div = compile_jit(&checked_probe_module(CheckedKind::Div)).unwrap();
    assert_eq!(div.call_i32_i32("checked_probe", 10, 0).unwrap(), -1);
    assert_eq!(div.call_i32_i32("checked_probe", i32::MIN, -1).unwrap(), -1);
    assert_eq!(div.call_i32_i32("checked_probe", 42, 2).unwrap(), 21);

    let sub = compile_jit(&checked_probe_module(CheckedKind::Sub)).unwrap();
    assert_eq!(sub.call_i32_i32("checked_probe", i32::MIN, 1).unwrap(), -1);
    assert_eq!(sub.call_i32_i32("checked_probe", 50, 8).unwrap(), 42);

    let mul = compile_jit(&checked_probe_module(CheckedKind::Mul)).unwrap();
    assert_eq!(mul.call_i32_i32("checked_probe", i32::MAX, 2).unwrap(), -1);
    assert_eq!(mul.call_i32_i32("checked_probe", 6, 7).unwrap(), 42);
}

fn tagged_union_module() -> Omega {
    let mut builder = KirBuilder::new("tagged_union");
    let i64_ty = builder.ty(KirType::I64);
    let u8_ty = builder.ty(KirType::U8);
    let state_ty = builder.ty_state_mem();
    let union_ty = builder.ty(KirType::TaggedUnion {
        name: "Shape".into(),
        tag_ty: u8_ty,
        variants: vec![
            kor_kir::KirUnionVariant {
                fields: Vec::new(),
                field_offsets: Vec::new(),
            },
            kor_kir::KirUnionVariant {
                fields: vec![i64_ty],
                field_offsets: vec![8],
            },
            kor_kir::KirUnionVariant {
                fields: vec![i64_ty, i64_ty],
                field_offsets: vec![8, 16],
            },
        ],
        size: 24,
        align: 8,
    });
    let union_ptr_ty = builder.ty(KirType::Ptr {
        pointee: union_ty,
        mutable: true,
    });
    let tag_ptr_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: true,
    });
    let field_ptr_ty = builder.ty(KirType::Ptr {
        pointee: i64_ty,
        mutable: true,
    });
    let x = builder.alloc_value(i64_ty);
    let memory = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![x, memory]).unwrap();
    let slot = builder
        .emit_op(KirOp::StackSlot { elem_ty: union_ty }, vec![union_ptr_ty])
        .unwrap()[0];
    let tag = builder.emit_const_int(u8_ty, 2).unwrap();
    let tag_ptr = builder
        .emit_op(KirOp::TagPtr { base_ptr: slot }, vec![tag_ptr_ty])
        .unwrap()[0];
    let mut mem = builder
        .emit_op(
            KirOp::MemStore {
                mem: memory,
                ptr: tag_ptr,
                value: tag,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let first = builder
        .emit_op(
            KirOp::VariantFieldPtr {
                base_ptr: slot,
                variant_index: 2,
                field_index: 0,
                byte_offset: 8,
            },
            vec![field_ptr_ty],
        )
        .unwrap()[0];
    mem = builder
        .emit_op(
            KirOp::MemStore {
                mem,
                ptr: first,
                value: x,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let one = builder.emit_const_int(i64_ty, 1).unwrap();
    let second_value = builder
        .emit_op(KirOp::AddWrap(x, one), vec![i64_ty])
        .unwrap()[0];
    let second = builder
        .emit_op(
            KirOp::VariantFieldPtr {
                base_ptr: slot,
                variant_index: 2,
                field_index: 1,
                byte_offset: 16,
            },
            vec![field_ptr_ty],
        )
        .unwrap()[0];
    mem = builder
        .emit_op(
            KirOp::MemStore {
                mem,
                ptr: second,
                value: second_value,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let loaded_first = builder
        .emit_op(KirOp::MemLoad { mem, ptr: first }, vec![i64_ty, state_ty])
        .unwrap();
    let loaded_second = builder
        .emit_op(
            KirOp::MemLoad {
                mem: loaded_first[1],
                ptr: second,
            },
            vec![i64_ty, state_ty],
        )
        .unwrap();
    let sum = builder
        .emit_op(
            KirOp::AddWrap(loaded_first[0], loaded_second[0]),
            vec![i64_ty],
        )
        .unwrap()[0];
    builder
        .emit_op(KirOp::Consume(loaded_second[1]), Vec::new())
        .unwrap();
    builder.finish_region(root, vec![sum]).unwrap();
    let sig = builder.ty_fn_sig(vec![i64_ty, state_ty], vec![i64_ty]);
    finish_lambda(builder, "tagged_union_sum", sig, root)
}

#[test]
fn jit_tagged_union_layout_and_fields() {
    let module = compile_jit(&tagged_union_module()).unwrap();
    assert_eq!(module.call_i64("tagged_union_sum", 5).unwrap(), 11);
}

#[test]
fn object_emission_produces_valid_host_binary() {
    let object = emit_object(&binary_module("object_add", BinaryKind::Exact)).unwrap();
    assert!(!object.is_empty());

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    assert!(object.starts_with(&[0x64, 0x86]));

    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    assert!(object.starts_with(&[0x64, 0xaa]));

    #[cfg(target_os = "linux")]
    assert!(object.starts_with(b"\x7fELF"));

    #[cfg(target_os = "macos")]
    assert!(
        object.starts_with(&[0xCF, 0xFA, 0xED, 0xFE])
            || object.starts_with(&[0xFE, 0xED, 0xFA, 0xCF])
    );
}

#[test]
fn rejects_unverified_kir_before_codegen() {
    let omega = leaky_module();
    assert!(matches!(
        compile_jit(&omega),
        Err(CodegenError::VerificationFailed(_))
    ));
    assert!(matches!(
        emit_object(&omega),
        Err(CodegenError::VerificationFailed(_))
    ));
}

fn rodata_extern_module() -> Omega {
    let mut builder = KirBuilder::new("rodata_extern");
    let u8_ty = builder.ty_u8();
    let i64_ty = builder.ty(KirType::I64);
    let usize_ty = builder.ty(KirType::Usize);
    let state_ty = builder.ty_state_mem();
    let void_ty = builder.ty_void();
    let ro_ptr_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: false,
    });
    let mut_u8_ptr_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: true,
    });
    let i64_ptr_ty = builder.ty(KirType::Ptr {
        pointee: i64_ty,
        mutable: true,
    });
    let alloc_sig = builder.ty_fn_sig(
        vec![usize_ty, usize_ty, state_ty],
        vec![mut_u8_ptr_ty, state_ty],
    );
    let alloc = builder.declare_extern("__kor_pal_alloc", alloc_sig, CallingConv::C);
    let free_sig = builder.ty_fn_sig(
        vec![mut_u8_ptr_ty, usize_ty, usize_ty, state_ty],
        vec![void_ty, state_ty],
    );
    let free = builder.declare_extern("__kor_pal_free", free_sig, CallingConv::C);
    let delta = builder.add_delta("__kor_rodata_roundtrip", b"KOR".to_vec());

    let memory = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![memory]).unwrap();
    let data = builder
        .emit_op(KirOp::GlobalDataAddr { delta }, vec![ro_ptr_ty])
        .unwrap()[0];
    let ro_loaded = builder
        .emit_op(
            KirOp::MemLoad {
                mem: memory,
                ptr: data,
            },
            vec![u8_ty, state_ty],
        )
        .unwrap();
    let ro_byte = builder
        .emit_op(
            KirOp::IntCast {
                val: ro_loaded[0],
                dst_ty: i64_ty,
            },
            vec![i64_ty],
        )
        .unwrap()[0];
    let bytes = builder.emit_const_int(usize_ty, 8).unwrap();
    let align = builder.emit_const_int(usize_ty, 8).unwrap();
    let allocated = builder
        .emit_op(
            KirOp::ExternCall {
                callee: alloc,
                args: vec![bytes, align, ro_loaded[1]],
            },
            vec![mut_u8_ptr_ty, state_ty],
        )
        .unwrap();
    let slot = builder
        .emit_op(
            KirOp::PtrCast {
                ptr: allocated[0],
                dst_ptr_ty: i64_ptr_ty,
            },
            vec![i64_ptr_ty],
        )
        .unwrap()[0];
    let value = builder.emit_const_int(i64_ty, 42).unwrap();
    let stored = builder
        .emit_op(
            KirOp::MemStore {
                mem: allocated[1],
                ptr: slot,
                value,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let reloaded = builder
        .emit_op(
            KirOp::MemLoad {
                mem: stored,
                ptr: slot,
            },
            vec![i64_ty, state_ty],
        )
        .unwrap();
    let freed = builder
        .emit_op(
            KirOp::ExternCall {
                callee: free,
                args: vec![allocated[0], bytes, align, reloaded[1]],
            },
            vec![void_ty, state_ty],
        )
        .unwrap();
    let sum = builder
        .emit_op(KirOp::AddWrap(reloaded[0], ro_byte), vec![i64_ty])
        .unwrap()[0];
    builder
        .emit_op(KirOp::Consume(freed[1]), Vec::new())
        .unwrap();
    builder.finish_region(root, vec![sum]).unwrap();
    let sig = builder.ty_fn_sig(vec![state_ty], vec![i64_ty]);
    finish_lambda(builder, "rodata_extern_roundtrip", sig, root)
}

#[test]
fn jit_rodata_and_extern_alloc_roundtrip() {
    let module = compile_jit(&rodata_extern_module()).unwrap();
    assert_eq!(module.call_i64_0("rodata_extern_roundtrip").unwrap(), 117);
}

fn bitwise_shift_module() -> Omega {
    let mut builder = KirBuilder::new("bitops");
    let i32_ty = builder.ty_i32();
    let u8_ty = builder.ty_u8();
    let u32_ty = builder.ty(KirType::U32);
    let usize_ty = builder.ty(KirType::Usize);

    let a = builder.alloc_value(i32_ty);
    let b = builder.alloc_value(i32_ty);
    let bit_region = builder.begin_region(vec![a, b]).unwrap();
    let and = builder.emit_op(KirOp::BitAnd(a, b), vec![i32_ty]).unwrap()[0];
    let xor = builder.emit_op(KirOp::BitXor(a, b), vec![i32_ty]).unwrap()[0];
    let mix = builder
        .emit_op(KirOp::BitOr(and, xor), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(bit_region, vec![mix]).unwrap();
    let bit_sig = builder.ty_fn_sig(vec![i32_ty, i32_ty], vec![i32_ty]);
    let bit_lambda = builder.begin_lambda("bitmix", bit_sig, CallingConv::Kor);
    builder.finish_lambda(bit_lambda, bit_region);

    let x = builder.alloc_value(i32_ty);
    let shift_region = builder.begin_region(vec![x]).unwrap();
    let two = builder.emit_const_int(u32_ty, 2).unwrap();
    let shl = builder
        .emit_op(KirOp::ShlExact(x, two), vec![i32_ty])
        .unwrap()[0];
    let negative = builder.emit_const_int(i32_ty, -16).unwrap();
    let shr = builder
        .emit_op(KirOp::ShrExact(negative, two), vec![i32_ty])
        .unwrap()[0];
    let sum = builder
        .emit_op(KirOp::AddExact(shl, shr), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(shift_region, vec![sum]).unwrap();
    let shift_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let shift_lambda = builder.begin_lambda("shifted", shift_sig, CallingConv::Kor);
    builder.finish_lambda(shift_lambda, shift_region);

    let y = builder.alloc_value(i32_ty);
    let not_region = builder.begin_region(vec![y]).unwrap();
    let not = builder.emit_op(KirOp::BitNot(y), vec![i32_ty]).unwrap()[0];
    builder.finish_region(not_region, vec![not]).unwrap();
    let not_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let not_lambda = builder.begin_lambda("bitnot", not_sig, CallingConv::Kor);
    builder.finish_lambda(not_lambda, not_region);

    let delta = builder.add_delta("__kor_slice_test", b"KOR".to_vec());
    let slice_ty = builder.ty(KirType::Slice {
        elem: u8_ty,
        mutable: false,
    });
    let ro_ptr_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: false,
    });
    let slice_region = builder.begin_region(vec![]).unwrap();
    let data = builder
        .emit_op(KirOp::GlobalDataAddr { delta }, vec![ro_ptr_ty])
        .unwrap()[0];
    let len = builder.emit_const_int(usize_ty, 3).unwrap();
    let slice = builder
        .emit_op(
            KirOp::SliceMake {
                ptr: data,
                len,
                slice_ty,
            },
            vec![slice_ty],
        )
        .unwrap()[0];
    builder.finish_region(slice_region, vec![slice]).unwrap();
    let slice_sig = builder.ty_fn_sig(vec![], vec![slice_ty]);
    let slice_lambda = builder.begin_lambda("ro_slice", slice_sig, CallingConv::Kor);
    let slice_lambda_id = builder.finish_lambda(slice_lambda, slice_region);

    let len_region = builder.begin_region(vec![]).unwrap();
    let sliced = builder
        .emit_call(slice_lambda_id, vec![], vec![slice_ty])
        .unwrap();
    let length_value = builder
        .emit_op(KirOp::SliceLen(sliced[0]), vec![usize_ty])
        .unwrap()[0];
    builder
        .finish_region(len_region, vec![length_value])
        .unwrap();
    let len_sig = builder.ty_fn_sig(vec![], vec![usize_ty]);
    let len_lambda = builder.begin_lambda("ro_slice_len", len_sig, CallingConv::Kor);
    builder.finish_lambda(len_lambda, len_region);
    builder.finish()
}

#[test]
fn jit_bitwise_shift_and_slice_return() {
    let module = compile_jit(&bitwise_shift_module()).unwrap();
    assert_eq!(
        module.call_i32_i32("bitmix", 240, 60).unwrap(),
        (240i32 & 60) | (240i32 ^ 60)
    );
    assert_eq!(module.call_i32("shifted", 5).unwrap(), 16);
    assert_eq!(module.call_i32("bitnot", 0).unwrap(), -1);
    assert_eq!(module.call_i64_0("ro_slice_len").unwrap(), 3);
}

fn nested_slice_module() -> Omega {
    let mut builder = KirBuilder::new("nested-slice");
    let i64_ty = builder.ty(KirType::I64);
    let u8_ty = builder.ty(KirType::U8);
    let usize_ty = builder.ty(KirType::Usize);
    let state_ty = builder.ty_state_mem();
    let inner_slice_ty = builder.ty(KirType::Slice {
        elem: u8_ty,
        mutable: false,
    });
    let outer_slice_ty = builder.ty(KirType::Slice {
        elem: inner_slice_ty,
        mutable: false,
    });
    let inner_ptr_ty = builder.ty(KirType::Ptr {
        pointee: inner_slice_ty,
        mutable: false,
    });
    let args = builder.alloc_value(outer_slice_ty);
    let memory = builder.alloc_value(state_ty);
    let region = builder.begin_region(vec![args, memory]).unwrap();

    let zero = builder.emit_const_int(usize_ty, 0).unwrap();
    let count = builder
        .emit_op(KirOp::SliceLen(args), vec![usize_ty])
        .unwrap()[0];
    builder
        .emit_op(
            KirOp::BoundsCheck {
                index: zero,
                len: count,
            },
            vec![],
        )
        .unwrap();
    let base = builder
        .emit_op(KirOp::SlicePtr(args), vec![inner_ptr_ty])
        .unwrap()[0];
    let element = builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr: base,
                index: zero,
                elem_stride: 16,
            },
            vec![inner_ptr_ty],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoad {
                mem: memory,
                ptr: element,
            },
            vec![inner_slice_ty, state_ty],
        )
        .unwrap();
    let bytes_ptr_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: false,
    });
    let bytes = builder
        .emit_op(KirOp::SlicePtr(loaded[0]), vec![bytes_ptr_ty])
        .unwrap()[0];
    let first = builder
        .emit_op(
            KirOp::MemLoad {
                mem: loaded[1],
                ptr: bytes,
            },
            vec![u8_ty, state_ty],
        )
        .unwrap();
    let widened = builder
        .emit_op(
            KirOp::IntCast {
                val: first[0],
                dst_ty: i64_ty,
            },
            vec![i64_ty],
        )
        .unwrap()[0];
    builder
        .finish_region(region, vec![widened, first[1]])
        .unwrap();
    let sig = builder.ty_fn_sig(vec![outer_slice_ty, state_ty], vec![i64_ty, state_ty]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    builder.finish()
}

#[test]
fn jit_slice_in_memory_and_nested_slice_arg() {
    let module = compile_jit(&nested_slice_module()).unwrap();
    assert_eq!(
        module.call_main_with_args(&["abc".to_string()]).unwrap(),
        97
    );
}

fn option_abi_module() -> Omega {
    let mut builder = KirBuilder::new("option-abi");
    let u64_ty = builder.ty(KirType::U64);
    let i64_ty = builder.ty(KirType::I64);
    let f64_ty = builder.ty(KirType::F64);
    let opt_u64 = builder.ty(KirType::Option(u64_ty));
    let opt_i64 = builder.ty(KirType::Option(i64_ty));
    let opt_f64 = builder.ty(KirType::Option(f64_ty));

    let u64_region = builder.begin_region(vec![]).unwrap();
    let max = builder
        .emit_const_int(u64_ty, i128::from(u64::MAX))
        .unwrap();
    let some = builder
        .emit_op(
            KirOp::OptionSome {
                val: max,
                opt_ty: opt_u64,
            },
            vec![opt_u64],
        )
        .unwrap()[0];
    builder.finish_region(u64_region, vec![some]).unwrap();
    let u64_sig = builder.ty_fn_sig(vec![], vec![opt_u64]);
    let u64_lambda = builder.begin_lambda("opt_u64", u64_sig, CallingConv::Kor);
    let u64_lambda_id = builder.finish_lambda(u64_lambda, u64_region);

    let i64_region = builder.begin_region(vec![]).unwrap();
    let min = builder
        .emit_const_int(i64_ty, i128::from(i64::MIN))
        .unwrap();
    let some = builder
        .emit_op(
            KirOp::OptionSome {
                val: min,
                opt_ty: opt_i64,
            },
            vec![opt_i64],
        )
        .unwrap()[0];
    builder.finish_region(i64_region, vec![some]).unwrap();
    let i64_sig = builder.ty_fn_sig(vec![], vec![opt_i64]);
    let i64_lambda = builder.begin_lambda("opt_i64", i64_sig, CallingConv::Kor);
    let i64_lambda_id = builder.finish_lambda(i64_lambda, i64_region);

    let f64_region = builder.begin_region(vec![]).unwrap();
    let three_five = builder.emit_const_float(f64_ty, 3.5f64.to_bits()).unwrap();
    let some = builder
        .emit_op(
            KirOp::OptionSome {
                val: three_five,
                opt_ty: opt_f64,
            },
            vec![opt_f64],
        )
        .unwrap()[0];
    builder.finish_region(f64_region, vec![some]).unwrap();
    let f64_sig = builder.ty_fn_sig(vec![], vec![opt_f64]);
    let f64_lambda = builder.begin_lambda("opt_f64", f64_sig, CallingConv::Kor);
    let f64_lambda_id = builder.finish_lambda(f64_lambda, f64_region);

    let none_region = builder.begin_region(vec![]).unwrap();
    let none = builder
        .emit_op(KirOp::OptionNone { opt_ty: opt_f64 }, vec![opt_f64])
        .unwrap()[0];
    builder.finish_region(none_region, vec![none]).unwrap();
    let none_sig = builder.ty_fn_sig(vec![], vec![opt_f64]);
    let none_lambda = builder.begin_lambda("opt_f64_none", none_sig, CallingConv::Kor);
    let none_lambda_id = builder.finish_lambda(none_lambda, none_region);

    let payload_region = builder.begin_region(vec![]).unwrap();
    let value = builder
        .emit_call(u64_lambda_id, vec![], vec![opt_u64])
        .unwrap();
    let payload = builder
        .emit_op(KirOp::OptionUnwrap(value[0]), vec![u64_ty])
        .unwrap()[0];
    builder
        .finish_region(payload_region, vec![payload])
        .unwrap();
    let payload_sig = builder.ty_fn_sig(vec![], vec![u64_ty]);
    let payload_lambda = builder.begin_lambda("u64_payload", payload_sig, CallingConv::Kor);
    builder.finish_lambda(payload_lambda, payload_region);

    let i64_payload_region = builder.begin_region(vec![]).unwrap();
    let value = builder
        .emit_call(i64_lambda_id, vec![], vec![opt_i64])
        .unwrap();
    let payload = builder
        .emit_op(KirOp::OptionUnwrap(value[0]), vec![i64_ty])
        .unwrap()[0];
    builder
        .finish_region(i64_payload_region, vec![payload])
        .unwrap();
    let i64_payload_sig = builder.ty_fn_sig(vec![], vec![i64_ty]);
    let i64_payload = builder.begin_lambda("i64_payload", i64_payload_sig, CallingConv::Kor);
    builder.finish_lambda(i64_payload, i64_payload_region);

    let f64_payload_region = builder.begin_region(vec![]).unwrap();
    let value = builder
        .emit_call(f64_lambda_id, vec![], vec![opt_f64])
        .unwrap();
    let payload = builder
        .emit_op(KirOp::OptionUnwrap(value[0]), vec![f64_ty])
        .unwrap()[0];
    builder
        .finish_region(f64_payload_region, vec![payload])
        .unwrap();
    let f64_payload_sig = builder.ty_fn_sig(vec![], vec![f64_ty]);
    let f64_payload = builder.begin_lambda("f64_payload", f64_payload_sig, CallingConv::Kor);
    builder.finish_lambda(f64_payload, f64_payload_region);

    let none_payload_region = builder.begin_region(vec![]).unwrap();
    let value = builder
        .emit_call(none_lambda_id, vec![], vec![opt_f64])
        .unwrap();
    let payload = builder
        .emit_op(KirOp::OptionUnwrap(value[0]), vec![f64_ty])
        .unwrap()[0];
    builder
        .finish_region(none_payload_region, vec![payload])
        .unwrap();
    let none_payload_sig = builder.ty_fn_sig(vec![], vec![f64_ty]);
    let none_payload = builder.begin_lambda("f64_none_payload", none_payload_sig, CallingConv::Kor);
    builder.finish_lambda(none_payload, none_payload_region);
    builder.finish()
}

#[test]
fn jit_option_64bit_and_f64_no_truncation() {
    let module = compile_jit(&option_abi_module()).unwrap();
    assert_eq!(module.call_i64_0("u64_payload").unwrap(), -1);
    assert_eq!(module.call_i64_0("i64_payload").unwrap(), i64::MIN);
    assert_eq!(module.call_f64_0("f64_payload").unwrap(), 3.5);
    assert_eq!(module.call_f64_0("f64_none_payload").unwrap(), 0.0);
}

fn slice_bounds_module() -> Omega {
    let mut builder = KirBuilder::new("slice_bounds");
    let i32_ty = builder.ty_i32();
    let usize_ty = builder.ty(KirType::Usize);
    let state_ty = builder.ty_state_mem();
    let array_ty = builder.ty(KirType::Array {
        elem: i32_ty,
        len: 6,
        stride: 4,
        align: 4,
    });
    let array_ptr_ty = builder.ty(KirType::Ptr {
        pointee: array_ty,
        mutable: true,
    });
    let elem_ptr_ty = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let slice_ty = builder.ty(KirType::Slice {
        elem: i32_ty,
        mutable: false,
    });
    let cases = [(1i128, 4i128, false), (1, 3, true), (5, 5, false)];
    for (index, (start, end, inclusive)) in cases.iter().enumerate() {
        let state = builder.alloc_value(state_ty);
        let root = builder.begin_region(vec![state]).unwrap();
        let slot = builder
            .emit_op(KirOp::StackSlot { elem_ty: array_ty }, vec![array_ptr_ty])
            .unwrap()[0];
        let start = builder.emit_const_int(usize_ty, *start).unwrap();
        let end = builder.emit_const_int(usize_ty, *end).unwrap();
        let len = builder.emit_const_int(usize_ty, 6).unwrap();
        let checked = builder
            .emit_op(
                KirOp::SliceBoundsCheck {
                    start,
                    end,
                    len,
                    inclusive: *inclusive,
                    state,
                },
                vec![state_ty],
            )
            .unwrap()[0];
        builder
            .emit_op(KirOp::Consume(checked), Vec::new())
            .unwrap();
        let ptr = builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr: slot,
                    index: start,
                    elem_stride: 4,
                },
                vec![elem_ptr_ty],
            )
            .unwrap()[0];
        let diff = builder
            .emit_op(KirOp::SubWrap(end, start), vec![usize_ty])
            .unwrap()[0];
        let new_len = if *inclusive {
            let one = builder.emit_const_int(usize_ty, 1).unwrap();
            builder
                .emit_op(KirOp::AddWrap(diff, one), vec![usize_ty])
                .unwrap()[0]
        } else {
            diff
        };
        let slice = builder
            .emit_op(
                KirOp::SliceMake {
                    ptr,
                    len: new_len,
                    slice_ty,
                },
                vec![slice_ty],
            )
            .unwrap()[0];
        let slice_len = builder
            .emit_op(KirOp::SliceLen(slice), vec![usize_ty])
            .unwrap()[0];
        let value = builder
            .emit_op(
                KirOp::IntCast {
                    val: slice_len,
                    dst_ty: i32_ty,
                },
                vec![i32_ty],
            )
            .unwrap()[0];
        builder.finish_region(root, vec![value]).unwrap();
        let sig = builder.ty_fn_sig(vec![state_ty], vec![i32_ty]);
        let draft = builder.begin_lambda(format!("case_{index}"), sig, CallingConv::Kor);
        builder.finish_lambda(draft, root);
    }
    builder.finish()
}

#[test]
fn jit_subslice_bounds_and_empty() {
    let module = compile_jit(&slice_bounds_module()).unwrap();
    assert_eq!(module.call_i32_0("case_0").unwrap(), 3);
    assert_eq!(module.call_i32_0("case_1").unwrap(), 3);
    assert_eq!(module.call_i32_0("case_2").unwrap(), 0);
}

fn bool_score(
    builder: &mut KirBuilder,
    condition: KirValId,
    when_true: i128,
    i32_ty: KirTypeId,
) -> KirValId {
    let then_region = builder.begin_region(vec![]).unwrap();
    let true_value = builder.emit_const_int(i32_ty, when_true).unwrap();
    builder
        .finish_region(then_region, vec![true_value])
        .unwrap();
    let else_region = builder.begin_region(vec![]).unwrap();
    let false_value = builder.emit_const_int(i32_ty, 0).unwrap();
    builder
        .finish_region(else_region, vec![false_value])
        .unwrap();
    builder
        .emit_gamma(
            condition,
            vec![],
            vec![then_region, else_region],
            vec![i32_ty],
        )
        .unwrap()[0]
}

fn slice_params_module() -> Omega {
    let mut builder = KirBuilder::new("slice_params");
    let u8_ty = builder.ty_u8();
    let bool_ty = builder.ty_bool();
    let i32_ty = builder.ty_i32();
    let u64_ty = builder.ty(KirType::U64);
    let usize_ty = builder.ty(KirType::Usize);
    let slice_ty = builder.ty(KirType::Slice {
        elem: u8_ty,
        mutable: false,
    });
    let ro_ptr_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: false,
    });

    let a = builder.alloc_value(slice_ty);
    let b = builder.alloc_value(slice_ty);
    let eq_root = builder.begin_region(vec![a, b]).unwrap();
    let a_len = builder.emit_op(KirOp::SliceLen(a), vec![usize_ty]).unwrap()[0];
    let b_len = builder.emit_op(KirOp::SliceLen(b), vec![usize_ty]).unwrap()[0];
    let eq = builder
        .emit_op(KirOp::CmpEq(a_len, b_len), vec![bool_ty])
        .unwrap()[0];
    builder.finish_region(eq_root, vec![eq]).unwrap();
    let eq_sig = builder.ty_fn_sig(vec![slice_ty, slice_ty], vec![bool_ty]);
    let eq_draft = builder.begin_lambda("eq_slices", eq_sig, CallingConv::Kor);
    let eq_lambda = builder.finish_lambda(eq_draft, eq_root);

    let s = builder.alloc_value(slice_ty);
    let hash_root = builder.begin_region(vec![s]).unwrap();
    let len = builder.emit_op(KirOp::SliceLen(s), vec![usize_ty]).unwrap()[0];
    let len64 = builder
        .emit_op(
            KirOp::IntCast {
                val: len,
                dst_ty: u64_ty,
            },
            vec![u64_ty],
        )
        .unwrap()[0];
    let prime = builder.emit_const_int(u64_ty, 1099511628211).unwrap();
    let mixed = builder
        .emit_op(KirOp::MulWrap(len64, prime), vec![u64_ty])
        .unwrap()[0];
    let salt = builder.emit_const_int(u64_ty, 0xF00D).unwrap();
    let hashed = builder
        .emit_op(KirOp::BitXor(mixed, salt), vec![u64_ty])
        .unwrap()[0];
    builder.finish_region(hash_root, vec![hashed]).unwrap();
    let hash_sig = builder.ty_fn_sig(vec![slice_ty], vec![u64_ty]);
    let hash_draft = builder.begin_lambda("hash_slice", hash_sig, CallingConv::Kor);
    let hash_lambda = builder.finish_lambda(hash_draft, hash_root);

    let loop_s = builder.alloc_value(slice_ty);
    let loop_root = builder.begin_region(vec![loop_s]).unwrap();
    let zero = builder.emit_const_int(i32_ty, 0).unwrap();
    let four = builder.emit_const_int(i32_ty, 4).unwrap();
    let one = builder.emit_const_int(i32_ty, 1).unwrap();
    let body_s = builder.alloc_value(slice_ty);
    let body_n = builder.alloc_value(i32_ty);
    let body_acc = builder.alloc_value(i32_ty);
    let body = builder
        .begin_region(vec![body_s, body_n, body_acc])
        .unwrap();
    let condition = builder
        .emit_op(KirOp::CmpSgt(body_n, zero), vec![bool_ty])
        .unwrap()[0];
    let then_s = builder.alloc_value(slice_ty);
    let then_n = builder.alloc_value(i32_ty);
    let then_acc = builder.alloc_value(i32_ty);
    let then_region = builder
        .begin_region(vec![then_s, then_n, then_acc])
        .unwrap();
    let then_len = builder
        .emit_op(KirOp::SliceLen(then_s), vec![usize_ty])
        .unwrap()[0];
    let then_len_i32 = builder
        .emit_op(
            KirOp::IntCast {
                val: then_len,
                dst_ty: i32_ty,
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    let acc_next = builder
        .emit_op(KirOp::AddWrap(then_acc, then_len_i32), vec![i32_ty])
        .unwrap()[0];
    let n_next = builder
        .emit_op(KirOp::SubWrap(then_n, one), vec![i32_ty])
        .unwrap()[0];
    builder
        .finish_region(then_region, vec![then_s, n_next, acc_next])
        .unwrap();
    let else_s = builder.alloc_value(slice_ty);
    let else_n = builder.alloc_value(i32_ty);
    let else_acc = builder.alloc_value(i32_ty);
    let else_region = builder
        .begin_region(vec![else_s, else_n, else_acc])
        .unwrap();
    builder
        .finish_region(else_region, vec![else_s, else_n, else_acc])
        .unwrap();
    let gamma = builder
        .emit_gamma(
            condition,
            vec![body_s, body_n, body_acc],
            vec![then_region, else_region],
            vec![slice_ty, i32_ty, i32_ty],
        )
        .unwrap();
    builder
        .finish_region(body, vec![gamma[0], gamma[1], gamma[2], condition])
        .unwrap();
    let theta = builder
        .emit_theta(
            vec![loop_s, four, zero],
            body,
            3,
            vec![slice_ty, i32_ty, i32_ty],
        )
        .unwrap();
    builder.finish_region(loop_root, vec![theta[2]]).unwrap();
    let loop_sig = builder.ty_fn_sig(vec![slice_ty], vec![i32_ty]);
    let loop_draft = builder.begin_lambda("loop_slice", loop_sig, CallingConv::Kor);
    let loop_lambda = builder.finish_lambda(loop_draft, loop_root);

    let delta = builder.add_delta("__kor_slice_params", b"KOR!".to_vec());
    let wrap_root = builder.begin_region(vec![]).unwrap();
    let data = builder
        .emit_op(KirOp::GlobalDataAddr { delta }, vec![ro_ptr_ty])
        .unwrap()[0];
    let len_four = builder.emit_const_int(usize_ty, 4).unwrap();
    let len_two = builder.emit_const_int(usize_ty, 2).unwrap();
    let first = builder
        .emit_op(
            KirOp::SliceMake {
                ptr: data,
                len: len_four,
                slice_ty,
            },
            vec![slice_ty],
        )
        .unwrap()[0];
    let second = builder
        .emit_op(
            KirOp::SliceMake {
                ptr: data,
                len: len_four,
                slice_ty,
            },
            vec![slice_ty],
        )
        .unwrap()[0];
    let shorter = builder
        .emit_op(
            KirOp::SliceMake {
                ptr: data,
                len: len_two,
                slice_ty,
            },
            vec![slice_ty],
        )
        .unwrap()[0];
    let same = builder
        .emit_call(eq_lambda, vec![first, second], vec![bool_ty])
        .unwrap()[0];
    let different = builder
        .emit_call(eq_lambda, vec![first, shorter], vec![bool_ty])
        .unwrap()[0];
    let hash = builder
        .emit_call(hash_lambda, vec![first], vec![u64_ty])
        .unwrap()[0];
    let looped = builder
        .emit_call(loop_lambda, vec![first], vec![i32_ty])
        .unwrap()[0];
    let same_i32 = bool_score(&mut builder, same, 10000, i32_ty);
    let different_i32 = bool_score(&mut builder, different, 1000, i32_ty);
    let hash_i32 = builder
        .emit_op(
            KirOp::IntCast {
                val: hash,
                dst_ty: i32_ty,
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    let mask = builder.emit_const_int(i32_ty, 255).unwrap();
    let hash_low = builder
        .emit_op(KirOp::BitAnd(hash_i32, mask), vec![i32_ty])
        .unwrap()[0];
    let same_score = same_i32;
    let different_score = different_i32;
    let ten = builder.emit_const_int(i32_ty, 10).unwrap();
    let loop_score = builder
        .emit_op(KirOp::MulWrap(looped, ten), vec![i32_ty])
        .unwrap()[0];
    let partial = builder
        .emit_op(KirOp::AddWrap(same_score, different_score), vec![i32_ty])
        .unwrap()[0];
    let partial = builder
        .emit_op(KirOp::AddWrap(partial, loop_score), vec![i32_ty])
        .unwrap()[0];
    let total = builder
        .emit_op(KirOp::AddWrap(partial, hash_low), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(wrap_root, vec![total]).unwrap();
    let wrap_sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    finish_lambda(builder, "slice_stats", wrap_sig, wrap_root)
}

#[test]
fn jit_multi_slice_params_returning_scalars() {
    let module = compile_jit(&slice_params_module()).unwrap();
    let hash_low = ((4u64.wrapping_mul(1099511628211) ^ 0xF00D) as u32 & 0xFF) as i32;
    assert_eq!(
        module.call_i32_0("slice_stats").unwrap(),
        10000 + 160 + hash_low
    );
}

fn state_machine_module() -> Omega {
    let mut builder = KirBuilder::new("state_machine");
    let i32_ty = builder.ty_i32();
    let bool_ty = builder.ty_bool();
    let state_ty = builder.ty_state_mem();
    let ptr_ty = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });

    let seed = builder.alloc_value(i32_ty);
    let memory = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![seed, memory]).unwrap();
    let slot = builder
        .emit_op(KirOp::StackSlot { elem_ty: i32_ty }, vec![ptr_ty])
        .unwrap()[0];
    let seeded = builder
        .emit_op(
            KirOp::MemStore {
                mem: memory,
                ptr: slot,
                value: seed,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let zero = builder.emit_const_int(i32_ty, 0).unwrap();
    let one = builder.emit_const_int(i32_ty, 1).unwrap();
    let eight = builder.emit_const_int(i32_ty, 8).unwrap();
    let three = builder.emit_const_int(i32_ty, 3).unwrap();
    let thousand = builder.emit_const_int(i32_ty, 1000).unwrap();

    let body_state = builder.alloc_value(state_ty);
    let body_i = builder.alloc_value(i32_ty);
    let body_acc = builder.alloc_value(i32_ty);
    let body = builder
        .begin_region(vec![body_state, body_i, body_acc])
        .unwrap();
    let condition = builder
        .emit_op(KirOp::CmpSlt(body_i, eight), vec![bool_ty])
        .unwrap()[0];

    let then_state = builder.alloc_value(state_ty);
    let then_i = builder.alloc_value(i32_ty);
    let then_acc = builder.alloc_value(i32_ty);
    let then_region = builder
        .begin_region(vec![then_state, then_i, then_acc])
        .unwrap();
    let bumped = builder
        .emit_op(KirOp::AddWrap(then_acc, then_i), vec![i32_ty])
        .unwrap()[0];
    let stored = builder
        .emit_op(
            KirOp::MemStore {
                mem: then_state,
                ptr: slot,
                value: bumped,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoad {
                mem: stored,
                ptr: slot,
            },
            vec![i32_ty, state_ty],
        )
        .unwrap();
    let at_break = builder
        .emit_op(KirOp::CmpEq(then_i, three), vec![bool_ty])
        .unwrap()[0];
    let inner_then_state = builder.alloc_value(state_ty);
    let inner_then_i = builder.alloc_value(i32_ty);
    let inner_then_acc = builder.alloc_value(i32_ty);
    let inner_then = builder
        .begin_region(vec![inner_then_state, inner_then_i, inner_then_acc])
        .unwrap();
    let _ = inner_then_i;
    let bonus = builder
        .emit_op(KirOp::AddWrap(loaded[0], thousand), vec![i32_ty])
        .unwrap()[0];
    builder
        .finish_region(inner_then, vec![inner_then_state, eight, bonus])
        .unwrap();
    let inner_else_state = builder.alloc_value(state_ty);
    let inner_else_i = builder.alloc_value(i32_ty);
    let inner_else_acc = builder.alloc_value(i32_ty);
    let inner_else = builder
        .begin_region(vec![inner_else_state, inner_else_i, inner_else_acc])
        .unwrap();
    let stepped = builder
        .emit_op(KirOp::AddWrap(inner_else_i, one), vec![i32_ty])
        .unwrap()[0];
    let _ = inner_else_acc;
    builder
        .finish_region(inner_else, vec![inner_else_state, stepped, loaded[0]])
        .unwrap();
    let inner = builder
        .emit_gamma(
            at_break,
            vec![loaded[1], then_i, then_acc],
            vec![inner_then, inner_else],
            vec![state_ty, i32_ty, i32_ty],
        )
        .unwrap();
    builder
        .finish_region(then_region, vec![inner[0], inner[1], inner[2]])
        .unwrap();

    let else_state = builder.alloc_value(state_ty);
    let else_i = builder.alloc_value(i32_ty);
    let else_acc = builder.alloc_value(i32_ty);
    let else_region = builder
        .begin_region(vec![else_state, else_i, else_acc])
        .unwrap();
    builder
        .finish_region(else_region, vec![else_state, else_i, else_acc])
        .unwrap();

    let gamma = builder
        .emit_gamma(
            condition,
            vec![body_state, body_i, body_acc],
            vec![then_region, else_region],
            vec![state_ty, i32_ty, i32_ty],
        )
        .unwrap();
    builder
        .finish_region(body, vec![gamma[0], gamma[1], gamma[2], condition])
        .unwrap();
    let theta = builder
        .emit_theta(
            vec![seeded, zero, zero],
            body,
            3,
            vec![state_ty, i32_ty, i32_ty],
        )
        .unwrap();
    builder
        .emit_op(KirOp::Consume(theta[0]), Vec::new())
        .unwrap();
    builder.finish_region(root, vec![theta[2]]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty, state_ty], vec![i32_ty]);
    finish_lambda(builder, "machine", sig, root)
}

#[test]
fn jit_deep_nested_gamma_theta_state_machine() {
    let module = compile_jit(&state_machine_module()).unwrap();
    assert_eq!(module.call_i32("machine", 0).unwrap(), 1006);
}

fn mem_copy_module() -> Omega {
    let mut builder = KirBuilder::new("mem-copy");
    let i32_ty = builder.ty_i32();
    let state_ty = builder.ty_state_mem();
    let pair_ty = builder.ty(KirType::Struct {
        name: "Pair".into(),
        fields: vec![i32_ty, i32_ty],
        size: 8,
        align: 4,
        offsets: vec![0, 4],
    });
    let pair_ptr = builder.ty(KirType::Ptr {
        pointee: pair_ty,
        mutable: true,
    });
    let i32_ptr = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let x = builder.alloc_value(i32_ty);
    let memory = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![x, memory]).unwrap();
    let src = builder
        .emit_op(KirOp::StackSlot { elem_ty: pair_ty }, vec![pair_ptr])
        .unwrap()[0];
    let dst = builder
        .emit_op(KirOp::StackSlot { elem_ty: pair_ty }, vec![pair_ptr])
        .unwrap()[0];
    let src0 = builder
        .emit_op(
            KirOp::FieldPtr {
                base_ptr: src,
                field_index: 0,
                byte_offset: 0,
            },
            vec![i32_ptr],
        )
        .unwrap()[0];
    let m0 = builder
        .emit_op(
            KirOp::MemStore {
                mem: memory,
                ptr: src0,
                value: x,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let src1 = builder
        .emit_op(
            KirOp::FieldPtr {
                base_ptr: src,
                field_index: 1,
                byte_offset: 4,
            },
            vec![i32_ptr],
        )
        .unwrap()[0];
    let seven = builder.emit_const_int(i32_ty, 7).unwrap();
    let m1 = builder
        .emit_op(
            KirOp::MemStore {
                mem: m0,
                ptr: src1,
                value: seven,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let m2 = builder
        .emit_op(KirOp::MemCopy { mem: m1, dst, src }, vec![state_ty])
        .unwrap()[0];
    let dst0 = builder
        .emit_op(
            KirOp::FieldPtr {
                base_ptr: dst,
                field_index: 0,
                byte_offset: 0,
            },
            vec![i32_ptr],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoad { mem: m2, ptr: dst0 },
            vec![i32_ty, state_ty],
        )
        .unwrap();
    builder
        .emit_op(KirOp::Consume(loaded[1]), Vec::new())
        .unwrap();
    builder.finish_region(root, vec![loaded[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty, state_ty], vec![i32_ty]);
    finish_lambda(builder, "copy_probe", sig, root)
}

#[test]
fn jit_mem_copy_roundtrip() {
    let module = compile_jit(&mem_copy_module()).unwrap();
    assert_eq!(module.call_i32("copy_probe", 41).unwrap(), 41);
}

fn mem_copy_array_module() -> Omega {
    let mut builder = KirBuilder::new("mem-copy-array");
    let i32_ty = builder.ty_i32();
    let usize_ty = builder.ty(KirType::Usize);
    let state_ty = builder.ty_state_mem();
    let arr_ty = builder.ty(KirType::Array {
        elem: i32_ty,
        len: 64,
        stride: 4,
        align: 4,
    });
    let arr_ptr = builder.ty(KirType::Ptr {
        pointee: arr_ty,
        mutable: true,
    });
    let i32_ptr = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let x = builder.alloc_value(i32_ty);
    let memory = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![x, memory]).unwrap();
    let src = builder
        .emit_op(KirOp::StackSlot { elem_ty: arr_ty }, vec![arr_ptr])
        .unwrap()[0];
    let dst = builder
        .emit_op(KirOp::StackSlot { elem_ty: arr_ty }, vec![arr_ptr])
        .unwrap()[0];
    let zero = builder.emit_const_int(usize_ty, 0).unwrap();
    let last = builder.emit_const_int(usize_ty, 63).unwrap();
    let src0 = builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr: src,
                index: zero,
                elem_stride: 4,
            },
            vec![i32_ptr],
        )
        .unwrap()[0];
    let m0 = builder
        .emit_op(
            KirOp::MemStore {
                mem: memory,
                ptr: src0,
                value: x,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let src63 = builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr: src,
                index: last,
                elem_stride: 4,
            },
            vec![i32_ptr],
        )
        .unwrap()[0];
    let nine = builder.emit_const_int(i32_ty, 9).unwrap();
    let m1 = builder
        .emit_op(
            KirOp::MemStore {
                mem: m0,
                ptr: src63,
                value: nine,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let m2 = builder
        .emit_op(KirOp::MemCopy { mem: m1, dst, src }, vec![state_ty])
        .unwrap()[0];
    let dst63 = builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr: dst,
                index: last,
                elem_stride: 4,
            },
            vec![i32_ptr],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoad {
                mem: m2,
                ptr: dst63,
            },
            vec![i32_ty, state_ty],
        )
        .unwrap();
    builder
        .emit_op(KirOp::Consume(loaded[1]), Vec::new())
        .unwrap();
    builder.finish_region(root, vec![loaded[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty, state_ty], vec![i32_ty]);
    finish_lambda(builder, "copy_array_probe", sig, root)
}

#[test]
fn jit_mem_copy_large_array() {
    let module = compile_jit(&mem_copy_array_module()).unwrap();
    assert_eq!(module.call_i32("copy_array_probe", 3).unwrap(), 9);
}

fn mem_copy_tail_module() -> Omega {
    let mut builder = KirBuilder::new("mem-copy-tail");
    let i32_ty = builder.ty_i32();
    let state_ty = builder.ty_state_mem();
    let triple_ty = builder.ty(KirType::Struct {
        name: "Triple".into(),
        fields: vec![i32_ty, i32_ty, i32_ty],
        size: 12,
        align: 4,
        offsets: vec![0, 4, 8],
    });
    let triple_ptr = builder.ty(KirType::Ptr {
        pointee: triple_ty,
        mutable: true,
    });
    let i32_ptr = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let x = builder.alloc_value(i32_ty);
    let memory = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![x, memory]).unwrap();
    let src = builder
        .emit_op(KirOp::StackSlot { elem_ty: triple_ty }, vec![triple_ptr])
        .unwrap()[0];
    let dst = builder
        .emit_op(KirOp::StackSlot { elem_ty: triple_ty }, vec![triple_ptr])
        .unwrap()[0];
    let mut mem = memory;
    for index in 0..3u32 {
        let field = builder
            .emit_op(
                KirOp::FieldPtr {
                    base_ptr: src,
                    field_index: index,
                    byte_offset: index * 4,
                },
                vec![i32_ptr],
            )
            .unwrap()[0];
        let value = if index == 2 {
            builder.emit_const_int(i32_ty, 99).unwrap()
        } else {
            x
        };
        mem = builder
            .emit_op(
                KirOp::MemStore {
                    mem,
                    ptr: field,
                    value,
                },
                vec![state_ty],
            )
            .unwrap()[0];
    }
    let mem = builder
        .emit_op(KirOp::MemCopy { mem, dst, src }, vec![state_ty])
        .unwrap()[0];
    let last = builder
        .emit_op(
            KirOp::FieldPtr {
                base_ptr: dst,
                field_index: 2,
                byte_offset: 8,
            },
            vec![i32_ptr],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(KirOp::MemLoad { mem, ptr: last }, vec![i32_ty, state_ty])
        .unwrap();
    builder
        .emit_op(KirOp::Consume(loaded[1]), Vec::new())
        .unwrap();
    builder.finish_region(root, vec![loaded[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty, state_ty], vec![i32_ty]);
    finish_lambda(builder, "copy_tail_probe", sig, root)
}

#[test]
fn jit_mem_copy_tail_bytes() {
    let module = compile_jit(&mem_copy_tail_module()).unwrap();
    assert_eq!(module.call_i32("copy_tail_probe", 5).unwrap(), 99);
}

fn func_addr_indirect_module() -> Omega {
    let mut builder = KirBuilder::new("func_addr_indirect");
    let i32_ty = builder.ty_i32();
    let ptr_ty = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: false,
    });

    let inc_x = builder.alloc_value(i32_ty);
    let inc_root = builder.begin_region(vec![inc_x]).unwrap();
    let one = builder.emit_const_int(i32_ty, 1).unwrap();
    let inc_result = builder
        .emit_op(KirOp::AddWrap(inc_x, one), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(inc_root, vec![inc_result]).unwrap();
    let inc_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let inc_draft = builder.begin_lambda("inc", inc_sig, CallingConv::Kor);
    let inc = builder.finish_lambda(inc_draft, inc_root);

    let main_x = builder.alloc_value(i32_ty);
    let main_root = builder.begin_region(vec![main_x]).unwrap();
    let addr = builder
        .emit_op(KirOp::FuncAddr { callee: inc }, vec![ptr_ty])
        .unwrap()[0];
    let called = builder
        .emit_op(
            KirOp::CallIndirect {
                sig: inc_sig,
                fn_ptr: addr,
                args: vec![main_x],
            },
            vec![i32_ty],
        )
        .unwrap();
    builder.finish_region(main_root, vec![called[0]]).unwrap();
    let main_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let main_draft = builder.begin_lambda("indirect_main", main_sig, CallingConv::Kor);
    builder.finish_lambda(main_draft, main_root);
    builder.finish()
}

#[test]
fn jit_func_addr_call_indirect() {
    let module = compile_jit(&func_addr_indirect_module()).unwrap();
    assert_eq!(module.call_i32("indirect_main", 41).unwrap(), 42);
}

fn tail_countdown_module() -> Omega {
    let mut builder = KirBuilder::new("tail_countdown");
    let i64_ty = builder.ty(KirType::I64);
    let bool_ty = builder.ty_bool();
    let sig = builder.ty_fn_sig(vec![i64_ty], vec![i64_ty]);
    let countdown = builder.reserve_lambda("countdown", sig, CallingConv::Kor);

    let n = builder.alloc_value(i64_ty);
    let root = builder.begin_region(vec![n]).unwrap();
    let zero = builder.emit_const_int(i64_ty, 0).unwrap();
    let is_zero = builder
        .emit_op(KirOp::CmpEq(n, zero), vec![bool_ty])
        .unwrap()[0];

    let done_n = builder.alloc_value(i64_ty);
    let done_region = builder.begin_region(vec![done_n]).unwrap();
    let done_val = builder.emit_const_int(i64_ty, 0).unwrap();
    builder.finish_region(done_region, vec![done_val]).unwrap();

    let step_n = builder.alloc_value(i64_ty);
    let step_region = builder.begin_region(vec![step_n]).unwrap();
    let one = builder.emit_const_int(i64_ty, 1).unwrap();
    let next = builder
        .emit_op(KirOp::SubWrap(step_n, one), vec![i64_ty])
        .unwrap()[0];
    builder
        .emit_op(
            KirOp::TailCall {
                callee: countdown,
                args: vec![next],
            },
            vec![i64_ty],
        )
        .unwrap();
    let dummy = builder.emit_const_int(i64_ty, 0).unwrap();
    builder.finish_region(step_region, vec![dummy]).unwrap();

    let gamma = builder
        .emit_gamma(
            is_zero,
            vec![n],
            vec![done_region, step_region],
            vec![i64_ty],
        )
        .unwrap();
    builder.finish_region(root, vec![gamma[0]]).unwrap();
    builder.set_lambda_root(countdown, root);

    // Default-CC entry wrapper: Tail-CC lambdas are entered through a normal
    // call from a default-convention caller (the same shape as a C shim
    // calling into kor code), never by transmuting a C fn pointer directly.
    let wx = builder.alloc_value(i64_ty);
    let wroot = builder.begin_region(vec![wx]).unwrap();
    let called = builder
        .emit_call(countdown, vec![wx], vec![i64_ty])
        .unwrap();
    builder.finish_region(wroot, vec![called[0]]).unwrap();
    let wsig = builder.ty_fn_sig(vec![i64_ty], vec![i64_ty]);
    let wdraft = builder.begin_lambda("countdown_wrap", wsig, CallingConv::Kor);
    builder.finish_lambda(wdraft, wroot);
    builder.finish()
}

#[test]
fn jit_tail_call_deep_recursion() {
    let module = compile_jit(&tail_countdown_module()).unwrap();
    assert_eq!(module.call_i64("countdown_wrap", 1_000_000).unwrap(), 0);
}

fn unaligned_module() -> Omega {
    let mut builder = KirBuilder::new("unaligned");
    let i64_ty = builder.ty(KirType::I64);
    let state_ty = builder.ty_state_mem();
    let u8_ty = builder.ty_u8();
    let packed_ty = builder.ty(KirType::Struct {
        name: "Packed".into(),
        fields: vec![u8_ty, i64_ty],
        size: 9,
        align: 1,
        offsets: vec![0, 1],
    });
    let packed_ptr_ty = builder.ty(KirType::Ptr {
        pointee: packed_ty,
        mutable: true,
    });
    let i64_ptr_ty = builder.ty(KirType::Ptr {
        pointee: i64_ty,
        mutable: true,
    });

    let x = builder.alloc_value(i64_ty);
    let memory = builder.alloc_value(state_ty);
    let root = builder.begin_region(vec![x, memory]).unwrap();
    let slot = builder
        .emit_op(KirOp::StackSlot { elem_ty: packed_ty }, vec![packed_ptr_ty])
        .unwrap()[0];
    let field = builder
        .emit_op(
            KirOp::FieldPtr {
                base_ptr: slot,
                field_index: 1,
                byte_offset: 1,
            },
            vec![i64_ptr_ty],
        )
        .unwrap()[0];
    let mem = builder
        .emit_op(
            KirOp::MemStoreUnaligned {
                mem: memory,
                ptr: field,
                value: x,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoadUnaligned { mem, ptr: field },
            vec![i64_ty, state_ty],
        )
        .unwrap();
    builder
        .emit_op(KirOp::Consume(loaded[1]), Vec::new())
        .unwrap();
    builder.finish_region(root, vec![loaded[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![i64_ty, state_ty], vec![i64_ty]);
    finish_lambda(builder, "unaligned_probe", sig, root)
}

#[test]
fn jit_mem_unaligned_roundtrip() {
    let module = compile_jit(&unaligned_module()).unwrap();
    assert_eq!(
        module
            .call_i64("unaligned_probe", 0x0102_0304_0506_0708)
            .unwrap(),
        0x0102_0304_0506_0708
    );
}

#[test]
fn kbc_delta_extensions_roundtrip() {
    let mut builder = KirBuilder::new("delta_ext");
    let i32_ty = builder.ty_i32();
    let u8_ty = builder.ty_u8();
    let ptr_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: false,
    });
    let inc_x = builder.alloc_value(i32_ty);
    let inc_root = builder.begin_region(vec![inc_x]).unwrap();
    let one = builder.emit_const_int(i32_ty, 1).unwrap();
    let inc_result = builder
        .emit_op(KirOp::AddWrap(inc_x, one), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(inc_root, vec![inc_result]).unwrap();
    let inc_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let inc_draft = builder.begin_lambda("inc", inc_sig, CallingConv::Kor);
    let inc = builder.finish_lambda(inc_draft, inc_root);

    let vtable = builder.add_delta_aligned("vtable", vec![0u8; 8], 8, vec![(0, inc)]);

    let main_x = builder.alloc_value(i32_ty);
    let main_root = builder.begin_region(vec![main_x]).unwrap();
    let _addr = builder
        .emit_op(KirOp::GlobalDataAddr { delta: vtable }, vec![ptr_ty])
        .unwrap()[0];
    builder.finish_region(main_root, vec![main_x]).unwrap();
    let main_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let main_draft = builder.begin_lambda("delta_main", main_sig, CallingConv::Kor);
    builder.finish_lambda(main_draft, main_root);
    let omega = builder.finish();

    let bytes = kor_kir::emit_kbc(&omega, u64::MAX).unwrap();
    let decoded = kor_kir::decode_kbc(&bytes).unwrap();
    let delta = &decoded.omega.deltas[vtable];
    assert_eq!(delta.align, 8);
    assert_eq!(delta.relocs, vec![(0, inc)]);
    assert_eq!(delta.bytes, vec![0u8; 8]);
}

fn push_simd_shift_lambda(
    builder: &mut KirBuilder,
    name: &str,
    elem_ty: KirTypeId,
    simd_ty: KirTypeId,
    op: u8,
    lhs_value: i128,
    rhs_value: i128,
) {
    let i32_ty = builder.ty_i32();
    let region = builder.begin_region(vec![]).unwrap();
    let lhs_scalar = builder.emit_const_int(elem_ty, lhs_value).unwrap();
    let rhs_scalar = builder.emit_const_int(elem_ty, rhs_value).unwrap();
    let lhs = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty,
                val: lhs_scalar,
            },
            vec![simd_ty],
        )
        .unwrap()[0];
    let rhs = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty,
                val: rhs_scalar,
            },
            vec![simd_ty],
        )
        .unwrap()[0];
    let shifted = builder
        .emit_op(KirOp::SimdBinary { lhs, rhs, op }, vec![simd_ty])
        .unwrap()[0];
    let extracted = builder
        .emit_op(
            KirOp::SimdExtract {
                vec: shifted,
                lane: 0,
            },
            vec![elem_ty],
        )
        .unwrap()[0];
    let result = if elem_ty == i32_ty {
        extracted
    } else {
        builder
            .emit_op(
                KirOp::IntCast {
                    val: extracted,
                    dst_ty: i32_ty,
                },
                vec![i32_ty],
            )
            .unwrap()[0]
    };
    builder.finish_region(region, vec![result]).unwrap();
    let sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    let draft = builder.begin_lambda(name, sig, CallingConv::Kor);
    builder.finish_lambda(draft, region);
}

fn push_simd_rotate_lambda(
    builder: &mut KirBuilder,
    name: &str,
    i32_ty: KirTypeId,
    u32_ty: KirTypeId,
    u32x4: KirTypeId,
    value: u32,
) {
    let region = builder.begin_region(vec![]).unwrap();
    let x_scalar = builder.emit_const_int(u32_ty, i128::from(value)).unwrap();
    let x = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty: u32x4,
                val: x_scalar,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let shr_amt_scalar = builder.emit_const_int(u32_ty, 12).unwrap();
    let shr_amt = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty: u32x4,
                val: shr_amt_scalar,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let shl_amt_scalar = builder.emit_const_int(u32_ty, 20).unwrap();
    let shl_amt = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty: u32x4,
                val: shl_amt_scalar,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let shifted_right = builder
        .emit_op(
            KirOp::SimdBinary {
                lhs: x,
                rhs: shr_amt,
                op: 10,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let shifted_left = builder
        .emit_op(
            KirOp::SimdBinary {
                lhs: x,
                rhs: shl_amt,
                op: 9,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let rotated = builder
        .emit_op(
            KirOp::SimdBinary {
                lhs: shifted_right,
                rhs: shifted_left,
                op: 7,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    let extracted = builder
        .emit_op(
            KirOp::SimdExtract {
                vec: rotated,
                lane: 0,
            },
            vec![u32_ty],
        )
        .unwrap()[0];
    let result = builder
        .emit_op(
            KirOp::IntCast {
                val: extracted,
                dst_ty: i32_ty,
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    builder.finish_region(region, vec![result]).unwrap();
    let sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    let draft = builder.begin_lambda(name, sig, CallingConv::Kor);
    builder.finish_lambda(draft, region);
}

fn simd_u32x4_lanes(
    builder: &mut KirBuilder,
    u32_ty: KirTypeId,
    u32x4: KirTypeId,
    lanes: [i128; 4],
) -> KirValId {
    let first_scalar = builder.emit_const_int(u32_ty, lanes[0]).unwrap();
    let mut vec = builder
        .emit_op(
            KirOp::SimdSplat {
                simd_ty: u32x4,
                val: first_scalar,
            },
            vec![u32x4],
        )
        .unwrap()[0];
    for (lane, value) in lanes.iter().enumerate().skip(1) {
        let scalar = builder.emit_const_int(u32_ty, *value).unwrap();
        vec = builder
            .emit_op(
                KirOp::SimdReplace {
                    vec,
                    val: scalar,
                    lane: u8::try_from(lane).unwrap(),
                },
                vec![u32x4],
            )
            .unwrap()[0];
    }
    vec
}

fn push_simd_lane_shift_lambda(
    builder: &mut KirBuilder,
    name: &str,
    u32_ty: KirTypeId,
    u32x4: KirTypeId,
    op: u8,
    lhs_lanes: [i128; 4],
    rhs_lanes: [i128; 4],
) {
    let i32_ty = builder.ty_i32();
    let region = builder.begin_region(vec![]).unwrap();
    let lhs = simd_u32x4_lanes(builder, u32_ty, u32x4, lhs_lanes);
    let rhs = simd_u32x4_lanes(builder, u32_ty, u32x4, rhs_lanes);
    let shifted = builder
        .emit_op(KirOp::SimdBinary { lhs, rhs, op }, vec![u32x4])
        .unwrap()[0];
    let extracted = builder
        .emit_op(
            KirOp::SimdExtract {
                vec: shifted,
                lane: 3,
            },
            vec![u32_ty],
        )
        .unwrap()[0];
    let result = builder
        .emit_op(
            KirOp::IntCast {
                val: extracted,
                dst_ty: i32_ty,
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    builder.finish_region(region, vec![result]).unwrap();
    let sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    let draft = builder.begin_lambda(name, sig, CallingConv::Kor);
    builder.finish_lambda(draft, region);
}

fn simd_shift_module() -> Omega {
    let mut builder = KirBuilder::new("simd-shift");
    let i32_ty = builder.ty_i32();
    let u32_ty = builder.ty(KirType::U32);
    let i32x4 = builder.ty(KirType::Simd {
        elem: i32_ty,
        lanes: 4,
    });
    let u32x4 = builder.ty(KirType::Simd {
        elem: u32_ty,
        lanes: 4,
    });
    push_simd_shift_lambda(&mut builder, "u32_shl", u32_ty, u32x4, 9, 0x8000_0001, 4);
    push_simd_shift_lambda(&mut builder, "u32_shru", u32_ty, u32x4, 10, 0x8000_0001, 4);
    push_simd_shift_lambda(&mut builder, "i32_shl", i32_ty, i32x4, 9, -16, 2);
    push_simd_shift_lambda(&mut builder, "i32_shru", i32_ty, i32x4, 10, -16, 4);
    push_simd_rotate_lambda(
        &mut builder,
        "u32_rotr12",
        i32_ty,
        u32_ty,
        u32x4,
        0x1234_5678,
    );
    push_simd_lane_shift_lambda(
        &mut builder,
        "u32_lane_shl",
        u32_ty,
        u32x4,
        9,
        [3, 5, 7, 9],
        [1, 2, 3, 4],
    );
    push_simd_lane_shift_lambda(
        &mut builder,
        "u32_lane_shru",
        u32_ty,
        u32x4,
        10,
        [0x10, 0x20, 0x30, 0x40],
        [1, 2, 3, 4],
    );
    builder.finish()
}

#[test]
fn simd_shifts_jit_and_aot_execute() {
    let omega = simd_shift_module();
    assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
    let object = emit_object(&omega).unwrap();
    assert!(!object.is_empty());
    let jit = compile_jit(&omega).unwrap();
    assert_eq!(jit.call_i32_0("u32_shl").unwrap(), 16);
    assert_eq!(jit.call_i32_0("u32_shru").unwrap(), 0x0800_0000);
    assert_eq!(jit.call_i32_0("i32_shl").unwrap(), -64);
    assert_eq!(jit.call_i32_0("i32_shru").unwrap(), 0x0fff_ffff);
    let value = 0x1234_5678u32;
    assert_eq!(
        jit.call_i32_0("u32_rotr12").unwrap(),
        value.rotate_right(12) as i32
    );
    assert_eq!(jit.call_i32_0("u32_lane_shl").unwrap(), 9 << 4);
    assert_eq!(jit.call_i32_0("u32_lane_shru").unwrap(), 0x40 >> 4);
}

fn wide_integer_module() -> Omega {
    let mut builder = KirBuilder::new("wide");
    let i128_ty = builder.ty(KirType::I128);
    let u128_ty = builder.ty(KirType::U128);
    let i64_ty = builder.ty(KirType::I64);

    // Signed arithmetic mix: add/sub/mul wrap, shift, signed div/rem, xor.
    let a = builder.alloc_value(i128_ty);
    let b = builder.alloc_value(i128_ty);
    let root = builder.begin_region(vec![a, b]).unwrap();
    let sum = builder
        .emit_op(KirOp::AddWrap(a, b), vec![i128_ty])
        .unwrap()[0];
    let diff = builder
        .emit_op(KirOp::SubWrap(a, b), vec![i128_ty])
        .unwrap()[0];
    let product = builder
        .emit_op(KirOp::MulWrap(sum, diff), vec![i128_ty])
        .unwrap()[0];
    let three = builder.emit_const_int(i128_ty, 3).unwrap();
    let shifted = builder
        .emit_op(KirOp::ShlExact(product, three), vec![i128_ty])
        .unwrap()[0];
    let quotient = builder
        .emit_op(KirOp::DivExact(shifted, b), vec![i128_ty])
        .unwrap()[0];
    let remainder = builder
        .emit_op(KirOp::RemExact(shifted, b), vec![i128_ty])
        .unwrap()[0];
    let mixed = builder
        .emit_op(KirOp::BitXor(quotient, remainder), vec![i128_ty])
        .unwrap()[0];
    let reduced = builder
        .emit_op(
            KirOp::IntCast {
                val: mixed,
                dst_ty: i64_ty,
            },
            vec![i64_ty],
        )
        .unwrap()[0];
    builder.finish_region(root, vec![reduced]).unwrap();
    let mix_sig = builder.ty_fn_sig(vec![i128_ty, i128_ty], vec![i64_ty]);
    let mix_lambda = builder.begin_lambda("wide_mix", mix_sig, CallingConv::Kor);
    builder.finish_lambda(mix_lambda, root);

    // Unsigned division, remainder and shift.
    let x = builder.alloc_value(u128_ty);
    let y = builder.alloc_value(u128_ty);
    let uroot = builder.begin_region(vec![x, y]).unwrap();
    let udiv = builder
        .emit_op(KirOp::DivExact(x, y), vec![u128_ty])
        .unwrap()[0];
    let urem = builder
        .emit_op(KirOp::RemExact(x, y), vec![u128_ty])
        .unwrap()[0];
    let one = builder.emit_const_int(u128_ty, 1).unwrap();
    let ushift = builder
        .emit_op(KirOp::ShlExact(udiv, one), vec![u128_ty])
        .unwrap()[0];
    let umixed = builder
        .emit_op(KirOp::BitOr(ushift, urem), vec![u128_ty])
        .unwrap()[0];
    let ureduced = builder
        .emit_op(
            KirOp::IntCast {
                val: umixed,
                dst_ty: i64_ty,
            },
            vec![i64_ty],
        )
        .unwrap()[0];
    builder.finish_region(uroot, vec![ureduced]).unwrap();
    let udiv_sig = builder.ty_fn_sig(vec![u128_ty, u128_ty], vec![i64_ty]);
    let udiv_lambda = builder.begin_lambda("wide_udiv", udiv_sig, CallingConv::Kor);
    builder.finish_lambda(udiv_lambda, uroot);

    // Constant materialisation with the high half set.
    let croot = builder.begin_region(vec![]).unwrap();
    let wide = builder
        .emit_const_int(i128_ty, (1i128 << 100) + 42)
        .unwrap();
    let hundred = builder.emit_const_int(i128_ty, 100).unwrap();
    let shrunk = builder
        .emit_op(KirOp::ShrExact(wide, hundred), vec![i128_ty])
        .unwrap()[0];
    let low = builder
        .emit_op(
            KirOp::IntCast {
                val: shrunk,
                dst_ty: i64_ty,
            },
            vec![i64_ty],
        )
        .unwrap()[0];
    builder.finish_region(croot, vec![low]).unwrap();
    let const_sig = builder.ty_fn_sig(vec![], vec![i64_ty]);
    let const_lambda = builder.begin_lambda("wide_const", const_sig, CallingConv::Kor);
    builder.finish_lambda(const_lambda, croot);

    // A 128-bit result crossing an internal call boundary.
    let p = builder.alloc_value(i128_ty);
    let scale_root = builder.begin_region(vec![p]).unwrap();
    let seven = builder.emit_const_int(i128_ty, 7).unwrap();
    let scaled = builder
        .emit_op(KirOp::MulWrap(p, seven), vec![i128_ty])
        .unwrap()[0];
    builder.finish_region(scale_root, vec![scaled]).unwrap();
    let scale_sig = builder.ty_fn_sig(vec![i128_ty], vec![i128_ty]);
    let scale_lambda = builder.begin_lambda("wide_scale", scale_sig, CallingConv::Kor);
    let scale_id = builder.finish_lambda(scale_lambda, scale_root);

    let call_root = builder.begin_region(vec![]).unwrap();
    let input = builder.emit_const_int(i128_ty, (1i128 << 64) + 5).unwrap();
    let called = builder
        .emit_call(scale_id, vec![input], vec![i128_ty])
        .unwrap();
    let sixty_four = builder.emit_const_int(i128_ty, 64).unwrap();
    let high = builder
        .emit_op(KirOp::ShrExact(called[0], sixty_four), vec![i128_ty])
        .unwrap()[0];
    let high = builder
        .emit_op(
            KirOp::IntCast {
                val: high,
                dst_ty: i64_ty,
            },
            vec![i64_ty],
        )
        .unwrap()[0];
    builder.finish_region(call_root, vec![high]).unwrap();
    let call_sig = builder.ty_fn_sig(vec![], vec![i64_ty]);
    let call_lambda = builder.begin_lambda("wide_call", call_sig, CallingConv::Kor);
    builder.finish_lambda(call_lambda, call_root);
    builder.finish()
}

fn split_wide(value: i128) -> (i64, i64) {
    (value as u64 as i64, (value >> 64) as u64 as i64)
}

fn checked_mul_module(signed: bool) -> Omega {
    let mut builder = KirBuilder::new("checked_mul");
    let i128_ty = builder.ty(KirType::I128);
    let u128_ty = builder.ty(KirType::U128);
    let val_ty = if signed { i128_ty } else { u128_ty };
    let i64_ty = builder.ty(KirType::I64);
    let bool_ty = builder.ty(KirType::Bool);
    let option_ty = builder.ty(KirType::Option(val_ty));
    let lhs = builder.alloc_value(val_ty);
    let rhs = builder.alloc_value(val_ty);
    let root = builder.begin_region(vec![lhs, rhs]).unwrap();
    let op = KirOp::MulChecked(lhs, rhs);
    let checked = builder.emit_op(op, vec![option_ty]).unwrap()[0];
    let cond = builder
        .emit_op(KirOp::OptionIsSome(checked), vec![bool_ty])
        .unwrap()[0];
    let then_region = builder.begin_region(vec![]).unwrap();
    let one = builder.emit_const_int(i64_ty, 1).unwrap();
    builder.finish_region(then_region, vec![one]).unwrap();
    let else_region = builder.begin_region(vec![]).unwrap();
    let zero = builder.emit_const_int(i64_ty, 0).unwrap();
    builder.finish_region(else_region, vec![zero]).unwrap();
    let gamma = builder
        .emit_gamma(cond, vec![], vec![then_region, else_region], vec![i64_ty])
        .unwrap();
    builder.finish_region(root, vec![gamma[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![val_ty, val_ty], vec![i64_ty]);
    let draft = builder.begin_lambda("checked_mul", sig, CallingConv::Kor);
    builder.finish_lambda(draft, root);
    builder.finish()
}

#[test]
fn jit_checked_mul_i128_edge_cases() {
    // signed
    let omega = checked_mul_module(true);
    assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
    let module = compile_jit(&omega).unwrap();
    let cases: &[(i128, i128)] = &[
        (0, 5),
        (1, 7),
        (2, 3),
        (i128::MAX, 1),
        (i128::MIN, 1),
        (i128::MAX, 2),
        (i128::MIN, -1),
        (i128::MIN, 2),
        (1i128 << 100, 2),
        (1i128 << 100, 1i128 << 30),
        (-(1i128 << 100), 3),
        (1i128 << 62, 1i128 << 62),
        (i128::MAX, i128::MAX),
        (i128::MIN, i128::MIN),
        (-5, -7),
    ];
    for (a, b) in cases {
        let expected_overflow = a.checked_mul(*b).is_none();
        let got = call_wide_pair(&module, "checked_mul", *a, *b);
        assert_eq!(
            got == 1,
            !expected_overflow,
            "signed {a} * {b}: expected_overflow={expected_overflow}"
        );
    }

    // unsigned
    let omega = checked_mul_module(false);
    assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
    let module = compile_jit(&omega).unwrap();
    let ucases: &[(u128, u128)] = &[
        (0, 5),
        (1, 7),
        (u64::MAX as u128, u64::MAX as u128),
        (1u128 << 100, 2),
        (1u128 << 100, 1u128 << 30),
        (u128::MAX, 1),
        (u128::MAX, 2),
        (u128::MAX, u128::MAX),
    ];
    for (a, b) in ucases {
        let expected_overflow = a.checked_mul(*b).is_none();
        let got = call_wide_pair(&module, "checked_mul", *a as i128, *b as i128);
        assert_eq!(
            got == 1,
            !expected_overflow,
            "unsigned {a} * {b}: expected_overflow={expected_overflow}"
        );
    }
}

fn call_wide_pair(
    module: &kor_codegen_cranelift::JitCompiledModule,
    name: &str,
    a: i128,
    b: i128,
) -> i64 {
    let pointer = module.get_fn_ptr(name).unwrap();
    // SAFETY: the lambda signature is (I128, I128) -> I64, which Cranelift
    // lowers to four I64 argument registers and one I64 return.
    let function: extern "C" fn(i64, i64, i64, i64) -> i64 =
        unsafe { std::mem::transmute(pointer) };
    let (a_lo, a_hi) = split_wide(a);
    let (b_lo, b_hi) = split_wide(b);
    function(a_lo, a_hi, b_lo, b_hi)
}

#[derive(Copy, Clone, Debug)]
enum SatKind {
    Add,
    Sub,
    Mul,
}

fn sat_const_module(kind: SatKind, signed: bool, a: i128, b: i128, expected: i128) -> Omega {
    let mut builder = KirBuilder::new("sat");
    let i128_ty = builder.ty(KirType::I128);
    let u128_ty = builder.ty(KirType::U128);
    let val_ty = if signed { i128_ty } else { u128_ty };
    let i32_ty = builder.ty_i32();
    let bool_ty = builder.ty_bool();
    let root = builder.begin_region(vec![]).unwrap();
    let lhs = builder.emit_const_int(val_ty, a).unwrap();
    let rhs = builder.emit_const_int(val_ty, b).unwrap();
    let result = match kind {
        SatKind::Add => builder.emit_add_sat(val_ty, lhs, rhs).unwrap(),
        SatKind::Sub => builder
            .emit_op(KirOp::SubSat(lhs, rhs), vec![val_ty])
            .unwrap()[0],
        SatKind::Mul => builder
            .emit_op(KirOp::MulSat(lhs, rhs), vec![val_ty])
            .unwrap()[0],
    };
    let expected_val = builder.emit_const_int(val_ty, expected).unwrap();
    let cond = builder
        .emit_op(KirOp::CmpEq(result, expected_val), vec![bool_ty])
        .unwrap()[0];

    let then_region = builder.begin_region(vec![]).unwrap();
    let one = builder.emit_const_int(i32_ty, 1).unwrap();
    builder.finish_region(then_region, vec![one]).unwrap();

    let else_region = builder.begin_region(vec![]).unwrap();
    let zero = builder.emit_const_int(i32_ty, 0).unwrap();
    builder.finish_region(else_region, vec![zero]).unwrap();

    let gamma = builder
        .emit_gamma(cond, vec![], vec![then_region, else_region], vec![i32_ty])
        .unwrap();
    builder.finish_region(root, vec![gamma[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    let draft = builder.begin_lambda("sat", sig, CallingConv::Kor);
    builder.finish_lambda(draft, root);
    builder.finish()
}

#[test]
fn jit_saturating_i128_oracle() {
    let cases: &[(i128, i128)] = &[
        (0, 0),
        (i128::MAX, 1),
        (i128::MIN, -1),
        (i128::MAX, i128::MAX),
        (i128::MIN, i128::MIN),
        (-5, 7),
        (i128::MAX, -1),
        (i128::MIN, 1),
        (i128::MAX, 2),
        (i128::MIN, 2),
        (-1, i128::MIN),
    ];
    for signed in [true, false] {
        for kind in [SatKind::Add, SatKind::Sub, SatKind::Mul] {
            for (a, b) in cases {
                let expected = if signed {
                    match kind {
                        SatKind::Add => a.saturating_add(*b),
                        SatKind::Sub => a.saturating_sub(*b),
                        SatKind::Mul => a.saturating_mul(*b),
                    }
                } else {
                    let ua = *a as u128;
                    let ub = *b as u128;
                    let res = match kind {
                        SatKind::Add => ua.saturating_add(ub),
                        SatKind::Sub => ua.saturating_sub(ub),
                        SatKind::Mul => ua.saturating_mul(ub),
                    };
                    res as i128
                };
                let omega = sat_const_module(kind, signed, *a, *b, expected);
                assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
                let module = compile_jit(&omega).unwrap();
                assert_eq!(
                    module.call_i32_0("sat").unwrap(),
                    1,
                    "sat {:?} signed={} {} op {}",
                    kind,
                    signed,
                    a,
                    b
                );
            }
        }
    }
}

#[test]
fn jit_saturating_i128_named_edges() {
    let max = i128::MAX;
    let min = i128::MIN;
    let edges: &[(SatKind, i128, i128, i128)] = &[
        (SatKind::Add, 0, 0, 0),
        (SatKind::Add, max, 1, max),
        (SatKind::Add, min, -1, min),
        (SatKind::Sub, min, 1, min),
        (SatKind::Sub, max, -1, max),
        (SatKind::Mul, max, 2, max),
        (SatKind::Mul, min, -1, max),
        (SatKind::Mul, -5, 7, -35),
        (SatKind::Mul, max, 0, 0),
        (SatKind::Add, max, max, max),
        (SatKind::Sub, min, max, min),
    ];
    for (kind, a, b, expected) in edges {
        let omega = sat_const_module(*kind, true, *a, *b, *expected);
        assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
        let module = compile_jit(&omega).unwrap();
        assert_eq!(module.call_i32_0("sat").unwrap(), 1);
    }
    // Unsigned named edges.
    let umax = u128::MAX as i128;
    let uedges: &[(SatKind, i128, i128, i128)] = &[
        (SatKind::Add, umax, 1, umax),
        (SatKind::Sub, 0, 1, 0),
        (SatKind::Mul, umax, 2, umax),
        (SatKind::Mul, 5, 7, 35),
    ];
    for (kind, a, b, expected) in uedges {
        let omega = sat_const_module(*kind, false, *a, *b, *expected);
        assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
        let module = compile_jit(&omega).unwrap();
        assert_eq!(module.call_i32_0("sat").unwrap(), 1);
    }
}

#[test]
fn jit_128_bit_arithmetic_division_and_calls() {
    let omega = wide_integer_module();
    assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
    assert!(!emit_object(&omega).unwrap().is_empty());
    let module = compile_jit(&omega).unwrap();

    let cases = [
        (
            0x1234_5678_9abc_def0_1122_3344_5566_7788i128,
            0x0fed_cba9_8765_4321_00ff_eedd_ccbb_aa99i128,
        ),
        (
            -123_456_789_012_345_678_901_234_567_890i128,
            98_765_432_109_876_543_210i128,
        ),
        (i128::MAX / 3, -987_654_321i128),
    ];
    for (a, b) in cases {
        let sum = a.wrapping_add(b);
        let diff = a.wrapping_sub(b);
        let product = sum.wrapping_mul(diff);
        let shifted = product << 3;
        let expected = (shifted / b) ^ (shifted % b);
        assert_eq!(
            call_wide_pair(&module, "wide_mix", a, b),
            expected as i64,
            "wide_mix({a}, {b})"
        );
    }

    let x = (1u128 << 100) + 42;
    let y = 12_345_678_901_234_567_890u128;
    let expected = ((x / y) << 1) | (x % y);
    assert_eq!(
        call_wide_pair(&module, "wide_udiv", x as i128, y as i128),
        expected as i64
    );

    assert_eq!(module.call_i64_0("wide_const").unwrap(), 1);
    assert_eq!(module.call_i64_0("wide_call").unwrap(), 7);
}

fn many_lambdas_module(count: usize) -> Omega {
    let mut builder = KirBuilder::new("many");
    let i32_ty = builder.ty_i32();
    let sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    for index in 0..count {
        let root = builder.begin_region(vec![]).unwrap();
        let a = builder.emit_const_int(i32_ty, 40).unwrap();
        let b = builder.emit_const_int(i32_ty, 2).unwrap();
        let result = builder.emit_add_exact(i32_ty, a, b).unwrap();
        builder.finish_region(root, vec![result]).unwrap();
        let draft = builder.begin_lambda(format!("f{index}"), sig, CallingConv::Kor);
        builder.finish_lambda(draft, root);
    }
    builder.finish()
}

#[test]
fn parallel_object_and_jit_match_serial() {
    let omega = many_lambdas_module(32);
    // SAFETY: test-local env mutation, restored below; other tests in this
    // binary are thread-count agnostic (results are identical either way).
    unsafe { std::env::set_var("KOR_COMPILE_THREADS", "1") };
    let serial_object = emit_object(&omega).unwrap();
    let serial_jit = compile_jit(&omega).unwrap();
    assert_eq!(serial_jit.call_i32_0("f7").unwrap(), 42);
    unsafe { std::env::set_var("KOR_COMPILE_THREADS", "8") };
    let parallel_object = emit_object(&omega).unwrap();
    let parallel_jit = compile_jit(&omega).unwrap();
    assert_eq!(parallel_jit.call_i32_0("f7").unwrap(), 42);
    assert_eq!(parallel_jit.call_i32_0("f31").unwrap(), 42);
    assert_eq!(serial_object, parallel_object);
    unsafe { std::env::remove_var("KOR_COMPILE_THREADS") };
}
