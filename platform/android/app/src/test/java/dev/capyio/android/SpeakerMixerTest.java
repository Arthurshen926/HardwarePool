package dev.capyio.android;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import dev.capyio.android.lan.NativeLanRouteBinding;
import dev.capyio.android.lan.NativeLanRouteGuard;
import dev.capyio.android.lan.NativeLanSpeakerSessionConfig;
import java.net.InetSocketAddress;
import java.util.UUID;
import org.junit.Test;

public final class SpeakerMixerTest {
    @Test public void preparesInputWithTwentyFourReassemblySlots() throws Exception {
        NativeLanSpeakerSessionConfig config = new NativeLanSpeakerSessionConfig(
                "127.0.0.1", 43190, 43191, UUID.randomUUID(), UUID.randomUUID(), UUID.randomUUID(), 1);
        long now = System.currentTimeMillis();
        NativeLanRouteGuard guard = new NativeLanRouteGuard(new NativeLanRouteBinding(
                config.binding.sessionId, config.binding.routeId, config.binding.streamId,
                config.binding.streamEpoch, now + 60_000, now));
        SpeakerMixer mixer = new SpeakerMixer();
        try (CdpAudioSocket socket = new CdpAudioSocket(
                new InetSocketAddress("127.0.0.1", 0), config.peerAddress,
                config.binding.streamId.toString())) {
            SpeakerMixer.Input input = mixer.prepare(config, guard, socket);
            assertTrue(mixer.prepared());
            assertFalse(input.failed);
            mixer.remove(input);
            assertFalse(mixer.prepared());
            assertFalse(guard.isLive());
        }
    }
}
