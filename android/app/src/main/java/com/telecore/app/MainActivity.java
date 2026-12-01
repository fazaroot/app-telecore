package com.telecore.app;

import android.os.Bundle;

import com.getcapacitor.BridgeActivity;

public class MainActivity extends BridgeActivity {

    @Override
    public void onCreate(Bundle savedInstanceState) {
        // Plugin backend on-device didaftarkan di sini, tetapi library native
        // TIDAK dimuat saat startup — pemuatan hanya terjadi saat plugin/service
        // membutuhkannya, agar aplikasi tetap bisa dibuka di perangkat non-arm64.
        registerPlugin(TeleCoreBackendPlugin.class);
        super.onCreate(savedInstanceState);
    }
}
