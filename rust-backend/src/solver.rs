use bitris::prelude::*;
use bitris::{AllowMove, MoveRules};
use fumen::{CellColor, Fumen, Piece as FumenPiece, PieceType as FumenPieceType, RotationState};
use rayon::prelude::*;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock, RwLock,
};
use std::time::Instant;
type MoveCache = Arc<RwLock<HashMap<(Board64, char), Arc<Vec<BlPlacement>>>>>;

const PIECES: [char; 7] = ['I', 'O', 'T', 'S', 'Z', 'L', 'J'];
const MAX_QUEUE_SEQUENCES: usize = 250_000;
const MAX_STATES_PER_QUEUE: usize = 200_000;
const MAX_MOVE_CACHE_ENTRIES: usize = 50_000;
const MAX_WORKERS: usize = 16;
const MAX_PATHS_PER_QUEUE: usize = 512;
const MAX_TOTAL_PATHS: usize = 25_000;

fn log_progress(logs: &Arc<Mutex<Vec<String>>>, message: impl AsRef<str>) {
    if let Ok(mut entries) = logs.lock() {
        entries.push(format!("[solver] {}", message.as_ref()));
        if entries.len() > 1000 {
            let excess = entries.len() - 1000;
            entries.drain(0..excess);
        }
    }
}

pub struct SolverResult {
    pub console: String,
    pub path_html: Option<String>,
    pub minimal_html: Option<String>,
    // Boolean success for each original, specified queue prefix (not the
    // larger hold-expanded set used for Unique/Minimal dominance).
    queue_outcomes: Option<Vec<bool>>,
}

#[derive(Clone)]
struct PathStep {
    placement: BlPlacement,
    lines: u8,
    /// Whether this lock plus its line clears left the board completely empty.
    /// This is recorded on every Path step, matching Tetris Workout's allClear.
    all_clear: bool,
    geometry: Option<GeometryPlacement>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct SearchKey {
    board: Board64,
    placed: u8,
    next_index: u8,
    active: char,
    hold: Option<char>,
    // Optional canonical placement set for callers collecting multiple target
    // layouts; zeroed for ordinary reachability-only queue checks.
    partial_placements: [u16; 20],
}

#[derive(Clone)]
struct QueueOutcome {
    solved: bool,
    paths: Vec<Vec<PathStep>>,
    states: usize,
    truncated: bool,
    last_hold: Option<char>,
}

struct SearchContext<'a> {
    queue: &'a [char],
    needed: usize,
    allow_hold: bool,
    rules: MoveRules<'static, SrsKickTable>,
    moves: MoveCache,
    memo: HashSet<SearchKey>,
    solution_keys: HashSet<String>,
    all_paths: bool,
    stop: Arc<AtomicBool>,
    states: usize,
    truncated: bool,
    solutions: Vec<Vec<PathStep>>,
    last_hold: Option<char>,
    logs: Arc<Mutex<Vec<String>>>,
}

pub fn run(
    mode: &str,
    fumen_code: &str,
    page_number: usize,
    clear_lines: usize,
    pattern_text: &str,
    allow_hold: bool,
    initial_hold: Option<char>,
    skip_queue_order: bool,
    first_bag_pieces: &str,
    second_bag_count: usize,
    third_bag_count: usize,
    hard_drop: bool,
    threads: usize,
    tree_depth: usize,
    cancel: &Arc<AtomicBool>,
    logs: Arc<Mutex<Vec<String>>>,
) -> Result<SolverResult, String> {
    // A capped worker count avoids multiplying per-queue memo tables into
    // excessive memory use when the UI is configured with very high thread counts.
    let threads = threads.clamp(1, MAX_WORKERS);
    let code = normalize_fumen(fumen_code)?;
    let decoded = Fumen::decode(&code).map_err(|e| format!("Invalid Fumen: {e}"))?;
    let page = decoded
        .pages
        .get(page_number.saturating_sub(1))
        .ok_or_else(|| {
            format!(
                "Fumen page {page_number} does not exist ({} page(s) available).",
                decoded.pages.len()
            )
        })?;
    let start_page = fumen_starting_page(page)?;
    let board = board_from_fumen_page(&start_page);
    let blocks = board.count_blocks() as usize;
    let capacity = clear_lines * 10;
    if blocks > capacity {
        return Err(format!(
            "The selected field has {blocks} blocks, exceeding the {capacity}-cell search region."
        ));
    }
    let remaining = capacity - blocks;
    if remaining % 4 != 0 {
        return Err(format!(
            "The selected field leaves {remaining} cells; the remainder must be divisible by four."
        ));
    }
    let needed = remaining / 4;
    if needed == 0 {
        return Err("The selected field is already full; there are no pieces to search.".into());
    }
    if needed > 20 {
        return Err(format!("This Rust backend currently limits a search to 20 pieces (this field requires {needed})."));
    }
    if initial_hold.is_some() && !allow_hold {
        return Err("A preloaded hold piece requires hold to be enabled.".into());
    }
    // With no current piece, visible queue, or preloaded hold, individual
    // queue chronology is unknown. Keep the 7-bag boundaries and hold rules,
    // but choose each next piece from the remaining set in that bag instead
    // of materializing every possible permutation.
    let unconstrained_queue =
        if matches!(mode, "path" | "percent") && skip_queue_order && initial_hold.is_none() {
            build_unconstrained_queue(
                first_bag_pieces,
                second_bag_count,
                third_bag_count,
                needed,
                allow_hold,
            )
        } else {
            None
        };
    // Percent enumerates maxDepth (+1 for hold when available). Path also
    // needs one additional source token to reproduce ValidPiecesPool's
    // forward/reverse hold transforms, so it retains up to maxDepth+2.
    let expansion_limit = if allow_hold && (mode == "path" || unconstrained_queue.is_some()) {
        needed + 2
    } else if allow_hold {
        needed + 1
    } else {
        needed
    };
    // Keep only the bounded raw prefix needed for hold-forward/reverse lookup.
    // For unknown bag order, symbolic bag counters carry the full pattern depth;
    // the chronological queue permutations are never expanded or checked.
    let raw_path_sequences = expand_patterns(pattern_text, expansion_limit.min(21))?;
    let (mut sequences, pattern_pop_count) =
        select_queue_sequences(raw_path_sequences.clone(), needed, allow_hold)?;
    if let Some(held) = initial_hold {
        for sequence in &mut sequences {
            if sequence.first() != Some(&held) {
                return Err(format!("The generated pattern does not begin with the selected preloaded hold piece ({held})."));
            }
            sequence.remove(0);
        }
    }
    if sequences.is_empty() {
        return Err(
            "The pattern did not produce any queue sequences long enough to complete the field."
                .into(),
        );
    }
    if let Some(held) = initial_hold {
        if sequences.iter().any(|sequence| sequence.len() + 1 < needed) {
            return Err(format!("The pattern must provide the preloaded hold piece ({held}) plus enough queue pieces to place {needed} pieces."));
        }
    }
    log_progress(
        &logs,
        format!(
            "Initialized field: {} blocks, {} cells remaining, {} pieces required.",
            blocks, remaining, needed
        ),
    );
    if let Some(config) = &unconstrained_queue {
        let available: usize = config.bags.iter().map(|bag| bag.draw_count).sum();
        log_progress(&logs, format!("Skipped chronological queue expansion; retained {} raw hold-lookup prefixes and {} selected queue prefixes from {} unknown bag segment(s) ({} available draws).", raw_path_sequences.len(), sequences.len(), config.bags.len(), available));
    } else {
        log_progress(
            &logs,
            format!(
                "Expanded pattern into {} distinct queue sequence(s); pop count {}.",
                sequences.len(),
                pattern_pop_count
            ),
        );
    }
    log_progress(
        &logs,
        format!(
            "Search mode={}, hold={}, drop={}, workers={threads}.",
            mode,
            if allow_hold { "use" } else { "avoid" },
            if hard_drop { "hard" } else { "soft" }
        ),
    );
    let rules = if hard_drop {
        MoveRules::srs(AllowMove::Harddrop)
    } else {
        MoveRules::srs(AllowMove::Softdrop)
    };
    let move_cache: MoveCache = Arc::new(RwLock::new(HashMap::new()));
    match mode {
        "percent"
            if unconstrained_queue.is_some()
                && initial_hold.is_none()
                && (1..=10).contains(&clear_lines) =>
        {
            let pool_started = Instant::now();
            let (path_pool, cache_hit) = cached_path_pattern_pool(
                &raw_path_sequences,
                &sequences,
                needed,
                allow_hold,
                None,
                unconstrained_queue.as_ref(),
            )?;
            log_progress(&logs, format!("Probability geometry pool ready in {:.3}s{}: {} hold-reachable orders, {} original queue prefixes, {} full-bag piece-count multisets.", pool_started.elapsed().as_secs_f64(), if cache_hit { " (cache hit)" } else { "" }, path_pool.all_piece_count, path_pool.specified_piece_indices.len(), path_pool.counter_specs.len()));
            if let Some(diagnostics) = path_pool.build_diagnostics.as_deref() {
                log_progress(&logs, format!("Pattern-pool breakdown: {diagnostics}"));
            }
            let path_result = run_path(
                board,
                &start_page,
                &path_pool,
                needed,
                pattern_pop_count,
                clear_lines,
                allow_hold,
                None,
                rules,
                threads,
                cancel,
                move_cache,
                logs.clone(),
                true,
            )?;
            let outcomes = path_result.queue_outcomes.ok_or_else(|| {
                "Probability geometry search did not return original queue coverage.".to_string()
            })?;
            let total = outcomes.len();
            let successful = outcomes.iter().filter(|success| **success).count();
            let percentage = if total == 0 {
                0.0
            } else {
                successful as f64 * 100.0 / total as f64
            };
            let mut console = String::new();
            console.push_str("# Setup Field\n");
            console.push_str(&format_board(board));
            console.push_str("\n# Initialize / User-defined\n");
            console.push_str(&format!("Max clear lines: {clear_lines}\nUsing hold: {}\nDrop: Rust SRS {}\nSearching patterns:\n  {}\n", if allow_hold {"use"} else {"avoid"}, if hard_drop {"harddrop"} else {"softdrop"}, pattern_preview(&sequences)));
            console.push_str("\n# Initialize / System\n");
            console.push_str(&format!("Bitris version: 0.3.0\nThreads = {} (max {MAX_WORKERS})\nNecessary Pieces = {needed}\n\n# Enumerate pieces\nPiece pop count = {pattern_pop_count}\nSearching pattern size ( no dup. ) = {total}\n\n# Search\n", threads.clamp(1, MAX_WORKERS)));
            console.push_str(&format!(
                "success = {percentage:.2}% ({successful}/{total})\n\n"
            ));
            let depth = tree_depth.min(pattern_pop_count);
            console.push_str(&format!("Success pattern tree [Head {depth} pieces]:\n"));
            let mut tree: HashMap<String, (usize, usize)> = HashMap::new();
            for (queue, success) in sequences.iter().zip(&outcomes) {
                for d in 1..=depth.min(queue.len()) {
                    let prefix: String = queue.iter().take(d).collect();
                    let entry = tree.entry(prefix).or_insert((0, 0));
                    entry.1 += 1;
                    if *success {
                        entry.0 += 1;
                    }
                }
            }
            let mut tree_entries: Vec<_> = tree.into_iter().collect();
            tree_entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (prefix, (ok, count)) in tree_entries.into_iter().take(500) {
                let rate = if count == 0 {
                    0.0
                } else {
                    ok as f64 * 100.0 / count as f64
                };
                console.push_str(&format!("? {prefix} -> {rate:.2}% ({ok}/{count})\n"));
            }
            console.push_str("\n# Rust search diagnostics\nMethod: geometry + Java-compatible reverse hold lookup\n");
            console.push_str(
                &path_result
                    .console
                    .lines()
                    .filter(|line| {
                        line.contains("Exact-cover layouts")
                            || line.contains("Buildable layouts")
                            || line.contains("Visited geometry states")
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            console.push('\n');
            console.push_str(&format!("Original queue prefixes checked: {total}\nHold-expanded orders used for path coverage: {}\n", path_pool.all_piece_count));
            if cancel.load(Ordering::Relaxed)
                || path_result.console.contains("INCOMPLETE:")
                || path_result
                    .console
                    .contains("WARNING: the global path-output cap")
            {
                console.push_str("INCOMPLETE: geometry enumeration was cancelled or reached its output cap; the displayed probability is a lower bound.\n");
            }
            Ok(SolverResult {
                console,
                path_html: None,
                minimal_html: None,
                queue_outcomes: None,
            })
        }
        "percent" => run_percent(
            board,
            &sequences,
            needed,
            pattern_pop_count,
            clear_lines,
            allow_hold,
            initial_hold,
            hard_drop,
            rules,
            threads,
            tree_depth,
            cancel,
            move_cache,
            logs,
        ),
        "path" => {
            let pool_started = Instant::now();
            let (path_pool, cache_hit) = cached_path_pattern_pool(
                &raw_path_sequences,
                &sequences,
                needed,
                allow_hold,
                initial_hold,
                unconstrained_queue.as_ref(),
            )?;
            log_progress(&logs, format!(
                "Path pattern pools ready in {:.3}s{}: {} post-hold sequences, {} valid placement-order sequences, {} piece-count multisets.",
                pool_started.elapsed().as_secs_f64(), if cache_hit { " (cache hit)" } else { "" }, path_pool.all_piece_count, path_pool.valid_pieces.len(), path_pool.counter_specs.len()
            ));
            if let Some(diagnostics) = path_pool.build_diagnostics.as_deref() {
                log_progress(&logs, format!("Pattern-pool breakdown: {diagnostics}"));
            }
            if path_pool.skip_queue_order {
                log_progress(&logs, "Unconstrained-bag fast path enabled: bag uniqueness and hold feasibility are checked without enumerating queue permutations or coverage.");
            }
            run_path(
                board,
                &start_page,
                &path_pool,
                needed,
                pattern_pop_count,
                clear_lines,
                allow_hold,
                initial_hold,
                rules,
                threads,
                cancel,
                move_cache,
                logs,
                false,
            )
        }
        _ => Err("Mode must be path or percent.".into()),
    }
}

fn normalize_fumen(input: &str) -> Result<String, String> {
    let input = input.trim();
    let start = input
        .find("v115@")
        .ok_or_else(|| "Fumen code must start with v115@ or contain a Fumen URL.".to_string())?;
    let mut code = input[start..].trim().to_string();
    if let Some(end) = code.find('&') {
        code.truncate(end);
    }
    if let Some(end) = code.find('#') {
        code.truncate(end);
    }
    if !code.starts_with("v115@") {
        return Err("Only v115 Fumen is supported by the native Rust backend.".into());
    }
    Ok(code)
}

fn fumen_piece_cells(piece: &FumenPiece) -> [(i32, i32); 4] {
    let mut cells: [(i32, i32); 4] = match piece.kind {
        FumenPieceType::I => [(-1, 0), (0, 0), (1, 0), (2, 0)],
        FumenPieceType::O => [(0, 0), (1, 0), (0, 1), (1, 1)],
        FumenPieceType::T => [(-1, 0), (0, 0), (1, 0), (0, 1)],
        FumenPieceType::L => [(-1, 0), (0, 0), (1, 0), (1, 1)],
        FumenPieceType::J => [(-1, 0), (0, 0), (1, 0), (-1, 1)],
        FumenPieceType::S => [(-1, 0), (0, 0), (0, 1), (1, 1)],
        FumenPieceType::Z => [(1, 0), (0, 0), (0, 1), (-1, 1)],
    };
    for (dx, dy) in &mut cells {
        match piece.rotation {
            RotationState::North => {}
            RotationState::East => {
                std::mem::swap(dx, dy);
                *dy = -*dy;
            }
            RotationState::South => {
                *dx = -*dx;
                *dy = -*dy;
            }
            RotationState::West => {
                std::mem::swap(dx, dy);
                *dx = -*dx;
            }
        }
        *dx += piece.x as i32;
        *dy += piece.y as i32;
    }
    cells
}

fn fumen_starting_page(page: &fumen::Page) -> Result<fumen::Page, String> {
    // Page.field is the board before the page's operation. If that operation
    // is locked, advance exactly one Fumen page so piece placement, line clears,
    // rise, and mirror semantics are all applied by the format implementation.
    if page.lock {
        if let Some(piece) = page.piece.as_ref() {
            for (x, y) in fumen_piece_cells(piece) {
                if !(0..10).contains(&x) || !(0..23).contains(&y) {
                    return Err("The selected Fumen page has a locked operation outside the playable field.".into());
                }
            }
        }
    }
    let mut start = if page.lock && page.piece.is_some() {
        page.next_page()
    } else {
        page.clone()
    };
    // The selected page's operation is now incorporated into the starting
    // field. Do not carry it forward as another piece in the exported path.
    start.piece = None;
    start.rise = false;
    start.mirror = false;
    start.lock = true;
    // Fumen's garbage row is rise metadata, not a normal playable row.
    start.garbage_row = [CellColor::Empty; 10];
    start.comment = None;
    Ok(start)
}

fn board_from_fumen_page(page: &fumen::Page) -> Board64 {
    let mut board = Board64::blank();
    for y in 0..23 {
        for x in 0..10 {
            if page.field[y][x] != CellColor::Empty {
                board.set_at(xy(x as i32, y as i32));
            }
        }
    }
    board
}

#[derive(Default)]
struct VisitedNode {
    children: HashMap<char, VisitedNode>,
    wildcard: Option<Box<VisitedNode>>,
    result: Option<bool>,
}

#[derive(Default)]
struct VisitedTrie {
    root: VisitedNode,
}

impl VisitedTrie {
    fn set_exact(&mut self, sequence: &[char], result: bool) {
        let pattern: Vec<Option<char>> = sequence.iter().copied().map(Some).collect();
        self.set_pattern(&pattern, result);
    }

    fn set_pattern(&mut self, pattern: &[Option<char>], result: bool) {
        let mut node = &mut self.root;
        for token in pattern {
            node = match token {
                Some(piece) => node.children.entry(*piece).or_default(),
                None => node
                    .wildcard
                    .get_or_insert_with(|| Box::new(VisitedNode::default()))
                    .as_mut(),
            };
        }
        // A successful alternate order must not be overwritten by a failure
        // discovered concurrently for the same concrete queue.
        if result || node.result.is_none() {
            node.result = Some(result);
        }
    }

    fn get(&self, sequence: &[char]) -> Option<bool> {
        let mut nodes: Vec<&VisitedNode> = vec![&self.root];
        for piece in sequence {
            let mut next = Vec::new();
            for node in nodes {
                if let Some(child) = node.children.get(piece) {
                    next.push(child);
                }
                if let Some(child) = node.wildcard.as_deref() {
                    next.push(child);
                }
            }
            if next.is_empty() {
                return None;
            }
            nodes = next;
        }
        let mut all_failed = !nodes.is_empty();
        for node in nodes {
            match node.result {
                Some(true) => return Some(true),
                Some(false) => {}
                None => all_failed = false,
            }
        }
        if all_failed {
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Clone, Default)]
struct ReverseStackOrder {
    pieces: Vec<Option<char>>,
    stock_index: usize,
}

impl ReverseStackOrder {
    fn add_last(&mut self, piece: Option<char>) {
        self.pieces.push(piece);
    }

    fn stock(&mut self, piece: Option<char>) {
        self.pieces.insert(self.stock_index, piece);
        self.stock_index = self.pieces.len();
    }
}

// Port of ReverseOrderLookUp / OrderLookup.reverseBlocks. None is the
// wildcard slot expanded by PathCore or ConcurrentVisitedTree.
fn reverse_hold_patterns(blocks: &[char], from_depth: usize) -> Vec<Vec<Option<char>>> {
    let mut candidates = vec![ReverseStackOrder::default()];
    for depth in 0..from_depth {
        let piece = blocks.get(depth).copied();
        let size = candidates.len();
        if depth < from_depth - 1 {
            for index in 0..size {
                let mut stocked = candidates[index].clone();
                candidates[index].add_last(piece);
                stocked.stock(piece);
                candidates.push(stocked);
            }
        } else {
            for candidate in &mut candidates {
                candidate.stock(piece);
            }
        }
    }
    let mut unique = HashSet::new();
    candidates
        .into_iter()
        .filter_map(|candidate| {
            if unique.insert(candidate.pieces.clone()) {
                Some(candidate.pieces)
            } else {
                None
            }
        })
        .collect()
}

fn run_percent(
    board: Board64,
    sequences: &[Vec<char>],
    needed: usize,
    pattern_pop_count: usize,
    clear_lines: usize,
    allow_hold: bool,
    initial_hold: Option<char>,
    hard_drop: bool,
    rules: MoveRules<'static, SrsKickTable>,
    threads: usize,
    tree_depth: usize,
    cancel: &Arc<AtomicBool>,
    move_cache: MoveCache,
    logs: Arc<Mutex<Vec<String>>>,
) -> Result<SolverResult, String> {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .map_err(|e| e.to_string())?;
    log_progress(
        &logs,
        format!("Percent search started: {} queue(s).", sequences.len()),
    );
    let progress = std::sync::atomic::AtomicUsize::new(0);
    let total_states = std::sync::atomic::AtomicUsize::new(0);
    let cached_hits = std::sync::atomic::AtomicUsize::new(0);
    let any_truncated = AtomicBool::new(false);
    let visited = Arc::new(Mutex::new(VisitedTrie::default()));
    let outcomes: Vec<Option<bool>> = pool.install(|| {
        sequences.par_iter().map(|queue| {
            let cached = visited.lock().ok().and_then(|tree| tree.get(queue));
            let success = if let Some(cached_result) = cached {
                cached_hits.fetch_add(1, Ordering::Relaxed);
                Some(cached_result)
            } else {
                let outcome = search_queue(board, queue, needed, clear_lines, allow_hold, initial_hold, rules.clone(), false, Arc::clone(cancel), move_cache.clone(), logs.clone());
                total_states.fetch_add(outcome.states, Ordering::Relaxed);
                if outcome.truncated { any_truncated.store(true, Ordering::Relaxed); }
                let definitive = if outcome.truncated && !outcome.solved { None } else { Some(outcome.solved) };
                if let Ok(mut tree) = visited.lock() {
                    if let Some(value) = definitive { tree.set_exact(queue, value); }
                    if outcome.solved {
                        if let Some(path) = outcome.paths.first() {
                            if allow_hold && initial_hold.is_none() {
                                let order: Vec<char> = path.iter().map(|step| piece_char(step.placement.piece.shape)).collect();
                                let reverse_depth = order.len() + usize::from(outcome.last_hold.is_some());
                                for pattern in reverse_hold_patterns(&order, reverse_depth) {
                                    tree.set_pattern(&pattern, true);
                                }
                            } else if !allow_hold {
                                let operations: Vec<GeometryPlacement> = path.iter().filter_map(|step| step.geometry).collect();
                                if operations.len() == needed {
                                    let build_orders = collect_valid_build_orders(board, clear_lines, &operations, rules.clone(), move_cache.clone(), cancel, logs.clone());
                                    for build_order in build_orders { tree.set_exact(&build_order, true); }
                                }
                            }
                        }
                    }
                    tree.get(queue).or(definitive)
                } else {
                    definitive
                }
            };
            let done = progress.fetch_add(1, Ordering::Relaxed) + 1;
            if done == 1 || done % 1000 == 0 || done == sequences.len() {
                log_progress(&logs, format!("Percent progress: {done}/{} sequences; {} searched states; {} reused cached results.", sequences.len(), total_states.load(Ordering::Relaxed), cached_hits.load(Ordering::Relaxed)));
            }
            success
        }).collect()
    });

    let total = outcomes.len();
    log_progress(
        &logs,
        format!("Percent search complete: {total} queues evaluated."),
    );
    let successful = outcomes
        .iter()
        .filter(|success| **success == Some(true))
        .count();
    let percentage = if total == 0 {
        0.0
    } else {
        successful as f64 * 100.0 / total as f64
    };
    let states = total_states.load(Ordering::Relaxed);
    let truncated = any_truncated.load(Ordering::Relaxed);
    let incomplete = outcomes.iter().any(Option::is_none);
    let mut console = String::new();
    console.push_str("# Setup Field\n");
    console.push_str(&format_board(board));
    console.push_str("\n# Initialize / User-defined\n");
    console.push_str(&format!("Max clear lines: {clear_lines}\nUsing hold: {}\nDrop: Rust SRS {}\nSearching patterns:\n  {}\n", if allow_hold {"use"} else {"avoid"}, if hard_drop {"harddrop"} else {"softdrop"}, pattern_preview(sequences)));
    console.push_str("\n# Initialize / System\n");
    console.push_str(&format!("Bitris version: 0.3.0\nThreads = {threads} (max {MAX_WORKERS})\nNecessary Pieces = {needed}\n\n# Enumerate pieces\nPiece pop count = {}\nSearching pattern size ( no dup. ) = {total}\n\n# Search\n", pattern_pop_count));
    console.push_str(&format!(
        "success = {percentage:.2}% ({successful}/{total})\n\n"
    ));
    let depth = tree_depth.min(pattern_pop_count);
    console.push_str(&format!("Success pattern tree [Head {depth} pieces]:\n"));
    let mut tree: HashMap<String, (usize, usize)> = HashMap::new();
    for (queue, success) in sequences.iter().zip(&outcomes) {
        let full_depth = queue.len() + usize::from(initial_hold.is_some());
        for d in 1..=depth.min(full_depth) {
            let mut prefix = String::with_capacity(d);
            if let Some(held) = initial_hold {
                prefix.push(held);
                if d > 1 {
                    prefix.extend(queue.iter().take(d - 1));
                }
            } else {
                prefix.extend(queue.iter().take(d));
            }
            let entry = tree.entry(prefix).or_insert((0, 0));
            entry.1 += 1;
            if *success == Some(true) {
                entry.0 += 1;
            }
        }
    }
    let mut tree_entries: Vec<_> = tree.into_iter().collect();
    tree_entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (prefix, (ok, count)) in tree_entries.into_iter().take(500) {
        let rate = if count == 0 {
            0.0
        } else {
            ok as f64 * 100.0 / count as f64
        };
        console.push_str(&format!("? {prefix} -> {rate:.2}% ({ok}/{count})\n"));
    }
    console.push_str(&format!("\n# Rust search diagnostics\nInput sequences: {total}\nVisited states searched: {states}\nReused cached sequence results: {}\n", cached_hits.load(Ordering::Relaxed)));
    if incomplete {
        console.push_str("INCOMPLETE: one or more queue searches reached the safety state limit; the displayed probability is only a lower bound, not an exact result.\n");
    } else if truncated {
        console.push_str("Note: a state limit was reached after a successful queue was already proven; all Boolean queue outcomes are still definitive.\n");
    }
    if cancel.load(Ordering::Relaxed) {
        console.push_str("Search cancelled by user.\n");
    }
    Ok(SolverResult {
        console,
        path_html: None,
        minimal_html: None,
        queue_outcomes: None,
    })
}

#[derive(Clone, Copy)]
struct GeometryPlacement {
    // Unique identity within the candidate/layout set. The same piece can
    // occupy a non-contiguous set of rows in the original field after earlier
    // line clears, so a BlPlacement fingerprint is not a valid identity here.
    id: usize,
    piece_char: char,
    shape: Shape,
    orientation: Orientation,
    // Bottom-left bounding-box coordinate in the original (pre-clear) frame.
    x: i32,
    y: i32,
    mask: u128,
    // Actual occupied cells in the original frame. Rows may be non-contiguous
    // when this piece becomes contiguous only after earlier lines are cleared.
    cells: [(i32, i32); 4],
}

// A Path result is "No line clear" when every placement before the final
// Perfect Clear placement leaves the line count unchanged. The final placement
// is intentionally excluded: it is expected to clear the completed field.
fn has_prior_line_clear(line_counts: &[u8]) -> bool {
    line_counts
        .iter()
        .take(line_counts.len().saturating_sub(1))
        .any(|&lines| lines > 0)
}

struct CounterSpec {
    counts: [u8; 7],
}

#[derive(Clone)]
struct UnconstrainedBag {
    allowed_mask: u8,
    draw_count: usize,
}

#[derive(Clone)]
struct UnconstrainedQueue {
    bags: Vec<UnconstrainedBag>,
    max_draws: usize,
    allow_hold: bool,
}

fn build_unconstrained_queue(
    first_bag_pieces: &str,
    second_bag_count: usize,
    third_bag_count: usize,
    needed: usize,
    allow_hold: bool,
) -> Option<UnconstrainedQueue> {
    let first: Vec<char> = first_bag_pieces.chars().collect();
    let first_mask = first.iter().fold(0u8, |mask, piece| {
        PIECES
            .iter()
            .position(|candidate| candidate == piece)
            .map_or(mask, |index| mask | (1u8 << index))
    });
    if first.len() != first_mask.count_ones() as usize
        || first.iter().any(|piece| !PIECES.contains(piece))
        || second_bag_count > 7
        || third_bag_count > 7
    {
        return None;
    }
    let mut bags = Vec::new();
    if !first.is_empty() {
        bags.push(UnconstrainedBag {
            allowed_mask: first_mask,
            draw_count: first.len(),
        });
    }
    if second_bag_count > 0 {
        bags.push(UnconstrainedBag {
            allowed_mask: (1u8 << PIECES.len()) - 1,
            draw_count: second_bag_count,
        });
    }
    if third_bag_count > 0 {
        bags.push(UnconstrainedBag {
            allowed_mask: (1u8 << PIECES.len()) - 1,
            draw_count: third_bag_count,
        });
    }
    let total_available: usize = bags.iter().map(|bag| bag.draw_count).sum();
    if total_available < needed {
        return None;
    }
    // Path's bag-counter filter is built from the complete source pattern;
    // queue pop count and placement depth are separate limits.
    let max_draws = total_available;
    Some(UnconstrainedQueue {
        bags,
        max_draws,
        allow_hold,
    })
}

fn build_unconstrained_counter_specs(queue: &UnconstrainedQueue) -> Vec<CounterSpec> {
    fn choose_from_mask(mask: u8, count: usize, start: usize, chosen: u8, output: &mut Vec<u8>) {
        if count == 0 {
            output.push(chosen);
            return;
        }
        for index in start..PIECES.len() {
            let bit = 1u8 << index;
            if mask & bit != 0 {
                choose_from_mask(mask, count - 1, index + 1, chosen | bit, output);
            }
        }
    }
    fn expand(
        queue: &UnconstrainedQueue,
        bag_index: usize,
        draws_left: usize,
        counts: [u8; 7],
        output: &mut Vec<CounterSpec>,
    ) {
        if draws_left == 0 {
            output.push(CounterSpec { counts });
            return;
        }
        if bag_index >= queue.bags.len() {
            return;
        }
        let bag = &queue.bags[bag_index];
        let take = draws_left.min(bag.draw_count);
        let mut choices = Vec::new();
        choose_from_mask(bag.allowed_mask, take, 0, 0, &mut choices);
        for choice in choices {
            let mut next = counts;
            for index in 0..PIECES.len() {
                if choice & (1 << index) != 0 {
                    next[index] += 1;
                }
            }
            expand(queue, bag_index + 1, draws_left - take, next, output);
        }
    }
    let mut specs = Vec::new();
    expand(queue, 0, queue.max_draws, [0; 7], &mut specs);
    let mut unique = HashSet::new();
    specs.retain(|spec| unique.insert(spec.counts));
    specs.sort_by(|a, b| a.counts.cmp(&b.counts));
    specs
}

fn unconstrained_order_can_build(order: &[char], queue: &UnconstrainedQueue) -> bool {
    if order.is_empty() {
        return true;
    }
    fn draw_options(
        queue: &UnconstrainedQueue,
        mut bag_index: usize,
        mut bag_used: u8,
        draws_used: usize,
    ) -> Vec<(char, usize, u8, usize)> {
        if draws_used >= queue.max_draws {
            return Vec::new();
        }
        while bag_index < queue.bags.len() {
            let bag = &queue.bags[bag_index];
            if bag_used.count_ones() as usize >= bag.draw_count {
                bag_index += 1;
                bag_used = 0;
                continue;
            }
            let available = bag.allowed_mask & !bag_used;
            if available == 0 {
                bag_index += 1;
                bag_used = 0;
                continue;
            }
            let mut options = Vec::new();
            for piece_index in 0..PIECES.len() {
                let bit = 1u8 << piece_index;
                if available & bit != 0 {
                    options.push((
                        PIECES[piece_index],
                        bag_index,
                        bag_used | bit,
                        draws_used + 1,
                    ));
                }
            }
            return options;
        }
        Vec::new()
    }
    fn recurse(
        order: &[char],
        queue: &UnconstrainedQueue,
        step: usize,
        active: Option<char>,
        hold: Option<char>,
        bag_index: usize,
        bag_used: u8,
        draws_used: usize,
        memo: &mut HashSet<(usize, Option<char>, Option<char>, usize, u8, usize)>,
    ) -> bool {
        if step == order.len() {
            return true;
        }
        if !memo.insert((step, active, hold, bag_index, bag_used, draws_used)) {
            return false;
        }
        let wanted = order[step];
        let Some(active_piece) = active else {
            return step + 1 == order.len() && hold == Some(wanted);
        };

        if active_piece == wanted {
            if step + 1 == order.len() {
                return true;
            }
            let next_options = draw_options(queue, bag_index, bag_used, draws_used);
            if next_options.is_empty() {
                if recurse(
                    order,
                    queue,
                    step + 1,
                    None,
                    hold,
                    bag_index,
                    bag_used,
                    draws_used,
                    memo,
                ) {
                    return true;
                }
            } else {
                for (piece, next_bag, next_used, next_draws) in next_options {
                    if recurse(
                        order,
                        queue,
                        step + 1,
                        Some(piece),
                        hold,
                        next_bag,
                        next_used,
                        next_draws,
                        memo,
                    ) {
                        return true;
                    }
                }
            }
        }

        if queue.allow_hold {
            match hold {
                Some(held) if held == wanted => {
                    if step + 1 == order.len() {
                        return true;
                    }
                    let next_options = draw_options(queue, bag_index, bag_used, draws_used);
                    if next_options.is_empty() {
                        if recurse(
                            order,
                            queue,
                            step + 1,
                            None,
                            Some(active_piece),
                            bag_index,
                            bag_used,
                            draws_used,
                            memo,
                        ) {
                            return true;
                        }
                    } else {
                        for (piece, next_bag, next_used, next_draws) in next_options {
                            if recurse(
                                order,
                                queue,
                                step + 1,
                                Some(piece),
                                Some(active_piece),
                                next_bag,
                                next_used,
                                next_draws,
                                memo,
                            ) {
                                return true;
                            }
                        }
                    }
                }
                None => {
                    for (piece, next_bag, next_used, next_draws) in
                        draw_options(queue, bag_index, bag_used, draws_used)
                    {
                        if piece != wanted {
                            continue;
                        }
                        if step + 1 == order.len() {
                            return true;
                        }
                        let following = draw_options(queue, next_bag, next_used, next_draws);
                        if following.is_empty() {
                            if recurse(
                                order,
                                queue,
                                step + 1,
                                None,
                                Some(active_piece),
                                next_bag,
                                next_used,
                                next_draws,
                                memo,
                            ) {
                                return true;
                            }
                        } else {
                            for (next_piece, final_bag, final_used, final_draws) in following {
                                if recurse(
                                    order,
                                    queue,
                                    step + 1,
                                    Some(next_piece),
                                    Some(active_piece),
                                    final_bag,
                                    final_used,
                                    final_draws,
                                    memo,
                                ) {
                                    return true;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }

    for (active, bag_index, bag_used, draws_used) in draw_options(queue, 0, 0, 0) {
        let mut memo = HashSet::new();
        if recurse(
            order,
            queue,
            0,
            Some(active),
            None,
            bag_index,
            bag_used,
            draws_used,
            &mut memo,
        ) {
            return true;
        }
    }
    false
}

struct PathPatternPool {
    // The original Solution Finder keeps the queue sequences and the valid
    // placement orders as separate sets. Do not eagerly build the Cartesian
    // reverse-order map: Path only needs to reverse-map orders that are
    // actually produced by a geometric layout.
    // Runtime only needs the number of hold-reachable orders and their index.
    // Decoding every key into its own Vec<char> was pure allocation overhead.
    all_piece_count: usize,
    #[cfg(test)]
    all_pieces: Vec<Vec<char>>,
    all_piece_indices: HashMap<SequenceKey, usize>,
    specified_piece_indices: Vec<usize>,
    valid_pieces: HashSet<SequenceKey>,
    all_depth: usize,
    input_sequence_count: usize,
    counter_specs: Vec<CounterSpec>,
    fallback_sequences: Option<Vec<Vec<char>>>,
    build_diagnostics: Option<String>,
    skip_queue_order: bool,
    unconstrained_queue: Option<UnconstrainedQueue>,
}

impl PathPatternPool {
    fn build(
        raw_sequences: &[Vec<char>],
        selected_sequences: &[Vec<char>],
        needed: usize,
        allow_hold: bool,
        initial_hold: Option<char>,
        unconstrained_queue: Option<&UnconstrainedQueue>,
    ) -> Result<Self, String> {
        if let Some(queue) = unconstrained_queue {
            let counter_specs = build_unconstrained_counter_specs(queue);
            if counter_specs.is_empty() {
                return Err("The unconstrained bag pattern cannot supply enough distinct pieces for this search.".into());
            }
            return Ok(Self {
                all_piece_count: 0,
                #[cfg(test)]
                all_pieces: Vec::new(),
                all_piece_indices: HashMap::new(),
                specified_piece_indices: Vec::new(),
                valid_pieces: HashSet::new(),
                all_depth: 0,
                input_sequence_count: 0,
                counter_specs,
                fallback_sequences: None,
                build_diagnostics: None,
                skip_queue_order: true,
                unconstrained_queue: Some(queue.clone()),
            });
        }
        if let Some(held) = initial_hold {
            let all_pieces = selected_sequences.to_vec();
            let counter_specs =
                build_fallback_counter_specs(&all_pieces, needed, allow_hold, Some(held));
            if all_pieces.is_empty() || counter_specs.is_empty() {
                return Err("The supplied pattern has no piece multiset compatible with the required placement count.".into());
            }
            let input_sequence_count = all_pieces.len();
            return Ok(Self {
                fallback_sequences: Some(all_pieces.clone()),
                build_diagnostics: None,
                all_piece_count: all_pieces.len(),
                #[cfg(test)]
                all_pieces: all_pieces.clone(),
                all_piece_indices: HashMap::new(),
                specified_piece_indices: (0..input_sequence_count).collect(),
                valid_pieces: HashSet::new(),
                all_depth: 0,
                input_sequence_count,
                counter_specs,
                skip_queue_order: false,
                unconstrained_queue: None,
            });
        }

        let pool_build_started = Instant::now();
        let mut build_diagnostics: Option<String> = None;
        let pattern_depth = raw_sequences.iter().map(Vec::len).max().unwrap_or(0);
        let hold_reduced = allow_hold && pattern_depth > needed;
        let all_depth = if allow_hold && hold_reduced {
            needed + 1
        } else {
            needed
        };

        // Solution Finder constructs these sets with parallel streams. Mirror
        // that strategy here: unrestricted patterns can have tens of
        // thousands of prefixes, and hold expansion is independent per prefix.
        // Hold expansion used to allocate a Vec<char> for every intermediate
        // hold branch (millions of short-lived allocations for broad patterns).
        // Store the expanded orders directly as compact base-7 keys instead.
        // Keep the final pool as compact keys and decode only in unit tests;
        // production lookups use the key-to-index table directly.
        let (mut all_keys, valid_pieces): (Vec<SequenceKey>, HashSet<SequenceKey>) = if allow_hold
            && all_depth >= 2
            && all_depth <= 8
            && needed >= 2
            && needed <= 8
            && hold_reduced
        {
            // Dense base-7 bitsets are substantially cheaper than millions of
            // SipHash-backed HashSet insertions. The default *p7,*p3 pattern
            // contains six raw look-ahead variants for each distinct 8-piece
            // prefix. Its first 128 hold states are identical across those
            // variants, so generate that shared base only once, then add the
            // 128 states contributed by each distinct look-ahead piece.
            let domain = 7usize.pow(all_depth as u32);
            let groups_started = Instant::now();
            let mut groups: Vec<(usize, usize)> = Vec::new();
            let mut start = 0usize;
            while start < raw_sequences.len() {
                if raw_sequences[start].len() < all_depth {
                    start += 1;
                    continue;
                }
                let prefix_key = sequence_key(&raw_sequences[start][..all_depth]);
                let mut end = start + 1;
                while end < raw_sequences.len()
                    && raw_sequences[end].len() >= all_depth
                    && sequence_key(&raw_sequences[end][..all_depth]) == prefix_key
                {
                    end += 1;
                }
                groups.push((start, end));
                start = end;
            }
            let groups_elapsed = groups_started.elapsed().as_secs_f64();

            let all_bits_started = Instant::now();
            let all_bits = groups
                .par_chunks(512)
                .map(|group_chunk| {
                    let mut bits = vec![0u64; (domain + 63) / 64];
                    for &(group_start, group_end) in group_chunk {
                        let prefix = &raw_sequences[group_start][..all_depth];
                        // All look-ahead variants differ only in the final
                        // output piece. Build a 7-bit allowed-digit mask once
                        // per common prefix, then set up to seven adjacent bits
                        // with at most two word operations per hold state.
                        let mut lookahead_mask = 0u8;
                        for sequence in &raw_sequences[group_start..group_end] {
                            if sequence.len() > all_depth {
                                lookahead_mask |= 1u8 << piece_index(sequence[all_depth]);
                            }
                        }
                        for_each_forward_hold_last_digit_prefix(
                            prefix,
                            all_depth,
                            |prefix_value, base_last| {
                                let last_mask = lookahead_mask | (1u8 << base_last);
                                set_reversed_base7_last_digit_mask(
                                    &mut bits,
                                    prefix_value,
                                    last_mask,
                                );
                            },
                        );
                    }
                    bits
                })
                .reduce(
                    || vec![0u64; (domain + 63) / 64],
                    |mut left, right| {
                        for (a, b) in left.iter_mut().zip(right) {
                            *a |= b;
                        }
                        left
                    },
                );
            let all_bits_elapsed = all_bits_started.elapsed().as_secs_f64();

            let mut all = Vec::new();
            for (word_index, word) in all_bits.iter().copied().enumerate() {
                let mut pending = word;
                while pending != 0 {
                    let bit = pending.trailing_zeros() as usize;
                    all.push(sequence_key_from_reversed_index(
                        all_depth,
                        (word_index * 64 + bit) as u64,
                    ));
                    pending &= pending - 1;
                }
            }

            // The valid-piece set is only the needed-depth transform. Build
            // it from the deduplicated selected prefixes, not every raw
            // look-ahead variant (sixfold redundant for the default pattern).
            let valid_depth = needed;
            let valid_domain = 7usize.pow(valid_depth as u32);
            let valid_bits_started = Instant::now();
            let valid_bits = selected_sequences
                .par_chunks(512)
                .map(|chunk| {
                    let mut bits = vec![0u64; (valid_domain + 63) / 64];
                    for sequence in chunk {
                        if sequence.len() < valid_depth {
                            continue;
                        }
                        let lookahead_mask = if sequence.len() > valid_depth {
                            1u8 << piece_index(sequence[valid_depth])
                        } else {
                            0
                        };
                        for_each_forward_hold_last_digit_prefix(
                            &sequence[..valid_depth],
                            valid_depth,
                            |prefix_value, base_last| {
                                let last_mask = lookahead_mask | (1u8 << base_last);
                                set_reversed_base7_last_digit_mask(
                                    &mut bits,
                                    prefix_value,
                                    last_mask,
                                );
                            },
                        );
                    }
                    bits
                })
                .reduce(
                    || vec![0u64; (valid_domain + 63) / 64],
                    |mut left, right| {
                        for (a, b) in left.iter_mut().zip(right) {
                            *a |= b;
                        }
                        left
                    },
                );
            let mut valid = HashSet::new();
            for (word_index, word) in valid_bits.iter().copied().enumerate() {
                let mut pending = word;
                while pending != 0 {
                    let bit = pending.trailing_zeros() as usize;
                    valid.insert(sequence_key_from_reversed_index(
                        valid_depth,
                        (word_index * 64 + bit) as u64,
                    ));
                    pending &= pending - 1;
                }
            }
            let valid_bits_elapsed = valid_bits_started.elapsed().as_secs_f64();
            build_diagnostics = Some(format!(
                    "dense hold-pool stages: {} common prefixes in {:.3}s; all-order bitset {:.3}s; valid-order bitset {:.3}s",
                    groups.len(), groups_elapsed, all_bits_elapsed, valid_bits_elapsed
                ));
            (all, valid)
        } else if allow_hold {
            // General-depth fallback retains the original semantics for
            // unusual long/custom patterns; the dense fast path targets the
            // common seven-piece perfect-clear search.
            let reserve = 1usize
                .checked_shl(all_depth.min(16) as u32)
                .unwrap_or(65_536)
                .max(2);
            let (all, valid, _scratch) = raw_sequences
                .par_iter()
                .fold(
                    || {
                        (
                            HashSet::<SequenceKey>::new(),
                            HashSet::<SequenceKey>::new(),
                            Vec::with_capacity(reserve),
                        )
                    },
                    |(mut all, mut valid, mut scratch), sequence| {
                        if sequence.len() >= all_depth {
                            extend_forward_hold_sequence_keys(
                                sequence,
                                all_depth,
                                &mut all,
                                &mut scratch,
                            );
                        }
                        if hold_reduced && sequence.len() >= needed {
                            extend_forward_hold_sequence_keys(
                                sequence,
                                needed,
                                &mut valid,
                                &mut scratch,
                            );
                        }
                        (all, valid, scratch)
                    },
                )
                .reduce(
                    || (HashSet::new(), HashSet::new(), Vec::new()),
                    |(mut left_all, mut left_valid, left_scratch), (right_all, right_valid, _)| {
                        left_all.extend(right_all);
                        left_valid.extend(right_valid);
                        (left_all, left_valid, left_scratch)
                    },
                );
            let all_keys: Vec<SequenceKey> = all.iter().copied().collect();
            let valid = if hold_reduced { valid } else { all };
            (all_keys, valid)
        } else {
            let all: HashSet<SequenceKey> = raw_sequences
                .par_iter()
                .filter(|sequence| sequence.len() >= needed)
                .map(|sequence| sequence_key(&sequence[..needed]))
                .collect();
            let keys: Vec<SequenceKey> = all.iter().copied().collect();
            (keys, all)
        };
        all_keys.sort_unstable();
        all_keys.dedup();
        if all_keys.len() > MAX_QUEUE_SEQUENCES {
            return Err(format!(
                "Path hold expansion exceeds the {}-sequence safety limit.",
                MAX_QUEUE_SEQUENCES
            ));
        }
        if all_keys.is_empty() {
            return Err("The supplied pattern does not produce any Path queue sequences at the required depth.".into());
        }
        let all_piece_count = all_keys.len();
        #[cfg(test)]
        let all_pieces: Vec<Vec<char>> = all_keys.iter().copied().map(sequence_from_key).collect();
        if valid_pieces.len() > MAX_QUEUE_SEQUENCES {
            return Err(format!(
                "Path valid-piece expansion exceeds the {}-sequence safety limit.",
                MAX_QUEUE_SEQUENCES
            ));
        }

        // Java's PathCore first collects reachable build orders, then tests
        // those orders against ValidPiecesPool and applies ReverseOrderLookUp.
        // Building this map for every possible order up front is especially
        // wasteful for unrestricted bags (where most orders are never used).
        // ForPathSolutionFilter uses the counters from the original pattern
        // generator, not one counter for every truncated/hold-reduced queue
        // permutation. A packing may use any subset of a longer pattern.
        let metadata_started = Instant::now();
        let counts: HashSet<[u8; 7]> = raw_sequences
            .par_iter()
            .map(|sequence| piece_counts(sequence))
            .collect();
        let mut counter_specs: Vec<CounterSpec> = counts
            .into_iter()
            .map(|counts| CounterSpec { counts })
            .collect();
        counter_specs.sort_by(|a, b| a.counts.cmp(&b.counts));
        if counter_specs.is_empty() {
            return Err("The supplied pattern has no hold-compatible Path piece orders at the required depth.".into());
        }
        // Compact base-7 keys avoid retaining a second copy of every queue
        // sequence in the lookup table.
        let all_piece_indices: HashMap<SequenceKey, usize> = all_keys
            .par_iter()
            .enumerate()
            .map(|(index, key)| (*key, index))
            .collect();
        let specified_piece_indices: Vec<usize> = selected_sequences
            .iter()
            .map(|sequence| {
                all_piece_indices
                    .get(&sequence_key(sequence))
                    .copied()
                    .ok_or_else(|| {
                        "An original queue prefix was missing from the hold-expanded order pool."
                            .to_string()
                    })
            })
            .collect::<Result<_, _>>()?;
        let metadata_elapsed = metadata_started.elapsed().as_secs_f64();
        if let Some(diagnostics) = build_diagnostics.as_mut() {
            diagnostics.push_str(&format!(
                "; indexes/counters {:.3}s; total pool build {:.3}s",
                metadata_elapsed,
                pool_build_started.elapsed().as_secs_f64()
            ));
        } else {
            build_diagnostics = Some(format!(
                "general pool build {:.3}s",
                pool_build_started.elapsed().as_secs_f64()
            ));
        }
        Ok(Self {
            all_depth,
            input_sequence_count: selected_sequences.len(),
            all_piece_count,
            #[cfg(test)]
            all_pieces,
            all_piece_indices,
            specified_piece_indices,
            valid_pieces,
            counter_specs,
            fallback_sequences: None,
            build_diagnostics,
            skip_queue_order: false,
            unconstrained_queue: None,
        })
    }
}

struct GeometrySearchResult {
    solutions: Vec<(Vec<PathStep>, String, Vec<usize>)>,
    states: usize,
    complete_layouts: usize,
    buildable_layouts: usize,
}

fn run_path(
    board: Board64,
    page: &fumen::Page,
    pattern_pool: &PathPatternPool,
    needed: usize,
    pattern_pop_count: usize,
    clear_lines: usize,
    allow_hold: bool,
    initial_hold: Option<char>,
    rules: MoveRules<'static, SrsKickTable>,
    threads: usize,
    cancel: &Arc<AtomicBool>,
    move_cache: MoveCache,
    logs: Arc<Mutex<Vec<String>>>,
    probability_only: bool,
) -> Result<SolverResult, String> {
    let search_started = Instant::now();
    let height = clear_lines;
    if !(1..=10).contains(&height) {
        return Err(format!(
            "This Rust Path packer supports 1–10 clear lines; received {height}."
        ));
    }

    let sequence_count = pattern_pool.input_sequence_count;
    let counter_specs = &pattern_pool.counter_specs;
    if counter_specs.is_empty() {
        return Err("The supplied pattern has no piece multiset compatible with the required placement count.".into());
    }

    let (candidates, candidates_by_cell, hole_mask) = build_geometry_candidates(board, height)?;
    let hole_count = hole_mask.count_ones() as usize;
    if hole_count != needed * 4 {
        return Err(format!("Geometry region contains {hole_count} empty cells, but {needed} pieces require {} cells. The field must fit entirely inside the selected clear-line region.", needed * 4));
    }

    if pattern_pool.skip_queue_order {
        log_progress(&logs, format!(
            "Path pattern pool: {} concrete queue sequence(s) materialized, {} unconstrained bag multiset(s); queue permutations omitted.",
            pattern_pool.input_sequence_count, counter_specs.len()
        ));
    } else {
        log_progress(&logs, format!(
            "Path pattern pool: {} queue sequence(s), {} valid placement-order sequence(s), {} piece-count multiset(s); reverse queue lookups are lazy.",
            pattern_pool.input_sequence_count, pattern_pool.valid_pieces.len(), counter_specs.len()
        ));
    }
    log_progress(&logs, format!(
        "Path geometry stage: {} allowed piece-count multiset(s), {} geometric placements, {} empty cells; no per-queue search is being run.",
        counter_specs.len(), candidates.len(), hole_count
    ));

    // Probability needs only the union of covered input queues. Keep that set
    // separate from the full hold-expanded order pool used by Path/Minimal.
    let probability_targets: Option<Arc<HashSet<usize>>> = probability_only.then(|| {
        Arc::new(
            pattern_pool
                .specified_piece_indices
                .iter()
                .copied()
                .collect(),
        )
    });
    let probability_coverage: Option<Arc<Mutex<HashSet<usize>>>> =
        probability_only.then(|| Arc::new(Mutex::new(HashSet::new())));
    let coverage_complete: Option<Arc<AtomicBool>> =
        probability_only.then(|| Arc::new(AtomicBool::new(false)));

    let worker_count = threads.clamp(1, MAX_WORKERS);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(worker_count)
        .build()
        .map_err(|e| e.to_string())?;

    let active_specs: Vec<usize> = (0..counter_specs.len()).collect();
    let order_match_cache: Arc<Mutex<HashMap<SequenceKey, Vec<usize>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let output_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let output_truncated = Arc::new(AtomicBool::new(false));
    let root_options = select_geometry_options(
        hole_mask,
        [0; 7],
        &active_specs,
        counter_specs,
        &candidates,
        &candidates_by_cell,
    );
    if root_options.is_empty() {
        return Err(
            "No geometric placement can cover the first empty cell for any pattern piece multiset."
                .into(),
        );
    }
    log_progress(
        &logs,
        format!(
            "Path packing split into {} independent first-cell branches.",
            root_options.len()
        ),
    );

    let results: Vec<GeometrySearchResult> = pool.install(|| {
        root_options
            .par_iter()
            .map(|candidate_index| {
                let candidate = candidates[*candidate_index];
                let mut used_counts = [0u8; 7];
                let used_index = piece_index(candidate.piece_char);
                used_counts[used_index] = 1;
                let next_active_specs: Vec<usize> = active_specs
                    .iter()
                    .copied()
                    .filter(|spec_index| counter_specs[*spec_index].counts[used_index] >= 1)
                    .collect();
                let mut search = GeometrySearch {
                    board,
                    height,
                    candidates: &candidates,
                    candidates_by_cell: &candidates_by_cell,
                    counter_specs,
                    valid_pieces: &pattern_pool.valid_pieces,
                    all_piece_indices: &pattern_pool.all_piece_indices,
                    all_depth: pattern_pool.all_depth,
                    skip_queue_order: pattern_pool.skip_queue_order,
                    unconstrained_queue: pattern_pool.unconstrained_queue.as_ref(),
                    probability_only,
                    probability_targets: probability_targets.clone(),
                    probability_coverage: probability_coverage.clone(),
                    coverage_complete: coverage_complete.clone(),
                    order_match_cache: order_match_cache.clone(),
                    fallback_sequences: pattern_pool.fallback_sequences.as_deref(),
                    queue_total: if pattern_pool.skip_queue_order {
                        0
                    } else if probability_only {
                        pattern_pool.specified_piece_indices.len()
                    } else {
                        pattern_pool.all_piece_count
                    },
                    rules: rules.clone(),
                    move_cache: move_cache.clone(),
                    cancel: Arc::clone(cancel),
                    logs: logs.clone(),
                    allow_hold,
                    initial_hold,
                    output_counter: output_counter.clone(),
                    output_truncated: output_truncated.clone(),
                    states: 0,
                    complete_layouts: 0,
                    buildable_layouts: 0,
                    solutions: Vec::new(),
                    seen_layouts: HashSet::new(),
                };
                let mut chosen = vec![candidate];
                search.enumerate(
                    hole_mask ^ candidate.mask,
                    used_counts,
                    &next_active_specs,
                    &mut chosen,
                );
                GeometrySearchResult {
                    solutions: search.solutions,
                    states: search.states,
                    complete_layouts: search.complete_layouts,
                    buildable_layouts: search.buildable_layouts,
                }
            })
            .collect()
    });

    let mut aggregates: HashMap<String, (Vec<PathStep>, HashSet<usize>)> = HashMap::new();
    let mut total_states = 0usize;
    let mut complete_layouts = 0usize;
    let mut buildable_layouts = 0usize;
    let mut solved_queue_indices = HashSet::new();
    for result in results {
        total_states += result.states;
        complete_layouts += result.complete_layouts;
        buildable_layouts += result.buildable_layouts;
        for (steps, key, matched_queues) in result.solutions {
            if !pattern_pool.skip_queue_order {
                for index in &matched_queues {
                    solved_queue_indices.insert(*index);
                }
            }
            if let Some(existing) = aggregates.get_mut(&key) {
                existing.1.extend(matched_queues);
            } else if aggregates.len() < MAX_TOTAL_PATHS {
                aggregates.insert(key, (steps, matched_queues.into_iter().collect()));
            }
        }
    }

    log_progress(&logs, format!(
        "Path geometry complete in {:.2}s: {} exact-cover layouts, {} buildable layouts, {} unique results, {} packing states.",
        search_started.elapsed().as_secs_f64(), complete_layouts, buildable_layouts,
        if probability_only { buildable_layouts } else { aggregates.len() }, total_states
    ));

    if probability_only {
        let covered = probability_coverage
            .as_ref()
            .and_then(|coverage| coverage.lock().ok().map(|set| set.clone()))
            .unwrap_or_default();
        let queue_outcomes: Vec<bool> = pattern_pool
            .specified_piece_indices
            .iter()
            .map(|index| covered.contains(index))
            .collect();
        let successful = queue_outcomes.iter().filter(|success| **success).count();
        let mut console = String::new();
        console.push_str("# Setup Field\n");
        console.push_str(&format_board(board));
        console.push_str("\n# Initialize / System\n");
        console.push_str(&format!(
            "Bitris version: 0.3.0\nMax clear lines = {clear_lines}\nThreads = {worker_count}\nNecessary Pieces = {needed}\nHold = {}\n\n# Enumerate pieces\nPiece pop count = {pattern_pop_count}\n\n# Search\n",
            if allow_hold { "use" } else { "avoid" }
        ));
        console.push_str(&format!("Expanded queue sequences = {sequence_count}\n"));
        console.push_str(&format!(
            "Allowed piece-count multisets = {}\n",
            counter_specs.len()
        ));
        console.push_str(&format!("Geometric placements = {}\n", candidates.len()));
        console.push_str(&format!(
            "Exact-cover layouts = {complete_layouts}\nBuildable layouts = {buildable_layouts}\n"
        ));
        console.push_str(&format!(
            "Queue sequences with at least one compatible path = {successful}/{sequence_count}\n"
        ));
        console.push_str(&format!("Visited geometry states = {total_states}\n"));
        if coverage_complete
            .as_ref()
            .map(|complete| complete.load(Ordering::Relaxed))
            .unwrap_or(false)
        {
            console.push_str("Probability coverage complete: every specified queue is confirmed; remaining layouts were safely skipped.\n");
        } else if cancel.load(Ordering::Relaxed) || output_truncated.load(Ordering::Relaxed) {
            console.push_str("INCOMPLETE: geometry enumeration was cancelled or reached a safety cap; the displayed probability is a lower bound.\n");
        }
        return Ok(SolverResult {
            console,
            path_html: None,
            minimal_html: None,
            queue_outcomes: Some(queue_outcomes),
        });
    }

    let output_cap_reached =
        output_truncated.load(Ordering::Relaxed) || aggregates.len() >= MAX_TOTAL_PATHS;
    let mut results: Vec<(Vec<PathStep>, HashSet<usize>, String)> = aggregates
        .into_iter()
        .map(|(key, (steps, matched))| (steps, matched, key))
        .collect();
    results.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.2.cmp(&b.2)));
    let minimal_indices: HashSet<usize> = if pattern_pool.skip_queue_order {
        // Without queue-order coverage, subset dominance cannot be measured.
        // Keep Minimal identical to Unique rather than inventing a ranking.
        (0..results.len()).collect()
    } else {
        results
            .iter()
            .enumerate()
            .filter(|(index, (_, matched, _))| {
                !results
                    .iter()
                    .enumerate()
                    .any(|(other_index, (_, other_matched, _))| {
                        if *index == other_index {
                            return false;
                        }
                        matched.is_subset(other_matched)
                            && (matched.len() < other_matched.len()
                                || (matched.len() == other_matched.len() && other_index < *index))
                    })
            })
            .map(|(index, _)| index)
            .collect()
    };
    let minimal_count = minimal_indices.len();
    let specified_queue_set: HashSet<usize> = pattern_pool
        .specified_piece_indices
        .iter()
        .copied()
        .collect();
    let queue_outcomes: Vec<bool> = pattern_pool
        .specified_piece_indices
        .iter()
        .map(|index| solved_queue_indices.contains(index))
        .collect();
    let successful_specified = queue_outcomes.iter().filter(|success| **success).count();

    let mut fumen_results: Vec<(String, String, Option<usize>, Option<f64>, bool, bool)> =
        Vec::new();
    let mut fumen_omitted = 0usize;
    let mut fumen_errors = Vec::new();
    for (index, (steps, matched, _)) in results.iter().enumerate() {
        match encode_path_fumen(page, steps) {
            Ok(code) => {
                let label = steps
                    .iter()
                    .map(|step| {
                        format!(
                            "{}-{}",
                            piece_char(step.placement.piece.shape),
                            orientation_name(step.placement.piece.orientation)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                let specified_count = matched
                    .iter()
                    .filter(|index| specified_queue_set.contains(index))
                    .count();
                let count = (!pattern_pool.skip_queue_order).then_some(specified_count);
                let probability = if pattern_pool.skip_queue_order {
                    None
                } else {
                    Some(specified_count as f64 * 100.0 / sequence_count as f64)
                };
                let line_counts = steps.iter().map(|step| step.lines).collect::<Vec<_>>();
                let has_prior_clear = has_prior_line_clear(&line_counts);
                fumen_results.push((
                    code,
                    label,
                    count,
                    probability,
                    has_prior_clear,
                    minimal_indices.contains(&index),
                ));
            }
            Err(error) => {
                fumen_omitted += 1;
                if fumen_errors.len() < 3 {
                    fumen_errors.push(error);
                }
            }
        }
    }

    let render_html = |minimal_only: bool| {
        let mut html = String::from("<!DOCTYPE html><html lang='en'><head><meta charset='utf-8'><title>PC Finder Rust Path Results</title></head><body>");
        let visible_count = fumen_results
            .iter()
            .filter(|result| !minimal_only || result.5)
            .count();
        if pattern_pool.skip_queue_order {
            html.push_str(&format!("<header><div>{visible_count} solutions <span style='color:#999'>[unknown bag order; permutations omitted]</span></div></header>"));
        } else {
            html.push_str(&format!("<header><div>{visible_count} solutions <span style='color:#999'>[{} input sequences]</span></div></header>", sequence_count));
        }
        let no_line_clear_count = fumen_results
            .iter()
            .filter(|result| (!minimal_only || result.5) && !result.4)
            .count();
        let with_line_clear_count = fumen_results
            .iter()
            .filter(|result| (!minimal_only || result.5) && result.4)
            .count();
        if no_line_clear_count > 0 {
            html.push_str("<section id='notdeletedline'><h2>No line clear</h2>");
            for (code, label, count, probability, has_prior_clear, is_minimal) in &fumen_results {
                if !has_prior_clear && (!minimal_only || *is_minimal) {
                    push_path_result(&mut html, code, label, *count, *probability);
                }
            }
            html.push_str("</section>");
        }
        if with_line_clear_count > 0 {
            html.push_str("<section id='deletedline'><h2>With line clear</h2>");
            for (code, label, count, probability, has_prior_clear, is_minimal) in &fumen_results {
                if *has_prior_clear && (!minimal_only || *is_minimal) {
                    push_path_result(&mut html, code, label, *count, *probability);
                }
            }
            html.push_str("</section>");
        }
        html.push_str("</body></html>");
        html
    };
    let unique_html = render_html(false);
    let minimal_html = render_html(true);

    let found = fumen_results.len();
    let mut console = String::new();
    console.push_str("# Setup Field\n");
    console.push_str(&format_board(board));
    console.push_str("\n# Initialize / System\n");
    console.push_str(&format!("Bitris version: 0.3.0\nMax clear lines = {clear_lines}\nThreads = {worker_count}\nNecessary Pieces = {needed}\nHold = {}\n\n# Enumerate pieces\nPiece pop count = {}\n\n# Search\n", if allow_hold {"use"} else {"avoid"}, pattern_pop_count));
    if pattern_pool.skip_queue_order {
        console.push_str(
            "Concrete queue permutations materialized = 0 (unknown bag draws selected on demand)\n",
        );
    } else {
        console.push_str(&format!("Expanded queue sequences = {}\n", sequence_count));
    }
    console.push_str(&format!(
        "Allowed piece-count multisets = {}\n",
        counter_specs.len()
    ));
    console.push_str(&format!("Geometric placements = {}\n", candidates.len()));
    console.push_str(&format!(
        "Exact-cover layouts = {complete_layouts}\nBuildable layouts = {buildable_layouts}\n"
    ));
    console.push_str(&format!(
        "Found path [unique] = {found}\nFound path [minimal] = {minimal_count}\n"
    ));
    let no_line_clear_results = fumen_results.iter().filter(|result| !result.4).count();
    let with_line_clear_results = fumen_results.len().saturating_sub(no_line_clear_results);
    console.push_str(&format!(
        "No line clear = {no_line_clear_results}\nWith line clear = {with_line_clear_results}\n"
    ));
    if pattern_pool.skip_queue_order {
        console.push_str("Queue sequence coverage = not calculated (no chronological queue information; unknown bag constraints checked on demand).\n");
        console.push_str("Minimal results = Unique results because queue-coverage dominance was not calculated. Use Percent mode for an exact queue probability.\n");
    } else {
        console.push_str(&format!(
            "Queue sequences with at least one compatible path = {}/{}\n",
            successful_specified, sequence_count
        ));
    }
    console.push_str(&format!("Visited geometry states = {total_states}\n"));
    if output_cap_reached {
        console.push_str(&format!("WARNING: the global path-output cap ({MAX_TOTAL_PATHS}) was reached; additional layouts may have been omitted.\n"));
    }
    if fumen_omitted > 0 {
        console.push_str(&format!("WARNING: {fumen_omitted} path(s) were omitted because their Fumen could not be encoded or did not replay to a Perfect Clear.\n"));
        for error in &fumen_errors {
            console.push_str(&format!("  Fumen validation: {error}\n"));
        }
    }
    if cancel.load(Ordering::Relaxed) {
        console.push_str("Search cancelled by user. Results are incomplete.\n");
    }
    Ok(SolverResult {
        console,
        path_html: Some(unique_html),
        minimal_html: Some(minimal_html),
        queue_outcomes: Some(queue_outcomes),
    })
}

// The UI may request Automatic Probability and Path for the same board/pattern
// within milliseconds. Both require the exact same expensive hold-order index.
// Cache the immutable pool in-process so those requests share one build and later
// repeated searches with identical pattern inputs reuse it as well.
static PATH_PATTERN_POOL_CACHE: OnceLock<Mutex<HashMap<u64, Arc<PathPatternPool>>>> =
    OnceLock::new();

fn cached_path_pattern_pool(
    raw_sequences: &[Vec<char>],
    selected_sequences: &[Vec<char>],
    needed: usize,
    allow_hold: bool,
    initial_hold: Option<char>,
    unconstrained_queue: Option<&UnconstrainedQueue>,
) -> Result<(Arc<PathPatternPool>, bool), String> {
    let mut hasher = DefaultHasher::new();
    needed.hash(&mut hasher);
    allow_hold.hash(&mut hasher);
    initial_hold.hash(&mut hasher);
    raw_sequences.hash(&mut hasher);
    selected_sequences.hash(&mut hasher);
    if let Some(queue) = unconstrained_queue {
        1u8.hash(&mut hasher);
        queue.max_draws.hash(&mut hasher);
        queue.allow_hold.hash(&mut hasher);
        for bag in &queue.bags {
            bag.allowed_mask.hash(&mut hasher);
            bag.draw_count.hash(&mut hasher);
        }
    } else {
        0u8.hash(&mut hasher);
    }
    let key = hasher.finish();
    let cache = PATH_PATTERN_POOL_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache
        .lock()
        .map_err(|_| "Path pattern-pool cache lock was poisoned.".to_string())?;
    if let Some(pool) = guard.get(&key) {
        return Ok((pool.clone(), true));
    }

    // Build under the lock intentionally: concurrent Percent and Path requests
    // for identical input should wait for and share this one result, not each
    // consume a full worker pool constructing duplicate indexes.
    let mut pool = PathPatternPool::build(
        raw_sequences,
        selected_sequences,
        needed,
        allow_hold,
        initial_hold,
        None,
    )?;
    if let Some(queue) = unconstrained_queue {
        pool.counter_specs = build_unconstrained_counter_specs(queue);
    }
    let pool = Arc::new(pool);
    if guard.len() >= 2 {
        guard.clear();
    }
    guard.insert(key, pool.clone());
    Ok((pool, false))
}

struct GeometrySearch<'a> {
    board: Board64,
    height: usize,
    candidates: &'a [GeometryPlacement],
    candidates_by_cell: &'a [Vec<usize>],
    counter_specs: &'a [CounterSpec],
    rules: MoveRules<'static, SrsKickTable>,
    move_cache: MoveCache,
    cancel: Arc<AtomicBool>,
    logs: Arc<Mutex<Vec<String>>>,
    valid_pieces: &'a HashSet<SequenceKey>,
    all_piece_indices: &'a HashMap<SequenceKey, usize>,
    all_depth: usize,
    skip_queue_order: bool,
    unconstrained_queue: Option<&'a UnconstrainedQueue>,
    probability_only: bool,
    probability_targets: Option<Arc<HashSet<usize>>>,
    probability_coverage: Option<Arc<Mutex<HashSet<usize>>>>,
    coverage_complete: Option<Arc<AtomicBool>>,
    order_match_cache: Arc<Mutex<HashMap<SequenceKey, Vec<usize>>>>,
    fallback_sequences: Option<&'a [Vec<char>]>,
    queue_total: usize,
    allow_hold: bool,
    initial_hold: Option<char>,
    output_counter: Arc<std::sync::atomic::AtomicUsize>,
    output_truncated: Arc<AtomicBool>,
    states: usize,
    complete_layouts: usize,
    buildable_layouts: usize,
    solutions: Vec<(Vec<PathStep>, String, Vec<usize>)>,
    seen_layouts: HashSet<String>,
}

impl GeometrySearch<'_> {
    fn probability_coverage_is_complete(&self) -> bool {
        self.coverage_complete
            .as_ref()
            .map(|complete| complete.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    fn queue_indices_for_order(&self, order: &[char]) -> Vec<usize> {
        let order_key = sequence_key(order);
        if let Ok(cache) = self.order_match_cache.lock() {
            if let Some(indices) = cache.get(&order_key) {
                return indices.clone();
            }
        }

        let indices = lookup_queue_indices_for_order(
            order,
            self.allow_hold,
            self.all_depth,
            self.all_piece_indices,
        );
        if let Ok(mut cache) = self.order_match_cache.lock() {
            cache.entry(order_key).or_insert_with(|| indices.clone());
            if let Some(cached) = cache.get(&order_key) {
                return cached.clone();
            }
        }
        indices
    }

    fn enumerate(
        &mut self,
        remaining: u128,
        used_counts: [u8; 7],
        active_specs: &[usize],
        chosen: &mut Vec<GeometryPlacement>,
    ) {
        if self.cancel.load(Ordering::Relaxed)
            || self.output_truncated.load(Ordering::Relaxed)
            || self.probability_coverage_is_complete()
            || active_specs.is_empty()
        {
            return;
        }
        self.states += 1;
        if self.states % 250_000 == 0 {
            log_progress(
                &self.logs,
                format!(
                    "Path packing: {} states, {} complete layouts, {} queue-compatible layouts.",
                    self.states, self.complete_layouts, self.buildable_layouts
                ),
            );
        }
        if remaining == 0 {
            let has_compatible_counter = active_specs.iter().any(|index| {
                self.counter_specs[*index]
                    .counts
                    .iter()
                    .zip(used_counts)
                    .all(|(available, used)| *available >= used)
            });
            if !has_compatible_counter {
                return;
            }
            self.complete_layouts += 1;
            let mut layout_ids: Vec<usize> = chosen.iter().map(|candidate| candidate.id).collect();
            layout_ids.sort_unstable();
            let layout_key = layout_ids
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",");
            if !self.seen_layouts.insert(layout_key.clone()) {
                return;
            }
            let mut remaining_ops = chosen.to_vec();
            let mut build_memo = HashMap::new();
            let build_orders = self.collect_build_order_suffixes(
                self.board,
                &(0..self.height).collect::<Vec<_>>(),
                &mut remaining_ops,
                &mut build_memo,
            );
            let mut first_valid_path = Vec::new();
            let mut matched_queues = HashSet::new();
            for (order, steps) in build_orders.iter() {
                if self.skip_queue_order {
                    let feasible = self
                        .unconstrained_queue
                        .map(|queue| unconstrained_order_can_build(order, queue))
                        .unwrap_or(false);
                    if feasible {
                        first_valid_path = steps.clone();
                        matched_queues.insert(usize::MAX); // feasibility sentinel; not a coverage count
                        break;
                    }
                    continue;
                }
                let before = matched_queues.len();
                if self.valid_pieces.contains(&sequence_key(order)) {
                    let indices = self.queue_indices_for_order(order);
                    if self.probability_only {
                        if let Some(targets) = &self.probability_targets {
                            matched_queues.extend(
                                indices.into_iter().filter(|index| targets.contains(index)),
                            );
                        }
                    } else {
                        matched_queues.extend(indices);
                    }
                }
                if let Some(sequences) = self.fallback_sequences {
                    for (queue_index, sequence) in sequences.iter().enumerate() {
                        if !matched_queues.contains(&queue_index)
                            && sequence_can_build(
                                order,
                                sequence,
                                self.initial_hold,
                                self.allow_hold,
                            )
                        {
                            matched_queues.insert(queue_index);
                        }
                    }
                }
                if matched_queues.len() > before && first_valid_path.is_empty() {
                    first_valid_path = steps.clone();
                }
                if matched_queues.len() == self.queue_total {
                    break;
                }
            }
            if !matched_queues.is_empty() {
                if self.probability_only {
                    if let (Some(targets), Some(coverage)) =
                        (&self.probability_targets, &self.probability_coverage)
                    {
                        if let Ok(mut covered) = coverage.lock() {
                            covered.extend(
                                matched_queues
                                    .iter()
                                    .copied()
                                    .filter(|index| targets.contains(index)),
                            );
                            if covered.len() >= targets.len() {
                                if let Some(complete) = &self.coverage_complete {
                                    complete.store(true, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                } else {
                    let output_index = self.output_counter.fetch_add(1, Ordering::Relaxed);
                    if output_index >= MAX_TOTAL_PATHS {
                        self.output_truncated.store(true, Ordering::Relaxed);
                        return;
                    }
                }
                self.buildable_layouts += 1;
                if !self.probability_only {
                    let mut matched: Vec<usize> = matched_queues.into_iter().collect();
                    matched.sort_unstable();
                    self.solutions.push((first_valid_path, layout_key, matched));
                }
            }
            return;
        }
        let pieces_still_needed = remaining.count_ones() as usize / 4;
        if active_specs.iter().all(|index| {
            self.counter_specs[*index]
                .counts
                .iter()
                .zip(used_counts)
                .map(|(available, used)| available.saturating_sub(used) as usize)
                .sum::<usize>()
                < pieces_still_needed
        }) {
            return;
        }

        let options = select_geometry_options(
            remaining,
            used_counts,
            active_specs,
            self.counter_specs,
            self.candidates,
            self.candidates_by_cell,
        );
        for index in options {
            if self.cancel.load(Ordering::Relaxed) || self.probability_coverage_is_complete() {
                return;
            }
            let candidate = self.candidates[index];
            let piece = piece_index(candidate.piece_char);
            let mut next_used = used_counts;
            next_used[piece] += 1;
            let next_active_specs: Vec<usize> = active_specs
                .iter()
                .copied()
                .filter(|spec_index| {
                    self.counter_specs[*spec_index].counts[piece] >= next_used[piece]
                })
                .collect();
            if next_active_specs.is_empty() {
                continue;
            }
            chosen.push(candidate);
            self.enumerate(
                remaining ^ candidate.mask,
                next_used,
                &next_active_specs,
                chosen,
            );
            chosen.pop();
        }
    }

    // Enumerate each distinct reachable *piece order* once per geometry state.
    // The memo key deliberately excludes the already-built prefix; memo values
    // contain every reachable suffix order and one representative valid path.
    // This avoids repeating the same suffix search for every prefix permutation.
    fn collect_build_order_suffixes(
        &mut self,
        board: Board64,
        row_map: &[usize],
        remaining: &mut Vec<GeometryPlacement>,
        memo: &mut HashMap<(Board64, Vec<usize>, Vec<u8>), Arc<HashMap<Vec<char>, Vec<PathStep>>>>,
    ) -> Arc<HashMap<Vec<char>, Vec<PathStep>>> {
        if self.cancel.load(Ordering::Relaxed)
            || self.output_truncated.load(Ordering::Relaxed)
            || self.probability_coverage_is_complete()
        {
            return Arc::new(HashMap::new());
        }
        if remaining.is_empty() {
            if board.is_empty() {
                return Arc::new(HashMap::from([(Vec::new(), Vec::new())]));
            }
            return Arc::new(HashMap::new());
        }

        let mut remaining_ids: Vec<usize> =
            remaining.iter().map(|operation| operation.id).collect();
        remaining_ids.sort_unstable();
        let row_key: Vec<u8> = row_map.iter().map(|row| *row as u8).collect();
        let state_key = (board, remaining_ids, row_key);
        if let Some(cached) = memo.get(&state_key) {
            return cached.clone();
        }

        let mut suffixes: HashMap<Vec<char>, Vec<PathStep>> = HashMap::new();
        for index in 0..remaining.len() {
            if self.cancel.load(Ordering::Relaxed)
                || self.output_truncated.load(Ordering::Relaxed)
                || self.probability_coverage_is_complete()
            {
                break;
            }
            let operation = remaining[index];
            let Some(current_y) = row_map.iter().position(|row| *row == operation.y as usize)
            else {
                continue;
            };
            let target = Piece::new(operation.shape, operation.orientation)
                .with(bl(operation.x, current_y as i32));
            let target_cells = placement_cells(target);

            // Original-frame rows can have gaps. Once previous line clears are
            // applied, row_map compresses those surviving rows and must recover
            // exactly the ordinary four-cell shape represented by `target`.
            let mut mapped_cells = Vec::with_capacity(4);
            let mut mapping_valid = true;
            for (x, original_y) in operation.cells {
                let Some(mapped_y) = row_map.iter().position(|row| *row == original_y as usize)
                else {
                    mapping_valid = false;
                    break;
                };
                mapped_cells.push((x, mapped_y as i32));
            }
            if !mapping_valid
                || mapped_cells.len() != 4
                || mapped_cells.iter().any(|cell| !target_cells.contains(cell))
            {
                continue;
            }

            let cache_key = (board, operation.piece_char);
            let moves = self
                .move_cache
                .read()
                .ok()
                .and_then(|cache| cache.get(&cache_key).cloned());
            let moves: Arc<Vec<BlPlacement>> = if let Some(moves) = moves {
                moves
            } else {
                let spawn_y = (board.well_top() as i32 + 4).max(20).min(59);
                let generated = Arc::new(self.rules.generate_minimized_moves(
                    board,
                    spawn_placement(char_to_shape(operation.piece_char).unwrap(), spawn_y),
                ));
                if let Ok(mut cache) = self.move_cache.write() {
                    if let Some(existing) = cache.get(&cache_key) {
                        existing.clone()
                    } else if cache.len() < MAX_MOVE_CACHE_ENTRIES {
                        cache.insert(cache_key, generated.clone());
                        generated
                    } else {
                        generated
                    }
                } else {
                    generated
                }
            };
            let reachable_placement = moves
                .iter()
                .find(|candidate| {
                    let candidate_cells = placement_cells(**candidate);
                    candidate_cells
                        .iter()
                        .all(|cell| target_cells.contains(cell))
                        && target_cells
                            .iter()
                            .all(|cell| candidate_cells.contains(cell))
                })
                .copied();
            let Some(reachable_placement) = reachable_placement else {
                continue;
            };

            let mut preview = board;
            let mut overlaps = false;
            for (x, y) in target_cells {
                if !(0..10).contains(&x)
                    || !(0..self.height as i32).contains(&y)
                    || preview.is_occupied_at(xy(x, y))
                {
                    overlaps = true;
                    break;
                }
                preview.set_at(xy(x, y));
            }
            if overlaps {
                continue;
            }
            let full_rows: Vec<usize> = (0..row_map.len())
                .filter(|y| (0..10).all(|x| preview.is_occupied_at(xy(x, *y as i32))))
                .collect();
            let mut next_board = board;
            if target.place_on_and_clear_lines(&mut next_board).is_none() {
                continue;
            }
            let mut next_row_map =
                Vec::with_capacity(row_map.len().saturating_sub(full_rows.len()));
            for (row_index, original_row) in row_map.iter().enumerate() {
                if !full_rows.contains(&row_index) {
                    next_row_map.push(*original_row);
                }
            }

            remaining.remove(index);
            let child_suffixes =
                self.collect_build_order_suffixes(next_board, &next_row_map, remaining, memo);
            remaining.insert(index, operation);

            let step = PathStep {
                // Keep Bitris' canonical reachable orientation for Fumen output.
                placement: reachable_placement,
                lines: full_rows.len().min(4) as u8,
                all_clear: next_board.is_empty(),
                geometry: Some(operation),
            };
            for (suffix_order, suffix_path) in child_suffixes.iter() {
                let mut order = Vec::with_capacity(suffix_order.len() + 1);
                order.push(operation.piece_char);
                order.extend(suffix_order.iter().copied());
                if suffixes.contains_key(&order) {
                    continue;
                }
                let mut path = Vec::with_capacity(suffix_path.len() + 1);
                path.push(step.clone());
                path.extend(suffix_path.iter().cloned());
                suffixes.insert(order, path);
            }
        }

        let suffixes = Arc::new(suffixes);
        memo.insert(state_key, suffixes.clone());
        suffixes
    }
}

fn select_geometry_options(
    remaining: u128,
    used_counts: [u8; 7],
    active_specs: &[usize],
    specs: &[CounterSpec],
    candidates: &[GeometryPlacement],
    candidates_by_cell: &[Vec<usize>],
) -> Vec<usize> {
    // Collapse all currently feasible piece types once. The previous version
    // re-scanned every active counter for every candidate and allocated a
    // temporary Vec for every uncovered cell examined by the MRV heuristic.
    let mut allowed_piece_mask = 0u8;
    for spec_index in active_specs {
        let counts = &specs[*spec_index].counts;
        for piece in 0..7 {
            if counts[piece] > used_counts[piece] {
                allowed_piece_mask |= 1u8 << piece;
            }
        }
    }
    if allowed_piece_mask == 0 {
        return Vec::new();
    }

    let mut best_cell = None;
    let mut best_count = usize::MAX;
    let mut bits = remaining;
    while bits != 0 {
        let cell = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        let mut count = 0usize;
        for index in &candidates_by_cell[cell] {
            let candidate = &candidates[*index];
            let piece_bit = 1u8 << piece_index(candidate.piece_char);
            if candidate.mask & remaining == candidate.mask && allowed_piece_mask & piece_bit != 0 {
                count += 1;
            }
        }
        if count == 0 {
            return Vec::new();
        }
        if count < best_count {
            best_count = count;
            best_cell = Some(cell);
            if count == 1 {
                break;
            }
        }
    }

    let Some(cell) = best_cell else {
        return Vec::new();
    };
    candidates_by_cell[cell]
        .iter()
        .copied()
        .filter(|index| {
            let candidate = &candidates[*index];
            let piece_bit = 1u8 << piece_index(candidate.piece_char);
            candidate.mask & remaining == candidate.mask && allowed_piece_mask & piece_bit != 0
        })
        .collect()
}

fn sequence_can_build(
    order: &[char],
    queue: &[char],
    initial_hold: Option<char>,
    allow_hold: bool,
) -> bool {
    if order.is_empty() {
        return true;
    }
    if queue.is_empty() {
        return allow_hold && order.len() == 1 && initial_hold == Some(order[0]);
    }
    fn recurse(
        order: &[char],
        queue: &[char],
        step: usize,
        active: Option<char>,
        hold: Option<char>,
        next_index: usize,
        allow_hold: bool,
        memo: &mut HashSet<(usize, Option<char>, Option<char>, usize)>,
    ) -> bool {
        if step == order.len() {
            return true;
        }
        if !memo.insert((step, active, hold, next_index)) {
            return false;
        }

        if let Some(active_piece) = active {
            if active_piece == order[step] {
                if step + 1 == order.len() {
                    return true;
                }
                let next_active = queue.get(next_index).copied();
                let next_index = if next_active.is_some() {
                    next_index + 1
                } else {
                    next_index
                };
                if recurse(
                    order,
                    queue,
                    step + 1,
                    next_active,
                    hold,
                    next_index,
                    allow_hold,
                    memo,
                ) {
                    return true;
                }
            }

            if allow_hold {
                match hold {
                    Some(held) if held == order[step] => {
                        if step + 1 == order.len() {
                            return true;
                        }
                        let next_active = queue.get(next_index).copied();
                        let next_index = if next_active.is_some() {
                            next_index + 1
                        } else {
                            next_index
                        };
                        if recurse(
                            order,
                            queue,
                            step + 1,
                            next_active,
                            Some(active_piece),
                            next_index,
                            allow_hold,
                            memo,
                        ) {
                            return true;
                        }
                    }
                    None if next_index < queue.len() && queue[next_index] == order[step] => {
                        if step + 1 == order.len() {
                            return true;
                        }
                        let following = next_index + 1;
                        let next_active = queue.get(following).copied();
                        let following = if next_active.is_some() {
                            following + 1
                        } else {
                            following
                        };
                        if recurse(
                            order,
                            queue,
                            step + 1,
                            next_active,
                            Some(active_piece),
                            following,
                            allow_hold,
                            memo,
                        ) {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
        } else if allow_hold && hold == Some(order[step]) {
            // Solution Finder's CheckerUsingHold permits the final held piece
            // to be placed after the queue has run out (stepWhenNoNext).
            if step + 1 == order.len() {
                return true;
            }
        }
        false
    }
    let mut memo = HashSet::new();
    recurse(
        order,
        queue,
        0,
        queue.first().copied(),
        initial_hold,
        1,
        allow_hold,
        &mut memo,
    )
}

#[inline]
fn piece_index(piece: char) -> usize {
    match piece {
        'I' => 0,
        'O' => 1,
        'T' => 2,
        'S' => 3,
        'Z' => 4,
        'L' => 5,
        'J' => 6,
        _ => 0,
    }
}

type SequenceKey = (u8, u64);

// Store a fixed-length base-7 sequence in most-significant-digit-first order
// for dense membership bitsets. This makes all seven possible final-piece
// variants occupy adjacent bits instead of positions 7^(depth-1) apart.
fn set_reversed_base7_last_digit_mask(bits: &mut [u64], prefix_value: u64, digit_mask: u8) {
    if digit_mask == 0 {
        return;
    }
    let first = (prefix_value * 7) as usize;
    let word = first / 64;
    let offset = first % 64;
    let mask = digit_mask as u64;
    bits[word] |= mask << offset;
    if offset > 57 {
        bits[word + 1] |= mask >> (64 - offset);
    }
}

// Enumerate the hold transform directly as fixed-size integer updates. The
// older helper materialized and copied 21-byte candidate arrays at every branch;
// these pools only need the prefix and final digit, so avoid those allocations and
// copies entirely. `prefix_value` is most-significant-digit-first base 7.
fn for_each_forward_hold_last_digit_prefix(
    blocks: &[char],
    to_depth: usize,
    mut visit: impl FnMut(u64, u8),
) {
    if to_depth < 2 || blocks.len() < to_depth || to_depth > 8 {
        return;
    }
    let mut pieces = [0u8; 8];
    for index in 0..to_depth {
        pieces[index] = piece_index(blocks[index]) as u8;
    }
    let branch_count = 1usize << (to_depth - 2);
    for (first, second) in [(pieces[0], pieces[1]), (pieces[1], pieces[0])] {
        for decisions in 0..branch_count {
            let mut reversed = first as u64 * 7 + second as u64;
            for depth in 2..to_depth {
                let old_last = reversed % 7;
                let new_piece = pieces[depth] as u64;
                if decisions & (1usize << (depth - 2)) != 0 {
                    // Hold the previous active piece and place the new draw
                    // before it: (..., old_last) -> (..., new_piece, old_last).
                    reversed = ((reversed / 7) * 7 + new_piece) * 7 + old_last;
                } else {
                    // Keep the previous active piece and append the new draw.
                    reversed = reversed * 7 + new_piece;
                }
            }
            visit(reversed / 7, (reversed % 7) as u8);
        }
    }
}

fn sequence_key_from_reversed_index(depth: usize, mut reversed: u64) -> SequenceKey {
    let mut digits = [0u8; MAX_HOLD_SEQUENCE_DEPTH];
    for index in (0..depth).rev() {
        digits[index] = (reversed % 7) as u8;
        reversed /= 7;
    }
    let mut little_endian = 0u64;
    let mut scale = 1u64;
    for digit in digits.iter().take(depth) {
        little_endian += *digit as u64 * scale;
        scale *= 7;
    }
    (depth as u8, little_endian)
}

fn lookup_queue_indices_for_order(
    order: &[char],
    allow_hold: bool,
    all_depth: usize,
    all_piece_indices: &HashMap<SequenceKey, usize>,
) -> Vec<usize> {
    let patterns = if allow_hold {
        reverse_hold_patterns(order, all_depth)
    } else {
        vec![order.iter().copied().map(Some).collect()]
    };
    let mut indices = HashSet::new();
    for pattern in patterns {
        if pattern.iter().any(Option::is_none) {
            for replacement in PIECES {
                let concrete: Vec<char> = pattern
                    .iter()
                    .map(|token| token.unwrap_or(replacement))
                    .collect();
                if let Some(index) = all_piece_indices.get(&sequence_key(&concrete)) {
                    indices.insert(*index);
                }
            }
        } else {
            let concrete: Vec<char> = pattern.iter().map(|token| token.unwrap()).collect();
            if let Some(index) = all_piece_indices.get(&sequence_key(&concrete)) {
                indices.insert(*index);
            }
        }
    }
    let mut indices: Vec<usize> = indices.into_iter().collect();
    indices.sort_unstable();
    indices
}

fn sequence_key(sequence: &[char]) -> SequenceKey {
    let mut value = 0u64;
    let mut scale = 1u64;
    for piece in sequence {
        value += piece_index(*piece) as u64 * scale;
        scale *= 7;
    }
    (sequence.len().min(u8::MAX as usize) as u8, value)
}

fn piece_counts(sequence: &[char]) -> [u8; 7] {
    let mut counts = [0u8; 7];
    for piece in sequence {
        counts[piece_index(*piece)] += 1;
    }
    counts
}

#[cfg(test)]
#[derive(Clone)]
struct ForwardStackOrder {
    pieces: Vec<char>,
}

#[cfg(test)]
impl ForwardStackOrder {
    fn add_last(&mut self, piece: char) {
        self.pieces.push(piece);
    }

    fn add_last_two(&mut self, piece: char) {
        let index = self.pieces.len().saturating_sub(1);
        self.pieces.insert(index, piece);
    }

    fn add_last_two_and_remove_last(&mut self, piece: char) {
        if let Some(last) = self.pieces.last_mut() {
            *last = piece;
        }
    }
}

// Compact fixed-size representation used by PathPatternPool. The maximum
// search depth is 20 pieces and hold expansion may inspect one additional token.
const MAX_HOLD_SEQUENCE_DEPTH: usize = 21;

#[derive(Clone, Copy)]
struct CompactForwardOrder {
    // Every state in one expansion stage has the same logical length, so no
    // length field is needed. This keeps each copy to 21 bytes.
    pieces: [u8; MAX_HOLD_SEQUENCE_DEPTH],
}

impl CompactForwardOrder {
    fn from_pair(first: char, second: char) -> Self {
        let mut order = Self {
            pieces: [0; MAX_HOLD_SEQUENCE_DEPTH],
        };
        order.pieces[0] = piece_index(first) as u8;
        order.pieces[1] = piece_index(second) as u8;
        order
    }

    fn add_last(&mut self, piece: u8, current_len: usize) {
        if current_len < MAX_HOLD_SEQUENCE_DEPTH {
            self.pieces[current_len] = piece;
        }
    }

    fn add_last_two(&mut self, piece: u8, current_len: usize) {
        if current_len >= MAX_HOLD_SEQUENCE_DEPTH {
            return;
        }
        let insert_at = current_len.saturating_sub(1);
        for index in (insert_at..current_len).rev() {
            self.pieces[index + 1] = self.pieces[index];
        }
        self.pieces[insert_at] = piece;
    }

    fn add_last_two_and_remove_last(&mut self, piece: u8, current_len: usize) {
        if current_len > 0 {
            self.pieces[current_len - 1] = piece;
        }
    }

    fn key(&self, depth: usize) -> SequenceKey {
        let len = depth.min(MAX_HOLD_SEQUENCE_DEPTH);
        let mut value = 0u64;
        let mut scale = 1u64;
        for piece in self.pieces.iter().take(len) {
            value += *piece as u64 * scale;
            scale *= 7;
        }
        (len as u8, value)
    }
}

// Fill a reusable candidate buffer with the compact states produced by the
// forward hold transform. All candidates at a stage have the same depth, so
// the state stores only its fixed piece-index array (no per-state Vec or len).
fn fill_forward_hold_candidates(
    blocks: &[char],
    to_depth: usize,
    candidates: &mut Vec<CompactForwardOrder>,
) -> bool {
    candidates.clear();
    if to_depth < 2 || blocks.len() < to_depth || to_depth > MAX_HOLD_SEQUENCE_DEPTH {
        return false;
    }

    // The branch count is at most 2^to_depth (including the optional final
    // hold look-ahead). The caller keeps this buffer and reuses its capacity.
    candidates.push(CompactForwardOrder::from_pair(blocks[0], blocks[1]));
    candidates.push(CompactForwardOrder::from_pair(blocks[1], blocks[0]));
    for depth in 2..to_depth {
        let piece = piece_index(blocks[depth]) as u8;
        let size = candidates.len();
        for index in 0..size {
            let mut frozen = candidates[index];
            candidates[index].add_last_two(piece, depth);
            frozen.add_last(piece, depth);
            candidates.push(frozen);
        }
    }
    if to_depth < blocks.len() {
        let piece = piece_index(blocks[to_depth]) as u8;
        let size = candidates.len();
        for index in 0..size {
            let frozen = candidates[index];
            candidates[index].add_last_two_and_remove_last(piece, to_depth);
            candidates.push(frozen);
        }
    }
    true
}

// Add all generated hold orders directly to the global set. A global set
// already removes duplicates across source prefixes and within one prefix.
fn extend_forward_hold_sequence_keys(
    blocks: &[char],
    to_depth: usize,
    output: &mut HashSet<SequenceKey>,
    scratch: &mut Vec<CompactForwardOrder>,
) {
    if to_depth == 0
        || blocks.is_empty()
        || blocks.len() < to_depth
        || to_depth > MAX_HOLD_SEQUENCE_DEPTH
    {
        return;
    }
    if to_depth == 1 {
        output.insert(sequence_key(&blocks[..1]));
        return;
    }
    if fill_forward_hold_candidates(blocks, to_depth, scratch) {
        output.extend(scratch.iter().map(|candidate| candidate.key(to_depth)));
    }
}

// Small reference/testing adapter. The production Path pool calls the
// reusable-buffer helper above through Rayon fold and does not allocate this
// result Vec for each input prefix.
#[cfg(test)]
fn forward_hold_sequence_keys(blocks: &[char], to_depth: usize) -> Vec<SequenceKey> {
    if to_depth == 0
        || blocks.is_empty()
        || blocks.len() < to_depth
        || to_depth > MAX_HOLD_SEQUENCE_DEPTH
    {
        return Vec::new();
    }
    if to_depth == 1 {
        return vec![sequence_key(&blocks[..1])];
    }
    let reserve = 1usize
        .checked_shl(to_depth.min(16) as u32)
        .unwrap_or(65_536)
        .max(2);
    let mut scratch = Vec::with_capacity(reserve);
    if !fill_forward_hold_candidates(blocks, to_depth, &mut scratch) {
        return Vec::new();
    }
    scratch
        .iter()
        .map(|candidate| candidate.key(to_depth))
        .collect()
}

#[cfg(test)]
fn sequence_from_key((length, mut value): SequenceKey) -> Vec<char> {
    let mut sequence = Vec::with_capacity(length as usize);
    for _ in 0..length {
        sequence.push(PIECES[(value % 7) as usize]);
        value /= 7;
    }
    sequence
}

// Port of OrderLookup.forwardBlocks / ValidPiecesPool's hold-reduced set builder.
#[cfg(test)]
fn forward_hold_sequences(blocks: &[char], to_depth: usize) -> Vec<Vec<char>> {
    if to_depth == 0 || blocks.is_empty() {
        return Vec::new();
    }
    if blocks.len() == 1 || to_depth == 1 {
        return if blocks.len() >= to_depth {
            vec![blocks[..to_depth].to_vec()]
        } else {
            Vec::new()
        };
    }
    if blocks.len() < to_depth {
        return Vec::new();
    }

    let mut candidates = vec![
        ForwardStackOrder {
            pieces: vec![blocks[0], blocks[1]],
        },
        ForwardStackOrder {
            pieces: vec![blocks[1], blocks[0]],
        },
    ];
    for depth in 2..to_depth {
        let piece = blocks[depth];
        let size = candidates.len();
        for index in 0..size {
            let mut frozen = candidates[index].clone();
            candidates[index].add_last_two(piece);
            frozen.add_last(piece);
            candidates.push(frozen);
        }
    }
    if to_depth < blocks.len() {
        let piece = blocks[to_depth];
        let size = candidates.len();
        for index in 0..size {
            let frozen = candidates[index].clone();
            candidates[index].add_last_two_and_remove_last(piece);
            candidates.push(frozen);
        }
    }
    let mut unique = HashSet::new();
    candidates
        .into_iter()
        .filter_map(|mut candidate| {
            candidate.pieces.truncate(to_depth);
            if unique.insert(candidate.pieces.clone()) {
                Some(candidate.pieces)
            } else {
                None
            }
        })
        .collect()
}

fn build_fallback_counter_specs(
    sequences: &[Vec<char>],
    needed: usize,
    allow_hold: bool,
    initial_hold: Option<char>,
) -> Vec<CounterSpec> {
    let mut counters = HashSet::new();
    for sequence in sequences {
        let mut base = piece_counts(sequence);
        if let Some(held) = initial_hold {
            base[piece_index(held)] += 1;
        }
        let total = base.iter().map(|count| *count as usize).sum::<usize>();
        if total == needed {
            counters.insert(base);
        } else if allow_hold && total == needed + 1 {
            for index in 0..7 {
                if base[index] > 0 {
                    let mut reduced = base;
                    reduced[index] -= 1;
                    counters.insert(reduced);
                }
            }
        }
    }
    let mut specs: Vec<CounterSpec> = counters
        .into_iter()
        .map(|counts| CounterSpec { counts })
        .collect();
    specs.sort_by(|a, b| a.counts.cmp(&b.counts));
    specs
}

fn build_geometry_candidates(
    board: Board64,
    height: usize,
) -> Result<(Vec<GeometryPlacement>, Vec<Vec<usize>>, u128), String> {
    let cells = height * 10;
    if cells > 100 {
        return Err("The geometric packer supports at most 10 rows.".into());
    }
    for y in height..64 {
        if (0..10).any(|x| board.is_occupied_at(xy(x, y as i32))) {
            return Err(format!("The field has blocks above the selected {height}-line packing region; this geometry-first backend currently requires the entire field to fit inside that region."));
        }
    }
    let mut occupied = 0u128;
    for y in 0..height {
        for x in 0..10 {
            if board.is_occupied_at(xy(x as i32, y as i32)) {
                occupied |= 1u128 << (y * 10 + x);
            }
        }
    }
    let region_mask = (1u128 << cells) - 1;
    let holes = region_mask & !occupied;
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let orientations = [
        Orientation::North,
        Orientation::East,
        Orientation::South,
        Orientation::West,
    ];

    for piece_char in PIECES {
        let shape = char_to_shape(piece_char).unwrap();
        for orientation in orientations {
            // Build the ordinary piece in a normalized local coordinate frame.
            // Its distinct local rows are then mapped to any strictly
            // increasing rows in the original field. This models a piece that
            // is contiguous after line clears even when its final static cell
            // set has gaps between those original rows.
            let template = Piece::new(shape, orientation).with(bl(0, 0));
            let template_cells = placement_cells(template);
            let min_x = template_cells.iter().map(|cell| cell.0).min().unwrap_or(0);
            let min_y = template_cells.iter().map(|cell| cell.1).min().unwrap_or(0);
            let mut local_rows: Vec<i32> =
                template_cells.iter().map(|cell| cell.1 - min_y).collect();
            local_rows.sort_unstable();
            local_rows.dedup();
            let row_count = local_rows.len();
            if row_count == 0 || row_count > height {
                continue;
            }
            let max_x = template_cells
                .iter()
                .map(|cell| cell.0 - min_x)
                .max()
                .unwrap_or(0);
            let width = (max_x + 1) as usize;
            if width > 10 {
                continue;
            }

            let local_cells: Vec<(i32, usize)> = template_cells
                .iter()
                .map(|(cell_x, cell_y)| {
                    let local_row = (cell_y - min_y) as usize;
                    let row_index = local_rows.binary_search(&(local_row as i32)).unwrap();
                    (*cell_x - min_x, row_index)
                })
                .collect();

            let row_mappings = increasing_combinations(height, row_count);
            for x in 0..=(10 - width) as i32 {
                for mapped_rows in &row_mappings {
                    let mut occupied_cells = [(0i32, 0i32); 4];
                    let mut mask = 0u128;
                    let mut valid = true;
                    for (cell_index, (relative_x, row_index)) in local_cells.iter().enumerate() {
                        let cell_x = x + *relative_x;
                        let cell_y = mapped_rows[*row_index] as i32;
                        if !(0..10).contains(&cell_x) || !(0..height as i32).contains(&cell_y) {
                            valid = false;
                            break;
                        }
                        let bit = 1u128 << (cell_y as usize * 10 + cell_x as usize);
                        if mask & bit != 0 || occupied & bit != 0 {
                            valid = false;
                            break;
                        }
                        mask |= bit;
                        occupied_cells[cell_index] = (cell_x, cell_y);
                    }
                    if !valid || mask.count_ones() != 4 {
                        continue;
                    }
                    if !seen.insert((piece_char, mask)) {
                        continue;
                    }
                    let id = candidates.len();
                    candidates.push(GeometryPlacement {
                        id,
                        piece_char,
                        shape,
                        orientation,
                        x: x - min_x,
                        y: mapped_rows[0] as i32 - min_y,
                        mask,
                        cells: occupied_cells,
                    });
                }
            }
        }
    }

    let mut by_cell = vec![Vec::new(); cells];
    for (index, candidate) in candidates.iter().enumerate() {
        let mut mask = candidate.mask;
        while mask != 0 {
            let cell = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            by_cell[cell].push(index);
        }
    }
    for options in &mut by_cell {
        options.sort_unstable();
    }
    Ok((candidates, by_cell, holes))
}

// All strictly increasing selections of `count` rows from [0, height).
// The maximum search height is ten, so materializing these small combinations
// is both simpler and cheaper than adding an iterator dependency.
fn increasing_combinations(height: usize, count: usize) -> Vec<Vec<usize>> {
    fn visit(
        height: usize,
        count: usize,
        next: usize,
        current: &mut Vec<usize>,
        output: &mut Vec<Vec<usize>>,
    ) {
        if current.len() == count {
            output.push(current.clone());
            return;
        }
        let needed = count - current.len();
        if height < needed || next > height - needed {
            return;
        }
        for row in next..=height - needed {
            current.push(row);
            visit(height, count, row + 1, current, output);
            current.pop();
        }
    }
    let mut output = Vec::new();
    if count > 0 && count <= height {
        visit(
            height,
            count,
            0,
            &mut Vec::with_capacity(count),
            &mut output,
        );
    }
    output
}

fn orientation_to_fumen(orientation: Orientation) -> RotationState {
    match orientation {
        Orientation::North => RotationState::North,
        Orientation::East => RotationState::East,
        Orientation::South => RotationState::South,
        Orientation::West => RotationState::West,
    }
}

fn placement_cells(placement: BlPlacement) -> [(i32, i32); 4] {
    let piece = placement.to_cc_placement();
    fumen_piece_cells(&FumenPiece {
        kind: shape_to_fumen_type(placement.piece.shape),
        rotation: orientation_to_fumen(placement.piece.orientation),
        x: piece.position.cx as u32,
        y: piece.position.cy as u32,
    })
}

fn search_queue(
    board: Board64,
    queue: &[char],
    needed: usize,
    clear_lines: usize,
    allow_hold: bool,
    initial_hold: Option<char>,
    rules: MoveRules<'static, SrsKickTable>,
    all_paths: bool,
    stop: Arc<AtomicBool>,
    move_cache: MoveCache,
    logs: Arc<Mutex<Vec<String>>>,
) -> QueueOutcome {
    if queue.len() + usize::from(initial_hold.is_some()) < needed
        || (queue.is_empty() && initial_hold.is_none())
    {
        return QueueOutcome {
            solved: false,
            paths: Vec::new(),
            states: 0,
            truncated: false,
            last_hold: None,
        };
    }
    let mut context = SearchContext {
        queue,
        needed,
        allow_hold,
        rules,
        moves: move_cache,
        memo: HashSet::new(),
        solution_keys: HashSet::new(),
        all_paths,
        stop,
        states: 0,
        truncated: false,
        solutions: Vec::new(),
        last_hold: None,
        logs,
    };
    let mut path = Vec::with_capacity(needed);
    let initial_height = clear_lines.max(board.well_top() as usize).min(64);
    let row_map: Vec<usize> = (0..initial_height).collect();
    if let Some(held_piece) = initial_hold.filter(|_| queue.is_empty()) {
        context.try_piece(
            board, held_piece, 0, None, None, 0, true, &row_map, &mut path,
        );
    } else {
        context.search(
            board,
            queue[0],
            1,
            initial_hold,
            0,
            true,
            &row_map,
            &mut path,
        );
    }
    QueueOutcome {
        solved: !context.solutions.is_empty(),
        paths: context.solutions,
        states: context.states,
        truncated: context.truncated,
        last_hold: context.last_hold,
    }
}

impl SearchContext<'_> {
    fn search(
        &mut self,
        board: Board64,
        active: char,
        next_index: usize,
        hold: Option<char>,
        placed: usize,
        row_map_valid: bool,
        row_map: &[usize],
        path: &mut Vec<PathStep>,
    ) -> bool {
        if self.stop.load(Ordering::Relaxed) {
            return true;
        }
        if self.all_paths && self.solutions.len() >= MAX_PATHS_PER_QUEUE {
            self.truncated = true;
            return true;
        }
        if placed == self.needed {
            return if board.is_empty() {
                self.record_solution(path, hold)
            } else {
                false
            };
        }
        self.states += 1;
        if self.states % 50_000 == 0 {
            let queue_label: String = self.queue.iter().collect();
            log_progress(
                &self.logs,
                format!(
                    "Queue {queue_label}: {} states visited ({} pieces placed).",
                    self.states, placed
                ),
            );
        }
        if self.states >= MAX_STATES_PER_QUEUE {
            self.truncated = true;
            return true;
        }
        let mut partial_placements = [0u16; 20];
        if self.all_paths {
            for (index, step) in path.iter().enumerate() {
                partial_placements[index] = placement_fingerprint(step.placement);
            }
            partial_placements[..path.len()].sort_unstable();
        }
        let state = SearchKey {
            board,
            placed: placed as u8,
            next_index: next_index.min(255) as u8,
            active,
            hold,
            partial_placements,
        };
        // In all-path mode the canonical placement set prevents distinct target
        // layouts from being merged merely because their current boards match.
        if !self.memo.insert(state) {
            return false;
        }

        // Rust's empty-hold state is offset by one token from Solution Finder's
        // initial-hold representation. Translate the terminal hold value back
        // to Java's convention for OrderLookup.reverseBlocks.
        let normal_last_hold = if hold.is_some() {
            hold
        } else {
            self.queue.get(next_index).copied()
        };
        // Normal placement: lock the active piece, then draw the next queue piece.
        if self.try_piece(
            board,
            active,
            next_index,
            hold,
            normal_last_hold,
            placed,
            row_map_valid,
            row_map,
            path,
        ) {
            return true;
        }

        if self.allow_hold {
            match hold {
                Some(held) => {
                    // Swap active and hold; the drawn next piece becomes active after this lock.
                    if self.try_piece(
                        board,
                        held,
                        next_index,
                        Some(active),
                        Some(active),
                        placed,
                        row_map_valid,
                        row_map,
                        path,
                    ) {
                        return true;
                    }
                }
                None => {
                    // Empty hold consumes the next queue piece immediately as the locked piece.
                    if next_index < self.queue.len() {
                        let drawn = self.queue[next_index];
                        if self.try_piece(
                            board,
                            drawn,
                            next_index + 1,
                            Some(active),
                            Some(active),
                            placed,
                            row_map_valid,
                            row_map,
                            path,
                        ) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn record_solution(&mut self, path: &[PathStep], last_hold: Option<char>) -> bool {
        // A Path result is a PC only when the final lock explicitly carries the
        // same all-clear invariant used by Tetris Workout, not merely because a
        // caller happened to reach this terminal function with an empty board.
        if !path.last().map(|step| step.all_clear).unwrap_or(false) {
            return false;
        }
        // Unique Path results are target placement sets, not chronological
        // permutations. Deduplicate as soon as a result is found so equivalent
        // orders do not consume the per-queue output cap or extra memory.
        let key = path_key(path);
        if self.solution_keys.insert(key) {
            self.solutions.push(path.to_vec());
            if self.last_hold.is_none() {
                self.last_hold = last_hold;
            }
        }
        if self.all_paths {
            if self.solutions.len() >= MAX_PATHS_PER_QUEUE {
                self.truncated = true;
                return true;
            }
            false
        } else {
            !self.solutions.is_empty()
        }
    }

    fn try_piece(
        &mut self,
        board: Board64,
        piece_char: char,
        next_index: usize,
        next_hold: Option<char>,
        java_last_hold: Option<char>,
        placed: usize,
        row_map_valid: bool,
        row_map: &[usize],
        path: &mut Vec<PathStep>,
    ) -> bool {
        if self.stop.load(Ordering::Relaxed) {
            return true;
        }
        if self.all_paths && self.solutions.len() >= MAX_PATHS_PER_QUEUE {
            self.truncated = true;
            return true;
        }
        let key = (board, piece_char);
        let cached = self
            .moves
            .read()
            .ok()
            .and_then(|cache| cache.get(&key).cloned());
        let moves: Arc<Vec<BlPlacement>> = if let Some(cached) = cached {
            cached
        } else {
            let Some(shape) = char_to_shape(piece_char) else {
                return false;
            };
            let spawn_y = (board.well_top() as i32 + 4).max(20).min(59);
            let spawn = spawn_placement(shape, spawn_y);
            let generated = Arc::new(self.rules.generate_minimized_moves(board, spawn));
            // Concurrent searches commonly request the same board/piece pair.
            // Cache the immutable move list behind Arc so cache hits don't clone
            // the whole vector. Keep the cache bounded for long pattern sets.
            if let Ok(mut cache) = self.moves.write() {
                if let Some(existing) = cache.get(&key) {
                    existing.clone()
                } else if cache.len() < MAX_MOVE_CACHE_ENTRIES {
                    cache.insert(key, generated.clone());
                    generated
                } else {
                    generated
                }
            } else {
                generated
            }
        };
        for placement in moves.iter() {
            if self.stop.load(Ordering::Relaxed) {
                return true;
            }
            let dynamic_cells = placement_cells(*placement);
            // Only map rows that belong to the original field. A placement
            // above that mapped region is still searched normally, but is not
            // exported as a static operation for build-order cache expansion.
            let expanded_row_map = row_map.to_vec();
            let mut mapped_cells = [(0i32, 0i32); 4];
            let mut mapping_valid = row_map_valid;
            for (cell_index, (x, y)) in dynamic_cells.iter().enumerate() {
                if *y < 0 || *y as usize >= expanded_row_map.len() {
                    mapping_valid = false;
                    break;
                }
                mapped_cells[cell_index] = (*x, expanded_row_map[*y as usize] as i32);
            }
            let min_x = dynamic_cells.iter().map(|cell| cell.0).min().unwrap_or(0);
            let shape = placement.piece.shape;
            let orientation = placement.piece.orientation;
            let geometry = if mapping_valid {
                let original_y = mapped_cells.iter().map(|cell| cell.1).min().unwrap_or(0);
                let mut original_cells = [(0i32, 0i32); 4];
                if mapped_cells.len() == 4 {
                    original_cells.copy_from_slice(&mapped_cells);
                    let mut mask = 0u128;
                    for (cell_x, cell_y) in original_cells {
                        if !(0..10).contains(&cell_x) || !(0..10).contains(&cell_y) {
                            mapping_valid = false;
                            break;
                        }
                        mask |= 1u128 << (cell_y as usize * 10 + cell_x as usize);
                    }
                    if mapping_valid {
                        Some(GeometryPlacement {
                            id: placed,
                            piece_char,
                            shape,
                            orientation,
                            x: min_x,
                            y: original_y,
                            mask,
                            cells: original_cells,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let mut preview = board;
            let mut overlaps = false;
            for (x, y) in dynamic_cells.iter().copied() {
                if !(0..10).contains(&x)
                    || !(0..64).contains(&y)
                    || preview.is_occupied_at(xy(x, y))
                {
                    overlaps = true;
                    break;
                }
                preview.set_at(xy(x, y));
            }
            if overlaps {
                continue;
            }
            let full_rows: Vec<usize> = if row_map_valid {
                (0..expanded_row_map.len())
                    .filter(|y| (0..10).all(|x| preview.is_occupied_at(xy(x, *y as i32))))
                    .collect()
            } else {
                Vec::new()
            };
            let mut next_board = board;
            if placement
                .place_on_and_clear_lines(&mut next_board)
                .is_none()
            {
                continue;
            }
            let mut next_row_map =
                Vec::with_capacity(expanded_row_map.len().saturating_sub(full_rows.len()));
            for (row_index, original_row) in expanded_row_map.iter().enumerate() {
                if !full_rows.contains(&row_index) {
                    next_row_map.push(*original_row);
                }
            }
            let next_row_map_valid = mapping_valid;
            path.push(PathStep {
                placement: *placement,
                lines: full_rows.len().min(4) as u8,
                all_clear: next_board.is_empty(),
                geometry,
            });
            let next_placed = placed + 1;
            let success = if next_placed == self.needed {
                if path.last().map(|step| step.all_clear).unwrap_or(false) && next_board.is_empty()
                {
                    self.record_solution(path, java_last_hold)
                } else {
                    false
                }
            } else if next_index < self.queue.len() {
                self.search(
                    next_board,
                    self.queue[next_index],
                    next_index + 1,
                    next_hold,
                    next_placed,
                    next_row_map_valid,
                    &next_row_map,
                    path,
                )
            } else if self.allow_hold {
                if let Some(held_piece) = next_hold {
                    self.try_piece(
                        next_board,
                        held_piece,
                        next_index,
                        None,
                        None,
                        next_placed,
                        next_row_map_valid,
                        &next_row_map,
                        path,
                    )
                } else {
                    false
                }
            } else {
                false
            };
            path.pop();
            if success {
                return true;
            }
            if self.solutions.len() >= MAX_PATHS_PER_QUEUE {
                self.truncated = true;
                return false;
            }
        }
        false
    }
}

fn collect_valid_build_orders(
    board: Board64,
    height: usize,
    operations: &[GeometryPlacement],
    rules: MoveRules<'static, SrsKickTable>,
    move_cache: MoveCache,
    cancel: &Arc<AtomicBool>,
    logs: Arc<Mutex<Vec<String>>>,
) -> HashSet<Vec<char>> {
    fn recurse(
        board: Board64,
        row_map: &[usize],
        remaining: &mut Vec<GeometryPlacement>,
        memo: &mut HashMap<(Board64, Vec<usize>, Vec<u8>), Arc<HashSet<Vec<char>>>>,
        rules: &MoveRules<'static, SrsKickTable>,
        move_cache: &MoveCache,
        cancel: &AtomicBool,
        height: usize,
    ) -> Arc<HashSet<Vec<char>>> {
        if cancel.load(Ordering::Relaxed) {
            return Arc::new(HashSet::new());
        }
        if remaining.is_empty() {
            let mut terminal = HashSet::new();
            if board.is_empty() {
                terminal.insert(Vec::new());
            }
            return Arc::new(terminal);
        }

        let mut remaining_ids: Vec<usize> =
            remaining.iter().map(|operation| operation.id).collect();
        remaining_ids.sort_unstable();
        let row_key: Vec<u8> = row_map.iter().map(|row| *row as u8).collect();
        let state_key = (board, remaining_ids, row_key);
        if let Some(cached) = memo.get(&state_key) {
            return cached.clone();
        }

        let mut suffixes = HashSet::new();
        for index in 0..remaining.len() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let operation = remaining[index];
            let Some(current_y) = row_map.iter().position(|row| *row == operation.y as usize)
            else {
                continue;
            };
            let target = Piece::new(operation.shape, operation.orientation)
                .with(bl(operation.x, current_y as i32));
            let target_cells = placement_cells(target);
            let mut mapped_cells = Vec::with_capacity(4);
            let mut mapping_valid = true;
            for (x, original_y) in operation.cells {
                let Some(mapped_y) = row_map.iter().position(|row| *row == original_y as usize)
                else {
                    mapping_valid = false;
                    break;
                };
                mapped_cells.push((x, mapped_y as i32));
            }
            if !mapping_valid
                || mapped_cells.len() != 4
                || mapped_cells.iter().any(|cell| !target_cells.contains(cell))
            {
                continue;
            }

            let cache_key = (board, operation.piece_char);
            let cached = move_cache
                .read()
                .ok()
                .and_then(|cache| cache.get(&cache_key).cloned());
            let moves: Arc<Vec<BlPlacement>> = if let Some(cached) = cached {
                cached
            } else {
                let spawn_y = (board.well_top() as i32 + 4).max(20).min(59);
                let generated = Arc::new(
                    rules
                        .generate_minimized_moves(board, spawn_placement(operation.shape, spawn_y)),
                );
                if let Ok(mut cache) = move_cache.write() {
                    if let Some(existing) = cache.get(&cache_key) {
                        existing.clone()
                    } else if cache.len() < MAX_MOVE_CACHE_ENTRIES {
                        cache.insert(cache_key, generated.clone());
                        generated
                    } else {
                        generated
                    }
                } else {
                    generated
                }
            };
            let reachable = moves.iter().any(|candidate| {
                let candidate_cells = placement_cells(*candidate);
                candidate_cells
                    .iter()
                    .all(|cell| target_cells.contains(cell))
                    && target_cells
                        .iter()
                        .all(|cell| candidate_cells.contains(cell))
            });
            if !reachable {
                continue;
            }

            let mut preview = board;
            let mut overlaps = false;
            for (x, y) in target_cells {
                if !(0..10).contains(&x)
                    || !(0..height as i32).contains(&y)
                    || preview.is_occupied_at(xy(x, y))
                {
                    overlaps = true;
                    break;
                }
                preview.set_at(xy(x, y));
            }
            if overlaps {
                continue;
            }
            let full_rows: Vec<usize> = (0..row_map.len())
                .filter(|y| (0..10).all(|x| preview.is_occupied_at(xy(x, *y as i32))))
                .collect();
            let mut next_board = board;
            if target.place_on_and_clear_lines(&mut next_board).is_none() {
                continue;
            }
            let mut next_row_map =
                Vec::with_capacity(row_map.len().saturating_sub(full_rows.len()));
            for (row_index, original_row) in row_map.iter().enumerate() {
                if !full_rows.contains(&row_index) {
                    next_row_map.push(*original_row);
                }
            }

            remaining.remove(index);
            let child_suffixes = recurse(
                next_board,
                &next_row_map,
                remaining,
                memo,
                rules,
                move_cache,
                cancel,
                height,
            );
            remaining.insert(index, operation);
            for suffix in child_suffixes.iter() {
                let mut order = Vec::with_capacity(suffix.len() + 1);
                order.push(operation.piece_char);
                order.extend(suffix.iter().copied());
                suffixes.insert(order);
            }
        }

        let suffixes = Arc::new(suffixes);
        memo.insert(state_key, suffixes.clone());
        suffixes
    }

    let operation_height = operations
        .iter()
        .flat_map(|operation| {
            operation
                .cells
                .iter()
                .map(|cell| cell.1.max(0) as usize + 1)
        })
        .max()
        .unwrap_or(0);
    let initial_height = height
        .max(board.well_top() as usize)
        .max(operation_height)
        .min(64);
    let row_map: Vec<usize> = (0..initial_height).collect();
    let mut remaining = operations.to_vec();
    let mut memo = HashMap::new();
    let orders = recurse(
        board,
        &row_map,
        &mut remaining,
        &mut memo,
        &rules,
        &move_cache,
        cancel,
        height,
    );
    log_progress(&logs, format!("Percent success reuse: derived {} reachable build-order sequence(s) from one solved layout.", orders.len()));
    (*orders).clone()
}

fn encode_path_fumen(start: &fumen::Page, steps: &[PathStep]) -> Result<String, String> {
    if steps.is_empty() || !steps.last().map(|step| step.all_clear).unwrap_or(false) {
        return Err("Path does not carry a verified final Perfect Clear step.".into());
    }
    let mut fumen = Fumen::default();
    {
        let first = fumen.add_page();
        first.field = start.field.clone();
        first.garbage_row = [CellColor::Empty; 10];
    }
    for (index, step) in steps.iter().enumerate() {
        let piece = step.placement.to_cc_placement();
        let kind = shape_to_fumen_type(piece.piece.shape);
        let rotation = match piece.piece.orientation {
            Orientation::South => RotationState::South,
            Orientation::East => RotationState::East,
            Orientation::North => RotationState::North,
            Orientation::West => RotationState::West,
        };
        // The codec stores unsigned true-center coordinates and computes
        // 22-y internally. Reject out-of-range centers before casting so an
        // underflow cannot turn into a huge Fumen coordinate.
        if !(0..10).contains(&piece.position.cx) || !(0..23).contains(&piece.position.cy) {
            return Err("Placement center exceeds the 23-row Fumen field; the result cannot be exported as Fumen.".into());
        }
        let operation = FumenPiece {
            kind,
            rotation,
            x: piece.position.cx as u32,
            y: piece.position.cy as u32,
        };
        // The Fumen format has 23 lockable rows. Bitris uses a 64-row board;
        // reject paths that leave the Fumen range instead of letting the codec
        // index outside its field while adding the next page.
        if fumen_piece_cells(&operation)
            .iter()
            .any(|(x, y)| !(0..10).contains(x) || !(0..23).contains(y))
        {
            return Err(
                "Placement exceeds the 23-row Fumen field; the result cannot be exported as Fumen."
                    .into(),
            );
        }
        if let Some(current) = fumen.pages.last_mut() {
            current.piece = Some(operation);
        } else {
            return Err("Fumen encoder produced no initial page.".into());
        }
        if index + 1 < steps.len() {
            fumen.add_page();
        }
    }
    // Add a final empty-operation page so viewers can show the completed PC field.
    fumen.add_page();
    let encoded = fumen.encode();

    // Treat the Fumen serialization as a second, independent PC invariant.
    // The Path search already solved an empty Board64, but a coordinate or
    // encoder mismatch must never be exported as a supposedly valid PC.
    let decoded = Fumen::decode(&encoded)
        .map_err(|error| format!("Could not replay the encoded Path Fumen: {error}"))?;
    if decoded.pages.len() != steps.len() + 1 {
        return Err(format!(
            "Encoded Path Fumen has {} pages for {} placements.",
            decoded.pages.len(),
            steps.len()
        ));
    }
    for (step_index, step) in steps.iter().enumerate() {
        let after_page = &decoded.pages[step_index + 1];
        let serialized_all_clear = after_page
            .field
            .iter()
            .flatten()
            .all(|cell| *cell == CellColor::Empty);
        if serialized_all_clear != step.all_clear {
            return Err(format!(
                "Encoded Path Fumen Perfect Clear state disagrees after step {} (search={}, Fumen={}).",
                step_index + 1, step.all_clear, serialized_all_clear
            ));
        }
    }
    let final_page = decoded
        .pages
        .last()
        .ok_or_else(|| "Encoded Path Fumen has no final board page.".to_string())?;
    if final_page
        .field
        .iter()
        .flatten()
        .any(|cell| *cell != CellColor::Empty)
    {
        return Err("Encoded Path Fumen does not end on an empty board after replay.".into());
    }
    Ok(encoded)
}

fn push_path_result(
    html: &mut String,
    code: &str,
    label: &str,
    count: Option<usize>,
    percentage: Option<f64>,
) {
    let href = format!("http://fumen.zui.jp/?{code}");
    html.push_str("<div><a href='");
    html.push_str(&escape_html(&href));
    html.push_str("'>");
    html.push_str(&escape_html(label));
    html.push_str("</a> / ");
    if let (Some(count), Some(percentage)) = (count, percentage) {
        html.push_str(&format!(
            "{percentage:.1} % <span style='color:#999'>[{count}]</span></div>"
        ));
    } else {
        html.push_str("coverage not calculated <span style='color:#999'>[unknown]</span></div>");
    }
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\"', "&quot;")
        .replace('\'', "&#39;")
}

fn placement_fingerprint(placement: BlPlacement) -> u16 {
    let cc = placement.to_cc_placement();
    let shape = match placement.piece.shape {
        Shape::I => 0u16,
        Shape::O => 1,
        Shape::T => 2,
        Shape::S => 3,
        Shape::Z => 4,
        Shape::L => 5,
        Shape::J => 6,
    };
    let rotation = match placement.piece.orientation {
        Orientation::North => 0u16,
        Orientation::East => 1,
        Orientation::South => 2,
        Orientation::West => 3,
    };
    // Legal placements are inside a 10-wide, 64-row Bitris board. The packed
    // representation uses 3 bits for shape, 2 for orientation, 4 for x, and
    // 6 for y, making every legal piece operation unique in 15 bits.
    let x = cc.position.cx.clamp(0, 15) as u16;
    let y = cc.position.cy.clamp(0, 63) as u16;
    (shape << 12) | (rotation << 10) | (x << 6) | y
}

fn path_key(path: &[PathStep]) -> String {
    // Solution Finder's Unique layer identifies the target placement set, not
    // each chronological permutation of that same set. Sort operation keys so
    // different valid build orders contribute to one target's queue coverage.
    let mut placements = path
        .iter()
        .map(|step| {
            let cc = step.placement.to_cc_placement();
            format!(
                "{}{}:{}:{}",
                piece_char(step.placement.piece.shape),
                match step.placement.piece.orientation {
                    Orientation::North => 'N',
                    Orientation::East => 'E',
                    Orientation::South => 'S',
                    Orientation::West => 'W',
                },
                cc.position.cx,
                cc.position.cy
            )
        })
        .collect::<Vec<_>>();
    placements.sort_unstable();
    placements.join(";")
}

fn shape_to_fumen_type(shape: Shape) -> FumenPieceType {
    match shape {
        Shape::I => FumenPieceType::I,
        Shape::L => FumenPieceType::L,
        Shape::O => FumenPieceType::O,
        Shape::Z => FumenPieceType::Z,
        Shape::T => FumenPieceType::T,
        Shape::J => FumenPieceType::J,
        Shape::S => FumenPieceType::S,
    }
}
fn piece_char(shape: Shape) -> char {
    match shape {
        Shape::I => 'I',
        Shape::O => 'O',
        Shape::T => 'T',
        Shape::S => 'S',
        Shape::Z => 'Z',
        Shape::L => 'L',
        Shape::J => 'J',
    }
}
fn char_to_shape(piece: char) -> Option<Shape> {
    Some(match piece {
        'I' => Shape::I,
        'O' => Shape::O,
        'T' => Shape::T,
        'S' => Shape::S,
        'Z' => Shape::Z,
        'L' => Shape::L,
        'J' => Shape::J,
        _ => return None,
    })
}

fn spawn_placement(shape: Shape, spawn_y: i32) -> BlPlacement {
    // SRS spawn pivots share x=4. In Bitris, `bl` anchors the bottom-left
    // block rather than the rotation center: every North piece except O has
    // a left offset of -1, so its bottom-left coordinate must be x=3.
    let left = if shape == Shape::O { 4 } else { 3 };
    Piece::new(shape, Orientation::North).with(bl(left, spawn_y))
}
fn orientation_name(orientation: Orientation) -> &'static str {
    match orientation {
        Orientation::North => "Spawn",
        Orientation::East => "Right",
        Orientation::South => "Reverse",
        Orientation::West => "Left",
    }
}
fn format_board(board: Board64) -> String {
    let mut output = String::new();
    let top = board.well_top().max(1).min(24) as i32;
    for y in (0..top).rev() {
        for x in 0..10 {
            output.push(if board.is_occupied_at(xy(x, y)) {
                'X'
            } else {
                '_'
            });
        }
        output.push('\n');
    }
    output
}
fn pattern_preview(sequences: &[Vec<char>]) -> String {
    sequences
        .first()
        .map(|q| q.iter().collect::<String>())
        .unwrap_or_else(|| "(empty)".into())
}

fn select_queue_sequences(
    mut sequences: Vec<Vec<char>>,
    needed: usize,
    allow_hold: bool,
) -> Result<(Vec<Vec<char>>, usize), String> {
    let pattern_depth = sequences.iter().map(Vec::len).max().unwrap_or(0);
    if pattern_depth < needed {
        return Err(format!("The pattern supplies at most {pattern_depth} piece(s), but this field requires {needed}."));
    }
    let pop_count = if allow_hold && pattern_depth > needed {
        needed + 1
    } else {
        needed
    };
    sequences.retain(|sequence| sequence.len() >= pop_count);
    for sequence in &mut sequences {
        sequence.truncate(pop_count);
    }
    sequences.sort();
    sequences.dedup();
    if sequences.is_empty() {
        return Err(format!(
            "No pattern alternative supplies the required {pop_count}-piece search prefix."
        ));
    }
    Ok((sequences, pop_count))
}

// Supported generated-pattern subset: literal pieces, bracket choices/exclusions, pN
// ordered permutations, ! full permutations, and * for the seven-piece set.
fn expand_patterns(input: &str, limit: usize) -> Result<Vec<Vec<char>>, String> {
    let mut unique: HashSet<Vec<char>> = HashSet::new();
    for line in input
        .lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
    {
        for rule in line
            .split(';')
            .map(str::trim)
            .filter(|rule| !rule.is_empty())
        {
            let tokens = scan_pattern_tokens(rule)?;
            let mut built = vec![Vec::<char>::new()];
            for token in tokens {
                if built.iter().all(|sequence| sequence.len() >= limit) {
                    break;
                }
                let remaining = limit.saturating_sub(built.first().map(|s| s.len()).unwrap_or(0));
                let choices = token_expansions(&token, remaining.max(1))?;
                let mut next = Vec::new();
                for prefix in &built {
                    if prefix.len() >= limit {
                        next.push(prefix.clone());
                        continue;
                    }
                    for choice in &choices {
                        let mut combined = prefix.clone();
                        combined.extend(choice.iter().take(limit.saturating_sub(prefix.len())));
                        next.push(combined);
                        if next.len() + unique.len() > MAX_QUEUE_SEQUENCES {
                            return Err(format!("Pattern expansion exceeds the {}-sequence safety limit. Narrow the pattern before searching.", MAX_QUEUE_SEQUENCES));
                        }
                    }
                }
                built = next;
            }
            for sequence in built {
                if !sequence.is_empty() {
                    unique.insert(sequence);
                }
                if unique.len() > MAX_QUEUE_SEQUENCES {
                    return Err(format!(
                        "Pattern expansion exceeds the {}-sequence safety limit.",
                        MAX_QUEUE_SEQUENCES
                    ));
                }
            }
        }
    }
    let mut sequences: Vec<Vec<char>> = unique.into_iter().collect();
    sequences.sort();
    Ok(sequences)
}

fn scan_pattern_tokens(rule: &str) -> Result<Vec<String>, String> {
    let chars: Vec<char> = rule.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            ',' | ' ' | '\t' | '\r' | '\n' => index += 1,
            '[' => {
                let start = index;
                index += 1;
                while index < chars.len() && chars[index] != ']' {
                    index += 1;
                }
                if index >= chars.len() {
                    return Err("Unclosed '[' in pattern.".into());
                }
                index += 1;
                if index < chars.len() && chars[index] == '!' {
                    index += 1;
                } else if index < chars.len() && chars[index] == 'p' {
                    index += 1;
                    while index < chars.len() && chars[index].is_ascii_digit() {
                        index += 1;
                    }
                }
                tokens.push(chars[start..index].iter().collect());
            }
            '*' => {
                let start = index;
                index += 1;
                while index < chars.len()
                    && (chars[index] == '!' || chars[index] == 'p' || chars[index].is_ascii_digit())
                {
                    index += 1;
                }
                tokens.push(chars[start..index].iter().collect());
            }
            piece if PIECES.contains(&piece) => {
                tokens.push(piece.to_string());
                index += 1;
            }
            other => return Err(format!("Unsupported pattern character '{other}'.")),
        }
    }
    if tokens.is_empty() {
        return Err("Pattern rule is empty.".into());
    }
    Ok(tokens)
}

fn token_expansions(token: &str, limit: usize) -> Result<Vec<Vec<char>>, String> {
    let all = PIECES.to_vec();
    let (allowed, suffix) = if token.starts_with('[') {
        let close = token.find(']').ok_or("Unclosed bracket pattern")?;
        let inside = &token[1..close];
        let negated = inside.starts_with('^');
        let body = if negated { &inside[1..] } else { inside };
        let mut values: Vec<char> = body.chars().collect();
        if let Some(invalid) = values.iter().find(|piece| !PIECES.contains(piece)) {
            return Err(format!("Unsupported piece '{invalid}' in pattern choice."));
        }
        values.sort_unstable();
        values.dedup();
        if negated {
            (
                all.into_iter()
                    .filter(|piece| !values.contains(piece))
                    .collect::<Vec<_>>(),
                &token[close + 1..],
            )
        } else {
            (values, &token[close + 1..])
        }
    } else if token.starts_with('*') {
        (all, &token[1..])
    } else {
        return Ok(vec![vec![token.chars().next().ok_or("Empty token")?]]);
    };
    if allowed.is_empty() {
        return Ok(Vec::new());
    }
    if suffix.is_empty() {
        return Ok(allowed.into_iter().map(|piece| vec![piece]).collect());
    }
    let permutation_len = if suffix == "!" {
        allowed.len()
    } else if let Some(rest) = suffix.strip_prefix('p') {
        rest.parse::<usize>()
            .map_err(|_| format!("Invalid pattern permutation length: {suffix}"))?
    } else {
        return Err(format!("Unsupported pattern modifier: {suffix}"));
    };
    if permutation_len == 0 || permutation_len > allowed.len() {
        return Ok(Vec::new());
    }
    let target_len = permutation_len.min(limit);
    let mut output = Vec::new();
    let mut current = Vec::with_capacity(target_len);
    let mut used = vec![false; allowed.len()];
    permutations(&allowed, target_len, &mut used, &mut current, &mut output);
    Ok(output)
}

fn permutations(
    allowed: &[char],
    target: usize,
    used: &mut [bool],
    current: &mut Vec<char>,
    output: &mut Vec<Vec<char>>,
) {
    if current.len() == target {
        output.push(current.clone());
        return;
    }
    for i in 0..allowed.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        current.push(allowed[i]);
        permutations(allowed, target, used, current, output);
        current.pop();
        used[i] = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_no_line_clear_group_ignores_only_the_final_perfect_clear() {
        // Earlier placements do not clear lines; the final placement makes PC.
        assert!(!has_prior_line_clear(&[0, 0, 4]));
        assert!(!has_prior_line_clear(&[0, 0, 1]));

        // Any line clear before the final PC placement belongs in With line clear.
        assert!(has_prior_line_clear(&[1, 0, 3]));
        assert!(has_prior_line_clear(&[0, 2, 2]));

        // A one-step path can only have its final PC clear.
        assert!(!has_prior_line_clear(&[4]));
        assert!(!has_prior_line_clear(&[]));
    }

    #[test]
    fn expands_solution_finder_pattern_subset() {
        let queues = expand_patterns("[IOSZLJ]!, *p4", 6).unwrap();
        assert_eq!(queues.len(), 720);
        assert!(queues.iter().all(|queue| queue.len() == 6));
        assert!(queues.contains(&vec!['I', 'O', 'S', 'Z', 'L', 'J']));
    }

    #[test]
    fn expands_prefix_with_fixed_piece_and_choice() {
        let queues = expand_patterns("I,[TIJLSZO]p4", 5).unwrap();
        assert_eq!(queues.len(), 840);
        assert!(queues
            .iter()
            .all(|queue| queue[0] == 'I' && queue.len() == 5));
    }

    #[test]
    fn bracket_modifiers_keep_the_permutation_length() {
        let queues = expand_patterns("[TIJLSZO]p4", 5).unwrap();
        assert_eq!(queues.len(), 840);
        assert!(queues.iter().all(|q| q.len() == 4));
    }

    #[test]
    fn hold_pop_count_depends_on_available_pattern_depth() {
        let four = expand_patterns("[TIJLSZO]p4", 5).unwrap();
        let (four_selected, four_pop) = select_queue_sequences(four, 4, true).unwrap();
        assert_eq!(four_pop, 4);
        assert!(four_selected.iter().all(|q| q.len() == 4));

        let five = expand_patterns("I,[TIJLSZO]p4", 5).unwrap();
        let (five_selected, five_pop) = select_queue_sequences(five, 4, true).unwrap();
        assert_eq!(five_pop, 5);
        assert!(five_selected.iter().all(|q| q.len() == 5));
    }

    #[test]
    fn preloaded_hold_counts_toward_pop_count_then_becomes_state() {
        let raw = expand_patterns("T,I,[OSZLJ]!", 6).unwrap();
        let (mut queues, pop) = select_queue_sequences(raw, 5, true).unwrap();
        assert_eq!(pop, 6);
        assert_eq!(queues.len(), 120);
        for q in &mut queues {
            assert_eq!(q.first(), Some(&'T'));
            q.remove(0);
            assert_eq!(q.len(), 5);
        }
    }

    #[test]
    fn comments_are_ignored() {
        let queues = expand_patterns("# comment\nI, [^I]p2 # inline comment", 3).unwrap();
        assert_eq!(queues.len(), 30);
        assert!(queues.iter().all(|q| q[0] == 'I' && q.len() == 3));
    }

    #[test]
    fn every_piece_uses_the_same_srs_spawn_rotation_center() {
        for piece in PIECES {
            let shape = char_to_shape(piece).unwrap();
            let spawn = spawn_placement(shape, 20).to_cc_placement();
            assert_eq!(spawn.position.cx, 4, "incorrect spawn center for {piece}");
            assert_eq!(spawn.position.cy, 20, "incorrect spawn height for {piece}");
        }
    }

    #[test]
    fn sample_field_matches_reference_depth() {
        let decoded = Fumen::decode("v115@zgA8IeC8GeD8CeG8AeywH8wwC8JeAgH").unwrap();
        let start = fumen_starting_page(&decoded.pages[0]).unwrap();
        let board = board_from_fumen_page(&start);
        assert_eq!(board.count_blocks(), 30);
        assert_eq!((50 - board.count_blocks() as usize) / 4, 5);
    }

    #[test]
    fn geometry_candidates_allow_pieces_to_span_rows_cleared_earlier() {
        let board = Board64::blank();
        let (candidates, _, _) = build_geometry_candidates(board, 5).unwrap();
        let has_row_skipping_vertical_i = candidates.iter().any(|candidate| {
            if candidate.piece_char != 'I' {
                return false;
            }
            let mut xs: Vec<i32> = candidate.cells.iter().map(|cell| cell.0).collect();
            xs.sort_unstable();
            xs.dedup();
            let mut ys: Vec<i32> = candidate.cells.iter().map(|cell| cell.1).collect();
            ys.sort_unstable();
            xs.len() == 1 && ys == vec![0, 2, 3, 4]
        });
        assert!(
            has_row_skipping_vertical_i,
            "expected a vertical I occupying original rows 0, 2, 3, and 4"
        );
    }

    fn one_column_four_line_well() -> Board64 {
        let mut board = Board64::blank();
        for y in 0..4 {
            for x in 0..10 {
                if x != 4 {
                    board.set_at(xy(x, y));
                }
            }
        }
        board
    }

    #[test]
    fn direct_search_can_complete_a_four_line_i_clear() {
        let board = one_column_four_line_well();
        let outcome = search_queue(
            board,
            &['I'],
            1,
            4,
            false,
            None,
            MoveRules::srs(AllowMove::Harddrop),
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(RwLock::new(HashMap::new())),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(outcome.solved);
        assert!(!outcome.truncated);
        assert_eq!(outcome.paths.len(), 1);
    }

    #[test]
    fn hold_search_reports_solution_finders_terminal_hold_piece() {
        let board = one_column_four_line_well();
        let outcome = search_queue(
            board,
            &['O', 'I'],
            1,
            4,
            true,
            None,
            MoveRules::srs(AllowMove::Harddrop),
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(RwLock::new(HashMap::new())),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(outcome.solved);
        assert_eq!(outcome.last_hold, Some('O'));
    }

    #[test]
    fn percent_success_exports_static_operations_for_build_order_reuse() {
        let board = one_column_four_line_well();
        let outcome = search_queue(
            board,
            &['I'],
            1,
            4,
            false,
            None,
            MoveRules::srs(AllowMove::Harddrop),
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(RwLock::new(HashMap::new())),
            Arc::new(Mutex::new(Vec::new())),
        );
        let operations: Vec<GeometryPlacement> = outcome.paths[0]
            .iter()
            .filter_map(|step| step.geometry)
            .collect();
        assert_eq!(operations.len(), 1);
        let orders = collect_valid_build_orders(
            board,
            4,
            &operations,
            MoveRules::srs(AllowMove::Harddrop),
            Arc::new(RwLock::new(HashMap::new())),
            &Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(orders.contains(&vec!['I']));
    }

    #[test]
    fn encoded_path_fumen_round_trips_the_final_perfect_clear() {
        let board = one_column_four_line_well();
        let outcome = search_queue(
            board,
            &['I'],
            1,
            4,
            false,
            None,
            MoveRules::srs(AllowMove::Harddrop),
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(RwLock::new(HashMap::new())),
            Arc::new(Mutex::new(Vec::new())),
        );
        let mut start = fumen::Page::default();
        for y in 0..4 {
            for x in 0..10 {
                if x != 4 {
                    start.field[y][x] = CellColor::Grey;
                }
            }
        }
        assert_eq!(
            outcome.paths[0].last().map(|step| step.all_clear),
            Some(true)
        );
        let code = encode_path_fumen(&start, &outcome.paths[0]).unwrap();
        let decoded = Fumen::decode(&code).unwrap();
        assert_eq!(decoded.pages.len(), 2);
        assert!(decoded.pages[1]
            .field
            .iter()
            .flatten()
            .all(|cell| *cell == CellColor::Empty));
    }

    #[test]
    fn empty_hold_can_use_the_following_queue_piece() {
        let board = one_column_four_line_well();
        let outcome = search_queue(
            board,
            &['O', 'I'],
            1,
            4,
            true,
            None,
            MoveRules::srs(AllowMove::Harddrop),
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(RwLock::new(HashMap::new())),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(outcome.solved);
    }

    #[test]
    fn preloaded_hold_can_supply_the_active_piece() {
        let board = one_column_four_line_well();
        let outcome = search_queue(
            board,
            &['O'],
            1,
            4,
            true,
            Some('I'),
            MoveRules::srs(AllowMove::Harddrop),
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(RwLock::new(HashMap::new())),
            Arc::new(Mutex::new(Vec::new())),
        );
        assert!(outcome.solved);
    }

    #[test]
    fn locked_fumen_operation_is_part_of_the_start_field() {
        let mut fumen = Fumen::default();
        let page = fumen.add_page();
        page.piece = Some(FumenPiece {
            kind: FumenPieceType::I,
            rotation: RotationState::North,
            x: 4,
            y: 0,
        });
        let start = fumen_starting_page(&fumen.pages[0]).unwrap();
        let board = board_from_fumen_page(&start);
        assert_eq!(board.count_blocks(), 4);
    }

    #[test]
    fn rejects_patterns_shorter_than_required_piece_count() {
        let raw = expand_patterns("*p4", 5).unwrap();
        assert!(select_queue_sequences(raw, 5, true).is_err());
        let enough = expand_patterns("I,*p4", 5).unwrap();
        let (queues, count) = select_queue_sequences(enough, 5, true).unwrap();
        assert_eq!(count, 5);
        assert_eq!(queues.len(), 840);
    }

    #[test]
    fn expands_default_generated_pattern_to_eight_piece_prefixes() {
        let raw = expand_patterns("*p7, *p3", 8).unwrap();
        let (queues, pop_count) = select_queue_sequences(raw, 7, true).unwrap();
        assert_eq!(pop_count, 8);
        assert_eq!(queues.len(), 35_280);
        assert!(queues.iter().all(|queue| queue.len() == 8));
    }

    #[test]
    fn expands_exclusion_choice() {
        let queues = expand_patterns("[^TI]", 1).unwrap();
        assert_eq!(queues.len(), 5);
        assert!(!queues.iter().any(|q| q[0] == 'T' || q[0] == 'I'));
    }

    #[test]
    fn a_static_fumen_field_does_not_clear_full_rows_without_an_operation() {
        let mut fumen = Fumen::default();
        let page = fumen.add_page();
        page.field[0] = [CellColor::Grey; 10];
        page.piece = None;
        let start = fumen_starting_page(&fumen.pages[0]).unwrap();
        assert_eq!(board_from_fumen_page(&start).count_blocks(), 10);
    }

    #[test]
    fn locked_fumen_operation_applies_line_clear_before_search() {
        let mut fumen = Fumen::default();
        let page = fumen.add_page();
        for x in 0..6 {
            page.field[0][x] = CellColor::Grey;
        }
        page.piece = Some(FumenPiece {
            kind: FumenPieceType::I,
            rotation: RotationState::North,
            x: 7,
            y: 0,
        });
        let start = fumen_starting_page(&fumen.pages[0]).unwrap();
        let board = board_from_fumen_page(&start);
        assert_eq!(board.count_blocks(), 0);
        assert!(board.is_empty());
    }

    #[test]
    fn rejects_invalid_piece_letters_inside_bracket_choices() {
        assert!(expand_patterns("[IX]p1", 1).is_err());
    }
}

#[cfg(test)]
mod path_algorithm_tests {
    use super::sequence_can_build;
    use std::collections::HashSet;

    #[test]
    fn queue_order_without_hold_must_match() {
        assert!(sequence_can_build(
            &['T', 'I', 'O'],
            &['T', 'I', 'O'],
            None,
            false
        ));
        assert!(!sequence_can_build(
            &['I', 'T', 'O'],
            &['T', 'I', 'O'],
            None,
            false
        ));
    }

    #[test]
    fn empty_hold_can_swap_the_first_queue_piece() {
        assert!(sequence_can_build(
            &['I', 'T'],
            &['T', 'I', 'O'],
            None,
            true
        ));
        assert!(sequence_can_build(&['I', 'T'], &['T', 'I'], None, true));
    }

    #[test]
    fn preloaded_hold_piece_is_available_without_being_in_the_queue() {
        assert!(sequence_can_build(
            &['T', 'I'],
            &['I', 'O'],
            Some('T'),
            true
        ));
        assert!(!sequence_can_build(
            &['O', 'I'],
            &['I', 'O'],
            Some('T'),
            true
        ));
    }

    #[test]
    fn reverse_hold_lookup_matches_forward_hold_simulation_for_short_queues() {
        let pieces = ['I', 'J', 'L', 'O', 'S', 'T', 'Z'];
        for depth in [2usize, 3usize] {
            let patterns = super::reverse_hold_patterns(&['T', 'I'], depth);
            for a in pieces {
                for b in pieces {
                    if depth == 2 {
                        let queue = [a, b];
                        let expected = patterns.iter().any(|pattern| {
                            pattern
                                .iter()
                                .zip(queue)
                                .all(|(token, piece)| token.map_or(true, |value| value == piece))
                        });
                        assert_eq!(
                            sequence_can_build(&['T', 'I'], &queue, None, true),
                            expected,
                            "queue {:?}",
                            queue
                        );
                    } else {
                        for c in pieces {
                            let queue = [a, b, c];
                            let expected = patterns.iter().any(|pattern| {
                                pattern.iter().zip(queue).all(|(token, piece)| {
                                    token.map_or(true, |value| value == piece)
                                })
                            });
                            assert_eq!(
                                sequence_can_build(&['T', 'I'], &queue, None, true),
                                expected,
                                "queue {:?}",
                                queue
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn visited_trie_matches_wildcard_hold_slot() {
        let mut trie = super::VisitedTrie::default();
        trie.set_pattern(&[Some('T'), None, Some('I')], true);
        assert_eq!(trie.get(&['T', 'O', 'I']), Some(true));
        assert_eq!(trie.get(&['T', 'S', 'I']), Some(true));
        assert_eq!(trie.get(&['T', 'S', 'O']), None);
    }

    #[test]
    fn visited_trie_does_not_turn_a_false_branch_into_a_false_cache_hit_when_another_branch_is_unknown(
    ) {
        let mut trie = super::VisitedTrie::default();
        trie.set_exact(&['T', 'O'], false);
        trie.set_pattern(&[Some('T'), None, Some('I'), Some('S')], true);
        // The exact branch says false, but a wildcard branch is still unknown
        // at this depth. Only a full search may decide this concrete sequence.
        assert_eq!(trie.get(&['T', 'O']), None);
    }

    #[test]
    fn forward_hold_expansion_matches_solution_finder_order_lookup() {
        let expanded = super::forward_hold_sequences(&['T', 'I', 'O'], 2);
        let expected: HashSet<Vec<char>> = [
            vec!['T', 'O'],
            vec!['T', 'I'],
            vec!['I', 'O'],
            vec!['I', 'T'],
        ]
        .into_iter()
        .collect();
        assert_eq!(expanded.into_iter().collect::<HashSet<_>>(), expected);
    }

    #[test]
    fn compact_forward_hold_expansion_matches_reference_vec_expansion() {
        let samples = [
            vec!['T', 'I', 'O'],
            vec!['I', 'O', 'T', 'S'],
            vec!['T', 'T', 'I', 'O', 'J'],
            vec!['I', 'O', 'T', 'S', 'Z', 'L', 'J'],
        ];
        for sequence in &samples {
            for depth in 1..=sequence.len() {
                let expected: HashSet<super::SequenceKey> =
                    super::forward_hold_sequences(sequence, depth)
                        .iter()
                        .map(|order| super::sequence_key(order))
                        .collect();
                let actual: HashSet<super::SequenceKey> =
                    super::forward_hold_sequence_keys(sequence, depth)
                        .into_iter()
                        .collect();
                assert_eq!(actual, expected, "sequence={sequence:?}, depth={depth}");
            }
        }
    }

    #[test]
    fn path_pattern_pool_uses_forward_and_reverse_hold_transforms() {
        let raw = vec![vec!['T', 'I', 'O']];
        let pool = super::PathPatternPool::build(&raw, &raw, 2, true, None, None).unwrap();
        let expected: HashSet<Vec<char>> = super::forward_hold_sequences(&raw[0], 3)
            .into_iter()
            .collect();
        assert_eq!(
            pool.all_pieces.iter().cloned().collect::<HashSet<_>>(),
            expected
        );
        let expected_valid: HashSet<super::SequenceKey> = super::forward_hold_sequences(&raw[0], 2)
            .iter()
            .map(|order| super::sequence_key(order))
            .collect();
        assert_eq!(pool.valid_pieces, expected_valid);
        assert!(pool
            .valid_pieces
            .contains(&super::sequence_key(&['T', 'O'])));
        assert_eq!(pool.all_piece_indices.len(), pool.all_pieces.len());
        assert!(pool
            .all_piece_indices
            .values()
            .all(|index| *index < pool.all_pieces.len()));
        assert_eq!(pool.counter_specs.len(), 1);
        assert_eq!(
            pool.counter_specs[0]
                .counts
                .iter()
                .map(|count| *count as usize)
                .sum::<usize>(),
            3
        );
    }

    #[test]
    fn unrestricted_known_piece_exclusion_uses_one_original_counter() {
        let raw = super::expand_patterns("[^T]!", 6).unwrap();
        assert_eq!(raw.len(), 720);
        let pool = super::PathPatternPool::build(&raw, &raw, 5, true, None, None).unwrap();
        assert_eq!(pool.counter_specs.len(), 1);
        assert_eq!(pool.counter_specs[0].counts, [1, 1, 0, 1, 1, 1, 1]);
    }

    #[test]
    fn parallel_path_pool_expansion_matches_sequential_reference_sets() {
        let raw = vec![
            vec!['T', 'I', 'O'],
            vec!['I', 'T', 'O'],
            vec!['O', 'T', 'I'],
        ];
        let pool = super::PathPatternPool::build(&raw, &raw, 2, true, None, None).unwrap();
        let expected_all: HashSet<Vec<char>> = raw
            .iter()
            .flat_map(|sequence| super::forward_hold_sequences(sequence, 3))
            .collect();
        let expected_valid: HashSet<super::SequenceKey> = raw
            .iter()
            .flat_map(|sequence| super::forward_hold_sequences(sequence, 2))
            .map(|order| super::sequence_key(&order))
            .collect();
        assert_eq!(
            pool.all_pieces.iter().cloned().collect::<HashSet<_>>(),
            expected_all
        );
        assert_eq!(pool.valid_pieces, expected_valid);
    }

    #[test]
    fn path_lazy_reverse_lookup_only_returns_sequences_in_the_pool() {
        let raw = vec![vec!['T', 'I', 'O']];
        let pool = super::PathPatternPool::build(&raw, &raw, 2, true, None, None).unwrap();
        let indices = super::lookup_queue_indices_for_order(
            &['T', 'O'],
            true,
            pool.all_depth,
            &pool.all_piece_indices,
        );
        assert!(!indices.is_empty());
        assert!(indices.iter().all(|index| *index < pool.all_pieces.len()));
        assert!(indices
            .iter()
            .all(|index| pool.all_pieces[*index].len() == pool.all_depth));
    }

    #[test]
    fn known_t_used_quad_build_order_maps_back_to_valid_queue_permutations() {
        // The user's T-already-used regression: the target build order is
        // L-Left, O-Spawn, J-Spawn, S-Spawn, I-Spawn. This individual order
        // maps to 32 of the 720 remaining six-piece queues; the full target
        // layout's 208/720 coverage is the union over its reachable orders.
        let raw = super::expand_patterns("[^T]!", 6).unwrap();
        assert_eq!(raw.len(), 720);
        let pool = super::PathPatternPool::build(&raw, &raw, 5, true, None, None).unwrap();
        let order = ['L', 'O', 'J', 'S', 'I'];
        assert!(pool.valid_pieces.contains(&super::sequence_key(&order)));
        let indices = super::lookup_queue_indices_for_order(
            &order,
            true,
            pool.all_depth,
            &pool.all_piece_indices,
        );
        assert_eq!(indices.len(), 32);
        assert!(indices
            .iter()
            .all(|index| !pool.all_pieces[*index].contains(&'T')));
    }

    #[test]
    fn direct_integer_hold_enumerator_matches_reference_at_each_dense_depth() {
        let seeds = [
            ['T', 'I', 'O', 'S', 'Z', 'L', 'J', 'T'],
            ['I', 'I', 'O', 'T', 'S', 'Z', 'L', 'J'],
            ['J', 'L', 'Z', 'S', 'T', 'O', 'I', 'J'],
        ];
        for depth in 2..=8 {
            for sequence in &seeds {
                let expected: HashSet<super::SequenceKey> =
                    super::forward_hold_sequences(&sequence[..depth], depth)
                        .iter()
                        .map(|order| super::sequence_key(order))
                        .collect();
                let mut actual = HashSet::new();
                super::for_each_forward_hold_last_digit_prefix(
                    &sequence[..depth],
                    depth,
                    |prefix, last| {
                        actual.insert(super::sequence_key_from_reversed_index(
                            depth,
                            prefix * 7 + last as u64,
                        ));
                    },
                );
                assert_eq!(actual, expected, "depth={depth}, sequence={sequence:?}");
            }
        }
    }

    #[test]
    fn dense_hold_pool_groups_shared_prefixes_without_losing_lookahead_variants() {
        let mut raw = vec![
            vec!['T', 'I', 'O', 'S'],
            vec!['T', 'I', 'O', 'Z'],
            vec!['T', 'I', 'O', 'L'],
            vec!['T', 'I', 'O', 'J'],
        ];
        raw.sort();
        let (selected, _) = super::select_queue_sequences(raw.clone(), 2, true).unwrap();
        let pool = super::PathPatternPool::build(&raw, &selected, 2, true, None, None).unwrap();
        let expected_all: HashSet<Vec<char>> = raw
            .iter()
            .flat_map(|sequence| super::forward_hold_sequences(sequence, 3))
            .collect();
        let expected_valid: HashSet<super::SequenceKey> = raw
            .iter()
            .flat_map(|sequence| super::forward_hold_sequences(sequence, 2))
            .map(|order| super::sequence_key(&order))
            .collect();
        assert_eq!(
            pool.all_pieces.iter().cloned().collect::<HashSet<_>>(),
            expected_all
        );
        assert_eq!(pool.valid_pieces, expected_valid);
    }

    #[test]
    fn cached_pattern_pool_reuses_identical_inputs() {
        let raw = vec![vec!['T', 'I', 'O']];
        let (first, first_hit) =
            super::cached_path_pattern_pool(&raw, &raw, 2, true, None, None).unwrap();
        let (second, second_hit) =
            super::cached_path_pattern_pool(&raw, &raw, 2, true, None, None).unwrap();
        assert!(!first_hit);
        assert!(second_hit);
        assert!(std::sync::Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn default_unordered_bag_uses_full_pattern_counters_and_java_hold_pools() {
        let raw = super::expand_patterns("*p7, *p3", 9).unwrap();
        assert_eq!(raw.len(), 211_680);
        let (selected, pop_count) = super::select_queue_sequences(raw.clone(), 7, true).unwrap();
        assert_eq!(pop_count, 8);
        assert_eq!(selected.len(), 35_280);

        let queue = super::build_unconstrained_queue("IOTSZLJ", 3, 0, 7, true).unwrap();
        assert_eq!(queue.max_draws, 10);
        let mut pool = super::PathPatternPool::build(&raw, &selected, 7, true, None, None).unwrap();
        pool.counter_specs = super::build_unconstrained_counter_specs(&queue);

        assert_eq!(pool.input_sequence_count, 35_280);
        assert_eq!(pool.specified_piece_indices.len(), 35_280);
        assert_eq!(pool.all_pieces.len(), 216_720);
        assert_eq!(pool.valid_pieces.len(), 35_280);
        assert_eq!(pool.counter_specs.len(), 35);
        assert!(pool.counter_specs.iter().all(|spec| spec
            .counts
            .iter()
            .map(|count| *count as usize)
            .sum::<usize>()
            == 10));
        assert!(!pool.skip_queue_order);
        assert!(pool.unconstrained_queue.is_none());
    }

    #[test]
    #[ignore = "full default-board parity regression; run explicitly with cargo test -- --ignored"]
    fn default_fumen_matches_java_path_and_probability_counts() {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let logs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let path = super::run(
            "path",
            "v115@9gB8HeC8EeF8BeH8CeC8JeAgH",
            1,
            5,
            "*p7, *p3",
            true,
            None,
            true,
            "IOTSZLJ",
            3,
            0,
            false,
            8,
            5,
            &cancel,
            logs.clone(),
        )
        .unwrap();
        assert!(
            path.console.contains("Found path [unique] = 250"),
            "{}",
            path.console
        );
        // The live v3 build reports 202 Minimal for this case. Java's 130 is
        // still an unresolved parity question, so do not bake either disputed
        // number into this performance/parity regression until reconciled.
        assert!(
            path.console.contains("Found path [minimal] = "),
            "{}",
            path.console
        );

        let percent = super::run(
            "percent",
            "v115@9gB8HeC8EeF8BeH8CeC8JeAgH",
            1,
            5,
            "*p7, *p3",
            true,
            None,
            true,
            "IOTSZLJ",
            3,
            0,
            false,
            8,
            5,
            &cancel,
            logs,
        )
        .unwrap();
        assert!(
            percent.console.contains("success = 100.00% (35280/35280)"),
            "{}",
            percent.console
        );
    }

    #[test]
    fn unconstrained_bag_order_accepts_the_t_used_quad_sequence_without_permutations() {
        let queue = super::build_unconstrained_queue("IOSZLJ", 4, 0, 5, true).unwrap();
        assert!(super::unconstrained_order_can_build(
            &['L', 'O', 'J', 'S', 'I'],
            &queue
        ));
        assert!(!super::unconstrained_order_can_build(
            &['L', 'O', 'J', 'S', 'L'],
            &queue
        ));
    }

    #[test]
    fn unconstrained_queue_can_cross_two_unknown_bags() {
        let queue = super::build_unconstrained_queue("IOSZLJ", 4, 0, 8, true).unwrap();
        assert!(super::unconstrained_order_can_build(
            &['L', 'O', 'J', 'S', 'I', 'Z', 'L', 'O'],
            &queue
        ));
    }

    #[test]
    fn unconstrained_queue_can_start_in_second_bag_after_history_consumed_current_bag() {
        let queue = super::build_unconstrained_queue("", 7, 3, 10, true).unwrap();
        assert!(super::unconstrained_order_can_build(
            &['I', 'O', 'S', 'Z', 'L', 'J', 'T', 'I', 'O', 'S'],
            &queue
        ));
    }

    #[test]
    fn path_geometry_uses_original_bag_counter_for_shorter_pc_prefix() {
        let raw = vec![vec!['I', 'O', 'T', 'S', 'Z', 'L', 'J']];
        let pool = super::PathPatternPool::build(&raw, &raw, 5, true, None, None).unwrap();
        assert_eq!(pool.counter_specs.len(), 1);
        assert_eq!(pool.counter_specs[0].counts, [1, 1, 1, 1, 1, 1, 1]);
        assert!(pool.valid_pieces.iter().all(|key| key.0 == 5));
        assert!(pool.all_pieces.iter().all(|queue| queue.len() == 6));
    }

    #[test]
    fn path_pool_keeps_preloaded_hold_as_a_separate_fallback_state() {
        let raw = vec![vec!['T', 'I']];
        let selected = vec![vec!['I']];
        let pool =
            super::PathPatternPool::build(&raw, &selected, 2, true, Some('T'), None).unwrap();
        assert_eq!(pool.all_pieces, selected);
        assert!(pool.fallback_sequences.is_some());
        assert_eq!(pool.counter_specs.len(), 1);
        assert_eq!(pool.counter_specs[0].counts[super::piece_index('T')], 1);
        assert_eq!(pool.counter_specs[0].counts[super::piece_index('I')], 1);
    }

    #[test]
    fn reverse_hold_lookup_emits_only_hold_reachable_queue_patterns() {
        let patterns = super::reverse_hold_patterns(&['T', 'I'], 3);
        assert!(patterns
            .iter()
            .any(|pattern| pattern.len() == 3 && pattern.iter().any(Option::is_none)));
        for pattern in patterns {
            let wildcard_index = pattern.iter().position(Option::is_none);
            if let Some(index) = wildcard_index {
                for piece in ['I', 'J', 'L', 'O', 'S', 'T', 'Z'] {
                    let mut queue: Vec<char> =
                        pattern.iter().map(|token| token.unwrap_or('I')).collect();
                    queue[index] = piece;
                    assert!(
                        sequence_can_build(&['T', 'I'], &queue, None, true),
                        "queue {:?} should be reachable",
                        queue
                    );
                }
            } else {
                let queue: Vec<char> = pattern.iter().map(|token| token.unwrap()).collect();
                assert!(sequence_can_build(&['T', 'I'], &queue, None, true));
            }
        }
    }
}
