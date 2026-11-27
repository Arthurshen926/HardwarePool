package dev.capyio.android;

/** Single capture-worker writer; readers receive one coherent bounded scalar. */
final class PcmLevelMeter {
    private volatile long sample;
    private long windowStart;
    private int peak;
    void reset() { sample = 0; windowStart = 0; peak = 0; }
    void record(byte[] pcm, int length, long now) {
        if (length < 0 || length > pcm.length || (length & 1) != 0) return;
        for (int i = 0; i < length; i += 2) {
            int value = (short)((pcm[i] & 255) | ((pcm[i + 1] & 255) << 8));
            peak = Math.max(peak, Math.abs(value));
        }
        if (now - windowStart >= 100) {
            sample = (now << 16) | Math.min(1000, (peak * 1000 + 16384) / 32768);
            peak = 0; windowStart = now;
        }
    }
    long sample() { return sample; }
    static int peak(long sample) { return (int)(sample & 65535); }
    static long timestamp(long sample) { return sample >>> 16; }
    static boolean fresh(long sample, long now) { return timestamp(sample) > 0 && now >= timestamp(sample) && now - timestamp(sample) <= 1000; }
}
