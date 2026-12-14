/// Writes specified number of bits of a given value to a slice at a specified
/// offset in portable way.
///
/// This macro is used by [`ArchiveBuilder`] to serialize data to storage. It
/// ensures that the data is written in a portable way independent of the
/// platform and compiler. To read the data written by this macro, use
/// [`read_bytes`].
///
/// The maximum amount of bits which can be written is 64. If `$num_bits` is
/// not specified, [`std::mem::size_of::<T>`] is used.
///
/// # Arguments
///
/// * `T` – integer type of the value to write (signed or unsigned),
/// * `value` – value to write,
/// * `data` – slice for writing to,
/// * `offset` – offset in bits in the slice, where the value should be written,
/// * `num_bits` – how many bits of the value to write.
///
/// [`ArchiveBuilder`]: trait.ArchiveBuilder.html
/// [`read_bytes`]: macro.flatdata_read_bytes.html
/// [`std::mem::size_of::<T>`]: https://doc.rust-lang.org/std/mem/fn.size_of.html
#[doc(hidden)]
#[macro_export]
macro_rules! flatdata_write_bytes {
    ($T:tt; $value:expr, $data:expr, $offset:expr, $num_bits:expr) => {{
        debug_assert!($num_bits <= 64, "num_bits cannot be > 64");

        let destination = &mut $data[$offset / 8] as *mut u8;
        let bit_offset : usize = $offset % 8;

        let mut value_to_store = $value as u64;
        if <$T as $crate::helper::Int>::IS_SIGNED {
            value_to_store = flatdata_read_bytes!(@mask, value_to_store, $num_bits);
        }
        let mut value_mask = flatdata_read_bytes!(@mask, u64::MAX, $num_bits);
        let mut value: u64 = 0;

        // read previous data from destination to value
        let num_bytes = std::cmp::min( 8, ($num_bits + bit_offset).div_ceil(8));
        unsafe {
            ::std::ptr::copy(
                destination,
                &mut value as *mut u64 as *mut u8,
                num_bytes,
            )
        };
        value = u64::from_le(value);

        // remove previous value, but keep surrounding data
        value &= !(value_mask << bit_offset);
        // add new value, and keep surrounding data
        value |= value_to_store << bit_offset;

        // write back the new data
        value = u64::to_le(value);
        unsafe {
            ::std::ptr::copy(
                &value as *const u64 as *const u8,
                destination,
                num_bytes,
            )
        };

        // one byte might be missing
        let batched_bits_written = num_bytes * 8 - bit_offset;
        if batched_bits_written < $num_bits {
            let destination = unsafe{destination.add(num_bytes)};
            value_to_store >>= batched_bits_written % (num_bytes * 8);
            value_mask >>= batched_bits_written % (num_bytes * 8);
            unsafe {
                // remove previous value, but keep surrounding data
                let byte_value = *destination & !value_mask as u8;
                // add new value, and keep surrounding data
                *destination = byte_value | value_to_store as u8;
            }
        }
    }};
    ($T:tt; $value:expr, $data:expr, $offset:expr) => {
        flatdata_write_bytes!($T; $value, $data, $offset, ::std::mem::size_of::<$T>() * 8)
    };
    ($T:tt; $value:expr, $data:expr) => {
        flatdata_write_bytes!($T, $value, $data, 0, ::std::mem::size_of::<$T>() * 8)
    };
}

#[cfg(test)]
mod test {
    use crate::bytetest::{check_all, Case, BUFFER_LEN};

    /// Writes the value of each case with `flatdata_write_bytes!` into a buffer
    /// prefilled with `case.fill` and compares the buffer with the reference model.
    macro_rules! define_write_test {
        ($test_name:ident, $T:tt) => {
            #[test]
            fn $test_name() {
                let is_signed = <$T as crate::helper::Int>::IS_SIGNED;
                let type_bits = ::std::mem::size_of::<$T>() * 8;
                check_all(type_bits, |case: Case| {
                    let value = case.value_bits(is_signed) as $T;
                    let expected = case.expected_buffer();
                    let (offset, num_bits) = (case.offset, case.num_bits);

                    let mut buffer = vec![case.fill; BUFFER_LEN];
                    flatdata_write_bytes!($T; value, &mut buffer[..], offset, num_bits);
                    let mut results = vec![("", buffer)];
                    // variant with implicit `num_bits`
                    if num_bits == type_bits {
                        let mut buffer = vec![case.fill; BUFFER_LEN];
                        flatdata_write_bytes!($T; value, &mut buffer[..], offset);
                        results.push((" (implicit num_bits)", buffer));
                    }
                    for (variant, buffer) in results {
                        if buffer != expected {
                            return Err(format!(
                                "value {}{}: got {:02x?}, expected {:02x?}",
                                value, variant, buffer, expected
                            ));
                        }
                    }
                    Ok(())
                });
            }
        };
    }

    define_write_test!(write_u8, u8);
    define_write_test!(write_u16, u16);
    define_write_test!(write_u32, u32);
    define_write_test!(write_u64, u64);
    define_write_test!(write_i8, i8);
    define_write_test!(write_i16, i16);
    define_write_test!(write_i32, i32);
    define_write_test!(write_i64, i64);

    /// We want to test the following situation. Given a binary enum and a struct in flatdata
    /// which reserves only 2 bits for the enum
    ///
    /// ```
    /// enum Variant : $type {
    ///     X = 0,
    ///     Y = $val,
    /// }
    ///
    /// struct A {
    ///     e : Variant : 2;
    /// }
    /// ```
    ///
    /// we want to make sure that writing to e and reading it out always works. This is equivalent
    /// to the test below.
    /// ```
    macro_rules! define_enum_write_read_test {
        ($test_name:ident, $type:tt, $is_signed:expr, $val:expr) => {
            #[test]
            #[allow(dead_code)]
            fn $test_name() {
                #[repr($type)]
                pub enum E {
                    X = 0,
                    Y = $val,
                }

                let mut buffer = vec![0; std::mem::size_of::<$type>()];
                let value = E::Y;
                flatdata_write_bytes!($type; value, buffer, 0, 2);
                let raw_value = flatdata_read_bytes!($type, buffer.as_ptr(), 0, 2);
                let value = unsafe { std::mem::transmute::<$type, E>(raw_value) };
                match value {
                    E::X => panic!("unexpected value X"),
                    E::Y => (),
                }
            }
        };
    }

    define_enum_write_read_test!(test_enum_u8_1, u8, false, 1);
    define_enum_write_read_test!(test_enum_u8_2, u8, false, 2);
    define_enum_write_read_test!(test_enum_u16_1, u16, false, 1);
    define_enum_write_read_test!(test_enum_u16_2, u16, false, 2);
    define_enum_write_read_test!(test_enum_u32_1, u32, false, 1);
    define_enum_write_read_test!(test_enum_u32_2, u32, false, 2);
    define_enum_write_read_test!(test_enum_u64_1, u64, false, 1);
    define_enum_write_read_test!(test_enum_u64_2, u64, false, 2);
    // Note: For older compilers, there a regression bug for binary enums with underlying
    // type i8: https://github.com/rust-lang/rust/issues/51582
    define_enum_write_read_test!(test_enum_i8_1, i8, true, 1);
    define_enum_write_read_test!(test_enum_i8_2, i8, true, -1);
    define_enum_write_read_test!(test_enum_i16_1, i16, true, 1);
    define_enum_write_read_test!(test_enum_i16_2, i16, true, -1);
    define_enum_write_read_test!(test_enum_i32_1, i32, true, 1);
    define_enum_write_read_test!(test_enum_i32_2, i32, true, -1);
    define_enum_write_read_test!(test_enum_i64_1, i64, true, 1);
    define_enum_write_read_test!(test_enum_i64_2, i64, true, -1);
}
