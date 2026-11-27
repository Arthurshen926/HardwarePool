package io.capyio.camera.lab;

import java.io.IOException;

/** Worker-thread CDP1 operations on a native, live Route binding. */
public final class CdpMedia {
    private CdpMedia() {}
    public static final int CAMERA_SEND = 1, AUDIO_SEND = 3, AUDIO_RECEIVE = 4, AUDIO_RECEIVE_WITH_BEARER = 5, GAMEPAD_SEND = 6, MOTION_SEND = 7, CAMERA_POLL = 8, CAMERA_FINISH = 9;
    public static native byte[] transform(String stream, int operation, byte[] record) throws IOException;
}
