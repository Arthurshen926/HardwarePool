package dev.capyio.android;

public final class AndroidAudioPeerContractTest {
    public static void main(String[] args) {
        MicWarmup warmup = new MicWarmup();
        byte[] silence = new byte[960];
        for (int i = 1; i < 12; i++) assert warmup.observe(silence, 960, i * 10, false) == MicWarmup.Action.WAIT;
        assert warmup.observe(silence, 960, 120, false) == MicWarmup.Action.REOPEN;
        assert warmup.observe(silence, 960, 350, false) == MicWarmup.Action.READY;
        assert new MicWarmup().observe(silence, 0, 350, false) == MicWarmup.Action.NO_DATA;
        assert new MicWarmup().observe(silence, 960, 5, true) == MicWarmup.Action.SILENCED;
        silence[17] = 1;
        assert new MicWarmup().observe(silence, 960, 5, false) == MicWarmup.Action.READY;
        for (String host : new String[] {"10.0.0.1", "172.16.0.1", "172.31.255.254", "192.168.1.2", "100.64.0.1", "100.127.255.254"}) {
            assert new AndroidAudioPeer(host, 1, 65535).host().equals(host);
        }
        for (String host : new String[] {"8.8.8.8", "127.0.0.1", "0.0.0.0", "255.255.255.255", "224.1.2.3", "100.63.0.1", "100.128.0.1", "172.32.0.1", "192.168.001.1", "192.168.1.256", "localhost", "192.168.1.1:1", " 10.0.0.1", "10.0.0.1\n", "::1", ""}) {
            rejects(() -> new AndroidAudioPeer(host, 40010, 40011));
        }
        rejects(() -> new AndroidAudioPeer(null, 1, 2));
        for (int port : new int[] {-1, 0, 65536}) {
            rejects(() -> new AndroidAudioPeer("10.0.0.1", port, 2));
            rejects(() -> new AndroidAudioPeer("10.0.0.1", 1, port));
        }
        assert AndroidAudioPeer.savedSettingsJson("speaker", null).equals(
                "{\"schemaVersion\":1,\"direction\":\"speaker\",\"savedPeer\":null}");
        assert AndroidAudioPeer.savedSettingsJson("microphone", new AndroidAudioPeer("10.0.0.1", 1, 65535)).equals(
                "{\"schemaVersion\":1,\"direction\":\"microphone\",\"savedPeer\":{\"host\":\"10.0.0.1\",\"localPort\":1,\"peerPort\":65535}}");
        rejects(() -> AndroidAudioPeer.savedSettingsJson("camera", null));
        rejects(() -> AndroidAudioPeer.savedSettingsJson(null, null));
        System.out.println("Android audio peer contract: PASS (33 cases)");
    }
    private static void rejects(Runnable action) {
        try { action.run(); } catch (IllegalArgumentException expected) { return; }
        throw new AssertionError("Unsafe endpoint accepted");
    }
}
