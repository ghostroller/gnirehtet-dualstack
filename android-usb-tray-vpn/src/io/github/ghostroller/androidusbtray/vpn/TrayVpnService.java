package io.github.ghostroller.androidusbtray.vpn;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.Intent;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.VpnService;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.util.Log;

import java.io.IOException;

public final class TrayVpnService extends VpnService {
    private static final String TAG = "AndroidUsbTrayVpn";
    private static final String CHANNEL = "android_usb_tray_vpn";
    private static final int NOTIFICATION = 1;
    private static final int FIRST_HANDSHAKE_MILLIS = 20_000;
    private static final String VPN_ADDRESS = "10.0.0.2";

    private final Handler main = new Handler(Looper.getMainLooper());
    private volatile ControlReceiver.Session active;
    private ParcelFileDescriptor tun;
    private RelayConnection relay;
    private boolean everConnected;

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String token = intent == null ? null : intent.getStringExtra(ControlReceiver.EXTRA_TOKEN);
        ControlReceiver.Session session = ControlReceiver.session(token);
        if (session == null || !"connecting".equals(session.state)) {
            if (active == null) {
                stopSelf(startId);
            }
            return START_NOT_STICKY;
        }
        if (active != null) {
            return START_NOT_STICKY;
        }
        active = session;
        session.vpn = this;
        everConnected = false;
        try {
            startForeground(NOTIFICATION, notification("Connecting to the computer"));
            Builder builder = new Builder().setSession("Android USB Tray").setBlocking(false)
                    .setMtu(0x4000).addAddress(VPN_ADDRESS, 32)
                    .addRoute("0.0.0.0", 0).addDnsServer("8.8.8.8");
            if (session.ipv6) {
                builder.addAddress("fd00::2", 128).addRoute("::", 0);
            }
            tun = builder.establish();
            if (tun == null) {
                session.stop("failed");
                return START_NOT_STICKY;
            }
            relay = new RelayConnection(tun.getFileDescriptor(), token, session.ipv6,
                    connected -> main.post(() -> onTunnelState(session, connected)));
            relay.start();
            main.postDelayed(() -> {
                if (active == session && !everConnected) {
                    session.stop("initial_timeout");
                }
            }, FIRST_HANDSHAKE_MILLIS);
        } catch (RuntimeException failure) {
            Log.w(TAG, "Could not establish VPN", failure);
            session.stop("failed");
        }
        return START_NOT_STICKY;
    }

    private void onTunnelState(ControlReceiver.Session session, boolean connected) {
        if (active != session || ControlReceiver.session(session.token) != session) {
            return;
        }
        if (connected) {
            everConnected = true;
            session.state = "connected";
            reportNotification("Connected to the computer");
            try {
                reportVpnNetworkAsAvailable();
            } catch (RuntimeException failure) {
                Log.w(TAG, "Could not report the VPN as its underlying network", failure);
            }
        } else if (everConnected && session.closeOnLoss) {
            session.stop("lost");
        } else if (everConnected) {
            session.state = "disconnected";
            reportNotification("Tunnel disconnected. Waiting for the computer");
        }
    }

    // Follow gnirehtet's underlying-network convention when Android reports the TUN link.
    @SuppressWarnings("deprecation")
    private void reportVpnNetworkAsAvailable() {
        if (Build.VERSION.SDK_INT < 22) {
            return;
        }
        ConnectivityManager manager = (ConnectivityManager) getSystemService(CONNECTIVITY_SERVICE);
        for (Network network : manager.getAllNetworks()) {
            LinkProperties properties = manager.getLinkProperties(network);
            if (properties == null) {
                continue;
            }
            for (LinkAddress address : properties.getLinkAddresses()) {
                if (VPN_ADDRESS.equals(address.getAddress().getHostAddress())) {
                    setUnderlyingNetworks(new Network[]{network});
                    return;
                }
            }
        }
    }

    void stopSession(ControlReceiver.Session session) {
        if (active != session) {
            return;
        }
        releaseSession();
        stopSelf();
    }

    @Override
    public void onRevoke() {
        ControlReceiver.Session revoked = active;
        if (revoked != null) {
            main.post(() -> {
                if (active == revoked) {
                    revoked.stop("revoked");
                }
            });
        }
    }

    @Override
    public void onDestroy() {
        if (active != null) {
            active.state = "failed";
            releaseSession();
        }
        super.onDestroy();
    }

    @SuppressWarnings("deprecation")
    private void releaseSession() {
        active.vpn = null;
        active = null;
        main.removeCallbacksAndMessages(null);
        if (relay != null) {
            relay.stop();
            relay = null;
        }
        if (tun != null) {
            try {
                tun.close();
            } catch (IOException failure) {
                Log.w(TAG, "Could not close the TUN descriptor", failure);
            }
            tun = null;
        }
        stopForeground(true);
    }

    private void reportNotification(String text) {
        NotificationManager manager = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
        manager.notify(NOTIFICATION, notification(text));
    }

    @SuppressWarnings("deprecation")
    private Notification notification(String text) {
        Notification.Builder builder;
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationManager manager = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
            manager.createNotificationChannel(new NotificationChannel(CHANNEL,
                    "Android USB Tray VPN", NotificationManager.IMPORTANCE_LOW));
            builder = new Notification.Builder(this, CHANNEL);
        } else {
            builder = new Notification.Builder(this);
        }
        return builder.setContentTitle("Android USB Tray VPN").setContentText(text)
                .setSmallIcon(android.R.drawable.ic_lock_lock).setOngoing(true).build();
    }
}
