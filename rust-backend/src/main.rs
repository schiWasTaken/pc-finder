mod extended_search;
mod solver;

use axum::{
    body::Bytes,
    extract::{Form, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use directories::{BaseDirs, ProjectDirs};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    process,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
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
    profiles_root: PathBuf,
    profiles_file: PathBuf,
    work_root: PathBuf,
    runs: Arc<Mutex<HashMap<String, RunInfo>>>,
    active: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    logs: Arc<Mutex<Vec<String>>>,
    workout_jobs: Arc<Mutex<HashMap<String, Arc<WorkoutJob>>>>,
}

struct WorkoutJob {
    started: Instant,
    cancelled: Arc<AtomicBool>,
    done: AtomicBool,
    processed: AtomicUsize,
    total: usize,
    nodes: AtomicUsize,
    incomplete: AtomicUsize,
    found_count: AtomicUsize,
    timed_out: AtomicBool,
    stats: Mutex<extended_search::SearchStats>,
    results: Mutex<Vec<extended_search::WorkoutFound>>,
}

impl WorkoutJob {
    fn new(total: usize) -> Self {
        Self {
            started: Instant::now(),
            cancelled: Arc::new(AtomicBool::new(false)),
            done: AtomicBool::new(false),
            processed: AtomicUsize::new(0),
            total,
            nodes: AtomicUsize::new(0),
            incomplete: AtomicUsize::new(0),
            found_count: AtomicUsize::new(0),
            timed_out: AtomicBool::new(false),
            stats: Mutex::new(extended_search::SearchStats {
                total,
                ..Default::default()
            }),
            results: Mutex::new(Vec::new()),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkoutCancelForm {
    #[serde(default)]
    job_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkoutStatusQuery {
    #[serde(default)]
    job_id: String,
    #[serde(default)]
    result_offset: usize,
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

fn default_path() -> String {
    "path".into()
}
fn default_unique() -> String {
    "unique".into()
}
fn default_five() -> usize {
    5
}
fn default_one() -> usize {
    1
}
fn default_eight() -> usize {
    8
}
fn default_hold() -> String {
    "use".into()
}
fn default_hard() -> String {
    "hard".into()
}

fn app_root() -> PathBuf {
    if let Ok(value) = std::env::var("PCFINDER_HOME") {
        let path = PathBuf::from(value);
        if path.join("index.html").is_file() {
            return path;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors() {
            if ancestor.join("index.html").is_file() {
                return ancestor.to_path_buf();
            }
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("index.html").is_file() {
        return cwd;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf()
}

fn profiles_root() -> PathBuf {
    // Keep persistent PC Finder data in a short, predictable directory:
    // Windows: %APPDATA%\pcfinder\data
    // Linux:   $XDG_DATA_HOME/pcfinder/data (or ~/.local/share/pcfinder/data)
    // macOS:   ~/Library/Application Support/pcfinder/data
    let path = BaseDirs::new()
        .map(|dirs| dirs.data_dir().join("pcfinder").join("data"))
        .unwrap_or_else(|| app_root().join(".pcfinder-data"));
    let _ = std::fs::create_dir_all(&path);
    path
}

fn legacy_profiles_root() -> Option<PathBuf> {
    ProjectDirs::from("org", "PCFinder", "PC Finder").map(|dirs| dirs.data_dir().to_path_buf())
}

fn work_root() -> PathBuf {
    // Solver inputs and outputs are transient run artifacts, not application
    // data. Keep each run self-contained under the user's visible temp folder.
    std::env::temp_dir().join("PCFinder").join("runs")
}

#[tokio::main]
async fn main() {
    let root = app_root();
    let profiles = profiles_root();
    let work = work_root();
    let _ = std::fs::create_dir_all(&work);
    let profiles_file = profiles.join("board-profiles.json");
    // Migrate profiles saved by the Java wrapper on first Rust-backend launch.
    if !profiles_file.exists() {
        // Migrate the old per-app data location without deleting the original.
        let legacy_profiles = legacy_profiles_root()
            .map(|dir| dir.join("board-profiles.json"))
            .filter(|path| path.is_file())
            .or_else(|| {
                let path = root.join("board-profiles.json");
                path.is_file().then_some(path)
            });
        if let Some(legacy_profiles) = legacy_profiles {
            let _ = std::fs::copy(legacy_profiles, &profiles_file);
        }
    }
    let state = AppState {
        app_root: root,
        profiles_file,
        profiles_root: profiles,
        work_root: work,
        runs: Arc::new(Mutex::new(HashMap::new())),
        active: Arc::new(Mutex::new(HashMap::new())),
        logs: Arc::new(Mutex::new(Vec::new())),
        workout_jobs: Arc::new(Mutex::new(HashMap::new())),
    };
    push_log(&state.logs, format!("PC Finder Rust backend logging-v1 started (PID {}). Temporary run workspace: {}. Persistent board profiles: {}", process::id(), state.work_root.display(), state.profiles_root.display()));

    let app = Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/api/config", get(config))
        .route("/api/logs", get(backend_logs))
        .route("/api/profiles", get(profiles_get).post(profiles_save))
        .route(
            "/api/vision-calibration",
            get(vision_calibration_get).post(vision_calibration_save),
        )
        .route("/api/setup", post(setup))
        .route("/api/run", post(run_solver))
        .route("/api/cancel", post(cancel_run))
        .route("/api/workout/start", post(workout_start))
        .route("/api/workout/status", get(workout_status))
        .route("/api/workout/cancel", post(workout_cancel))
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
    println!("Temporary run workspace: {}", state.work_root.display());
    println!(
        "Persistent board profiles: {}",
        state.profiles_file.display()
    );
    println!("Keep this process running while using PC Finder. Press Ctrl+C to stop.");
    let open_url = url.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let _ = open::that(open_url);
    });
    if let Err(error) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        eprintln!("HTTP server error: {error}");
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

async fn index(State(state): State<AppState>) -> impl IntoResponse {
    match tokio::fs::read_to_string(state.app_root.join("index.html")).await {
        Ok(content) => Html(content).into_response(),
        Err(error) => (
            StatusCode::NOT_FOUND,
            format!("PC Finder index.html was not found: {error}"),
        )
            .into_response(),
    }
}

fn push_log(logs: &Arc<Mutex<Vec<String>>>, message: impl AsRef<str>) {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let line = format!(
        "[{}.{:03}] {}",
        elapsed.as_secs(),
        elapsed.subsec_millis(),
        message.as_ref()
    );
    if let Ok(mut entries) = logs.lock() {
        entries.push(line);
        if entries.len() > 1000 {
            let excess = entries.len() - 1000;
            entries.drain(0..excess);
        }
    }
}

async fn backend_logs(State(state): State<AppState>) -> Json<Value> {
    let logs = state
        .logs
        .lock()
        .map(|entries| entries.clone())
        .unwrap_or_default();
    let active_runs = state.active.lock().map(|active| active.len()).unwrap_or(0);
    Json(json!({"logs": logs, "activeRuns": active_runs}))
}

async fn config(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "configured": true,
        "workingDirName": "Temporary run workspace",
        "backendVersion": "logging-v1",
        "processId": std::process::id(),
        "workingDir": state.work_root.to_string_lossy()
    }))
}

async fn setup(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "configured": true,
        "workingDir": state.work_root.to_string_lossy(),
        "message": "The Rust solver is built in. Run inputs and outputs are stored together in a temporary folder for each search."
    }))
}

async fn vision_calibration_get(State(state): State<AppState>) -> impl IntoResponse {
    let path = state.profiles_root.join("vision-calibration.json");
    match tokio::fs::read(&path).await {
        Ok(bytes) if bytes.len() <= 64 * 1024 => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            bytes,
        )
            .into_response(),
        Ok(_) => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Vision calibration file exceeds 64 KB.",
        )
            .into_response(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            br#"{"version":1,"colorMap":[],"tolerance":72}"#.to_vec(),
        )
            .into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn vision_calibration_save(State(state): State<AppState>, body: Bytes) -> impl IntoResponse {
    if body.len() > 64 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"error":"Vision calibration is limited to 64 KB."})),
        )
            .into_response();
    }
    let value: Value = match serde_json::from_slice::<Value>(&body) {
        Ok(value) if value.is_object() => value,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"Invalid vision calibration JSON."})),
            )
                .into_response()
        }
    };
    if value.get("version").and_then(Value::as_u64) != Some(1)
        || !value.get("colorMap").map(Value::is_array).unwrap_or(false)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Unsupported vision calibration format."})),
        )
            .into_response();
    }
    let path = state.profiles_root.join("vision-calibration.json");
    let temp = state.profiles_root.join("vision-calibration.json.tmp");
    let backup = state.profiles_root.join("vision-calibration.json.bak");
    if let Err(error) = tokio::fs::write(&temp, body.to_vec()).await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":error.to_string()})),
        )
            .into_response();
    }
    let had_previous = tokio::fs::try_exists(&path).await.unwrap_or(false);
    if had_previous {
        let _ = tokio::fs::remove_file(&backup).await;
        if let Err(error) = tokio::fs::rename(&path, &backup).await {
            let _ = tokio::fs::remove_file(&temp).await;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error":error.to_string()})),
            )
                .into_response();
        }
    }
    if let Err(error) = tokio::fs::rename(&temp, &path).await {
        if had_previous {
            let _ = tokio::fs::rename(&backup, &path).await;
        }
        let _ = tokio::fs::remove_file(&temp).await;
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":error.to_string()})),
        )
            .into_response();
    }
    if had_previous {
        let _ = tokio::fs::remove_file(&backup).await;
    }
    (
        StatusCode::OK,
        Json(json!({"saved":true,"path":path.to_string_lossy()})),
    )
        .into_response()
}

async fn profiles_get(State(state): State<AppState>) -> impl IntoResponse {
    match tokio::fs::read(&state.profiles_file).await {
        Ok(bytes) if bytes.len() <= 1024 * 1024 => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            bytes,
        )
            .into_response(),
        Ok(_) => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Board profiles file exceeds 1 MB.",
        )
            .into_response(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            br#"{"profiles":[]}"#.to_vec(),
        )
            .into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn profiles_save(State(state): State<AppState>, body: Bytes) -> impl IntoResponse {
    if body.len() > 1024 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"error":"Board profiles are limited to 1 MB."})),
        )
            .into_response();
    }
    let value: Value = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => value,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"Invalid board-profiles JSON."})),
            )
                .into_response()
        }
    };
    if !value.get("profiles").map(|v| v.is_array()).unwrap_or(false) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Invalid board-profiles JSON."})),
        )
            .into_response();
    }
    let temp = state.profiles_file.with_extension("json.tmp");
    if let Err(error) = tokio::fs::write(&temp, body.to_vec()).await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":error.to_string()})),
        )
            .into_response();
    }
    // Windows does not replace an existing destination with rename(). Keep a
    // backup during the replacement so a failed rename cannot lose profiles.
    let backup = state.profiles_file.with_extension("json.bak");
    let had_previous = tokio::fs::try_exists(&state.profiles_file)
        .await
        .unwrap_or(false);
    if had_previous {
        let _ = tokio::fs::remove_file(&backup).await;
        if let Err(error) = tokio::fs::rename(&state.profiles_file, &backup).await {
            let _ = tokio::fs::remove_file(&temp).await;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error":error.to_string()})),
            )
                .into_response();
        }
    }
    if let Err(error) = tokio::fs::rename(&temp, &state.profiles_file).await {
        if had_previous {
            let _ = tokio::fs::rename(&backup, &state.profiles_file).await;
        }
        let _ = tokio::fs::remove_file(&temp).await;
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":error.to_string()})),
        )
            .into_response();
    }
    if had_previous {
        let _ = tokio::fs::remove_file(&backup).await;
    }
    (StatusCode::OK, Json(json!({"saved":true}))).into_response()
}

async fn run_solver(State(state): State<AppState>, Form(form): Form<RunForm>) -> impl IntoResponse {
    if form.mode != "path" && form.mode != "percent" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Mode must be path or percent."})),
        )
            .into_response();
    }
    if form.tetfu.trim().is_empty() || !form.tetfu.contains("v115@") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Fumen code must be v115@…"})),
        )
            .into_response();
    }
    if form.pattern.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Pattern text must not be empty."})),
        )
            .into_response();
    }
    if !(1..=20).contains(&form.clear_lines)
        || !(1..=10000).contains(&form.page)
        || !(1..=64).contains(&form.threads)
        || !(1..=20).contains(&form.tree_depth)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"One or more numeric solver settings are out of range."})),
        )
            .into_response();
    }
    if form.hold != "use" && form.hold != "avoid" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Hold must be use or avoid."})),
        )
            .into_response();
    }
    if form.drop != "hard" && form.drop != "soft" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Drop must be hard or soft."})),
        )
            .into_response();
    }
    let hold = form.hold == "use";
    let initial_hold_text = form.initial_hold.trim().to_ascii_uppercase();
    let initial_hold = match initial_hold_text.as_str() {
        "I" | "O" | "T" | "S" | "Z" | "L" | "J" => initial_hold_text.chars().next(),
        "" => None,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"Initial hold must be one tetromino letter."})),
            )
                .into_response()
        }
    };
    if initial_hold.is_some() && !hold {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"A preloaded hold piece requires Hold to be enabled."})),
        )
            .into_response();
    }

    let request_id = if valid_id(&form.request_id) {
        form.request_id.clone()
    } else {
        Uuid::new_v4().to_string()
    };
    push_log(
        &state.logs,
        format!(
            "Accepted {} request {} (page {}, clear lines {}, hold {}, {} threads).",
            form.mode, request_id, form.page, form.clear_lines, form.hold, form.threads
        ),
    );
    let run_id = format!(
        "{}_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        &Uuid::new_v4().to_string()[..6]
    );
    // One visible, self-contained directory per run. The exact input files
    // that produced a result sit beside its HTML/log outputs.
    let output_dir = state.work_root.join(&run_id);
    if let Err(error) = tokio::fs::create_dir_all(&output_dir).await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":error.to_string()})),
        )
            .into_response();
    }
    let field_path = output_dir.join("field.txt");
    let pattern_path = output_dir.join("pattern.txt");
    if let Err(error) = tokio::fs::write(&field_path, format!("{}\n", form.tetfu.trim())).await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":error.to_string()})),
        )
            .into_response();
    }
    if let Err(error) = tokio::fs::write(&pattern_path, format!("{}\n", form.pattern.trim())).await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":error.to_string()})),
        )
            .into_response();
    }

    let cancelled = Arc::new(AtomicBool::new(false));
    if let Ok(mut active) = state.active.lock() {
        active.insert(request_id.clone(), cancelled.clone());
    }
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
    push_log(
        &state.logs,
        format!(
            "Starting {} solver task {}. Fumen chars={}, pattern={:?}.",
            mode,
            run_id,
            fumen.len(),
            pattern
        ),
    );
    let solver_logs = state.logs.clone();
    let solve = tokio::task::spawn_blocking(move || {
        solver::run(
            &solve_mode,
            &fumen,
            page,
            clear_lines,
            &pattern,
            hold,
            initial_hold,
            skip_queue_order,
            &first_bag_pieces,
            second_bag_count,
            third_bag_count,
            hard_drop,
            threads,
            tree_depth,
            &token,
            solver_logs,
        )
    })
    .await;
    let elapsed_ms = started.elapsed().as_millis();
    push_log(
        &state.logs,
        format!("Solver task {} returned after {} ms.", run_id, elapsed_ms),
    );
    if let Ok(mut active) = state.active.lock() {
        active.remove(&request_id);
    }

    let (console, unique_html_content, minimal_html_content, code) = match solve {
        Ok(Ok(result)) => (result.console, result.path_html, result.minimal_html, 0),
        Ok(Err(error)) => {
            push_log(
                &state.logs,
                format!("Solver error in {}: {}", run_id, error),
            );
            (format!("Solver error: {error}"), None, None, 2)
        }
        Err(error) => {
            push_log(
                &state.logs,
                format!("Solver task join error in {}: {}", run_id, error),
            );
            (format!("Solver task failed: {error}"), None, None, 3)
        }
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
        let _ = tokio::fs::write(
            output_dir.join("percent-log.txt"),
            console.as_bytes().to_vec(),
        )
        .await;
    }
    let unique_html = output_dir.join("path_unique.html");
    let minimal_html = output_dir.join("path_minimal.html");
    if let Ok(mut runs) = state.runs.lock() {
        runs.insert(
            run_id.clone(),
            RunInfo {
                output_dir: output_dir.clone(),
                unique_html: unique_html.clone(),
                minimal_html: minimal_html.clone(),
                mode: mode.clone(),
            },
        );
    }
    let was_cancelled = cancelled.load(Ordering::Relaxed);
    push_log(
        &state.logs,
        format!(
            "Run {} finished: mode={}, exit_code={}, cancelled={}, output={}",
            run_id,
            mode,
            if was_cancelled { 130 } else { code },
            was_cancelled,
            output_dir.display()
        ),
    );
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

fn validate_workout_request(request: &extended_search::SearchRequest) -> Result<(), String> {
    if request.layouts.is_empty() || request.layouts.len() > 2_000 {
        return Err("Tetris Workout requires between 1 and 2,000 target layouts.".into());
    }
    if request
        .kinds
        .iter()
        .any(|kind| !matches!(kind.as_str(), "b2b" | "iQuad" | "combo"))
    {
        return Err("Tetris Workout kinds may contain only b2b, iQuad, and combo.".into());
    }
    for (layout_index, layout) in request.layouts.iter().enumerate() {
        if layout.initial_rows.len() > 23
            || layout.initial_rows.iter().any(|row| {
                row.chars().count() != 10
                    || row.chars().any(|cell| {
                        !matches!(
                            cell.to_ascii_uppercase(),
                            '.' | 'X' | '#' | 'I' | 'O' | 'T' | 'S' | 'Z' | 'L' | 'J'
                        )
                    })
            })
        {
            return Err(format!(
                "Layout {} has an invalid 10×23 initial field.",
                layout_index + 1
            ));
        }
        if layout.placements.is_empty() || layout.placements.len() > 10 {
            return Err(format!(
                "Layout {} must contain 1–10 target placements.",
                layout_index + 1
            ));
        }
        for placement in &layout.placements {
            let piece = placement
                .piece_type
                .chars()
                .next()
                .unwrap_or(' ')
                .to_ascii_uppercase();
            if placement.piece_type.chars().count() != 1
                || !matches!(piece, 'I' | 'O' | 'T' | 'S' | 'Z' | 'L' | 'J')
            {
                return Err(format!(
                    "Layout {} contains an invalid target piece type.",
                    layout_index + 1
                ));
            }
            if placement.cells.len() != 4
                || placement
                    .cells
                    .iter()
                    .any(|[x, y]| !(0..10).contains(x) || !(0..64).contains(y))
            {
                return Err(format!(
                    "Layout {} contains an invalid target placement geometry.",
                    layout_index + 1
                ));
            }
        }
    }
    Ok(())
}

async fn workout_start(
    State(state): State<AppState>,
    Json(request): Json<extended_search::SearchRequest>,
) -> impl IntoResponse {
    if let Err(message) = validate_workout_request(&request) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": message}))).into_response();
    }
    // Keep the most recent jobs only; result batches can contain full movement paths.
    let job_id = Uuid::new_v4().to_string();
    let job = Arc::new(WorkoutJob::new(request.layouts.len()));
    if let Ok(mut jobs) = state.workout_jobs.lock() {
        if jobs.len() >= 8 {
            let removable = jobs.iter().find_map(|(id, candidate)| {
                candidate.done.load(Ordering::Relaxed).then_some(id.clone())
            });
            if let Some(id) = removable {
                jobs.remove(&id);
            }
        }
        jobs.insert(job_id.clone(), job.clone());
    } else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":"Could not create the Tetris Workout job."})),
        )
            .into_response();
    }

    let layouts = job.total;
    let kinds = request.kinds.clone();
    let node_limit = request.node_limit;
    let queue_enabled = request.queue_check_config.is_some();
    push_log(&state.logs, format!(
        "Tetris Workout native search accepted: job={}, layouts={}, kinds={:?}, node_limit={}, queue_constraints={}, queue_check=terminal_only",
        job_id, layouts, kinds, node_limit, queue_enabled
    ));

    let job_for_task = job.clone();
    tokio::task::spawn_blocking(move || {
        let cancel_token = job_for_task.cancelled.clone();
        let progress_job = job_for_task.clone();
        let nodes_job = job_for_task.clone();
        let stats = extended_search::run_search(
            request,
            &cancel_token,
            move |completion| {
                if completion.layout_complete {
                    if completion.incomplete && !completion.cancelled {
                        progress_job.incomplete.fetch_add(1, Ordering::Relaxed);
                    }
                }
                progress_job.found_count.fetch_add(
                    completion
                        .results
                        .iter()
                        .filter(|result| result.kind != "pathClass")
                        .count(),
                    Ordering::Relaxed,
                );
                if let Ok(mut results) = progress_job.results.lock() {
                    results.extend(completion.results);
                }
                // Partial pass callbacks publish results immediately. Count a
                // target as processed only after every selected pass is done.
                if completion.layout_complete {
                    progress_job.processed.fetch_add(1, Ordering::Relaxed);
                }
            },
            move |delta| {
                nodes_job.nodes.fetch_add(delta, Ordering::Relaxed);
            },
        );
        job_for_task
            .processed
            .store(stats.processed, Ordering::Relaxed);
        job_for_task.nodes.store(stats.nodes, Ordering::Relaxed);
        job_for_task
            .incomplete
            .store(stats.incomplete, Ordering::Relaxed);
        job_for_task
            .found_count
            .store(stats.found_count, Ordering::Relaxed);
        job_for_task
            .timed_out
            .store(stats.timed_out, Ordering::Relaxed);
        if let Ok(mut saved) = job_for_task.stats.lock() {
            *saved = stats;
        }
        job_for_task.done.store(true, Ordering::Release);
    });

    (
        StatusCode::ACCEPTED,
        Json(json!({
            "jobId": job_id,
            "total": layouts,
            "nodeLimit": node_limit,
            "queueConstraints": queue_enabled
        })),
    )
        .into_response()
}

async fn workout_status(
    State(state): State<AppState>,
    Query(query): Query<WorkoutStatusQuery>,
) -> impl IntoResponse {
    let job = state
        .workout_jobs
        .lock()
        .ok()
        .and_then(|jobs| jobs.get(&query.job_id).cloned());
    let Some(job) = job else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"Unknown Tetris Workout job ID."})),
        )
            .into_response();
    };
    const RESULT_BATCH: usize = 48;
    let (results, result_count, next_offset) = if let Ok(results) = job.results.lock() {
        let start = query.result_offset.min(results.len());
        let end = (start + RESULT_BATCH).min(results.len());
        (results[start..end].to_vec(), results.len(), end)
    } else {
        (Vec::new(), 0, 0)
    };
    let is_done = job.done.load(Ordering::Acquire);
    let stats = job
        .stats
        .lock()
        .ok()
        .map(|value| value.clone())
        .unwrap_or_default();
    (
        StatusCode::OK,
        Json(json!({
            "jobId": query.job_id,
            "done": is_done,
            "processed": job.processed.load(Ordering::Relaxed),
            "total": job.total,
            "nodes": job.nodes.load(Ordering::Relaxed),
            "incomplete": job.incomplete.load(Ordering::Relaxed),
            "foundCount": job.found_count.load(Ordering::Relaxed),
            "timedOut": job.timed_out.load(Ordering::Relaxed),
            "cancelled": job.cancelled.load(Ordering::Relaxed),
            "elapsedMs": if is_done { stats.elapsed_ms } else { job.started.elapsed().as_millis() },
            "reachabilityCacheHits": stats.reachability_cache_hits,
            "reachabilityCacheMisses": stats.reachability_cache_misses,
            "reachabilityCacheEntries": stats.reachability_cache_entries,
            "placementIndexBuilds": stats.placement_index_builds,
            "resultCount": result_count,
            "nextResultOffset": next_offset,
            "results": results
        })),
    )
        .into_response()
}

async fn workout_cancel(
    State(state): State<AppState>,
    Form(form): Form<WorkoutCancelForm>,
) -> Json<Value> {
    let found = state
        .workout_jobs
        .lock()
        .ok()
        .and_then(|jobs| jobs.get(&form.job_id).cloned());
    if let Some(job) = found {
        if !job.done.load(Ordering::Acquire) {
            job.cancelled.store(true, Ordering::Relaxed);
            return Json(json!({"cancelled":true,"jobId":form.job_id}));
        }
    }
    Json(json!({"cancelled":false,"jobId":form.job_id}))
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

async fn cancel_run(State(state): State<AppState>, Form(form): Form<CancelForm>) -> Json<Value> {
    let found = state
        .active
        .lock()
        .ok()
        .and_then(|active| active.get(&form.request_id).cloned());
    if let Some(token) = found {
        token.store(true, Ordering::Relaxed);
        Json(json!({"cancelled":true}))
    } else {
        Json(json!({"cancelled":false}))
    }
}

async fn output_html(
    State(state): State<AppState>,
    Query(query): Query<OutputQuery>,
) -> impl IntoResponse {
    if query.kind != "unique" && query.kind != "minimal" {
        return (StatusCode::BAD_REQUEST, "kind must be unique or minimal").into_response();
    }
    let info = state
        .runs
        .lock()
        .ok()
        .and_then(|runs| runs.get(&query.run_id).cloned());
    let Some(info) = info else {
        return (StatusCode::NOT_FOUND, "Unknown run ID").into_response();
    };
    if info.mode != "path" {
        return (StatusCode::NOT_FOUND, "This result layer is not available").into_response();
    }
    let output_path = if query.kind == "minimal" {
        &info.minimal_html
    } else {
        &info.unique_html
    };
    match tokio::fs::read_to_string(output_path).await {
        Ok(html) => Html(html).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Path result HTML was not generated").into_response(),
    }
}

async fn open_output(
    State(state): State<AppState>,
    Form(form): Form<OpenOutputForm>,
) -> impl IntoResponse {
    let info = state
        .runs
        .lock()
        .ok()
        .and_then(|runs| runs.get(&form.run_id).cloned());
    let Some(info) = info else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"Unknown run ID"})),
        )
            .into_response();
    };
    match open::that(&info.output_dir) {
        Ok(()) => (StatusCode::OK, Json(json!({"opened":true}))).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":format!("Could not open output folder: {error}")})),
        )
            .into_response(),
    }
}
