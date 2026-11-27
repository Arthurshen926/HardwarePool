package dev.capyio.android;

import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.view.Surface;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.function.BooleanSupplier;

/** A decoder-worker-owned epoch. Key pictures carry parameter sets in Annex B. */
final class OfficeSurfaceDecoder implements AutoCloseable {
    private final MediaCodec codec;
    interface FirstPicture { void presented() throws IOException; }
    private final HandlerThread callbacks = new HandlerThread("capyio-display-codec");
    private final ArrayBlockingQueue<Integer> inputs = new ArrayBlockingQueue<>(128);
    private volatile RuntimeException failure;
    private boolean waitingForKey = true;
    private volatile boolean closed;

    OfficeSurfaceDecoder(Surface surface, String mime, int width, int height, int refreshMillihertz,
            boolean chroma444, BooleanSupplier active, FirstPicture firstPicture) throws IOException {
        if (!surface.isValid()) throw new IllegalStateException("display surface closed");
        MediaCodecInfo selected = OfficeDisplayMode.decoder(
                new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos(),
                mime, width, height, refreshMillihertz, chroma444);
        if (selected == null) throw new IOException("hardware decoder does not support display mode");
        MediaFormat format = MediaFormat.createVideoFormat(mime, width, height);
        format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 16 * 1024 * 1024);
        format.setFloat(MediaFormat.KEY_FRAME_RATE, refreshMillihertz / 1000f);
        if (Build.VERSION.SDK_INT >= 30 && selected.getCapabilitiesForType(mime)
                .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)) {
            format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
        }
        codec = MediaCodec.createByCodecName(selected.getName());
        callbacks.start();
        try {
            codec.setCallback(new MediaCodec.Callback() {
                private boolean presented;
                @Override public void onInputBufferAvailable(MediaCodec source, int index) {
                    if (!closed && !inputs.offer(index)) {
                        failure = new IllegalStateException("display decoder input queue overflow");
                    }
                }
                @Override public void onOutputBufferAvailable(MediaCodec source, int index, MediaCodec.BufferInfo info) {
                    if (closed) return;
                    try {
                        boolean render = info.size > 0 && active.getAsBoolean();
                        source.releaseOutputBuffer(index, render);
                        if (render && !presented) {
                            firstPicture.presented();
                            presented = true;
                        }
                    } catch (IOException | RuntimeException e) {
                        if (!closed) failure = new IllegalStateException("display output ended", e);
                    }
                }
                @Override public void onError(MediaCodec source, MediaCodec.CodecException error) {
                    if (!closed) failure = error;
                }
                @Override public void onOutputFormatChanged(MediaCodec source, MediaFormat next) {}
            }, new Handler(callbacks.getLooper()));
            codec.configure(format, surface, null, 0);
            codec.start();
        } catch (RuntimeException e) {
            closed = true;
            try { codec.release(); } finally { callbacks.quitSafely(); }
            throw e;
        }
    }

    boolean submit(byte[] annexB, long presentationUs, boolean key) {
        if (closed || presentationUs < 0 || annexB.length < 4 || annexB.length > 16 * 1024 * 1024)
            throw new IllegalArgumentException("invalid display picture");
        if (waitingForKey && !key) return true;
        check();
        Integer index = inputs.poll();
        if (index == null) return false;
        ByteBuffer input = codec.getInputBuffer(index);
        if (input == null || input.capacity() < annexB.length)
            throw new IllegalStateException("display picture exceeds decoder capacity");
        input.clear();
        input.put(annexB);
        codec.queueInputBuffer(index, 0, annexB.length, presentationUs, key ? MediaCodec.BUFFER_FLAG_KEY_FRAME : 0);
        waitingForKey = false;
        return true;
    }

    void check() {
        RuntimeException error = failure;
        if (error != null) throw error;
    }

    @Override public void close() {
        if (closed) return;
        closed = true;
        try { codec.stop(); } finally {
            try { codec.release(); } finally { callbacks.quitSafely(); }
        }
    }
}
