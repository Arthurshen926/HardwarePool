package dev.capyio.android;

import android.Manifest;
import java.io.IOException;
import android.content.Context;
import android.content.pm.PackageManager;
import android.util.Log;
import dev.capyio.android.lan.NativeLanReceiverWorker;
import dev.capyio.android.contract.AudioCapabilityKind;
import dev.capyio.android.contract.AudioCapabilitySnapshot;
import dev.capyio.android.contract.AudioCapabilityState;
import dev.capyio.android.contract.AudioNodeSnapshot;
import java.util.function.Consumer;
import java.util.function.Supplier;

/** Owns microphone/speaker Route jobs; called under the Node Service monitor. */
final class AndroidAudioUseModule {
    private final Context context;
    private final MicrophoneSourceAdapter microphoneAdapter;
    private final SpeakerSinkAdapter speakerAdapter;
    private final Supplier<AudioNodeSnapshot> snapshot;
    private final Consumer<AudioCapabilityKind> startCapability;
    private final Consumer<AudioCapabilityKind> stopCapability;
    private final java.util.Map<String, AudioRouteJob> jobs = new java.util.HashMap<>();
    private String usesJson = "[]";

    AndroidAudioUseModule(Context context, MicrophoneSourceAdapter microphoneAdapter,
            SpeakerSinkAdapter speakerAdapter, Supplier<AudioNodeSnapshot> snapshot,
            Consumer<AudioCapabilityKind> startCapability, Consumer<AudioCapabilityKind> stopCapability) {
        this.context = context;
        this.microphoneAdapter = microphoneAdapter;
        this.speakerAdapter = speakerAdapter;
        this.snapshot = snapshot;
        this.startCapability = startCapability;
        this.stopCapability = stopCapability;
    }

    void start(AndroidNativeCatalogRuntime runtime, String peer, String direction) {
        usesJson = runtime.audioUse("start", "", peer, direction, 0);
    }
    void selfCheck(AndroidNativeCatalogRuntime runtime, String route, String request, boolean cancel) {
        usesJson = runtime.audioUse(cancel ? "check_cancel" : "check_start", route, request, "", 0);
    }

    void stop(AndroidNativeCatalogRuntime runtime, String direction, String routeId) {
        usesJson = runtime.audioUse("stop", routeId, "", direction, 0);
        synchronize(runtime);
    }

    // The Service stops hardware controllers after releasing Route resources.
    void close() {
        for (AudioRouteJob job : jobs.values()) {
            job.close();
        }
        jobs.clear();
    }

    String publicStateJson() {
        try {
            org.json.JSONArray uses=new org.json.JSONArray(usesJson);
            java.util.Map<String,org.json.JSONObject> current=new java.util.LinkedHashMap<>();
            for(int i=0;i<uses.length();i++) {
                org.json.JSONObject item=uses.getJSONObject(i);
                item.remove("config");item.remove("sessionId");item.remove("expiresAtMs");
                String direction=item.getString("direction");
                if ("speaker".equals(direction)) {
                    AudioRouteJob job = jobs.get(item.optString("routeId"));
                    if (job != null && job.input != null) {
                        long levels = job.input.meters;
                        item.put("mix", new org.json.JSONObject().put("gain", job.input.gain)
                                .put("muted", job.input.muted)
                                .put("peak", Float.intBitsToFloat((int) (levels >>> 32)))
                                .put("rms", Float.intBitsToFloat((int) levels)));
                        current.put(item.getString("routeId"), item);
                        continue;
                    }
                }
                String key = "speaker".equals(direction) ? item.optString("peerNodeId") : direction;
                org.json.JSONObject old=current.get(key);
                boolean live=!"idle".equals(item.optString("status"))&&!"failed".equals(item.optString("status"));
                boolean oldLive=old!=null&&!"idle".equals(old.optString("status"))&&!"failed".equals(old.optString("status"));
                if(old==null||live||!oldLive) current.put(key,item);
            }
            org.json.JSONObject mic = current.get("microphone");
            if (mic != null) {
                mic.put("mic_zero_frame_recovery_count", microphoneAdapter.zeroFrameRecoveryCount());
                mic.put("mic_privacy_sensitive", microphoneAdapter.privacySensitive());
            }
            long sample = microphoneAdapter.levelSample();
            long now = android.os.SystemClock.elapsedRealtime();
            if (mic != null && ("active".equals(mic.optString("status")) || "starting".equals(mic.optString("status")))
                    && PcmLevelMeter.fresh(sample, now)) {
                mic.put("microphoneLevel", new org.json.JSONObject().put("peakPermille", PcmLevelMeter.peak(sample))
                    .put("sampledAtMs", System.currentTimeMillis() - (now - PcmLevelMeter.timestamp(sample)))
                    .put("source", "android_capture"));
            }
            return new org.json.JSONArray(current.values()).toString();
        } catch(org.json.JSONException invalid) {return "[]";}
    }

    void synchronize(AndroidNativeCatalogRuntime runtime) {
        try {
            usesJson = runtime.audioUse("poll", "", "", "", 0);
            org.json.JSONArray uses = new org.json.JSONArray(usesJson);
            java.util.Set<String> live = new java.util.HashSet<>();
            for (int i=0;i<uses.length();i++) if (uses.getJSONObject(i).optBoolean("shouldPrepare")) live.add(uses.getJSONObject(i).getString("routeId"));
            for (String id : new java.util.ArrayList<>(jobs.keySet())) {
                if (!live.contains(id)) {
                    AudioRouteJob job=jobs.remove(id);
                    release(job);
                }
            }
            for (int i=0;i<uses.length();i++) {
                org.json.JSONObject use=uses.getJSONObject(i);
                if (use.optBoolean("draining") && !jobs.containsKey(use.getString("routeId"))) {
                    AudioCapabilityState state = ("microphone".equals(use.getString("direction"))
                            ? snapshot.get().microphone() : snapshot.get().speaker()).state();
                    boolean sharedSpeaker = "speaker".equals(use.getString("direction")) && speakerAdapter.mixer.prepared();
                    if (state == AudioCapabilityState.STOPPED || sharedSpeaker) {
                        runtime.audioUse("drained", use.getString("routeId"), "", "", 0);
                    }
                }
                if (!use.optBoolean("shouldPrepare")) continue;
                String id=use.getString("routeId");
                try {
                boolean microphone="microphone".equals(use.getString("direction"));
                AudioCapabilityKind kind=microphone?AudioCapabilityKind.MICROPHONE_SOURCE:AudioCapabilityKind.SPEAKER_SINK;
                AudioRouteJob job=jobs.get(id);
                if (job==null) {
                    if (microphone && jobs.values().stream().anyMatch(existing -> existing.kind == kind)) {
                        runtime.audioUse("busy", id, "", "", 0);
                        continue;
                    }
                    AudioCapabilitySnapshot state=microphone?snapshot.get().microphone():snapshot.get().speaker();
                    // Stop is asynchronous. A fresh authorized Route must wait
                    // for the old hardware owner's completion, rather than fail
                    // as if an unrelated running session owned the endpoint.
                    // Runtime grants/leases and the caller's startup deadline
                    // remain authoritative while waiting; do not start hardware.
                    if (state.state()==AudioCapabilityState.STOPPING) continue;
                    if (state.state()!=AudioCapabilityState.STOPPED && state.state()!=AudioCapabilityState.FAILED
                            && (microphone || !speakerAdapter.mixer.prepared())) {
                        runtime.audioUse("busy", id,"","",0); continue;
                    }
                    org.json.JSONObject config=use.getJSONObject("config");
                    dev.capyio.android.lan.NativeLanRouteBinding binding=new dev.capyio.android.lan.NativeLanRouteBinding(
                            java.util.UUID.fromString(use.getString("sessionId")), java.util.UUID.fromString(id),
                            java.util.UUID.fromString(config.getString("streamId")), config.getLong("epoch"), use.getLong("expiresAtMs"),System.currentTimeMillis());
                    dev.capyio.android.lan.NativeLanRouteGuard guard=new dev.capyio.android.lan.NativeLanRouteGuard(binding);
                    java.net.DatagramSocket socket = new CdpAudioSocket(
                            new java.net.InetSocketAddress(java.net.InetAddress.getByName(config.getString("localHost")), 0),
                            new java.net.InetSocketAddress(java.net.InetAddress.getByName(config.getString("host")), config.getInt("peerPort")),
                            config.getString("streamId"));
                    try {
                        job = new AudioRouteJob(kind, guard, socket);
                        if (microphone) {
                            boolean configured = microphoneAdapter.configureRoute(binding.microphoneBaselineConfig(
                                    config.getString("host"), socket.getLocalPort(), config.getInt("peerPort"),
                                    System.currentTimeMillis()), guard, socket);
                            if (!configured) { job.close(); continue; }
                        } else {
                            job.input = speakerAdapter.mixer.prepare(binding.speakerBaselineConfig(
                                    config.getString("host"), socket.getLocalPort(), config.getInt("peerPort"),
                                    System.currentTimeMillis()), guard, socket);
                        }
                        jobs.put(id,job);
                        runtime.audioUse("prepared",id,"","",socket.getLocalPort());
                    } catch (RuntimeException | org.json.JSONException | IOException failed) {guard.revoke();socket.close();throw failed;}
                }
                job.guard.renew(use.getLong("expiresAtMs"));
                if (use.optBoolean("shouldRun") && !job.started) {
                    if (microphone && context.checkSelfPermission(Manifest.permission.RECORD_AUDIO)!=PackageManager.PERMISSION_GRANTED) {
                        runtime.audioUse("permission_denied",id,"","",0); continue;
                    }
                    job.started=true; job.startedAt=android.os.SystemClock.elapsedRealtime();
                    if (job.input != null) {
                        job.input.receiver.start();
                        job.input.running = true;
                    }
                    if (microphone || snapshot.get().speaker().state() != AudioCapabilityState.ACTIVE) {
                        startCapability.accept(kind);
                    }
                }
                AudioCapabilitySnapshot state=microphone?snapshot.get().microphone():snapshot.get().speaker();
                if (job.started && state.state()==AudioCapabilityState.ACTIVE && (microphone ? state.framesProcessed()>0 : job.input.delivered) && !"active".equals(use.optString("status"))) {
                    runtime.audioUse("active",id,"","",0);
                } else if (job.started && (state.state()==AudioCapabilityState.FAILED || state.state()==AudioCapabilityState.STOPPED
                        || (job.input != null && job.input.failed)
                        || (microphone && state.framesProcessed()==0 && android.os.SystemClock.elapsedRealtime()-job.startedAt>15_000))) {
                    runtime.audioUse("failed",id,"","",0);
                }
                if (microphone && job.started && state.state()==AudioCapabilityState.ACTIVE) {
                    long sample = microphoneAdapter.levelSample();
                    long now = android.os.SystemClock.elapsedRealtime();
                    if (PcmLevelMeter.fresh(sample, now) && now - job.lastLevelSent >= 250 && sample != job.lastLevelSample) {
                        runtime.audioLevel(id, PcmLevelMeter.peak(sample), PcmLevelMeter.timestamp(sample));
                        job.lastLevelSent = now; job.lastLevelSample = sample;
                    }
                }
                } catch (RuntimeException | org.json.JSONException | java.io.IOException failed) {
                    android.util.Log.w("CapyIOAudio", "Failed to prepare or run audio Route " + id, failed);
                    AudioRouteJob failedJob=jobs.remove(id);
                    if (failedJob!=null) {release(failedJob);}
                    runtime.audioUse("failed",id,"","",0);
                }
            }
        } catch (RuntimeException | org.json.JSONException failed) {
            for (String key : new java.util.ArrayList<>(jobs.keySet())) release(jobs.remove(key));
        }
    }

    boolean setMix(String route, double gain, boolean muted) {
        AudioRouteJob job = jobs.get(route);
        if (job == null || job.input == null || !job.input.live() || !Double.isFinite(gain)
                || gain < 0 || gain > 2) return false;
        job.input.gain = (float) gain;
        job.input.muted = muted;
        return true;
    }

    private void release(AudioRouteJob job) {
        job.close();
        if (job.started && jobs.values().stream().noneMatch(other -> other.kind == job.kind && other.started)) {
            stopCapability.accept(job.kind);
        }
    }

    private final class AudioRouteJob {
        SpeakerMixer.Input input;
        final AudioCapabilityKind kind;
        final dev.capyio.android.lan.NativeLanRouteGuard guard;
        final java.net.DatagramSocket socket;
        boolean started;
        long startedAt;
        long lastLevelSent;
        long lastLevelSample;
        AudioRouteJob(AudioCapabilityKind kind, dev.capyio.android.lan.NativeLanRouteGuard guard, java.net.DatagramSocket socket) {
            this.kind = kind;
            this.guard = guard;
            this.socket = socket;
        }

        void close() {
            guard.revoke();
            if (input != null) {
                speakerAdapter.mixer.remove(input);
                if (BuildConfig.DEBUG) {
                    NativeLanReceiverWorker.Stats stats = input.receiver.stats();
                    Log.i("CapySpeaker", "Input closed: completedPackets=" + stats.completedPackets
                            + " fullPacketDrops=" + stats.fullPacketDrops
                            + " fullByteDrops=" + stats.fullByteDrops
                            + " partialEvictions=" + stats.partialEvictions);
                }
            }
            socket.close();
        }
    }
}
