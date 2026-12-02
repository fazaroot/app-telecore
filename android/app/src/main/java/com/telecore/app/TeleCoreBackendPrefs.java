package com.telecore.app;

import android.content.Context;
import android.content.SharedPreferences;

import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.List;

/**
 * Penyimpanan privat untuk backend on-device: secret lokal (API key +
 * encryption key), toggle auto-start / WakeLock, error terakhir, dan state
 * supervisor (v1.6).
 *
 * Secret dibuat sekali pada penyiapan pertama dengan SecureRandom 32 byte
 * (hex 64 karakter) dan disimpan di SharedPreferences privat aplikasi.
 * Nilainya TIDAK pernah ditulis ke log. File ini dikecualikan dari Android
 * backup lewat res/xml/backup_rules.xml dan data_extraction_rules.xml.
 *
 * State supervisor tidak memuat secret apa pun: hanya flag, hitungan, dan
 * timestamp. Nilai waktu 0 berarti belum pernah terjadi.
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
    // Supervisor (v1.6)
    private static final String KEY_SUPERVISOR_ENABLED = "supervisor_enabled";
    private static final String KEY_USER_STOPPED = "user_stopped";
    private static final String KEY_RESTART_COUNT_TOTAL = "restart_count_total";
    private static final String KEY_RESTART_TIMESTAMPS = "restart_timestamps";
    private static final String KEY_LAST_RESTART_AT = "last_restart_at";
    private static final String KEY_LAST_RESTART_REASON = "last_restart_reason";
    private static final String KEY_LAST_HEALTH_OK_AT = "last_health_ok_at";
    private static final String KEY_BACKEND_STARTED_AT = "backend_started_at";
    private static final String KEY_NEXT_RESTART_AT = "next_restart_at";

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

    // ---- Supervisor (v1.6) ----

    static boolean isSupervisorEnabled(Context context) {
        return prefs(context).getBoolean(KEY_SUPERVISOR_ENABLED, true);
    }

    static void setSupervisorEnabled(Context context, boolean enabled) {
        prefs(context).edit().putBoolean(KEY_SUPERVISOR_ENABLED, enabled).apply();
    }

    static boolean isUserStopped(Context context) {
        return prefs(context).getBoolean(KEY_USER_STOPPED, false);
    }

    static void setUserStopped(Context context, boolean stopped) {
        prefs(context).edit().putBoolean(KEY_USER_STOPPED, stopped).apply();
    }

    /**
     * Backend diharapkan berjalan bila pengguna belum menghentikannya dan
     * backend pernah dimulai (backend_started_at tercatat).
     */
    static boolean isExpectedRunning(Context context) {
        return !isUserStopped(context) && getBackendStartedAt(context) > 0;
    }

    static long getRestartCountTotal(Context context) {
        return prefs(context).getLong(KEY_RESTART_COUNT_TOTAL, 0L);
    }

    static void incrementRestartCountTotal(Context context) {
        SharedPreferences p = prefs(context);
        p.edit().putLong(KEY_RESTART_COUNT_TOTAL, p.getLong(KEY_RESTART_COUNT_TOTAL, 0L) + 1).apply();
    }

    /** Timestamp restart (epoch ms) dalam jendela 1 jam terakhir. */
    static List<Long> getRestartTimestamps(Context context) {
        List<Long> out = new ArrayList<>();
        String raw = prefs(context).getString(KEY_RESTART_TIMESTAMPS, null);
        if (raw == null || raw.isEmpty()) {
            return out;
        }
        for (String part : raw.split(",")) {
            try {
                long value = Long.parseLong(part.trim());
                if (value > 0) {
                    out.add(value);
                }
            } catch (NumberFormatException ignored) {
                // Lewati entri rusak; state supervisor tidak boleh membuat crash.
            }
        }
        return out;
    }

    static void setRestartTimestamps(Context context, List<Long> timestamps) {
        StringBuilder sb = new StringBuilder();
        if (timestamps != null) {
            for (Long ts : timestamps) {
                if (ts == null || ts <= 0) {
                    continue;
                }
                if (sb.length() > 0) {
                    sb.append(',');
                }
                sb.append(ts);
            }
        }
        prefs(context).edit().putString(KEY_RESTART_TIMESTAMPS, sb.toString()).apply();
    }

    static long getLastRestartAt(Context context) {
        return prefs(context).getLong(KEY_LAST_RESTART_AT, 0L);
    }

    static void setLastRestartAt(Context context, long epochMs) {
        prefs(context).edit().putLong(KEY_LAST_RESTART_AT, epochMs).apply();
    }

    static String getLastRestartReason(Context context) {
        return prefs(context).getString(KEY_LAST_RESTART_REASON, null);
    }

    static void setLastRestartReason(Context context, String reason) {
        if (reason == null) {
            prefs(context).edit().remove(KEY_LAST_RESTART_REASON).apply();
        } else {
            prefs(context)
                    .edit()
                    .putString(KEY_LAST_RESTART_REASON, TeleCoreBackendNative.sanitize(reason))
                    .apply();
        }
    }

    static long getLastHealthOkAt(Context context) {
        return prefs(context).getLong(KEY_LAST_HEALTH_OK_AT, 0L);
    }

    static void setLastHealthOkAt(Context context, long epochMs) {
        prefs(context).edit().putLong(KEY_LAST_HEALTH_OK_AT, epochMs).apply();
    }

    static long getBackendStartedAt(Context context) {
        return prefs(context).getLong(KEY_BACKEND_STARTED_AT, 0L);
    }

    static void setBackendStartedAt(Context context, long epochMs) {
        prefs(context).edit().putLong(KEY_BACKEND_STARTED_AT, epochMs).apply();
    }

    static long getNextRestartAt(Context context) {
        return prefs(context).getLong(KEY_NEXT_RESTART_AT, 0L);
    }

    static void setNextRestartAt(Context context, long epochMs) {
        prefs(context).edit().putLong(KEY_NEXT_RESTART_AT, epochMs).apply();
    }
}
