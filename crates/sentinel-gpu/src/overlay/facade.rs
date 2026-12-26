//! The facade's 2D draw queue (`sentinel_plugin::facade::DrawCommand`),
//! consumed by the overlay's prepare/record seam after the title's frame
//! has been copied into the back buffer.
//!
//! Coordinates are virtual 1920x1080 (`args`), scaled independently to the
//! observed output (`width`/`1920`, `height`/`1080`, as the managed flush
//! scales its transform). Kinds are the finalized transport codes
//! (`sentinel_plugin_abi::FacadeDrawKindV1`): text 1, rectangle 2, line 3,
//! marker 4. Per-kind `args`:
//!
//! - text: `[x, y, clip_x, clip_y, clip_w, clip_h, has_clip, _]`; the clip
//!   rectangle applies only when `args[6] != 0`;
//! - rectangle: `[x, y, width, height, ..]`;
//! - line: `[x1, y1, x2, y2, thickness, ..]` (thickness clamped to the
//!   contract's 64 virtual units);
//! - marker: `[x, y, diameter, ..]`, `x`/`y` the centre (diameter clamped
//!   to the contract's 512).
//!
//! Text with a `font_name` is rasterised in that face: each line
//! is drawn once with GDI TextOut at the requested size (points
//! converted at 96 DPI and scaled by the output, as the managed flush's
//! transform scales it; metrics therefore approximate WinForms
//! `TextRenderer.MeasureText`, which the managed measure path uses, up
//! to GDI hinting). If the named face is not installed, the command
//! draws nothing rather than silently falling back to another face. An
//! empty `font_name` selects the overlay's built-in glyph font (12 units
//! = one glyph cell: 18 device rows, 12 virtual units of advance per
//! narrow character, before the output scale), with `'\n'` starting a
//! new line 26 units (at font size 12) below the previous. The origin
//! is the top left of the first glyph cell/line.
//!
//! Rasterisation produces covered runs only: for each scanline, maximal
//! spans of covered pixels become one-row pictures, copied with the
//! existing `CopyTextureRegion` path. Pixels outside a run are never
//! written, so the title's pixels in glyph counters, between strokes
//! and around shapes survive; no whole-screen or bounding-box opaque
//! quad is ever uploaded. Bounds: at most [`MAX_COMMANDS`] commands are
//! consumed, at most [`MAX_RUNS_PER_FRAME`] runs are produced holding at
//! most [`MAX_UPLOAD_BYTES`] of raw pixel+alpha storage (enforced at
//! raster time, before the pitch-padded upload cap in `layout`), the
//! packed upload is at most [`MAX_UPLOAD_BYTES`], and outputs past
//! [`MAX_OUTPUT_DIMENSION`] / [`MAX_OUTPUT_PIXELS`] draw nothing; work
//! past a bound is dropped in order (the queue itself was already
//! drained by `take_draws`).
//!
//! Alpha, stated exactly: this seam has no blending stage —
//! `PreparedPanels::record` is `CopyTextureRegion`, which overwrites
//! the destination and ignores source alpha, on the direct present path
//! and on AMD's proxy path alike. There is therefore **no alpha
//! support**: a command whose ARGB alpha is not 255 draws nothing in
//! this consumer (the managed callback is expected to refuse such
//! commands with Unsupported before enqueue; a queued one is dropped
//! here rather than painted in a wrong colour). Opaque commands are
//! binary-thresholded at coverage >= 1/2, so every painted pixel
//! carries the command's exact RGB at alpha 255 and edge pixels below
//! the threshold are left untouched — no darkened AA fringe is ever
//! written. True blending exists in the tree (`planes`' premultiplied
//! pipeline) but needs render-target state, descriptors and SRV
//! textures at the copy-destination seam in the host/AMD paths; that
//! is outside this module's scope and is not faked here.

use sentinel_plugin::facade::DrawCommand;

use super::{CELL_W, GLYPH_H, Picture, font};

/// Draw-command kinds, the finalized transport codes.
pub(crate) const KIND_TEXT: u32 = 1;
pub(crate) const KIND_RECTANGLE: u32 = 2;
pub(crate) const KIND_LINE: u32 = 3;
pub(crate) const KIND_MARKER: u32 = 4;

/// The virtual space every `args` coordinate is expressed in.
const VIRTUAL_W: f32 = 1920.0;
const VIRTUAL_H: f32 = 1080.0;

/// Commands consumed per frame; the queue contract's own bound, applied
/// again here so a longer drained vec cannot make this seam work longer.
pub(crate) const MAX_COMMANDS: usize = 4096;
/// Covered runs produced per frame. Each run is one `CopyTextureRegion`.
pub(crate) const MAX_RUNS_PER_FRAME: usize = 16_384;
/// Packed upload bytes per frame, D3D12 pitch padding included.
pub(crate) const MAX_UPLOAD_BYTES: u64 = 32 * 1024 * 1024;
/// `D3D12_TEXTURE_DATA_PITCH_ALIGNMENT` (rows) and
/// `D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT` (footprint offsets); kept
/// here so the layout below stays pure of the copy module's D3D types.
const PITCH_ALIGN: u64 = 256;
const PLACEMENT_ALIGN: u64 = 512;
/// Largest output this seam rasterizes for. The host validates the
/// real back-buffer size, but a corrupt or absurd size must not turn
/// into unbounded scan / scratch allocation here: past these bounds
/// the frame draws nothing.
const MAX_OUTPUT_DIMENSION: u32 = 16384;
const MAX_OUTPUT_PIXELS: u64 = 64 * 1024 * 1024;
/// Text characters rasterised per command, the contract's own bound.
const MAX_TEXT_CHARS: usize = 4096;
/// Coverage-mask pixels one named-face text command may allocate.
const MAX_TEXT_MASK_PIXELS: u64 = 16 * 1024 * 1024;
/// Font size that maps to one glyph cell (18 rows, 12 units of advance).
const BASE_FONT_SIZE: f32 = 12.0;

/// Whether the shared facade queue holds draws. Cheap gate for
/// [`super::shown`]: the present does no other facade work without draws.
pub(crate) fn has_draws() -> bool {
    sentinel_plugin::facade::has_draws()
}

/// Drains the shared queue at the observed output size (updating the
/// resolution it reports) and rasterises the frame to covered runs.
pub(crate) fn take_frame(width: u32, height: u32) -> Vec<Run> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let commands = sentinel_plugin::facade::take_draws(width, height);
    raster_runs(&commands, width, height)
}

/// One covered scanline span: a one-row `picture` whose destination in
/// the output is `dest`.
pub(crate) struct Run {
    pub(crate) dest: [u32; 2],
    pub(crate) picture: Picture,
}

/// Where `picture` stands in the packed upload buffer: its byte offset
/// and its row pitch. Pure layout, so it can be tested without a device.
pub(crate) struct Placed {
    pub(crate) offset: u64,
    pub(crate) pitch: u64,
}

/// Packs `runs` at `texel_bytes` a texel, pitches aligned to
/// [`PITCH_ALIGN`] and footprint offsets to [`PLACEMENT_ALIGN`], stopping
/// before `cap_bytes` would be exceeded. Returns the placements (a
/// prefix of `runs`) and the total size including alignment padding.
pub(crate) fn layout(runs: &[Run], texel_bytes: usize, cap_bytes: u64) -> (Vec<Placed>, u64) {
    let mut placed = Vec::new();
    let mut next = 0u64;
    for run in runs {
        let pitch =
            (u64::from(run.picture.width) * texel_bytes as u64).next_multiple_of(PITCH_ALIGN);
        let size = pitch * u64::from(run.picture.height);
        let offset = next.next_multiple_of(PLACEMENT_ALIGN);
        if offset + size > cap_bytes {
            break;
        }
        placed.push(Placed { offset, pitch });
        next = offset + size;
    }
    (placed, next)
}

/// Rasterises every command in `commands` (at most [`MAX_COMMANDS`]) to
/// covered runs at the `width` x `height` output. Pure CPU work besides
/// the text face passing through GDI: no D3D device, no queue access.
/// Invalid, non-opaque (alpha other than 255 — unsupported at this
/// seam, see the module docs) and fully off-screen commands produce
/// nothing; painted pixels always carry the exact command RGB.
pub(crate) fn raster_runs(commands: &[DrawCommand], width: u32, height: u32) -> Vec<Run> {
    if width == 0
        || height == 0
        || width > MAX_OUTPUT_DIMENSION
        || height > MAX_OUTPUT_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_OUTPUT_PIXELS
    {
        return Vec::new();
    }
    let sx = width as f32 / VIRTUAL_W;
    let sy = height as f32 / VIRTUAL_H;
    let mut runs = Runs::default();
    for command in commands.iter().take(MAX_COMMANDS) {
        if runs.capped() {
            break;
        }
        // No blending at this seam: anything but fully opaque is
        // refused rather than mispainted (see the module docs).
        if command.argb >> 24 != 0xFF {
            continue;
        }
        let rgb = argb_rgb(command.argb);
        match command.kind {
            KIND_TEXT => text_runs(command, sx, sy, width, height, rgb, &mut runs),
            KIND_RECTANGLE => rect_runs(command, sx, sy, width, height, rgb, &mut runs),
            KIND_LINE => line_runs(command, sx, sy, width, height, rgb, &mut runs),
            KIND_MARKER => marker_runs(command, sx, sy, width, height, rgb, &mut runs),
            _ => {}
        }
    }
    runs.runs
}

fn argb_rgb(word: u32) -> [u8; 3] {
    [
        ((word >> 16) & 0xFF) as u8,
        ((word >> 8) & 0xFF) as u8,
        (word & 0xFF) as u8,
    ]
}

/// The runs collected for one frame, capped at [`MAX_RUNS_PER_FRAME`]
/// runs and at [`MAX_UPLOAD_BYTES`] of raw pixel+alpha storage: the
/// storage cap binds at raster time, before `layout`'s pitch-padded
/// upload cap ever sees the runs, so a frame of very wide runs cannot
/// allocate hundreds of mebibytes here first.
#[derive(Default)]
struct Runs {
    runs: Vec<Run>,
    raw_bytes: u64,
}

impl Runs {
    fn capped(&self) -> bool {
        self.runs.len() >= MAX_RUNS_PER_FRAME || self.raw_bytes >= MAX_UPLOAD_BYTES
    }

    fn push(&mut self, x: i64, y: i64, pixels: &[[u8; 3]], alpha: &[u8]) {
        if pixels.is_empty() || x < 0 || y < 0 || self.capped() {
            return;
        }
        debug_assert_eq!(pixels.len(), alpha.len());
        // RGB + alpha, 4 bytes a pixel; refusal seals the frame (in
        // order, like the layout cap) instead of skipping to a later,
        // smaller run.
        match cumulative_fits(self.raw_bytes, pixels.len() as u64 * 4, MAX_UPLOAD_BYTES) {
            Some(total) => self.raw_bytes = total,
            None => {
                self.raw_bytes = MAX_UPLOAD_BYTES;
                return;
            }
        }
        self.runs.push(Run {
            dest: [x as u32, y as u32],
            picture: Picture {
                width: pixels.len() as u32,
                height: 1,
                pixels: pixels.to_vec(),
                alpha: alpha.to_vec(),
            },
        });
    }
}

/// Accumulates one scanline at a time into [`Runs`]: a covered pixel
/// extends the current run, an uncovered one ends it. The scratch reuse
/// keeps a command's working set at one row, whatever its bounding box.
struct RowScan<'a> {
    runs: &'a mut Runs,
    start: i64,
    pixels: Vec<[u8; 3]>,
    alpha: Vec<u8>,
}

impl<'a> RowScan<'a> {
    fn new(runs: &'a mut Runs) -> Self {
        RowScan {
            runs,
            start: 0,
            pixels: Vec::new(),
            alpha: Vec::new(),
        }
    }

    /// Feeds one pixel of shape coverage, binary-thresholded at
    /// coverage >= 1/2: covered pixels carry the exact command colour
    /// at alpha 255, the rest are left alone (the copy path cannot
    /// blend, so a partial-coverage pixel must never be written).
    fn pixel(&mut self, x: i64, y: i64, coverage: f32, rgb: [u8; 3]) {
        if coverage < 0.5 {
            self.flush(y);
            return;
        }
        self.raw(x, y, rgb, 255);
    }

    /// Feeds one already-decided pixel (text masks, thresholded by
    /// their caller the same way).
    fn raw(&mut self, x: i64, y: i64, rgb: [u8; 3], alpha: u8) {
        if alpha == 0 {
            self.flush(y);
            return;
        }
        if self.pixels.is_empty() {
            self.start = x;
        } else if x != self.start + self.pixels.len() as i64 {
            // Not the next pixel in the row: the previous run has ended.
            self.flush(y);
            self.start = x;
        }
        self.pixels.push(rgb);
        self.alpha.push(alpha);
    }

    fn flush(&mut self, y: i64) {
        if !self.pixels.is_empty() {
            let start = self.start;
            self.runs.push(start, y, &self.pixels, &self.alpha);
            self.pixels.clear();
            self.alpha.clear();
        }
    }

    /// Ends the current row at device row `y`.
    fn end_row(&mut self, y: i64) {
        self.flush(y);
    }
}

/// Intersects a device-space float rectangle with the output, returning
/// its integer origin and size, or none when nothing shows. Callers pass
/// finite edges only.
fn ink_rect(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    width: u32,
    height: u32,
) -> Option<(i64, i64, u32, u32)> {
    let x0 = x0.max(0.0);
    let y0 = y0.max(0.0);
    let x1 = x1.min(width as f32);
    let y1 = y1.min(height as f32);
    let (ix0, iy0) = (x0.floor() as i64, y0.floor() as i64);
    let (ix1, iy1) = (x1.ceil() as i64, y1.ceil() as i64);
    (ix1 > ix0 && iy1 > iy0).then_some((ix0, iy0, (ix1 - ix0) as u32, (iy1 - iy0) as u32))
}

fn all_finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}

/// Rectangle runs, one per covered row segment; edge pixels are
/// area-coverage thresholded by [`RowScan::pixel`].
fn rect_runs(
    command: &DrawCommand,
    sx: f32,
    sy: f32,
    width: u32,
    height: u32,
    rgb: [u8; 3],
    runs: &mut Runs,
) {
    let a = &command.args;
    if !all_finite(&a[..4]) || a[2] < 0.0 || a[3] < 0.0 {
        return;
    }
    let (fx0, fy0) = (a[0] * sx, a[1] * sy);
    let (fx1, fy1) = ((a[0] + a[2]) * sx, (a[1] + a[3]) * sy);
    let Some((ix0, iy0, iw, ih)) = ink_rect(fx0, fy0, fx1, fy1, width, height) else {
        return;
    };
    let mut scan = RowScan::new(runs);
    for dy in iy0..iy0 + i64::from(ih) {
        if scan.runs.capped() {
            break;
        }
        let oy = ((dy + 1) as f32).min(fy1) - (dy as f32).max(fy0);
        for dx in ix0..ix0 + i64::from(iw) {
            let ox = ((dx + 1) as f32).min(fx1) - (dx as f32).max(fx0);
            scan.pixel(dx, dy, (ox * oy).clamp(0.0, 1.0), rgb);
        }
        scan.end_row(dy);
    }
}

/// Line runs: coverage falls off with the distance from the pixel centre
/// to the segment, giving round caps and one soft edge pixel.
fn line_runs(
    command: &DrawCommand,
    sx: f32,
    sy: f32,
    width: u32,
    height: u32,
    rgb: [u8; 3],
    runs: &mut Runs,
) {
    let a = &command.args;
    if !all_finite(&a[..5]) || a[4] <= 0.0 {
        return;
    }
    let thickness = a[4].min(64.0);
    let (x1, y1, x2, y2) = (a[0] * sx, a[1] * sy, a[2] * sx, a[3] * sy);
    let radius = thickness * (sx + sy) / 2.0 / 2.0;
    let reach = radius + 1.0;
    let Some((ix0, iy0, iw, ih)) = ink_rect(
        x1.min(x2) - reach,
        y1.min(y2) - reach,
        x1.max(x2) + reach,
        y1.max(y2) + reach,
        width,
        height,
    ) else {
        return;
    };
    let mut scan = RowScan::new(runs);
    for dy in iy0..iy0 + i64::from(ih) {
        if scan.runs.capped() {
            break;
        }
        for dx in ix0..ix0 + i64::from(iw) {
            let dist = segment_distance(dx as f32 + 0.5, dy as f32 + 0.5, x1, y1, x2, y2);
            scan.pixel(dx, dy, radius + 0.5 - dist, rgb);
        }
        scan.end_row(dy);
    }
}

fn segment_distance(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let (dx, dy) = (x2 - x1, y2 - y1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= 0.0 {
        0.0
    } else {
        (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0)
    };
    let (nx, ny) = (x1 + t * dx, y1 + t * dy);
    ((px - nx) * (px - nx) + (py - ny) * (py - ny)).sqrt()
}

/// Marker runs: a filled ellipse about the centre, `args[2]` its diameter.
fn marker_runs(
    command: &DrawCommand,
    sx: f32,
    sy: f32,
    width: u32,
    height: u32,
    rgb: [u8; 3],
    runs: &mut Runs,
) {
    let a = &command.args;
    if !all_finite(&a[..3]) || a[2] <= 0.0 {
        return;
    }
    let diameter = a[2].min(512.0);
    let (cx, cy) = (a[0] * sx, a[1] * sy);
    let (rx, ry) = (diameter * sx / 2.0, diameter * sy / 2.0);
    let Some((ix0, iy0, iw, ih)) = ink_rect(
        cx - rx - 1.0,
        cy - ry - 1.0,
        cx + rx + 1.0,
        cy + ry + 1.0,
        width,
        height,
    ) else {
        return;
    };
    // One device pixel of falloff across the ellipse's edge.
    let edge = rx.min(ry).max(1.0);
    let mut scan = RowScan::new(runs);
    for dy in iy0..iy0 + i64::from(ih) {
        if scan.runs.capped() {
            break;
        }
        for dx in ix0..ix0 + i64::from(iw) {
            let (ux, uy) = ((dx as f32 + 0.5 - cx) / rx, (dy as f32 + 0.5 - cy) / ry);
            let f = (ux * ux + uy * uy).sqrt();
            scan.pixel(dx, dy, 0.5 + (1.0 - f) * edge, rgb);
        }
        scan.end_row(dy);
    }
}

/// A text-sized picture with its device-space origin, the scratch the
/// built-in glyph text (empty `font_name`) is rasterised into before
/// its covered runs are taken; pixels are the exact command colour at
/// alpha 255 or untouched. Bounded by the clip/screen intersection,
/// never the full advance box when a clip or the screen cuts it.
struct Ink {
    ox: i64,
    oy: i64,
    picture: Picture,
}

impl Ink {
    fn new(ox: i64, oy: i64, width: u32, height: u32) -> Self {
        // Callers bound this by the output caps in `raster_runs`; the
        // usize product keeps even a bad caller from wrapping u32.
        let count = width as usize * height as usize;
        Ink {
            ox,
            oy,
            picture: Picture {
                width,
                height,
                pixels: vec![[0, 0, 0]; count],
                alpha: vec![0; count],
            },
        }
    }

    fn put(&mut self, dx: i64, dy: i64, coverage: f32, rgb: [u8; 3]) {
        // Binary, as in RowScan::pixel: majority-covered pixels take
        // the exact command colour, the rest stay untouched.
        if coverage < 0.5 {
            return;
        }
        let (lx, ly) = (dx - self.ox, dy - self.oy);
        if lx < 0
            || ly < 0
            || lx >= i64::from(self.picture.width)
            || ly >= i64::from(self.picture.height)
        {
            return;
        }
        let at = (ly as u32 * self.picture.width + lx as u32) as usize;
        self.picture.alpha[at] = 255;
        self.picture.pixels[at] = rgb;
    }
}

/// Text runs. A named face goes through [`text_runs_named`] (the
/// requested font, whole string); an empty `font_name` falls back to
/// the overlay's coverage integration (see [`super::raster`]) into one
/// clipped scratch picture, taken out as covered scanline runs. An
/// invalid font size or clip draws nothing.
#[allow(clippy::too_many_arguments)]
fn text_runs(
    command: &DrawCommand,
    sx: f32,
    sy: f32,
    width: u32,
    height: u32,
    rgb: [u8; 3],
    runs: &mut Runs,
) {
    let a = &command.args;
    let font_size = command.font_size;
    if !font_size.is_finite() || font_size <= 0.0 || font_size > 512.0 || command.text.is_empty() {
        return;
    }
    if !a[0].is_finite() || !a[1].is_finite() {
        return;
    }
    if !command.font_name.is_empty() {
        text_runs_named(command, sx, sy, width, height, rgb, runs);
        return;
    }
    let unit = font_size / BASE_FONT_SIZE;
    // The extent (widest line, line count) in virtual units.
    let (extent_w, lines) = text_extent(&command.text, unit);
    let (ox_v, oy_v) = (a[0], a[1]);
    let (mut bx0, mut by0) = (ox_v * sx, oy_v * sy);
    let (mut bx1, mut by1) = (
        (ox_v + extent_w) * sx,
        (oy_v + text_height(lines, unit)) * sy,
    );
    if a[6] != 0.0 {
        if !all_finite(&a[2..6]) || a[4] < 0.0 || a[5] < 0.0 {
            return;
        }
        bx0 = bx0.max(a[2] * sx);
        by0 = by0.max(a[3] * sy);
        bx1 = bx1.min((a[2] + a[4]) * sx);
        by1 = by1.min((a[3] + a[5]) * sy);
    }
    let Some((ix0, iy0, iw, ih)) = ink_rect(bx0, by0, bx1, by1, width, height) else {
        return;
    };
    let mut ink = Ink::new(ix0, iy0, iw, ih);
    let is_zh_tw = sentinel_core::i18n::language() == "zh-TW";
    let (mut advance_v, mut line_v) = (0.0f32, 0.0f32);
    for c in command.text.chars().take(MAX_TEXT_CHARS) {
        match c {
            '\n' => {
                advance_v = 0.0;
                line_v += line_step(unit);
                continue;
            }
            '\r' => continue,
            _ => {}
        }
        let cw = sentinel_core::i18n::char_width(c) as u32;
        let advance_px = cw as f32 * CELL_W as f32 * unit;
        if c != ' ' {
            let glyph_top_v = oy_v + line_v;
            if c.is_ascii() {
                glyph_ascii(
                    c,
                    ox_v + advance_v + unit,
                    glyph_top_v,
                    unit,
                    sx,
                    sy,
                    rgb,
                    &mut ink,
                );
            } else {
                glyph_unicode(
                    c,
                    cw,
                    ox_v + advance_v,
                    glyph_top_v,
                    unit,
                    sx,
                    sy,
                    is_zh_tw,
                    rgb,
                    &mut ink,
                );
            }
        }
        advance_v += advance_px;
    }
    // Covered runs out of the scratch picture, row by row.
    let mut scan = RowScan::new(runs);
    for row in 0..i64::from(ink.picture.height) {
        if scan.runs.capped() {
            break;
        }
        let dy = ink.oy + row;
        for col in 0..i64::from(ink.picture.width) {
            let at = (row as u32 * ink.picture.width + col as u32) as usize;
            let alpha_px = ink.picture.alpha[at];
            if alpha_px == 0 {
                scan.flush(dy);
            } else {
                scan.raw(ink.ox + col, dy, ink.picture.pixels[at], alpha_px);
            }
        }
        scan.end_row(dy);
    }
}

/// Text in its requested face: the whole string rasterised by GDI at
/// the requested size into one coverage mask ([`gdi_text`]), then taken
/// out as covered runs thresholded at mask >= 128, exact colour. An
/// unavailable face, an invalid clip or an over-bound mask draws
/// nothing — never a substitute face.
#[allow(clippy::too_many_arguments)]
fn text_runs_named(
    command: &DrawCommand,
    sx: f32,
    sy: f32,
    width: u32,
    height: u32,
    rgb: [u8; 3],
    runs: &mut Runs,
) {
    let a = &command.args;
    let Some(mask) = named_mask(&command.text, &command.font_name, command.font_size, sy) else {
        return;
    };
    let (mask, mask_w, mask_h) = (&mask.0, mask.1, mask.2);
    if mask_w == 0 || mask_h == 0 {
        return;
    }
    let ox = (a[0] * sx).round() as i64;
    let oy = (a[1] * sy).round() as i64;
    let (clip_x0, clip_y0, clip_x1, clip_y1) = if a[6] != 0.0 {
        if !all_finite(&a[2..6]) || a[4] < 0.0 || a[5] < 0.0 {
            return;
        }
        (
            (a[2] * sx).floor() as i64,
            (a[3] * sy).floor() as i64,
            ((a[2] + a[4]) * sx).ceil() as i64,
            ((a[3] + a[5]) * sy).ceil() as i64,
        )
    } else {
        (0, 0, i64::from(width), i64::from(height))
    };
    let x_lo = ox.max(clip_x0).max(0);
    let x_hi = (ox + i64::from(mask_w)).min(clip_x1).min(i64::from(width));
    let y_lo = oy.max(clip_y0).max(0);
    let y_hi = (oy + i64::from(mask_h)).min(clip_y1).min(i64::from(height));
    if x_lo >= x_hi || y_lo >= y_hi {
        return;
    }
    let mut scan = RowScan::new(runs);
    for dy in y_lo..y_hi {
        if scan.runs.capped() {
            break;
        }
        let my = (dy - oy) as usize;
        for dx in x_lo..x_hi {
            let mx = (dx - ox) as usize;
            if mask[my * mask_w as usize + mx] >= 128 {
                scan.raw(dx, dy, rgb, 255);
            } else {
                scan.flush(dy);
            }
        }
        scan.end_row(dy);
    }
}

type NamedMask = std::rc::Rc<(Vec<u8>, u32, u32)>;

fn named_mask(text: &str, face: &str, size: f32, scale: f32) -> Option<NamedMask> {
    struct Entry {
        text: String,
        face: String,
        size: u32,
        scale: u32,
        mask: NamedMask,
    }
    thread_local! {
        static LAST: std::cell::RefCell<Option<Entry>> = const { std::cell::RefCell::new(None) };
    }
    LAST.with_borrow_mut(|last| {
        let (size_bits, scale_bits) = (size.to_bits(), scale.to_bits());
        if let Some(hit) = last.as_ref().filter(|e| {
            e.text == text && e.face == face && e.size == size_bits && e.scale == scale_bits
        }) {
            return Some(hit.mask.clone());
        }
        *last = None;
        let mask = std::rc::Rc::new(gdi_text::rasterize(text, face, size, scale)?);
        if mask.0.len() <= 64 * 1024 && text.len() <= 4096 && face.len() <= 256 {
            *last = Some(Entry {
                text: text.into(),
                face: face.into(),
                size: size_bits,
                scale: scale_bits,
                mask: mask.clone(),
            });
        }
        Some(mask)
    })
}

/// `used + next` when it fits `cap`, else none (overflow included).
/// The one cumulative-budget check behind both the named-face mask
/// budget and the runs' raw-storage budget, so both stop at the same
/// boundary arithmetic.
fn cumulative_fits(used: u64, next: u64, cap: u64) -> Option<u64> {
    let total = used.checked_add(next)?;
    (total <= cap).then_some(total)
}

/// Stacks per-line coverage masks (`mask`, `width`, `height`) into one
/// canvas `step` rows per line, or none past `cap` pixels. Malformed
/// lines are refused, never trusted: a line taller than `step`, a mask
/// shorter than its own `width * height`, or a canvas past the
/// smaller of `cap` and [`MAX_TEXT_MASK_PIXELS`] all return none
/// before anything is allocated or copied. Pure, so the layout is
/// testable without GDI.
fn stack_lines(lines: &[(Vec<u8>, u32, u32)], step: u32, cap: u64) -> Option<(Vec<u8>, u32, u32)> {
    let step = step.max(1);
    let width = lines.iter().map(|l| l.1).max().unwrap_or(0);
    let height = step.checked_mul(lines.len() as u32)?;
    if u64::from(width) * u64::from(height) > cap.min(MAX_TEXT_MASK_PIXELS) {
        return None;
    }
    for (mask, w, h) in lines {
        if *h > step {
            return None;
        }
        let need = u64::from(*w).checked_mul(u64::from(*h))?;
        if need > mask.len() as u64 {
            return None;
        }
    }
    let mut canvas = vec![0u8; width as usize * height as usize];
    for (i, (mask, w, h)) in lines.iter().enumerate() {
        for y in 0..*h as usize {
            let src = y * (*w as usize);
            let dst = (i * (step as usize) + y) * (width as usize);
            canvas[dst..dst + (*w as usize)].copy_from_slice(&mask[src..src + (*w as usize)]);
        }
    }
    Some((canvas, width, height))
}

/// One ASCII glyph laid over `ink` by area coverage, the panel raster's
/// integration with separate x/y scales. `left_v`/`top_v` are virtual.
#[allow(clippy::too_many_arguments)]
fn glyph_ascii(
    c: char,
    left_v: f32,
    top_v: f32,
    unit: f32,
    sx: f32,
    sy: f32,
    rgb: [u8; 3],
    ink: &mut Ink,
) {
    let glyph = font::glyph(c);
    let rows = glyph.len() as i64;
    let cols = glyph[0].len() as i64;
    let gx0 = (left_v * sx).round() as i64;
    let gy0 = (top_v * sy).round() as i64;
    let (kx, ky) = (unit * sx, unit * sy);
    let x_lo = gx0.max(ink.ox);
    let x_hi =
        ((gx0 as f32 + cols as f32 * kx).ceil() as i64).min(ink.ox + i64::from(ink.picture.width));
    let y_lo = gy0.max(ink.oy);
    let y_hi =
        ((gy0 as f32 + rows as f32 * ky).ceil() as i64).min(ink.oy + i64::from(ink.picture.height));
    for dy in y_lo..y_hi {
        let (v0, v1) = ((dy - gy0) as f32 / ky, (dy + 1 - gy0) as f32 / ky);
        for dx in x_lo..x_hi {
            let (u0, u1) = ((dx - gx0) as f32 / kx, (dx + 1 - gx0) as f32 / kx);
            let mut cover = 0.0f32;
            for gy in (v0.floor() as i64).max(0)..(v1.ceil() as i64).min(rows) {
                let tall = v1.min(gy as f32 + 1.0) - v0.max(gy as f32);
                for gx in (u0.floor() as i64).max(0)..(u1.ceil() as i64).min(cols) {
                    if glyph[gy as usize][gx as usize] {
                        cover += tall * (u1.min(gx as f32 + 1.0) - u0.max(gx as f32));
                    }
                }
            }
            let cover = (cover / ((u1 - u0) * (v1 - v0))).clamp(0.0, 1.0);
            ink.put(dx, dy, cover, rgb);
        }
    }
}

/// One non-ASCII glyph: the existing GDI coverage mask at cell size.
#[allow(clippy::too_many_arguments)]
fn glyph_unicode(
    c: char,
    cw: u32,
    left_v: f32,
    top_v: f32,
    unit: f32,
    sx: f32,
    sy: f32,
    is_zh_tw: bool,
    rgb: [u8; 3],
    ink: &mut Ink,
) {
    let cell_w_px = ((cw as f32 * CELL_W as f32 * unit) * sx).round().max(1.0) as u32;
    let cell_h_px = (GLYPH_H as f32 * unit * sy).round().max(1.0) as u32;
    let Some(mask) = font::rasterize_unicode(c, cell_w_px, cell_h_px, is_zh_tw) else {
        return;
    };
    let x0 = (left_v * sx).round() as i64;
    let y0 = (top_v * sy).round() as i64;
    let x_lo = x0.max(ink.ox);
    let x_hi = (x0 + i64::from(cell_w_px)).min(ink.ox + i64::from(ink.picture.width));
    let y_lo = y0.max(ink.oy);
    let y_hi = (y0 + i64::from(cell_h_px)).min(ink.oy + i64::from(ink.picture.height));
    for dy in y_lo..y_hi {
        let my = (dy - y0) as usize;
        for dx in x_lo..x_hi {
            let mx = (dx - x0) as usize;
            let coverage = f32::from(mask[my * cell_w_px as usize + mx]) / 255.0;
            ink.put(dx, dy, coverage, rgb);
        }
    }
}

/// Widest line advance and line count of `text` in virtual units.
fn text_extent(text: &str, unit: f32) -> (f32, f32) {
    let (mut advance, mut widest, mut lines) = (0.0f32, 0.0f32, 1.0f32);
    for c in text.chars().take(MAX_TEXT_CHARS) {
        match c {
            '\n' => {
                widest = widest.max(advance);
                advance = 0.0;
                lines += 1.0;
            }
            '\r' => {}
            _ => {
                let cw = sentinel_core::i18n::char_width(c) as u32;
                advance += cw as f32 * CELL_W as f32 * unit;
            }
        }
    }
    (widest.max(advance), lines)
}

fn line_step(unit: f32) -> f32 {
    // A panel row's height at this size: 26 where a glyph cell is 18.
    26.0 * unit
}

fn text_height(lines: f32, unit: f32) -> f32 {
    if lines <= 1.0 {
        GLYPH_H as f32 * unit
    } else {
        ((lines - 1.0) * 26.0 + GLYPH_H as f32) * unit
    }
}

/// The requested face's whole-string GDI rasteriser: `font.rs`'s
/// per-character masks cannot honour a name or lay out a string, so
/// this draws each line once with `TextOutW` in the named face at the
/// requested size (points at 96 DPI, scaled by `sy` as the managed
/// flush's transform scales them) and returns the stacked luminance
/// coverage mask. `None` when the face is not installed (verified via
/// `GetTextFaceW`, since `CreateFontW` silently substitutes), when GDI
/// setup fails, or past [`MAX_TEXT_MASK_PIXELS`]; off Windows, always.
mod gdi_text {
    pub(super) fn rasterize(
        text: &str,
        font_name: &str,
        font_size: f32,
        sy: f32,
    ) -> Option<(Vec<u8>, u32, u32)> {
        #[cfg(windows)]
        {
            windows_impl::rasterize(text, font_name, font_size, sy)
        }
        #[cfg(not(windows))]
        {
            let _ = (text, font_name, font_size, sy);
            None
        }
    }

    #[cfg(windows)]
    mod windows_impl {
        use std::ffi::c_void;

        use super::super::{MAX_TEXT_CHARS, MAX_TEXT_MASK_PIXELS, cumulative_fits, stack_lines};

        #[repr(C)]
        struct BitmapInfoHeader {
            size: u32,
            width: i32,
            height: i32,
            planes: u16,
            bit_count: u16,
            compression: u32,
            size_image: u32,
            x_pels_per_meter: i32,
            y_pels_per_meter: i32,
            clr_used: u32,
            clr_important: u32,
        }

        #[repr(C)]
        struct BitmapInfo {
            header: BitmapInfoHeader,
            colors: [u32; 1],
        }

        #[repr(C)]
        struct GdiSize {
            cx: i32,
            cy: i32,
        }

        #[link(name = "gdi32")]
        unsafe extern "system" {
            fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
            fn DeleteDC(hdc: *mut c_void) -> i32;
            fn CreateDIBSection(
                hdc: *mut c_void,
                info: *const BitmapInfo,
                usage: u32,
                bits: *mut *mut c_void,
                section: *mut c_void,
                offset: u32,
            ) -> *mut c_void;
            fn SelectObject(hdc: *mut c_void, object: *mut c_void) -> *mut c_void;
            fn DeleteObject(object: *mut c_void) -> i32;
            #[allow(clippy::too_many_arguments)]
            fn CreateFontW(
                height: i32,
                width: i32,
                escapement: i32,
                orientation: i32,
                weight: i32,
                italic: u32,
                underline: u32,
                strikeout: u32,
                charset: u32,
                out_precision: u32,
                clip_precision: u32,
                quality: u32,
                pitch_and_family: u32,
                face: *const u16,
            ) -> *mut c_void;
            fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
            fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
            fn TextOutW(hdc: *mut c_void, x: i32, y: i32, text: *const u16, count: i32) -> i32;
            fn GetTextExtentPoint32W(
                hdc: *mut c_void,
                text: *const u16,
                count: i32,
                size: *mut GdiSize,
            ) -> i32;
            fn GetTextFaceW(hdc: *mut c_void, count: i32, face: *mut u16) -> i32;
            fn GdiFlush() -> i32;
        }

        const TRANSPARENT: i32 = 1;
        const ANTIALIASED_QUALITY: u32 = 4;
        const FW_NORMAL: i32 = 400;

        pub(super) fn rasterize(
            text: &str,
            font_name: &str,
            font_size: f32,
            sy: f32,
        ) -> Option<(Vec<u8>, u32, u32)> {
            // Points to device pixels at 96 DPI, scaled as the flush
            // transform scales the line; the same height `font.rs`
            // derives its per-character cells from, without the cell.
            let font_px = (font_size * 4.0 / 3.0 * sy).round().clamp(1.0, 4096.0) as i32;
            let mut lines: Vec<String> = Vec::new();
            let mut line = String::new();
            for c in text.chars().take(MAX_TEXT_CHARS) {
                match c {
                    '\n' => lines.push(std::mem::take(&mut line)),
                    '\r' => {}
                    _ => line.push(c),
                }
            }
            lines.push(line);
            // Cumulative budget, checked before each line is kept and
            // passed down as that line's own limit: a many-line string
            // stops at [`MAX_TEXT_MASK_PIXELS`] of retained masks
            // instead of allocating line after line up to `stack_lines`'
            // aggregate refusal at the end.
            let mut masks: Vec<(Vec<u8>, u32, u32)> = Vec::with_capacity(lines.len());
            let mut used: u64 = 0;
            for line in &lines {
                let remaining = MAX_TEXT_MASK_PIXELS - used;
                let mask = rasterize_line(line, font_name, font_px, remaining)?;
                let len = mask.0.len() as u64;
                used = cumulative_fits(used, len, MAX_TEXT_MASK_PIXELS)?;
                masks.push(mask);
            }
            let step = masks
                .iter()
                .map(|m| m.2)
                .max()
                .unwrap_or(0)
                .max(font_px as u32);
            stack_lines(&masks, step, MAX_TEXT_MASK_PIXELS)
        }

        /// One line's luminance mask in the named face, or none when
        /// the face GDI substituted is not the one asked for.
        fn rasterize_line(
            text: &str,
            font_name: &str,
            font_px: i32,
            limit: u64,
        ) -> Option<(Vec<u8>, u32, u32)> {
            if text.is_empty() {
                return Some((Vec::new(), 0, 0));
            }
            let units: Vec<u16> = text.encode_utf16().collect();
            let face: Vec<u16> = font_name.encode_utf16().chain([0]).collect();
            let mut out: Option<(Vec<u8>, u32, u32)> = None;
            // SAFETY: the DC, font and DIB section are owned by this
            // call, selected and deleted again before it returns.
            unsafe {
                let dc = CreateCompatibleDC(std::ptr::null_mut());
                if dc.is_null() {
                    return None;
                }
                let font = CreateFontW(
                    -font_px,
                    0,
                    0,
                    0,
                    FW_NORMAL,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    ANTIALIASED_QUALITY,
                    0,
                    face.as_ptr(),
                );
                if font.is_null() {
                    DeleteDC(dc);
                    return None;
                }
                let old_font = SelectObject(dc, font);
                // CreateFontW substitutes silently: only the asked-for
                // face is honest to draw with.
                let mut got = [0u16; 256];
                let got_len = GetTextFaceW(dc, got.len() as i32, got.as_mut_ptr());
                let got_len = usize::try_from(got_len).unwrap_or(0).min(got.len());
                let face_ok = String::from_utf16_lossy(&got[..got_len])
                    .trim_end_matches('\0')
                    .eq_ignore_ascii_case(font_name.trim());
                let mut extent = GdiSize { cx: 0, cy: 0 };
                let measured = face_ok
                    && GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut extent)
                        != 0
                    && extent.cx > 0
                    && extent.cy > 0;
                if !measured {
                    SelectObject(dc, old_font);
                    DeleteObject(font);
                    DeleteDC(dc);
                    return None;
                }
                let (w, h) = (extent.cx as usize, extent.cy as usize);
                if w as u64 * h as u64 > limit {
                    SelectObject(dc, old_font);
                    DeleteObject(font);
                    DeleteDC(dc);
                    return None;
                }
                let info = BitmapInfo {
                    header: BitmapInfoHeader {
                        size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                        width: w as i32,
                        height: -(h as i32),
                        planes: 1,
                        bit_count: 32,
                        compression: 0,
                        size_image: 0,
                        x_pels_per_meter: 0,
                        y_pels_per_meter: 0,
                        clr_used: 0,
                        clr_important: 0,
                    },
                    colors: [0],
                };
                let mut bits_ptr: *mut c_void = std::ptr::null_mut();
                let bmp = CreateDIBSection(dc, &info, 0, &mut bits_ptr, std::ptr::null_mut(), 0);
                if bmp.is_null() || bits_ptr.is_null() {
                    if !bmp.is_null() {
                        DeleteObject(bmp);
                    }
                    SelectObject(dc, old_font);
                    DeleteObject(font);
                    DeleteDC(dc);
                    return None;
                }
                let old_bmp = SelectObject(dc, bmp);
                std::ptr::write_bytes(bits_ptr.cast::<u32>(), 0, w * h);
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, 0x00FF_FFFF);
                TextOutW(dc, 0, 0, units.as_ptr(), units.len() as i32);
                GdiFlush();
                let raw = std::slice::from_raw_parts(bits_ptr.cast::<u32>(), w * h);
                let mut mask = Vec::with_capacity(w * h);
                for &pixel in raw {
                    let r = (pixel >> 16) & 0xFF;
                    let g = (pixel >> 8) & 0xFF;
                    let b = pixel & 0xFF;
                    mask.push(((r + 2 * g + b) / 4) as u8);
                }
                SelectObject(dc, old_bmp);
                DeleteObject(bmp);
                SelectObject(dc, old_font);
                DeleteObject(font);
                DeleteDC(dc);
                out = Some((mask, w as u32, h as u32));
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(kind: u32, args: [f32; 8], argb: u32) -> DrawCommand {
        DrawCommand {
            kind,
            args,
            argb,
            font_size: 12.0,
            font_name: String::new(),
            text: String::new(),
        }
    }

    fn rect(x: f32, y: f32, w: f32, h: f32, argb: u32) -> DrawCommand {
        command(KIND_RECTANGLE, [x, y, w, h, 0.0, 0.0, 0.0, 0.0], argb)
    }

    /// The (rgb, alpha) a run paints at device pixel (x, y), if covered.
    fn covered(runs: &[Run], x: u32, y: u32) -> Option<([u8; 3], u8)> {
        for run in runs {
            let [rx, ry] = run.dest;
            if ry != y || x < rx || x >= rx + run.picture.width {
                continue;
            }
            let at = (x - rx) as usize;
            return Some((run.picture.pixels[at], run.picture.alpha[at]));
        }
        None
    }

    fn filled_pixels(runs: &[Run]) -> u32 {
        runs.iter().map(|r| r.picture.width).sum()
    }

    #[test]
    fn opaque_rectangle_is_one_run_per_row_at_exact_colour() {
        let runs = raster_runs(&[rect(100.0, 50.0, 40.0, 20.0, 0xFFFF0000)], 1920, 1080);
        assert_eq!(runs.len(), 20);
        assert!(
            runs.iter()
                .all(|r| r.picture.height == 1 && r.picture.width == 40)
        );
        assert_eq!(runs[0].dest, [100, 50]);
        assert_eq!(covered(&runs, 119, 59), Some(([255, 0, 0], 255)));
        assert_eq!(covered(&runs, 99, 50), None);
        assert_eq!(covered(&runs, 140, 50), None);
    }

    #[test]
    fn rectangle_scales_and_crops_at_the_screen_edge() {
        // Half size: virtual 1920x1080 -> 960x540.
        let runs = raster_runs(&[rect(100.0, 50.0, 40.0, 20.0, 0xFF00FF00)], 960, 540);
        assert_eq!(runs[0].dest, [50, 25]);
        assert_eq!(runs[0].picture.width, 20);
        assert_eq!(runs.len(), 10);
        // Hanging off the left edge: only the on-screen part is covered.
        let runs = raster_runs(&[rect(-10.0, 0.0, 40.0, 4.0, 0xFFFFFFFF)], 1920, 1080);
        assert_eq!(runs[0].dest, [0, 0]);
        assert_eq!(runs[0].picture.width, 30);
        // Fully off-screen: nothing.
        assert!(raster_runs(&[rect(-500.0, 0.0, 40.0, 4.0, 0xFFFFFFFF)], 1920, 1080).is_empty());
    }

    #[test]
    fn non_opaque_colour_draws_nothing_rather_than_a_wrong_colour() {
        // No blending at this seam: anything but alpha 255 is refused
        // (the managed callback returns Unsupported for it upstream).
        assert!(raster_runs(&[rect(0.0, 0.0, 4.0, 2.0, 0x80FF0000)], 1920, 1080).is_empty());
        assert!(raster_runs(&[rect(0.0, 0.0, 4.0, 2.0, 0x00FF0000)], 1920, 1080).is_empty());
        assert!(raster_runs(&[rect(0.0, 0.0, 4.0, 2.0, 0xFEFF0000)], 1920, 1080).is_empty());
    }

    #[test]
    fn opaque_edges_are_binary_thresholded_never_darkened() {
        // Rect from x=100.5: pixel 100 is exactly half covered and
        // takes the exact colour; pixel 99 is untouched. No pixel in
        // any run carries a darkened shade of the command colour.
        let runs = raster_runs(&[rect(100.5, 50.0, 10.0, 2.0, 0xFFFF8000)], 1920, 1080);
        assert_eq!(covered(&runs, 100, 50), Some(([255, 128, 0], 255)));
        assert_eq!(covered(&runs, 99, 50), None);
        assert!(
            runs.iter()
                .all(|r| r.picture.pixels.iter().all(|p| *p == [255, 128, 0])
                    && r.picture.alpha.iter().all(|a| *a == 255))
        );
    }

    #[test]
    fn named_face_lines_stack_into_one_mask() {
        let lines = vec![
            (vec![255u8, 0, 128], 3, 1),
            (vec![], 0, 0),
            (vec![200u8], 1, 1),
        ];
        let (canvas, w, h) = stack_lines(&lines, 2, 1024).unwrap();
        assert_eq!((w, h), (3, 6));
        assert_eq!(canvas[0], 255);
        assert_eq!(canvas[2 * 3], 0);
        assert_eq!(canvas[4 * 3], 200);
        assert!(stack_lines(&lines, 2, 10).is_none());
    }

    #[test]
    fn stack_lines_refuses_malformed_input_instead_of_panicking() {
        // Taller than the step it would be stacked at.
        let lines = vec![(vec![0u8; 6], 3, 2)];
        assert!(stack_lines(&lines, 1, 1024).is_none());
        // Mask shorter than its own width * height.
        let lines = vec![(vec![0u8; 5], 3, 2)];
        assert!(stack_lines(&lines, 2, 1024).is_none());
        // Absurd canvas dims are refused by the pixel cap before any
        // allocation, however large a cap the caller passes.
        let lines = vec![(vec![], 100_000, 100_000)];
        assert!(stack_lines(&lines, 100_000, u64::MAX).is_none());
    }

    #[test]
    fn cumulative_budget_stops_exactly_at_its_cap() {
        assert_eq!(cumulative_fits(0, 0, 16), Some(0));
        assert_eq!(cumulative_fits(15, 1, 16), Some(16));
        assert_eq!(cumulative_fits(15, 2, 16), None);
        assert_eq!(cumulative_fits(16, 0, 16), Some(16));
        assert_eq!(cumulative_fits(u64::MAX, 1, u64::MAX), None);
    }

    /// The named-face block, exercised for real: a memory DC only
    /// (no window, no GPU, no title), the same GDI path the overlay's
    /// own font uses, against a face the managed tests already name.
    #[test]
    #[cfg(windows)]
    fn repeated_notification_reuses_exact_mask_and_invalidates_on_change() {
        let a = named_mask("F8 pressed", "Arial", 18., 1.).unwrap();
        let b = named_mask("F8 pressed", "Arial", 18., 1.).unwrap();
        assert!(std::rc::Rc::ptr_eq(&a, &b));
        assert_eq!(
            *a,
            gdi_text::rasterize("F8 pressed", "Arial", 18., 1.).unwrap()
        );
        for (text, size, scale) in [
            ("F8 pressed", 18., 2.),
            ("F8 pressed", 12., 2.),
            ("prompt", 12., 2.),
        ] {
            let actual = named_mask(text, "Arial", size, scale).unwrap();
            assert_eq!(
                *actual,
                gdi_text::rasterize(text, "Arial", size, scale).unwrap()
            );
        }
        assert!(named_mask("prompt", "SentinelNoSuchFaceXYZ", 12., 2.).is_none());
    }

    #[test]
    #[ignore = "offline timing sample, not a performance assertion"]
    #[cfg(windows)]
    fn benchmark_notification_mask() {
        use std::{hint::black_box, time::Instant};
        let measure = |cached| {
            let start = Instant::now();
            for _ in 0..1000 {
                let text = black_box("F8 pressed");
                if cached {
                    black_box(named_mask(text, "Arial", 18., 1.).unwrap());
                } else {
                    black_box(gdi_text::rasterize(text, "Arial", 18., 1.).unwrap());
                }
            }
            start.elapsed().as_secs_f64() * 1000.
        };
        for round in 0..6 {
            let (a, b) = if round % 2 == 0 {
                (measure(false), measure(true))
            } else {
                let b = measure(true);
                (measure(false), b)
            };
            println!("1000 notification masks: GDI {a:.4} ms, reused {b:.4} ms");
        }
    }

    #[test]
    #[cfg(windows)]
    fn named_face_gdi_rasterizes_the_requested_font_only() {
        let (mask, w, h) = gdi_text::rasterize("A", "Arial", 12.0, 1.0)
            .expect("Arial, named throughout the managed tests");
        assert!(w > 0 && h > 0, "mask {w}x{h}");
        assert_eq!(mask.len(), w as usize * h as usize);
        assert!(u64::from(w) * u64::from(h) <= MAX_TEXT_MASK_PIXELS);
        assert!(mask.iter().any(|&a| a >= 128), "glyph ink present");
        // Doubling the output scale doubles the requested size in
        // device pixels: both mask dimensions grow.
        let (mask2, w2, h2) =
            gdi_text::rasterize("A", "Arial", 12.0, 2.0).expect("Arial at twice the scale");
        assert!(w2 > w && h2 > h, "{w}x{h} -> {w2}x{h2}");
        assert_eq!(mask2.len(), w2 as usize * h2 as usize);
        // No silent fallback: a face GDI has to substitute for is
        // refused, never drawn in another face.
        assert!(gdi_text::rasterize("A", "SentinelNoSuchFaceXYZ", 12.0, 1.0).is_none());
    }

    #[test]
    fn marker_covers_its_centre_and_no_corners() {
        let c = command(
            KIND_MARKER,
            [200.0, 200.0, 40.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            0xFFFFFFFF,
        );
        let runs = raster_runs(&[c], 1920, 1080);
        assert!(!runs.is_empty() && runs.len() <= 40);
        assert_eq!(covered(&runs, 200, 200), Some(([255, 255, 255], 255)));
        assert_eq!(covered(&runs, 180, 180), None);
        assert_eq!(covered(&runs, 219, 219), None);
        let widest = runs.iter().map(|r| r.picture.width).max().unwrap_or(0);
        assert!(widest >= 38, "widest row {widest}");
    }

    #[test]
    fn horizontal_line_is_covered_only_on_its_rows() {
        let c = command(
            KIND_LINE,
            [100.0, 100.0, 200.0, 100.0, 1.0, 0.0, 0.0, 0.0],
            0xFFFFFFFF,
        );
        let runs = raster_runs(&[c], 1920, 1080);
        assert!(!runs.is_empty());
        assert!(runs.iter().all(|r| r.dest[1] == 99 || r.dest[1] == 100));
        let row = runs.iter().find(|r| r.dest[1] == 100).unwrap();
        assert!(row.dest[0] <= 100 && row.dest[0] + row.picture.width >= 200);
        assert_eq!(covered(&runs, 150, 100), Some(([255, 255, 255], 255)));
        assert_eq!(covered(&runs, 150, 98), None);
        assert_eq!(covered(&runs, 150, 102), None);
    }

    fn text_command(text: &str, x: f32, y: f32, argb: u32) -> DrawCommand {
        let mut c = command(KIND_TEXT, [x, y, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], argb);
        c.text = text.to_string();
        c
    }

    #[test]
    fn text_covers_glyph_pixels_and_leaves_the_gaps() {
        let runs = raster_runs(&[text_command("A", 100.0, 100.0, 0xFFFFFFFF)], 1920, 1080);
        assert!(!runs.is_empty());
        assert!(runs.iter().all(|r| r.picture.height == 1));
        assert!(runs.iter().all(|r| r.dest[0] >= 100 && r.dest[0] < 112));
        // Some fully covered glyph pixel at the text colour.
        let full = runs.iter().any(|r| {
            r.picture
                .pixels
                .iter()
                .zip(&r.picture.alpha)
                .any(|(p, a)| *p == [255, 255, 255] && *a == 255)
        });
        assert!(full);
        // The glyph cell's left inset column is untouched: no bounding
        // box is painted, only covered pixels.
        assert_eq!(covered(&runs, 100, 100), None);
        assert!(filled_pixels(&runs) < 12 * 18);
    }

    #[test]
    fn text_grows_with_font_size_and_halves_with_the_output() {
        let small = raster_runs(&[text_command("A", 0.0, 0.0, 0xFFFFFFFF)], 1920, 1080);
        let mut big_cmd = text_command("A", 0.0, 0.0, 0xFFFFFFFF);
        big_cmd.font_size = 24.0;
        let big = raster_runs(&[big_cmd], 1920, 1080);
        assert!(filled_pixels(&big) > filled_pixels(&small));
        let half = raster_runs(&[text_command("A", 100.0, 100.0, 0xFFFFFFFF)], 960, 540);
        assert!(filled_pixels(&half) < filled_pixels(&small));
        assert!(half.iter().all(|r| r.dest[0] >= 50));
    }

    #[test]
    fn text_clip_bounds_the_runs() {
        let mut c = text_command("AAAA", 100.0, 100.0, 0xFFFFFFFF);
        c.args[2] = 100.0;
        c.args[3] = 100.0;
        c.args[4] = 6.0;
        c.args[5] = 18.0;
        c.args[6] = 1.0;
        let runs = raster_runs(&[c], 1920, 1080);
        assert!(!runs.is_empty());
        assert!(
            runs.iter()
                .all(|r| r.dest[0] >= 100 && r.dest[0] + r.picture.width <= 106)
        );
        // A clip that misses the text entirely: nothing.
        let mut c = text_command("A", 100.0, 100.0, 0xFFFFFFFF);
        c.args[2] = 500.0;
        c.args[3] = 100.0;
        c.args[4] = 10.0;
        c.args[5] = 18.0;
        c.args[6] = 1.0;
        assert!(raster_runs(&[c], 1920, 1080).is_empty());
        // Without the flag the clip words are ignored.
        let mut c = text_command("A", 100.0, 100.0, 0xFFFFFFFF);
        c.args[2] = 500.0;
        c.args[4] = 10.0;
        assert!(!raster_runs(&[c], 1920, 1080).is_empty());
    }

    #[test]
    fn invalid_commands_produce_no_runs() {
        let mut nan_rect = rect(0.0, 0.0, 10.0, 10.0, 0xFFFFFFFF);
        nan_rect.args[0] = f32::NAN;
        assert!(raster_runs(&[nan_rect], 1920, 1080).is_empty());
        assert!(raster_runs(&[rect(0.0, 0.0, -1.0, 10.0, 0xFFFFFFFF)], 1920, 1080).is_empty());
        assert!(raster_runs(&[command(99, [0.0; 8], 0xFFFFFFFF)], 1920, 1080).is_empty());
        assert!(raster_runs(&[command(0, [0.0; 8], 0xFFFFFFFF)], 1920, 1080).is_empty());
        let mut bad_text = text_command("A", 0.0, 0.0, 0xFFFFFFFF);
        bad_text.font_size = 0.0;
        assert!(raster_runs(&[bad_text], 1920, 1080).is_empty());
        assert!(raster_runs(&[rect(0.0, 0.0, 10.0, 10.0, 0xFFFFFFFF)], 0, 0).is_empty());
        // Absurd outputs draw nothing instead of scanning/allocating
        // for them: dimension cap and total-pixel cap alike.
        assert!(raster_runs(&[rect(0.0, 0.0, 10.0, 10.0, 0xFFFFFFFF)], 100_000, 16).is_empty());
        assert!(raster_runs(&[rect(0.0, 0.0, 10.0, 10.0, 0xFFFFFFFF)], 16_384, 8192).is_empty());
    }

    #[test]
    fn run_and_command_bounds_truncate_in_order() {
        // 2000 10x10 rectangles: 20_000 runs demanded, the cap wins.
        let commands: Vec<DrawCommand> = (0..2000)
            .map(|_| rect(0.0, 0.0, 10.0, 10.0, 0xFFFFFFFF))
            .collect();
        let runs = raster_runs(&commands, 1920, 1080);
        assert_eq!(runs.len(), MAX_RUNS_PER_FRAME);
        // The command bound: 4097 one-pixel rectangles consume 4096.
        let commands: Vec<DrawCommand> = (0..4097)
            .map(|_| rect(0.0, 0.0, 1.0, 1.0, 0xFFFFFFFF))
            .collect();
        assert_eq!(raster_runs(&commands, 1920, 1080).len(), 4096);
    }

    #[test]
    fn raw_run_storage_is_capped_before_the_upload_layout() {
        // Five full-screen rectangles demand 5 * 1080 runs * 1920
        // pixels * 4 raw bytes = ~40 MB of run storage: the raw cap
        // must bind before the 16,384-run count does.
        let commands: Vec<DrawCommand> = (0..5)
            .map(|_| rect(0.0, 0.0, 1920.0, 1080.0, 0xFFFFFFFF))
            .collect();
        let runs = raster_runs(&commands, 1920, 1080);
        let raw: u64 = runs.iter().map(|r| u64::from(r.picture.width) * 4).sum();
        assert!(raw <= MAX_UPLOAD_BYTES, "raw storage {raw}");
        assert!(runs.len() < MAX_RUNS_PER_FRAME, "runs {}", runs.len());
        assert!(runs.len() > 4 * 1080, "runs {}", runs.len());
    }

    fn one_run(width: u32) -> Run {
        Run {
            dest: [0, 0],
            picture: Picture {
                width,
                height: 1,
                pixels: vec![[0, 0, 0]; width as usize],
                alpha: vec![255; width as usize],
            },
        }
    }

    #[test]
    fn layout_packs_at_the_pitch_alignment_and_obeys_its_cap() {
        let runs = vec![one_run(10), one_run(300), one_run(10)];
        let (placed, total) = layout(&runs, 4, 1 << 20);
        assert_eq!(placed.len(), 3);
        // 10 texels = 40 bytes, pitched to 256; 300 texels = 1200 -> 1280.
        // Footprint offsets are placement-aligned (512) past the first.
        assert_eq!(placed[0].pitch, 256);
        assert_eq!(placed[1].pitch, 1280);
        assert_eq!(placed[0].offset, 0);
        assert_eq!(placed[1].offset, 512);
        assert_eq!(placed[2].offset, 2048);
        assert_eq!(total, 2048 + 256);
        let (placed, total) = layout(&runs, 4, 300);
        assert_eq!(placed.len(), 1);
        assert_eq!(total, 256);
    }
}
