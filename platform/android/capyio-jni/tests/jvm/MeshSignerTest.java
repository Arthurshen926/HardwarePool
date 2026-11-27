package dev.capyio.android;

import dev.capyio.touchpad.NativeTouchpadRecordBridge;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.MessageDigest;
import java.security.interfaces.ECPublicKey;
import java.security.spec.ECGenParameterSpec;
import java.util.Arrays;
import java.util.HexFormat;
import java.util.UUID;

/** Host-JVM JNI interoperability check. JCA test keys substitute for the Android hardware provider. */
public final class MeshSignerTest {
    private static Method method(Class<?> type, String name, Class<?>... params) throws Exception {
        Method m = type.getDeclaredMethod(name, params);
        m.setAccessible(true);
        return m;
    }

    private static final class Node implements AutoCloseable {
        final String id = UUID.randomUUID().toString();
        final Path root;
        final AndroidNativeCatalogRuntime runtime;
        final AndroidCredentialStore.Identity identity;
        final byte[] issuer;
        final byte[] leaf;
        long revision;
        boolean listening;

        Node(String catalog, Path root) throws Exception {
            this.root = Files.createDirectory(root.resolve(id));
            KeyPairGenerator gen = KeyPairGenerator.getInstance("EC");
            gen.initialize(new ECGenParameterSpec("secp256r1"));
            KeyPair pair = gen.generateKeyPair();
            ECPublicKey pub = (ECPublicKey) pair.getPublic();
            byte[] spki = pub.getEncoded();
            byte[] point = Arrays.copyOfRange(spki, spki.length - 65, spki.length);
            byte[] chain = (byte[]) method(AndroidCredentialStore.class, "nativeIssue", String.class, byte[].class)
                    .invoke(null, id, point);
            ByteBuffer encoded = ByteBuffer.wrap(chain);
            leaf = new byte[Short.toUnsignedInt(encoded.getShort())];
            encoded.get(leaf);
            issuer = new byte[encoded.remaining()];
            encoded.get(issuer);
            identity = new AndroidCredentialStore.Identity(chain, spki, pair.getPrivate());
            runtime = new AndroidNativeCatalogRuntime(catalog.replace("00000000-0000-4000-8000-00000000a001", id));
        }
        void pair(Node other) throws Exception {
            pair(other.id, other.leaf, other.issuer);
        }
        void pair(String remote, byte[] peerLeaf, byte[] peerIssuer) throws Exception {
            String ref = digest(peerIssuer);
            Files.write(root.resolve(ref + ".der"), peerIssuer);
            String peer = """
                    {"node_id":"%s","display_name":"JVM peer","leaf_sha256":"%s","issuer_ref":"%s",
                    "paired_at_ms":1,"state":"active","trusted_personal":false,"policy_revision":1}
                    """.formatted(remote, digest(peerLeaf), ref);
            int[] unsigned = new int[peerIssuer.length];
            for (int i = 0; i < unsigned.length; i++) unsigned[i] = Byte.toUnsignedInt(peerIssuer[i]);
            byte[] prepared = ("""
                    {"local_node":"%s","expected_revision":%d,"peer":%s,"issuer_der":%s}
                    """.formatted(id, revision, peer, Arrays.toString(unsigned))).getBytes(java.nio.charset.StandardCharsets.UTF_8);
            Method update = method(AndroidPairingDirectoryStore.class, "nativeUpdate", String.class,
                    byte[].class, byte[].class, String.class, long.class, boolean.class);
            Path directory = root.resolve("peers-v2.json");
            byte[] existing = Files.exists(directory) ? Files.readAllBytes(directory) : new byte[0];
            byte[] merged = (byte[]) update.invoke(null, id, existing, prepared, null, 0L, false);
            revision++;
            byte[] replay = (byte[]) update.invoke(null, id, merged, prepared, null, 0L, false);
            if (!Arrays.equals(merged, replay)) throw new AssertionError("journal replay changed trust");
            byte[] trusted = (byte[]) update.invoke(null, id, merged, null, remote, revision, true);
            try {
                update.invoke(null, id, trusted, null, remote, revision, false);
                throw new AssertionError("stale trust revision was accepted");
            } catch (java.lang.reflect.InvocationTargetException expected) {
                if (!(expected.getCause() instanceof IllegalStateException)) throw expected;
            }
            Files.write(directory, trusted);
            revision++;
        }
        int listen() throws Exception {
            int port = (Integer) method(AndroidNativeControlListener.class, "nativeCreate", long.class, String.class,
                    String.class, AndroidCredentialStore.Identity.class, boolean.class)
                    .invoke(null, runtime.nativeHandle(), id, root.toString(), identity, false);
            listening = true;
            return port;
        }
        void poll() throws Exception {
            method(AndroidNativeControlListener.class, "nativePoll", long.class, String.class, String.class)
                    .invoke(null, runtime.nativeHandle(), null, null);
        }
        String command(String json) throws Exception {
            byte[] result = (byte[]) method(AndroidNativeControlListener.class, "nativeCommand", long.class, String.class)
                    .invoke(null, runtime.nativeHandle(), json);
            return new String(result, java.nio.charset.StandardCharsets.UTF_8);
        }
        public void close() throws Exception {
            if (listening) method(AndroidNativeControlListener.class, "nativeClose", long.class).invoke(null, runtime.nativeHandle());
            runtime.close();
        }
    }
    private static String digest(byte[] data) throws Exception {
        return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(data));
    }
    private static void mixedMesh(String catalog, Path lab) throws Exception {
        try (Node phone = new Node(catalog, lab); Node tablet = new Node(catalog, lab)) {
            Node[] android = {phone, tablet};
            String[] windows = new String[2];
            for (int i = 0; i < windows.length; i++) {
                String name = "windows" + i;
                windows[i] = Files.readString(lab.resolve(name + ".id"));
                byte[] leaf = Files.readAllBytes(lab.resolve(name + ".leaf"));
                byte[] issuer = Files.readAllBytes(lab.resolve(name + ".der"));
                for (Node node : android) node.pair(windows[i], leaf, issuer);
            }
            phone.pair(tablet);
            tablet.pair(phone);
            for (int i = 0; i < android.length; i++) {
                Node node = android[i];
                String name = "android" + i;
                Files.write(lab.resolve(name + ".leaf"), node.leaf);
                Files.write(lab.resolve(name + ".der"), node.issuer);
                Files.writeString(lab.resolve(name + ".id"), node.id);
                Files.writeString(lab.resolve(name + ".port"), Integer.toString(node.listen()));
            }
            Files.createFile(lab.resolve("android-listening"));
            phone.command("""
                    {"action":"connect","nodeId":"%s","host":"127.0.0.1","port":%s}
                    """.formatted(tablet.id, Files.readString(lab.resolve("android1.port"))));
            boolean observe = Files.exists(lab.resolve("observe-touchpad"));
            boolean requested = false, denied = false, stopped = false;
            long job = 0, record = 0;
            long deadline = System.nanoTime() + 30_000_000_000L;
            while (System.nanoTime() < deadline) {
                phone.poll();
                tablet.poll();
                boolean ready = true;
                for (Node node : android) {
                    String peers = node.runtime.remoteCatalogJson();
                    String status = node.command("{\"action\":\"status\"}");
                    ready &= peers.contains(node == phone ? tablet.id : phone.id)
                            && peers.contains(windows[0]) && peers.contains(windows[1])
                            && status.split("\"Ready\"", -1).length == 4;
                }
                if (ready) {
                    if (!Files.exists(lab.resolve("android-ready"))) Files.createFile(lab.resolve("android-ready"));
                    if (observe) {
                        if (!requested) {
                            for (Node node : android) {
                                String error = node.runtime.touchpadUse("start", windows[0]);
                                if (!error.isEmpty()) throw new AssertionError(error);
                            }
                            requested = true;
                        }
                        String rejection = phone.runtime.touchpadUse("status","");
                        if (!rejection.isEmpty()) {
                            if (!rejection.contains("个人设备")) throw new AssertionError(rejection);
                            denied = true;
                        }
                        String error = tablet.runtime.touchpadUse("status","");
                        if (!stopped && !error.isEmpty()) throw new AssertionError(error);
                        if (job == 0) {
                            job = AndroidNativeTouchpadData.nativePending(tablet.runtime.nativeHandle());
                            if (job > 0) {
                                record = AndroidNativeTouchpadData.nativeOpen(job);
                                if (!AndroidNativeTouchpadData.nativeSend(job, NativeTouchpadRecordBridge.nativeRecordHello(record))
                                    || !AndroidNativeTouchpadData.nativeSend(job, NativeTouchpadRecordBridge.nativeRecordStart(record,System.nanoTime())))
                                    throw new AssertionError("observer did not acknowledge the initial touchpad frame");
                                byte[] down = NativeTouchpadRecordBridge.nativeRecordMotion(record, System.nanoTime(),
                                        0, 0, new int[]{0}, new int[]{1}, new float[]{5000}, new float[]{5000}, new float[]{0.5f});
                                if (!AndroidNativeTouchpadData.nativeSend(job, down))
                                    throw new AssertionError("observer did not acknowledge the held contact");
                            }
                        }
                        if (!stopped && job > 0 && Files.exists(lab.resolve("stop-touchpad"))) {
                            String stopError = tablet.runtime.touchpadUse("stop","");
                            if (!stopError.isEmpty()) throw new AssertionError(stopError);
                            NativeTouchpadRecordBridge.nativeRecordTakeClose(record);
                            AndroidNativeTouchpadData.nativeClose(job);
                            stopped = true;
                        }
                    }
                    if ((!observe || (denied && stopped)) && Files.exists(lab.resolve("verified"))) {
                        if (observe) System.out.println("Personal tablet started input, sent a held contact and stopped. The other tablet received a trust rejection.");
                        System.out.println("Both JVM Android supervisors verified three authenticated peers and catalogs.");
                        return;
                    }
                }
                Thread.sleep(20);
            }
            throw new AssertionError("mixed mesh timed out: " + phone.command("{\"action\":\"status\"}"));
        }
    }
    public static void main(String[] args) throws Exception {
        java.net.InetAddress ordinary = java.net.InetAddress.getByName("fd12:3456::1");
        java.net.InetAddress tail = java.net.InetAddress.getByName("fd7a:115c:a1e0::1234");
        if (AndroidNativeControlListener.tailnetInterface("tun0", java.util.List.of(ordinary))
                || AndroidNativeControlListener.tailnetInterface("wlan0", java.util.List.of(tail))
                || !AndroidNativeControlListener.tailnetInterface("tun0", java.util.List.of(tail))) {
            throw new AssertionError("VPN interface classification");
        }
        String catalog = Files.readString(Path.of(args[0]));
        if (args.length == 2) {
            mixedMesh(catalog, Path.of(args[1]));
            return;
        }
        Path root = Files.createTempDirectory("capyio-jvm-signing-");
        try (Node first = new Node(catalog, root); Node second = new Node(catalog, root)) {
            first.pair(second);
            second.pair(first);
            int port = first.listen();
            second.listen();
            second.command("""
                    {"action":"connect","nodeId":"%s","host":"127.0.0.1","port":%d}
                    """.formatted(first.id, port));
            long deadline = System.nanoTime() + 8_000_000_000L;
            do {
                first.poll();
                second.poll();
                if (first.runtime.remoteCatalogJson().contains(second.id) && second.runtime.remoteCatalogJson().contains(first.id)) {
                    System.out.println("PASS: two host JVM identities signed TLS CertificateVerify via attached native workers and exchanged catalogs");
                    return;
                }
                Thread.sleep(20);
            } while (System.nanoTime() < deadline);
            throw new AssertionError(second.command("{\"action\":\"status\"}"));
        } finally {
            try (var files = Files.walk(root)) {
                for (Path path : files.sorted(java.util.Comparator.reverseOrder()).toList()) Files.delete(path);
            }
        }
    }
}
