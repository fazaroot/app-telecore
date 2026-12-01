package com.telecore.app;

import android.app.ActivityManager;
import android.content.Context;
import android.os.Build;
import android.os.PowerManager;
import android.os.StatFs;

import com.getcapacitor.JSArray;
import com.getcapacitor.JSObject;

import java.io.File;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * Gerbang spesifikasi mode on-device. Hasil terstruktur per item
 * {id, label, status: pass|warning|fail, detail} + eligible + warnings.
 *
 * Syarat keras (gagal = tidak eligible):
 *   - Android SDK >= 26
 *   - ABI arm64-v8a tersedia
 *   - Library native telecore_backend bisa dimuat
 *   - RAM total >= 2 GB dan bukan lowRamDevice
 *   - Ruang kosong >= 200 MB
 * Peringatan (tetap eligible):
 *   - RAM total < 4 GB
 *   - Ruang kosong < 500 MB
 *   - Optimasi baterai aktif untuk aplikasi ini
 */
final class SpecGate {

    static final long RAM_MIN_BYTES = 2L * 1024 * 1024 * 1024;
    static final long RAM_WARN_BYTES = 4L * 1024 * 1024 * 1024;
    static final long STORAGE_MIN_BYTES = 200L * 1024 * 1024;
    static final long STORAGE_WARN_BYTES = 500L * 1024 * 1024;

    static final class Item {
        final String id;
        final String label;
        final String status; // pass | warning | fail
        final String detail;
        final boolean hard;

        Item(String id, String label, String status, String detail, boolean hard) {
            this.id = id;
            this.label = label;
            this.status = status;
            this.detail = detail;
            this.hard = hard;
        }

        JSObject toJson() {
            JSObject o = new JSObject();
            o.put("id", id);
            o.put("label", label);
            o.put("status", status);
            o.put("detail", detail);
            return o;
        }
    }

    static final class Result {
        final List<Item> items = new ArrayList<>();
        boolean eligible = true;
        // Fakta mentah untuk evaluasi ulang di frontend.
        int sdkInt;
        List<String> abis = new ArrayList<>();
        boolean nativeLoaded;
        String nativeLoadError;
        long totalRamBytes;
        boolean lowRamDevice;
        long freeBytes;
        boolean batteryOptimizationActive;

        List<String> warnings() {
            List<String> out = new ArrayList<>();
            for (Item item : items) {
                if ("warning".equals(item.status)) {
                    out.add(item.detail);
                }
            }
            return out;
        }

        /** Pesan Bahasa Indonesia untuk penolakan start (syarat keras pertama yang gagal). */
        String firstFailureMessage() {
            for (Item item : items) {
                if (item.hard && "fail".equals(item.status)) {
                    return "Backend perangkat tidak dapat dimulai: " + item.detail;
                }
            }
            return "Backend perangkat tidak dapat dimulai: spesifikasi perangkat tidak memenuhi syarat.";
        }

        JSObject toJson() {
            JSObject o = new JSObject();
            o.put("eligible", eligible);
            JSArray arr = new JSArray();
            for (Item item : items) {
                arr.put(item.toJson());
            }
            o.put("items", arr);
            JSArray warn = new JSArray();
            for (String w : warnings()) {
                warn.put(w);
            }
            o.put("warnings", warn);
            JSObject raw = new JSObject();
            raw.put("sdkInt", sdkInt);
            JSArray abiArr = new JSArray();
            for (String abi : abis) {
                abiArr.put(abi);
            }
            raw.put("abis", abiArr);
            raw.put("nativeLoaded", nativeLoaded);
            if (nativeLoadError != null) {
                raw.put("nativeLoadError", nativeLoadError);
            }
            raw.put("totalRamBytes", totalRamBytes);
            raw.put("lowRamDevice", lowRamDevice);
            raw.put("freeBytes", freeBytes);
            raw.put("batteryOptimizationActive", batteryOptimizationActive);
            o.put("raw", raw);
            return o;
        }
    }

    private SpecGate() {}

    static Result evaluate(Context context) {
        Result r = new Result();

        // Android SDK >= 26 (keras)
        r.sdkInt = Build.VERSION.SDK_INT;
        boolean sdkOk = r.sdkInt >= 26;
        r.items.add(new Item(
                "android_sdk",
                "Versi Android",
                sdkOk ? "pass" : "fail",
                sdkOk
                        ? "Android API " + r.sdkInt + " (minimal 26)."
                        : "Android API " + r.sdkInt + " di bawah minimal 26 (Android 8.0).",
                true));

        // ABI arm64-v8a (keras)
        r.abis = Arrays.asList(Build.SUPPORTED_ABIS);
        boolean abiOk = r.abis.contains("arm64-v8a");
        r.items.add(new Item(
                "abi_arm64",
                "Arsitektur arm64",
                abiOk ? "pass" : "fail",
                abiOk
                        ? "ABI arm64-v8a tersedia."
                        : "Perangkat tidak menyediakan ABI arm64-v8a (tersedia: " + joinAbis(r.abis) + ").",
                true));

        // Library native bisa dimuat (keras)
        r.nativeLoaded = TeleCoreBackendNative.ensureLoaded();
        r.nativeLoadError = TeleCoreBackendNative.getLoadError();
        r.items.add(new Item(
                "native_library",
                "Library backend native",
                r.nativeLoaded ? "pass" : "fail",
                r.nativeLoaded
                        ? "Library telecore_backend berhasil dimuat."
                        : "Library telecore_backend tidak dapat dimuat: "
                                + (r.nativeLoadError != null ? r.nativeLoadError : "tidak diketahui"),
                true));

        // RAM total (keras < 2 GB, peringatan < 4 GB) + lowRamDevice (keras)
        ActivityManager am = (ActivityManager) context.getSystemService(Context.ACTIVITY_SERVICE);
        long totalRam = 0;
        boolean lowRam = false;
        if (am != null) {
            ActivityManager.MemoryInfo mi = new ActivityManager.MemoryInfo();
            am.getMemoryInfo(mi);
            totalRam = mi.totalMem;
            lowRam = am.isLowRamDevice();
        }
        r.totalRamBytes = totalRam;
        r.lowRamDevice = lowRam;
        String ramStatus;
        String ramDetail;
        if (totalRam > 0 && totalRam < RAM_MIN_BYTES) {
            ramStatus = "fail";
            ramDetail = "RAM total " + formatGb(totalRam) + " di bawah minimal 2 GB.";
        } else if (totalRam > 0 && totalRam < RAM_WARN_BYTES) {
            ramStatus = "warning";
            ramDetail = "RAM total " + formatGb(totalRam) + " di bawah 4 GB; backend mungkin terasa lambat.";
        } else {
            ramStatus = "pass";
            ramDetail = "RAM total " + formatGb(totalRam) + ".";
        }
        r.items.add(new Item("ram_total", "RAM total", ramStatus, ramDetail, true));
        r.items.add(new Item(
                "low_ram_device",
                "Perangkat low-RAM",
                lowRam ? "fail" : "pass",
                lowRam
                        ? "Perangkat terdeteksi sebagai lowRamDevice; backend lokal tidak didukung."
                        : "Bukan perangkat low-RAM.",
                true));

        // Ruang kosong (keras < 200 MB, peringatan < 500 MB)
        long free = 0;
        try {
            File filesDir = context.getFilesDir();
            StatFs stat = new StatFs(filesDir.getAbsolutePath());
            free = stat.getAvailableBytes();
        } catch (Throwable ignored) {
            free = 0;
        }
        r.freeBytes = free;
        String storageStatus;
        String storageDetail;
        if (free < STORAGE_MIN_BYTES) {
            storageStatus = "fail";
            storageDetail = "Ruang kosong " + formatMb(free) + " di bawah minimal 200 MB.";
        } else if (free < STORAGE_WARN_BYTES) {
            storageStatus = "warning";
            storageDetail = "Ruang kosong " + formatMb(free) + " di bawah 500 MB; data bot bisa cepat penuh.";
        } else {
            storageStatus = "pass";
            storageDetail = "Ruang kosong " + formatMb(free) + ".";
        }
        r.items.add(new Item("free_storage", "Ruang penyimpanan", storageStatus, storageDetail, true));

        // Optimasi baterai aktif (peringatan)
        boolean batteryActive = true;
        try {
            PowerManager pm = (PowerManager) context.getSystemService(Context.POWER_SERVICE);
            if (pm != null) {
                batteryActive = !pm.isIgnoringBatteryOptimizations(context.getPackageName());
            }
        } catch (Throwable ignored) {
            batteryActive = true;
        }
        r.batteryOptimizationActive = batteryActive;
        r.items.add(new Item(
                "battery_optimization",
                "Optimasi baterai",
                batteryActive ? "warning" : "pass",
                batteryActive
                        ? "Optimasi baterai aktif; sistem dapat menghentikan backend saat aplikasi di latar belakang."
                        : "Aplikasi dikecualikan dari optimasi baterai.",
                false));

        r.eligible = true;
        for (Item item : r.items) {
            if (item.hard && "fail".equals(item.status)) {
                r.eligible = false;
                break;
            }
        }
        return r;
    }

    private static String joinAbis(List<String> abis) {
        if (abis == null || abis.isEmpty()) {
            return "tidak diketahui";
        }
        return String.join(", ", abis);
    }

    private static String formatGb(long bytes) {
        return String.format(java.util.Locale.US, "%.1f GB", bytes / 1073741824.0);
    }

    private static String formatMb(long bytes) {
        return String.format(java.util.Locale.US, "%.0f MB", bytes / 1048576.0);
    }
}
