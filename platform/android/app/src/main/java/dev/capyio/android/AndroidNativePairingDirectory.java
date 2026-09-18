package dev.capyio.android;

/** Rust-owned validation and canonicalization for paired-directory schema 1. */
final class AndroidNativePairingDirectory {
    static {
        System.loadLibrary("capyio_android_jni");
    }

    private AndroidNativePairingDirectory() {}

    static byte[] canonicalize(String localNodeId, byte[] directoryJson) {
        if (localNodeId == null || directoryJson == null) {
            throw new IllegalArgumentException("paired directory arguments must not be null");
        }
        byte[] result = nativeCanonicalize(localNodeId, directoryJson);
        if (result == null) {
            throw new IllegalStateException("native paired-directory validation returned null");
        }
        return result;
    }

    static int peerCount(String localNodeId, byte[] directoryJson) {
        if (localNodeId == null || directoryJson == null) {
            throw new IllegalArgumentException("paired directory arguments must not be null");
        }
        int result = nativePeerCount(localNodeId, directoryJson);
        if (result < 0) {
            throw new IllegalStateException("native paired-directory count returned invalid value");
        }
        return result;
    }

    private static native byte[] nativeCanonicalize(String localNodeId, byte[] directoryJson);

    private static native int nativePeerCount(String localNodeId, byte[] directoryJson);
}
