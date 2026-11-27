package dev.capyio.android;

import android.content.Context;
import android.content.SharedPreferences;

import java.util.UUID;

final class NodeIdentityStore {
    private static final String PREFERENCES = "capyio-node-identity-v1";
    private static final String NODE_ID = "node-id";

    private NodeIdentityStore() {}

    static synchronized String loadOrCreate(Context context) {
        java.io.File root = context.getNoBackupFilesDir();
        android.util.AtomicFile owner = new android.util.AtomicFile(new java.io.File(root, "node-id-v2"));
        try (java.io.RandomAccessFile guard = new java.io.RandomAccessFile(new java.io.File(root, "identity-v2.lock"), "rw");
             java.nio.channels.FileLock lock = guard.getChannel().lock()) {
            if (AndroidPairingDirectoryStore.exists(owner)) {
                String text = new String(AndroidPairingDirectoryStore.readBounded(owner, 36), java.nio.charset.StandardCharsets.UTF_8);
                String id = UUID.fromString(text).toString();
                if (!text.equals(id)) throw new IllegalStateException("invalid stored Node ID");
                return id;
            }
            if (AndroidPairingDirectoryStore.exists(new android.util.AtomicFile(new java.io.File(root, "identity-chain-v2"))))
                throw new IllegalStateException("missing identity owner");
            SharedPreferences preferences = context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE);
            String previous = preferences.getString(NODE_ID, null);
            String id = previous == null ? UUID.randomUUID().toString() : UUID.fromString(previous).toString();
            AndroidCredentialStore.writePublic(owner, id.getBytes(java.nio.charset.StandardCharsets.UTF_8));
            return id;
        } catch (java.io.IOException | IllegalArgumentException error) {
            throw new IllegalStateException("IdentityUnavailable", error);
        }
    }
}
