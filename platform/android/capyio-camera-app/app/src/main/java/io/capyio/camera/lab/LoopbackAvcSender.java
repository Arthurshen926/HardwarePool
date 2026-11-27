package io.capyio.camera.lab;

import android.os.SystemClock;
import io.capyio.camera.contract.AvcCodecConfig;
import io.capyio.camera.contract.AvcEncoderConfig;
import io.capyio.camera.contract.AvcWireRecordEncoder;
import io.capyio.camera.contract.AvcWireSessionEncoder;
import io.capyio.camera.contract.BoundedAvcAccessUnitQueue;
import io.capyio.camera.contract.CameraTransportEndpoint;
import io.capyio.camera.contract.EncodedAvcAccessUnit;
import io.capyio.camera.contract.LoopbackConnectRetryPolicy;
import java.io.BufferedOutputStream;
import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.security.SecureRandom;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Explicit foreground-lab exporter for ADB reverse or a trusted LAN endpoint.
 *
 * <p>The destination has already passed the Android-free closed endpoint
 * contract. Camera/codec callbacks only perform non-waiting queue offers;
 * socket connect/write and CAVC record allocation occur on this object's
 * worker thread.</p>
 */
final class LoopbackAvcSender implements AutoCloseable {
    interface Listener {
        void onStatus(String state, long sentAccessUnits, long droppedAccessUnits);
    }

    private static final int CLOSE_JOIN_MILLIS = 500;
    private static final int QUEUE_CAPACITY = 2;
    private static final int MAX_STATUS_CHARS = 160;

    private final Listener listener;
    private final BoundedAvcAccessUnitQueue accessUnits =
            new BoundedAvcAccessUnitQueue(QUEUE_CAPACITY);
    private final AtomicReference<AvcCodecConfig> codecConfig = new AtomicReference<>();
    private final AtomicLong droppedAccessUnits = new AtomicLong();
    private long sentAccessUnits;
    private final AvcWireRecordEncoder.StreamKey streamKey;
    private final AvcEncoderConfig encoderConfig;
    private final CameraTransportEndpoint endpoint;
    private final CameraRouteBinding route;

    private volatile boolean running;
    private volatile Socket socket;
    private Thread worker;

    LoopbackAvcSender(
            CameraTransportEndpoint endpoint,
            AvcEncoderConfig encoderConfig,
            Listener listener) {
        this(endpoint,encoderConfig,listener,null);
    }

    LoopbackAvcSender(CameraTransportEndpoint endpoint, AvcEncoderConfig encoderConfig,
            Listener listener, CameraRouteBinding route) {
        this.route = route;
        this.listener = Objects.requireNonNull(listener, "listener");
        this.endpoint = Objects.requireNonNull(endpoint, "endpoint");
        if ((route != null) != (endpoint.mode() == CameraTransportEndpoint.Mode.CDP1)) {
            throw new IllegalArgumentException("camera transport does not match the Route binding");
        }
        if (route == null) {
            byte[] streamId = new byte[16];
            new SecureRandom().nextBytes(streamId);
            streamKey = new AvcWireRecordEncoder.StreamKey(streamId,
                    Math.max(1, SystemClock.elapsedRealtimeNanos()));
        } else {
            streamKey = route.streamKey();
        }
        this.encoderConfig = Objects.requireNonNull(encoderConfig, "encoderConfig");
    }

    void start() {
        if (running || worker != null) {
            throw new IllegalStateException("loopback AVC sender is one-shot");
        }
        running = true;
        worker = new Thread(this::runWorker, "CapyIO-AVC-Lab-Export");
        worker.start();
    }

    void setCodecConfig(AvcCodecConfig config) {
        codecConfig.compareAndSet(null, Objects.requireNonNull(config, "config"));
    }

    void offer(EncodedAvcAccessUnit unit) {
        if (!running) {
            droppedAccessUnits.incrementAndGet();
            return;
        }
        BoundedAvcAccessUnitQueue.OfferResult result =
                accessUnits.offer(Objects.requireNonNull(unit, "unit"));
        if (!result.accepted() || result.droppedOldest()) {
            droppedAccessUnits.incrementAndGet();
        }
    }

    private void runWorker() {
        IOException lastFailure = null;
        try {
            for (int attempt = 1;
                    running && (route == null || route.isLive()) && (endpoint.mode() == CameraTransportEndpoint.Mode.TRUSTED_LAN
                            || LoopbackConnectRetryPolicy.mayAttempt(attempt));
                    attempt = Math.min(attempt + 1, LoopbackConnectRetryPolicy.MAX_ATTEMPTS + 1)) {
                notifyStatus(
                        "waiting for "
                                + endpoint.modeLabel()
                                + " "
                                + attempt
                                + (endpoint.mode() == CameraTransportEndpoint.Mode.TRUSTED_LAN
                                        ? " (capture remains enabled)"
                                        : "/" + LoopbackConnectRetryPolicy.MAX_ATTEMPTS),
                        sentAccessUnits);
                try {
                    runConnection();
                    break;
                } catch (IOException error) {
                    lastFailure = error;
                    if (!running || route != null || (endpoint.mode() != CameraTransportEndpoint.Mode.TRUSTED_LAN
                            && !LoopbackConnectRetryPolicy.shouldRetryAfterFailure(attempt))) {
                        break;
                    }
                    notifyStatus(endpoint.modeLabel() + " interrupted; retrying", sentAccessUnits);
                    TimeUnit.MILLISECONDS.sleep(endpoint.mode() == CameraTransportEndpoint.Mode.TRUSTED_LAN
                            ? 1000 : LoopbackConnectRetryPolicy.RETRY_DELAY_MILLIS);
                }
            }
            if (running && lastFailure != null) {
                notifyStatus("export stopped: " + lastFailure.getClass().getSimpleName(), sentAccessUnits);
            }
        } catch (InterruptedException error) {
            Thread.currentThread().interrupt();
        } catch (RuntimeException error) {
            if (running) {
                notifyStatus("export stopped: " + error.getClass().getSimpleName(), sentAccessUnits);
            }
        } finally {
            socket = null;
            running = false;
            notifyStatus("export stopped", sentAccessUnits);
        }
    }

    private void runConnection() throws IOException, InterruptedException {
        if (route != null) {
            final String stream = route.streamId().toString();
            runEncoder(new RecordWriter() {
                final byte[] empty = new byte[0];
                boolean pending;
                long nextPoll;
                public void write(byte[] record) throws IOException {
                    if (!running || !route.isLive()) throw new IOException("camera Route ended");
                    CdpMedia.transform(stream, CdpMedia.CAMERA_SEND, record);
                    pending = true;
                }
                public void flush() { }
                public void idle() throws IOException {
                    long now = SystemClock.elapsedRealtime();
                    if (pending && now >= nextPoll) {
                        pending = CdpMedia.transform(stream, CdpMedia.CAMERA_POLL, empty)[0] != 0;
                        nextPoll = now + 20;
                    }
                }
                public void finish() throws IOException {
                    CdpMedia.transform(stream, CdpMedia.CAMERA_FINISH, empty);
                }
            });
            return;
        }
        try (Socket connected = new Socket()) {
            socket = connected;
            connected.connect(new InetSocketAddress(InetAddress.getByAddress(endpoint.addressBytes()), endpoint.port()),
                    LoopbackConnectRetryPolicy.CONNECT_TIMEOUT_MILLIS);
            connected.setTcpNoDelay(true);
            try (var output = new BufferedOutputStream(connected.getOutputStream(), 64 * 1024)) {
                runEncoder(new RecordWriter() {
                    public void write(byte[] record) throws IOException { output.write(record); }
                    public void flush() throws IOException { output.flush(); }
                });
            }
        } finally { socket = null; }
    }

    private interface RecordWriter {
        void write(byte[] data) throws IOException;
        void flush() throws IOException;
        default void idle() throws IOException {}
        default void finish() throws IOException {}
    }

    private void runEncoder(RecordWriter writer) throws IOException, InterruptedException {
        AvcWireSessionEncoder sessionEncoder =
                new AvcWireSessionEncoder(streamKey, encoderConfig);
        AvcCodecConfig appliedConfig = null;
        while (running && (route == null || route.isLive())) {
            AvcCodecConfig latestConfig = codecConfig.get();
            if (latestConfig != null && latestConfig != appliedConfig) {
                sessionEncoder.setCodecConfig(latestConfig);
                appliedConfig = latestConfig;
            }
            java.util.Optional<EncodedAvcAccessUnit> queued = accessUnits.poll();
            if (queued.isEmpty()) {
                writer.idle();
                TimeUnit.MILLISECONDS.sleep(1);
                continue;
            }
            EncodedAvcAccessUnit unit = queued.orElseThrow();
            List<byte[]> records = sessionEncoder.encode(unit);
            for (byte[] record : records) {
                writer.write(record);
            }
            if (unit.endOfStream()) { writer.flush(); writer.finish(); return; }
            if (!records.isEmpty()) {
                writer.flush();
                if (!unit.codecConfig() && !unit.endOfStream()) {
                    sentAccessUnits++;
                }
                if (sentAccessUnits == 1 || unit.keyFrame() || sentAccessUnits % 30 == 0) {
                    notifyStatus("sending through " + endpoint.modeLabel(), sentAccessUnits);
                }
            }
        }
    }

    private void notifyStatus(String state, long sent) {
        String bounded = state;
        if (bounded.length() > MAX_STATUS_CHARS) {
            bounded = bounded.substring(0, MAX_STATUS_CHARS);
        }
        listener.onStatus(bounded, sent, droppedAccessUnits.get());
    }

    @Override
    public void close() {
        running = false;
        Socket currentSocket = socket;
        if (currentSocket != null) {
            try {
                currentSocket.close();
            } catch (IOException ignored) {
                // The socket is already on a terminal cleanup path.
            }
        }
        Thread currentWorker = worker;
        worker = null;
        if (currentWorker != null) {
            currentWorker.interrupt();
            try {
                currentWorker.join(CLOSE_JOIN_MILLIS);
            } catch (InterruptedException error) {
                Thread.currentThread().interrupt();
            }
        }
        for (int index = 0; index < QUEUE_CAPACITY; index++) {
            if (accessUnits.poll().isEmpty()) {
                break;
            }
        }
    }
}
