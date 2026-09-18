package dev.capyio.android;

import dev.capyio.android.contract.TouchpadContactSnapshot;
import java.io.IOException;
import java.net.Socket;
import java.util.List;
import java.util.concurrent.ArrayBlockingQueue;

/** One worker owns one queue/socket; a stopped generation cannot affect its replacement. */
final class TouchpadTransportGeneration {
    final long generation;
    final ArrayBlockingQueue<List<TouchpadContactSnapshot>> frames = new ArrayBlockingQueue<>(8);
    private boolean stopping;
    private long terminalGeneration;
    private Socket socket;

    TouchpadTransportGeneration(long generation) {
        this.generation = generation;
        terminalGeneration = generation;
    }

    synchronized boolean stopping() { return stopping; }
    synchronized long terminalGeneration() { return terminalGeneration; }

    synchronized boolean attach(Socket next) throws IOException {
        if (stopping) { next.close(); return false; }
        socket = next;
        return true;
    }

    synchronized boolean stop(long expectedGeneration) {
        // The controller advances its token on Stop; an old callback must not stop a retry.
        if (expectedGeneration < generation) return false;
        terminalGeneration = Math.max(terminalGeneration, expectedGeneration);
        stopping = true;
        frames.clear();
        if (socket != null) {
            try { socket.close(); } catch (IOException ignored) { /* Peer timeout remains fail-safe. */ }
            socket = null;
        }
        return true;
    }
}
