/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <AK/Vector.h>
#include <LibUnicode/IntlExports.h>

namespace Unicode {

inline Utf16View text_view(UnicodeIntlText text)
{
    if (text.latin1)
        return Utf16View::from_latin1({ text.latin1, text.length }, text.is_ascii);
    if (text.utf16)
        return Utf16View { reinterpret_cast<char16_t const*>(text.utf16), text.length };
    VERIFY(text.length == 0);
    return {};
}

inline void with_code_units(Utf16View text, auto&& callback)
{
    Vector<u16, 32> code_units;
    code_units.ensure_capacity(text.length_in_code_units());
    for (size_t i = 0; i < text.length_in_code_units(); ++i)
        code_units.unchecked_append(text.code_unit_at(i));
    callback(code_units.data(), code_units.size());
}

inline void write_utf16_to(UnicodeTextMappingOutput output, Utf16View text)
{
    auto* destination = output.allocate_text(output.context, text.length_in_code_units());
    for (size_t i = 0; i < text.length_in_code_units(); ++i)
        destination[i] = text.code_unit_at(i);
}

}
