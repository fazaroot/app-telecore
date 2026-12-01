package com.telecore.app;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;

import androidx.core.app.NotificationManagerCompat;

import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;

/**
 * Plugin Capacitor "TeleCoreBackend" — jembatan UI ke backend on-device.
 *
 * Metode:
 *   - getSpecs     → {eligible, items:[{id,label,status,detail}], warnings, raw:{...}}
 *   - start        → status backend; menolak (Bahasa Indonesia) bila syarat keras gagal
 *   - stop         → status backend
 *   - status       → {state, running, lastError, baseUrl, port, autoStart, wakeLock,
 *                     nativeLoaded, nativeLoadError, notificationsEnabled}
 *   - getConnection→ {baseUrl: "http://127.0.0.1:1945", apiKey}
 *   - setAutoStart → {autoStart?, wakeLock?} lalu status backend
 *
 * Secret lokal tidak pernah di-log. Library native tidak dimuat di load()
 * agar aplikasi tetap bisa dibuka di perangkat non-arm64.
 */
@CapacitorPlugin(name = "TeleCoreBackend")
public class TeleCoreBackendPlugin extends Plugin {

    private static final long START_POLL_INTERVAL_MS = 200;
    private static final long START_POLL_TIMEOUT_MS = 5000;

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

    private JSObject buildStatus(Context context) {
        TeleCoreBackendNative nativeBackend = TeleCoreBackendNative.getInstance();
        boolean loaded = TeleCoreBackendNative.isLoaded();
        boolean running = nativeBackend.isBackendRunning();
        String lastError = TeleCoreBackendPrefs.getLastError(context);
        if (lastError == null && loaded) {
            lastError = nativeBackend.lastBackendError();
        }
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
