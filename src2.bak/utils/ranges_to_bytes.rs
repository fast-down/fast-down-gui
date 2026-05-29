use bytes::{Buf, BufMut, Bytes};
use local_buf::LocalBuf;
use std::ops::Range;

#[must_use]
pub fn ranges_to_bytes_vec(ranges: &[Range<u64>]) -> Bytes {
    let mut buf = LocalBuf::with_capacity(ranges.len() * 16);
    for r in ranges {
        buf.put_u64_le(r.start);
        buf.put_u64_le(r.end);
    }
    buf.split().freeze()
}

#[must_use]
pub fn ranges_from_bytes(mut bytes: &[u8]) -> Vec<Range<u64>> {
    let mut ranges = Vec::new();
    while bytes.remaining() >= 16 {
        let start = bytes.get_u64_le();
        let end = bytes.get_u64_le();
        ranges.push(start..end);
    }
    ranges
}
