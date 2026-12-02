package com.telecore.app;

import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageInfo;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.provider.Settings;

import androidx.core.app.NotificationManagerCompat;

import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;

import java.net.HttpURLConnection;
import java.net.URL;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;

/**
 * Plugin Capacitor "TeleCoreBackend" — jembatan UI ke backend on-device.
 *
 * Metode:
 *   - getSpecs            → {eligible, items:[{id,label,status,detail}], warnings, raw:{...}}
 *   - start               → status backend; menolak (Bahasa Indonesia) bila syarat keras gagal
 *   - stop                → status backend
 *   - status              → {state, running, lastError, baseUrl, port, autoStart, wakeLock,
 *                            nativeLoaded, nativeLoadError, notificationsEnabled}
 *   - getConnection       → {baseUrl: "http://127.0.0.1:1945", apiKey}
 *   - setAutoStart        → {autoStart?, wakeLock?} lalu status backend
 *   - getSupervisorStatus → {enabled, expectedRunning, nativeRunning, healthOk,
 *                            restartCount, lastRestartAt, lastRestartReason,
 *                            lastHealthOkAt, backendStartedAt, nextRestartAt,
 *                            batteryOptimizationActive, lastError}
 *                            (waktu epoch ms atau null)
 *   - setSupervisorEnabled→ {enabled} lalu status supervisor
 *   - restartBackend      → restart manual backend, lalu status supervisor
 *   - getDiagnosticReport → {report} teks Bahasa Indonesia siap salin
 *   - openBatterySettings → {opened}
 *
 * Secret lokal tidak pernah di-log dan tidak pernah masuk laporan
 * diagnostik. Library native tidak dimuat di load() agar aplikasi tetap
 * bisa dibuka di perangkat non-arm64.
 */
@CapacitorPlugin(name = "TeleCoreBackend")
public class TeleCoreBackendPlugin extends Plugin {

    private static final long START_POLL_INTERVAL_MS = 200;
    private static final long START_POLL_TIMEOUT_MS = 5000;
    private static final int HEALTH_TIMEOUT_MS = 3000;

    @PluginMethod
    public void getSpecs(PluginCall call) {
        try {
            SpecGate.Result gate = SpecGate.evaluate(getContext());
            call.resolve(gate.toJson());
        } catch (Throwable t) {
            call.reject("Gagal memeriksa spesifikasi perangkat: "
                    + TeleCoreBackendNative.sanitize(t.getMessage()));
        }
    }

    @PluginMethod
    public void start(PluginCall call) {
        Context context = getContext();
        SpecGate.Result gate = SpecGate.evaluate(context);
        if (!gate.eligible) {
            call.reject(gate.firstFailureMessage());
            return;
        }
        if (TeleCoreBackendNative.getInstance().isBackendRunning()) {
            call.resolve(buildStatus(context));
            return;
        }
        try {
            TeleCoreBackendService.start(context);
        } catch (Throwable t) {
            String message = "Gagal memulai backend perangkat: "
                    + TeleCoreBackendNative.sanitize(t.getMessage());
            TeleCoreBackendPrefs.setLastError(context, message);
            call.reject(message);
            return;
        }
        pollStartResult(call, System.currentTimeMillis());
    }

    /** Menunggu backend benar-benar berjalan (atau error tercatat) sebelum resolve. */
    private void pollStartResult(PluginCall call, long startedAt) {
        Context context = getContext();
        if (TeleCoreBackendNative.getInstance().isBackendRunning()) {
            call.resolve(buildStatus(context));
            return;
        }
        String lastError = TeleCoreBackendPrefs.getLastError(context);
        boolean timedOut = System.currentTimeMillis() - startedAt >= START_POLL_TIMEOUT_MS;
        if (timedOut) {
            if (lastError != null) {
                call.reject(lastError);
            } else {
                call.reject("Backend perangkat tidak merespons setelah dimulai. Periksa status backend.");
            }
            return;
        }
        new Handler(Looper.getMainLooper())
                .postDelayed(() -> pollStartResult(call, startedAt), START_POLL_INTERVAL_MS);
    }

    @PluginMethod
    public void stop(PluginCall call) {
        Context context = getContext();
        // Tandai berhenti oleh pengguna lebih dulu agar supervisor tidak
        // me-restart backend walaupun pengiriman ACTION_STOP gagal.
        TeleCoreBackendPrefs.setUserStopped(context, true);
        try {
            TeleCoreBackendService.stop(context);
        } catch (Throwable t) {
            call.reject("Gagal menghentikan backend perangkat: "
                    + TeleCoreBackendNative.sanitize(t.getMessage()));
            return;
        }
        call.resolve(buildStatus(context));
    }

    @PluginMethod
    public void status(PluginCall call) {
        call.resolve(buildStatus(getContext()));
    }

    @PluginMethod
    public void getConnection(PluginCall call) {
        String[] secrets = TeleCoreBackendPrefs.getOrCreateSecrets(getContext());
        JSObject result = new JSObject();
        result.put("baseUrl", TeleCoreBackendPrefs.BASE_URL);
        result.put("apiKey", secrets[0]);
        call.resolve(result);
    }

    @PluginMethod
    public void setAutoStart(PluginCall call) {
        Context context = getContext();
        Boolean autoStart = call.getBoolean("autoStart");
        Boolean wakeLock = call.getBoolean("wakeLock");
        if (autoStart != null) {
            TeleCoreBackendPrefs.setAutoStart(context, autoStart);
        }
        if (wakeLock != null) {
            TeleCoreBackendPrefs.setWakeLockEnabled(context, wakeLock);
            if (TeleCoreBackendNative.getInstance().isBackendRunning()) {
                TeleCoreBackendService.refreshWakeLock(context);
            }
        }
        call.resolve(buildStatus(context));
    }

    // ---- Supervisor (v1.6) ----

    @PluginMethod
    public void getSupervisorStatus(PluginCall call) {
        resolveSupervisorStatus(call);
    }

    @PluginMethod
    public void setSupervisorEnabled(PluginCall call) {
        Context context = getContext();
        Boolean enabled = call.getBoolean("enabled");
        if (enabled == null) {
            call.reject("Parameter enabled wajib diisi.");
            return;
        }
        TeleCoreBackendPrefs.setSupervisorEnabled(context, enabled);
        if (enabled && TeleCoreBackendPrefs.isExpectedRunning(context)) {
            // Backend diharapkan berjalan: pastikan service supervisor aktif.
            try {
                TeleCoreBackendService.start(context);
            } catch (Throwable t) {
                TeleCoreBackendPrefs.setLastError(
                        context,
                        "Gagal memulai supervisor backend: "
                                + TeleCoreBackendNative.sanitize(t.getMessage()));
            }
        }
        resolveSupervisorStatus(call);
    }

    @PluginMethod
    public void restartBackend(PluginCall call) {
        Context context = getContext();
        SpecGate.Result gate = SpecGate.evaluate(context);
        if (!gate.eligible) {
            call.reject(gate.firstFailureMessage());
            return;
        }
        try {
            TeleCoreBackendService.restart(context);
        } catch (Throwable t) {
            String message = "Gagal me-restart backend perangkat: "
                    + TeleCoreBackendNative.sanitize(t.getMessage());
            TeleCoreBackendPrefs.setLastError(context, message);
            call.reject(message);
            return;
        }
        resolveSupervisorStatus(call);
    }

    @PluginMethod
    public void getDiagnosticReport(PluginCall call) {
        try {
            JSObject result = new JSObject();
            result.put("report", buildDiagnosticReport(getContext()));
            call.resolve(result);
        } catch (Throwable t) {
            call.reject("Gagal membuat laporan diagnostik: "
                    + TeleCoreBackendNative.sanitize(t.getMessage()));
        }
    }

    @PluginMethod
    public void openBatterySettings(PluginCall call) {
        Context context = getContext();
        boolean opened = false;
        try {
            Intent intent = new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS);
            intent.setData(Uri.parse("package:" + context.getPackageName()));
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            context.startActivity(intent);
            opened = true;
        } catch (Throwable ignored) {
            try {
                Intent fallback = new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS);
                fallback.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                context.startActivity(fallback);
                opened = true;
            } catch (Throwable ignoredAgain) {
                opened = false;
            }
        }
        JSObject result = new JSObject();
        result.put("opened", opened);
        call.resolve(result);
    }

    /**
     * Resolve status supervisor; pemeriksaan health HTTP dilakukan di thread
     * latar agar tidak memblokir thread UI.
     */
    private void resolveSupervisorStatus(PluginCall call) {
        Context context = getContext();
        new Thread(
                        () -> {
                            boolean nativeRunning =
                                    TeleCoreBackendNative.getInstance().isBackendRunning();
                            boolean healthOk = nativeRunning && httpHealthOk();
                            call.resolve(buildSupervisorStatus(context, nativeRunning, healthOk));
                        },
                        "TeleCoreSupervisorStatus")
                .start();
    }

    private JSObject buildSupervisorStatus(Context context, boolean nativeRunning, boolean healthOk) {
        JSObject o = new JSObject();
        o.put("enabled", TeleCoreBackendPrefs.isSupervisorEnabled(context));
        o.put("expectedRunning", TeleCoreBackendPrefs.isExpectedRunning(context));
        o.put("nativeRunning", nativeRunning);
        o.put("healthOk", healthOk);
        o.put("restartCount", TeleCoreBackendPrefs.getRestartCountTotal(context));
        putEpochMs(o, "lastRestartAt", TeleCoreBackendPrefs.getLastRestartAt(context));
        String lastRestartReason = TeleCoreBackendPrefs.getLastRestartReason(context);
        o.put("lastRestartReason", lastRestartReason != null ? lastRestartReason : JSObject.NULL);
        putEpochMs(o, "lastHealthOkAt", TeleCoreBackendPrefs.getLastHealthOkAt(context));
        putEpochMs(o, "backendStartedAt", TeleCoreBackendPrefs.getBackendStartedAt(context));
        putEpochMs(o, "nextRestartAt", TeleCoreBackendPrefs.getNextRestartAt(context));
        o.put("batteryOptimizationActive", isBatteryOptimizationActive(context));
        String lastError = currentLastError(context);
        o.put("lastError", lastError != null ? lastError : JSObject.NULL);
        return o;
    }

    private static void putEpochMs(JSObject o, String key, long epochMs) {
        if (epochMs > 0) {
            o.put(key, epochMs);
        } else {
            o.put(key, JSObject.NULL);
        }
    }

    /**
     * Laporan diagnostik Bahasa Indonesia siap salin. Tidak memuat API key,
     * kunci enkripsi, token, atau secret lain dalam bentuk apa pun.
     */
    private String buildDiagnosticReport(Context context) {
        SpecGate.Result gate = SpecGate.evaluate(context);
        TeleCoreBackendNative nativeBackend = TeleCoreBackendNative.getInstance();
        boolean nativeRunning = nativeBackend.isBackendRunning();
        long lastHealthOkAt = TeleCoreBackendPrefs.getLastHealthOkAt(context);
        long lastRestartAt = TeleCoreBackendPrefs.getLastRestartAt(context);
        String lastRestartReason = TeleCoreBackendPrefs.getLastRestartReason(context);
        String lastError = currentLastError(context);
        int batteryPercent = batteryLevelPercent(context);

        StringBuilder sb = new StringBuilder();
        sb.append("TeleCore — Laporan Diagnostik Backend Perangkat\n");
        sb.append("Versi aplikasi: ").append(appVersionName(context)).append('\n');
        sb.append("Android API: ").append(gate.sdkInt).append('\n');
        sb.append("ABI: ").append(joinAbis(gate.abis)).append('\n');
        sb.append("RAM total: ").append(formatGb(gate.totalRamBytes)).append('\n');
        sb.append("Ruang kosong: ").append(formatMb(gate.freeBytes)).append('\n');
        sb.append("Level baterai: ")
                .append(batteryPercent >= 0 ? batteryPercent + "%" : "tidak diketahui")
                .append('\n');
        sb.append("Optimasi baterai: ")
                .append(gate.batteryOptimizationActive ? "aktif" : "dikecualikan")
                .append('\n');
        sb.append("Supervisor: ")
                .append(TeleCoreBackendPrefs.isSupervisorEnabled(context) ? "aktif" : "nonaktif")
                .append('\n');
        sb.append("Backend diharapkan berjalan: ")
                .append(TeleCoreBackendPrefs.isExpectedRunning(context) ? "ya" : "tidak")
                .append('\n');
        sb.append("Status backend native: ").append(nativeRunning ? "berjalan" : "tidak berjalan");
        if (!TeleCoreBackendNative.isLoaded()) {
            sb.append(" (library native tidak termuat)");
        }
        sb.append('\n');
        sb.append("Health terakhir OK: ").append(formatTime(lastHealthOkAt)).append('\n');
        sb.append("Jumlah restart: ").append(TeleCoreBackendPrefs.getRestartCountTotal(context)).append('\n');
        sb.append("Restart terakhir: ").append(formatTime(lastRestartAt));
        if (lastRestartReason != null) {
            sb.append(" (").append(TeleCoreBackendNative.sanitize(lastRestartReason)).append(')');
        }
        sb.append('\n');
        sb.append("Error terakhir: ")
                .append(lastError != null ? TeleCoreBackendNative.sanitize(lastError) : "tidak ada");
        return sb.toString();
    }

    private String appVersionName(Context context) {
        try {
            PackageInfo info = context.getPackageManager().getPackageInfo(context.getPackageName(), 0);
            return info.versionName != null ? info.versionName : "tidak diketahui";
        } catch (Throwable ignored) {
            return "tidak diketahui";
        }
    }

    private int batteryLevelPercent(Context context) {
        try {
            Intent batteryIntent =
                    context.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
            if (batteryIntent == null) {
                return -1;
            }
            int level = batteryIntent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
            int scale = batteryIntent.getIntExtra(BatteryManager.EXTRA_SCALE, -1);
            if (level < 0 || scale <= 0) {
                return -1;
            }
            return Math.round(level * 100f / scale);
        } catch (Throwable ignored) {
            return -1;
        }
    }

    private boolean isBatteryOptimizationActive(Context context) {
        try {
            PowerManager pm = (PowerManager) context.getSystemService(Context.POWER_SERVICE);
            if (pm != null) {
                return !pm.isIgnoringBatteryOptimizations(context.getPackageName());
            }
        } catch (Throwable ignored) {
            // Anggap aktif bila tidak dapat dipastikan.
        }
        return true;
    }

    /** GET http://127.0.0.1:1945/api/health; true hanya bila HTTP 200. */
    private boolean httpHealthOk() {
        HttpURLConnection connection = null;
        try {
            URL url = new URL(TeleCoreBackendPrefs.BASE_URL + "/api/health");
            connection = (HttpURLConnection) url.openConnection();
            connection.setRequestMethod("GET");
            connection.setConnectTimeout(HEALTH_TIMEOUT_MS);
            connection.setReadTimeout(HEALTH_TIMEOUT_MS);
            connection.setUseCaches(false);
            return connection.getResponseCode() == HttpURLConnection.HTTP_OK;
        } catch (Throwable ignored) {
            return false;
        } finally {
            if (connection != null) {
                connection.disconnect();
            }
        }
    }

    private String currentLastError(Context context) {
        String lastError = TeleCoreBackendPrefs.getLastError(context);
        if (lastError == null && TeleCoreBackendNative.isLoaded()) {
            lastError = TeleCoreBackendNative.getInstance().lastBackendError();
        }
        return lastError;
    }

    private static String formatTime(long epochMs) {
        if (epochMs <= 0) {
            return "belum pernah";
        }
        return new SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US).format(new Date(epochMs));
    }

    private static String joinAbis(java.util.List<String> abis) {
        if (abis == null || abis.isEmpty()) {
            return "tidak diketahui";
        }
        return String.join(", ", abis);
    }

    private static String formatGb(long bytes) {
        if (bytes <= 0) {
            return "tidak diketahui";
        }
        return String.format(Locale.US, "%.1f GB", bytes / 1073741824.0);
    }

    private static String formatMb(long bytes) {
        if (bytes <= 0) {
            return "tidak diketahui";
        }
        return String.format(Locale.US, "%.0f MB", bytes / 1048576.0);
    }

    private JSObject buildStatus(Context context) {
        TeleCoreBackendNative nativeBackend = TeleCoreBackendNative.getInstance();
        boolean loaded = TeleCoreBackendNative.isLoaded();
        boolean running = nativeBackend.isBackendRunning();
        String lastError = currentLastError(context);
        String state = running ? "running" : (lastError != null ? "error" : "stopped");

        JSObject o = new JSObject();
        o.put("state", state);
        o.put("running", running);
        if (lastError != null) {
            o.put("lastError", lastError);
        } else {
            o.put("lastError", JSObject.NULL);
        }
        o.put("baseUrl", TeleCoreBackendPrefs.BASE_URL);
        o.put("port", TeleCoreBackendPrefs.PORT);
        o.put("autoStart", TeleCoreBackendPrefs.isAutoStart(context));
        o.put("wakeLock", TeleCoreBackendPrefs.isWakeLockEnabled(context));
        o.put("nativeLoaded", loaded);
        String loadError = TeleCoreBackendNative.getLoadError();
        o.put("nativeLoadError", loadError != null ? loadError : JSObject.NULL);
        boolean notificationsEnabled = false;
        try {
            notificationsEnabled = NotificationManagerCompat.from(context).areNotificationsEnabled();
        } catch (Throwable ignored) {
            notificationsEnabled = false;
        }
        o.put("notificationsEnabled", notificationsEnabled);
        return o;
    }
}
