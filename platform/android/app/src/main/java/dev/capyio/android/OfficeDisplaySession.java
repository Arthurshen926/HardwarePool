package dev.capyio.android;

import android.app.Activity;
import android.app.Dialog;
import android.view.Surface;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.widget.Toast;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import org.json.JSONObject;

/** A local, foreground presentation attached to the Service's authenticated Runtime. */
final class OfficeDisplaySession implements OfficeDisplaySurface.Listener {
    private final Activity activity;
    private final long handle;
    private final OfficeDisplaySurface surfaceView;
    private final Dialog dialog;
    private volatile int generation;
    private volatile String routeId = "";
    private boolean closed;
    private static native boolean inventory(long handle, String modes);
    static native boolean stopDisplayRoute(long handle, String route);
    private static native byte[] poll(long handle, String route, long epoch, int op) throws IOException;

    OfficeDisplaySession(Activity activity, long handle) {
        this.activity = activity;
        this.handle = handle;
        dialog = new Dialog(activity, android.R.style.Theme_Material_NoActionBar_Fullscreen);
        surfaceView = new OfficeDisplaySurface(activity, this);
        dialog.setContentView(surfaceView);
        Window window = dialog.getWindow();
        if (window == null) throw new IllegalStateException("display window unavailable");
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        window.getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_FULLSCREEN
                | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
        dialog.setOnDismissListener(d -> stop());
    }
    private static native boolean request(long handle, String peer, int width, int height, int rate, boolean mirror);
    private String requestedPeer = "";
    private int requestedWidth, requestedHeight, requestedRate;
    private boolean mirror;
    private long requestDeadline;
    static void publishInventory(Activity activity, long handle) {
        try {
            inventory(handle, OfficeDisplayMode.inventory(activity).toString());
        } catch (Exception error) {
            android.util.Log.w("CapyIO", "Office display inventory unavailable", error);
            withdrawInventory(handle);
        }
    }
    static void withdrawInventory(long handle) {
        try { inventory(handle, ""); }
        catch (IllegalStateException ignored) { /* Service already disconnected. */ }
    }
    static String incomingRoute(long handle) {
        try {
            byte[] status = poll(handle, "", 0, 0);
            return status.length == 0 ? "" : new JSONObject(
                    new String(status, StandardCharsets.UTF_8)).getString("route");
        } catch (IOException | org.json.JSONException error) { return ""; }
    }
    boolean isShowing() { return dialog.isShowing(); }
    void openIncoming(String route) {
        routeId = route;
        open("", 0, 0, 0, false);
    }
    static String state(long handle) {
        try {
            byte[] status = poll(handle, "", 0, 0);
            if (status.length == 0) return "{\"state\":\"stopped\"}";
            boolean active = new JSONObject(new String(status,StandardCharsets.UTF_8)).optBoolean("active");
            return active ? "{\"state\":\"running\"}" : "{\"state\":\"starting\"}";
        } catch (IOException | org.json.JSONException e) { return "{\"state\":\"unavailable\"}"; }
    }
    void open(String peer, int width, int height, int rate, boolean mirror) {
        if (closed) return;
        requestedPeer = peer; requestedWidth = width; requestedHeight = height; requestedRate = rate; this.mirror = mirror;
        dialog.show();
    }
    void choose(String peer) {
        if (peer == null || peer.isEmpty()) { open("", 0, 0, 0, false); return; }
        if (!AndroidDisplayUseModule.valid(peer, 0, 0, 0)) return;
        try {
            org.json.JSONArray modes = OfficeDisplayMode.inventory(activity).getJSONArray("modes");
            java.util.LinkedHashMap<String, int[]> sizes = new java.util.LinkedHashMap<>();
            sizes.put("自动匹配", new int[]{0,0,0});
            for (int i = 0; i < modes.length(); i++) {
                JSONObject m = modes.getJSONObject(i);
                if (!m.getBoolean("oriented")) continue;
                int w=m.getInt("width"), h=m.getInt("height"), hz=m.getInt("refreshMillihertz");
                sizes.put(w+" × "+h+" · "+(hz/1000f)+" Hz",new int[]{w,h,hz});
            }
            String[] labels=sizes.keySet().toArray(new String[0]); int[] index={0};
            new android.app.AlertDialog.Builder(activity).setTitle("使用此屏幕")
                    .setSingleChoiceItems(labels,0,(d,n)->index[0]=n)
                    .setPositiveButton("扩展／接管",(d,n)->{int[] m=sizes.get(labels[index[0]]);open(peer,m[0],m[1],m[2],false);})
                    .setNeutralButton("镜像",(d,n)->{int[] m=sizes.get(labels[index[0]]);open(peer,m[0],m[1],m[2],true);})
                    .setNegativeButton("取消",null).show();
        } catch (Exception e) { Toast.makeText(activity,e.getMessage(),Toast.LENGTH_LONG).show(); }
    }
    void close() {
        stop();
        dialog.dismiss();
    }
    void routeEnded() {
        closed = true;
        ++generation;
        requestDeadline = 0;
        surfaceView.clearPresentation();
        dialog.dismiss();
    }
    boolean displaysRoute(String route) {
        return !routeId.isEmpty() && routeId.equals(route);
    }
    boolean hasRoute() { return !routeId.isEmpty(); }
    @Override public void failed(String reason) {
        Toast.makeText(activity,reason,Toast.LENGTH_LONG).show();
        close();
    }
    @Override public void rotated() {
        publishInventory(activity, handle);
    }
    @Override public void available(Surface surface) {
        int token = ++generation;
        if (closed) return;
        if (!requestedPeer.isEmpty()) {
            try {
                if (!request(handle, requestedPeer, requestedWidth, requestedHeight, requestedRate, mirror)) {
                    throw new IllegalStateException("显示请求未能发送");
                }
                requestedPeer = "";
                requestDeadline = android.os.SystemClock.elapsedRealtime() + 55_000;
            }
            catch (RuntimeException e) { Toast.makeText(activity,e.getMessage(),Toast.LENGTH_LONG).show();close();return; }
        }
        if (requestDeadline != 0) {
            long remaining = requestDeadline - android.os.SystemClock.elapsedRealtime();
            surfaceView.postDelayed(() -> {
                if (generation == token && requestDeadline != 0) {
                    failed("电脑尚未送达首帧。请检查电脑上的显示选择器和连接状态。");
                }
            }, Math.max(0, remaining));
        }
        String waiting = requestDeadline != 0 ? "已请求扩展副屏，正在等待电脑首帧。按返回键取消。" :
                "显示接收已就绪，正在等待电脑画面。按返回键退出。";
        Toast.makeText(activity, waiting, Toast.LENGTH_LONG).show();
        new Thread(() -> run(token, surface), "capyio-display-decode").start();
    }
    @Override public void lost() {
        int lost = ++generation;
        surfaceView.clearPresentation();
        // Android can recreate the Surface during rotation. Release its decoder immediately
        // and give the visible dialog time to acquire its replacement.
        surfaceView.postDelayed(() -> { if (lost == generation) close(); }, 1000);
    }
    private void stop() {
        if (closed) return;
        closed = true;
        ++generation;
        requestDeadline = 0;
        surfaceView.clearPresentation();
        try { stopDisplayRoute(handle, routeId); }
        catch (IllegalStateException error) {
            android.util.Log.w("CapyIO", "Office display stop failed", error);
        }
    }
    private void run(int token, Surface surface) {
        while (token == generation && surface.isValid()) {
            String route = "";
            long epoch = 0;
            boolean owns = false;
            Thread cursor = null;
            java.util.concurrent.atomic.AtomicBoolean live = new java.util.concurrent.atomic.AtomicBoolean(true);
            try {
                byte[] state = poll(handle, "", 0, 0);
                if (state.length == 0) { Thread.sleep(60); continue; }
                JSONObject mode = new JSONObject(new String(state, StandardCharsets.UTF_8));
                route = mode.getString("route");
                if (token != generation) return;
                if (!routeId.isEmpty() && !routeId.equals(route)) return;
                routeId = route;
                epoch = mode.getLong("epoch");
                int width = mode.getInt("width"), height = mode.getInt("height");
                if (poll(handle, route, epoch, 3).length == 0) {
                    Thread.sleep(16);
                    continue;
                }
                owns = true;
                String activeRoute = route;
                long activeEpoch = epoch;
                int refresh = mode.getInt("refresh");
                activity.runOnUiThread(() -> {
                    if (token != generation) return;
                    surfaceView.setVideoSize(width,height);
                    Window window=dialog.getWindow();
                    if (window!=null && surfaceView.getDisplay()!=null) {
                        android.view.Display display=surfaceView.getDisplay();
                        for (android.view.Display.Mode option:display.getSupportedModes()) {
                            if (Math.round(option.getRefreshRate()*1000)==refresh &&
                                    Math.max(option.getPhysicalWidth(),option.getPhysicalHeight())==Math.max(width,height) &&
                                    Math.min(option.getPhysicalWidth(),option.getPhysicalHeight())==Math.min(width,height)) {
                                WindowManager.LayoutParams attributes=window.getAttributes();
                                attributes.preferredDisplayModeId=option.getModeId();window.setAttributes(attributes);break;
                            }
                        }
                    }
                });
                try (OfficeSurfaceDecoder decoder = new OfficeSurfaceDecoder(surface, mode.getString("mime"),
                        width, height, refresh, mode.getBoolean("chroma444"),
                        () -> generation == token && live.get(), () -> {
                            poll(handle, activeRoute, activeEpoch, 5);
                            markPresented(token, live);
                        })) {
                    cursor = new Thread(() -> pointers(token, activeRoute, activeEpoch, live), "capyio-display-pointer");
                    cursor.start();
                    while (live.get() && token == generation && surface.isValid()) {
                        decoder.check();
                        byte[] au = poll(handle, route, epoch, 1);
                        if (au.length == 0 || generation != token) continue;
                        ByteBuffer b = ByteBuffer.wrap(au);
                        boolean key = b.get() != 0;
                        long pts = b.getLong();
                        byte[] bytes = new byte[b.remaining()];
                        b.get(bytes);
                        while (token == generation && live.get() && !decoder.submit(bytes, pts, key)) {
                            Thread.sleep(1);
                        }
                    }
                }
            } catch (Exception error) {
                // An epoch transition clears ingress before the replacement decoder is prepared.
                if (owns && token == generation) {
                    try {
                        byte[] status = poll(handle, "", 0, 0);
                        if (status.length == 0 || new JSONObject(new String(status, StandardCharsets.UTF_8)).getLong("epoch") != epoch) continue;
                    } catch (Exception ignored) { /* Surface or runtime has closed. */ }
                }
                if (token == generation) {
                    activity.runOnUiThread(() -> {
                        if (generation == token) {
                            Toast.makeText(activity, "显示连接已结束：" + error.getMessage(), Toast.LENGTH_LONG).show();
                            close();
                        }
                    });
                }
                return;
            } finally {
                live.set(false);
                if (cursor != null) {
                    try { cursor.join(); } catch (InterruptedException e) { Thread.currentThread().interrupt(); }
                }
                if (owns) {
                    activity.runOnUiThread(() -> {if (token == generation) surfaceView.clearPresentation();});
                    try { poll(handle, route, epoch, 4); } catch (IOException ignored) { /* Runtime already closed. */ }
                }
            }
        }
    }

    private void markPresented(int token, java.util.concurrent.atomic.AtomicBoolean live) {
        activity.runOnUiThread(() -> {
            if (generation == token && live.get()) {
                requestDeadline = 0;
                surfaceView.presented();
            }
        });
    }

    private void pointers(int token, String route, long epoch, java.util.concurrent.atomic.AtomicBoolean live) {
        OfficeCursor shape = null;
        try {
            while (token == generation && live.get()) {
                byte[] unit = poll(handle, route, epoch, 2);
                if (unit.length == 0) continue;
                ByteBuffer b = ByteBuffer.wrap(unit);
                b.get();
                boolean visible = b.get() == 1;
                int x = b.getShort() & 65535, y = b.getShort() & 65535;
                b.position(38);
                if (b.hasRemaining()) shape = new OfficeCursor(b);
                if (token == generation && live.get()) surfaceView.pointer(shape,x,y,visible);
            }
        } catch (IOException | RuntimeException e) { live.set(false); }
    }
}
