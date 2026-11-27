package io.capyio.camera.lab;

import android.os.SystemClock;
import io.capyio.camera.contract.AvcWireRecordEncoder;
import java.nio.ByteBuffer;
import java.util.UUID;

/** Stream identity is fixed for the lifetime of the admitted projection. */
final class CameraRouteBinding {
    private final UUID streamId;
    private final long epoch;
    private volatile long expiresAtMs;
    private volatile long monotonicDeadline;

    final boolean hevc;
    CameraRouteBinding(String stream, long epoch, long expiry, boolean hevc) {
        this.hevc = hevc;
        this.streamId = UUID.fromString(stream);
        this.epoch = epoch;
        this.expiresAtMs = expiry;
        this.monotonicDeadline = Math.addExact(SystemClock.elapsedRealtime(),
                Math.max(0, Math.subtractExact(expiry, System.currentTimeMillis())));
        if (epoch <= 0 || epoch > Integer.MAX_VALUE || !isLive()) {
            throw new IllegalArgumentException("camera Route is expired or invalid");
        }
    }

    UUID streamId() { return streamId; }
    long epoch() { return epoch; }
    long expiresAtMs() { return expiresAtMs; }

    synchronized void renew(String stream, long generation, long expiry) {
        if (epoch == generation && streamId.toString().equals(stream) && isLive() && expiry > expiresAtMs) {
            monotonicDeadline = Math.addExact(monotonicDeadline, expiry - expiresAtMs);
            expiresAtMs = expiry;
        }
    }

    boolean isLive() {
        return System.currentTimeMillis() < expiresAtMs && SystemClock.elapsedRealtime() < monotonicDeadline;
    }

    AvcWireRecordEncoder.StreamKey streamKey() {
        return new AvcWireRecordEncoder.StreamKey(ByteBuffer.allocate(16)
                .putLong(streamId.getMostSignificantBits()).putLong(streamId.getLeastSignificantBits()).array(),epoch);
    }
}
