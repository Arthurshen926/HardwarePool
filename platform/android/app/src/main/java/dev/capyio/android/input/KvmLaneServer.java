package dev.capyio.android.input;

import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Process;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import java.io.Closeable;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.util.concurrent.Semaphore;
import java.util.concurrent.atomic.AtomicBoolean;

/** Each binding owns its listener, worker limit and lane reservations. */
final class KvmLaneServer implements Closeable {
    interface Factory { AgentProtocol.Sink sink(KvmLaneServer owner, int lane); }
    private final Factory factory;
    private final LocalServerSocket server;
    private final Semaphore slots = new Semaphore(4);
    private final AtomicBoolean[] occupied = {null, new AtomicBoolean(), new AtomicBoolean()};
    private final java.util.Set<LocalSocket> clients = new java.util.HashSet<>();
    private volatile boolean closed;

    KvmLaneServer(Factory factory) throws IOException {
        this.factory = factory;
        server = new LocalServerSocket("dev.capyio.android.accessibility.input." + Process.myUid());
    }
    private static void daemon(String name, Runnable work) {
        Thread thread = new Thread(work, name);
        thread.setDaemon(true);
        thread.start();
    }
    void start() {
        daemon("capyio-accessibility-listener", () -> {
            try {
                while (!closed) {
                    LocalSocket client = server.accept();
                    if (!slots.tryAcquire()) {
                        client.close();
                        continue;
                    }
                    synchronized (clients) {
                        if (closed) { client.close(); slots.release(); break; }
                        clients.add(client);
                    }
                    daemon("capyio-accessibility-lane", () -> serve(client));
                }
            } catch (IOException ended) {
                if (!closed) android.util.Log.w("CapyKvm", "Local listener stopped", ended);
            }
        });
    }
    private void serve(LocalSocket socket) {
        try (LocalSocket client = socket) {
            client.setSoTimeout(AgentProtocol.WATCHDOG_MS);
            DataInputStream in = new DataInputStream(client.getInputStream());
            DataOutputStream out = new DataOutputStream(client.getOutputStream());
            int lane = AgentProtocol.handshake(client.getPeerCredentials().getUid(), Process.myUid(), in, out);
            if (closed || lane == 0 || !occupied[lane].compareAndSet(false, true)) return;
            try {
                AgentProtocol.run(lane, in, out, factory.sink(this, lane));
            } finally {
                occupied[lane].set(false);
            }
        } catch (Exception endOfLease) {
            // EOF, a watchdog timeout and rejected frames all take the same neutral path.
        } finally {
            synchronized (clients) { clients.remove(socket); }
            slots.release();
        }
    }
    @Override public void close() {
        synchronized (clients) {
            closed = true;
            for (LocalSocket client : clients) {
                try { client.shutdownInput(); } catch (IOException ignored) { /* Closing. */ }
                try { client.close(); } catch (IOException ignored) { /* Closing. */ }
            }
        }
        try { Os.shutdown(server.getFileDescriptor(), OsConstants.SHUT_RDWR); }
        catch (ErrnoException ignored) { /* May already be closed. */ }
        try { server.close(); } catch (IOException ignored) { /* Already stopping. */ }
    }
}
