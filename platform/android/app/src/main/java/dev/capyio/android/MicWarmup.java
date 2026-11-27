package dev.capyio.android;

/** Only observes the first 120 ms of 48 kHz mono S16 per explicit start. */
final class MicWarmup {
    enum Action { WAIT, READY, REOPEN, SILENCED, NO_DATA }
    static final int ZERO_BYTES = 48_000 * 2 * 120 / 1000;
    static final long TIMEOUT_MS = 350;
    private int observedBytes;
    private boolean retried;

    Action observe(byte[] buffer, int count, long elapsedMs, boolean silenced) {
        if (silenced) return Action.SILENCED;
        for (int i = 0; i < count; i++) {
            if (buffer[i] != 0) return Action.READY;
        }
        observedBytes += count;
        if (observedBytes < ZERO_BYTES && elapsedMs < TIMEOUT_MS) return Action.WAIT;
        if (observedBytes == 0) return Action.NO_DATA;
        if (retried) return Action.READY;
        retried = true;
        observedBytes = 0;
        return Action.REOPEN;
    }
}
