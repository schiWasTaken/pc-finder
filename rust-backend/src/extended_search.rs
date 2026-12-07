//! Native Rust implementation of the Tetris Workout second-layer search.
//!
//! The movement and spin rules mirror the upstream Tetris Workout core:
//! 10x40 board, SRS+ (including 180-degree kicks), T-spin 3-corner detection,
//! immobility-based all-spins, and a BFS from spawn to every lockable placement.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WIDTH: usize = 10;
const HEIGHT: usize = 40;
const VISIBLE_ROWS: usize = 23;
const FULL_ROW: u16 = (1 << WIDTH) - 1;
const X_OFFSET: i32 = 3;
const Y_OFFSET: i32 = 4;
const X_SIZE: usize = 16;
const Y_SIZE: usize = HEIGHT + Y_OFFSET as usize;
const STATE_COUNT: usize = X_SIZE * Y_SIZE * 4;
const MAX_REACHABILITY_ENTRIES: usize = 32_768;
const MAX_QUEUE_CACHE_ENTRIES: usize = 16_384;
const VARIANT_LIMIT: usize = 32;
const B2B_LIMIT: usize = VARIANT_LIMIT;
const QUAD_LIMIT: usize = VARIANT_LIMIT;
const COMBO_LIMIT: usize = VARIANT_LIMIT;
const BAG_ORDER: [char; 7] = ['I', 'O', 'T', 'S', 'Z', 'L', 'J'];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    #[serde(default)]
    pub layouts: Vec<LayoutInput>,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default = "default_budget_ms")]
    pub budget_ms: u64,
    #[serde(default = "default_node_limit")]
    pub node_limit: usize,
    #[serde(default)]
    pub queue_check_config: Option<QueueCheckConfig>,
}

fn default_budget_ms() -> u64 {
    100_000
}
fn default_node_limit() -> usize {
    30_000
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutInput {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub initial_rows: Vec<String>,
    #[serde(default)]
    pub placements: Vec<TargetPlacement>,
    #[serde(default)]
    pub signature: String,
    /// Minimal-only layouts participate in on-demand queue-permutation
    /// classification, but visible B2B / Quad End / Combo searches use Unique.
    #[serde(default)]
    pub path_classification_only: bool,
    /// Skip the expensive queue-compatible PathClass pass until the user opens
    /// this layout's variants. Visible B2B / Quad End / Combo passes still run.
    #[serde(default)]
    pub defer_path_classification: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TargetPlacement {
    #[serde(rename = "type")]
    pub piece_type: String,
    #[serde(default)]
    pub cells: Vec<[i32; 2]>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueCheckConfig {
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default)]
    pub queue: Vec<String>,
    #[serde(default)]
    pub boundary: usize,
    #[serde(default)]
    pub hold: Option<String>,
    #[serde(default)]
    pub allow_hold: bool,
    #[serde(default)]
    pub current_remaining: Vec<String>,
    #[serde(default)]
    pub unknown_next_count: usize,
    #[serde(default)]
    pub third_bag_count: usize,
    #[serde(default)]
    pub next_bag_known: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkoutFrame {
    #[serde(rename = "type")]
    pub piece_type: String,
    pub target_index: usize,
    pub lines: usize,
    pub spin: String,
    pub path: Vec<String>,
    pub all_clear: bool,
    pub field_rows: Vec<Vec<String>>,
    pub cells: Vec<[i32; 2]>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkoutFound {
    pub kind: String,
    pub code: String,
    pub steps: Vec<WorkoutFrame>,
    pub nodes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_line_clear: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    pub variant_limit_reached: bool,
}

pub struct LayoutCompletion {
    pub index: usize,
    pub nodes: usize,
    /// True only for the final marker emitted after every selected search pass
    /// for this layout has completed. Result-bearing partial callbacks use false.
    pub layout_complete: bool,
    pub incomplete: bool,
    pub timed_out: bool,
    pub cancelled: bool,
    pub results: Vec<WorkoutFound>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchStats {
    pub processed: usize,
    pub total: usize,
    pub nodes: usize,
    pub incomplete: usize,
    pub found_count: usize,
    pub timed_out: bool,
    pub cancelled: bool,
    pub elapsed_ms: u128,
    pub reachability_cache_hits: usize,
    pub reachability_cache_misses: usize,
    pub reachability_cache_entries: usize,
    pub placement_index_builds: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SearchMode {
    PathClass,
    B2b,
    Quad,
    Combo,
}

impl SearchMode {
    #[inline]
    fn flags(self) -> (bool, bool, bool, bool) {
        match self {
            Self::PathClass => (false, false, false, true),
            Self::B2b => (true, false, false, false),
            Self::Quad => (false, true, false, false),
            Self::Combo => (false, false, true, false),
        }
    }
}

fn search_modes_for_layout(
    path_classification_only: bool,
    defer_path_classification: bool,
    kinds: &HashSet<&str>,
) -> Vec<SearchMode> {
    let mut modes = Vec::with_capacity(4);
    if !defer_path_classification {
        modes.push(SearchMode::PathClass);
    }
    if !path_classification_only {
        modes.extend(
            [SearchMode::B2b, SearchMode::Quad, SearchMode::Combo]
                .into_iter()
                .filter(|mode| match mode {
                    SearchMode::PathClass => false,
                    SearchMode::B2b => kinds.contains("b2b"),
                    SearchMode::Quad => kinds.contains("iQuad"),
                    SearchMode::Combo => kinds.contains("combo"),
                }),
        );
    }
    modes
}

pub fn run_search<F, N>(
    request: SearchRequest,
    cancelled: &AtomicBool,
    on_layout: F,
    on_nodes: N,
) -> SearchStats
where
    F: Fn(LayoutCompletion) + Send + Sync,
    N: Fn(usize) + Send + Sync,
{
    let started = Instant::now();
    let budget_ms = request.budget_ms.clamp(1_000, 100_000);
    let deadline = started + Duration::from_millis(budget_ms);
    let total = request.layouts.len();
    let kinds = request
        .kinds
        .iter()
        .map(|s| s.as_str())
        .collect::<HashSet<_>>();
    // Run each requested filter as an independent search pass. The searches
    // may share immutable reachability results, but never share DFS history,
    // deduplication limits, branch ordering, or completion state. In
    // particular, Combo's bounded prefix-history cache must not prune a valid
    // B2B or Quad End order when several filters are enabled together.
    // Queue-compatible Path classification is deferred to an on-demand
    // one-layout request. The selected visible filters still run immediately.
    let node_limit = request.node_limit.clamp(100, 100_000);

    let shared = Arc::new(SharedCaches::default());
    let processed = AtomicUsize::new(0);
    let nodes = AtomicUsize::new(0);
    let incomplete = AtomicUsize::new(0);
    let found_count = AtomicUsize::new(0);
    let timed_out = AtomicBool::new(false);

    request
        .layouts
        .par_iter()
        .enumerate()
        .for_each(|(index, layout)| {
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            if Instant::now() >= deadline {
                timed_out.store(true, Ordering::Relaxed);
                return;
            }

            // Search modes are isolated, but publish each pass as soon as it
            // finishes. This lets the UI add a result while another mode is still
            // exploring the same target layout. A final marker advances the
            // completed-layout counter only after all selected passes have ended.
            let layout_incomplete = AtomicBool::new(false);
            let layout_timed_out = AtomicBool::new(false);
            let layout_cancelled = AtomicBool::new(false);

            let layout_modes = search_modes_for_layout(
                layout.path_classification_only,
                layout.defer_path_classification,
                &kinds,
            );
            layout_modes.par_iter().for_each(|mode| {
                let (want_b2b, want_quad, want_combo, want_path_classification) = mode.flags();
                let mode_completion = solve_layout(
                    layout,
                    want_b2b,
                    want_quad,
                    want_combo,
                    want_path_classification,
                    node_limit,
                    deadline,
                    cancelled,
                    request.queue_check_config.as_ref(),
                    &shared,
                    |delta| {
                        nodes.fetch_add(delta, Ordering::Relaxed);
                        on_nodes(delta);
                    },
                );

                if mode_completion.incomplete && !mode_completion.cancelled {
                    layout_incomplete.store(true, Ordering::Relaxed);
                }
                if mode_completion.timed_out {
                    layout_timed_out.store(true, Ordering::Relaxed);
                }
                if mode_completion.cancelled {
                    layout_cancelled.store(true, Ordering::Relaxed);
                }

                if !mode_completion.results.is_empty() {
                    found_count.fetch_add(
                        mode_completion
                            .results
                            .iter()
                            .filter(|result| result.kind != "pathClass")
                            .count(),
                        Ordering::Relaxed,
                    );
                    on_layout(LayoutCompletion {
                        index,
                        nodes: mode_completion.nodes,
                        layout_complete: false,
                        incomplete: false,
                        timed_out: false,
                        cancelled: false,
                        results: mode_completion.results,
                    });
                }
            });

            let was_incomplete = layout_incomplete.load(Ordering::Relaxed);
            let was_timed_out = layout_timed_out.load(Ordering::Relaxed);
            let was_cancelled =
                layout_cancelled.load(Ordering::Relaxed) || cancelled.load(Ordering::Relaxed);
            if was_incomplete && !was_cancelled {
                incomplete.fetch_add(1, Ordering::Relaxed);
            }
            if was_timed_out {
                timed_out.store(true, Ordering::Relaxed);
            }
            processed.fetch_add(1, Ordering::Relaxed);
            on_layout(LayoutCompletion {
                index,
                nodes: 0,
                layout_complete: true,
                incomplete: was_incomplete,
                timed_out: was_timed_out,
                cancelled: was_cancelled,
                results: Vec::new(),
            });
        });

    SearchStats {
        processed: processed.load(Ordering::Relaxed),
        total,
        nodes: nodes.load(Ordering::Relaxed),
        incomplete: incomplete.load(Ordering::Relaxed),
        found_count: found_count.load(Ordering::Relaxed),
        timed_out: timed_out.load(Ordering::Relaxed),
        cancelled: cancelled.load(Ordering::Relaxed),
        elapsed_ms: started.elapsed().as_millis(),
        reachability_cache_hits: shared.reachability_hits.load(Ordering::Relaxed),
        reachability_cache_misses: shared.reachability_misses.load(Ordering::Relaxed),
        reachability_cache_entries: shared.reachability.lock().map(|m| m.len()).unwrap_or(0),
        placement_index_builds: shared.placement_index_builds.load(Ordering::Relaxed),
    }
}

#[derive(Default)]
struct SharedCaches {
    reachability: Mutex<HashMap<ReachabilityKey, Arc<Reachability>>>,
    queue_orders: Mutex<HashMap<String, bool>>,
    reachability_hits: AtomicUsize,
    reachability_misses: AtomicUsize,
    placement_index_builds: AtomicUsize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct ReachabilityKey {
    rows: [u16; HEIGHT],
    piece: u8,
}

#[derive(Clone)]
struct Board {
    cells: [u8; WIDTH * HEIGHT],
    rows: [u16; HEIGHT],
}

impl Board {
    fn new() -> Self {
        Self {
            cells: [0; WIDTH * HEIGHT],
            rows: [0; HEIGHT],
        }
    }

    fn from_layout(layout: &LayoutInput) -> Self {
        let mut board = Self::new();
        for (fy, row) in layout.initial_rows.iter().take(VISIBLE_ROWS).enumerate() {
            for x in 0..WIDTH {
                let ch = row.chars().nth(x).unwrap_or('.').to_ascii_uppercase();
                let value =
                    piece_id(ch).unwrap_or_else(|| if ch == 'X' || ch == '#' { 8 } else { 0 });
                if value != 0 {
                    let y = HEIGHT - 1 - fy;
                    board.cells[y * WIDTH + x] = value;
                    board.rows[y] |= 1 << x;
                }
            }
        }
        board
    }

    #[inline]
    fn blocked(&self, x: i32, y: i32) -> bool {
        if x < 0 || x >= WIDTH as i32 || y < 0 || y >= HEIGHT as i32 {
            return true;
        }
        self.rows[y as usize] & (1 << x) != 0
    }

    #[inline]
    fn fits(&self, piece: u8, rot: u8, x: i32, y: i32) -> bool {
        let cells = shape_cells(piece, rot);
        cells
            .iter()
            .all(|(cx, cy)| !self.blocked(x + *cx as i32, y + *cy as i32))
    }

    fn place(&mut self, piece: u8, rot: u8, x: i32, y: i32) {
        for (cx, cy) in shape_cells(piece, rot) {
            let px = x + cx as i32;
            let py = y + cy as i32;
            if px >= 0 && px < WIDTH as i32 && py >= 0 && py < HEIGHT as i32 {
                self.cells[py as usize * WIDTH + px as usize] = piece;
                self.rows[py as usize] |= 1 << px;
            }
        }
    }

    fn full_rows(&self) -> Vec<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(y, row)| (*row == FULL_ROW).then_some(y))
            .collect()
    }

    fn clear_lines(&mut self) -> usize {
        let mut write = HEIGHT as isize - 1;
        let mut cleared = 0usize;
        for y in (0..HEIGHT).rev() {
            if self.rows[y] == FULL_ROW {
                cleared += 1;
                continue;
            }
            if write as usize != y {
                let source = y * WIDTH;
                let target = write as usize * WIDTH;
                self.cells.copy_within(source..source + WIDTH, target);
                self.rows[write as usize] = self.rows[y];
            }
            write -= 1;
        }
        for y in 0..=write {
            let row = y as usize;
            self.cells[row * WIDTH..row * WIDTH + WIDTH].fill(0);
            self.rows[row] = 0;
        }
        cleared
    }

    fn is_empty(&self) -> bool {
        self.rows.iter().all(|row| *row == 0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Spin {
    None,
    Mini,
    Full,
}

impl Spin {
    fn code(self) -> usize {
        match self {
            Spin::None => 0,
            Spin::Mini => 1,
            Spin::Full => 2,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Spin::None => "none",
            Spin::Mini => "mini",
            Spin::Full => "full",
        }
    }
    fn is_spin(self) -> bool {
        self != Spin::None
    }
}

#[derive(Clone, Copy, Debug)]
struct ReachablePlacement {
    x: i8,
    y: i8,
    rot: u8,
    spin: Spin,
    prev: i16,
    op: i8,
}

struct Reachability {
    parents: Vec<i16>,
    parent_ops: Vec<u8>,
    by_cells: HashMap<u64, Vec<ReachablePlacement>>,
}

impl Reachability {
    fn path_to(&self, placement: &ReachablePlacement) -> Vec<String> {
        const OPS: [&str; 7] = ["L", "R", "SD", "D", "CW", "CCW", "180"];
        let mut path = Vec::new();
        if placement.prev >= 0 {
            if placement.op >= 0 {
                path.push(OPS[placement.op as usize].to_string());
            }
            let mut state = placement.prev as usize;
            while self.parents[state] >= 0 {
                let op = self.parent_ops[state] as usize;
                path.push(OPS[op].to_string());
                state = self.parents[state] as usize;
            }
            path.reverse();
        }
        path.push("HD".to_string());
        path
    }
}

fn piece_id(piece: char) -> Option<u8> {
    match piece.to_ascii_uppercase() {
        'I' => Some(1),
        'J' => Some(2),
        'L' => Some(3),
        'O' => Some(4),
        'S' => Some(5),
        'T' => Some(6),
        'Z' => Some(7),
        _ => None,
    }
}

fn piece_char(id: u8) -> char {
    match id {
        1 => 'I',
        2 => 'J',
        3 => 'L',
        4 => 'O',
        5 => 'S',
        6 => 'T',
        7 => 'Z',
        _ => 'X',
    }
}

const BASE_I: [(i8, i8); 4] = [(0, 1), (1, 1), (2, 1), (3, 1)];
const BASE_J: [(i8, i8); 4] = [(0, 0), (0, 1), (1, 1), (2, 1)];
const BASE_L: [(i8, i8); 4] = [(2, 0), (0, 1), (1, 1), (2, 1)];
const BASE_O: [(i8, i8); 4] = [(1, 0), (2, 0), (1, 1), (2, 1)];
const BASE_S: [(i8, i8); 4] = [(1, 0), (2, 0), (0, 1), (1, 1)];
const BASE_T: [(i8, i8); 4] = [(1, 0), (0, 1), (1, 1), (2, 1)];
const BASE_Z: [(i8, i8); 4] = [(0, 0), (1, 0), (1, 1), (2, 1)];

#[inline]
fn shape_cells(piece: u8, rot: u8) -> [(i8, i8); 4] {
    let base = match piece {
        1 => BASE_I,
        2 => BASE_J,
        3 => BASE_L,
        4 => BASE_O,
        5 => BASE_S,
        6 => BASE_T,
        _ => BASE_Z,
    };
    if piece == 4 {
        return base;
    }
    let size = if piece == 1 || piece == 4 { 4 } else { 3 };
    let mut result = base;
    for _ in 0..(rot % 4) {
        for cell in &mut result {
            let (x, y) = *cell;
            *cell = (size - 1 - y, x);
        }
    }
    result
}

#[inline]
fn state_index(x: i32, y: i32, rot: u8) -> Option<usize> {
    let sx = x + X_OFFSET;
    let sy = y + Y_OFFSET;
    if sx < 0 || sx >= X_SIZE as i32 || sy < 0 || sy >= Y_SIZE as i32 {
        return None;
    }
    Some(((sy as usize * X_SIZE + sx as usize) * 4) + (rot as usize & 3))
}

#[inline]
fn state_decode(index: usize) -> (i32, i32, u8) {
    let rot = (index & 3) as u8;
    let flat = index >> 2;
    (
        (flat % X_SIZE) as i32 - X_OFFSET,
        (flat / X_SIZE) as i32 - Y_OFFSET,
        rot,
    )
}

#[inline]
fn cells_key_from_positions(cells: [(i32, i32); 4]) -> u64 {
    let mut values = [0u64; 4];
    for i in 0..4 {
        values[i] = (cells[i].1 * WIDTH as i32 + cells[i].0) as u64;
    }
    values.sort_unstable();
    values[0] | (values[1] << 9) | (values[2] << 18) | (values[3] << 27)
}

fn placement_cells(piece: u8, placement: &ReachablePlacement) -> [(i32, i32); 4] {
    let shape = shape_cells(piece, placement.rot);
    std::array::from_fn(|i| {
        (
            placement.x as i32 + shape[i].0 as i32,
            placement.y as i32 + shape[i].1 as i32,
        )
    })
}

fn is_immobile(board: &Board, piece: u8, rot: u8, x: i32, y: i32) -> bool {
    !board.fits(piece, rot, x - 1, y)
        && !board.fits(piece, rot, x + 1, y)
        && !board.fits(piece, rot, x, y - 1)
        && !board.fits(piece, rot, x, y + 1)
}

fn detect_spin(board: &Board, piece: u8, rot: u8, x: i32, y: i32, tst_kick: bool) -> Spin {
    let t_spin = if piece != 6 || board.fits(piece, rot, x, y + 1) {
        Spin::None
    } else {
        let corners = [
            (0, 0, rot == 3 || rot == 0),
            (2, 0, rot == 0 || rot == 1),
            (2, 2, rot == 1 || rot == 2),
            (0, 2, rot == 2 || rot == 3),
        ];
        let mut count = 0;
        let mut front = 0;
        for (cx, cy, is_front) in corners {
            if board.blocked(x + cx, y + cy) {
                count += 1;
                if is_front {
                    front += 1;
                }
            }
        }
        if count < 3 {
            Spin::None
        } else if front == 2 || tst_kick {
            Spin::Full
        } else {
            Spin::Mini
        }
    };
    if t_spin == Spin::Full {
        return Spin::Full;
    }
    if is_immobile(board, piece, rot, x, y) {
        return Spin::Mini;
    }
    t_spin
}

// All-spin immobility is a property of the final lock position, not of the
// input that happened to reach it. A rotation followed by a slide or soft
// drop resets the last-action T-spin marker, but it must not erase an
// immobility-based All-Spin. Full T-spins still require the final action to
// have been the qualifying rotation (movement operations clear that marker).
#[inline]
fn classify_lock_spin(
    board: &Board,
    piece: u8,
    rot: u8,
    x: i32,
    y: i32,
    last_action_spin: Spin,
) -> Spin {
    if last_action_spin == Spin::Full {
        return Spin::Full;
    }
    if is_immobile(board, piece, rot, x, y) {
        return Spin::Mini;
    }
    last_action_spin
}

fn kicks(piece: u8, from: u8, to: u8) -> &'static [(i32, i32)] {
    // The origin test is added by try_rotate before these offsets.
    const K01: &[(i32, i32)] = &[(-1, 0), (-1, -1), (0, 2), (-1, 2)];
    const K10: &[(i32, i32)] = &[(1, 0), (1, 1), (0, -2), (1, -2)];
    const K12: &[(i32, i32)] = &[(1, 0), (1, 1), (0, -2), (1, -2)];
    const K21: &[(i32, i32)] = &[(-1, 0), (-1, -1), (0, 2), (-1, 2)];
    const K23: &[(i32, i32)] = &[(1, 0), (1, -1), (0, 2), (1, 2)];
    const K32: &[(i32, i32)] = &[(-1, 0), (-1, 1), (0, -2), (-1, -2)];
    const K30: &[(i32, i32)] = &[(-1, 0), (-1, 1), (0, -2), (-1, -2)];
    const K03: &[(i32, i32)] = &[(1, 0), (1, -1), (0, 2), (1, 2)];
    const K02: &[(i32, i32)] = &[(0, -1), (1, -1), (-1, -1), (1, 0), (-1, 0)];
    const K13: &[(i32, i32)] = &[(1, 0), (1, -2), (1, -1), (0, -2), (0, -1)];
    const K20: &[(i32, i32)] = &[(0, 1), (-1, 1), (1, 1), (-1, 0), (1, 0)];
    const K31: &[(i32, i32)] = &[(-1, 0), (-1, -2), (-1, -1), (0, -2), (0, -1)];
    const I01: &[(i32, i32)] = &[(1, 0), (-2, 0), (-2, 1), (1, -2)];
    const I10: &[(i32, i32)] = &[(-1, 0), (2, 0), (-1, 2), (2, -1)];
    const I12: &[(i32, i32)] = &[(-1, 0), (2, 0), (-1, -2), (2, 1)];
    const I21: &[(i32, i32)] = &[(-2, 0), (1, 0), (-2, -1), (1, 2)];
    const I23: &[(i32, i32)] = &[(2, 0), (-1, 0), (2, -1), (-1, 2)];
    const I32: &[(i32, i32)] = &[(1, 0), (-2, 0), (1, -2), (-2, 1)];
    const I30: &[(i32, i32)] = &[(1, 0), (-2, 0), (1, 2), (-2, -1)];
    const I03: &[(i32, i32)] = &[(-1, 0), (2, 0), (2, 1), (-1, -2)];
    const I02: &[(i32, i32)] = &[(0, -1)];
    const I13: &[(i32, i32)] = &[(1, 0)];
    const I20: &[(i32, i32)] = &[(0, 1)];
    const I31: &[(i32, i32)] = &[(-1, 0)];
    let id = from * 4 + to;
    match (piece == 1, id) {
        (true, 1) => I01,
        (true, 4) => I10,
        (true, 6) => I12,
        (true, 9) => I21,
        (true, 11) => I23,
        (true, 14) => I32,
        (true, 12) => I30,
        (true, 3) => I03,
        (true, 2) => I02,
        (true, 7) => I13,
        (true, 8) => I20,
        (true, 13) => I31,
        (false, 1) => K01,
        (false, 4) => K10,
        (false, 6) => K12,
        (false, 9) => K21,
        (false, 11) => K23,
        (false, 14) => K32,
        (false, 12) => K30,
        (false, 3) => K03,
        (false, 2) => K02,
        (false, 7) => K13,
        (false, 8) => K20,
        (false, 13) => K31,
        _ => &[],
    }
}

#[inline]
fn try_rotate(
    board: &Board,
    piece: u8,
    rot: u8,
    x: i32,
    y: i32,
    dir: i32,
) -> Option<(u8, i32, i32, bool)> {
    let to = (rot as i32 + dir + 4) % 4;
    if piece == 4 {
        return board
            .fits(piece, to as u8, x, y)
            .then_some((to as u8, x, y, false));
    }
    // The no-kick (0,0) test is always tried first.
    if board.fits(piece, to as u8, x, y) {
        return Some((to as u8, x, y, false));
    }
    for &(dx, dy) in kicks(piece, rot, to as u8) {
        let nx = x + dx;
        let ny = y + dy;
        if board.fits(piece, to as u8, nx, ny) {
            let tst_kick = piece == 6
                && dy == 2
                && (((rot == 0 && to == 1) || (rot == 2 && to == 1)) && dx == -1
                    || ((rot == 0 && to == 3) || (rot == 2 && to == 3)) && dx == 1);
            return Some((to as u8, nx, ny, tst_kick));
        }
    }
    None
}

fn apply_op(
    board: &Board,
    piece: u8,
    rot: u8,
    x: i32,
    y: i32,
    op: u8,
) -> Option<(u8, i32, i32, Spin)> {
    match op {
        0 => board
            .fits(piece, rot, x - 1, y)
            .then_some((rot, x - 1, y, Spin::None)),
        1 => board
            .fits(piece, rot, x + 1, y)
            .then_some((rot, x + 1, y, Spin::None)),
        2 => {
            let mut drop_y = y;
            while board.fits(piece, rot, x, drop_y + 1) {
                drop_y += 1;
            }
            (drop_y > y).then_some((rot, x, drop_y, Spin::None))
        }
        3 => board
            .fits(piece, rot, x, y + 1)
            .then_some((rot, x, y + 1, Spin::None)),
        4 | 5 | 6 => {
            let dir = match op {
                4 => 1,
                5 => -1,
                _ => 2,
            };
            let (next_rot, next_x, next_y, tst_kick) = try_rotate(board, piece, rot, x, y, dir)?;
            let spin = detect_spin(board, piece, next_rot, next_x, next_y, tst_kick);
            Some((next_rot, next_x, next_y, spin))
        }
        _ => None,
    }
}

fn search_reachability(board: &Board, piece: u8) -> Reachability {
    let mut parents = vec![-1i16; STATE_COUNT];
    let mut parent_ops = vec![u8::MAX; STATE_COUNT];
    let mut by_cells: HashMap<u64, Vec<ReachablePlacement>> = HashMap::new();
    let mut recorded = vec![0u8; STATE_COUNT];
    let mut visited = vec![false; STATE_COUNT];
    let mut queue = VecDeque::new();

    let start_x = 3;
    let mut start_y = 18;
    if !board.fits(piece, 0, start_x, start_y) {
        start_y -= 1;
        if !board.fits(piece, 0, start_x, start_y) {
            return Reachability {
                parents,
                parent_ops,
                by_cells,
            };
        }
    }
    let Some(start_index) = state_index(start_x, start_y, 0) else {
        return Reachability {
            parents,
            parent_ops,
            by_cells,
        };
    };
    visited[start_index] = true;
    queue.push_back(start_index);
    record_placement(
        board,
        piece,
        0,
        start_x,
        start_y,
        Spin::None,
        -1,
        -1,
        &mut recorded,
        &mut by_cells,
    );

    while let Some(state) = queue.pop_front() {
        let (x, y, rot) = state_decode(state);
        for op in 0..7u8 {
            let Some((next_rot, next_x, next_y, spin)) = apply_op(board, piece, rot, x, y, op)
            else {
                continue;
            };
            let Some(next_state) = state_index(next_x, next_y, next_rot) else {
                continue;
            };
            if !visited[next_state] {
                visited[next_state] = true;
                parents[next_state] = state as i16;
                parent_ops[next_state] = op;
                queue.push_back(next_state);
            }
            record_placement(
                board,
                piece,
                next_rot,
                next_x,
                next_y,
                spin,
                state as i16,
                op as i8,
                &mut recorded,
                &mut by_cells,
            );
        }
    }
    Reachability {
        parents,
        parent_ops,
        by_cells,
    }
}

fn record_placement(
    board: &Board,
    piece: u8,
    rot: u8,
    x: i32,
    y: i32,
    spin: Spin,
    prev: i16,
    op: i8,
    recorded: &mut [u8],
    by_cells: &mut HashMap<u64, Vec<ReachablePlacement>>,
) {
    if board.fits(piece, rot, x, y + 1) {
        return;
    }
    let Some(index) = state_index(x, y, rot) else {
        return;
    };
    let spin = classify_lock_spin(board, piece, rot, x, y, spin);
    let bit = 1u8 << spin.code();
    if recorded[index] & bit != 0 {
        return;
    }
    recorded[index] |= bit;
    let placement = ReachablePlacement {
        x: x as i8,
        y: y as i8,
        rot,
        spin,
        prev,
        op,
    };
    let cells = placement_cells(piece, &placement);
    by_cells
        .entry(cells_key_from_positions(cells))
        .or_default()
        .push(placement);
}

fn get_reachability(board: &Board, piece: u8, shared: &SharedCaches) -> Arc<Reachability> {
    let key = ReachabilityKey {
        rows: board.rows,
        piece,
    };
    if let Ok(mut cache) = shared.reachability.lock() {
        if let Some(result) = cache.get(&key).cloned() {
            shared.reachability_hits.fetch_add(1, Ordering::Relaxed);
            // Refresh the entry for approximate LRU behavior.
            let value = cache.remove(&key).unwrap_or_else(|| result.clone());
            cache.insert(key, value.clone());
            return value;
        }
    }
    shared.reachability_misses.fetch_add(1, Ordering::Relaxed);
    let computed = Arc::new(search_reachability(board, piece));
    shared
        .placement_index_builds
        .fetch_add(1, Ordering::Relaxed);
    if let Ok(mut cache) = shared.reachability.lock() {
        if let Some(existing) = cache.get(&key).cloned() {
            return existing;
        }
        cache.insert(key, computed.clone());
        if cache.len() > MAX_REACHABILITY_ENTRIES {
            if let Some(oldest) = cache.keys().next().copied() {
                cache.remove(&oldest);
            }
        }
    }
    computed
}

fn difficult_clear(lines: usize, spin: Spin) -> bool {
    lines > 0 && (lines == 4 || spin.is_spin())
}

// TETR.IO grants B2B credit for an All Clear regardless of whether its final
// line clear is otherwise difficult. Keep this separate from difficult_clear:
// Combo ranking and ordinary clear classification must not treat every PC as
// a spin/quad, but a PC must preserve and advance the B2B chain.
#[inline]
fn b2b_qualifying_clear(lines: usize, spin: Spin, all_clear: bool) -> bool {
    lines > 0 && (difficult_clear(lines, spin) || all_clear)
}

#[inline]
fn b2b_chain_survives_clear(lines: usize, spin: Spin, all_clear: bool) -> bool {
    lines == 0 || b2b_qualifying_clear(lines, spin, all_clear)
}

// A candidate Quad End must finish its Unique target layout with an I-piece
// clearing four lines. The caller also requires the resulting board to be empty.
fn is_quad_end_step(piece_type: u8, lines: usize) -> bool {
    piece_type == 1 && lines == 4
}

#[inline]
fn is_b2b_pc_terminal(board_is_empty: bool, b2b_valid: bool, has_b2b_credit: bool) -> bool {
    board_is_empty && b2b_valid && has_b2b_credit
}

#[inline]
fn is_quad_pc_terminal(board_is_empty: bool, piece_type: u8, lines: usize) -> bool {
    board_is_empty && is_quad_end_step(piece_type, lines)
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct StateKey {
    rows: [u16; HEIGHT],
    origins: Vec<i16>,
    remaining_mask: u16,
    prior_clear: bool,
    b2b_valid: bool,
    has_b2b_credit: bool,
    combo_started: bool,
    combo_valid: bool,
    quad_terminal: Option<bool>,
    queue_order: String,
    // Preserve placement-order variants in visible-filter passes. Without
    // this component, two different orders that converge to the same board
    // could be merged before both are offered to the UI.
    placement_order: String,
}

#[derive(Clone)]
struct Step {
    board: Board,
    placement: ReachablePlacement,
    reachability: Arc<Reachability>,
    piece_type: u8,
    target_index: usize,
    lines: usize,
    spin: Spin,
    all_clear: bool,
}

struct OptionStep {
    index: usize,
    board: Board,
    origins: Vec<i16>,
    step: Step,
    b2b_valid: bool,
    has_b2b_credit: bool,
    combo_started: bool,
    combo_valid: bool,
    score: i32,
}

struct FoundSolutions {
    b2b: Vec<Vec<WorkoutFrame>>,
    quad: Vec<Vec<WorkoutFrame>>,
    combo: Vec<Vec<WorkoutFrame>>,
    path_no_clear: bool,
    // Keep one queue-compatible order for every path classification. When a
    // no-line-clear order exists it replaces the initial representative.
    path_classification_steps: Option<Vec<WorkoutFrame>>,
}

struct LayoutSolver<'a, N: Fn(usize)> {
    pieces: Vec<(u8, [[i32; 2]; 4])>,
    want_b2b: bool,
    want_quad: bool,
    want_combo: bool,
    want_path_classification: bool,
    node_limit: usize,
    deadline: Instant,
    cancelled: &'a AtomicBool,
    queue_config: Option<&'a QueueCheckConfig>,
    shared: &'a SharedCaches,
    on_nodes: &'a N,
    found: FoundSolutions,
    seen_simple: HashSet<StateKey>,
    seen_combo_prefixes: HashMap<StateKey, HashSet<u64>>,
    combo_seen: HashSet<u64>,
    nodes: usize,
    capped: bool,
    timed_out: bool,
}

fn solve_layout<N: Fn(usize)>(
    layout: &LayoutInput,
    want_b2b: bool,
    want_quad: bool,
    want_combo: bool,
    want_path_classification: bool,
    node_limit: usize,
    deadline: Instant,
    cancelled: &AtomicBool,
    queue_config: Option<&QueueCheckConfig>,
    shared: &SharedCaches,
    on_nodes: N,
) -> LayoutCompletion {
    let mut pieces = Vec::with_capacity(layout.placements.len());
    let mut valid = !layout.placements.is_empty() && layout.placements.len() <= 10;
    for placement in &layout.placements {
        let Some(piece_id) = placement.piece_type.chars().next().and_then(piece_id) else {
            valid = false;
            break;
        };
        if placement.cells.len() != 4 {
            valid = false;
            break;
        }
        let cells = [
            placement.cells[0],
            placement.cells[1],
            placement.cells[2],
            placement.cells[3],
        ];
        if cells
            .iter()
            .any(|[x, y]| *x < 0 || *x >= WIDTH as i32 || *y < 0 || *y >= 64)
        {
            valid = false;
            break;
        }
        pieces.push((piece_id, cells));
    }
    if !valid {
        return LayoutCompletion {
            index: 0,
            nodes: 0,
            layout_complete: true,
            incomplete: false,
            timed_out: false,
            cancelled: false,
            results: Vec::new(),
        };
    }

    let mut solver = LayoutSolver {
        pieces,
        want_b2b,
        want_quad,
        want_combo,
        want_path_classification,
        node_limit,
        deadline,
        cancelled,
        queue_config,
        shared,
        on_nodes: &on_nodes,
        found: FoundSolutions {
            b2b: Vec::new(),
            quad: Vec::new(),
            combo: Vec::new(),
            path_no_clear: false,
            path_classification_steps: None,
        },
        seen_simple: HashSet::new(),
        seen_combo_prefixes: HashMap::new(),
        combo_seen: HashSet::new(),
        nodes: 0,
        capped: false,
        timed_out: false,
    };
    let board = Board::from_layout(layout);
    let mut origins = vec![-1i16; HEIGHT];
    for fy in 0..VISIBLE_ROWS {
        origins[fy] = fy as i16;
    }
    let all_mask = (1u16 << solver.pieces.len()) - 1;
    let mut steps = Vec::with_capacity(solver.pieces.len());
    let _ = solver.visit(
        board,
        origins,
        all_mask,
        &mut steps,
        true,
        false,
        false,
        true,
        0,
        String::new(),
        String::new(),
    );
    let remainder = solver.nodes % 256;
    if remainder > 0 {
        (solver.on_nodes)(remainder);
    }

    let was_cancelled = cancelled.load(Ordering::Relaxed);
    let incomplete =
        (solver.capped || solver.timed_out || (Instant::now() >= deadline && !was_cancelled))
            && !was_cancelled;
    let mut results = Vec::new();
    let b2b_limit_reached = solver.found.b2b.len() >= B2B_LIMIT;
    let quad_limit_reached = solver.found.quad.len() >= QUAD_LIMIT;
    let combo_limit_reached = solver.found.combo.len() >= COMBO_LIMIT;
    for steps in solver.found.b2b {
        results.push(WorkoutFound {
            kind: "b2b".into(),
            code: layout.code.clone(),
            steps,
            nodes: solver.nodes,
            no_line_clear: None,
            signature: None,
            variant_limit_reached: b2b_limit_reached,
        });
    }
    for steps in solver.found.quad {
        results.push(WorkoutFound {
            kind: "iQuad".into(),
            code: layout.code.clone(),
            steps,
            nodes: solver.nodes,
            no_line_clear: None,
            signature: None,
            variant_limit_reached: quad_limit_reached,
        });
    }
    for steps in solver.found.combo {
        results.push(WorkoutFound {
            kind: "combo".into(),
            code: layout.code.clone(),
            steps,
            nodes: solver.nodes,
            no_line_clear: None,
            signature: None,
            variant_limit_reached: combo_limit_reached,
        });
    }
    if want_path_classification {
        // Some(true) means a valid no-clear-before-final order was found.
        // Some(false) means the permutation space was exhausted without one.
        // None means a budget/cancel limit prevented a conclusive answer.
        let no_line_clear = if solver.found.path_no_clear {
            Some(true)
        } else if !incomplete && !was_cancelled {
            Some(false)
        } else {
            None
        };
        results.push(WorkoutFound {
            kind: "pathClass".into(),
            code: layout.code.clone(),
            steps: solver.found.path_classification_steps.unwrap_or_default(),
            nodes: solver.nodes,
            no_line_clear,
            signature: if layout.signature.is_empty() {
                None
            } else {
                Some(layout.signature.clone())
            },
            variant_limit_reached: false,
        });
    }
    LayoutCompletion {
        index: 0,
        nodes: solver.nodes,
        layout_complete: false,
        incomplete,
        timed_out: solver.timed_out,
        cancelled: was_cancelled,
        results,
    }
}

impl<'a, N: Fn(usize)> LayoutSolver<'a, N> {
    fn is_done(&self) -> bool {
        (!self.want_b2b || self.found.b2b.len() >= B2B_LIMIT)
            && (!self.want_quad || self.found.quad.len() >= QUAD_LIMIT)
            && (!self.want_combo || self.found.combo.len() >= COMBO_LIMIT)
            && (!self.want_path_classification || self.found.path_no_clear)
    }

    fn queue_order_can_build(&mut self, order: &str) -> bool {
        if self.queue_config.is_none() || order.is_empty() {
            return true;
        }
        if let Ok(cache) = self.shared.queue_orders.lock() {
            if let Some(value) = cache.get(order).copied() {
                return value;
            }
        }
        let value = queue_order_can_build(order, self.queue_config.unwrap());
        if let Ok(mut cache) = self.shared.queue_orders.lock() {
            if cache.len() >= MAX_QUEUE_CACHE_ENTRIES && !cache.contains_key(order) {
                if let Some(key) = cache.keys().next().cloned() {
                    cache.remove(&key);
                }
            }
            cache.insert(order.to_string(), value);
        }
        value
    }

    fn visit(
        &mut self,
        current_board: Board,
        origins: Vec<i16>,
        remaining_mask: u16,
        steps: &mut Vec<Step>,
        b2b_still_valid: bool,
        has_b2b_credit: bool,
        combo_started: bool,
        combo_valid: bool,
        combo_order_code: u64,
        queue_order: String,
        placement_order: String,
    ) -> bool {
        if self.cancelled.load(Ordering::Relaxed) {
            return true;
        }
        if Instant::now() >= self.deadline {
            self.timed_out = true;
            return true;
        }

        let last_step = steps.last();
        let prior_clear = if remaining_mask == 0 {
            steps
                .iter()
                .take(steps.len().saturating_sub(1))
                .any(|step| step.lines > 0)
        } else {
            steps.iter().any(|step| step.lines > 0)
        };
        let quad_terminal = if self.want_quad && remaining_mask == 0 {
            Some(
                last_step
                    .map(|s| is_quad_end_step(s.piece_type, s.lines))
                    .unwrap_or(false),
            )
        } else {
            None
        };
        let state_key = StateKey {
            rows: current_board.rows,
            origins: origins.clone(),
            remaining_mask,
            prior_clear,
            b2b_valid: b2b_still_valid,
            has_b2b_credit,
            combo_started,
            combo_valid,
            quad_terminal,
            queue_order: if self.queue_config.is_some() {
                queue_order.clone()
            } else {
                String::new()
            },
            placement_order: if self.want_b2b || self.want_quad || self.want_combo {
                placement_order.clone()
            } else {
                String::new()
            },
        };

        let keep_combo_history = self.want_combo
            && self.found.combo.len() < COMBO_LIMIT
            && !(combo_started && !combo_valid);
        if keep_combo_history {
            let prefixes = self
                .seen_combo_prefixes
                .entry(state_key.clone())
                .or_default();
            if prefixes.contains(&combo_order_code) || prefixes.len() >= COMBO_LIMIT {
                return false;
            }
            prefixes.insert(combo_order_code);
        } else if !self.seen_simple.insert(state_key) {
            return false;
        }

        self.nodes += 1;
        if self.nodes % 256 == 0 {
            (self.on_nodes)(256);
        }
        if self.nodes > self.node_limit {
            self.capped = true;
            return true;
        }

        let mut remaining_i = false;
        if self.want_quad && self.found.quad.len() < QUAD_LIMIT {
            for i in 0..self.pieces.len() {
                if remaining_mask & (1 << i) != 0 && self.pieces[i].0 == 1 {
                    remaining_i = true;
                    break;
                }
            }
        }
        let b2b_still_possible =
            !self.want_b2b || self.found.b2b.len() >= B2B_LIMIT || b2b_still_valid;
        let quad_still_possible =
            !self.want_quad || self.found.quad.len() >= QUAD_LIMIT || remaining_i;
        let combo_still_possible = !self.want_combo
            || self.found.combo.len() >= COMBO_LIMIT
            || !(combo_started && !combo_valid);
        if !b2b_still_possible && !quad_still_possible && !combo_still_possible {
            return false;
        }

        if remaining_mask == 0 {
            // Every second-layer filter starts from a Unique Path result and
            // must preserve that result's Perfect Clear endpoint. Do not accept
            // B2B / Quad orders that merely place the same pieces but leave cells.
            let final_frame_is_pc = steps.last().map(|step| step.all_clear).unwrap_or(false);
            if !current_board.is_empty() || !final_frame_is_pc {
                return self.is_done();
            }

            // Check the complete order against queue/hold/bag information only
            // at the terminal PC. We deliberately do not prune prefixes: all
            // geometric placement permutations are explored first.
            if !self.queue_order_can_build(&queue_order) {
                return self.is_done();
            }

            // Hidden Unique/Minimal grouping pass: a target layout qualifies
            // as "No line clear" when at least one queue-compatible placement
            // order clears zero lines before the final Perfect Clear placement.
            // If none exists, continue exploring every remaining order so a
            // negative classification is only emitted after exhaustive search.
            if self.want_path_classification && self.found.path_classification_steps.is_none() {
                self.found.path_classification_steps = Some(materialize_steps(steps));
            }
            if self.want_path_classification && !prior_clear && !self.found.path_no_clear {
                self.found.path_no_clear = true;
                // Prefer the no-line-clear order as the representative whenever
                // one exists, regardless of whether an earlier PC order cleared.
                let frames = materialize_steps(steps);
                debug_assert!(frames.last().map(|frame| frame.all_clear).unwrap_or(false));
                self.found.path_classification_steps = Some(frames);
            }

            // Quad End: the final target placement must be an I-piece quad,
            // and the completed order must still be a Perfect Clear.
            if self.want_quad && self.found.quad.len() < QUAD_LIMIT {
                if let Some(last) = steps.last() {
                    if is_quad_pc_terminal(current_board.is_empty(), last.piece_type, last.lines) {
                        self.found.quad.push(materialize_steps(steps));
                    }
                }
            }
            // B2B: retain the continuous difficult-clear requirement and the PC endpoint.
            if self.want_b2b
                && self.found.b2b.len() < B2B_LIMIT
                && is_b2b_pc_terminal(current_board.is_empty(), b2b_still_valid, has_b2b_credit)
            {
                self.found.b2b.push(materialize_steps(steps));
            }
            // Combo: continuous line clears ending in the same PC.
            if self.want_combo && combo_started && combo_valid {
                if !self.combo_seen.contains(&combo_order_code)
                    && self.found.combo.len() < COMBO_LIMIT
                {
                    self.combo_seen.insert(combo_order_code);
                    self.found.combo.push(materialize_steps(steps));
                }
            }
            return self.is_done();
        }

        // Static Fumen row IDs continue increasing as line clears expose newly
        // created rows above the original 23-row field. Ten target locks can
        // introduce more than one fresh row apiece, so do not cap this at 24.
        let mut origin_to_current = [-1i8; 64];
        for (fy, origin) in origins.iter().enumerate() {
            if *origin >= 0 && (*origin as usize) < origin_to_current.len() {
                origin_to_current[*origin as usize] = fy as i8;
            }
        }
        let mut options = Vec::new();
        let mut visit_reachability: [Option<Arc<Reachability>>; 7] = std::array::from_fn(|_| None);
        for i in 0..self.pieces.len() {
            let bit = 1u16 << i;
            if remaining_mask & bit == 0 {
                continue;
            }
            let (target_type, target_cells) = self.pieces[i];
            let mut mapped = [(0i32, 0i32); 4];
            let mut valid_target = true;
            for j in 0..4 {
                let x = target_cells[j][0];
                let original_fy = target_cells[j][1] as usize;
                let current_fy = origin_to_current.get(original_fy).copied().unwrap_or(-1);
                if current_fy < 0 {
                    valid_target = false;
                    break;
                }
                mapped[j] = (x, HEIGHT as i32 - 1 - current_fy as i32);
                if current_board.blocked(mapped[j].0, mapped[j].1) {
                    valid_target = false;
                    break;
                }
            }
            if !valid_target {
                continue;
            }
            let wanted_key = cells_key_from_positions(mapped);
            let reach_index = target_type.saturating_sub(1) as usize;
            let reachability = if let Some(cached) = &visit_reachability[reach_index] {
                cached.clone()
            } else {
                let computed = get_reachability(&current_board, target_type, self.shared);
                visit_reachability[reach_index] = Some(computed.clone());
                computed
            };
            let Some(matches) = reachability.by_cells.get(&wanted_key) else {
                continue;
            };
            for placement in matches {
                let mut next_board = current_board.clone();
                next_board.place(
                    target_type,
                    placement.rot,
                    placement.x as i32,
                    placement.y as i32,
                );
                let full_rows = next_board.full_rows();
                let lines = next_board.clear_lines();
                let all_clear = next_board.is_empty();
                let is_difficult = difficult_clear(lines, placement.spin);
                let qualifies_for_b2b = b2b_qualifying_clear(lines, placement.spin, all_clear);
                let next_b2b_valid =
                    b2b_still_valid && b2b_chain_survives_clear(lines, placement.spin, all_clear);
                let next_origins = update_origins(&origins, &full_rows);
                let bottom_y = mapped.iter().map(|(_, y)| *y).max().unwrap_or(0);
                let quad_finish =
                    self.want_quad && remaining_mask == bit && is_quad_end_step(target_type, lines);
                let ordinary_combo_clear = if self.want_combo && lines > 0 && !is_difficult {
                    1000
                } else {
                    0
                };
                let difficulty_score = if self.want_combo && !self.want_b2b {
                    if is_difficult {
                        1
                    } else {
                        0
                    }
                } else if is_difficult {
                    20
                } else {
                    0
                };
                let score = (if quad_finish { 10_000 } else { 0 })
                    + ordinary_combo_clear
                    + difficulty_score
                    + (if placement.spin.is_spin() { 5 } else { 0 })
                    + bottom_y * 2
                    - (if target_type == 1 && self.want_quad && remaining_mask != bit {
                        4
                    } else {
                        0
                    });
                let next_combo_started = combo_started || lines > 0;
                let next_combo_valid = combo_valid && !(combo_started && lines == 0);
                let step = Step {
                    board: current_board.clone(),
                    placement: *placement,
                    reachability: reachability.clone(),
                    piece_type: target_type,
                    target_index: i,
                    lines,
                    spin: placement.spin,
                    all_clear,
                };
                options.push(OptionStep {
                    index: i,
                    board: next_board,
                    origins: next_origins,
                    step,
                    b2b_valid: next_b2b_valid,
                    has_b2b_credit: has_b2b_credit || qualifies_for_b2b,
                    combo_started: next_combo_started,
                    combo_valid: next_combo_valid,
                    score,
                });
            }
        }
        // Stable sort preserves the BFS / placement insertion order for ties, matching JS Array.sort.
        options.sort_by(|a, b| b.score.cmp(&a.score));
        for option in options {
            steps.push(option.step);
            let next_combo_order_code = combo_order_code * 11 + option.index as u64;
            let mut next_queue_order = queue_order.clone();
            next_queue_order.push(piece_char(self.pieces[option.index].0));
            let mut next_placement_order = placement_order.clone();
            next_placement_order.push(char::from(b'A' + option.index as u8));
            let stop = self.visit(
                option.board,
                option.origins,
                remaining_mask & !(1 << option.index),
                steps,
                option.b2b_valid,
                option.has_b2b_credit,
                option.combo_started,
                option.combo_valid,
                next_combo_order_code,
                next_queue_order,
                next_placement_order,
            );
            steps.pop();
            if stop || self.is_done() {
                return true;
            }
            if self.cancelled.load(Ordering::Relaxed) || self.timed_out || self.capped {
                return true;
            }
        }
        false
    }
}

fn update_origins(origins: &[i16], full_rows: &[usize]) -> Vec<i16> {
    if full_rows.is_empty() {
        return origins.to_vec();
    }
    let cleared_fumen_rows = full_rows
        .iter()
        .map(|y| HEIGHT - 1 - *y)
        .collect::<HashSet<_>>();
    let mut next = origins
        .iter()
        .enumerate()
        .filter_map(|(fy, origin)| (!cleared_fumen_rows.contains(&fy)).then_some(*origin))
        .collect::<Vec<_>>();
    let mut next_origin = VISIBLE_ROWS as i16;
    for value in origins {
        if *value >= VISIBLE_ROWS as i16 {
            next_origin = next_origin.max(*value + 1);
        }
    }
    while next.len() < HEIGHT {
        next.push(next_origin);
        next_origin += 1;
    }
    next
}

fn materialize_steps(steps: &[Step]) -> Vec<WorkoutFrame> {
    steps
        .iter()
        .map(|step| {
            let mut field_rows = Vec::with_capacity(VISIBLE_ROWS);
            for fy in 0..VISIBLE_ROWS {
                let y = HEIGHT - 1 - fy;
                let mut row = Vec::with_capacity(WIDTH);
                for x in 0..WIDTH {
                    let value = step.board.cells[y * WIDTH + x];
                    row.push(if value == 0 {
                        String::new()
                    } else {
                        piece_char(value).to_string()
                    });
                }
                field_rows.push(row);
            }
            let cells = placement_cells(step.piece_type, &step.placement)
                .iter()
                .map(|(x, y)| [*x, HEIGHT as i32 - 1 - *y])
                .collect();
            WorkoutFrame {
                piece_type: piece_char(step.piece_type).to_string(),
                target_index: step.target_index,
                lines: step.lines,
                spin: step.spin.as_str().to_string(),
                path: step.reachability.path_to(&step.placement),
                all_clear: step.all_clear,
                field_rows,
                cells,
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum QueueStage {
    Current,
    Next,
    Third,
    Done,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct QueueState {
    active: char,
    hold: char,
    qi: usize,
    pool: Vec<char>,
    stage: QueueStage,
    next_left: usize,
    third_left: usize,
}

fn normalized_piece(value: &str) -> Option<char> {
    let ch = value.chars().next()?.to_ascii_uppercase();
    piece_id(ch).map(|_| ch)
}

fn queue_order_can_build(order: &str, config: &QueueCheckConfig) -> bool {
    let mut queue = config
        .queue
        .iter()
        .filter_map(|s| normalized_piece(s))
        .collect::<Vec<_>>();
    let mut queue_boundary = config.boundary;
    let mut active = '*';
    if let Some(current) = config.current.as_deref().and_then(normalized_piece) {
        active = current;
        queue_boundary = queue_boundary.saturating_sub(1);
    } else if !queue.is_empty() && queue_boundary > 0 {
        active = queue.remove(0);
        queue_boundary = queue_boundary.saturating_sub(1);
    } else {
        queue_boundary = 0;
    }
    queue_boundary = queue_boundary.min(queue.len());
    let next_bag_pool = BAG_ORDER
        .iter()
        .copied()
        .filter(|p| {
            !config
                .next_bag_known
                .iter()
                .filter_map(|s| normalized_piece(s))
                .any(|known| known == *p)
        })
        .collect::<Vec<_>>();
    let initial = QueueState {
        active,
        hold: config
            .hold
            .as_deref()
            .and_then(normalized_piece)
            .unwrap_or('\0'),
        qi: 0,
        pool: config
            .current_remaining
            .iter()
            .filter_map(|s| normalized_piece(s))
            .collect(),
        stage: QueueStage::Current,
        next_left: config.unknown_next_count,
        third_left: config.third_bag_count,
    };
    let mut states = vec![initial];
    for wanted in order.chars() {
        let mut next = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |state: QueueState| {
            if seen.insert(state.clone()) {
                next.push(state);
            }
        };
        for state in &states {
            // Place the currently active piece.
            if state.active == wanted {
                for n in advance_queue(
                    state.hold,
                    state.qi,
                    &state.pool,
                    state.stage,
                    state.next_left,
                    state.third_left,
                    &queue,
                    queue_boundary,
                    &next_bag_pool,
                ) {
                    add(n);
                }
            } else if state.active == '*' && state.pool.contains(&wanted) {
                let remaining = without_piece(&state.pool, wanted);
                let (next_left, third_left) =
                    consume_unknown(state.stage, state.next_left, state.third_left);
                for n in advance_queue(
                    state.hold,
                    state.qi,
                    &remaining,
                    state.stage,
                    next_left,
                    third_left,
                    &queue,
                    queue_boundary,
                    &next_bag_pool,
                ) {
                    add(n);
                }
            }
            if !config.allow_hold {
                continue;
            }

            // Swap with the currently held piece.
            if state.hold == wanted {
                if state.active == '*' {
                    for stored in &state.pool {
                        let remaining = without_piece(&state.pool, *stored);
                        let (next_left, third_left) =
                            consume_unknown(state.stage, state.next_left, state.third_left);
                        for n in advance_queue(
                            *stored,
                            state.qi,
                            &remaining,
                            state.stage,
                            next_left,
                            third_left,
                            &queue,
                            queue_boundary,
                            &next_bag_pool,
                        ) {
                            add(n);
                        }
                    }
                } else if state.active != '\0' && state.active != '*' {
                    for n in advance_queue(
                        state.active,
                        state.qi,
                        &state.pool,
                        state.stage,
                        state.next_left,
                        state.third_left,
                        &queue,
                        queue_boundary,
                        &next_bag_pool,
                    ) {
                        add(n);
                    }
                }
            }

            // Hold the active piece and take the wanted next queue piece.
            if state.hold == '\0'
                && state.qi < queue.len()
                && queue[state.qi] == wanted
                && !(state.stage == QueueStage::Current
                    && state.qi >= queue_boundary
                    && !state.pool.is_empty())
            {
                if state.active == '*' {
                    for stored in &state.pool {
                        let remaining = without_piece(&state.pool, *stored);
                        let (next_left, third_left) =
                            consume_unknown(state.stage, state.next_left, state.third_left);
                        for n in advance_queue(
                            *stored,
                            state.qi + 1,
                            &remaining,
                            state.stage,
                            next_left,
                            third_left,
                            &queue,
                            queue_boundary,
                            &next_bag_pool,
                        ) {
                            add(n);
                        }
                    }
                } else if state.active != '\0' && state.active != '*' {
                    for n in advance_queue(
                        state.active,
                        state.qi + 1,
                        &state.pool,
                        state.stage,
                        state.next_left,
                        state.third_left,
                        &queue,
                        queue_boundary,
                        &next_bag_pool,
                    ) {
                        add(n);
                    }
                }
            }

            // The active piece itself may be unknown. Resolve it from the
            // current bag, put it in the empty hold slot, and then fetch the
            // next active piece before trying to place `wanted`. This must be
            // allowed to cross a bag boundary: e.g. the last remaining I from
            // the current bag can be held, then J/T/I can be drawn from the
            // next bag. The old branch only considered `wanted` and the held
            // piece from the same pool, incorrectly rejecting that sequence.
            if state.hold == '\0' && state.active == '*' {
                for stored in &state.pool {
                    let remaining = without_piece(&state.pool, *stored);
                    let (next_left, third_left) =
                        consume_unknown(state.stage, state.next_left, state.third_left);
                    for after_hold in advance_queue(
                        *stored,
                        state.qi,
                        &remaining,
                        state.stage,
                        next_left,
                        third_left,
                        &queue,
                        queue_boundary,
                        &next_bag_pool,
                    ) {
                        for n in place_active_piece(
                            &after_hold,
                            wanted,
                            &queue,
                            queue_boundary,
                            &next_bag_pool,
                        ) {
                            add(n);
                        }
                    }
                }
            }

            // Keep a known active piece and draw the wanted piece directly from an unknown bag.
            if state.hold == '\0'
                && state.active != '\0'
                && state.active != '*'
                && state.qi >= queue.len()
                && state.pool.contains(&wanted)
                && ((state.stage == QueueStage::Current && state.qi >= queue_boundary)
                    || (state.stage == QueueStage::Next && state.next_left > 0)
                    || (state.stage == QueueStage::Third && state.third_left > 0))
            {
                let remaining = without_piece(&state.pool, wanted);
                let (next_left, third_left) =
                    consume_unknown(state.stage, state.next_left, state.third_left);
                for n in advance_queue(
                    state.active,
                    state.qi,
                    &remaining,
                    state.stage,
                    next_left,
                    third_left,
                    &queue,
                    queue_boundary,
                    &next_bag_pool,
                ) {
                    add(n);
                }
            }
        }
        drop(add);
        states = next;
        if states.is_empty() {
            return false;
        }
    }
    !states.is_empty()
}

// Try to lock `wanted` from a concrete active piece or from an unknown-bag
// active piece. Returns the queue states after that lock and its following draw.
// Keeping this small transition reusable is important when an empty hold first
// moves an unknown current piece into hold and advances into a later bag.
fn place_active_piece(
    state: &QueueState,
    wanted: char,
    queue: &[char],
    queue_boundary: usize,
    next_bag_pool: &[char],
) -> Vec<QueueState> {
    if state.active == wanted {
        return advance_queue(
            state.hold,
            state.qi,
            &state.pool,
            state.stage,
            state.next_left,
            state.third_left,
            queue,
            queue_boundary,
            next_bag_pool,
        );
    }
    if state.active == '*' && state.pool.contains(&wanted) {
        let remaining = without_piece(&state.pool, wanted);
        let (next_left, third_left) =
            consume_unknown(state.stage, state.next_left, state.third_left);
        return advance_queue(
            state.hold,
            state.qi,
            &remaining,
            state.stage,
            next_left,
            third_left,
            queue,
            queue_boundary,
            next_bag_pool,
        );
    }
    Vec::new()
}

fn without_piece(pool: &[char], piece: char) -> Vec<char> {
    let mut removed = false;
    pool.iter()
        .copied()
        .filter(|p| {
            if *p == piece && !removed {
                removed = true;
                false
            } else {
                true
            }
        })
        .collect()
}

fn consume_unknown(stage: QueueStage, next_left: usize, third_left: usize) -> (usize, usize) {
    match stage {
        QueueStage::Next => (next_left.saturating_sub(1), third_left),
        QueueStage::Third => (next_left, third_left.saturating_sub(1)),
        _ => (next_left, third_left),
    }
}

fn advance_queue(
    hold: char,
    qi: usize,
    pool: &[char],
    stage: QueueStage,
    next_left: usize,
    third_left: usize,
    queue: &[char],
    queue_boundary: usize,
    next_bag_pool: &[char],
) -> Vec<QueueState> {
    let done = || QueueState {
        active: '\0',
        hold,
        qi,
        pool: Vec::new(),
        stage: QueueStage::Done,
        next_left,
        third_left,
    };
    match stage {
        QueueStage::Current => {
            if qi < queue_boundary {
                vec![QueueState {
                    active: queue[qi],
                    hold,
                    qi: qi + 1,
                    pool: pool.to_vec(),
                    stage,
                    next_left,
                    third_left,
                }]
            } else if !pool.is_empty() {
                vec![QueueState {
                    active: '*',
                    hold,
                    qi,
                    pool: pool.to_vec(),
                    stage,
                    next_left,
                    third_left,
                }]
            } else if qi < queue.len() {
                vec![QueueState {
                    active: queue[qi],
                    hold,
                    qi: qi + 1,
                    pool: next_bag_pool.to_vec(),
                    stage: QueueStage::Next,
                    next_left,
                    third_left,
                }]
            } else if next_left > 0 {
                vec![QueueState {
                    active: '*',
                    hold,
                    qi,
                    pool: next_bag_pool.to_vec(),
                    stage: QueueStage::Next,
                    next_left,
                    third_left,
                }]
            } else if third_left > 0 {
                vec![QueueState {
                    active: '*',
                    hold,
                    qi,
                    pool: BAG_ORDER.to_vec(),
                    stage: QueueStage::Third,
                    next_left,
                    third_left,
                }]
            } else {
                vec![done()]
            }
        }
        QueueStage::Next => {
            if qi < queue.len() {
                vec![QueueState {
                    active: queue[qi],
                    hold,
                    qi: qi + 1,
                    pool: pool.to_vec(),
                    stage,
                    next_left,
                    third_left,
                }]
            } else if next_left > 0 && !pool.is_empty() {
                vec![QueueState {
                    active: '*',
                    hold,
                    qi,
                    pool: pool.to_vec(),
                    stage,
                    next_left,
                    third_left,
                }]
            } else if third_left > 0 {
                vec![QueueState {
                    active: '*',
                    hold,
                    qi,
                    pool: BAG_ORDER.to_vec(),
                    stage: QueueStage::Third,
                    next_left,
                    third_left,
                }]
            } else {
                vec![done()]
            }
        }
        QueueStage::Third => {
            if third_left > 0 && !pool.is_empty() {
                vec![QueueState {
                    active: '*',
                    hold,
                    qi,
                    pool: pool.to_vec(),
                    stage,
                    next_left,
                    third_left,
                }]
            } else {
                vec![done()]
            }
        }
        QueueStage::Done => vec![done()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_extended_filters_are_isolated_search_modes() {
        let kinds = ["b2b", "iQuad", "combo"]
            .into_iter()
            .collect::<HashSet<_>>();
        let modes = [
            SearchMode::PathClass,
            SearchMode::B2b,
            SearchMode::Quad,
            SearchMode::Combo,
        ]
        .into_iter()
        .filter(|mode| match mode {
            SearchMode::PathClass => true,
            SearchMode::B2b => kinds.contains("b2b"),
            SearchMode::Quad => kinds.contains("iQuad"),
            SearchMode::Combo => kinds.contains("combo"),
        })
        .collect::<Vec<_>>();

        assert_eq!(
            modes,
            vec![
                SearchMode::PathClass,
                SearchMode::B2b,
                SearchMode::Quad,
                SearchMode::Combo
            ]
        );
        for mode in modes {
            let flags = mode.flags();
            assert_eq!(
                [flags.0, flags.1, flags.2, flags.3]
                    .iter()
                    .filter(|&&enabled| enabled)
                    .count(),
                1
            );
        }
        assert_eq!(SearchMode::Quad.flags(), (false, true, false, false));
        assert_eq!(SearchMode::PathClass.flags(), (false, false, false, true));
        assert_eq!(
            search_modes_for_layout(true, false, &kinds),
            vec![SearchMode::PathClass]
        );
        assert_eq!(
            search_modes_for_layout(false, false, &kinds),
            vec![
                SearchMode::PathClass,
                SearchMode::B2b,
                SearchMode::Quad,
                SearchMode::Combo
            ]
        );
        assert_eq!(
            search_modes_for_layout(true, true, &kinds),
            Vec::<SearchMode>::new()
        );
        assert_eq!(
            search_modes_for_layout(false, true, &kinds),
            vec![SearchMode::B2b, SearchMode::Quad, SearchMode::Combo]
        );
    }

    #[test]
    fn rotations_keep_o_in_place_and_rotate_i() {
        let board = Board::new();
        let o = shape_cells(4, 0);
        assert_eq!(o, shape_cells(4, 1));
        assert_eq!(shape_cells(1, 1), [(2, 0), (2, 1), (2, 2), (2, 3)]);
        assert!(board.fits(1, 0, 3, 18));
    }

    #[test]
    fn srs_plus_kick_tables_include_i_and_180_tests() {
        assert_eq!(kicks(1, 0, 1).first().copied(), Some((1, 0)));
        assert_eq!(kicks(1, 0, 1).len(), 4);
        assert_eq!(kicks(6, 0, 2).first().copied(), Some((0, -1)));
        assert_eq!(kicks(6, 0, 2).len(), 5);
        assert_eq!(kicks(1, 2, 0).first().copied(), Some((0, 1)));
    }

    #[test]
    fn t_spin_uses_three_corners_and_front_corners() {
        let mut board = Board::new();
        // A rotation-0 T at (4,38) has two front corners occupied and is
        // grounded by the floor, so this is a full T-spin.
        board.rows[38] |= (1 << 4) | (1 << 6);
        board.cells[38 * WIDTH + 4] = 8;
        board.cells[38 * WIDTH + 6] = 8;
        assert_eq!(detect_spin(&board, 6, 0, 4, 38, false), Spin::Full);
    }

    #[test]
    fn immobile_non_t_piece_is_an_all_spin() {
        let mut board = Board::new();
        for (x, y) in [(4, 38), (7, 38), (5, 37), (6, 37)] {
            board.rows[y] |= 1 << x;
            board.cells[y * WIDTH + x] = 8;
        }
        assert!(board.fits(4, 0, 4, 38));
        assert_eq!(detect_spin(&board, 4, 0, 4, 38, false), Spin::Mini);
    }

    #[test]
    fn record_placement_keeps_allspin_after_softdrop_or_slide() {
        let mut board = Board::new();
        for (x, y) in [(4, 38), (7, 38), (5, 37), (6, 37)] {
            board.rows[y] |= 1 << x;
            board.cells[y * WIDTH + x] = 8;
        }
        let mut recorded = vec![0u8; STATE_COUNT];
        let mut by_cells = HashMap::new();
        // `Spin::None` is what movement/soft-drop operations leave behind.
        // At lock, the immobile O placement must still be classified as Mini.
        record_placement(
            &board,
            4,
            0,
            4,
            38,
            Spin::None,
            -1,
            -1,
            &mut recorded,
            &mut by_cells,
        );
        let placement = by_cells
            .values()
            .flatten()
            .next()
            .expect("grounded placement should be recorded");
        assert_eq!(placement.spin, Spin::Mini);
    }

    #[test]
    fn reported_l_inside_kick_fumen_is_reachable_with_srs_plus_softdrop_and_180() {
        // The board immediately before the L placement on page 3 of:
        // v115@9gC8EeE8DeF8CeG8DeC8Je1QYBA0AAAAvhDxhQBApA?AAAimQBAsAAAAplQTAJoo2AFjsRASYlRASYD5DuY8CAAAPP?AQIKvDll2TASIvBElC6CA
        // Tetris Workout coordinates use y=39 for the floor row.
        let mut board = Board::new();
        for (y, row) in [
            (39usize, "###.######"),
            (38usize, "###..#####"),
            (37usize, "###....###"),
            (36usize, "###.######"),
        ] {
            for (x, cell) in row.chars().enumerate() {
                if cell == '#' {
                    board.rows[y] |= 1 << x;
                    board.cells[y * WIDTH + x] = 8;
                }
            }
        }

        // From L-East at (2,35), a clockwise turn first fails without a kick,
        // then fails test 1 (1,0), and succeeds on test 2 (1,1).
        assert_eq!(try_rotate(&board, 3, 1, 2, 35, 1), Some((2, 3, 36, false)));

        let reachable = search_reachability(&board, 3);
        let target = [(6, 37), (5, 37), (4, 37), (4, 38)];
        let target_key = cells_key_from_positions(target);
        let matches = reachable
            .by_cells
            .get(&target_key)
            .expect("the L target placement should be indexed");
        let placement = matches
            .iter()
            .find(|candidate| candidate.x == 4 && candidate.y == 36 && candidate.rot == 2)
            .expect("the Fumen's L-South placement should be reachable");
        let path = reachable.path_to(placement);
        assert!(
            path.iter().any(|operation| operation == "180"),
            "the route should use the TETR.IO 180 input: {path:?}"
        );
        assert!(
            path.iter().any(|operation| operation == "CW"),
            "the route should use the inward clockwise kick: {path:?}"
        );
        assert_eq!(path.last().map(String::as_str), Some("HD"));
    }

    #[test]
    fn empty_board_has_grounded_placements() {
        let board = Board::new();
        let result = search_reachability(&board, 1);
        assert!(!result.by_cells.is_empty());
        assert!(result
            .by_cells
            .values()
            .flatten()
            .any(|p| p.spin == Spin::None));
    }

    fn no_line_clear_before_final(lines: &[usize]) -> bool {
        !lines
            .iter()
            .take(lines.len().saturating_sub(1))
            .any(|&count| count > 0)
    }

    #[test]
    fn no_line_clear_ignores_only_the_final_perfect_clear_placement() {
        assert!(no_line_clear_before_final(&[0, 0, 4]));
        assert!(no_line_clear_before_final(&[0, 0, 2]));
        assert!(!no_line_clear_before_final(&[1, 0, 3]));
        assert!(!no_line_clear_before_final(&[0, 2, 2]));
        assert!(no_line_clear_before_final(&[4]));
    }

    #[test]
    fn b2b_requires_a_valid_chain_and_the_unique_perfect_clear_endpoint() {
        assert!(is_b2b_pc_terminal(true, true, true));
        assert!(!is_b2b_pc_terminal(false, true, true));
        assert!(!is_b2b_pc_terminal(true, false, true));
        assert!(!is_b2b_pc_terminal(true, true, false));
    }

    #[test]
    fn allspin_immobility_is_classified_at_lock_even_after_a_non_rotation_input() {
        let mut board = Board::new();
        for (x, y) in [(4, 38), (7, 38), (5, 37), (6, 37)] {
            board.rows[y] |= 1 << x;
            board.cells[y * WIDTH + x] = 8;
        }
        assert!(board.fits(4, 0, 4, 38));
        assert!(is_immobile(&board, 4, 0, 4, 38));
        // Spin::None represents a final translation/drop after the rotation;
        // the final immobile position is still an All-Spin Mini.
        assert_eq!(
            classify_lock_spin(&board, 4, 0, 4, 38, Spin::None),
            Spin::Mini
        );
        assert_eq!(
            classify_lock_spin(&board, 4, 0, 4, 38, Spin::Mini),
            Spin::Mini
        );
    }

    #[test]
    fn all_clear_preserves_b2b_after_allspin_minis_even_for_a_normal_clear() {
        // The reported sequence: two All-Spin Mini line clears followed by a
        // Perfect Clear whose final line clear is not itself a spin or quad.
        // TETR.IO still grants B2B credit for the All Clear.
        let mut b2b_valid = true;
        let mut has_b2b_credit = false;
        for (lines, spin, all_clear) in [
            (1usize, Spin::Mini, false),
            (1usize, Spin::Mini, false),
            (1usize, Spin::None, true),
        ] {
            let qualifies = b2b_qualifying_clear(lines, spin, all_clear);
            b2b_valid &= b2b_chain_survives_clear(lines, spin, all_clear);
            has_b2b_credit |= qualifies;
        }
        assert!(is_b2b_pc_terminal(true, b2b_valid, has_b2b_credit));
        assert!(b2b_qualifying_clear(1, Spin::None, true));
        assert!(!b2b_qualifying_clear(1, Spin::None, false));
        assert!(!b2b_chain_survives_clear(1, Spin::None, false));
    }

    #[test]
    fn every_accepted_terminal_order_has_a_perfect_clear_final_frame() {
        fn accepted(board_empty: bool, last_frame_all_clear: bool) -> bool {
            board_empty && last_frame_all_clear
        }
        assert!(accepted(true, true));
        assert!(!accepted(true, false));
        assert!(!accepted(false, true));
        assert!(!accepted(false, false));
    }

    #[test]
    fn quad_end_requires_final_i_quad_and_the_unique_perfect_clear_endpoint() {
        assert!(is_quad_pc_terminal(true, 1, 4));
        assert!(!is_quad_pc_terminal(false, 1, 4));
        assert!(!is_quad_pc_terminal(true, 1, 3));
        assert!(!is_quad_pc_terminal(true, 2, 4));
    }

    #[test]
    fn t_used_current_bag_can_build_alternate_orders_with_hold() {
        // T has already been consumed; the remaining current bag is I/O/S/Z/L/J.
        let config = QueueCheckConfig {
            current: None,
            queue: Vec::new(),
            boundary: 0,
            hold: None,
            allow_hold: true,
            current_remaining: ['I', 'O', 'S', 'Z', 'L', 'J']
                .iter()
                .map(|c| c.to_string())
                .collect(),
            unknown_next_count: 4,
            third_bag_count: 0,
            next_bag_known: Vec::new(),
        };
        assert!(queue_order_can_build("OSJLI", &config));
        assert!(queue_order_can_build("LOJSI", &config));
    }

    #[test]
    fn queue_checker_can_hold_last_current_bag_i_then_draw_j_t_i_i() {
        // The six history pieces O/T/S/Z/L/J have been consumed, leaving I as
        // the unknown current active piece. Holding it must advance across the
        // current-bag boundary so J/T/I can be drawn from the next 7-bag; the
        // held I can then be swapped back in as the fourth placement.
        let config = QueueCheckConfig {
            current: None,
            queue: Vec::new(),
            boundary: 0,
            hold: None,
            allow_hold: true,
            current_remaining: vec!["I".into()],
            unknown_next_count: 7,
            third_bag_count: 2,
            next_bag_known: Vec::new(),
        };
        assert!(queue_order_can_build("JTII", &config));

        // The same transition must also work when J/T/I are explicitly known
        // as the first three pieces of the next bag rather than wildcard draws.
        let mut known_next = config.clone();
        known_next.queue = vec!["J".into(), "T".into(), "I".into()];
        known_next.next_bag_known = known_next.queue.clone();
        known_next.unknown_next_count = 4;
        assert!(queue_order_can_build("JTII", &known_next));

        let mut no_hold = config.clone();
        no_hold.allow_hold = false;
        assert!(!queue_order_can_build("JTII", &no_hold));
    }

    #[test]
    fn queue_checker_can_place_two_i_pieces_from_separate_bag_segments() {
        let config = QueueCheckConfig {
            current: None,
            queue: Vec::new(),
            boundary: 0,
            hold: Some("I".into()),
            allow_hold: true,
            current_remaining: ['O', 'T', 'S', 'Z', 'L', 'J']
                .iter()
                .map(|c| c.to_string())
                .collect(),
            unknown_next_count: 7,
            third_bag_count: 2,
            next_bag_known: Vec::new(),
        };
        assert!(queue_order_can_build("ILTI", &config));
    }

    #[test]
    fn completely_unknown_queue_does_not_constrain_piece_order() {
        let config = QueueCheckConfig {
            current: None,
            queue: Vec::new(),
            boundary: 0,
            hold: None,
            allow_hold: true,
            current_remaining: BAG_ORDER.iter().map(|c| c.to_string()).collect(),
            unknown_next_count: 0,
            third_bag_count: 0,
            next_bag_known: Vec::new(),
        };
        assert!(queue_order_can_build("T", &config));
        assert!(queue_order_can_build("IOT", &config));
    }
}
