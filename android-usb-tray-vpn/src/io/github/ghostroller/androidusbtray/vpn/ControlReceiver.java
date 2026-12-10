package io.github.ghostroller.androidusbtray.vpn;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

public final class ControlReceiver extends BroadcastReceiver {
    static final String CONTROL = "io.github.ghostroller.androidusbtray.vpn.CONTROL";
    static final String START = "io.github.ghostroller.androidusbtray.vpn.START";
    static final String EXTRA_TOKEN = "token";

    // Activity, receiver and service callbacks access this state on the main looper.
    private static Session current;

    static final class Session {
        final String token;
        final boolean ipv6;
        String state = "prepared";
        boolean closeOnLoss;
        TrayVpnService vpn;

        Session(String token, boolean closeOnLoss, boolean ipv6) {
            this.token = token;
            this.closeOnLoss = closeOnLoss;
            this.ipv6 = ipv6;
        }

        void stop(String terminalState) {
            state = terminalState;
            if (vpn != null) {
                vpn.stopSession(this);
            }
        }
    }

    static Session session(String token) {
        return current != null && current.token.equals(token) ? current : null;
    }

    @Override
    public void onReceive(Context context, Intent intent) {
        if (!CONTROL.equals(intent.getAction()) || !isOrderedBroadcast()) {
            return;
        }
        String operation = intent.getStringExtra("operation");
        String token = intent.getStringExtra(EXTRA_TOKEN);
        if ("hello".equals(operation) && "0".equals(token)) {
            acknowledge(token, "protocol1", false);
            return;
        }
        if ("capabilities".equals(operation) && "0".equals(token)) {
            acknowledge(token, "ipv6", false);
            return;
        }
        if (operation == null || token == null || !token.matches("[0-9a-f]{56}")) {
            return;
        }
        boolean close = intent.getBooleanExtra("close", true);
        if ("prepare".equals(operation) && session(token) == null) {
            if (current != null) {
                current.stop("stopped");
            }
            current = new Session(token, close, intent.getBooleanExtra("ipv6", false));
        }
        Session session = session(token);
        if (session == null) {
            acknowledge(token, "stale", false);
            return;
        }
        switch (operation) {
            case "prepare":
                String preparedState = session.ipv6 && "prepared".equals(session.state)
                        ? "prepared_ipv6" : session.state;
                acknowledge(token, preparedState, session.closeOnLoss);
                break;
            case "status":
                acknowledge(token, session.state, session.closeOnLoss);
                break;
            case "stop":
                session.stop("stopped");
                acknowledge(token, session.state, session.closeOnLoss);
                break;
            case "policy":
                if (!"prepared".equals(session.state) && !"consent".equals(session.state)
                        && !"connecting".equals(session.state) && session.vpn == null) {
                    acknowledge(token, session.state, session.closeOnLoss);
                    break;
                }
                session.closeOnLoss = close;
                if (close && "disconnected".equals(session.state)) {
                    session.stop("lost");
                }
                acknowledge(token, "applied", close);
                break;
            default:
                break;
        }
    }

    private void acknowledge(String token, String state, boolean closeOnLoss) {
        setResultCode(Activity.RESULT_OK);
        setResultData("usb-tray-v1|" + token + "|" + state + "|" + (closeOnLoss ? "1" : "0"));
    }
}
