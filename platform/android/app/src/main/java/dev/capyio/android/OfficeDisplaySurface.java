package dev.capyio.android;

import android.content.Context;
import android.content.res.Configuration;
import android.graphics.Color;
import android.view.Gravity;
import android.view.Surface;
import android.view.View;
import android.widget.FrameLayout;

/** Hardware-decoded SurfaceTexture and a GPU cursor layer share an immersive SurfaceView. */
@android.annotation.SuppressLint("ViewConstructor")
final class OfficeDisplaySurface extends FrameLayout {
    interface Listener {
        void available(Surface surface);
        void rotated();
        void lost();
        void failed(String reason);
    }
    private final Listener listener;
    private final OfficeGpuSurface screen;
    private final View cover;
    private int videoWidth, videoHeight;

    OfficeDisplaySurface(Context context, Listener listener) {
        super(context);
        this.listener = listener;
        setBackgroundColor(Color.BLACK);
        screen = new OfficeGpuSurface(context, listener);
        addView(screen, new LayoutParams(-1,-1,Gravity.CENTER));
        cover = new View(context);
        cover.setBackgroundColor(Color.BLACK);
        addView(cover, new LayoutParams(-1,-1));
    }

    void clearPresentation() {
        cover.setVisibility(View.VISIBLE);
        screen.pointer(null,0,0,false);
    }
    void presented() { cover.setVisibility(View.INVISIBLE); }
    void setVideoSize(int width, int height) {
        videoWidth = width; videoHeight = height;
        screen.videoSize(width,height);
        requestLayout();
    }
    void pointer(OfficeCursor shape,int x,int y,boolean visible) { screen.pointer(shape,x,y,visible); }

    @Override protected void onMeasure(int widthSpec,int heightSpec) {
        if (videoWidth > 0 && videoHeight > 0) {
            float scale = Math.min((float)MeasureSpec.getSize(widthSpec)/videoWidth,
                    (float)MeasureSpec.getSize(heightSpec)/videoHeight);
            screen.getLayoutParams().width = Math.max(1,Math.round(videoWidth*scale));
            screen.getLayoutParams().height = Math.max(1,Math.round(videoHeight*scale));
        }
        super.onMeasure(widthSpec,heightSpec);
    }
    @Override protected void onConfigurationChanged(Configuration c) {
        super.onConfigurationChanged(c);
        listener.rotated();
    }
}
