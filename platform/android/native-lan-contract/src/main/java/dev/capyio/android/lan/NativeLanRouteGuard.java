package dev.capyio.android.lan;

import java.util.Objects;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.LongSupplier;

/** One-shot worker lifetime, not an admission decision or transport security. */
public final class NativeLanRouteGuard {
    public final NativeLanRouteBinding route;
    private final LongSupplier wallClock;
    private final LongSupplier monotonicClock;
    private final long startedNanos;
    private volatile long budgetMillis;
    private volatile long deadlineMs;
    private final AtomicBoolean revoked = new AtomicBoolean();

    public NativeLanRouteGuard(NativeLanRouteBinding route) {
        this(route, System::currentTimeMillis, System::nanoTime);
    }

    NativeLanRouteGuard(NativeLanRouteBinding route, LongSupplier wallClock,
            LongSupplier monotonicClock) {
        this.route = Objects.requireNonNull(route, "route");
        this.wallClock = Objects.requireNonNull(wallClock, "wallClock");
        this.monotonicClock = Objects.requireNonNull(monotonicClock, "monotonicClock");
        startedNanos = monotonicClock.getAsLong();
        long now = wallClock.getAsLong();
        route.requireUnexpired(now);
        deadlineMs = route.expiresAtMs;
        budgetMillis = deadlineMs - now;
    }

    /** Control owner must revoke on disconnect, lost lease or changed Route epoch. */
    public void revoke() {
        revoked.set(true);
    }

    /** Only the owning Node may extend the current worker while its grant is live. */
    public synchronized void renew(long expiry) {
        if (!isLive() || expiry <= deadlineMs) return;
        budgetMillis = Math.addExact(budgetMillis, Math.subtractExact(expiry, deadlineMs));
        deadlineMs = expiry;
    }

    public boolean isLive() {
        if (revoked.get()) return false;
        long elapsed = monotonicClock.getAsLong() - startedNanos;
        long now = wallClock.getAsLong();
        if (elapsed < 0 || elapsed / 1_000_000L >= budgetMillis
                || now < 0 || now >= deadlineMs) {
            revoke();
        }
        return !revoked.get();
    }
}
