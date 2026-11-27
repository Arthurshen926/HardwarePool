package dev.capyio.android;

import java.nio.charset.StandardCharsets;
import org.json.JSONObject;

/** A service-owned accept/discovery pump. Rust runs TLS and each committed peer on separate workers. */
final class AndroidNativeControlListener implements AutoCloseable {
    private final long handle;
    private final int port;
    private final Thread worker;
    private volatile boolean closing;
    private volatile String failure;
    AndroidNativeControlListener(AndroidNativeCatalogRuntime runtime, String local, String root,
            AndroidCredentialStore.Identity signer, boolean auto) {
        handle = runtime.nativeHandle();
        port = nativeCreate(handle, local, root, signer, auto);
        worker = new Thread(this::poll, "capyio-mesh-discovery");
        worker.start();
    }
    static String interfaces() {
        org.json.JSONArray addresses = new org.json.JSONArray();
        try {
            java.util.Enumeration<java.net.NetworkInterface> interfaces = java.net.NetworkInterface.getNetworkInterfaces();
            while (interfaces != null && interfaces.hasMoreElements() && addresses.length() < 32) {
                java.net.NetworkInterface item = interfaces.nextElement();
                if (!item.isUp()) continue;
                java.util.Enumeration<java.net.InetAddress> values = item.getInetAddresses();
                while (values.hasMoreElements() && addresses.length() < 32) {
                    java.net.InetAddress address = values.nextElement();
                    if (address instanceof java.net.Inet4Address && !address.isLoopbackAddress()) addresses.put(address.getHostAddress());
                }
            }
        } catch (java.net.SocketException unavailable) { }
        return addresses.toString();
    }
    static boolean tailnetInterface(String name, java.util.List<java.net.InetAddress> addresses) {
        if (name.startsWith("tailscale")) return true;
        if (!name.startsWith("tun")) return false;
        for (var address : addresses) {
            byte[] ip = address.getAddress();
            if (ip.length == 16 && ip[0] == (byte) 0xfd && ip[1] == 0x7a && ip[2] == 0x11
                    && ip[3] == 0x5c && ip[4] == (byte) 0xa1 && ip[5] == (byte) 0xe0) return true;
        }
        return false;
    }
    private static String mediaInterfaces() {
        org.json.JSONArray out = new org.json.JSONArray();
        try {
            var adapters = java.net.NetworkInterface.getNetworkInterfaces();
            while (adapters != null && adapters.hasMoreElements() && out.length() < 32) {
                var nic = adapters.nextElement();
                if (!nic.isUp() || nic.isLoopback()) continue;
                String name = nic.getName();
                boolean tailnet = tailnetInterface(name, java.util.Collections.list(nic.getInetAddresses()));
                for (var address : nic.getInterfaceAddresses()) {
                    if (!(address.getAddress() instanceof java.net.Inet4Address ip)) continue;
                    byte[] raw = ip.getAddress();
                    int bearer;
                    if (tailnet && raw[0] == 100 && (raw[1] & 255) >= 64 && (raw[1] & 255) < 128) bearer = 4;
                    else if (name.startsWith("rndis") || name.startsWith("usb")) bearer = 2;
                    else if (name.startsWith("wlan") || name.startsWith("eth")) bearer = 3;
                    else continue;
                    out.put(new org.json.JSONArray().put(ip.getHostAddress()).put((int) address.getNetworkPrefixLength()).put(nic.getIndex()).put(bearer));
                }
            }
        } catch (java.net.SocketException unavailable) { }
        return out.toString();
    }
    private void poll() {
        long next = 0;
        while (!closing) {
            long now = android.os.SystemClock.elapsedRealtime();
            try {
                nativePoll(handle, now >= next ? interfaces() : null, now >= next ? mediaInterfaces() : null);
                if (now >= next) next = now + 2000;
                failure = null;
            } catch (RuntimeException e) { failure = e.getMessage(); }
            try { Thread.sleep(50); } catch (InterruptedException e) { return; }
        }
    }
    int port() { return port; }
    String failure() { return failure; }
    JSONObject command(JSONObject request) throws org.json.JSONException {
        return new JSONObject(new String(nativeCommand(handle, request.toString()), StandardCharsets.UTF_8));
    }
    @Override public void close() {
        closing = true;
        worker.interrupt();
        nativeClose(handle);
        boolean interrupted = false;
        while (worker.isAlive()) {
            try { worker.join(); }
            catch (InterruptedException e) { interrupted = true; }
        }
        if (interrupted) Thread.currentThread().interrupt();
    }
    private static native int nativeCreate(long handle, String local, String root, AndroidCredentialStore.Identity signer, boolean auto);
    private static native void nativePoll(long handle, String interfaces, String mediaInterfaces);
    private static native byte[] nativeCommand(long handle, String request);
    private static native void nativeClose(long handle);
}
