package dev.capyio.android;

import java.io.IOException;
import java.net.Socket;
import java.util.List;

public final class TouchpadTransportGenerationContractTest {
    private static final class TrackedSocket extends Socket {
        int closes;
        @Override public void close() throws IOException { closes++; super.close(); }
    }

    public static void main(String[] args) throws Exception {
        TouchpadTransportGeneration old = new TouchpadTransportGeneration(1);
        TrackedSocket socket = new TrackedSocket();
        assert old.attach(socket);
        assert old.frames.offer(List.of());
        assert old.stop(2);
        assert old.stopping() && old.frames.isEmpty() && socket.closes == 1;
        assert old.terminalGeneration() == 2;
        assert old.stop(1) && old.terminalGeneration() == 2;
        assert socket.closes == 1;
        TrackedSocket late = new TrackedSocket();
        assert !old.attach(late) && late.closes == 1;

        TouchpadTransportGeneration retry = new TouchpadTransportGeneration(3);
        TrackedSocket fresh = new TrackedSocket();
        assert retry.attach(fresh);
        assert !retry.stop(2) && !retry.stopping() && fresh.closes == 0;
        assert retry.frames != old.frames;
        for (int i = 0; i < 8; i++) assert retry.frames.offer(List.of());
        assert !retry.frames.offer(List.of());
        assert retry.stop(4) && fresh.closes == 1 && retry.frames.isEmpty();
        System.out.println("Touchpad transport generation: stop, late attach, stale token, retry isolation and queue bound passed");
    }
}
