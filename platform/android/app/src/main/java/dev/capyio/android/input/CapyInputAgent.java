package dev.capyio.android.input;

import android.content.Context;
import android.content.pm.PackageManager;
import android.graphics.Point;
import android.hardware.display.DisplayManager;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Looper;
import android.os.Process;
import android.os.SystemClock;
import android.view.Display;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.lang.reflect.Method;
import java.util.concurrent.Semaphore;
import java.util.concurrent.atomic.AtomicBoolean;

/** Interactive shell entry point. The socket accepts only the installed application's OS UID. */
public final class CapyInputAgent {
    private final Object manager;
    private final Method inject;
    private final Display display;
    private final int uid;
    private final AtomicBoolean[] occupied = {new AtomicBoolean(), new AtomicBoolean(), new AtomicBoolean()};

    // Only the shell entry point probes these version-dependent methods. Lookup failure prevents publication.
    @android.annotation.SuppressLint("PrivateApi")
    private CapyInputAgent(Context system) throws Exception {
        uid = system.getPackageManager().getApplicationInfo("dev.capyio.android", 0).uid;
        display = system.getSystemService(DisplayManager.class).getDisplay(Display.DEFAULT_DISPLAY);
        Class<?> input;
        try {
            input = Class.forName("android.hardware.input.InputManagerGlobal");
        } catch (ClassNotFoundException older) {
            input = Class.forName("android.hardware.input.InputManager");
        }
        manager = input.getMethod("getInstance").invoke(null);
        inject = input.getMethod("injectInputEvent", InputEvent.class, int.class);
    }
    @android.annotation.SuppressLint("PrivateApi")
    public static void main(String[] args) throws Exception {
        if (Process.myUid() != 2000 || args.length != 0)
            throw new SecurityException("interactive shell required");
        if (Looper.myLooper() == null)
            Looper.prepareMainLooper();
        Class<?> activity = Class.forName("android.app.ActivityThread");
        Object thread = activity.getMethod("systemMain").invoke(null);
        CapyInputAgent agent =
            new CapyInputAgent((Context) activity.getMethod("getSystemContext").invoke(thread));
        agent.serve();
    }
    private void serve() throws IOException {
        Semaphore slots = new Semaphore(4);
        try (LocalServerSocket listener = new LocalServerSocket("dev.capyio.android.input.v1")) {
            while (true) {
                LocalSocket socket = listener.accept();
                if (socket.getPeerCredentials().getUid() != uid || !slots.tryAcquire()) {
                    socket.close();
                    continue;
                }
                new Thread(() -> {
                    try (LocalSocket client = socket) {
                        client.setSoTimeout(AgentProtocol.WATCHDOG_MS);
                        DataInputStream in = new DataInputStream(client.getInputStream());
                        DataOutputStream out = new DataOutputStream(client.getOutputStream());
                        int lane =
                            AgentProtocol.handshake(client.getPeerCredentials().getUid(), uid, in, out);
                        if (lane == 0 || !occupied[lane].compareAndSet(false, true))
                            return;
                        try {
                            AgentProtocol.run(lane, in, out, new Sink());
                        } finally {
                            occupied[lane].set(false);
                        }
                    } catch (Exception ended) { /* Disconnect and rejected input end this lease. */
                    } finally {
                        slots.release();
                    }
                }, "capyio-input-lane").start();
            }
        }
    }
    private void submit(InputEvent e) throws Exception {
        if (!Boolean.TRUE.equals(inject.invoke(manager, e, 2)))
            throw new IOException("input projection rejected");
    }
    private final class Sink implements AgentProtocol.Sink {
        private final long[] downSince = new long[384];
        private final int[] mapped = new int[384];
        private float x, y;
        private int buttons;
        private long mouseDown;
        private final Point bounds = new Point();

        @Override
        public void apply(int tag, int a, int b) throws Exception {
            if (tag == 6) {
                key(a, b != 0);
                return;
            }
            display.getRealSize(bounds);
            if (tag == 2) {
                x = a * (bounds.x - 1) / 65535f;
                y = b * (bounds.y - 1) / 65535f;
            }
            if (tag == 3) {
                x = Math.max(0, Math.min(bounds.x - 1, x + (short) a));
                y = Math.max(0, Math.min(bounds.y - 1, y + (short) b));
            }
            if (tag == 4) {
                if (a == 3) {
                    navigationBack(b != 0);
                    return;
                }
                int bit = 1 << a;
                if (((buttons & bit) != 0) == (b != 0))
                    return;
                int previous = buttons;
                buttons = b == 0 ? buttons & ~bit : buttons | bit;
                if (previous == 0) {
                    mouseDown = SystemClock.uptimeMillis();
                    motion(MotionEvent.ACTION_DOWN, 0, 0, 0);
                }
                motion(
                    b == 0 ? MotionEvent.ACTION_BUTTON_RELEASE : MotionEvent.ACTION_BUTTON_PRESS, 0, 0, bit);
                if (buttons == 0)
                    motion(MotionEvent.ACTION_UP, 0, 0, 0);
            } else if (tag == 5) {
                motion(MotionEvent.ACTION_SCROLL, (short) a / 120f, (short) b / 120f, 0);
            } else
                motion(buttons == 0 ? MotionEvent.ACTION_HOVER_MOVE : MotionEvent.ACTION_MOVE, 0, 0, 0);
        }
        private void motion(int action, float h, float v, int changed) throws Exception {
            MotionEvent.PointerProperties p = new MotionEvent.PointerProperties();
            p.id = 0;
            p.toolType = MotionEvent.TOOL_TYPE_MOUSE;
            MotionEvent.PointerCoords c = new MotionEvent.PointerCoords();
            c.x = x;
            c.y = y;
            c.pressure = buttons == 0 ? 0 : 1;
            c.setAxisValue(MotionEvent.AXIS_HSCROLL, h);
            c.setAxisValue(MotionEvent.AXIS_VSCROLL, v);
            long now = SystemClock.uptimeMillis();
            MotionEvent event =
                MotionEvent.obtain(buttons == 0 && action != MotionEvent.ACTION_UP ? now : mouseDown, now,
                    action, 1, new MotionEvent.PointerProperties[] {p}, new MotionEvent.PointerCoords[] {c},
                    0, buttons, 1, 1, 0, 0, InputDevice.SOURCE_MOUSE, 0);
            try {
                if (changed != 0)
                    MotionEvent.class.getMethod("setActionButton", int.class).invoke(event, changed);
                submit(event);
            } finally {
                event.recycle();
            }
        }
        private void navigationBack(boolean down) throws Exception {
            key(0, down);
        }
        private void key(int scan, boolean down) throws Exception {
            boolean repeat = downSince[scan] != 0;
            if (!down && !repeat)
                return;
            int code = repeat ? mapped[scan] : AndroidKeys.code(scan);
            if (scan == 347 || scan == 348)
                code = KeyEvent.KEYCODE_HOME;
            if (!repeat && scan == 15 && (downSince[56] != 0 || downSince[312] != 0))
                code = KeyEvent.KEYCODE_APP_SWITCH;
            if (code == KeyEvent.KEYCODE_UNKNOWN)
                return;
            long now = SystemClock.uptimeMillis();
            if (down && !repeat) {
                downSince[scan] = now;
                mapped[scan] = code;
            }
            int meta = 0;
            if (downSince[42] != 0 || downSince[54] != 0)
                meta |= KeyEvent.META_SHIFT_ON;
            if (downSince[29] != 0 || downSince[285] != 0)
                meta |= KeyEvent.META_CTRL_ON;
            if (downSince[56] != 0 || downSince[312] != 0)
                meta |= KeyEvent.META_ALT_ON;
            submit(new KeyEvent(downSince[scan], now, down ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP, code,
                down && repeat ? 1 : 0, meta, KeyCharacterMap.VIRTUAL_KEYBOARD, scan, 0,
                InputDevice.SOURCE_KEYBOARD));
            if (!down) {
                downSince[scan] = 0;
                mapped[scan] = 0;
            }
        }
        @Override
        public void neutral() throws Exception {
            Exception failure = null;
            for (int k = 0; k < downSince.length; k++)
                if (downSince[k] != 0)
                    try {
                        key(k, false);
                    } catch (Exception e) {
                        failure = e;
                    }
            if (buttons != 0) {
                buttons = 0;
                motion(MotionEvent.ACTION_CANCEL, 0, 0, 0);
            }
            if (failure != null)
                throw failure;
        }
    }
}
