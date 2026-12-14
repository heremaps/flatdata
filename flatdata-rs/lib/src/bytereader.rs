/// Reads specified number of bits from data at specified offset in portable
/// way.
///
/// This macro is the counterpart of the macro [`write_bytes`]. It is used by
/// [`Archive`] to read data from storage, which was serialized by the
/// corresponding [`ArchiveBuilder`]. The latter uses [`write_bytes`] for
/// writing the data.
///
/// # Arguments
///
/// * `T` – type of the value of the read data,
/// * `data` – type convertible to `*const u8` address to read the data from,
/// * `offset` – offset in bits in `data`, where the value should be read,
/// * `num_bits` – number of bits to read.
///
/// [`write_bytes`]: macro.flatdata_write_bytes.html
/// [`Archive`]: trait.Archive.html
/// [`ArchiveBuilder`]: trait.ArchiveBuilder.html
#[doc(hidden)]
#[macro_export]
macro_rules! flatdata_read_bytes {
    // prelude of internal helpers (see https://danielkeep.github.io/tlborm/book/pat-internal-rules.html)

    // extend sign
    (@extend, $T:tt, $value:expr, $num_bits:expr) => {
        if <$T as $crate::helper::Int>::IS_SIGNED {
            let num_otherbits = (::std::mem::size_of::<$T>() * 8 - $num_bits) as u32;
            ($value as $T)
                .wrapping_shl(num_otherbits)
                .wrapping_shr(num_otherbits)
        } else {
            $value as $T
        }
    };

    // mask
    (@mask, $value:expr, $num_bits:expr) => {
        1u64.checked_shl($num_bits as u32)
            .map(|mask| $value & (mask - 1))
            .unwrap_or($value)
    };

    // main entry point
    (bool, $data:expr, $offset:expr, $num_bits:expr) => {{
        flatdata_read_bytes!(u8, $data, $offset, $num_bits) != 0
    }};
    ($T:tt, $data:expr, $offset:expr, $num_bits:expr) => {{
        let byte_offset: usize = $offset / 8;
        let bit_offset: usize = $offset % 8;

        let bytes: *const u8 = $data;
        debug_assert!(!bytes.is_null(), "Reading uninitialized structure");
        let data: *const u8 = unsafe { bytes.add(byte_offset) };

        if $num_bits == 1 {
            let result = (unsafe { *data } & (1 << bit_offset) != 0) as u8;
            flatdata_read_bytes!(@extend, $T, result, $num_bits)
        } else {
            let num_bytes: usize = std::cmp::min( 8, ($num_bits + bit_offset).div_ceil(8));
            let mut result: u64 = 0;
            unsafe { ::std::ptr::copy(data, &mut result as *mut u64 as *mut u8, num_bytes) };
            result = u64::from_le(result);
            result >>= bit_offset;

            let read_bits = num_bytes * 8 - bit_offset;
            if read_bits < $num_bits {
                let temp = u64::from(unsafe { *data.add(num_bytes) });
                result |= temp << read_bits % (num_bytes * 8);
            }
            result = flatdata_read_bytes!(@mask, result, $num_bits);
            flatdata_read_bytes!(@extend, $T, result, $num_bits)
        }
    }};
    ($T:tt, $data:expr, $offset:expr) => {
        flatdata_read_bytes!($T, $data, $offset, ::std::mem::size_of::<$T>() * 8)
    };
    ($T:tt, $data:expr) => {
        flatdata_read_bytes!($T, $data, 0, ::std::mem::size_of::<$T>() * 8)
    };
}

#[cfg(test)]
mod tests {
    use crate::bytetest::{check_all, Case};

    /// Reads each case with `flatdata_read_bytes!` from a buffer created by the
    /// reference model (prefilled with `case.fill`) and compares the result.
    macro_rules! define_read_test {
        ($test_name:ident, $T:tt) => {
            #[test]
            fn $test_name() {
                let is_signed = <$T as crate::helper::Int>::IS_SIGNED;
                let type_bits = ::std::mem::size_of::<$T>() * 8;
                check_all(type_bits, |case: Case| {
                    let expected = case.value_bits(is_signed) as $T;
                    let buffer = case.expected_buffer();
                    let data = buffer.as_ptr();
                    let (offset, num_bits) = (case.offset, case.num_bits);

                    let mut results = vec![("", flatdata_read_bytes!($T, data, offset, num_bits))];
                    // variants with implicit `num_bits` / `offset`
                    if num_bits == type_bits {
                        results.push((
                            " (implicit num_bits)",
                            flatdata_read_bytes!($T, data, offset),
                        ));
                        if offset == 0 {
                            results.push((" (implicit offset)", flatdata_read_bytes!($T, data)));
                        }
                    }
                    for (variant, result) in results {
                        if result != expected {
                            return Err(format!(
                                "got {:#x}, expected {:#x}{}",
                                result, expected, variant
                            ));
                        }
                    }
                    Ok(())
                });
            }
        };
    }

    define_read_test!(read_u8, u8);
    define_read_test!(read_u16, u16);
    define_read_test!(read_u32, u32);
    define_read_test!(read_u64, u64);
    define_read_test!(read_i8, i8);
    define_read_test!(read_i16, i16);
    define_read_test!(read_i32, i32);
    define_read_test!(read_i64, i64);

    #[test]
    fn read_bool() {
        check_all(1, |case: Case| {
            let expected = case.raw != 0;
            let data = case.expected_buffer();
            let result = flatdata_read_bytes!(bool, data.as_ptr(), case.offset, case.num_bits);
            if result != expected {
                return Err(format!("got {}, expected {}", result, expected));
            }
            Ok(())
        });
    }
}
