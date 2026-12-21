//! The native-call ABI: a 24-byte header and fixed-capacity argument/result
//! slot buffers.
//!
//! Every value crosses the boundary as whole 8-byte slots, little-endian:
//!
//! | value                          | slots | layout                                  |
//! |--------------------------------|-------|-----------------------------------------|
//! | `i32`, `u32`, `f32`, `bool`, `u64` | 1  | one word; `bool` is `u32` `0`/`1`        |
//! | [`Vec3`] (`[f32; 4]`)           | 2     | x, y, z, then a zero pad lane             |
//! | [`EntityGuid128`] (`[u64; 2]`)  | 2     | first word, second word                  |
//!
//! The header is `#[repr(C)]`:
//!
//! ```text
//! offset 0  args_ptr   u64
//! offset 8  ret_ptr    u64
//! offset 16 arg_count  u32
//! offset 20 ret_count  u32
//! ```
//!
//! Buffers are capacity-checked on every write: a value that does not fit is
//! rejected whole, never partially written. `arg_count`/`ret_count` are
//! unsigned and capped at [`MAX_CALL_SLOTS`] when a header is built.

use core::mem::{offset_of, size_of};
use std::fmt;

/// Size of [`NativeCallHeader`] in bytes.
pub const HEADER_BYTES: usize = 24;
/// One ABI slot is one 8-byte word.
pub const SLOT_BYTES: usize = 8;
/// The largest `arg_count`/`ret_count` a header may carry (a `u8`'s range).
pub const MAX_CALL_SLOTS: u32 = 255;
/// Argument buffer capacity, in slots.
pub const ARG_CAPACITY_SLOTS: usize = 32;
/// Result buffer capacity, in slots.
pub const RET_CAPACITY_SLOTS: usize = 16;

/// A tightly packed 3D vector: x, y, z and a zero pad lane, 16 bytes.
pub type Vec3 = [f32; 4];

/// A 128-bit entity identity, marshalled as its two 64-bit words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EntityGuid128(pub [u64; 2]);

impl EntityGuid128 {
    /// `first` is word 0, `second` is word 1.
    pub const fn new(first: u64, second: u64) -> Self {
        Self([first, second])
    }

    /// The two words.
    pub const fn words(self) -> [u64; 2] {
        self.0
    }
}

/// A 3D vector with the pad lane set to zero.
pub const fn vec3(x: f32, y: f32, z: f32) -> Vec3 {
    [x, y, z, 0.0]
}

/// What can go wrong marshalling through the ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbiError {
    /// A write needed more slots than the buffer has left. Nothing was
    /// written.
    Overflow {
        requested_slots: usize,
        used_slots: usize,
        capacity_slots: usize,
    },
    /// A read named a slot past the written prefix.
    OutOfRange { slot: usize, written_slots: usize },
    /// A header count is above [`MAX_CALL_SLOTS`].
    CountTooLarge { count: u32, max: u32 },
    /// A `bool` slot held neither 0 nor 1.
    InvalidBool(u32),
    /// A raw byte slice was not a whole number of slots or was too long.
    BadBytes { len: usize, capacity_slots: usize },
}

impl fmt::Display for AbiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow {
                requested_slots,
                used_slots,
                capacity_slots,
            } => write!(
                f,
                "ABI buffer overflow: {requested_slots} slots requested, {used_slots} used of {capacity_slots}"
            ),
            Self::OutOfRange {
                slot,
                written_slots,
            } => write!(f, "ABI slot {slot} out of range ({written_slots} written)"),
            Self::CountTooLarge { count, max } => {
                write!(f, "ABI count {count} exceeds the maximum {max}")
            }
            Self::InvalidBool(word) => write!(f, "ABI bool slot is {word}, not 0 or 1"),
            Self::BadBytes {
                len,
                capacity_slots,
            } => write!(
                f,
                "ABI byte slice of {len} bytes is not a whole number of slots or exceeds {capacity_slots} slots"
            ),
        }
    }
}

impl std::error::Error for AbiError {}

/// The 24-byte native-call header.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct NativeCallHeader {
    /// Pointer to the packed argument slots.
    pub args_ptr: u64,
    /// Pointer to the result slots.
    pub ret_ptr: u64,
    /// Argument slot count.
    pub arg_count: u32,
    /// Result slot count.
    pub ret_count: u32,
}

const _: () = assert!(size_of::<NativeCallHeader>() == HEADER_BYTES);
const _: () = assert!(offset_of!(NativeCallHeader, args_ptr) == 0);
const _: () = assert!(offset_of!(NativeCallHeader, ret_ptr) == 8);
const _: () = assert!(offset_of!(NativeCallHeader, arg_count) == 16);
const _: () = assert!(offset_of!(NativeCallHeader, ret_count) == 20);

impl NativeCallHeader {
    /// A header, rejecting counts above [`MAX_CALL_SLOTS`].
    pub fn new(
        args_ptr: u64,
        ret_ptr: u64,
        arg_count: u32,
        ret_count: u32,
    ) -> Result<Self, AbiError> {
        if arg_count > MAX_CALL_SLOTS {
            return Err(AbiError::CountTooLarge {
                count: arg_count,
                max: MAX_CALL_SLOTS,
            });
        }
        if ret_count > MAX_CALL_SLOTS {
            return Err(AbiError::CountTooLarge {
                count: ret_count,
                max: MAX_CALL_SLOTS,
            });
        }
        Ok(Self {
            args_ptr,
            ret_ptr,
            arg_count,
            ret_count,
        })
    }

    /// The header's little-endian bytes, exactly as they go over the boundary.
    pub fn to_bytes(self) -> [u8; HEADER_BYTES] {
        let mut out = [0u8; HEADER_BYTES];
        out[0..8].copy_from_slice(&self.args_ptr.to_le_bytes());
        out[8..16].copy_from_slice(&self.ret_ptr.to_le_bytes());
        out[16..20].copy_from_slice(&self.arg_count.to_le_bytes());
        out[20..24].copy_from_slice(&self.ret_count.to_le_bytes());
        out
    }

    /// Read a header back, rejecting counts above [`MAX_CALL_SLOTS`].
    pub fn from_bytes(bytes: [u8; HEADER_BYTES]) -> Result<Self, AbiError> {
        let word = |at: usize| {
            let mut w = [0u8; 8];
            w.copy_from_slice(&bytes[at..at + 8]);
            u64::from_le_bytes(w)
        };
        let dword = |at: usize| {
            let mut w = [0u8; 4];
            w.copy_from_slice(&bytes[at..at + 4]);
            u32::from_le_bytes(w)
        };
        Self::new(word(0), word(8), dword(16), dword(20))
    }
}

/// A fixed-capacity run of ABI slots, backed by `BYTES` bytes.
///
/// [`ArgBuffer`] and [`RetBuffer`] are its two instantiations. A write is
/// all-or-nothing: if the value does not fit, the length is unchanged.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SlotBuffer<const BYTES: usize> {
    bytes: [u8; BYTES],
    slots: usize,
}

/// The argument buffer (32 slots).
pub type ArgBuffer = SlotBuffer<{ ARG_CAPACITY_SLOTS * SLOT_BYTES }>;
/// The result buffer (16 slots).
pub type RetBuffer = SlotBuffer<{ RET_CAPACITY_SLOTS * SLOT_BYTES }>;

impl<const BYTES: usize> Default for SlotBuffer<BYTES> {
    fn default() -> Self {
        Self {
            bytes: [0u8; BYTES],
            slots: 0,
        }
    }
}

impl<const BYTES: usize> fmt::Debug for SlotBuffer<BYTES> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlotBuffer")
            .field("slots", &self.slots)
            .field("bytes", &self.as_bytes())
            .finish()
    }
}

impl<const BYTES: usize> SlotBuffer<BYTES> {
    /// Capacity in whole slots.
    pub const CAPACITY_SLOTS: usize = BYTES / SLOT_BYTES;

    /// An empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop every written slot.
    pub fn clear(&mut self) {
        self.slots = 0;
    }

    /// Written slots.
    pub fn used_slots(&self) -> usize {
        self.slots
    }

    /// Slots still free.
    pub fn remaining_slots(&self) -> usize {
        Self::CAPACITY_SLOTS - self.slots
    }

    /// Capacity in slots.
    pub fn capacity_slots(&self) -> usize {
        Self::CAPACITY_SLOTS
    }

    /// No slots written.
    pub fn is_empty(&self) -> bool {
        self.slots == 0
    }

    /// The written slots as bytes (the prefix actually marshalled).
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.slots * SLOT_BYTES]
    }

    /// Replace the contents with the given whole slots. Rejects a length that
    /// is not a multiple of [`SLOT_BYTES`] or that exceeds the capacity.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AbiError> {
        let slots = bytes.len() / SLOT_BYTES;
        if !bytes.len().is_multiple_of(SLOT_BYTES) || slots > Self::CAPACITY_SLOTS {
            return Err(AbiError::BadBytes {
                len: bytes.len(),
                capacity_slots: Self::CAPACITY_SLOTS,
            });
        }
        let mut out = Self::default();
        out.bytes[..bytes.len()].copy_from_slice(bytes);
        out.slots = slots;
        Ok(out)
    }

    /// Fail unless `needed` more slots fit.
    fn reserve(&self, needed: usize) -> Result<usize, AbiError> {
        if self.remaining_slots() < needed {
            return Err(AbiError::Overflow {
                requested_slots: needed,
                used_slots: self.slots,
                capacity_slots: Self::CAPACITY_SLOTS,
            });
        }
        Ok(self.slots)
    }

    fn write_word(&mut self, word: u64) -> usize {
        let at = self.slots * SLOT_BYTES;
        self.bytes[at..at + SLOT_BYTES].copy_from_slice(&word.to_le_bytes());
        self.slots += 1;
        at / SLOT_BYTES
    }

    /// Read one written slot as a word.
    pub fn read_word(&self, slot: usize) -> Result<u64, AbiError> {
        if slot >= self.slots {
            return Err(AbiError::OutOfRange {
                slot,
                written_slots: self.slots,
            });
        }
        let at = slot * SLOT_BYTES;
        let mut w = [0u8; 8];
        w.copy_from_slice(&self.bytes[at..at + SLOT_BYTES]);
        Ok(u64::from_le_bytes(w))
    }

    /// Push a 64-bit word (1 slot).
    pub fn push_u64(&mut self, v: u64) -> Result<usize, AbiError> {
        self.reserve(1)?;
        Ok(self.write_word(v))
    }

    /// Push a 32-bit integer, zero-extended (1 slot).
    pub fn push_u32(&mut self, v: u32) -> Result<usize, AbiError> {
        self.push_u64(u64::from(v))
    }

    /// Push a signed 32-bit integer into the low half of its slot (1 slot).
    pub fn push_i32(&mut self, v: i32) -> Result<usize, AbiError> {
        self.push_u64(u64::from(v as u32))
    }

    /// Push a float's bit pattern (1 slot).
    pub fn push_f32(&mut self, v: f32) -> Result<usize, AbiError> {
        self.push_u64(u64::from(v.to_bits()))
    }

    /// Push a bool as `u32` `0`/`1` (1 slot).
    pub fn push_bool(&mut self, v: bool) -> Result<usize, AbiError> {
        self.push_u64(u64::from(v as u32))
    }

    /// Push a [`Vec3`]: x and y in the first slot, z and a forced zero pad
    /// lane in the second (2 slots).
    pub fn push_vec3(&mut self, v: Vec3) -> Result<usize, AbiError> {
        let slot = self.reserve(2)?;
        self.write_word(u64::from(v[0].to_bits()) | (u64::from(v[1].to_bits()) << 32));
        self.write_word(u64::from(v[2].to_bits()));
        Ok(slot)
    }

    /// Push an [`EntityGuid128`] as its two words (2 slots).
    pub fn push_guid(&mut self, guid: EntityGuid128) -> Result<usize, AbiError> {
        let slot = self.reserve(2)?;
        self.write_word(guid.0[0]);
        self.write_word(guid.0[1]);
        Ok(slot)
    }

    /// Read a `u64` (1 slot).
    pub fn read_u64(&self, slot: usize) -> Result<u64, AbiError> {
        self.read_word(slot)
    }

    /// Read a `u32` from a slot's low half.
    pub fn read_u32(&self, slot: usize) -> Result<u32, AbiError> {
        Ok(self.read_word(slot)? as u32)
    }

    /// Read an `i32` from a slot's low half.
    pub fn read_i32(&self, slot: usize) -> Result<i32, AbiError> {
        Ok(self.read_word(slot)? as u32 as i32)
    }

    /// Read an `f32` from a slot's low half.
    pub fn read_f32(&self, slot: usize) -> Result<f32, AbiError> {
        Ok(f32::from_bits(self.read_word(slot)? as u32))
    }

    /// Read a `bool`, rejecting anything but `0`/`1`.
    pub fn read_bool(&self, slot: usize) -> Result<bool, AbiError> {
        match self.read_word(slot)? as u32 {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(AbiError::InvalidBool(other)),
        }
    }

    /// Read a [`Vec3`] from two slots.
    pub fn read_vec3(&self, slot: usize) -> Result<Vec3, AbiError> {
        if slot.checked_add(2).is_none_or(|end| end > self.slots) {
            return Err(AbiError::OutOfRange {
                slot,
                written_slots: self.slots,
            });
        }
        let xy = self.read_word(slot)?;
        let z = self.read_word(slot + 1)?;
        Ok([
            f32::from_bits(xy as u32),
            f32::from_bits((xy >> 32) as u32),
            f32::from_bits(z as u32),
            0.0,
        ])
    }

    /// Read an [`EntityGuid128`] from two slots.
    pub fn read_guid(&self, slot: usize) -> Result<EntityGuid128, AbiError> {
        if slot.checked_add(2).is_none_or(|end| end > self.slots) {
            return Err(AbiError::OutOfRange {
                slot,
                written_slots: self.slots,
            });
        }
        Ok(EntityGuid128([
            self.read_word(slot)?,
            self.read_word(slot + 1)?,
        ]))
    }

    /// The slot count as a header count (`u32`).
    pub fn count(&self) -> u32 {
        self.slots as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_24_bytes_with_the_documented_offsets() {
        assert_eq!(size_of::<NativeCallHeader>(), 24);
        assert_eq!(size_of::<NativeCallHeader>(), HEADER_BYTES);
        assert_eq!(offset_of!(NativeCallHeader, args_ptr), 0);
        assert_eq!(offset_of!(NativeCallHeader, ret_ptr), 8);
        assert_eq!(offset_of!(NativeCallHeader, arg_count), 16);
        assert_eq!(offset_of!(NativeCallHeader, ret_count), 20);
    }

    #[test]
    fn header_bytes_are_little_endian_golden() {
        let h = NativeCallHeader {
            args_ptr: 0x1122_3344_5566_7788,
            ret_ptr: 0x99aa_bbcc_ddee_ff00,
            arg_count: 3,
            ret_count: 2,
        };
        let bytes = h.to_bytes();
        assert_eq!(
            bytes,
            [
                0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, // args_ptr
                0x00, 0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, // ret_ptr
                0x03, 0x00, 0x00, 0x00, // arg_count
                0x02, 0x00, 0x00, 0x00, // ret_count
            ]
        );
        assert_eq!(NativeCallHeader::from_bytes(bytes), Ok(h));
    }

    #[test]
    fn header_rejects_counts_above_255() {
        assert!(NativeCallHeader::new(0, 0, 255, 255).is_ok());
        assert_eq!(
            NativeCallHeader::new(0, 0, 256, 0),
            Err(AbiError::CountTooLarge {
                count: 256,
                max: 255
            })
        );
        let mut bytes = [0u8; HEADER_BYTES];
        bytes[16..20].copy_from_slice(&300u32.to_le_bytes());
        assert!(matches!(
            NativeCallHeader::from_bytes(bytes),
            Err(AbiError::CountTooLarge { count: 300, .. })
        ));
    }

    #[test]
    fn global_buffer_starts_empty() {
        let b = ArgBuffer::new();
        assert!(b.is_empty());
        assert_eq!(b.used_slots(), 0);
        assert_eq!(b.remaining_slots(), ARG_CAPACITY_SLOTS);
        assert_eq!(b.capacity_slots(), 32);
        assert_eq!(b.as_bytes(), &[]);
    }

    #[test]
    fn scalar_roundtrip_preserves_bits() {
        let mut b = ArgBuffer::new();
        assert_eq!(b.push_i32(-7), Ok(0));
        assert_eq!(b.push_u32(0xdead_beef), Ok(1));
        assert_eq!(b.push_f32(-1.5), Ok(2));
        assert_eq!(b.push_bool(true), Ok(3));
        assert_eq!(b.push_bool(false), Ok(4));
        assert_eq!(b.push_u64(0x0102_0304_0506_0708), Ok(5));

        assert_eq!(b.read_i32(0), Ok(-7));
        assert_eq!(b.read_u32(1), Ok(0xdead_beef));
        assert_eq!(b.read_f32(2).map(f32::to_bits), Ok((-1.5f32).to_bits()));
        assert_eq!(b.read_bool(3), Ok(true));
        assert_eq!(b.read_bool(4), Ok(false));
        assert_eq!(b.read_u64(5), Ok(0x0102_0304_0506_0708));
        assert_eq!(b.used_slots(), 6);
        assert_eq!(b.count(), 6);
    }

    #[test]
    fn bool_slot_rejects_values_other_than_0_or_1() {
        let mut b = ArgBuffer::new();
        b.push_u32(2).unwrap();
        assert_eq!(b.read_bool(0), Err(AbiError::InvalidBool(2)));
    }

    #[test]
    fn mixed_layout_is_byte_exact() {
        let mut b = ArgBuffer::new();
        b.push_u32(0x1122_3344).unwrap();
        b.push_f32(1.0).unwrap();
        b.push_vec3(vec3(1.0, 2.0, 3.0)).unwrap();
        b.push_guid(EntityGuid128::new(
            0x0102_0304_0506_0708,
            0x1112_1314_1516_1718,
        ))
        .unwrap();

        let mut expected = Vec::new();
        expected.extend_from_slice(&0x1122_3344u64.to_le_bytes());
        expected.extend_from_slice(&u64::from(1.0f32.to_bits()).to_le_bytes());
        // x and y share slot 2 (x low half, y high half); z is slot 3's low
        // half with a zero pad above it.
        expected.extend_from_slice(&1.0f32.to_le_bytes());
        expected.extend_from_slice(&2.0f32.to_le_bytes());
        expected.extend_from_slice(&3.0f32.to_le_bytes());
        expected.extend_from_slice(&0u32.to_le_bytes());
        expected.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        expected.extend_from_slice(&0x1112_1314_1516_1718u64.to_le_bytes());

        assert_eq!(b.as_bytes(), expected.as_slice());
        assert_eq!(b.used_slots(), 6);
    }

    #[test]
    fn vec3_roundtrip_and_pad_lane() {
        let mut b = ArgBuffer::new();
        b.push_vec3([4.0, 5.0, 6.0, 99.0]).unwrap();
        // The pad lane is forced to zero on the wire.
        assert_eq!(b.as_bytes().len(), 16);
        assert_eq!(b.read_vec3(0), Ok([4.0, 5.0, 6.0, 0.0]));
        assert_eq!(b.read_vec3(0).unwrap()[3].to_bits(), 0);
    }

    #[test]
    fn guid_roundtrip() {
        let g = EntityGuid128::new(u64::MAX, 0x8000_0000_0000_0001);
        let mut b = ArgBuffer::new();
        b.push_guid(g).unwrap();
        assert_eq!(b.read_guid(0), Ok(g));
        assert_eq!(b.read_u64(0), Ok(u64::MAX));
        assert_eq!(b.read_u64(1), Ok(0x8000_0000_0000_0001));
        assert_eq!(g.words(), [u64::MAX, 0x8000_0000_0000_0001]);
    }

    #[test]
    fn overflow_is_rejected_without_a_partial_write() {
        let mut b = RetBuffer::new();
        for i in 0..RET_CAPACITY_SLOTS {
            b.push_u64(i as u64).unwrap();
        }
        assert_eq!(b.remaining_slots(), 0);
        let before = b.used_slots();
        assert!(matches!(
            b.push_vec3(vec3(1.0, 2.0, 3.0)),
            Err(AbiError::Overflow {
                requested_slots: 2,
                used_slots: 16,
                capacity_slots: 16
            })
        ));
        assert_eq!(b.used_slots(), before, "a failed write must not move len");
        assert!(matches!(b.push_u64(1), Err(AbiError::Overflow { .. })));
    }

    #[test]
    fn vec3_at_the_last_slot_is_rejected_whole() {
        let mut b = RetBuffer::new();
        for i in 0..(RET_CAPACITY_SLOTS - 1) {
            b.push_u64(i as u64).unwrap();
        }
        // One slot left: a two-slot value does not fit.
        assert!(b.push_guid(EntityGuid128([1, 2])).is_err());
        assert_eq!(b.used_slots(), RET_CAPACITY_SLOTS - 1);
        // A one-slot value still fits.
        b.push_u64(9).unwrap();
        assert_eq!(b.used_slots(), RET_CAPACITY_SLOTS);
    }

    #[test]
    fn reads_past_the_written_prefix_are_rejected() {
        let mut b = ArgBuffer::new();
        b.push_u32(1).unwrap();
        assert_eq!(
            b.read_u64(1),
            Err(AbiError::OutOfRange {
                slot: 1,
                written_slots: 1
            })
        );
        assert_eq!(
            b.read_vec3(0),
            Err(AbiError::OutOfRange {
                slot: 0,
                written_slots: 1
            }),
            "a two-slot read needs two written slots"
        );
        assert_eq!(
            b.read_guid(0),
            Err(AbiError::OutOfRange {
                slot: 0,
                written_slots: 1
            })
        );
    }

    #[test]
    fn clear_resets_the_buffer() {
        let mut b = ArgBuffer::new();
        b.push_u64(1).unwrap();
        b.push_u64(2).unwrap();
        b.clear();
        assert!(b.is_empty());
        assert_eq!(b.as_bytes(), &[]);
        assert_eq!(b.push_u32(3), Ok(0));
    }

    #[test]
    fn raw_bytes_roundtrip_and_reject_bad_lengths() {
        let mut b = ArgBuffer::new();
        b.push_u64(0xaa).unwrap();
        b.push_u64(0xbb).unwrap();
        let raw = b.as_bytes().to_vec();
        assert_eq!(ArgBuffer::from_bytes(&raw), Ok(b));

        assert!(matches!(
            ArgBuffer::from_bytes(&[0u8; 7]),
            Err(AbiError::BadBytes { len: 7, .. })
        ));
        assert!(matches!(
            ArgBuffer::from_bytes(&[0u8; 33 * SLOT_BYTES]),
            Err(AbiError::BadBytes { .. })
        ));
    }

    #[test]
    fn arg_and_ret_buffers_have_distinct_capacities() {
        assert_eq!(ArgBuffer::new().capacity_slots(), 32);
        assert_eq!(RetBuffer::new().capacity_slots(), 16);
        assert_eq!(size_of::<ArgBuffer>(), 32 * SLOT_BYTES + size_of::<usize>());
    }
}
