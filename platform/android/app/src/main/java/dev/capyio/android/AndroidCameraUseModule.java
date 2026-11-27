package dev.capyio.android;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import io.capyio.camera.lab.UnifiedCameraNodeFacade;

/** Camera Route orchestration. All calls run under the owning Node Service monitor. */
final class AndroidCameraUseModule {
    private final Context context;
    private String useJson = "{\"status\":\"idle\"}";
    private String routeId;
    private long startedAt;
    private String lastCommand = "";
    private final java.util.concurrent.atomic.AtomicReference<String> reply = new java.util.concurrent.atomic.AtomicReference<>();

    AndroidCameraUseModule(Context context) {
        this.context = context;
    }

    void start(AndroidNativeCatalogRuntime runtime, String peer, String publication) {
        useJson = runtime.cameraUse("start", peer, publication);
    }

    void stop(AndroidNativeCatalogRuntime runtime) {
        useJson = runtime.cameraUse("stop", "");
        synchronize(runtime);
    }

    String publicStateJson() {
        try {
            org.json.JSONObject use = new org.json.JSONObject(useJson);
            use.remove("config");
            use.remove("cameraCommand");
            use.remove("expiresAtMs");
            return use.toString();
        } catch (org.json.JSONException invalid) {
            return "{\"status\":\"idle\"}";
        }
    }

    void close() {
        if (routeId != null) {
            UnifiedCameraNodeFacade.stop(context);
            routeId = null;
        }
    }

    void synchronize(AndroidNativeCatalogRuntime runtime) {
        try {
            String result=reply.getAndSet(null);
            if(result!=null) runtime.cameraUse("control-result",result);
            useJson = runtime.cameraUse("poll", "");
            org.json.JSONObject use = new org.json.JSONObject(useJson);
            String id = use.optString("routeId");
            boolean run = use.optBoolean("shouldRun");
            if (routeId != null && (!run || !routeId.equals(id))) {
                close();
            }
            if (!run) {
                if (use.optBoolean("draining") && "stopped".equals(UnifiedCameraNodeFacade.snapshot().state())) {
                    runtime.cameraUse("drained", id);
                }
                return;
            }
            if (routeId == null) {
                if (context.checkSelfPermission(Manifest.permission.CAMERA)
                        != PackageManager.PERMISSION_GRANTED) {
                    useJson = runtime.cameraUse("failed", "");
                    return;
                }
                org.json.JSONObject config = use.getJSONObject("config");
                if (!UnifiedCameraNodeFacade.configureRoute(config.getString("streamId"), config.getLong("epoch"),
                        use.getLong("expiresAtMs"), config.optBoolean("hevc"))) {
                    useJson = runtime.cameraUse("failed", "");
                    return;
                }
                routeId = id;
                startedAt = android.os.SystemClock.elapsedRealtime();
                UnifiedCameraNodeFacade.start(context);
            }
            org.json.JSONObject liveConfig = use.getJSONObject("config");
            UnifiedCameraNodeFacade.renewRoute(liveConfig.getString("streamId"), liveConfig.getLong("epoch"), use.getLong("expiresAtMs"));
            org.json.JSONObject command=use.optJSONObject("cameraCommand");
            if(command!=null && !command.getString("request").equals(lastCommand)) {
                String request=command.getString("request");
                lastCommand=request;
                io.capyio.camera.lab.CameraCaptureService.control(liveConfig.getString("streamId"),liveConfig.getLong("epoch"),
                    command.getInt("kind"),command.getInt("value"),(ok,zoom)->reply.set(
                        new org.json.JSONArray().put(request).put(ok.booleanValue()).put(zoom.intValue()).toString()));
            }
            UnifiedCameraNodeFacade.Snapshot snapshot = UnifiedCameraNodeFacade.snapshot();
            if (snapshot.sentAccessUnits() > 0 && "active".equals(snapshot.state())
                    && !"active".equals(use.optString("status"))) {
                useJson = runtime.cameraUse("active", "");
            } else if ("failed".equals(snapshot.state())
                    || ("stopped".equals(snapshot.state())
                        && android.os.SystemClock.elapsedRealtime() - startedAt > 1000)
                    || (snapshot.sentAccessUnits() == 0
                        && android.os.SystemClock.elapsedRealtime() - startedAt > 15000)) {
                useJson = runtime.cameraUse("failed", "");
            }
        } catch (RuntimeException | org.json.JSONException failed) {
            close();
            try {
                useJson = runtime.cameraUse("failed", "");
            } catch (RuntimeException unavailable) {
                // Runtime teardown also stops capture.
            }
        }
    }
}
