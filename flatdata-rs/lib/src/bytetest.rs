//! Shared test helpers for `flatdata_read_bytes!` and `flatdata_write_bytes!`.
//!
//! The tests compare the macros against a trivial bit-by-bit reference model,
//! for all combinations of:
//!
//! * bit offsets `0..24` (several byte offsets, and all bit offsets),
//! * field widths `1..=bits(T)`,
//! * buffer fills `0x00` / `0xFF` (to detect clobbered or leaked surrounding bits),
//! * value bit patterns, including patterns where every byte is different (to
//!   detect bytes which are not read/written, or read/written at the wrong place).

/// Size of the test buffer. Large enough so that even out-of-place accesses
/// stay in bounds and are reported as wrong results instead of UB.
pub(crate) const BUFFER_LEN: usize = 32;

/// A single test case.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Case {
    pub offset: usize,
    pub num_bits: usize,
    pub fill: u8,
    /// Bits of the value, already masked to `num_bits`.
    pub raw: u64,
}

impl Case {
    /// The value as stored in an integer of the tested type: zero-extended for
    /// unsigned types, sign-extended for signed types (as u64 bits, to be cast
    /// with `as T`).
    pub fn value_bits(&self, is_signed: bool) -> u64 {
        if is_signed {
            let shift = 64 - self.num_bits as u32;
            (((self.raw << shift) as i64) >> shift) as u64
        } else {
            self.raw
        }
    }

    /// Reference model: buffer filled with `fill`, and the `num_bits` lowest bits
    /// of `raw` stored bit by bit (little endian) starting at bit `offset`.
    pub fn expected_buffer(&self) -> Vec<u8> {
        let mut buffer = vec![self.fill; BUFFER_LEN];
        for i in 0..self.num_bits {
            let pos = self.offset + i;
            let mask = 1u8 << (pos % 8);
            if (self.raw >> i) & 1 == 1 {
                buffer[pos / 8] |= mask;
            } else {
                buffer[pos / 8] &= !mask;
            }
        }
        buffer
    }
}

/// Runs `check` for all test cases of a type with `type_bits` bits, and panics
/// with a summary of the failing cases.
pub(crate) fn check_all(type_bits: usize, check: impl Fn(Case) -> Result<(), String>) {
    let mut failures = Vec::new();
    let mut total = 0;
    for offset in 0..24 {
        for num_bits in 1..=type_bits {
            let mut raws = [
                0,
                1,
                1 << (num_bits - 1), // highest bit only (= sign bit for signed types)
                u64::MAX,
                0x0123_4567_89AB_CDEF, // every byte is different
                0xFEDC_BA98_7654_3210, // complement of the above
            ]
            .map(|pattern| pattern & (u64::MAX >> (64 - num_bits)));
            raws.sort_unstable();
            for fill in [0x00, 0xFF] {
                for (i, &raw) in raws.iter().enumerate() {
                    if i > 0 && raws[i - 1] == raw {
                        continue; // duplicate after masking
                    }
                    let case = Case {
                        offset,
                        num_bits,
                        fill,
                        raw,
                    };
                    total += 1;
                    if let Err(e) = check(case) {
                        failures.push(format!("  {:?}: {}", case, e));
                    }
                }
            }
        }
    }
    if !failures.is_empty() {
        let shown = failures.len().min(20);
        panic!(
            "{} of {} cases failed (showing first {}):\n{}",
            failures.len(),
            total,
            shown,
            failures[..shown].join("\n")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(offset: usize, num_bits: usize, raw: u64) -> Case {
        Case {
            offset,
            num_bits,
            fill: 0,
            raw,
        }
    }

    /// Sanity check of the reference model against hand-written vectors.
    #[test]
    fn reference_model() {
        assert_eq!(case(8, 8, 1).expected_buffer()[..3], [0, 1, 0]);
        assert_eq!(case(7, 1, 1).expected_buffer()[..2], [0x80, 0]);
        assert_eq!(
            case(7, 64, u64::MAX).expected_buffer()[..10],
            [0x80, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f, 0]
        );
        // -1 as i16 at bit offset 3
        assert_eq!(
            case(3, 16, 0xffff).expected_buffer()[..4],
            [0xf8, 0xff, 0x07, 0]
        );
        let mut c = case(3, 16, 0xc000); // -16384 as i16
        assert_eq!(c.expected_buffer()[..4], [0, 0, 0x06, 0]);
        c.fill = 0xff;
        assert_eq!(c.expected_buffer()[..4], [0x07, 0, 0xfe, 0xff]);
        assert_eq!(case(0, 4, 0b1000).value_bits(true) as i8, -8);
        assert_eq!(case(0, 4, 0b1000).value_bits(false) as u8, 8);
        assert_eq!(case(0, 64, u64::MAX).value_bits(true) as i64, -1);
    }
}
