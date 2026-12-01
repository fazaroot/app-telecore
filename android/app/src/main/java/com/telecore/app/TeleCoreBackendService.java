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
import android.os.IBinder;
import android.os.PowerManager;

import androidx.core.app.NotificationCompat;

import java.io.File;

/**
 * Foreground service yang menjalankan backend Rust lokal TeleCore
 * (bind 127.0.0.1:1945) selama mode on-device aktif.
 *
 * - Notifikasi persisten + START_STICKY.
 * - foregroundServiceType specialUse (subtype local_telegram_bot_backend)
 *   sesuai targetSdk 35.
 * - Kegagalan startForeground ditangani jujur: dicatat sebagai error/status,
 *   service berhenti sendiri, aplikasi tidak crash.
 * - Partial WakeLock hanya selama backend lokal berjalan dan hanya bila
 *   toggle WakeLock aktif (default on).
 */
public class TeleCoreBackendService extends Service {

    static final String ACTION_START = "com.telecore.app.action.START_BACKEND";
    static final String ACTION_STOP = "com.telecore.app.action.STOP_BACKEND";
    static final String ACTION_REFRESH_WAKE_LOCK = "com.telecore.app.action.REFRESH_WAKE_LOCK";

    private static final String CHANNEL_ID = "telecore_backend";
    private static final int NOTIFICATION_ID = 1945;
    private static final String WAKE_LOCK_TAG = "TeleCore:BackendWakeLock";

    private PowerManager.WakeLock wakeLock;
    private boolean foregroundStarted = false;
    private boolean backendStarted = false;

    static void start(Context context) {
        Intent intent = new Intent(context, TeleCoreBackendService.class);
        intent.setAction(ACTION_START);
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
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent != null ? intent.getAction() : null;
        if (ACTION_STOP.equals(action)) {
            stopBackendAndSelf();
            return START_NOT_STICKY;
        }
        if (ACTION_REFRESH_WAKE_LOCK.equals(action)) {
            if (backendStarted) {
                applyWakeLock();
            } else {
                stopSelf();
            }
            return START_STICKY;
        }
        // ACTION_START atau restart sistem (intent null) — mulai backend.
        if (!ensureForeground()) {
            // startForeground gagal (mis. dibatasi sistem dari background):
            // catat error dan berhenti tanpa crash.
            stopSelf();
            return START_NOT_STICKY;
        }
        startBackend();
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        releaseWakeLock();
        if (backendStarted) {
            TeleCoreBackendNative.getInstance().stopBackend();
            backendStarted = false;
        }
        super.onDestroy();
    }

    /** Memulai foreground; false bila sistem menolak (error dicatat). */
    private boolean ensureForeground() {
        if (foregroundStarted) {
            return true;
        }
        try {
            Notification notification = buildNotification("Backend lokal berjalan di 127.0.0.1:1945");
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(
                        NOTIFICATION_ID,
                        notification,
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            } else {
                startForeground(NOTIFICATION_ID, notification);
            }
            foregroundStarted = true;
            return true;
        } catch (Throwable t) {
            TeleCoreBackendPrefs.setLastError(
                    this,
                    "Gagal memulai foreground service: " + TeleCoreBackendNative.sanitize(t.getMessage()));
            return false;
        }
    }

    private void startBackend() {
        TeleCoreBackendNative nativeBackend = TeleCoreBackendNative.getInstance();
        if (nativeBackend.isBackendRunning()) {
            backendStarted = true;
            applyWakeLock();
            return;
        }
        File dataDir = new File(getFilesDir(), TeleCoreBackendPrefs.DATA_DIR_NAME);
        if (!dataDir.exists() && !dataDir.mkdirs()) {
            TeleCoreBackendPrefs.setLastError(this, "Gagal membuat direktori data backend lokal.");
            stopBackendAndSelf();
            return;
        }
        String[] secrets = TeleCoreBackendPrefs.getOrCreateSecrets(this);
        boolean ok = nativeBackend.startBackend(
                dataDir.getAbsolutePath(), TeleCoreBackendPrefs.PORT, secrets[0], secrets[1]);
        if (ok && nativeBackend.isBackendRunning()) {
            backendStarted = true;
            TeleCoreBackendPrefs.setLastError(this, null);
            applyWakeLock();
            updateNotification("Backend lokal berjalan di 127.0.0.1:1945");
        } else {
            backendStarted = false;
            String err = nativeBackend.lastBackendError();
            TeleCoreBackendPrefs.setLastError(
                    this, err != null ? err : "Backend lokal gagal dimulai.");
            stopBackendAndSelf();
        }
    }

    private void stopBackendAndSelf() {
        releaseWakeLock();
        if (backendStarted) {
            TeleCoreBackendNative.getInstance().stopBackend();
            backendStarted = false;
        }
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
