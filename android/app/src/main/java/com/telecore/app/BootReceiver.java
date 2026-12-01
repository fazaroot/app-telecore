package com.telecore.app;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/**
 * Best-effort auto-start backend on-device setelah perangkat menyala.
 * Hanya berjalan bila toggle auto-start aktif. Kegagalan memulai foreground
 * service dari background (pembatasan Android) ditangani tanpa crash dan
 * dicatat sebagai error terakhir agar terlihat di UI.
 */
public class BootReceiver extends BroadcastReceiver {

    @Override
    public void onReceive(Context context, Intent intent) {
        if (intent == null || !Intent.ACTION_BOOT_COMPLETED.equals(intent.getAction())) {
            return;
        }
        if (!TeleCoreBackendPrefs.isAutoStart(context)) {
            return;
        }
        try {
            SpecGate.Result gate = SpecGate.evaluate(context);
            if (!gate.eligible) {
                TeleCoreBackendPrefs.setLastError(context, gate.firstFailureMessage());
                return;
            }
            TeleCoreBackendService.start(context);
        } catch (Throwable t) {
            TeleCoreBackendPrefs.setLastError(
                    context,
                    "Auto-start setelah boot gagal: " + TeleCoreBackendNative.sanitize(t.getMessage()));
        }
    }
}
