package dev.capyio.android.input;

import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.util.Arrays;

/** Authenticated local protocol. A lane has exactly one owner until neutral release. */
public final class AgentProtocol {
    public static final int WATCHDOG_MS = 3_000;
    private AgentProtocol() {}
    public static int handshake(int peerUid, int appUid, DataInputStream in, DataOutputStream out)
        throws IOException {
        if (appUid < 10000 || peerUid != appUid || in.readInt() != 0x43494131)
            throw new IOException("invalid input peer");
        int lane = in.readUnsignedByte();
        if (lane > 2)
            throw new IOException("invalid lane");
        byte[] nonce = new byte[32];
        in.readFully(nonce);
        out.write(nonce);
        out.flush();
        Arrays.fill(nonce, (byte) 0);
        return lane;
    }
    public interface Sink {
        void apply(int tag, int x, int y) throws Exception;
        void neutral() throws Exception;
    }
    public static void run(int lane, DataInputStream in, DataOutputStream out, Sink sink) throws Exception {
        try {
            while (true) {
                int tag = in.readUnsignedByte(), x = in.readUnsignedShort(), y = in.readUnsignedShort();
                if (tag == 0 || tag == 1 || tag == 7 && lane == 1) {
                    if ((x | y) != 0)
                        throw new IOException("invalid control event");
                    if (tag != 0)
                        sink.neutral();
                } else if (lane == 1 && (tag == 2 || tag == 3 || tag == 5 || tag == 4 && x < 5 && y < 2)
                    || lane == 2 && tag == 6 && x < 384 && (x & 255) > 0 && (x & 255) < 128 && y < 2) {
                    sink.apply(tag, x, y);
                } else
                    throw new IOException("invalid input frame");
                out.write(1);
                out.flush();
            }
        } finally {
            sink.neutral();
        }
    }
}
