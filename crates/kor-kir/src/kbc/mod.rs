//! KBC2 container encoding and decoding.
//!
//! [`codec`] holds the byte primitives, [`types`] and [`ops`] hold the
//! deterministic type/opcode tags, and this module owns the container layout.

mod codec;
mod ops;
mod types;

#[cfg(test)]
mod tests;

use kor_base::{Arena, ContentHash};
use kor_diag::DiagCode;

use crate::ir::{
    CallingConv, KirDelta, KirExternFunc, KirLambda, KirNode, KirNodeId, KirOp, KirRegion,
    KirValue, Omega,
};
use crate::text::emit_text;
use crate::types::KirType;
use crate::verify::{KirVerifyError, ProofCertSummary, verify_module};

use codec::{
    Reader, align8, checked_cap, get_u16, get_u32, get_u64, put_u16, put_u32, put_u64,
    read_id_list, read_id_list_v3, read_idx, read_idx_v3, read_node_id_list, read_node_id_list_v3,
    read_optional_idx, write_id_list, write_id_list_v3, write_node_id_list, write_node_id_list_v3,
    write_string, write_string_v3, write_u8, write_u16, write_u32, write_u64, write_uleb32,
    write_uleb64,
};
use ops::{read_op, read_op_v3, write_op, write_op_v3};
use types::{read_type, read_type_v3, write_type, write_type_v3};

/// Sprint 39 CGU cache: canonical KBC3 encoding of one type,
/// for content-addressed object-cache keys. Wire format unchanged.
pub fn encode_type_v3_bytes(ty: &crate::types::KirType) -> Vec<u8> {
    let mut out = Vec::new();
    write_type_v3(&mut out, ty);
    out
}

/// Sprint 39 CGU cache: canonical KBC3 encoding of one op.
pub fn encode_op_v3_bytes(op: &crate::ir::KirOp) -> Vec<u8> {
    let mut out = Vec::new();
    write_op_v3(&mut out, op);
    out
}

pub const KBC_MAGIC: &[u8; 4] = b"KBC2";
pub const KBC_ABI_VERSION: u16 = 2;
pub const KBC3_MAGIC: &[u8; 4] = b"KBC3";
pub const KBC3_ABI_VERSION: u16 = 3;
pub const KBC_EDITION: u16 = 2026;
pub const SECTION_CAP_MANIFEST: u32 = 0x01;
pub const SECTION_RVSDG_CODE_BODY: u32 = 0x04;
pub const SECTION_PROOF_CERTS: u32 = 0x07;
pub const SECTION_RODATA_AND_VTABLES: u32 = 0x08;
/// Optional per-delta extension records (align + function relocations).
/// Absent in gen-26 containers; the legacy 0x08 section is unchanged.
pub const SECTION_RODATA_EXTENSIONS: u32 = 0x09;
/// Writable static-storage delta indices (added after gen88; absent in
/// older containers, where every delta is read-only rodata).
pub const SECTION_WRITABLE_DELTAS: u32 = 0x0A;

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

/// One RODATA delta extension (section 0x09): patches the delta at `index`
/// with an alignment and function-address relocations. Absent from
/// generation-26 containers, so decoding stays backward compatible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeltaExtension {
    pub index: u32,
    pub align: u32,
    pub relocs: Vec<(u32, crate::ir::KirLambdaId)>,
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

    let mut sections = vec![
        (SECTION_CAP_MANIFEST, cap_payload),
        (SECTION_RVSDG_CODE_BODY, encode_omega(omega)),
        (SECTION_PROOF_CERTS, proof_payload),
    ];
    if !omega.deltas.is_empty() {
        sections.push((SECTION_RODATA_AND_VTABLES, encode_deltas(omega)));
    }
    if omega
        .deltas
        .iter()
        .any(|(_, delta)| delta.align != 1 || !delta.relocs.is_empty())
    {
        sections.push((SECTION_RODATA_EXTENSIONS, encode_delta_extensions(omega)));
    }
    if let Some(writable) = encode_writable_deltas(omega) {
        sections.push((SECTION_WRITABLE_DELTAS, writable));
    }
    sections.sort_by_key(|(id, _)| *id);
    encode_container(
        omega,
        allowed_cap_mask,
        sections,
        *KBC_MAGIC,
        KBC_ABI_VERSION,
    )
}

pub fn emit_kbc3(omega: &Omega, allowed_cap_mask: u64) -> Result<Vec<u8>, KbcError> {
    let proof = verify_module(omega, allowed_cap_mask).map_err(KbcError::Verify)?;
    let mut cap_payload = Vec::new();
    write_u64(&mut cap_payload, allowed_cap_mask);

    let mut proof_payload = Vec::new();
    write_u32(&mut proof_payload, proof.lambda_count);
    write_u32(&mut proof_payload, proof.value_count);
    write_u32(&mut proof_payload, proof.node_count);
    write_u32(&mut proof_payload, proof.region_count);
    write_u64(&mut proof_payload, proof.cap_mask);

    let mut sections = vec![
        (SECTION_CAP_MANIFEST, cap_payload),
        (SECTION_RVSDG_CODE_BODY, encode_omega_v3(omega)),
        (SECTION_PROOF_CERTS, proof_payload),
    ];
    if !omega.deltas.is_empty() {
        sections.push((SECTION_RODATA_AND_VTABLES, encode_deltas_v3(omega)));
    }
    if omega
        .deltas
        .iter()
        .any(|(_, delta)| delta.align != 1 || !delta.relocs.is_empty())
    {
        sections.push((SECTION_RODATA_EXTENSIONS, encode_delta_extensions_v3(omega)));
    }
    if let Some(writable) = encode_writable_deltas_v3(omega) {
        sections.push((SECTION_WRITABLE_DELTAS, writable));
    }
    sections.sort_by_key(|(id, _)| *id);
    encode_container(
        omega,
        allowed_cap_mask,
        sections,
        *KBC3_MAGIC,
        KBC3_ABI_VERSION,
    )
}

fn encode_container(
    omega: &Omega,
    _allowed_cap_mask: u64,
    sections: Vec<(u32, Vec<u8>)>,
    magic: [u8; 4],
    abi_version: u16,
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
        .map_err(|_| KbcError::MalformedHeader("KBC size overflow".into()))?;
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
        magic,
        abi_version,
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
        .any(|pair| pair[0].2.checked_add(pair[0].3).is_none_or(|end| end > pair[1].2))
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
    let mut deltas = None;
    let mut delta_patches: Vec<DeltaExtension> = Vec::new();
    let mut writable_deltas: Vec<u32> = Vec::new();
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
                omega = Some(if header.abi_version == KBC3_ABI_VERSION {
                    decode_omega_v3(payload)?
                } else {
                    decode_omega(payload)?
                });
            }
            SECTION_RODATA_AND_VTABLES => {
                deltas = Some(if header.abi_version == KBC3_ABI_VERSION {
                    decode_deltas_v3(payload)?
                } else {
                    decode_deltas(payload)?
                });
            }
            SECTION_RODATA_EXTENSIONS => {
                delta_patches = if header.abi_version == KBC3_ABI_VERSION {
                    decode_delta_extensions_v3(payload)?
                } else {
                    decode_delta_extensions(payload)?
                };
            }
            SECTION_WRITABLE_DELTAS => {
                writable_deltas = if header.abi_version == KBC3_ABI_VERSION {
                    decode_writable_deltas_v3(payload)?
                } else {
                    decode_writable_deltas(payload)?
                };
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

    let mut omega =
        omega.ok_or_else(|| KbcError::MalformedHeader("missing RVSDG_CODE_BODY".into()))?;
    if let Some(deltas) = deltas {
        omega.deltas = deltas;
    }
    for index in writable_deltas {
        let Some(delta_idx) = kor_base::Idx::from_usize(index as usize) else {
            return Err(KbcError::MalformedHeader(
                "writable delta index out of range".into(),
            ));
        };
        let Some(check) = omega.deltas.get(delta_idx) else {
            return Err(KbcError::MalformedHeader(
                "writable delta index out of range".into(),
            ));
        };
        let _ = check;
        omega.deltas[delta_idx].writable = true;
    }
    for DeltaExtension {
        index,
        align,
        relocs,
    } in delta_patches
    {
        if index as usize >= omega.deltas.len() {
            return Err(KbcError::MalformedHeader(
                "delta extension index out of range".into(),
            ));
        }
        let Some(delta_idx) = kor_base::Idx::from_usize(index as usize) else {
            return Err(KbcError::MalformedHeader(
                "delta extension index out of range".into(),
            ));
        };
        let delta_len = omega.deltas[delta_idx].bytes.len();
        for (offset, lambda) in &relocs {
            if (*offset as usize) > delta_len {
                return Err(KbcError::MalformedHeader(
                    "delta relocation offset out of range".into(),
                ));
            }
            if (lambda.raw_u32() as usize) >= omega.lambdas.len() {
                return Err(KbcError::MalformedHeader(
                    "delta relocation target lambda out of range".into(),
                ));
            }
        }
        omega.deltas[delta_idx].align = align.max(1);
        omega.deltas[delta_idx].relocs = relocs;
    }
    validate_omega_refs(&omega)?;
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
        return Err(KbcError::MalformedHeader("KBC header is truncated".into()));
    }
    let magic: [u8; 4] = [bytes[0], bytes[1], bytes[2], bytes[3]];
    let expected_abi = match &magic {
        m if m == KBC_MAGIC => KBC_ABI_VERSION,
        m if m == KBC3_MAGIC => KBC3_ABI_VERSION,
        _ => return Err(KbcError::MalformedHeader("invalid KBC magic".into())),
    };
    let abi_version = get_u16(bytes, 4)?;
    if abi_version != expected_abi {
        return Err(KbcError::MalformedHeader(
            "unsupported KBC ABI version".into(),
        ));
    }
    let edition = get_u16(bytes, 6)?;
    if edition != KBC_EDITION {
        return Err(KbcError::MalformedHeader("unsupported KBC2 edition".into()));
    }
    let mut content_blake3 = [0u8; 32];
    content_blake3.copy_from_slice(&bytes[32..64]);
    Ok(KbcHeader {
        magic,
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

fn encode_deltas(omega: &Omega) -> Vec<u8> {
    let mut output = Vec::new();
    write_u32(&mut output, omega.deltas.len() as u32);
    for (_, delta) in omega.deltas.iter() {
        write_string(&mut output, &delta.name);
        write_u32(&mut output, delta.bytes.len() as u32);
        output.extend_from_slice(&delta.bytes);
    }
    output
}

fn decode_deltas(payload: &[u8]) -> Result<Arena<KirDelta>, KbcError> {
    let mut reader = Reader::new(payload);
    let count = reader.u32()? as usize;
    let mut deltas = Arena::new();
    for _ in 0..count {
        let name = reader.string()?;
        let length = reader.u32()? as usize;
        let bytes = reader.take(length)?.to_vec();
        deltas.alloc(KirDelta {
            name,
            bytes,
            align: 1,
            writable: false,
            relocs: Vec::new(),
        });
    }
    Ok(deltas)
}

fn encode_delta_extensions(omega: &Omega) -> Vec<u8> {
    let mut output = Vec::new();
    let mut entries: Vec<(u32, &KirDelta)> = omega
        .deltas
        .iter()
        .filter(|(_, delta)| delta.align != 1 || !delta.relocs.is_empty())
        .map(|(id, delta)| (id.raw_u32(), delta))
        .collect();
    entries.sort_by_key(|(id, _)| *id);
    write_u32(&mut output, entries.len() as u32);
    for (id, delta) in entries {
        write_u32(&mut output, id);
        write_u32(&mut output, delta.align);
        write_u32(&mut output, delta.relocs.len() as u32);
        for (offset, lambda) in &delta.relocs {
            write_u32(&mut output, *offset);
            write_u32(&mut output, lambda.raw_u32());
        }
    }
    output
}

fn decode_delta_extensions(payload: &[u8]) -> Result<Vec<DeltaExtension>, KbcError> {
    let mut reader = Reader::new(payload);
    let count = checked_cap(
        reader.u32()? as usize,
        12,
        reader.remaining(),
        "delta extensions",
    )?;
    let mut patches = Vec::with_capacity(count);
    for _ in 0..count {
        let index = reader.u32()?;
        let align = reader.u32()?;
        let reloc_count = checked_cap(
            reader.u32()? as usize,
            8,
            reader.remaining(),
            "delta relocations",
        )?;
        let mut relocs = Vec::with_capacity(reloc_count);
        for _ in 0..reloc_count {
            let offset = reader.u32()?;
            let lambda = read_idx(&mut reader)?;
            relocs.push((offset, lambda));
        }
        patches.push(DeltaExtension {
            index,
            align,
            relocs,
        });
    }
    Ok(patches)
}

fn encode_writable_deltas(omega: &Omega) -> Option<Vec<u8>> {
    let mut indices: Vec<u32> = omega
        .deltas
        .iter()
        .filter(|(_, delta)| delta.writable)
        .map(|(id, _)| id.raw_u32())
        .collect();
    if indices.is_empty() {
        return None;
    }
    indices.sort_unstable();
    let mut output = Vec::new();
    write_u32(&mut output, indices.len() as u32);
    for index in indices {
        write_u32(&mut output, index);
    }
    Some(output)
}

fn encode_writable_deltas_v3(omega: &Omega) -> Option<Vec<u8>> {
    let mut indices: Vec<u32> = omega
        .deltas
        .iter()
        .filter(|(_, delta)| delta.writable)
        .map(|(id, _)| id.raw_u32())
        .collect();
    if indices.is_empty() {
        return None;
    }
    indices.sort_unstable();
    let mut output = Vec::new();
    write_uleb32(&mut output, indices.len() as u32);
    for index in indices {
        write_uleb32(&mut output, index);
    }
    Some(output)
}

fn decode_writable_deltas(payload: &[u8]) -> Result<Vec<u32>, KbcError> {
    let mut reader = Reader::new(payload);
    let count = checked_cap(
        reader.u32()? as usize,
        4,
        reader.remaining(),
        "writable deltas",
    )?;
    let mut indices = Vec::with_capacity(count);
    for _ in 0..count {
        indices.push(reader.u32()?);
    }
    Ok(indices)
}

fn decode_writable_deltas_v3(payload: &[u8]) -> Result<Vec<u32>, KbcError> {
    let mut reader = Reader::new(payload);
    let count = checked_cap(
        reader.uleb32()? as usize,
        1,
        reader.remaining(),
        "v3 writable deltas",
    )?;
    let mut indices = Vec::with_capacity(count);
    for _ in 0..count {
        indices.push(reader.uleb32()?);
    }
    Ok(indices)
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
    write_u32(&mut output, omega.externs.len() as u32);
    for (_, extern_func) in omega.externs.iter() {
        write_string(&mut output, &extern_func.name);
        write_u32(&mut output, extern_func.sig.raw_u32());
        write_u8(
            &mut output,
            match extern_func.calling_conv {
                CallingConv::Kor => 0,
                CallingConv::C => 1,
            },
        );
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
    let mut externs = Arena::new();
    let extern_count = reader.u32()? as usize;
    for _ in 0..extern_count {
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
        externs.alloc(KirExternFunc {
            name,
            sig,
            calling_conv,
        });
    }
    let mut rec_groups = Vec::new();
    let group_count = reader.u32()? as usize;
    for _ in 0..group_count {
        let count = checked_cap(
            reader.u32()? as usize,
            4,
            reader.remaining(),
            "rec group",
        )?;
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
        externs,
        deltas: Arena::new(),
        rec_groups,
    };
    Ok(omega)
}

fn validate_omega_refs(omega: &Omega) -> Result<(), KbcError> {
    let type_len = omega.types.len();
    let value_len = omega.values.len();
    let node_len = omega.nodes.len();
    let region_len = omega.regions.len();
    let lambda_len = omega.lambdas.len();
    let extern_len = omega.externs.len();
    let delta_len = omega.deltas.len();
    for (_, extern_func) in omega.externs.iter() {
        if (extern_func.sig.raw_u32() as usize) >= type_len {
            return Err(KbcError::MalformedHeader(
                "extern signature reference is out of bounds".into(),
            ));
        }
    }
    for (_, ty) in omega.types.iter() {
        let in_bounds = |id: &crate::types::KirTypeId| (id.raw_u32() as usize) < type_len;
        let valid = match ty {
            KirType::Void
            | KirType::Bool
            | KirType::I8
            | KirType::I16
            | KirType::I32
            | KirType::I64
            | KirType::I128
            | KirType::U8
            | KirType::U16
            | KirType::U32
            | KirType::U64
            | KirType::U128
            | KirType::Isize
            | KirType::Usize
            | KirType::F32
            | KirType::F64
            | KirType::State(_) => true,
            KirType::Ptr { pointee, .. }
            | KirType::Linear(pointee)
            | KirType::Option(pointee)
            | KirType::Array { elem: pointee, .. }
            | KirType::Slice { elem: pointee, .. }
            | KirType::Simd { elem: pointee, .. }
            | KirType::InteriorMut(pointee) => in_bounds(pointee),
            KirType::Struct { fields, .. } => fields.iter().all(in_bounds),
            KirType::TaggedUnion {
                tag_ty, variants, ..
            } => {
                in_bounds(tag_ty)
                    && variants
                        .iter()
                        .all(|variant| variant.fields.iter().all(in_bounds))
            }
            KirType::Result { ok, err } => in_bounds(ok) && in_bounds(err),
            KirType::FnSig { params, results } => {
                params.iter().chain(results).all(in_bounds)
            }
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
            KirOp::ExternCall { callee, .. } if (callee.raw_u32() as usize) >= extern_len => {
                return Err(KbcError::MalformedHeader(
                    "ExternCall reference is out of bounds".into(),
                ));
            }
            KirOp::GlobalDataAddr { delta } if (delta.raw_u32() as usize) >= delta_len => {
                return Err(KbcError::MalformedHeader(
                    "GlobalDataAddr reference is out of bounds".into(),
                ));
            }
            KirOp::Theta { body, .. } => {
                if (body.raw_u32() as usize) >= region_len {
                    return Err(KbcError::MalformedHeader(
                        "Theta region reference is out of bounds".into(),
                    ));
                }
            }
            KirOp::Call { callee, .. }
            | KirOp::TailCall { callee, .. }
            | KirOp::FuncAddr { callee }
                if (callee.raw_u32() as usize) >= lambda_len =>
            {
                return Err(KbcError::MalformedHeader(
                    "call target is out of bounds".into(),
                ));
            }
            KirOp::CallIndirect { sig: ty, .. }
            | KirOp::ConstInt { ty, .. }
            | KirOp::ConstFloat { ty, .. }
            | KirOp::StackSlot { elem_ty: ty }
            | KirOp::PtrNull { ptr_ty: ty }
            | KirOp::PtrCast { dst_ptr_ty: ty, .. }
            | KirOp::IntCast { dst_ty: ty, .. }
            | KirOp::SimdSplat { simd_ty: ty, .. }
            | KirOp::SimdLoad { simd_ty: ty, .. }
            | KirOp::ResultOk { result_ty: ty, .. }
            | KirOp::ResultErr { result_ty: ty, .. }
            | KirOp::OptionSome { opt_ty: ty, .. }
            | KirOp::OptionNone { opt_ty: ty }
            | KirOp::SliceMake { slice_ty: ty, .. }
                if (ty.raw_u32() as usize) >= type_len =>
            {
                return Err(KbcError::MalformedHeader(
                    "op type reference is out of bounds".into(),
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

fn encode_deltas_v3(omega: &Omega) -> Vec<u8> {
    let mut output = Vec::new();
    write_uleb32(&mut output, omega.deltas.len() as u32);
    for (_, delta) in omega.deltas.iter() {
        write_string_v3(&mut output, &delta.name);
        write_uleb32(&mut output, delta.bytes.len() as u32);
        output.extend_from_slice(&delta.bytes);
    }
    output
}

fn decode_deltas_v3(payload: &[u8]) -> Result<Arena<KirDelta>, KbcError> {
    let mut reader = Reader::new(payload);
    let count = reader.uleb32()? as usize;
    let mut deltas = Arena::new();
    for _ in 0..count {
        let name = reader.string_v3()?;
        let length = reader.uleb32()? as usize;
        let bytes = reader.take(length)?.to_vec();
        deltas.alloc(KirDelta {
            name,
            bytes,
            align: 1,
            writable: false,
            relocs: Vec::new(),
        });
    }
    Ok(deltas)
}

fn encode_delta_extensions_v3(omega: &Omega) -> Vec<u8> {
    let mut output = Vec::new();
    let mut entries: Vec<(u32, &KirDelta)> = omega
        .deltas
        .iter()
        .filter(|(_, delta)| delta.align != 1 || !delta.relocs.is_empty())
        .map(|(id, delta)| (id.raw_u32(), delta))
        .collect();
    entries.sort_by_key(|(id, _)| *id);
    write_uleb32(&mut output, entries.len() as u32);
    for (id, delta) in entries {
        write_uleb32(&mut output, id);
        write_uleb32(&mut output, delta.align);
        write_uleb32(&mut output, delta.relocs.len() as u32);
        for (offset, lambda) in &delta.relocs {
            write_uleb32(&mut output, *offset);
            write_uleb32(&mut output, lambda.raw_u32());
        }
    }
    output
}

fn decode_delta_extensions_v3(payload: &[u8]) -> Result<Vec<DeltaExtension>, KbcError> {
    let mut reader = Reader::new(payload);
    let count = checked_cap(
        reader.uleb32()? as usize,
        3,
        reader.remaining(),
        "v3 delta extensions",
    )?;
    let mut patches = Vec::with_capacity(count);
    for _ in 0..count {
        let index = reader.uleb32()?;
        let align = reader.uleb32()?;
        let reloc_count = checked_cap(
            reader.uleb32()? as usize,
            2,
            reader.remaining(),
            "v3 delta relocations",
        )?;
        let mut relocs = Vec::with_capacity(reloc_count);
        for _ in 0..reloc_count {
            let offset = reader.uleb32()?;
            let lambda = read_idx_v3(&mut reader)?;
            relocs.push((offset, lambda));
        }
        patches.push(DeltaExtension {
            index,
            align,
            relocs,
        });
    }
    Ok(patches)
}

fn encode_omega_v3(omega: &Omega) -> Vec<u8> {
    let mut output = Vec::new();
    write_string_v3(&mut output, &omega.name);
    write_uleb32(&mut output, u32::from(KBC3_ABI_VERSION));
    write_uleb32(&mut output, u32::from(omega.edition));
    write_uleb32(&mut output, omega.profile_mask);
    write_uleb32(&mut output, omega.dialect_mask);
    write_uleb64(&mut output, omega.cap_mask);

    write_uleb32(&mut output, omega.types.len() as u32);
    for (_, ty) in omega.types.iter() {
        write_type_v3(&mut output, ty);
    }
    write_uleb32(&mut output, omega.values.len() as u32);
    for (_, value) in omega.values.iter() {
        write_uleb32(&mut output, value.ty.raw_u32());
    }
    write_uleb32(&mut output, omega.nodes.len() as u32);
    for (_, node) in omega.nodes.iter() {
        write_op_v3(&mut output, &node.op);
        write_id_list_v3(&mut output, &node.results);
    }
    write_uleb32(&mut output, omega.regions.len() as u32);
    for (_, region) in omega.regions.iter() {
        write_id_list_v3(&mut output, &region.params);
        write_node_id_list_v3(&mut output, &region.nodes);
        write_id_list_v3(&mut output, &region.results);
    }
    write_uleb32(&mut output, omega.lambdas.len() as u32);
    for (_, lambda) in omega.lambdas.iter() {
        write_string_v3(&mut output, &lambda.name);
        write_uleb32(&mut output, lambda.sig.raw_u32());
        write_u8(
            &mut output,
            match lambda.calling_conv {
                CallingConv::Kor => 0,
                CallingConv::C => 1,
            },
        );
        write_uleb32(&mut output, lambda.root_region.raw_u32());
    }
    write_uleb32(&mut output, omega.externs.len() as u32);
    for (_, extern_func) in omega.externs.iter() {
        write_string_v3(&mut output, &extern_func.name);
        write_uleb32(&mut output, extern_func.sig.raw_u32());
        write_u8(
            &mut output,
            match extern_func.calling_conv {
                CallingConv::Kor => 0,
                CallingConv::C => 1,
            },
        );
    }
    write_uleb32(&mut output, omega.rec_groups.len() as u32);
    for group in &omega.rec_groups {
        let raw: Vec<u32> = group.iter().map(|lambda| lambda.raw_u32()).collect();
        codec::write_u32_list_v3(&mut output, &raw);
    }
    output
}

fn decode_omega_v3(bytes: &[u8]) -> Result<Omega, KbcError> {
    let mut reader = Reader::new(bytes);
    let name = reader.string_v3()?;
    let abi_version = reader.uleb32()?;
    let edition = reader.uleb32()?;
    let profile_mask = reader.uleb32()?;
    let dialect_mask = reader.uleb32()?;
    let cap_mask = reader.uleb64()?;
    if abi_version != u32::from(KBC3_ABI_VERSION) || edition != u32::from(KBC_EDITION) {
        return Err(KbcError::MalformedHeader("Omega header mismatch".into()));
    }

    let type_count = checked_cap(
        reader.uleb32()? as usize,
        1,
        reader.remaining(),
        "v3 types",
    )?;
    let mut types = Arena::with_capacity(type_count);
    for _ in 0..type_count {
        types.alloc(read_type_v3(&mut reader)?);
    }
    let value_count = checked_cap(
        reader.uleb32()? as usize,
        1,
        reader.remaining(),
        "v3 values",
    )?;
    let mut values = Arena::with_capacity(value_count);
    for _ in 0..value_count {
        let ty = read_idx_v3(&mut reader)?;
        values.alloc(KirValue { ty, producer: None });
    }
    let node_count = checked_cap(
        reader.uleb32()? as usize,
        2,
        reader.remaining(),
        "v3 nodes",
    )?;
    let mut nodes = Arena::with_capacity(node_count);
    for node_index in 0..node_count {
        let op = read_op_v3(&mut reader)?;
        let results = read_id_list_v3(&mut reader)?;
        let node_id = kor_base::Idx::from_usize(node_index)
            .ok_or_else(|| KbcError::MalformedHeader("node index overflow".into()))?;
        for value in &results {
            if (value.raw_u32() as usize) >= value_count {
                return Err(KbcError::MalformedHeader(
                    "node result value out of bounds".into(),
                ));
            }
            if values[*value].producer.is_some() {
                return Err(KbcError::MalformedHeader(
                    "value producer assigned twice".into(),
                ));
            }
            values[*value].producer = Some(node_id);
        }
        nodes.alloc(KirNode { op, results });
    }
    let region_count = checked_cap(
        reader.uleb32()? as usize,
        3,
        reader.remaining(),
        "v3 regions",
    )?;
    let mut regions = Arena::with_capacity(region_count);
    for _ in 0..region_count {
        let params = read_id_list_v3(&mut reader)?;
        let region_nodes = read_node_id_list_v3(&mut reader)?;
        let results = read_id_list_v3(&mut reader)?;
        regions.alloc(KirRegion {
            params,
            nodes: region_nodes,
            results,
        });
    }
    let lambda_count = checked_cap(
        reader.uleb32()? as usize,
        4,
        reader.remaining(),
        "v3 lambdas",
    )?;
    let mut lambdas = Arena::with_capacity(lambda_count);
    for _ in 0..lambda_count {
        let name = reader.string_v3()?;
        let sig = read_idx_v3(&mut reader)?;
        let calling_conv = match reader.u8()? {
            0 => CallingConv::Kor,
            1 => CallingConv::C,
            _ => {
                return Err(KbcError::MalformedHeader(
                    "invalid calling convention".into(),
                ));
            }
        };
        let root_region = read_idx_v3(&mut reader)?;
        lambdas.alloc(KirLambda {
            name,
            sig,
            calling_conv,
            root_region,
        });
    }
    let extern_count = checked_cap(
        reader.uleb32()? as usize,
        3,
        reader.remaining(),
        "v3 externs",
    )?;
    let mut externs = Arena::with_capacity(extern_count);
    for _ in 0..extern_count {
        let name = reader.string_v3()?;
        let sig = read_idx_v3(&mut reader)?;
        let calling_conv = match reader.u8()? {
            0 => CallingConv::Kor,
            1 => CallingConv::C,
            _ => {
                return Err(KbcError::MalformedHeader(
                    "invalid calling convention".into(),
                ));
            }
        };
        externs.alloc(KirExternFunc {
            name,
            sig,
            calling_conv,
        });
    }
    let mut rec_groups = Vec::new();
    let group_count = reader.uleb32()? as usize;
    for _ in 0..group_count {
        let mut group = Vec::new();
        for raw in codec::read_u32_list_v3(&mut reader)? {
            group.push(
                kor_base::Idx::from_usize(raw as usize)
                    .ok_or_else(|| KbcError::MalformedHeader("invalid arena index".into()))?,
            );
        }
        rec_groups.push(group);
    }
    if reader.remaining() != 0 {
        return Err(KbcError::MalformedHeader("trailing Omega bytes".into()));
    }
    let omega = Omega {
        name,
        abi_version: KBC3_ABI_VERSION,
        edition: KBC_EDITION,
        profile_mask,
        dialect_mask,
        cap_mask,
        types,
        values,
        nodes,
        regions,
        lambdas,
        externs,
        deltas: Arena::new(),
        rec_groups,
    };
    Ok(omega)
}
