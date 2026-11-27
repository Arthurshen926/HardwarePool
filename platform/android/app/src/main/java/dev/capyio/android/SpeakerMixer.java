package dev.capyio.android;

import android.media.AudioTrack;
import android.os.SystemClock;

import dev.capyio.android.lan.NativeLanPacketCodec;
import dev.capyio.android.lan.NativeLanPacketQueue;
import dev.capyio.android.lan.NativeLanPacketReassembler;
import dev.capyio.android.lan.NativeLanReceiverWorker;
import dev.capyio.android.lan.NativeLanRouteGuard;
import dev.capyio.android.lan.NativeLanSpeakerSessionConfig;
import dev.capyio.android.lan.NativeLanUdpEndpoint;

import java.io.IOException;
import java.net.DatagramSocket;
import java.util.Arrays;

/** One AudioTrack writer per speaker. Route workers only own authenticated input queues. */
final class SpeakerMixer {
    private static native int attach(boolean overlay);
    private static native void detach(int slot);
    private static native boolean push(int slot, long first, long arrivalUs, byte[] pcm);
    private static native long levels(int slot, float gain, boolean muted, int bearer);
    private static native long played(int slot);
    private static native void render(float[] stereo);

    static final class Input {
        final NativeLanRouteGuard guard;
        final NativeLanPacketQueue queue;
        final NativeLanReceiverWorker receiver;
        final boolean overlay;
        final CdpAudioSocket carrier;
        volatile boolean running;
        volatile boolean failed;
        volatile boolean delivered;
        volatile float gain = 1f;
        volatile boolean muted;
        volatile long meters;
        Input(NativeLanSpeakerSessionConfig config, NativeLanRouteGuard guard,
                DatagramSocket socket) throws IOException {
            this.guard = guard;
            this.carrier = (CdpAudioSocket) socket;
            byte[] ip = config.peerAddress.getAddress().getAddress();
            overlay = ip.length == 4 && ip[0] == 100 && (ip[1] & 0xc0) == 64;
            queue = new NativeLanPacketQueue(config.binding, 64, 256 * 1024);
            NativeLanUdpEndpoint endpoint = new NativeLanUdpEndpoint(socket, config.peerAddress, config.binding, 50);
            receiver = new NativeLanReceiverWorker(endpoint, new NativeLanPacketReassembler(config.binding, 24, 8192),
                    queue, problem -> failed = true);
        }
        boolean live() { return running && !failed && guard.isLive(); }
    }

    private volatile Input[] inputs = new Input[0];
    private volatile Thread worker;

    synchronized Input prepare(NativeLanSpeakerSessionConfig config, NativeLanRouteGuard guard,
            DatagramSocket socket) throws IOException {
        if (inputs.length >= 8) throw new IOException("speaker mixer is full");
        Input input = new Input(config, guard, socket);
        Input[] next = Arrays.copyOf(inputs, inputs.length + 1);
        next[inputs.length] = input;
        inputs = next;
        return input;
    }
    synchronized void remove(Input input) {
        input.guard.revoke();
        inputs = Arrays.stream(inputs).filter(other -> other != input).toArray(Input[]::new);
        input.receiver.stop();
    }
    boolean prepared() { return inputs.length != 0; }

    SpeakerSinkAdapter.TransportMetrics metrics() {
        long received = 0, wrongPeer = 0, malformed = 0, completed = 0, evicted = 0, dropped = 0, full = 0;
        for (Input input : inputs) {
            NativeLanReceiverWorker.Stats s = input.receiver.stats();
            received += s.datagramsReceived;
            wrongPeer += s.wrongPeerDatagrams;
            malformed += s.malformedDatagrams;
            completed += s.completedPackets;
            evicted += s.partialEvictions;
            dropped += s.fullPacketDrops;
            full += s.fullByteDrops;
        }
        return new SpeakerSinkAdapter.TransportMetrics(received, wrongPeer, malformed, completed, evicted, dropped, full);
    }

    synchronized void start(AudioTrack track, long generation, AudioPlatformAdapter.Listener listener) {
        if (worker != null) throw new IllegalStateException("speaker writer already active");
        worker = new Thread(() -> {
            try {
                write(track, generation, listener);
            } catch (RuntimeException | InterruptedException error) {
                if (worker == Thread.currentThread()) listener.onFailed(generation, SpeakerSinkAdapter.PROBLEM_START);
            }
        }, "capyio-speaker-mixer");
        worker.start();
    }
    synchronized void stop() {
        Thread old = worker;
        worker = null;
        if (old != null && old != Thread.currentThread()) {
            old.interrupt();
            try {
                old.join(2000);
            } catch (InterruptedException ex) {
                Thread.currentThread().interrupt();
            }
        }
    }
    private void write(AudioTrack track, long generation, AudioPlatformAdapter.Listener listener)
            throws InterruptedException {
        // Packet queues and AudioTrack writes run on a worker. The native render callback only
        // sees preallocated PCM and atomic controls.
        Input[] bound = new Input[8];
        float[] block = new float[480];
        short[] pcm = new short[480];
        long[] previousCount = new long[8];

        while (worker == Thread.currentThread()) {
            Input[] snapshot = inputs;
            for (int i = 0; i < bound.length; i++) {
                if (bound[i] != null && !bound[i].live()) { detach(i); bound[i] = null; }
            }
            for (Input input : snapshot) {
                if (!input.live()) continue;
                int slot = 0;
                while (slot < bound.length && bound[slot] != input) slot++;
                if (slot == bound.length) {
                    slot = attach(input.overlay);
                    if (slot < 0) { input.failed = true; continue; }
                    bound[slot] = input;
                    previousCount[slot] = 0;
                }
                for (int n = 0; n < 8; n++) {
                    NativeLanPacketCodec.Packet packet = input.queue.poll(0);
                    if (packet == null) break;
                    if (packet.sampleCount > 960 || packet.payloadLength() != packet.sampleCount * 4) continue;
                    // Measure arrival before queueing so draining a batch doesn't bunch up its clock.
                    // The native ring tracks source-frame fill and AudioTrack writes pace rendering.
                    long arrivalUs = packet.arrivalMicros == 0 ? System.nanoTime() / 1000L : packet.arrivalMicros;
                    push(slot, packet.firstSampleIndex, arrivalUs, packet.payloadCopy());
                }
                input.meters = levels(slot, input.gain, input.muted, input.carrier.bearer);
            }
            render(block);
            for (int i = 0; i < block.length; i++) {
                pcm[i] = (short) Math.max(-32768, Math.min(32767, Math.round(block[i] * 32768f)));
            }
            int offset = 0;
            while (offset < block.length && worker == Thread.currentThread()) {
                boolean allowed = true;
                for (Input input : bound) if (input != null && !input.live()) allowed = false;
                if (!allowed) break;
                int written = track.write(pcm, offset, block.length - offset, AudioTrack.WRITE_NON_BLOCKING);
                if (written < 0) throw new IllegalStateException("speaker write failed");
                offset += written;
                if (written == 0) SystemClock.sleep(1);
            }
            if (offset == block.length) {
                for (int i = 0; i < bound.length; i++) {
                    if (bound[i] == null) continue;
                    long count = played(i);
                    if (count > previousCount[i] && bound[i].live()) {
                        bound[i].delivered = true;
                        listener.onFrames(generation, count - previousCount[i]);
                    }
                    previousCount[i] = count;
                }
            }
        }
    }
}
