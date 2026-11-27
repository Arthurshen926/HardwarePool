package dev.capyio.android;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;

/** Bounded platform-neutral command admitted by the Android haptics Sink. */
public record AndroidHapticsCommand(
        long generation,
        int lowFrequency,
        int highFrequency,
        int durationMillis,
        boolean stop) {
    static final int MAX_MAGNITUDE = 1_000;
    static final int MAX_DURATION_MILLIS = 10_000;

    public AndroidHapticsCommand {
        if (generation <= 0) {
            throw new IllegalArgumentException("Haptics generation must be positive");
        }
        if (lowFrequency < 0 || lowFrequency > MAX_MAGNITUDE
                || highFrequency < 0 || highFrequency > MAX_MAGNITUDE) {
            throw new IllegalArgumentException("Haptics magnitude is outside 0..1000");
        }
        if (stop) {
            if (lowFrequency != 0 || highFrequency != 0 || durationMillis != 0) {
                throw new IllegalArgumentException("Stop must not carry rumble fields");
            }
        } else if (durationMillis <= 0 || durationMillis > MAX_DURATION_MILLIS
                || (lowFrequency == 0 && highFrequency == 0)) {
            throw new IllegalArgumentException("Rumble must be non-zero and bounded");
        }
    }

    static AndroidHapticsCommand rumble(
            long generation, int lowFrequency, int highFrequency, int durationMillis) {
        return new AndroidHapticsCommand(
                generation, lowFrequency, highFrequency, durationMillis, false);
    }

    // Input has already passed native Route, epoch, sequence and record validation.
    static AndroidHapticsCommand fromAdmittedRecord(long generation, byte[] bytes) {
        if (bytes.length != 24) throw new IllegalArgumentException("Invalid haptics record size");
        if (bytes[5] == 0) return stop(generation);
        if (bytes[5] != 1) throw new IllegalArgumentException("Invalid haptics record kind");
        ByteBuffer frame = ByteBuffer.wrap(bytes).order(ByteOrder.BIG_ENDIAN);
        int duration = Short.toUnsignedInt(frame.getShort(6));
        int low = Short.toUnsignedInt(frame.getShort(16));
        int high = Short.toUnsignedInt(frame.getShort(18));
        return rumble(generation, (low * 1000 + 65534) / 65535,
                (high * 1000 + 65534) / 65535, duration);
    }

    int amplitude(int strengthPercent) {
        return HapticsStrength.amplitude(Math.max(lowFrequency, highFrequency), strengthPercent);
    }

    static AndroidHapticsCommand stop(long generation) {
        return new AndroidHapticsCommand(generation, 0, 0, 0, true);
    }
}

