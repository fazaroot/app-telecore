package com.telecore.app;

import java.util.ArrayList;
import java.util.List;

/**
 * Kebijakan supervisor backend lokal TeleCore (v1.6) — kelas murni tanpa
 * dependensi Android agar dapat diuji di JVM.
 *
 * Semantik:
 *   - Sehat (native berjalan DAN health OK) -> tidak ada restart, kegagalan
 *     berurutan direset.
 *   - Native mati -> restart (setelah backoff bila ada).
 *   - Health gagal 1x -> belum restart; 2x berurutan -> restart.
 *   - Restart dibatasi backoff dan maksimal {@link #MAX_RESTARTS_PER_HOUR}
 *     per jendela bergeser 1 jam.
 *   - userStopped menekan restart sampai onUserStart dipanggil.
 *   - supervisorEnabled=false menekan restart otomatis.
 *
 * Backoff: setelah restart ke-N dalam jendela 1 jam, restart berikutnya
 * paling cepat boleh dilakukan setelah BACKOFF_MS[min(N-1, 3)] —
 * restart ke-1: 30s, ke-2: 60s, ke-3: 120s, ke-4 dan ke-5: 300s.
 * Restart pertama (belum ada restart dalam jendela) tidak menunggu backoff.
 *
 * Semua metode disinkronkan; aman dipanggil dari thread mana pun.
 */
final class SupervisorPolicy {

    static final long CHECK_INTERVAL_MS = 60_000L;
    static final int HEALTH_FAILURES_TO_RESTART = 2;
    static final int MAX_RESTARTS_PER_HOUR = 5;
    static final long WINDOW_MS = 3_600_000L;
    static final long[] BACKOFF_MS = {30_000L, 60_000L, 120_000L, 300_000L};

    // Alasan keputusan / restart (Bahasa Indonesia, siap ditampilkan di UI).
    static final String REASON_HEALTHY = "Backend sehat";
    static final String REASON_NATIVE_STOPPED = "Backend native berhenti";
    static final String REASON_HEALTH_FAILED = "Pemeriksaan kesehatan gagal 2 kali berurutan";
    static final String REASON_HEALTH_FAILURE_PENDING = "Pemeriksaan kesehatan gagal 1 kali";
    static final String REASON_BACKOFF = "Menunggu backoff sebelum restart";
    static final String REASON_RATE_LIMITED = "Batas restart per jam tercapai";
    static final String REASON_USER_STOPPED = "Backend dihentikan pengguna";
    static final String REASON_NOT_EXPECTED = "Backend tidak diharapkan berjalan";
    static final String REASON_SUPERVISOR_DISABLED = "Supervisor nonaktif";
    static final String REASON_MANUAL = "Restart manual";
    static final String REASON_START_FAILED = "Backend gagal dimulai";

    enum Action {
        NONE,
        RESTART
    }

    /** Hasil evaluasi supervisor untuk satu pemeriksaan. */
    static final class Decision {
        final Action action;
        final String reason;
        final long nextCheckDelayMs;

        Decision(Action action, String reason, long nextCheckDelayMs) {
            this.action = action;
            this.reason = reason;
            this.nextCheckDelayMs = nextCheckDelayMs;
        }
    }

    private boolean supervisorEnabled = true;
    private boolean userStopped = false;
    private boolean expectedRunning = false;
    private int consecutiveHealthFailures = 0;
    private final List<Long> restartTimestamps = new ArrayList<>();
    private long nextRestartAtMs = 0L;
    private long lastRestartAtMs = 0L;
    private String lastRestartReason = null;
    private long lastHealthOkAtMs = 0L;

    SupervisorPolicy() {}

    /**
     * Memulihkan state dari penyimpanan persisten (dipakai service saat
     * dibuat ulang). Nilai 0/null berarti belum pernah terjadi.
     */
    synchronized void restore(
            boolean enabled,
            boolean stopped,
            boolean expected,
            List<Long> timestamps,
            long nextRestartAt,
            long lastRestartAt,
            String lastReason,
            long lastHealthOkAt) {
        supervisorEnabled = enabled;
        userStopped = stopped;
        expectedRunning = expected;
        consecutiveHealthFailures = 0;
        restartTimestamps.clear();
        if (timestamps != null) {
            restartTimestamps.addAll(timestamps);
        }
        nextRestartAtMs = nextRestartAt;
        lastRestartAtMs = lastRestartAt;
        lastRestartReason = lastReason;
        lastHealthOkAtMs = lastHealthOkAt;
    }

    /** Pengguna memulai backend: restart otomatis boleh lagi, backoff direset. */
    synchronized void onUserStart(long nowMs) {
        userStopped = false;
        expectedRunning = true;
        consecutiveHealthFailures = 0;
        nextRestartAtMs = 0L;
    }

    /** Pengguna menghentikan backend: tidak ada restart otomatis. */
    synchronized void onUserStop() {
        userStopped = true;
        expectedRunning = false;
        consecutiveHealthFailures = 0;
    }

    synchronized void setEnabled(boolean enabled) {
        supervisorEnabled = enabled;
    }

    synchronized boolean isSupervisorEnabled() {
        return supervisorEnabled;
    }

    synchronized boolean isUserStopped() {
        return userStopped;
    }

    synchronized boolean isExpectedRunning() {
        return expectedRunning;
    }

    synchronized int getConsecutiveHealthFailures() {
        return consecutiveHealthFailures;
    }

    synchronized long getNextRestartAtMs() {
        return nextRestartAtMs;
    }

    synchronized long getLastRestartAtMs() {
        return lastRestartAtMs;
    }

    synchronized String getLastRestartReason() {
        return lastRestartReason;
    }

    synchronized long getLastHealthOkAtMs() {
        return lastHealthOkAtMs;
    }

    /** Salinan timestamp restart yang masih dalam jendela 1 jam pada nowMs. */
    synchronized List<Long> getRestartTimestamps(long nowMs) {
        prune(nowMs);
        return new ArrayList<>(restartTimestamps);
    }

    synchronized int restartCountInWindow(long nowMs) {
        prune(nowMs);
        return restartTimestamps.size();
    }

    /** Health terkonfirmasi OK: reset kegagalan berurutan. */
    synchronized void recordHealthOk(long nowMs) {
        consecutiveHealthFailures = 0;
        lastHealthOkAtMs = nowMs;
    }

    /**
     * Mencatat satu restart yang baru dilakukan dan menjadwalkan backoff
     * untuk restart berikutnya.
     */
    synchronized void recordRestart(long nowMs, String reason) {
        prune(nowMs);
        restartTimestamps.add(nowMs);
        lastRestartAtMs = nowMs;
        lastRestartReason = reason;
        consecutiveHealthFailures = 0;
        nextRestartAtMs = nowMs + backoffAfterRestartCount(restartTimestamps.size());
    }

    /**
     * Backoff setelah restart ke-count dalam jendela 1 jam:
     * 1 -> 30s, 2 -> 60s, 3 -> 120s, 4+ -> 300s.
     */
    static long backoffAfterRestartCount(int count) {
        if (count <= 0) {
            return 0L;
        }
        return BACKOFF_MS[Math.min(count - 1, BACKOFF_MS.length - 1)];
    }

    /**
     * Mengevaluasi satu pemeriksaan supervisor.
     *
     * @param nowMs waktu sekarang (epoch ms)
     * @param nativeRunning apakah proses native backend berjalan
     * @param healthOk apakah GET /api/health mengembalikan 200
     */
    synchronized Decision evaluate(long nowMs, boolean nativeRunning, boolean healthOk) {
        prune(nowMs);
        boolean healthy = nativeRunning && healthOk;
        if (healthy) {
            consecutiveHealthFailures = 0;
            lastHealthOkAtMs = nowMs;
            return new Decision(Action.NONE, REASON_HEALTHY, CHECK_INTERVAL_MS);
        }
        if (nativeRunning) {
            // Native hidup tetapi health gagal.
            consecutiveHealthFailures++;
        }

        if (userStopped) {
            return new Decision(Action.NONE, REASON_USER_STOPPED, CHECK_INTERVAL_MS);
        }
        if (!expectedRunning) {
            return new Decision(Action.NONE, REASON_NOT_EXPECTED, CHECK_INTERVAL_MS);
        }
        if (!supervisorEnabled) {
            return new Decision(Action.NONE, REASON_SUPERVISOR_DISABLED, CHECK_INTERVAL_MS);
        }

        String restartReason;
        if (!nativeRunning) {
            restartReason = REASON_NATIVE_STOPPED;
        } else if (consecutiveHealthFailures >= HEALTH_FAILURES_TO_RESTART) {
            restartReason = REASON_HEALTH_FAILED;
        } else {
            return new Decision(Action.NONE, REASON_HEALTH_FAILURE_PENDING, CHECK_INTERVAL_MS);
        }

        if (restartTimestamps.size() >= MAX_RESTARTS_PER_HOUR) {
            return new Decision(Action.NONE, REASON_RATE_LIMITED, CHECK_INTERVAL_MS);
        }
        if (nowMs < nextRestartAtMs) {
            return new Decision(Action.NONE, REASON_BACKOFF, nextRestartAtMs - nowMs);
        }
        return new Decision(Action.RESTART, restartReason, CHECK_INTERVAL_MS);
    }

    /** Membuang timestamp restart yang sudah keluar dari jendela 1 jam. */
    private void prune(long nowMs) {
        long cutoff = nowMs - WINDOW_MS;
        restartTimestamps.removeIf(ts -> ts <= cutoff);
    }
}
