//! KBC2 container encoding and decoding.

use kor_base::{Arena, ContentHash, Idx};
use kor_diag::DiagCode;

use crate::ir::{
    CallingConv, KirDelta, KirLambda, KirNode, KirNodeId, KirOp, KirRegion, KirValId, KirValue,
    Omega,
};
use crate::text::emit_text;
use crate::types::{KirType, KirTypeId, StateKind};
use crate::verify::{KirVerifyError, ProofCertSummary, verify_module};

pub const KBC_MAGIC: &[u8; 4] = b"KBC2";
pub const KBC_ABI_VERSION: u16 = 2;
pub const KBC_EDITION: u16 = 2026;
pub const SECTION_CAP_MANIFEST: u32 = 0x01;
pub const SECTION_RVSDG_CODE_BODY: u32 = 0x04;
pub const SECTION_PROOF_CERTS: u32 = 0x07;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct KbcHeader {
    pub magic: [u8; 4],
    pub abi_version: u16,
    pub edition: u16,
    pub profile_mask: u32,
    pub dialect_mask: u32,
    pub flags: u32,
    pub section_count: u32,
    pub section_table_off: u64,
    pub content_blake3: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedKbc {
    pub header: KbcHeader,
    pub omega: Omega,
    pub allowed_cap_mask: u64,
    pub proof: ProofCertSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KbcError {
    MalformedHeader(String),
    ChecksumMismatch,
    Verify(Vec<KirVerifyError>),
}

impl KbcError {
    pub fn diagnostic_code(&self) -> DiagCode {
        match self {
            Self::MalformedHeader(_) => DiagCode::KbcMalformedHeader,
            Self::ChecksumMismatch => DiagCode::KbcChecksumOrCapMismatch,
            Self::Verify(errors) => errors
                .first()
                .map(|error| error.code)
                .unwrap_or(DiagCode::KirPortTypeMismatch),
        }
    }
}

pub fn emit_kbc(omega: &Omega, allowed_cap_mask: u64) -> Result<Vec<u8>, KbcError> {
    let proof = verify_module(omega, allowed_cap_mask).map_err(KbcError::Verify)?;
    let mut cap_payload = Vec::new();
    write_u64(&mut cap_payload, allowed_cap_mask);

    let mut proof_payload = Vec::new();
    write_u32(&mut proof_payload, proof.lambda_count);
    write_u32(&mut proof_payload, proof.value_count);
    write_u32(&mut proof_payload, proof.node_count);
    write_u32(&mut proof_payload, proof.region_count);
    write_u64(&mut proof_payload, proof.cap_mask);

    let sections = [
        (SECTION_CAP_MANIFEST, cap_payload),
        (SECTION_RVSDG_CODE_BODY, encode_omega(omega)),
        (SECTION_PROOF_CERTS, proof_payload),
    ];
    encode_container(omega, allowed_cap_mask, sections)
}

fn encode_container(
    omega: &Omega,
    _allowed_cap_mask: u64,
    sections: [(u32, Vec<u8>); 3],
) -> Result<Vec<u8>, KbcError> {
    let table_off = 64u64;
    let table_len = 24u64 * sections.len() as u64;
    let mut offset = align8(table_off + table_len);
    let mut entries = Vec::with_capacity(sections.len());
    for (id, payload) in &sections {
        entries.push((*id, offset, payload.len() as u64));
        offset = align8(offset + payload.len() as u64);
    }
    let total = usize::try_from(offset)
        .map_err(|_| KbcError::MalformedHeader("KBC2 size overflow".into()))?;
    let mut bytes = vec![0u8; 64];
    bytes.resize(total, 0);

    for (index, (id, section_offset, length)) in entries.iter().enumerate() {
        let entry_offset = usize::try_from(table_off)
            .map_err(|_| KbcError::MalformedHeader("table offset overflow".into()))?
            + index * 24;
        put_u32(&mut bytes, entry_offset, *id);
        put_u32(&mut bytes, entry_offset + 4, 0);
        put_u64(&mut bytes, entry_offset + 8, *section_offset);
        put_u64(&mut bytes, entry_offset + 16, *length);
    }
    for ((_, payload), (_, section_offset, _)) in sections.iter().zip(entries.iter()) {
        let start = usize::try_from(*section_offset)
            .map_err(|_| KbcError::MalformedHeader("section offset overflow".into()))?;
        bytes[start..start + payload.len()].copy_from_slice(payload);
    }

    let content_hash = ContentHash::of_bytes(&bytes[64..]);
    let header = KbcHeader {
        magic: *KBC_MAGIC,
        abi_version: KBC_ABI_VERSION,
        edition: KBC_EDITION,
        profile_mask: omega.profile_mask,
        dialect_mask: omega.dialect_mask,
        flags: 1,
        section_count: sections.len() as u32,
        section_table_off: table_off,
        content_blake3: *content_hash.as_bytes(),
    };
    write_header(&mut bytes, &header);
    Ok(bytes)
}

pub fn decode_kbc(bytes: &[u8]) -> Result<DecodedKbc, KbcError> {
    let header = read_header(bytes)?;
    let table_off = usize::try_from(header.section_table_off)
        .map_err(|_| KbcError::MalformedHeader("section table offset overflow".into()))?;
    if table_off < 64 || header.section_table_off % 8 != 0 {
        return Err(KbcError::MalformedHeader(
            "invalid section table offset".into(),
        ));
    }
    let table_len = usize::try_from(header.section_count)
        .map_err(|_| KbcError::MalformedHeader("section count overflow".into()))?
        .checked_mul(24)
        .ok_or_else(|| KbcError::MalformedHeader("section table size overflow".into()))?;
    let table_end = table_off
        .checked_add(table_len)
        .ok_or_else(|| KbcError::MalformedHeader("section table end overflow".into()))?;
    if table_end > bytes.len() {
        return Err(KbcError::MalformedHeader(
            "section table exceeds input".into(),
        ));
    }
    let mut entries = Vec::new();
    for index in 0..header.section_count as usize {
        let entry = table_off + index * 24;
        let id = get_u32(bytes, entry)?;
        let flags = get_u32(bytes, entry + 4)?;
        let offset = get_u64(bytes, entry + 8)?;
        let length = get_u64(bytes, entry + 16)?;
        let offset_usize = usize::try_from(offset)
            .map_err(|_| KbcError::MalformedHeader("section offset overflow".into()))?;
        let length_usize = usize::try_from(length)
            .map_err(|_| KbcError::MalformedHeader("section length overflow".into()))?;
        if offset % 8 != 0
            || offset_usize < table_end
            || offset_usize
                .checked_add(length_usize)
                .is_none_or(|end| end > bytes.len())
        {
            return Err(KbcError::MalformedHeader(
                "section bounds are invalid".into(),
            ));
        }
        entries.push((id, flags, offset, length));
    }
    if entries.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
        return Err(KbcError::MalformedHeader(
            "sections are not sorted by id".into(),
        ));
    }
    if entries
        .windows(2)
        .any(|pair| pair[0].2 + pair[0].3 > pair[1].2)
    {
        return Err(KbcError::MalformedHeader("sections overlap".into()));
    }

    let actual_hash = ContentHash::of_bytes(&bytes[64..]);
    if actual_hash.as_bytes() != &header.content_blake3 {
        return Err(KbcError::ChecksumMismatch);
    }

    let mut allowed_cap_mask = None;
    let mut omega = None;
    let mut proof_counts = None;
    for (id, _flags, offset, length) in entries {
        let offset = usize::try_from(offset)
            .map_err(|_| KbcError::MalformedHeader("section offset overflow".into()))?;
        let length = usize::try_from(length)
            .map_err(|_| KbcError::MalformedHeader("section length overflow".into()))?;
        let payload = &bytes[offset..offset + length];
        match id {
            SECTION_CAP_MANIFEST => {
                if payload.len() != 8 {
                    return Err(KbcError::MalformedHeader(
                        "CAP_MANIFEST must be 8 bytes".into(),
                    ));
                }
                allowed_cap_mask = Some(get_u64(payload, 0)?);
            }
            SECTION_RVSDG_CODE_BODY => {
                omega = Some(decode_omega(payload)?);
            }
            SECTION_PROOF_CERTS => {
                if payload.len() != 24 {
                    return Err(KbcError::MalformedHeader(
                        "PROOF_CERTS must be 24 bytes".into(),
                    ));
                }
                proof_counts = Some((
                    get_u32(payload, 0)?,
                    get_u32(payload, 4)?,
                    get_u32(payload, 8)?,
                    get_u32(payload, 12)?,
                    get_u64(payload, 16)?,
                ));
            }
            _ => {
                return Err(KbcError::MalformedHeader(format!(
                    "unknown section id 0x{id:02x}"
                )));
            }
        }
    }

    let omega = omega.ok_or_else(|| KbcError::MalformedHeader("missing RVSDG_CODE_BODY".into()))?;
    let allowed_cap_mask =
        allowed_cap_mask.ok_or_else(|| KbcError::MalformedHeader("missing CAP_MANIFEST".into()))?;
    let (lambda_count, value_count, node_count, region_count, cap_mask) =
        proof_counts.ok_or_else(|| KbcError::MalformedHeader("missing PROOF_CERTS".into()))?;
    let content_hash = ContentHash::of_bytes(emit_text(&omega).as_bytes());
    Ok(DecodedKbc {
        header,
        omega,
        allowed_cap_mask,
        proof: ProofCertSummary {
            lambda_count,
            value_count,
            node_count,
            region_count,
            cap_mask,
            content_hash,
        },
    })
}

fn write_header(bytes: &mut [u8], header: &KbcHeader) {
    bytes[0..4].copy_from_slice(&header.magic);
    put_u16(bytes, 4, header.abi_version);
    put_u16(bytes, 6, header.edition);
    put_u32(bytes, 8, header.profile_mask);
    put_u32(bytes, 12, header.dialect_mask);
    put_u32(bytes, 16, header.flags);
    put_u32(bytes, 20, header.section_count);
    put_u64(bytes, 24, header.section_table_off);
    bytes[32..64].copy_from_slice(&header.content_blake3);
}

fn read_header(bytes: &[u8]) -> Result<KbcHeader, KbcError> {
    if bytes.len() < 64 {
        return Err(KbcError::MalformedHeader("KBC2 header is truncated".into()));
    }
    if &bytes[0..4] != KBC_MAGIC {
        return Err(KbcError::MalformedHeader("invalid KBC2 magic".into()));
    }
    let abi_version = get_u16(bytes, 4)?;
    if abi_version != KBC_ABI_VERSION {
        return Err(KbcError::MalformedHeader(
            "unsupported KBC2 ABI version".into(),
        ));
    }
    let edition = get_u16(bytes, 6)?;
    if edition != KBC_EDITION {
        return Err(KbcError::MalformedHeader("unsupported KBC2 edition".into()));
    }
    let mut content_blake3 = [0u8; 32];
    content_blake3.copy_from_slice(&bytes[32..64]);
    Ok(KbcHeader {
        magic: *KBC_MAGIC,
        abi_version,
        edition,
        profile_mask: get_u32(bytes, 8)?,
        dialect_mask: get_u32(bytes, 12)?,
        flags: get_u32(bytes, 16)?,
        section_count: get_u32(bytes, 20)?,
        section_table_off: get_u64(bytes, 24)?,
        content_blake3,
    })
}

fn encode_omega(omega: &Omega) -> Vec<u8> {
    let mut output = Vec::new();
    write_string(&mut output, &omega.name);
    write_u16(&mut output, omega.abi_version);
    write_u16(&mut output, omega.edition);
    write_u32(&mut output, omega.profile_mask);
    write_u32(&mut output, omega.dialect_mask);
    write_u64(&mut output, omega.cap_mask);

    write_u32(&mut output, omega.types.len() as u32);
    for (_, ty) in omega.types.iter() {
        write_type(&mut output, ty);
    }
    write_u32(&mut output, omega.values.len() as u32);
    for (_, value) in omega.values.iter() {
        write_u32(&mut output, value.ty.raw_u32());
        write_u32(
            &mut output,
            value.producer.map_or(u32::MAX, KirNodeId::raw_u32),
        );
    }
    write_u32(&mut output, omega.nodes.len() as u32);
    for (_, node) in omega.nodes.iter() {
        write_op(&mut output, &node.op);
        write_id_list(&mut output, &node.results);
    }
    write_u32(&mut output, omega.regions.len() as u32);
    for (_, region) in omega.regions.iter() {
        write_id_list(&mut output, &region.params);
        write_node_id_list(&mut output, &region.nodes);
        write_id_list(&mut output, &region.results);
    }
    write_u32(&mut output, omega.lambdas.len() as u32);
    for (_, lambda) in omega.lambdas.iter() {
        write_string(&mut output, &lambda.name);
        write_u32(&mut output, lambda.sig.raw_u32());
        write_u8(
            &mut output,
            match lambda.calling_conv {
                CallingConv::Kor => 0,
                CallingConv::C => 1,
            },
        );
        write_u32(&mut output, lambda.root_region.raw_u32());
    }
    write_u32(&mut output, omega.deltas.len() as u32);
    for delta in &omega.deltas {
        write_string(&mut output, &delta.name);
        write_u32(&mut output, delta.lambda.raw_u32());
    }
    write_u32(&mut output, omega.rec_groups.len() as u32);
    for group in &omega.rec_groups {
        write_u32(&mut output, group.len() as u32);
        for lambda in group {
            write_u32(&mut output, lambda.raw_u32());
        }
    }
    output
}

fn decode_omega(bytes: &[u8]) -> Result<Omega, KbcError> {
    let mut reader = Reader::new(bytes);
    let name = reader.string()?;
    let abi_version = reader.u16()?;
    let edition = reader.u16()?;
    let profile_mask = reader.u32()?;
    let dialect_mask = reader.u32()?;
    let cap_mask = reader.u64()?;
    if abi_version != KBC_ABI_VERSION || edition != KBC_EDITION {
        return Err(KbcError::MalformedHeader("Omega header mismatch".into()));
    }

    let mut types = Arena::new();
    let type_count = reader.u32()? as usize;
    for _ in 0..type_count {
        types.alloc(read_type(&mut reader)?);
    }
    let mut values = Arena::new();
    let value_count = reader.u32()? as usize;
    for _ in 0..value_count {
        let ty = read_idx(&mut reader)?;
        let producer = read_optional_idx(&mut reader)?;
        values.alloc(KirValue { ty, producer });
    }
    let mut nodes = Arena::new();
    let node_count = reader.u32()? as usize;
    for _ in 0..node_count {
        let op = read_op(&mut reader)?;
        let results = read_id_list(&mut reader)?;
        nodes.alloc(KirNode { op, results });
    }
    let mut regions = Arena::new();
    let region_count = reader.u32()? as usize;
    for _ in 0..region_count {
        let params = read_id_list(&mut reader)?;
        let region_nodes = read_node_id_list(&mut reader)?;
        let results = read_id_list(&mut reader)?;
        regions.alloc(KirRegion {
            params,
            nodes: region_nodes,
            results,
        });
    }
    let mut lambdas = Arena::new();
    let lambda_count = reader.u32()? as usize;
    for _ in 0..lambda_count {
        let name = reader.string()?;
        let sig = read_idx(&mut reader)?;
        let calling_conv = match reader.u8()? {
            0 => CallingConv::Kor,
            1 => CallingConv::C,
            _ => {
                return Err(KbcError::MalformedHeader(
                    "invalid calling convention".into(),
                ));
            }
        };
        let root_region = read_idx(&mut reader)?;
        lambdas.alloc(KirLambda {
            name,
            sig,
            calling_conv,
            root_region,
        });
    }
    let mut deltas = Vec::new();
    let delta_count = reader.u32()? as usize;
    for _ in 0..delta_count {
        let name = reader.string()?;
        deltas.push(KirDelta {
            name,
            lambda: read_idx(&mut reader)?,
        });
    }
    let mut rec_groups = Vec::new();
    let group_count = reader.u32()? as usize;
    for _ in 0..group_count {
        let count = reader.u32()? as usize;
        let mut group = Vec::with_capacity(count);
        for _ in 0..count {
            group.push(read_idx(&mut reader)?);
        }
        rec_groups.push(group);
    }
    if reader.remaining() != 0 {
        return Err(KbcError::MalformedHeader("trailing Omega bytes".into()));
    }
    let omega = Omega {
        name,
        abi_version,
        edition,
        profile_mask,
        dialect_mask,
        cap_mask,
        types,
        values,
        nodes,
        regions,
        lambdas,
        deltas,
        rec_groups,
    };
    validate_omega_refs(&omega)?;
    Ok(omega)
}

fn validate_omega_refs(omega: &Omega) -> Result<(), KbcError> {
    let type_len = omega.types.len();
    let value_len = omega.values.len();
    let node_len = omega.nodes.len();
    let region_len = omega.regions.len();
    let lambda_len = omega.lambdas.len();
    for (_, ty) in omega.types.iter() {
        let valid = match ty {
            KirType::Ptr { pointee, .. } | KirType::Linear(pointee) => {
                (pointee.raw_u32() as usize) < type_len
            }
            KirType::Struct { fields, .. } => {
                fields.iter().all(|id| (id.raw_u32() as usize) < type_len)
            }
            KirType::Result { ok, err } => {
                (ok.raw_u32() as usize) < type_len && (err.raw_u32() as usize) < type_len
            }
            KirType::FnSig { params, results } => params
                .iter()
                .chain(results)
                .all(|id| (id.raw_u32() as usize) < type_len),
            _ => true,
        };
        if !valid {
            return Err(KbcError::MalformedHeader(
                "type reference is out of bounds".into(),
            ));
        }
    }
    for (_, value) in omega.values.iter() {
        if (value.ty.raw_u32() as usize) >= type_len
            || value
                .producer
                .is_some_and(|node| (node.raw_u32() as usize) >= node_len)
        {
            return Err(KbcError::MalformedHeader(
                "value reference is out of bounds".into(),
            ));
        }
    }
    for (_, node) in omega.nodes.iter() {
        if node
            .results
            .iter()
            .any(|value| (value.raw_u32() as usize) >= value_len)
            || node
                .op
                .operands()
                .iter()
                .any(|value| (value.raw_u32() as usize) >= value_len)
        {
            return Err(KbcError::MalformedHeader(
                "node reference is out of bounds".into(),
            ));
        }
        match &node.op {
            KirOp::Gamma { branches, .. } => {
                if branches
                    .iter()
                    .any(|region| (region.raw_u32() as usize) >= region_len)
                {
                    return Err(KbcError::MalformedHeader(
                        "Gamma region reference is out of bounds".into(),
                    ));
                }
            }
            KirOp::Theta { body, .. } => {
                if (body.raw_u32() as usize) >= region_len {
                    return Err(KbcError::MalformedHeader(
                        "Theta region reference is out of bounds".into(),
                    ));
                }
            }
            KirOp::Call { callee, .. } if (callee.raw_u32() as usize) >= lambda_len => {
                return Err(KbcError::MalformedHeader(
                    "call target is out of bounds".into(),
                ));
            }
            _ => {}
        }
    }
    for (_, region) in omega.regions.iter() {
        if region
            .params
            .iter()
            .chain(&region.results)
            .any(|value| (value.raw_u32() as usize) >= value_len)
            || region
                .nodes
                .iter()
                .any(|node| (node.raw_u32() as usize) >= node_len)
        {
            return Err(KbcError::MalformedHeader(
                "region reference is out of bounds".into(),
            ));
        }
    }
    for (_, lambda) in omega.lambdas.iter() {
        if (lambda.sig.raw_u32() as usize) >= type_len
            || (lambda.root_region.raw_u32() as usize) >= region_len
        {
            return Err(KbcError::MalformedHeader(
                "lambda reference is out of bounds".into(),
            ));
        }
    }
    if omega
        .deltas
        .iter()
        .any(|delta| (delta.lambda.raw_u32() as usize) >= lambda_len)
    {
        return Err(KbcError::MalformedHeader(
            "delta reference is out of bounds".into(),
        ));
    }
    if omega
        .rec_groups
        .iter()
        .flat_map(|group| group.iter())
        .any(|lambda| (lambda.raw_u32() as usize) >= lambda_len)
    {
        return Err(KbcError::MalformedHeader(
            "rec group reference is out of bounds".into(),
        ));
    }
    Ok(())
}

fn write_type(output: &mut Vec<u8>, ty: &KirType) {
    match ty {
        KirType::Void => write_u8(output, 0),
        KirType::Bool => write_u8(output, 1),
        KirType::I8 => write_u8(output, 2),
        KirType::I16 => write_u8(output, 3),
        KirType::I32 => write_u8(output, 4),
        KirType::I64 => write_u8(output, 5),
        KirType::U8 => write_u8(output, 6),
        KirType::U16 => write_u8(output, 7),
        KirType::U32 => write_u8(output, 8),
        KirType::U64 => write_u8(output, 9),
        KirType::Isize => write_u8(output, 10),
        KirType::Usize => write_u8(output, 11),
        KirType::F32 => write_u8(output, 12),
        KirType::F64 => write_u8(output, 13),
        KirType::Ptr { pointee, mutable } => {
            write_u8(output, 14);
            write_u32(output, pointee.raw_u32());
            write_u8(output, u8::from(*mutable));
        }
        KirType::Linear(inner) => {
            write_u8(output, 15);
            write_u32(output, inner.raw_u32());
        }
        KirType::State(kind) => {
            write_u8(output, 16);
            match kind {
                StateKind::Mem => write_u8(output, 0),
                StateKind::Alloc => write_u8(output, 1),
                StateKind::Atomic => write_u8(output, 2),
                StateKind::Effect(id) => {
                    write_u8(output, 3);
                    write_u32(output, *id);
                }
            }
        }
        KirType::Result { ok, err } => {
            write_u8(output, 17);
            write_u32(output, ok.raw_u32());
            write_u32(output, err.raw_u32());
        }
        KirType::FnSig { params, results } => {
            write_u8(output, 18);
            write_u32(output, params.len() as u32);
            for param in params {
                write_u32(output, param.raw_u32());
            }
            write_u32(output, results.len() as u32);
            for result in results {
                write_u32(output, result.raw_u32());
            }
        }
        KirType::Struct {
            name,
            fields,
            size,
            align,
            offsets,
        } => {
            write_u8(output, 19);
            write_string(output, name);
            write_u32(output, fields.len() as u32);
            for field in fields {
                write_u32(output, field.raw_u32());
            }
            write_u32(output, *size);
            write_u32(output, *align);
            write_u32(output, offsets.len() as u32);
            for offset in offsets {
                write_u32(output, *offset);
            }
        }
    }
}

fn read_type(reader: &mut Reader<'_>) -> Result<KirType, KbcError> {
    Ok(match reader.u8()? {
        0 => KirType::Void,
        1 => KirType::Bool,
        2 => KirType::I8,
        3 => KirType::I16,
        4 => KirType::I32,
        5 => KirType::I64,
        6 => KirType::U8,
        7 => KirType::U16,
        8 => KirType::U32,
        9 => KirType::U64,
        10 => KirType::Isize,
        11 => KirType::Usize,
        12 => KirType::F32,
        13 => KirType::F64,
        14 => KirType::Ptr {
            pointee: read_idx(reader)?,
            mutable: reader.u8()? != 0,
        },
        15 => KirType::Linear(read_idx(reader)?),
        16 => KirType::State(match reader.u8()? {
            0 => StateKind::Mem,
            1 => StateKind::Alloc,
            2 => StateKind::Atomic,
            3 => StateKind::Effect(reader.u32()?),
            _ => return Err(KbcError::MalformedHeader("invalid state kind".into())),
        }),
        17 => KirType::Result {
            ok: read_idx(reader)?,
            err: read_idx(reader)?,
        },
        18 => {
            let params = read_type_ids(reader)?;
            let results = read_type_ids(reader)?;
            KirType::FnSig { params, results }
        }
        19 => {
            let name = reader.string()?;
            let fields = read_type_ids(reader)?;
            let size = reader.u32()?;
            let align = reader.u32()?;
            let count = reader.u32()? as usize;
            let mut offsets = Vec::with_capacity(count);
            for _ in 0..count {
                offsets.push(reader.u32()?);
            }
            KirType::Struct {
                name,
                fields,
                size,
                align,
                offsets,
            }
        }
        _ => return Err(KbcError::MalformedHeader("invalid type tag".into())),
    })
}

fn write_op(output: &mut Vec<u8>, op: &KirOp) {
    let tag: u8 = match op {
        KirOp::ConstInt { .. } => 0,
        KirOp::ConstBool(_) => 1,
        KirOp::ConstFloat { .. } => 2,
        KirOp::AddExact(..) => 3,
        KirOp::SubExact(..) => 4,
        KirOp::MulExact(..) => 5,
        KirOp::AddWrap(..) => 6,
        KirOp::SubWrap(..) => 7,
        KirOp::MulWrap(..) => 8,
        KirOp::AddSat(..) => 9,
        KirOp::SubSat(..) => 10,
        KirOp::MulSat(..) => 11,
        KirOp::CmpEq(..) => 12,
        KirOp::CmpNe(..) => 13,
        KirOp::CmpSlt(..) => 14,
        KirOp::CmpSle(..) => 15,
        KirOp::CmpSgt(..) => 16,
        KirOp::CmpSge(..) => 17,
        KirOp::Gamma { .. } => 18,
        KirOp::Theta { .. } => 19,
        KirOp::Call { .. } => 20,
        KirOp::StackSlot { .. } => 21,
        KirOp::MemLoad { .. } => 22,
        KirOp::MemStore { .. } => 23,
        KirOp::Consume(_) => 24,
        KirOp::OpaqueBarrier(_) => 25,
        KirOp::Trap { .. } => 26,
        KirOp::FieldPtr { .. } => 27,
        KirOp::DivExact(..) => 28,
        KirOp::RemExact(..) => 29,
        KirOp::ResultOk { .. } => 30,
        KirOp::ResultErr { .. } => 31,
        KirOp::ResultIsOk(_) => 32,
        KirOp::ResultUnwrapOk(_) => 33,
        KirOp::ResultUnwrapErr(_) => 34,
    };
    write_u8(output, tag);
    match op {
        KirOp::ConstInt { ty, value } => {
            write_u32(output, ty.raw_u32());
            write_i128(output, *value);
        }
        KirOp::ConstBool(value) => write_u8(output, u8::from(*value)),
        KirOp::ConstFloat { ty, bits } => {
            write_u32(output, ty.raw_u32());
            write_u64(output, *bits);
        }
        KirOp::AddExact(a, b)
        | KirOp::SubExact(a, b)
        | KirOp::MulExact(a, b)
        | KirOp::DivExact(a, b)
        | KirOp::RemExact(a, b)
        | KirOp::AddWrap(a, b)
        | KirOp::SubWrap(a, b)
        | KirOp::MulWrap(a, b)
        | KirOp::AddSat(a, b)
        | KirOp::SubSat(a, b)
        | KirOp::MulSat(a, b)
        | KirOp::CmpEq(a, b)
        | KirOp::CmpNe(a, b)
        | KirOp::CmpSlt(a, b)
        | KirOp::CmpSle(a, b)
        | KirOp::CmpSgt(a, b)
        | KirOp::CmpSge(a, b) => {
            write_u32(output, a.raw_u32());
            write_u32(output, b.raw_u32());
        }
        KirOp::Gamma {
            cond,
            inputs,
            branches,
        } => {
            write_u32(output, cond.raw_u32());
            write_id_list(output, inputs);
            write_u32(output, branches.len() as u32);
            for branch in branches {
                write_u32(output, branch.raw_u32());
            }
        }
        KirOp::Theta {
            init_args,
            body,
            continue_cond_idx,
        } => {
            write_id_list(output, init_args);
            write_u32(output, body.raw_u32());
            write_u32(output, *continue_cond_idx as u32);
        }
        KirOp::Call { callee, args } => {
            write_u32(output, callee.raw_u32());
            write_id_list(output, args);
        }
        KirOp::StackSlot { elem_ty } => write_u32(output, elem_ty.raw_u32()),
        KirOp::FieldPtr {
            base_ptr,
            field_index,
            byte_offset,
        } => {
            write_u32(output, base_ptr.raw_u32());
            write_u32(output, *field_index);
            write_u32(output, *byte_offset);
        }
        KirOp::MemLoad { mem, ptr } => {
            write_u32(output, mem.raw_u32());
            write_u32(output, ptr.raw_u32());
        }
        KirOp::MemStore { mem, ptr, value } => {
            write_u32(output, mem.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u32(output, value.raw_u32());
        }
        KirOp::Consume(value) | KirOp::OpaqueBarrier(value) => {
            write_u32(output, value.raw_u32());
        }
        KirOp::ResultOk { ok_val, result_ty } => {
            write_optional_idx(output, *ok_val);
            write_u32(output, result_ty.raw_u32());
        }
        KirOp::ResultErr { err_val, result_ty } => {
            write_u32(output, err_val.raw_u32());
            write_u32(output, result_ty.raw_u32());
        }
        KirOp::ResultIsOk(value) | KirOp::ResultUnwrapOk(value) | KirOp::ResultUnwrapErr(value) => {
            write_u32(output, value.raw_u32());
        }
        KirOp::Trap { code } => write_u16(output, *code),
    }
}

fn read_op(reader: &mut Reader<'_>) -> Result<KirOp, KbcError> {
    Ok(match reader.u8()? {
        0 => KirOp::ConstInt {
            ty: read_idx(reader)?,
            value: reader.i128()?,
        },
        1 => KirOp::ConstBool(reader.u8()? != 0),
        2 => KirOp::ConstFloat {
            ty: read_idx(reader)?,
            bits: reader.u64()?,
        },
        3 => KirOp::AddExact(read_idx(reader)?, read_idx(reader)?),
        4 => KirOp::SubExact(read_idx(reader)?, read_idx(reader)?),
        5 => KirOp::MulExact(read_idx(reader)?, read_idx(reader)?),
        6 => KirOp::AddWrap(read_idx(reader)?, read_idx(reader)?),
        7 => KirOp::SubWrap(read_idx(reader)?, read_idx(reader)?),
        8 => KirOp::MulWrap(read_idx(reader)?, read_idx(reader)?),
        9 => KirOp::AddSat(read_idx(reader)?, read_idx(reader)?),
        10 => KirOp::SubSat(read_idx(reader)?, read_idx(reader)?),
        11 => KirOp::MulSat(read_idx(reader)?, read_idx(reader)?),
        12 => KirOp::CmpEq(read_idx(reader)?, read_idx(reader)?),
        13 => KirOp::CmpNe(read_idx(reader)?, read_idx(reader)?),
        14 => KirOp::CmpSlt(read_idx(reader)?, read_idx(reader)?),
        15 => KirOp::CmpSle(read_idx(reader)?, read_idx(reader)?),
        16 => KirOp::CmpSgt(read_idx(reader)?, read_idx(reader)?),
        17 => KirOp::CmpSge(read_idx(reader)?, read_idx(reader)?),
        18 => {
            let cond = read_idx(reader)?;
            let inputs = read_id_list(reader)?;
            let count = reader.u32()? as usize;
            let mut branches = Vec::with_capacity(count);
            for _ in 0..count {
                branches.push(read_idx(reader)?);
            }
            KirOp::Gamma {
                cond,
                inputs,
                branches,
            }
        }
        19 => KirOp::Theta {
            init_args: read_id_list(reader)?,
            body: read_idx(reader)?,
            continue_cond_idx: reader.u32()? as usize,
        },
        20 => KirOp::Call {
            callee: read_idx(reader)?,
            args: read_id_list(reader)?,
        },
        21 => KirOp::StackSlot {
            elem_ty: read_idx(reader)?,
        },
        22 => KirOp::MemLoad {
            mem: read_idx(reader)?,
            ptr: read_idx(reader)?,
        },
        23 => KirOp::MemStore {
            mem: read_idx(reader)?,
            ptr: read_idx(reader)?,
            value: read_idx(reader)?,
        },
        24 => KirOp::Consume(read_idx(reader)?),
        25 => KirOp::OpaqueBarrier(read_idx(reader)?),
        26 => KirOp::Trap {
            code: reader.u16()?,
        },
        27 => KirOp::FieldPtr {
            base_ptr: read_idx(reader)?,
            field_index: reader.u32()?,
            byte_offset: reader.u32()?,
        },
        28 => KirOp::DivExact(read_idx(reader)?, read_idx(reader)?),
        29 => KirOp::RemExact(read_idx(reader)?, read_idx(reader)?),
        30 => KirOp::ResultOk {
            ok_val: read_optional_idx(reader)?,
            result_ty: read_idx(reader)?,
        },
        31 => KirOp::ResultErr {
            err_val: read_idx(reader)?,
            result_ty: read_idx(reader)?,
        },
        32 => KirOp::ResultIsOk(read_idx(reader)?),
        33 => KirOp::ResultUnwrapOk(read_idx(reader)?),
        34 => KirOp::ResultUnwrapErr(read_idx(reader)?),
        _ => return Err(KbcError::MalformedHeader("invalid opcode tag".into())),
    })
}

fn write_id_list(output: &mut Vec<u8>, values: &[KirValId]) {
    write_u32(output, values.len() as u32);
    for value in values {
        write_u32(output, value.raw_u32());
    }
}

fn write_node_id_list(output: &mut Vec<u8>, values: &[KirNodeId]) {
    write_u32(output, values.len() as u32);
    for value in values {
        write_u32(output, value.raw_u32());
    }
}

fn read_id_list(reader: &mut Reader<'_>) -> Result<Vec<KirValId>, KbcError> {
    let count = reader.u32()? as usize;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(read_idx(reader)?);
    }
    Ok(values)
}

fn read_node_id_list(reader: &mut Reader<'_>) -> Result<Vec<KirNodeId>, KbcError> {
    let count = reader.u32()? as usize;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(read_idx(reader)?);
    }
    Ok(values)
}

fn read_type_ids(reader: &mut Reader<'_>) -> Result<Vec<KirTypeId>, KbcError> {
    let count = reader.u32()? as usize;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(read_idx(reader)?);
    }
    Ok(values)
}

fn read_idx<T>(reader: &mut Reader<'_>) -> Result<Idx<T>, KbcError> {
    let raw = reader.u32()? as usize;
    Idx::from_usize(raw).ok_or_else(|| KbcError::MalformedHeader("invalid arena index".into()))
}

fn read_optional_idx<T>(reader: &mut Reader<'_>) -> Result<Option<Idx<T>>, KbcError> {
    let raw = reader.u32()?;
    if raw == u32::MAX {
        Ok(None)
    } else {
        Idx::from_usize(raw as usize)
            .map(Some)
            .ok_or_else(|| KbcError::MalformedHeader("invalid optional arena index".into()))
    }
}

fn write_string(output: &mut Vec<u8>, value: &str) {
    write_u32(output, value.len() as u32);
    output.extend_from_slice(value.as_bytes());
}

fn write_u8(output: &mut Vec<u8>, value: u8) {
    output.push(value);
}

fn write_optional_idx<T>(output: &mut Vec<u8>, value: Option<Idx<T>>) {
    write_u32(output, value.map_or(u32::MAX, |idx| idx.raw_u32()));
}

fn write_u16(output: &mut Vec<u8>, value: u16) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn write_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn write_u64(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn write_i128(output: &mut Vec<u8>, value: i128) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(bytes: &[u8], offset: usize) -> Result<u16, KbcError> {
    bytes
        .get(offset..offset + 2)
        .and_then(|slice| slice.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or_else(|| KbcError::MalformedHeader("truncated u16".into()))
}

fn get_u32(bytes: &[u8], offset: usize) -> Result<u32, KbcError> {
    bytes
        .get(offset..offset + 4)
        .and_then(|slice| slice.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| KbcError::MalformedHeader("truncated u32".into()))
}

fn get_u64(bytes: &[u8], offset: usize) -> Result<u64, KbcError> {
    bytes
        .get(offset..offset + 8)
        .and_then(|slice| slice.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or_else(|| KbcError::MalformedHeader("truncated u64".into()))
}

fn align8(value: u64) -> u64 {
    (value + 7) & !7
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.position)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], KbcError> {
        let end = self
            .position
            .checked_add(length)
            .ok_or_else(|| KbcError::MalformedHeader("read overflow".into()))?;
        let slice = self
            .bytes
            .get(self.position..end)
            .ok_or_else(|| KbcError::MalformedHeader("truncated payload".into()))?;
        self.position = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, KbcError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, KbcError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, KbcError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> Result<u64, KbcError> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn i128(&mut self) -> Result<i128, KbcError> {
        let bytes = self.take(16)?;
        let mut array = [0u8; 16];
        array.copy_from_slice(bytes);
        Ok(i128::from_le_bytes(array))
    }

    fn string(&mut self) -> Result<String, KbcError> {
        let length = self.u32()? as usize;
        let bytes = self.take(length)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| KbcError::MalformedHeader("invalid UTF-8 string".into()))
    }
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
        let region = builder.begin_region(vec![lhs, rhs]).unwrap();
        let sum = builder.emit_add_exact(i32_ty, lhs, rhs).unwrap();
        builder.finish_region(region, vec![sum]).unwrap();
        let sig = builder.ty_fn_sig(vec![i32_ty, i32_ty], vec![i32_ty]);
        let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
        builder.finish_lambda(lambda, region);
        builder.finish()
    }

    #[test]
    fn kbc_round_trips() {
        let omega = demo_omega();
        let bytes = emit_kbc(&omega, u64::MAX).unwrap();
        assert_eq!(&bytes[..4], b"KBC2");
        assert_eq!(get_u16(&bytes, 4).unwrap(), 2);
        assert_eq!(get_u16(&bytes, 6).unwrap(), 2026);
        let decoded = decode_kbc(&bytes).unwrap();
        assert_eq!(decoded.omega.name, omega.name);
        assert_eq!(decoded.omega.nodes.len(), omega.nodes.len());
        assert_eq!(decoded.allowed_cap_mask, u64::MAX);
        assert_eq!(decoded.proof.lambda_count, 1);
    }

    #[test]
    fn kbc_round_trips_result_operations() {
        let mut builder = KirBuilder::new("result");
        let i32_ty = builder.ty_i32();
        let u8_ty = builder.ty(KirType::U8);
        let bool_ty = builder.ty_bool();
        let result_ty = builder.ty(KirType::Result {
            ok: i32_ty,
            err: u8_ty,
        });
        let region = builder.begin_region(Vec::new()).unwrap();
        let payload = builder
            .emit_op(
                KirOp::ConstInt {
                    ty: i32_ty,
                    value: 7,
                },
                vec![i32_ty],
            )
            .unwrap()[0];
        let ok = builder
            .emit_op(
                KirOp::ResultOk {
                    ok_val: Some(payload),
                    result_ty,
                },
                vec![result_ty],
            )
            .unwrap()[0];
        let is_ok = builder
            .emit_op(KirOp::ResultIsOk(ok), vec![bool_ty])
            .unwrap()[0];
        let unwrapped = builder
            .emit_op(KirOp::ResultUnwrapOk(ok), vec![i32_ty])
            .unwrap()[0];
        let err_code = builder
            .emit_op(
                KirOp::ConstInt {
                    ty: u8_ty,
                    value: 1,
                },
                vec![u8_ty],
            )
            .unwrap()[0];
        let err = builder
            .emit_op(
                KirOp::ResultErr {
                    err_val: err_code,
                    result_ty,
                },
                vec![result_ty],
            )
            .unwrap()[0];
        let unwrapped_err = builder
            .emit_op(KirOp::ResultUnwrapErr(err), vec![u8_ty])
            .unwrap()[0];
        let quotient = builder
            .emit_op(KirOp::DivExact(payload, payload), vec![i32_ty])
            .unwrap()[0];
        let remainder = builder
            .emit_op(KirOp::RemExact(payload, payload), vec![i32_ty])
            .unwrap()[0];
        builder
            .finish_region(
                region,
                vec![is_ok, unwrapped, unwrapped_err, quotient, remainder],
            )
            .unwrap();
        let sig = builder.ty_fn_sig(Vec::new(), vec![bool_ty, i32_ty, u8_ty, i32_ty, i32_ty]);
        let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
        builder.finish_lambda(lambda, region);
        let omega = builder.finish();

        let bytes = emit_kbc(&omega, u64::MAX).unwrap();
        let decoded = decode_kbc(&bytes).unwrap();
        assert_eq!(decoded.omega, omega);
        assert!(crate::verify::verify_module(&decoded.omega, u64::MAX).is_ok());
        assert!(crate::text::emit_text(&decoded.omega).contains("result.unwrap_ok"));
    }

    #[test]
    fn kbc_rejects_checksum_corruption() {
        let mut bytes = emit_kbc(&demo_omega(), u64::MAX).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        assert_eq!(decode_kbc(&bytes), Err(KbcError::ChecksumMismatch));
    }

    #[test]
    fn kbc_rejects_bad_magic() {
        let mut bytes = emit_kbc(&demo_omega(), u64::MAX).unwrap();
        bytes[0] = b'X';
        assert!(matches!(
            decode_kbc(&bytes),
            Err(KbcError::MalformedHeader(_))
        ));
    }
}
