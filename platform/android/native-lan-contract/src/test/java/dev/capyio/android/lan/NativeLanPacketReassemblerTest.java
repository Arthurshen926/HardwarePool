package dev.capyio.android.lan;

import java.util.UUID;

final class NativeLanPacketReassemblerTest {
    private NativeLanPacketReassemblerTest() {}

    static void verify() {
        NativeLanPacketCodec.Binding ids = new NativeLanPacketCodec.Binding(
                UUID.randomUUID(), UUID.randomUUID(), UUID.randomUUID(), 1);
        assertThat(NativeLanPacketReassembler.MAX_INFLIGHT_PACKETS == 24);
        NativeLanPacketReassembler reassembler = new NativeLanPacketReassembler(ids, 24);
        assertThat(reassembler.inflightPackets() == 0);
        NativeLanPacketReassembler speaker = new NativeLanPacketReassembler(ids, 24, 8192);
        byte[] bytes = new byte[NativeLanPacketCodec.MAX_DATAGRAM_BYTES];
        for (int sequence = 0; sequence <= 24; sequence++) {
            int size = sequence < 24 ? 8192 : 8193;
            NativeLanPacketCodec.Packet packet = new NativeLanPacketCodec.Packet(
                    ids.streamId, ids.streamEpoch, sequence, 0, sequence, 1, false, new byte[size]);
            int n = NativeLanPacketCodec.encodeFragment(ids, packet, 0, bytes);
            NativeLanPacketReassembler.Kind kind = speaker.accept(NativeLanPacketCodec.decodeFragment(bytes, n)).kind;
            assertThat(kind == (sequence < 24 ? NativeLanPacketReassembler.Kind.PENDING : NativeLanPacketReassembler.Kind.MALFORMED));
        }
        assertThat(speaker.inflightPackets() == 24);
        assertThat(speaker.stats().partialEvictions == 0);
        for (int bound : new int[] {0, 25}) {
            try {
                new NativeLanPacketReassembler(ids, bound);
                throw new AssertionError("accepted reassembly capacity " + bound);
            } catch (IllegalArgumentException expected) {
                assertThat(expected.getMessage().equals("in-flight capacity outside 1..=24"));
            }
        }
    }

    private static void assertThat(boolean condition) {
        if (!condition) throw new AssertionError("speaker reassembly budget regression");
    }
}
