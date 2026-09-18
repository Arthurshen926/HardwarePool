package dev.capyio.android;

/** Owns one native non-blocking control listener and its bounded accept worker. */
final class AndroidNativeControlListener implements AutoCloseable {
    static {
        System.loadLibrary("capyio_android_jni");
    }

    private final AndroidNativeCatalogRuntime runtime;
    private final Thread worker;
    private volatile boolean closing;
    private volatile boolean connected;
    private volatile boolean discoveryAnnouncing;
    private volatile String failure;
    private long handle;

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
        worker = new Thread(this::acceptLoop, "capyio-control-accept");
        worker.setDaemon(true);
        worker.start();
    }

    int port() {
        long current = handle;
        if (current == 0) throw new IllegalStateException("control listener is closed");
        return nativePort(current);
    }

    boolean connected() {
        return connected;
    }

    String failure() {
        return failure;
    }

    boolean discoveryAnnouncing() {
        return discoveryAnnouncing;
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
                if (!connected && nativeTryAccept(handle, runtime.nativeHandle())) {
                    connected = true;
                }
                if (connected) {
                    connected = nativeServiceConnection(handle, runtime.nativeHandle());
                }
                Thread.sleep(100);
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
    private static native void nativeClose(long listenerHandle, long runtimeHandle);
}
