//! Little-endian KBC2 byte codec primitives.

use kor_base::Idx;

use super::KbcError;

pub(super) struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    pub(super) const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    pub(super) fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.position)
    }

    pub(super) fn take(&mut self, length: usize) -> Result<&'a [u8], KbcError> {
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

    pub(super) fn u8(&mut self) -> Result<u8, KbcError> {
        Ok(self.take(1)?[0])
    }

    pub(super) fn u16(&mut self) -> Result<u16, KbcError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub(super) fn u32(&mut self) -> Result<u32, KbcError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(super) fn u64(&mut self) -> Result<u64, KbcError> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    pub(super) fn i128(&mut self) -> Result<i128, KbcError> {
        let bytes = self.take(16)?;
        let mut array = [0u8; 16];
        array.copy_from_slice(bytes);
        Ok(i128::from_le_bytes(array))
    }

    pub(super) fn string(&mut self) -> Result<String, KbcError> {
        let length = self.u32()? as usize;
        let bytes = self.take(length)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| KbcError::MalformedHeader("invalid UTF-8 string".into()))
    }
}

pub(super) fn read_idx<T>(reader: &mut Reader<'_>) -> Result<Idx<T>, KbcError> {
    let raw = reader.u32()? as usize;
    Idx::from_usize(raw).ok_or_else(|| KbcError::MalformedHeader("invalid arena index".into()))
}

pub(super) fn read_optional_idx<T>(reader: &mut Reader<'_>) -> Result<Option<Idx<T>>, KbcError> {
    let raw = reader.u32()?;
    if raw == u32::MAX {
        Ok(None)
    } else {
        Idx::from_usize(raw as usize)
            .map(Some)
            .ok_or_else(|| KbcError::MalformedHeader("invalid optional arena index".into()))
    }
}

pub(super) fn write_string(output: &mut Vec<u8>, value: &str) {
    write_u32(output, value.len() as u32);
    output.extend_from_slice(value.as_bytes());
}

pub(super) fn write_u8(output: &mut Vec<u8>, value: u8) {
    output.push(value);
}

pub(super) fn write_optional_idx<T>(output: &mut Vec<u8>, value: Option<Idx<T>>) {
    write_u32(output, value.map_or(u32::MAX, |idx| idx.raw_u32()));
}

pub(super) fn write_u16(output: &mut Vec<u8>, value: u16) {
    output.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn write_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn write_u64(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn write_i128(output: &mut Vec<u8>, value: i128) {
    output.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn write_id_list(output: &mut Vec<u8>, values: &[crate::ir::KirValId]) {
    write_u32(output, values.len() as u32);
    for value in values {
        write_u32(output, value.raw_u32());
    }
}

pub(super) fn write_node_id_list(output: &mut Vec<u8>, values: &[crate::ir::KirNodeId]) {
    write_u32(output, values.len() as u32);
    for value in values {
        write_u32(output, value.raw_u32());
    }
}

pub(super) fn read_id_list(reader: &mut Reader<'_>) -> Result<Vec<crate::ir::KirValId>, KbcError> {
    let count = reader.u32()? as usize;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(read_idx(reader)?);
    }
    Ok(values)
}

pub(super) fn read_node_id_list(
    reader: &mut Reader<'_>,
) -> Result<Vec<crate::ir::KirNodeId>, KbcError> {
    let count = reader.u32()? as usize;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(read_idx(reader)?);
    }
    Ok(values)
}

pub(super) fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn get_u16(bytes: &[u8], offset: usize) -> Result<u16, KbcError> {
    bytes
        .get(offset..offset + 2)
        .and_then(|slice| slice.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or_else(|| KbcError::MalformedHeader("truncated u16".into()))
}

pub(super) fn get_u32(bytes: &[u8], offset: usize) -> Result<u32, KbcError> {
    bytes
        .get(offset..offset + 4)
        .and_then(|slice| slice.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| KbcError::MalformedHeader("truncated u32".into()))
}

pub(super) fn get_u64(bytes: &[u8], offset: usize) -> Result<u64, KbcError> {
    bytes
        .get(offset..offset + 8)
        .and_then(|slice| slice.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or_else(|| KbcError::MalformedHeader("truncated u64".into()))
}

pub(super) fn align8(value: u64) -> u64 {
    (value + 7) & !7
}
