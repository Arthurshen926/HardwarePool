package dev.capyio.android;

import android.content.Context;
import android.hardware.display.DisplayManager;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.util.DisplayMetrics;
import android.view.Display;
import android.view.Surface;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** Physical receiver capabilities. Refresh and codec support are tied to one oriented mode. */
final class OfficeDisplayMode {
    static JSONObject inventory(Context context) throws JSONException {
        DisplayManager dm = context.getSystemService(DisplayManager.class);
        Display display = dm == null ? null : dm.getDisplay(Display.DEFAULT_DISPLAY);
        JSONArray modes = new JSONArray();
        JSONObject result = new JSONObject().put("modes", modes);
        if (display == null) return result;
        boolean transpose = display.getRotation() == Surface.ROTATION_90
                || display.getRotation() == Surface.ROTATION_270;
        DisplayMetrics metrics = new DisplayMetrics();
        display.getRealMetrics(metrics);
        result.put("scalePercent", Math.max(100, Math.min(300,
                Math.round(metrics.densityDpi * 100f / DisplayMetrics.DENSITY_DEFAULT))));
        Display.Mode current = display.getMode();
        MediaCodecInfo[] codecs = new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos();
        for (Display.Mode mode : display.getSupportedModes()) {
            int width = transpose ? mode.getPhysicalHeight() : mode.getPhysicalWidth();
            int height = transpose ? mode.getPhysicalWidth() : mode.getPhysicalHeight();
            int rate = Math.round(mode.getRefreshRate() * 1000);
            if (rate < 60_000 || rate > 120_000) continue;
            for (String mime : new String[]{MediaFormat.MIMETYPE_VIDEO_HEVC, MediaFormat.MIMETYPE_VIDEO_AVC}) {
                for (boolean rotated : new boolean[]{false, true}) {
                    int w = rotated ? height : width, h = rotated ? width : height;
                    MediaCodecInfo codec = decoder(codecs, mime, w, h, rate, false);
                    if (codec == null) continue;
                    modes.put(new JSONObject().put("width", w).put("height", h)
                            .put("refreshMillihertz", rate).put("mime", mime)
                            .put("chroma444", decoder(codecs, mime, w, h, rate, true) != null)
                            .put("current", mode.getModeId() == current.getModeId()).put("oriented", !rotated));
                }
            }
        }
        return result;
    }

    static MediaCodecInfo decoder(MediaCodecInfo[] codecs, String mime, int width, int height,
            int rate, boolean chroma444) {
        for (MediaCodecInfo info : codecs) {
            if (info.isEncoder() || !info.isHardwareAccelerated() || info.isAlias()) continue;
            for (String type : info.getSupportedTypes()) {
                if (!mime.equalsIgnoreCase(type)) continue;
                MediaCodecInfo.CodecCapabilities caps = info.getCapabilitiesForType(type);
                MediaFormat format = MediaFormat.createVideoFormat(type, width, height);
                format.setFloat(MediaFormat.KEY_FRAME_RATE, rate / 1000f);
                if (chroma444) {
                    // Android exposes a standard AVC High 4:4:4 profile. An HEVC Main
                    // profile alone does not prove support for a range-extensions bitstream.
                    if (!type.equalsIgnoreCase(MediaFormat.MIMETYPE_VIDEO_AVC)) continue;
                    format.setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileHigh444);
                }
                if (caps.isFormatSupported(format)) return info;
            }
        }
        return null;
    }
    private OfficeDisplayMode() {}
}
