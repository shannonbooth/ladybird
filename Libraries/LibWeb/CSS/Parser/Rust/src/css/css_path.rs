/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::{Arc, OnceLock};

struct PathData {
    parsed: crate::svg::ParsedPath,
    // NB: Boxed rather than a Vec, as the serialization never grows, which keeps the shared allocation within 64 bytes.
    serialized: OnceLock<Box<[u16]>>,
}

/// Shared parsed path instructions, with serialization produced only when requested.
#[repr(C)]
pub struct CssPath {
    // One owned Arc<PathData>, or zero for non-path shapes.
    raw: usize,
}

impl CssPath {
    pub fn new(mut parsed: crate::svg::ParsedPath) -> Self {
        // NB: CSS paths previously passed through serialization before geometry consumed
        //     them. Preserve its finite-number clamping without serializing and reparsing.
        parsed.normalize_for_serialization();
        Self {
            raw: Arc::into_raw(Arc::new(PathData {
                parsed,
                serialized: OnceLock::new(),
            })) as usize,
        }
    }

    pub fn none() -> Self {
        Self { raw: 0 }
    }

    fn data(&self) -> &PathData {
        assert_ne!(self.raw, 0);
        unsafe { &*(self.raw as *const PathData) }
    }

    pub fn parsed(&self) -> Option<&crate::svg::ParsedPath> {
        (self.raw != 0).then(|| &self.data().parsed)
    }

    pub fn units(&self) -> &[u16] {
        if self.raw == 0 {
            return &[];
        }
        let data = self.data();
        data.serialized
            .get_or_init(|| data.parsed.serialize_utf16().into_boxed_slice())
    }

    /// Hash the path consistently with `PartialEq`, without serializing it.
    pub(crate) fn write_content_hash(&self, hasher: &mut impl std::hash::Hasher) {
        if self.raw == 0 {
            hasher.write_u8(0);
            return;
        }
        hasher.write_u8(1);
        self.data().parsed.write_content_hash(hasher);
    }

    /// https://drafts.csswg.org/css-shapes-1/#interpolating-shape
    /// The commands and points of the shape() equivalent to this path, for interpolating it with a shape(). The first
    /// command of the path becomes the initial <coordinate-pair> of the shape().
    /// NB: Commands retain their absolute/relative interpretation, while all coordinates use scalar lengths,
    ///     matching computed shape() points.
    pub fn to_shape_commands(
        &self,
    ) -> Option<(
        Vec<crate::css::style_value::ShapeCommand>,
        Vec<crate::css::style_value::RetainedShapePoint>,
    )> {
        use crate::css::style_value::{
            RetainedShapePoint, RetainedStyleValueData, ShapeCommand, ShapeCommandKind, ShapeControlPointAnchor,
            StyleValueData,
        };
        use libweb_svg_parser::PathInstruction;
        let length = |value: f32| StyleValueData::Length {
            value: f64::from(value),
            unit: crate::css::style_compute::px_length_unit(),
        };
        let value = |value: StyleValueData| RetainedStyleValueData::from_owned(value);
        let point = |point: [f32; 2]| {
            RetainedShapePoint::from_retained_values(value(length(point[0])), value(length(point[1])))
        };
        let zero = || value(StyleValueData::Percentage { value: 0.0 });
        let instructions = self.parsed()?.instructions();
        let mut commands = Vec::with_capacity(instructions.len());
        let mut points = Vec::with_capacity(instructions.len());
        for (index, instruction) in instructions.iter().enumerate() {
            let (kind, absolute) = match *instruction {
                PathInstruction::MoveTo {
                    absolute,
                    point: end_point,
                } => {
                    if index == 0 {
                        // NB: The current point starts at the origin, so a relative first move is absolute too.
                        points.push(point(end_point));
                        commands.push(ShapeCommand::new(ShapeCommandKind::From, false));
                        continue;
                    }
                    points.push(point(end_point));
                    (ShapeCommandKind::Move, absolute)
                }
                _ if index == 0 => return None,
                PathInstruction::ClosePath => (ShapeCommandKind::Close, true),
                PathInstruction::LineTo {
                    absolute,
                    point: end_point,
                } => {
                    points.push(point(end_point));
                    (ShapeCommandKind::Line, absolute)
                }
                PathInstruction::HorizontalLineTo { absolute, x } => {
                    points.push(RetainedShapePoint::from_retained_values(value(length(x)), zero()));
                    (ShapeCommandKind::HorizontalLine, absolute)
                }
                PathInstruction::VerticalLineTo { absolute, y } => {
                    points.push(RetainedShapePoint::from_retained_values(zero(), value(length(y))));
                    (ShapeCommandKind::VerticalLine, absolute)
                }
                PathInstruction::CurveTo { .. }
                | PathInstruction::SmoothCurveTo { .. }
                | PathInstruction::QuadraticBezierCurveTo { .. }
                | PathInstruction::SmoothQuadraticBezierCurveTo { .. } => {
                    let (kind, absolute, end_point, control_points) = match *instruction {
                        PathInstruction::CurveTo {
                            absolute,
                            control_point_1,
                            control_point_2,
                            point,
                        } => (
                            ShapeCommandKind::Curve,
                            absolute,
                            point,
                            vec![control_point_1, control_point_2],
                        ),
                        PathInstruction::QuadraticBezierCurveTo {
                            absolute,
                            control_point,
                            point,
                        } => (ShapeCommandKind::Curve, absolute, point, vec![control_point]),
                        PathInstruction::SmoothCurveTo {
                            absolute,
                            control_point_2,
                            point,
                        } => (ShapeCommandKind::Smooth, absolute, point, vec![control_point_2]),
                        PathInstruction::SmoothQuadraticBezierCurveTo { absolute, point } => {
                            (ShapeCommandKind::Smooth, absolute, point, vec![])
                        }
                        _ => unreachable!(),
                    };
                    let mut command = ShapeCommand::new(kind, !absolute);
                    points.push(point(end_point));
                    for (control_index, control_point) in control_points.into_iter().enumerate() {
                        // Absolute control points are positions in the reference box, and relative ones are relative to
                        // the start of the segment.
                        command.control_points[control_index] = if absolute {
                            ShapeControlPointAnchor::Origin
                        } else {
                            ShapeControlPointAnchor::Start
                        };
                        command.control_point_count += 1;
                        points.push(point(control_point));
                    }
                    commands.push(command);
                    continue;
                }
                PathInstruction::EllipticalArc {
                    absolute,
                    radius,
                    x_axis_rotation,
                    large_arc,
                    sweep,
                    point: end_point,
                } => {
                    let mut command = ShapeCommand::new(ShapeCommandKind::Arc, !absolute);
                    command.arc_clockwise = sweep;
                    command.arc_large = large_arc;
                    command.arc_has_rotation = x_axis_rotation != 0.0;
                    points.push(point(end_point));
                    points.push(RetainedShapePoint::from_retained_values(
                        value(length(radius[0])),
                        value(length(radius[1])),
                    ));
                    let rotation = || {
                        value(StyleValueData::Angle {
                            value: f64::from(x_axis_rotation),
                            unit: 0,
                        })
                    };
                    points.push(RetainedShapePoint::from_retained_values(rotation(), rotation()));
                    commands.push(command);
                    continue;
                }
            };
            commands.push(ShapeCommand::new(kind, !absolute));
        }
        Some((commands, points))
    }

    pub fn to_gfx_path(&self) -> libgfx_rust::path::Path {
        self.data().parsed.to_gfx_path()
    }
}

impl Clone for CssPath {
    fn clone(&self) -> Self {
        if self.raw != 0 {
            unsafe { Arc::increment_strong_count(self.raw as *const PathData) };
        }
        Self { raw: self.raw }
    }
}

impl Drop for CssPath {
    fn drop(&mut self) {
        if self.raw != 0 {
            unsafe { Arc::decrement_strong_count(self.raw as *const PathData) };
        }
    }
}

impl PartialEq for CssPath {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw || (self.raw != 0 && other.raw != 0 && self.data().parsed == other.data().parsed)
    }
}

impl std::fmt::Debug for CssPath {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.units().fmt(formatter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_parsed_instructions_and_lazy_utf16_serialization() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PathData>();
        let source: Vec<_> = "M0 0 L30 40 Z".encode_utf16().collect();
        let path = CssPath::new(crate::svg::parse_utf16_path(&source, false).unwrap());
        let shared = path.clone();
        assert_eq!(path.raw, shared.raw);
        assert!(path.data().serialized.get().is_none());
        assert_eq!(path.data().parsed, shared.data().parsed);
        assert_eq!(path.units(), "M 0 0 L 30 40 Z".encode_utf16().collect::<Vec<_>>());
        assert_eq!(path.units().as_ptr(), shared.units().as_ptr());
        drop(path);
        assert_eq!(shared.units(), "M 0 0 L 30 40 Z".encode_utf16().collect::<Vec<_>>());
    }

    #[test]
    fn preserves_serialized_number_normalization_without_reparsing() {
        let source: Vec<_> = "M1e40 -1e40 C1e40 -0 0 1e40 3 4 A1e40 2 1e40 0 1 5 6"
            .encode_utf16()
            .collect();
        let parsed = crate::svg::parse_utf16_path(&source, false).unwrap();
        let previous = crate::svg::parse_utf16_path(&parsed.serialize_utf16(), false).unwrap();
        let path = CssPath::new(parsed);
        assert_eq!(path.data().parsed, previous);
        assert!(path.data().serialized.get().is_none());
        let shared = path.clone();
        let serialized = std::thread::spawn(move || shared.units().to_vec()).join().unwrap();
        assert_eq!(path.units(), serialized);
    }
}
