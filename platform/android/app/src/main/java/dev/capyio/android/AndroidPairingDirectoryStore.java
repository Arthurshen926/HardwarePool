package dev.capyio.android;

import android.content.Context;
import android.util.AtomicFile;
import java.io.*;
import java.nio.channels.FileLock;
import java.nio.charset.StandardCharsets;
import org.json.JSONArray;
import org.json.JSONObject;

/** The directory and journal contain only public trust. All mutations share one OS file lock. */
final class AndroidPairingDirectoryStore {
    static { System.loadLibrary("capyio_android_jni"); }
    private final File root;
    private final String local;
    private final AtomicFile directory;
    private final AtomicFile pending;
    AndroidPairingDirectoryStore(Context context, String local) {
        this.root = new File(context.getNoBackupFilesDir(), "pairing");
        this.local = local;
        directory = file("peers-v2.json");
        pending = file("prepared-v2.json");
    }
    private AtomicFile file(String name) { return new AtomicFile(new File(root, name)); }
    private static native byte[] nativeUpdate(String local, byte[] existing, byte[] proposal,
            String peer, long revision, boolean trusted);
    static boolean exists(AtomicFile file) {
        File base = file.getBaseFile();
        return base.exists() || new File(base.getPath() + ".bak").exists();
    }
    static byte[] readBounded(AtomicFile file, int bound) throws IOException {
        try (FileInputStream in = new File(file.getBaseFile().getPath() + ".bak").exists() ? file.openRead() : new FileInputStream(file.getBaseFile()); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[1024];
            int count;
            while ((count = in.read(buffer)) != -1) {
                if (out.size() + count > bound) throw new IOException("oversized public record");
                out.write(buffer, 0, count);
            }
            return out.toByteArray();
        }
    }
    private byte[] load(boolean reset) throws IOException {
        if (!exists(directory) && !reset && (exists(file("peers-v1.json"))
                || exists(file("pending-enrollment-" + local + ".json")))) throw new IOException("RePairRequired");
        boolean exists = exists(directory);
        byte[] stored = exists ? readBounded(directory, 65536) : new byte[0];
        if (exists && stored.length == 0) throw new IOException("damaged pairing directory");
        return nativeUpdate(local, stored, null, null, 0, false);
    }
    byte[] load() throws IOException {
        if (!exists(directory)) {
            try { mutate(() -> { if (!exists(directory)) AndroidCredentialStore.writePublic(directory, load(false)); }); }
            catch (IOException e) { throw e; }
            catch (Exception e) { throw new IOException(e); }
        }
        return load(false);
    }
    private interface Mutation { void run() throws Exception; }
    private void mutate(Mutation mutation) throws Exception {
        synchronized (AndroidPairingDirectoryStore.class) {
            if (!root.isDirectory() && !root.mkdirs()) throw new IOException("pairing storage unavailable");
            try (RandomAccessFile guard = new RandomAccessFile(new File(root, "v2.lock"), "rw");
                 FileLock lock = guard.getChannel().lock()) { mutation.run(); }
        }
    }
    void reset() throws Exception {
        mutate(() -> AndroidCredentialStore.writePublic(directory, load(true)));
    }
    void setTrust(String peer, long revision, boolean trusted) throws Exception {
        mutate(() -> AndroidCredentialStore.writePublic(directory, nativeUpdate(local, load(false), null, peer, revision, trusted)));
    }
    private static JSONObject json(byte[] data) throws Exception {
        return new JSONObject(new String(data, StandardCharsets.UTF_8));
    }
    String pendingSummary() throws Exception {
        if (!exists(pending)) return null;
        JSONObject peer = json(readBounded(pending, 32768)).getJSONObject("peer");
        return new JSONObject().put("phase", "recovery_pending").put("peerNodeId", peer.getString("node_id"))
                .put("peerName", peer.getString("display_name")).put("message", "可恢复双方已确认的配对。").toString();
    }
    void stage(byte[] bytes) throws Exception {
        mutate(() -> {
            nativeUpdate(local, load(false), bytes, null, 0, false);
            if (exists(pending) && !java.util.Arrays.equals(readBounded(pending, 32768), bytes))
                throw new IOException("another approved pairing is pending");
            AndroidCredentialStore.writePublic(pending, bytes);
        });
    }
    void commit() throws Exception {
        mutate(() -> {
            byte[] bytes = readBounded(pending, 32768);
            byte[] next;
            try { next = nativeUpdate(local, load(false), bytes, null, 0, false); }
            catch (IllegalStateException conflict) {
                if ("RevisionConflict".equals(conflict.getMessage())) pending.delete();
                throw conflict;
            }
            JSONObject candidate = json(bytes);
            JSONArray der = candidate.getJSONArray("issuer_der");
            byte[] issuer = new byte[der.length()];
            for (int i = 0; i < issuer.length; i++) issuer[i] = (byte) der.getInt(i);
            String digest = candidate.getJSONObject("peer").getString("issuer_ref");
            AndroidCredentialStore.writePublic(file(digest + ".der"), issuer);
            AndroidCredentialStore.writePublic(directory, next);
            pending.delete();
        });
    }
    String issuerRoot() { return root.getAbsolutePath(); }
}
