import com.sun.net.httpserver.Headers;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

import javax.swing.JFileChooser;
import javax.swing.SwingUtilities;
import javax.swing.UIManager;
import javax.swing.filechooser.FileSystemView;
import java.awt.Desktop;
import java.io.ByteArrayOutputStream;
import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.Set;
import java.util.List;
import java.util.Map;
import java.util.Properties;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Executors;
import java.util.regex.Pattern;

/**
 * Small localhost bridge for the PC Finder HTML interface.
 * It uses only the Java standard library and launches the configured Solution Finder JAR directly.
 */
public class PcfinderServer {
    private static final int PORT = 8765;
    private static final String PIECES = "IOTSZLJ";
    private static final Pattern FUMEN_PATTERN = Pattern.compile("^v115@[A-Za-z0-9+/?=._-]+$");
    private static final Pattern FUMEN_FIND_PATTERN = Pattern.compile("v115@[A-Za-z0-9+/?=._-]+");
    private static final Pattern PATTERN_PATTERN = Pattern.compile("^[\\x20-\\x7E\\r\\n\\t]+$");

    private final Path appDir;
    private final Path configFile;
    private final Path profilesFile;
    private final Map<String, RunInfo> runs = new ConcurrentHashMap<String, RunInfo>();
    private final Map<String, ActiveRun> activeRuns = new ConcurrentHashMap<String, ActiveRun>();
    private final Map<String, EvaluationJob> evaluationJobs = new ConcurrentHashMap<String, EvaluationJob>();
    private final Map<String, Boolean> cancelRequests = new ConcurrentHashMap<String, Boolean>();
    private volatile Install install;

    private PcfinderServer(Path appDir) {
        this.appDir = appDir;
        this.configFile = appDir.resolve("pcfinder.properties");
        this.profilesFile = appDir.resolve("board-profiles.json");
        this.install = loadInstall();
        if (this.install == null) {
            Install bundled = findBundledInstall(appDir);
            if (bundled != null) {
                this.install = bundled;
                try {
                    saveInstall(bundled);
                    System.out.println("Automatically detected bundled Solution Finder at " + bundled.root);
                } catch (IOException e) {
                    System.err.println("Solution Finder was detected, but its path could not be saved: " + e.getMessage());
                }
            }
        }
    }

    public static void main(String[] args) throws Exception {
        Path jarPath = Paths.get(PcfinderServer.class.getProtectionDomain().getCodeSource().getLocation().toURI());
        Path appDir = Files.isDirectory(jarPath) ? jarPath : jarPath.getParent();
        PcfinderServer app = new PcfinderServer(appDir);
        HttpServer server = HttpServer.create(new InetSocketAddress("127.0.0.1", PORT), 0);
        server.createContext("/", app::handle);
        server.setExecutor(Executors.newCachedThreadPool());
        server.start();
        String url = "http://127.0.0.1:" + PORT + "/";
        System.out.println("PC Finder local bridge is running at " + url);
        System.out.println("Keep this window open while using the app. Press Ctrl+C to stop it.");
        try {
            if (Desktop.isDesktopSupported()) Desktop.getDesktop().browse(new java.net.URI(url));
            else System.out.println("Open this address in your browser: " + url);
        } catch (Throwable ignored) {
            System.out.println("Open this address in your browser: " + url);
        }
    }

    private void handle(HttpExchange exchange) throws IOException {
        try {
            String path = exchange.getRequestURI().getPath();
            String method = exchange.getRequestMethod();
            if ("GET".equals(method) && ("/".equals(path) || "/index.html".equals(path))) {
                serveFile(exchange, appDir.resolve("index.html"), "text/html; charset=utf-8");
                return;
            }
            if ("GET".equals(method) && "/api/config".equals(path)) {
                Install current = validInstall();
                Map<String, Object> result = new LinkedHashMap<String, Object>();
                result.put("configured", current != null);
                result.put("workingDirName", current == null ? "" : current.workingDir.getFileName().toString());
                result.put("workingDir", current == null ? "" : current.workingDir.toString());
                sendJson(exchange, 200, result);
                return;
            }
            if ("GET".equals(method) && "/api/profiles".equals(path)) {
                handleProfilesGet(exchange);
                return;
            }
            if ("POST".equals(method) && "/api/profiles".equals(path)) {
                handleProfilesSave(exchange);
                return;
            }
            if ("POST".equals(method) && "/api/setup".equals(path)) {
                handleSetup(exchange);
                return;
            }
            if ("POST".equals(method) && "/api/run".equals(path)) {
                handleRun(exchange);
                return;
            }
            if ("POST".equals(method) && "/api/evaluate".equals(path)) {
                handleEvaluationStart(exchange);
                return;
            }
            if ("POST".equals(method) && "/api/evaluate-cancel".equals(path)) {
                handleEvaluationCancel(exchange);
                return;
            }
            if ("GET".equals(method) && "/api/evaluate-status".equals(path)) {
                handleEvaluationStatus(exchange);
                return;
            }
            if ("POST".equals(method) && "/api/cancel".equals(path)) {
                handleCancel(exchange);
                return;
            }
            if ("GET".equals(method) && "/api/output".equals(path)) {
                handleOutput(exchange);
                return;
            }
            if ("POST".equals(method) && "/api/open-output".equals(path)) {
                handleOpenOutput(exchange);
                return;
            }
            sendText(exchange, 404, "Not found", "text/plain; charset=utf-8");
        } catch (Exception e) {
            e.printStackTrace(System.err);
            Map<String, Object> result = new LinkedHashMap<String, Object>();
            result.put("error", e.getMessage() == null ? e.toString() : e.getMessage());
            sendJson(exchange, 500, result);
        }
    }

    private void handleProfilesGet(HttpExchange exchange) throws IOException {
        if (!Files.isRegularFile(profilesFile)) {
            sendText(exchange, 200, "{\"profiles\":[]}", "application/json; charset=utf-8");
            return;
        }
        byte[] bytes = Files.readAllBytes(profilesFile);
        if (bytes.length > 1024 * 1024) {
            sendText(exchange, 500, "{\"error\":\"Board profiles file exceeds 1 MB.\"}", "application/json; charset=utf-8");
            return;
        }
        sendBytes(exchange, 200, bytes, "application/json; charset=utf-8");
    }

    private void handleProfilesSave(HttpExchange exchange) throws IOException {
        byte[] bytes;
        try (InputStream in = exchange.getRequestBody(); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[4096];
            int n;
            while ((n = in.read(buffer)) != -1) {
                out.write(buffer, 0, n);
                if (out.size() > 1024 * 1024) {
                    sendJson(exchange, 413, mapOf("error", "Board profiles are limited to 1 MB."));
                    return;
                }
            }
            bytes = out.toByteArray();
        }
        String json = new String(bytes, StandardCharsets.UTF_8).trim();
        // The UI serializes this file from a validated JSON object. Keep the
        // bridge dependency-free while enforcing a bounded JSON-shaped payload.
        if (!json.startsWith("{") || !json.endsWith("}") || !json.contains("\"profiles\"")) {
            sendJson(exchange, 400, mapOf("error", "Invalid board-profiles JSON."));
            return;
        }
        Path temp = profilesFile.resolveSibling(profilesFile.getFileName().toString() + ".tmp");
        Files.write(temp, bytes);
        try {
            Files.move(temp, profilesFile, StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } catch (java.nio.file.AtomicMoveNotSupportedException ignored) {
            Files.move(temp, profilesFile, StandardCopyOption.REPLACE_EXISTING);
        }
        sendJson(exchange, 200, mapOf("saved", true));
    }

    private void handleSetup(HttpExchange exchange) throws Exception {
        final File[] selected = new File[1];
        final Exception[] error = new Exception[1];
        Runnable choose = new Runnable() {
            @Override public void run() {
                try {
                    try { UIManager.setLookAndFeel(UIManager.getSystemLookAndFeelClassName()); } catch (Exception ignored) {}
                    JFileChooser chooser = new JFileChooser(FileSystemView.getFileSystemView().getHomeDirectory());
                    chooser.setDialogTitle("Select the extracted Solution Finder folder containing sfinder.bat");
                    chooser.setFileSelectionMode(JFileChooser.DIRECTORIES_ONLY);
                    chooser.setAcceptAllFileFilterUsed(false);
                    int result = chooser.showOpenDialog(null);
                    if (result == JFileChooser.APPROVE_OPTION) selected[0] = chooser.getSelectedFile();
                } catch (Exception e) { error[0] = e; }
            }
        };
        if (SwingUtilities.isEventDispatchThread()) choose.run();
        else SwingUtilities.invokeAndWait(choose);
        if (error[0] != null) throw error[0];
        if (selected[0] == null) {
            sendJson(exchange, 200, mapOf("configured", false, "cancelled", true, "error", "Folder selection cancelled."));
            return;
        }
        Install found = findInstall(selected[0].toPath());
        if (found == null) {
            sendJson(exchange, 200, mapOf("configured", false, "error", "Could not find sfinder.bat. Select the extracted Solution Finder folder (the folder containing sfinder.jar and the starter subfolder)."));
            return;
        }
        this.install = found;
        saveInstall(found);
        sendJson(exchange, 200, mapOf("configured", true, "root", found.root.toString(), "workingDir", found.workingDir.toString(), "batch", found.batch.toString()));
    }

    /**
     * Detect the actual Solution Finder release layout:
     *
     *   Solution-Finder\
     *     sfinder.bat
     *     sfinder.jar
     *     starter\   (helper .bat files; not the main launcher)
     *     input\
     *     output\
     *
     * Check the wrapper directory and its immediate child directories. Never
     * mistake a helper .bat inside starter for the main sfinder.bat launcher.
     */
    private Install findBundledInstall(Path directory) {
        List<Path> roots = new ArrayList<Path>();
        roots.add(directory);
        try (java.util.stream.Stream<Path> children = Files.list(directory)) {
            children.filter(Files::isDirectory).forEach(roots::add);
        } catch (IOException ignored) {}
        for (Path root : roots) {
            Path batch = root.resolve("sfinder.bat");
            if (Files.isDirectory(root) && Files.isRegularFile(batch)) {
                return new Install(root, root, batch);
            }
        }
        return null;
    }

    /**
     * Accept either the Solution Finder root itself, the wrapper directory
     * containing it as an immediate child, or its starter subdirectory.
     * The executable launcher is always root\sfinder.bat; starter\*.bat
     * files are convenience scripts and must not be invoked as the engine.
     */
    private Install findInstall(Path selected) {
        List<Path> roots = new ArrayList<Path>();
        roots.add(selected);
        if (selected.getFileName() != null
                && "starter".equalsIgnoreCase(selected.getFileName().toString())
                && selected.getParent() != null) {
            roots.add(selected.getParent());
        }
        if (Files.isDirectory(selected)) {
            try (java.util.stream.Stream<Path> children = Files.list(selected)) {
                children.filter(Files::isDirectory).forEach(roots::add);
            } catch (IOException ignored) {}
        }
        for (Path root : roots) {
            Path batch = root.resolve("sfinder.bat");
            if (Files.isDirectory(root) && Files.isRegularFile(batch)) {
                return new Install(root, root, batch);
            }
        }
        return null;
    }

    private Install loadInstall() {
        if (!Files.isRegularFile(configFile)) return null;
        Properties p = new Properties();
        try (InputStream in = Files.newInputStream(configFile)) {
            p.load(in);
            String workingDirValue = p.getProperty("workingDir", p.getProperty("root", ""));
            if (workingDirValue.trim().isEmpty()) return null;
            Path root = Paths.get(workingDirValue);
            Path batch = root.resolve("sfinder.bat");
            // Revalidate the canonical root launcher. Old configs pointed at
            // starter\sfinder.bat and are intentionally rejected/re-detected.
            if (Files.isDirectory(root) && Files.isRegularFile(batch)) {
                return new Install(root, root, batch);
            }
        } catch (Exception ignored) {}
        return null;
    }

    private Install validInstall() {
        if (install != null && Files.isDirectory(install.workingDir) && Files.isRegularFile(install.batch)) return install;
        install = loadInstall();
        return install;
    }

    private void saveInstall(Install value) throws IOException {
        Properties p = new Properties();
        p.setProperty("root", value.root.toString());
        p.setProperty("workingDir", value.workingDir.toString());
        p.setProperty("batch", value.batch.toString());
        try (OutputStream out = Files.newOutputStream(configFile)) {
            p.store(out, "PC Finder local wrapper configuration");
        }
    }

    private void handleRun(HttpExchange exchange) throws Exception {
        Install current = validInstall();
        if (current == null) {
            sendJson(exchange, 400, mapOf("error", "Solution Finder is not configured. Choose its folder first."));
            return;
        }
        Map<String, String> form = parseForm(readBody(exchange));
        String mode = form.getOrDefault("mode", "path").toLowerCase();
        String requestId = form.getOrDefault("requestId", "").trim();
        if (!requestId.matches("[A-Za-z0-9_-]{1,100}")) requestId = UUID.randomUUID().toString();
        String tetfu = form.getOrDefault("tetfu", "").trim();
        String pattern = form.getOrDefault("pattern", "").trim();
        int clearLines = parseInt(form.get("clearLines"), 5);
        int page = parseInt(form.get("page"), 1);
        int threads = parseInt(form.get("threads"), 8);
        int treeDepth = parseInt(form.get("treeDepth"), 5);
        String hold = "avoid".equals(form.get("hold")) ? "avoid" : "use";
        String drop = "hard".equals(form.get("drop")) ? "hard" : "soft";
        if (!"path".equals(mode) && !"percent".equals(mode)) throw new IllegalArgumentException("Mode must be path or percent.");
        if (!FUMEN_PATTERN.matcher(tetfu).matches()) throw new IllegalArgumentException("Fumen code must be v115@…");
        if (!PATTERN_PATTERN.matcher(pattern).matches() || pattern.length() == 0) throw new IllegalArgumentException("Pattern text must contain printable ASCII characters.");
        if (clearLines < 1 || clearLines > 20) throw new IllegalArgumentException("Clear lines must be between 1 and 20.");
        if (page < 1 || page > 10000) throw new IllegalArgumentException("Fumen page must be between 1 and 10000.");
        if (threads < 1 || threads > 64) throw new IllegalArgumentException("Threads must be between 1 and 64.");
        if (treeDepth < 1 || treeDepth > 20) throw new IllegalArgumentException("Tree depth must be between 1 and 20.");

        String runId = new SimpleDateFormat("yyyyMMdd_HHmmss_SSS").format(new Date()) + "_" + UUID.randomUUID().toString().substring(0, 6);
        Path inputDir = current.workingDir.resolve("input");
        Path outputDir = current.workingDir.resolve("output").resolve("PCFinder").resolve(runId);
        Files.createDirectories(inputDir);
        Files.createDirectories(outputDir);
        String fieldName = "pcfinder_" + runId + "_field.txt";
        String patternName = "pcfinder_" + runId + "_patterns.txt";
        String fieldRel = "input\\" + fieldName;
        String patternRel = "input\\" + patternName;
        String outputRel = "output\\PCFinder\\" + runId + "\\path";
        String logRel = "output\\PCFinder\\" + runId + "\\percent-log.txt";
        Files.write(inputDir.resolve(fieldName), (tetfu + System.lineSeparator()).getBytes(StandardCharsets.UTF_8));
        Files.write(inputDir.resolve(patternName), (pattern + System.lineSeparator()).getBytes(StandardCharsets.UTF_8));

        List<String> args = new ArrayList<String>();
        args.add(mode);
        args.add("--page"); args.add(String.valueOf(page));
        args.add("--field-path"); args.add(fieldRel);
        args.add("--clear-line"); args.add(String.valueOf(clearLines));
        args.add("--patterns-path"); args.add(patternRel);
        args.add("--hold"); args.add(hold);
        args.add("--drop"); args.add(drop);
        args.add("--threads"); args.add(String.valueOf(threads));
        if ("path".equals(mode)) {
            args.add("--output-base"); args.add(outputRel);
            args.add("--format"); args.add("link");
            // Emit one placement per Fumen page so PC Finder can replay the
            // clear sequence and evaluate combo/B2B constraints afterward.
            args.add("--split"); args.add("yes");
            args.add("--max-layer"); args.add("2");
        } else {
            args.add("--tree-depth"); args.add(String.valueOf(treeDepth));
            args.add("--log-path"); args.add(logRel);
        }
        String commandLine = "java -jar sfinder.jar " + String.join(" ", args);
        Path pidFile = outputDir.resolve("wrapper-process.pid");
        Path scriptFile = writePowerShellScript(current, args, pidFile);
        long start = System.currentTimeMillis();
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        int exitCode;
        try {
            ProcessBuilder pb = new ProcessBuilder("powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", scriptFile.toString());
            pb.directory(current.workingDir.toFile());
            pb.redirectErrorStream(true);
            Process process = pb.start();
            ActiveRun active = new ActiveRun(process, pidFile);
            activeRuns.put(requestId, active);
            if (cancelRequests.containsKey(requestId)) terminateActiveRun(active);
            try {
                try (InputStream in = process.getInputStream()) {
                    byte[] buffer = new byte[8192];
                    int read;
                    while ((read = in.read(buffer)) != -1) output.write(buffer, 0, read);
                }
                exitCode = process.waitFor();
            } finally {
                activeRuns.remove(requestId);
            }
        } finally {
            deleteTemporaryScript(scriptFile);
        }
        boolean cancelled = cancelRequests.remove(requestId) != null;
        long elapsed = System.currentTimeMillis() - start;
        String console = new String(output.toByteArray(), StandardCharsets.UTF_8);
        if ("percent".equals(mode)) {
            Path log = current.workingDir.resolve(logRel.replace('\\', File.separatorChar));
            if (Files.isRegularFile(log)) {
                String fileLog = new String(Files.readAllBytes(log), StandardCharsets.UTF_8);
                if (!fileLog.trim().isEmpty() && !console.contains(fileLog.trim())) console += "\n\n--- percent log file ---\n" + fileLog;
            }
        }
        Path unique = outputDir.resolve("path_unique.html");
        Path minimal = outputDir.resolve("path_minimal.html");
        RunInfo info = new RunInfo(outputDir, unique, minimal, console, mode, patternRel, fieldRel, page, hold, drop, clearLines, threads);
        runs.put(runId, info);
        Map<String, Object> result = new LinkedHashMap<String, Object>();
        result.put("runId", runId);
        result.put("requestId", requestId);
        result.put("cancelled", cancelled);
        result.put("mode", mode);
        result.put("console", console);
        result.put("command", "java -jar sfinder.jar " + String.join(" ", args));
        result.put("exitCode", exitCode);
        result.put("elapsedMs", elapsed);
        result.put("outputFolder", outputDir.toString());
        result.put("uniqueAvailable", Files.isRegularFile(unique));
        result.put("minimalAvailable", Files.isRegularFile(minimal));
        sendJson(exchange, 200, result);
    }

    private void handleEvaluationStart(HttpExchange exchange) throws Exception {
        Map<String, String> form = parseForm(readBody(exchange));
        String runId = form.getOrDefault("runId", "").trim();
        RunInfo info = runs.get(runId);
        if (info == null || !"path".equals(info.mode)) {
            sendJson(exchange, 404, mapOf("error", "A completed path search is required before extended evaluation."));
            return;
        }
        if (!Files.isRegularFile(info.unique)) {
            sendJson(exchange, 400, mapOf("error", "The Unique path results are unavailable."));
            return;
        }
        Install current = validInstall();
        if (current == null) {
            sendJson(exchange, 400, mapOf("error", "Solution Finder is not configured."));
            return;
        }
        Set<String> requested = new LinkedHashSet<String>();
        String kinds = form.getOrDefault("kinds", "");
        for (String kind : kinds.split(",")) {
            String value = kind.trim();
            if ("b2b".equals(value) || "combo".equals(value) || "iQuad".equals(value)) requested.add(value);
        }
        if (requested.isEmpty()) {
            sendJson(exchange, 400, mapOf("error", "Select at least one extended search option."));
            return;
        }
        // Read Fumen links incrementally. These are placement layouts, not
        // necessarily chronological operation sequences; Cover will search
        // queue orders against them for B2B and Quad End.
        List<String> candidates = collectFumenCodes(info.unique);
        int candidateCount = candidates.size();
        if (candidateCount <= 0) {
            sendJson(exchange, 400, mapOf("error", "No Fumen solutions were found in the Unique output."));
            return;
        }
        String jobId = UUID.randomUUID().toString().replace("-", "");
        EvaluationJob job = new EvaluationJob(jobId, runId, candidateCount, requested);
        evaluationJobs.put(jobId, job);
        Thread worker = new Thread(() -> runEvaluation(job, info, current, candidates), "PCFinder-Evaluation-" + jobId.substring(0, 8));
        worker.setDaemon(true);
        worker.start();
        sendJson(exchange, 200, mapOf("jobId", jobId, "totalCandidates", candidateCount, "kinds", new ArrayList<String>(requested)));
    }

    private void handleEvaluationStatus(HttpExchange exchange) throws IOException {
        Map<String, String> query;
        try {
            query = parseForm(exchange.getRequestURI().getRawQuery() == null ? "" : exchange.getRequestURI().getRawQuery());
        } catch (Exception e) {
            sendJson(exchange, 400, mapOf("error", "Invalid job query."));
            return;
        }
        EvaluationJob job = evaluationJobs.get(query.get("jobId"));
        if (job == null) {
            sendJson(exchange, 404, mapOf("error", "Unknown extended-search job."));
            return;
        }
        sendJson(exchange, 200, job.snapshot());
    }

    private void handleEvaluationCancel(HttpExchange exchange) throws Exception {
        Map<String, String> form = parseForm(readBody(exchange));
        EvaluationJob job = evaluationJobs.get(form.get("jobId"));
        if (job == null) { sendJson(exchange, 404, mapOf("error", "Unknown extended-search job.")); return; }
        job.cancelled = true;
        ActiveRun active = job.activeRun;
        if (active != null) terminateActiveRun(active);
        synchronized (job) { job.addLog("Abort requested by user."); }
        sendJson(exchange, 200, mapOf("accepted", true, "processFound", active != null));
    }

    private void runEvaluation(EvaluationJob job, RunInfo info, Install current, List<String> candidates) {
        try {
            synchronized (job) {
                job.totalCandidates = candidates.size();
                job.addLog("Loaded " + candidates.size() + " individual placement layouts from path_unique.html; the aggregate All solutions link is excluded.");
                job.addLog("Important: path --split yes pages describe target placements; page order is not guaranteed to be chronological or reachable. B2B and Quad End will be checked with Solution Finder Cover, which searches compatible queue orders.");
            }

            if (job.kinds.contains("b2b")) {
                runCoverSearch(job, info, current, candidates, "b2b", "b2b");
            }
            if (job.cancelled) return;
            if (job.kinds.contains("iQuad")) {
                runCoverSearch(job, info, current, candidates, "iQuad", "tetris-end");
            }
            if (job.cancelled) return;
            if (job.kinds.contains("combo")) {
                runComboPathCsv(job, info, current, candidates.size());
            }
        } catch (Throwable error) {
            job.error = error.getMessage() == null ? error.toString() : error.getMessage();
            synchronized (job) { job.addLog("ERROR: " + job.error); }
        } finally {
            job.activeRun = null;
            job.done = true;
            if (job.cancelled) job.status = "cancelled";
            else if (job.error != null && !job.error.isEmpty()) job.status = "error";
            else job.status = "complete";
            synchronized (job) {
                for (String kind : job.kinds) {
                    if ("running".equals(job.kindStatus.get(kind)) || "queued".equals(job.kindStatus.get(kind))) {
                        job.kindStatus.put(kind, job.cancelled ? "cancelled" : (job.error.isEmpty() ? "complete" : "error"));
                    }
                }
            }
        }
    }

    private static final int COVER_BATCH_SIZE = 12;
    // CreateProcess permits a 32,767-character Windows command line. Leave
    // room for the Java executable, quoting, classpath/JAR path and options.
    private static final int COVER_MAX_ARGUMENT_CHARS = 27000;
    private static final int MAX_COVER_RESULTS_PER_KIND = 20000;
    private static final int MAX_ANIMATION_FUMENS = 512;

    /**
     * Uses Solution Finder Cover to test queue orders for a set of placement
     * layouts. Cover understands that split Path Fumen pages are target
     * placements rather than a guaranteed chronological lock sequence.
     */
    private void runCoverSearch(EvaluationJob job, RunInfo info, Install current, List<String> candidates, String kind, String coverMode) throws Exception {
        List<List<String>> batches = partitionCoverBatches(current, info, job, candidates, kind, coverMode);
        synchronized (job) {
            job.currentKind = "Cover search: " + ("b2b".equals(kind) ? "B2B" : "I-piece Tetris End");
            job.kindStatus.put(kind, "running");
            job.addLog(kind + ": starting Cover --mode " + coverMode + " for " + candidates.size() + " unique layouts, in " + batches.size() + " command-line-safe batches (up to " + COVER_BATCH_SIZE + " layouts each).");
        }

        boolean animationAttempted = false;
        int offset = 0;
        for (int batchIndex = 0; batchIndex < batches.size(); batchIndex++) {
            if (job.cancelled) return;
            List<String> batch = batches.get(batchIndex);
            String baseName = "cover_" + kind + "_" + job.id.substring(0, 8) + "_" + batchIndex;
            String outputRel = "output\\PCFinder\\" + job.runId + "\\" + baseName + ".csv";
            String logRel = "output\\PCFinder\\" + job.runId + "\\" + baseName + ".log";
            Path pidFile = info.outputDir.resolve(baseName + ".pid");
            List<String> args = buildCoverArgs(info, batch, baseName, outputRel, logRel, coverMode);

            synchronized (job) {
                job.addLog(kind + ": Cover batch " + (batchIndex + 1) + "/" + batches.size() + " · layouts " + (offset + 1) + "–" + (offset + batch.size()) + " · estimated Java argument length " + estimateJavaArgumentLength(current, args) + ".");
            }
            CommandResult command = runSFinderCommand(current, args, pidFile, job);
            if (job.cancelled) return;
            if (command.exitCode != 0) {
                throw new IOException("Solution Finder Cover (" + coverMode + ") exited with code " + command.exitCode + ": " + tail(command.output, 1200));
            }
            Path csv = current.workingDir.resolve(outputRel.replace('\\', File.separatorChar));
            if (!Files.isRegularFile(csv)) {
                try (java.nio.file.DirectoryStream<Path> stream = Files.newDirectoryStream(info.outputDir, baseName + "*.csv")) {
                    for (Path found : stream) { csv = found; break; }
                }
            }
            if (!Files.isRegularFile(csv)) throw new IOException("Cover completed but no CSV output was found for " + baseName + ".");
            CoverCsvParseResult parsed = parseCoverCsv(csv, batch.size());

            // Reconstruct one real chronological path for the first matching
            // layout in each filter. Cover's CSV proves a queue works, but does
            // not itself contain the placement-by-placement replay.
            int animationCandidateIndex = -1;
            String animationSequence = null;
            if (!animationAttempted) {
                for (int i = 0; i < batch.size(); i++) {
                    if (parsed.counts[i] > 0 && !parsed.samples.get(i).isEmpty()) {
                        animationCandidateIndex = i;
                        animationSequence = parsed.samples.get(i).get(0);
                        break;
                    }
                }
            }
            List<String> animationCandidates = new ArrayList<String>();
            if (animationCandidateIndex >= 0 && !job.cancelled) {
                animationAttempted = true;
                animationCandidates = reconstructChronologicalPaths(job, info, current, kind, animationSequence);
            }

            synchronized (job) {
                job.checkedOrdersByKind.put(kind, safeAdd(job.checkedOrdersByKind.get(kind), parsed.queueRows * batch.size()));
                job.processedByKind.put(kind, Math.min(candidates.size(), offset + batch.size()));
                List<Map<String, Object>> target = job.results.get(kind);
                int before = target.size();
                for (int i = 0; i < batch.size(); i++) {
                    if (parsed.counts[i] <= 0) continue;
                    if (target.size() >= MAX_COVER_RESULTS_PER_KIND) break;
                    Map<String, Object> result = mapOf(
                        "sourceCode", batch.get(i),
                        "sequences", parsed.samples.get(i),
                        "sequenceCount", parsed.counts[i],
                        "totalQueues", parsed.queueRows,
                        "mode", "cover-" + kind,
                        "overviewOnly", true
                    );
                    if (i == animationCandidateIndex) {
                        result.put("animationCandidates", animationCandidates);
                        result.put("animationSequence", animationSequence);
                    }
                    target.add(result);
                }
                job.addLog(kind + ": Cover parsed " + parsed.queueRows + " queue rows across " + batch.size() + " layouts; " + (target.size() - before) + " layouts matched in this batch.");
                if (animationCandidateIndex >= 0) {
                    job.addLog(kind + ": chronological replay recovery " + (animationCandidates.isEmpty() ? "found no Path Fumen candidates for queue " + animationSequence + "." : "produced " + animationCandidates.size() + " Path Fumen candidates for queue " + animationSequence + "; the browser will match the exact target layout and re-check the chronological condition before animating."));
                }
                if (target.size() >= MAX_COVER_RESULTS_PER_KIND) {
                    String note = "Result display capped at " + MAX_COVER_RESULTS_PER_KIND + " matching layouts to keep the browser payload bounded.";
                    job.kindErrors.put(kind, note);
                    job.addLog(kind + ": " + note);
                }
            }
            offset += batch.size();
        }
        synchronized (job) {
            job.kindStatus.put(kind, "complete");
            job.addLog(kind + ": Cover search complete; " + job.results.get(kind).size() + " matching layouts published.");
        }
    }

    private List<List<String>> partitionCoverBatches(Install current, RunInfo info, EvaluationJob job, List<String> candidates, String kind, String coverMode) throws IOException {
        List<List<String>> batches = new ArrayList<List<String>>();
        List<String> batch = new ArrayList<String>();
        for (String candidate : candidates) {
            List<String> trial = new ArrayList<String>(batch);
            trial.add(candidate);
            String baseName = "cover_" + kind + "_" + job.id.substring(0, 8) + "_" + batches.size();
            String outputRel = "output\\PCFinder\\" + job.runId + "\\" + baseName + ".csv";
            String logRel = "output\\PCFinder\\" + job.runId + "\\" + baseName + ".log";
            List<String> trialArgs = buildCoverArgs(info, trial, baseName, outputRel, logRel, coverMode);
            int estimated = estimateJavaArgumentLength(current, trialArgs);
            if (!batch.isEmpty() && (trial.size() > COVER_BATCH_SIZE || estimated > COVER_MAX_ARGUMENT_CHARS)) {
                batches.add(batch);
                batch = new ArrayList<String>();
                batch.add(candidate);
                baseName = "cover_" + kind + "_" + job.id.substring(0, 8) + "_" + batches.size();
                outputRel = "output\\PCFinder\\" + job.runId + "\\" + baseName + ".csv";
                logRel = "output\\PCFinder\\" + job.runId + "\\" + baseName + ".log";
                trialArgs = buildCoverArgs(info, batch, baseName, outputRel, logRel, coverMode);
                estimated = estimateJavaArgumentLength(current, trialArgs);
            } else {
                batch = trial;
            }
            if (estimated > COVER_MAX_ARGUMENT_CHARS) {
                throw new IOException("A single target Fumen requires approximately " + estimated + " command-line characters, above the safe Windows Java limit. This layout is too large to pass to Solution Finder directly.");
            }
        }
        if (!batch.isEmpty()) batches.add(batch);
        return batches;
    }

    private List<String> buildCoverArgs(RunInfo info, List<String> batch, String baseName, String outputRel, String logRel, String coverMode) {
        List<String> args = new ArrayList<String>();
        args.add("cover");
        args.add("--tetfu");
        args.addAll(batch);
        args.add("--patterns-path"); args.add(info.patternRel);
        args.add("--hold"); args.add(info.hold);
        args.add("--drop"); args.add("hard".equals(info.drop) ? "harddrop" : "softdrop");
        args.add("--mode"); args.add(coverMode);
        args.add("--output-base"); args.add(outputRel);
        args.add("--log-path"); args.add(logRel);
        return args;
    }

    private static int estimateJavaArgumentLength(Install current, List<String> args) {
        long length = "java -jar \"".length() + current.workingDir.resolve("sfinder.jar").toString().length() + 2;
        for (String arg : args) length += arg.length() + 3L;
        return (int)Math.min(Integer.MAX_VALUE, length);
    }

    private List<String> reconstructChronologicalPaths(EvaluationJob job, RunInfo info, Install current, String kind, String queue) {
        try {
            if (queue == null || !queue.matches("[IOTSZLJ]+")) return new ArrayList<String>();
            String baseName = "animation_" + kind + "_" + job.id.substring(0, 8);
            String outputRel = "output\\PCFinder\\" + job.runId + "\\" + baseName;
            String logRel = "output\\PCFinder\\" + job.runId + "\\" + baseName + ".log";
            Path pidFile = info.outputDir.resolve(baseName + ".pid");
            List<String> args = new ArrayList<String>();
            args.add("path");
            args.add("--page"); args.add(String.valueOf(info.page));
            args.add("--field-path"); args.add(info.fieldRel);
            args.add("--clear-line"); args.add(String.valueOf(info.clearLines));
            args.add("--patterns"); args.add(queue);
            args.add("--hold"); args.add(info.hold);
            args.add("--drop"); args.add(info.drop);
            args.add("--threads"); args.add(String.valueOf(info.threads));
            args.add("--format"); args.add("link");
            args.add("--split"); args.add("yes");
            args.add("--max-layer"); args.add("1");
            args.add("--output-base"); args.add(outputRel);
            args.add("--log-path"); args.add(logRel);
            synchronized (job) { job.addLog(kind + ": recovering one chronological replay using Cover-confirmed queue " + queue + "."); }
            CommandResult command = runSFinderCommand(current, args, pidFile, job);
            if (job.cancelled || command.exitCode != 0) {
                synchronized (job) { job.addLog(kind + ": replay recovery did not complete: " + tail(command.output, 600)); }
                return new ArrayList<String>();
            }
            Path unique = info.outputDir.resolve(baseName + "_unique.html");
            if (!Files.isRegularFile(unique)) {
                try (java.nio.file.DirectoryStream<Path> stream = Files.newDirectoryStream(info.outputDir, baseName + "*unique.html")) {
                    for (Path found : stream) { unique = found; break; }
                }
            }
            if (!Files.isRegularFile(unique)) {
                synchronized (job) { job.addLog(kind + ": replay recovery completed but no unique HTML file was found."); }
                return new ArrayList<String>();
            }
            List<String> codes = collectFumenCodes(unique, MAX_ANIMATION_FUMENS);
            return codes;
        } catch (Throwable error) {
            synchronized (job) { job.addLog(kind + ": replay recovery failed: " + (error.getMessage() == null ? error.toString() : error.getMessage())); }
            return new ArrayList<String>();
        }
    }

    /** Combo has no native Cover mode, so retain the existing Path-CSV replay path. */
    private void runComboPathCsv(EvaluationJob job, RunInfo info, Install current, int candidateCount) throws Exception {
        synchronized (job) {
            job.currentKind = "Enumerating Path CSV layouts for Combo replay";
            job.kindStatus.put("combo", "running");
            job.addLog("Combo: starting exhaustive Path CSV pass with --key pattern --split yes; Combo replay remains browser-verified.");
        }
        String baseName = "extended_combo_paths_" + job.id.substring(0, 8);
        String outputRel = "output\\PCFinder\\" + job.runId + "\\" + baseName + ".csv";
        String logRel = "output\\PCFinder\\" + job.runId + "\\" + baseName + ".log";
        Path pidFile = info.outputDir.resolve(baseName + ".pid");
        List<String> args = new ArrayList<String>();
        args.add("path");
        args.add("--page"); args.add(String.valueOf(info.page));
        args.add("--field-path"); args.add(info.fieldRel);
        args.add("--clear-line"); args.add(String.valueOf(info.clearLines));
        args.add("--patterns-path"); args.add(info.patternRel);
        args.add("--hold"); args.add(info.hold);
        args.add("--drop"); args.add(info.drop);
        args.add("--threads"); args.add(String.valueOf(info.threads));
        args.add("--format"); args.add("csv");
        args.add("--key"); args.add("pattern");
        args.add("--split"); args.add("yes");
        args.add("--output-base"); args.add(outputRel);
        args.add("--log-path"); args.add(logRel);
        CommandResult command = runSFinderCommand(current, args, pidFile, job);
        if (job.cancelled) return;
        if (command.exitCode != 0) {
            throw new IOException("Solution Finder Path CSV (Combo) exited with code " + command.exitCode + ": " + tail(command.output, 1200));
        }
        Path csv = current.workingDir.resolve(outputRel.replace('\\', File.separatorChar));
        if (!Files.isRegularFile(csv)) {
            try (java.nio.file.DirectoryStream<Path> stream = Files.newDirectoryStream(info.outputDir, baseName + "*.csv")) {
                for (Path found : stream) { csv = found; break; }
            }
        }
        if (!Files.isRegularFile(csv)) throw new IOException("Combo Path CSV completed but no output file was found.");
        PathCsvParseResult parsed = parsePathPatternCsv(csv);
        synchronized (job) {
            if (parsed.malformedRows > 0) job.addLog("Combo Path CSV parser skipped " + parsed.malformedRows + " malformed/non-queue rows.");
            if (parsed.paths.isEmpty()) throw new IOException("Combo Path CSV contained no valid Fumen paths.");
            List<Map<String, Object>> target = job.results.get("combo");
            int stored = 0;
            for (Map.Entry<String, PathCsvPath> entry : parsed.paths.entrySet()) {
                if (stored >= MAX_COVER_RESULTS_PER_KIND) break;
                PathCsvPath path = entry.getValue();
                target.add(mapOf("sourceCode", entry.getKey(), "sequences", path.queueSamples, "sequenceCount", path.queueCount, "mode", "path-csv-pattern"));
                stored++;
            }
            job.totalCandidates = Math.max(candidateCount, parsed.paths.size());
            job.processedByKind.put("combo", parsed.paths.size());
            job.checkedOrdersByKind.put("combo", (int)Math.min(Integer.MAX_VALUE, parsed.queueRows));
            job.kindStatus.put("combo", "complete");
            job.addLog("Combo Path CSV parsed: " + parsed.paths.size() + " distinct placement layouts across " + parsed.queueRows + " queue rows; browser-side replay will check the combo condition.");
            if (parsed.paths.size() > stored) job.kindErrors.put("combo", "Result display capped at " + MAX_COVER_RESULTS_PER_KIND + " placement layouts.");
        }
    }

    private static int safeAdd(Integer current, long amount) {
        long before = current == null ? 0L : current.longValue();
        long after = before + amount;
        return (int)Math.min(Integer.MAX_VALUE, after);
    }

    private static List<String> collectFumenCodes(Path file) throws IOException {
        return collectFumenCodes(file, Integer.MAX_VALUE);
    }

    private static List<String> collectFumenCodes(Path file, int maxResults) throws IOException {
        Set<String> unique = new LinkedHashSet<String>();
        if (maxResults <= 0) return new ArrayList<String>();
        StringBuilder pending = new StringBuilder();
        Pattern hrefPattern = Pattern.compile("(?i)\\bhref\\s*=\\s*(['\"])(.*?)\\1");
        try (java.io.Reader reader = Files.newBufferedReader(file, StandardCharsets.UTF_8)) {
            char[] buffer = new char[65536];
            int read;
            while ((read = reader.read(buffer)) != -1) {
                pending.append(buffer, 0, read);
                while (true) {
                    int anchorStart = indexOfIgnoreCase(pending, "<a", 0);
                    if (anchorStart < 0) {
                        // Keep one trailing character so an <a token split
                        // across two read buffers is not lost.
                        if (pending.length() > 1) pending.delete(0, pending.length() - 1);
                        break;
                    }
                    if (anchorStart > 0) pending.delete(0, anchorStart);
                    int openEnd = pending.indexOf(">");
                    if (openEnd < 0) break;
                    int closeStart = indexOfIgnoreCase(pending, "</a>", openEnd + 1);
                    if (closeStart < 0) break;

                    String attributes = pending.substring(0, openEnd + 1);
                    String label = pending.substring(openEnd + 1, closeStart).replaceAll("(?is)<[^>]*>", " ").replaceAll("\\s+", " ").trim();
                    if (!"all solutions".equalsIgnoreCase(label)) {
                        java.util.regex.Matcher hrefMatcher = hrefPattern.matcher(attributes);
                        if (hrefMatcher.find()) {
                            java.util.regex.Matcher fumenMatcher = FUMEN_FIND_PATTERN.matcher(hrefMatcher.group(2));
                            if (fumenMatcher.find()) {
                                unique.add(fumenMatcher.group());
                                if (unique.size() >= maxResults) return new ArrayList<String>(unique);
                            }
                        }
                    }
                    pending.delete(0, closeStart + 4);
                }
            }
        }
        return new ArrayList<String>(unique);
    }

    private static int indexOfIgnoreCase(StringBuilder value, String needle, int fromIndex) {
        int last = value.length() - needle.length();
        for (int i = Math.max(0, fromIndex); i <= last; i++) {
            int j = 0;
            while (j < needle.length() && Character.toLowerCase(value.charAt(i + j)) == Character.toLowerCase(needle.charAt(j))) j++;
            if (j == needle.length()) return i;
        }
        return -1;
    }

    private static CoverCsvParseResult parseCoverCsv(Path csvFile, int candidateCount) throws IOException {
        CoverCsvParseResult parsed = new CoverCsvParseResult(candidateCount);
        try (BufferedReader reader = Files.newBufferedReader(csvFile, StandardCharsets.UTF_8)) {
            String headerLine = reader.readLine();
            if (headerLine == null) throw new IOException("Cover CSV is empty: " + csvFile.getFileName());
            String[] header = headerLine.replace("\uFEFF", "").split(",", -1);
            if (header.length != candidateCount + 1 || !header[0].trim().equalsIgnoreCase("sequence")) {
                throw new IOException("Unexpected Cover CSV header: expected sequence plus " + candidateCount + " Fumen columns, got " + header.length + " columns.");
            }
            String line;
            while ((line = reader.readLine()) != null) {
                line = line.trim();
                if (line.isEmpty()) continue;
                String[] columns = line.split(",", -1);
                if (columns.length < candidateCount + 1) { parsed.malformedRows++; continue; }
                String sequence = columns[0].replace("\"", "").trim().toUpperCase();
                if (!sequence.matches("[IOTSZLJ]+")) { parsed.malformedRows++; continue; }
                parsed.queueRows++;
                for (int i = 0; i < candidateCount; i++) {
                    if ("O".equalsIgnoreCase(columns[i + 1].replace("\"", "").trim())) {
                        parsed.counts[i]++;
                        if (parsed.samples.get(i).size() < MAX_QUEUE_SAMPLES_PER_PATH) parsed.samples.get(i).add(sequence);
                    }
                }
            }
        }
        return parsed;
    }

    private static final int MAX_QUEUE_SAMPLES_PER_PATH = 24;

    private static PathCsvParseResult parsePathPatternCsv(Path csvFile) throws IOException {
        PathCsvParseResult parsed = new PathCsvParseResult();
        try (BufferedReader reader = Files.newBufferedReader(csvFile, StandardCharsets.UTF_8)) {
            String line;
            boolean firstLine = true;
            while ((line = reader.readLine()) != null) {
                if (firstLine) { firstLine = false; continue; } // CSV header
                line = line.trim();
                if (line.isEmpty()) continue;
                String[] columns = line.split(",", 5);
                if (columns.length < 5) { parsed.malformedRows++; continue; }
                String queue = columns[0].replace("\"", "").trim().toUpperCase();
                if (!queue.matches("[IOTSZLJ]+")) { parsed.malformedRows++; continue; }
                parsed.queueRows++;
                java.util.regex.Matcher matcher = FUMEN_FIND_PATTERN.matcher(columns[4]);
                Set<String> rowPaths = new LinkedHashSet<String>();
                while (matcher.find()) rowPaths.add(matcher.group());
                for (String code : rowPaths) {
                    PathCsvPath path = parsed.paths.get(code);
                    if (path == null) {
                        path = new PathCsvPath();
                        parsed.paths.put(code, path);
                    }
                    path.queueCount++;
                    parsed.pathQueueAssociations++;
                    if (path.queueSamples.size() < MAX_QUEUE_SAMPLES_PER_PATH) path.queueSamples.add(queue);
                }
            }
        }
        return parsed;
    }

    private CommandResult runSFinderCommand(Install current, List<String> args, Path pidFile, EvaluationJob job) throws Exception {
        Path scriptFile = writePowerShellScript(current, args, pidFile);
        try {
            ProcessBuilder pb = new ProcessBuilder("powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", scriptFile.toString());
            pb.directory(current.workingDir.toFile());
            pb.redirectErrorStream(true);
            Process process = pb.start();
            ActiveRun active = new ActiveRun(process, pidFile);
            job.activeRun = active;
            if (job.cancelled) terminateActiveRun(active);
            ByteArrayOutputStream output = new ByteArrayOutputStream();
            try (java.io.BufferedReader reader = new java.io.BufferedReader(new java.io.InputStreamReader(process.getInputStream(), StandardCharsets.UTF_8))) {
                String line;
                while ((line = reader.readLine()) != null) {
                    output.write((line + System.lineSeparator()).getBytes(StandardCharsets.UTF_8));
                    String trimmed = line.trim();
                    if (!trimmed.isEmpty()) synchronized (job) { job.addLog("SFinder: " + tail(trimmed, 260)); }
                }
            }
            int exitCode = process.waitFor();
            job.activeRun = null;
            return new CommandResult(exitCode, new String(output.toByteArray(), StandardCharsets.UTF_8));
        } finally {
            job.activeRun = null;
            deleteTemporaryScript(scriptFile);
        }
    }

    private static String tail(String value, int max) {
        if (value == null || value.length() <= max) return value == null ? "" : value;
        return value.substring(value.length() - max);
    }

    private Path writePowerShellScript(Install current, List<String> args, Path pidFile) throws IOException {
        String psScript = buildPowerShellScript(current, args, pidFile);
        Path scriptDir = pidFile.toAbsolutePath().getParent();
        if (scriptDir == null) throw new IOException("Could not determine a directory for the temporary PowerShell script.");
        Files.createDirectories(scriptDir);
        // Give concurrent searches separate scripts and keep the command line
        // short: PowerShell receives only this temporary file path, never the
        // potentially huge Fumen/argument payload.
        Path scriptFile = Files.createTempFile(scriptDir, "pcf-", ".ps1");
        byte[] utf8 = psScript.getBytes(StandardCharsets.UTF_8);
        byte[] withBom = new byte[utf8.length + 3];
        withBom[0] = (byte) 0xEF; withBom[1] = (byte) 0xBB; withBom[2] = (byte) 0xBF;
        System.arraycopy(utf8, 0, withBom, 3, utf8.length);
        try {
            Files.write(scriptFile, withBom);
            return scriptFile;
        } catch (IOException error) {
            deleteTemporaryScript(scriptFile);
            throw error;
        }
    }

    private void deleteTemporaryScript(Path scriptFile) {
        try { Files.deleteIfExists(scriptFile); }
        catch (IOException ignored) { /* A stale temporary script is harmless and can be removed later. */ }
    }

    private String buildPowerShellScript(Install current, List<String> args, Path pidFile) {
        StringBuilder b = new StringBuilder();
        b.append("Set-Location -LiteralPath ").append(psQuote(current.workingDir.toString()));
        // Keep the PowerShell PID as the process-tree root so taskkill /T can
        // still cancel Java on Windows. Calling java.exe directly avoids the
        // 8,191-character cmd.exe limit imposed by sfinder.bat's %* forwarding.
        b.append("; Set-Content -LiteralPath ").append(psQuote(pidFile.toString())).append(" -Value $PID -Encoding ASCII");
        b.append("; $sfArgs = @(");
        for (int i = 0; i < args.size(); i++) {
            if (i > 0) b.append(", ");
            b.append(psQuote(args.get(i)));
        }
        b.append(")");
        b.append("; & java -jar ").append(psQuote(current.workingDir.resolve("sfinder.jar").toString())).append(" @sfArgs");
        b.append("; exit $LASTEXITCODE");
        return b.toString();
    }

    private void handleCancel(HttpExchange exchange) throws Exception {
        Map<String, String> form = parseForm(readBody(exchange));
        String requestId = form.getOrDefault("requestId", "").trim();
        if (!requestId.matches("[A-Za-z0-9_-]{1,100}")) {
            sendJson(exchange, 400, mapOf("error", "A valid request ID is required."));
            return;
        }
        cancelRequests.put(requestId, Boolean.TRUE);
        ActiveRun active = activeRuns.get(requestId);
        if (active != null) terminateActiveRun(active);
        sendJson(exchange, 200, mapOf("accepted", true, "processFound", active != null));
    }

    private void terminateActiveRun(ActiveRun active) {
        try {
            String pid = "";
            for (int attempt = 0; attempt < 20 && active.process.isAlive() && pid.isEmpty(); attempt++) {
                if (Files.isRegularFile(active.pidFile)) {
                    pid = new String(Files.readAllBytes(active.pidFile), StandardCharsets.US_ASCII).trim();
                } else {
                    try { Thread.sleep(40L); } catch (InterruptedException e) { Thread.currentThread().interrupt(); break; }
                }
            }
            if (pid.matches("\\d+")) {
                Process killer = new ProcessBuilder("taskkill.exe", "/PID", pid, "/T", "/F").redirectErrorStream(true).start();
                try { killer.waitFor(); } catch (InterruptedException e) { Thread.currentThread().interrupt(); }
            }
        } catch (Exception ignored) {
            // Fall through to terminating the wrapper's PowerShell process.
        } finally {
            try { active.process.destroyForcibly(); } catch (Throwable ignored) {}
        }
    }

    private String psQuote(String value) {
        return "'" + value.replace("'", "''") + "'";
    }

    private void handleOutput(HttpExchange exchange) throws Exception {
        Map<String, String> query = parseForm(exchange.getRequestURI().getRawQuery() == null ? "" : exchange.getRequestURI().getRawQuery());
        String runId = query.get("runId");
        String kind = query.get("kind");
        RunInfo info = runs.get(runId);
        if (info == null) { sendText(exchange, 404, "Unknown run", "text/plain; charset=utf-8"); return; }
        Path file = "unique".equals(kind) ? info.unique : info.minimal;
        if (!Files.isRegularFile(file)) { sendText(exchange, 404, "Output file not found", "text/plain; charset=utf-8"); return; }
        // Path HTML can become very large; stream it instead of decoding the
        // whole file into one Java String (which has a hard UTF-16 size limit).
        sendFile(exchange, 200, file, "text/html; charset=utf-8");
    }

    private void handleOpenOutput(HttpExchange exchange) throws Exception {
        Map<String, String> form = parseForm(readBody(exchange));
        RunInfo info = runs.get(form.get("runId"));
        if (info == null || !Files.isDirectory(info.outputDir)) {
            sendJson(exchange, 404, mapOf("error", "Output folder not found."));
            return;
        }
        try {
            if (Desktop.isDesktopSupported()) Desktop.getDesktop().open(info.outputDir.toFile());
            else new ProcessBuilder("explorer.exe", info.outputDir.toString()).start();
        } catch (Throwable e) {
            throw new IOException("Could not open the output folder: " + e.getMessage(), e);
        }
        sendJson(exchange, 200, mapOf("opened", true));
    }

    private static int parseInt(String value, int fallback) {
        try { return Integer.parseInt(value); } catch (Exception ignored) { return fallback; }
    }

    private static String readBody(HttpExchange exchange) throws IOException {
        try (InputStream in = exchange.getRequestBody(); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[4096];
            int n;
            while ((n = in.read(buffer)) != -1) out.write(buffer, 0, n);
            return new String(out.toByteArray(), StandardCharsets.UTF_8);
        }
    }

    private static Map<String, String> parseForm(String raw) throws Exception {
        Map<String, String> result = new LinkedHashMap<String, String>();
        if (raw == null || raw.isEmpty()) return result;
        for (String pair : raw.split("&")) {
            int equals = pair.indexOf('=');
            String key = equals >= 0 ? pair.substring(0, equals) : pair;
            String value = equals >= 0 ? pair.substring(equals + 1) : "";
            result.put(URLDecoder.decode(key, "UTF-8"), URLDecoder.decode(value, "UTF-8"));
        }
        return result;
    }

    private static Map<String, Object> mapOf(Object... pairs) {
        Map<String, Object> map = new LinkedHashMap<String, Object>();
        for (int i = 0; i + 1 < pairs.length; i += 2) map.put(String.valueOf(pairs[i]), pairs[i + 1]);
        return map;
    }

    private static String jsonEscape(String value) {
        if (value == null) return "null";
        StringBuilder b = new StringBuilder("\"");
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            switch (c) {
                case '"': b.append("\\\""); break;
                case '\\': b.append("\\\\"); break;
                case '\b': b.append("\\b"); break;
                case '\f': b.append("\\f"); break;
                case '\n': b.append("\\n"); break;
                case '\r': b.append("\\r"); break;
                case '\t': b.append("\\t"); break;
                default:
                    if (c < 0x20) b.append(String.format("\\u%04x", (int)c));
                    else b.append(c);
            }
        }
        return b.append('"').toString();
    }

    private static String toJson(Map<String, Object> map) { return jsonValue(map); }

    private static String jsonValue(Object value) {
        if (value == null) return "null";
        if (value instanceof Number || value instanceof Boolean) return value.toString();
        if (value instanceof Map) {
            StringBuilder b = new StringBuilder("{"); boolean first = true;
            for (Object item : ((Map<?, ?>) value).entrySet()) {
                Map.Entry<?, ?> entry = (Map.Entry<?, ?>) item;
                if (!first) b.append(','); first = false;
                b.append(jsonEscape(String.valueOf(entry.getKey()))).append(':').append(jsonValue(entry.getValue()));
            }
            return b.append('}').toString();
        }
        if (value instanceof Iterable) {
            StringBuilder b = new StringBuilder("["); boolean first = true;
            for (Object item : (Iterable<?>) value) { if (!first) b.append(','); first = false; b.append(jsonValue(item)); }
            return b.append(']').toString();
        }
        return jsonEscape(String.valueOf(value));
    }

    private static void serveFile(HttpExchange exchange, Path file, String type) throws IOException {
        if (!Files.isRegularFile(file)) { sendText(exchange, 404, "index.html not found beside wrapper-bridge.jar", "text/plain; charset=utf-8"); return; }
        byte[] data = Files.readAllBytes(file);
        sendBytes(exchange, 200, data, type);
    }

    private static void sendFile(HttpExchange exchange, int status, Path file, String type) throws IOException {
        Headers headers = exchange.getResponseHeaders();
        headers.set("Content-Type", type);
        headers.set("Cache-Control", "no-store");
        headers.set("X-Content-Type-Options", "nosniff");
        exchange.sendResponseHeaders(status, Files.size(file));
        try (InputStream in = Files.newInputStream(file); OutputStream out = exchange.getResponseBody()) {
            byte[] buffer = new byte[65536];
            int read;
            while ((read = in.read(buffer)) != -1) out.write(buffer, 0, read);
        } finally {
            exchange.close();
        }
    }

    private static void sendJson(HttpExchange exchange, int status, Map<String, Object> value) throws IOException {
        sendText(exchange, status, toJson(value), "application/json; charset=utf-8");
    }

    private static void sendText(HttpExchange exchange, int status, String value, String type) throws IOException {
        sendBytes(exchange, status, value.getBytes(StandardCharsets.UTF_8), type);
    }

    private static void sendBytes(HttpExchange exchange, int status, byte[] value, String type) throws IOException {
        Headers headers = exchange.getResponseHeaders();
        headers.set("Content-Type", type);
        headers.set("Cache-Control", "no-store");
        headers.set("X-Content-Type-Options", "nosniff");
        exchange.sendResponseHeaders(status, value.length);
        try (OutputStream out = exchange.getResponseBody()) { out.write(value); }
    }

    private static class Install {
        final Path root, workingDir, batch;
        Install(Path root, Path workingDir, Path batch) { this.root = root; this.workingDir = workingDir; this.batch = batch; }
    }

    private static class RunInfo {
        final Path outputDir, unique, minimal;
        final String console, mode, patternRel, fieldRel, hold, drop;
        final int page, clearLines, threads;
        RunInfo(Path outputDir, Path unique, Path minimal, String console, String mode, String patternRel, String fieldRel, int page, String hold, String drop, int clearLines, int threads) {
            this.outputDir = outputDir; this.unique = unique; this.minimal = minimal; this.console = console; this.mode = mode;
            this.patternRel = patternRel; this.fieldRel = fieldRel; this.page = page; this.hold = hold; this.drop = drop; this.clearLines = clearLines; this.threads = threads;
        }
    }

    private static class CommandResult {
        final int exitCode; final String output;
        CommandResult(int exitCode, String output) { this.exitCode = exitCode; this.output = output; }
    }

    private static class CoverCsvParseResult {
        final long[] counts;
        final List<List<String>> samples;
        long queueRows;
        long malformedRows;
        CoverCsvParseResult(int size) {
            counts = new long[size];
            samples = new ArrayList<List<String>>(size);
            for (int i = 0; i < size; i++) samples.add(new ArrayList<String>());
        }
    }

    private static class PathCsvParseResult {
        final Map<String, PathCsvPath> paths = new LinkedHashMap<String, PathCsvPath>();
        long queueRows;
        long pathQueueAssociations;
        long malformedRows;
    }

    private static class PathCsvPath {
        final List<String> queueSamples = new ArrayList<String>();
        long queueCount;
    }

    private static class EvaluationJob {
        final String id, runId;
        final List<String> kinds;
        final Map<String, List<Map<String, Object>>> results = new LinkedHashMap<String, List<Map<String, Object>>>();
        final Map<String, Integer> processedByKind = new LinkedHashMap<String, Integer>();
        final Map<String, Integer> checkedOrdersByKind = new LinkedHashMap<String, Integer>();
        final Map<String, String> kindStatus = new LinkedHashMap<String, String>();
        final Map<String, String> kindErrors = new LinkedHashMap<String, String>();
        volatile int totalCandidates;
        volatile String currentKind = "";
        volatile String status = "running";
        volatile String error = "";
        volatile boolean done = false;
        volatile boolean cancelled = false;
        volatile ActiveRun activeRun;
        final List<String> logs = new ArrayList<String>();
        void addLog(String line) { logs.add(new SimpleDateFormat("HH:mm:ss").format(new Date()) + " " + line); if (logs.size() > 200) logs.remove(0); }
        EvaluationJob(String id, String runId, int totalCandidates, Set<String> kinds) {
            this.id = id; this.runId = runId; this.totalCandidates = totalCandidates; this.kinds = new ArrayList<String>(kinds);
            for (String kind : this.kinds) {
                results.put(kind, new ArrayList<Map<String, Object>>());
                processedByKind.put(kind, 0); checkedOrdersByKind.put(kind, 0);
                kindStatus.put(kind, "queued"); kindErrors.put(kind, "");
            }
        }
        synchronized Map<String, Object> snapshot() {
            Map<String, Object> result = new LinkedHashMap<String, Object>();
            result.put("jobId", id); result.put("runId", runId); result.put("status", status);
            result.put("done", done); result.put("currentKind", currentKind); result.put("totalCandidates", totalCandidates);
            result.put("processedByKind", new LinkedHashMap<String, Integer>(processedByKind));
            result.put("checkedOrdersByKind", new LinkedHashMap<String, Integer>(checkedOrdersByKind));
            result.put("kindStatus", new LinkedHashMap<String, String>(kindStatus));
            result.put("kindErrors", new LinkedHashMap<String, String>(kindErrors));
            result.put("logs", new ArrayList<String>(logs));
            result.put("cancelled", cancelled);
            Map<String, List<Map<String, Object>>> copy = new LinkedHashMap<String, List<Map<String, Object>>>();
            for (String kind : kinds) copy.put(kind, new ArrayList<Map<String, Object>>(results.get(kind)));
            result.put("results", copy); result.put("error", error);
            return result;
        }
    }

    private static class ActiveRun {
        final Process process;
        final Path pidFile;
        ActiveRun(Process process, Path pidFile) { this.process = process; this.pidFile = pidFile; }
    }
}
