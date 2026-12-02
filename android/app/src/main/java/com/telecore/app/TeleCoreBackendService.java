package com.telecore.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.PowerManager;

import androidx.core.app.NotificationCompat;

import java.io.File;
import java.net.HttpURLConnection;
import java.net.URL;

/**
 * Foreground service yang menjalankan backend Rust lokal TeleCore
 * (bind 127.0.0.1:1945) selama mode on-device aktif, sekaligus supervisor
 * (v1.6) yang menjaga backend tetap hidup.
 *
 * - Notifikasi persisten + START_STICKY.
 * - foregroundServiceType specialUse (subtype local_telegram_bot_backend)
 *   sesuai targetSdk 35.
 * - Kegagalan startForeground ditangani jujur: dicatat sebagai error/status,
 *   service berhenti sendiri, aplikasi tidak crash.
 * - Kegagalan start native TIDAK menghentikan service selama foreground
 *   berhasil: error dicatat dan restart dijadwalkan lewat SupervisorPolicy.
 * - Loop pengawasan tiap 60 detik di thread latar: sehat berarti native
 *   berjalan DAN GET /api/health == 200. Keputusan restart mengikuti
 *   SupervisorPolicy (backoff 30/60/120/300s, maks 5 restart/jam).
 * - ACTION_STOP (pengguna) menekan restart otomatis sampai ACTION_START
 *   atau ACTION_RESTART berikutnya. Restart sistem (intent null) hanya
 *   memulai backend bila backend diharapkan berjalan dan tidak dihentikan
 *   pengguna.
 * - Partial WakeLock hanya selama backend lokal berjalan dan hanya bila
 *   toggle WakeLock aktif (default on).
 * - Secret lokal tidak pernah ditulis ke log.
 */
public class TeleCoreBackendService extends Service {

    static final String ACTION_START = "com.telecore.app.action.START_BACKEND";
    static final String ACTION_STOP = "com.telecore.app.action.STOP_BACKEND";
    static final String ACTION_RESTART = "com.telecore.app.action.RESTART_BACKEND";
    static final String ACTION_REFRESH_WAKE_LOCK = "com.telecore.app.action.REFRESH_WAKE_LOCK";

    private static final String CHANNEL_ID = "telecore_backend";
    private static final int NOTIFICATION_ID = 1945;
    private static final String WAKE_LOCK_TAG = "TeleCore:BackendWakeLock";
    private static final String NOTIFICATION_RUNNING = "Backend lokal berjalan di 127.0.0.1:1945";
    private static final int HEALTH_TIMEOUT_MS = 3000;
    private static final long MIN_CHECK_DELAY_MS = 5000L;

    private PowerManager.WakeLock wakeLock;
    private boolean foregroundStarted = false;
    private boolean backendStarted = false;
    private boolean supervising = false;
    private String currentNotificationText = null;

    private final SupervisorPolicy policy = new SupervisorPolicy();
    private HandlerThread supervisorThread;
    private Handler supervisorHandler;

    private final Runnable supervisorCheck = new Runnable() {
        @Override
        public void run() {
            performSupervisorCheck();
        }
    };

    static void start(Context context) {
        Intent intent = new Intent(context, TeleCoreBackendService.class);
        intent.setAction(ACTION_START);
        context.startForegroundService(intent);
    }

    static void restart(Context context) {
        Intent intent = new Intent(context, TeleCoreBackendService.class);
        intent.setAction(ACTION_RESTART);
        context.startForegroundService(intent);
    }

    static void stop(Context context) {
        Intent intent = new Intent(context, TeleCoreBackendService.class);
        intent.setAction(ACTION_STOP);
        try {
            context.startService(intent);
        } catch (Throwable ignored) {
            context.stopService(new Intent(context, TeleCoreBackendService.class));
        }
    }

    static void refreshWakeLock(Context context) {
        Intent intent = new Intent(context, TeleCoreBackendService.class);
        intent.setAction(ACTION_REFRESH_WAKE_LOCK);
        try {
            context.startService(intent);
        } catch (Throwable ignored) {
            // Service tidak berjalan — WakeLock diterapkan saat start berikutnya.
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onCreate() {
        super.onCreate();
        createNotificationChannel();
        loadPolicyFromPrefs();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent != null ? intent.getAction() : null;
        if (ACTION_STOP.equals(action)) {
            handleUserStop();
            return START_NOT_STICKY;
        }
        if (ACTION_REFRESH_WAKE_LOCK.equals(action)) {
            if (supervising) {
                // Service aktif sebagai supervisor (backend mungkin sedang
                // menunggu restart); jangan berhenti hanya karena backend
                // sesaat tidak berjalan.
                applyWakeLock();
                return START_STICKY;
            }
            stopSelf();
            return START_NOT_STICKY;
        }
        if (ACTION_START.equals(action)) {
            return handleUserStart(false);
        }
        if (ACTION_RESTART.equals(action)) {
            return handleUserStart(true);
        }
        // Restart sistem (intent null) atau aksi tak dikenal: hanya mulai
        // backend bila diharapkan berjalan dan tidak dihentikan pengguna.
        loadPolicyFromPrefs();
        if (!TeleCoreBackendPrefs.isExpectedRunning(this) || policy.isUserStopped()) {
            stopSelf();
            return START_NOT_STICKY;
        }
        if (!ensureForeground()) {
            stopSelf();
            return START_NOT_STICKY;
        }
        supervising = true;
        ensureSupervisorThread();
        if (!startBackendInternal()) {
            scheduleAfterStartFailure();
        } else {
            scheduleNextCheck(SupervisorPolicy.CHECK_INTERVAL_MS);
        }
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        stopSupervisorLoop();
        releaseWakeLock();
        if (backendStarted) {
            TeleCoreBackendNative.getInstance().stopBackend();
            backendStarted = false;
        }
        super.onDestroy();
    }

    /**
     * ACTION_START (manualRestart=false) dan ACTION_RESTART (true).
     * Keduanya menandai backend diharapkan berjalan dan mereset backoff;
     * restart manual juga me-restart native sekarang juga.
     */
    private int handleUserStart(boolean manualRestart) {
        long now = System.currentTimeMillis();
        loadPolicyFromPrefs();
        policy.onUserStart(now);
        TeleCoreBackendPrefs.setUserStopped(this, false);
        TeleCoreBackendPrefs.setBackendStartedAt(this, now);
        persistPolicy();

        if (!ensureForeground()) {
            // startForeground gagal (mis. dibatasi sistem dari background):
            // catat error dan berhenti tanpa crash.
            stopSelf();
            return START_NOT_STICKY;
        }
        supervising = true;
        ensureSupervisorThread();

        if (manualRestart) {
            performRestart(SupervisorPolicy.REASON_MANUAL);
            scheduleNextCheck(SupervisorPolicy.CHECK_INTERVAL_MS);
            return START_STICKY;
        }
        if (TeleCoreBackendNative.getInstance().isBackendRunning()) {
            backendStarted = true;
            applyWakeLock();
            updateNotification(NOTIFICATION_RUNNING);
            scheduleNextCheck(SupervisorPolicy.CHECK_INTERVAL_MS);
            return START_STICKY;
        }
        if (!startBackendInternal()) {
            scheduleAfterStartFailure();
        } else {
            scheduleNextCheck(SupervisorPolicy.CHECK_INTERVAL_MS);
        }
        return START_STICKY;
    }

    /** ACTION_STOP: pengguna menghentikan backend; supervisor berhenti total. */
    private void handleUserStop() {
        loadPolicyFromPrefs();
        policy.onUserStop();
        TeleCoreBackendPrefs.setUserStopped(this, true);
        persistPolicy();
        supervising = false;
        stopSupervisorLoop();
        releaseWakeLock();
        if (backendStarted || TeleCoreBackendNative.getInstance().isBackendRunning()) {
            TeleCoreBackendNative.getInstance().stopBackend();
        }
        backendStarted = false;
        if (foregroundStarted) {
            try {
                stopForeground(STOP_FOREGROUND_REMOVE);
            } catch (Throwable ignored) {
                // Abaikan — service tetap dihentikan di bawah.
            }
            foregroundStarted = false;
        }
        stopSelf();
    }

    /** Memulai foreground; false bila sistem menolak (error dicatat). */
    private boolean ensureForeground() {
        if (foregroundStarted) {
            return true;
        }
        try {
            Notification notification = buildNotification(NOTIFICATION_RUNNING);
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(
                        NOTIFICATION_ID,
                        notification,
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            } else {
                startForeground(NOTIFICATION_ID, notification);
            }
            foregroundStarted = true;
            currentNotificationText = NOTIFICATION_RUNNING;
            return true;
        } catch (Throwable t) {
            TeleCoreBackendPrefs.setLastError(
                    this,
                    "Gagal memulai foreground service: " + TeleCoreBackendNative.sanitize(t.getMessage()));
            return false;
        }
    }

    /**
     * Memulai backend native. Mengembalikan true bila backend berjalan.
     * Kegagalan TIDAK menghentikan service; pemanggil menjadwalkan restart
     * lewat SupervisorPolicy.
     */
    private boolean startBackendInternal() {
        TeleCoreBackendNative nativeBackend = TeleCoreBackendNative.getInstance();
        if (nativeBackend.isBackendRunning()) {
            backendStarted = true;
            applyWakeLock();
            return true;
        }
        File dataDir = new File(getFilesDir(), TeleCoreBackendPrefs.DATA_DIR_NAME);
        if (!dataDir.exists() && !dataDir.mkdirs()) {
            backendStarted = false;
            TeleCoreBackendPrefs.setLastError(this, "Gagal membuat direktori data backend lokal.");
            return false;
        }
        String[] secrets = TeleCoreBackendPrefs.getOrCreateSecrets(this);
        boolean ok = nativeBackend.startBackend(
                dataDir.getAbsolutePath(), TeleCoreBackendPrefs.PORT, secrets[0], secrets[1]);
        if (ok && nativeBackend.isBackendRunning()) {
            backendStarted = true;
            TeleCoreBackendPrefs.setBackendStartedAt(this, System.currentTimeMillis());
            TeleCoreBackendPrefs.setLastError(this, null);
            applyWakeLock();
            updateNotification(NOTIFICATION_RUNNING);
            return true;
        }
        backendStarted = false;
        String err = nativeBackend.lastBackendError();
        TeleCoreBackendPrefs.setLastError(
                this, err != null ? err : "Backend lokal gagal dimulai.");
        return false;
    }

    /**
     * Start native gagal tetapi foreground berhasil: catat lewat policy dan
     * jadwalkan pemeriksaan berikutnya (restart pertama menunggu backoff
     * awal 30 detik agar tidak berputar ketat).
     */
    private void scheduleAfterStartFailure() {
        long now = System.currentTimeMillis();
        SupervisorPolicy.Decision decision = policy.evaluate(now, false, false);
        persistPolicy();
        long delay;
        if (decision.action == SupervisorPolicy.Action.RESTART) {
            delay = SupervisorPolicy.BACKOFF_MS[0];
        } else {
            delay = clampCheckDelay(decision.nextCheckDelayMs);
        }
        updateNotification("Backend lokal belum berjalan; supervisor akan mencoba lagi.");
        scheduleNextCheck(delay);
    }

    /** Satu pemeriksaan supervisor; berjalan di thread latar. */
    private void performSupervisorCheck() {
        if (!supervising) {
            return;
        }
        // Sinkronkan toggle supervisor dari prefs agar perubahan lewat plugin
        // berlaku tanpa menunggu service dibuat ulang.
        policy.setEnabled(TeleCoreBackendPrefs.isSupervisorEnabled(this));

        TeleCoreBackendNative nativeBackend = TeleCoreBackendNative.getInstance();
        boolean nativeRunning = nativeBackend.isBackendRunning();
        boolean healthOk = nativeRunning && httpHealthOk();
        long now = System.currentTimeMillis();

        if (nativeRunning && !backendStarted) {
            backendStarted = true;
            applyWakeLock();
        }
        if (healthOk) {
            policy.recordHealthOk(now);
            TeleCoreBackendPrefs.setLastHealthOkAt(this, now);
            if (!NOTIFICATION_RUNNING.equals(currentNotificationText)) {
                updateNotification(NOTIFICATION_RUNNING);
            }
        }

        SupervisorPolicy.Decision decision = policy.evaluate(now, nativeRunning, healthOk);
        persistPolicy();

        if (decision.action == SupervisorPolicy.Action.RESTART) {
            performRestart(decision.reason);
            scheduleNextCheck(SupervisorPolicy.CHECK_INTERVAL_MS);
        } else {
            scheduleNextCheck(clampCheckDelay(decision.nextCheckDelayMs));
        }
    }

    /** Me-restart backend native dan mencatat restart ke policy + prefs. */
    private void performRestart(String reason) {
        long restartNumber = TeleCoreBackendPrefs.getRestartCountTotal(this) + 1;
        updateNotification("Memulai ulang backend lokal (ke-" + restartNumber + ")…");

        TeleCoreBackendNative.getInstance().stopBackend();
        backendStarted = false;
        releaseWakeLock();

        boolean ok = startBackendInternal();

        long now = System.currentTimeMillis();
        policy.recordRestart(now, reason);
        TeleCoreBackendPrefs.incrementRestartCountTotal(this);
        persistPolicy();

        if (ok) {
            updateNotification(NOTIFICATION_RUNNING);
        } else {
            updateNotification("Backend lokal belum berjalan; supervisor akan mencoba lagi.");
        }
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

    private void ensureSupervisorThread() {
        if (supervisorThread != null) {
            return;
        }
        supervisorThread = new HandlerThread("TeleCoreSupervisor");
        supervisorThread.start();
        supervisorHandler = new Handler(supervisorThread.getLooper());
    }

    private void scheduleNextCheck(long delayMs) {
        if (!supervising || supervisorHandler == null) {
            return;
        }
        supervisorHandler.removeCallbacks(supervisorCheck);
        supervisorHandler.postDelayed(supervisorCheck, delayMs);
    }

    private void stopSupervisorLoop() {
        if (supervisorHandler != null) {
            supervisorHandler.removeCallbacks(supervisorCheck);
            supervisorHandler = null;
        }
        if (supervisorThread != null) {
            supervisorThread.quitSafely();
            supervisorThread = null;
        }
    }

    private static long clampCheckDelay(long delayMs) {
        if (delayMs < MIN_CHECK_DELAY_MS) {
            return MIN_CHECK_DELAY_MS;
        }
        return Math.min(delayMs, SupervisorPolicy.CHECK_INTERVAL_MS);
    }

    /** Memuat state supervisor dari prefs ke policy. */
    private void loadPolicyFromPrefs() {
        policy.restore(
                TeleCoreBackendPrefs.isSupervisorEnabled(this),
                TeleCoreBackendPrefs.isUserStopped(this),
                TeleCoreBackendPrefs.isExpectedRunning(this),
                TeleCoreBackendPrefs.getRestartTimestamps(this),
                TeleCoreBackendPrefs.getNextRestartAt(this),
                TeleCoreBackendPrefs.getLastRestartAt(this),
                TeleCoreBackendPrefs.getLastRestartReason(this),
                TeleCoreBackendPrefs.getLastHealthOkAt(this));
    }

    /** Menyimpan state supervisor dari policy ke prefs (tanpa secret). */
    private void persistPolicy() {
        long now = System.currentTimeMillis();
        TeleCoreBackendPrefs.setSupervisorEnabled(this, policy.isSupervisorEnabled());
        TeleCoreBackendPrefs.setUserStopped(this, policy.isUserStopped());
        TeleCoreBackendPrefs.setRestartTimestamps(this, policy.getRestartTimestamps(now));
        TeleCoreBackendPrefs.setNextRestartAt(this, policy.getNextRestartAtMs());
        TeleCoreBackendPrefs.setLastRestartAt(this, policy.getLastRestartAtMs());
        TeleCoreBackendPrefs.setLastRestartReason(this, policy.getLastRestartReason());
    }

    private void applyWakeLock() {
        if (!backendStarted) {
            releaseWakeLock();
            return;
        }
        if (!TeleCoreBackendPrefs.isWakeLockEnabled(this)) {
            releaseWakeLock();
            return;
        }
        try {
            if (wakeLock == null) {
                PowerManager pm = (PowerManager) getSystemService(Context.POWER_SERVICE);
                if (pm == null) {
                    return;
                }
                wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, WAKE_LOCK_TAG);
                wakeLock.setReferenceCounted(false);
            }
            if (!wakeLock.isHeld()) {
                wakeLock.acquire();
            }
        } catch (Throwable ignored) {
            // WakeLock gagal diperoleh — backend tetap berjalan tanpa WakeLock.
        }
    }

    private void releaseWakeLock() {
        try {
            if (wakeLock != null && wakeLock.isHeld()) {
                wakeLock.release();
            }
        } catch (Throwable ignored) {
            // Abaikan.
        }
    }

    private void createNotificationChannel() {
        NotificationManager nm = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
        if (nm == null) {
            return;
        }
        NotificationChannel channel = new NotificationChannel(
                CHANNEL_ID, "Backend TeleCore", NotificationManager.IMPORTANCE_LOW);
        channel.setDescription("Menjaga backend bot Telegram lokal tetap berjalan di perangkat ini.");
        nm.createNotificationChannel(channel);
    }

    private Notification buildNotification(String text) {
        Intent openIntent = new Intent(this, MainActivity.class);
        openIntent.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        PendingIntent contentIntent = PendingIntent.getActivity(
                this, 0, openIntent, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);

        Intent stopIntent = new Intent(this, TeleCoreBackendService.class);
        stopIntent.setAction(ACTION_STOP);
        PendingIntent stopPendingIntent = PendingIntent.getService(
                this, 1, stopIntent, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);

        return new NotificationCompat.Builder(this, CHANNEL_ID)
                .setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentTitle("TeleCore — backend perangkat")
                .setContentText(text)
                .setOngoing(true)
                .setContentIntent(contentIntent)
                .addAction(0, "Hentikan", stopPendingIntent)
                .build();
    }

    private void updateNotification(String text) {
        currentNotificationText = text;
        try {
            NotificationManager nm = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
            if (nm != null) {
                nm.notify(NOTIFICATION_ID, buildNotification(text));
            }
        } catch (Throwable ignored) {
            // Notifikasi tidak kritis untuk backend.
        }
    }
}
