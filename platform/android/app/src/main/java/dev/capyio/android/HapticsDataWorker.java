package dev.capyio.android;

/** The service, not the Activity or WebView, owns network vibration execution. */
final class HapticsDataWorker extends Thread {
    private final long job;
    private final long generation;
    private final AndroidHapticsSinkAdapter sink;
    private volatile boolean stopped;
    private volatile long executedFrames;
    long executedFrames() { return executedFrames; }

    HapticsDataWorker(long job, long generation, AndroidHapticsSinkAdapter sink) {
        super("capyio-haptics-data");
        this.job = job;
        this.generation = generation;
        this.sink = sink;
    }

    void stopData() {
        stopped = true;
        AndroidNativeHapticsData.nativeClose(job);
        sink.endRemote(generation);
    }

    @Override public void run() {
        try {
            if (stopped || !AndroidNativeHapticsData.nativeOpen(job)) return;
            while (!stopped) {
                byte[] bytes = AndroidNativeHapticsData.nativeReceive(job);
                if (bytes == null || stopped) break;
                AndroidHapticsCommand command = AndroidHapticsCommand.fromAdmittedRecord(generation, bytes);
                if (!sink.submit(command)) break;
                executedFrames++;
                if (!AndroidNativeHapticsData.nativeAcknowledge(job)) break;
            }
        } catch (RuntimeException unavailable) {
            stopped = true;
        } finally {
            sink.endRemote(generation);
            AndroidNativeHapticsData.nativeClose(job);
        }
    }
}
