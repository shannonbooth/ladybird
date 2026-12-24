/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::syntax::TypeName;

// https://webidl.spec.whatwg.org/#prod-integer
pub fn integer_token_value(literal: &str) -> Result<i128, String> {
    // 1. Let S be the sequence of scalar values matched by the integer token.
    let s = literal;
    // 2. Let sign be −1 if S begins with U+002D (-), and 1 otherwise.
    let (sign, digits) = match s.strip_prefix('-') {
        Some(digits) => (-1, digits),
        None => (1, s),
    };
    // 3. Let base be the base of the number based on the scalar values that follow the optional leading U+002D (-):
    let (base, digits) = if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        (16, hex)
    } else if digits.starts_with('0') {
        (8, digits)
    } else {
        (10, digits)
    };

    // NB: from_str_radix accepts an initial '+', which the IDL grammar excludes.
    if digits.starts_with('+') {
        return Err(format!("invalid IDL integer {literal:?}"));
    }
    // 4. Let number be the result of interpreting all remaining scalar values following the optional leading U+002D (-)
    //    character and any scalar values indicating the base as an integer specified in base base.
    let number = u64::from_str_radix(digits, base).map_err(|_| format!("invalid IDL integer {literal:?}"))?;
    // 5. Return sign × number.
    Ok(sign * i128::from(number))
}

pub fn integer_value(type_name: &TypeName, literal: &str) -> Result<i128, String> {
    let value = integer_token_value(literal)?;
    let fits = match type_name {
        TypeName::Byte => i8::try_from(value).is_ok(),
        TypeName::Octet => u8::try_from(value).is_ok(),
        TypeName::Short => i16::try_from(value).is_ok(),
        TypeName::UnsignedShort => u16::try_from(value).is_ok(),
        TypeName::Long => i32::try_from(value).is_ok(),
        TypeName::UnsignedLong => u32::try_from(value).is_ok(),
        TypeName::LongLong => i64::try_from(value).is_ok(),
        TypeName::UnsignedLongLong => u64::try_from(value).is_ok(),
        _ => return Err(format!("{type_name} is not an IDL integer type")),
    };
    if !fits {
        return Err(format!("{literal} is outside the range of {type_name}"));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_integer_tokens_in_each_base() {
        assert_eq!(integer_value(&TypeName::UnsignedLong, "0").unwrap(), 0);
        assert_eq!(integer_value(&TypeName::Octet, "-0").unwrap(), 0);
        assert_eq!(integer_value(&TypeName::Byte, "-0200").unwrap(), -128);
        assert_eq!(integer_value(&TypeName::UnsignedShort, "010").unwrap(), 8);
        assert_eq!(integer_value(&TypeName::Short, "-0XFF").unwrap(), -255);
        assert_eq!(
            integer_value(&TypeName::UnsignedLong, "0xffffffff").unwrap(),
            4_294_967_295
        );
        assert_eq!(
            integer_value(&TypeName::LongLong, "-9223372036854775808").unwrap(),
            i128::from(i64::MIN)
        );
        assert_eq!(
            integer_value(&TypeName::UnsignedLongLong, "18446744073709551615").unwrap(),
            i128::from(u64::MAX)
        );
    }

    #[test]
    fn rejects_invalid_and_out_of_range_integers() {
        for literal in ["", "+1", "--1", "08", "0X", "0x+1", "0xGG", "1.5", "1_000", "1e2"] {
            assert!(integer_value(&TypeName::Long, literal).is_err(), "{literal:?}");
        }
        for (integer_type, literal) in [
            (TypeName::Byte, "-129"),
            (TypeName::Octet, "256"),
            (TypeName::UnsignedShort, "-1"),
            (TypeName::Long, "0x80000000"),
            (TypeName::LongLong, "9223372036854775808"),
            (TypeName::UnsignedLongLong, "18446744073709551616"),
            (TypeName::Boolean, "1"),
        ] {
            assert!(
                integer_value(&integer_type, literal).is_err(),
                "{integer_type} {literal}"
            );
        }
    }
}
