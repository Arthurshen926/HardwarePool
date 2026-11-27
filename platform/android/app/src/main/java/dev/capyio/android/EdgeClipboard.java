package dev.capyio.android;

import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.Context;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.net.Uri;
import android.os.Process;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;

/** App-UID-only clipboard endpoint and local change observer. */
final class EdgeClipboard implements AutoCloseable {
    private static final int LIMIT = 16 * 1024 * 1024;
    private final Context context;
    private final LocalServerSocket server;
    private final ClipboardManager clipboard;
    private static final String ORIGIN = "dev.capyio.android.clipboard.ORIGIN";
    private final String writeOrigin = java.util.UUID.randomUUID().toString();
    private final ClipboardManager.OnPrimaryClipChangedListener listener;
    private volatile boolean closed;
    EdgeClipboard(Context app, Runnable onLocalChange) throws IOException {
        context = app;
        clipboard = app.getSystemService(ClipboardManager.class);
        if (clipboard == null) throw new IOException("clipboard service unavailable");
        server = new LocalServerSocket("dev.capyio.android.clipboard." + Process.myUid());
        listener = () -> {
            if (closed) return;
            var description = clipboard.getPrimaryClipDescription();
            if (description == null
                    || (!description.hasMimeType("text/*") && !description.hasMimeType("image/*"))) {
                return;
            }
            var extras = description.getExtras();
            if (extras != null && (writeOrigin.equals(extras.getString(ORIGIN))
                    || extras.getBoolean("android.content.extra.IS_SENSITIVE", false))) return;
            onLocalChange.run();
        };
        clipboard.addPrimaryClipChangedListener(listener);
        new Thread(this::serve, "capyio-clipboard").start();
    }
    private void serve() {
        while (!closed) try (LocalSocket client = server.accept()) {
                if (client.getPeerCredentials().getUid() != Process.myUid())
                    continue;
                client.setSoTimeout(1500);
                DataInputStream in = new DataInputStream(client.getInputStream());
                DataOutputStream out = new DataOutputStream(client.getOutputStream());
                switch (in.readUnsignedByte()) {
                    case 0:
                        out.writeByte(1);
                        break;
                    case 1: {
                        byte[] data = read();
                        out.writeInt(data == null ? 0 : data.length);
                        if (data != null)
                            out.write(data);
                        break;
                    }
                    case 2: {
                        int size = in.readInt();
                        if (size < 12 || size > LIMIT)
                            throw new IOException("clipboard length");
                        byte[] bytes = new byte[size];
                        in.readFully(bytes);
                        apply(bytes);
                        out.writeByte(1);
                        break;
                    }
                    default:
                        throw new IOException("clipboard operation");
                }
            } catch (IOException | RuntimeException ended) {
                if (closed)
                    return;
            }
    }
    private byte[] read() throws IOException {
        ClipData clip = clipboard.getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0)
            return null;
        if (clip.getDescription().getExtras() != null
            && clip.getDescription().getExtras().getBoolean("android.content.extra.IS_SENSITIVE", false))
            return null;
        ClipData.Item item = clip.getItemAt(0);
        byte[] text = utf8(item.getText()), html = utf8(item.getHtmlText()), png = null;
        int remaining = LIMIT - 12 - (text == null ? 0 : text.length) - (html == null ? 0 : html.length);
        if (remaining < 0)
            throw new IOException("clipboard size");
        for (int i = 0; i < Math.min(clip.getItemCount(), 4); i++) {
            Uri uri = clip.getItemAt(i).getUri();
            if (uri == null || !"content".equals(uri.getScheme())
                || !"image/png".equals(context.getContentResolver().getType(uri)))
                continue;
            try (InputStream input = context.getContentResolver().openInputStream(uri)) {
                if (input == null)
                    return null;
                ByteArrayOutputStream buffer = new ByteArrayOutputStream();
                byte[] chunk = new byte[8192];
                int n;
                while ((n = input.read(chunk)) != -1) {
                    if (n > remaining - buffer.size())
                        throw new IOException("image size");
                    buffer.write(chunk, 0, n);
                }
                png = buffer.toByteArray();
            }
            break;
        }
        if (text == null && html == null && png == null)
            return null;
        ByteArrayOutputStream buffer = new ByteArrayOutputStream();
        DataOutputStream out = new DataOutputStream(buffer);
        byte[][] fields = {text, html, png};
        for (byte[] field : fields) out.writeInt(field == null ? -1 : field.length);
        for (byte[] field : fields)
            if (field != null)
                out.write(field);
        return buffer.toByteArray();
    }
    private static byte[] utf8(CharSequence text) throws IOException {
        if (text == null)
            return null;
        if (text.length() > LIMIT)
            throw new IOException("text size");
        byte[] b = text.toString().getBytes(StandardCharsets.UTF_8);
        if (b.length > LIMIT)
            throw new IOException("text size");
        return b;
    }
    private void apply(byte[] bytes) throws IOException {
        DataInputStream in = new DataInputStream(new ByteArrayInputStream(bytes));
        int[] lengths = {in.readInt(), in.readInt(), in.readInt()};
        byte[][] fields = new byte[3][];
        for (int i = 0; i < 3; i++) {
            if (lengths[i] == -1)
                continue;
            if (lengths[i] < 0 || lengths[i] > in.available())
                throw new IOException("clipboard field");
            fields[i] = new byte[lengths[i]];
            in.readFully(fields[i]);
        }
        if (in.available() != 0)
            throw new IOException("trailing clipboard data");
        String text = fields[0] == null ? null : new String(fields[0], StandardCharsets.UTF_8);
        String html = fields[1] == null ? null : new String(fields[1], StandardCharsets.UTF_8);
        Uri uri = fields[2] == null ? null : EdgeClipboardProvider.publish(context.getCacheDir(), fields[2]);
        ArrayList<String> types = new ArrayList<>();
        if (text != null || html != null)
            types.add(ClipDescription.MIMETYPE_TEXT_PLAIN);
        if (html != null) {
            types.add(ClipDescription.MIMETYPE_TEXT_HTML);
            if (text == null)
                text = android.text.Html.fromHtml(html, 0).toString();
        }
        if (uri != null)
            types.add("image/png");
        if (types.isEmpty())
            throw new IOException("empty clipboard");
        ClipData clip = new ClipData("CapyIO", types.toArray(new String[0]),
                new ClipData.Item(text, html, null, uri));
        var extras = new android.os.PersistableBundle();
        extras.putString(ORIGIN, writeOrigin);
        clip.getDescription().setExtras(extras);
        clipboard.setPrimaryClip(clip);
    }
    @Override
    public void close() {
        closed = true;
        clipboard.removePrimaryClipChangedListener(listener);
        try {
            server.close();
        } catch (IOException ignored) {
        }
    }
}
