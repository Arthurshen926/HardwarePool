package dev.capyio.android;

import io.capyio.camera.lab.CdpMedia;
import java.io.IOException;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetSocketAddress;
import java.util.Arrays;

/** The audio adapter exchanges one bound CPYA fragment at a time on its worker thread. */
final class CdpAudioSocket extends DatagramSocket {
    private final String stream;
    private final InetSocketAddress peer;
    volatile int bearer = 1;
    private static final byte[] EMPTY = new byte[0];

    CdpAudioSocket(InetSocketAddress local, InetSocketAddress peer, String stream) throws IOException {
        super(local);
        this.stream = stream;
        // CDP owns the connected carrier. This socket reserves the negotiated local port.
        this.peer = peer;
    }

    @Override public void send(DatagramPacket packet) throws IOException {
        if (packet.getLength() > 1200) throw new IOException("oversize audio fragment");
        byte[] fragment = Arrays.copyOfRange(packet.getData(), packet.getOffset(),
                packet.getOffset() + packet.getLength());
        CdpMedia.transform(stream, CdpMedia.AUDIO_SEND, fragment);
    }

    @Override public void receive(DatagramPacket packet) throws IOException {
        byte[] unit = CdpMedia.transform(stream, CdpMedia.AUDIO_RECEIVE_WITH_BEARER, EMPTY);
        if (unit.length == 0) throw new java.net.SocketTimeoutException();
        if (unit.length - 1 > packet.getLength()) throw new IOException("audio buffer too small");
        bearer = unit[0];
        System.arraycopy(unit, 1, packet.getData(), packet.getOffset(), unit.length - 1);
        packet.setLength(unit.length - 1);
        packet.setSocketAddress(peer);
    }
}
