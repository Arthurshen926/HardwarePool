package dev.capyio.android;

import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaRecorder;

import dev.capyio.android.contract.ActualAudioFormat;
import dev.capyio.android.lan.NativeLanMicrophoneSessionConfig;
import dev.capyio.android.lan.NativeLanRouteGuard;
import dev.capyio.android.lan.NativeLanPacketQueue;
import dev.capyio.android.lan.NativeLanPcmPacketizer;
import dev.capyio.android.lan.NativeLanSenderWorker;
import dev.capyio.android.lan.NativeLanUdpEndpoint;

import java.io.IOException;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicLong;

/** Android microphone Source backed by the trusted-lab native LAN sender. */
final class MicrophoneSourceAdapter implements AudioPlatformAdapter {
    static final String PROBLEM_BUSY = "CAPY.ANDROID.MIC_BUSY";
    static final String PROBLEM_PERMISSION = "CAPY.ANDROID.MIC_PERMISSION_DENIED";
    static final String PROBLEM_UNSUPPORTED = "CAPY.ANDROID.MIC_FORMAT_UNSUPPORTED";
    static final String PROBLEM_START = "CAPY.ANDROID.MIC_START_FAILED";
    static final String PROBLEM_READ = "CAPY.ANDROID.MIC_READ_FAILED";
    static final String PROBLEM_CONFIG = "CAPY.ANDROID.MIC_CONFIG_MISSING";
    static final String PROBLEM_NETWORK = "CAPY.ANDROID.MIC_NETWORK_FAILED";

    private static final int REQUESTED_SAMPLE_RATE = 48_000;
    private static final int REQUESTED_CHANNEL_MASK = AudioFormat.CHANNEL_IN_MONO;
    private static final int REQUESTED_ENCODING = AudioFormat.ENCODING_PCM_16BIT;
    private static final int TEN_MILLISECONDS_FRAMES = REQUESTED_SAMPLE_RATE / 100;
    private static final int MAX_WORK_BUFFER_BYTES = 256 * 1024;
    private static final int MAX_RECORD_BUFFER_BYTES = 512 * 1024;
    private static final int PACKET_QUEUE_CAPACITY = 128;
    private static final int PACKET_QUEUE_BYTES = 256 * 1024;
    private static final int SOCKET_TIMEOUT_MILLIS = 50;

    private final Listener listener;
    private final PcmLevelMeter levelMeter = new PcmLevelMeter();
    long levelSample() { return running.get() && routeGuard != null && routeGuard.isLive() ? levelMeter.sample() : 0; }
    private NativeLanMicrophoneSessionConfig config;
    private volatile NativeLanRouteGuard routeGuard;
    private final AtomicBoolean running = new AtomicBoolean();
    private final AtomicLong completionGeneration = new AtomicLong();

    private final AtomicLong zeroFrameRecoveries = new AtomicLong();
    private volatile boolean privacySensitive;

    long zeroFrameRecoveryCount() { return zeroFrameRecoveries.get(); }
    boolean privacySensitive() { return privacySensitive; }

    private volatile AudioRecord recorder;
    private volatile Thread worker;
    private volatile NativeLanSenderWorker senderWorker;
    private volatile NativeLanPcmPacketizer packetizer;
    private volatile NativeLanPacketQueue packetQueue;
    private volatile NativeLanUdpEndpoint endpoint;
    private volatile long activeGeneration;

    MicrophoneSourceAdapter(
            Listener listener,
            NativeLanMicrophoneSessionConfig config) {
        this.listener = listener;
        this.config = config;
    }

    @Override
    public synchronized void start(long generation) {
        if (worker != null) {
            listener.onFailed(generation, PROBLEM_BUSY);
            return;
        }
        if (config == null) {
            listener.onFailed(generation, PROBLEM_CONFIG);
            return;
        }
        if (routeGuard != null && !routeGuard.isLive()) {
            listener.onFailed(generation, NativeLanSenderWorker.PROBLEM_ROUTE_ENDED);
            return;
        }
        completionGeneration.set(generation);
        activeGeneration = generation;
        levelMeter.reset();
        running.set(true);
        Thread nextWorker = new Thread(() -> capture(generation), "capyio-microphone-source");
        nextWorker.setDaemon(true);
        worker = nextWorker;
        nextWorker.start();
    }

    synchronized boolean configure(NativeLanMicrophoneSessionConfig next, Runnable persist) {
        if (worker != null || running.get()) return false;
        persist.run();
        if (reservedRouteSocket != null) reservedRouteSocket.close();
        reservedRouteSocket = null;
        if (routeGuard != null) routeGuard.revoke();
        config = next;
        routeGuard = null;
        return true;
    }

    /** Internal handoff only: caller owns current consent, Session and Port leases. */
    synchronized boolean configureRoute(NativeLanMicrophoneSessionConfig next,
            NativeLanRouteGuard guard) {
        return configureRoute(next, guard, null);
    }

    private java.net.DatagramSocket reservedRouteSocket;

    synchronized boolean configureRoute(NativeLanMicrophoneSessionConfig next,
            NativeLanRouteGuard guard, java.net.DatagramSocket socket) {
        if (worker != null || running.get() || next == null || guard == null || guard == routeGuard
                || !guard.isLive() || !next.binding.matches(guard.route.binding)) return false;
        if (routeGuard != null) routeGuard.revoke();
        config = next;
        routeGuard = guard;
        reservedRouteSocket = socket;
        return true;
    }

    private synchronized java.net.DatagramSocket takeRouteSocket() {
        java.net.DatagramSocket socket = reservedRouteSocket;
        reservedRouteSocket = null;
        return socket;
    }

    @Override
    public void stop(long generation) {
        java.net.DatagramSocket reserved;
        NativeLanRouteGuard guard;
        AudioRecord current;
        NativeLanSenderWorker sender;
        boolean alreadyCompleted;
        synchronized (this) {
            // Pair the stop token with the same worker-slot observation used
            // by capture's finalizer. If completion won this lock, acknowledge
            // this stop here; otherwise that worker captures this token.
            reserved = reservedRouteSocket;
            reservedRouteSocket = null;
            completionGeneration.set(generation);
            running.set(false);
            guard = routeGuard;
            current = recorder;
            sender = senderWorker;
            alreadyCompleted = worker == null;
        }
        if (reserved != null) reserved.close();
        if (guard != null) guard.revoke();
        if (sender != null) {
            sender.stop();
        }
        if (current != null) {
            try {
                current.stop();
            } catch (IllegalStateException ignored) {
                // The capture thread still owns release and the stopped completion.
            }
        }
        if (alreadyCompleted) {
            listener.onStopped(generation);
        }
    }

    private boolean captureAllowed() {
        return running.get() && (routeGuard == null || routeGuard.isLive());
    }

    private void capture(long startGeneration) {
        AtomicBoolean mediaFailed = new AtomicBoolean();
        AudioRecord localRecorder = null;
        NativeLanSenderWorker localSender = null;
        try {
            int minimumBytes = AudioRecord.getMinBufferSize(
                    REQUESTED_SAMPLE_RATE,
                    REQUESTED_CHANNEL_MASK,
                    REQUESTED_ENCODING);
            int requestedChunkBytes = TEN_MILLISECONDS_FRAMES * 2;
            int workBufferBytes = Math.max(minimumBytes, requestedChunkBytes);
            if (minimumBytes <= 0 || workBufferBytes > MAX_WORK_BUFFER_BYTES) {
                listener.onFailed(startGeneration, PROBLEM_UNSUPPORTED);
                return;
            }
            int recordBufferBytes = Math.min(workBufferBytes * 2, MAX_RECORD_BUFFER_BYTES);
            byte[] workBuffer = new byte[workBufferBytes];
            MicWarmup warmup = new MicWarmup();
            int firstBytes = 0;
            boolean ready = false;
            while (!ready && captureAllowed()) {
                localRecorder = new AudioRecord.Builder()
                        .setAudioSource(MediaRecorder.AudioSource.MIC)
                        .setAudioFormat(new AudioFormat.Builder()
                                .setSampleRate(REQUESTED_SAMPLE_RATE)
                                .setChannelMask(REQUESTED_CHANNEL_MASK)
                                .setEncoding(REQUESTED_ENCODING)
                                .build())
                        .setBufferSizeInBytes(recordBufferBytes)
                        .build();
                if (localRecorder.getState() != AudioRecord.STATE_INITIALIZED) {
                    listener.onFailed(startGeneration, PROBLEM_START);
                    return;
                }
                if (localRecorder.getSampleRate() != REQUESTED_SAMPLE_RATE
                        || localRecorder.getChannelCount() != NativeLanMicrophoneSessionConfig.CHANNELS
                        || localRecorder.getAudioFormat() != REQUESTED_ENCODING) {
                    listener.onFailed(startGeneration, PROBLEM_UNSUPPORTED);
                    return;
                }
                synchronized (this) {
                    if (!captureAllowed()) return;
                    recorder = localRecorder;
                    localRecorder.startRecording();
                }
                if (localRecorder.getRecordingState() != AudioRecord.RECORDSTATE_RECORDING) {
                    listener.onFailed(startGeneration, PROBLEM_START);
                    return;
                }
                privacySensitive = android.os.Build.VERSION.SDK_INT >= 30 && localRecorder.isPrivacySensitive();
                long began = android.os.SystemClock.elapsedRealtime();
                while (captureAllowed()) {
                    firstBytes = localRecorder.read(workBuffer, 0, requestedChunkBytes, AudioRecord.READ_NON_BLOCKING);
                    if (firstBytes < 0) {
                        listener.onFailed(startGeneration, PROBLEM_READ);
                        return;
                    }
                    android.media.AudioRecordingConfiguration active = localRecorder.getActiveRecordingConfiguration();
                    MicWarmup.Action action = warmup.observe(workBuffer, firstBytes,
                            android.os.SystemClock.elapsedRealtime() - began,
                            active != null && active.isClientSilenced());
                    if (action == MicWarmup.Action.READY) {
                        ready = true;
                        break;
                    }
                    if (action == MicWarmup.Action.REOPEN) {
                        synchronized (this) { recorder = null; }
                        localRecorder.stop();
                        localRecorder.release();
                        localRecorder = null;
                        zeroFrameRecoveries.incrementAndGet();
                        break;
                    }
                    if (action != MicWarmup.Action.WAIT) {
                        listener.onFailed(startGeneration, action == MicWarmup.Action.SILENCED
                                ? "CAPY.ANDROID.MIC_POLICY_SILENCED" : PROBLEM_READ);
                        return;
                    }
                    if (firstBytes == 0) android.os.SystemClock.sleep(2);
                }
            }
            if (!ready || !captureAllowed()) return;

            AudioFormat platformFormat = localRecorder.getFormat();
            int bytesPerFrame = AndroidAudioFormats.bytesPerFrame(
                    platformFormat.getEncoding(),
                    platformFormat.getChannelCount());
            ActualAudioFormat actualFormat = new ActualAudioFormat(
                    platformFormat.getSampleRate(),
                    platformFormat.getChannelCount(),
                    AndroidAudioFormats.canonicalEncoding(platformFormat.getEncoding()),
                    requestedChunkBytes / bytesPerFrame);

            NativeLanPacketQueue queue = new NativeLanPacketQueue(
                    config.binding, PACKET_QUEUE_CAPACITY, PACKET_QUEUE_BYTES);
            java.net.DatagramSocket reserved = takeRouteSocket();
            NativeLanUdpEndpoint endpoint = reserved == null ? NativeLanUdpEndpoint.bind(
                    config.localAddress,
                    config.peerAddress,
                    config.binding,
                    SOCKET_TIMEOUT_MILLIS) : new NativeLanUdpEndpoint(reserved, config.peerAddress, config.binding, SOCKET_TIMEOUT_MILLIS);
            NativeLanPcmPacketizer packetizer = new NativeLanPcmPacketizer(
                    config.binding,
                    queue,
                    NativeLanMicrophoneSessionConfig.SAMPLE_RATE,
                    NativeLanMicrophoneSessionConfig.CHANNELS,
                    NativeLanMicrophoneSessionConfig.BYTES_PER_SAMPLE,
                    NativeLanMicrophoneSessionConfig.FRAME_DURATION_MICROS,
                    0,
                    0,
                    System.nanoTime() / 1_000L);
            NativeLanSenderWorker sender = new NativeLanSenderWorker(
                    endpoint,
                    queue,
                    problem -> onMediaFailure(startGeneration, mediaFailed, problem), routeGuard);
            localSender = sender;
            this.packetizer = packetizer;
            packetQueue = queue;
            this.endpoint = endpoint;
            senderWorker = sender;
            if (!running.get() || (routeGuard != null && !routeGuard.isLive())) return;
            sender.start();
            listener.onStarted(startGeneration, actualFormat);
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_AUDIO);

            if (firstBytes > 0 && captureAllowed()) {
                levelMeter.record(workBuffer, firstBytes, android.os.SystemClock.elapsedRealtime());
                packetizer.push(workBuffer, 0, firstBytes);
                listener.onFrames(startGeneration, firstBytes / bytesPerFrame);
            }
            while (captureAllowed()) {
                int bytesRead = localRecorder.read(
                        workBuffer,
                        0,
                        requestedChunkBytes,
                        AudioRecord.READ_BLOCKING);
                if (bytesRead > 0 && captureAllowed()) {
                    levelMeter.record(workBuffer, bytesRead, android.os.SystemClock.elapsedRealtime());
                    packetizer.push(workBuffer, 0, bytesRead);
                    listener.onFrames(startGeneration, bytesRead / bytesPerFrame);
                } else if (bytesRead < 0 && running.get()) {
                        listener.onFailed(startGeneration, PROBLEM_READ);
                    break;
                }
            }
        } catch (IOException networkFailure) {
            listener.onFailed(startGeneration, PROBLEM_NETWORK);
        } catch (SecurityException denied) {
            listener.onFailed(startGeneration, PROBLEM_PERMISSION);
        } catch (IllegalArgumentException unsupported) {
            listener.onFailed(startGeneration, PROBLEM_UNSUPPORTED);
        } catch (IllegalStateException startFailure) {
            listener.onFailed(startGeneration, PROBLEM_START);
        } finally {
            running.set(false);
            if (routeGuard != null) routeGuard.revoke();
            if (localSender != null) {
                localSender.stop();
            }
            if (localRecorder != null) {
                try {
                    if (localRecorder.getRecordingState() == AudioRecord.RECORDSTATE_RECORDING) {
                        localRecorder.stop();
                    }
                } catch (IllegalStateException ignored) {
                    // Release remains mandatory after an asynchronous device failure.
                }
                localRecorder.release();
            }
            long stoppedGeneration;
            synchronized (this) {
                // Capture the completed worker's token before publishing that
                // the slot is free. A new start may update completionGeneration
                // as soon as worker becomes null; its token must never be used
                // by this old worker's delayed completion callback.
                stoppedGeneration = completionGeneration.get();
                recorder = null;
                worker = null;
                if (senderWorker == localSender) {
                    senderWorker = null;
                    packetizer = null;
                    packetQueue = null;
                    endpoint = null;
                }
                activeGeneration = 0;
            }
            // An explicit Stop still needs its completion when guard revocation
            // concurrently produces a media failure. The controller accepts
            // this only for the matching STOPPING token; ordinary FAILED state
            // and its diagnostic remain intact.
            listener.onStopped(stoppedGeneration);
        }
    }

    synchronized TransportMetrics transportMetrics() {
        NativeLanPcmPacketizer currentPacketizer = packetizer;
        NativeLanPacketQueue currentQueue = packetQueue;
        NativeLanUdpEndpoint currentEndpoint = endpoint;
        if (currentPacketizer == null || currentQueue == null || currentEndpoint == null) {
            return TransportMetrics.EMPTY;
        }
        NativeLanPcmPacketizer.Stats packetizerStats = currentPacketizer.stats();
        NativeLanPacketQueue.Stats queueStats = currentQueue.stats();
        NativeLanUdpEndpoint.Metrics endpointMetrics = currentEndpoint.metrics();
        return new TransportMetrics(
                packetizerStats.emittedPackets,
                endpointMetrics.packetsSent,
                endpointMetrics.datagramsSent,
                queueStats.fullPacketDrops + queueStats.fullByteDrops,
                packetizerStats.bufferedBytes);
    }

    static final class TransportMetrics {
        static final TransportMetrics EMPTY = new TransportMetrics(0, 0, 0, 0, 0);

        final long packetsEmitted;
        final long packetsSent;
        final long datagramsSent;
        final long packetsDropped;
        final int bufferedBytes;

        private TransportMetrics(
                long packetsEmitted,
                long packetsSent,
                long datagramsSent,
                long packetsDropped,
                int bufferedBytes) {
            this.packetsEmitted = packetsEmitted;
            this.packetsSent = packetsSent;
            this.datagramsSent = datagramsSent;
            this.packetsDropped = packetsDropped;
            this.bufferedBytes = bufferedBytes;
        }
    }

    private void onMediaFailure(
            long generation,
            AtomicBoolean mediaFailed,
            String problemCode) {
        AudioRecord current;
        synchronized (this) {
            if (activeGeneration != generation || worker == null) {
                return;
            }
            mediaFailed.set(true);
            running.set(false);
            // Bind cleanup to the recorder whose generation was checked. A
            // delayed sender failure must not stop a newly installed recorder.
            current = recorder;
        }
        if (current != null) {
            try {
                current.stop();
            } catch (IllegalStateException ignored) {
                // The capture worker still owns release.
            }
        }
        listener.onFailed(generation, problemCode);
    }
}
