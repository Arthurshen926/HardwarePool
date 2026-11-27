package dev.capyio.android;

import java.util.UUID;

/** Display request validation shared by the foreground Activity and its bridge. */
final class AndroidDisplayUseModule {
    static boolean valid(String peer, int width, int height, int rate) {
        if (peer == null) return false;
        try {
            UUID id = UUID.fromString(peer);
            if (!id.toString().equals(peer) || (id.getLeastSignificantBits() | id.getMostSignificantBits()) == 0) return false;
        } catch (IllegalArgumentException e) { return false; }
        return (width == 0 && height == 0 && rate == 0) ||
                (Math.min(width,height) >= 2 && Math.min(width,height) <= 2160 && Math.max(width,height) <= 4096 &&
                rate >= 60000 && rate <= 120000);
    }
    private AndroidDisplayUseModule() {}
}
