//! Deterministic screen-space capture annotations stamped into readback RGBA.

use crate::glb::{Scene, UniquePositions};
#[cfg(test)]
use crate::render::camera_state;
use crate::render::{CameraState, Rendered, camera_state_with_bounds};
use crate::{Projection, RenderError, RenderOptions};
use glam::{Vec2, Vec3};

const X_COLOR: [u8; 4] = [255, 0, 0, 255];
const Y_COLOR: [u8; 4] = [0, 128, 0, 255];
const Z_COLOR: [u8; 4] = [37, 78, 136, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];
const AXIS_COLORS: [[u8; 4]; 3] = [X_COLOR, Y_COLOR, Z_COLOR];
#[cfg(test)]
const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];
const ALIGNMENT_DOT: f32 = 0.965_925_8; // cos(15°)
const SUPERSAMPLE: u32 = 4;
const MARKER_RADIUS_RATIO: f32 = 0.065;
const MARKER_DOT_RATIO: f32 = 0.30;
const MARKER_CROSS_ARM_RATIO: f32 = 0.50;
const MARKER_CROSS_STROKE_RATIO: f32 = 0.012;
const VISIBLE_AXIS_LABEL_OFFSET_EM: f32 = 0.45;
const SCALE_FONT_RATIO: f32 = 0.82;
const SCALE_FONT_MIN_PX: f32 = 7.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Rect {
    fn right(self) -> u32 {
        self.x + self.width
    }

    fn bottom(self) -> u32 {
        self.y + self.height
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Alignment {
    axis: usize,
    camera_forward_positive: bool,
}

#[derive(Clone, Debug)]
struct OverlayLayout {
    label: Option<Rect>,
    scale: Option<Rect>,
    axes: Option<Rect>,
    inset: u32,
    guard: u32,
    font_px: f32,
}

pub(crate) struct PreparedView {
    pub(crate) camera: CameraState,
    axes: [Vec3; 3],
    layout: OverlayLayout,
    alignment: Option<Alignment>,
    label: Option<String>,
    scale_width_px: Option<f32>,
    scale_label: Option<String>,
    scale_font_px: Option<f32>,
    projection: Projection,
}

#[derive(Clone, Copy)]
pub(crate) struct Glyph {
    code: u32,
    offset: usize,
    width: usize,
    height: usize,
    xmin: i32,
    ymin: i32,
    advance: f32,
}

include!(concat!(env!("OUT_DIR"), "/capture_font.rs"));

pub(crate) fn prepare_view(
    scene: &Scene,
    options: &RenderOptions,
) -> Result<PreparedView, RenderError> {
    prepare_view_with_positions(&mut UniquePositions::new(scene), options)
}

pub(crate) fn prepare_view_with_positions(
    positions: &mut UniquePositions<'_>,
    options: &RenderOptions,
) -> Result<PreparedView, RenderError> {
    let scene = positions.scene;
    debug_assert_eq!(FONTDUE_VERSION, "0.9.4");
    debug_assert_ne!(FONT_GENERATOR_FNV, 0);
    debug_assert_ne!(FONT_SOURCE_FNV, 0);
    debug_assert_ne!(FONT_ATLAS_FNV, 0);
    let bounds = scene.presented_bounds(options);
    if options.camera.is_fit() && bounds.is_none() {
        return Err(RenderError::Parse(
            "fitted camera has no eligible geometry to frame".into(),
        ));
    }
    let mut camera = camera_state_with_bounds(positions, options, bounds);
    let axes = options.world_axes.map(Vec3::from);
    let alignment = classify_alignment(camera.forward, axes);
    let projection = options.camera.projection_kind();
    // A label's presence is its own switch — there is no flag to disagree with.
    let label = options.label.clone();
    let mut layout = measure_layout(options, label.as_deref())?;
    if options.camera.is_fit() {
        camera = overlay_safe_camera(positions, options, camera, &layout)?;
    }

    let (scale_width_px, scale_label, scale_font_px) = if let Some(rect) = layout.scale {
        let meters_per_pixel = meters_per_pixel(camera, options)?;
        let target_width = rect.width as f32 * 0.55;
        let (length, exponent) = nice_length(meters_per_pixel * target_width);
        let width = length / meters_per_pixel;
        let quantity = format_si(length, exponent);
        let label = match projection {
            Projection::Orthographic => quantity,
            Projection::Perspective if options.camera.is_fit() => format!("{quantity} @ center"),
            Projection::Perspective => format!("{quantity} @ target"),
        };
        let preferred_font = layout.font_px * SCALE_FONT_RATIO;
        let available_width = rect.width as f32 * 0.8;
        let fitted_font = (available_width / measure_text(&label, 1.0)).min(preferred_font);
        if fitted_font < SCALE_FONT_MIN_PX {
            return Err(RenderError::Parse(
                "scale label does not fit the scale overlay".into(),
            ));
        }
        (Some(width), Some(label), Some(fitted_font))
    } else {
        (None, None, None)
    };

    // Layout is retained as one value so fitting and stamping cannot drift.
    layout.inset = layout.inset.max(1);
    Ok(PreparedView {
        camera,
        axes,
        layout,
        alignment,
        label,
        scale_width_px,
        scale_label,
        scale_font_px,
        projection,
    })
}

pub(crate) fn stamp_capture_overlay(
    rendered: &mut Rendered,
    prepared: &PreparedView,
    scratch: &mut Vec<u8>,
) {
    if let (Some(rect), Some(label)) = (prepared.layout.label, prepared.label.as_deref()) {
        draw_chip(rendered, scratch, rect, prepared.layout.font_px * 0.55);
        let text_width = measure_text(label, prepared.layout.font_px);
        let x = rect.x as f32 + (rect.width as f32 - text_width) * 0.5;
        let baseline = rect.y as f32 + rect.height as f32 * 0.67;
        draw_text(
            rendered,
            scratch,
            label,
            Vec2::new(x, baseline),
            prepared.layout.font_px,
            BLACK,
        );
    }
    if let (Some(rect), Some(width), Some(label), Some(font_px)) = (
        prepared.layout.scale,
        prepared.scale_width_px,
        prepared.scale_label.as_deref(),
        prepared.scale_font_px,
    ) {
        draw_chip(rendered, scratch, rect, prepared.layout.font_px * 0.55);
        let center_x = rect.x as f32 + rect.width as f32 * 0.5;
        let bar_y = rect.y as f32 + rect.height as f32 * 0.36;
        let left = center_x - width * 0.5;
        let right = center_x + width * 0.5;
        let stroke = (prepared.layout.font_px * 0.11).max(1.0);
        draw_segment(
            rendered,
            scratch,
            Vec2::new(left, bar_y),
            Vec2::new(right, bar_y),
            stroke,
            BLACK,
        );
        draw_segment(
            rendered,
            scratch,
            Vec2::new(left, bar_y - stroke * 2.0),
            Vec2::new(left, bar_y + stroke * 2.0),
            stroke,
            BLACK,
        );
        draw_segment(
            rendered,
            scratch,
            Vec2::new(right, bar_y - stroke * 2.0),
            Vec2::new(right, bar_y + stroke * 2.0),
            stroke,
            BLACK,
        );
        let text_width = measure_text(label, font_px);
        draw_text(
            rendered,
            scratch,
            label,
            Vec2::new(
                center_x - text_width * 0.5,
                rect.y as f32 + rect.height as f32 * 0.79,
            ),
            font_px,
            BLACK,
        );
    }
    if let Some(rect) = prepared.layout.axes {
        draw_axes(rendered, scratch, rect, prepared);
    }
}

fn classify_alignment(forward: Vec3, axes: [Vec3; 3]) -> Option<Alignment> {
    axes.into_iter().enumerate().find_map(|(axis, world_axis)| {
        let dot = forward.dot(world_axis);
        (dot.abs() >= ALIGNMENT_DOT).then_some(Alignment {
            axis,
            camera_forward_positive: dot >= 0.0,
        })
    })
}

fn axis_name(axis: usize) -> char {
    ['X', 'Y', 'Z'][axis]
}

fn measure_layout(
    options: &RenderOptions,
    label: Option<&str>,
) -> Result<OverlayLayout, RenderError> {
    let min_dimension = options.width.min(options.height) as f32;
    let inset = (min_dimension * 0.03).round().max(1.0) as u32;
    let guard = (min_dimension * 0.02).round().max(2.0) as u32;
    let font_px = (min_dimension * 0.025).round().max(12.0);
    let chip_height = (font_px * 2.15).ceil() as u32;
    let center_x = options.width / 2;

    let label_rect = label.map(|text| {
        let width = (measure_text(text, font_px) + font_px * 1.4).ceil() as u32;
        Rect {
            x: inset,
            y: inset,
            width,
            height: chip_height,
        }
    });
    if let Some(rect) = label_rect
        && rect.right().saturating_add(guard) >= center_x
    {
        return Err(RenderError::Parse(
            "label does not fit the top-left overlay slot".into(),
        ));
    }

    let scale_rect = options.scale_bar.then(|| Rect {
        x: inset,
        y: options
            .height
            .saturating_sub(inset + (font_px * 3.0).ceil() as u32),
        width: ((min_dimension * 0.42).round() as u32).min(center_x.saturating_sub(inset + guard)),
        height: (font_px * 3.0).ceil() as u32,
    });
    let axes_side = (min_dimension * 0.18).round().max(16.0) as u32;
    let axes_rect = options.axes.then(|| Rect {
        x: options.width.saturating_sub(inset + axes_side),
        y: options.height.saturating_sub(inset + axes_side),
        width: axes_side,
        height: axes_side,
    });
    if let (Some(left), Some(right)) = (scale_rect, axes_rect)
        && left.right().saturating_add(guard) >= right.x
    {
        return Err(RenderError::Parse(
            "scale and axes overlays do not fit without overlap".into(),
        ));
    }
    Ok(OverlayLayout {
        label: label_rect,
        scale: scale_rect,
        axes: axes_rect,
        inset,
        guard,
        font_px,
    })
}

fn overlay_safe_camera(
    positions: &mut UniquePositions<'_>,
    options: &RenderOptions,
    mut camera: CameraState,
    layout: &OverlayLayout,
) -> Result<CameraState, RenderError> {
    let overlays = [layout.label, layout.scale, layout.axes]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    if overlays.is_empty() {
        return Ok(camera);
    }
    let envelope = projected_envelope(positions, options, camera, options.width, options.height)?;
    let center = Vec2::new(options.width as f32 * 0.5, options.height as f32 * 0.5);
    // Keep one device pixel beyond the declared guard so floating-point
    // projection at the exact analytical boundary cannot fail the final
    // strict intersection check on real scene bounds.
    let separation = layout.guard as f32 + 1.0;
    let mut scale = 1.0_f32;
    for overlay in overlays {
        if !intersects(envelope, overlay, layout.guard as f32) {
            continue;
        }
        let left = overlay.x < options.width / 2;
        let top = overlay.y < options.height / 2;
        let x_limit = if left {
            ratio(
                center.x - overlay.right() as f32 - separation,
                center.x - envelope.0,
            )
        } else {
            ratio(
                overlay.x as f32 - separation - center.x,
                envelope.2 - center.x,
            )
        };
        let y_limit = if top {
            ratio(
                center.y - overlay.bottom() as f32 - separation,
                center.y - envelope.1,
            )
        } else {
            ratio(
                overlay.y as f32 - separation - center.y,
                envelope.3 - center.y,
            )
        };
        scale = scale.min(x_limit.max(y_limit).clamp(0.001, 1.0));
    }
    camera.projection.x_axis.x *= scale;
    camera.projection.y_axis.y *= scale;
    let verified = (
        center.x + (envelope.0 - center.x) * scale,
        center.y + (envelope.1 - center.y) * scale,
        center.x + (envelope.2 - center.x) * scale,
        center.y + (envelope.3 - center.y) * scale,
    );
    if [layout.label, layout.scale, layout.axes]
        .into_iter()
        .flatten()
        .any(|overlay| intersects(verified, overlay, layout.guard as f32))
    {
        return Err(RenderError::Parse(
            "overlay-safe camera fit could not separate the scene and annotations".into(),
        ));
    }
    Ok(camera)
}

fn ratio(numerator: f32, denominator: f32) -> f32 {
    if denominator <= 0.0 {
        1.0
    } else {
        numerator / denominator
    }
}

fn projected_envelope(
    positions: &mut UniquePositions<'_>,
    options: &RenderOptions,
    camera: CameraState,
    width: u32,
    height: u32,
) -> Result<(f32, f32, f32, f32), RenderError> {
    let matrix = camera.projection * camera.view;
    let mut bounds = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    let mut error = None;
    let any = positions
        .for_each_position(options, &mut |position| {
            if error.is_some() {
                return;
            }
            // Preserve matrix-vector addition order in each lane. Explicit lanes
            // avoid vector mask/reduction work in this measured projection hot path.
            // Z still participates in validity checks even though layout uses only XY.
            let clip_x = matrix.x_axis.x * position.x;
            let clip_x = clip_x + matrix.y_axis.x * position.y;
            let clip_x = clip_x + matrix.z_axis.x * position.z;
            let clip_x = clip_x + matrix.w_axis.x;
            let clip_y = matrix.x_axis.y * position.x;
            let clip_y = clip_y + matrix.y_axis.y * position.y;
            let clip_y = clip_y + matrix.z_axis.y * position.z;
            let clip_y = clip_y + matrix.w_axis.y;
            let clip_z = matrix.x_axis.z * position.x;
            let clip_z = clip_z + matrix.y_axis.z * position.y;
            let clip_z = clip_z + matrix.z_axis.z * position.z;
            let clip_z = clip_z + matrix.w_axis.z;
            let clip_w = matrix.x_axis.w * position.x;
            let clip_w = clip_w + matrix.y_axis.w * position.y;
            let clip_w = clip_w + matrix.z_axis.w * position.z;
            let clip_w = clip_w + matrix.w_axis.w;
            // Homogeneous W scales with world units; a small but normal value is
            // valid for sub-millimetre scenes. Only zero/subnormal W cannot be
            // divided safely.
            if !(clip_x.is_finite()
                && clip_y.is_finite()
                && clip_z.is_finite()
                && clip_w.is_finite())
                || clip_w.abs() < f32::MIN_POSITIVE
            {
                error = Some(RenderError::Parse(
                    "non-finite projected scene bounds".into(),
                ));
                return;
            }
            let ndc_x = clip_x / clip_w;
            let ndc_y = clip_y / clip_w;
            let ndc_z = clip_z / clip_w;
            if !(ndc_x.is_finite() && ndc_y.is_finite() && ndc_z.is_finite()) {
                error = Some(RenderError::Parse(
                    "non-finite projected scene bounds".into(),
                ));
                return;
            }
            let x = (ndc_x * 0.5 + 0.5) * width as f32;
            let y = (0.5 - ndc_y * 0.5) * height as f32;
            bounds.0 = bounds.0.min(x);
            bounds.1 = bounds.1.min(y);
            bounds.2 = bounds.2.max(x);
            bounds.3 = bounds.3.max(y);
        })
        .map_err(RenderError::Parse)?;
    if let Some(error) = error {
        return Err(error);
    }
    if !any {
        return Err(RenderError::Parse("scene has no projected geometry".into()));
    }
    Ok(bounds)
}

fn intersects(envelope: (f32, f32, f32, f32), rect: Rect, guard: f32) -> bool {
    envelope.2 + guard > rect.x as f32
        && envelope.0 - guard < rect.right() as f32
        && envelope.3 + guard > rect.y as f32
        && envelope.1 - guard < rect.bottom() as f32
}

fn meters_per_pixel(camera: CameraState, options: &RenderOptions) -> Result<f32, RenderError> {
    let projection_scale = camera.projection.y_axis.y.abs();
    let value = match options.camera.projection_kind() {
        Projection::Orthographic => 2.0 / (projection_scale * options.height as f32),
        Projection::Perspective => {
            2.0 * camera.target_depth / (projection_scale * options.height as f32)
        }
    };
    if !value.is_finite() || value <= 0.0 {
        return Err(RenderError::Parse("invalid subject-center scale".into()));
    }
    Ok(value)
}

fn nice_length(target: f32) -> (f32, i32) {
    let exponent = target.log10().floor() as i32;
    let power = 10.0_f32.powi(exponent);
    let mantissa = target / power;
    (
        (if mantissa < 10.0_f32.sqrt() { 1.0 } else { 5.0 }) * power,
        exponent,
    )
}

fn format_si(meters: f32, decimal_exponent: i32) -> String {
    let (value, unit, unit_exponent) = if meters < 0.001 {
        (meters * 1_000_000.0, "µm", 6)
    } else if meters < 1.0 {
        (meters * 1_000.0, "mm", 3)
    } else if meters < 1_000.0 {
        (meters, "m", 0)
    } else {
        (meters / 1_000.0, "km", -3)
    };
    let decimals = (-(decimal_exponent + unit_exponent)).max(0) as usize;
    let mut number = format!("{value:.decimals$}");
    if number.starts_with('-')
        && number[1..]
            .chars()
            .all(|character| character == '0' || character == '.')
    {
        number.remove(0);
    }
    format!("{number} {unit}")
}

fn glyph(character: char) -> &'static Glyph {
    FONT_GLYPHS
        .binary_search_by_key(&u32::from(character), |glyph| glyph.code)
        .ok()
        .map(|index| &FONT_GLYPHS[index])
        .expect("labels validated against generated repertoire")
}

fn measure_text(text: &str, size: f32) -> f32 {
    let scale = size / FONT_SOURCE_SIZE;
    text.chars()
        .map(|character| glyph(character).advance * scale)
        .sum()
}

fn text_bounds(text: &str, size: f32) -> (Vec2, Vec2) {
    let scale = size / FONT_SOURCE_SIZE;
    let mut cursor = 0.0_f32;
    let mut min = Vec2::splat(f32::INFINITY);
    let mut max = Vec2::splat(f32::NEG_INFINITY);
    for character in text.chars() {
        let glyph = glyph(character);
        if glyph.width != 0 && glyph.height != 0 {
            let left = (cursor + glyph.xmin as f32 * scale).floor();
            let top = (-(glyph.ymin + glyph.height as i32) as f32 * scale).floor();
            let right = left + (glyph.width as f32 * scale).ceil().max(1.0);
            let bottom = top + (glyph.height as f32 * scale).ceil().max(1.0);
            min = min.min(Vec2::new(left, top));
            max = max.max(Vec2::new(right, bottom));
        }
        cursor += glyph.advance * scale;
    }
    if min.x.is_finite() {
        (min, max)
    } else {
        (Vec2::ZERO, Vec2::new(cursor, 0.0))
    }
}

fn draw_text(
    rendered: &mut Rendered,
    scratch: &mut Vec<u8>,
    text: &str,
    origin: Vec2,
    size: f32,
    color: [u8; 4],
) {
    let scale = size / FONT_SOURCE_SIZE;
    let mut cursor = origin.x;
    for character in text.chars() {
        let glyph = glyph(character);
        if glyph.width != 0 && glyph.height != 0 {
            let left = cursor + glyph.xmin as f32 * scale;
            let top = origin.y - (glyph.ymin + glyph.height as i32) as f32 * scale;
            let width = (glyph.width as f32 * scale).ceil().max(1.0) as u32;
            let height = (glyph.height as f32 * scale).ceil().max(1.0) as u32;
            let rect = clipped_rect(
                rendered,
                left.floor() as i32,
                top.floor() as i32,
                width,
                height,
            );
            if let Some(rect) = rect {
                scratch.clear();
                scratch.resize((rect.width * rect.height) as usize, 0);
                for y in 0..rect.height {
                    for x in 0..rect.width {
                        let mut coverage = 0.0_f32;
                        for sample_y in 0..SUPERSAMPLE {
                            for sample_x in 0..SUPERSAMPLE {
                                let x = rect.x as f32
                                    + x as f32
                                    + (sample_x as f32 + 0.5) / SUPERSAMPLE as f32;
                                let y = rect.y as f32
                                    + y as f32
                                    + (sample_y as f32 + 0.5) / SUPERSAMPLE as f32;
                                coverage +=
                                    sample_glyph(glyph, (x - left) / scale, (y - top) / scale);
                            }
                        }
                        scratch[(y * rect.width + x) as usize] =
                            (coverage / (SUPERSAMPLE * SUPERSAMPLE) as f32).round() as u8;
                    }
                }
                composite_coverage(rendered, scratch, rect, color);
            }
        }
        cursor += glyph.advance * scale;
    }
}

fn sample_glyph(glyph: &Glyph, x: f32, y: f32) -> f32 {
    let x = x - 0.5;
    let y = y - 0.5;
    let left = x.floor() as i32;
    let top = y.floor() as i32;
    let horizontal = x - left as f32;
    let vertical = y - top as f32;
    let coverage = |x: i32, y: i32| -> f32 {
        if x < 0 || y < 0 || x >= glyph.width as i32 || y >= glyph.height as i32 {
            return 0.0;
        }
        f32::from(packed_font_coverage(
            glyph.offset + y as usize * glyph.width + x as usize,
        ))
    };
    let upper = coverage(left, top) * (1.0 - horizontal) + coverage(left + 1, top) * horizontal;
    let lower =
        coverage(left, top + 1) * (1.0 - horizontal) + coverage(left + 1, top + 1) * horizontal;
    upper * (1.0 - vertical) + lower * vertical
}

fn packed_font_coverage(index: usize) -> u8 {
    let packed = FONT_PIXELS[index / 2];
    let nibble = if index.is_multiple_of(2) {
        packed >> 4
    } else {
        packed & 0x0f
    };
    nibble * 17
}

fn clipped_rect(rendered: &Rendered, x: i32, y: i32, width: u32, height: u32) -> Option<Rect> {
    let left = x.max(0) as u32;
    let top = y.max(0) as u32;
    let right = (x.saturating_add(width as i32)).clamp(0, rendered.width as i32) as u32;
    let bottom = (y.saturating_add(height as i32)).clamp(0, rendered.height as i32) as u32;
    (right > left && bottom > top).then_some(Rect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

fn draw_chip(rendered: &mut Rendered, scratch: &mut Vec<u8>, rect: Rect, radius: f32) {
    draw_rounded_rect(rendered, scratch, rect, radius, BLACK);
    let border = (rect.height as f32 * 0.045).round().max(1.0) as u32;
    let inner = Rect {
        x: rect.x + border,
        y: rect.y + border,
        width: rect.width.saturating_sub(border * 2),
        height: rect.height.saturating_sub(border * 2),
    };
    draw_rounded_rect(
        rendered,
        scratch,
        inner,
        (radius - border as f32).max(1.0),
        WHITE,
    );
}

fn axis_font_size(rect: Rect) -> f32 {
    (rect.width as f32 * 0.14).max(7.0)
}

fn marker_radius(rect: Rect) -> f32 {
    (rect.width as f32 * MARKER_RADIUS_RATIO).max(2.0)
}

fn marker_cross_stroke(rect: Rect) -> f32 {
    (rect.width as f32 * MARKER_CROSS_STROKE_RATIO).max(1.0)
}

fn aligned_axis_label_origin(rect: Rect, directions: [Vec2; 2], text: &str) -> Vec2 {
    let center = Vec2::new(
        rect.x as f32 + rect.width as f32 * 0.5,
        rect.y as f32 + rect.height as f32 * 0.5,
    );
    let font = axis_font_size(rect);
    let (min, max) = text_bounds(text, font);
    let half_size = (max - min) * 0.5;
    let away = -(directions[0] + directions[1]);
    let free = if away.length_squared() <= f32::EPSILON {
        Vec2::Y
    } else {
        away.normalize()
    };
    let marker_radius = marker_radius(rect);
    let gap = font * 0.35;
    let support = free.x.abs() * half_size.x + free.y.abs() * half_size.y;
    let label_center = center + free * (marker_radius + gap + support);
    label_center - (min + max) * 0.5
}

fn draw_axes(rendered: &mut Rendered, scratch: &mut Vec<u8>, rect: Rect, prepared: &PreparedView) {
    let center = Vec2::new(
        rect.x as f32 + rect.width as f32 * 0.5,
        rect.y as f32 + rect.height as f32 * 0.5,
    );
    let radius = rect.width as f32 * 0.5;
    draw_circle(rendered, scratch, center, radius, BLACK);
    draw_circle(
        rendered,
        scratch,
        center,
        (radius - (radius * 0.035).max(1.0)).max(1.0),
        WHITE,
    );

    let mut axes = projected_axes(
        prepared.camera,
        prepared.projection,
        prepared.alignment,
        prepared.axes,
    );
    axes.sort_by(|left, right| left.2.total_cmp(&right.2).then(left.0.cmp(&right.0)));
    let shaft_length = rect.width as f32 * 0.29;
    let shaft_width = (rect.width as f32 * 0.03).max(1.0);
    let arrow_length = rect.width as f32 * 0.09;
    let arrow_half_width = rect.width as f32 * 0.055;
    let axis_font = axis_font_size(rect);
    for &(index, direction, _) in &axes {
        let unit = direction.normalize_or_zero();
        if unit == Vec2::ZERO {
            continue;
        }
        let tip = center + direction * shaft_length;
        let base = tip - unit * arrow_length;
        let perpendicular = Vec2::new(-unit.y, unit.x);
        draw_segment(
            rendered,
            scratch,
            center,
            base,
            shaft_width,
            AXIS_COLORS[index],
        );
        draw_triangle(
            rendered,
            scratch,
            tip,
            base + perpendicular * arrow_half_width,
            base - perpendicular * arrow_half_width,
            AXIS_COLORS[index],
        );
        let text = format!("+{}", axis_name(index));
        let text_origin = tip + unit * (axis_font * VISIBLE_AXIS_LABEL_OFFSET_EM);
        draw_text(
            rendered,
            scratch,
            &text,
            Vec2::new(
                text_origin.x - measure_text(&text, axis_font) * 0.5,
                text_origin.y + axis_font * 0.35,
            ),
            axis_font,
            AXIS_COLORS[index],
        );
    }
    if let Some(alignment) = prepared.alignment {
        let marker_radius = marker_radius(rect);
        draw_circle(
            rendered,
            scratch,
            center,
            marker_radius,
            AXIS_COLORS[alignment.axis],
        );
        draw_circle(rendered, scratch, center, marker_radius * 0.68, WHITE);
        if alignment.camera_forward_positive {
            draw_segment(
                rendered,
                scratch,
                center - Vec2::splat(marker_radius * MARKER_CROSS_ARM_RATIO),
                center + Vec2::splat(marker_radius * MARKER_CROSS_ARM_RATIO),
                marker_cross_stroke(rect),
                AXIS_COLORS[alignment.axis],
            );
            draw_segment(
                rendered,
                scratch,
                center
                    + Vec2::new(
                        -marker_radius * MARKER_CROSS_ARM_RATIO,
                        marker_radius * MARKER_CROSS_ARM_RATIO,
                    ),
                center
                    + Vec2::new(
                        marker_radius * MARKER_CROSS_ARM_RATIO,
                        -marker_radius * MARKER_CROSS_ARM_RATIO,
                    ),
                marker_cross_stroke(rect),
                AXIS_COLORS[alignment.axis],
            );
        } else {
            draw_circle(
                rendered,
                scratch,
                center,
                marker_radius * MARKER_DOT_RATIO,
                AXIS_COLORS[alignment.axis],
            );
        }
        let text = format!("+{}", axis_name(alignment.axis));
        let directions = [axes[0].1.normalize_or_zero(), axes[1].1.normalize_or_zero()];
        draw_text(
            rendered,
            scratch,
            &text,
            aligned_axis_label_origin(rect, directions, &text),
            axis_font,
            AXIS_COLORS[alignment.axis],
        );
    }
}

fn projected_axes(
    camera: CameraState,
    projection: Projection,
    alignment: Option<Alignment>,
    axes: [Vec3; 3],
) -> Vec<(usize, Vec2, f32)> {
    axes.into_iter()
        .enumerate()
        .filter(|(index, _)| alignment.is_none_or(|alignment| alignment.axis != *index))
        .map(|(index, world_axis)| {
            let camera_axis = camera.view.transform_vector3(world_axis);
            let direction = match projection {
                Projection::Orthographic => Vec2::new(camera_axis.x, -camera_axis.y),
                Projection::Perspective => perspective_direction(camera_axis),
            };
            (index, direction, camera_axis.z)
        })
        .collect()
}

fn perspective_direction(axis: Vec3) -> Vec2 {
    let tangent = (45f32.to_radians() * 0.5).tan();
    let depth = 4.0;
    let endpoint_depth = depth - axis.z;
    Vec2::new(
        axis.x / (endpoint_depth * tangent),
        -axis.y / (endpoint_depth * tangent),
    ) / (1.0 / (depth * tangent))
}

fn draw_rounded_rect(
    rendered: &mut Rendered,
    scratch: &mut Vec<u8>,
    rect: Rect,
    radius: f32,
    color: [u8; 4],
) {
    raster_shape(rendered, scratch, rect, color, |point| {
        let left = rect.x as f32;
        let top = rect.y as f32;
        let right = rect.right() as f32;
        let bottom = rect.bottom() as f32;
        let closest = Vec2::new(
            point.x.clamp(left + radius, right - radius),
            point.y.clamp(top + radius, bottom - radius),
        );
        (point - closest).length_squared() <= radius * radius
    });
}

fn draw_circle(
    rendered: &mut Rendered,
    scratch: &mut Vec<u8>,
    center: Vec2,
    radius: f32,
    color: [u8; 4],
) {
    let rect = clipped_rect(
        rendered,
        (center.x - radius).floor() as i32,
        (center.y - radius).floor() as i32,
        (radius * 2.0).ceil() as u32 + 1,
        (radius * 2.0).ceil() as u32 + 1,
    );
    if let Some(rect) = rect {
        raster_shape(rendered, scratch, rect, color, |point| {
            (point - center).length_squared() <= radius * radius
        });
    }
}

fn draw_segment(
    rendered: &mut Rendered,
    scratch: &mut Vec<u8>,
    start: Vec2,
    end: Vec2,
    width: f32,
    color: [u8; 4],
) {
    let radius = width * 0.5;
    let min = start.min(end) - Vec2::splat(radius + 1.0);
    let max = start.max(end) + Vec2::splat(radius + 1.0);
    if let Some(rect) = clipped_rect(
        rendered,
        min.x.floor() as i32,
        min.y.floor() as i32,
        (max.x - min.x).ceil() as u32,
        (max.y - min.y).ceil() as u32,
    ) {
        let delta = end - start;
        let length_squared = delta.length_squared();
        raster_shape(rendered, scratch, rect, color, |point| {
            let t = if length_squared <= f32::EPSILON {
                0.0
            } else {
                ((point - start).dot(delta) / length_squared).clamp(0.0, 1.0)
            };
            (point - (start + delta * t)).length_squared() <= radius * radius
        });
    }
}

fn draw_triangle(
    rendered: &mut Rendered,
    scratch: &mut Vec<u8>,
    a: Vec2,
    b: Vec2,
    c: Vec2,
    color: [u8; 4],
) {
    let min = a.min(b).min(c);
    let max = a.max(b).max(c);
    if let Some(rect) = clipped_rect(
        rendered,
        min.x.floor() as i32,
        min.y.floor() as i32,
        (max.x - min.x).ceil() as u32 + 1,
        (max.y - min.y).ceil() as u32 + 1,
    ) {
        raster_shape(rendered, scratch, rect, color, |point| {
            let edge = |left: Vec2, right: Vec2| {
                (point.x - left.x) * (right.y - left.y) - (point.y - left.y) * (right.x - left.x)
            };
            let values = [edge(a, b), edge(b, c), edge(c, a)];
            values.iter().all(|value| *value >= 0.0) || values.iter().all(|value| *value <= 0.0)
        });
    }
}

fn raster_shape(
    rendered: &mut Rendered,
    scratch: &mut Vec<u8>,
    rect: Rect,
    color: [u8; 4],
    contains: impl Fn(Vec2) -> bool,
) {
    scratch.clear();
    scratch.resize((rect.width * rect.height) as usize, 0);
    let sample_count = SUPERSAMPLE * SUPERSAMPLE;
    for y in 0..rect.height {
        for x in 0..rect.width {
            let mut covered = 0_u32;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let point = Vec2::new(
                        rect.x as f32 + x as f32 + (sx as f32 + 0.5) / SUPERSAMPLE as f32,
                        rect.y as f32 + y as f32 + (sy as f32 + 0.5) / SUPERSAMPLE as f32,
                    );
                    covered += u32::from(contains(point));
                }
            }
            scratch[(y * rect.width + x) as usize] =
                ((covered * 255 + sample_count / 2) / sample_count) as u8;
        }
    }
    composite_coverage(rendered, scratch, rect, color);
}

fn composite_coverage(rendered: &mut Rendered, coverage: &[u8], rect: Rect, color: [u8; 4]) {
    for y in 0..rect.height {
        for x in 0..rect.width {
            let coverage = u32::from(coverage[(y * rect.width + x) as usize]);
            if coverage == 0 {
                continue;
            }
            let source_alpha = (u32::from(color[3]) * coverage + 127) / 255;
            let index = (((rect.y + y) * rendered.width + rect.x + x) * 4) as usize;
            let destination_alpha = u32::from(rendered.rgba[index + 3]);
            let output_alpha =
                source_alpha + (destination_alpha * (255 - source_alpha) + 127) / 255;
            for (channel, source_channel) in color.iter().take(3).enumerate() {
                let source = u32::from(*source_channel) * source_alpha;
                let destination = u32::from(rendered.rgba[index + channel])
                    * destination_alpha
                    * (255 - source_alpha)
                    / 255;
                rendered.rgba[index + channel] = (source + destination + output_alpha / 2)
                    .checked_div(output_alpha)
                    .unwrap_or_default() as u8;
            }
            rendered.rgba[index + 3] = output_alpha as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CameraProjection, RenderCamera};
    use glam::{Mat4, Vec4};

    fn scene() -> Scene {
        scaled_scene(1.0)
    }

    fn scaled_scene(half_extent: f32) -> Scene {
        bounded_scene([-half_extent; 3], [half_extent; 3])
    }

    fn bounded_scene(min: [f32; 3], max: [f32; 3]) -> Scene {
        let positions = (0..8)
            .flat_map(|index| {
                [
                    if index & 1 != 0 { max[0] } else { min[0] },
                    if index & 2 != 0 { max[1] } else { min[1] },
                    if index & 4 != 0 { max[2] } else { min[2] },
                ]
            })
            .collect();
        Scene {
            meshes: vec![crate::glb::MeshAsset {
                source_index: 0,
                manifold: None,
                primitives: vec![crate::glb::Primitive {
                    source_index: 0,
                    mode: crate::glb::MODE_LINES,
                    positions,
                    normals: Vec::new(),
                    indices: (0..8).collect(),
                    surface_attributes: Vec::new(),
                    material: crate::glb::Material {
                        base_color: [0.0, 0.0, 0.0, 1.0],
                        metallic: 0.0,
                        roughness: 1.0,
                        ..crate::glb::Material::default()
                    },
                }],
            }],
            instances: vec![crate::glb::MeshInstance {
                source_node_index: 0,
                mesh_index: 0,
                model: Mat4::IDENTITY,
                normal_matrix: Mat4::IDENTITY,
            }],
            topology_diagnostics: Vec::new(),
            texture_pixels: vec![u32::MAX],
            bounds: Some((min, max)),
            implicit: None,
        }
    }

    fn hash(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    }

    fn camera(forward: Vec3) -> CameraState {
        let forward = forward.normalize();
        CameraState {
            projection: Mat4::IDENTITY,
            view: Mat4::IDENTITY,
            forward,
            target_depth: 4.0,
        }
    }

    fn fit_options(direction: [f32; 3], up: [f32; 3], projection: Projection) -> RenderOptions {
        RenderOptions {
            camera: RenderCamera::Fit {
                direction,
                up,
                padding_factor: 0.9,
                projection: match projection {
                    Projection::Perspective => CameraProjection::Perspective {
                        vertical_field_of_view_deg: 45.0,
                        zoom: 1.0,
                    },
                    Projection::Orthographic => CameraProjection::Orthographic {
                        vertical_span: None,
                        zoom: 1.0,
                    },
                },
            },
            ..RenderOptions::default()
        }
    }

    fn direction_near_axis(axis: usize, angle_deg: f32) -> [f32; 3] {
        let angle = angle_deg.to_radians();
        let aligned = AXES[axis];
        let perpendicular = AXES[(axis + 1) % 3];
        (-(aligned * angle.cos() + perpendicular * angle.sin())).to_array()
    }

    fn up_for_axis(axis: usize) -> [f32; 3] {
        match axis {
            1 => Vec3::Z.to_array(),
            _ => Vec3::Y.to_array(),
        }
    }

    fn pixel(rendered: &Rendered, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * rendered.width + x) * 4) as usize;
        rendered.rgba[offset..offset + 4]
            .try_into()
            .expect("RGBA pixel")
    }

    #[test]
    fn alignment_boundary_identifies_one_axis() {
        for sign in [-1.0, 1.0] {
            for (angle, aligned) in [(14.9_f32, true), (15.0, true), (15.1, false)] {
                let radians = angle.to_radians();
                let forward = Vec3::new(radians.sin(), 0.0, sign * radians.cos());
                let result = classify_alignment(forward, AXES);
                assert_eq!(result.is_some_and(|value| value.axis == 2), aligned);
            }
        }
    }

    #[test]
    fn depth_convention_matches_canonical_views() {
        for (forward, positive) in [
            (Vec3::NEG_Z, false),
            (Vec3::Z, true),
            (Vec3::NEG_X, false),
            (Vec3::X, true),
            (Vec3::NEG_Y, false),
            (Vec3::Y, true),
        ] {
            let alignment = classify_alignment(forward, AXES).expect("canonical alignment");
            assert_eq!(alignment.camera_forward_positive, positive);
        }
    }

    #[test]
    fn caller_axes_drive_alignment_and_unit_scaling_leaves_the_scale_bar_unchanged() {
        let tau_axes = [Vec3::X, Vec3::NEG_Z, Vec3::Y];
        let alignment = classify_alignment(Vec3::NEG_Y, tau_axes).expect("Tau +Z alignment");
        assert_eq!(alignment.axis, 2);
        assert!(!alignment.camera_forward_positive);

        let meter = crate::RenderRequest::from_json(
            r#"{"format":"png","scaleBar":true,"camera":{"framing":"fixed","position":[0,0,4],"target":[0,0,0],"up":[0,1,0],"projection":{"kind":"orthographic","verticalSpan":2}}}"#,
        )
        .expect("metre request")
        .resolve_options()
        .expect("metre options");
        let millimeter = crate::RenderRequest::from_json(
            r#"{"format":"png","world":{"up":"+z","forward":"-y","unit":"millimeter"},"scaleBar":true,"camera":{"framing":"fixed","position":[0,-4000,0],"target":[0,0,0],"up":[0,0,1],"projection":{"kind":"orthographic","verticalSpan":2000}}}"#,
        )
        .expect("millimetre request")
        .resolve_options()
        .expect("millimetre options");
        let meter = prepare_view(&scene(), &meter).expect("metre view");
        let millimeter = prepare_view(&scene(), &millimeter).expect("millimetre view");
        assert_eq!(meter.scale_label, millimeter.scale_label);
        assert!(
            (meter.scale_width_px.expect("metre scale")
                - millimeter.scale_width_px.expect("millimetre scale"))
            .abs()
                < 1e-4
        );
    }

    #[test]
    fn labels_are_preserved_verbatim_for_aligned_and_unaligned_views() {
        for camera in [
            fit_options([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], Projection::Perspective).camera,
            RenderCamera::default(),
        ] {
            let prepared = prepare_view(
                &scene(),
                &RenderOptions {
                    camera,
                    label: Some("Housing datum A".into()),
                    ..RenderOptions::default()
                },
            )
            .expect("labeled view");
            assert_eq!(prepared.label.as_deref(), Some("Housing datum A"));
        }
    }

    #[test]
    fn canonical_alignment_is_consistent_for_every_axis_and_projection() {
        for (direction, up, axis) in [
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 0),
            ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], 1),
            ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], 2),
        ] {
            for projection in [Projection::Perspective, Projection::Orthographic] {
                let options = RenderOptions {
                    camera: fit_options(direction, up, projection).camera,
                    label: Some("Top".into()),
                    axes: true,
                    scale_bar: true,
                    ..RenderOptions::default()
                };
                let prepared = prepare_view(&scene(), &options).expect("annotated polar view");
                let alignment = prepared.alignment.expect("polar axis alignment");
                assert_eq!(alignment.axis, axis);
                assert!(!alignment.camera_forward_positive);
                assert_eq!(
                    projected_axes(prepared.camera, projection, Some(alignment), prepared.axes)
                        .len(),
                    2
                );
                assert!(prepared.scale_width_px.is_some_and(f32::is_finite));
            }
        }
    }

    #[test]
    fn aligned_axis_marker_is_concentric_with_the_shaft_origin() {
        let rect = Rect {
            x: 0,
            y: 0,
            width: 200,
            height: 200,
        };
        let center = (100_u32, 100_u32);
        let ring_offset = 11_u32;
        for (axis, expected_color) in AXIS_COLORS.iter().enumerate() {
            for direction in [
                direction_near_axis(axis, 0.0),
                direction_near_axis(axis, 180.0),
            ] {
                for projection in [Projection::Perspective, Projection::Orthographic] {
                    let options = RenderOptions {
                        width: 256,
                        height: 256,
                        camera: fit_options(direction, up_for_axis(axis), projection).camera,
                        axes: true,
                        ..RenderOptions::default()
                    };
                    let prepared = prepare_view(&scene(), &options).expect("polar view");
                    let mut rendered = Rendered {
                        rgba: WHITE.repeat(256 * 256),
                        width: 256,
                        height: 256,
                    };
                    draw_axes(&mut rendered, &mut Vec::new(), rect, &prepared);
                    for (x, y) in [
                        (center.0 - ring_offset, center.1),
                        (center.0 + ring_offset, center.1),
                        (center.0, center.1 - ring_offset),
                        (center.0, center.1 + ring_offset),
                    ] {
                        assert_eq!(pixel(&rendered, x, y), *expected_color);
                    }
                }
            }
        }
    }

    #[test]
    fn depth_marker_geometry_scales_with_the_axes_badge() {
        for (side, expected_radius, expected_stroke) in
            [(35, 2.275, 1.0), (144, 9.36, 1.728), (737, 47.905, 8.844)]
        {
            let rect = Rect {
                x: 0,
                y: 0,
                width: side,
                height: side,
            };
            assert!((marker_radius(rect) - expected_radius).abs() < 0.001);
            assert!((marker_cross_stroke(rect) - expected_stroke).abs() < 0.001);
        }
    }

    #[test]
    fn aligned_axis_label_occupies_the_half_plane_opposite_both_shafts() {
        let rect = Rect {
            x: 0,
            y: 0,
            width: 200,
            height: 200,
        };
        let center = Vec2::splat(100.0);
        let radius = 100.0;
        for aligned_axis in 0..3 {
            for angle_deg in [0.0, 14.9, 15.0, 165.0, 165.1, 180.0] {
                for projection in [Projection::Perspective, Projection::Orthographic] {
                    let options = RenderOptions {
                        camera: fit_options(
                            direction_near_axis(aligned_axis, angle_deg),
                            up_for_axis(aligned_axis),
                            projection,
                        )
                        .camera,
                        axes: true,
                        ..RenderOptions::default()
                    };
                    let prepared = prepare_view(&scene(), &options).expect("polar view");
                    let axes = projected_axes(
                        prepared.camera,
                        projection,
                        prepared.alignment,
                        prepared.axes,
                    );
                    let directions = [axes[0].1.normalize_or_zero(), axes[1].1.normalize_or_zero()];
                    let text = format!("+{}", axis_name(aligned_axis));
                    let font = axis_font_size(rect);
                    let origin = aligned_axis_label_origin(rect, directions, &text);
                    let (relative_min, relative_max) = text_bounds(&text, font);
                    let min = origin + relative_min;
                    let max = origin + relative_max;
                    let corners = [
                        Vec2::new(min.x, min.y),
                        Vec2::new(min.x, max.y),
                        Vec2::new(max.x, min.y),
                        Vec2::new(max.x, max.y),
                    ];
                    for corner in corners {
                        assert!((corner - center).length() < radius);
                    }
                    for direction in directions {
                        let furthest = corners
                            .into_iter()
                            .map(|corner| (corner - center).dot(direction))
                            .fold(f32::NEG_INFINITY, f32::max);
                        assert!(furthest < 0.0);
                    }
                }
            }
            for angle_deg in [15.1, 164.9] {
                for projection in [Projection::Perspective, Projection::Orthographic] {
                    let prepared = prepare_view(
                        &scene(),
                        &RenderOptions {
                            camera: fit_options(
                                direction_near_axis(aligned_axis, angle_deg),
                                up_for_axis(aligned_axis),
                                projection,
                            )
                            .camera,
                            axes: true,
                            ..RenderOptions::default()
                        },
                    )
                    .expect("non-aligned view");
                    assert_eq!(prepared.alignment, None);
                    assert_eq!(
                        projected_axes(prepared.camera, projection, None, prepared.axes).len(),
                        3
                    );
                }
            }
        }
    }

    #[test]
    fn overlay_text_scales_with_output_resolution_above_the_legibility_floor() {
        for (width, height, expected_font, expected_axis_font) in [
            (192, 192, 12.0, 7.0),
            (800, 800, 20.0, 20.16),
            (1600, 1600, 40.0, 40.32),
            (3840, 2160, 54.0, 54.46),
            (4096, 4096, 102.0, 103.18),
        ] {
            let options = RenderOptions {
                width,
                height,
                axes: true,
                ..RenderOptions::default()
            };
            let layout = measure_layout(&options, Some("I")).expect("overlay layout");
            let axes = layout.axes.expect("axes layout");
            assert_eq!(layout.font_px, expected_font);
            assert!((axis_font_size(axes) - expected_axis_font).abs() < 0.011);
        }
    }

    #[test]
    fn grid_quantizer_and_si_format_are_stable() {
        assert_eq!(nice_length(3.0), (1.0, 0));
        assert_eq!(nice_length(4.0), (5.0, 0));
        assert_eq!(format_si(0.000_000_5, -7), "0.5 µm");
        assert_eq!(format_si(0.000_005, -6), "5 µm");
        assert_eq!(format_si(0.005, -3), "5 mm");
        assert_eq!(format_si(5.0, 0), "5 m");
        assert_eq!(format_si(5_000.0, 3), "5 km");
        assert_eq!(format_si(-0.0, 0), "0 µm");

        let below = f32::from_bits(0.05_f32.to_bits() - 1);
        let above = f32::from_bits(0.05_f32.to_bits() + 1);
        for target in [below, 0.05, above] {
            let (meters, exponent) = nice_length(target);
            assert_eq!(format_si(meters, exponent), "50 mm");
        }
    }

    #[test]
    fn generated_font_is_sorted_and_fingerprinted() {
        assert!(
            FONT_GLYPHS
                .windows(2)
                .all(|pair| pair[0].code < pair[1].code)
        );
        assert_eq!(FONTDUE_VERSION, "0.9.4");
        assert_eq!(FONT_GENERATOR_FNV, 0x76e1_5f44_1a0d_dfa8);
        assert_eq!(FONT_SOURCE_FNV, 0x5d34_752d_5fd0_b666);
        assert_eq!(FONT_ATLAS_FNV, 0x7d64_8b80_86ba_a388);
        assert!(measure_text("Front — View From +Z", 14.0) > 0.0);
    }

    #[test]
    fn projected_axes_suppress_only_the_aligned_axis() {
        let alignment = classify_alignment(Vec3::NEG_Z, AXES);
        let axes = projected_axes(
            camera(Vec3::NEG_Z),
            Projection::Orthographic,
            alignment,
            AXES,
        );
        assert_eq!(axes.len(), 2);
        assert!(axes.iter().all(|axis| axis.0 != 2));
    }

    #[test]
    fn overlay_fit_preserves_unannotated_camera_and_separates_enabled_slots() {
        let options = fit_options([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], Projection::Orthographic);
        let expected = camera_state(&scene(), &options);
        let unannotated = prepare_view(&scene(), &options).expect("unannotated view");
        assert_eq!(unannotated.camera.projection, expected.projection);
        assert_eq!(unannotated.camera.view, expected.view);

        let annotated_options = RenderOptions {
            label: Some("Front".into()),
            axes: true,
            scale_bar: true,
            ..options
        };
        let annotated = prepare_view(&scene(), &annotated_options).expect("annotated view");
        let envelope = projected_envelope(
            &mut UniquePositions::new(&scene()),
            &annotated_options,
            annotated.camera,
            annotated_options.width,
            annotated_options.height,
        )
        .expect("finite projection");
        for rect in [
            annotated.layout.label,
            annotated.layout.scale,
            annotated.layout.axes,
        ]
        .into_iter()
        .flatten()
        {
            assert!(!intersects(envelope, rect, annotated.layout.guard as f32));
        }
    }

    fn reference_projected_envelope(
        scene: &Scene,
        options: &RenderOptions,
        camera: CameraState,
        width: u32,
        height: u32,
    ) -> Result<(f32, f32, f32, f32), RenderError> {
        let matrix = camera.projection * camera.view;
        let mut bounds = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        let mut error = None;
        let any = scene
            .for_each_position(options, &mut |position| {
                if error.is_some() {
                    return;
                }
                let clip = matrix * Vec4::new(position.x, position.y, position.z, 1.0);
                // Homogeneous W scales with world units; a small but normal value is
                // valid for sub-millimetre scenes. Only zero/subnormal W cannot be
                // divided safely.
                if !clip.is_finite() || clip.w.abs() < f32::MIN_POSITIVE {
                    error = Some(RenderError::Parse(
                        "non-finite projected scene bounds".into(),
                    ));
                    return;
                }
                let ndc = clip.truncate() / clip.w;
                if !ndc.is_finite() {
                    error = Some(RenderError::Parse(
                        "non-finite projected scene bounds".into(),
                    ));
                    return;
                }
                let x = (ndc.x * 0.5 + 0.5) * width as f32;
                let y = (0.5 - ndc.y * 0.5) * height as f32;
                bounds.0 = bounds.0.min(x);
                bounds.1 = bounds.1.min(y);
                bounds.2 = bounds.2.max(x);
                bounds.3 = bounds.3.max(y);
            })
            .map_err(RenderError::Parse)?;
        if let Some(error) = error {
            return Err(error);
        }
        if !any {
            return Err(RenderError::Parse("scene has no projected geometry".into()));
        }
        Ok(bounds)
    }

    #[test]
    fn projected_envelope_reference_covers_empty_and_repeated_invalid_positions() {
        let options = RenderOptions::default();
        let camera = CameraState {
            view: Mat4::IDENTITY,
            projection: Mat4::ZERO,
            forward: Vec3::NEG_Z,
            target_depth: 1.0,
        };
        for empty in [false, true] {
            let mut source = scene();
            if empty {
                source.instances.clear();
            }
            let expected = reference_projected_envelope(&source, &options, camera, 768, 432)
                .expect_err("invalid or empty reference")
                .to_string();
            let actual = projected_envelope(
                &mut UniquePositions::new(&source),
                &options,
                camera,
                768,
                432,
            )
            .expect_err("invalid or empty optimized path")
            .to_string();
            assert_eq!(actual, expected);
            assert!(expected.contains(if empty {
                "no projected geometry"
            } else {
                "non-finite projected"
            }));
        }
    }

    #[test]
    fn projected_envelope_preserves_transform_bits_and_invalid_depth() {
        let mut state = 0x51d3_78a9_u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state as i32 as f32) / i32::MAX as f32
        };
        let mut points = vec![Vec3::ZERO, Vec3::splat(-0.0)];
        for scale in [1.0e-20, 1.0e-6, 1.0, 1.0e6, 1.0e20] {
            for _ in 0..32 {
                points.push(Vec3::new(next(), next(), next()) * scale);
            }
        }
        let views = [
            Mat4::IDENTITY,
            glam::camera::rh::view::look_at_mat4(Vec3::new(1.2, -1.7, 4.2), Vec3::ZERO, Vec3::Y),
            Mat4::from_scale_rotation_translation(
                Vec3::new(-0.001, 7.1, 1000.0),
                glam::Quat::from_euler(glam::EulerRot::XYZ, 0.7, -1.3, 2.9),
                Vec3::new(0.3, -0.2, 1.1),
            ),
        ];
        let mut projections = vec![Mat4::IDENTITY, Mat4::ZERO];
        for w in [0.0, -0.0, f32::from_bits(1), f32::MIN_POSITIVE, 1.0, -1.0] {
            for z in [0.3, f32::MAX, f32::INFINITY, f32::NAN] {
                projections.push(Mat4::from_cols(
                    Vec4::new(0.7, -0.2, z, 0.0),
                    Vec4::new(-0.1, 1.3, 0.1, 0.0),
                    Vec4::new(0.2, -0.3, z, 0.0),
                    Vec4::new(0.01, -0.07, z, w),
                ));
            }
        }
        projections.push(Mat4::from_cols(
            Vec4::X,
            Vec4::Y,
            Vec4::new(0.0, 0.0, 0.7, -1.0),
            Vec4::new(0.0, 0.0, -0.1, 0.0),
        ));
        let options = RenderOptions::default();
        for point in points {
            let mut source = scene();
            source.meshes[0].primitives[0].positions = point.to_array().to_vec();
            source.meshes[0].primitives[0].indices = vec![0];
            source.bounds = None;
            for view in views {
                for &projection in &projections {
                    let camera = CameraState {
                        view,
                        projection,
                        forward: Vec3::NEG_Z,
                        target_depth: 1.0,
                    };
                    let bits = |r: Result<(f32, f32, f32, f32), RenderError>| {
                        r.map(|b| [b.0, b.1, b.2, b.3].map(f32::to_bits))
                            .map_err(|e| e.to_string())
                    };
                    let expected = bits(reference_projected_envelope(
                        &source, &options, camera, 5120, 2880,
                    ));
                    let actual = bits(projected_envelope(
                        &mut UniquePositions::new(&source),
                        &options,
                        camera,
                        5120,
                        2880,
                    ));
                    assert_eq!(
                        actual, expected,
                        "point={point:?}, view={view:?}, projection={projection:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn annotation_fit_matches_full_draw_index_reference() {
        let mut sources = vec![
            crate::glb::parse_glb(include_bytes!("../../../tests/fixtures/gear-12.glb"))
                .expect("gear"),
            crate::glb::parse_glb(include_bytes!(
                "../../../tests/fixtures/interleaved-instanced-lines.glb"
            ))
            .expect("instances"),
        ];
        for extent in [1.0e-9, 1.0, 1.0e9] {
            let mut source = scaled_scene(extent);
            source.meshes[0].primitives[0].indices = vec![7, 0, 7, 1, 2, 0, 3, 4, 5, 6];
            source.meshes[0].primitives[0]
                .positions
                .extend([f32::NAN; 3]);
            let mut instance = source.instances[0].clone();
            instance.source_node_index = 1;
            instance.model = Mat4::from_scale_rotation_translation(
                Vec3::new(-1.0, 2.0, 0.5),
                glam::Quat::from_rotation_z(0.7),
                Vec3::new(3.0, -1.0, 0.2) * extent,
            );
            source.instances.push(instance);
            source.bounds = None;
            sources.push(source);
        }
        for scene in &sources {
            let mut unique = UniquePositions::new(scene);
            let mut reference = UniquePositions::all(scene);
            for projection in [Projection::Perspective, Projection::Orthographic] {
                for direction in [[1.0, 2.0, 3.0], [-1.0, 0.0, 0.0]] {
                    for (width, height) in [(768, 432), (5120, 2880)] {
                        let options = RenderOptions {
                            width,
                            height,
                            label: Some("Exact annotation envelope".into()),
                            axes: true,
                            scale_bar: true,
                            ..fit_options(direction, [0.0, 1.0, 0.0], projection)
                        };
                        let unadjusted = camera_state(scene, &options);
                        let envelope_bits = |bounds: (f32, f32, f32, f32)| {
                            [bounds.0, bounds.1, bounds.2, bounds.3].map(f32::to_bits)
                        };
                        assert_eq!(
                            envelope_bits(
                                projected_envelope(
                                    &mut unique,
                                    &options,
                                    unadjusted,
                                    width,
                                    height
                                )
                                .expect("unique envelope")
                            ),
                            envelope_bits(
                                projected_envelope(
                                    &mut reference,
                                    &options,
                                    unadjusted,
                                    width,
                                    height
                                )
                                .expect("draw envelope")
                            ),
                        );
                        let actual =
                            prepare_view_with_positions(&mut unique, &options).expect("unique");
                        let expected = prepare_view_with_positions(&mut reference, &options)
                            .expect("draw indices");
                        assert_eq!(
                            actual.camera.projection.to_cols_array().map(f32::to_bits),
                            expected.camera.projection.to_cols_array().map(f32::to_bits)
                        );
                        assert_eq!(
                            actual.camera.view.to_cols_array().map(f32::to_bits),
                            expected.camera.view.to_cols_array().map(f32::to_bits)
                        );
                        assert_eq!(
                            actual.scale_width_px.map(f32::to_bits),
                            expected.scale_width_px.map(f32::to_bits)
                        );
                        assert_eq!(
                            actual.scale_font_px.map(f32::to_bits),
                            expected.scale_font_px.map(f32::to_bits)
                        );
                        assert_eq!(actual.scale_label, expected.scale_label);
                        assert_eq!(actual.layout.label, expected.layout.label);
                        assert_eq!(actual.layout.scale, expected.layout.scale);
                        assert_eq!(actual.layout.axes, expected.layout.axes);
                    }
                }
            }
        }
    }

    #[test]
    fn annotation_envelope_preserves_empty_and_nonfinite_error_precedence() {
        let mut source = scene();
        source.meshes[0].primitives[0].indices = vec![0, 1, 0, 2, 1, 3, 4, 5, 6, 7];
        let options = RenderOptions::default();
        let invalid_projection = CameraState {
            projection: Mat4::ZERO,
            view: Mat4::IDENTITY,
            forward: Vec3::NEG_Z,
            target_depth: 0.0,
        };
        for invalid_world in [false, true] {
            if invalid_world {
                source.meshes[0].primitives[0]
                    .positions
                    .extend([f32::NAN; 3]);
                source.meshes[0].primitives[0].indices.push(8);
            }
            for hidden in [false, true] {
                let options = RenderOptions {
                    visible_primitives: hidden.then(Vec::new),
                    ..options.clone()
                };
                let actual = projected_envelope(
                    &mut UniquePositions::new(&source),
                    &options,
                    invalid_projection,
                    768,
                    432,
                )
                .expect_err("invalid")
                .to_string();
                let expected = projected_envelope(
                    &mut UniquePositions::all(&source),
                    &options,
                    invalid_projection,
                    768,
                    432,
                )
                .expect_err("reference error")
                .to_string();
                assert_eq!(actual, expected);
                let message = if hidden {
                    "scene has no projected geometry"
                } else if invalid_world {
                    "transformed POSITION values must be finite"
                } else {
                    "non-finite projected scene bounds"
                };
                assert!(actual.contains(message), "{actual}");
            }
        }
    }

    #[test]
    fn unreferenced_accessor_values_do_not_change_annotation_avoidance() {
        let base = scene();
        let mut with_unreferenced_outlier = scene();
        with_unreferenced_outlier.meshes[0].primitives[0]
            .positions
            .extend_from_slice(&[10_000.0, 10_000.0, 10_000.0]);
        let options = RenderOptions {
            label: Some("Exact geometry".into()),
            axes: true,
            scale_bar: true,
            ..fit_options([1.0, 2.0, 3.0], [0.0, 1.0, 0.0], Projection::Perspective)
        };
        let expected = prepare_view(&base, &options).expect("base view");
        let actual = prepare_view(&with_unreferenced_outlier, &options).expect("outlier view");
        assert_eq!(actual.camera.view, expected.camera.view);
        assert_eq!(actual.camera.projection, expected.camera.projection);
    }

    #[test]
    fn hidden_primitives_do_not_change_annotation_avoidance() {
        let base = scene();
        let mut with_hidden_outlier = scene();
        with_hidden_outlier.meshes[0]
            .primitives
            .push(crate::glb::Primitive {
                source_index: 1,
                mode: crate::glb::MODE_LINES,
                positions: vec![10_000.0, 10_000.0, 10_000.0, 10_001.0, 10_000.0, 10_000.0],
                normals: Vec::new(),
                indices: vec![0, 1],
                surface_attributes: Vec::new(),
                material: crate::glb::Material {
                    base_color: [0.0, 0.0, 0.0, 1.0],
                    metallic: 0.0,
                    roughness: 1.0,
                    ..crate::glb::Material::default()
                },
            });
        let options = RenderOptions {
            visible_primitives: Some(vec![crate::PrimitiveRef {
                node_index: 0,
                mesh_index: 0,
                primitive_index: 0,
            }]),
            label: Some("Selected geometry".into()),
            axes: true,
            scale_bar: true,
            ..fit_options([1.0, 2.0, 3.0], [0.0, 1.0, 0.0], Projection::Perspective)
        };
        let expected = prepare_view(&base, &options).expect("selected primitive");
        let actual = prepare_view(&with_hidden_outlier, &options).expect("hidden outlier");
        assert_eq!(actual.camera.view, expected.camera.view);
        assert_eq!(actual.camera.projection, expected.camera.projection);
    }

    #[test]
    fn fixed_camera_annotations_never_reframe_the_requested_pose() {
        let options = RenderOptions {
            camera: RenderCamera::Fixed {
                position: [4.0, 3.0, 2.0],
                target: [1.0, 0.0, -1.0],
                up: [0.0, 0.0, 1.0],
                projection: CameraProjection::Perspective {
                    vertical_field_of_view_deg: 35.0,
                    zoom: 1.5,
                },
                clipping: None,
            },
            label: Some("Inspection".into()),
            axes: true,
            scale_bar: true,
            ..RenderOptions::default()
        };
        let expected = camera_state(&scene(), &options);
        let prepared = prepare_view(&scene(), &options).expect("annotated fixed view");
        assert_eq!(prepared.camera.view, expected.view);
        assert_eq!(prepared.camera.projection, expected.projection);
        assert!(
            prepared
                .scale_label
                .as_deref()
                .is_some_and(|label| label.ends_with(" @ target"))
        );
    }

    #[test]
    fn overlay_fit_covers_canonical_views_projections_and_extreme_shapes() {
        let scenes = [
            bounded_scene([-20.0, -1.0, -1.0], [20.0, 1.0, 1.0]),
            bounded_scene([-1.0, -20.0, -1.0], [1.0, 20.0, 1.0]),
            bounded_scene([-1.0, -1.0, -20.0], [1.0, 1.0, 20.0]),
            bounded_scene([0.0; 3], [0.0; 3]),
            bounded_scene([-1.0e9; 3], [1.0e9; 3]),
            bounded_scene([-1.0e-9; 3], [1.0e-9; 3]),
        ];
        let views = [
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
            ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
            ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        ];
        for scene in scenes {
            for projection in [Projection::Perspective, Projection::Orthographic] {
                for (direction, up) in views {
                    let options = RenderOptions {
                        width: 768,
                        height: 576,
                        camera: fit_options(direction, up, projection).camera,
                        label: Some("V".into()),
                        axes: true,
                        scale_bar: true,
                        ..RenderOptions::default()
                    };
                    let prepared = prepare_view(&scene, &options).expect("canonical view");
                    let envelope = projected_envelope(
                        &mut UniquePositions::new(&scene),
                        &options,
                        prepared.camera,
                        options.width,
                        options.height,
                    )
                    .expect("finite envelope");
                    for rect in [
                        prepared.layout.label,
                        prepared.layout.scale,
                        prepared.layout.axes,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        assert!(!intersects(envelope, rect, prepared.layout.guard as f32));
                    }
                }
            }
        }
    }

    #[test]
    fn scale_uses_subject_center_for_each_projection() {
        let mut state = camera(Vec3::NEG_Z);
        state.projection = Mat4::IDENTITY;
        assert_eq!(
            meters_per_pixel(
                state,
                &RenderOptions {
                    width: 200,
                    height: 200,
                    camera:
                        fit_options([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], Projection::Orthographic,)
                            .camera,
                    ..RenderOptions::default()
                }
            )
            .expect("orthographic scale"),
            0.01
        );
        assert_eq!(
            meters_per_pixel(
                state,
                &RenderOptions {
                    width: 200,
                    height: 200,
                    camera: fit_options([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], Projection::Perspective,)
                        .camera,
                    ..RenderOptions::default()
                }
            )
            .expect("perspective scale"),
            0.04
        );
    }

    #[test]
    fn scale_copy_and_font_fit_are_projection_specific() {
        for (width, height) in [(192, 192), (800, 800), (4096, 4096)] {
            for projection in [Projection::Orthographic, Projection::Perspective] {
                let prepared = prepare_view(
                    &scene(),
                    &RenderOptions {
                        width,
                        height,
                        camera: fit_options([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], projection).camera,
                        scale_bar: true,
                        ..RenderOptions::default()
                    },
                )
                .expect("scale overlay");
                let label = prepared.scale_label.as_deref().expect("scale label");
                let font = prepared.scale_font_px.expect("scale font");
                let rect = prepared.layout.scale.expect("scale rect");
                assert_eq!(
                    label.ends_with(" @ center"),
                    projection == Projection::Perspective
                );
                assert!(font >= 7.0);
                assert!(measure_text(label, font) <= rect.width as f32 * 0.8 + 0.01);
            }
        }
    }

    #[test]
    fn subject_center_scale_tracks_world_size_linearly() {
        for projection in [Projection::Perspective, Projection::Orthographic] {
            let options = fit_options([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], projection);
            let small = meters_per_pixel(camera_state(&scaled_scene(1.0), &options), &options)
                .expect("small scene scale");
            let large = meters_per_pixel(camera_state(&scaled_scene(2.0), &options), &options)
                .expect("large scene scale");
            assert!((large / small - 2.0).abs() < 1e-5);
        }
    }

    #[test]
    fn text_and_shapes_are_deterministic_and_bounded() {
        let mut first = Rendered {
            rgba: [220, 220, 220, 255].repeat(256 * 256),
            width: 256,
            height: 256,
        };
        let mut second = Rendered {
            rgba: first.rgba.clone(),
            width: 256,
            height: 256,
        };
        let before = first.rgba.clone();
        let mut scratch = Vec::new();
        let rect = Rect {
            x: 8,
            y: 8,
            width: 150,
            height: 32,
        };
        for rendered in [&mut first, &mut second] {
            draw_chip(rendered, &mut scratch, rect, 7.0);
            draw_text(
                rendered,
                &mut scratch,
                "Front — −Z",
                Vec2::new(16.0, 29.0),
                14.0,
                BLACK,
            );
        }
        assert_eq!(first.rgba, second.rgba);
        assert_ne!(first.rgba, before);
        let mut text = Rendered {
            rgba: vec![0; 96 * 32 * 4],
            width: 96,
            height: 32,
        };
        draw_text(
            &mut text,
            &mut scratch,
            "A—µ",
            Vec2::new(4.0, 22.0),
            14.0,
            BLACK,
        );
        assert!(
            text.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 0 && pixel[3] < 255)
        );
        assert_eq!(hash(&first.rgba), 2_172_587_291_750_748_294);
        for y in 40..256 {
            let start = y * 256 * 4;
            assert_eq!(
                &first.rgba[start..start + 256 * 4],
                &before[start..start + 256 * 4]
            );
        }
    }

    #[test]
    fn overlay_edge_cases_are_bounded_and_rejected() {
        assert!(measure_layout(&RenderOptions::default(), Some(&"W".repeat(200))).is_err());
        assert!(
            measure_layout(
                &RenderOptions {
                    width: 16,
                    height: 16,
                    axes: true,
                    scale_bar: true,
                    ..Default::default()
                },
                None,
            )
            .is_err()
        );
        assert!(
            prepare_view(
                &scene(),
                &RenderOptions {
                    width: 16,
                    height: 16,
                    scale_bar: true,
                    camera: RenderCamera::Fixed {
                        position: [4.0, 3.0, 2.0],
                        target: [0.0; 3],
                        up: [0.0, 1.0, 0.0],
                        projection: CameraProjection::Perspective {
                            vertical_field_of_view_deg: 45.0,
                            zoom: 1.0,
                        },
                        clipping: None,
                    },
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert_eq!(text_bounds("", 12.0), (Vec2::ZERO, Vec2::ZERO));
        assert_eq!(text_bounds(" ", 12.0).1.y, 0.0);
        assert!(ratio(1.0, 0.0) == 1.0);

        let zero_camera = CameraState {
            projection: Mat4::ZERO,
            view: Mat4::IDENTITY,
            forward: Vec3::NEG_Z,
            target_depth: 0.0,
        };
        let empty_scene = Scene {
            meshes: Vec::new(),
            instances: Vec::new(),
            topology_diagnostics: Vec::new(),
            texture_pixels: vec![u32::MAX],
            bounds: None,
            implicit: None,
        };
        let options = RenderOptions::default();
        assert!(
            projected_envelope(
                &mut UniquePositions::new(&empty_scene),
                &options,
                zero_camera,
                100,
                100
            )
            .is_err()
        );
        assert!(
            projected_envelope(
                &mut UniquePositions::new(&scene()),
                &options,
                zero_camera,
                100,
                100
            )
            .is_err()
        );
        let overflow_camera = CameraState {
            projection: Mat4::from_cols(
                Vec4::new(f32::MAX, 0.0, 0.0, 0.0),
                Vec4::Y,
                Vec4::Z,
                Vec4::new(0.0, 0.0, 0.0, f32::MIN_POSITIVE * 2.0),
            ),
            ..zero_camera
        };
        assert!(
            projected_envelope(
                &mut UniquePositions::new(&scene()),
                &options,
                overflow_camera,
                100,
                100
            )
            .is_err()
        );
        assert!(
            meters_per_pixel(
                zero_camera,
                &RenderOptions {
                    camera:
                        fit_options([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], Projection::Orthographic,)
                            .camera,
                    ..Default::default()
                }
            )
            .is_err()
        );
        let obstructed = OverlayLayout {
            label: Some(Rect {
                x: 0,
                y: 0,
                width: 768,
                height: 432,
            }),
            scale: None,
            axes: None,
            inset: 1,
            guard: 2,
            font_px: 12.0,
        };
        assert!(
            overlay_safe_camera(
                &mut UniquePositions::new(&scene()),
                &RenderOptions::default(),
                camera_state(&scene(), &RenderOptions::default()),
                &obstructed,
            )
            .is_err()
        );
        assert!(
            overlay_safe_camera(
                &mut UniquePositions::new(&scene()),
                &RenderOptions::default(),
                zero_camera,
                &obstructed
            )
            .is_err()
        );

        let mut rendered = Rendered {
            rgba: vec![0; 16 * 16 * 4],
            width: 16,
            height: 16,
        };
        let mut scratch = Vec::new();
        draw_text(
            &mut rendered,
            &mut scratch,
            "A",
            Vec2::splat(-100.0),
            12.0,
            BLACK,
        );
        draw_circle(&mut rendered, &mut scratch, Vec2::splat(-100.0), 2.0, BLACK);
        draw_segment(
            &mut rendered,
            &mut scratch,
            Vec2::splat(-100.0),
            Vec2::splat(-90.0),
            1.0,
            BLACK,
        );
        draw_triangle(
            &mut rendered,
            &mut scratch,
            Vec2::splat(-100.0),
            Vec2::new(-90.0, -100.0),
            Vec2::new(-100.0, -90.0),
            BLACK,
        );
        draw_segment(
            &mut rendered,
            &mut scratch,
            Vec2::splat(8.0),
            Vec2::splat(8.0),
            2.0,
            BLACK,
        );
        composite_coverage(
            &mut rendered,
            &[255],
            Rect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            [0, 0, 0, 0],
        );

        let origin = aligned_axis_label_origin(
            Rect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
            [Vec2::X, Vec2::NEG_X],
            "+Z",
        );
        assert!(origin.is_finite());

        let prepared = PreparedView {
            camera: zero_camera,
            axes: AXES,
            layout: OverlayLayout {
                label: None,
                scale: None,
                axes: None,
                inset: 1,
                guard: 2,
                font_px: 12.0,
            },
            alignment: None,
            label: None,
            scale_width_px: None,
            scale_label: None,
            scale_font_px: None,
            projection: Projection::Orthographic,
        };
        draw_axes(
            &mut rendered,
            &mut scratch,
            Rect {
                x: 0,
                y: 0,
                width: 16,
                height: 16,
            },
            &prepared,
        );
    }
}
