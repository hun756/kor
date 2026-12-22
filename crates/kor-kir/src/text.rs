//! Canonical, deterministic `.kir` text output.

use std::fmt::Write as _;

use crate::ir::{KirNode, KirNodeId, KirOp, KirValId, Omega};
use crate::types::{KirType, KirTypeId, StateKind};

fn text_threads(work: usize) -> usize {
    if work < 4096 {
        return 1;
    }
    let cap = std::thread::available_parallelism().map_or(1, usize::from);
    let wanted = std::env::var("KOR_COMPILE_THREADS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(cap);
    wanted.clamp(1, cap).min(work).max(1)
}

fn join_parallel<T, F>(items: &[T], threads: usize, render: F) -> String
where
    T: Sync,
    F: Fn(&T) -> String + Sync + Send,
{
    if threads <= 1 || items.is_empty() {
        let mut out = String::new();
        for item in items {
            out.push_str(&render(item));
        }
        return out;
    }
    let chunk_size = items.len().div_ceil(threads);
    let chunks: Vec<&[T]> = items.chunks(chunk_size).collect();
    let render_ref = &render;
    let parts: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                scope.spawn(move || {
                    let mut out = String::new();
                    for item in chunk.iter() {
                        out.push_str(&render_ref(item));
                    }
                    out
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    let total: usize = parts.iter().map(String::len).sum();
    let mut out = String::with_capacity(total);
    for part in parts {
        out.push_str(&part);
    }
    out
}

fn write_region_text(
    output: &mut String,
    omega: &Omega,
    index: crate::ir::KirRegionId,
    region: &crate::ir::KirRegion,
) {
    let _ = write!(output, "  region @r{} params=", index.raw_u32());
    write_value_list(output, &region.params);
    let _ = write!(output, " results=");
    write_value_list(output, &region.results);
    let _ = writeln!(output, " {{");
    for node in &region.nodes {
        write_node(output, omega, *node);
    }
    let _ = writeln!(output, "  }}");
}

pub fn emit_text(omega: &Omega) -> String {
    // Sprint 32A: pre-size the buffer, write value lists in place, and
    // render the values/regions sections in parallel chunks; this runs on
    // every decode/verify of a ~400k-node module. Output bytes are
    // unchanged (content hashes stay identical).
    let estimate = omega
        .values
        .len()
        .saturating_mul(24)
        .saturating_add(omega.nodes.len().saturating_mul(48))
        .saturating_add(omega.regions.len().saturating_mul(64))
        .saturating_add(1 << 20);
    let mut output = String::with_capacity(estimate);
    let _ = writeln!(
        output,
        "omega {:?} abi=\"kor-v2\" edition=\"2026\" profile=0x{:08x} dialect=0x{:08x} cap=0x{:016x} {{",
        omega.name, omega.profile_mask, omega.dialect_mask, omega.cap_mask
    );

    for (index, ty) in omega.types.iter() {
        let _ = writeln!(output, "  type @t{} = {}", index.raw_u32(), type_text(ty));
    }
    let value_items: Vec<_> = omega.values.iter().collect();
    output.push_str(&join_parallel(
        &value_items,
        text_threads(value_items.len()),
        |&(index, value)| format!("  value @v{} : @t{}\n", index.raw_u32(), value.ty.raw_u32()),
    ));
    let region_items: Vec<_> = omega.regions.iter().collect();
    output.push_str(&join_parallel(
        &region_items,
        text_threads(region_items.len()),
        |&(index, region)| {
            let mut chunk = String::new();
            write_region_text(&mut chunk, omega, index, region);
            chunk
        },
    ));
    for (_index, lambda) in omega.lambdas.iter() {
        let convention = match lambda.calling_conv {
            crate::ir::CallingConv::Kor => "kor",
            crate::ir::CallingConv::C => "c",
        };
        let _ = writeln!(
            output,
            "  lambda @{} sig=@t{} conv={} root=@r{}",
            lambda.name,
            lambda.sig.raw_u32(),
            convention,
            lambda.root_region.raw_u32()
        );
    }
    for (index, extern_func) in omega.externs.iter() {
        let convention = match extern_func.calling_conv {
            crate::ir::CallingConv::Kor => "kor",
            crate::ir::CallingConv::C => "c",
        };
        let _ = writeln!(
            output,
            "  extern @x{} {} sig=@t{} conv={}",
            index.raw_u32(),
            extern_func.name,
            extern_func.sig.raw_u32(),
            convention
        );
    }
    for (index, delta) in omega.deltas.iter() {
        let _ = writeln!(
            output,
            "  delta @d{} {} len={}",
            index.raw_u32(),
            delta.name,
            delta.bytes.len()
        );
    }
    for group in &omega.rec_groups {
        let lambdas = group
            .iter()
            .map(|lambda| format!("@l{}", lambda.raw_u32()))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(output, "  rec_group [{lambdas}]");
    }
    let _ = writeln!(output, "}}");
    output
}

fn type_text(ty: &KirType) -> String {
    match ty {
        KirType::Void => "void".into(),
        KirType::Bool => "bool".into(),
        KirType::I8 => "i8".into(),
        KirType::I16 => "i16".into(),
        KirType::I32 => "i32".into(),
        KirType::I64 => "i64".into(),
        KirType::U8 => "u8".into(),
        KirType::U16 => "u16".into(),
        KirType::U32 => "u32".into(),
        KirType::U64 => "u64".into(),
        KirType::I128 => "i128".into(),
        KirType::U128 => "u128".into(),
        KirType::Isize => "isize".into(),
        KirType::Usize => "usize".into(),
        KirType::F32 => "f32".into(),
        KirType::F64 => "f64".into(),
        KirType::Ptr { pointee, mutable } => format!(
            "ptr<@t{}, {}>",
            pointee.raw_u32(),
            if *mutable { "mut" } else { "imm" }
        ),
        KirType::Option(inner) => format!("option<@t{}>", inner.raw_u32()),
        KirType::Array {
            elem,
            len,
            stride,
            align,
        } => format!(
            "array<@t{}; {len}; stride={stride}; align={align}>",
            elem.raw_u32()
        ),
        KirType::Slice { elem, mutable } => format!(
            "slice<@t{}, {}>",
            elem.raw_u32(),
            if *mutable { "mut" } else { "imm" }
        ),
        KirType::Struct {
            name,
            fields,
            size,
            align,
            offsets,
        } => format!(
            "struct {} {{ fields=[{}] size={} align={} offsets=[{}] }}",
            name,
            type_list(fields),
            size,
            align,
            offsets
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        KirType::TaggedUnion {
            name,
            tag_ty,
            variants,
            size,
            align,
        } => {
            let variants = variants
                .iter()
                .enumerate()
                .map(|(index, variant)| {
                    format!(
                        "v{index}: {{ fields=[{}] offsets=[{}] }}",
                        type_list(&variant.fields),
                        variant
                            .field_offsets
                            .iter()
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "taggedunion {name} {{ tag=@t{} variants=[{}] size={size} align={align} }}",
                tag_ty.raw_u32(),
                variants
            )
        }
        KirType::Linear(inner) => format!("linear<@t{}>", inner.raw_u32()),
        KirType::State(kind) => match kind {
            StateKind::Mem => "state.mem".into(),
            StateKind::Alloc => "state.alloc".into(),
            StateKind::Atomic => "state.atomic".into(),
            StateKind::Effect(id) => format!("state.effect({id})"),
        },
        KirType::Result { ok, err } => {
            format!("result<@t{}, @t{}>", ok.raw_u32(), err.raw_u32())
        }
        KirType::FnSig { params, results } => {
            format!("fnsig({}) -> ({})", type_list(params), type_list(results))
        }
        KirType::Simd { elem, lanes } => format!("simd<@t{}; {lanes}>", elem.raw_u32()),
        KirType::InteriorMut(inner) => format!("interior_mut<@t{}>", inner.raw_u32()),
    }
}

fn type_list(types: &[KirTypeId]) -> String {
    types
        .iter()
        .map(|ty| format!("@t{}", ty.raw_u32()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn write_value_list(output: &mut String, values: &[KirValId]) {
    let _ = output.write_str("[");
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            let _ = output.write_str(", ");
        }
        let _ = write!(output, "@v{}", value.raw_u32());
    }
    let _ = output.write_str("]");
}

fn write_node(output: &mut String, omega: &Omega, node_id: KirNodeId) {
    let node = &omega.nodes[node_id];
    let _ = write!(output, "    node @n{} = ", node_id.raw_u32());
    write_op(output, node);
    if !node.results.is_empty() {
        let _ = output.write_str(" -> ");
        write_value_list(output, &node.results);
    }
    let _ = writeln!(output);
}

fn write_op(output: &mut String, node: &KirNode) {
    let _ = match &node.op {
        KirOp::ConstInt { ty, value } => {
            write!(output, "const.int {value} : @t{}", ty.raw_u32())
        }
        KirOp::ConstBool(value) => write!(output, "const.bool {value}"),
        KirOp::ConstFloat { ty, bits } => {
            write!(output, "const.float {bits:016x} : @t{}", ty.raw_u32())
        }
        KirOp::AddExact(a, b) => write_binary(output, "add.exact", *a, *b),
        KirOp::SubExact(a, b) => write_binary(output, "sub.exact", *a, *b),
        KirOp::MulExact(a, b) => write_binary(output, "mul.exact", *a, *b),
        KirOp::DivExact(a, b) => write_binary(output, "div.exact", *a, *b),
        KirOp::RemExact(a, b) => write_binary(output, "rem.exact", *a, *b),
        KirOp::AddWrap(a, b) => write_binary(output, "add.wrap", *a, *b),
        KirOp::SubWrap(a, b) => write_binary(output, "sub.wrap", *a, *b),
        KirOp::MulWrap(a, b) => write_binary(output, "mul.wrap", *a, *b),
        KirOp::AddSat(a, b) => write_binary(output, "add.sat", *a, *b),
        KirOp::SubSat(a, b) => write_binary(output, "sub.sat", *a, *b),
        KirOp::MulSat(a, b) => write_binary(output, "mul.sat", *a, *b),
        KirOp::BitAnd(a, b) => write_binary(output, "bit.and", *a, *b),
        KirOp::BitOr(a, b) => write_binary(output, "bit.or", *a, *b),
        KirOp::BitXor(a, b) => write_binary(output, "bit.xor", *a, *b),
        KirOp::ShlExact(a, b) => write_binary(output, "shl.exact", *a, *b),
        KirOp::ShrExact(a, b) => write_binary(output, "shr.exact", *a, *b),
        KirOp::BitNot(value) => write!(output, "bit.not @v{}", value.raw_u32()),
        KirOp::AddChecked(a, b) => write_binary(output, "add.checked", *a, *b),
        KirOp::SubChecked(a, b) => write_binary(output, "sub.checked", *a, *b),
        KirOp::MulChecked(a, b) => write_binary(output, "mul.checked", *a, *b),
        KirOp::DivChecked(a, b) => write_binary(output, "div.checked", *a, *b),
        KirOp::CmpEq(a, b) => write_binary(output, "cmp.eq", *a, *b),
        KirOp::CmpNe(a, b) => write_binary(output, "cmp.ne", *a, *b),
        KirOp::CmpSlt(a, b) => write_binary(output, "cmp.slt", *a, *b),
        KirOp::CmpSle(a, b) => write_binary(output, "cmp.sle", *a, *b),
        KirOp::CmpSgt(a, b) => write_binary(output, "cmp.sgt", *a, *b),
        KirOp::CmpSge(a, b) => write_binary(output, "cmp.sge", *a, *b),
        KirOp::Gamma {
            cond,
            inputs,
            branches,
        } => {
            let _ = write!(output, "gamma @v{} inputs=", cond.raw_u32());
            write_value_list(output, inputs);
            let _ = output.write_str(" branches=[");
            for (index, region) in branches.iter().enumerate() {
                if index > 0 {
                    let _ = output.write_str(", ");
                }
                let _ = write!(output, "@r{}", region.raw_u32());
            }
            output.write_str("]")
        }
        KirOp::Theta {
            init_args,
            body,
            continue_cond_idx,
        } => {
            let _ = output.write_str("theta init=");
            write_value_list(output, init_args);
            write!(
                output,
                " body=@r{} continue={continue_cond_idx}",
                body.raw_u32()
            )
        }
        KirOp::Call { callee, args } => {
            let _ = write!(output, "call @l{} args=", callee.raw_u32());
            write_value_list(output, args);
            Ok(())
        }
        KirOp::StackSlot { elem_ty } => {
            write!(output, "stack.slot @t{}", elem_ty.raw_u32())
        }
        KirOp::FieldPtr {
            base_ptr,
            field_index,
            byte_offset,
        } => write!(
            output,
            "field.ptr @v{} index={field_index} offset={byte_offset}",
            base_ptr.raw_u32()
        ),
        KirOp::TagPtr { base_ptr } => write!(output, "tag.ptr @v{}", base_ptr.raw_u32()),
        KirOp::VariantFieldPtr {
            base_ptr,
            variant_index,
            field_index,
            byte_offset,
        } => write!(
            output,
            "variant.field.ptr @v{} variant={variant_index} field={field_index} offset={byte_offset}",
            base_ptr.raw_u32()
        ),
        KirOp::ExternCall { callee, args } => {
            let _ = write!(output, "extern.call @x{} args=", callee.raw_u32());
            write_value_list(output, args);
            Ok(())
        }
        KirOp::GlobalDataAddr { delta } => {
            write!(output, "data.addr @d{}", delta.raw_u32())
        }
        KirOp::PtrNull { ptr_ty } => write!(output, "ptr.null @t{}", ptr_ty.raw_u32()),
        KirOp::PtrIsNull(value) => write!(output, "ptr.is_null @v{}", value.raw_u32()),
        KirOp::PtrCast { ptr, dst_ptr_ty } => write!(
            output,
            "ptr.cast @v{} -> @t{}",
            ptr.raw_u32(),
            dst_ptr_ty.raw_u32()
        ),
        KirOp::IntCast { val, dst_ty } => write!(
            output,
            "int.cast @v{} -> @t{}",
            val.raw_u32(),
            dst_ty.raw_u32()
        ),
        KirOp::MemLoad { mem, ptr } => {
            write!(output, "mem.load @v{}, @v{}", mem.raw_u32(), ptr.raw_u32())
        }
        KirOp::MemStore { mem, ptr, value } => write!(
            output,
            "mem.store @v{}, @v{}, @v{}",
            mem.raw_u32(),
            ptr.raw_u32(),
            value.raw_u32()
        ),
        KirOp::MemCopy { mem, dst, src } => write!(
            output,
            "mem.copy @v{}, @v{}, @v{}",
            mem.raw_u32(),
            dst.raw_u32(),
            src.raw_u32()
        ),
        KirOp::Consume(value) => write!(output, "consume @v{}", value.raw_u32()),
        KirOp::OpaqueBarrier(value) => {
            write!(output, "opaque.barrier @v{}", value.raw_u32())
        }
        KirOp::OptionSome { val, opt_ty } => write!(
            output,
            "option.some @v{} : @t{}",
            val.raw_u32(),
            opt_ty.raw_u32()
        ),
        KirOp::OptionNone { opt_ty } => {
            write!(output, "option.none : @t{}", opt_ty.raw_u32())
        }
        KirOp::OptionIsSome(value) => write!(output, "option.is_some @v{}", value.raw_u32()),
        KirOp::OptionUnwrap(value) => write!(output, "option.unwrap @v{}", value.raw_u32()),
        KirOp::ElemPtr {
            base_ptr,
            index,
            elem_stride,
        } => write!(
            output,
            "elem.ptr @v{}, @v{} stride={elem_stride}",
            base_ptr.raw_u32(),
            index.raw_u32()
        ),
        KirOp::BoundsCheck { index, len } => {
            write!(
                output,
                "bounds.check @v{}, @v{}",
                index.raw_u32(),
                len.raw_u32()
            )
        }
        KirOp::SliceBoundsCheck {
            start,
            end,
            len,
            inclusive,
            state,
        } => {
            let name = if *inclusive {
                "slice.bounds.check.incl"
            } else {
                "slice.bounds.check"
            };
            write!(
                output,
                "{name} @v{}, @v{}, @v{}, @v{}",
                start.raw_u32(),
                end.raw_u32(),
                len.raw_u32(),
                state.raw_u32()
            )
        }
        KirOp::SliceMake { ptr, len, slice_ty } => write!(
            output,
            "slice.make @v{}, @v{} : @t{}",
            ptr.raw_u32(),
            len.raw_u32(),
            slice_ty.raw_u32()
        ),
        KirOp::SlicePtr(value) => write!(output, "slice.ptr @v{}", value.raw_u32()),
        KirOp::SliceLen(value) => write!(output, "slice.len @v{}", value.raw_u32()),
        KirOp::FAdd(a, b) => write_binary(output, "fadd", *a, *b),
        KirOp::FSub(a, b) => write_binary(output, "fsub", *a, *b),
        KirOp::FMul(a, b) => write_binary(output, "fmul", *a, *b),
        KirOp::FDiv(a, b) => write_binary(output, "fdiv", *a, *b),
        KirOp::FNeg(value) => write!(output, "fneg @v{}", value.raw_u32()),
        KirOp::FCmpEq(a, b) => write_binary(output, "fcmp.eq", *a, *b),
        KirOp::FCmpNe(a, b) => write_binary(output, "fcmp.ne", *a, *b),
        KirOp::FCmpLt(a, b) => write_binary(output, "fcmp.lt", *a, *b),
        KirOp::FCmpLe(a, b) => write_binary(output, "fcmp.le", *a, *b),
        KirOp::FCmpGt(a, b) => write_binary(output, "fcmp.gt", *a, *b),
        KirOp::FCmpGe(a, b) => write_binary(output, "fcmp.ge", *a, *b),
        KirOp::FloatToI32Sat(value) => {
            write!(output, "float.to_i32_sat @v{}", value.raw_u32())
        }
        KirOp::ResultOk { ok_val, result_ty } => match ok_val {
            Some(value) => write!(
                output,
                "result.ok @v{} : @t{}",
                value.raw_u32(),
                result_ty.raw_u32()
            ),
            None => write!(output, "result.ok - : @t{}", result_ty.raw_u32()),
        },
        KirOp::ResultErr { err_val, result_ty } => write!(
            output,
            "result.err @v{} : @t{}",
            err_val.raw_u32(),
            result_ty.raw_u32()
        ),
        KirOp::ResultIsOk(value) => write!(output, "result.is_ok @v{}", value.raw_u32()),
        KirOp::ResultUnwrapOk(value) => {
            write!(output, "result.unwrap_ok @v{}", value.raw_u32())
        }
        KirOp::ResultUnwrapErr(value) => {
            write!(output, "result.unwrap_err @v{}", value.raw_u32())
        }
        KirOp::Trap { code } => write!(output, "trap {code}"),
        KirOp::MemLoadUnaligned { mem, ptr } => {
            write!(
                output,
                "mem.load.unaligned @v{}, @v{}",
                mem.raw_u32(),
                ptr.raw_u32()
            )
        }
        KirOp::MemStoreUnaligned { mem, ptr, value } => write!(
            output,
            "mem.store.unaligned @v{}, @v{}, @v{}",
            mem.raw_u32(),
            ptr.raw_u32(),
            value.raw_u32()
        ),
        KirOp::FuncAddr { callee } => write!(output, "func.addr @l{}", callee.raw_u32()),
        KirOp::CallIndirect { sig, fn_ptr, args } => {
            let _ = write!(
                output,
                "call.indirect @t{} @v{} args=",
                sig.raw_u32(),
                fn_ptr.raw_u32()
            );
            write_value_list(output, args);
            Ok(())
        }
        KirOp::TailCall { callee, args } => {
            let _ = write!(output, "tail.call @l{} args=", callee.raw_u32());
            write_value_list(output, args);
            Ok(())
        }
        KirOp::AtomicLoad {
            state,
            ptr,
            ordering,
        } => write!(
            output,
            "atomic.load @v{}, @v{} ord={}",
            state.raw_u32(),
            ptr.raw_u32(),
            ordering
        ),
        KirOp::AtomicStore {
            state,
            ptr,
            value,
            ordering,
        } => write!(
            output,
            "atomic.store @v{}, @v{}, @v{} ord={}",
            state.raw_u32(),
            ptr.raw_u32(),
            value.raw_u32(),
            ordering
        ),
        KirOp::AtomicRmw {
            state,
            ptr,
            value,
            op,
            ordering,
        } => write!(
            output,
            "atomic.rmw{} @v{}, @v{}, @v{} ord={}",
            op,
            state.raw_u32(),
            ptr.raw_u32(),
            value.raw_u32(),
            ordering
        ),
        KirOp::AtomicCas {
            state,
            ptr,
            expected,
            desired,
            ordering,
        } => write!(
            output,
            "atomic.cas @v{}, @v{}, @v{}, @v{} ord={}",
            state.raw_u32(),
            ptr.raw_u32(),
            expected.raw_u32(),
            desired.raw_u32(),
            ordering
        ),
        KirOp::AtomicFence { state, ordering } => {
            write!(
                output,
                "atomic.fence @v{} ord={}",
                state.raw_u32(),
                ordering
            )
        }
        KirOp::AtomicCasWeak {
            state,
            ptr,
            expected,
            desired,
            ordering,
        } => write!(
            output,
            "atomic.cas_weak @v{}, @v{}, @v{}, @v{} ord={}",
            state.raw_u32(),
            ptr.raw_u32(),
            expected.raw_u32(),
            desired.raw_u32(),
            ordering
        ),
        KirOp::CpuPause { state } => write!(output, "cpu.pause @v{}", state.raw_u32()),
        KirOp::ThreadYield { state } => write!(output, "thread.yield @v{}", state.raw_u32()),
        KirOp::AtomicCompilerFence { state } => {
            write!(output, "atomic.compiler_fence @v{}", state.raw_u32())
        }
        KirOp::SimdSplat { simd_ty, val } => write!(
            output,
            "simd.splat @t{}, @v{}",
            simd_ty.raw_u32(),
            val.raw_u32()
        ),
        KirOp::SimdLoad {
            state,
            ptr,
            simd_ty,
            aligned,
        } => write!(
            output,
            "simd.load @v{}, @v{}, @t{} aligned={}",
            state.raw_u32(),
            ptr.raw_u32(),
            simd_ty.raw_u32(),
            aligned
        ),
        KirOp::SimdStore {
            state,
            ptr,
            vec,
            aligned,
        } => write!(
            output,
            "simd.store @v{}, @v{}, @v{} aligned={}",
            state.raw_u32(),
            ptr.raw_u32(),
            vec.raw_u32(),
            aligned
        ),
        KirOp::SimdUnary { vec, op } => {
            write!(output, "simd.unary{} @v{}", op, vec.raw_u32())
        }
        KirOp::SimdBinary { lhs, rhs, op } => {
            write!(
                output,
                "simd.binary{} @v{}, @v{}",
                op,
                lhs.raw_u32(),
                rhs.raw_u32()
            )
        }
        KirOp::SimdFma { a, b, c } => write!(
            output,
            "simd.fma @v{}, @v{}, @v{}",
            a.raw_u32(),
            b.raw_u32(),
            c.raw_u32()
        ),
        KirOp::SimdCmp { lhs, rhs, op } => {
            write!(
                output,
                "simd.cmp{} @v{}, @v{}",
                op,
                lhs.raw_u32(),
                rhs.raw_u32()
            )
        }
        KirOp::SimdSelect {
            mask,
            on_true,
            on_false,
        } => write!(
            output,
            "simd.select @v{}, @v{}, @v{}",
            mask.raw_u32(),
            on_true.raw_u32(),
            on_false.raw_u32()
        ),
        KirOp::SimdExtract { vec, lane } => {
            write!(output, "simd.extract @v{} lane={}", vec.raw_u32(), lane)
        }
        KirOp::SimdReplace { vec, val, lane } => write!(
            output,
            "simd.replace @v{}, @v{} lane={}",
            vec.raw_u32(),
            val.raw_u32(),
            lane
        ),
        KirOp::SimdShuffle {
            lhs,
            rhs,
            mask_lo,
            mask_hi,
        } => write!(
            output,
            "simd.shuffle @v{}, @v{} lo={} hi={}",
            lhs.raw_u32(),
            rhs.raw_u32(),
            mask_lo,
            mask_hi
        ),
        KirOp::SimdBitmask { vec } => write!(output, "simd.bitmask @v{}", vec.raw_u32()),
        KirOp::SimdReduce { vec, op } => {
            write!(output, "simd.reduce{} @v{}", op, vec.raw_u32())
        }
    };
}

fn write_binary(
    output: &mut String,
    name: &str,
    lhs: crate::ir::KirValId,
    rhs: crate::ir::KirValId,
) -> std::fmt::Result {
    write!(output, "{name} @v{}, @v{}", lhs.raw_u32(), rhs.raw_u32())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::KirBuilder;
    use crate::ir::CallingConv;

    fn demo_omega() -> Omega {
        let mut builder = KirBuilder::new("demo");
        let i32_ty = builder.ty_i32();
        let lhs = builder.alloc_value(i32_ty);
        let rhs = builder.alloc_value(i32_ty);
        let region = builder.begin_region(Vec::new()).unwrap();
        let sum = builder.emit_add_exact(i32_ty, lhs, rhs).unwrap();
        builder.finish_region(region, vec![sum]).unwrap();
        let sig = builder.ty_fn_sig(Vec::new(), vec![i32_ty]);
        let draft = builder.begin_lambda("main", sig, CallingConv::Kor);
        builder.finish_lambda(draft, region);
        builder.finish()
    }

    #[test]
    fn text_is_stable_and_indexed() {
        let first = emit_text(&demo_omega());
        let second = emit_text(&demo_omega());
        assert_eq!(first, second);
        assert!(first.starts_with("omega \"demo\" abi=\"kor-v2\" edition=\"2026\""));
        assert!(first.contains("type @t0 = i32"));
        assert!(first.contains("region @r0 params=[] results=[@v2]"));
        assert!(first.contains("lambda @main sig=@t"));
        assert!(first.ends_with("}\n"));
    }
}
