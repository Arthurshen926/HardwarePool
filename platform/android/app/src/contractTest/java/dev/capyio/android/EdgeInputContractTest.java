package dev.capyio.android;

import dev.capyio.android.contract.TouchpadContactSnapshot;
import dev.capyio.android.input.AgentProtocol;
import dev.capyio.android.input.AndroidKeys;
import dev.capyio.android.input.KvmGestures;
import dev.capyio.android.input.KvmKeyboard;
import android.view.KeyEvent;
import java.util.ArrayList;
import java.io.*;
import java.net.SocketTimeoutException;
import java.util.List;

public final class EdgeInputContractTest {
    private static void check(boolean ok) {
        if (!ok)
            throw new AssertionError();
    }
    private static TouchpadContactSnapshot c(int id, int x) {
        return new TouchpadContactSnapshot(id, x, 4000, 500);
    }
    private static void keyboard() {
        var k = new KvmKeyboard();
        int[] scans = {0x15b, 0x15c, 0x11d, 0x138, 0x147, 0x14f, 0x149, 0x151, 0x153, 0x148, 0x150, 0x14b, 0x14d};
        int[] codes = {KeyEvent.KEYCODE_META_LEFT, KeyEvent.KEYCODE_META_RIGHT, KeyEvent.KEYCODE_CTRL_RIGHT,
            KeyEvent.KEYCODE_ALT_RIGHT, KeyEvent.KEYCODE_MOVE_HOME, KeyEvent.KEYCODE_MOVE_END,
            KeyEvent.KEYCODE_PAGE_UP, KeyEvent.KEYCODE_PAGE_DOWN, KeyEvent.KEYCODE_FORWARD_DEL,
            KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_RIGHT};
        for (int i = 0; i < scans.length; i++) check(AndroidKeys.code(scans[i]) == codes[i]);
        for (int ctrl : new int[] {29, 285}) {
            k.transition(ctrl, true, true);
            check(k.transition(30, true, true) == KvmKeyboard.Action.SELECT_ALL);
            check(k.transition(46, true, true) == KvmKeyboard.Action.COPY);
            check(k.transition(45, true, true) == KvmKeyboard.Action.CUT);
            check(k.transition(47, true, true) == KvmKeyboard.Action.PASTE);
            k.reset();
        }
        for (int meta : new int[] {347, 348}) {
            check(k.transition(meta, true, false) == KvmKeyboard.Action.HOME);
            check(k.transition(meta, true, true) == KvmKeyboard.Action.NONE);
            k.transition(meta, false, false);
        }
        k.transition(312, true, true);
        check(k.transition(15, true, true) == KvmKeyboard.Action.RECENTS);
        check(k.transition(1, true, true) == KvmKeyboard.Action.BACK);
        k.reset();
        check(k.transition(1, true, false) == KvmKeyboard.Action.BACK);
        k.transition(1, false, false);
        check(k.transition(1, true, true) == KvmKeyboard.Action.EDITOR_KEY);
        k.transition(42, true, true);
        k.transition(54, true, true);
        k.transition(42, false, true);
        k.transition(58, true, true);
        k.transition(58, true, true);
        check(k.metaState() == (KeyEvent.META_SHIFT_ON | KeyEvent.META_CAPS_LOCK_ON));
        k.reset();
        check(k.metaState() == 0);
        check(k.transition(30, true, false) == KvmKeyboard.Action.NONE);
    }
    private static void gestures() {
        var sent = new ArrayList<KvmGestures.Stroke>();
        var g = new KvmGestures(sent::add);
        g.move(10, 10);
        g.press();
        g.move(17, 10);
        g.release();
        check(sent.size() == 1 && sent.get(0).ms() == 25 && !sent.get(0).more());
        g.completed(sent.get(0), true);
        g.press();
        g.move(25, 10);
        g.move(30, 20);
        g.move(45, 40);
        g.release();
        check(sent.size() == 2 && sent.get(1).more() && !sent.get(1).continued());
        g.completed(sent.get(1), true);
        check(sent.get(2).continued() && sent.get(2).fromX() == 25 && sent.get(2).toX() == 45);
        g.completed(sent.get(2), true);
        check(sent.get(3).continued() && !sent.get(3).more());
        g.completed(sent.get(3), true);
        g.press();
        g.hold();
        g.completed(sent.get(4), true);
        g.neutral();
        check(sent.get(5).continued() && !sent.get(5).more());
        g.completed(sent.get(5), true);
        g.wheel((short)120, (short)-120, 90, 90);
        check(sent.get(6).ms() == 80 && sent.get(6).toX() == 81 && sent.get(6).toY() == 8);
        g.press();
        g.move(70, 60);
        g.completed(sent.get(6), false);
        g.release();
        check(sent.size() == 7);
        g.press();
        g.neutral();
        g.release();
        check(sent.size() == 7);
    }
    public static void main(String[] args) throws Exception {
        keyboard();
        gestures();
        var data = new ByteArrayOutputStream();
        var out = new DataOutputStream(data);
        out.writeInt(0x43494131);
        out.write(2);
        out.write(new byte[32]);
        for (int uid : new int[] {10022, 10023}) {
            var in = new DataInputStream(new ByteArrayInputStream(data.toByteArray()));
            var response = new ByteArrayOutputStream();
            try {
                check(AgentProtocol.handshake(uid, 10022, in, new DataOutputStream(response)) == 2);
                check(uid == 10022 && response.size() == 32);
            } catch (IOException e) {
                check(uid != 10022 && response.size() == 0);
            }
        }
        for (boolean timeout : new boolean[] {false, true}) {
            var bytes = new ByteArrayInputStream(new byte[] {6, 0, 30, 0, 1});
            var stream = new InputStream() {
                public int read() throws IOException {
                    int b = bytes.read();
                    if (b < 0 && timeout)
                        throw new SocketTimeoutException();
                    return b;
                }
            };
            boolean[] held = {false}, applied = {false}, neutral = {false};
            try {
                AgentProtocol.run(2, new DataInputStream(stream), out, new AgentProtocol.Sink() {
                    public void apply(int tag, int x, int y) {
                        check(tag == 6 && x == 30 && y == 1);
                        applied[0] = true;
                        held[0] = true;
                    }
                    public void neutral() {
                        held[0] = false;
                        neutral[0] = true;
                    }
                });
                throw new AssertionError();
            } catch (EOFException | SocketTimeoutException expected) {
            }
            check(applied[0] && neutral[0] && !held[0]);
        }
        TouchpadTuning tune = new TouchpadTuning();
        tune.configure(200 | 2048 | 4096);
        tune.project(List.of(c(0, 2000)), 0);
        check(tune.project(List.of(c(0, 2300)), 10).get(0).get(0).x() == 2600);
        tune.reset();
        tune.project(List.of(c(0, 2000), c(1, 4000)), 0);
        var pan = tune.project(List.of(c(0, 2100), c(1, 4100)), 10).get(0);
        check(pan.get(0).x() == 1900 && pan.get(1).x() == 3900);
        tune.reset();
        tune.configure(100 | 512 | 2048 | 4096);
        tune.project(List.of(c(0, 2000)), 0);
        check(tune.project(List.of(c(0, 2300)), 10).get(0).get(0).x() > 2300);
        tune.reset();
        tune.configure(100 | 4096);
        check(tune.project(List.of(c(0, 100)), 0).isEmpty());
        check(tune.project(List.of(), 30).equals(List.of(List.of())));
        tune.project(List.of(c(0, 100), c(1, 800)), 40);
        check(tune.project(List.of(), 80).get(0).size() == 2);
        tune.reset();
        var five = List.of(c(0, 100), c(1, 300), c(2, 500), c(3, 700), c(4, 900));
        check(tune.project(five, 0).equals(List.of(five)));
        // Sub-deadband capacitive jitter on 3+ fingers stays rock-steady.
        var jitter = List.of(c(0, 108), c(1, 294), c(2, 510), c(3, 704), c(4, 892));
        check(tune.project(jitter, 10).equals(List.of(five)));
        var moved = List.of(c(0, 200), c(1, 400), c(2, 600), c(3, 800), c(4, 1000));
        var swept = tune.project(moved, 20).get(0);
        check(swept.size() == 5 && swept.get(0).x() == 186 && swept.get(4).x() == 986);
        check(tune.project(List.of(), 30).equals(List.of(List.of())));
        System.out.println("Edge input UID, framing, EOF, watchdog, tap, gain and scroll contracts passed");
    }
}
