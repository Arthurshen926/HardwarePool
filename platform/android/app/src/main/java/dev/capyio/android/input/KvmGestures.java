package dev.capyio.android.input;

import java.util.ArrayDeque;

/** Main-thread stroke queue. Android permits one dispatched gesture at a time. */
public final class KvmGestures {
    public record Stroke(float fromX, float fromY, float toX, float toY, int ms,
                         boolean continued, boolean more) {}
    public interface Output { void dispatch(Stroke stroke); }
    private final ArrayDeque<Stroke> pending = new ArrayDeque<>();
    private final Output output;
    private Stroke active, open;
    private boolean down, dragging;
    private float pressX, pressY, x, y;

    public KvmGestures(Output output) { this.output = output; }

    public void move(float px, float py) {
        float oldX = x, oldY = y;
        x = px;
        y = py;
        if (down && (dragging || Math.hypot(x - pressX, y - pressY) >= 8)
                && (x != oldX || y != oldY)) {
            append(new Stroke(dragging ? oldX : pressX, dragging ? oldY : pressY, x, y, 16, dragging, true));
            dragging = true;
        }
    }
    public void press() {
        if (down) return;
        down = true;
        pressX = x;
        pressY = y;
    }
    public void hold() {
        if (down && !dragging) {
            append(new Stroke(pressX, pressY, x, y, 1, false, true));
            dragging = true;
        }
    }
    public void release() {
        if (!down) return;
        append(new Stroke(x, y, x, y, dragging ? 1 : 25, dragging, false));
        down = dragging = false;
    }
    public void wheel(short dx, short dy, int width, int height) {
        if (down || (dx == 0 && dy == 0)) return;
        float hx = Math.min(8, (width - 1) / 2f), hy = Math.min(8, (height - 1) / 2f);
        float sx = clamp(x - dx / 2f, hx, width - 1 - hx), sy = clamp(y - dy / 2f, hy, height - 1 - hy);
        float ex = clamp(x + dx / 2f, hx, width - 1 - hx), ey = clamp(y + dy / 2f, hy, height - 1 - hy);
        if (sx != ex || sy != ey) append(new Stroke(sx, sy, ex, ey, 80, false, false));
    }
    public static float clamp(float value, float min, float max) { return Math.max(min, Math.min(value, max)); }
    private void append(Stroke stroke) {
        Stroke tail = pending.peekLast();
        if (tail != null && tail.more && stroke.continued && stroke.more) {
            pending.removeLast();
            stroke = new Stroke(tail.fromX, tail.fromY, stroke.toX, stroke.toY, 16, tail.continued, true);
        }
        if (pending.size() >= 32) throw new IllegalStateException("gesture queue full");
        pending.addLast(stroke);
        pump();
    }
    private void pump() {
        if (active == null && !pending.isEmpty()) {
            active = pending.removeFirst();
            output.dispatch(active);
        }
    }
    public void completed(Stroke stroke, boolean success) {
        if (stroke != active) return;
        active = null;
        open = success && stroke.more ? stroke : null;
        if (!success) {
            pending.clear();
            down = dragging = false;
        }
        pump();
    }
    public void neutral() {
        pending.clear();
        down = dragging = false;
        // An already dispatched open stroke must end at its last submitted point.
        // The last completed open segment may also be waiting for another move.
        Stroke last = active == null ? open : active;
        if (last != null && last.more) finishAt(last.toX, last.toY);
    }
    private void finishAt(float px, float py) { append(new Stroke(px, py, px, py, 1, true, false)); }
}
