package dev.capyio.android;

import java.nio.ByteBuffer;

/** Texture upload data for one verified CDP1 shape. No decoded desktop pixels enter Java. */
final class OfficeCursor {
    final int kind, width, height, hotspotX, hotspotY;
    final ByteBuffer rgba;

    OfficeCursor(ByteBuffer packet) {
        kind = packet.get() & 255;
        width = packet.getShort() & 65535;
        height = packet.getShort() & 65535;
        hotspotX = packet.getShort() & 65535;
        hotspotY = packet.getShort() & 65535;
        if (width < 1 || width > 256 || height < 1 || height > 256 || hotspotX >= width || hotspotY >= height)
            throw new IllegalArgumentException("invalid cursor shape");
        rgba = ByteBuffer.allocateDirect(width * height * 4);
        if (kind == 1) {
            int pitch = (width + 7) / 8;
            int start = packet.position();
            for (int y = 0; y < height; y++) {
                for (int x = 0; x < width; x++) {
                    int i = start + y * pitch + x / 8;
                    int bit = 128 >> (x % 8);
                    rgba.put((byte)((packet.get(i) & bit) == 0 ? 0 : 255));
                    rgba.put((byte)((packet.get(i + pitch * height) & bit) == 0 ? 0 : 255));
                    rgba.put((byte)0).put((byte)255);
                }
            }
        } else {
            for (int i = 0; i < width * height; i++) {
                byte blue = packet.get(), green = packet.get(), red = packet.get(), alpha = packet.get();
                rgba.put(red).put(green).put(blue).put(alpha);
            }
        }
        rgba.flip();
    }
}
