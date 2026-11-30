import com.sun.net.httpserver.Headers;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

import javax.swing.JFileChooser;
import javax.swing.SwingUtilities;
import javax.swing.UIManager;
import javax.swing.filechooser.FileSystemView;
import java.awt.Desktop;
import java.io.ByteArrayOutputStream;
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
 * It uses only the Java standard library and invokes the user's Solution Finder .bat.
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
        String commandLine = current.batch.getFileName().toString() + " " + String.join(" ", args);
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
        result.put("command", current.batch.getFileName().toString() + " " + String.join(" ", args));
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
        String html = new String(Files.readAllBytes(info.unique), StandardCharsets.UTF_8);
        List<String> candidates = extractFumenCodes(html);
        if (candidates.isEmpty()) {
            sendJson(exchange, 400, mapOf("error", "No Fumen solutions were found in the Unique output."));
            return;
        }
        String jobId = UUID.randomUUID().toString().replace("-", "");
        EvaluationJob job = new EvaluationJob(jobId, runId, candidates.size(), requested);
        evaluationJobs.put(jobId, job);
        Thread worker = new Thread(() -> runEvaluation(job, info, current, candidates), "PCFinder-Evaluation-" + jobId.substring(0, 8));
        worker.setDaemon(true);
        worker.start();
        sendJson(exchange, 200, mapOf("jobId", jobId, "totalCandidates", candidates.size(), "kinds", new ArrayList<String>(requested)));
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
                job.currentKind = "Enumerating chronological paths";
                job.addLog("Starting exhaustive Path CSV pass. Unique HTML candidates=" + candidates.size() + "; using --format csv --key pattern to retain each queue's solution Fumens.");
                for (String kind : job.kinds) job.kindStatus.put(kind, "running");
            }
            String baseName = "extended_all_paths_" + job.id.substring(0, 8);
            String outputRel = "output\\PCFinder\\" + job.runId + "\\" + baseName;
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
            args.add("--output-base"); args.add(outputRel);
            args.add("--log-path"); args.add(logRel);
            CommandResult command = runSFinderCommand(current, args, pidFile, job);
            if (job.cancelled) {
                synchronized (job) { job.addLog("Path CSV enumeration was cancelled."); }
            } else if (command.exitCode != 0) {
                throw new IOException("Solution Finder path CSV exited with code " + command.exitCode + ": " + tail(command.output, 1200));
            } else {
                Path csv = current.workingDir.resolve(outputRel.replace('\\', File.separatorChar) + ".csv");
                if (!Files.isRegularFile(csv)) {
                    try (java.nio.file.DirectoryStream<Path> stream = Files.newDirectoryStream(info.outputDir, baseName + "*.csv")) {
                        for (Path found : stream) { csv = found; break; }
                    }
                }
                if (!Files.isRegularFile(csv)) throw new IOException("Path CSV completed but no " + baseName + "*.csv file was found in " + info.outputDir);
                String csvText = new String(Files.readAllBytes(csv), StandardCharsets.UTF_8);
                Map<String, List<String>> paths = parsePathPatternCsv(csvText);
                int total = paths.size();
                synchronized (job) {
                    job.totalCandidates = total;
                    job.addLog("Path CSV parsed: " + total + " distinct chronological Fumen paths across " + countRows(csv) + " queue rows.");
                    for (String kind : job.kinds) {
                        List<Map<String, Object>> target = job.results.get(kind);
                        for (Map.Entry<String, List<String>> entry : paths.entrySet()) {
                            target.add(mapOf("sourceCode", entry.getKey(), "sequences", entry.getValue(), "mode", "path-csv-pattern"));
                        }
                        job.processedByKind.put(kind, total);
                        job.checkedOrdersByKind.put(kind, countRows(csv));
                        job.addLog(kind + ": published " + total + " chronological paths for browser-side replay verification.");
                        job.kindStatus.put(kind, "complete");
                    }
                }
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
                for (String kind : job.kinds) if ("running".equals(job.kindStatus.get(kind))) job.kindStatus.put(kind, job.cancelled ? "cancelled" : (job.error.isEmpty() ? "complete" : "error"));
            }
        }
    }

    private static Map<String, List<String>> parsePathPatternCsv(String csv) {
        Map<String, List<String>> result = new LinkedHashMap<String, List<String>>();
        if (csv == null) return result;
        String[] lines = csv.split("\\r?\\n");
        for (int row = 1; row < lines.length; row++) {
            String line = lines[row].trim();
            if (line.isEmpty()) continue;
            String[] columns = line.split(",", 5);
            if (columns.length < 5) continue;
            String queue = columns[0].replace("\"", "").trim().toUpperCase();
            if (!queue.matches("[IOTSZLJ]+")) continue;
            java.util.regex.Matcher matcher = FUMEN_FIND_PATTERN.matcher(columns[4]);
            while (matcher.find()) {
                String code = matcher.group();
                List<String> queues = result.get(code);
                if (queues == null) { queues = new ArrayList<String>(); result.put(code, queues); }
                if (!queues.contains(queue)) queues.add(queue);
            }
        }
        return result;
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

    private static List<String> extractFumenCodes(String html) {
        Set<String> found = new LinkedHashSet<String>();
        java.util.regex.Matcher links = Pattern.compile("v115@[A-Za-z0-9+/?=._-]+", Pattern.CASE_INSENSITIVE).matcher(html);
        while (links.find()) {
            String code = links.group();
            while (code.endsWith(")") || code.endsWith(".") || code.endsWith(",") || code.endsWith(";")) code = code.substring(0, code.length() - 1);
            if (FUMEN_PATTERN.matcher(code).matches()) found.add(code);
        }
        return new ArrayList<String>(found);
    }

    private static Map<String, List<String>> parseCoverResults(String csv, List<String> candidates) {
        Map<String, List<String>> results = new LinkedHashMap<String, List<String>>();
        for (String candidate : candidates) results.put(candidate, new ArrayList<String>());
        if (csv == null || csv.trim().isEmpty()) return results;
        String[] lines = csv.split("\\r?\\n");
        if (lines.length < 2) return results;
        String[] header = lines[0].trim().split(",");
        Map<Integer, String> columnCandidates = new LinkedHashMap<Integer, String>();
        // Cover documents one output column per --tetfu argument, in input
        // order. Prefer that positional mapping (it also handles duplicate or
        // normalized Fumen headers); fall back to exact header matching only
        // if a solver build changes the number of columns.
        if (header.length == candidates.size() + 1) {
            for (int i = 0; i < candidates.size(); i++) columnCandidates.put(i + 1, candidates.get(i));
        } else {
            for (int column = 1; column < header.length; column++) {
                String headerCode = header[column].trim();
                for (String candidate : candidates) {
                    if (headerCode.equals(candidate) || headerCode.endsWith(candidate.replace("v115@", ""))) {
                        columnCandidates.put(column, candidate);
                        break;
                    }
                }
            }
        }
        for (int lineIndex = 1; lineIndex < lines.length; lineIndex++) {
            String line = lines[lineIndex].trim();
            if (line.isEmpty()) continue;
            String[] columns = line.split(",");
            if (columns.length == 0) continue;
            String sequence = columns[0].trim().toUpperCase();
            if (!sequence.matches("[IOTSZLJ]+")) continue;
            for (Map.Entry<Integer, String> entry : columnCandidates.entrySet()) {
                int column = entry.getKey();
                if (column < columns.length && "O".equalsIgnoreCase(columns[column].trim())) {
                    List<String> list = results.get(entry.getValue());
                    if (list != null && !list.contains(sequence)) list.add(sequence);
                }
            }
        }
        return results;
    }

    private static int countRows(Path csv) {
        try { if (Files.isRegularFile(csv)) return Math.max(0, Files.readAllLines(csv, StandardCharsets.UTF_8).size() - 1); }
        catch (Exception ignored) {}
        return 0;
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
        // Record the PowerShell PID so taskkill /T can terminate the entire
        // batch/Java child-process tree on Java 8 as well as newer runtimes.
        b.append("; Set-Content -LiteralPath ").append(psQuote(pidFile.toString())).append(" -Value $PID -Encoding ASCII");
        b.append("; & ").append(psQuote(current.batch.toString()));
        for (String arg : args) b.append(' ').append(psQuote(arg));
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
        String html = new String(Files.readAllBytes(file), StandardCharsets.UTF_8);
        sendText(exchange, 200, html, "text/html; charset=utf-8");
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
