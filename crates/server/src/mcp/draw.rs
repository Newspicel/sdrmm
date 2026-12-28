use sdrmm_wire::{NodeCategory, PatchGraph, PortDirection, PortType, Size};

use super::{
    font::{self, ADVANCE, GLYPH_H},
    layout::{self, Rect},
    signals::Sweep,
};

type Color = [u8; 3];

const PAPER: Color = [246, 247, 248];
const INK: Color = [28, 32, 36];
const FAINT: Color = [205, 210, 214];
const CLASH: Color = [214, 40, 40];
const TRACE: Color = [23, 104, 140];
const FLOOR: Color = [190, 120, 30];

const MAX_SIDE: f32 = 1500.0;
const MARGIN: f32 = 24.0;
const MAX_SCALE: f32 = 0.65;
const PLOT_W: usize = 1200;
const PLOT_H: usize = 420;
const PLOT_LEFT: usize = 64;
const PLOT_FOOT: usize = 28;
const TICKS: usize = 6;

struct Raster {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

impl Raster {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            rgb: PAPER.repeat(w * h),
        }
    }

    fn dot(&mut self, x: i32, y: i32, color: Color) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x < self.w && y < self.h {
            let at = (y * self.w + x) * 3;
            self.rgb[at..at + 3].copy_from_slice(&color);
        }
    }

    fn fill(&mut self, (x, y): (i32, i32), (w, h): (i32, i32), color: Color) {
        for row in y..y + h {
            for column in x..x + w {
                self.dot(column, row, color);
            }
        }
    }

    fn frame(&mut self, at: (i32, i32), (w, h): (i32, i32), color: Color) {
        let (x, y) = at;
        self.fill(at, (w, 2), color);
        self.fill((x, y + h - 2), (w, 2), color);
        self.fill(at, (2, h), color);
        self.fill((x + w - 2, y), (2, h), color);
    }

    fn line(&mut self, from: (f32, f32), to: (f32, f32), color: Color) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let steps = dx.abs().max(dy.abs()).ceil().max(1.0);
        for step in 0..=steps as usize {
            let along = step as f32 / steps;
            let (x, y) = (from.0 + dx * along, from.1 + dy * along);
            self.fill((x as i32, y as i32), (2, 2), color);
        }
    }

    fn text(&mut self, (x, y): (i32, i32), text: &str, room: i32, color: Color) {
        let fits = usize::try_from(room / ADVANCE).unwrap_or(0);
        for (place, letter) in text.chars().take(fits).enumerate() {
            let left = x + place as i32 * ADVANCE;
            for (row, bits) in font::glyph(letter).into_iter().enumerate() {
                for column in (0..5).filter(|column| bits & (0b10000 >> column) != 0) {
                    self.fill(
                        (left + column * font::SCALE, y + row as i32 * font::SCALE),
                        (font::SCALE, font::SCALE),
                        color,
                    );
                }
            }
        }
    }

    fn png(&self) -> Result<Vec<u8>, String> {
        let side = |length: usize| u32::try_from(length).map_err(|err| err.to_string());
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, side(self.w)?, side(self.h)?);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|err| err.to_string())?;
        writer
            .write_image_data(&self.rgb)
            .map_err(|err| err.to_string())?;
        writer.finish().map_err(|err| err.to_string())?;
        Ok(out)
    }
}

const fn tint(category: NodeCategory) -> Color {
    match category {
        NodeCategory::Source => [206, 226, 240],
        NodeCategory::Channel => [238, 222, 206],
        NodeCategory::Encoder => [240, 212, 226],
        NodeCategory::Tool => [224, 216, 240],
        NodeCategory::Output => [212, 234, 218],
    }
}

const fn stroke(port: PortType) -> Color {
    match port {
        PortType::Iq => [36, 113, 163],
        PortType::Baseband => [23, 140, 160],
        PortType::Audio => [40, 135, 80],
        PortType::Events => [170, 115, 20],
        PortType::Video => [205, 95, 20],
        PortType::Control => [120, 80, 180],
        PortType::Array => [70, 70, 170],
        PortType::Transmit => [200, 60, 130],
        PortType::Position | PortType::Bearing | PortType::Pointing => [40, 140, 130],
    }
}

struct View {
    from: Rect,
    scale: f32,
}

impl View {
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        (
            (x - self.from.x) * self.scale + MARGIN,
            (y - self.from.y) * self.scale + MARGIN,
        )
    }
}

/// The canvas as boxes and wires, `shown` filling the picture. Nodes on top of others are red.
pub(super) fn canvas(
    graph: &PatchGraph,
    sizes: &[Size],
    shown: &[usize],
) -> Result<Vec<u8>, String> {
    let rects = layout::rects(graph, sizes);
    let from = layout::bounds(shown.iter().map(|&at| rects[at])).ok_or("the canvas is empty")?;
    let scale = (MAX_SIDE / from.w.max(from.h)).min(MAX_SCALE);
    let view = View { from, scale };
    let side = |length: f32| (length * scale + 2.0 * MARGIN).ceil() as usize;
    let mut raster = Raster::new(side(from.w), side(from.h));
    let clashes = layout::overlaps(graph, sizes);
    for (node, rect) in graph.nodes.iter().zip(&rects) {
        let (x, y) = view.at(rect.x, rect.y);
        let (at, size) = (
            (x as i32, y as i32),
            ((rect.w * scale) as i32, (rect.h * scale) as i32),
        );
        raster.fill(at, size, tint(node.body.category()));
        let clash = clashes.iter().any(|(a, b)| *a == node.id || *b == node.id);
        raster.frame(at, size, if clash { CLASH } else { FAINT });
    }
    wires(&mut raster, graph, &rects, &view);
    for (node, rect) in graph.nodes.iter().zip(&rects) {
        let (x, y) = view.at(rect.x, rect.y);
        let (x, y) = (x as i32 + 6, y as i32 + 6);
        let room = (rect.w * scale) as i32 - 8;
        let label = super::look::title(node);
        raster.text((x, y), &label, room, INK);
        let whole = node.id.len() as i32 * ADVANCE <= room;
        if whole && rect.h * scale > (3 * GLYPH_H + 12) as f32 {
            raster.text((x, y + GLYPH_H + 6), &node.id, room, INK);
        }
    }
    raster.png()
}

fn wires(raster: &mut Raster, graph: &PatchGraph, rects: &[Rect], view: &View) {
    let find = |id: &str| graph.nodes.iter().position(|node| node.id == id);
    for edge in &graph.edges {
        let (Some(from), Some(to)) = (find(&edge.from.node), find(&edge.to.node)) else {
            continue;
        };
        let color = graph.nodes[from]
            .body
            .ports(None)
            .iter()
            .find(|port| port.direction == PortDirection::Out && port.name == edge.from.port)
            .map_or(INK, |port| stroke(port.port_type));
        let (a, b) = (rects[from], rects[to]);
        let inset = |rect: Rect| rect.y + (rect.h / 2.0).min(40.0);
        raster.line(view.at(a.right(), inset(a)), view.at(b.x, inset(b)), color);
    }
}

pub(super) fn spectrum(sweep: &Sweep, floor_db: Option<f64>) -> Result<Vec<u8>, String> {
    let mut raster = Raster::new(PLOT_W, PLOT_H);
    let (width, height) = (PLOT_W - PLOT_LEFT, PLOT_H - PLOT_FOOT);
    let mut column = vec![f32::NEG_INFINITY; width];
    sdrmm_dsp::decimate_signal(&sweep.db, f32::NEG_INFINITY, &mut column);
    let finite = || column.iter().copied().filter(|db| db.is_finite());
    let top = (finite().fold(f32::NEG_INFINITY, f32::max) / 10.0).ceil() * 10.0;
    let bottom = (finite().fold(f32::INFINITY, f32::min) / 10.0).floor() * 10.0;
    if !(top.is_finite() && bottom.is_finite()) {
        return Err("the spectrum is empty".to_owned());
    }
    let span = (top - bottom).max(10.0);
    let row = |db: f32| ((top - db) / span * (height - 1) as f32).clamp(0.0, height as f32);
    let left = PLOT_LEFT as f32;
    for tick in 0..=TICKS {
        let share = tick as f32 / TICKS as f32;
        let db = top - span * share;
        raster.line((left, row(db)), (PLOT_W as f32, row(db)), FAINT);
        let label_y = (row(db) as i32 - GLYPH_H / 2).clamp(0, height as i32 - GLYPH_H);
        raster.text((2, label_y), &format!("{db:.0}"), PLOT_LEFT as i32, INK);
        let mhz = (sweep.low_hz() + sweep.span_hz * f64::from(share)) / 1e6;
        let label = format!("{mhz:.4}");
        let wide = label.len() as i32 * ADVANCE;
        let x = (left + share * width as f32) as i32 - wide / 2;
        raster.text(
            (
                x.clamp(PLOT_LEFT as i32, PLOT_W as i32 - wide),
                height as i32 + 8,
            ),
            &label,
            wide,
            INK,
        );
    }
    if let Some(floor) = floor_db {
        raster.line(
            (left, row(floor as f32)),
            (PLOT_W as f32, row(floor as f32)),
            FLOOR,
        );
    }
    for (x, pair) in column.windows(2).enumerate() {
        let x = left + x as f32;
        raster.line((x, row(pair[0])), (x + 1.0, row(pair[1])), TRACE);
    }
    raster.png()
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::WorkspaceSnapshot;

    use super::*;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G'];

    #[test]
    fn a_canvas_becomes_a_picture_and_an_empty_one_says_so() {
        let graph = WorkspaceSnapshot::starter().graph;
        let sizes = vec![Size { w: 300.0, h: 200.0 }; graph.nodes.len()];
        let all: Vec<usize> = (0..graph.nodes.len()).collect();
        assert!(
            canvas(&graph, &sizes, &all)
                .expect("drawn")
                .starts_with(PNG)
        );
        assert!(canvas(&PatchGraph::default(), &[], &[]).is_err());
    }

    #[test]
    fn a_spectrum_becomes_a_picture() {
        let sweep = Sweep {
            center_hz: 100e6,
            span_hz: 2e6,
            db: (0..4096).map(|bin| -100.0 + (bin % 40) as f32).collect(),
        };
        assert!(
            spectrum(&sweep, Some(-90.0))
                .expect("drawn")
                .starts_with(PNG)
        );
    }
}
