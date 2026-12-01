mod solver;

use axum::{
    body::Bytes,
    extract::{Form, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    process,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio::net::TcpListener;
use uuid::Uuid;

const PORT: u16 = 8765;

#[derive(Clone)]
struct AppState {
    app_root: PathBuf,
    data_root: PathBuf,
    profiles_file: PathBuf,
    runs: Arc<Mutex<HashMap<String, RunInfo>>>,
    active: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    logs: Arc<Mutex<Vec<String>>>,
}

#[derive(Clone)]
struct RunInfo {
    output_dir: PathBuf,
    unique_html: PathBuf,
    minimal_html: PathBuf,
    mode: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunForm {
    #[serde(default = "default_path")]
    mode: String,
    #[serde(default)]
    request_id: String,
    #[serde(default)]
    tetfu: String,
    #[serde(default)]
    pattern: String,
    #[serde(default = "default_five")]
    clear_lines: usize,
    #[serde(default = "default_one")]
    page: usize,
    #[serde(default = "default_eight")]
    threads: usize,
    #[serde(default = "default_five")]
    tree_depth: usize,
    #[serde(default = "default_hold")]
    hold: String,
    #[serde(default)]
    initial_hold: String,
    #[serde(default)]
    skip_queue_order: bool,
    #[serde(default)]
    first_bag_pieces: String,
    #[serde(default)]
    second_bag_count: usize,
    #[serde(default)]
    third_bag_count: usize,
    #[serde(default = "default_hard")]
    drop: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelForm {
    #[serde(default)]
    request_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutputQuery {
    #[serde(default)]
    run_id: String,
    #[serde(default = "default_unique")]
    kind: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenOutputForm {
    #[serde(default)]
    run_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunResponse {
    run_id: String,
    request_id: String,
    cancelled: bool,
    mode: String,
    console: String,
    command: String,
    exit_code: i32,
    elapsed_ms: u128,
    output_folder: String,
    unique_available: bool,
    minimal_available: bool,
}

fn default_path() -> String { "path".into() }
fn default_unique() -> String { "unique".into() }
fn default_five() -> usize { 5 }
fn default_one() -> usize { 1 }
fn default_eight() -> usize { 8 }
fn default_hold() -> String { "use".into() }
fn default_hard() -> String { "hard".into() }

fn app_root() -> PathBuf {
    if let Ok(value) = std::env::var("PCFINDER_HOME") {
        let path = PathBuf::from(value);
        if path.join("index.html").is_file() { return path; }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors() {
            if ancestor.join("index.html").is_file() { return ancestor.to_path_buf(); }
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("index.html").is_file() { return cwd; }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap_or(Path::new(".")).to_path_buf()
}

fn data_root() -> PathBuf {
    let path = ProjectDirs::from("org", "PCFinder", "PC Finder")
        .map(|dirs| dirs.data_dir().to_path_buf())
        .unwrap_or_else(|| app_root().join(".pcfinder-data"));
    let _ = std::fs::create_dir_all(&path);
    path
}

#[tokio::main]
async fn main() {
    let root = app_root();
    let data = data_root();
    let _ = std::fs::create_dir_all(data.join("output").join("PCFinder"));
    let _ = std::fs::create_dir_all(data.join("input"));
    let profiles_file = data.join("board-profiles.json");
    // Migrate profiles saved by the Java wrapper on first Rust-backend launch.
    if !profiles_file.exists() {
        let legacy_profiles = root.join("board-profiles.json");
        if legacy_profiles.is_file() { let _ = std::fs::copy(legacy_profiles, &profiles_file); }
    }
    let state = AppState {
        app_root: root,
        profiles_file,
        data_root: data,
        runs: Arc::new(Mutex::new(HashMap::new())),
        active: Arc::new(Mutex::new(HashMap::new())),
        logs: Arc::new(Mutex::new(Vec::new())),
    };
    push_log(&state.logs, format!("PC Finder Rust backend logging-v1 started (PID {}). Data directory: {}", process::id(), state.data_root.display()));

    let app = Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/api/config", get(config))
        .route("/api/logs", get(backend_logs))
        .route("/api/profiles", get(profiles_get).post(profiles_save))
        .route("/api/setup", post(setup))
        .route("/api/run", post(run_solver))
        .route("/api/cancel", post(cancel_run))
        .route("/api/output", get(output_html))
        .route("/api/open-output", post(open_output))
        .with_state(state.clone());

    let address = SocketAddr::from(([127, 0, 0, 1], PORT));
    let listener = match TcpListener::bind(address).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("Could not bind to http://127.0.0.1:{PORT}: {error}");
            process::exit(1);
        }
    };
    let url = format!("http://127.0.0.1:{PORT}/");
    println!("PC Finder Rust backend ready at {url}");
    println!("Data directory: {}", state.data_root.display());
    println!("Keep this process running while using PC Finder. Press Ctrl+C to stop.");
    let open_url = url.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let _ = open::that(open_url);
    });
    if let Err(error) = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await {
        eprintln!("HTTP server error: {error}");
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

async fn index(State(state): State<AppState>) -> impl IntoResponse {
    match tokio::fs::read_to_string(state.app_root.join("index.html")).await {
        Ok(content) => Html(content).into_response(),
        Err(error) => (StatusCode::NOT_FOUND, format!("PC Finder index.html was not found: {error}")).into_response(),
    }
}

fn push_log(logs: &Arc<Mutex<Vec<String>>>, message: impl AsRef<str>) {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let line = format!("[{}.{:03}] {}", elapsed.as_secs(), elapsed.subsec_millis(), message.as_ref());
    if let Ok(mut entries) = logs.lock() {
        entries.push(line);
        if entries.len() > 1000 {
            let excess = entries.len() - 1000;
            entries.drain(0..excess);
        }
    }
}

async fn backend_logs(State(state): State<AppState>) -> Json<Value> {
    let logs = state.logs.lock().map(|entries| entries.clone()).unwrap_or_default();
    let active_runs = state.active.lock().map(|active| active.len()).unwrap_or(0);
    Json(json!({"logs": logs, "activeRuns": active_runs}))
}

async fn config(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "configured": true,
        "workingDirName": "Solver backend",
        "backendVersion": "logging-v1",
        "processId": std::process::id(),
        "workingDir": state.data_root.to_string_lossy()
    }))
}

async fn setup(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "configured": true,
        "workingDir": state.data_root.to_string_lossy(),
        "message": "The Rust solver is built in; no external solver folder is needed."
    }))
}

async fn profiles_get(State(state): State<AppState>) -> impl IntoResponse {
    match tokio::fs::read(&state.profiles_file).await {
        Ok(bytes) if bytes.len() <= 1024 * 1024 => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], bytes).into_response(),
        Ok(_) => (StatusCode::PAYLOAD_TOO_LARGE, "Board profiles file exceeds 1 MB.").into_response(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], br#"{"profiles":[]}"#.to_vec()).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn profiles_save(State(state): State<AppState>, body: Bytes) -> impl IntoResponse {
    if body.len() > 1024 * 1024 {
        return (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({"error":"Board profiles are limited to 1 MB."}))).into_response();
    }
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return (StatusCode::BAD_REQUEST, Json(json!({"error":"Invalid board-profiles JSON."}))).into_response(),
    };
    if !value.get("profiles").map(|v| v.is_array()).unwrap_or(false) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"Invalid board-profiles JSON."}))).into_response();
    }
    let temp = state.profiles_file.with_extension("json.tmp");
    if let Err(error) = tokio::fs::write(&temp, body.to_vec()).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":error.to_string()}))).into_response();
    }
    // Windows does not replace an existing destination with rename(). Keep a
    // backup during the replacement so a failed rename cannot lose profiles.
    let backup = state.profiles_file.with_extension("json.bak");
    let had_previous = tokio::fs::try_exists(&state.profiles_file).await.unwrap_or(false);
    if had_previous {
        let _ = tokio::fs::remove_file(&backup).await;
        if let Err(error) = tokio::fs::rename(&state.profiles_file, &backup).await {
            let _ = tokio::fs::remove_file(&temp).await;
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":error.to_string()}))).into_response();
        }
    }
    if let Err(error) = tokio::fs::rename(&temp, &state.profiles_file).await {
        if had_previous { let _ = tokio::fs::rename(&backup, &state.profiles_file).await; }
        let _ = tokio::fs::remove_file(&temp).await;
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":error.to_string()}))).into_response();
    }
    if had_previous { let _ = tokio::fs::remove_file(&backup).await; }
    (StatusCode::OK, Json(json!({"saved":true}))).into_response()
}

async fn run_solver(State(state): State<AppState>, Form(form): Form<RunForm>) -> impl IntoResponse {
    if form.mode != "path" && form.mode != "percent" {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"Mode must be path or percent."}))).into_response();
    }
    if form.tetfu.trim().is_empty() || !form.tetfu.contains("v115@") {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"Fumen code must be v115@…"}))).into_response();
    }
    if form.pattern.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"Pattern text must not be empty."}))).into_response();
    }
    if !(1..=20).contains(&form.clear_lines) || !(1..=10000).contains(&form.page) || !(1..=64).contains(&form.threads) || !(1..=20).contains(&form.tree_depth) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"One or more numeric solver settings are out of range."}))).into_response();
    }
    if form.hold != "use" && form.hold != "avoid" {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"Hold must be use or avoid."}))).into_response();
    }
    if form.drop != "hard" && form.drop != "soft" {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"Drop must be hard or soft."}))).into_response();
    }
    let hold = form.hold == "use";
    let initial_hold_text = form.initial_hold.trim().to_ascii_uppercase();
    let initial_hold = match initial_hold_text.as_str() {
        "I" | "O" | "T" | "S" | "Z" | "L" | "J" => initial_hold_text.chars().next(),
        "" => None,
        _ => return (StatusCode::BAD_REQUEST, Json(json!({"error":"Initial hold must be one tetromino letter."}))).into_response(),
    };
    if initial_hold.is_some() && !hold {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"A preloaded hold piece requires Hold to be enabled."}))).into_response();
    }

    let request_id = if valid_id(&form.request_id) { form.request_id.clone() } else { Uuid::new_v4().to_string() };
    push_log(&state.logs, format!("Accepted {} request {} (page {}, clear lines {}, hold {}, {} threads).", form.mode, request_id, form.page, form.clear_lines, form.hold, form.threads));
    let run_id = format!("{}_{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(), &Uuid::new_v4().to_string()[..6]);
    let input_dir = state.data_root.join("input");
    let output_dir = state.data_root.join("output").join("PCFinder").join(&run_id);
    if let Err(error) = tokio::fs::create_dir_all(&input_dir).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":error.to_string()}))).into_response();
    }
    if let Err(error) = tokio::fs::create_dir_all(&output_dir).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":error.to_string()}))).into_response();
    }
    let field_path = input_dir.join(format!("{run_id}_field.txt"));
    let pattern_path = input_dir.join(format!("{run_id}_patterns.txt"));
    if let Err(error) = tokio::fs::write(&field_path, format!("{}\n", form.tetfu.trim())).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":error.to_string()}))).into_response();
    }
    if let Err(error) = tokio::fs::write(&pattern_path, format!("{}\n", form.pattern.trim())).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":error.to_string()}))).into_response();
    }

    let cancelled = Arc::new(AtomicBool::new(false));
    if let Ok(mut active) = state.active.lock() { active.insert(request_id.clone(), cancelled.clone()); }
    let started = Instant::now();
    let fumen = form.tetfu.clone();
    let pattern = form.pattern.clone();
    let mode = form.mode.clone();
    let hard_drop = form.drop == "hard";
    let skip_queue_order = form.skip_queue_order;
    let first_bag_pieces = form.first_bag_pieces.trim().to_ascii_uppercase();
    let second_bag_count = form.second_bag_count;
    let third_bag_count = form.third_bag_count;
    let clear_lines = form.clear_lines;
    let page = form.page;
    let threads = form.threads;
    let tree_depth = form.tree_depth;
    let token = cancelled.clone();
    // Keep `mode` available below for output handling and run metadata.
    let solve_mode = mode.clone();
    push_log(&state.logs, format!("Starting {} solver task {}. Fumen chars={}, pattern={:?}.", mode, run_id, fumen.len(), pattern));
    let solver_logs = state.logs.clone();
    let solve = tokio::task::spawn_blocking(move || {
        solver::run(&solve_mode, &fumen, page, clear_lines, &pattern, hold, initial_hold, skip_queue_order, &first_bag_pieces, second_bag_count, third_bag_count, hard_drop, threads, tree_depth, &token, solver_logs)
    }).await;
    let elapsed_ms = started.elapsed().as_millis();
    push_log(&state.logs, format!("Solver task {} returned after {} ms.", run_id, elapsed_ms));
    if let Ok(mut active) = state.active.lock() { active.remove(&request_id); }

    let (console, unique_html_content, minimal_html_content, code) = match solve {
        Ok(Ok(result)) => (result.console, result.path_html, result.minimal_html, 0),
        Ok(Err(error)) => { push_log(&state.logs, format!("Solver error in {}: {}", run_id, error)); (format!("Solver error: {error}"), None, None, 2) },
        Err(error) => { push_log(&state.logs, format!("Solver task join error in {}: {}", run_id, error)); (format!("Solver task failed: {error}"), None, None, 3) },
    };
    if let Some(html) = unique_html_content {
        let path = output_dir.join("path_unique.html");
        if let Err(error) = tokio::fs::write(&path, html).await {
            eprintln!("Could not write unique Path HTML: {error}");
        }
    }
    if let Some(html) = minimal_html_content {
        let path = output_dir.join("path_minimal.html");
        if let Err(error) = tokio::fs::write(&path, html).await {
            eprintln!("Could not write minimal Path HTML: {error}");
        }
    }
    if mode == "percent" {
        let _ = tokio::fs::write(output_dir.join("percent-log.txt"), console.as_bytes().to_vec()).await;
    }
    let unique_html = output_dir.join("path_unique.html");
    let minimal_html = output_dir.join("path_minimal.html");
    if let Ok(mut runs) = state.runs.lock() {
        runs.insert(run_id.clone(), RunInfo { output_dir: output_dir.clone(), unique_html: unique_html.clone(), minimal_html: minimal_html.clone(), mode: mode.clone() });
    }
    let was_cancelled = cancelled.load(Ordering::Relaxed);
    push_log(&state.logs, format!("Run {} finished: mode={}, exit_code={}, cancelled={}, output={}", run_id, mode, if was_cancelled { 130 } else { code }, was_cancelled, output_dir.display()));
    let response = RunResponse {
        run_id,
        request_id: request_id.clone(),
        cancelled: was_cancelled,
        mode: mode.clone(),
        console,
        command: format!("Rust backend API · mode={mode} · page={page} · clearLines={clear_lines} · hold={} · drop={} · threads={threads}", if hold {"use"} else {"avoid"}, if hard_drop {"hard"} else {"soft"}),
        exit_code: if was_cancelled { 130 } else { code },
        elapsed_ms,
        output_folder: output_dir.to_string_lossy().to_string(),
        unique_available: mode == "path" && unique_html.is_file(),
        minimal_available: mode == "path" && minimal_html.is_file(),
    };
    (StatusCode::OK, Json(response)).into_response()
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 100 && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

async fn cancel_run(State(state): State<AppState>, Form(form): Form<CancelForm>) -> Json<Value> {
    let found = state.active.lock().ok().and_then(|active| active.get(&form.request_id).cloned());
    if let Some(token) = found {
        token.store(true, Ordering::Relaxed);
        Json(json!({"cancelled":true}))
    } else {
        Json(json!({"cancelled":false}))
    }
}

async fn output_html(State(state): State<AppState>, Query(query): Query<OutputQuery>) -> impl IntoResponse {
    if query.kind != "unique" && query.kind != "minimal" {
        return (StatusCode::BAD_REQUEST, "kind must be unique or minimal").into_response();
    }
    let info = state.runs.lock().ok().and_then(|runs| runs.get(&query.run_id).cloned());
    let Some(info) = info else { return (StatusCode::NOT_FOUND, "Unknown run ID").into_response(); };
    if info.mode != "path" {
        return (StatusCode::NOT_FOUND, "This result layer is not available").into_response();
    }
    let output_path = if query.kind == "minimal" { &info.minimal_html } else { &info.unique_html };
    match tokio::fs::read_to_string(output_path).await {
        Ok(html) => Html(html).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Path result HTML was not generated").into_response(),
    }
}

async fn open_output(State(state): State<AppState>, Form(form): Form<OpenOutputForm>) -> impl IntoResponse {
    let info = state.runs.lock().ok().and_then(|runs| runs.get(&form.run_id).cloned());
    let Some(info) = info else { return (StatusCode::NOT_FOUND, Json(json!({"error":"Unknown run ID"}))).into_response(); };
    match open::that(&info.output_dir) {
        Ok(()) => (StatusCode::OK, Json(json!({"opened":true}))).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":format!("Could not open output folder: {error}")}))).into_response(),
    }
}
