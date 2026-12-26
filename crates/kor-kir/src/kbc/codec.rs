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
        let byte = *self
            .bytes
            .get(self.position)
            .ok_or_else(|| KbcError::MalformedHeader("truncated payload".into()))?;
        self.position += 1;
        Ok(byte)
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

    pub(super) fn uleb32(&mut self) -> Result<u32, KbcError> {
        // Single-byte fast path (Sprint 32A): most ids/counts fit one byte.
        if let Some(&byte) = self.bytes.get(self.position)
            && byte & 0x80 == 0
        {
            self.position += 1;
            return Ok(u32::from(byte));
        }
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        loop {
            let byte = self.u8()?;
            if shift == 28 && byte > 0x0F {
                return Err(KbcError::MalformedHeader("uleb32 overflow".into()));
            }
            result |= u32::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift > 28 {
                return Err(KbcError::MalformedHeader("uleb32 overflow".into()));
            }
        }
    }

    pub(super) fn uleb64(&mut self) -> Result<u64, KbcError> {
        let mut result: u64 = 0;
        let mut shift: u32 = 0;
        loop {
            let byte = self.u8()?;
            if shift == 63 && byte > 1 {
                return Err(KbcError::MalformedHeader("uleb64 overflow".into()));
            }
            result |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift > 63 {
                return Err(KbcError::MalformedHeader("uleb64 overflow".into()));
            }
        }
    }

    pub(super) fn string_v3(&mut self) -> Result<String, KbcError> {
        let length = self.uleb32()? as usize;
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

const MAX_CONSECUTIVE_LIST_LEN: usize = 16 * 1024 * 1024;

pub(super) fn checked_cap(
    count: usize,
    min_elem_bytes: usize,
    remaining: usize,
    label: &str,
) -> Result<usize, KbcError> {
    let needed = count
        .checked_mul(min_elem_bytes)
        .ok_or_else(|| KbcError::MalformedHeader(format!("{label} count overflow")))?;
    if needed > remaining {
        return Err(KbcError::MalformedHeader(format!(
            "{label} count exceeds remaining payload"
        )));
    }
    Ok(count)
}

pub(super) fn read_id_list(reader: &mut Reader<'_>) -> Result<Vec<crate::ir::KirValId>, KbcError> {
    let count = checked_cap(reader.u32()? as usize, 4, reader.remaining(), "id list")?;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(read_idx(reader)?);
    }
    Ok(values)
}

pub(super) fn read_node_id_list(
    reader: &mut Reader<'_>,
) -> Result<Vec<crate::ir::KirNodeId>, KbcError> {
    let count = checked_cap(
        reader.u32()? as usize,
        4,
        reader.remaining(),
        "node id list",
    )?;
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
    let end = offset
        .checked_add(2)
        .ok_or_else(|| KbcError::MalformedHeader("u16 offset overflow".into()))?;
    bytes
        .get(offset..end)
        .and_then(|slice| slice.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or_else(|| KbcError::MalformedHeader("truncated u16".into()))
}

pub(super) fn get_u32(bytes: &[u8], offset: usize) -> Result<u32, KbcError> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| KbcError::MalformedHeader("u32 offset overflow".into()))?;
    bytes
        .get(offset..end)
        .and_then(|slice| slice.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| KbcError::MalformedHeader("truncated u32".into()))
}

pub(super) fn get_u64(bytes: &[u8], offset: usize) -> Result<u64, KbcError> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| KbcError::MalformedHeader("u64 offset overflow".into()))?;
    bytes
        .get(offset..end)
        .and_then(|slice| slice.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or_else(|| KbcError::MalformedHeader("truncated u64".into()))
}

pub(super) fn align8(value: u64) -> u64 {
    (value + 7) & !7
}

// ---- KBC3 varint primitives -------------------------------------------------

pub(super) fn write_uleb32(output: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        output.push(byte);
        if value == 0 {
            return;
        }
    }
}

pub(super) fn write_uleb64(output: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        output.push(byte);
        if value == 0 {
            return;
        }
    }
}

pub(super) fn write_string_v3(output: &mut Vec<u8>, value: &str) {
    write_uleb32(output, value.len() as u32);
    output.extend_from_slice(value.as_bytes());
}

pub(super) fn read_idx_v3<T>(reader: &mut Reader<'_>) -> Result<Idx<T>, KbcError> {
    let raw = reader.uleb32()? as usize;
    Idx::from_usize(raw).ok_or_else(|| KbcError::MalformedHeader("invalid arena index".into()))
}

pub(super) fn read_opt_id_v3<T>(reader: &mut Reader<'_>) -> Result<Option<Idx<T>>, KbcError> {
    let raw = reader.uleb32()?;
    if raw == 0 {
        Ok(None)
    } else {
        Idx::from_usize((raw - 1) as usize)
            .map(Some)
            .ok_or_else(|| KbcError::MalformedHeader("invalid optional arena index".into()))
    }
}

pub(super) fn write_opt_id_v3<T>(output: &mut Vec<u8>, value: Option<Idx<T>>) {
    write_uleb32(output, value.map_or(0, |idx| idx.raw_u32() + 1));
}

fn is_consecutive(values: &[u32]) -> bool {
    values
        .windows(2)
        .all(|pair| pair[0].checked_add(1) == Some(pair[1]))
}

pub(super) fn write_u32_list_v3(output: &mut Vec<u8>, values: &[u32]) {
    if !values.is_empty() && is_consecutive(values) {
        write_uleb32(output, ((values.len() as u32) << 1) | 1);
        write_uleb32(output, values[0]);
    } else {
        write_uleb32(output, (values.len() as u32) << 1);
        for value in values {
            write_uleb32(output, *value);
        }
    }
}

pub(super) fn write_id_list_v3(output: &mut Vec<u8>, values: &[crate::ir::KirValId]) {
    let raw: Vec<u32> = values.iter().map(|value| value.raw_u32()).collect();
    write_u32_list_v3(output, &raw);
}

pub(super) fn write_node_id_list_v3(output: &mut Vec<u8>, values: &[crate::ir::KirNodeId]) {
    let raw: Vec<u32> = values.iter().map(|value| value.raw_u32()).collect();
    write_u32_list_v3(output, &raw);
}

pub(super) fn read_u32_list_v3(reader: &mut Reader<'_>) -> Result<Vec<u32>, KbcError> {
    let header = reader.uleb32()?;
    let count = (header >> 1) as usize;
    if header & 1 == 1 {
        if count > MAX_CONSECUTIVE_LIST_LEN {
            return Err(KbcError::MalformedHeader(
                "consecutive id list exceeds maximum length".into(),
            ));
        }
        let base = reader.uleb32()?;
        let mut values = Vec::with_capacity(count);
        for offset in 0..count {
            values.push(
                base.checked_add(offset as u32)
                    .ok_or_else(|| KbcError::MalformedHeader("id list range overflow".into()))?,
            );
        }
        Ok(values)
    } else {
        let count = checked_cap(count, 1, reader.remaining(), "v3 u32 list")?;
        let mut values = Vec::with_capacity(count);
        for _ in 0..count {
            values.push(reader.uleb32()?);
        }
        Ok(values)
    }
}

pub(super) fn read_id_list_v3(
    reader: &mut Reader<'_>,
) -> Result<Vec<crate::ir::KirValId>, KbcError> {
    let raw_values = read_u32_list_v3(reader)?;
    let mut values = Vec::with_capacity(raw_values.len());
    for raw in raw_values {
        values.push(
            Idx::from_usize(raw as usize)
                .ok_or_else(|| KbcError::MalformedHeader("invalid arena index".into()))?,
        );
    }
    Ok(values)
}

pub(super) fn read_node_id_list_v3(
    reader: &mut Reader<'_>,
) -> Result<Vec<crate::ir::KirNodeId>, KbcError> {
    let raw_values = read_u32_list_v3(reader)?;
    let mut values = Vec::with_capacity(raw_values.len());
    for raw in raw_values {
        values.push(
            Idx::from_usize(raw as usize)
                .ok_or_else(|| KbcError::MalformedHeader("invalid arena index".into()))?,
        );
    }
    Ok(values)
}

pub(super) fn write_const_int_v3(output: &mut Vec<u8>, value: i128) {
    if value >= i128::from(i8::MIN) && value <= i128::from(i8::MAX) {
        write_u8(output, 0);
        output.push(value as i8 as u8);
    } else if value >= i128::from(i32::MIN) && value <= i128::from(i32::MAX) {
        write_u8(output, 1);
        output.extend_from_slice(&(value as i32).to_le_bytes());
    } else if value >= i128::from(i64::MIN) && value <= i128::from(i64::MAX) {
        write_u8(output, 2);
        output.extend_from_slice(&(value as i64).to_le_bytes());
    } else {
        write_u8(output, 3);
        output.extend_from_slice(&value.to_le_bytes());
    }
}

pub(super) fn read_const_int_v3(reader: &mut Reader<'_>) -> Result<i128, KbcError> {
    Ok(match reader.u8()? {
        0 => i128::from(reader.u8()? as i8),
        1 => {
            let bytes = reader.take(4)?;
            i128::from(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }
        2 => {
            let bytes = reader.take(8)?;
            i128::from(i64::from_le_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]))
        }
        3 => reader.i128()?,
        _ => return Err(KbcError::MalformedHeader("invalid const-int tag".into())),
    })
}
