package com.telecore.app;

import android.content.Context;
import android.content.SharedPreferences;

import java.security.SecureRandom;

/**
 * Penyimpanan privat untuk backend on-device: secret lokal (API key +
 * encryption key), toggle auto-start / WakeLock, dan error terakhir.
 *
 * Secret dibuat sekali pada penyiapan pertama dengan SecureRandom 32 byte
 * (hex 64 karakter) dan disimpan di SharedPreferences privat aplikasi.
 * Nilainya TIDAK pernah ditulis ke log. File ini dikecualikan dari Android
 * backup lewat res/xml/backup_rules.xml dan data_extraction_rules.xml.
 */
final class TeleCoreBackendPrefs {

    static final int PORT = 1945;
    static final String BASE_URL = "http://127.0.0.1:1945";
    static final String DATA_DIR_NAME = "telecore-backend";

    private static final String PREFS_NAME = "telecore_backend";
    private static final String KEY_API_KEY = "api_key";
    private static final String KEY_ENCRYPTION_KEY = "encryption_key";
    private static final String KEY_AUTO_START = "auto_start";
    private static final String KEY_WAKE_LOCK = "wake_lock";
    private static final String KEY_LAST_ERROR = "last_error";

    private TeleCoreBackendPrefs() {}

    private static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
    }

    /**
     * Mengembalikan {apiKey, encryptionKey} lokal, membuat keduanya pada
     * penyiapan pertama bila belum ada. Nilai tidak pernah di-log.
     */
    static synchronized String[] getOrCreateSecrets(Context context) {
        SharedPreferences p = prefs(context);
        String apiKey = p.getString(KEY_API_KEY, null);
        String encryptionKey = p.getString(KEY_ENCRYPTION_KEY, null);
        if (apiKey == null || apiKey.isEmpty() || encryptionKey == null || encryptionKey.isEmpty()) {
            SecureRandom random = new SecureRandom();
            if (apiKey == null || apiKey.isEmpty()) {
                apiKey = randomHex(random);
            }
            if (encryptionKey == null || encryptionKey.isEmpty()) {
                encryptionKey = randomHex(random);
            }
            p.edit()
                    .putString(KEY_API_KEY, apiKey)
                    .putString(KEY_ENCRYPTION_KEY, encryptionKey)
                    .apply();
        }
        return new String[] {apiKey, encryptionKey};
    }

    private static String randomHex(SecureRandom random) {
        byte[] bytes = new byte[32];
        random.nextBytes(bytes);
        StringBuilder sb = new StringBuilder(64);
        for (byte b : bytes) {
            sb.append(Character.forDigit((b >> 4) & 0xF, 16));
            sb.append(Character.forDigit(b & 0xF, 16));
        }
        return sb.toString();
    }

    static boolean isAutoStart(Context context) {
        return prefs(context).getBoolean(KEY_AUTO_START, false);
    }

    static void setAutoStart(Context context, boolean enabled) {
        prefs(context).edit().putBoolean(KEY_AUTO_START, enabled).apply();
    }

    static boolean isWakeLockEnabled(Context context) {
        return prefs(context).getBoolean(KEY_WAKE_LOCK, true);
    }

    static void setWakeLockEnabled(Context context, boolean enabled) {
        prefs(context).edit().putBoolean(KEY_WAKE_LOCK, enabled).apply();
    }

    static String getLastError(Context context) {
        return prefs(context).getString(KEY_LAST_ERROR, null);
    }

    static void setLastError(Context context, String error) {
        if (error == null) {
            prefs(context).edit().remove(KEY_LAST_ERROR).apply();
        } else {
            prefs(context).edit().putString(KEY_LAST_ERROR, TeleCoreBackendNative.sanitize(error)).apply();
        }
    }
}
