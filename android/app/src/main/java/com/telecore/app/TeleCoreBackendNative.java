package com.telecore.app;

/**
 * Jembatan JNI ke backend Rust lokal TeleCore (mode on-device, v1.5).
 *
 * Kontrak native (disediakan sisi backend):
 *   - Library: "telecore_backend" (System.loadLibrary)
 *   - boolean nativeStart(String dataDir, int port, String apiKey, String encryptionKey)
 *   - void    nativeStop()
 *   - boolean nativeIsRunning()
 *   - String  nativeLastError()
 *
 * Library TIDAK dimuat saat kelas ini pertama kali disentuh oleh MainActivity;
 * pemuatan hanya terjadi lewat {@link #ensureLoaded()} yang dipanggil plugin /
 * service. Kegagalan memuat (mis. perangkat non-arm64 atau .so belum dibundel)
 * ditangkap dan disimpan sebagai status, tidak pernah melempar crash.
 */
public final class TeleCoreBackendNative {

    private static volatile boolean loadAttempted = false;
    private static volatile boolean loaded = false;
    private static volatile String loadError = null;

    private TeleCoreBackendNative() {}

    // ---- Deklarasi native sesuai kontrak backend ----
    public native boolean nativeStart(String dataDir, int port, String apiKey, String encryptionKey);

    public native void nativeStop();

    public native boolean nativeIsRunning();

    public native String nativeLastError();

    private static final TeleCoreBackendNative INSTANCE = new TeleCoreBackendNative();

    public static TeleCoreBackendNative getInstance() {
        return INSTANCE;
    }

    /**
     * Mencoba memuat library native sekali (idempotent). Mengembalikan true
     * bila library berhasil dimuat. Kegagalan UnsatisfiedLinkError ditangkap;
     * pesan error disimpan dalam bentuk tersanitasi untuk gerbang spesifikasi.
     */
    public static synchronized boolean ensureLoaded() {
        if (loadAttempted) {
            return loaded;
        }
        loadAttempted = true;
        try {
            System.loadLibrary("telecore_backend");
            loaded = true;
            loadError = null;
        } catch (UnsatisfiedLinkError | SecurityException e) {
            loaded = false;
            loadError = sanitize(e.getMessage());
        } catch (Throwable t) {
            loaded = false;
            loadError = sanitize(t.getMessage());
        }
        return loaded;
    }

    public static boolean isLoaded() {
        return loaded;
    }

    /** Pesan error pemuatan library (tersanitasi), atau null bila berhasil. */
    public static String getLoadError() {
        return loadError;
    }

    /** Wrapper aman: false bila library tidak termuat. */
    public boolean startBackend(String dataDir, int port, String apiKey, String encryptionKey) {
        if (!ensureLoaded()) {
            return false;
        }
        try {
            return nativeStart(dataDir, port, apiKey, encryptionKey);
        } catch (Throwable t) {
            return false;
        }
    }

    /** Wrapper aman: no-op bila library tidak termuat. */
    public void stopBackend() {
        if (!loaded) {
            return;
        }
        try {
            nativeStop();
        } catch (Throwable ignored) {
            // Backend sudah berhenti / library bermasalah — abaikan.
        }
    }

    /** Wrapper aman: false bila library tidak termuat. */
    public boolean isBackendRunning() {
        if (!loaded) {
            return false;
        }
        try {
            return nativeIsRunning();
        } catch (Throwable t) {
            return false;
        }
    }

    /** Wrapper aman: error terakhir dari backend native, atau null. */
    public String lastBackendError() {
        if (!loaded) {
            return loadError;
        }
        try {
            String err = nativeLastError();
            return (err == null || err.isEmpty()) ? null : sanitize(err);
        } catch (Throwable t) {
            return sanitize(t.getMessage());
        }
    }

    /** Batasi panjang pesan dan buang karakter kontrol agar aman ditampilkan. */
    static String sanitize(String message) {
        if (message == null) {
            return "Library native tidak dapat dimuat.";
        }
        String cleaned = message.replaceAll("[\\p{Cntrl}]", " ").trim();
        if (cleaned.isEmpty()) {
            return "Library native tidak dapat dimuat.";
        }
        return cleaned.length() > 300 ? cleaned.substring(0, 300) : cleaned;
    }
}
