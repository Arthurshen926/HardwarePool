package dev.capyio.android.input;

import android.view.KeyEvent;
import java.util.Arrays;

/** Physical key state belongs to the admitted keyboard lane. */
public final class KvmKeyboard {
    public enum Action { NONE, BACK, HOME, RECENTS, SELECT_ALL, COPY, CUT, PASTE, EDITOR_KEY }
    private final boolean[] held = new boolean[384];
    private boolean caps;

    public Action transition(int scan, boolean down, boolean editor) {
        boolean repeat = held[scan];
        held[scan] = down;
        if (!down) return Action.NONE;
        switch (scan) {
            case 58:
                if (!repeat) caps = !caps;
                return Action.NONE;
            case 42: case 54: case 29: case 285: case 56: case 312:
                return Action.NONE;
            case 347: case 348:
                return repeat ? Action.NONE : Action.HOME;
            case 1:
                if (!editor || alt()) return repeat ? Action.NONE : Action.BACK;
                break;
            case 15:
                if (alt()) return repeat ? Action.NONE : Action.RECENTS;
                break;
            default:
                break;
        }
        if (!editor) return Action.NONE;
        if (ctrl() && !alt() && !held[347] && !held[348]) {
            switch (scan) {
                case 30: return Action.SELECT_ALL;
                case 46: return Action.COPY;
                case 45: return Action.CUT;
                case 47: return Action.PASTE;
                default: break;
            }
        }
        return Action.EDITOR_KEY;
    }
    private boolean ctrl() { return held[29] || held[285]; }
    private boolean alt() { return held[56] || held[312]; }
    public int metaState() {
        return ((held[42] || held[54]) ? KeyEvent.META_SHIFT_ON : 0)
            | (ctrl() ? KeyEvent.META_CTRL_ON : 0) | (alt() ? KeyEvent.META_ALT_ON : 0)
            | ((held[347] || held[348]) ? KeyEvent.META_META_ON : 0)
            | (caps ? KeyEvent.META_CAPS_LOCK_ON : 0);
    }
    public void reset() {
        Arrays.fill(held, false);
        caps = false;
    }
}
