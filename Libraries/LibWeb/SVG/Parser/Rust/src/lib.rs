/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod attribute_parser;
pub mod marker;
mod parser;
mod path_data;
pub mod path_parser;

pub use path_data::PathInstruction;
pub use path_parser::*;
