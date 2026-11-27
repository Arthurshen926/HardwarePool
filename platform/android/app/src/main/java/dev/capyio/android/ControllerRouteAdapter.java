package dev.capyio.android;

import android.os.SystemClock;

import dev.capyio.android.contract.GamepadControlsSnapshot;

import java.nio.charset.StandardCharsets;
import java.util.UUID;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.Supplier;
import java.util.function.BooleanSupplier;

/** Route-scoped CDP1 publisher for controller state and separately admitted motion. */
final class ControllerRouteAdapter {
    static final String PROBLEM_BACKPRESSURE = "CAPY.ANDROID.CONTROLLER_QUEUE_FULL";

    private static final long FRAME_NANOS = 5_000_000L;
    private static final int MAX_PACKET_BYTES = 2_048;
    private static final int MAX_CONTROL_FRAMES = 64;

    private final Supplier<GamepadControlsSnapshot> controls;
    private final Supplier<ImuSourceAdapter.SampleSnapshot> motion;
    private final BooleanSupplier gamepadMotion;
    private final AtomicBoolean running = new AtomicBoolean();
    private final ArrayBlockingQueue<GamepadControlsSnapshot> controlFrames =
            new ArrayBlockingQueue<>(MAX_CONTROL_FRAMES);
    // One packed volatile word keeps both settings from the same UI revision.
    private volatile int tuning = 100;
    void setTuning(int deadzonePercent, int gyroPercent) {
        if (deadzonePercent < 0 || deadzonePercent > 40 || gyroPercent < 25 || gyroPercent > 300)
            throw new IllegalArgumentException("Gamepad tuning outside supported range");
        tuning = deadzonePercent << 16 | gyroPercent;
    }

    private static int tuneAxis(int value, int percent) {
        int limit = GamepadControlsSnapshot.MAX_AXIS;
        int threshold = limit * percent / 100;
        int magnitude = Math.max(0, Math.abs(value) - threshold);
        return Integer.signum(value) * magnitude * limit / (limit - threshold);
    }

    volatile String motionStream;
    private volatile Endpoint endpoint;
    private volatile Thread worker;
    private volatile String problemCode;
    private volatile boolean sentFrame;

    ControllerRouteAdapter(
            Supplier<GamepadControlsSnapshot> controls,
            Supplier<ImuSourceAdapter.SampleSnapshot> motion, BooleanSupplier gamepadMotion) {
        this.controls = controls;
        this.motion = motion;
        this.gamepadMotion = gamepadMotion;
    }

    synchronized boolean configureEncrypted(String stream) {
        if (running.get()) return false;
        UUID id = UUID.fromString(stream);
        endpoint = new Endpoint(id.toString().replace("-", ""), id.toString());
        problemCode = null;
        return true;
    }

    synchronized boolean start() {
        if (running.get()) {
            return true;
        }
        if (endpoint == null) {
            problemCode = "CAPY.ANDROID.CONTROLLER_CONFIG_REQUIRED";
            return false;
        }
        running.set(true);
        sentFrame = false;
        controlFrames.clear();
        worker = new Thread(this::run, "capyio-controller-route");
        worker.start();
        return true;
    }

    synchronized void stop() {
        if (!running.compareAndSet(true, false)) {
            return;
        }
        Thread current = worker;
        if (current != null) {
            current.interrupt();
            try { current.join(250); }
            catch (InterruptedException interrupted) { Thread.currentThread().interrupt(); }
        }
    }

    synchronized void clearEndpoint() {
        motionStream = null;
        endpoint = null;
    }

    boolean isRunning() {
        return running.get();
    }

    boolean hasSentFrame() { return running.get() && sentFrame; }

    boolean submitControls(GamepadControlsSnapshot snapshot) {
        return !running.get() || controlFrames.offer(snapshot);
    }

    void discardControls() {
        controlFrames.clear();
    }

    String problemCode() {
        return problemCode;
    }

    String endpointLabel() {
        Endpoint current = endpoint;
        return current == null ? null : "CapyDataPlane";
    }

    private void run() {
        Endpoint target = endpoint;
        long sequence = 0;
        long lastSensorTime = 0;
        long nextTick = SystemClock.elapsedRealtimeNanos();
        var motionRecord = java.nio.ByteBuffer.allocate(48).order(java.nio.ByteOrder.LITTLE_ENDIAN);
        String session = UUID.randomUUID().toString();
        try {
            while (running.get()) {
                // Drain bursts in order: two sticks plus buttons can produce more
                // than one update per tick. Never discard button release edges.
                for (int batch = 0; batch < 16 && running.get(); batch++) {
                    GamepadControlsSnapshot snapshot = controlFrames.poll();
                    if (snapshot == null) {
                        if (batch != 0) break;
                        snapshot = controls.get();
                    }
                    byte[] bytes = encode(
                            target.token,
                            session,
                            sequence++,
                            snapshot).getBytes(StandardCharsets.UTF_8);
                    if (bytes.length > MAX_PACKET_BYTES) {
                        throw new IllegalStateException("controller packet exceeds bound");
                    }
                    if (send(target, bytes)) sentFrame = true;
                }
                String motionId = motionStream;
                var sample = motion.get();
                long sensorTime = Math.max(sample.accelerationTimestampNanos(), sample.angularVelocityTimestampNanos());
                if (motionId != null && gamepadMotion.getAsBoolean()
                        && sample.accelerationTimestampNanos() > 0 && sample.angularVelocityTimestampNanos() > 0 && sensorTime > lastSensorTime) {
                    float gain = (tuning & 0xffff) / 100f;
                    motionRecord.clear();
                    byte[] record = motionRecord
                            .putLong(sensorTime).putLong(sample.accelerationTimestampNanos()).putLong(sample.angularVelocityTimestampNanos())
                            .putFloat(sample.accelerationX()).putFloat(sample.accelerationY()).putFloat(sample.accelerationZ())
                            .putFloat(sample.angularVelocityX()*gain).putFloat(sample.angularVelocityY()*gain).putFloat(sample.angularVelocityZ()*gain).array();
                    io.capyio.camera.lab.CdpMedia.transform(motionId, io.capyio.camera.lab.CdpMedia.MOTION_SEND, record);
                    lastSensorTime = sensorTime;
                }
                nextTick += FRAME_NANOS;
                long delay = nextTick - SystemClock.elapsedRealtimeNanos();
                if (delay > 0) java.util.concurrent.locks.LockSupport.parkNanos(delay);
                else if (delay < -FRAME_NANOS) nextTick = SystemClock.elapsedRealtimeNanos();
                if (Thread.currentThread().isInterrupted()) break;
            }
            for (int attempt = 0; attempt < 3; attempt++) {
                byte[] neutral = encode(
                        target.token,
                        session,
                        sequence++,
                        GamepadControlsSnapshot.neutral()).getBytes(StandardCharsets.UTF_8);
                send(target, neutral);
            }
        } catch (Exception failed) {
            if (running.get()) {
                problemCode = "CAPY.ANDROID.CONTROLLER_TRANSPORT_FAILED";
            }
        } finally {
            running.set(false);
            controlFrames.clear();
            worker = null;
        }
    }

    private static boolean send(Endpoint target, byte[] bytes) throws java.io.IOException {
        byte[] result = io.capyio.camera.lab.CdpMedia.transform(target.stream,
                io.capyio.camera.lab.CdpMedia.GAMEPAD_SEND, bytes);
        return result.length == 1 && result[0] != 0;
    }

    private String encode(
            String token,
            String session,
            long sequence,
            GamepadControlsSnapshot state) {
        int settings = tuning;
        int deadzone = settings >>> 16;
        var tuned = new GamepadControlsSnapshot(state.buttons(), state.dpadX(), state.dpadY(),
                tuneAxis(state.leftX(), deadzone), tuneAxis(state.leftY(), deadzone),
                tuneAxis(state.rightX(), deadzone), tuneAxis(state.rightY(), deadzone),
                state.leftTrigger(), state.rightTrigger());
        return ControllerPacketJson.encode(
                token,
                session,
                sequence,
                SystemClock.elapsedRealtimeNanos(), tuned,
                0, 0, 0, 0, 0, 0, 0, 0, false);
    }

    private record Endpoint(String token, String stream) {}
}
