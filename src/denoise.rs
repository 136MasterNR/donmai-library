//! The shader that draws the viewer's pictures, videos and ugoiras. It keeps enlarged pixels sharp (or, if
//! asked, smooth) and anti-aliases: shrunk pictures are averaged, and stair-stepped lines are smoothed along their own
//! direction. The denoiser, which can be turned off, is in the spirit of Anime4K's Model A (restore, then
//! upscale), written by hand. It all runs as the picture is drawn, so it works at the
//! resolution on screen, costs no CPU time and never changes a file.
//!
//! A second, small shader draws the mosaic tiles, which are mostly shrunk pictures, anti-aliased.
//! Anti-aliasing can be turned off in Settings, for the tiles and the viewer alike.
use super::*;
use eframe::{egui_glow, glow};
use glow::HasContext as _;
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub struct Denoise {
    pub on: bool,
    /// Enlarged pixels are drawn with hard edges, not blurred into each other.
    pub sharp: bool,
    /// Anti-aliasing of the tiles and the viewer.
    pub smooth: bool,
    /// The tiles' shader, like `gpu`.
    tiles: Arc<OnceLock<Option<Gpu>>>,
    /// When a hotkey was last pressed, with what its message says and whether it switched on.
    toggled: Option<(f64, &'static str, bool)>,
    /// Built on first use. Empty inside if this graphics card could not build it.
    gpu: Arc<OnceLock<Option<Gpu>>>,
}

#[derive(Clone)]
struct Gpu {
    program: glow::Program,
    vao: Option<glow::VertexArray>,
    triangle: glow::Buffer,
    image: Option<glow::UniformLocation>,
    size: Option<glow::UniformLocation>,
    area: Option<glow::UniformLocation>,
    denoise: Option<glow::UniformLocation>,
    sharp: Option<glow::UniformLocation>,
    smooth: Option<glow::UniformLocation>,
    local: Option<glow::UniformLocation>,
    tile: Option<glow::UniformLocation>,
    radius: Option<glow::UniformLocation>,
    ppp: Option<glow::UniformLocation>,
}

impl Denoise {
    pub fn new(on: bool, sharp: bool, smooth: bool) -> Self { Denoise { on, sharp, smooth, ..Default::default() } }

    /// D turns the denoiser on or off, P switches between sharp and smooth pixels, and a short message over
    /// the picture says which.
    pub fn hotkey(&mut self, ui: &Ui, stage: Rect) {
        const SHOWN: f64 = 1.4;
        let ctx = ui.ctx();
        let now = ctx.input(|i| i.time);
        // Not while typing a tag or a note.
        if !ctx.wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::D)) {
            self.on = !self.on;
            self.toggled = Some((now, if self.on { "Denoiser on" } else { "Denoiser off" }, self.on));
            let _ = save_config(serde_json::json!({ "denoise": self.on }));
        }
        if !ctx.wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::P)) {
            self.sharp = !self.sharp;
            self.toggled = Some((now, if self.sharp { "Sharp pixels" } else { "Smooth pixels" }, self.sharp));
            let _ = save_config(serde_json::json!({ "sharp_pixels": self.sharp }));
        }
        let Some((at, text, lit)) = self.toggled else { return };
        if now - at >= SHOWN { self.toggled = None; return; }
        // Fades out over the last part of its time.
        let seen = ((SHOWN - (now - at)) / 0.3).min(1.0) as f32;
        let mut painter = ui.painter().clone();
        painter.multiply_opacity(seen);
        let galley = painter.layout_no_wrap(text.to_string(), FontId::proportional(15.0), Color32::WHITE);
        let pill = Rect::from_center_size(pos2(stage.center().x, stage.top() + 56.0), galley.size() + vec2(48.0, 18.0));
        painter.rect_filled(pill, pill.height() / 2.0, Color32::from_black_alpha(205));
        painter.circle_filled(pos2(pill.left() + 17.0, pill.center().y), 4.0, if lit { ACCENT } else { MUTED });
        painter.galley(pos2(pill.left() + 30.0, pill.center().y - galley.size().y / 2.0), galley, Color32::WHITE);
        ctx.request_repaint();
    }

    /// Draws `texture` over `at`, anti-aliased, and denoised if the denoiser is on.
    /// `None` if the shader is unusable, and the picture should be drawn as usual.
    pub fn shape(&self, ctx: &egui::Context, texture: egui::load::SizedTexture, at: Rect, stage: Rect, flip: bool) -> Option<egui::Shape> {
        if matches!(self.gpu.get(), Some(None)) { return None; }
        // Only the part on screen is drawn: a zoomed picture can be far larger than the window.
        let seen = at.intersect(stage);
        let (gpu, ctx, on, sharp, smooth) = (self.gpu.clone(), ctx.clone(), self.on, self.sharp, self.smooth);
        let callback = egui_glow::CallbackFn::new(move |info, painter| {
            let gl = painter.gl();
            let built = gpu.get_or_init(|| match unsafe { build(gl, FRAGMENT) } {
                Ok(g) => Some(g),
                Err(e) => { eprintln!("Viewer shader unavailable: {e}"); ctx.request_repaint(); None }
            });
            let (Some(g), Some(image)) = (built, painter.texture(texture.id)) else { return };
            // Where the viewport lies on the picture, from 0 to 1.
            let v = info.viewport_in_pixels();
            let ppp = info.pixels_per_point;
            let x = (v.left_px as f32 / ppp - at.min.x) / at.width();
            let mut y = (v.top_px as f32 / ppp - at.min.y) / at.height();
            let w = v.width_px as f32 / ppp / at.width();
            let mut h = v.height_px as f32 / ppp / at.height();
            if flip { (y, h) = (1.0 - y, -h); }
            unsafe {
                bind(gl, g, image);
                gl.uniform_2_f32(g.size.as_ref(), texture.size.x, texture.size.y);
                gl.uniform_4_f32(g.area.as_ref(), x, y, w, h);
                gl.uniform_1_f32(g.denoise.as_ref(), if on { 1.0 } else { 0.0 });
                gl.uniform_1_f32(g.sharp.as_ref(), if sharp { 1.0 } else { 0.0 });
                gl.uniform_1_f32(g.smooth.as_ref(), if smooth { 1.0 } else { 0.0 });
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                // egui puts its own state back after this.
                if g.vao.is_some() { gl.bind_vertex_array(None); }
            }
        });
        Some(egui::Shape::Callback(egui::PaintCallback { rect: seen, callback: Arc::new(callback) }))
    }

    /// Paints the part `uv` of a picture over the tile `r`, with its rounded corners: anti-aliased if that
    /// is on, else (and while the picture is still loading) as egui draws it.
    pub fn tile(&self, ui: &Ui, image: egui::Image<'_>, uv: Rect, r: Rect) {
        const RADIUS: f32 = 10.0;
        if self.smooth && !matches!(self.tiles.get(), Some(None)) {
            if let Ok(egui::load::TexturePoll::Ready { texture }) = image.load_for_size(ui.ctx(), r.size()) {
                let (gpu, ctx) = (self.tiles.clone(), ui.ctx().clone());
                let callback = egui_glow::CallbackFn::new(move |info, painter| {
                    let gl = painter.gl();
                    let built = gpu.get_or_init(|| match unsafe { build(gl, TILE) } {
                        Ok(g) => Some(g),
                        Err(e) => { eprintln!("Tile shader unavailable: {e}"); ctx.request_repaint(); None }
                    });
                    let (Some(g), Some(name)) = (built, painter.texture(texture.id)) else { return };
                    // Where the viewport lies on the tile: it is cut off at the window's edges.
                    let v = info.viewport_in_pixels();
                    let ppp = info.pixels_per_point;
                    let (x, y) = (v.left_px as f32 / ppp - r.min.x, v.top_px as f32 / ppp - r.min.y);
                    let (w, h) = (v.width_px as f32 / ppp, v.height_px as f32 / ppp);
                    unsafe {
                        bind(gl, g, name);
                        gl.uniform_2_f32(g.size.as_ref(), texture.size.x, texture.size.y);
                        gl.uniform_4_f32(g.area.as_ref(), uv.min.x + x / r.width() * uv.width(), uv.min.y + y / r.height() * uv.height(),
                            w / r.width() * uv.width(), h / r.height() * uv.height());
                        gl.uniform_4_f32(g.local.as_ref(), x, y, w, h);
                        gl.uniform_2_f32(g.tile.as_ref(), r.width(), r.height());
                        gl.uniform_1_f32(g.radius.as_ref(), RADIUS);
                        gl.uniform_1_f32(g.ppp.as_ref(), ppp);
                        gl.draw_arrays(glow::TRIANGLES, 0, 3);
                        if g.vao.is_some() { gl.bind_vertex_array(None); }
                    }
                });
                ui.painter().add(egui::Shape::Callback(egui::PaintCallback { rect: r, callback: Arc::new(callback) }));
                return;
            }
        }
        image.uv(uv).rounding(RADIUS).paint_at(ui, r);
    }
}

/// Makes a shader ready to draw its one triangle from `image`.
unsafe fn bind(gl: &glow::Context, g: &Gpu, image: glow::Texture) {
    gl.use_program(Some(g.program));
    if g.vao.is_some() { gl.bind_vertex_array(g.vao); }
    gl.bind_buffer(glow::ARRAY_BUFFER, Some(g.triangle));
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 0, 0);
    gl.active_texture(glow::TEXTURE0);
    gl.bind_texture(glow::TEXTURE_2D, Some(image));
    gl.uniform_1_i32(g.image.as_ref(), 0);
}

unsafe fn build(gl: &glow::Context, fragment: &str) -> Result<Gpu, String> {
    let version = egui_glow::ShaderVersion::get(gl);
    let new = version.is_new_shader_interface();
    // The same test egui uses to choose sRGB textures, which read back as linear light.
    let srgb = matches!(version, egui_glow::ShaderVersion::Es300) || gl.supported_extensions().iter().any(|e| e.contains("sRGB"));
    let head = format!("{}#define NEW {}\n#define SRGB {}\n", version.version_declaration(), u8::from(new), u8::from(srgb));
    let program = gl.create_program()?;
    let mut shaders = vec![];
    for (kind, body) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, fragment)] {
        let shader = gl.create_shader(kind)?;
        gl.shader_source(shader, &format!("{head}{body}"));
        gl.compile_shader(shader);
        if !gl.get_shader_compile_status(shader) { return Err(gl.get_shader_info_log(shader)); }
        gl.attach_shader(program, shader);
        shaders.push(shader);
    }
    gl.bind_attrib_location(program, 0, "a_pos");
    gl.link_program(program);
    if !gl.get_program_link_status(program) { return Err(gl.get_program_info_log(program)); }
    for shader in shaders { gl.detach_shader(program, shader); gl.delete_shader(shader); }

    // Old OpenGL has no vertex arrays, and does not need one.
    let vao = if new { Some(gl.create_vertex_array()?) } else { None };
    // One triangle that covers the whole viewport.
    let corners: Vec<u8> = [-1.0_f32, -1.0, 3.0, -1.0, -1.0, 3.0].iter().flat_map(|f| f.to_ne_bytes()).collect();
    let triangle = gl.create_buffer()?;
    gl.bind_buffer(glow::ARRAY_BUFFER, Some(triangle));
    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &corners, glow::STATIC_DRAW);
    let at = |name| gl.get_uniform_location(program, name);
    Ok(Gpu { program, vao, triangle, image: at("u_image"), size: at("u_size"), area: at("u_area"), denoise: at("u_denoise"), sharp: at("u_sharp"), smooth: at("u_smooth"),
        local: at("u_local"), tile: at("u_tile"), radius: at("u_radius"), ppp: at("u_ppp") })
}

const VERTEX: &str = r#"
#if NEW
in vec2 a_pos;
out vec2 v_pos;
#else
attribute vec2 a_pos;
varying vec2 v_pos;
#endif
void main() {
    // 0,0 at the top left of the viewport.
    v_pos = vec2(a_pos.x + 1.0, 1.0 - a_pos.y) * 0.5;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

const FRAGMENT: &str = r#"
#ifdef GL_ES
precision highp float;
#endif
#if NEW
in vec2 v_pos;
out vec4 color;
#define texture2D texture
#else
varying vec2 v_pos;
#define color gl_FragColor
#endif

uniform sampler2D u_image;
uniform vec2 u_size;      // picture, in texels
uniform vec4 u_area;      // part of the picture in the viewport: x, y, width, height
uniform float u_denoise;  // 1 with the denoiser on, 0 with it off
uniform float u_sharp;    // 1 for hard-edged enlarged pixels, 0 for ordinary blurry ones
uniform float u_smooth;   // 1 with anti-aliasing on, 0 with it off

vec2 g_ratio;             // texels per screen pixel

const vec3 LUMA = vec3(0.299, 0.587, 0.114);

vec4 fetch(vec2 uv) {
    // Sharp pixels: an enlarged texel is one flat colour, blended with the next only across the one
    // screen pixel where they meet. At 1x and below this is ordinary bilinear filtering.
    if (u_sharp > 0.5) {
        vec2 at = uv * u_size;
        vec2 corner = floor(at + 0.5);
        uv = (corner + clamp((at - corner) / clamp(g_ratio, 0.0001, 1.0), -0.5, 0.5)) / u_size;
    }
    vec4 c = texture2D(u_image, uv);
#if SRGB
    vec3 low = c.rgb * 12.92;
    vec3 high = 1.055 * pow(c.rgb, vec3(1.0 / 2.4)) - 0.055;
    c.rgb = mix(high, low, vec3(lessThan(c.rgb, vec3(0.0031308))));
#endif
    return c;
}

float luma(vec2 uv) { return dot(fetch(uv).rgb, LUMA); }

// How steep the picture is here.
float edge(vec2 uv, vec2 dx, vec2 dy) {
    return length(vec2(luma(uv + dx) - luma(uv - dx), luma(uv + dy) - luma(uv - dy)));
}

// The average of everything one screen pixel covers, for a shrunk picture. Without it most texels
// are skipped, and lines break up into hard, shimmering dots. `ratio` is texels per screen pixel.
vec4 shrunk(vec2 uv, vec2 pixel, vec2 ratio) {
    // One tap per texel across, up to 8; each is bilinear, so this covers shrinking up to 16 times.
    vec2 taps = clamp(ceil(ratio), 1.0, 8.0);
    vec4 sum = vec4(0.0);
    for (int j = 0; j < 8; j++) {
        if (float(j) >= taps.y) break;
        for (int i = 0; i < 8; i++) {
            if (float(i) >= taps.x) break;
            sum += fetch(uv + ((vec2(float(i), float(j)) + 0.5) / taps - 0.5) * pixel);
        }
    }
    return sum / (taps.x * taps.y);
}

void main() {
    vec2 uv = u_area.xy + v_pos * u_area.zw;
    vec2 texel = 1.0 / u_size;
    vec2 pixel = abs(fwidth(uv));
    // Shrunk pictures are averaged instead: that removes noise by itself, and sharpening or
    // restoring lines there would only bring the jagged edges back. Faded in from 1x to 1.5x.
    vec2 ratio = pixel * u_size;
    g_ratio = ratio;
    // Line smoothing is for pictures near their own size. It fades out between 1x and 2x
    // enlargement, so that pixel art is left exactly as drawn.
    float lines = smoothstep(0.5, 1.0, max(ratio.x, ratio.y)) * u_smooth;
    float far = smoothstep(1.0, 1.5, max(ratio.x, ratio.y));
    vec4 averaged = vec4(0.0);
    // With anti-aliasing off a shrunk picture is sampled once, and still not denoised.
    if (far > 0.0) averaged = u_smooth > 0.5 ? shrunk(uv, pixel, ratio) : fetch(uv);
    if (far >= 1.0) {
        color = averaged;
        return;
    }
    // Enlarged past that and not denoising, there is nothing more to do.
    if (u_denoise < 0.5 && lines <= 0.0) {
        color = fetch(uv);
        return;
    }
    // When the picture is shrunk, neighbours are a screen pixel apart instead of a texel.
    vec2 spacing = max(texel, pixel);
    vec2 dx = vec2(spacing.x, 0.0), dy = vec2(0.0, spacing.y);

    // Line restoration: sample away from the middle of an edge, so that soft lines tighten.
    vec2 push = vec2(edge(uv + dx, dx, dy) - edge(uv - dx, dx, dy),
                     edge(uv + dy, dx, dy) - edge(uv - dy, dx, dy));
    vec2 p = uv - clamp(push * 0.6, -0.5, 0.5) * spacing * u_denoise;

    // Denoise: a bilateral filter.
    const float range = 0.04;
    const float sigma = 0.9;

    vec4 centre = fetch(p);
    vec2 half_step = spacing * 0.5;
    vec3 soft = 0.25 * (fetch(p + half_step).rgb + fetch(p - half_step).rgb
        + fetch(p + vec2(half_step.x, -half_step.y)).rgb + fetch(p + vec2(-half_step.x, half_step.y)).rgb);
    // Compare against a calmer centre, but never so far from it that a thin line is lost.
    vec3 guide = centre.rgb + clamp(soft - centre.rgb, -range, range);

    vec4 sum = vec4(0.0), plain = vec4(0.0);
    float weights = 0.0, plains = 0.0;
    vec3 low = centre.rgb, high = centre.rgb;
    float lumas[25];   // the brightness of each sample, row by row, for anti-aliasing
    for (int j = -2; j <= 2; j++) {
        for (int i = -2; i <= 2; i++) {
            vec2 o = vec2(float(i), float(j));
            vec4 s = fetch(p + o * spacing);
            lumas[(j + 2) * 5 + (i + 2)] = dot(s.rgb, LUMA);
            float near = exp(-dot(o, o) / (2.0 * sigma * sigma));
            vec3 d = s.rgb - guide;
            float y = dot(d, LUMA);
            vec3 chroma = d - y;
            // Colour noise from compression is forgiven more readily than changes in brightness.
            float w = near * exp(-(y * y + 0.4 * dot(chroma, chroma)) / (2.0 * range * range));
            sum += s * w;
            weights += w;
            if (max(abs(o.x), abs(o.y)) <= 1.0) {
                plain += s * near;
                plains += near;
                low = min(low, s.rgb);
                high = max(high, s.rgb);
            }
        }
    }
    vec4 clean = sum / max(weights, 1e-5);
    // Bring back crispness, clamped to the neighbourhood so that no halos appear.
    vec3 sharp = clean.rgb + (clean.rgb - plain.rgb / plains) * 0.5;
    vec3 result = clamp(sharp, low, high);
    // With the denoiser off the picture's own colour goes on to the anti-aliasing.
    if (u_denoise < 0.5) { result = centre.rgb; clean.a = centre.a; }

    // Anti-aliasing: find which way the edge runs, then blend along it and never across it.
    // The slopes around this pixel are pooled (a structure tensor), so that the middle of a thin
    // line, which has no slope of its own, still knows the line's direction.
    float xx = 0.0, yy = 0.0, xy = 0.0;
    for (int j = 1; j <= 3; j++) {
        for (int i = 1; i <= 3; i++) {
            int k = j * 5 + i;
            float gx = (lumas[k - 4] + 2.0 * lumas[k + 1] + lumas[k + 6]
                      - lumas[k - 6] - 2.0 * lumas[k - 1] - lumas[k + 4]) / 8.0;
            float gy = (lumas[k + 4] + 2.0 * lumas[k + 5] + lumas[k + 6]
                      - lumas[k - 6] - 2.0 * lumas[k - 5] - lumas[k - 4]) / 8.0;
            xx += gx * gx / 9.0;
            yy += gy * gy / 9.0;
            xy += gx * gy / 9.0;
        }
    }
    float total = xx + yy;
    float apart = sqrt((xx - yy) * (xx - yy) + 4.0 * xy * xy);
    // Only clear edges with one direction: flat areas, texture and corners are left alone.
    float amount = smoothstep(0.03, 0.12, sqrt(0.5 * (total + apart))) * apart / max(total, 1e-6) * lines;
    if (amount > 0.01) {
        float across = 0.5 * atan(2.0 * xy, xx - yy);
        vec2 along = vec2(-sin(across), cos(across)) * spacing;
        vec3 smoothed = 0.2 * result
            + 0.25 * (fetch(p + along * 0.75).rgb + fetch(p - along * 0.75).rgb)
            + 0.15 * (fetch(p + along * 1.5).rgb + fetch(p - along * 1.5).rgb);
        result = mix(result, smoothed, amount * 0.8);
    }
    // Faint strokes, such as the lines of a blush: much of their difference is colour, which the
    // filter above forgives as noise. A stroke differs from both sides in one direction and hardly
    // at all along itself, which sets it apart from a speck. Two widths are tried.
    vec3 middle = fetch(uv).rgb;
    float stroke = 0.0, contrast = 0.0;
    for (int w = 1; w <= 2; w++) {
        float most = 0.0, least = 10.0;
        for (int d = 0; d < 4; d++) {
            vec2 way = d == 0 ? vec2(1.0, 0.0) : d == 1 ? vec2(0.0, 1.0) : d == 2 ? vec2(0.7, 0.7) : vec2(0.7, -0.7);
            vec2 step_to = way * spacing * (1.5 * float(w));
            vec3 one = middle - fetch(uv + step_to).rgb, two = middle - fetch(uv - step_to).rgb;
            float both = dot(one, two) > 0.0 ? min(length(one), length(two)) : 0.0;
            most = max(most, both);
            least = min(least, both);
            contrast = max(contrast, abs(dot(one + two, LUMA)) * 0.5);
        }
        stroke = max(stroke, most - least);
    }
    // Strong line art is left to the anti-aliasing above; this is for the faint ones.
    float faint = smoothstep(0.035, 0.09, stroke) * (1.0 - smoothstep(0.3, 0.45, contrast));
    if (faint > 0.0 && u_denoise > 0.5) {
        vec3 drawn = middle + (middle - plain.rgb / plains) * 0.35;
        result = mix(result, clamp(drawn, min(low, middle), max(high, middle)), faint);
    }

    // Highlights: eye glints, hair shine, sparkles. A spot clearly brighter than what surrounds it is
    // detail, not noise, but the steps above would soften and dim it, so the picture's own pixel
    // (not moved by line restoration) takes over there, a little sharpened.
    float around = 0.0;
    for (int k = 0; k < 25; k++) around += lumas[k] / 25.0;
    vec3 own = fetch(uv).rgb;
    float lit = dot(own, LUMA);
    // Bright in itself, and standing out: flat light areas are still denoised.
    float spot = smoothstep(0.45, 0.7, lit) * smoothstep(0.04, 0.14, lit - around);
    if (spot > 0.0 && u_denoise > 0.5) {
        vec3 crisp = clamp(own + (own - plain.rgb / plains) * 0.35, low, max(high, own));
        // Never dimmer than it was.
        result = mix(result, max(crisp, own), spot);
    }
    color = mix(vec4(result, clean.a), averaged, far);
}
"#;

/// A mosaic tile: the average of everything each screen pixel covers, inside smooth rounded corners.
const TILE: &str = r#"
#ifdef GL_ES
precision highp float;
#endif
#if NEW
in vec2 v_pos;
out vec4 color;
#define texture2D texture
#else
varying vec2 v_pos;
#define color gl_FragColor
#endif

uniform sampler2D u_image;
uniform vec2 u_size;      // picture, in texels
uniform vec4 u_area;      // part of the picture in the viewport: x, y, width, height
uniform vec4 u_local;     // the viewport on the tile, in points: x, y, width, height
uniform vec2 u_tile;      // size of the tile, in points
uniform float u_radius;   // of the corners, in points
uniform float u_ppp;      // screen pixels per point

vec4 fetch(vec2 uv) {
    vec4 c = texture2D(u_image, uv);
#if SRGB
    vec3 low = c.rgb * 12.92;
    vec3 high = 1.055 * pow(c.rgb, vec3(1.0 / 2.4)) - 0.055;
    c.rgb = mix(high, low, vec3(lessThan(c.rgb, vec3(0.0031308))));
#endif
    return c;
}

void main() {
    vec2 uv = u_area.xy + v_pos * u_area.zw;
    vec2 pixel = abs(fwidth(uv));
    // One tap per texel across, up to 8. A little over 1 still counts as 1, so that nothing is softened.
    vec2 taps = clamp(ceil(pixel * u_size - 0.05), 1.0, 8.0);
    vec4 sum = vec4(0.0);
    for (int j = 0; j < 8; j++) {
        if (float(j) >= taps.y) break;
        for (int i = 0; i < 8; i++) {
            if (float(i) >= taps.x) break;
            sum += fetch(uv + ((vec2(float(i), float(j)) + 0.5) / taps - 0.5) * pixel);
        }
    }
    // Distance outside the rounded rectangle, in points.
    vec2 q = abs(u_local.xy + v_pos * u_local.zw - u_tile * 0.5) - (u_tile * 0.5 - u_radius);
    float outside = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - u_radius;
    // Colours are premultiplied by alpha, so one factor fades the edge.
    color = sum / (taps.x * taps.y) * clamp(0.5 - outside * u_ppp, 0.0, 1.0);
}
"#;
