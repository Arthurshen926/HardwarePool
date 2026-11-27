package dev.capyio.android.input;

import android.accessibilityservice.AccessibilityService;
import android.accessibilityservice.GestureDescription;
import android.accessibilityservice.InputMethod;
import android.os.Build;
import android.app.KeyguardManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.InputDevice;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.WindowManager;
import android.view.accessibility.AccessibilityEvent;
import android.provider.Settings;
import dev.capyio.android.BuildConfig;
import java.io.IOException;
import java.util.concurrent.FutureTask;

public final class CapyAccessibilityKvmService extends AccessibilityService {
    public static final String ACTION_STATE_CHANGED = "dev.capyio.android.KVM_STATE_CHANGED";
    private static volatile boolean serviceBound;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final KvmKeyboard keys = new KvmKeyboard();
    private final KvmGestures gestures = new KvmGestures(this::dispatchStroke);
    private final Runnable longPress = gestures::hold;
    private CursorOverlayView cursor;
    private final Runnable hide = () -> { if (cursor != null) cursor.setVisibility(View.INVISIBLE); };
    private KvmLaneServer server;
    private GestureDescription.StrokeDescription previous;
    private final KeyCharacterMap characters = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD);
    private float x, y;
    private boolean inside;
    private int buttons;

    public static boolean isServiceEnabled(Context context) {
        ComponentName name = new ComponentName(context, CapyAccessibilityKvmService.class);
        String enabled = Settings.Secure.getString(
                context.getContentResolver(), Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES);
        if (enabled == null) return false;
        for (String service : enabled.split(":")) {
            if (name.equals(ComponentName.unflattenFromString(service))) return true;
        }
        return false;
    }

    public static boolean isServiceBound() { return serviceBound; }

    public static String serviceState(Context context) {
        if (!isServiceEnabled(context)) return "disabled";
        return isServiceBound() ? "ready" : "unbound";
    }

    private void updateBound(boolean bound) {
        if (serviceBound == bound) return;
        serviceBound = bound;
        sendBroadcast(new Intent(ACTION_STATE_CHANGED).setPackage(getPackageName()));
    }

    @Override protected void onServiceConnected() {
        super.onServiceConnected();
        if (Build.VERSION.SDK_INT < 33 || server != null) return;
        try {
            WindowManager.LayoutParams layout = new WindowManager.LayoutParams(-1, -1,
                WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE | WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
                    | WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN | WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
                PixelFormat.TRANSLUCENT);
            layout.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
            layout.setFitInsetsTypes(0);
            cursor = new CursorOverlayView(this);
            getSystemService(WindowManager.class).addView(cursor, layout);
            server = new KvmLaneServer(this::laneSink);
            server.start();
            updateBound(true);
        } catch (IOException | RuntimeException failure) {
            Log.e("CapyKvm", "Accessibility endpoint unavailable", failure);
            stopEndpoint();
        }
    }
    private AgentProtocol.Sink laneSink(KvmLaneServer binding, int lane) {
        return new AgentProtocol.Sink() {
            // One outstanding main-thread call per lane. The ACK follows application.
            private void invoke(boolean cleanup, Runnable operation) throws Exception {
                FutureTask<Void> task = new FutureTask<>(() -> {
                    if (server != binding) throw new IOException("binding ended");
                    operation.run();
                    return null;
                });
                main.post(task);
                try {
                    if (cleanup) task.get();
                    else task.get(600, java.util.concurrent.TimeUnit.MILLISECONDS);
                } finally {
                    task.cancel(false);
                }
            }
            public void apply(int tag, int a, int b) throws Exception {
                invoke(false, () -> {
                    if (getSystemService(KeyguardManager.class).isDeviceLocked())
                        throw new IllegalStateException("device locked");
                    if (lane == 1) pointer(tag, a, b);
                    else key(a, b != 0);
                });
            }
            public void neutral() throws Exception {
                invoke(true, () -> {
                    keys.reset();
                    if (lane == 1) resetPointer();
                });
            }
        };
    }
    private void pointer(int tag, int a, int b) {
        if (Build.VERSION.SDK_INT < 33) return;
        Rect bounds = getSystemService(WindowManager.class).getMaximumWindowMetrics().getBounds();
        int width = bounds.width(), height = bounds.height();
        if (tag == 2 || tag == 3) {
            if (tag == 2) {
                x = a / 65535f * (width - 1);
                y = b / 65535f * (height - 1);
                if (BuildConfig.DEBUG) Log.d("CapyKvm", "Applied pointer entry");
            } else {
                x = KvmGestures.clamp(x + (short)a, 0, width - 1);
                y = KvmGestures.clamp(y + (short)b, 0, height - 1);
            }
            inside = true;
            gestures.move(x, y);
            cursor.move(x, y);
            main.removeCallbacks(hide);
            main.postDelayed(hide, 5000);
        } else if (inside && tag == 4) {
            int bit = 1 << a;
            if (((buttons & bit) != 0) == (b != 0)) return;
            buttons = b == 0 ? buttons & ~bit : buttons | bit;
            if (a == 0) {
                if (b != 0) {
                    gestures.press();
                    main.postDelayed(longPress, ViewConfiguration.getTapTimeout());
                } else {
                    main.removeCallbacks(longPress);
                    gestures.release();
                }
            } else if (b != 0) {
                if (a == 1 || a == 3) performGlobalAction(GLOBAL_ACTION_BACK);
                if (a == 2) performGlobalAction(GLOBAL_ACTION_HOME);
            }
        } else if (inside && tag == 5) {
            gestures.wheel((short)a, (short)b, width, height);
        }
    }
    private void dispatchStroke(KvmGestures.Stroke s) {
        Path path = new Path();
        path.moveTo(s.fromX(), s.fromY());
        if (s.fromX() != s.toX() || s.fromY() != s.toY()) path.lineTo(s.toX(), s.toY());
        GestureDescription.StrokeDescription stroke = s.continued()
            ? previous.continueStroke(path, 0, s.ms(), s.more())
            : new GestureDescription.StrokeDescription(path, 0, s.ms(), s.more());
        previous = s.more() ? stroke : null;
        boolean accepted = dispatchGesture(new GestureDescription.Builder().addStroke(stroke).build(),
            new GestureResultCallback() {
                @Override public void onCompleted(GestureDescription gesture) { gestures.completed(s, true); }
                @Override public void onCancelled(GestureDescription gesture) { gestures.completed(s, false); }
            }, main);
        if (!accepted) main.post(() -> gestures.completed(s, false));
    }
    private void resetPointer() {
        main.removeCallbacks(longPress);
        main.removeCallbacks(hide);
        gestures.neutral();
        inside = false;
        buttons = 0;
        hide.run();
    }
    @Override public InputMethod onCreateInputMethod() {
        if (Build.VERSION.SDK_INT < 33) throw new UnsupportedOperationException();
        Log.i("CapyKvm", "Accessibility input method created");
        return new InputMethod(this) {};
    }
    private void key(int scan, boolean down) {
        if (Build.VERSION.SDK_INT < 33) return;
        InputMethod method = getInputMethod();
        InputMethod.AccessibilityInputConnection ic = method == null ? null : method.getCurrentInputConnection();
        switch (keys.transition(scan, down, ic != null)) {
            case BACK: performGlobalAction(GLOBAL_ACTION_BACK); return;
            case HOME: performGlobalAction(GLOBAL_ACTION_HOME); return;
            case RECENTS: performGlobalAction(GLOBAL_ACTION_RECENTS); return;
            case SELECT_ALL: ic.performContextMenuAction(android.R.id.selectAll); return;
            case COPY: ic.performContextMenuAction(android.R.id.copy); return;
            case CUT: ic.performContextMenuAction(android.R.id.cut); return;
            case PASTE: ic.performContextMenuAction(android.R.id.paste); return;
            case EDITOR_KEY: editorKey(ic, scan); return;
            default: return;
        }
    }
    private void editorKey(InputMethod.AccessibilityInputConnection ic, int scan) {
        if (Build.VERSION.SDK_INT < 33) return;
        int code = scan == 1 ? KeyEvent.KEYCODE_ESCAPE : AndroidKeys.code(scan);
        if (code == KeyEvent.KEYCODE_UNKNOWN) return;
        int meta = keys.metaState();
        if ((meta & (KeyEvent.META_ALT_ON | KeyEvent.META_CTRL_ON | KeyEvent.META_META_ON)) == 0
                && (characters.isPrintingKey(code) || code == KeyEvent.KEYCODE_SPACE)) {
            int ch = characters.get(code, meta);
            if (ch > 0 && Character.isValidCodePoint(ch) && !Character.isISOControl(ch)) {
                ic.commitText(new String(Character.toChars(ch)), 1, null);
                return;
            }
        }
        long now = SystemClock.uptimeMillis();
        KeyEvent event = new KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, meta,
            KeyCharacterMap.VIRTUAL_KEYBOARD, scan, KeyEvent.FLAG_SOFT_KEYBOARD, InputDevice.SOURCE_KEYBOARD);
        ic.sendKeyEvent(event);
        ic.sendKeyEvent(KeyEvent.changeAction(event, KeyEvent.ACTION_UP));
    }
    @Override public void onAccessibilityEvent(AccessibilityEvent event) {}
    @Override public void onInterrupt() { resetPointer(); keys.reset(); }
    private void stopEndpoint() {
        updateBound(false);
        if (server != null) { server.close(); server = null; }
        onInterrupt();
        if (cursor != null && cursor.isAttachedToWindow()) getSystemService(WindowManager.class).removeViewImmediate(cursor);
        cursor = null;
    }
    @Override public boolean onUnbind(Intent intent) { stopEndpoint(); return super.onUnbind(intent); }
    @Override public void onDestroy() { stopEndpoint(); super.onDestroy(); }
}
