package dev.capyio.android.input;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.view.View;

final class CursorOverlayView extends View {
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path arrow = new Path();
    private float x, y;

    CursorOverlayView(Context context) {
        super(context);
        arrow.moveTo(1, 1);
        arrow.lineTo(1, 22);
        arrow.lineTo(6, 17);
        arrow.lineTo(10, 25);
        arrow.lineTo(14, 23);
        arrow.lineTo(10, 15);
        arrow.lineTo(18, 15);
        arrow.close();
        paint.setStrokeJoin(Paint.Join.ROUND);
        paint.setStrokeWidth(2);
        setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        setVisibility(INVISIBLE);
    }
    void move(float px, float py) {
        x = px;
        y = py;
        setVisibility(VISIBLE);
        invalidate();
    }
    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        canvas.save();
        canvas.translate(x, y);
        float density = getResources().getDisplayMetrics().density;
        canvas.scale(density, density);
        paint.setStyle(Paint.Style.FILL);
        paint.setColor(Color.WHITE);
        canvas.drawPath(arrow, paint);
        paint.setStyle(Paint.Style.STROKE);
        paint.setColor(Color.BLACK);
        canvas.drawPath(arrow, paint);
        canvas.restore();
    }
}
