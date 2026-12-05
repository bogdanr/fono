// SPDX-License-Identifier: GPL-3.0-only
//! A minimal protobuf wire reader and writer.
//!
//! Google Cast frames one small message type and the ESPHome native API a
//! few dozen flat ones. Both are simple enough to encode field by field, so
//! this stands in for a protobuf library and its generated code.
//!
//! Only what those protocols use is here: varint, length-delimited and
//! 32-bit fields. Groups are rejected.

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtoError {
    #[error("protobuf message ends in the middle of a field")]
    Truncated,
    #[error("protobuf varint is longer than 10 bytes")]
    VarintTooLong,
    #[error("unsupported protobuf wire type {0}")]
    WireType(u8),
}

/// Builds one message by appending fields.
#[derive(Debug, Default, Clone)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a varint field (`int32`, `uint32`, `uint64`, `bool`, enum).
    pub fn varint(&mut self, field: u32, value: u64) -> &mut Self {
        put_varint(&mut self.buf, u64::from(field) << 3);
        put_varint(&mut self.buf, value);
        self
    }

    /// Append a `bool` field. `false` is the default and is left out.
    pub fn bool(&mut self, field: u32, value: bool) -> &mut Self {
        if value {
            self.varint(field, 1);
        }
        self
    }

    /// Append a `bytes` field, or an embedded message already encoded.
    pub fn bytes(&mut self, field: u32, value: &[u8]) -> &mut Self {
        put_varint(&mut self.buf, u64::from(field) << 3 | 2);
        put_varint(&mut self.buf, value.len() as u64);
        self.buf.extend_from_slice(value);
        self
    }

    /// Append a `string` field.
    pub fn string(&mut self, field: u32, value: &str) -> &mut Self {
        self.bytes(field, value.as_bytes())
    }

    /// Append a `fixed32` or `float` field from its raw bits.
    pub fn fixed32(&mut self, field: u32, bits: u32) -> &mut Self {
        put_varint(&mut self.buf, u64::from(field) << 3 | 5);
        self.buf.extend_from_slice(&bits.to_le_bytes());
        self
    }

    #[must_use]
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

/// Append `value` as a base-128 varint.
pub fn put_varint(buf: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        buf.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    buf.push(value as u8);
}

/// Read one varint from the front of `buf`. Returns the value and how many
/// bytes it took.
pub fn get_varint(buf: &[u8]) -> Result<(u64, usize), ProtoError> {
    let mut value = 0u64;
    for (i, byte) in buf.iter().enumerate() {
        if i == 10 {
            return Err(ProtoError::VarintTooLong);
        }
        value |= u64::from(byte & 0x7f) << (7 * i as u32).min(63);
        if byte & 0x80 == 0 {
            return Ok((value, i + 1));
        }
    }
    Err(ProtoError::Truncated)
}

/// The value of one decoded field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value<'a> {
    Varint(u64),
    Fixed64(u64),
    Bytes(&'a [u8]),
    Fixed32(u32),
}

impl<'a> Value<'a> {
    /// The field as text, when it is length-delimited valid UTF-8.
    #[must_use]
    pub fn as_str(self) -> Option<&'a str> {
        match self {
            Self::Bytes(b) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    /// The field as an integer, when it is a varint or fixed-width number.
    #[must_use]
    pub fn as_u64(self) -> Option<u64> {
        match self {
            Self::Varint(v) | Self::Fixed64(v) => Some(v),
            Self::Fixed32(v) => Some(u64::from(v)),
            Self::Bytes(_) => None,
        }
    }
}

/// Iterates the fields of one message as `(field number, value)`.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    #[must_use]
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtoError> {
        if self.buf.len() < n {
            return Err(ProtoError::Truncated);
        }
        let (head, tail) = self.buf.split_at(n);
        self.buf = tail;
        Ok(head)
    }

    fn varint(&mut self) -> Result<u64, ProtoError> {
        let (value, used) = get_varint(self.buf)?;
        self.buf = &self.buf[used..];
        Ok(value)
    }
}

impl<'a> Iterator for Reader<'a> {
    type Item = Result<(u32, Value<'a>), ProtoError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.buf.is_empty() {
            return None;
        }
        let mut field = || -> Result<(u32, Value<'a>), ProtoError> {
            let key = self.varint()?;
            let number = (key >> 3) as u32;
            let value = match (key & 7) as u8 {
                0 => Value::Varint(self.varint()?),
                1 => {
                    let b = self.take(8)?;
                    Value::Fixed64(u64::from_le_bytes(b.try_into().expect("8 bytes")))
                }
                2 => {
                    let len = self.varint()?;
                    Value::Bytes(self.take(usize::try_from(len).unwrap_or(usize::MAX))?)
                }
                5 => {
                    let b = self.take(4)?;
                    Value::Fixed32(u32::from_le_bytes(b.try_into().expect("4 bytes")))
                }
                other => return Err(ProtoError::WireType(other)),
            };
            Ok((number, value))
        };
        let item = field();
        if item.is_err() {
            // Stop after the first error: the rest cannot be parsed reliably.
            self.buf = &[];
        }
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_round_trip() {
        for v in [0u64, 1, 127, 128, 300, 16_383, 16_384, u64::from(u32::MAX), u64::MAX] {
            let mut buf = Vec::new();
            put_varint(&mut buf, v);
            assert_eq!(get_varint(&buf), Ok((v, buf.len())), "value {v}");
        }
    }

    #[test]
    fn known_encoding_matches_the_protobuf_spec() {
        // The spec's own example: field 1 = 150 encodes as 08 96 01.
        let mut w = Writer::new();
        w.varint(1, 150);
        assert_eq!(w.finish(), [0x08, 0x96, 0x01]);
        // And field 2 = "testing" as 12 07 74 65 73 74 69 6e 67.
        let mut w = Writer::new();
        w.string(2, "testing");
        assert_eq!(w.finish(), [0x12, 0x07, 0x74, 0x65, 0x73, 0x74, 0x69, 0x6e, 0x67]);
    }

    #[test]
    fn fields_round_trip() {
        let mut w = Writer::new();
        w.varint(1, 7).string(2, "hé").bool(3, true).bool(4, false).fixed32(5, 1.5f32.to_bits());
        let buf = w.finish();
        let fields: Vec<_> = Reader::new(&buf).collect::<Result<_, _>>().unwrap();
        assert_eq!(
            fields,
            vec![
                (1, Value::Varint(7)),
                (2, Value::Bytes("hé".as_bytes())),
                (3, Value::Varint(1)),
                (5, Value::Fixed32(1.5f32.to_bits())),
            ]
        );
        assert_eq!(fields[1].1.as_str(), Some("hé"));
        assert_eq!(fields[0].1.as_u64(), Some(7));
    }

    #[test]
    fn truncated_and_unsupported_input_is_an_error() {
        // Length says 5 bytes, only 1 follows.
        let items: Vec<_> = Reader::new(&[0x12, 0x05, 0x41]).collect();
        assert_eq!(items, vec![Err(ProtoError::Truncated)]);
        // Wire type 3 (start group).
        let items: Vec<_> = Reader::new(&[0x0b]).collect();
        assert_eq!(items, vec![Err(ProtoError::WireType(3))]);
        // A varint that never ends.
        assert_eq!(get_varint(&[0xff; 11]), Err(ProtoError::VarintTooLong));
    }
}
