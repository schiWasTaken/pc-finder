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
    private static final Pattern PATTERN_PATTERN = Pattern.compile("^[\\x20-\\x7E\\r\\n\\t]+$");

    private final Path appDir;
    private final Path configFile;
    private final Path profilesFile;
    private final Map<String, RunInfo> runs = new ConcurrentHashMap<String, RunInfo>();
    private final Map<String, ActiveRun> activeRuns = new ConcurrentHashMap<String, ActiveRun>();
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
        String psScript = buildPowerShellScript(current, args, pidFile);
        String encodedScript = java.util.Base64.getEncoder().encodeToString(psScript.getBytes(StandardCharsets.UTF_16LE));
        long start = System.currentTimeMillis();
        ProcessBuilder pb = new ProcessBuilder("powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", encodedScript);
        pb.directory(current.workingDir.toFile());
        pb.redirectErrorStream(true);
        Process process = pb.start();
        ActiveRun active = new ActiveRun(process, pidFile);
        activeRuns.put(requestId, active);
        if (cancelRequests.containsKey(requestId)) terminateActiveRun(active);
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        int exitCode;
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
        RunInfo info = new RunInfo(outputDir, unique, minimal, console, mode);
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

    private static String toJson(Map<String, Object> map) {
        StringBuilder b = new StringBuilder("{");
        boolean first = true;
        for (Map.Entry<String, Object> entry : map.entrySet()) {
            if (!first) b.append(',');
            first = false;
            b.append(jsonEscape(entry.getKey())).append(':');
            Object v = entry.getValue();
            if (v == null) b.append("null");
            else if (v instanceof Number || v instanceof Boolean) b.append(v.toString());
            else b.append(jsonEscape(String.valueOf(v)));
        }
        return b.append('}').toString();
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
        final String console, mode;
        RunInfo(Path outputDir, Path unique, Path minimal, String console, String mode) {
            this.outputDir = outputDir; this.unique = unique; this.minimal = minimal; this.console = console; this.mode = mode;
        }
    }

    private static class ActiveRun {
        final Process process;
        final Path pidFile;
        ActiveRun(Process process, Path pidFile) { this.process = process; this.pidFile = pidFile; }
    }
}
