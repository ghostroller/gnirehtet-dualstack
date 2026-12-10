package io.github.ghostroller.androidusbtray.vpn;

import android.app.Activity;
import android.content.Intent;
import android.net.VpnService;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;

public final class ConsentActivity extends Activity {
    private static final int VPN_CONSENT = 1;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Intent intent = getIntent();
        ControlReceiver.Session session = ControlReceiver.session(intent.getStringExtra(ControlReceiver.EXTRA_TOKEN));
        if (!ControlReceiver.START.equals(intent.getAction()) || session == null) {
            finish();
            return;
        }
        if (savedInstanceState != null && "consent".equals(session.state)) {
            return;
        }
        if (!"prepared".equals(session.state)) {
            finish();
            return;
        }
        try {
            Intent consent = VpnService.prepare(this);
            if (consent == null) {
                startVpn(session);
            } else {
                session.state = "consent";
                startActivityForResult(consent, VPN_CONSENT);
            }
        } catch (RuntimeException failure) {
            reportFailure(session, failure);
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        String token = getIntent().getStringExtra(ControlReceiver.EXTRA_TOKEN);
        ControlReceiver.Session session = ControlReceiver.session(token);
        if (requestCode == VPN_CONSENT && session != null && "consent".equals(session.state)) {
            if (resultCode == RESULT_OK) {
                startVpn(session);
            } else {
                session.stop("denied");
            }
        }
        finish();
    }

    private void startVpn(ControlReceiver.Session session) {
        session.state = "connecting";
        Intent service = new Intent(this, TrayVpnService.class);
        service.putExtra(ControlReceiver.EXTRA_TOKEN, session.token);
        try {
            if (Build.VERSION.SDK_INT >= 26) {
                startForegroundService(service);
            } else {
                startService(service);
            }
            finish();
        } catch (RuntimeException failure) {
            reportFailure(session, failure);
        }
    }

    private void reportFailure(ControlReceiver.Session session, RuntimeException failure) {
        Log.w("AndroidUsbTrayVpn", "Could not launch VPN consent or service", failure);
        session.stop("failed");
        finish();
    }
}
