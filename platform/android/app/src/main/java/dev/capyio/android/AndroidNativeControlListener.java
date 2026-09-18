package dev.capyio.android;

/** Owns one native non-blocking control listener and its bounded accept worker. */
final class AndroidNativeControlListener implements AutoCloseable {
    static {
        System.loadLibrary("capyio_android_jni");
    }

    private final AndroidNativeCatalogRuntime runtime;
    private final Thread worker;
    private volatile boolean closing;
    private final AndroidControlConnectionCycle cycle;
    private volatile boolean discoveryAnnouncing;
    private volatile String failure;
    private volatile long handle;

    AndroidNativeControlListener(
            AndroidNativeCatalogRuntime runtime,
            String localNodeId,
            byte[] pairedDirectoryJson,
            byte[] encodedCredential) {
        this.runtime = runtime;
        handle = nativeCreate(localNodeId, pairedDirectoryJson, encodedCredential);
        if (handle == 0) {
            throw new IllegalStateException("native control listener returned an invalid handle");
        }
        cycle = new AndroidControlConnectionCycle(new AndroidControlConnectionCycle.Connection() {
            public boolean accept() { return nativeTryAccept(handle, runtime.nativeHandle()); }
            public boolean service() { return nativeServiceConnection(handle, runtime.nativeHandle()); }
            public void reset() { nativeDisconnect(handle, runtime.nativeHandle()); }
        });
        worker = new Thread(this::acceptLoop, "capyio-control-accept");
        worker.setDaemon(true);
        worker.start();
    }

    int port() {
        long current = handle;
        if (current == 0 || closing || !worker.isAlive()) {
            throw new IllegalStateException("control listener worker is unavailable");
        }
        return nativePort(current);
    }

    boolean connected() {
        return worker.isAlive() && !closing && cycle.connected();
    }

    String failure() {
        return failure != null ? failure : cycle.failure();
    }

    boolean discoveryAnnouncing() {
        return worker.isAlive() && !closing && discoveryAnnouncing;
    }

    private void acceptLoop() {
        try {
            long nextAnnouncementAt = 0;
            while (!closing) {
                long now = android.os.SystemClock.elapsedRealtime();
                if (now >= nextAnnouncementAt) {
                    discoveryAnnouncing = nativeAnnounce(handle);
                    nextAnnouncementAt = now + 5_000;
                }
                cycle.step();
                Thread.sleep(250);
            }
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
        } catch (RuntimeException rejected) {
            failure = rejected.getMessage();
        }
    }

    @Override
    public void close() {
        long current;
        synchronized (this) {
            if (handle == 0) return;
            closing = true;
            worker.interrupt();
            current = handle;
            handle = 0;
        }
        try {
            worker.join(6_000);
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
        }
        nativeClose(current, runtime.nativeHandle());
    }

    private static native long nativeCreate(
            String localNodeId, byte[] pairedDirectoryJson, byte[] encodedCredential);
    private static native int nativePort(long handle);
    private static native boolean nativeAnnounce(long handle);
    private static native boolean nativeTryAccept(long listenerHandle, long runtimeHandle);
    private static native boolean nativeServiceConnection(long listenerHandle, long runtimeHandle);
    private static native void nativeDisconnect(long listenerHandle, long runtimeHandle);
    private static native void nativeClose(long listenerHandle, long runtimeHandle);
}
