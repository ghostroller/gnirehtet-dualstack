package io.github.ghostroller.androidusbtray.vpn;

import android.os.Build;
import android.os.IBinder;
import android.os.Process;
import android.os.SystemClock;
import android.system.Os;

import java.io.File;
import java.io.RandomAccessFile;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.channels.FileLock;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.List;
import java.util.regex.Pattern;

/** Runs under the ADB shell UID from app_process and owns the display for one USB connection. */
public final class ScreenGuard {
    private static final Pattern LEASE_DIRECTORY =
            Pattern.compile("/data/local/tmp/android-usb-tray-screen-[0-9a-f]{32}");
    private static final File DISPLAY_LOCK = new File("/data/local/tmp/android-usb-tray-screen.lock");
    private static final int SHELL_UID = 2000;
    private static final float BACKLIGHT_OFF = -1f;
    private static final int DISPLAY_NORMAL = 2;
    private static final long POLL_MILLIS = 100;
    private static final long LEASE_MILLIS = 8000;

    private final File directory;
    private final File leaseFile;
    private final File stopFile;
    private long leaseModifiedAt;
    private long expiresAt;

    private ScreenGuard(File directory) {
        this.directory = directory;
        leaseFile = new File(directory, "lease");
        stopFile = new File(directory, "stop");
        leaseModifiedAt = leaseFile.lastModified();
        expiresAt = leaseExpiry(leaseModifiedAt, SystemClock.elapsedRealtime());
    }

    public static void main(String[] args) {
        if (args.length != 1 || !LEASE_DIRECTORY.matcher(args[0]).matches()) {
            log("error:invalid-directory");
            return;
        }

        File directory = new File(args[0]);
        try {
            if (!directory.isDirectory() || !directory.equals(directory.getCanonicalFile())) {
                log("error:invalid-directory");
                return;
            }
            if (Process.myUid() != SHELL_UID) {
                log("error:not-shell");
                return;
            }
            String status = Build.VERSION.SDK_INT >= 29 ? new ScreenGuard(directory).run() : "error:unsupported-api";
            log(status);
            publishStatus(directory, status);
        } catch (Exception | LinkageError error) {
            failure("status-failed", error);
        }
    }

    private String run() {
        // Keep the same lock inode across runs. Unlinking it would allow two guards to own the screen.
        try (RandomAccessFile lockFile = new RandomAccessFile(DISPLAY_LOCK, "rw");
             FileLock lock = lockFile.getChannel().tryLock()) {
            if (lock == null) {
                return "error:busy";
            }
            return guardDisplay();
        } catch (Exception | LinkageError error) {
            return failure("lock-failed", error);
        }
    }

    private String guardDisplay() {
        PhysicalDisplay display = null;
        boolean restoreBrightness = false;
        boolean physicallyDetached = false;
        String errorCode = "usb-probe";
        String result = "done";
        try {
            if (stopFile.exists() || !leaseIsCurrent()) {
                return result;
            }
            UsbPort usb = new UsbPort();
            String portId = usb.singleConnectedPort();
            errorCode = "display-probe";
            display = new PhysicalDisplay();

            errorCode = "usb-state";
            if (!usb.isConnected(portId) || stopFile.exists() || !leaseIsCurrent()) {
                return result;
            }

            errorCode = "display-off";
            // An exception may arrive after the native service changed the display.
            restoreBrightness = true;
            display.blank();
            log("backlight-off");

            errorCode = "usb-state";
            physicallyDetached = !usb.isConnected(portId);
            if (!physicallyDetached && !stopFile.exists() && leaseIsCurrent()) {
                errorCode = "status-failed";
                publishStatus(directory, "dark");
                errorCode = "usb-state";
                while (true) {
                    SystemClock.sleep(POLL_MILLIS);
                    if (!usb.isConnected(portId)) {
                        physicallyDetached = true;
                        break;
                    }
                    if (stopFile.exists() || !leaseIsCurrent()) {
                        break;
                    }
                }
            }
            log(physicallyDetached ? "physical-detach" : "lease-ended");
        } catch (Exception | LinkageError error) {
            result = failure(errorCode, error);
        } finally {
            if (restoreBrightness) {
                try {
                    display.restore(physicallyDetached);
                } catch (Exception | LinkageError error) {
                    result = failure("restore-failed", error);
                }
            }
        }
        return result;
    }

    private boolean leaseIsCurrent() {
        long modifiedAt = leaseFile.lastModified();
        if (modifiedAt == 0) {
            return false;
        }
        long now = SystemClock.elapsedRealtime();
        if (modifiedAt != leaseModifiedAt) {
            // Renewals are device-local touches. Measure their validity using the monotonic clock.
            leaseModifiedAt = modifiedAt;
            expiresAt = leaseExpiry(modifiedAt, now);
        }
        return now < expiresAt;
    }

    private static long leaseExpiry(long modifiedAt, long now) {
        long age = System.currentTimeMillis() - modifiedAt;
        return age >= 0 && age < LEASE_MILLIS ? now + LEASE_MILLIS - age : now;
    }

    private static void publishStatus(File directory, String status) throws Exception {
        File temporary = new File(directory, "status.tmp");
        Files.write(temporary.toPath(), (status + "\n").getBytes(StandardCharsets.US_ASCII));
        Os.rename(temporary.getPath(), new File(directory, "status").getPath());
    }

    private static Object bindService(String name, Class<?> iface) throws ReflectiveOperationException {
        IBinder binder = (IBinder) Class.forName("android.os.ServiceManager")
                .getMethod("getService", String.class).invoke(null, name);
        if (binder == null) {
            throw new IllegalStateException("Android service unavailable: " + name);
        }
        return Class.forName(iface.getName() + "$Stub").getMethod("asInterface", IBinder.class).invoke(null, binder);
    }

    private static String failure(String code, Throwable error) {
        log("error:" + code + " " + error);
        Throwable cause = error.getCause();
        if (cause != null) {
            log("caused by " + cause);
        }
        return "error:" + code;
    }

    private static void log(String message) {
        System.out.println(SystemClock.elapsedRealtime() + " " + message);
        System.out.flush();
    }

    private static final class UsbPort {
        private final Object manager;
        private final Method getPorts;
        private final Method getPortStatus;
        private final Method isConnected;
        private final Field portId;

        UsbPort() throws ReflectiveOperationException {
            // Direct Binder keeps this shell process independent of an app Context or ActivityThread.
            // Port status comes from the USB HAL, independently of ADB and gadget reconfiguration.
            Class<?> iface = Class.forName("android.hardware.usb.IUsbManager");
            manager = bindService("usb", iface);
            getPorts = iface.getMethod("getPorts");
            getPortStatus = iface.getMethod("getPortStatus", String.class);
            isConnected = Class.forName("android.hardware.usb.UsbPortStatus").getMethod("isConnected");
            portId = Class.forName("android.hardware.usb.ParcelableUsbPort").getDeclaredField("mId");
            portId.setAccessible(true);
        }

        String singleConnectedPort() throws ReflectiveOperationException {
            String connectedPort = null;
            for (Object port : (List<?>) getPorts.invoke(manager)) {
                String id = (String) portId.get(port);
                if (isConnected(id)) {
                    if (connectedPort != null) {
                        throw new IllegalStateException("Multiple connected physical USB ports");
                    }
                    connectedPort = id;
                }
            }
            if (connectedPort == null) {
                throw new IllegalStateException("No connected physical USB port");
            }
            return connectedPort;
        }

        boolean isConnected(String id) throws ReflectiveOperationException {
            Object status = getPortStatus.invoke(manager, id);
            if (status == null) {
                throw new IllegalStateException("Physical USB port status unavailable");
            }
            return (Boolean) isConnected.invoke(status);
        }
    }

    private static final class PhysicalDisplay {
        private final IBinder token;
        private final Method setPowerMode;
        private final Method setBrightness;
        private final Object brightnessManager;
        private final Method getBrightnessInfo;
        private final Field brightnessValue;
        private final Object powerManager;
        private final Method isInteractive;
        private final Method userActivity;
        private final float initialBrightness;

        PhysicalDisplay() throws ReflectiveOperationException {
            // Direct SurfaceControl brightness affects the panel while keeping display capture active.
            Class<?> surface = Class.forName("android.view.SurfaceControl");
            Class<?> displayApi = Build.VERSION.SDK_INT >= 34 ? displayControl() : surface;
            long[] displays = (long[]) displayApi.getMethod("getPhysicalDisplayIds").invoke(null);
            if (displays == null || displays.length != 1) {
                throw new IllegalStateException("Expected one physical display");
            }
            token = (IBinder) displayApi.getMethod("getPhysicalDisplayToken", long.class)
                    .invoke(null, displays[0]);
            if (token == null) {
                throw new IllegalStateException("Physical display token unavailable");
            }
            Method getBrightnessSupport = surface.getMethod("getDisplayBrightnessSupport", IBinder.class);
            if (!Boolean.TRUE.equals(getBrightnessSupport.invoke(null, token))) {
                throw new IllegalStateException("Native display brightness control unavailable");
            }
            setBrightness = surface.getMethod("setDisplayBrightness", IBinder.class, float.class);
            setPowerMode = surface.getMethod("setDisplayPowerMode", IBinder.class, int.class);

            Class<?> brightnessIface = Class.forName("android.hardware.display.IDisplayManager");
            brightnessManager = bindService("display", brightnessIface);
            getBrightnessInfo = brightnessIface.getMethod("getBrightnessInfo", int.class);
            brightnessValue = getBrightnessInfo.getReturnType().getField("brightness");
            initialBrightness = brightness();
            if (!isValidBrightness(initialBrightness)) {
                throw new IllegalStateException("Display brightness unavailable");
            }

            Class<?> powerIface = Class.forName("android.os.IPowerManager");
            powerManager = bindService("power", powerIface);
            isInteractive = powerIface.getMethod("isInteractive");
            userActivity = powerIface.getMethod("userActivity", int.class, long.class, int.class, int.class);
            if (!displayIsInteractive()) {
                throw new IllegalStateException("Display is not interactive");
            }
        }

        private static Class<?> displayControl() throws ReflectiveOperationException {
            // Android 14 moved physical display enumeration to the system server class path.
            Class<?> factory = Class.forName("com.android.internal.os.ClassLoaderFactory");
            Method create = factory.getDeclaredMethod("createClassLoader", String.class, String.class,
                    String.class, ClassLoader.class, int.class, boolean.class, String.class);
            ClassLoader loader = (ClassLoader) create.invoke(null, Os.getenv("SYSTEMSERVERCLASSPATH"), null,
                    null, ClassLoader.getSystemClassLoader(), 0, true, null);
            Class<?> displayApi = loader.loadClass("com.android.server.display.DisplayControl");
            Method load = Runtime.class.getDeclaredMethod("loadLibrary0", Class.class, String.class);
            load.setAccessible(true);
            load.invoke(Runtime.getRuntime(), displayApi, "android_servers");
            return displayApi;
        }

        void blank() throws ReflectiveOperationException {
            if (!displayIsInteractive()) {
                throw new IllegalStateException("Display is no longer interactive");
            }
            setBacklight(BACKLIGHT_OFF);
        }

        void restore(boolean physicallyDetached) throws ReflectiveOperationException {
            float restoreBrightness = initialBrightness;
            try {
                float current = brightness();
                if (isValidBrightness(current)) {
                    restoreBrightness = current;
                }
            } catch (Exception | LinkageError error) {
                log("using initial brightness: " + error);
            }

            // If Android already went to sleep, let its normal wake transition own the panel.
            if (!displayIsInteractive()) {
                log("brightness restore deferred to Android while asleep");
                return;
            }
            try {
                if (Boolean.FALSE.equals(setPowerMode.invoke(null, token, DISPLAY_NORMAL))) {
                    throw new IllegalStateException("Physical display rejected normal power mode");
                }
                log("display-normal");
            } finally {
                setBacklight(restoreBrightness);
                log("backlight-restored");
            }
            if (physicallyDetached && displayIsInteractive()) {
                userActivity.invoke(powerManager, 0, SystemClock.uptimeMillis(), 0, 0);
                log("interactive-timeout-refreshed");
            }
        }

        private float brightness() throws ReflectiveOperationException {
            Object info = getBrightnessInfo.invoke(brightnessManager, 0);
            return info == null ? Float.NaN : brightnessValue.getFloat(info);
        }

        private static boolean isValidBrightness(float value) {
            return value >= 0f && value <= 1f;
        }

        private boolean displayIsInteractive() throws ReflectiveOperationException {
            return Boolean.TRUE.equals(isInteractive.invoke(powerManager));
        }

        private void setBacklight(float brightness) throws ReflectiveOperationException {
            if (!Boolean.TRUE.equals(setBrightness.invoke(null, token, brightness))) {
                throw new IllegalStateException("Physical display rejected brightness " + brightness);
            }
        }
    }
}
