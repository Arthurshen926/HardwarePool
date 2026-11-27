package dev.capyio.android;

import dev.capyio.android.contract.TouchpadContactSnapshot;
import java.util.ArrayList;
import java.util.List;

/** Gesture-scoped source transform. Keep contact IDs, pressure, and three-to-five finger geometry. */
final class TouchpadTuning {
    static final int DEFAULT = 100 | 1024 | 2048 | 4096;
    private static final double MULTI_FINGER_DEADBAND = 14.0;
    static boolean valid(int value) {
        return value >= 0 && value < 8192 && (value & 511) >= 25 && (value & 511) <= 300;
    }
    private int configured = DEFAULT, gesture = DEFAULT;
    private List<TouchpadContactSnapshot> raw = List.of(), projected = List.of(), peak = List.of();
    private boolean tracking;
    private long began, lastTime;
    private final double[] px = new double[5], py = new double[5];
    void configure(int value) {
        if (!valid(value))
            throw new IllegalArgumentException("touchpad options");
        configured = value;
    }
    void reset() {
        raw = List.of();
        projected = List.of();
        peak = List.of();
        tracking = false;
    }
    List<List<TouchpadContactSnapshot>> project(List<TouchpadContactSnapshot> frame, long now) {
        if (raw.isEmpty()) {
            gesture = configured;
            began = now;
            tracking = (gesture & (2048 | 4096)) == (2048 | 4096);
        }
        if (frame.isEmpty()) {
            boolean tap =
                (peak.size() == 1 && (gesture & 2048) != 0 || peak.size() == 2 && (gesture & 4096) != 0);
            List<List<TouchpadContactSnapshot>> frames =
                !tracking && tap ? List.of(peak, List.of()) : List.of(List.of());
            reset();
            return frames;
        }
        if (frame.size() > peak.size())
            peak = frame;
        if (!tracking && (frame.size() >= 3 || now - began > 250 || moved(frame, peak)))
            tracking = true;
        var next = new ArrayList<TouchpadContactSnapshot>(frame.size());
        double cx = 0, cy = 0;
        boolean same = raw.size() == frame.size();
        for (int i = 0; same && i < frame.size(); i++)
            same = raw.get(i).contactId() == frame.get(i).contactId();
        if (same && frame.size() == 2 && (gesture & 1024) == 0) {
            for (int i = 0; i < 2; i++) {
                cx += frame.get(i).x() - raw.get(i).x();
                cy += frame.get(i).y() - raw.get(i).y();
            }
        }
        for (var c : frame) {
            int id = c.contactId();
            var before = find(raw, id);
            if (before == null) {
                px[id] = c.x();
                py[id] = c.y();
            } else if (frame.size() >= 3) {
                double dx = c.x() - px[id], dy = c.y() - py[id];
                double dist = Math.hypot(dx, dy);
                if (dist > MULTI_FINGER_DEADBAND) {
                    double step = (dist - MULTI_FINGER_DEADBAND) / dist;
                    px[id] = bound(px[id] + dx * step);
                    py[id] = bound(py[id] + dy * step);
                }
            } else {
                double dx = c.x() - before.x(), dy = c.y() - before.y();
                double gain = 1;
                if (frame.size() == 1) {
                    gain = (gesture & 511) / 100.0;
                    double speed = Math.hypot(dx, dy) / Math.max(1, now - lastTime);
                    if ((gesture & 512) != 0)
                        gain *= 1 + Math.min(1.5, speed / 18);
                }
                px[id] = bound(px[id] + gain * dx - cx);
                py[id] = bound(py[id] + gain * dy - cy);
            }
            next.add(new TouchpadContactSnapshot(
                id, (int) Math.round(px[id]), (int) Math.round(py[id]), c.pressure()));
        }
        boolean first = projected.isEmpty();
        raw = frame;
        lastTime = now;
        if (!tracking)
            return List.of();
        projected = List.copyOf(next);
        if (first && frame.size() < 3 && moved(frame, peak))
            return List.of(peak, projected);
        return List.of(projected);
    }
    private static double bound(double v) {
        return Math.max(0, Math.min(10000, v));
    }
    private static TouchpadContactSnapshot find(List<TouchpadContactSnapshot> frame, int id) {
        for (var c : frame)
            if (c.contactId() == id)
                return c;
        return null;
    }
    private static boolean moved(List<TouchpadContactSnapshot> frame, List<TouchpadContactSnapshot> origin) {
        for (var c : frame) {
            var start = find(origin, c.contactId());
            if (start != null && Math.hypot(c.x() - start.x(), c.y() - start.y()) > 75)
                return true;
        }
        return false;
    }
}
