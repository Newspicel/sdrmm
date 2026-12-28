use std::collections::HashMap;

use sdrmm_wire::{PatchGraph, Position, Size};

/// Room beside a face for its port names and the bend of a wire.
pub(super) const GAP_X: f32 = 140.0;
pub(super) const GAP_Y: f32 = 56.0;
const PART_GAP: f32 = 160.0;
const SHELF_W: f32 = 2400.0;
const SIDEWAYS_COST: f32 = 2.0;
const UPWARD_COST: f32 = 1.5;
const ORDER_SWEEPS: usize = 4;
const ALIGN_SWEEPS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub(super) const fn new(at: Position, size: Size) -> Self {
        Self {
            x: at.x,
            y: at.y,
            w: size.w,
            h: size.h,
        }
    }

    pub(super) fn right(self) -> f32 {
        self.x + self.w
    }

    pub(super) fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub(super) fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    fn around(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            w: self.right().max(other.right()) - x,
            h: self.bottom().max(other.bottom()) - y,
        }
    }
}

pub(super) fn bounds(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    rects.into_iter().reduce(Rect::around)
}

pub(super) fn rects(graph: &PatchGraph, sizes: &[Size]) -> Vec<Rect> {
    graph
        .nodes
        .iter()
        .zip(sizes)
        .map(|(node, size)| Rect::new(node.position, *size))
        .collect()
}

/// Every pair of nodes drawn over each other.
pub(super) fn overlaps(graph: &PatchGraph, sizes: &[Size]) -> Vec<(String, String)> {
    let rects = rects(graph, sizes);
    let mut found = Vec::new();
    for (at, rect) in rects.iter().enumerate() {
        for (other, against) in rects.iter().enumerate().skip(at + 1) {
            if rect.overlaps(*against) {
                found.push((graph.nodes[at].id.clone(), graph.nodes[other].id.clone()));
            }
        }
    }
    found
}

/// The place nearest `want` where it keeps its distance from everything in `taken`.
pub(super) fn free_spot(want: Rect, taken: &[Rect]) -> Position {
    let sides = taken
        .iter()
        .flat_map(|rect| [rect.right() + GAP_X, rect.x - GAP_X - want.w]);
    std::iter::once(want.x)
        .chain(sides)
        .map(|x| {
            let y = free_row(Rect { x, ..want }, taken);
            (cost(want, x, y), Position { x, y })
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(
            Position {
                x: want.x,
                y: want.y,
            },
            |(_, at)| at,
        )
}

fn cost(want: Rect, x: f32, y: f32) -> f32 {
    let down = y - want.y;
    let rows = if down < 0.0 {
        -down * UPWARD_COST
    } else {
        down
    };
    rows + (x - want.x).abs() * SIDEWAYS_COST
}

fn free_row(want: Rect, taken: &[Rect]) -> f32 {
    let mut blocked: Vec<(f32, f32)> = taken
        .iter()
        .filter(|rect| want.x < rect.right() + GAP_X && rect.x < want.right() + GAP_X)
        .map(|rect| (rect.y - GAP_Y - want.h, rect.bottom() + GAP_Y))
        .collect();
    blocked.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut run: Option<(f32, f32)> = None;
    for (top, bottom) in blocked {
        run = match run {
            Some((from, to)) if top < to => Some((from, to.max(bottom))),
            Some((from, to)) if from < want.y && want.y < to => return nearer(want.y, from, to),
            _ => Some((top, bottom)),
        };
    }
    match run {
        Some((from, to)) if from < want.y && want.y < to => nearer(want.y, from, to),
        _ => want.y,
    }
}

fn nearer(y: f32, above: f32, below: f32) -> f32 {
    if (y - above) * UPWARD_COST < below - y {
        above
    } else {
        below
    }
}

/// The wires between the nodes in `members`, as pairs of places in that list.
fn wires_among(graph: &PatchGraph, members: &[usize]) -> Vec<(usize, usize)> {
    let place: HashMap<&str, usize> = members
        .iter()
        .enumerate()
        .map(|(place, &node)| (graph.nodes[node].id.as_str(), place))
        .collect();
    let mut wires: Vec<(usize, usize)> = graph
        .edges
        .iter()
        .filter_map(|edge| {
            let from = *place.get(edge.from.node.as_str())?;
            let to = *place.get(edge.to.node.as_str())?;
            (from != to).then_some((from, to))
        })
        .collect();
    wires.sort_unstable();
    wires.dedup();
    wires
}

/// Lays `members` out left to right along their wires, the first corner at the origin.
fn flow(graph: &PatchGraph, sizes: &[Size], members: &[usize]) -> Vec<Position> {
    let wires = wires_among(graph, members);
    let sizes: Vec<Size> = members.iter().map(|&node| sizes[node]).collect();
    let mut at = vec![Position { x: 0.0, y: 0.0 }; members.len()];
    let (mut wired, mut loose) = (Vec::new(), Vec::new());
    for part in parts(members.len(), &wires) {
        if part.len() > 1 {
            wired.push(part);
        } else {
            loose.extend(part);
        }
    }
    let mut top = 0.0;
    for part in wired {
        layered(&part, &wires, &sizes, &mut at);
        top = settle_part(&part, &sizes, &mut at, top) + PART_GAP;
    }
    shelve(&loose, &sizes, &mut at, top);
    at
}

fn parts(count: usize, wires: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut root: Vec<usize> = (0..count).collect();
    for &(from, to) in wires {
        let (a, b) = (root[from], root[to]);
        let (keep, drop) = (a.min(b), a.max(b));
        root.iter_mut()
            .filter(|held| **held == drop)
            .for_each(|held| *held = keep);
    }
    let mut parts: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (node, root) in root.into_iter().enumerate() {
        parts[root].push(node);
    }
    parts.retain(|part| !part.is_empty());
    parts
}

fn settle_part(part: &[usize], sizes: &[Size], at: &mut [Position], top: f32) -> f32 {
    let Some(held) = bounds(part.iter().map(|&node| Rect::new(at[node], sizes[node]))) else {
        return top;
    };
    for &node in part {
        at[node].x -= held.x;
        at[node].y += top - held.y;
    }
    top + held.h
}

fn shelve(loose: &[usize], sizes: &[Size], at: &mut [Position], top: f32) {
    let (mut x, mut y, mut row) = (0.0, top, 0.0f32);
    for &node in loose {
        if x > 0.0 && x + sizes[node].w > SHELF_W {
            x = 0.0;
            y += row + GAP_Y;
            row = 0.0;
        }
        at[node] = Position { x, y };
        x += sizes[node].w + GAP_X;
        row = row.max(sizes[node].h);
    }
}

fn layered(part: &[usize], wires: &[(usize, usize)], sizes: &[Size], at: &mut [Position]) {
    let mut columns = ordered(part, wires, &ranks(part, wires));
    columns.retain(|column| !column.is_empty());
    let mut x = 0.0;
    for column in &columns {
        let mut y = 0.0;
        for &node in column {
            at[node] = Position { x, y };
            y += sizes[node].h + GAP_Y;
        }
        x += GAP_X + column.iter().map(|&node| sizes[node].w).fold(0.0, f32::max);
    }
    for sweep in 0..ALIGN_SWEEPS {
        let forward = sweep % 2 == 0;
        let mut pass: Vec<&Vec<usize>> = columns.iter().collect();
        if !forward {
            pass.reverse();
        }
        for column in pass {
            align(column, wires, sizes, at, forward);
        }
    }
}

/// How far down the flow each node sits. A source moves up next to what it first feeds.
fn ranks(part: &[usize], wires: &[(usize, usize)]) -> HashMap<usize, usize> {
    let mut rank: HashMap<usize, usize> = part.iter().map(|&node| (node, 0)).collect();
    for _ in 0..part.len() {
        let mut moved = false;
        for (from, to) in wires {
            if !(rank.contains_key(from) && rank.contains_key(to)) {
                continue;
            }
            let after = rank[from] + 1;
            if rank[to] < after && after < part.len() {
                rank.insert(*to, after);
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    for node in part {
        if wires.iter().any(|(_, to)| to == node) {
            continue;
        }
        let first = wires
            .iter()
            .filter(|(from, _)| from == node)
            .map(|(_, to)| rank[to])
            .min();
        if let Some(first) = first {
            rank.insert(*node, first.saturating_sub(1));
        }
    }
    rank
}

fn ordered(
    part: &[usize],
    wires: &[(usize, usize)],
    rank: &HashMap<usize, usize>,
) -> Vec<Vec<usize>> {
    let deepest = rank.values().copied().max().unwrap_or(0);
    let mut columns = vec![Vec::new(); deepest + 1];
    for node in part {
        columns[rank[node]].push(*node);
    }
    for sweep in 0..ORDER_SWEEPS {
        let row: HashMap<usize, f32> = columns
            .iter()
            .flat_map(|column| {
                let rows = column.len() as f32;
                column
                    .iter()
                    .enumerate()
                    .map(move |(row, node)| (*node, (row as f32 + 0.5) / rows))
            })
            .collect();
        for column in &mut columns {
            column.sort_by(|a, b| {
                let key = |node: &usize| {
                    mean(neighbours(*node, wires, sweep % 2 == 0).map(|other| row[&other]))
                        .unwrap_or(row[node])
                };
                key(a).total_cmp(&key(b))
            });
        }
    }
    columns
}

fn neighbours(
    node: usize,
    wires: &[(usize, usize)],
    upstream: bool,
) -> impl Iterator<Item = usize> {
    wires.iter().filter_map(move |&(from, to)| {
        if upstream {
            (to == node).then_some(from)
        } else {
            (from == node).then_some(to)
        }
    })
}

fn mean(values: impl Iterator<Item = f32>) -> Option<f32> {
    let (sum, count) = values.fold((0.0, 0.0), |(sum, count), value| (sum + value, count + 1.0));
    (count > 0.0).then(|| sum / count)
}

/// Moves a column towards the nodes it is wired to, keeping its order and its gaps.
fn align(
    column: &[usize],
    wires: &[(usize, usize)],
    sizes: &[Size],
    at: &mut [Position],
    upstream: bool,
) {
    let wanted: Vec<f32> = column
        .iter()
        .map(|&node| {
            mean(neighbours(node, wires, upstream).map(|other| at[other].y)).unwrap_or(at[node].y)
        })
        .collect();
    let mut rows = Vec::with_capacity(column.len());
    let mut clear = f32::NEG_INFINITY;
    for (&node, &want) in column.iter().zip(&wanted) {
        let y = want.max(clear);
        rows.push(y);
        clear = y + sizes[node].h + GAP_Y;
    }
    let shift = mean(wanted.iter().zip(&rows).map(|(want, row)| want - row)).unwrap_or(0.0);
    for (&node, row) in column.iter().zip(rows) {
        at[node].y = row + shift;
    }
}

/// Lays `members` out anew and answers how many moved. The block stays where it was, or goes
/// to the nearest room beside the nodes left alone.
pub(super) fn arrange(graph: &mut PatchGraph, sizes: &[Size], members: &[usize]) -> usize {
    let held = rects(graph, sizes);
    let Some(from) = bounds(members.iter().map(|&node| held[node])) else {
        return 0;
    };
    let kept: Vec<Rect> = (0..graph.nodes.len())
        .filter(|node| !members.contains(node))
        .map(|node| held[node])
        .collect();
    let laid = flow(graph, sizes, members);
    let block = bounds(
        members
            .iter()
            .zip(&laid)
            .map(|(&node, &at)| Rect::new(at, sizes[node])),
    )
    .unwrap_or(from);
    let corner = free_spot(
        Rect {
            x: from.x,
            y: from.y,
            ..block
        },
        &kept,
    );
    let mut moved = 0;
    for (&node, at) in members.iter().zip(laid) {
        let to = whole(Position {
            x: corner.x + at.x - block.x,
            y: corner.y + at.y - block.y,
        });
        moved += usize::from(graph.nodes[node].position != to);
        graph.nodes[node].position = to;
    }
    moved
}

fn whole(at: Position) -> Position {
    Position {
        x: at.x.round(),
        y: at.y.round(),
    }
}

/// Places `fresh` nodes: one with a wish as near to it as there is room, the others beside
/// what they are wired to, and a group wired to nothing on the canvas below it.
pub(super) fn place(
    graph: &mut PatchGraph,
    sizes: &[Size],
    fresh: &[usize],
    wishes: &HashMap<usize, Position>,
) {
    let mut taken: Vec<usize> = (0..graph.nodes.len())
        .filter(|node| !fresh.contains(node))
        .collect();
    for (&node, wish) in fresh
        .iter()
        .filter_map(|node| Some((node, wishes.get(node)?)))
    {
        put(graph, sizes, &mut taken, node, *wish);
    }
    let mut waiting: Vec<usize> = fresh
        .iter()
        .copied()
        .filter(|node| !wishes.contains_key(node))
        .collect();
    while let Some((next, wish)) = waiting
        .iter()
        .enumerate()
        .find_map(|(at, &node)| Some((at, beside(graph, sizes, &taken, node)?)))
    {
        let node = waiting.remove(next);
        put(graph, sizes, &mut taken, node, wish);
    }
    if waiting.is_empty() {
        return;
    }
    let held = rects(graph, sizes);
    let below =
        bounds(taken.iter().map(|&node| held[node])).map_or(Position { x: 0.0, y: 0.0 }, |all| {
            Position {
                x: all.x,
                y: all.bottom() + PART_GAP,
            }
        });
    for &node in &waiting {
        graph.nodes[node].position = below;
    }
    arrange(graph, sizes, &waiting);
}

fn put(
    graph: &mut PatchGraph,
    sizes: &[Size],
    taken: &mut Vec<usize>,
    node: usize,
    wish: Position,
) {
    let held: Vec<Rect> = taken
        .iter()
        .map(|&other| Rect::new(graph.nodes[other].position, sizes[other]))
        .collect();
    let spot = free_spot(Rect::new(wish, sizes[node]), &held);
    graph.nodes[node].position = whole(spot);
    taken.push(node);
}

fn beside(graph: &PatchGraph, sizes: &[Size], taken: &[usize], node: usize) -> Option<Position> {
    let id = &graph.nodes[node].id;
    let placed = |other: &str| {
        taken
            .iter()
            .find(|&&held| graph.nodes[held].id == other)
            .map(|&held| Rect::new(graph.nodes[held].position, sizes[held]))
    };
    let sources: Vec<Rect> = graph
        .edges
        .iter()
        .filter(|edge| edge.to.node == *id)
        .filter_map(|edge| placed(&edge.from.node))
        .collect();
    if let Some(right) = sources.iter().map(|rect| rect.right()).reduce(f32::max) {
        let y = sources.iter().map(|rect| rect.y).fold(f32::MAX, f32::min);
        return Some(Position {
            x: right + GAP_X,
            y,
        });
    }
    graph
        .edges
        .iter()
        .filter(|edge| edge.from.node == *id)
        .filter_map(|edge| placed(&edge.to.node))
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .map(|rect| Position {
            x: rect.x - GAP_X - sizes[node].w,
            y: rect.y,
        })
}

#[cfg(test)]
mod tests;
