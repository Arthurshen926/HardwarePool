package dev.capyio.android;

import android.Manifest;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.hardware.SensorManager;
import android.os.Binder;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Vibrator;

import dev.capyio.android.contract.ActualAudioFormat;
import dev.capyio.android.contract.AudioCapabilityKind;
import dev.capyio.android.contract.AudioCapabilitySnapshot;
import dev.capyio.android.contract.AudioCapabilityState;
import dev.capyio.android.contract.AudioNodeController;
import dev.capyio.android.contract.AudioNodeSnapshot;
import dev.capyio.android.contract.CapabilityCatalogSnapshot;
import dev.capyio.android.contract.CapabilityLifecycleController;
import dev.capyio.android.contract.CapabilityLifecycleSnapshot;
import dev.capyio.android.contract.CapabilityLifecycleState;
import dev.capyio.android.contract.CapabilityModuleRegistry;
import dev.capyio.android.contract.GamepadControlsSnapshot;
import dev.capyio.android.contract.GamepadNodeController;
import dev.capyio.android.contract.HardwarePresence;
import dev.capyio.android.contract.TransitionToken;
import dev.capyio.android.contract.TouchpadContactSnapshot;
import dev.capyio.android.contract.TouchpadControlsSnapshot;
import dev.capyio.android.contract.TouchpadNodeController;
import dev.capyio.android.lan.NativeLanSpeakerSessionConfig;
import dev.capyio.android.lan.NativeLanMicrophoneSessionConfig;
import io.capyio.camera.lab.UnifiedCameraNodeFacade;

/** Owns Android Node hardware resources independently of the Activity implementation. */
public final class AudioNodeService extends Service {
    private static final String ACTION_CONTROLLER_MODE = "dev.capyio.android.action.CONTROLLER_MODE";
    private static final String ACTION_START_MICROPHONE =
            "dev.capyio.android.action.START_MICROPHONE";
    private static final String ACTION_STOP_MICROPHONE =
            "dev.capyio.android.action.STOP_MICROPHONE";
    private static final String ACTION_START_SPEAKER =
            "dev.capyio.android.action.START_SPEAKER";
    private static final String ACTION_STOP_SPEAKER =
            "dev.capyio.android.action.STOP_SPEAKER";
    private static final String ACTION_START_IMU =
            "dev.capyio.android.action.START_IMU";
    private static final String ACTION_STOP_IMU =
            "dev.capyio.android.action.STOP_IMU";
    private static final String ACTION_START_GAMEPAD =
            "dev.capyio.android.action.START_GAMEPAD";
    private static final String ACTION_STOP_GAMEPAD =
            "dev.capyio.android.action.STOP_GAMEPAD";
    private static final String ACTION_START_TOUCHPAD =
            "dev.capyio.android.action.START_TOUCHPAD";
    private static final String ACTION_STOP_TOUCHPAD =
            "dev.capyio.android.action.STOP_TOUCHPAD";
    private static final String ACTION_START_HAPTICS =
            "dev.capyio.android.action.START_HAPTICS";
    private static final String ACTION_STOP_HAPTICS =
            "dev.capyio.android.action.STOP_HAPTICS";
    private static final String ACTION_STOP_ALL =
            "dev.capyio.android.action.STOP_ALL";
    private static final String ACTION_REFRESH_PUBLICATION =
            "dev.capyio.android.action.REFRESH_PUBLICATION";
    private static final String ACTION_ENABLE_BACKGROUND_WAITING =
            "dev.capyio.android.action.ENABLE_BACKGROUND_WAITING";
    private static final String ACTION_DISABLE_BACKGROUND_WAITING =
            "dev.capyio.android.action.DISABLE_BACKGROUND_WAITING";
    private static final String NODE_PREFERENCES = "capyio-node-connectivity-v1";
    private static final String BACKGROUND_WAITING_KEY = "background-waiting-enabled";
    private volatile boolean publicationForeground;
    private volatile boolean backgroundWaitingForeground;

    private static final String NOTIFICATION_CHANNEL_ID = "capyio-audio-node-v1";
    private static final int NOTIFICATION_ID = 4101;
    private static final String PROBLEM_FOREGROUND = "CAPY.ANDROID.FOREGROUND_DENIED";
    private static final String PROBLEM_PERMISSION = "CAPY.ANDROID.MIC_PERMISSION_DENIED";

    private final NodeBinder binder = new NodeBinder();
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final AudioNodeController controller = new AudioNodeController();
    private final CapabilityLifecycleController imuController =
            new CapabilityLifecycleController();
    private final GamepadNodeController gamepadController = new GamepadNodeController();
    private final TouchpadNodeController touchpadController = new TouchpadNodeController();
    private final CapabilityLifecycleController hapticsController =
            new CapabilityLifecycleController();
    private final AndroidSharingSelection sharingSelection = new AndroidSharingSelection();

    private CapabilityModuleRegistry capabilityRegistry;
    private MicrophoneSourceAdapter microphoneAdapter;
    private SpeakerSinkAdapter speakerAdapter;
    private ImuSourceAdapter imuAdapter;
    private volatile boolean gamepadMotionEnabled;
    private long controllerSettingsRevision;
    private long controllerSettingsRequestId;
    private String controllerSettingsError = "";
    private ControllerRouteAdapter controllerRouteAdapter;
    private TouchpadRouteAdapter touchpadAdapter;
    private AndroidHapticsSinkAdapter hapticsAdapter;
    private HapticsDataWorker hapticsDataWorker;
    private AndroidNativeCatalogRuntime catalogRuntime;
    private AndroidNativeControlListener controlListener;
    private static final String TOUCHPAD_TRUST_PREFERENCES = "capyio_touchpad_trust_v1";
    private long nextRememberedConsentCheck;
    private boolean applyControllerPreferences(boolean enabled, int strength) {
        if (strength < 0 || strength > 100) return false;
        if (enabled == gamepadMotionEnabled && strength == hapticsAdapter.strengthPercent()) return true;
        boolean startedMotion = enabled && !gamepadMotionEnabled
                && gamepadController.lifecycle().state() == CapabilityLifecycleState.ACTIVE;
        if (startedMotion && !imuAdapter.startForGamepad()) return false;
        int previousStrength = hapticsAdapter.strengthPercent();
        try { hapticsAdapter.setStrengthPercent(strength); }
        catch (RuntimeException unavailable) {
            if (startedMotion) imuAdapter.stopForGamepad();
            return false;
        }
        long revision = controllerSettingsRevision + 1;
        boolean saved = getSharedPreferences("capyio-gamepad", MODE_PRIVATE).edit()
                .putBoolean("motion-enabled", enabled).putInt("haptics-strength", strength)
                .putLong("settings-revision", revision).commit();
        if (!saved) {
            hapticsAdapter.setStrengthPercent(previousStrength);
            if (startedMotion) imuAdapter.stopForGamepad();
            getSharedPreferences("capyio-gamepad", MODE_PRIVATE).edit()
                    .putBoolean("motion-enabled", gamepadMotionEnabled).putInt("haptics-strength", previousStrength)
                    .putLong("settings-revision", controllerSettingsRevision).commit();
            return false;
        }
        gamepadMotionEnabled = enabled;
        if (!enabled) imuAdapter.stopForGamepad();
        controllerSettingsRevision = revision;
        // Preserve the last completed remote acknowledgement across a local edit:
        // the control worker may not have sent that result yet.
        notifyStateListener();
        return true;
    }

    // Only called on the main service poll while holding the service monitor.
    // A settings edit does not create a Route, grant vibration, or start a controller.
    private void synchronizeControllerSettings() {
        try {
            String pending = catalogRuntime.controllerSettings(controllerSettingsRevision,
                    gamepadMotionEnabled, hapticsAdapter.strengthPercent(),
                    controllerSettingsRequestId, controllerSettingsError);
            if ("null".equals(pending)) return;
            org.json.JSONObject request = new org.json.JSONObject(pending);
            long id = request.getLong("requestId");
            String error = "";
            if (request.getLong("expectedRevision") != controllerSettingsRevision) {
                error = "settings_revision_conflict";
            } else {
                boolean enabled = request.getBoolean("motionEnabled");
                int strength = request.getInt("hapticsStrength");
                // Reject the complete edit if enabling an already-running controller's
                // motion source fails, leaving the previous strength unchanged.
                if (!applyControllerPreferences(enabled, strength)) error = "settings_apply_failed";
            }
            controllerSettingsRequestId = id;
            controllerSettingsError = error;
            // Publish actual applied values; the next poll handles any subsequent request.
        } catch (org.json.JSONException invalid) {
            controllerSettingsError = "invalid_settings_request";
        }
    }

    private String authenticatedControllerReceiver = "null";
    private String controllerUseRoute = "";
    private String controllerUseJson = "null";
    private long controllerUseStartedAt;
    private String controllerUseDiagnosticState = "";
    private final java.util.Map<String, AudioRouteJob> audioRouteJobs = new java.util.HashMap<>();
    private String audioUsesJson = "[]";
    private String cameraUseJson = "{\"status\":\"idle\"}";
    private String displayUseJson = "{\"status\":\"idle\"}";
    private String displayOperation;
    private boolean displayReceiverOpened;
    private String cameraRouteId;
    private long cameraRouteStartedAt;
    private static final class AudioRouteJob {
        final String id;
        final AudioCapabilityKind kind;
        final dev.capyio.android.lan.NativeLanRouteGuard guard;
        final java.net.DatagramSocket socket;
        boolean started;
        long startedAt;
        AudioRouteJob(String id, AudioCapabilityKind kind, dev.capyio.android.lan.NativeLanRouteGuard guard, java.net.DatagramSocket socket) {
            this.id=id; this.kind=kind; this.guard=guard; this.socket=socket;
        }
    }
    private final Runnable secureTouchpadPoll = new Runnable() {
        @Override public void run() {
            synchronized (AudioNodeService.this) {
                if (destroying || catalogRuntime == null) return;
                synchronizeControllerSettings();
                synchronizeControllerUse();
                synchronizeAudioUses();
                synchronizeCameraUse();
                synchronizeDisplayUse();
                long now = android.os.SystemClock.elapsedRealtime();
                if (now >= nextRememberedConsentCheck) {
                    nextRememberedConsentCheck = now + 1000;
                    approveRememberedTouchpadRequests();
                    configureAuthenticatedControllerReceiver();
                }
                long hapticsJob = AndroidNativeHapticsData.nativePending(catalogRuntime.nativeHandle());
                if (hapticsJob > 0 && (hapticsDataWorker == null || !hapticsDataWorker.isAlive())) {
                    long generation = hapticsAdapter.beginRemote();
                    if (generation > 0 && refreshForegroundSafely()) {
                        hapticsDataWorker = new HapticsDataWorker(hapticsJob, generation, hapticsAdapter);
                        hapticsDataWorker.start();
                    } else {
                        if (generation > 0) hapticsAdapter.endRemote(generation);
                        AndroidNativeHapticsData.nativeClose(hapticsJob);
                    }
                }
                long job = AndroidNativeTouchpadData.nativePending(catalogRuntime.nativeHandle());
                if (job != 0) {
                    CapabilityLifecycleSnapshot lifecycle = touchpadController.lifecycle();
                    if (lifecycle.state() == CapabilityLifecycleState.ACTIVE
                            || lifecycle.state() == CapabilityLifecycleState.STARTING) {
                        // A user may have opened the old local-lab touchpad before a real
                        // authenticated Route arrived. Stop that worker, retain the pending
                        // secure listener, and let the next poll start the requested Route.
                        TransitionToken stop = touchpadController.beginStop();
                        if (stop.accepted()) touchpadAdapter.stop(stop.generation());
                    } else if (lifecycle.state() != CapabilityLifecycleState.STOPPING) {
                        TransitionToken transition = touchpadController.beginStart();
                        if (transition.accepted()
                                && touchSurfacePresence == HardwarePresence.PRESENT
                                && refreshForegroundSafely()) {
                            touchpadAdapter.startSecure(transition.generation(), job);
                        } else {
                            AndroidNativeTouchpadData.nativeStop(job);
                            if (transition.accepted()) touchpadController.fail(
                                    transition.generation(), TouchpadRouteAdapter.PROBLEM_TRANSPORT);
                        }
                    }
                    notifyStateListener();
                }
            }
            mainHandler.postDelayed(this, 100);
        }
    };
    private AndroidPairingDirectoryStore pairingDirectoryStore;
    private byte[] pairedDirectoryJson;
    private String pairingStoreState = "not_configured";
    private int pairedPeerCount;
    private String nativeCatalogJson;
    private String nodeId;
    private HardwarePresence touchSurfacePresence;
    private boolean foreground;
    private boolean destroying;
    private Runnable stateListener;

    private long activePairingGeneration(String peerId) throws org.json.JSONException {
        if (!"ready".equals(pairingStoreState) || pairedDirectoryJson == null) return -1;
        org.json.JSONArray peers = new org.json.JSONObject(new String(
                pairedDirectoryJson, java.nio.charset.StandardCharsets.UTF_8)).getJSONArray("peers");
        for (int index = 0; index < peers.length(); index++) {
            org.json.JSONObject peer = peers.getJSONObject(index);
            if (peerId.equals(peer.getString("nodeId"))
                    && "active".equals(peer.getJSONObject("pairing").getString("state"))) {
                return peer.getLong("pairedAtMs");
            }
        }
        return -1;
    }

    private void approveRememberedTouchpadRequests() {
        try {
            org.json.JSONArray requests = new org.json.JSONArray(catalogRuntime.touchpadRequestsJson());
            android.content.SharedPreferences trusted = getSharedPreferences(
                    TOUCHPAD_TRUST_PREFERENCES, Context.MODE_PRIVATE);
            for (int index = 0; index < requests.length(); index++) {
                org.json.JSONObject request = requests.getJSONObject(index);
                String peer = request.getString("peerNodeId");
                long generation = activePairingGeneration(peer);
                String key = resourceTrustKey(request);
                // Legacy peer-only grants applied only to touchpad, never actuators.
                if (ResourceConsentMemory.allows(request.optString("resourceKind"), generation,
                        trusted.getLong(key, -1), trusted.getLong(peer, -1))) {
                    catalogRuntime.resolveTouchpadRequest(request.getString("routeId"), true);
                }
            }
        } catch (org.json.JSONException unavailable) {
            // Keep the normal visible approval request when metadata is unavailable.
        }
    }

    private static String resourceTrustKey(org.json.JSONObject request) throws org.json.JSONException {
        return request.getString("peerNodeId") + ":" + request.getString("capabilityId");
    }

    private void stopHapticsData() {
        if (hapticsDataWorker != null) hapticsDataWorker.stopData();
        hapticsAdapter.stop();
    }

    private void configureAuthenticatedControllerReceiver() {
        String current = catalogRuntime.controllerReceiverJson();
        if (current.equals(authenticatedControllerReceiver)) return;
        if (!controllerUseRoute.isEmpty()) {
            // The authorized Route owner configured this exact session's endpoint.
            // A repeated advertisement must not restart its live sender.
            authenticatedControllerReceiver = current;
            return;
        }
        controllerRouteAdapter.stop();
        controllerRouteAdapter.clearEndpoint();
        authenticatedControllerReceiver = current;
        if (!"null".equals(current)) {
            try {
                org.json.JSONObject offer = new org.json.JSONObject(current);
                UnifiedCameraNodeFacade.configurePeer(offer.getString("host"));
                if (offer.getInt("port") != 0 && controllerRouteAdapter.configure(offer.getString("host"),
                        offer.getInt("port"), offer.getString("token"))) {
                    // Receiving an offer does not start sensors or touch controls.
                    // Only an already explicitly active local Source may publish.
                    startControllerRouteIfNeeded();
                }
            } catch (org.json.JSONException invalid) {
                controllerRouteAdapter.clearEndpoint();
            }
        } else {
            UnifiedCameraNodeFacade.stop(AudioNodeService.this);
            UnifiedCameraNodeFacade.configurePeer(null);
        }
        notifyStateListener();
    }

    private void synchronizeControllerUse() {
        try {
            String current = catalogRuntime.controllerUse("poll", "", "", controllerUseRoute,
                    controllerRouteAdapter.hasSentFrame());
            controllerUseJson = current;
            org.json.JSONObject use = "null".equals(current) ? null : new org.json.JSONObject(current);
            String diagnostic = use == null ? "idle" : use.optString("routeId") + " "
                    + use.optString("state") + " run=" + use.optBoolean("shouldRun")
                    + " " + use.optString("error");
            if (!diagnostic.equals(controllerUseDiagnosticState)) {
                controllerUseDiagnosticState = diagnostic;
                android.util.Log.i("CapyIOController", diagnostic);
            }
            if (use == null || !use.optBoolean("shouldRun")) {
                if (!controllerUseRoute.isEmpty()) {
                    controllerUseRoute = "";
                    endGamepad();
                    endImu();
                    controllerRouteAdapter.stop();
                }
                return;
            }
            String route = use.getString("routeId");
            if (route.equals(controllerUseRoute)) {
                if (!controllerRouteAdapter.hasSentFrame()
                        && ("active".equals(use.optString("state"))
                        || android.os.SystemClock.elapsedRealtime() - controllerUseStartedAt > 10_000)) {
                    controllerUseJson = catalogRuntime.controllerUse("failed", "", "", route, false);
                    controllerUseRoute = "";
                    endGamepad();
                    endImu();
                    controllerRouteAdapter.stop();
                }
                return;
            }
            endGamepad();
            endImu();
            controllerRouteAdapter.stop();
            org.json.JSONObject endpoint = use.getJSONObject("receiver");
            if (!controllerRouteAdapter.configure(endpoint.getString("host"), endpoint.getInt("port"), endpoint.getString("token"))) return;
            controllerUseRoute = route;
            controllerUseStartedAt = android.os.SystemClock.elapsedRealtime();
            if ("dsu".equals(use.getString("mode"))) beginImu();
            else beginGamepad();
            notifyStateListener();
        } catch (RuntimeException | org.json.JSONException failure) {
            android.util.Log.w("CapyIOController", "Service controller handoff failed: " + failure.getClass().getSimpleName());
            if (!controllerUseRoute.isEmpty()) {
                controllerUseRoute = "";
                endGamepad();
                endImu();
                controllerRouteAdapter.stop();
            }
        }
    }

    private void synchronizeDisplayUse() {
        try {
            displayUseJson=catalogRuntime.displayUse("poll","");
            org.json.JSONObject state=new org.json.JSONObject(displayUseJson);
            String phase=state.optString("status");
            if(state.optBoolean("probe")&&!state.optString("routeId").isEmpty()
                    &&("awaiting_consent".equals(phase)||"starting".equals(phase))) {
                org.json.JSONObject selected=DisplayQualitySelection.choose(this,state);
                displayUseJson=catalogRuntime.displayUse(selected!=null?"supported":"failed",
                        selected!=null?selected.toString():"requested_display_mode_unsupported");
            }
            if(state.optBoolean("hasLaunch")&&displayOperation==null) {
                String operation=state.getString("operationId");
                byte[] record=catalogRuntime.displayRecord(null);
                try {
                    displayOperation=operation;
                    displayReceiverOpened=false;
                    dev.capyio.display.app.NodeDisplaySession.open(this,operation,record,new dev.capyio.display.app.NodeDisplaySession.Events(){
                        public void acknowledged(byte[] acknowledgement){
                            synchronized(AudioNodeService.this){try{catalogRuntime.displayRecord(acknowledgement);}finally{java.util.Arrays.fill(acknowledgement,(byte)0);}}
                        }
                        public void presented(long frames){
                            synchronized(AudioNodeService.this){if(!destroying&&operation.equals(displayOperation))displayUseJson=catalogRuntime.displayUse("presented",Long.toString(frames));}
                        }
                        public void stopped(String failure){
                            synchronized(AudioNodeService.this){if(!destroying&&operation.equals(displayOperation)){displayOperation=null;displayUseJson=catalogRuntime.displayUse(failure.isEmpty()?"stop":"failed",dev.capyio.display.app.DisplayReceiverPresentation.failure(failure));}}
                        }
                    });
                } finally {java.util.Arrays.fill(record,(byte)0);}
            }
            if(displayOperation!=null&&state.optBoolean("ready")&&!displayReceiverOpened) {
                dev.capyio.display.app.NodeDisplaySession.begin(this,displayOperation);displayReceiverOpened=true;
            }
            if(displayOperation!=null && ("idle".equals(phase)||"failed".equals(phase))) {
                displayOperation=null;dev.capyio.display.app.NodeDisplaySession.stop();
            }
        } catch(RuntimeException|org.json.JSONException failure) {
            displayOperation=null;dev.capyio.display.app.NodeDisplaySession.stop();
            try{displayUseJson=catalogRuntime.displayUse("failed","display_receiver_failed");}catch(RuntimeException ignored){ }
        }
    }

    private void synchronizeCameraUse() {
        try {
            cameraUseJson=catalogRuntime.cameraUse("poll","");
            org.json.JSONObject use=new org.json.JSONObject(cameraUseJson);
            String id=use.optString("routeId");
            boolean run=use.optBoolean("shouldRun");
            if(cameraRouteId!=null&&(!run||!cameraRouteId.equals(id))) {
                UnifiedCameraNodeFacade.stop(this);cameraRouteId=null;
            }
            if(!run)return;
            if(cameraRouteId==null) {
                if(checkSelfPermission(Manifest.permission.CAMERA)!=PackageManager.PERMISSION_GRANTED) {
                    cameraUseJson=catalogRuntime.cameraUse("failed","");return;
                }
                org.json.JSONObject config=use.getJSONObject("config");
                if(!UnifiedCameraNodeFacade.configureRoute(config.getString("host"),config.getString("streamId"),config.getLong("epoch"),use.getLong("expiresAtMs"))) {
                    cameraUseJson=catalogRuntime.cameraUse("failed","");return;
                }
                cameraRouteId=id;cameraRouteStartedAt=android.os.SystemClock.elapsedRealtime();
                UnifiedCameraNodeFacade.start(this);
            }
            UnifiedCameraNodeFacade.Snapshot snapshot=UnifiedCameraNodeFacade.snapshot();
            if(snapshot.sentAccessUnits()>0&&"active".equals(snapshot.state())&&!"active".equals(use.optString("status")))
                cameraUseJson=catalogRuntime.cameraUse("active","");
            else if("failed".equals(snapshot.state())||("stopped".equals(snapshot.state())&&android.os.SystemClock.elapsedRealtime()-cameraRouteStartedAt>1000)
                    ||(snapshot.sentAccessUnits()==0&&android.os.SystemClock.elapsedRealtime()-cameraRouteStartedAt>15000))
                cameraUseJson=catalogRuntime.cameraUse("failed","");
        }catch(RuntimeException|org.json.JSONException failed) {
            if(cameraRouteId!=null){UnifiedCameraNodeFacade.stop(this);cameraRouteId=null;}
            try{cameraUseJson=catalogRuntime.cameraUse("failed","");}catch(RuntimeException unavailable){/* Runtime teardown also stops capture. */}
        }
    }

    private void synchronizeAudioUses() {
        try {
            audioUsesJson = catalogRuntime.audioUse("poll", "", "", "", 0);
            org.json.JSONArray uses = new org.json.JSONArray(audioUsesJson);
            java.util.Set<String> live = new java.util.HashSet<>();
            for (int i=0;i<uses.length();i++) if (uses.getJSONObject(i).optBoolean("shouldPrepare")) live.add(uses.getJSONObject(i).getString("routeId"));
            for (String id : new java.util.ArrayList<>(audioRouteJobs.keySet())) {
                if (!live.contains(id)) {
                    AudioRouteJob job=audioRouteJobs.remove(id);
                    job.guard.revoke(); job.socket.close(); stopCapability(job.kind);
                }
            }
            for (int i=0;i<uses.length();i++) {
                org.json.JSONObject use=uses.getJSONObject(i);
                if (!use.optBoolean("shouldPrepare")) continue;
                String id=use.getString("routeId");
                try {
                boolean microphone="microphone".equals(use.getString("direction"));
                AudioCapabilityKind kind=microphone?AudioCapabilityKind.MICROPHONE_SOURCE:AudioCapabilityKind.SPEAKER_SINK;
                AudioRouteJob job=audioRouteJobs.get(id);
                if (job==null) {
                    AudioCapabilitySnapshot state=microphone?snapshot().microphone():snapshot().speaker();
                    if (state.state()!=AudioCapabilityState.STOPPED && state.state()!=AudioCapabilityState.FAILED) {
                        catalogRuntime.audioUse("busy", id,"","",0); continue;
                    }
                    org.json.JSONObject config=use.getJSONObject("config");
                    dev.capyio.android.lan.NativeLanRouteBinding binding=new dev.capyio.android.lan.NativeLanRouteBinding(
                            java.util.UUID.fromString(use.getString("sessionId")), java.util.UUID.fromString(id),
                            java.util.UUID.fromString(config.getString("streamId")), config.getLong("epoch"), use.getLong("expiresAtMs"),System.currentTimeMillis());
                    dev.capyio.android.lan.NativeLanRouteGuard guard=new dev.capyio.android.lan.NativeLanRouteGuard(binding);
                    java.net.DatagramSocket socket=new java.net.DatagramSocket(0);
                    boolean configured=false;
                    try {
                        configured=microphone?microphoneAdapter.configureRoute(binding.microphoneBaselineConfig(config.getString("host"),socket.getLocalPort(),config.getInt("peerPort"),System.currentTimeMillis()),guard,socket)
                                :speakerAdapter.configureRoute(binding.speakerBaselineConfig(config.getString("host"),socket.getLocalPort(),config.getInt("peerPort"),System.currentTimeMillis()),guard,socket);
                        if (!configured) {guard.revoke();socket.close();continue;}
                        job=new AudioRouteJob(id,kind,guard,socket);
                        audioRouteJobs.put(id,job);
                        catalogRuntime.audioUse("prepared",id,"","",socket.getLocalPort());
                    } catch (RuntimeException | org.json.JSONException failed) {guard.revoke();socket.close();throw failed;}
                }
                if (use.optBoolean("shouldRun") && !job.started) {
                    if (microphone && checkSelfPermission(Manifest.permission.RECORD_AUDIO)!=PackageManager.PERMISSION_GRANTED) {
                        catalogRuntime.audioUse("failed",id,"","",0); continue;
                    }
                    job.started=true; job.startedAt=android.os.SystemClock.elapsedRealtime();
                    startCapability(kind);
                }
                AudioCapabilitySnapshot state=microphone?snapshot().microphone():snapshot().speaker();
                if (job.started && state.state()==AudioCapabilityState.ACTIVE && state.framesProcessed()>0 && !"active".equals(use.optString("status"))) {
                    catalogRuntime.audioUse("active",id,"","",0);
                } else if (job.started && (state.state()==AudioCapabilityState.FAILED || state.state()==AudioCapabilityState.STOPPED
                        || (microphone && state.framesProcessed()==0 && android.os.SystemClock.elapsedRealtime()-job.startedAt>15_000))) {
                    catalogRuntime.audioUse("failed",id,"","",0);
                }
                } catch (RuntimeException | org.json.JSONException | java.io.IOException failed) {
                    AudioRouteJob failedJob=audioRouteJobs.remove(id);
                    if (failedJob!=null) {failedJob.guard.revoke();failedJob.socket.close();stopCapability(failedJob.kind);}
                    catalogRuntime.audioUse("failed",id,"","",0);
                }
            }
        } catch (RuntimeException | org.json.JSONException failed) {
            for (AudioRouteJob job:audioRouteJobs.values()) {job.guard.revoke();job.socket.close();stopCapability(job.kind);}
            audioRouteJobs.clear();
        }
    }

    public static void startMicrophone(Context context) {
        startForegroundAction(context, ACTION_START_MICROPHONE);
    }

    public static void startSpeaker(Context context) {
        startForegroundAction(context, ACTION_START_SPEAKER);
    }

    public static void stopMicrophone(Context context) {
        context.startService(new Intent(context, AudioNodeService.class)
                .setAction(ACTION_STOP_MICROPHONE));
    }

    public static void stopSpeaker(Context context) {
        context.startService(new Intent(context, AudioNodeService.class)
                .setAction(ACTION_STOP_SPEAKER));
    }

    public static void startImu(Context context) {
        startForegroundAction(context, ACTION_START_IMU);
    }

    public static void stopImu(Context context) {
        startServiceAction(context, ACTION_STOP_IMU);
    }

    public static void startGamepad(Context context) {
        startForegroundAction(context, ACTION_START_GAMEPAD);
    }

    public static void stopGamepad(Context context) {
        startServiceAction(context, ACTION_STOP_GAMEPAD);
    }

    public static void startTouchpad(Context context) {
        startForegroundAction(context, ACTION_START_TOUCHPAD);
    }

    public static void stopTouchpad(Context context) {
        startServiceAction(context, ACTION_STOP_TOUCHPAD);
    }

    public static void startHaptics(Context context) {
        startForegroundAction(context, ACTION_START_HAPTICS);
    }

    public static void stopHaptics(Context context) {
        startServiceAction(context, ACTION_STOP_HAPTICS);
    }

    private static void startServiceAction(Context context, String action) {
        context.startService(new Intent(context, AudioNodeService.class).setAction(action));
    }

    private static void startForegroundAction(Context context, String action) {
        Intent intent = new Intent(context, AudioNodeService.class).setAction(action);
        context.startForegroundService(intent);
    }

    static boolean backgroundWaitingPreference(Context context) {
        return context.getSharedPreferences(NODE_PREFERENCES, Context.MODE_PRIVATE)
                .getBoolean(BACKGROUND_WAITING_KEY, false);
    }

    static void restoreBackgroundWaiting(Context context) {
        if (backgroundWaitingPreference(context)) {
            startForegroundAction(context, ACTION_ENABLE_BACKGROUND_WAITING);
        } else if (!context.getSharedPreferences(NODE_PREFERENCES, Context.MODE_PRIVATE)
                .getStringSet("shared-capabilities", java.util.Set.of()).isEmpty()) {
            // Restore publication intent, not capture/input workers or Route grants.
            startForegroundAction(context, ACTION_REFRESH_PUBLICATION);
        }
    }

    private void setBackgroundWaitingPreference(boolean enabled) {
        getSharedPreferences(NODE_PREFERENCES, Context.MODE_PRIVATE)
                .edit().putBoolean(BACKGROUND_WAITING_KEY, enabled).apply();
    }

    @Override
    public void onCreate() {
        super.onCreate();
        nodeId = NodeIdentityStore.loadOrCreate(this);
        pairingDirectoryStore = new AndroidPairingDirectoryStore(this, nodeId);
        byte[] pendingControlCredential = null;
        try {
            pairedDirectoryJson = pairingDirectoryStore.load();
            pairedPeerCount = pairingDirectoryStore.peerCount(pairedDirectoryJson);
            AndroidCredentialStore credentialStore = new AndroidCredentialStore(this);
            String[] activeHandles = pairingDirectoryStore.activeCredentialHandles(
                    pairedDirectoryJson);
            for (String handle : activeHandles) {
                byte[] credential = credentialStore.load(handle);
                if (activeHandles.length == 1) {
                    pendingControlCredential = credential;
                } else {
                    java.util.Arrays.fill(credential, (byte) 0);
                }
            }
            pairingStoreState = "ready";
        } catch (java.io.IOException
                | AndroidCredentialStore.CredentialStoreException
                | RuntimeException unavailable) {
            if (pendingControlCredential != null) {
                java.util.Arrays.fill(pendingControlCredential, (byte) 0);
                pendingControlCredential = null;
            }
            pairedDirectoryJson = null;
            pairedPeerCount = 0;
            pairingStoreState = "failed";
        }
        AndroidHardwareInventory inventory = AndroidHardwareInventory.probe(this);
        touchSurfacePresence = inventory.touchSurfacePresence();
        capabilityRegistry = AndroidCapabilityModules.createRegistry(
                controller,
                imuController,
                gamepadController,
                touchpadController,
                hapticsController,
                () -> checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                        == PackageManager.PERMISSION_GRANTED,
                () -> Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
                        || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                                == PackageManager.PERMISSION_GRANTED,
                AudioNodeService::cameraLifecycleSnapshot,
                () -> checkSelfPermission(Manifest.permission.CAMERA)
                        == PackageManager.PERMISSION_GRANTED,
                true,
                true,
                inventory.microphonePresence(),
                inventory.speakerPresence(),
                inventory.cameraPresence(),
                inventory.imuPresence(),
                inventory.touchSurfacePresence(),
                inventory.vibratorPresence());
        imuAdapter = new ImuSourceAdapter(
                getSystemService(SensorManager.class),
                new ImuSourceAdapter.Listener() {
                    @Override
                    public void onStarted(long generation) {
                        imuController.completeStart(generation);
                        startControllerRouteIfNeeded();
                        notifyStateListener();
                    }

                    @Override
                    public void onStopped(long generation) {
                        imuController.completeStop(generation);
                        stopControllerRouteIfUnused();
                        notifyStateListener();
                    }

                    @Override
                    public void onFailed(long generation, String problemCode) {
                        imuController.fail(generation, problemCode);
                        stopControllerRouteIfUnused();
                        notifyStateListener();
                    }
                });
        gamepadMotionEnabled = getSharedPreferences("capyio-gamepad", MODE_PRIVATE)
                .getBoolean("motion-enabled", true);
        controllerSettingsRevision = Math.max(1L, getSharedPreferences("capyio-gamepad", MODE_PRIVATE)
                .getLong("settings-revision", 1L));
        controllerRouteAdapter = new ControllerRouteAdapter(
                gamepadController::controls, imuAdapter::latestSample,
                () -> imuController.snapshot().state() == CapabilityLifecycleState.ACTIVE
                        || (gamepadMotionEnabled
                        && gamepadController.lifecycle().state() == CapabilityLifecycleState.ACTIVE));
        hapticsAdapter = new AndroidHapticsSinkAdapter(
                getSystemService(Vibrator.class), hapticsController, this::postStateChanged);
        hapticsAdapter.setStrengthPercent(getSharedPreferences("capyio-gamepad", MODE_PRIVATE)
                .getInt("haptics-strength", 70));
        touchpadAdapter = new TouchpadRouteAdapter(new TouchpadRouteAdapter.Listener() {
            @Override
            public void onStarted(long generation) {
                completeTouchpadStart(generation);
            }

            @Override
            public void onStopped(long generation) {
                completeTouchpadStop(generation);
            }

            @Override
            public void onFailed(long generation, String problemCode) {
                failTouchpad(generation, problemCode);
            }
        });
        createNotificationChannel();
        NativeLanMicrophoneSessionConfig microphoneConfig;
        try {
            microphoneConfig = NativeMicrophoneConfigLoader.load(this);
        } catch (RuntimeException invalidConfig) {
            microphoneConfig = null;
        }
        microphoneAdapter = new MicrophoneSourceAdapter(
                listenerFor(AudioCapabilityKind.MICROPHONE_SOURCE), microphoneConfig);
        NativeLanSpeakerSessionConfig speakerConfig;
        try {
            speakerConfig = NativeSpeakerConfigLoader.load(this);
        } catch (RuntimeException invalidConfig) {
            speakerConfig = null;
        }
        speakerAdapter = new SpeakerSinkAdapter(
                listenerFor(AudioCapabilityKind.SPEAKER_SINK), speakerConfig);
        CapabilityCatalogSnapshot startupCatalog = capabilityCatalogSnapshot();
        // Preserve the previously automatic speaker publication once, then honor opt-outs.
        android.content.SharedPreferences publicationPreferences = getSharedPreferences(NODE_PREFERENCES, MODE_PRIVATE);
        if (!publicationPreferences.getBoolean("speaker-publication-migrated", false)) {
            java.util.Set<String> migrated = new java.util.HashSet<>(publicationPreferences.getStringSet("shared-capabilities", java.util.Set.of()));
            migrated.add(nodeId + ":android.speaker");
            publicationPreferences.edit().putStringSet("shared-capabilities", migrated)
                    .putBoolean("speaker-publication-migrated", true).commit();
        }
        for (String selected : getSharedPreferences(NODE_PREFERENCES, MODE_PRIVATE)
                .getStringSet("shared-capabilities", java.util.Set.of())) {
            sharingSelection.update(startupCatalog, selected, true);
        }
        publicationForeground = !sharingSelection.snapshot().isEmpty();
        nativeCatalogJson = publicationCatalogJson();
        catalogRuntime = new AndroidNativeCatalogRuntime(nativeCatalogJson);
        if (pendingControlCredential != null && pairedDirectoryJson != null) {
            try {
                controlListener = new AndroidNativeControlListener(
                        catalogRuntime, nodeId, pairedDirectoryJson, pendingControlCredential);
            } catch (RuntimeException unavailable) {
                pairingStoreState = "failed";
                pairedPeerCount = 0;
                pairedDirectoryJson = null;
            } finally {
                java.util.Arrays.fill(pendingControlCredential, (byte) 0);
            }
        }
        mainHandler.post(secureTouchpadPoll);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent == null ? null : intent.getAction();
        if (ACTION_REFRESH_PUBLICATION.equals(action)) {
            publicationForeground = !sharingSelection.snapshot().isEmpty();
            refreshForegroundSafely();
        } else if (ACTION_ENABLE_BACKGROUND_WAITING.equals(action)) {
            backgroundWaitingForeground = controlListenerAvailable();
            if (refreshForegroundSafely() && backgroundWaitingForeground) {
                setBackgroundWaitingPreference(true);
            } else {
                backgroundWaitingForeground = false;
                setBackgroundWaitingPreference(false);
            }
            notifyStateListener();
        } else if (ACTION_DISABLE_BACKGROUND_WAITING.equals(action)) {
            backgroundWaitingForeground = false;
            setBackgroundWaitingPreference(false);
            refreshForegroundSafely();
            notifyStateListener();
        } else if (ACTION_START_MICROPHONE.equals(action)) {
            if (checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                    != PackageManager.PERMISSION_GRANTED) {
                recordPermissionFailure();
                stopSelf(startId);
            } else {
                startCapability(AudioCapabilityKind.MICROPHONE_SOURCE);
            }
        } else if (ACTION_STOP_MICROPHONE.equals(action)) {
            stopCapability(AudioCapabilityKind.MICROPHONE_SOURCE);
        } else if (ACTION_START_SPEAKER.equals(action)) {
            startCapability(AudioCapabilityKind.SPEAKER_SINK);
        } else if (ACTION_STOP_SPEAKER.equals(action)) {
            stopCapability(AudioCapabilityKind.SPEAKER_SINK);
        } else if (ACTION_CONTROLLER_MODE.equals(action)) {
            String mode = intent.getStringExtra("controllerMode");
            if ("touch".equals(mode)) {
                endImu();
                beginGamepad();
            } else if ("motion".equals(mode)) {
                endGamepad();
                stopHapticsData();
                beginImu();
            } else if ("stopped".equals(mode)) {
                endGamepad();
                endImu();
                stopHapticsData();
                refreshForegroundSafely();
            }
        } else if (ACTION_START_IMU.equals(action)) {
            beginImu();
        } else if (ACTION_STOP_IMU.equals(action)) {
            endImu();
        } else if (ACTION_START_GAMEPAD.equals(action)) {
            beginGamepad();
        } else if (ACTION_STOP_GAMEPAD.equals(action)) {
            endGamepad();
        } else if (ACTION_START_TOUCHPAD.equals(action)) {
            beginTouchpad();
        } else if (ACTION_STOP_TOUCHPAD.equals(action)) {
            endTouchpad();
        } else if (ACTION_START_HAPTICS.equals(action)) {
            hapticsAdapter.start();
            refreshForegroundSafely();
        } else if (ACTION_STOP_HAPTICS.equals(action)) {
            stopHapticsData();
            refreshForegroundSafely();
        } else if (ACTION_STOP_ALL.equals(action)) {
            publicationForeground = false;
            backgroundWaitingForeground = false;
            setBackgroundWaitingPreference(false);
            stopCapability(AudioCapabilityKind.MICROPHONE_SOURCE);
            stopCapability(AudioCapabilityKind.SPEAKER_SINK);
            endImu();
            endGamepad();
            endTouchpad();
            stopHapticsData();
            UnifiedCameraNodeFacade.stop(this);
            refreshForegroundSafely();
        }
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return binder;
    }

    @Override
    public synchronized void onDestroy() {
        destroying = true;
        displayOperation=null;
        dev.capyio.display.app.NodeDisplaySession.stop();
        if(cameraRouteId!=null){UnifiedCameraNodeFacade.stop(this);cameraRouteId=null;}
        for (AudioRouteJob job:audioRouteJobs.values()) {job.guard.revoke();job.socket.close();}
        audioRouteJobs.clear();
        mainHandler.removeCallbacks(secureTouchpadPoll);
        TransitionToken microphone = controller.beginStop(AudioCapabilityKind.MICROPHONE_SOURCE);
        if (microphone.accepted()) {
            microphoneAdapter.stop(microphone.generation());
        }
        TransitionToken speaker = controller.beginStop(AudioCapabilityKind.SPEAKER_SINK);
        if (speaker.accepted()) {
            speakerAdapter.stop(speaker.generation());
        }
        TransitionToken imu = imuController.beginStop();
        if (imu.accepted()) {
            imuAdapter.stop(imu.generation());
        }
        TransitionToken gamepad = gamepadController.beginStop();
        imuAdapter.stopForGamepad();
        if (gamepad.accepted()) {
            gamepadController.completeStop(gamepad.generation());
        }
        TransitionToken touchpad = touchpadController.beginStop();
        if (touchpad.accepted()) {
            touchpadAdapter.stop(touchpad.generation());
        }
        stopHapticsData();
        controllerRouteAdapter.stop();
        if (controlListener != null) {
            controlListener.close();
            controlListener = null;
        }
        if (catalogRuntime != null) {
            catalogRuntime.close();
            catalogRuntime = null;
            nativeCatalogJson = null;
        }
        pairingDirectoryStore = null;
        pairedDirectoryJson = null;
        pairedPeerCount = 0;
        pairingStoreState = "not_configured";
        stateListener = null;
        super.onDestroy();
    }

    private synchronized void startCapability(AudioCapabilityKind kind) {
        TransitionToken transition = controller.beginStart(kind);
        if (!transition.accepted()) {
            notifyStateListener();
            return;
        }
        try {
            refreshForeground();
        } catch (RuntimeException denied) {
            controller.fail(kind, transition.generation(), PROBLEM_FOREGROUND);
            notifyStateListener();
            stopSelf();
            return;
        }
        adapter(kind).start(transition.generation());
        notifyStateListener();
    }

    private synchronized void stopCapability(AudioCapabilityKind kind) {
        TransitionToken transition = controller.beginStop(kind);
        if (!transition.accepted()) {
            notifyStateListener();
            return;
        }
        refreshForegroundSafely();
        adapter(kind).stop(transition.generation());
        notifyStateListener();
    }

    private synchronized boolean reloadControlPairing() {
        if (pairingDirectoryStore == null || catalogRuntime == null || destroying) return false;
        if (controlListener != null) {
            controlListener.close();
            controlListener = null;
        }
        byte[] credential = null;
        try {
            byte[] directory = pairingDirectoryStore.load();
            String[] activeHandles = pairingDirectoryStore.activeCredentialHandles(directory);
            if (activeHandles.length > 1) {
                throw new IllegalStateException("Android alpha supports one active control peer");
            }
            if (activeHandles.length == 1) {
                credential = new AndroidCredentialStore(this).load(activeHandles[0]);
                controlListener = new AndroidNativeControlListener(
                        catalogRuntime, nodeId, directory, credential);
            }
            pairedDirectoryJson = directory;
            pairedPeerCount = pairingDirectoryStore.peerCount(directory);
            pairingStoreState = "ready";
            notifyStateListener();
            return true;
        } catch (java.io.IOException
                | AndroidCredentialStore.CredentialStoreException
                | RuntimeException unavailable) {
            pairedDirectoryJson = null;
            pairedPeerCount = 0;
            pairingStoreState = "failed";
            notifyStateListener();
            return false;
        } finally {
            if (credential != null) java.util.Arrays.fill(credential, (byte) 0);
        }
    }

    private AudioPlatformAdapter adapter(AudioCapabilityKind kind) {
        return kind == AudioCapabilityKind.MICROPHONE_SOURCE
                ? microphoneAdapter
                : speakerAdapter;
    }

    private void beginImu() {
        TransitionToken transition = imuController.beginStart();
        if (transition.accepted()) {
            if (!refreshForegroundSafely()) {
                return;
            }
            imuAdapter.start(transition.generation());
        }
        notifyStateListener();
    }

    private void endImu() {
        TransitionToken transition = imuController.beginStop();
        if (transition.accepted()) {
            imuAdapter.stop(transition.generation());
        }
        refreshForegroundSafely();
        notifyStateListener();
    }

    private synchronized void beginGamepad() {
        TransitionToken transition = gamepadController.beginStart();
        if (transition.accepted()) {
            if (!refreshForegroundSafely()) {
                return;
            }
            if (touchSurfacePresence == HardwarePresence.PRESENT) {
                if (gamepadMotionEnabled && !imuAdapter.startForGamepad()) {
                    gamepadController.fail(transition.generation(), imuAdapter.problemCode());
                    refreshForegroundSafely();
                    notifyStateListener();
                    return;
                }
                gamepadController.completeStart(transition.generation());
                startControllerRouteIfNeeded();
            } else {
                gamepadController.fail(
                        transition.generation(), "CAPY.ANDROID.GAMEPAD_HARDWARE_MISSING");
            }
        }
        refreshForegroundSafely();
        notifyStateListener();
    }

    private synchronized void endGamepad() {
        TransitionToken transition = gamepadController.beginStop();
        if (transition.accepted()) {
            // The IMU may keep the shared publisher alive. Drop pending touch
            // frames so the next sample uses the controller's neutral state.
            controllerRouteAdapter.discardControls();
            imuAdapter.stopForGamepad();
            gamepadController.completeStop(transition.generation());
            stopControllerRouteIfUnused();
        }
        refreshForegroundSafely();
        notifyStateListener();
    }

    private synchronized boolean submitGamepad(
            long generation, GamepadControlsSnapshot controls) {
        boolean accepted = GenerationBoundSourceDelivery.submit(
                () -> gamepadController.submit(generation, controls),
                () -> controllerRouteAdapter.submitControls(controls),
                () -> {
                    gamepadController.fail(
                            generation, ControllerRouteAdapter.PROBLEM_BACKPRESSURE);
                    imuAdapter.stopForGamepad();
                    controllerRouteAdapter.discardControls();
                    stopControllerRouteIfUnused();
                    notifyStateListener();
                });
        if (accepted) {
            notifyPresentationListener();
        }
        return accepted;
    }

    private void startControllerRouteIfNeeded() {
        if (imuController.snapshot().state() == CapabilityLifecycleState.ACTIVE
                || gamepadController.lifecycle().state() == CapabilityLifecycleState.ACTIVE) {
            controllerRouteAdapter.start();
        }
    }

    private void stopControllerRouteIfUnused() {
        if (imuController.snapshot().state() != CapabilityLifecycleState.ACTIVE
                && gamepadController.lifecycle().state() != CapabilityLifecycleState.ACTIVE) {
            controllerRouteAdapter.stop();
        }
    }

    private synchronized void beginTouchpad() {
        TransitionToken transition = touchpadController.beginStart();
        if (transition.accepted()) {
            if (!refreshForegroundSafely()) {
                return;
            }
            if (touchSurfacePresence == HardwarePresence.PRESENT) {
                touchpadAdapter.start(transition.generation());
            } else {
                touchpadController.fail(
                        transition.generation(), "CAPY.ANDROID.TOUCHPAD_HARDWARE_MISSING");
            }
        }
        refreshForegroundSafely();
        notifyStateListener();
    }

    private synchronized void endTouchpad() {
        TransitionToken transition = touchpadController.beginStop();
        if (transition.accepted()) {
            touchpadAdapter.stop(transition.generation());
        }
        refreshForegroundSafely();
        notifyStateListener();
    }

    private synchronized boolean submitTouchpad(
            long generation, java.util.List<TouchpadContactSnapshot> contacts) {
        boolean accepted = GenerationBoundSourceDelivery.submit(
                () -> touchpadController.submit(generation, contacts),
                () -> touchpadAdapter.submit(generation, contacts),
                () -> {
                    touchpadController.fail(
                            generation, TouchpadRouteAdapter.PROBLEM_BACKPRESSURE);
                    touchpadAdapter.stop(generation);
                    notifyStateListener();
                });
        // The initiating WebView call reads this input state directly, while
        // lifecycle changes still dispatch. A full native-state event on every
        // touch frame queued Snapshot/Catalog reads onto the UI thread and
        // delayed both rendering and the subsequent input frames.
        return accepted;
    }

    private synchronized void releaseUiInputs() {
        CapabilityLifecycleSnapshot gamepadLifecycle = gamepadController.lifecycle();
        GamepadControlsSnapshot gamepadRelease = AndroidUiInputRelease.gamepad(
                gamepadLifecycle, gamepadController.controls());
        if (gamepadRelease != null) {
            submitGamepad(gamepadLifecycle.generation(), gamepadRelease);
        }

        CapabilityLifecycleSnapshot touchpadLifecycle = touchpadController.lifecycle();
        java.util.List<TouchpadContactSnapshot> touchpadRelease =
                AndroidUiInputRelease.touchpad(
                        touchpadLifecycle, touchpadController.controls());
        if (touchpadRelease != null) {
            submitTouchpad(touchpadLifecycle.generation(), touchpadRelease);
        }
    }

    private synchronized void completeTouchpadStart(long generation) {
        touchpadController.completeStart(generation);
        postStateChanged();
    }

    private synchronized void completeTouchpadStop(long generation) {
        if (!touchpadController.completeStop(generation)) {
            touchpadController.completeRemoteStop(generation);
        }
        postStateChanged();
    }

    private synchronized void failTouchpad(long generation, String problemCode) {
        touchpadController.fail(generation, problemCode);
        postStateChanged();
    }

    private AudioPlatformAdapter.Listener listenerFor(AudioCapabilityKind kind) {
        return new AudioPlatformAdapter.Listener() {
            @Override
            public void onStarted(long generation, ActualAudioFormat actualFormat) {
                controller.completeStart(kind, generation, actualFormat);
                postStateChanged();
            }

            @Override
            public void onFrames(long generation, long frames) {
                controller.addFrames(kind, generation, frames);
            }

            @Override
            public void onStopped(long generation) {
                controller.completeStop(kind, generation);
                postStateChanged();
            }

            @Override
            public void onFailed(long generation, String problemCode) {
                controller.fail(kind, generation, problemCode);
                postStateChanged();
            }
        };
    }

    private void recordPermissionFailure() {
        TransitionToken transition = controller.beginStart(AudioCapabilityKind.MICROPHONE_SOURCE);
        if (transition.accepted()) {
            controller.fail(
                    AudioCapabilityKind.MICROPHONE_SOURCE,
                    transition.generation(),
                    PROBLEM_PERMISSION);
        }
        notifyStateListener();
    }

    private void postStateChanged() {
        mainHandler.post(() -> {
            if (!destroying) {
                refreshForegroundSafely();
                notifyStateListener();
            }
        });
    }

    private boolean refreshForegroundSafely() {
        try {
            refreshForeground();
            return true;
        } catch (RuntimeException denied) {
            failForegroundOwnedCapabilities();
            return false;
        }
    }

    private void failForegroundOwnedCapabilities() {
        publicationForeground = false;
        backgroundWaitingForeground = false;
        setBackgroundWaitingPreference(false);
        AudioNodeSnapshot snapshot = snapshot();
        failForegroundCapability(snapshot.microphone());
        failForegroundCapability(snapshot.speaker());
        CapabilityLifecycleSnapshot imu = imuController.snapshot();
        if (imu.state().ownsAdapterLifecycle()) {
            imuController.fail(imu.generation(), PROBLEM_FOREGROUND);
            imuAdapter.stop(imu.generation());
        }
        CapabilityLifecycleSnapshot gamepad = gamepadController.lifecycle();
        if (gamepad.state().ownsAdapterLifecycle()) {
            gamepadController.fail(gamepad.generation(), PROBLEM_FOREGROUND);
            imuAdapter.stopForGamepad();
            controllerRouteAdapter.discardControls();
            stopControllerRouteIfUnused();
        }
        CapabilityLifecycleSnapshot touchpad = touchpadController.lifecycle();
        if (touchpad.state().ownsAdapterLifecycle()) {
            touchpadController.fail(touchpad.generation(), PROBLEM_FOREGROUND);
            touchpadAdapter.stop(touchpad.generation());
        }
        hapticsAdapter.failForeground(PROBLEM_FOREGROUND);
        if (foreground) {
            stopForeground(STOP_FOREGROUND_REMOVE);
            foreground = false;
        }
        stopSelf();
        notifyStateListener();
    }

    private void failForegroundCapability(AudioCapabilitySnapshot capability) {
        if (capability.state().ownsForegroundLifecycle()) {
            controller.fail(capability.kind(), capability.generation(), PROBLEM_FOREGROUND);
            adapter(capability.kind()).stop(capability.generation());
        }
    }

    private void refreshForeground() {
        AudioNodeSnapshot snapshot = snapshot();
        boolean microphone = snapshot.microphone().state().ownsForegroundLifecycle();
        boolean speaker = snapshot.speaker().state().ownsForegroundLifecycle();
        boolean connectedDevice = ownsConnectedDeviceLifecycle();
        if (!microphone && !speaker && !connectedDevice) {
            if (foreground) {
                stopForeground(STOP_FOREGROUND_REMOVE);
                foreground = false;
            }
            stopSelf();
            return;
        }

        Notification notification = buildNotification(microphone, speaker, connectedDevice);
        int serviceTypes = 0;
        if (microphone && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            serviceTypes |= ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE;
        }
        if (speaker) {
            serviceTypes |= ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK;
        }
        if (connectedDevice) {
            serviceTypes |= ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE;
        }
        startForeground(NOTIFICATION_ID, notification, serviceTypes);
        foreground = true;
    }

    private boolean ownsConnectedDeviceLifecycle() {
        return AndroidForegroundOwnership.connectedDevice(
                publicationForeground,
                backgroundWaitingForeground,
                imuController.snapshot().state(),
                gamepadController.lifecycle().state(),
                touchpadController.lifecycle().state(),
                hapticsController.snapshot().state());
    }

    private boolean controlListenerAvailable() {
        try {
            return controlListener != null && controlListener.port() > 0;
        } catch (RuntimeException unavailable) {
            return false;
        }
    }

    private Notification buildNotification(
            boolean microphone, boolean speaker, boolean connectedDevice) {
        Intent openIntent = new Intent(this, MainActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        PendingIntent openPendingIntent = PendingIntent.getActivity(
                this,
                0,
                openIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        PendingIntent stopPendingIntent = PendingIntent.getService(
                this,
                1,
                new Intent(this, AudioNodeService.class).setAction(ACTION_STOP_ALL),
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);

        java.util.List<String> details = new java.util.ArrayList<>(3);
        if (microphone) {
            details.add(getString(R.string.notification_microphone));
        }
        if (speaker) {
            details.add(getString(R.string.notification_speaker));
        }
        if (connectedDevice) {
            details.add(publicationForeground ? "资源已共享 · 等待或保持设备连接"
                    : backgroundWaitingForeground ? "节点在线 · 等待已配对设备"
                    : getString(R.string.notification_connected_device));
        }
        return new Notification.Builder(this, NOTIFICATION_CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_capyio)
                .setContentTitle(getString(R.string.notification_title))
                .setContentText(String.join(" · ", details))
                .setContentIntent(openPendingIntent)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setCategory(Notification.CATEGORY_SERVICE)
                .addAction(new Notification.Action.Builder(
                        null,
                        getString(R.string.notification_stop_all),
                        stopPendingIntent).build())
                .build();
    }

    private void createNotificationChannel() {
        NotificationChannel channel = new NotificationChannel(
                NOTIFICATION_CHANNEL_ID,
                getString(R.string.notification_channel_name),
                NotificationManager.IMPORTANCE_LOW);
        channel.setDescription(getString(R.string.notification_channel_description));
        NotificationManager manager = getSystemService(NotificationManager.class);
        manager.createNotificationChannel(channel);
    }

    private AudioNodeSnapshot snapshot() {
        return controller.snapshot(nodeId);
    }

    private CapabilityCatalogSnapshot capabilityCatalogSnapshot() {
        return capabilityRegistry.snapshot(nodeId);
    }

    private String publicationCatalogJson() {
        return encodeCoreCatalog(
                sharingSelection.publicationCatalog(capabilityCatalogSnapshot()));
    }

    private static String encodeCoreCatalog(CapabilityCatalogSnapshot publication) {
        return AndroidCoreCatalogJson.encode(
                publication, Build.VERSION.RELEASE, BuildConfig.VERSION_NAME);
    }

    private void refreshNativeCatalog(CapabilityCatalogSnapshot catalog) {
        replaceNativePublication(sharingSelection.publicationCatalog(catalog));
    }

    private synchronized void replaceNativePublication(CapabilityCatalogSnapshot publication) {
        String candidate = encodeCoreCatalog(publication);
        if (candidate.equals(nativeCatalogJson)) {
            return;
        }
        catalogRuntime.replaceCatalog(candidate);
        nativeCatalogJson = candidate;
    }

    private static CapabilityLifecycleSnapshot cameraLifecycleSnapshot() {
        UnifiedCameraNodeFacade.Snapshot camera = UnifiedCameraNodeFacade.snapshot();
        CapabilityLifecycleState state = switch (camera.state()) {
            case "stopped" -> CapabilityLifecycleState.STOPPED;
            case "starting" -> CapabilityLifecycleState.STARTING;
            case "active" -> CapabilityLifecycleState.ACTIVE;
            case "failed" -> CapabilityLifecycleState.FAILED;
            default -> throw new IllegalStateException("Unknown camera lifecycle state");
        };
        return new CapabilityLifecycleSnapshot(state, camera.generation(), camera.problemCode());
    }

    private void notifyStateListener() {
        if (catalogRuntime != null) {
            try {
                refreshNativeCatalog(capabilityCatalogSnapshot());
            } catch (RuntimeException rejected) {
                // Keep the last Core-valid native snapshot until local intent becomes valid again.
            }
        }
        notifyPresentationListener();
    }

    private void notifyPresentationListener() {
        Runnable listener = stateListener;
        if (listener != null) {
            listener.run();
        }
    }

    public final class NodeBinder extends Binder {
        public String getCameraPeersJson(){synchronized(AudioNodeService.this){return catalogRuntime.cameraUse("peers","");}}
        public String getDisplayPeersJson(){synchronized(AudioNodeService.this){return catalogRuntime.displayUse("peers","");}}
        public String getDisplayUseJson(){synchronized(AudioNodeService.this){try{return "idle".equals(new org.json.JSONObject(displayUseJson).optString("status"))?"null":displayUseJson;}catch(org.json.JSONException invalid){return "null";}}}
        public boolean startDisplayUse(String peer,int width,int height,int refresh,int bitrate,boolean automatic){synchronized(AudioNodeService.this){try{
            String request=new org.json.JSONObject().put("peerNodeId",peer).put("width",width).put("height",height).put("refreshMillihertz",refresh).put("bitrateKbps",bitrate).put("automatic",automatic).toString();
            displayUseJson=catalogRuntime.displayUse("start",request);return true;
        }catch(RuntimeException|org.json.JSONException failure){return false;}}}
        public boolean stopDisplayUse(){synchronized(AudioNodeService.this){try{displayUseJson=catalogRuntime.displayUse("stop","");displayOperation=null;dev.capyio.display.app.NodeDisplaySession.stop();return true;}catch(RuntimeException failure){return false;}}}
        public String getCameraUseJson(){synchronized(AudioNodeService.this){try{org.json.JSONObject use=new org.json.JSONObject(cameraUseJson);use.remove("config");use.remove("expiresAtMs");return use.toString();}catch(org.json.JSONException invalid){return "{\"status\":\"idle\"}";}}}
        public boolean startCameraUse(String peer){synchronized(AudioNodeService.this){try{if(!setLocalCapabilityShared(nodeId+":android.camera",true))return false;cameraUseJson=catalogRuntime.cameraUse("start",peer);return true;}catch(RuntimeException failed){return false;}}}
        public boolean stopCameraUse(){synchronized(AudioNodeService.this){try{cameraUseJson=catalogRuntime.cameraUse("stop","");synchronizeCameraUse();return true;}catch(RuntimeException failed){return false;}}}
        public String getAudioPeersJson() { synchronized(AudioNodeService.this) { return catalogRuntime.audioUse("peers","","","",0); } }
        public String getAudioUsesJson() {
            synchronized(AudioNodeService.this) {
                try {
                    org.json.JSONArray uses=new org.json.JSONArray(audioUsesJson);
                    java.util.Map<String,org.json.JSONObject> current=new java.util.LinkedHashMap<>();
                    for(int i=0;i<uses.length();i++) {
                        org.json.JSONObject item=uses.getJSONObject(i);
                        item.remove("config");item.remove("sessionId");item.remove("expiresAtMs");
                        String direction=item.getString("direction");
                        org.json.JSONObject old=current.get(direction);
                        boolean live=!"idle".equals(item.optString("status"))&&!"failed".equals(item.optString("status"));
                        boolean oldLive=old!=null&&!"idle".equals(old.optString("status"))&&!"failed".equals(old.optString("status"));
                        if(old==null||live||(!oldLive&&!"idle".equals(item.optString("status")))) current.put(direction,item);
                    }
                    return new org.json.JSONArray(current.values()).toString();
                } catch(org.json.JSONException invalid) {return "[]";}
            }
        }
        public boolean startAudioUse(String peer,String direction) {
            synchronized(AudioNodeService.this) {
                try {
                    if ("microphone".equals(direction) && !setLocalCapabilityShared(nodeId+":android.microphone",true)) return false;
                    audioUsesJson=catalogRuntime.audioUse("start","",peer,direction,0);return true;
                } catch(RuntimeException failed) {return false;}
            }
        }
        public boolean stopAudioUse(String direction) {
            synchronized(AudioNodeService.this) {
                try {audioUsesJson=catalogRuntime.audioUse("stop","","",direction,0);synchronizeAudioUses();return true;}
                catch(RuntimeException failed) {return false;}
            }
        }
        public String getControllerPeersJson() {
            synchronized (AudioNodeService.this) {
                try { return catalogRuntime.controllerUse("peers", "", "", "", false); }
                catch (RuntimeException unavailable) { return "[]"; }
            }
        }
        public String getControllerUseJson() {
            synchronized (AudioNodeService.this) {
                try {
                    org.json.JSONObject state = new org.json.JSONObject(controllerUseJson);
                    state.remove("receiver"); // Transport credential never crosses the WebView boundary.
                    String routeState = state.optString("state");
                    state.put("status", switch (routeState) {
                        case "draft" -> "awaiting_consent";
                        case "prepared", "starting" -> "starting";
                        case "active" -> state.optBoolean("shouldRun") ? "active" : "failed";
                        case "stopping" -> "stopping";
                        case "stopped" -> "idle";
                        default -> "failed";
                    });
                    return state.toString();
                } catch (org.json.JSONException unavailable) { return "null"; }
            }
        }

        public boolean startControllerUse(String peerNodeId, String mode) {
            synchronized (AudioNodeService.this) {
                try {
                    if (!setLocalCapabilityShared(nodeId + ":android.gamepad", true)) return false;
                    controllerUseJson = catalogRuntime.controllerUse("start", peerNodeId, mode, "", false);
                    return true;
                } catch (RuntimeException unavailable) { return false; }
            }
        }

        public boolean stopControllerUse() {
            synchronized (AudioNodeService.this) {
                try {
                    controllerUseJson = catalogRuntime.controllerUse("stop", "", "", "", false);
                    synchronizeControllerUse();
                    return true;
                } catch (RuntimeException unavailable) { return false; }
            }
        }

        public boolean setControllerMode(String mode) {
            if (!"touch".equals(mode) && !"motion".equals(mode) && !"stopped".equals(mode)) return false;
            if ("stopped".equals(mode)) stopControllerUse();
            Intent intent = new Intent(AudioNodeService.this, AudioNodeService.class)
                    .setAction(ACTION_CONTROLLER_MODE).putExtra("controllerMode", mode);
            try {
                if ("stopped".equals(mode)) startService(intent);
                else startForegroundService(intent);
                return true;
            } catch (RuntimeException unavailable) { return false; }
        }
        public String audioPeerSettingsJson(String direction) {
            synchronized (AudioNodeService.this) {
                if (!"microphone".equals(direction) && !"speaker".equals(direction)) return "";
                try {
                    return AndroidAudioPeer.savedSettingsJson(direction,
                            AndroidAudioPeerStore.load(AudioNodeService.this, direction));
                } catch (RuntimeException invalidSettings) {
                    return "";
                }
            }
        }

        public boolean configureAudioPeer(String direction, String host, int localPort, int peerPort,
                boolean trustedLabConfirmed) {
            synchronized (AudioNodeService.this) {
                if (!trustedLabConfirmed) return false;
                AudioNodeSnapshot audio = snapshot();
                AudioCapabilityState state;
                if ("microphone".equals(direction)) state = audio.microphone().state();
                else if ("speaker".equals(direction)) state = audio.speaker().state();
                else return false;
                if (state != AudioCapabilityState.STOPPED && state != AudioCapabilityState.FAILED) return false;
                try {
                    AndroidAudioPeer peer = new AndroidAudioPeer(host, localPort, peerPort);
                    Runnable persist = () -> AndroidAudioPeerStore.save(AudioNodeService.this, direction, peer);
                    if ("microphone".equals(direction)) {
                        NativeLanSpeakerSessionConfig other = NativeSpeakerConfigLoader.load(AudioNodeService.this);
                        if (other != null && other.localAddress.getPort() == localPort) return false;
                        return microphoneAdapter.configure(NativeMicrophoneConfigLoader.fromPeer(peer), persist);
                    }
                    if ("speaker".equals(direction)) {
                        NativeLanMicrophoneSessionConfig other = NativeMicrophoneConfigLoader.load(AudioNodeService.this);
                        if (other != null && other.localAddress.getPort() == localPort) return false;
                        return speakerAdapter.configure(NativeSpeakerConfigLoader.fromPeer(peer), persist);
                    }
                    return false;
                } catch (RuntimeException rejected) {
                    return false;
                }
            }
        }

        public AudioNodeSnapshot snapshot() {
            return AudioNodeService.this.snapshot();
        }

        public CapabilityCatalogSnapshot capabilityCatalog() {
            CapabilityCatalogSnapshot catalog = AudioNodeService.this.capabilityCatalogSnapshot();
            try {
                refreshNativeCatalog(catalog);
            } catch (RuntimeException rejected) {
                // Read remains available while native state keeps its last valid snapshot.
            }
            return catalog;
        }

        public CapabilityLifecycleSnapshot cameraLifecycle() {
            return AudioNodeService.cameraLifecycleSnapshot();
        }

        public java.util.Set<String> selectedSharedCapabilityIds() {
            return sharingSelection.snapshot();
        }

        public String pairingStoreState() {
            return pairingStoreState;
        }

        public int pairedPeerCount() {
            return pairedPeerCount;
        }

        public String pairedPeerMetadataJson() {
            synchronized (AudioNodeService.this) {
                return projectPairedPeerMetadataJson();
            }
        }

        private String projectPairedPeerMetadataJson() {
            if (!"ready".equals(pairingStoreState) || pairedDirectoryJson == null) return "[]";
            try {
                org.json.JSONArray peers = new org.json.JSONObject(
                        new String(pairedDirectoryJson, java.nio.charset.StandardCharsets.UTF_8))
                        .getJSONArray("peers");
                org.json.JSONArray projected = new org.json.JSONArray();
                if (peers.length() > 64) return "[]";
                for (int index = 0; index < peers.length(); index++) {
                    org.json.JSONObject peer = peers.getJSONObject(index);
                    projected.put(new org.json.JSONObject()
                            .put("nodeId", peer.getString("nodeId"))
                            .put("displayName", peer.getString("displayName"))
                            .put("pairedAtMs", peer.getLong("pairedAtMs"))
                            .put("revoked", !"active".equals(
                                    peer.getJSONObject("pairing").getString("state"))));
                }
                return projected.toString();
            } catch (org.json.JSONException invalid) {
                return "[]";
            }
        }

        public boolean authenticatedCatalogConnected() {
            return controlListener != null && controlListener.connected();
        }

        public String controlConnectionFailure() {
            if (controlListener == null) return "控制监听未就绪";
            String failure = controlListener.failure();
            return failure == null ? "" : failure.substring(0, Math.min(failure.length(), 512));
        }

        public boolean connectPairedPeerAt(String host, int port) {
            synchronized (AudioNodeService.this) {
                if (controlListener == null || pairedDirectoryJson == null
                        || !"ready".equals(pairingStoreState)) return false;
                byte[] credential = null;
                try {
                    String[] handles = pairingDirectoryStore.activeCredentialHandles(
                            pairedDirectoryJson);
                    if (handles.length != 1) return false;
                    credential = new AndroidCredentialStore(AudioNodeService.this).load(handles[0]);
                    return controlListener.requestDial(
                            host, port, pairedDirectoryJson, credential);
                } catch (AndroidCredentialStore.CredentialStoreException | RuntimeException error) {
                    return false;
                } finally {
                    if (credential != null) java.util.Arrays.fill(credential, (byte) 0);
                }
            }
        }

        public boolean discoveryAnnouncing() {
            return controlListener != null && controlListener.discoveryAnnouncing();
        }

        public boolean setBackgroundWaitingEnabled(boolean enabled) {
            if (enabled && !controlListenerAvailable()) return false;
            try {
                if (enabled) {
                    startForegroundAction(AudioNodeService.this, ACTION_ENABLE_BACKGROUND_WAITING);
                } else {
                    startServiceAction(AudioNodeService.this, ACTION_DISABLE_BACKGROUND_WAITING);
                }
                return true;
            } catch (RuntimeException unavailable) {
                return false;
            }
        }

        public int controlListenPort() {
            if (controlListener == null) return 0;
            try {
                return controlListener.port();
            } catch (RuntimeException unavailable) {
                return 0;
            }
        }

        public boolean reloadControlPairing() {
            return AudioNodeService.this.reloadControlPairing();
        }

        public CapabilityCatalogSnapshot publicationCatalog() {
            return sharingSelection.publicationCatalog(
                    AudioNodeService.this.capabilityCatalogSnapshot());
        }

        public String publicationCatalogJson() {
            return AudioNodeService.this.publicationCatalogJson();
        }

        public boolean setLocalCapabilityShared(String capabilityId, boolean selected) {
            CapabilityCatalogSnapshot catalog = AudioNodeService.this.capabilityCatalogSnapshot();
            boolean accepted = sharingSelection.update(
                    catalog,
                    capabilityId,
                    selected,
                    AudioNodeService.this::replaceNativePublication);
            if (accepted) {
                getSharedPreferences(NODE_PREFERENCES, MODE_PRIVATE).edit()
                        .putStringSet("shared-capabilities", new java.util.HashSet<>(sharingSelection.snapshot()))
                        .apply();
                // A started Service, not merely a bound foreground Service, owns
                // the waiting listener when the Activity leaves the foreground.
                if (!sharingSelection.snapshot().isEmpty()) {
                    startForegroundAction(AudioNodeService.this, ACTION_REFRESH_PUBLICATION);
                } else {
                    startServiceAction(AudioNodeService.this, ACTION_REFRESH_PUBLICATION);
                }
                notifyStateListener();
            }
            return accepted;
        }

        public CapabilityLifecycleSnapshot imuLifecycle() {
            return imuController.snapshot();
        }

        public void startImu() {
            AudioNodeService.startImu(AudioNodeService.this);
        }

        public void stopImu() {
            AudioNodeService.stopImu(AudioNodeService.this);
        }

        public CapabilityLifecycleSnapshot gamepadLifecycle() {
            return gamepadController.lifecycle();
        }

        public GamepadControlsSnapshot gamepadControls() {
            return gamepadController.controls();
        }

        public void startGamepad() {
            AudioNodeService.startGamepad(AudioNodeService.this);
        }

        public boolean gamepadMotionEnabled() { return gamepadMotionEnabled; }

        public int hapticsStrength() { return hapticsAdapter.strengthPercent(); }
        public long hapticsExecutedFrames() { return hapticsDataWorker == null ? 0 : hapticsDataWorker.executedFrames(); }
        public boolean hapticsNetworkActive() { return hapticsDataWorker != null && hapticsDataWorker.isAlive(); }

        public boolean hapticsAvailable() { return hapticsAdapter.available(); }

        public boolean setHapticsStrength(int percent) {
            synchronized (AudioNodeService.this) {
                return applyControllerPreferences(gamepadMotionEnabled, percent);
            }
        }

        public boolean gamepadMotionAvailable() {
            return gamepadMotionEnabled
                    && gamepadController.lifecycle().state() == CapabilityLifecycleState.ACTIVE
                    && imuAdapter.latestSample().accelerationTimestampNanos() > 0;
        }

        public boolean setGamepadMotionEnabled(boolean enabled) {
            synchronized (AudioNodeService.this) {
                return applyControllerPreferences(enabled, hapticsAdapter.strengthPercent());
            }
        }

        public boolean configureControllerRoute(String host, int port, String token) {
            boolean accepted = controllerRouteAdapter.configure(host, port, token);
            if (accepted) {
                startControllerRouteIfNeeded();
            }
            return accepted;
        }

        public String controllerRouteEndpoint() {
            return controllerRouteAdapter.endpointLabel();
        }

        public boolean controllerRouteRunning() {
            return controllerRouteAdapter.isRunning();
        }

        public String controllerRouteProblemCode() {
            return controllerRouteAdapter.problemCode();
        }

        public boolean submitGamepad(long generation, GamepadControlsSnapshot controls) {
            if (controls == null) {
                throw new IllegalArgumentException("gamepad controls are required");
            }
            return AudioNodeService.this.submitGamepad(generation, controls);
        }

        public void stopGamepad() {
            AudioNodeService.stopGamepad(AudioNodeService.this);
        }

        public CapabilityLifecycleSnapshot touchpadLifecycle() {
            return touchpadController.lifecycle();
        }

        public String touchpadRequestsJson() {
            return catalogRuntime == null ? "[]" : catalogRuntime.touchpadRequestsJson();
        }

        public boolean resolveTouchpadRequest(String routeId, boolean allow) {
            return catalogRuntime != null && catalogRuntime.resolveTouchpadRequest(routeId, allow);
        }

        public boolean resolveTouchpadRequestRemembered(String routeId, boolean allow, boolean remember) {
            synchronized (AudioNodeService.this) {
                if (catalogRuntime == null) return false;
                try {
                    org.json.JSONArray requests = new org.json.JSONArray(catalogRuntime.touchpadRequestsJson());
                    for (int index = 0; index < requests.length(); index++) {
                        org.json.JSONObject request = requests.getJSONObject(index);
                        if (!routeId.equals(request.getString("routeId"))) continue;
                        String peer = request.getString("peerNodeId");
                        long generation = activePairingGeneration(peer);
                        if (remember && generation < 0) return false;
                        if (!catalogRuntime.resolveTouchpadRequest(routeId, allow)) return false;
                        android.content.SharedPreferences.Editor edit = getSharedPreferences(
                                TOUCHPAD_TRUST_PREFERENCES, Context.MODE_PRIVATE).edit();
                        String key = resourceTrustKey(request);
                        if (allow && remember) edit.putLong(key, generation);
                        else if (!allow) edit.remove(key);
                        // Migration must not let an old touchpad choice revive a denial.
                        if ("touchpad".equals(request.optString("resourceKind"))) edit.remove(peer);
                        edit.apply();
                        return true;
                    }
                } catch (org.json.JSONException unavailable) {
                    return false;
                }
                return false;
            }
        }

        public boolean clearRememberedTouchpadPermissions() {
            synchronized (AudioNodeService.this) {
                getSharedPreferences(TOUCHPAD_TRUST_PREFERENCES, Context.MODE_PRIVATE).edit().clear().apply();
                return true;
            }
        }

        public TouchpadControlsSnapshot touchpadControls() {
            return touchpadController.controls();
        }

        public void startTouchpad() {
            AudioNodeService.startTouchpad(AudioNodeService.this);
        }

        public boolean submitTouchpad(
                long generation, java.util.List<TouchpadContactSnapshot> contacts) {
            if (contacts == null) {
                throw new IllegalArgumentException("touchpad contacts are required");
            }
            return AudioNodeService.this.submitTouchpad(generation, contacts);
        }

        public void stopTouchpad() {
            AudioNodeService.stopTouchpad(AudioNodeService.this);
        }

        public void releaseUiInputs() {
            AudioNodeService.this.releaseUiInputs();
        }

        public CapabilityLifecycleSnapshot hapticsLifecycle() {
            return hapticsController.snapshot();
        }

        public void startHaptics() {
            AudioNodeService.startHaptics(AudioNodeService.this);
        }

        public void stopHaptics() {
            AudioNodeService.stopHaptics(AudioNodeService.this);
        }

        public boolean submitHaptics(
                long generation, int lowFrequency, int highFrequency, int durationMillis) {
            try {
                return hapticsAdapter.submit(AndroidHapticsCommand.rumble(
                        generation, lowFrequency, highFrequency, durationMillis));
            } catch (IllegalArgumentException rejected) {
                return false;
            }
        }

        public boolean cancelHaptics(long generation) {
            try {
                return hapticsAdapter.submit(AndroidHapticsCommand.stop(generation));
            } catch (IllegalArgumentException rejected) {
                return false;
            }
        }

        public int speakerUnderrunCount() {
            return speakerAdapter.underrunCount();
        }

        public SpeakerSinkAdapter.TransportMetrics speakerTransportMetrics() {
            return speakerAdapter.transportMetrics();
        }

        public MicrophoneSourceAdapter.TransportMetrics microphoneTransportMetrics() {
            return microphoneAdapter.transportMetrics();
        }

        public void setStateListener(Runnable listener) {
            stateListener = listener;
        }
    }
}
