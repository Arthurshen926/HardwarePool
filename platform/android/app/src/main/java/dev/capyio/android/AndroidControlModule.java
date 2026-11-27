package dev.capyio.android;

import android.content.Context;
import java.nio.charset.StandardCharsets;
import org.json.JSONArray;
import org.json.JSONObject;

final class AndroidControlModule {
    private final Context context;
    private final String nodeId;
    private final AndroidPairingDirectoryStore store;
    private final AndroidCredentialStore.Identity signer;
    private final Exception identityFailure;
    private volatile AndroidNativeControlListener listener;
    private volatile byte[] directory;
    private volatile String state = "not_configured";
    private volatile int count;
    AndroidControlModule(Context context, String nodeId) {
        this.context = context; this.nodeId = nodeId;
        this.store = new AndroidPairingDirectoryStore(context, nodeId);
        // Service.onCreate constructs this owner outside its lifecycle monitor.
        AndroidCredentialStore.Identity identity = null;
        Exception failure = null;
        try { identity = AndroidCredentialStore.identity(context, nodeId); }
        catch (Exception e) { failure = e; }
        signer = identity;
        identityFailure = failure;
    }
    String state() { return state; }
    int peerCount() { return count; }
    byte[] directory() { return directory; }
    AndroidNativeControlListener listener() { return listener; }
    void stopListener() { if (listener != null) listener.close(); listener = null; }
    void clearState() { directory = null; count = 0; state = "not_configured"; }
    boolean reload(AndroidNativeCatalogRuntime runtime) {
        try {
            byte[] bytes = store.load();
            if (identityFailure != null) throw identityFailure;
            if (listener == null) listener = new AndroidNativeControlListener(runtime, nodeId, store.issuerRoot(),
                    signer, context.getSharedPreferences("mesh-v2",0).getBoolean("auto", true));
            else listener.command(new JSONObject().put("action", "refresh"));
            count = new JSONObject(new String(bytes, StandardCharsets.UTF_8)).getJSONArray("peers").length();
            directory = bytes; state = "ready"; return true;
        } catch (Exception error) {
            stopListener(); directory = null; count = 0;
            if (error.getMessage() != null && error.getMessage().startsWith("RePairRequired")) state = "RePairRequired";
            else if (error == identityFailure || error instanceof java.security.GeneralSecurityException
                    || error.getMessage() != null && error.getMessage().startsWith("IdentityUnavailable")) state = "IdentityUnavailable";
            else state = "failed";
            return false;
        }
    }
    JSONObject status() {
        AndroidNativeControlListener active = listener;
        String storeState = state;
        if (active != null) {
            try { return active.command(new JSONObject().put("action", "status")); }
            catch (IllegalStateException | org.json.JSONException unavailable) { storeState = "failed"; }
        }
        try {
            return new JSONObject().put("storeState", storeState).put("revision", 0)
                    .put("peers", new JSONArray()).put("autoConnect", false);
        } catch (org.json.JSONException e) { throw new IllegalStateException(e); }
    }
    int connectedCount() {
        JSONArray peers = status().optJSONArray("peers"); int ready = 0;
        for (int i=0; i<peers.length(); i++) if ("Ready".equals(peers.optJSONObject(i).optString("state"))) ready++;
        return ready;
    }
    String peerMetadataJson() {
        JSONArray rows = status().optJSONArray("peers"), result = new JSONArray();
        for (int i=0; i<rows.length(); i++) {
            JSONObject peer = rows.optJSONObject(i);
            try { result.put(new JSONObject(peer, new String[]{"displayName","nodeId","pairedAtMs","revoked"})); }
            catch (org.json.JSONException e) { throw new IllegalStateException(e); }
        }
        return result.toString();
    }
    String command(AndroidNativeCatalogRuntime runtime, String input) throws Exception {
        if (input.length() > 512) throw new IllegalArgumentException("mesh command too large");
        JSONObject request = new JSONObject(input);
        switch (request.getString("action")) {
            case "reset":
                store.reset();
                if (!reload(runtime)) throw new IllegalStateException(state);
                break;
            case "trust":
                store.setTrust(request.getString("nodeId"), request.getLong("expectedRevision"), request.getBoolean("trustedPersonal"));
                if (!reload(runtime)) throw new IllegalStateException(state);
                break;
            case "auto":
                if (!context.getSharedPreferences("mesh-v2",0).edit().putBoolean("auto",request.getBoolean("enabled")).commit())
                    throw new IllegalStateException("cannot save mesh preference");
                listener.command(request);
                break;
            default: return listener.command(request).toString();
        }
        return "{}";
    }
}
