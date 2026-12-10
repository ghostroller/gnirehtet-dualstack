package io.github.ghostroller.androidusbtray.vpn;

import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.system.StructPollfd;
import android.util.Log;

import com.genymobile.gnirehtet.IPPacketOutputStream;

import java.io.DataInputStream;
import java.io.FileDescriptor;
import java.io.IOException;
import java.io.OutputStream;
import java.util.concurrent.atomic.AtomicReference;

final class RelayConnection {
    private static final String TAG = "AndroidUsbTrayRelay";
    private static final int PACKET_MAX = 1 << 16;
    private static final int RETRY_MILLIS = 2_000;
    private static final int HANDSHAKE_TIMEOUT_MILLIS = 4_000;

    interface StateChange {
        void onStateChange(boolean connected);
    }

    private final FileDescriptor tun;
    private final String socketName;
    private final boolean ipv6;
    private final StateChange stateChange;
    private final AtomicReference<LocalSocket> socket = new AtomicReference<>();
    private final Thread worker;
    private volatile boolean stopped;

    RelayConnection(FileDescriptor tun, String token, boolean ipv6, StateChange stateChange) {
        this.tun = tun;
        socketName = "android_usb_tray_" + token;
        this.ipv6 = ipv6;
        this.stateChange = stateChange;
        worker = new Thread(this::run, "android-usb-tray-relay");
    }

    void start() {
        worker.start();
    }

    void stop() {
        stopped = true;
        LocalSocket active = socket.get();
        if (active != null) {
            closeSocket(active);
        }
        worker.interrupt();
    }

    private void run() {
        while (!stopped) {
            LocalSocket current = new LocalSocket();
            socket.set(current);
            Thread uplink = null;
            boolean connected = false;
            try {
                if (!isCurrent(current)) {
                    return;
                }
                current.connect(new LocalSocketAddress(socketName));
                current.setSoTimeout(HANDSHAKE_TIMEOUT_MILLIS);
                DataInputStream input = new DataInputStream(current.getInputStream());
                // The Rust relay sends its client ID first. A local connect alone cannot establish readiness.
                input.readInt();
                current.setSoTimeout(0);
                if (!isCurrent(current)) {
                    return;
                }
                connected = true;
                stateChange.onStateChange(true);
                uplink = new Thread(() -> sendToRelay(current), "android-usb-tray-tun-uplink");
                uplink.start();
                receiveFromRelay(current, input);
            } catch (IOException failure) {
                if (isCurrent(current)) {
                    Log.d(TAG, "Relay socket closed or unavailable", failure);
                }
            } finally {
                closeSocket(current);
                if (connected && !stopped) {
                    stateChange.onStateChange(false);
                }
            }
            try {
                // Finish the old TUN reader before starting a new socket's reader.
                if (uplink != null) {
                    uplink.join();
                }
                Thread.sleep(RETRY_MILLIS);
            } catch (InterruptedException stoppedWaiting) {
                Thread.currentThread().interrupt();
                return;
            }
        }
    }

    private boolean isCurrent(LocalSocket current) {
        return !stopped && socket.get() == current;
    }

    private void sendToRelay(LocalSocket current) {
        byte[] packet = new byte[PACKET_MAX];
        try {
            OutputStream output = current.getOutputStream();
            StructPollfd[] inputPoll = tunPoll(OsConstants.POLLIN);
            while (awaitTun(current, inputPoll)) {
                try {
                    int length = Os.read(tun, packet, 0, packet.length);
                    if (length == 0) {
                        break;
                    }
                    int version = (packet[0] & 0xf0) >> 4;
                    if (version == 4 || (ipv6 && version == 6)) {
                        output.write(packet, 0, length);
                    }
                } catch (ErrnoException failure) {
                    if (failure.errno != OsConstants.EAGAIN && failure.errno != OsConstants.EINTR) {
                        throw failure.rethrowAsIOException();
                    }
                }
            }
        } catch (IOException failure) {
            if (isCurrent(current)) {
                Log.d(TAG, "VPN uplink stopped", failure);
            }
        } finally {
            closeSocket(current);
        }
    }

    private void receiveFromRelay(LocalSocket current, DataInputStream input) throws IOException {
        StructPollfd[] outputPoll = tunPoll(OsConstants.POLLOUT);
        IPPacketOutputStream packets = new IPPacketOutputStream(new OutputStream() {
            @Override
            public void write(int value) throws IOException {
                throw new IOException("The VPN interface requires a complete IP packet");
            }

            @Override
            public void write(byte[] packet, int offset, int length) throws IOException {
                while (awaitTun(current, outputPoll)) {
                    try {
                        if (Os.write(tun, packet, offset, length) != length) {
                            throw new IOException("Short write to the VPN interface");
                        }
                        return;
                    } catch (ErrnoException failure) {
                        if (failure.errno != OsConstants.EAGAIN && failure.errno != OsConstants.EINTR) {
                            throw failure.rethrowAsIOException();
                        }
                    }
                }
                throw new IOException("VPN tunnel was closed");
            }
        }, ipv6);
        byte[] data = new byte[PACKET_MAX];
        while (isCurrent(current)) {
            int count = input.read(data);
            if (count < 0) {
                return;
            }
            packets.write(data, 0, count);
        }
    }

    private StructPollfd[] tunPoll(int events) {
        StructPollfd descriptor = new StructPollfd();
        descriptor.fd = tun;
        descriptor.events = (short) events;
        return new StructPollfd[]{descriptor};
    }

    private boolean awaitTun(LocalSocket current, StructPollfd[] poll) throws IOException {
        StructPollfd fd = poll[0];
        while (isCurrent(current)) {
            try {
                if (Os.poll(poll, 250) == 0) {
                    continue;
                }
                if ((fd.revents & fd.events) != 0) {
                    return isCurrent(current);
                }
                throw new IOException("VPN interface is no longer ready");
            } catch (ErrnoException failure) {
                if (failure.errno != OsConstants.EINTR) {
                    throw failure.rethrowAsIOException();
                }
            }
        }
        return false;
    }

    private void closeSocket(LocalSocket current) {
        if (!socket.compareAndSet(current, null)) {
            return;
        }
        try {
            current.shutdownInput();
        } catch (IOException ignored) {
            // Creation or connect may have failed before the socket could be shut down.
        }
        try {
            current.shutdownOutput();
        } catch (IOException ignored) {
            // Closing the descriptor still needs to happen.
        }
        try {
            current.close();
        } catch (IOException failure) {
            Log.w(TAG, "Could not close relay socket", failure);
        }
    }
}
