//! Pure grid solver for Start tile movement: a frozen snapshot per drag, a direct swap when the target holds a matching
//! tile, a collision push otherwise, and empty-strip compaction. Cells are 1x1 = one Small tile; anything larger keeps
//! even coordinates. No Win32 here, so the rules are tested on any host.

/// Which way a group grows: 8.1 rightward in 2-column strips (fixed even rows), 10 downward (fixed even columns).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flow {
    Horizontal,
    Vertical,
}

/// A tile on a group's cell grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tile {
    pub id: usize,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Tile {
    pub(crate) const fn new(id: usize, x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { id, x, y, w, h }
    }
    pub(crate) const fn right(self) -> i32 { self.x + self.w }
    pub(crate) const fn bottom(self) -> i32 { self.y + self.h }
    pub(crate) fn overlaps(self, o: Self) -> bool {
        self.x < o.right() && self.right() > o.x && self.y < o.bottom() && self.bottom() > o.y
    }
    fn small(self) -> bool { self.w == 1 && self.h == 1 }
}

/// One group during a drag: the tiles frozen where they were, the dragged tile's own cell, and the group's bounds.
#[derive(Clone, Debug)]
pub(crate) struct Group {
    pub flow: Flow,
    pub rows: i32,
    pub cols: i32,
    tiles: Vec<Tile>,
    origin: Option<Tile>,
}

impl Group {
    /// `tiles` excludes the moved tile; `origin` is its pre-drag cell (None for resize/cross-group). Horizontal bounds
    /// live in `rows` (cols unbounded); vertical bounds in `cols` (rows unbounded).
    pub(crate) fn new(flow: Flow, rows: i32, cols: i32, tiles: Vec<Tile>, origin: Option<Tile>) -> Self {
        let (rows, cols) = match flow {
            Flow::Horizontal => ((rows.max(2)) & !1, cols.max(0)),
            Flow::Vertical => (rows.max(0), (cols.max(2)) & !1),
        };
        Self { flow, rows, cols, tiles, origin }
    }

    /// Every tile where it was before the drag, dragged one included: dropping back restores exactly this.
    pub(crate) fn snapshot(&self) -> Vec<Tile> {
        let mut v = self.tiles.clone();
        v.extend(self.origin);
        v.sort_by_key(|t| t.id);
        v
    }

    pub(crate) fn size_of(&self, id: usize) -> Option<(i32, i32)> {
        self.tiles.iter().chain(self.origin.iter()).find(|t| t.id == id).map(|t| (t.w, t.h))
    }

    /// Layout for dragged tile `id` (w x h) whose snapped top-left lands at cell (x, y), always solved from the frozen
    /// snapshot, so moving across a crowded group and back restores every other tile.
    pub(crate) fn solve(&self, id: usize, w: i32, h: i32, x: i32, y: i32) -> Option<Vec<Tile>> {
        let (x, y) = self.snap(x, y, w, h)?;
        let d = Tile::new(id, x, y, w, h);
        if let Some(o) = self.origin {
            if o.id == id && o.w == w && o.h == h && o.x == x && o.y == y && valid(self.flow, self.rows, self.cols, &self.snapshot()) {
                return Some(self.snapshot());
            }
        }
        let out = self.swap(d).unwrap_or_else(|| self.push(d));
        valid(self.flow, self.rows, self.cols, &out).then_some(out)
    }

    /// The same, from a visual center in cell units.
    pub(crate) fn solve_center(&self, id: usize, w: i32, h: i32, cx: f32, cy: f32) -> Option<Vec<Tile>> {
        self.solve(id, w, h, (cx - w as f32 / 2.0).round() as i32, (cy - h as f32 / 2.0).round() as i32)
    }

    /// Snaps to an aligned origin inside the group; None when the tile cannot fit the fixed bound.
    pub(crate) fn snap(&self, x: i32, y: i32, w: i32, h: i32) -> Option<(i32, i32)> {
        if w <= 0 || h <= 0 || w > 64 || h > 64 {
            return None;
        }
        let small = w == 1 && h == 1;
        let even = |v: i32| if small { v.max(0) } else { ((v.max(0) + 1) / 2) * 2 };
        match self.flow {
            Flow::Horizontal => {
                if h > self.rows {
                    return None;
                }
                let yy = even(y).min((self.rows - h).max(0));
                (!small && yy % 2 != 0).then_some(None).unwrap_or(Some((even(x), yy)))
            }
            Flow::Vertical => {
                if w > self.cols {
                    return None;
                }
                let xx = even(x).min((self.cols - w).max(0));
                (!small && xx % 2 != 0).then_some(None).unwrap_or(Some((xx, even(y))))
            }
        }
    }

    /// Direct swap: the dragged tile's old cell holds exactly one same-size tile (or a Medium's worth of Small tiles
    /// filling the target), and the two rects trade places without touching a third tile.
    fn swap(&self, d: Tile) -> Option<Vec<Tile>> {
        let o = self.origin?;
        if o.id != d.id || o.w != d.w || o.h != d.h {
            return None;
        }
        if (o.x, o.y) == (d.x, d.y) || self.tiles.iter().any(|t| t.overlaps(o)) {
            return None;
        }
        let covered: Vec<Tile> = self.tiles.iter().copied().filter(|t| t.overlaps(d)).collect();
        let inside = |t: &Tile| t.x >= d.x && t.y >= d.y && t.right() <= d.right() && t.bottom() <= d.bottom();
        let whole = covered.len() == 1 && covered[0].w == d.w && covered[0].h == d.h;
        let smalls = d.w == 2 && d.h == 2 && covered.len() == 4 && covered.iter().all(|t| t.small() && inside(t));
        if !whole && !smalls {
            return None;
        }
        let mut out: Vec<Tile> = self.tiles.clone();
        for t in &mut out {
            if t.overlaps(d) {
                // Keep each Small tile's quadrant, so a 2x2 cluster lands as a cluster in the dragged tile's old cell.
                t.x = o.x + (t.x - d.x);
                t.y = o.y + (t.y - d.y);
            }
        }
        out.push(d);
        out.sort_by_key(|t| t.id);
        valid(self.flow, self.rows, self.cols, &out).then_some(out)
    }

    /// Collision cascade: the dragged tile stays fixed; overlapping tiles take the next aligned slot in reading order, cascading.
    fn push(&self, d: Tile) -> Vec<Tile> {
        let mut out = self.tiles.clone();
        out.push(d);
        out.sort_by_key(|t| t.id);
        let mut settled: Vec<usize> = vec![d.id];
        let mut pending: Vec<usize> = out.iter().filter(|t| t.id != d.id && t.overlaps(d)).map(|t| t.id).collect();
        let cap = 4096 + out.len() * 256;
        for _ in 0..cap {
            if pending.is_empty() {
                break;
            }
            pending.sort_by_key(|id| {
                let t = out.iter().find(|t| t.id == *id).copied().unwrap_or(Tile::new(*id, 0, 0, 1, 1));
                (self.key(t), *id)
            });
            pending.dedup();
            let id = pending.remove(0);
            if settled.contains(&id) {
                continue;
            }
            let Some(idx) = out.iter().position(|t| t.id == id) else { continue };
            let cur = out[idx];
            let Some((nx, ny)) = self.forward_slot(&out, &settled, id, cur.w, cur.h, self.key(cur)) else { break };
            out[idx].x = nx;
            out[idx].y = ny;
            let moved = out[idx];
            settled.push(id);
            for o in &out {
                if o.id == id || settled.contains(&o.id) {
                    continue;
                }
                if o.overlaps(moved) && !pending.contains(&o.id) {
                    pending.push(o.id);
                }
            }
        }
        out.sort_by_key(|t| t.id);
        out
    }

    /// Reading order key: 8.1 reads column strips (x/2) then rows; 10 reads row bands (y/2) then columns.
    fn key(&self, t: Tile) -> (i32, i32, i32) {
        match self.flow {
            Flow::Horizontal => (t.x / 2, t.y, t.x.rem_euclid(2)),
            Flow::Vertical => (t.y / 2, t.y.rem_euclid(2), t.x),
        }
    }

    /// First aligned candidate slot strictly after `after` that overlaps no fixed (settled) tile.
    fn forward_slot(&self, out: &[Tile], settled: &[usize], id: usize, w: i32, h: i32, after: (i32, i32, i32)) -> Option<(i32, i32)> {
        let small = w == 1 && h == 1;
        let free = |x: i32, y: i32| {
            let cand = Tile::new(id, x, y, w, h);
            !out.iter().any(|o| o.id != id && settled.contains(&o.id) && o.overlaps(cand))
        };
        match self.flow {
            Flow::Horizontal => {
                if h > self.rows {
                    return None;
                }
                let y_step = if small { 1 } else { 2 };
                let offs = if small { 2 } else { 1 };
                for strip in after.0.max(0)..after.0.max(0) + 1024 {
                    for y in (0..=(self.rows - h)).step_by(y_step) {
                        for off in 0..offs {
                            let key = (strip, y, off);
                            if key <= after {
                                continue;
                            }
                            let x = strip * 2 + off;
                            if free(x, y) {
                                return Some((x, y));
                            }
                        }
                    }
                }
                None
            }
            Flow::Vertical => {
                if w > self.cols {
                    return None;
                }
                let offs = if small { 2 } else { 1 };
                let x_step = if small { 1 } else { 2 };
                for band in after.0.max(0)..after.0.max(0) + 1024 {
                    for off in 0..offs {
                        for x in (0..=(self.cols - w)).step_by(x_step) {
                            let key = (band, off, x);
                            if key <= after {
                                continue;
                            }
                            let y = band * 2 + off;
                            if free(x, y) {
                                return Some((x, y));
                            }
                        }
                    }
                }
                None
            }
        }
    }
}

/// Collapses empty 2-wide column strips (8.1) or 2-tall row bands (10); partial strips and geometry gaps stay intact.
pub(crate) fn compact(flow: Flow, tiles: &[Tile]) -> Vec<Tile> {
    let band = |t: &Tile| match flow {
        Flow::Horizontal => (t.x.div_euclid(2), (t.x + t.w - 1).div_euclid(2)),
        Flow::Vertical => (t.y.div_euclid(2), (t.y + t.h - 1).div_euclid(2)),
    };
    let mut used: Vec<i32> = tiles.iter().flat_map(|t| {
        let (a, b) = band(t);
        a..=b
    }).collect();
    used.sort_unstable();
    used.dedup();
    let mut out: Vec<Tile> = tiles.iter().map(|t| {
        let (a, _) = band(t);
        let rank = used.iter().position(|&u| u == a).unwrap_or(0) as i32;
        if rank == a {
            return *t;
        }
        let mut t = *t;
        match flow {
            Flow::Horizontal => t.x -= (a - rank) * 2,
            Flow::Vertical => t.y -= (a - rank) * 2,
        }
        t
    }).collect();
    out.sort_by_key(|t| t.id);
    out
}

/// Zero overlap, even alignment for every non-Small tile, and inside the group's fixed bound.
pub(crate) fn valid(flow: Flow, rows: i32, cols: i32, tiles: &[Tile]) -> bool {
    let (rows, cols) = match flow {
        Flow::Horizontal => (rows.max(2) & !1, cols.max(0)),
        Flow::Vertical => (rows.max(0), cols.max(2) & !1),
    };
    for (i, t) in tiles.iter().enumerate() {
        if t.w <= 0 || t.h <= 0 || t.x < 0 || t.y < 0 {
            return false;
        }
        if !t.small() && (t.x.rem_euclid(2) != 0 || t.y.rem_euclid(2) != 0) {
            return false;
        }
        match flow {
            Flow::Horizontal if t.y + t.h > rows => return false,
            Flow::Vertical if t.x + t.w > cols => return false,
            _ => {}
        }
        if tiles[i + 1..].iter().any(|o| t.overlaps(*o)) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: usize, x: i32, y: i32, w: i32, h: i32) -> Tile { Tile::new(id, x, y, w, h) }

    fn check(flow: Flow, rows: i32, cols: i32, tiles: &[Tile], snapshot: &[Tile]) {
        assert!(valid(flow, rows, cols, tiles), "invalid layout: {tiles:?}");
        let mut a: Vec<(usize, i32, i32)> = snapshot.iter().map(|t| (t.id, t.w, t.h)).collect();
        let mut b: Vec<(usize, i32, i32)> = tiles.iter().map(|t| (t.id, t.w, t.h)).collect();
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b, "tiles lost or resized");
    }

    #[test]
    fn medium_on_medium_swaps_without_moving_a_third_tile() {
        let g = Group::new(Flow::Horizontal, 6, 0, vec![t(0, 0, 0, 2, 2), t(2, 4, 0, 2, 2)], Some(t(1, 2, 0, 2, 2)));
        let out = g.solve(1, 2, 2, 0, 0).unwrap();
        check(Flow::Horizontal, 6, 0, &out, &g.snapshot());
        assert_eq!(out, vec![t(0, 2, 0, 2, 2), t(1, 0, 0, 2, 2), t(2, 4, 0, 2, 2)]);
    }

    #[test]
    fn medium_onto_2x2_small_cluster_swaps_the_cluster_preserving_quadrants() {
        let smalls = vec![t(10, 2, 0, 1, 1), t(11, 3, 0, 1, 1), t(12, 2, 1, 1, 1), t(13, 3, 1, 1, 1), t(14, 4, 0, 2, 2)];
        let g = Group::new(Flow::Horizontal, 6, 0, smalls, Some(t(1, 0, 0, 2, 2)));
        let out = g.solve(1, 2, 2, 2, 0).unwrap();
        check(Flow::Horizontal, 6, 0, &out, &g.snapshot());
        let at = |id: usize| out.iter().find(|t| t.id == id).copied().unwrap();
        assert_eq!((at(1).x, at(1).y), (2, 0));
        assert_eq!((at(10).x, at(10).y), (0, 0));
        assert_eq!((at(11).x, at(11).y), (1, 0));
        assert_eq!((at(12).x, at(12).y), (0, 1));
        assert_eq!((at(13).x, at(13).y), (1, 1));
        assert_eq!((at(14).x, at(14).y), (4, 0), "a tile outside the swap must not move");
    }

    #[test]
    fn snapshot_reversibility_across_a_crowded_group() {
        let tiles = vec![t(0, 0, 0, 2, 2), t(2, 2, 0, 2, 2), t(3, 4, 0, 2, 2), t(4, 0, 4, 4, 2), t(5, 4, 2, 1, 1), t(6, 5, 3, 1, 1)];
        let origin = t(1, 2, 2, 2, 2);
        let g = Group::new(Flow::Horizontal, 6, 0, tiles, Some(origin));
        let before = g.snapshot();
        assert!(valid(Flow::Horizontal, 6, 0, &before), "fixture itself must be a valid layout");
        for (x, y) in [(0, 0), (2, 0), (4, 0), (0, 2), (4, 2), (6, 0)] {
            if let Some(out) = g.solve(1, 2, 2, x, y) { check(Flow::Horizontal, 6, 0, &out, &before); }
        }
        let back = g.solve(1, 2, 2, origin.x, origin.y).unwrap();
        assert_eq!(back, before, "dragging away and back must restore every tile exactly");
    }

    #[test]
    fn wide_and_large_cascade_pushes_into_following_column_strips() {
        // Row bound 2 forces every Medium in the first strip area to wrap into later strips.
        let g = Group::new(Flow::Horizontal, 2, 0, vec![t(0, 0, 0, 2, 2), t(2, 2, 0, 2, 2), t(3, 4, 0, 2, 2)], Some(t(1, 8, 0, 4, 2)));
        let out = g.solve(1, 4, 2, 0, 0).unwrap();
        check(Flow::Horizontal, 2, 0, &out, &g.snapshot());
        let at = |id: usize| out.iter().find(|t| t.id == id).copied().unwrap();
        assert_eq!((at(1).x, at(1).y), (0, 0), "the dragged Wide is fixed at its target");
        assert!(out.iter().all(|t| t.id == 1 || t.x >= 4), "displaced tiles move into later strips: {out:?}");
        // A Large dropped into a 6-row group with Mediums pushes them cleanly below/right.
        let g = Group::new(Flow::Horizontal, 6, 0, vec![t(0, 0, 0, 2, 2), t(2, 2, 0, 2, 2), t(3, 4, 0, 2, 2), t(4, 0, 2, 2, 2)], Some(t(1, 8, 0, 4, 4)));
        let out = g.solve(1, 4, 4, 0, 0).unwrap();
        check(Flow::Horizontal, 6, 0, &out, &g.snapshot());
        let at = |id: usize| out.iter().find(|t| t.id == id).copied().unwrap();
        assert_eq!((at(1).x, at(1).y), (0, 0), "the dragged Large is fixed at its target");
        assert_ne!((at(0).x, at(0).y), (0, 0), "the top-left Medium is pushed out from under the Large");
        assert!(out.iter().all(|t| t.id == 1 || t.x >= 4 || t.y >= 4), "displaced tiles clear the Large: {out:?}");
    }

    #[test]
    fn vertical_cascade_pushes_down_inside_fixed_columns() {
        // The target holds a Wide, so this is a collision cascade rather than a same-size swap.
        let g = Group::new(Flow::Vertical, 0, 6, vec![t(0, 0, 0, 4, 2), t(2, 0, 2, 2, 2), t(3, 0, 4, 2, 2), t(4, 0, 6, 2, 2)], Some(t(1, 0, 8, 2, 2)));
        let before = g.snapshot();
        assert!(valid(Flow::Vertical, 0, 6, &before));
        let out = g.solve(1, 2, 2, 0, 0).unwrap();
        check(Flow::Vertical, 0, 6, &out, &before);
        let at = |id: usize| out.iter().find(|t| t.id == id).copied().unwrap();
        assert_eq!((at(1).x, at(1).y), (0, 0), "the dragged tile lands at its target");
        assert_eq!((at(0).x, at(0).y), (2, 0), "the displaced Wide slides right inside the same row band");
        assert_eq!((at(2).x, at(2).y), (0, 2), "a tile that does not collide stays put");
        assert!(out.iter().all(|t| t.x + t.w <= 6 && t.y >= 0));
        // Vertical Medium <-> Medium direct swap.
        let g = Group::new(Flow::Vertical, 0, 6, vec![t(0, 0, 2, 2, 2)], Some(t(1, 0, 0, 2, 2)));
        let out = g.solve(1, 2, 2, 0, 2).unwrap();
        assert_eq!(out, vec![t(0, 0, 0, 2, 2), t(1, 0, 2, 2, 2)]);
    }

    #[test]
    fn free_spaces_and_partial_small_blocks_are_preserved() {
        // Two Small tiles in a macro-cell leave the bottom quadrants free; another tile fills one hole without disturbing them.
        let g = Group::new(Flow::Horizontal, 4, 0, vec![t(0, 0, 0, 1, 1), t(1, 1, 0, 1, 1), t(3, 4, 0, 4, 2)], Some(t(2, 6, 2, 1, 1)));
        let out = g.solve(2, 1, 1, 0, 1).unwrap();
        check(Flow::Horizontal, 4, 0, &out, &g.snapshot());
        let at = |id: usize| out.iter().find(|t| t.id == id).copied().unwrap();
        assert_eq!((at(2).x, at(2).y), (0, 1));
        assert_eq!((at(0).x, at(0).y), (0, 0));
        assert_eq!((at(1).x, at(1).y), (1, 0));
        assert!(!out.iter().any(|t| t.x == 1 && t.y == 1), "the remaining free quadrant stays empty");
        // Dropping into an open slot leaves an adjacent 2x2 geometry hole intact.
        let g = Group::new(Flow::Horizontal, 4, 0, vec![t(0, 0, 0, 2, 2), t(2, 4, 0, 4, 2)], Some(t(1, 0, 4, 2, 2)));
        let out = g.solve(1, 2, 2, 2, 2).unwrap();
        assert_eq!(out, vec![t(0, 0, 0, 2, 2), t(1, 2, 2, 2, 2), t(2, 4, 0, 4, 2)]);
    }

    #[test]
    fn empty_track_compaction_collapses_only_empty_strips_and_bands() {
        let tiles = vec![t(0, 0, 0, 2, 2), t(1, 4, 0, 2, 2), t(2, 6, 0, 2, 2)];
        let c = compact(Flow::Horizontal, &tiles);
        assert_eq!(c, vec![t(0, 0, 0, 2, 2), t(1, 2, 0, 2, 2), t(2, 4, 0, 2, 2)]);
        let partial = vec![t(0, 0, 0, 2, 2), t(1, 2, 0, 1, 1), t(2, 4, 0, 2, 2)];
        assert_eq!(compact(Flow::Horizontal, &partial), partial, "a partially filled strip is not collapsed");
        let v = compact(Flow::Vertical, &[t(0, 0, 0, 2, 2), t(1, 0, 4, 2, 2)]);
        assert_eq!(v, vec![t(0, 0, 0, 2, 2), t(1, 0, 2, 2, 2)]);
        let vp = compact(Flow::Vertical, &[t(0, 0, 0, 2, 2), t(1, 0, 2, 1, 1), t(2, 0, 4, 2, 2)]);
        assert_eq!(vp, vec![t(0, 0, 0, 2, 2), t(1, 0, 2, 1, 1), t(2, 0, 4, 2, 2)]);
    }

    #[test]
    fn resize_snaps_even_clamps_inside_rows_and_pushes_neighbours_cleanly() {
        let rows = 8;
        let tiles = vec![t(0, 2, 4, 2, 2), t(2, 0, 0, 2, 2)];
        let g = Group::new(Flow::Horizontal, rows, 0, tiles, None);
        let mut expected = g.snapshot();
        expected.push(t(1, 0, 0, 4, 4)); // the resized tile replaces its own old footprint at the new size
        let out = g.solve(1, 4, 4, 1, rows - 1).unwrap();
        check(Flow::Horizontal, rows, 0, &out, &expected);
        let at = |id: usize| out.iter().find(|t| t.id == id).copied().unwrap();
        assert_eq!((at(1).x, at(1).y), (2, 4), "growing at (1, max_rows-1) snaps to even and clamps inside max_rows");
        assert_ne!((at(0).x, at(0).y), (2, 4), "the colliding neighbour is pushed");
        assert_eq!((at(2).x, at(2).y), (0, 0), "a non-colliding tile stays put");
        // Horizontal snap clamps an odd row inside the bound; Medium targets always land on even cells.
        assert_eq!(g.snap(3, 5, 2, 2), Some((4, 6)));
        assert_eq!(g.snap(1, 7, 2, 2), Some((2, 6)));
    }

    #[test]
    fn random_operations_keep_invariants() {
        let mut seed: u32 = 0x1234_5678;
        let mut next = move || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; seed };
        for _ in 0..80 {
            let flow = if next() & 1 == 0 { Flow::Horizontal } else { Flow::Vertical };
            let rows = ((4 + (next() % 5) * 2) as i32).min(12);
            let cols = ((4 + (next() % 3) * 2) as i32).min(8);
            let mut tiles = Vec::new();
            let mut occ: Vec<Tile> = Vec::new();
            for id in 0..(3 + next() % 6) as usize {
                let (w, h) = [(1, 1), (2, 2), (4, 2), (4, 4)][(next() % 4) as usize];
                for _ in 0..8 {
                    let x = (next() % 12) as i32;
                    let y = (next() % 12) as i32;
                    let small = w == 1 && h == 1;
                    let snap = Tile::new(id, if small { x } else { x & !1 }, if small { y } else { y & !1 }, w, h);
                    if flow == Flow::Horizontal && snap.y + h > rows { continue; }
                    if flow == Flow::Vertical && snap.x + w > cols { continue; }
                    if occ.iter().any(|o| o.overlaps(snap)) { continue; }
                    occ.push(snap);
                    tiles.push(snap);
                    break;
                }
            }
            if tiles.len() < 2 { continue; }
            let dragged = tiles.remove((next() as usize) % tiles.len());
            let g = Group::new(flow, rows, cols, tiles, Some(dragged));
            let before = g.snapshot();
            for _ in 0..6 {
                let x = (next() % 14) as i32;
                let y = (next() % 14) as i32;
                if let Some(out) = g.solve(dragged.id, dragged.w, dragged.h, x, y) {
                    check(flow, rows, cols, &out, &before);
                }
            }
            let c = compact(flow, &before);
            assert!(valid(flow, rows, cols, &c), "compaction broke invariants: {c:?}");
        }
    }
}
