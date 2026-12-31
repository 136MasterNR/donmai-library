//! Keeps thin lines even at fractional display scales. At 125% a 1 point line is 1.25 pixels wide and lands
//! across pixel edges differently from place to place, so some look thick and faint and others thin. Just
//! before each frame is drawn, the edges of boxes and straight lines are moved onto whole pixels, and line
//! widths made a whole number of them.
//!
//! A box's fill and border are also drawn one after the other. egui blends the border's colour into the soft
//! edge of the fill as well, and with edges exactly on pixels that paints some sides of a border twice and
//! others once, so one side looks dimmer than the next.
use eframe::egui::{self, epaint::Shape, Color32, LayerId, Pos2, Rect, Stroke};

pub fn install(ctx: &egui::Context) {
    ctx.on_end_pass("pixel grid", std::sync::Arc::new(snap_frame));
}

fn snap_frame(ctx: &egui::Context) {
    let scale = ctx.pixels_per_point();
    // At whole scales, whole-point lines are already even.
    if (scale - scale.round()).abs() < 0.01 { return; }
    let mut layers: Vec<LayerId> = ctx.memory(|m| m.areas().visible_layer_ids()).into_iter().collect();
    layers.push(LayerId::background());
    ctx.graphics_mut(|graphics| {
        for layer in layers {
            let Some(list) = graphics.get_mut(layer) else { continue };
            // The list cannot be changed in place, so it is made again in the same order.
            let old = std::mem::take(list);
            for clipped in old.all_entries() {
                let mut shape = clipped.shape.clone();
                snap(&mut shape, scale);
                list.add(clipped.clip_rect, shape);
            }
        }
    });
}

/// A width of at least one pixel, in whole pixels; nothing stays nothing.
fn whole(width: f32, scale: f32) -> f32 {
    if width <= 0.0 { width } else { (width * scale).round().max(1.0) / scale }
}

fn snap(shape: &mut Shape, scale: f32) {
    let edge = |v: f32| (v * scale).round() / scale;
    match shape {
        Shape::Vec(shapes) => shapes.iter_mut().for_each(|s| snap(s, scale)),
        // Shadows and other blurred boxes have no edge to sharpen.
        Shape::Rect(r) if r.blur_width == 0.0 => {
            let size = r.rect.size();
            r.rect.min = Pos2::new(edge(r.rect.min.x), edge(r.rect.min.y));
            r.rect.max = Pos2::new(edge(r.rect.max.x), edge(r.rect.max.y));
            // A hairline must not round away.
            if size.x > 0.0 && r.rect.width() <= 0.0 { r.rect.max.x = r.rect.min.x + 1.0 / scale; }
            if size.y > 0.0 && r.rect.height() <= 0.0 { r.rect.max.y = r.rect.min.y + 1.0 / scale; }
            r.stroke.width = whole(r.stroke.width, scale);
        }
        Shape::LineSegment { points, stroke } => {
            let level = (points[0].y - points[1].y).abs() < 0.01;
            let upright = (points[0].x - points[1].x).abs() < 0.01;
            if !level && !upright { return; }
            stroke.width = whole(stroke.width, scale);
            // An odd number of pixels is centred on a pixel, an even number on the edge between two.
            let half = if (stroke.width * scale).round() as i32 % 2 == 1 { 0.5 } else { 0.0 };
            let across = |v: f32| ((v * scale - half).round() + half) / scale;
            for p in points.iter_mut() {
                if level { *p = Pos2::new(edge(p.x), across(p.y)); } else { *p = Pos2::new(across(p.x), edge(p.y)); }
            }
        }
        _ => {}
    }
    split(shape);
}

/// A filled and bordered box as two boxes: the fill alone, then the border alone.
fn split(shape: &mut Shape) {
    let Shape::Rect(r) = shape else { return };
    if r.blur_width != 0.0 || r.fill == Color32::TRANSPARENT || r.stroke.width <= 0.0 || r.stroke.color == Color32::TRANSPARENT { return; }
    let mut border = r.clone();
    (border.fill, border.fill_texture_id, border.uv) = (Color32::TRANSPARENT, Default::default(), Rect::ZERO);
    let mut fill = r.clone();
    fill.stroke = Stroke::NONE;
    *shape = Shape::Vec(vec![Shape::Rect(fill), Shape::Rect(border)]);
}
